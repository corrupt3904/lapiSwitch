//! Blocking TWRP/device work sends owned progress and confirmation events.
use crate::progress::Step;
pub(crate) use crate::wait_control::{WaitControl, WaitTicket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use lapiswitch_core::backup::{self, BackupBuilder, VerifiedBackup};
use lapiswitch_core::device::Device;
use lapiswitch_core::deviceinfo::{RollbackMode, map};
use lapiswitch_core::firmware::{FirmwareReport, check_firmware};
use lapiswitch_core::partitions;
use lapiswitch_core::prepare::{Connection, DeviceIo, native::NativeDevice};
use lapiswitch_core::recovery_flow::EditRequest;
use lapiswitch_core::region::Region;
use lapiswitch_core::simple_flash;
use lapiswitch_core::stage1::{self, native::NativeStage};
use lapiswitch_core::state::Request as RunRequest;
use lapiswitch_core::state::{FlashOptions, ResumeAction, RunState, StateStore};
use lapiswitch_core::storage::Partition;
use lapiswitch_core::workflow::native::{NativeWorkflow, SystemClock};

#[derive(Debug, Clone)]
pub struct Pending {
    pub state: RunState,
    pub action: ResumeAction,
}

pub fn pending(path: &Path) -> Result<Option<Pending>, String> {
    let Some(state) = StateStore::new(path.to_owned()).load()? else {
        return Ok(None);
    };
    // Inspect the independent write journal even when payload verification
    // fails. A damaged backup must never turn into permission to start over.
    let action = state.resume_action(backup::transaction_stage_in(&state.backup_dir)?);
    Ok((action != ResumeAction::Restart).then_some(Pending { state, action }))
}

#[derive(Debug, Clone)]
pub struct Request {
    pub state_path: PathBuf,
    pub log_dir: PathBuf,
    pub mask_serial: bool,
    pub wait_control: WaitControl,
    pub action: Action,
}
#[derive(Debug, Clone)]
pub enum Action {
    /// Region conversion with the firmware chosen beforehand.
    Full {
        approved: Box<FirmwareReport>,
        rollback_mode: RollbackMode,
        options: FlashOptions,
        output: PathBuf,
    },
    /// DeviceInfo edit: values are chosen in TWRP; firmware only if the
    /// region changes.
    Edit {
        /// From the connected ADB model; `None` on an EDL start.
        device: Option<Device>,
        loader: PathBuf,
        output: PathBuf,
        /// A bootloader unlock (`true`) or relock with fixed values instead
        /// of the editor.
        bootloader: Option<bool>,
    },
    /// DeviceInfo dump into its own folder under `dump_root`, then the
    /// original configuration is restored.
    Dump {
        device: Option<Device>,
        loader: PathBuf,
        output: PathBuf,
        dump_root: PathBuf,
    },
    /// Simple firmware flash: the package as it is, without model, region,
    /// rollback or signing checks and without a backup.
    Simple {
        folder: PathBuf,
    },
    /// Saves partitions into their own folder under `dump_root`.
    PartitionDump {
        loader: PathBuf,
        partitions: Vec<Partition>,
        dump_root: PathBuf,
    },
    /// Writes and erases partitions, without a backup.
    PartitionFlash {
        loader: PathBuf,
        changes: Vec<partitions::Change>,
    },
    Resume,
    Restore {
        backup: PathBuf,
        loader: PathBuf,
    },
}

#[derive(Debug, Clone)]
pub enum Event {
    /// The firmware and its images' rollback indices, which are only shown.
    Validated(Result<(FirmwareReport, simple_flash::Rollback), String>),
    /// The device's partitions; it waits in EDL afterwards.
    Partitions(Result<Vec<Partition>, String>),
    /// The device was told to reboot from EDL.
    LeftEdl(Result<(), String>),
    ImageReport(Result<String, String>),
    /// How many `.x` files were converted, and into which folder.
    XmlConverted(Result<(usize, PathBuf), String>),
    /// Bytes done and in total of a partition dump.
    Transferred(u64, u64),
    /// The package chosen for a simple flash and what its images say.
    SimpleFound(Result<(simple_flash::Location, simple_flash::Details), String>),
    /// The full build number searched for in this image folder.
    SimpleBuild(PathBuf, Option<String>),
    ConfirmEdlStart(Sender<bool>),
    /// The installed ABL was refused at S3 (the string says why). The user
    /// picks a replacement ABL file to flash, or `None` stops the run.
    ChooseBootloader(String, Sender<Option<PathBuf>>),
    /// Keep mode in TWRP: firmware indices are below DeviceInfo. `true`
    /// resets them to 0 and continues; `false` cancels and restores originals.
    ConfirmRollbackReset(String, Sender<bool>),
    /// The live DeviceInfo, shown in the editor; `None` cancels the run.
    EditDeviceInfo(map::Layout, Vec<u8>, Sender<Option<EditRequest>>),
    /// The folder a DeviceInfo dump was saved in.
    Dumped(PathBuf),
    /// Editor-side firmware check for a changed region (the run checks again).
    EditorFirmware(Result<FirmwareReport, String>),
    BackupChecked(Result<String, String>),
    Device(u64, Result<crate::device::Snapshot, String>),
    Drivers(Result<ltbox_device::driver::DriverStatus, String>),
    DriverInstalled(Result<bool, String>),
    /// A newer signed driver release than the installed one, for the mode it
    /// was checked in; `None` when up to date or the check failed.
    DriverUpdate(
        ltbox_device::driver::QcomDriverMode,
        Option<ltbox_device::driver::DriverUpdate>,
    ),
    /// A newer lapiSwitch release than this build.
    AppUpdate(Option<String>),
    AppUpdateStage(crate::self_update::Stage),
    AppUpdateFailed(String),
    Log(String),
    Transfer(Option<String>),
    LogPath(PathBuf),
    Backup(PathBuf),
    Progress(Step),
    RecoveryPhase(lapiswitch_core::recovery_flow::Phase),
    ConfirmRecoveryReboot(lapiswitch_core::recovery_flow::Transition, Sender<()>),
    RecoveryStatus(String),
    RecoveryWait(Option<WaitTicket>),
    Finished(Result<Vec<String>, String>),
}

/// The firmware flashing flow: the package's own region (vendor_boot DTB)
/// becomes the target region.
pub fn validate(tx: Sender<Event>, folder: PathBuf) {
    std::thread::spawn(move || {
        let event = match std::panic::catch_unwind(|| check_firmware(&folder, None)) {
            Ok(result) => Event::Validated(
                result
                    .map(|report| {
                        let rollback = simple_flash::read_rollback(&report.image_dir);
                        (report, rollback)
                    })
                    .map_err(|e| e.to_string()),
            ),
            Err(_) => Event::Validated(Err(lapiswitch_core::msg!("run_validate_crashed"))),
        };
        let _ = tx.send(event);
    });
}

/// Runs `work` on its own thread and sends its result, even after a panic.
fn background<T: Send + 'static>(
    tx: Sender<Event>,
    event: fn(Result<T, String>) -> Event,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err(lapiswitch_core::msg!("run_crashed")));
        let _ = tx.send(event(result));
    });
}

