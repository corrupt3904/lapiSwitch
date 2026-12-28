//! A known device: a folder in `devices/` with `deviceinfo_read = true`. Model
//! names, firmware rules, the pinned TWRP and the processing methods come
//! from its `device.toml`; code never branches on a model name.
use crate::deviceinfo::map::Layout;
use crate::region::Region;
use lapiswitch_devices::{Country, Flow, RegionCode, RegionMarker, Twrp, VersionScheme};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Copy)]
pub struct Device(&'static lapiswitch_devices::Device);

impl PartialEq for Device {
    fn eq(&self, other: &Self) -> bool {
        self.model() == other.model()
    }
}
impl Eq for Device {}
impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.model())
    }
}
impl std::fmt::Display for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.model())
    }
}

/// Saved runs and backups record the model name.
impl Serialize for Device {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.model())
    }
}
impl<'de> Deserialize<'de> for Device {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let model = String::deserialize(deserializer)?;
        Self::find(&model).ok_or_else(|| {
            serde::de::Error::custom(crate::msg!("core_device_unsupported", model = model))
        })
    }
}

impl Device {
    /// Every supported device.
    pub fn all() -> impl Iterator<Item = Self> {
        lapiswitch_devices::flow_devices().map(Self)
    }
    /// A supported device by its exact model name.
    pub fn find(model: &str) -> Option<Self> {
        Self::all().find(|device| device.model().eq_ignore_ascii_case(model.trim()))
    }
    /// The one supported device named by an ADB model, codename or build
    /// fingerprint; `None` when none or several match.
    pub fn identify(text: &str) -> Option<Self> {
        let mut found = Self::all().filter(|device| device.matches(text));
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }
    /// The model or codename appears as a whole token of `text`.
    pub fn matches(self, text: &str) -> bool {
        let text = text.trim();
        ltbox_core::model::fingerprint_model_match(&text.to_ascii_uppercase(), self.model())
            || text
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|token| token.eq_ignore_ascii_case(self.codename()))
    }
    pub fn model(self) -> &'static str {
        self.0.model
    }
    /// TWRP's `ro.product.device`; the build requires one for flow devices.
    pub fn codename(self) -> &'static str {
        self.0.codename.expect("flow devices have a codename")
    }
    /// Whether an ABL LinuxLoader PE names this device and no other more
    /// strongly. Its model/codename token must appear and must not be matched
    /// fewer times than any other known device's, so a TB520FU bootloader is
    /// never taken for a TB522FU (or any other model). Used to gate a
    /// user-supplied ABL before it is flashed.
    pub fn abl_names(self, pe: &[u8]) -> bool {
        let count = |token: &str| crate::abl::count_token(pe, token);
        let mine = count(self.model()).max(count(self.codename()));
        if mine == 0 {
            return false;
        }
        // Every other device's identifiers: the other flow devices and the
        // vendored model table, minus this device's own model and codename.
        let is_mine = |token: &str| {
            token.eq_ignore_ascii_case(self.model()) || token.eq_ignore_ascii_case(self.codename())
        };
        let others = Self::all()
            .filter(|device| *device != self)
            .flat_map(|device| [device.model(), device.codename()])
            .chain(ltbox_core::model::SUPPORTED_MODELS)
            .chain(ltbox_core::model::model_codenames().flat_map(|(codename, _)| [codename]));
        let foreign_max = others
            .filter(|token| !is_mine(token))
            .map(count)
            .max()
            .unwrap_or(0);
        mine > foreign_max
    }

    /// A TWRP build names the device by its codename or, like the stock
    /// firmware, by its model.
    pub fn recovery_product(self, product: &str) -> bool {
        let product = product.trim();
        product.eq_ignore_ascii_case(self.codename()) || product.eq_ignore_ascii_case(self.model())
    }
    pub fn image(self) -> Option<&'static [u8]> {
        self.0.image
    }
    /// The DeviceInfo field map; every writable device has one.
    pub fn layout(self) -> Option<Layout> {
        Layout::of(self.0)
    }
    /// The field map needed to write DeviceInfo, or why it cannot be written.
    pub fn write_layout(self) -> Result<Layout, String> {
        match self.layout() {
            Some(layout) if self.writable() => Ok(layout),
            _ => Err(crate::msg!("core_device_dump_only", model = self.model())),
        }
    }
    /// The field map of a device that has one, also when it is only dumped:
    /// a saved write is still verified and restored with it.
    pub fn field_map(self) -> Result<Layout, String> {
        self.layout()
            .ok_or_else(|| crate::msg!("core_device_no_field_map", model = self.model()))
    }
    /// The size the DeviceInfo helper is told: the logical structure, or
    /// the whole shared buffer for a device that is only dumped.
    pub fn deviceinfo_size(self) -> usize {
        self.layout()
            .map_or(crate::deviceinfo::SHARED_SIZE, |layout| {
                layout.logical_size()
            })
    }
    /// Firmware flashing and DeviceInfo editing (`deviceinfo_write`). A
    /// device without it is only dumped.
    pub fn writable(self) -> bool {
        self.0.deviceinfo_write
    }
    fn flow(self) -> &'static Flow {
        self.0.flow.as_ref().expect("only flow devices are listed")
    }
    pub fn loader(self) -> &'static str {
        self.flow().firmware.loader
    }
    pub fn required_images(self) -> &'static [&'static str] {
        self.flow().firmware.required_images
    }
    pub fn region_marker(self) -> RegionMarker {
        self.flow().firmware.region_marker
    }
    pub fn version_scheme(self) -> VersionScheme {
        self.flow().version_scheme
    }
    pub fn installed_firmware(self) -> &'static [lapiswitch_devices::InstalledFirmware] {
        self.flow().installed_firmware
    }
    pub fn twrp(self) -> &'static Twrp {
        &self.flow().twrp
    }
    pub fn country(self) -> Country {
        self.flow().country
    }
}

