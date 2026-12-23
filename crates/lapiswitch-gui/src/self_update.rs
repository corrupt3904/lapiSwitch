//! Replaces the running program with a newer release, as LTBox does: the
//! archive is downloaded and checked in a temporary folder first, and the old
//! program stays beside the new one until the new one has started.
use lapiswitch_core::msg;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const PROGRAM: &str = "lapiSwitch.exe";
/// How long the new program is watched for a failing start.
const START_WATCH: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Percent of the archive.
    Downloading(i32),
    /// Checking and replacing the program.
    Installing,
    /// The new program runs; this one closes.
    Restarting,
}

/// The release archive for this build. Only the Windows builds replace
/// themselves; the others link to the release page.
fn archive_name(version: &str, os: &str, arch: &str) -> Option<String> {
    let name = match (os, arch) {
        ("windows", "x86_64") => "windows-x64",
        ("windows", "aarch64") => "windows-arm64",
        _ => return None,
    };
    Some(format!("lapiSwitch-v{version}-{name}.zip"))
}

fn this_archive(version: &str) -> Option<String> {
    archive_name(version, std::env::consts::OS, std::env::consts::ARCH)
}

pub fn supported() -> bool {
    this_archive("0.0.0").is_some()
}

/// Installs release `version` over this program and starts it. After `Ok` the
/// caller only has to close; after `Err` this program is still in place.
pub fn install(version: &str, mut stage: impl FnMut(Stage)) -> Result<(), String> {
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    // Found out before anything is downloaded.
    check_writable(&program)?;
    let work = tempfile::tempdir().map_err(|error| error.to_string())?;
    let archive = download(version, work.path(), |percent| {
        stage(Stage::Downloading(percent));
    })?;
    stage(Stage::Installing);
    let backup = replace(&archive, &program)?;
    if let Err(error) = start(Command::new(&program)) {
        return Err(match rename(&backup, &program) {
            Ok(()) => msg!("run_update_start_failed", error = error),
            Err(restore) => kept_at(&backup, &format!("{error}; {restore}")),
        });
    }
    Ok(())
}

fn check_writable(program: &Path) -> Result<(), String> {
    let folder = program.parent().unwrap_or(Path::new("."));
    tempfile::Builder::new()
        .prefix(".lapiSwitch-write-test-")
        .tempfile_in(folder)
        .and_then(|probe| probe.close())
        .map_err(|error| msg!("run_update_folder_not_writable", error = error))
}

/// Downloads the archive of a release and checks it against its `.sha256`.
fn download(
    version: &str,
    folder: &Path,
    mut progress: impl FnMut(i32),
) -> Result<PathBuf, String> {
    use ltbox_core::downloader::{DownloadEvent, build_agent, stream_with_progress};
    let name = this_archive(version).ok_or_else(|| msg!("run_update_no_build"))?;
    let assets = ltbox_core::github::GitHubClient::new(crate::release::REPOSITORY)
        .and_then(|client| client.release_by_tag(&format!("v{version}")))
        .map_err(|error| msg!("run_update_download_failed", error = error))?;
    let url = |name: &str| {
        assets
            .iter()
            .find(|(asset, _)| asset == name)
            .map(|(_, url)| url.as_str())
            .ok_or_else(|| msg!("run_update_no_build"))
    };
    let checksum_url = url(&format!("{name}.sha256"))?;
    let archive_url = url(&name)?;
    let mut fetch = |url: &str, path: &Path, shown: bool| {
        stream_with_progress(&build_agent(), url, path, |event| {
            if let DownloadEvent::ProgressPct { pct, .. } = event
                && shown
            {
                progress(pct);
            }
        })
        .map_err(|error| msg!("run_update_download_failed", error = error))
    };
    let archive = folder.join("release.zip");
    let checksum = folder.join("release.zip.sha256");
    fetch(checksum_url, &checksum, false)?;
    fetch(archive_url, &archive, true)?;
    verify(&archive, &checksum)?;
    Ok(archive)
}

fn verify(archive: &Path, checksum: &Path) -> Result<(), String> {
    let expected = std::fs::read_to_string(checksum).map_err(|error| error.to_string())?;
    let expected = expected.split_whitespace().next().unwrap_or_default();
    let actual = ltbox_core::crypto::sha256_file_hex(archive).map_err(|error| error.to_string())?;
    if expected.eq_ignore_ascii_case(&actual) {
        Ok(())
    } else {
        Err(msg!("run_update_checksum_mismatch"))
    }
}

