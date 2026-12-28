//! S3: verified original backups. Staging, DeviceInfo and original
//! restoration continue in `recovery_flow`.

use std::path::Path;

use crate::live;

use crate::avb_info::AvbSummary;
use crate::backup::{self, BackupBuilder, VerifiedBackup};
use crate::device::Device;
use crate::prepare::{Connection, PrepareReport};
use crate::slot::Slot;
use crate::storage::{self, Partition};

pub mod native;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    System,
    Edl,
}

/// All transfers use explicit frozen coordinates, including restoration when
/// the on-device GPT is missing entries or its write failed part-way through.
pub trait StageIo {
    fn ensure_single_target(&mut self) -> Result<(), String>;
    fn read_avb(
        &mut self,
        partition: &str,
        log: &mut Vec<String>,
    ) -> Result<Option<AvbSummary>, String>;
    /// Reads one of the fixed ABL partitions (`abl_a` / `abl_b`); `None` when
    /// the partition does not exist, `Err` for transport or I/O failures.
    fn read_abl(
        &mut self,
        partition: &str,
        log: &mut Vec<String>,
    ) -> Result<Option<Vec<u8>>, String>;
    fn scan(&mut self, log: &mut Vec<String>) -> Result<Vec<Partition>, String>;
    fn validate_snapshot(&mut self, snapshot: &[Partition]) -> Result<(), String>;
    /// A scan omission alone cannot establish absence; only a definitive
    /// PartitionNotFound from a direct read may confirm missing proinfo.
    fn confirm_proinfo_absent(&mut self, log: &mut Vec<String>) -> Result<(), String>;
    fn dump_at(
        &mut self,
        part: &Partition,
        output: &Path,
        log: &mut Vec<String>,
    ) -> Result<(), String>;
    fn write_at(
        &mut self,
        part: &Partition,
        image: &Path,
        log: &mut Vec<String>,
    ) -> Result<(), String>;
    fn reset(&mut self, mode: ResetMode, log: &mut Vec<String>) -> Result<(), String>;
}

fn identify<D: StageIo>(
    device: &mut D,
    expected: Device,
    slot: Slot,
    log: &mut Vec<String>,
) -> Result<(String, String), String> {
    let a = device.read_avb("vbmeta_system_a", log)?;
    let b = device.read_avb("vbmeta_system_b", log)?;
    let active = if slot == Slot::A { a } else { b };
    let active = active.ok_or(crate::msg!("core_stage1_vbmeta_unread"))?;
    active
        .build_fingerprint()
        .filter(|fp| Device::identify(fp) == Some(expected))
        .ok_or_else(|| crate::msg!("core_stage1_model_unconfirmed", expected = expected))?;
    let fingerprint = active.version_fingerprint().unwrap_or_default();
    Ok((fingerprint, format!("{:?}", active.key_class())))
}

/// The active-slot ABL after reading and judging it at S3.
enum AblGate {
    /// The installed ABL carries the NO_AVB path; the run may proceed as is.
    Present,
    /// It does not (the message says why). A user-supplied ABL may replace it.
    Refused(String),
}

/// The byte size limit for a user-supplied ABL, matching LTBox's input cap.
const USER_ABL_LIMIT: usize = 256 * 1024 * 1024;

