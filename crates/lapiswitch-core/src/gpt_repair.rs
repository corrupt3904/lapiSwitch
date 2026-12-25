//! Finishes the LUN 0 GPT of a flash that was cut off just before its end.
//!
//! A package's `gpt_main0.bin` holds a placeholder disk size. It is written
//! after every image and `patch0.xml` then sets the real size. LTBox takes the
//! disk size from the GPT on the device, so a tablet cut off in between looks
//! smaller than the package and every new flash is refused. Such a tablet
//! still has the package's own GPT header; only then are the two GPT files and
//! `patch0.xml` written again, by LTBox's own flash, before the normal flash.
//!
//! LTBox reads the size once per session: reconnect after [`Repair::write`].

use std::path::{Path, PathBuf};

use ltbox_device::edl::{EdlSession, RawprogramMode, RawprogramXml};

use crate::gpt::{self, SECTOR_SIZE};
use crate::storage::Partition;

/// The sectors [`Repair::matches`] needs: the protective MBR and the header.
const HEADER_SECTORS: u64 = 2;

/// Where the device keeps its primary GPT header.
pub fn header_location() -> Partition {
    Partition {
        name: "gpt_header0".into(),
        lun: 0,
        start_sector: 0,
        num_sectors: HEADER_SECTORS,
    }
}

/// The last LUN 0 steps of a package, ready to be written on their own.
#[derive(Debug)]
pub struct Repair {
    header: Vec<u8>,
    raw: [RawprogramXml; 1],
    patch: [PathBuf; 1],
    /// Holds the GPT files next to the XML that names them.
    _dir: tempfile::TempDir,
}

impl Repair {
    /// `None` when the package has no such steps in the known form; it is
    /// then flashed as it always was.
    pub fn find(raw: &[RawprogramXml], patch: &[PathBuf]) -> Option<Self> {
        let patch = only(patch.iter().filter(|path| {
            path.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("patch0.xml"))
        }))?;
        if !patches_only_lun0(patch) {
            return None;
        }
        let dir = tempfile::tempdir().ok()?;
        let main = GptFile::copy(raw, "gpt_main0.bin", dir.path())?;
        let backup = GptFile::copy(raw, "gpt_backup0.bin", dir.path())?;
        if main.start_sector != "0" || !backup.start_sector.starts_with("NUM_DISK_SECTORS-") {
            return None;
        }
        // A header LTBox cannot read gives no disk size, so nothing is refused.
        gpt::parse_header(&main.bytes).ok()?;
        let header = header(&main.bytes)?.to_vec();
        let xml = dir.path().join("rawprogram0.xml");
        std::fs::write(
            &xml,
            format!(
                "<?xml version=\"1.0\"?>\n<data>\n{}\n{}\n</data>\n",
                main.node, backup.node
            ),
        )
        .ok()?;
        Some(Self {
            header,
            raw: [RawprogramXml::read(&xml).ok()?],
            patch: [patch.clone()],
            _dir: dir,
        })
    }

    /// Whether the device still has the package's unpatched header.
    /// `sectors` are read from [`header_location`]. The entry array is not
    /// compared: `patch0.xml` changes it before the header.
    pub fn matches(&self, sectors: &[u8]) -> bool {
        header(sectors) == Some(&self.header)
    }

    pub fn write(&self, session: &mut EdlSession) -> Result<(), String> {
        session
            .flash_rawprogram_sources(
                &self.raw,
                &self.patch,
                RawprogramMode::Verbatim,
                None,
                || {},
            )
            .map_err(|error| error.to_string())
    }
}

fn header(sectors: &[u8]) -> Option<&[u8]> {
    sectors.get(SECTOR_SIZE..HEADER_SECTORS as usize * SECTOR_SIZE)
}

fn only<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

fn patches_only_lun0(path: &Path) -> bool {
    let Ok(xml) = RawprogramXml::read(path) else {
        return false;
    };
    let Ok(doc) = xml.document() else {
        return false;
    };
    let mut luns = doc
        .descendants()
        .filter(|node| {
            node.tag_name().name().eq_ignore_ascii_case("patch")
                && node.attribute("filename") == Some("DISK")
        })
        .map(|node| node.attribute("physical_partition_number"))
        .peekable();
    luns.peek().is_some() && luns.all(|lun| lun == Some("0"))
}

struct GptFile {
    /// The package's own `<program>` element, unchanged.
    node: String,
    start_sector: String,
    bytes: Vec<u8>,
}

