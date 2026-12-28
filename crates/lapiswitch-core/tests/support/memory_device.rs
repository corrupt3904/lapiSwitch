#![allow(dead_code)] // Shared fixtures expose paths used by different integration-test binaries.
//! In-memory UFS device: partial writes, corrupt readbacks, backup tampering
//! and recovery faults. No USB APIs or real device dumps are used.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use lapiswitch_core::avb_info::{AvbSummary, KeyClass};
use lapiswitch_core::backup::{BackupBuilder, TransactionStage, VerifiedBackup};
use lapiswitch_core::device::Device;
use lapiswitch_core::firmware::FirmwareReport;
use lapiswitch_core::gpt::SECTOR_SIZE;
use lapiswitch_core::prepare::{Connection, PrepareReport};
use lapiswitch_core::region::Region;
use lapiswitch_core::rollback::RollbackIndices;
use lapiswitch_core::slot::Slot;
use lapiswitch_core::stage1::{self, ResetMode, StageIo};
use lapiswitch_core::storage::Partition;

pub(crate) fn part(name: &str, lun: u8, start_sector: u64, num_sectors: u64) -> Partition {
    Partition {
        name: name.into(),
        lun,
        start_sector,
        num_sectors,
    }
}

pub(crate) fn gpt(parts: &[Partition]) -> Vec<u8> {
    let mut data = vec![0u8; 6 * SECTOR_SIZE];
    data[510..512].copy_from_slice(&[0x55, 0xaa]);
    for (i, p) in parts.iter().filter(|part| part.lun == 4).enumerate() {
        let at = 2 * SECTOR_SIZE + i * 128;
        data[at..at + 16].fill(0x11);
        data[at + 16..at + 32].fill(i as u8 + 1);
        data[at + 32..at + 40].copy_from_slice(&p.start_sector.to_le_bytes());
        data[at + 40..at + 48].copy_from_slice(&(p.start_sector + p.num_sectors - 1).to_le_bytes());
        for (j, code) in p.name.encode_utf16().enumerate() {
            data[at + 56 + j * 2..at + 58 + j * 2].copy_from_slice(&code.to_le_bytes());
        }
    }
    let h = SECTOR_SIZE;
    data[h..h + 8].copy_from_slice(b"EFI PART");
    data[h + 8..h + 12].copy_from_slice(&0x10000u32.to_le_bytes());
    data[h + 12..h + 16].copy_from_slice(&92u32.to_le_bytes());
    data[h + 24..h + 32].copy_from_slice(&1u64.to_le_bytes());
    data[h + 32..h + 40].copy_from_slice(&2000u64.to_le_bytes());
    data[h + 40..h + 48].copy_from_slice(&6u64.to_le_bytes());
    data[h + 48..h + 56].copy_from_slice(&1999u64.to_le_bytes());
    data[h + 56..h + 72].fill(0x42);
    data[h + 72..h + 80].copy_from_slice(&2u64.to_le_bytes());
    data[h + 80..h + 84].copy_from_slice(&96u32.to_le_bytes());
    data[h + 84..h + 88].copy_from_slice(&128u32.to_le_bytes());
    let crc = crc32fast::hash(&data[2 * SECTOR_SIZE..5 * SECTOR_SIZE]);
    data[h + 88..h + 92].copy_from_slice(&crc.to_le_bytes());
    refresh_header(&mut data);
    data
}

pub(crate) fn refresh_header(data: &mut [u8]) {
    data[SECTOR_SIZE + 16..SECTOR_SIZE + 20].fill(0);
    let crc = crc32fast::hash(&data[SECTOR_SIZE..SECTOR_SIZE + 92]);
    data[SECTOR_SIZE + 16..SECTOR_SIZE + 20].copy_from_slice(&crc.to_le_bytes());
}

pub(crate) fn tb520fu() -> Device {
    Device::find("TB520FU").unwrap()
}

pub(crate) fn firmware() -> FirmwareReport {
    FirmwareReport {
        device: tb520fu(),
        image_dir: "firmware/image".into(),
        loader: "loader.melf".into(),
        region: Region::Row,
        fingerprint: "qti/TB520FU/lapis:16/test_ROW:user/release-keys".into(),
        key_class: KeyClass::Lenovo,
        indices: RollbackIndices {
            boot: 20,
            vbmeta_system: 20,
        },
        raw_xmls: vec![],
        patch_xmls: vec![],
        decrypted: 0,
        missing_images: vec![],
        lun4_gpt_in_package: true,
    }
}