pub fn inspect_images(tx: Sender<Event>, paths: Vec<PathBuf>) {
    background(tx, Event::ImageReport, move || {
        lapiswitch_core::images::report(&paths)
    });
}

pub fn convert_xml(tx: Sender<Event>, source: PathBuf, output: PathBuf) {
    background(tx, Event::XmlConverted, move || {
        let count = lapiswitch_core::images::convert_xml(&source, &output)?;
        Ok((count, output))
    });
}

/// Calls `work` with a device adapter while no other run owns the device.
fn with_device<T>(
    state_path: &Path,
    loader: &Path,
    work: impl FnOnce(&mut NativeDevice) -> Result<T, String>,
) -> Result<T, String> {
    let store = StateStore::new(state_path.to_owned());
    let _lock = store.lock()?;
    refuse_unfinished(state_path)?;
    if !loader.is_file() {
        return Err(lapiswitch_core::msg!(
            "run_loader_missing",
            loader = loader.display()
        ));
    }
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    work(&mut NativeDevice::new(scratch.path())?)
}

/// An unfinished run still needs the device it changed.
fn refuse_unfinished(state_path: &Path) -> Result<(), String> {
    if pending(state_path)?.is_some() {
        return Err(lapiswitch_core::msg!("run_simple_unfinished"));
    }
    Ok(())
}

/// Reads the device's partitions and leaves it waiting in EDL.
pub fn scan_partitions(tx: Sender<Event>, loader: PathBuf, state_path: PathBuf) {
    background(tx, Event::Partitions, move || {
        with_device(&state_path, &loader, |device| {
            partitions::scan(device, &loader, &mut vec![])
        })
    });
}

/// Boots the device that a partition scan left in EDL.
pub fn leave_edl(tx: Sender<Event>, loader: PathBuf, state_path: PathBuf) {
    background(tx, Event::LeftEdl, move || {
        with_device(&state_path, &loader, |device| {
            partitions::reboot(device, &loader, &mut vec![])
        })
    });
}

/// Finds a simple flash's folder and loader and reads what is shown of it.
/// The full build number follows in its own event, unless `stop` was set.
pub fn find_simple(tx: Sender<Event>, folder: PathBuf, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(|| {
            let location = simple_flash::locate(&folder).map_err(|e| e.to_string())?;
            let details = simple_flash::read_details(&location.image_dir);
            Ok((location, details))
        })
        .unwrap_or_else(|_| Err(lapiswitch_core::msg!("run_validate_crashed")));
        let image_dir = result
            .as_ref()
            .ok()
            .map(|(location, _)| location.image_dir.clone());
        let _ = tx.send(Event::SimpleFound(result));
        let Some(image_dir) = image_dir else { return };
        let stopped = || stop.load(Ordering::Relaxed);
        let build = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            simple_flash::find_build_number(&image_dir, &stopped)
        }))
        .unwrap_or(None);
        if !stopped() {
            let _ = tx.send(Event::SimpleBuild(image_dir, build));
        }
    });
}

/// The editor's region change needs that region's firmware.
pub fn validate_editor_firmware(tx: Sender<Event>, folder: PathBuf, region: Region) {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(|| check_firmware(&folder, Some(region)))
            .unwrap_or_else(|_| {
                Err(lapiswitch_core::firmware::FirmwareError::XmlSelection(
                    lapiswitch_core::msg!("run_validate_crashed"),
                ))
            })
            .map_err(|e| e.to_string());
        let _ = tx.send(Event::EditorFirmware(result));
    });
}

