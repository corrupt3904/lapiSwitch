//! Partition dump and flash, ported from LTBox `workers/transfer.rs`: the
//! GPTs of LUN 0–5 are read in EDL, then chosen partitions are saved, written
//! or erased. As in LTBox, the model is not checked and nothing is backed up.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ltbox_device::edl::PartitionOperation;

use crate::live;
use crate::prepare::native::NativeDevice;
use crate::prepare::{Connection, leave_edl};
use crate::simple_flash::{FlashIo, enter_edl};
use crate::stage1::native::{scan_partitions, validate_partitions};
use crate::storage::Partition;

/// How long the device needs to come back after a reset to EDL.
const RETURN_TO_EDL: Duration = Duration::from_secs(2);
/// LTBox waits this long after a dump: large reads leave the USB endpoint
/// lingering, and a reset right after them can race the draining read.
const AFTER_DUMP: Duration = Duration::from_secs(15);

/// A chosen change of one partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub partition: Partition,
    /// The file to write; `None` erases the whole partition.
    pub image: Option<PathBuf>,
}

/// The partition access of an EDL session, injectable for tests.
pub trait PartitionIo: FlashIo {
    fn scan(&mut self, session: &mut Self::Session) -> Result<Vec<Partition>, String>;
    /// Refuses partitions that are not where the scan found them.
    fn validate(
        &mut self,
        session: &mut Self::Session,
        partitions: &[Partition],
    ) -> Result<(), String>;
    fn dump(
        &mut self,
        session: &mut Self::Session,
        partition: &Partition,
        output: &Path,
    ) -> Result<(), String>;
    /// Checks every change before the first one. `on_write` runs right
    /// before a write or erase is tried.
    fn apply(
        &mut self,
        session: &mut Self::Session,
        changes: &[Change],
        on_write: &mut dyn FnMut(),
        log: &mut Vec<String>,
    ) -> Result<(), String>;
    fn pause(&mut self, time: Duration);
}

/// The part of the run that begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Edl,
    Partitions,
    Finish,
}

/// Reads the partitions and leaves the device waiting in EDL for the dump or
/// flash. A failed scan leaves the device as it was found.
pub fn scan<D: PartitionIo>(
    device: &mut D,
    loader: &Path,
    log: &mut Vec<String>,
) -> Result<Vec<Partition>, String> {
    let (started_in, mut session) = enter_edl(device, loader, log)?;
    let found = device.scan(&mut session).and_then(|partitions| {
        if partitions.is_empty() {
            Err(crate::msg!("core_partitions_none"))
        } else {
            Ok(partitions)
        }
    });
    let partitions = match found {
        Ok(partitions) => partitions,
        Err(error) => {
            leave_edl(device, &mut session, started_in, log);
            return Err(error);
        }
    };
    leave_edl(device, &mut session, Connection::Edl, log);
    device.pause(RETURN_TO_EDL);
    live!(
        log,
        "{}",
        crate::msg!("core_partitions_found", count = partitions.len())
    );
    Ok(partitions)
}

/// Boots a device left in EDL by a scan. One that already left is fine.
pub fn reboot<D: PartitionIo>(
    device: &mut D,
    loader: &Path,
    log: &mut Vec<String>,
) -> Result<(), String> {
    device.ensure_single_target()?;
    if device.detect()? != Connection::Edl {
        return Ok(());
    }
    let mut session = device.open_edl(loader, log)?;
    device.reboot(&mut session)
}

/// `<name>.img`, with the LUN when several chosen partitions share a name.
fn file_name(partition: &Partition, partitions: &[Partition]) -> String {
    let same = partitions
        .iter()
        .filter(|other| other.name.eq_ignore_ascii_case(&partition.name))
        .count();
    if same > 1 {
        format!("{}_lun{}.img", partition.name, partition.lun)
    } else {
        format!("{}.img", partition.name)
    }
}

