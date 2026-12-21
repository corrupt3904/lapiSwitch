//! TB520FU country patching, following LTBox ltbox-patch/country.rs (v3.4.0).
//! A code is `<country 2><sku 1><flag 1>`, e.g. `CNIX`; a country change keeps
//! the SKU letter where it still applies and sets the new country's flag.
//! devinfo uses the original raw-match rule; persist only edits actual fields
//! and leaves captured log text unchanged. No proinfo or vendor_boot changes.

use sha2::{Digest, Sha256};

pub mod oemowninfo;

/// Codes recognized in devinfo, persist and oemowninfo: LTBox's canonical
/// list first, so existing devices detect as before, then the other codes
/// that can be chosen, so a chosen code is found again later.
pub const KNOWN_CODES: &[&str] = &[
    "CN", "KR", "JP", "US", "GB", "DE", "FR", "IT", "ES", "NL", "AT", "BE", "BG", "HR", "CY", "CZ",
    "DK", "EE", "FI", "GR", "HU", "IE", "LV", "LT", "LU", "MT", "PL", "PT", "RO", "SK", "SI", "SE",
    "AU", "CA", "IN", "RU", "BR", "MX", "SA", "AE", "WW", "AM", "AR", "AZ", "BH", "CH", "CL", "CO",
    "CR", "EC", "EG", "GE", "GH", "GT", "HK", "ID", "IL", "IS", "JO", "KE", "KG", "KW", "KZ", "LB",
    "MA", "MD", "MY", "MZ", "NG", "NO", "NZ", "OM", "PA", "PE", "PH", "PK", "QA", "RS", "SG", "SV",
    "TH", "TJ", "TN", "TR", "TW", "TZ", "UA", "UG", "UY", "UZ", "VE", "VN", "ZA", "BD", "LK", "MU",
    "NP", "LI",
];
/// Codes the user can choose: LTBox's country picker (`COUNTRY_CODES`).
pub const CHOICE_CODES: &[&str] = &[
    "AE", "AM", "AR", "AT", "AU", "AZ", "BD", "BE", "BG", "BH", "BR", "CA", "CH", "CL", "CN", "CO",
    "CR", "CY", "CZ", "DE", "DK", "EC", "EE", "EG", "ES", "FI", "FR", "GB", "GE", "GH", "GR", "GT",
    "HK", "HR", "HU", "ID", "IL", "IN", "IS", "IT", "JO", "JP", "KE", "KG", "KR", "KW", "KZ", "LB",
    "LK", "LT", "LV", "MA", "MD", "MU", "MX", "MY", "MZ", "NG", "NL", "NO", "NP", "NZ", "OM", "PA",
    "PE", "PH", "PK", "PL", "PT", "QA", "RO", "RS", "RU", "SA", "SE", "SG", "SI", "SK", "SV", "TH",
    "TJ", "TN", "TR", "TW", "TZ", "UA", "UG", "US", "UY", "UZ", "VE", "VN", "ZA",
];
/// Countries whose flag letter is `E` (EEA), as in Lenovo's own country menu;
/// IE, LU, MT and LI are only ever detected.
const E_FLAG_CODES: &[&str] = &[
    "AT", "BE", "BG", "CH", "CY", "CZ", "DE", "DK", "EE", "ES", "FI", "FR", "GB", "GR", "HR", "HU",
    "IS", "IT", "LT", "LV", "NL", "NO", "PL", "PT", "RO", "SE", "SI", "SK", "IE", "LU", "MT", "LI",
];
/// Countries whose flag letter is `C` (EECA), as in the same menu.
const C_FLAG_CODES: &[&str] = &["AM", "AZ", "GE", "KG", "KZ", "MD", "TJ", "UZ"];
const SKU_LETTERS: &[u8] = b"XABCDFEKGZSHTJNLOPQIR";
const FLAG_LETTERS: &[u8] = b"XECUM";

/// A code found on the device or chosen before: any recognized code.
pub fn validate(code: &str) -> Result<String, String> {
    let code = code.to_ascii_uppercase();
    if KNOWN_CODES.contains(&code.as_str()) {
        Ok(code)
    } else {
        Err(crate::msg!("core_country_unsupported", code = code))
    }
}

/// A new code to apply: only the choices of the country picker.
pub fn validate_choice(code: &str) -> Result<String, String> {
    let code = code.to_ascii_uppercase();
    if CHOICE_CODES.contains(&code.as_str()) {
        Ok(code)
    } else {
        Err(crate::msg!("core_country_not_choosable", code = code))
    }
}

/// A valid four-letter code read from an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountryCode([u8; 4]);