pub fn check_backup(tx: Sender<Event>, folder: PathBuf) {
    std::thread::spawn(move || {
        let result = VerifiedBackup::open(&folder).and_then(|b| {
            let assessment = lapiswitch_core::recovery_flow::restore::preflight(&b)?;
            Ok(format!(
                "{} · slot {} · {} files",
                b.manifest().model,
                b.manifest().slot.suffix(),
                b.manifest().files.len()
            ) + &format!(" · DeviceInfo: {}", assessment.description()))
        });
        let _ = tx.send(Event::BackupChecked(result));
    });
}

pub fn drivers(tx: Sender<Event>) {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(ltbox_device::driver::check_required_drivers)
            .map_err(|_| lapiswitch_core::msg!("run_drivers_crashed"));
        let present = matches!(result, Ok(ltbox_device::driver::DriverStatus::Present));
        let _ = tx.send(Event::Drivers(result));
        // Only an installed driver can be out of date. Offline or GitHub
        // failures come back as `None`, so no notice is shown.
        if present {
            let mode = ltbox_device::driver::qcom_driver_mode();
            let update =
                std::panic::catch_unwind(ltbox_device::driver::check_driver_update).unwrap_or(None);
            let _ = tx.send(Event::DriverUpdate(mode, update));
        }
    });
}

/// Looks once for a newer lapiSwitch release; failures show no notice.
pub fn app_update(tx: Sender<Event>) {
    std::thread::spawn(move || {
        let update = std::panic::catch_unwind(crate::release::check).unwrap_or(None);
        let _ = tx.send(Event::AppUpdate(update));
    });
}

/// Replaces this program with release `version` and starts it.
pub fn install_app_update(tx: Sender<Event>, version: String) {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::self_update::install(&version, |stage| {
                let _ = tx.send(Event::AppUpdateStage(stage));
            })
        }))
        .unwrap_or_else(|_| Err(lapiswitch_core::msg!("run_update_crashed")));
        let _ = tx.send(match result {
            Ok(()) => Event::AppUpdateStage(crate::self_update::Stage::Restarting),
            Err(error) => Event::AppUpdateFailed(error),
        });
    });
}

pub fn device(tx: Sender<Event>, id: u64) {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(crate::device::probe)
            .unwrap_or_else(|_| Err(lapiswitch_core::msg!("run_device_probe_crashed")));
        // The probe has returned and dropped every USB handle before replay.
        let _ = tx.send(Event::Device(id, result));
    });
}

/// Uses LTBox's signed installer / polkit path. No installer runs until the
/// user presses the install button. `false` means elevation was cancelled.
pub fn install_drivers(tx: Sender<Event>, storage_root: PathBuf, mask: bool) {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let transcript = crate::transcript::Transcript::create(
                &crate::transcript::log_dir(&storage_root),
                mask,
            )?;
            let _ = tx.send(Event::LogPath(transcript.path().to_owned()));
            let pump = crate::transcript::Pump::start(transcript, tx.clone());
            let result = match ltbox_device::driver::download_and_install() {
                Ok(()) => Ok(true),
                Err(ltbox_device::driver::DriverError::InstallCancelled) => Ok(false),
                Err(error) => Err(error.to_string()),
            };
            pump.finish()?;
            result
        }))
        .unwrap_or_else(|_| Err(lapiswitch_core::msg!("run_driver_install_crashed")));
        let _ = tx.send(Event::DriverInstalled(result));
        // Even a successful process exit is not proof the driver is present.
        drivers(tx);
    });
}