/// Puts the program of `archive` in the place of `program`, under the same
/// name, and returns where the old one went. Windows can rename a running
/// program but not overwrite it.
fn replace(archive: &Path, program: &Path) -> Result<PathBuf, String> {
    let invalid = |error: &dyn std::fmt::Display| msg!("run_update_archive_invalid", error = error);
    let failed = |error: std::io::Error| msg!("run_update_replace_failed", error = error);
    let file = std::fs::File::open(archive).map_err(|error| error.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|error| invalid(&error))?;
    let mut entry = zip.by_name(PROGRAM).map_err(|error| invalid(&error))?;
    let folder = program.parent().unwrap_or(Path::new("."));
    let mut new = tempfile::Builder::new()
        .prefix(".lapiSwitch-new-")
        .tempfile_in(folder)
        .map_err(failed)?;
    // Reading to the end also checks the CRC of the entry.
    let written = std::io::copy(&mut entry, &mut new).map_err(|error| invalid(&error))?;
    if written == 0 {
        return Err(invalid(&PROGRAM));
    }
    new.as_file().sync_all().map_err(failed)?;
    let backup = folder.join(format!("{}{}", old_prefix(program), std::process::id()));
    rename(program, &backup).map_err(failed)?;
    if let Err(error) = new.persist_noclobber(program) {
        return Err(match rename(&backup, program) {
            Ok(()) => failed(error.error),
            Err(restore) => kept_at(&backup, &format!("{}; {restore}", error.error)),
        });
    }
    Ok(backup)
}

fn kept_at(backup: &Path, error: &str) -> String {
    msg!(
        "run_update_restore_failed",
        path = backup.display(),
        error = error
    )
}

/// Virus scanners hold a new file for a moment, so a rename is tried again.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    for _ in 0..10 {
        if std::fs::rename(from, to).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    std::fs::rename(from, to)
}

/// Starts the new program; one that ends with an error at once has not started.
fn start(mut command: Command) -> Result<(), String> {
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let end = std::time::Instant::now() + START_WATCH;
    while std::time::Instant::now() < end {
        match child.try_wait() {
            Ok(Some(status)) if !status.success() => return Err(status.to_string()),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            _ => break,
        }
    }
    Ok(())
}

fn old_prefix(program: &Path) -> String {
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    format!(".{name}.old-")
}

