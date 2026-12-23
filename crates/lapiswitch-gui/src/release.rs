//! The version of this build and the check for a newer release on GitHub.
use semver::Version;
use serde::Deserialize;

pub const REPOSITORY: &str = "corrupt3904/lapiSwitch";

/// The release tag set by the build workflow (`v0.1.0-pre.2`). Every other
/// build only knows the version of `Cargo.toml`, which has no prerelease part.
const TAG: Option<&str> = option_env!("LAPISWITCH_RELEASE");

/// The version of this build, without the leading `v`.
pub fn version() -> &'static str {
    TAG.and_then(|tag| tag.strip_prefix('v'))
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// The version with the commit it was built from: `v0.1.0 (1a2b3c4)`.
pub fn label() -> String {
    match option_env!("LAPISWITCH_COMMIT") {
        Some(commit) => format!("v{} ({commit})", version()),
        None => format!("v{}", version()),
    }
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// The highest release above `current`. Prereleases are only offered to a
/// prerelease.
fn newest(current: &str, releases: Vec<Release>) -> Option<Version> {
    let current = Version::parse(current).ok()?;
    releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let version = Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
            let prerelease = release.prerelease || !version.pre.is_empty();
            (!prerelease || !current.pre.is_empty()).then_some(version)
        })
        .filter(|version| *version > current)
        .max()
}

/// A newer release than this build; `None` also when GitHub is unreachable.
pub fn check() -> Option<String> {
    let releases = ltbox_core::github::GitHubClient::new(REPOSITORY)
        .ok()?
        .releases()
        .ok()?;
    newest(version(), releases).map(|version| version.to_string())
}

/// Opens the page of a release found by [`check`] in the web browser.
pub fn open_page(version: &str) -> std::io::Result<()> {
    let url = page(version);
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(url)
        .spawn()
        .map(drop)
}

fn page(version: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/tag/v{version}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(current: &str, tags: &[&str]) -> Option<String> {
        let releases = tags
            .iter()
            .map(|tag| Release {
                tag_name: tag.trim_start_matches("draft:").into(),
                draft: tag.starts_with("draft:"),
                prerelease: tag.contains('-'),
            })
            .collect();
        newest(current, releases).map(|version| version.to_string())
    }

    #[test]
    fn a_prerelease_is_offered_every_newer_release() {
        let tags = ["v0.1.0-pre.2", "v0.1.0-pre.10", "v0.1.0-pre.9"];
        assert_eq!(found("0.1.0-pre.2", &tags).as_deref(), Some("0.1.0-pre.10"));
        assert_eq!(found("0.1.0-pre.10", &tags), None);
        assert_eq!(
            found("0.1.0-pre.2", &["v0.1.0", "v0.1.0-pre.3"]).as_deref(),
            Some("0.1.0")
        );
    }

    #[test]
    fn other_builds_are_offered_stable_releases_only() {
        assert_eq!(found("0.1.0", &["v0.1.0-pre.2", "v0.2.0-pre.1"]), None);
        assert_eq!(
            found("0.1.0", &["v0.2.0-pre.1", "v0.1.1"]).as_deref(),
            Some("0.1.1")
        );
        let marked = Release {
            tag_name: "v0.3.0".into(),
            draft: false,
            prerelease: true,
        };
        assert_eq!(newest("0.1.0", vec![marked]), None);
    }

    #[test]
    fn drafts_and_other_tags_are_ignored() {
        assert_eq!(
            found(
                "0.1.0",
                &["draft:v0.2.0", "latest", "0.3.0", "v1", "v0.1.0"]
            ),
            None
        );
        assert_eq!(found("0.1.0", &[]), None);
    }

    #[test]
    fn this_build_has_a_version_and_a_release_page() {
        Version::parse(version()).unwrap();
        let label = label();
        let rest = label.strip_prefix(&format!("v{}", version())).unwrap();
        if !rest.is_empty() {
            let commit = rest.strip_prefix(" (").unwrap().strip_suffix(')').unwrap();
            assert!(commit.len() >= 7 && commit.chars().all(|c| c.is_ascii_hexdigit()));
        }
        assert_eq!(
            page("0.1.0-pre.3"),
            "https://github.com/corrupt3904/lapiSwitch/releases/tag/v0.1.0-pre.3"
        );
    }

    /// Needs the network: the published releases can be read.
    #[test]
    #[ignore = "reads the release list from GitHub"]
    fn reads_the_published_releases() {
        let releases = ltbox_core::github::GitHubClient::new(REPOSITORY)
            .unwrap()
            .releases()
            .unwrap();
        assert!(newest("0.0.0-0", releases).is_some());
    }
}