pub struct ChannelUi {
    pub tx: Sender<Event>,
    wait_control: WaitControl,
    phase: lapiswitch_core::recovery_flow::Phase,
}
impl ChannelUi {
    fn confirm_edl_start(&mut self) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Event::ConfirmEdlStart(tx))
            .map_err(|_| lapiswitch_core::msg!("run_edl_prompt_unavailable"))?;
        match rx.recv() {
            Ok(true) => Ok(()),
            _ => Err(lapiswitch_core::msg!("run_edl_start_cancelled")),
        }
    }
    /// Offers a refused ABL's replacement: `reason` says why the installed one
    /// was refused (or why a previous pick was rejected). `Some(path)` is the
    /// file the user picked; `None` stops the run.
    fn choose_bootloader(&mut self, reason: String) -> Result<Option<PathBuf>, String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Event::ChooseBootloader(reason, tx))
            .map_err(|_| lapiswitch_core::msg!("run_bootloader_prompt_unavailable"))?;
        // Closing the prompt stops the run; it does not pick a file.
        match rx.recv() {
            Ok(choice) => Ok(choice),
            Err(_) => Ok(None),
        }
    }
    fn new(tx: Sender<Event>, wait_control: WaitControl) -> Self {
        Self {
            tx,
            wait_control,
            phase: lapiswitch_core::recovery_flow::Phase::Preflight,
        }
    }
}
impl lapiswitch_core::recovery_flow::Ui for ChannelUi {
    fn phase(&mut self, phase: lapiswitch_core::recovery_flow::Phase) {
        self.wait_control.finish_wait();
        self.phase = phase;
        let _ = self.tx.send(Event::RecoveryWait(None));
        let _ = self.tx.send(Event::RecoveryPhase(phase));
    }
    fn confirm_rollback_reset(
        &mut self,
        downgrades: &[lapiswitch_core::rollback::Downgrade],
    ) -> Result<bool, String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Event::ConfirmRollbackReset(
                lapiswitch_core::rollback::describe(downgrades),
                tx,
            ))
            .map_err(|_| lapiswitch_core::msg!("run_rollback_prompt_unavailable"))?;
        // Closing the prompt is neither consent to reset nor to restore.
        rx.recv()
            .map_err(|_| lapiswitch_core::msg!("run_rollback_prompt_closed"))
    }
    fn edit_deviceinfo(
        &mut self,
        layout: map::Layout,
        before: &[u8],
    ) -> Result<Option<EditRequest>, String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Event::EditDeviceInfo(layout, before.to_vec(), tx))
            .map_err(|_| lapiswitch_core::msg!("run_editor_unavailable"))?;
        // Closing the editor is neither an edit nor a request to restore.
        rx.recv()
            .map_err(|_| lapiswitch_core::msg!("run_editor_closed"))
    }
    fn confirm(
        &mut self,
        transition: lapiswitch_core::recovery_flow::Transition,
    ) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Event::ConfirmRecoveryReboot(transition, tx))
            .map_err(|_| lapiswitch_core::msg!("run_prompt_unavailable"))?;
        rx.recv()
            .map_err(|_| lapiswitch_core::msg!("run_reboot_cancelled"))
    }
    fn dumped(&mut self, folder: &Path) {
        let _ = self.tx.send(Event::Dumped(folder.to_owned()));
    }
    fn status(&mut self, text: &str, waiting: bool) {
        let ticket = if waiting {
            self.wait_control.begin(self.phase)
        } else {
            self.wait_control.finish_wait();
            None
        };
        let _ = self.tx.send(Event::RecoveryWait(ticket));
        let _ = self.tx.send(Event::RecoveryStatus(text.into()));
    }
    fn cancelled(&self) -> bool {
        self.wait_control.stopped()
    }
    fn finish_wait(&mut self) -> bool {
        let result = self.wait_control.finish_wait();
        let _ = self.tx.send(Event::RecoveryWait(None));
        result
    }
}
pub fn launch(request: Request, tx: Sender<Event>) {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(request, &tx)))
            .unwrap_or_else(|_| Err(lapiswitch_core::msg!("run_crashed")));
        let _ = tx.send(Event::Finished(result));
    });
}

fn partition_stage(tx: &Sender<Event>, stage: partitions::Stage, work: Step) {
    use partitions::Stage;
    let _ = tx.send(Event::Progress(match stage {
        Stage::Edl => Step::Edl,
        Stage::Partitions => work,
        Stage::Finish => Step::Finish,
    }));
}

