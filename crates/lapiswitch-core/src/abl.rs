//! Static check of an ABL image for the unsigned NO_AVB fallback path
//! (CVE-2026-24090), ported from LTBox `ltbox-patch/src/abl/{pe,vulns}.rs`.
//! The verdict is a byte-signature hint, not proof that the path is reachable.

use std::io::Read;
use std::ops::Range;

const LZMA_OFFSET: usize = 0x1078;
const MAX_DECOMPRESSED_SIZE: usize = 64 * 1024 * 1024;
const MAX_INPUT_SIZE: usize = MAX_DECOMPRESSED_SIZE * 4;
const MAX_PE_CANDIDATES: usize = 64;
const MAX_LZMA_STARTS: usize = 256;
const MAX_DECODED_BYTES: usize = 2 * MAX_DECOMPRESSED_SIZE;
const MAX_PE_LAYERS: usize = 16;

const NO_AVB_STRINGS: &[&[u8]] = &[
    b"NoAVBLoadReqImage",
    b"LoadImageNoAuthWrapper",
    b"LoadImageNoAuth",
];
const LOAD_AND_AUTH_VB2: &[u8] = b"LoadImageAndAuthVB2";
const RUNTIME_VBMETA: &str = "vbmeta_a";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoAvbState {
    /// NO_AVB path markers, the runtime `vbmeta_a` partition name and
    /// `LoadImageAndAuthVB2` are all present in the LinuxLoader PE.
    Vulnerable,
    /// `LoadImageAndAuthVB2` exists without the NO_AVB path markers.
    Patched,
    /// `LoadImageAndAuthVB2` is absent.
    NotPresent,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AblError {
    #[error("ABL input exceeds {MAX_INPUT_SIZE} bytes")]
    Input,
    #[error("ABL LZMA scan exceeds {MAX_LZMA_STARTS} candidate offsets")]
    Starts,
    #[error("ABL LZMA output reached the {MAX_DECODED_BYTES}-byte scan limit")]
    Bytes,
    #[error("ABL scan exceeds {MAX_PE_LAYERS} PE layers")]
    Layers,
    #[error("ABL LinuxLoader PE image not found")]
    NoPe,
}

/// Reads an ABL image (ELF container with an LZMA-compressed LinuxLoader, or
/// a PE directly) and returns LTBox's NO_AVB verdict.
pub fn inspect_abl(raw: &[u8]) -> Result<NoAvbState, AblError> {
    Ok(no_avb_state(&linuxloader_pe(raw)?))
}

/// Extracts the LinuxLoader PE image an ABL carries (the same one `inspect_abl`
/// judges), so a caller can also identify the device the image names.
pub fn linuxloader_pe(raw: &[u8]) -> Result<Vec<u8>, AblError> {
    if raw.len() > MAX_INPUT_SIZE {
        return Err(AblError::Input);
    }
    load_linuxloader(raw)?.ok_or(AblError::NoPe)
}

/// Whole-token, case-insensitive occurrences of `needle` in `data`, ported
/// from LTBox `abl/device.rs`: a match must not abut an ASCII alphanumeric on
/// either side, so `TB520FU` is not counted inside `TB520FUX`.
pub fn count_token(data: &[u8], needle: &str) -> usize {
    let needle = needle.as_bytes();
    if needle.is_empty() || data.len() < needle.len() {
        return 0;
    }
    let mut count = 0usize;
    let mut index = 0usize;
    while index + needle.len() <= data.len() {
        let before_ok = index == 0 || !data[index - 1].is_ascii_alphanumeric();
        let end = index + needle.len();
        let after_ok = end == data.len() || !data[end].is_ascii_alphanumeric();
        if before_ok && after_ok && data[index..end].eq_ignore_ascii_case(needle) {
            count += 1;
            index = end;
        } else {
            index += 1;
        }
    }
    count
}

/// LTBox `load_linuxloader(raw, Decoder::LzmaRust, TieBreak::Last)`: the
/// largest PE candidate, the latest one on equal sizes.
fn load_linuxloader(raw: &[u8]) -> Result<Option<Vec<u8>>, AblError> {
    if raw.starts_with(b"MZ") {
        return Ok(largest(raw).map(|range| raw[range].to_vec()));
    }
    let mut starts = Vec::new();
    if raw.len() > LZMA_OFFSET {
        starts.push(LZMA_OFFSET);
    }
    for (offset, window) in raw.windows(3).enumerate() {
        if window == [0x5d, 0, 0] && offset != LZMA_OFFSET {
            if starts.len() >= MAX_LZMA_STARTS {
                return Err(AblError::Starts);
            }
            starts.push(offset);
        }
    }
    let mut bytes = MAX_DECODED_BYTES;
    let mut layers = MAX_PE_LAYERS;
    let mut best: Option<(Vec<u8>, Range<usize>)> = None;
    for start in starts {
        let Some(data) = decode_layer(&raw[start..], &mut bytes)? else {
            continue;
        };
        let Some(candidate) = largest(&data) else {
            continue;
        };
        layers = layers.checked_sub(1).ok_or(AblError::Layers)?;
        // TieBreak::Last: an equally large later candidate replaces the earlier one.
        if best
            .as_ref()
            .is_none_or(|(_, current)| candidate.len() >= current.len())
        {
            best = Some((data, candidate));
        }
    }
    Ok(best.map(|(data, range)| data[range].to_vec()))
}

fn decode_layer(stream: &[u8], remaining: &mut usize) -> Result<Option<Vec<u8>>, AblError> {
    if stream.len() > MAX_INPUT_SIZE {
        return Err(AblError::Input);
    }
    if let Some(size) = read_u64_le(stream, 5)
        && (size == u64::MAX || size <= MAX_DECOMPRESSED_SIZE as u64)
        && let Some(data) = attempt(stream, remaining)?
    {
        return Ok(Some(data));
    }
    // A raw LZMA1 stream starts with its properties byte instead of a 13-byte header.
    let Some((properties, payload)) = stream.split_at_checked(5) else {
        return Ok(None);
    };
    if properties.first() != Some(&0x5d) {
        return Ok(None);
    }
    let mut header = [0xff; 13];
    header[..5].copy_from_slice(properties);
    attempt(header.as_slice().chain(payload), remaining)
}

fn attempt(
    input: impl std::io::BufRead,
    remaining: &mut usize,
) -> Result<Option<Vec<u8>>, AblError> {
    let limit = (*remaining).min(MAX_DECOMPRESSED_SIZE + 1) as u64;
    let mut data = Vec::new();
    let Ok(reader) =
        lzma_rust2::LzmaReader::new_mem_limit(input, (MAX_DECOMPRESSED_SIZE / 1024) as u32, None)
    else {
        return Ok(None);
    };
    let result = reader.take(limit).read_to_end(&mut data);
    *remaining = remaining.checked_sub(data.len()).ok_or(AblError::Bytes)?;
    // At the aggregate boundary take() can hide a truncated stream.
    if *remaining == 0 {
        return Err(AblError::Bytes);
    }
    Ok((result.is_ok() && (64..=MAX_DECOMPRESSED_SIZE).contains(&data.len())).then_some(data))
}

/// LTBox `find_pe_candidates`: ranges of structurally valid PE images.
fn find_pe_candidates(data: &[u8]) -> Vec<Range<usize>> {
    let mut images = Vec::new();
    let mut cursor = 0usize;
    while cursor < data.len() && images.len() < MAX_PE_CANDIDATES {
        let Some(relative_mz) = data
            .get(cursor..)
            .and_then(|tail| memchr::memmem::find(tail, b"MZ"))
        else {
            break;
        };
        let Some(mz) = cursor.checked_add(relative_mz) else {
            break;
        };
        cursor = match mz.checked_add(2) {
            Some(next) => next,
            None => break,
        };
        let Some(dos_end) = mz.checked_add(0x40) else {
            continue;
        };
        if dos_end > data.len() {
            continue;
        }
        let Some(e_lfanew) = read_u32_le(data, mz + 0x3c).map(|value| value as usize) else {
            continue;
        };
        let Some(pe_header) = mz.checked_add(e_lfanew) else {
            continue;
        };
        let Some(pe_fixed_end) = pe_header.checked_add(24) else {
            continue;
        };
        if pe_header < mz || pe_fixed_end > data.len() {
            continue;
        }
        if data.get(pe_header..pe_header + 4) != Some(b"PE\0\0".as_slice()) {
            continue;
        }
        let Some(number_of_sections) = read_u16_le(data, pe_header + 6).map(usize::from) else {
            continue;
        };
        let Some(optional_size) = read_u16_le(data, pe_header + 20).map(usize::from) else {
            continue;
        };
        if !(1..=96).contains(&number_of_sections) || optional_size < 0x60 {
            continue;
        }
        let optional = pe_header + 24;
        let Some(optional_end) = optional.checked_add(optional_size) else {
            continue;
        };
        if optional_end > data.len() || !matches!(read_u16_le(data, optional), Some(0x10b | 0x20b))
        {
            continue;
        }
        let section_table = optional_end;
        let Some(table_size) = number_of_sections.checked_mul(40) else {
            continue;
        };
        let Some(table_end) = section_table.checked_add(table_size) else {
            continue;
        };
        if table_end > data.len() {
            continue;
        }
        let Some(size_of_headers) = read_u32_le(data, optional + 60).map(|value| value as usize)
        else {
            continue;
        };
        let mut real_size = size_of_headers.max(table_end - mz);
        let mut valid = true;
        for index in 0..number_of_sections {
            let Some(section) = section_table.checked_add(index * 40) else {
                valid = false;
                break;
            };
            let Some(raw_size) = read_u32_le(data, section + 16).map(|value| value as usize) else {
                valid = false;
                break;
            };
            let Some(raw_offset) = read_u32_le(data, section + 20).map(|value| value as usize)
            else {
                valid = false;
                break;
            };
            let Some(raw_end) = raw_offset.checked_add(raw_size) else {
                valid = false;
                break;
            };
            if raw_size != 0 && raw_end > data.len() - mz {
                valid = false;
                break;
            }
            real_size = real_size.max(raw_end);
        }
        let Some(image_end) = mz.checked_add(real_size) else {
            continue;
        };
        if !valid || real_size == 0 || image_end > data.len() {
            continue;
        }
        images.push(mz..image_end);
    }
    images
}

/// The largest candidate; `max_by_key` returns the last of equally large ones.
fn largest(data: &[u8]) -> Option<Range<usize>> {
    find_pe_candidates(data).into_iter().max_by_key(Range::len)
}

/// LTBox `vulns.rs` `no_avb` for the extracted LinuxLoader PE data.
fn no_avb_state(pe: &[u8]) -> NoAvbState {
    let contains = |needle: &[u8]| !needle.is_empty() && memchr::memmem::find(pe, needle).is_some();
    let no_avb_path = NO_AVB_STRINGS.iter().any(|needle| contains(needle))
        && contains_wide_utf16(pe, RUNTIME_VBMETA)
        && contains(LOAD_AND_AUTH_VB2);
    if no_avb_path {
        NoAvbState::Vulnerable
    } else if contains(LOAD_AND_AUTH_VB2) {
        NoAvbState::Patched
    } else {
        NoAvbState::NotPresent
    }
}

fn contains_wide_utf16(data: &[u8], text: &str) -> bool {
    let mut needle = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        needle.extend_from_slice(&unit.to_le_bytes());
    }
    memchr::memmem::find(data, &needle).is_some()
}

