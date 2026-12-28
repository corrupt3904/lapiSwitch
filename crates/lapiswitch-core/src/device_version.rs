//! Describes the installed firmware from the active slot's AVB fingerprint.
//! This is display-only: admission is decided by the installed ABL check.
use crate::device::Device;
use crate::region::Region;
use lapiswitch_devices::{InstalledFirmware, VersionScheme};

/// Firmware text for logs, e.g. `ROW ZUI_18.5.10.037` or
/// `PRC 10.107.261125C (2026-11-25)`; `None` when the fingerprint does not parse.
pub fn describe(device: Device, fingerprint: &str) -> Option<String> {
    match device.version_scheme() {
        VersionScheme::ZuiVersion => describe_zui_version(device, fingerprint),
        VersionScheme::BuildDate => describe_build_date(device, fingerprint),
    }
}

/// The region a firmware package's fingerprint states, read with the
/// device's scheme; `None` when it states none or both.
pub fn fingerprint_region(device: Device, fingerprint: &str) -> Option<Region> {
    match device.version_scheme() {
        VersionScheme::ZuiVersion => {
            let tokens: Vec<&str> = fingerprint
                .split(|c: char| !c.is_ascii_alphanumeric())
                .collect();
            match (tokens.contains(&"PRC"), tokens.contains(&"ROW")) {
                (true, false) => Some(Region::Prc),
                (false, true) => Some(Region::Row),
                _ => None,
            }
        }
        VersionScheme::BuildDate => {
            let (_, suffix, _) = build_date(fingerprint)?;
            device
                .installed_firmware()
                .iter()
                .find_map(|accepted| match accepted {
                    InstalledFirmware::BuildDate {
                        suffix: s, region, ..
                    } if *s == suffix => Some(crate::device::region(*region)),
                    _ => None,
                })
        }
    }
}

/// Android fingerprints: brand/product/device:release/build/incremental:type/tags.
/// Never mistake the Android release, build ID or build date for ROM version.
fn incremental(fingerprint: &str) -> Option<&str> {
    let mut fields = fingerprint.split(':');
    fields.next()?;
    let mut build = fields.next()?.split('/');
    let _android = build.next()?;
    let _id = build.next()?;
    let incremental = build.next()?;
    build.next().is_none().then_some(incremental)
}