impl CountryCode {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let code: [u8; 4] = bytes.try_into().ok()?;
        (SKU_LETTERS.contains(&code[2])
            && FLAG_LETTERS.contains(&code[3])
            && KNOWN_CODES.iter().any(|c| c.as_bytes() == &code[..2]))
        .then_some(Self(code))
    }
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("checked ASCII")
    }
    pub fn country(&self) -> &str {
        &self.as_str()[..2]
    }
    pub fn as_bytes(&self) -> &[u8; 4] {
        &self.0
    }
    /// `XX` and `XE`, plus `XC` where we write it: distinctive enough to be
    /// taken without a delimiter in devinfo.
    fn common(&self) -> bool {
        self.0[2] == b'X'
            && match self.0[3] {
                b'X' | b'E' => true,
                b'C' => C_FLAG_CODES.contains(&self.country()),
                _ => false,
            }
    }

    /// The code for `country`. The same country keeps the code as it is. Else
    /// SKU letters that only make sense in one market become `X`, and the flag
    /// becomes the new country's; a commercial `M` stays, but cannot be
    /// combined with an `E` flag.
    pub fn retarget(self, country: &str) -> Result<Self, String> {
        let country = validate(country)?;
        if country == self.country() {
            return Ok(self);
        }
        let [_, _, sku, flag] = self.0;
        let sku = match (sku, country.as_str()) {
            (b'X' | b'C' | b'D' | b'S' | b'I' | b'R' | b'B' | b'F' | b'H', _)
            | (b'E' | b'K', "AU")
            | (b'Z' | b'G', "GB")
            | (b'T' | b'J', "MX" | "PE") => sku,
            _ => b'X',
        };
        let default = if E_FLAG_CODES.contains(&country.as_str()) {
            b'E'
        } else if C_FLAG_CODES.contains(&country.as_str()) {
            b'C'
        } else {
            b'X'
        };
        let flag = match (flag, default) {
            (b'M', b'E') => {
                return Err(crate::msg!(
                    "core_country_commercial_flag",
                    current = self.as_str(),
                    code = country
                ));
            }
            (b'M', _) => b'M',
            _ => default,
        };
        let c = country.as_bytes();
        Ok(Self([c[0], c[1], sku, flag]))
    }
}

fn field(data: &[u8], i: usize) -> bool {
    (i.is_multiple_of(4096) || data[i - 1] == 0) && (i + 4 == data.len() || data[i + 4] == 0)
}

/// Four NULs (or a block start / the image end) on each side. SKU letters other
/// than `X` admit ordinary words (`CODE`, `NOTE`), so those codes need this.
fn isolated(data: &[u8], i: usize) -> bool {
    let nul = |from: usize, to: usize| data[from..to.min(data.len())].iter().all(|b| *b == 0);
    (i.is_multiple_of(4096) || (i >= 4 && nul(i - 4, i))) && nul(i + 4, i + 8)
}

/// Every code in `data` with its offset.
fn hits(data: &[u8], field_only: bool) -> impl Iterator<Item = (usize, CountryCode)> + '_ {
    data.windows(4).enumerate().filter_map(move |(i, bytes)| {
        let code = CountryCode::parse(bytes)?;
        let accepted = if code.common() {
            !field_only || field(data, i)
        } else if bytes[2] == b'X' {
            field(data, i)
        } else {
            isolated(data, i)
        };
        accepted.then_some((i, code))
    })
}

/// The first common code in the order of [`KNOWN_CODES`], `XE` before `XX`.
fn first_common(hits: &[CountryCode]) -> Option<CountryCode> {
    hits.iter().copied().filter(|c| c.common()).min_by_key(|c| {
        let order = KNOWN_CODES.iter().position(|k| *k == c.country());
        (order, c.0[3] != b'E')
    })
}

/// The only code among `hits`; differing codes prove nothing.
fn only(hits: &[CountryCode]) -> Option<CountryCode> {
    let first = *hits.first()?;
    hits.iter().all(|c| *c == first).then_some(first)
}

/// The code in devinfo: the common shapes as always, else one other code.
pub fn detect_devinfo(data: &[u8]) -> Option<CountryCode> {
    let found: Vec<_> = hits(data, false).map(|(_, code)| code).collect();
    first_common(&found).or_else(|| only(&found))
}

/// The code in persist, a whole file system in which an ordinary word may look
/// like an uncommon code. Such a code is therefore only taken when it is the
/// one devinfo has, or had before an interrupted change to `new`.
pub fn detect_persist(data: &[u8], devinfo: Option<CountryCode>, new: &str) -> Option<CountryCode> {
    let found: Vec<_> = hits(data, true).map(|(_, code)| code).collect();
    let uncommon = devinfo.filter(|d| !d.common()).and_then(|d| {
        let same = |c: &CountryCode| {
            *c == d || (d.country() == new && c.0[2] == d.0[2] && c.retarget(new) == Ok(d))
        };
        only(&found.iter().copied().filter(same).collect::<Vec<_>>())
    });
    uncommon.or_else(|| first_common(&found))
}