impl GptFile {
    fn copy(raw: &[RawprogramXml], name: &str, dir: &Path) -> Option<Self> {
        let mut found = Vec::new();
        for xml in raw {
            let doc = xml.document().ok()?;
            for node in doc.descendants().filter(|node| {
                node.tag_name().name().eq_ignore_ascii_case("program")
                    && node
                        .attribute("filename")
                        .is_some_and(|file| file.eq_ignore_ascii_case(name))
            }) {
                if node.attribute("physical_partition_number") != Some("0")
                    || node
                        .attribute("file_sector_offset")
                        .is_some_and(|offset| offset != "0")
                {
                    return None;
                }
                let source = xml.path().parent()?.join(node.attribute("filename")?);
                let bytes = std::fs::read(source).ok()?;
                std::fs::write(dir.join(node.attribute("filename")?), &bytes).ok()?;
                found.push(Self {
                    node: doc.input_text()[node.range()].to_owned(),
                    start_sector: node.attribute("start_sector")?.to_owned(),
                    bytes,
                });
            }
        }
        only(found.into_iter())
    }
}

/// Adds what to do to LTBox's refusal of a package that does not fit LUN 0.
pub fn explain(error: String) -> String {
    let too_small = ["past the end of LUN 0 ", "but LUN 0 holds only"]
        .iter()
        .any(|text| error.contains(text));
    if too_small {
        format!("{error}\n{}", crate::msg!("core_gpt_too_small"))
    } else {
        error
    }
}

/// A small package and the LUN 0 sectors a device has after each write.
#[cfg(test)]
pub(crate) mod sample {
    use super::*;

    pub(crate) const RAW: &str = r#"<?xml version="1.0"?><data>
  <program SECTOR_SIZE_IN_BYTES="4096" filename="userdata_1.img" label="userdata" num_partition_sectors="8" physical_partition_number="0" start_sector="900"/>
  <program SECTOR_SIZE_IN_BYTES="4096" file_sector_offset="0" filename="gpt_main0.bin" label="PrimaryGPT" num_partition_sectors="6" physical_partition_number="0" start_sector="0"/>
  <program SECTOR_SIZE_IN_BYTES="4096" file_sector_offset="0" filename="gpt_backup0.bin" label="BackupGPT" num_partition_sectors="5" physical_partition_number="0" start_sector="NUM_DISK_SECTORS-5."/>
</data>"#;
    pub(crate) const PATCH: &str = r#"<?xml version="1.0"?><patches>
  <patch SECTOR_SIZE_IN_BYTES="4096" byte_offset="40" filename="DISK" physical_partition_number="0" size_in_bytes="8" start_sector="2" value="NUM_DISK_SECTORS-6."/>
</patches>"#;