/// Reads the active-slot ABL and judges whether it carries the unsigned NO_AVB
/// fallback path (CVE-2026-24090, LTBox's byte-signature check). The original
/// bytes are returned on every readable outcome so the backup can keep them; an
/// ABL that cannot be read at all is a hard error, since without the original
/// it could never be restored. A readable-but-unqualified ABL is `Refused`, not
/// an error: the caller may offer a replacement.
fn read_installed_abl<D: StageIo>(
    device: &mut D,
    slot: Slot,
    log: &mut Vec<String>,
) -> Result<(Vec<u8>, AblGate), String> {
    let partition = format!("abl{}", slot.suffix());
    let raw = match device.read_abl(&partition, log) {
        Ok(Some(raw)) => raw,
        Ok(None) => {
            return Err(crate::msg!(
                "core_abl_unreadable",
                slot = slot.suffix(),
                partition = partition,
                error = crate::msg!("core_abl_not_found")
            ));
        }
        Err(error) => {
            return Err(crate::msg!(
                "core_abl_unreadable",
                slot = slot.suffix(),
                partition = partition,
                error = error
            ));
        }
    };
    let gate = match crate::abl::inspect_abl(&raw) {
        Ok(crate::abl::NoAvbState::Vulnerable) => {
            live!(
                log,
                "{}",
                crate::msg!(
                    "core_s3_abl_ok",
                    slot = slot.suffix(),
                    partition = partition
                )
            );
            AblGate::Present
        }
        Ok(state) => {
            let state = match state {
                crate::abl::NoAvbState::Patched => "patched",
                _ => "not_present",
            };
            AblGate::Refused(crate::msg!(
                "core_abl_not_detected",
                slot = slot.suffix(),
                partition = partition,
                state = state
            ))
        }
        Err(error) => AblGate::Refused(crate::msg!(
            "core_abl_unanalyzable",
            slot = slot.suffix(),
            partition = partition,
            error = error
        )),
    };
    Ok((raw, gate))
}

/// Reads and judges the installed ABL, offering the user a replacement when it
/// is refused. Returns the device original (always backed up) and the optional
/// replacement to flash after the backup. A stop (`choose_abl` returned `None`)
/// is the refusal message as an error; an unreadable ABL is its own error. The
/// caller turns any error into the leave-EDL-or-reboot decision.
fn resolve_abl<D: StageIo>(
    device: &mut D,
    prepared: &PrepareReport,
    choose_abl: &mut dyn FnMut(String) -> Result<Option<Vec<u8>>, String>,
    log: &mut Vec<String>,
) -> Result<(Vec<u8>, Option<Vec<u8>>), String> {
    let (gate_abl, gate) = read_installed_abl(device, prepared.slot, log)?;
    let user_abl = match gate {
        AblGate::Present => None,
        AblGate::Refused(reason) => match choose_abl(reason.clone())? {
            Some(bytes) => Some(bytes),
            None => return Err(reason),
        },
    };
    Ok((gate_abl, user_abl))
}

/// Confirms a user-supplied ABL may replace a refused installed one: it is
/// within the size cap, carries the NO_AVB path, and names this device and no
/// other. A failure message is shown so the user can pick a different file.
pub fn validate_user_abl(raw: &[u8], device: Device) -> Result<(), String> {
    if raw.len() > USER_ABL_LIMIT {
        return Err(crate::msg!("core_user_abl_too_large"));
    }
    let pe = crate::abl::linuxloader_pe(raw)
        .map_err(|error| crate::msg!("core_user_abl_unanalyzable", error = error.to_string()))?;
    match crate::abl::inspect_abl(raw) {
        Ok(crate::abl::NoAvbState::Vulnerable) => {}
        Ok(_) => return Err(crate::msg!("core_user_abl_not_vulnerable")),
        Err(error) => {
            return Err(crate::msg!(
                "core_user_abl_unanalyzable",
                error = error.to_string()
            ));
        }
    }
    if !device.abl_names(&pe) {
        return Err(crate::msg!(
            "core_user_abl_wrong_device",
            model = device.model()
        ));
    }
    Ok(())
}