fn run(request: Request, tx: &Sender<Event>) -> Result<Vec<String>, String> {
    // Fail before contacting hardware if the operation transcript cannot start.
    let transcript = crate::transcript::Transcript::create(&request.log_dir, request.mask_serial)?;
    let _ = tx.send(Event::LogPath(transcript.path().to_owned()));
    let store = StateStore::new(request.state_path.clone());
    let mut log = vec![];
    let mut ui = ChannelUi::new(tx.clone(), request.wait_control.clone());
    // The monitor owns the live sink and file, and flushes even on unwinding.
    // Drop stops/joins it before Finished is sent, preserving final log events.
    let pump = crate::transcript::Pump::start(transcript, tx.clone());
    let result = (|| {
        let _lock = store.lock()?;
        match request.action {
            Action::Full {
                approved,
                rollback_mode,
                options,
                output,
            } => {
                let _ = tx.send(Event::Progress(Step::Check));
                lapiswitch_core::live!(log, "{}", lapiswitch_core::msg!("run_recheck_firmware"));
                let firmware = check_firmware(&approved.image_dir, Some(approved.region))
                    .map_err(|e| e.to_string())?;
                confirm_approval(&approved, &firmware)?;
                firmware.device.write_layout()?;
                let builder = BackupBuilder::create(
                    &output,
                    RunRequest::Convert {
                        target: firmware.region,
                        rollback_mode,
                    },
                    Some(firmware.device),
                )?;
                let state = RunState::convert(&firmware, rollback_mode, options, builder.path())?;
                start_new(
                    state,
                    builder,
                    Some(firmware),
                    &request.state_path,
                    &store,
                    tx,
                    &mut ui,
                    &mut log,
                )
            }
            Action::Edit {
                device,
                loader,
                output,
                bootloader,
            } => {
                let _ = tx.send(Event::Progress(Step::Check));
                if !loader.is_file() {
                    return Err(lapiswitch_core::msg!(
                        "run_loader_missing",
                        loader = loader.display()
                    ));
                }
                if let Some(device) = device {
                    device.write_layout()?;
                }
                let kind = match bootloader {
                    Some(unlock) => RunRequest::Bootloader { unlock },
                    None => RunRequest::Edit,
                };
                let builder = BackupBuilder::create(&output, kind, device)?;
                let state = match bootloader {
                    Some(unlock) => RunState::bootloader(device, &loader, builder.path(), unlock)?,
                    None => RunState::edit(device, &loader, builder.path())?,
                };
                start_new(
                    state,
                    builder,
                    None,
                    &request.state_path,
                    &store,
                    tx,
                    &mut ui,
                    &mut log,
                )
            }
            Action::Dump {
                device,
                loader,
                output,
                dump_root,
            } => {
                let _ = tx.send(Event::Progress(Step::Check));
                if !loader.is_file() {
                    return Err(lapiswitch_core::msg!(
                        "run_loader_missing",
                        loader = loader.display()
                    ));
                }
                let builder = BackupBuilder::create(&output, RunRequest::Dump, device)?;
                let state = RunState::dump(device, &loader, builder.path(), &dump_root)?;
                start_new(
                    state,
                    builder,
                    None,
                    &request.state_path,
                    &store,
                    tx,
                    &mut ui,
                    &mut log,
                )
            }
            Action::Simple { folder } => {
                use simple_flash::Stage;
                let _ = tx.send(Event::Progress(Step::Check));
                refuse_unfinished(&request.state_path)?;
                let package =
                    simple_flash::open_package(&folder, &mut log).map_err(|e| e.to_string())?;
                // Nothing is read from the device; only the adapter needs a
                // scratch folder.
                let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
                let mut device = NativeDevice::new(scratch.path())?;
                simple_flash::run(
                    &mut device,
                    &package,
                    &mut |stage| {
                        let _ = tx.send(Event::Progress(match stage {
                            Stage::Edl => Step::Edl,
                            Stage::Firmware => Step::Firmware,
                            Stage::Finish => Step::Finish,
                        }));
                    },
                    &mut log,
                )
            }
            Action::PartitionDump {
                loader,
                partitions,
                dump_root,
            } => {
                let _ = tx.send(Event::Progress(Step::Check));
                refuse_unfinished(&request.state_path)?;
                let seconds = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .as_secs();
                let folder = dump_root.join(format!("Partition_Dump_{seconds}"));
                std::fs::create_dir_all(&folder)
                    .map_err(|error| format!("{}: {error}", folder.display()))?;
                let _ = tx.send(Event::Dumped(folder.clone()));
                let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
                partitions::dump(
                    &mut NativeDevice::new(scratch.path())?,
                    &loader,
                    &partitions,
                    &folder,
                    &mut |stage| partition_stage(tx, stage, Step::DumpPartitions),
                    &mut |done, total| {
                        let _ = tx.send(Event::Transferred(done, total));
                    },
                    &mut log,
                )
            }
            Action::PartitionFlash { loader, changes } => {
                let _ = tx.send(Event::Progress(Step::Check));
                refuse_unfinished(&request.state_path)?;
                let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
                partitions::apply(
                    &mut NativeDevice::new(scratch.path())?,
                    &loader,
                    &changes,
                    &mut |stage| partition_stage(tx, stage, Step::WritePartitions),
                    &mut log,
                )
            }
            Action::Resume => {
                let mut state = store
                    .load()?
                    .ok_or(lapiswitch_core::msg!("run_no_saved_run"))?;
                let phase = state.recovery.phase;
                let _ = tx.send(Event::RecoveryPhase(phase));
                let _ = tx.send(Event::RecoveryStatus(lapiswitch_core::msg!(
                    "run_resume_verifying"
                )));
                let backup = VerifiedBackup::open(&state.backup_dir)?;
                if matches!(
                    phase,
                    lapiswitch_core::recovery_flow::Phase::Staging
                        | lapiswitch_core::recovery_flow::Phase::Restored
                        | lapiswitch_core::recovery_flow::Phase::Done
                        | lapiswitch_core::recovery_flow::Phase::Preflight
                        | lapiswitch_core::recovery_flow::Phase::BackedUp
                ) {
                    return Err(lapiswitch_core::msg!("run_resume_not_possible"));
                }
                let firmware = match &state.firmware {
                    Some(binding) => Some(
                        check_firmware(&binding.firmware_dir, Some(binding.region))
                            .map_err(|e| e.to_string())?,
                    ),
                    None => None,
                };
                state.verify_binding(&backup, firmware.as_ref())?;
                let _ = tx.send(Event::Backup(backup.path().to_owned()));
                let mut native = NativeDevice::new(backup.path())?;
                let mut device = if phase == lapiswitch_core::recovery_flow::Phase::Staged {
                    native.ensure_single_target()?;
                    if native.detect()? != Connection::Edl {
                        return Err(lapiswitch_core::msg!("run_resume_connect_edl"));
                    }
                    let session = native.open_edl(state.loader_path(), &mut log)?;
                    NativeWorkflow::from_stage(NativeStage::new(native, session))
                } else {
                    NativeWorkflow::disconnected(native)
                };
                lapiswitch_core::recovery_flow::finish(
                    &mut device,
                    &backup,
                    firmware,
                    &mut state,
                    &store,
                    &mut ui,
                    &mut log,
                )?;
                Ok(state.warnings)
            }
            Action::Restore { backup, loader } => {
                let _ = tx.send(Event::Progress(Step::Check));
                let backup = VerifiedBackup::open(&backup)?;
                // A selected backup must not bypass an unrelated interrupted run.
                if let Ok(Some(state)) = store.load() {
                    let incomplete = backup::transaction_stage_in(&state.backup_dir)
                        .map(|transaction| {
                            state.resume_action(transaction) != ResumeAction::Restart
                        })
                        .unwrap_or(true);
                    if incomplete
                        && state.backup_dir.canonicalize().map_err(|e| e.to_string())?
                            != backup.path().canonicalize().map_err(|e| e.to_string())?
                    {
                        return Err(lapiswitch_core::msg!("run_restore_pending_first"));
                    }
                }
                if let Some(state) = store.load()?
                    && state.backup_dir.canonicalize().map_err(|e| e.to_string())?
                        == backup.path().canonicalize().map_err(|e| e.to_string())?
                {
                    lapiswitch_core::recovery_flow::ensure_restorable(state.recovery.phase)?;
                }
                let mut device = NativeDevice::new(backup.path())?;
                device.ensure_single_target()?;
                let connection = device.detect()?;
                let _ = tx.send(Event::Backup(backup.path().to_owned()));
                if connection == Connection::Adb {
                    // Already in TWRP: DeviceInfo is read and judged there.
                    // Detection claimed the ADB interface; release it so the
                    // TWRP session can open it.
                    drop(device);
                    let _ = tx.send(Event::Progress(Step::Twrp));
                    let mut recovery = lapiswitch_core::recovery_flow::native::Recovery::wait(
                        &backup, &mut ui, &mut log,
                    )?;
                    let mut device =
                        NativeWorkflow::disconnected(NativeDevice::new(backup.path())?);
                    let mut warnings = lapiswitch_core::recovery_flow::restore::run_from_twrp(
                        &mut device,
                        &mut recovery,
                        &backup,
                        &loader,
                        &mut SystemClock::default(),
                        &mut ui,
                        &mut log,
                    )?;
                    let _ = tx.send(Event::Progress(Step::Finish));
                    archive_restored(&store, &backup, &mut warnings, &mut log);
                    return Ok(warnings);
                }
                if connection != Connection::Edl {
                    return Err(lapiswitch_core::msg!("run_restore_connect"));
                }
                let assessment = lapiswitch_core::recovery_flow::restore::preflight(&backup)?;
                lapiswitch_core::live!(
                    log,
                    "{}",
                    lapiswitch_core::msg!(
                        "run_restore_assessment",
                        assessment = format!("{:?}", assessment)
                    )
                );
                let twrp = if assessment.needs_twrp() {
                    Some(lapiswitch_core::recovery_asset::acquire(
                        backup.device(),
                        &request
                            .state_path
                            .parent()
                            .ok_or(lapiswitch_core::msg!("run_no_cache_path"))?
                            .join("cache/twrp"),
                        &mut log,
                    )?)
                } else {
                    None
                };
                let _ = tx.send(Event::Progress(Step::Edl));
                let session = device.open_edl(&loader, &mut log)?;
                let mut device = NativeWorkflow::from_stage(NativeStage::new(device, session));
                let _ = tx.send(Event::Progress(Step::Originals));
                let mut warnings = lapiswitch_core::recovery_flow::restore::run(
                    &mut device,
                    &backup,
                    &loader,
                    twrp.as_deref(),
                    &mut lapiswitch_core::recovery_flow::restore::NativeConnector,
                    &mut SystemClock::default(),
                    &mut ui,
                    &mut log,
                )?;
                let _ = tx.send(Event::Progress(Step::Finish));
                archive_restored(&store, &backup, &mut warnings, &mut log);
                Ok(warnings)
            }
        }
    })();
    match &result {
        Ok(warnings) => {
            lapiswitch_core::live!(log, "{}", lapiswitch_core::msg!("run_done"));
            for w in warnings {
                lapiswitch_core::live!(log, "{}", lapiswitch_core::msg!("run_warning", w = w));
            }
        }
        Err(error) => lapiswitch_core::live!(
            log,
            "{}",
            lapiswitch_core::msg!("run_stopped", error = error)
        ),
    }
    pump.finish()?;
    result
}