pub(crate) fn prepared(slot: Slot, mode: Connection) -> PrepareReport {
    PrepareReport {
        device: tb520fu(),
        started_in: mode,
        slot,
        device_key: None,
        identity: (mode != Connection::Edl)
            .then(|| lapiswitch_core::prepare::identity_record(tb520fu(), slot, "FAKE0001")),
    }
}

/// Minimal one-section PE32+ whose section holds the NO_AVB markers of `state`.
pub(crate) fn abl_image(state: lapiswitch_core::abl::NoAvbState) -> Vec<u8> {
    abl_image_named(state, "")
}

/// As [`abl_image`], but the PE section also carries `token` (a model or
/// codename), so the image identifies a device the way a real ABL does.
pub(crate) fn abl_image_named(state: lapiswitch_core::abl::NoAvbState, token: &str) -> Vec<u8> {
    use lapiswitch_core::abl::NoAvbState;
    let mut payload = Vec::new();
    match state {
        NoAvbState::Vulnerable => {
            payload.extend_from_slice(b"NoAVBLoadReqImage");
            payload.extend("vbmeta_a".encode_utf16().flat_map(u16::to_le_bytes));
            payload.extend_from_slice(b"LoadImageAndAuthVB2");
        }
        NoAvbState::Patched => payload.extend_from_slice(b"LoadImageAndAuthVB2"),
        NoAvbState::NotPresent => payload.extend_from_slice(b"no vb2 marker here"),
    }
    if !token.is_empty() {
        payload.push(0);
        payload.extend_from_slice(token.as_bytes());
        payload.push(0);
    }
    const PE_HEADER: usize = 0x80;
    const OPTIONAL_SIZE: usize = 0xf0;
    const HEADERS: usize = 0x200;
    let mut pe = vec![0u8; HEADERS + payload.len()];
    pe[0..2].copy_from_slice(b"MZ");
    pe[0x3c..0x40].copy_from_slice(&(PE_HEADER as u32).to_le_bytes());
    pe[PE_HEADER..PE_HEADER + 4].copy_from_slice(b"PE\0\0");
    pe[PE_HEADER + 6..PE_HEADER + 8].copy_from_slice(&1u16.to_le_bytes());
    pe[PE_HEADER + 20..PE_HEADER + 22].copy_from_slice(&(OPTIONAL_SIZE as u16).to_le_bytes());
    let optional = PE_HEADER + 24;
    pe[optional..optional + 2].copy_from_slice(&0x20bu16.to_le_bytes());
    pe[optional + 60..optional + 64].copy_from_slice(&(HEADERS as u32).to_le_bytes());
    let section = optional + OPTIONAL_SIZE;
    pe[section..section + 5].copy_from_slice(b".data");
    pe[section + 12..section + 16].copy_from_slice(&0x1000u32.to_le_bytes());
    pe[section + 16..section + 20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    pe[section + 20..section + 24].copy_from_slice(&(HEADERS as u32).to_le_bytes());
    pe[HEADERS..].copy_from_slice(&payload);
    pe
}

pub(crate) struct Fake {
    pub(crate) disk: Vec<Vec<u8>>,
    pub(crate) snapshot: Vec<Partition>,
    pub(crate) original_gpt: Vec<u8>,
    pub(crate) writes: Vec<Partition>,
    pub(crate) fail_writes: HashSet<usize>,
    pub(crate) corrupt_writes: HashSet<usize>,
    pub(crate) fail_dump: Option<String>,
    pub(crate) truncated_dump: bool,
    pub(crate) fail_absent: bool,
    pub(crate) bad_model: bool,
    pub(crate) fingerprints: std::collections::HashMap<String, String>,
    pub(crate) system_ext_fingerprints: std::collections::HashMap<String, String>,
    pub(crate) moved: bool,
    pub(crate) resets: Vec<ResetMode>,
    pub(crate) fail_reset: bool,
    pub(crate) journal: Option<PathBuf>,
    pub(crate) journal_stages: Vec<TransactionStage>,
    pub(crate) tamper_on_write: Option<PathBuf>,
    /// ABL bytes returned by `read_abl` instead of the disk contents.
    pub(crate) abl_override: std::collections::HashMap<String, Vec<u8>>,
    pub(crate) fail_abl: Option<String>,
    pub(crate) abl_missing: bool,
}

impl Fake {
    pub(crate) fn new(boot_sectors: u64, proinfo: bool) -> Self {
        let mut snapshot = vec![
            part("boot_a", 4, 100, boot_sectors),
            part("vbmeta_a", 4, 700, 1),
            part("pvmfw_a", 4, 701, 1),
            part("boot_b", 4, 800, boot_sectors),
            part("vbmeta_b", 4, 1400, 1),
            part("pvmfw_b", 4, 1401, 1),
            part("devinfo", 4, 1500, 2),
            part("persist", 0, 50, 2),
        ];
        if proinfo {
            snapshot.push(part("proinfo", 0, 60, 2));
        }
        let original_gpt = gpt(&snapshot);
        let mut disk = vec![vec![0x33; 100 * SECTOR_SIZE]; 6];
        disk[4] = vec![0x77; 2001 * SECTOR_SIZE];
        disk[4][..original_gpt.len()].copy_from_slice(&original_gpt);
        Self {
            disk,
            snapshot,
            original_gpt,
            writes: vec![],
            fail_writes: HashSet::new(),
            corrupt_writes: HashSet::new(),
            fail_dump: None,
            truncated_dump: false,
            fail_absent: false,
            bad_model: false,
            fingerprints: Default::default(),
            system_ext_fingerprints: Default::default(),
            moved: false,
            resets: vec![],
            fail_reset: false,
            journal: None,
            journal_stages: vec![],
            tamper_on_write: None,
            abl_override: Default::default(),
            fail_abl: None,
            abl_missing: false,
        }
    }

    /// The base layout plus the Recovery, misc, vendor_boot and ABL
    /// partitions every backup records; free sectors remain after
    /// vendor_boot_b. Both ABLs start as LTBox's vulnerable NO_AVB image.
    pub(crate) fn with_recovery(boot_sectors: u64, proinfo: bool) -> Self {
        let mut device = Self::new(boot_sectors, proinfo);
        device.snapshot.extend([
            part("recovery_a", 4, 1600, 2),
            part("recovery_b", 4, 1602, 2),
            part("misc", 0, 70, 2),
            part("vendor_boot_a", 4, 1700, 4),
            part("vendor_boot_b", 4, 1710, 4),
            part("abl_a", 4, 702, 4),
            part("abl_b", 4, 710, 4),
        ]);
        device.original_gpt = gpt(&device.snapshot);
        device.disk[4][..device.original_gpt.len()].copy_from_slice(&device.original_gpt);
        let vulnerable = abl_image(lapiswitch_core::abl::NoAvbState::Vulnerable);
        for name in ["abl_a", "abl_b"] {
            device.set_abl(name, &vulnerable);
        }
        device
    }

    /// Replaces the disk contents of an ABL partition (zero-padded).
    pub(crate) fn set_abl(&mut self, partition: &str, bytes: &[u8]) {
        let p = self
            .snapshot
            .iter()
            .find(|p| p.name == partition)
            .expect("ABL partition")
            .clone();
        let start = p.start_sector as usize * SECTOR_SIZE;
        let len = p.size_bytes().unwrap() as usize;
        assert!(bytes.len() <= len);
        self.disk[p.lun as usize][start..start + len].fill(0);
        self.disk[p.lun as usize][start..start + bytes.len()].copy_from_slice(bytes);
    }

    /// Requires the Recovery partitions from `with_recovery`.
    pub(crate) fn backup(&mut self, output: &Path, slot: Slot) -> VerifiedBackup {
        let builder = BackupBuilder::create(
            output,
            lapiswitch_core::state::Request::Edit,
            Some(tb520fu()),
        )
        .unwrap();
        self.journal = Some(builder.path().to_path_buf());
        stage1::take_backup(
            self,
            &prepared(slot, Connection::Adb),
            builder,
            &mut |_| Ok(None),
            &mut vec![],
        )
        .unwrap()
    }

    pub(crate) fn bytes(&self, name: &str) -> &[u8] {
        let p = self.snapshot.iter().find(|part| part.name == name).unwrap();
        &self.disk[p.lun as usize][p.start_sector as usize * SECTOR_SIZE
            ..(p.start_sector + p.num_sectors) as usize * SECTOR_SIZE]
    }
}

impl StageIo for Fake {
    fn ensure_single_target(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn read_avb(
        &mut self,
        partition: &str,
        _: &mut Vec<String>,
    ) -> Result<Option<AvbSummary>, String> {
        Ok(Some(AvbSummary {
            rollback_index: 10,
            rollback_index_location: 2,
            public_key_sha1: None,
            props: vec![(
                "com.android.build.system.fingerprint".into(),
                self.fingerprints
                    .get(partition)
                    .cloned()
                    .unwrap_or_else(|| {
                        format!(
                            "qti/{0}/{0}:16/BUILD/ZUI_17.5.10.309_260528_ROW:user/release-keys",
                            if self.bad_model { "TB323FU" } else { "TB520FU" }
                        )
                    })
                    .into_bytes(),
            )]
            .into_iter()
            .chain(self.system_ext_fingerprints.get(partition).map(|fp| {
                (
                    "com.android.build.system_ext.fingerprint".into(),
                    fp.as_bytes().to_vec(),
                )
            }))
            .collect(),
        }))
    }
    fn read_abl(
        &mut self,
        partition: &str,
        _: &mut Vec<String>,
    ) -> Result<Option<Vec<u8>>, String> {
        if let Some(error) = &self.fail_abl {
            return Err(error.clone());
        }
        if self.abl_missing {
            return Ok(None);
        }
        if let Some(bytes) = self.abl_override.get(partition) {
            return Ok(Some(bytes.clone()));
        }
        match self.snapshot.iter().find(|p| p.name == partition) {
            Some(p) => {
                let start = p.start_sector as usize * SECTOR_SIZE;
                Ok(Some(
                    self.disk[p.lun as usize][start..start + p.size_bytes()? as usize].to_vec(),
                ))
            }
            None => Ok(None),
        }
    }
    fn scan(&mut self, _: &mut Vec<String>) -> Result<Vec<Partition>, String> {
        Ok(self.snapshot.clone())
    }
    fn validate_snapshot(&mut self, _: &[Partition]) -> Result<(), String> {
        if self.moved {
            Err("layout changed".into())
        } else {
            Ok(())
        }
    }
    fn confirm_proinfo_absent(&mut self, _: &mut Vec<String>) -> Result<(), String> {
        if self.fail_absent {
            Err("proinfo transfer timeout".into())
        } else {
            Ok(())
        }
    }
    fn dump_at(&mut self, p: &Partition, output: &Path, _: &mut Vec<String>) -> Result<(), String> {
        if self.fail_dump.as_deref() == Some(p.name.as_str()) {
            return Err("read failed".into());
        }
        let start = p.start_sector as usize * SECTOR_SIZE;
        let mut bytes = self.disk[p.lun as usize][start..start + p.size_bytes()? as usize].to_vec();
        if self.truncated_dump {
            bytes.pop();
        }
        std::fs::write(output, bytes).map_err(|error| error.to_string())
    }
    fn write_at(&mut self, p: &Partition, image: &Path, _: &mut Vec<String>) -> Result<(), String> {
        if let Some(dir) = &self.journal {
            self.journal_stages.push(
                VerifiedBackup::open(dir)
                    .and_then(|backup| backup.transaction_stage())
                    .unwrap_or(TransactionStage::RecoveryRequired),
            );
        }
        let bytes = std::fs::read(image).map_err(|error| error.to_string())?;
        assert!(bytes.len() as u64 <= p.size_bytes()?);
        self.writes.push(p.clone());
        let n = self.writes.len();
        let start = p.start_sector as usize * SECTOR_SIZE;
        let count = if self.fail_writes.contains(&n) {
            bytes.len() / 2
        } else {
            bytes.len()
        };
        self.disk[p.lun as usize][start..start + count].copy_from_slice(&bytes[..count]);
        if self.corrupt_writes.contains(&n) {
            self.disk[p.lun as usize][start] ^= 1;
        }
        if let Some(path) = self.tamper_on_write.take() {
            std::fs::write(path, b"backup changed after first write").unwrap();
        }
        if self.fail_writes.contains(&n) {
            Err("partial write failure".into())
        } else {
            Ok(())
        }
    }
    fn reset(&mut self, mode: ResetMode, _: &mut Vec<String>) -> Result<(), String> {
        self.resets.push(mode);
        if self.fail_reset {
            Err("reset failed".into())
        } else {
            Ok(())
        }
    }
}