/// Flashes a validated user ABL onto the active-slot ABL partition (the device
/// original is already in the backup), then reads it back and confirms the
/// NO_AVB path is now present before the run continues into TWRP.
fn flash_installed_abl<D: StageIo>(
    device: &mut D,
    abl: &Partition,
    bytes: &[u8],
    log: &mut Vec<String>,
) -> Result<(), String> {
    if bytes.len() as u64 > abl.size_bytes()? {
        return Err(crate::msg!(
            "core_user_abl_too_large_for_partition",
            partition = abl.name
        ));
    }
    let work = tempfile::tempdir().map_err(|error| error.to_string())?;
    let source = work.path().join("abl.img");
    backup::write_new(&source, bytes)?;
    device.write_at(abl, &source, log)?;
    let back = work.path().join("abl_readback.img");
    device.dump_at(abl, &back, log)?;
    let read = std::fs::read(&back).map_err(|error| error.to_string())?;
    if crate::abl::inspect_abl(&read) != Ok(crate::abl::NoAvbState::Vulnerable) {
        return Err(crate::msg!(
            "core_user_abl_flash_unverified",
            partition = abl.name
        ));
    }
    live!(
        log,
        "{}",
        crate::msg!("core_user_abl_installed", partition = abl.name)
    );
    Ok(())
}

fn dump<D: StageIo>(
    device: &mut D,
    part: &Partition,
    path: &Path,
    log: &mut Vec<String>,
) -> Result<(), String> {
    device.dump_at(part, path, log)?;
    let len = std::fs::metadata(path)
        .map_err(|error| error.to_string())?
        .len();
    if len != part.size_bytes()? {
        return Err(crate::msg!("core_stage1_dump_length", part = part.name));
    }
    Ok(())
}

/// A device whose country code lives in a dedicated partition keeps that
/// partition's original too; its location and size come from device.toml.
fn country_partition(device: Device, snapshot: &[Partition]) -> Result<Option<Partition>, String> {
    let lapiswitch_devices::Country::Oemowninfo(field) = device.country() else {
        return Ok(None);
    };
    let part = storage::find_partition(snapshot, field.partition, field.lun)?;
    if part.size_bytes()? != field.size as u64 {
        return Err(crate::msg!(
            "core_stage1_partition_size",
            partition = field.partition,
            size = field.size
        ));
    }
    Ok(Some(part.clone()))
}