/// Saves `partitions` in `folder` and reboots. One that fails does not stop
/// the others, but the run then ends with an error that names it.
/// `progress` gets the bytes done and the bytes of all partitions.
pub fn dump<D: PartitionIo>(
    device: &mut D,
    loader: &Path,
    partitions: &[Partition],
    folder: &Path,
    stage: &mut dyn FnMut(Stage),
    progress: &mut dyn FnMut(u64, u64),
    log: &mut Vec<String>,
) -> Result<Vec<String>, String> {
    let mut total = 0u64;
    for partition in partitions {
        total = total.saturating_add(partition.size_bytes()?);
    }
    stage(Stage::Edl);
    let (started_in, mut session) = enter_edl(device, loader, log)?;
    if let Err(error) = device.validate(&mut session, partitions) {
        leave_edl(device, &mut session, started_in, log);
        return Err(error);
    }

    stage(Stage::Partitions);
    progress(0, total);
    let mut done = 0u64;
    let mut failed = Vec::new();
    for partition in partitions {
        let name = file_name(partition, partitions);
        live!(
            log,
            "{}",
            crate::msg!(
                "core_partition_dumping",
                partition = partition.name,
                lun = partition.lun,
                file = name
            )
        );
        // The names come from the device, so none may leave the folder.
        let result = ltbox_core::safe_path::safe_join(folder, &name)
            .map_err(|error| error.to_string())
            .and_then(|output| device.dump(&mut session, partition, &output));
        if let Err(error) = result {
            live!(
                log,
                "{}",
                crate::msg!(
                    "core_partition_dump_failed",
                    partition = partition.name,
                    error = error
                )
            );
            failed.push(partition.name.clone());
        }
        done = done.saturating_add(partition.size_bytes()?);
        progress(done, total);
    }

    stage(Stage::Finish);
    live!(
        log,
        "{}",
        crate::msg!(
            "core_partition_dump_stabilizing",
            seconds = AFTER_DUMP.as_secs()
        )
    );
    device.pause(AFTER_DUMP);
    let rebooted = device.reboot(&mut session);
    if !failed.is_empty() {
        return Err(crate::msg!(
            "core_partition_dump_incomplete",
            partitions = failed.join(", ")
        ));
    }
    Ok(reboot_warning(rebooted))
}

/// Writes and erases the chosen partitions in order, then reboots.
pub fn apply<D: PartitionIo>(
    device: &mut D,
    loader: &Path,
    changes: &[Change],
    stage: &mut dyn FnMut(Stage),
    log: &mut Vec<String>,
) -> Result<Vec<String>, String> {
    for image in changes.iter().filter_map(|change| change.image.as_ref()) {
        if !image.is_file() {
            return Err(crate::msg!(
                "core_partition_file_missing",
                file = image.display()
            ));
        }
    }
    stage(Stage::Edl);
    let (started_in, mut session) = enter_edl(device, loader, log)?;

    stage(Stage::Partitions);
    let partitions: Vec<Partition> = changes.iter().map(|c| c.partition.clone()).collect();
    let mut writing = false;
    let result = device
        .validate(&mut session, &partitions)
        .and_then(|()| device.apply(&mut session, changes, &mut || writing = true, log));
    if let Err(error) = result {
        if writing {
            return Err(crate::msg!("core_partition_interrupted", error = error));
        }
        leave_edl(device, &mut session, started_in, log);
        return Err(crate::msg!("core_partition_not_started", error = error));
    }

    stage(Stage::Finish);
    Ok(reboot_warning(device.reboot(&mut session)))
}

fn reboot_warning(result: Result<(), String>) -> Vec<String> {
    result
        .err()
        .map(|error| crate::msg!("core_simple_reboot", error = error))
        .into_iter()
        .collect()
}