fn describe_zui_version(device: Device, fingerprint: &str) -> Option<String> {
    let incremental = incremental(fingerprint)?;
    let (prefix, region) = incremental.rsplit_once('_')?;
    let region = match region {
        "PRC" => Region::Prc,
        "ROW" => Region::Row,
        _ => return None,
    };
    let mut tokens = prefix.split('_');
    let family = tokens.next()?;
    let raw = tokens.next()?;
    if let Some(date) = tokens.next()
        && (!matches!(date.len(), 6 | 8) || !date.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    if tokens.next().is_some() {
        return None;
    }
    let numbers: Vec<u32> = raw
        .split('.')
        .map(|p| {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()
        })
        .collect::<Option<_>>()?;
    let _version: [u32; 4] = numbers.try_into().ok()?;
    let known = device.installed_firmware().iter().any(|accepted| {
        matches!(
            accepted,
            InstalledFirmware::Version { region: r, family: f }
                if crate::device::region(*r) == region && *f == family
        )
    });
    known.then(|| format!("{} {family}_{raw}", region.token()))
}

/// `major.minor.YYMMDD<suffix>`, e.g. `10.028.260924C`: the incremental, the
/// suffix letter and the date as `YYYYMMDD`.
fn build_date(fingerprint: &str) -> Option<(&str, char, u32)> {
    let incremental = incremental(fingerprint)?;
    let parts: Vec<_> = incremental.split('.').collect();
    if parts.len() != 3
        || parts[..2]
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let tail = parts[2].as_bytes();
    if tail.len() != 7 || !tail[..6].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let date =
        chrono::NaiveDate::parse_from_str(&format!("20{}", &parts[2][..6]), "%Y%m%d").ok()?;
    let date: u32 = date.format("%Y%m%d").to_string().parse().ok()?;
    Some((incremental, char::from(tail[6]), date))
}

fn describe_build_date(device: Device, fingerprint: &str) -> Option<String> {
    let (incremental, suffix, date) = build_date(fingerprint)?;
    let region = device
        .installed_firmware()
        .iter()
        .find_map(|accepted| match accepted {
            InstalledFirmware::BuildDate {
                region, suffix: s, ..
            } if *s == suffix => Some(crate::device::region(*region)),
            _ => None,
        })?;
    Some(format!(
        "{} {incremental} ({}-{:02}-{:02})",
        region.token(),
        date / 10000,
        date / 100 % 100,
        date % 100
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fp(version: &str) -> String {
        format!(
            "qti/TB520FU/TB520FU:16/BQ2A.250610.001-BP2A.250605.031.A3/{version}:user/release-keys"
        )
    }
    fn mojito(value: &str) -> String {
        format!("qti/TB522FU/TB522FU:17/CQ2A.260712.001/{value}:user/release-keys")
    }

    #[test]
    fn stock_versions_are_described_without_any_ceiling() {
        for (v, described) in [
            ("ZUXOS_1.5.10.186_260408_PRC", "PRC ZUXOS_1.5.10.186"),
            ("ZUXOS_1.5.10.187_260408_PRC", "PRC ZUXOS_1.5.10.187"),
            ("ZUI_18.5.10.037_260408_ROW", "ROW ZUI_18.5.10.037"),
            ("ZUI_99.1.0.0_260408_ROW", "ROW ZUI_99.1.0.0"),
            ("ZUI_16.1.10.027_241129_PRC", "PRC ZUI_16.1.10.027"),
        ] {
            assert_eq!(
                describe(crate::device::tb520fu(), &fp(v)).as_deref(),
                Some(described),
                "{v}"
            );
        }
    }

    #[test]
    fn malformed_versions_are_not_described() {
        for v in [
            "ROW",
            "build_ROW",
            "ZUXOS_1.5.10.186_260408_ROW",
            "ZUI_18.5.10_260408_ROW",
            "ZUI_18.5.x.037_260408_ROW",
            "ZUI_-18.5.10.037_260408_ROW",
            "ZUI_18.5.10.037_evil_ROW",
            "ZUI_18.5.10.037_260408_PRC_ROW",
        ] {
            assert_eq!(describe(crate::device::tb520fu(), &fp(v)), None, "{v}");
        }
        assert_eq!(
            describe(
                crate::device::tb520fu(),
                "qti/TB520FU/TB520FU:16/ZUI_18.5.10.037_ROW:user/release-keys"
            ),
            None
        );
    }

    #[test]
    fn build_dates_are_described_with_their_suffix_region() {
        let device = crate::device::tb522fu();
        for (s, described) in [
            ("10.107.261125C", "PRC 10.107.261125C (2026-11-25)"),
            ("10.999.270101C", "PRC 10.999.270101C (2027-01-01)"),
            ("11.104.261020W", "ROW 11.104.261020W (2026-10-20)"),
        ] {
            assert_eq!(
                describe(device, &mojito(s)).as_deref(),
                Some(described),
                "{s}"
            );
        }
        assert!(describe(
            device,
            "qti/TB522FU/TB522FU:17/CQ2A.260712.001-CP2A.260605.016/11.104.261020W:user/release-keys"
        )
        .is_some());
        for s in [
            "10.028.260231C",
            "10.028.260924X",
            "10.028.260924C_EXTRA",
            "10.028.26092C",
            "abc.028.260924C",
            "ZUI_18.5.10.037_260408_ROW",
        ] {
            assert_eq!(describe(device, &mojito(s)), None, "{s}");
        }
        assert_eq!(
            fingerprint_region(device, &mojito("10.028.260924C")),
            Some(Region::Prc)
        );
        assert_eq!(
            fingerprint_region(device, &mojito("11.055.260904W")),
            Some(Region::Row)
        );
        assert_eq!(fingerprint_region(device, &mojito("11.055.260904X")), None);
        // Each device reads only its own scheme.
        assert_eq!(
            describe(crate::device::tb520fu(), &mojito("10.028.260924C")),
            None
        );
    }

    #[test]
    fn version_fingerprint_region_is_a_whole_token() {
        let device = crate::device::tb520fu();
        let prc = "qti/TB520FU/TB520FU:16/BQ2A/ZUXOS_1.5.10.186_260408_PRC:user/release-keys";
        let row = "qti/TB520FU/TB520FU:16/BQ2A/ZUI_17.5.10.309_260528_ROW:user/release-keys";
        assert_eq!(fingerprint_region(device, prc), Some(Region::Prc));
        assert_eq!(fingerprint_region(device, row), Some(Region::Row));
        assert_eq!(fingerprint_region(device, "a/PRCX/ROWS:user"), None);
        assert_eq!(fingerprint_region(device, "a_PRC_ROW"), None);
    }
}