/// Caller saves the ADB identity in the builder directory before S2; this
/// function checks the installed ABL for the NO_AVB path and then adds the
/// mandatory original partitions, including that active-slot ABL, to it.
pub fn take_backup<D: StageIo>(
    device: &mut D,
    prepared: &PrepareReport,
    mut builder: BackupBuilder,
    choose_abl: &mut dyn FnMut(String) -> Result<Option<Vec<u8>>, String>,
    log: &mut Vec<String>,
) -> Result<VerifiedBackup, String> {
    device.ensure_single_target()?;
    live!(log, "{}", crate::msg!("core_s3_backup_start"));
    let (fingerprint, key) = identify(device, prepared.device, prepared.slot, log)?;
    live!(log, "{}", crate::msg!("core_s3_key", key = key));
    match crate::device_version::describe(prepared.device, &fingerprint) {
        Some(version) => live!(
            log,
            "{}",
            crate::msg!(
                "core_s3_version",
                slot = prepared.slot.suffix(),
                version = version
            )
        ),
        None => live!(
            log,
            "{}",
            crate::msg!("core_s3_version_unknown", fingerprint = fingerprint)
        ),
    }
    // The ABL gate: a replacement the user supplied is flashed after the backup
    // keeps the device original. Any refusal or unreadable ABL stops the run,
    // and then nothing was written: an Android start boots Android again, an EDL
    // start stays in EDL where dropping the session leaves it.
    let (gate_abl, user_abl) = match resolve_abl(device, prepared, choose_abl, log) {
        Ok(pair) => pair,
        Err(error) => {
            if prepared.started_in == Connection::Adb
                && let Err(reset) = device.reset(ResetMode::System, log)
            {
                live!(
                    log,
                    "{}",
                    crate::msg!("core_edl_leave_failed", error = reset)
                );
            }
            return Err(error);
        }
    };
    let snapshot = device.scan(log)?;
    storage::find_partition(&snapshot, "vbmeta_a", 4)?;
    let devinfo = storage::find_partition(&snapshot, "devinfo", 4)?.clone();
    let persist = storage::find_partition(&snapshot, "persist", 0)?.clone();
    let proinfo = if snapshot.iter().any(|part| part.name == "proinfo") {
        Some(storage::find_partition(&snapshot, "proinfo", 0)?.clone())
    } else {
        device.confirm_proinfo_absent(log)?;
        None
    };
    device.validate_snapshot(&snapshot)?;
    let header = Partition {
        name: "gpt_header4".into(),
        lun: 4,
        start_sector: 0,
        num_sectors: 2,
    };
    let header_path = builder.partition_dir().join("gpt_header4.bin");
    dump(device, &header, &header_path, log)?;
    let header_bytes = std::fs::read(&header_path).map_err(|error| error.to_string())?;
    let geometry = storage::primary_geometry(&header_bytes)?;
    let gpt_path = builder.partition_dir().join("gpt_main4.bin");
    dump(device, &geometry, &gpt_path, log)?;
    let bytes = std::fs::read(&gpt_path).map_err(|error| error.to_string())?;
    let gpt = storage::validate_gpt(&bytes)?;
    // Re-read header must agree with the one used to choose the dump length.
    if bytes.get(..header_bytes.len()) != Some(header_bytes.as_slice()) {
        return Err(crate::msg!("core_gpt_header_changed_dump"));
    }
    for part in snapshot.iter().filter(|part| part.lun == 4) {
        storage::match_gpt_partition(&gpt, part)?;
    }
    // Same rule as S1: set flags must agree; blank flags keep the ADB slot.
    if gpt.active_slot(Some(prepared.slot))? != prepared.slot {
        return Err(crate::msg!("core_gpt_slot_changed_backup"));
    }
    gpt.remove_region_vbmeta(prepared.slot)
        .map_err(|error| error.to_string())?;
    builder.record("gpt_main4.bin", Some(geometry))?;
    let originals = [
        Some(devinfo),
        Some(persist),
        proinfo.clone(),
        Some(
            storage::find_partition(&snapshot, &format!("recovery{}", prepared.slot.suffix()), 4)?
                .clone(),
        ),
        Some(storage::find_partition(&snapshot, "misc", 0)?.clone()),
        country_partition(prepared.device, &snapshot)?,
        Some(
            storage::find_partition(
                &snapshot,
                &format!("vendor_boot{}", prepared.slot.suffix()),
                4,
            )?
            .clone(),
        ),
        Some(
            storage::find_partition(&snapshot, &format!("abl{}", prepared.slot.suffix()), 4)?
                .clone(),
        ),
    ];
    for part in originals.into_iter().flatten() {
        let filename = format!("{}.img", part.name);
        dump(device, &part, &builder.partition_dir().join(&filename), log)?;
        builder.record(&filename, Some(part))?;
    }
    let abl_name = format!("abl{}.img", prepared.slot.suffix());
    let (_, saved_abl) = backup::hash_file(&builder.partition_dir().join(&abl_name), None)?;
    if saved_abl != backup::digest_bytes(&gate_abl) {
        return Err(crate::msg!(
            "core_abl_backup_differs",
            partition = abl_name.trim_end_matches(".img")
        ));
    }
    if let Some(raw) = &prepared.identity {
        builder.save_identity(raw)?;
        builder.record(backup::IDENTITY_NAME, None)?;
    }
    // The device original is now safely in the backup. If the user chose a
    // replacement ABL, flash it onto the active slot before the run boots TWRP;
    // the original is restored from the backup when the run restores originals.
    let abl = (user_abl.is_some())
        .then(|| {
            storage::find_partition(&snapshot, &format!("abl{}", prepared.slot.suffix()), 4)
                .cloned()
        })
        .transpose()?;
    let backup = builder.finish(prepared, fingerprint, key, snapshot, proinfo.is_none())?;
    live!(
        log,
        "{}",
        crate::msg!("core_s3_backup_verified", backup = backup.path().display())
    );
    if let (Some(bytes), Some(abl)) = (&user_abl, &abl) {
        flash_installed_abl(device, abl, bytes, log)?;
    }
    Ok(backup)
}
