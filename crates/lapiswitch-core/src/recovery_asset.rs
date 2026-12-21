//! A device's pinned upstream TWRP Release (`[twrp]` in device.toml). Cache
//! contents are verified on every use.
use crate::device::Device;
use std::path::{Path, PathBuf};

pub fn size(device: Device) -> u64 {
    device.twrp().size
}
pub fn verify(device: Device, path: &Path) -> Result<(), String> {
    let twrp = device.twrp();
    if crate::backup::hash_file(path, None)? != (twrp.size, twrp.sha256.to_owned()) {
        return Err(crate::msg!("core_twrp_mismatch", device = device));
    }
    Ok(())
}
pub fn acquire(device: Device, cache: &Path, log: &mut Vec<String>) -> Result<PathBuf, String> {
    let twrp = device.twrp();
    // Per-device folders: two devices never share or overwrite a release.
    let path = cache.join(device.model()).join(twrp.tag).join(twrp.name);
    if path.exists() {
        verify(device, &path)?;
        return Ok(path);
    }
    crate::live!(
        log,
        "{}",
        crate::msg!("core_twrp_download", device = device, tag = twrp.tag)
    );
    ltbox_core::downloader::download_to_file(twrp.url, &path).map_err(|e| e.to_string())?;
    verify(device, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Run by the weekly workflow: the pinned releases must stay available.
    #[test]
    #[ignore = "weekly_fetch: downloads the TWRP release of every device"]
    fn weekly_fetch_pinned_twrp_releases() {
        for device in Device::all() {
            let cache = tempfile::tempdir().unwrap();
            let path = acquire(device, cache.path(), &mut Vec::new())
                .unwrap_or_else(|error| panic!("{device}: {error}"));
            assert!(path.is_file());
        }
    }
}
