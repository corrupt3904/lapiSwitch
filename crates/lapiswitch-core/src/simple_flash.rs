//! Simple firmware flash, ported from LTBox `workers/flash/simple.rs`: a
//! package is written as it is, like a stock flash script. The model, region,
//! rollback indices and signing keys are not checked, nothing is backed up
//! and DeviceInfo is not touched. Whether user data is erased is decided by
//! the package's own rawprogram files.

use std::io::Read;
use std::path::{Path, PathBuf};

use ltbox_device::edl::{self, RawprogramMode, RawprogramXml};

use crate::avb_info;
use crate::device::Device;
use crate::firmware::{self, FirmwareError};
use crate::gpt_repair::{self, Repair};
use crate::live;
use crate::prepare::native::NativeDevice;
use crate::prepare::{Connection, DeviceIo, PrepareError};
use crate::region::Region;

/// The flashable folder of a package and the EDL loader shipped with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub image_dir: PathBuf,
    pub loader: PathBuf,
}

/// Finds the flashable folder and its loader without writing anything.
pub fn locate(folder: &Path) -> Result<Location, FirmwareError> {
    let image_dir = firmware::resolve_image_dir(folder)?;
    if let Some(image) = firmware::find_zst(&image_dir, 0)? {
        return Err(FirmwareError::CompressedImage(image.display().to_string()));
    }
    // The model is not known here, so any supported device's loader counts.
    let mut names: Vec<&'static str> = Device::all().map(Device::loader).collect();
    names.dedup();
    let loader = names
        .iter()
        .find_map(|name| firmware::find_loader(&image_dir, name))
        .ok_or_else(|| FirmwareError::LoaderMissing(names[0], image_dir.display().to_string()))?;
    Ok(Location { image_dir, loader })
}

/// The images whose rollback index is shown, in display order.
pub const INDEXED_IMAGES: [&str; 4] = ["boot", "vbmeta_system", "recovery", "vbmeta"];

/// What the package's images say about it, for display only: a value that
/// cannot be read is `None` and never stops a simple flash.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Details {
    pub model: Option<String>,
    /// The fingerprint's incremental, shown when [`find_build_number`] finds
    /// no full build number.
    pub build: Option<String>,
    pub region: Option<Region>,
    /// In the order of [`INDEXED_IMAGES`].
    pub rollback: Rollback,
}

/// A rollback index for each of [`INDEXED_IMAGES`].
pub type Rollback = [Option<u64>; 4];

/// The rollback indices of a package's images, for display only.
pub fn read_rollback(image_dir: &Path) -> Rollback {
    INDEXED_IMAGES.map(|name| {
        avb_info::read_avb(&image_dir.join(format!("{name}.img")))
            .ok()
            .map(|avb| avb.rollback_index)
    })
}

/// Reads the package's images; the device is not contacted.
pub fn read_details(image_dir: &Path) -> Details {
    let read = |name: &str| avb_info::read_avb(&image_dir.join(format!("{name}.img"))).ok();
    let images = INDEXED_IMAGES.map(read);
    let fingerprint = images[1].as_ref().and_then(|avb| avb.build_fingerprint());
    let fingerprint = fingerprint.as_deref();
    let device = fingerprint.and_then(Device::identify);
    let region = std::fs::read(image_dir.join("vendor_boot.img"))
        .ok()
        .and_then(|image| {
            // Without a known model, any device's region marker may fit.
            Device::all()
                .filter(|known| device.is_none_or(|device| device == *known))
                .find_map(|known| crate::vendor_boot::region(known.region_marker(), &image).ok())
        });
    Details {
        model: device
            .map(|device| device.model().to_owned())
            .or_else(|| fingerprint.and_then(|text| fingerprint_part(text, 1))),
        build: fingerprint.and_then(|text| fingerprint_part(text, 4)),
        region,
        rollback: images.map(|avb| avb.map(|avb| avb.rollback_index)),
    }
}

/// Lenovo's full build number, as OTA queries use it, e.g.
/// `TB522FU_CN_OPEN_USER_Q00012.0_A16_ZUXOS_2.0.13.057_ST_260702`.
const BUILD_NUMBER: &str = r"(?-u)TB[A-Z0-9]+_[A-Z0-9]+_OPEN_USER_Q[0-9]+(?:\.[0-9]+)?_[A-Z0-9]+_[A-Z0-9]+_[0-9]+(?:\.[0-9]+){2,}_ST_[0-9]{6}";