pub fn region(code: RegionCode) -> Region {
    match code {
        RegionCode::Prc => Region::Prc,
        RegionCode::Row => Region::Row,
    }
}

#[cfg(test)]
pub(crate) fn tb520fu() -> Device {
    Device::find("TB520FU").unwrap()
}
#[cfg(test)]
pub(crate) fn tb522fu() -> Device {
    Device::find("TB522FU").unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dump_only_device_has_a_field_map_but_refuses_writes() {
        for device in [tb520fu(), tb522fu()] {
            assert!(device.write_layout().is_ok());
            let dump_only = Device(Box::leak(Box::new(lapiswitch_devices::Device {
                deviceinfo_write: false,
                ..*device.0
            })));
            assert!(!dump_only.writable());
            assert!(dump_only.field_map().is_ok());
            let error = dump_only.write_layout().err().unwrap();
            assert!(error.contains("only be dumped"), "{error}");
        }
    }

    #[test]
    fn abl_names_identifies_this_device_and_refuses_another() {
        let tb520 = tb520fu();
        let tb522 = tb522fu();
        // The model or codename, as a whole token, names the device.
        assert!(tb520.abl_names(b"\0lapis\0rest"));
        assert!(tb520.abl_names(b"junk\0TB520FU\0junk"));
        assert!(tb522.abl_names(b"\0mojito\0"));
        // The sibling device's bootloader is refused, and so is a foreign one.
        assert!(!tb520.abl_names(b"\0mojito\0"));
        assert!(!tb522.abl_names(b"\0lapis\0"));
        assert!(!tb520.abl_names(b"\0TB710FU\0"));
        // Nothing that names a device, or a foreign model that dominates over a
        // lone mention of ours, is refused.
        assert!(!tb520.abl_names(b"no device token here"));
        assert!(!tb520.abl_names(b"TB710FU\0TB710FU\0TB520FU"));
        // A token must not abut an alphanumeric to count.
        assert!(!tb520.abl_names(b"TB520FUX"));
    }

    #[test]
    fn identities_are_whole_tokens_and_ambiguous_text_names_no_device() {
        for (device, codename) in [(tb520fu(), "lapis"), (tb522fu(), "mojito")] {
            assert_eq!(Device::identify(device.model()), Some(device));
            assert_eq!(Device::identify(codename), Some(device));
            assert_eq!(
                Device::identify(&format!(
                    "qti/{0}/{0}:17/id/build:user/release-keys",
                    device.model()
                )),
                Some(device)
            );
            assert_eq!(Device::identify(&format!("{}X", device.model())), None);
        }
        assert_eq!(Device::identify("TB520FU/TB522FU"), None);
        for (device, product) in [
            (tb520fu(), "lapis"),
            (tb520fu(), "TB520FU"),
            (tb522fu(), "TB522FU"),
            (tb522fu(), "mojito"),
        ] {
            assert!(device.recovery_product(product), "{product}");
        }
        for (device, product) in [
            (tb520fu(), "TB522FU"),
            (tb522fu(), "lapis"),
            (tb520fu(), ""),
        ] {
            assert!(!device.recovery_product(product), "{product}");
        }
        assert_eq!(Device::identify("TB321FU"), None);
        let json = serde_json::to_string(&tb522fu()).unwrap();
        assert_eq!(json, "\"TB522FU\"");
        assert_eq!(serde_json::from_str::<Device>(&json).unwrap(), tb522fu());
        assert!(serde_json::from_str::<Device>("\"TB999FU\"").is_err());
    }
}