impl PartitionIo for NativeDevice {
    fn scan(&mut self, session: &mut Self::Session) -> Result<Vec<Partition>, String> {
        scan_partitions(session)
    }
    fn validate(
        &mut self,
        session: &mut Self::Session,
        partitions: &[Partition],
    ) -> Result<(), String> {
        validate_partitions(session, partitions)
    }
    fn dump(
        &mut self,
        session: &mut Self::Session,
        partition: &Partition,
        output: &Path,
    ) -> Result<(), String> {
        let sectors = usize::try_from(partition.num_sectors).map_err(|error| error.to_string())?;
        session
            .dump_partition_at(
                &partition.name,
                output,
                partition.lun,
                partition.start_sector,
                sectors,
            )
            .map_err(|error| error.to_string())
    }
    fn apply(
        &mut self,
        session: &mut Self::Session,
        changes: &[Change],
        on_write: &mut dyn FnMut(),
        log: &mut Vec<String>,
    ) -> Result<(), String> {
        let operations: Vec<PartitionOperation<'_>> = changes
            .iter()
            .map(|change| PartitionOperation {
                label: &change.partition.name,
                image: change.image.as_deref(),
                slot: 0,
                lun: change.partition.lun,
            })
            .collect();
        session
            .apply_partition_batch(
                &operations,
                |operation| {
                    let line = match operation.image {
                        Some(image) => crate::msg!(
                            "core_partition_writing",
                            partition = operation.label,
                            lun = operation.lun,
                            file = image.display()
                        ),
                        None => crate::msg!(
                            "core_partition_erasing",
                            partition = operation.label,
                            lun = operation.lun
                        ),
                    };
                    live!(log, "{line}");
                },
                on_write,
            )
            .map_err(|error| error.to_string())
    }
    fn pause(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avb_info::AvbSummary;
    use crate::prepare::{AdbIdentity, DeviceIo};
    use crate::simple_flash::Package;
    use crate::slot::Slot;

    fn part(name: &str, lun: u8) -> Partition {
        Partition {
            name: name.into(),
            lun,
            start_sector: 6,
            num_sectors: 2,
        }
    }

    struct Fake {
        connection: Connection,
        calls: Vec<String>,
        fail: &'static str,
        fail_writing: bool,
        found: Vec<Partition>,
    }
    impl Fake {
        fn new(connection: Connection, fail: &'static str) -> Self {
            Self {
                connection,
                calls: vec![],
                fail,
                fail_writing: false,
                found: vec![part("boot_a", 4), part("persist", 0)],
            }
        }
        fn call(&mut self, name: impl Into<String>) -> Result<(), String> {
            let name = name.into();
            let failed = name == self.fail;
            self.calls.push(name);
            if failed { Err("failed".into()) } else { Ok(()) }
        }
    }
    impl DeviceIo for Fake {
        type Session = ();
        fn ensure_single_target(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn detect(&mut self) -> Result<Connection, String> {
            Ok(self.connection)
        }
        fn adb_identity(&mut self) -> Result<AdbIdentity, String> {
            unreachable!("the model is not checked")
        }
        fn adb_serial(&mut self) -> Result<String, String> {
            unreachable!("the serial is not read")
        }
        fn adb_reboot(&mut self, _: &str) -> Result<(), String> {
            self.call("adb-reboot")
        }
        fn wait_edl(&mut self) -> Result<(), String> {
            self.call("wait-edl")
        }
        fn open_edl(&mut self, _: &Path, _: &mut Vec<String>) -> Result<(), String> {
            self.call("open")
        }
        fn read_avb(
            &mut self,
            _: &mut (),
            _: &str,
            _: &mut Vec<String>,
        ) -> Result<Option<AvbSummary>, String> {
            unreachable!("the installed firmware is not read")
        }
        fn edl_active_slot(
            &mut self,
            _: &mut (),
            _: Option<Slot>,
            _: &mut Vec<String>,
        ) -> Result<Slot, String> {
            unreachable!("the slot is not read")
        }
        fn reset_to_edl(&mut self, _: &mut (), _: &mut Vec<String>) -> Result<(), String> {
            self.call("reset-edl")
        }
        fn reboot(&mut self, _: &mut ()) -> Result<(), String> {
            self.call("reboot")
        }
    }
    impl FlashIo for Fake {
        fn read_gpt_header(&mut self, _: &mut ()) -> Result<Vec<u8>, String> {
            unreachable!("only a firmware flash checks the GPT")
        }
        fn finish_gpt(&mut self, _: &mut (), _: &crate::gpt_repair::Repair) -> Result<(), String> {
            unreachable!("only a firmware flash finishes the GPT")
        }
        fn flash(&mut self, _: &mut (), _: &Package, _: &mut dyn FnMut()) -> Result<(), String> {
            unreachable!("no package is flashed")
        }
        fn set_active_a(&mut self, _: &mut ()) -> Result<(), String> {
            unreachable!("the slot is not changed")
        }
    }
    impl PartitionIo for Fake {
        fn scan(&mut self, _: &mut ()) -> Result<Vec<Partition>, String> {
            self.call("scan").map(|()| self.found.clone())
        }
        fn validate(&mut self, _: &mut (), _: &[Partition]) -> Result<(), String> {
            self.call("validate")
        }
        fn dump(&mut self, _: &mut (), _: &Partition, output: &Path) -> Result<(), String> {
            let name = output.file_name().unwrap().to_string_lossy();
            self.call(format!("dump {name}"))
        }
        fn apply(
            &mut self,
            _: &mut (),
            _: &[Change],
            on_write: &mut dyn FnMut(),
            _: &mut Vec<String>,
        ) -> Result<(), String> {
            if self.fail != "apply" || self.fail_writing {
                on_write();
            }
            self.call("apply")
        }
        fn pause(&mut self, _: Duration) {}
    }

    const LOADER: &str = "loader.melf";

    #[test]
    fn a_scan_leaves_the_device_in_edl_and_a_failed_one_as_it_was() {
        let mut device = Fake::new(Connection::Adb, "");
        let found = scan(&mut device, Path::new(LOADER), &mut vec![]).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(
            device.calls,
            ["adb-reboot", "wait-edl", "open", "scan", "reset-edl"]
        );
        for (connection, back) in [(Connection::Adb, "reboot"), (Connection::Edl, "reset-edl")] {
            let mut device = Fake::new(connection, "scan");
            assert!(scan(&mut device, Path::new(LOADER), &mut vec![]).is_err());
            assert_eq!(device.calls.last().unwrap(), back);
        }
        let mut device = Fake::new(Connection::Edl, "");
        device.found.clear();
        assert!(scan(&mut device, Path::new(LOADER), &mut vec![]).is_err());
        for connection in [Connection::None, Connection::Fastboot] {
            let mut device = Fake::new(connection, "");
            assert!(scan(&mut device, Path::new(LOADER), &mut vec![]).is_err());
            assert!(device.calls.is_empty());
        }
    }

    #[test]
    fn only_a_device_in_edl_is_rebooted() {
        let mut device = Fake::new(Connection::Edl, "");
        reboot(&mut device, Path::new(LOADER), &mut vec![]).unwrap();
        assert_eq!(device.calls, ["open", "reboot"]);
        let mut device = Fake::new(Connection::Adb, "");
        reboot(&mut device, Path::new(LOADER), &mut vec![]).unwrap();
        assert!(device.calls.is_empty());
    }

    fn run_dump(device: &mut Fake, parts: &[Partition]) -> (Result<Vec<String>, String>, u64) {
        let mut last = 0;
        let result = dump(
            device,
            Path::new(LOADER),
            parts,
            Path::new("out"),
            &mut |_| {},
            &mut |done, total| {
                assert!(done >= last && done <= total);
                last = done;
            },
            &mut vec![],
        );
        (result, last)
    }

    #[test]
    fn a_dump_goes_on_after_a_failure_but_never_reports_success() {
        let parts = [part("boot_a", 4), part("persist", 0)];
        let mut device = Fake::new(Connection::Edl, "");
        let (result, bytes) = run_dump(&mut device, &parts);
        assert!(result.unwrap().is_empty());
        assert_eq!(bytes, 4 * 4096);
        assert_eq!(
            device.calls,
            [
                "open",
                "validate",
                "dump boot_a.img",
                "dump persist.img",
                "reboot"
            ]
        );
        let mut device = Fake::new(Connection::Edl, "dump boot_a.img");
        let error = run_dump(&mut device, &parts).0.unwrap_err();
        assert!(error.contains("boot_a") && !error.contains("persist"));
        assert_eq!(device.calls[3..], ["dump persist.img", "reboot"]);
        let mut device = Fake::new(Connection::Edl, "validate");
        assert!(run_dump(&mut device, &parts).0.is_err());
        assert_eq!(device.calls, ["open", "validate", "reset-edl"]);
    }

    #[test]
    fn the_wait_after_a_dump_is_explained_in_the_log() {
        let mut log = vec![];
        dump(
            &mut Fake::new(Connection::Edl, ""),
            Path::new(LOADER),
            &[part("boot_a", 4)],
            Path::new("out"),
            &mut |_| {},
            &mut |_, _| {},
            &mut log,
        )
        .unwrap();
        let line = crate::msg!("core_partition_dump_stabilizing", seconds = 15);
        assert!(log.last().unwrap().contains(&line), "{log:?}");
    }

    #[test]
    fn names_shared_between_luns_and_unsafe_names_never_replace_a_file() {
        let parts = [part("gpt", 0), part("GPT", 1), part("../evil", 2)];
        let mut device = Fake::new(Connection::Edl, "");
        assert!(run_dump(&mut device, &parts).0.is_err());
        assert_eq!(
            device.calls[2..],
            ["dump gpt_lun0.img", "dump GPT_lun1.img", "reboot"]
        );
    }

    fn run_apply(device: &mut Fake) -> Result<Vec<String>, String> {
        let changes = [Change {
            partition: part("boot_a", 4),
            image: None,
        }];
        apply(
            device,
            Path::new(LOADER),
            &changes,
            &mut |_| {},
            &mut vec![],
        )
    }

    #[test]
    fn changes_are_validated_first_and_an_interrupted_write_stays_in_edl() {
        let mut device = Fake::new(Connection::Adb, "");
        assert!(run_apply(&mut device).unwrap().is_empty());
        assert_eq!(device.calls[2..], ["open", "validate", "apply", "reboot"]);
        for fail in ["validate", "apply"] {
            let mut device = Fake::new(Connection::Edl, fail);
            assert!(run_apply(&mut device).is_err());
            assert_eq!(device.calls.last().unwrap(), "reset-edl");
        }
        let mut device = Fake::new(Connection::Adb, "apply");
        device.fail_writing = true;
        assert!(run_apply(&mut device).is_err());
        assert_eq!(device.calls.last().unwrap(), "apply");
        let mut device = Fake::new(Connection::Edl, "reboot");
        assert_eq!(run_apply(&mut device).unwrap().len(), 1);
    }

    #[test]
    fn a_missing_file_is_refused_before_the_device_is_touched() {
        let mut device = Fake::new(Connection::Edl, "");
        let changes = [Change {
            partition: part("boot_a", 4),
            image: Some("no/such/boot.img".into()),
        }];
        assert!(
            apply(
                &mut device,
                Path::new(LOADER),
                &changes,
                &mut |_| {},
                &mut vec![]
            )
            .is_err()
        );
        assert!(device.calls.is_empty());
    }
}