fn read_u16_le(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u64_le(data: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = data.get(offset..offset.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    }

    /// Minimal one-section PE32+ with `payload` as the first section's raw data.
    pub(crate) fn synthetic_pe(payload: &[u8]) -> Vec<u8> {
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
        pe[HEADERS..].copy_from_slice(payload);
        pe
    }

    fn markers(no_avb: bool, wide_vbmeta: bool, vb2: bool) -> Vec<u8> {
        let mut data = Vec::new();
        if no_avb {
            data.extend_from_slice(b"NoAVBLoadReqImage");
        }
        if wide_vbmeta {
            data.extend_from_slice(&wide("vbmeta_a"));
        }
        if vb2 {
            data.extend_from_slice(b"LoadImageAndAuthVB2");
        }
        data
    }

    #[test]
    fn no_avb_needs_every_marker_in_the_linuxloader_pe() {
        assert_eq!(
            inspect_abl(&synthetic_pe(&markers(true, true, true))),
            Ok(NoAvbState::Vulnerable)
        );
        assert_eq!(
            inspect_abl(&synthetic_pe(&markers(false, true, true))),
            Ok(NoAvbState::Patched)
        );
        assert_eq!(
            inspect_abl(&synthetic_pe(&markers(true, false, true))),
            Ok(NoAvbState::Patched)
        );
        assert_eq!(
            inspect_abl(&synthetic_pe(&markers(true, true, false))),
            Ok(NoAvbState::NotPresent)
        );
        assert_eq!(inspect_abl(&synthetic_pe(b"")), Ok(NoAvbState::NotPresent));
    }

    #[test]
    fn each_no_avb_marker_alone_satisfies_the_path_check() {
        for marker in NO_AVB_STRINGS {
            let mut payload = marker.to_vec();
            payload.extend_from_slice(&wide(RUNTIME_VBMETA));
            payload.extend_from_slice(LOAD_AND_AUTH_VB2);
            assert_eq!(
                inspect_abl(&synthetic_pe(&payload)),
                Ok(NoAvbState::Vulnerable),
                "{:?}",
                String::from_utf8_lossy(marker)
            );
        }
    }

    #[test]
    fn plain_ascii_vbmeta_a_or_truncated_wide_name_is_not_the_runtime_partition() {
        for runtime in [
            b"vbmeta_a".to_vec(),
            wide("vbmeta_a").into_iter().take(7).collect(),
        ] {
            let mut payload = b"NoAVBLoadReqImage".to_vec();
            payload.extend_from_slice(&runtime);
            payload.extend_from_slice(LOAD_AND_AUTH_VB2);
            assert_eq!(
                inspect_abl(&synthetic_pe(&payload)),
                Ok(NoAvbState::Patched)
            );
        }
    }

    #[test]
    fn count_token_matches_whole_tokens_case_insensitively() {
        // `_` is not alphanumeric, so `lapis` in `lapis_w` is a whole token too.
        assert_eq!(count_token(b"\0lapis\0lapis_w\0LAPIS\0", "lapis"), 3);
        // Abutting an alphanumeric on either side is not a whole-token match.
        assert_eq!(count_token(b"TB520FUX TB520FU0", "TB520FU"), 0);
        assert_eq!(count_token(b"path/mojito-row\0", "mojito"), 1);
        assert_eq!(count_token(b"anything", ""), 0);
        assert_eq!(count_token(b"ab", "abcdef"), 0);
    }

    #[test]
    fn linuxloader_pe_returns_the_same_image_inspect_judges() {
        let payload = markers(true, true, true);
        let pe = synthetic_pe(&payload);
        let extracted = linuxloader_pe(&pe).unwrap();
        assert_eq!(no_avb_state(&extracted), NoAvbState::Vulnerable);
        assert!(extracted.windows(payload.len()).any(|w| w == payload));
        assert_eq!(linuxloader_pe(&[0x77; 4096]), Err(AblError::NoPe));
    }

    #[test]
    fn input_without_a_linuxloader_pe_is_an_error_not_a_verdict() {
        assert_eq!(inspect_abl(&[]), Err(AblError::NoPe));
        assert_eq!(inspect_abl(&[0x77; 4096]), Err(AblError::NoPe));
        // Markers in plain bytes without a PE structure are not inspected.
        assert_eq!(inspect_abl(&markers(true, true, true)), Err(AblError::NoPe));
    }

    #[test]
    fn the_largest_pe_candidate_wins_and_later_ties_replace_earlier_ones() {
        let small = synthetic_pe(&markers(false, false, true));
        let vulnerable = synthetic_pe(&markers(true, true, true));
        let mut payload = small.clone();
        payload.extend_from_slice(&vulnerable);
        assert_eq!(
            inspect_abl(&payload),
            Ok(NoAvbState::Vulnerable),
            "the larger second PE wins"
        );
        let mut payload = vulnerable.clone();
        payload.extend_from_slice(&small);
        assert_eq!(
            inspect_abl(&payload),
            Ok(NoAvbState::Vulnerable),
            "the larger first PE wins"
        );
        // Equal sizes: the later candidate replaces the earlier one.
        let mut patched_payload = markers(false, true, true);
        patched_payload.resize(markers(true, true, true).len(), 0);
        let patched = synthetic_pe(&patched_payload);
        assert_eq!(vulnerable.len(), patched.len());
        let mut payload = vulnerable.clone();
        payload.extend_from_slice(&patched);
        assert_eq!(
            inspect_abl(&payload),
            Ok(NoAvbState::Patched),
            "TieBreak::Last picks the later PE"
        );
    }

    #[test]
    fn a_pe_without_the_vb2_marker_is_not_present_even_when_large() {
        let patched = synthetic_pe(&markers(false, true, true));
        let mut no_vb2_payload = markers(true, true, false);
        no_vb2_payload.resize(256, 0);
        let no_vb2 = synthetic_pe(&no_vb2_payload);
        let mut payload = patched;
        payload.extend_from_slice(&no_vb2);
        assert_eq!(inspect_abl(&payload), Ok(NoAvbState::NotPresent));
    }

    fn lzma_alone(data: &[u8]) -> Vec<u8> {
        let options = lzma_rust2::LzmaOptions::with_preset(1);
        let mut writer =
            lzma_rust2::LzmaWriter::new_use_header(Vec::new(), &options, Some(data.len() as u64))
                .unwrap();
        std::io::Write::write_all(&mut writer, data).unwrap();
        writer.finish().unwrap()
    }

    #[test]
    fn an_abl_container_is_scanned_for_its_compressed_linuxloader() {
        for (state, payload) in [
            (NoAvbState::Vulnerable, markers(true, true, true)),
            (NoAvbState::Patched, markers(false, true, true)),
            (NoAvbState::NotPresent, b"nothing here".to_vec()),
        ] {
            let pe = synthetic_pe(&payload);
            let mut container = b"\x7fELF".to_vec();
            container.resize(LZMA_OFFSET, 0);
            container.extend_from_slice(&lzma_alone(&pe));
            assert_eq!(inspect_abl(&container), Ok(state));
        }
        // No compressed LinuxLoader at all.
        let mut empty = vec![0u8; LZMA_OFFSET + 64];
        empty[0..4].copy_from_slice(b"\x7fELF");
        assert_eq!(inspect_abl(&empty), Err(AblError::NoPe));
    }
}