    /// A primary GPT whose last partition ends at `end`; zero size when it is
    /// the placeholder.
    pub(crate) fn gpt(backup_lba: u64, end: u64) -> Vec<u8> {
        let mut bytes = vec![0; 6 * SECTOR_SIZE];
        let entry = &mut bytes[2 * SECTOR_SIZE..];
        entry[..32].fill(7);
        entry[32..40].copy_from_slice(&900u64.to_le_bytes());
        entry[40..48].copy_from_slice(&end.to_le_bytes());
        let entries = crc32fast::hash(&bytes[2 * SECTOR_SIZE..3 * SECTOR_SIZE]);
        let h = &mut bytes[SECTOR_SIZE..SECTOR_SIZE + 92];
        h[..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x10000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&1u64.to_le_bytes());
        h[32..40].copy_from_slice(&backup_lba.to_le_bytes());
        h[40..48].copy_from_slice(&6u64.to_le_bytes());
        h[48..56].copy_from_slice(&(backup_lba - 5).to_le_bytes());
        h[72..80].copy_from_slice(&2u64.to_le_bytes());
        h[80..84].copy_from_slice(&32u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h[88..92].copy_from_slice(&entries.to_le_bytes());
        let crc = crc32fast::hash(h);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        bytes
    }
    pub(crate) fn placeholder() -> Vec<u8> {
        gpt(904, 899)
    }
    pub(crate) fn finished() -> Vec<u8> {
        gpt(5000, 4995)
    }

    /// Adds the LUN 0 GPT steps to an image folder.
    pub(crate) fn add_to(image: &Path) {
        std::fs::write(image.join("rawprogram_unsparse0.xml"), RAW).unwrap();
        std::fs::write(image.join("patch0.xml"), PATCH).unwrap();
        std::fs::write(image.join("gpt_main0.bin"), placeholder()).unwrap();
        std::fs::write(image.join("gpt_backup0.bin"), vec![1; 5 * SECTOR_SIZE]).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(image: &Path) -> Option<Repair> {
        let raw = RawprogramXml::read(&image.join("rawprogram_unsparse0.xml")).unwrap();
        Repair::find(&[raw], &[image.join("patch0.xml")])
    }

    fn package() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        sample::add_to(dir.path());
        dir
    }

    #[test]
    fn every_blocked_cut_matches_and_a_patched_header_does_not() {
        let dir = package();
        let repair = find(dir.path()).unwrap();
        // Cut after gpt_main0, after gpt_backup0 or after the backup's entry
        // patch: the primary GPT is the package's file.
        let mut device = sample::placeholder();
        assert!(repair.matches(&device));
        // Cut after the primary's entry patch.
        device[2 * SECTOR_SIZE + 40..2 * SECTOR_SIZE + 48].copy_from_slice(&4995u64.to_le_bytes());
        assert!(repair.matches(&device[..2 * SECTOR_SIZE]));
        // From the first header patch on, the CRC is wrong and LTBox skips
        // the size check.
        device[SECTOR_SIZE + 48..SECTOR_SIZE + 56].copy_from_slice(&4994u64.to_le_bytes());
        assert!(!repair.matches(&device));
        // A finished flash, another package, a blank disk and a short read.
        for other in [
            sample::finished(),
            sample::gpt(800, 700),
            vec![0; 2 * SECTOR_SIZE],
            vec![],
        ] {
            assert!(!repair.matches(&other));
        }
    }

    #[test]
    fn only_the_two_gpt_files_and_patch0_are_written() {
        let dir = package();
        let repair = find(dir.path()).unwrap();
        let doc = repair.raw[0].document().unwrap();
        let files: Vec<_> = doc
            .descendants()
            .filter_map(|node| node.attribute("filename"))
            .collect();
        assert_eq!(files, ["gpt_main0.bin", "gpt_backup0.bin"]);
        for file in files {
            assert_eq!(
                std::fs::read(repair.raw[0].path().with_file_name(file)).unwrap(),
                std::fs::read(dir.path().join(file)).unwrap()
            );
        }
        assert_eq!(repair.patch, [dir.path().join("patch0.xml")]);
    }

    #[test]
    fn an_unknown_package_form_is_left_to_the_normal_flash() {
        let changed = |change: &dyn Fn(&Path)| {
            let dir = package();
            change(dir.path());
            find(dir.path()).is_none()
        };
        assert!(changed(&|dir| {
            std::fs::remove_file(dir.join("gpt_main0.bin")).unwrap();
        }));
        assert!(changed(&|dir| {
            std::fs::remove_file(dir.join("gpt_backup0.bin")).unwrap();
        }));
        assert!(changed(&|dir| {
            std::fs::write(dir.join("gpt_main0.bin"), vec![0; 6 * SECTOR_SIZE]).unwrap();
        }));
        for (from, to) in [
            (
                "physical_partition_number=\"0\" start_sector=\"0\"",
                "physical_partition_number=\"4\" start_sector=\"0\"",
            ),
            ("start_sector=\"0\"", "start_sector=\"6\""),
            ("NUM_DISK_SECTORS-5.", "899"),
            ("gpt_backup0.bin", "gpt_main0.bin"),
        ] {
            assert!(sample::RAW.contains(from));
            assert!(
                changed(&|dir| {
                    let raw = sample::RAW.replace(from, to);
                    std::fs::write(dir.join("rawprogram_unsparse0.xml"), raw).unwrap();
                }),
                "{to}"
            );
        }
        for patch in [
            sample::PATCH.replace("number=\"0\"", "number=\"4\""),
            "<patches/>".into(),
            "not xml".into(),
        ] {
            assert!(changed(&|dir| std::fs::write(
                dir.join("patch0.xml"),
                &patch
            )
            .unwrap()));
        }
        let dir = package();
        let raw = RawprogramXml::read(&dir.path().join("rawprogram_unsparse0.xml")).unwrap();
        assert!(Repair::find(&[raw], &[]).is_none());
    }

    #[test]
    fn only_a_lun0_size_refusal_gets_advice() {
        // LTBox's own wording; this fails when an update changes it.
        let source = include_str!("../../../vendor/ltbox-device/src/edl/rawprogram.rs");
        assert!(source.contains("run past the end of LUN {lun} ({lun_sectors} sectors)"));
        assert!(source.contains("sectors requested but LUN {lun} holds only"));
        let advice = crate::msg!("core_gpt_too_small");
        for error in [
            "x: sectors 7235752..7235760 run past the end of LUN 0 (7235245 sectors)",
            "x: 9 sectors requested but LUN 0 holds only 5",
        ] {
            assert_eq!(explain(error.into()), format!("{error}\n{advice}"));
        }
        for error in [
            "x: sectors 5..9 run past the end of LUN 4 (7 sectors)",
            "timeout",
        ] {
            assert_eq!(explain(error.into()), error);
        }
    }

    #[test]
    #[ignore = "Set LAPISWITCH_GPT_DIR to folders (;) with a real LUN 0 rawprogram, patch0.xml and GPT files."]
    fn real_packages_have_the_known_form() {
        for dir in std::env::var("LAPISWITCH_GPT_DIR").unwrap().split(';') {
            let dir = Path::new(dir);
            let raw = [
                "rawprogram_save_persist_unsparse0.xml",
                "rawprogram_unsparse0.xml",
            ]
            .iter()
            .find_map(|name| RawprogramXml::read(&dir.join(name)).ok())
            .unwrap();
            let repair = Repair::find(&[raw], &[dir.join("patch0.xml")]).unwrap();
            assert!(repair.matches(&std::fs::read(dir.join("gpt_main0.bin")).unwrap()));
            println!("{}: ok", dir.display());
        }
    }
}