/// Moves the run restored from this backup into the history.
fn archive_restored(
    store: &StateStore,
    backup: &VerifiedBackup,
    warnings: &mut Vec<String>,
    log: &mut Vec<String>,
) {
    match store.archive_restored(backup) {
        Ok(Some(path)) => lapiswitch_core::live!(
            log,
            "{}",
            lapiswitch_core::msg!("core_restored_run_archived", path = path.display())
        ),
        Ok(None) => {}
        Err(error) => warnings.push(lapiswitch_core::msg!(
            "core_restored_archive_failed",
            error = error
        )),
    }
}

fn acquire_twrp(
    device: Device,
    state_path: &Path,
    tx: &Sender<Event>,
    log: &mut Vec<String>,
) -> Result<PathBuf, String> {
    let _ = tx.send(Event::RecoveryStatus(lapiswitch_core::msg!(
        "run_preparing_twrp",
        device = device
    )));
    lapiswitch_core::recovery_asset::acquire(
        device,
        &state_path
            .parent()
            .ok_or(lapiswitch_core::msg!("run_no_cache_path"))?
            .join("cache/twrp"),
        log,
    )
}

/// Shared by conversions and edits: S1-S3, TWRP staging and the finish.
#[allow(clippy::too_many_arguments)]
fn start_new(
    mut state: RunState,
    builder: BackupBuilder,
    firmware: Option<FirmwareReport>,
    state_path: &Path,
    store: &StateStore,
    tx: &Sender<Event>,
    ui: &mut ChannelUi,
    log: &mut Vec<String>,
) -> Result<Vec<String>, String> {
    store.begin(&state)?;
    // Download TWRP before touching the device when the device is known; an
    // edit started in EDL learns its device at S1.
    let mut twrp = match state.device {
        Some(device) => Some(acquire_twrp(device, state_path, tx, log)?),
        None => None,
    };
    let _ = tx.send(Event::Backup(builder.path().to_owned()));
    let _ = tx.send(Event::Progress(Step::Device));
    let _ = tx.send(Event::RecoveryStatus(lapiswitch_core::msg!(
        "run_checking_device"
    )));
    let mut device = NativeDevice::new(builder.path())?;
    let loader = state.loader_path().to_path_buf();
    let prepared = lapiswitch_core::prepare::prepare_with_confirmation(
        &mut device,
        state.device,
        &loader,
        &mut |raw| builder.save_identity(raw),
        &mut || ui.confirm_edl_start(),
        log,
    )
    .map_err(|e| e.to_string())?;
    // An edit started in EDL learns its device only now.
    if state.request != RunRequest::Dump {
        prepared.report.device.write_layout()?;
    }
    let twrp = match twrp.take() {
        Some(twrp) => twrp,
        None => acquire_twrp(prepared.report.device, state_path, tx, log)?,
    };
    let mut stage = NativeStage::new(device, prepared.session);
    let _ = tx.send(Event::Progress(Step::Backup));
    let _ = tx.send(Event::RecoveryStatus(lapiswitch_core::msg!(
        "run_backing_up"
    )));
    let device = prepared.report.device;
    let backup = {
        // A refused ABL lets the user pick a compatible, vulnerable replacement
        // to flash onto the active slot; an invalid pick re-prompts, and no
        // file (the prompt closed) stops the run.
        let mut choose_abl = |reason: String| -> Result<Option<Vec<u8>>, String> {
            let mut message = reason;
            loop {
                match ui.choose_bootloader(message.clone())? {
                    None => return Ok(None),
                    Some(path) => match read_user_abl(&path) {
                        Err(error) => message = error,
                        Ok(bytes) => match stage1::validate_user_abl(&bytes, device) {
                            Ok(()) => return Ok(Some(bytes)),
                            Err(error) => message = error,
                        },
                    },
                }
            }
        };
        stage1::take_backup(&mut stage, &prepared.report, builder, &mut choose_abl, log)?
    };
    state.bind_backup(&backup)?;
    lapiswitch_core::recovery_flow::checkpoint(
        &mut state,
        store,
        lapiswitch_core::recovery_flow::Phase::BackedUp,
    )?;
    let _ = tx.send(Event::Progress(Step::StageRecovery));
    let _ = tx.send(Event::RecoveryStatus(lapiswitch_core::msg!("run_staging")));
    lapiswitch_core::recovery_flow::stage(&mut stage, &backup, &twrp, &mut state, store, log)?;
    let mut device = NativeWorkflow::from_stage(stage);
    lapiswitch_core::recovery_flow::finish(
        &mut device,
        &backup,
        firmware,
        &mut state,
        store,
        ui,
        log,
    )?;
    Ok(state.warnings)
}

