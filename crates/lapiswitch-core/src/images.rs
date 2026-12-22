//! Local file tools ported from LTBox's advanced tasks: the AVB report of
//! image files and the decryption of `.x` files. No device is contacted.

use std::path::{Path, PathBuf};

use crate::avb_info;
use crate::firmware;

const SEPARATOR: &str = "\n\n================================================================\n\n";

/// The `avbtool info_image` report of every file, headed by how many of them
/// hold AVB metadata. The files are only read.
pub fn report(paths: &[PathBuf]) -> Result<String, String> {
    let mut with_avb = 0;
    let mut sections = Vec::with_capacity(paths.len());
    for path in paths {
        let size = std::fs::metadata(path)
            .map_err(|error| format!("{}: {error}", path.display()))?
            .len();
        if size == 0 {
            sections.push(format!(
                "Image:                   {}\nFile size:               0 bytes\n{}",
                path.display(),
                crate::msg!("core_images_empty_file")
            ));
            continue;
        }
        let section = avbtool_rs::info::generate_info_report(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        with_avb += usize::from(avb_info::read_avb(path).is_ok());
        sections.push(section.trim_end().to_owned());
    }
    Ok(format!(
        "{}\n\n{}",
        crate::msg!("core_images_summary", count = paths.len(), avb = with_avb),
        sections.join(SEPARATOR)
    ))
}

/// The `.x` files of a folder, or of its `image` folder when it has none.
fn encrypted_files(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let list = |dir: &Path| -> Result<Vec<PathBuf>, String> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|error| format!("{}: {error}", dir.display()))?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file() && firmware::has_extension(path, "x"))
            .collect();
        files.sort();
        Ok(files)
    };
    let mut files = list(folder)?;
    let image = folder.join("image");
    if files.is_empty() && image.is_dir() {
        files = list(&image)?;
    }
    if files.is_empty() {
        return Err(crate::msg!("core_xml_no_files", folder = folder.display()));
    }
    Ok(files)
}

/// Decrypts every `.x` file of `folder` to `<name>.xml` in `output` and
/// returns how many. Nothing is written unless all of them decrypt, and a
/// different file that already has one of the names is never replaced.
pub fn convert_xml(folder: &Path, output: &Path) -> Result<usize, String> {
    let sources = encrypted_files(folder)?;
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut names = Vec::with_capacity(sources.len());
    for source in &sources {
        let name = format!(
            "{}.xml",
            source.file_stem().unwrap_or_default().to_string_lossy()
        );
        let decrypted = scratch.path().join(&name);
        if decrypted.exists() {
            return Err(crate::msg!("core_xml_same_name", name = name));
        }
        ltbox_core::crypto::decrypt_file(source, &decrypted)
            .map_err(|error| format!("{}: {error}", source.display()))?;
        let target = output.join(&name);
        if target.exists() {
            let read = |path: &Path| {
                std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
            };
            if read(&target)? != read(&decrypted)? {
                return Err(crate::msg!("core_xml_exists", path = target.display()));
            }
        }
        names.push(name);
    }
    std::fs::create_dir_all(output).map_err(|error| format!("{}: {error}", output.display()))?;
    for name in &names {
        let target = output.join(name);
        std::fs::copy(scratch.path().join(name), &target)
            .map_err(|error| format!("{}: {error}", target.display()))?;
    }
    Ok(names.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_empty_images_are_reported_without_metadata() {
        let root = tempfile::tempdir().unwrap();
        let plain = root.path().join("plain.img");
        let empty = root.path().join("empty.img");
        std::fs::write(&plain, [0u8; 4096]).unwrap();
        std::fs::write(&empty, []).unwrap();
        let text = report(&[plain.clone(), empty.clone()]).unwrap();
        assert!(text.contains(&plain.display().to_string()));
        assert!(text.contains("No AVB metadata found."));
        assert!(text.contains(&crate::msg!("core_images_empty_file")));
        assert!(text.starts_with(&crate::msg!("core_images_summary", count = 2, avb = 0)));
        assert!(report(&[root.path().join("missing.img")]).is_err());
    }

    #[test]
    fn a_folder_without_or_with_damaged_x_files_creates_nothing() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("xml");
        assert!(convert_xml(root.path(), &output).is_err());
        std::fs::create_dir(root.path().join("image")).unwrap();
        std::fs::write(root.path().join("image/rawprogram0.x"), [0u8; 64]).unwrap();
        let error = convert_xml(root.path(), &output).unwrap_err();
        assert!(error.contains("rawprogram0.x"), "{error}");
        assert!(!output.exists());
    }
}