/// Deletes the program an update replaced. It may still be closing, so this
/// is tried for a while in the background.
pub fn remove_old() {
    if !supported() {
        return;
    }
    std::thread::spawn(|| {
        if let Ok(program) = std::env::current_exe() {
            for _ in 0..10 {
                if remove_old_of(&program) {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    });
}

/// Whether no replaced program is left.
fn remove_old_of(program: &Path) -> bool {
    let prefix = old_prefix(program);
    let Some(entries) = program.parent().and_then(|f| std::fs::read_dir(f).ok()) else {
        return true;
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .all(|entry| std::fs::remove_file(entry.path()).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn archive(folder: &Path, name: &str, content: &[u8]) -> PathBuf {
        let path = folder.join("release.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("README.md", options).unwrap();
        zip.write_all(b"readme").unwrap();
        zip.start_file(name, options).unwrap();
        zip.write_all(content).unwrap();
        zip.finish().unwrap();
        path
    }

    fn files(folder: &Path) -> usize {
        std::fs::read_dir(folder).unwrap().count()
    }

    #[test]
    fn only_windows_builds_have_an_archive() {
        assert_eq!(
            archive_name("0.1.0-pre.2", "windows", "x86_64").unwrap(),
            "lapiSwitch-v0.1.0-pre.2-windows-x64.zip"
        );
        assert_eq!(
            archive_name("0.2.0", "windows", "aarch64").unwrap(),
            "lapiSwitch-v0.2.0-windows-arm64.zip"
        );
        assert_eq!(archive_name("0.2.0", "linux", "x86_64"), None);
        assert_eq!(archive_name("0.2.0", "macos", "aarch64"), None);
        assert_eq!(supported(), cfg!(windows));
    }

    #[test]
    fn a_checksum_must_match_the_archive() {
        let folder = tempfile::tempdir().unwrap();
        let archive = archive(folder.path(), PROGRAM, b"new");
        let checksum = folder.path().join("sum");
        let hash = ltbox_core::crypto::sha256_file_hex(&archive).unwrap();
        for good in [format!("{hash}  lapiSwitch.zip\n"), hash.to_uppercase()] {
            std::fs::write(&checksum, good).unwrap();
            assert!(verify(&archive, &checksum).is_ok());
        }
        for bad in [String::new(), "0".repeat(64), hash[..63].into()] {
            std::fs::write(&checksum, bad).unwrap();
            assert!(verify(&archive, &checksum).is_err());
        }
    }

    #[test]
    fn the_program_is_replaced_under_its_own_name_and_the_old_one_removed_later() {
        let work = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let archive = archive(work.path(), PROGRAM, b"new");
        let program = folder.path().join("renamed by the user.exe");
        let other = folder.path().join(".other.exe.old-1");
        std::fs::write(&program, b"old").unwrap();
        std::fs::write(&other, b"other").unwrap();
        let backup = replace(&archive, &program).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"new");
        assert_eq!(std::fs::read(&backup).unwrap(), b"old");
        assert_eq!(files(folder.path()), 3);
        // A failed start puts the old program back over the new one.
        rename(&backup, &program).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"old");
        let backup = replace(&archive, &program).unwrap();
        assert!(remove_old_of(&program));
        assert!(!backup.exists() && program.exists() && other.exists());
    }

    #[test]
    fn an_unusable_archive_leaves_the_program_alone() {
        let work = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join(PROGRAM);
        std::fs::write(&program, b"old").unwrap();
        for (name, content) in [("other.exe", &b"new"[..]), (PROGRAM, b"")] {
            assert!(replace(&archive(work.path(), name, content), &program).is_err());
        }
        let broken = work.path().join("broken.zip");
        std::fs::write(&broken, b"not a zip").unwrap();
        assert!(replace(&broken, &program).is_err());
        assert_eq!(std::fs::read(&program).unwrap(), b"old");
        assert_eq!(files(folder.path()), 1);
    }

    #[test]
    fn a_program_that_fails_at_once_has_not_started() {
        let test = std::env::current_exe().unwrap();
        let mut good = Command::new(&test);
        good.arg("--list").stdout(std::process::Stdio::null());
        assert!(start(good).is_ok());
        let mut bad = Command::new(&test);
        bad.arg("--no-such-option")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        assert!(start(bad).is_err());
        assert!(start(Command::new(test.with_file_name("missing.exe"))).is_err());
    }

    /// Run by the next test as a copy of this test program.
    #[test]
    #[ignore = "replaces the program it runs in"]
    fn replace_this_program() {
        if let Some(archive) = std::env::var_os("LAPISWITCH_TEST_ARCHIVE") {
            let program = std::env::current_exe().unwrap();
            let backup = replace(Path::new(&archive), &program).unwrap();
            // Windows keeps the running program until it has closed.
            assert_eq!(remove_old_of(&program), !cfg!(windows));
            assert_eq!(backup.exists(), cfg!(windows));
        }
    }

    #[test]
    fn a_running_program_can_replace_itself() {
        let work = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let archive = archive(work.path(), PROGRAM, b"new");
        let program = folder.path().join(PROGRAM);
        std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        let output = Command::new(&program)
            .args(["--ignored", "--exact"])
            .arg("self_update::tests::replace_this_program")
            .env("LAPISWITCH_TEST_ARCHIVE", &archive)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}"
        );
        assert_eq!(std::fs::read(&program).unwrap(), b"new");
        assert!(remove_old_of(&program));
        assert_eq!(files(folder.path()), 1);
    }

    /// Needs the network: a published release can be downloaded and unpacked.
    #[test]
    #[ignore = "downloads a release from GitHub"]
    fn downloads_and_unpacks_a_published_release() {
        if !supported() {
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let mut last = 0;
        let archive = download("0.1.0-pre.2", work.path(), |percent| last = percent).unwrap();
        let program = work.path().join("lapi.exe");
        std::fs::write(&program, b"old").unwrap();
        replace(&archive, &program).unwrap();
        assert!(std::fs::read(&program).unwrap().starts_with(b"MZ"));
        assert!((0..=100).contains(&last));
    }
}