/// Finds the full build number in the package's `super*.img` files. They hold
/// gigabytes, so the search ends at the first match and when `stop` is true.
pub fn find_build_number(image_dir: &Path, stop: &dyn Fn() -> bool) -> Option<String> {
    let mut images: Vec<(u32, PathBuf)> = std::fs::read_dir(image_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let part = name.strip_prefix("super")?.strip_suffix(".img")?;
            let number = match part {
                "" => 0,
                _ => part.strip_prefix('_')?.parse().ok()?,
            };
            Some((number, entry.path()))
        })
        .collect();
    images.sort();
    let pattern = regex::bytes::Regex::new(BUILD_NUMBER).expect("build number pattern");
    images.iter().find_map(|(_, path)| {
        let file = std::fs::File::open(path).ok()?;
        search(file, &pattern, 8 * 1024 * 1024, stop)
    })
}

/// Searches a stream in blocks, keeping enough of each block's end for a
/// match that crosses into the next one.
fn search(
    mut source: impl Read,
    pattern: &regex::bytes::Regex,
    block: usize,
    stop: &dyn Fn() -> bool,
) -> Option<String> {
    const KEEP: usize = 256;
    let mut buffer = vec![0; KEEP + block];
    let mut kept = 0;
    while !stop() {
        let read = source.read(&mut buffer[kept..]).ok().filter(|n| *n > 0)?;
        let filled = kept + read;
        if let Some(found) = pattern.find(&buffer[..filled]) {
            return Some(String::from_utf8_lossy(found.as_bytes()).into_owned());
        }
        let start = filled.saturating_sub(KEEP);
        buffer.copy_within(start..filled, 0);
        kept = filled - start;
    }
    None
}

/// A part of `brand/product/device:release/id/incremental:type/tags`.
fn fingerprint_part(fingerprint: &str, index: usize) -> Option<String> {
    let part = fingerprint.split('/').nth(index)?.split(':').next()?.trim();
    (!part.is_empty()).then(|| part.to_owned())
}

/// A package ready to be written: the XML files LTBox selects for a flash.
#[derive(Debug)]
pub struct Package {
    pub location: Location,
    raw: Vec<RawprogramXml>,
    patch: Vec<PathBuf>,
}

/// Decrypts the package's `.x` files next to them, as LTBox does, and
/// selects the XML files. The device is not contacted.
pub fn open_package(folder: &Path, log: &mut Vec<String>) -> Result<Package, FirmwareError> {
    let location = locate(folder)?;
    live!(
        log,
        "{}",
        crate::msg!(
            "core_simple_folder",
            folder = location.image_dir.display(),
            loader = location.loader.display()
        )
    );
    firmware::decrypt_x_files(&location.image_dir)?;
    let (raw, patch) = edl::collect_firmware_sources_for_flash(&location.image_dir, false)
        .map_err(|error| FirmwareError::XmlSelection(error.to_string()))?;
    if raw.is_empty() {
        return Err(FirmwareError::NotFirmwareFolder(
            location.image_dir.display().to_string(),
        ));
    }
    if let Some(excluded) = raw
        .iter()
        .find(|xml| firmware::is_excluded_variant(xml.path()))
    {
        return Err(FirmwareError::ExcludedXmlSelected(
            excluded.path().display().to_string(),
        ));
    }
    live!(
        log,
        "{}",
        crate::msg!(
            "core_simple_xmls",
            raw = file_names(raw.iter().map(RawprogramXml::path)),
            patch = file_names(patch.iter().map(PathBuf::as_path))
        )
    );
    Ok(Package {
        location,
        raw,
        patch,
    })
}