/// Move every copy of `old`, and every common code of the same country, to
/// `new`.
pub fn patch(
    data: &[u8],
    old: CountryCode,
    new: &str,
    field_only: bool,
) -> Result<Vec<u8>, String> {
    let mut out = data.to_vec();
    let mut next = 0;
    for (i, code) in hits(data, field_only) {
        if i >= next && (code == old || (code.common() && code.country() == old.country())) {
            out[i..i + 4].copy_from_slice(code.retarget(new)?.as_bytes());
            next = i + 4;
        }
    }
    Ok(out)
}

fn hash(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A post-Region persist fingerprint stable across our own country edits.
/// Only known, real country fields are normalized; logs and all other bytes
/// remain part of the identity. This is never used to identify a model.
pub fn persist_fingerprint(data: &[u8]) -> String {
    let mut normalized = data.to_vec();
    for (i, _) in hits(data, true) {
        normalized[i..i + 4].copy_from_slice(b"ZZXX");
    }
    hash(&normalized)
}

/// Whether `data` has the recorded fingerprint. A run started by a build that
/// only knew `XX` and `XE` must still finish, so its fingerprint counts too.
pub fn persist_matches(expected: &str, data: &[u8]) -> bool {
    if expected == persist_fingerprint(data) {
        return true;
    }
    let mut normalized = data.to_vec();
    for (i, code) in hits(data, true) {
        if matches!(&code.0[2..], b"XX" | b"XE")
            && !["BD", "LK", "MU", "NP", "LI"].contains(&code.country())
        {
            normalized[i..i + 4].copy_from_slice(b"ZZXX");
        }
    }
    expected == hash(&normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn code(text: &str) -> CountryCode {
        CountryCode::parse(text.as_bytes()).unwrap()
    }
    #[test]
    fn choices_follow_the_ltbox_picker_and_every_choice_is_detected_again() {
        assert_eq!(CHOICE_CODES.len(), 93);
        for choice in CHOICE_CODES {
            assert!(KNOWN_CODES.contains(choice), "{choice}");
        }
        for code in ["IE", "LU", "MT", "LI", "WW"] {
            assert!(validate_choice(code).is_err());
            // A device may still carry it; it is found and replaced.
            assert_eq!(validate(code).unwrap(), code);
        }
        assert_eq!(validate_choice("no").unwrap(), "NO");
        let data = b"\0IEXE\0";
        assert_eq!(detect_persist(data, None, "NO"), Some(code("IEXE")));
        let patched = patch(data, code("IEXE"), "NO", true).unwrap();
        assert_eq!(&patched, b"\0NOXE\0");
        for choice in CHOICE_CODES {
            let patched = patch(data, code("IEXE"), choice, true).unwrap();
            let written = CountryCode::parse(&patched[1..5]).unwrap();
            assert_eq!(written.country(), *choice);
            assert_eq!(detect_persist(&patched, None, choice), Some(written));
            assert_eq!(detect_devinfo(&patched), Some(written));
            assert_eq!(persist_fingerprint(data), persist_fingerprint(&patched));
        }
    }
    #[test]
    fn persist_edits_real_fields_and_preserves_log_decoys() {
        let data = b"xx Update country code CNXX\0junk\0CNXX\0\0";
        assert_eq!(detect_persist(data, None, "KR"), Some(code("CNXX")));
        let patched = patch(data, code("CNXX"), "KR", true).unwrap();
        assert!(
            patched
                .windows(b"Update country code CNXX".len())
                .any(|part| part == b"Update country code CNXX")
        );
        assert!(patched.windows(6).any(|part| part == b"\0KRXX\0"));
        assert_eq!(persist_fingerprint(data), persist_fingerprint(&patched));
    }
    #[test]
    fn log_with_zero_slack_is_not_a_country_field() {
        let data = b"xx Update country code CNXX\0\0";
        assert_eq!(detect_persist(data, None, "KR"), None);
        assert_eq!(patch(data, code("CNXX"), "KR", true).unwrap(), data);
        assert_eq!(detect_devinfo(data), Some(code("CNXX")));
    }
    #[test]
    fn block_aligned_country_field_may_have_binary_prefix() {
        let mut data = vec![0xab; 4096];
        data.extend_from_slice(b"CNXX\0\0");
        assert_eq!(detect_persist(&data, None, "KR"), Some(code("CNXX")));
        assert_eq!(
            &patch(&data, code("CNXX"), "KR", true).unwrap()[4096..4100],
            b"KRXX"
        );
    }
    #[test]
    fn eu_suffix_is_written_from_either_stock_suffix() {
        for input in [b"\0CNXX\0", b"\0CNXE\0"] {
            assert_eq!(
                patch(input, code("CNXX"), "DE", false).unwrap(),
                b"\0DEXE\0"
            );
        }
        assert_eq!(patch(b"FRXX", code("FRXX"), "US", false).unwrap(), b"USXX");
    }
    #[test]
    fn a_new_country_keeps_the_sku_letter_and_sets_its_own_flag() {
        for (old, new, expected) in [
            ("CNXX", "KR", "KRXX"),
            ("CNXX", "GB", "GBXE"),
            ("CNXX", "NO", "NOXE"),
            ("CNXX", "KZ", "KZXC"),
            ("KZXC", "KR", "KRXX"),
            ("USXU", "KR", "KRXX"),
            ("CNIX", "KR", "KRIX"),
            ("CNIX", "DE", "DEIE"),
            ("CNAX", "KR", "KRXX"),
            ("AUEX", "KR", "KRXX"),
            ("GBZE", "AU", "AUXX"),
            ("MXTX", "PE", "PETX"),
            ("CNXM", "KR", "KRXM"),
            // The same country is never rewritten.
            ("GBXX", "GB", "GBXX"),
            ("CNAM", "CN", "CNAM"),
        ] {
            assert_eq!(code(old).retarget(new).unwrap(), code(expected), "{old}");
        }
        assert!(code("CNXM").retarget("DE").is_err());
        assert!(code("CNXX").retarget("ZZ").is_err());
    }
    #[test]
    fn an_uncommon_code_needs_isolation_and_in_persist_the_code_of_devinfo() {
        let devinfo = b"\x01\0\0\0\0CNIX\0\0\0\0\x01";
        assert_eq!(detect_devinfo(devinfo), Some(code("CNIX")));
        assert_eq!(
            patch(devinfo, code("CNIX"), "KR", false).unwrap(),
            b"\x01\0\0\0\0KRIX\0\0\0\0\x01"
        );
        assert_eq!(detect_devinfo(b"\0CNIX\0\x01"), None);
        assert_eq!(detect_devinfo(b"\0\0\0\0CNIX\0\0\0\0KRIX"), None);

        let persist = b"\0\0\0\0CODE\0\0\0\0CNIX\0\0\0\0NOTE\0\0\0\0";
        assert_eq!(detect_persist(persist, None, "KR"), None);
        assert_eq!(detect_persist(persist, Some(code("CNXX")), "KR"), None);
        // Also when devinfo was already changed by an interrupted run.
        for devinfo in ["CNIX", "KRIX"] {
            let old = detect_persist(persist, Some(code(devinfo)), "KR").unwrap();
            assert_eq!(old, code("CNIX"));
            let patched = patch(persist, old, "KR", true).unwrap();
            assert_eq!(&patched, b"\0\0\0\0CODE\0\0\0\0KRIX\0\0\0\0NOTE\0\0\0\0");
            assert_eq!(persist_fingerprint(persist), persist_fingerprint(&patched));
        }
    }
    #[test]
    fn a_fingerprint_of_an_older_build_still_matches() {
        // Older builds only replaced XX and XE fields of the codes they knew.
        let persist = b"\0CNXX\0\0\0\0CODE\0\0\0\0";
        let old = hash(b"\0ZZXX\0\0\0\0CODE\0\0\0\0");
        assert_ne!(old, persist_fingerprint(persist));
        assert!(persist_matches(&old, persist));
        assert!(persist_matches(&persist_fingerprint(persist), persist));
        assert!(!persist_matches(&old, b"\0CNXX\0\0\0\0NOTE\0\0\0\0"));
        // Without other fields both agree, also after an XC code is written.
        assert!(persist_matches(&hash(b"\0ZZXX\0log"), b"\0KZXC\0log"));
    }
    #[test]
    fn fingerprint_keeps_non_country_bytes_and_log_text() {
        let a = b"\0CNXX\0device-a";
        let b = b"\0KRXX\0device-a";
        let c = b"\0KRXX\0device-b";
        assert_eq!(persist_fingerprint(a), persist_fingerprint(b));
        assert_ne!(persist_fingerprint(a), persist_fingerprint(c));
        assert_ne!(
            persist_fingerprint(b"log CNXX\0"),
            persist_fingerprint(b"log KRXX\0")
        );
    }
    #[test]
    fn invalid_codes_are_rejected_and_short_images_are_safe() {
        for code in ["K", "KOR", "ZZ", "../"] {
            assert!(validate(code).is_err());
        }
        assert_eq!(validate("kr").unwrap(), "KR");
        for data in [b"".as_slice(), b"C", b"CNX"] {
            assert_eq!(detect_persist(data, None, "KR"), None);
            persist_fingerprint(data);
        }
    }
}