pub const POLL_INTERVAL: Duration = Duration::from_millis(400);

/// Reads a user-picked ABL file, refusing one far too large to be an ABL
/// before it is loaded; the core validates the contents.
fn read_user_abl(path: &std::path::Path) -> Result<Vec<u8>, String> {
    const LIMIT: u64 = 256 * 1024 * 1024;
    let len = std::fs::metadata(path)
        .map_err(|error| error.to_string())?
        .len();
    if len > LIMIT {
        return Err(lapiswitch_core::msg!("core_user_abl_too_large"));
    }
    std::fs::read(path).map_err(|error| error.to_string())
}

fn confirm_approval(approved: &FirmwareReport, current: &FirmwareReport) -> Result<(), String> {
    if approved.fingerprint != current.fingerprint
        || approved.indices != current.indices
        || approved.key_class != current.key_class
        || approved.region != current.region
        || approved.loader != current.loader
        || approved.raw_xmls != current.raw_xmls
        || approved.patch_xmls != current.patch_xmls
        || approved.missing_images != current.missing_images
    {
        Err(lapiswitch_core::msg!("run_firmware_changed"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_wait_events_follow_phase_and_retire_before_writes() {
        use lapiswitch_core::recovery_flow::{Phase, Ui};
        let (tx, events) = mpsc::channel();

        let control = WaitControl::default();
        let mut ui = ChannelUi::new(tx, control.clone());
        for (phase, text, waiting) in [
            (Phase::RecoveryWaiting, "TWRP wait", true),
            (Phase::Planned, "DeviceInfo write", false),
            (Phase::EdlWaiting, "EDL wait", true),
        ] {
            Ui::phase(&mut ui, phase);
            assert!(matches!(events.recv().unwrap(), Event::RecoveryWait(None)));
            assert!(
                matches!(events.recv().unwrap(), Event::RecoveryPhase(value) if value == phase)
            );
            Ui::status(&mut ui, text, waiting);
            let Event::RecoveryWait(ticket) = events.recv().unwrap() else {
                panic!("expected wait event")
            };
            assert_eq!(ticket.map(|t| t.phase), waiting.then_some(phase));
            assert!(
                matches!(events.recv().unwrap(), Event::RecoveryStatus(value) if value == text)
            );
            assert!(!Ui::cancelled(&ui));
            assert!(Ui::finish_wait(&mut ui));
            assert!(matches!(events.recv().unwrap(), Event::RecoveryWait(None)));
            if let Some(ticket) = ticket {
                assert!(!control.request_stop(ticket));
            }
        }
    }
    #[test]
    fn accepted_gui_stop_reaches_worker_and_cannot_be_cleared_by_handoff() {
        use lapiswitch_core::recovery_flow::{Phase, Ui};
        for phase in [Phase::RecoveryWaiting, Phase::EdlWaiting] {
            let (tx, _events) = mpsc::channel();

            let control = WaitControl::default();
            let mut ui = ChannelUi::new(tx, control.clone());
            Ui::phase(&mut ui, phase);
            Ui::status(&mut ui, "waiting", true);
            let ticket = control
                .begin_at(phase, std::time::Instant::now() - Duration::from_secs(31))
                .unwrap();
            assert!(control.request_stop(ticket));
            assert!(Ui::cancelled(&ui));
            assert!(!Ui::finish_wait(&mut ui));
            Ui::status(&mut ui, "handoff", false);
            Ui::phase(&mut ui, Phase::Planned);
            assert!(Ui::cancelled(&ui));
            assert!(!Ui::finish_wait(&mut ui));
        }
    }
    #[test]
    fn firmware_must_still_match_the_reviewed_build_before_device_work() {
        let approved = FirmwareReport {
            device: lapiswitch_core::device::Device::find("TB520FU").unwrap(),
            image_dir: "demo".into(),
            loader: "demo/loader.melf".into(),
            region: Region::Row,
            fingerprint: "Lenovo/TB520FU_ROW/approved".into(),
            key_class: lapiswitch_core::avb_info::KeyClass::Lenovo,
            indices: lapiswitch_core::rollback::RollbackIndices {
                boot: 10,
                vbmeta_system: 10,
            },
            raw_xmls: vec![],
            patch_xmls: vec![],
            decrypted: 0,
            missing_images: vec![],
            lun4_gpt_in_package: true,
        };
        assert!(confirm_approval(&approved, &approved).is_ok());
        let mut replaced = approved.clone();
        replaced.fingerprint = "Lenovo/TB520FU_ROW/replaced".into();
        assert!(confirm_approval(&approved, &replaced).is_err());
        replaced = approved.clone();
        replaced.indices.boot += 1;
        assert!(confirm_approval(&approved, &replaced).is_err());
        replaced = approved.clone();
        replaced.raw_xmls.push("new.xml".into());
        assert!(confirm_approval(&approved, &replaced).is_err());
    }
    #[test]
    fn startup_without_saved_state_needs_no_device() {
        let dir = tempfile::tempdir().unwrap();
        assert!(pending(&dir.path().join("state.json")).unwrap().is_none());
    }
}

#[cfg(test)]
mod edl_start_tests {
    use super::*;
    #[test]
    fn interrupted_staging_is_recovery_only_and_does_not_modify_saved_evidence() {
        use lapiswitch_core::{
            deviceinfo::RollbackMode,
            recovery_flow::{Phase, Progress},
            rollback::RollbackIndices,
            slot::Slot,
            state::{Request, STATE_VERSION, Stage},
        };
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::new(dir.path().join("state.json"));
        let state = RunState {
            version: STATE_VERSION,
            recovery: Progress {
                phase: Phase::Staging,
                attempt: None,
            },
            run_id: "staging-test".into(),
            stage: Stage::S4,
            device: Device::find("TB520FU"),
            request: Request::Convert {
                target: Region::Row,
                rollback_mode: RollbackMode::Reset,
            },
            loader: lapiswitch_core::state::SealedFile {
                path: dir.path().join("loader.melf"),
                size: 0,
                sha256: String::new(),
            },
            firmware: Some(lapiswitch_core::state::FirmwareBinding {
                region: Region::Row,
                firmware_dir: dir.path().join("missing-firmware"),
                fingerprint: "synthetic".into(),
                indices: RollbackIndices {
                    boot: 0,
                    vbmeta_system: 0,
                },
                files: vec![],
            }),
            options: FlashOptions::new(None).unwrap(),
            backup_dir: dir.path().to_owned(),
            backup_sha256: None,
            slot: Some(Slot::A),
            persist_fingerprint: None,
            warnings: vec![],
            dump_root: None,
        };
        store.save(&state).unwrap();
        let journal = dir.path().join("transaction.json");
        std::fs::write(
            &journal,
            br#"{"version":1,"stage":"BOOT_WRITING","recorded_at":"synthetic"}"#,
        )
        .unwrap();
        let before = std::fs::read(store.path()).unwrap();
        let journal_before = std::fs::read(&journal).unwrap();
        let interrupted = pending(store.path()).unwrap().unwrap();
        assert_eq!(interrupted.action, ResumeAction::Recovery);
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
        assert_eq!(std::fs::read(journal).unwrap(), journal_before);
    }
    #[test]
    fn edl_start_never_proceeds_without_a_positive_response() {
        for response in [None, Some(false), Some(true)] {
            let (tx, events) = mpsc::channel();

            let join = std::thread::spawn(move || {
                ChannelUi::new(tx, WaitControl::default()).confirm_edl_start()
            });
            let Event::ConfirmEdlStart(tx) = events.recv_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("confirmation missing")
            };
            assert!(!join.is_finished());
            if let Some(answer) = response {
                tx.send(answer).unwrap();
            }
            drop(tx);
            assert_eq!(join.join().unwrap().is_ok(), response == Some(true));
        }
    }
}