fn file_names<'a>(paths: impl Iterator<Item = &'a Path>) -> String {
    paths
        .filter_map(Path::file_name)
        .map(|name| name.to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The writes of a simple flash, injectable for tests.
pub trait FlashIo: DeviceIo {
    /// The sectors at [`gpt_repair::header_location`].
    fn read_gpt_header(&mut self, session: &mut Self::Session) -> Result<Vec<u8>, String>;
    fn finish_gpt(&mut self, session: &mut Self::Session, repair: &Repair) -> Result<(), String>;
    /// `on_first_write` runs once, right before the first write is tried.
    fn flash(
        &mut self,
        session: &mut Self::Session,
        package: &Package,
        on_first_write: &mut dyn FnMut(),
    ) -> Result<(), String>;
    fn set_active_a(&mut self, session: &mut Self::Session) -> Result<(), String>;
    fn reboot(&mut self, session: &mut Self::Session) -> Result<(), String>;
}

/// The part of the run that begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Edl,
    Firmware,
    Finish,
}

/// Enters EDL from Android, TWRP or EDL, writes the package, makes slot A
/// active and reboots. Returns the warnings of a finished flash.
pub fn run<D: FlashIo>(
    device: &mut D,
    package: &Package,
    stage: &mut dyn FnMut(Stage),
    log: &mut Vec<String>,
) -> Result<Vec<String>, String> {
    stage(Stage::Edl);
    let (started_in, mut session) = enter_edl(device, &package.location.loader, log)?;

    stage(Stage::Firmware);
    let mut writing = false;
    // A header that cannot be read is left to the flash, which reads it again.
    if let Some(repair) = Repair::find(&package.raw, &package.patch)
        && device
            .read_gpt_header(&mut session)
            .is_ok_and(|header| repair.matches(&header))
    {
        live!(log, "{}", crate::msg!("core_gpt_finishing"));
        writing = true;
        session = finish_gpt(device, session, &repair, &package.location.loader, log)
            .map_err(|error| crate::msg!("core_simple_interrupted", error = error))?;
        live!(log, "{}", crate::msg!("core_gpt_finished"));
    }
    if let Err(error) = device.flash(&mut session, package, &mut || writing = true) {
        if writing {
            return Err(crate::msg!("core_simple_interrupted", error = error));
        }
        leave_edl(device, &mut session, started_in, log);
        return Err(crate::msg!("core_simple_not_started", error = error));
    }

    stage(Stage::Finish);
    // Lenovo packages write only the _a partitions.
    device
        .set_active_a(&mut session)
        .map_err(|error| crate::msg!("core_simple_slot", error = error))?;
    Ok(device
        .reboot(&mut session)
        .err()
        .map(|error| crate::msg!("core_simple_reboot", error = error))
        .into_iter()
        .collect())
}

/// Writes the missing end of an interrupted flash and opens a new session,
/// which sees the real disk size.
fn finish_gpt<D: FlashIo>(
    device: &mut D,
    mut session: D::Session,
    repair: &Repair,
    loader: &Path,
    log: &mut Vec<String>,
) -> Result<D::Session, String> {
    device.finish_gpt(&mut session, repair)?;
    device.reset_to_edl(&mut session, log)?;
    drop(session);
    device.ensure_single_target()?;
    device.wait_edl()?;
    device.open_edl(loader, log)
}

/// Opens an EDL session from Android, TWRP or EDL and says where the device
/// was. Fastboot is refused.
pub(crate) fn enter_edl<D: DeviceIo>(
    device: &mut D,
    loader: &Path,
    log: &mut Vec<String>,
) -> Result<(Connection, D::Session), String> {
    device.ensure_single_target()?;
    let started_in = device.detect()?;
    match started_in {
        Connection::None => return Err(PrepareError::NoDevice.to_string()),
        Connection::Fastboot => return Err(PrepareError::FastbootUnsupported.to_string()),
        Connection::Edl => {}
        Connection::Adb => {
            live!(log, "{}", crate::msg!("core_s2_reboot_edl"));
            // The answer can get lost in the mode change; EDL decides.
            if let Err(error) = device.adb_reboot("edl") {
                live!(
                    log,
                    "{}",
                    crate::msg!("core_s2_reboot_response", error = error)
                );
            }
            device.ensure_single_target()?;
            device.wait_edl()?;
        }
    }
    Ok((started_in, device.open_edl(loader, log)?))
}

/// Nothing was written: leaves the device as it was found.
pub(crate) fn leave_edl<D: FlashIo>(
    device: &mut D,
    session: &mut D::Session,
    started_in: Connection,
    log: &mut Vec<String>,
) {
    let left = if started_in == Connection::Edl {
        device.reset_to_edl(session, log)
    } else {
        device.reboot(session)
    };
    if let Err(reset) = left {
        live!(
            log,
            "{}",
            crate::msg!("core_edl_reset_failed", reset = reset)
        );
    }
}

impl FlashIo for NativeDevice {
    fn read_gpt_header(&mut self, session: &mut Self::Session) -> Result<Vec<u8>, String> {
        let work = tempfile::tempdir_in(self.scratch_dir()).map_err(|error| error.to_string())?;
        let path = work.path().join("gpt_header0.bin");
        let part = gpt_repair::header_location();
        session
            .dump_partition_at(
                &part.name,
                &path,
                part.lun,
                part.start_sector,
                part.num_sectors as usize,
            )
            .map_err(|error| error.to_string())?;
        std::fs::read(&path).map_err(|error| error.to_string())
    }
    fn finish_gpt(&mut self, session: &mut Self::Session, repair: &Repair) -> Result<(), String> {
        repair.write(session)
    }
    fn flash(
        &mut self,
        session: &mut Self::Session,
        package: &Package,
        on_first_write: &mut dyn FnMut(),
    ) -> Result<(), String> {
        session
            .flash_rawprogram_sources(
                &package.raw,
                &package.patch,
                RawprogramMode::Verbatim,
                None,
                on_first_write,
            )
            .map_err(|error| gpt_repair::explain(error.to_string()))
    }
    fn set_active_a(&mut self, session: &mut Self::Session) -> Result<(), String> {
        session
            .set_active_slot_a()
            .map_err(|error| error.to_string())
    }
    fn reboot(&mut self, session: &mut Self::Session) -> Result<(), String> {
        session.reset().map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avb_info::AvbSummary;
    use crate::prepare::AdbIdentity;
    use crate::slot::Slot;

    const RAW: &str = r#"<?xml version="1.0"?><data><program SECTOR_SIZE_IN_BYTES="4096" filename="boot.img" label="boot_a" num_partition_sectors="1" physical_partition_number="4" start_sector="6"/></data>"#;

    fn package_folder() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("image");
        std::fs::create_dir(&image).unwrap();
        for name in [
            "rawprogram0.xml",
            "rawprogram_unsparse0.xml",
            "rawprogram4.xml",
            "rawprogram4_BLANK_GPT.xml",
            "rawprogram0_WIPE_PARTITIONS.xml",
        ] {
            std::fs::write(image.join(name), RAW).unwrap();
        }
        std::fs::write(
            image.join("patch4.xml"),
            r#"<?xml version="1.0"?><patches/>"#,
        )
        .unwrap();
        std::fs::write(root.path().join("xbl_s_devprg_ns.melf"), b"loader").unwrap();
        root
    }

    #[test]
    fn a_package_root_leads_to_its_image_folder_and_parent_loader() {
        let root = package_folder();
        let found = locate(root.path()).unwrap();
        assert_eq!(found.image_dir, root.path().join("image"));
        assert_eq!(found.loader, root.path().join("xbl_s_devprg_ns.melf"));
        assert_eq!(locate(&found.image_dir).unwrap(), found);
    }

    #[test]
    fn a_package_without_a_loader_or_with_compressed_images_is_refused() {
        let root = package_folder();
        std::fs::write(root.path().join("image/super.img.zst"), b"").unwrap();
        assert!(matches!(
            locate(root.path()),
            Err(FirmwareError::CompressedImage(_))
        ));
        std::fs::remove_file(root.path().join("image/super.img.zst")).unwrap();
        std::fs::remove_file(root.path().join("xbl_s_devprg_ns.melf")).unwrap();
        assert!(matches!(
            locate(root.path()),
            Err(FirmwareError::LoaderMissing(..))
        ));
    }

    #[test]
    fn the_package_selects_ltbox_xmls_without_any_identity_check() {
        // No vbmeta, boot or vendor_boot image: model, region, rollback and
        // key cannot even be read, and the package still opens.
        let root = package_folder();
        let package = open_package(root.path(), &mut vec![]).unwrap();
        assert_eq!(
            file_names(package.raw.iter().map(RawprogramXml::path)),
            "rawprogram4.xml, rawprogram_unsparse0.xml"
        );
        assert_eq!(
            file_names(package.patch.iter().map(PathBuf::as_path)),
            "patch4.xml"
        );
    }

    #[test]
    fn the_build_number_and_product_come_from_the_fingerprint() {
        let fp = "qti/TB520FU/TB520FU:16/BQ2A/ZUXOS_1.5.10.186_260408_PRC:user/release-keys";
        assert_eq!(fingerprint_part(fp, 1).as_deref(), Some("TB520FU"));
        assert_eq!(
            fingerprint_part(fp, 4).as_deref(),
            Some("ZUXOS_1.5.10.186_260408_PRC")
        );
        assert_eq!(fingerprint_part("custom", 4), None);
    }

    const BUILD: &str = "TB522FU_CN_OPEN_USER_Q00012.0_A16_ZUXOS_2.0.13.057_ST_260702";

    #[test]
    fn the_full_build_number_is_found_in_any_super_part_and_across_blocks() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(find_build_number(root.path(), &|| false), None);
        std::fs::write(root.path().join("super_1.img"), vec![0u8; 5000]).unwrap();
        std::fs::write(root.path().join("super_empty.img"), "TB1_A_OPEN_USER").unwrap();
        let mut image = vec![0u8; 3000];
        image.extend(format!("version={BUILD}\n").bytes());
        std::fs::write(root.path().join("super_10.img"), &image).unwrap();
        assert_eq!(
            find_build_number(root.path(), &|| false).as_deref(),
            Some(BUILD)
        );
        assert_eq!(find_build_number(root.path(), &|| true), None);
        let pattern = regex::bytes::Regex::new(BUILD_NUMBER).unwrap();
        for block in [1, 7, 64, 3001, 3040] {
            assert_eq!(
                search(&image[..], &pattern, block, &|| false).as_deref(),
                Some(BUILD),
                "{block}"
            );
        }
        for other in [
            "TB520FU_ROW_OPEN_USER_Q00002.0_W_ZUI_17.5.10.362_ST_260719",
            "TB710FU_CN_OPEN_USER_Q00019_A16_ZUI_17.5.04.470_ST_260625",
        ] {
            assert!(pattern.is_match(other.as_bytes()), "{other}");
        }
    }

    #[test]
    #[ignore = "Set LAPISWITCH_SUPER_DIR to a folder with real super_*.img files."]
    fn real_super_images_name_their_build() {
        let folder = std::env::var("LAPISWITCH_SUPER_DIR").unwrap();
        let start = std::time::Instant::now();
        let found = find_build_number(Path::new(&folder), &|| false);
        println!("{found:?} in {:?}", start.elapsed());
        assert!(found.is_some());
    }

    #[test]
    fn unreadable_images_leave_the_details_empty_without_refusing_the_package() {
        let root = package_folder();
        let image = root.path().join("image");
        std::fs::write(image.join("boot.img"), b"not an avb image").unwrap();
        std::fs::write(image.join("vendor_boot.img"), b"no region").unwrap();
        assert_eq!(read_details(&image), Details::default());
        assert!(open_package(root.path(), &mut vec![]).is_ok());
    }

    struct Fake {
        connection: Connection,
        calls: Vec<&'static str>,
        fail: Option<&'static str>,
        /// The flash fails only after its first write.
        fail_writing: bool,
        /// The device's primary GPT; none cannot be read.
        gpt: Option<Vec<u8>>,
    }
    impl Fake {
        fn new(connection: Connection, fail: Option<&'static str>) -> Self {
            Self {
                connection,
                calls: vec![],
                fail,
                fail_writing: false,
                gpt: None,
            }
        }
        fn call(&mut self, name: &'static str) -> Result<(), String> {
            self.calls.push(name);
            if self.fail == Some(name) {
                Err(format!("{name} failed"))
            } else {
                Ok(())
            }
        }
    }
    impl DeviceIo for Fake {
        type Session = ();
        fn ensure_single_target(&mut self) -> Result<(), String> {
            if self.fail == Some("single") {
                return Err("two devices".into());
            }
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
        fn adb_reboot(&mut self, target: &str) -> Result<(), String> {
            assert_eq!(target, "edl");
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
    }
    impl FlashIo for Fake {
        fn read_gpt_header(&mut self, _: &mut ()) -> Result<Vec<u8>, String> {
            self.gpt.clone().ok_or_else(|| "read failed".into())
        }
        fn finish_gpt(&mut self, _: &mut (), _: &Repair) -> Result<(), String> {
            self.call("finish-gpt")?;
            self.gpt = Some(gpt_repair::sample::finished());
            Ok(())
        }
        fn flash(
            &mut self,
            _: &mut (),
            _: &Package,
            on_first_write: &mut dyn FnMut(),
        ) -> Result<(), String> {
            if self.fail != Some("flash") || self.fail_writing {
                on_first_write();
            }
            self.call("flash")
        }
        fn set_active_a(&mut self, _: &mut ()) -> Result<(), String> {
            self.call("slot-a")
        }
        fn reboot(&mut self, _: &mut ()) -> Result<(), String> {
            self.call("reboot")
        }
    }

    fn flash(device: &mut Fake) -> (Result<Vec<String>, String>, Vec<Stage>) {
        let root = package_folder();
        let package = open_package(root.path(), &mut vec![]).unwrap();
        let mut stages = vec![];
        let result = run(device, &package, &mut |s| stages.push(s), &mut vec![]);
        (result, stages)
    }

    #[test]
    fn adb_and_edl_starts_write_then_activate_a_and_reboot() {
        let mut adb = Fake::new(Connection::Adb, None);
        let (result, stages) = flash(&mut adb);
        assert_eq!(result.unwrap(), Vec::<String>::new());
        assert_eq!(stages, [Stage::Edl, Stage::Firmware, Stage::Finish]);
        assert_eq!(
            adb.calls,
            [
                "adb-reboot",
                "wait-edl",
                "open",
                "flash",
                "slot-a",
                "reboot"
            ]
        );
        let mut edl = Fake::new(Connection::Edl, None);
        assert!(flash(&mut edl).0.is_ok());
        assert_eq!(edl.calls, ["open", "flash", "slot-a", "reboot"]);
    }

    /// Flashes a package that ends with the LUN 0 GPT steps.
    fn flash_gpt(device: &mut Fake) -> Result<Vec<String>, String> {
        let root = package_folder();
        gpt_repair::sample::add_to(&root.path().join("image"));
        let package = open_package(root.path(), &mut vec![]).unwrap();
        run(device, &package, &mut |_| {}, &mut vec![])
    }

    #[test]
    fn an_interrupted_gpt_is_finished_and_reconnected_before_the_flash() {
        let mut device = Fake::new(Connection::Edl, None);
        device.gpt = Some(gpt_repair::sample::placeholder());
        flash_gpt(&mut device).unwrap();
        let normal = ["open", "flash", "slot-a", "reboot"];
        assert_eq!(
            device.calls,
            [
                &["open", "finish-gpt", "reset-edl", "wait-edl"],
                &normal[..]
            ]
            .concat()
        );
        // The next flash finds a finished GPT.
        device.calls.clear();
        flash_gpt(&mut device).unwrap();
        assert_eq!(device.calls, normal);
        // So does one whose header cannot be read or belongs to another package.
        for gpt in [None, Some(gpt_repair::sample::gpt(800, 700))] {
            let mut device = Fake::new(Connection::Edl, None);
            device.gpt = gpt;
            flash_gpt(&mut device).unwrap();
            assert_eq!(device.calls, normal);
        }
    }

    #[test]
    fn a_failure_after_the_gpt_was_touched_is_an_interrupted_write() {
        for fail in ["finish-gpt", "reset-edl", "wait-edl", "flash"] {
            let mut device = Fake::new(Connection::Edl, Some(fail));
            device.gpt = Some(gpt_repair::sample::placeholder());
            assert_eq!(
                flash_gpt(&mut device).unwrap_err(),
                crate::msg!("core_simple_interrupted", error = format!("{fail} failed"))
            );
            assert_eq!(device.calls.last(), Some(&fail));
        }
    }

    #[test]
    fn a_lost_reboot_answer_still_waits_for_edl() {
        let mut device = Fake::new(Connection::Adb, Some("adb-reboot"));
        assert!(flash(&mut device).0.is_ok());
        assert_eq!(device.calls[1], "wait-edl");
    }

    #[test]
    fn no_device_fastboot_and_several_devices_never_open_edl() {
        for (connection, fail) in [
            (Connection::None, None),
            (Connection::Fastboot, None),
            (Connection::Edl, Some("single")),
        ] {
            let mut device = Fake::new(connection, fail);
            assert!(flash(&mut device).0.is_err());
            assert!(device.calls.is_empty());
        }
    }

    #[test]
    fn a_failure_before_the_first_write_leaves_the_device_as_found() {
        for (connection, back) in [(Connection::Adb, "reboot"), (Connection::Edl, "reset-edl")] {
            let mut device = Fake::new(connection, Some("flash"));
            assert!(flash(&mut device).0.is_err());
            assert_eq!(device.calls.last(), Some(&back));
            assert!(!device.calls.contains(&"slot-a"));
        }
    }

    #[test]
    fn an_interrupted_write_neither_reboots_nor_changes_the_slot() {
        let mut device = Fake::new(Connection::Adb, Some("flash"));
        device.fail_writing = true;
        assert!(flash(&mut device).0.is_err());
        assert_eq!(device.calls.last(), Some(&"flash"));
    }

    #[test]
    fn a_failed_slot_change_stops_and_a_failed_reboot_only_warns() {
        let mut device = Fake::new(Connection::Edl, Some("slot-a"));
        assert!(flash(&mut device).0.is_err());
        assert_eq!(device.calls.last(), Some(&"slot-a"));
        let mut device = Fake::new(Connection::Edl, Some("reboot"));
        assert_eq!(flash(&mut device).0.unwrap().len(), 1);
    }
}
