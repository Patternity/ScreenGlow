//! Provider-independent releases and the choice of an update.

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::PRODUCT;

/// Which releases a user receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Channel {
    /// Published, non-prerelease versions only.
    #[default]
    Stable,
    /// Stable releases and prereleases.
    Prerelease,
}

/// A downloadable file attached to a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    /// File name.
    pub name: String,
    /// Size in bytes reported by the provider.
    pub size: u64,
    /// Download location.
    pub url: String,
}

/// A published release as the provider describes it (unauthenticated metadata).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// The Git tag (`v0.2.0`).
    pub tag: String,
    /// Display name.
    pub name: String,
    /// Draft releases are never offered.
    pub draft: bool,
    /// Marked as a prerelease by the publisher.
    pub prerelease: bool,
    /// Provider release notes (the signed manifest's notes take precedence).
    pub notes: String,
    /// Attached files.
    pub assets: Vec<Asset>,
}

impl Release {
    /// The semantic version of the tag (`v` prefix optional), if it is one.
    pub fn version(&self) -> Option<Version> {
        let version = Version::parse(self.tag.strip_prefix('v').unwrap_or(&self.tag)).ok()?;
        version.build.is_empty().then_some(version)
    }

    /// Whether the release belongs to the prerelease channel.
    pub fn is_prerelease(&self) -> bool {
        self.prerelease || self.version().is_some_and(|version| !version.pre.is_empty())
    }

    /// The attached file named `name`.
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

/// Release asset name of the manifest for `version`.
pub fn manifest_name(version: &Version) -> String {
    format!("{PRODUCT}-{version}-manifest.json")
}

/// Release asset name of the manifest signature for `version`.
pub fn signature_name(version: &Version) -> String {
    format!("{}.sig", manifest_name(version))
}

/// The newest release newer than `current` on `channel` that carries a signed manifest.
///
/// Drafts, tags that are not versions, versions not above `current` (no downgrade or
/// reinstall) and, on the stable channel, prereleases are skipped.
pub fn newest_update<'a>(
    releases: &'a [Release],
    current: &Version,
    channel: Channel,
) -> Option<(Version, &'a Release)> {
    releases
        .iter()
        .filter(|release| !release.draft)
        .filter(|release| channel == Channel::Prerelease || !release.is_prerelease())
        .filter_map(|release| Some((release.version()?, release)))
        .filter(|(version, _)| version > current)
        .filter(|(version, release)| {
            release.asset(&manifest_name(version)).is_some()
                && release.asset(&signature_name(version)).is_some()
        })
        .max_by(|(first, _), (second, _)| first.cmp(second))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool, draft: bool) -> Release {
        let version = Version::parse(tag.trim_start_matches('v')).ok();
        let assets = version
            .map(|version| {
                vec![
                    Asset {
                        name: manifest_name(&version),
                        size: 1,
                        url: String::new(),
                    },
                    Asset {
                        name: signature_name(&version),
                        size: 1,
                        url: String::new(),
                    },
                ]
            })
            .unwrap_or_default();
        Release {
            tag: tag.into(),
            name: tag.into(),
            draft,
            prerelease,
            notes: String::new(),
            assets,
        }
    }

    fn chosen(releases: &[Release], current: &str, channel: Channel) -> Option<String> {
        newest_update(releases, &Version::parse(current).expect("version"), channel)
            .map(|(version, _)| version.to_string())
    }

    #[test]
    fn stable_ignores_drafts_and_prereleases() {
        let releases = [
            release("v0.2.0", false, false),
            release("v0.3.0-beta.1", false, false),
            release("v0.4.0", true, false),
            release("v0.5.0", false, true),
            release("nightly", false, false),
        ];
        assert_eq!(
            chosen(&releases, "0.1.0", Channel::Stable).as_deref(),
            Some("0.2.0")
        );
        assert_eq!(
            chosen(&releases, "0.1.0", Channel::Prerelease).as_deref(),
            Some("0.4.0")
        );
    }

    #[test]
    fn no_update_downgrade_or_reinstall_is_offered() {
        let releases = [release("v0.1.0", false, false), release("v0.0.9", false, false)];
        assert_eq!(chosen(&releases, "0.1.0", Channel::Stable), None);
        assert_eq!(chosen(&[], "0.1.0", Channel::Stable), None);
        // 0.2.0 is newer than its own prereleases.
        let releases = [release("v0.2.0-rc.1", false, false)];
        assert_eq!(chosen(&releases, "0.2.0", Channel::Prerelease), None);
        assert_eq!(
            chosen(&releases, "0.2.0-beta.1", Channel::Prerelease).as_deref(),
            Some("0.2.0-rc.1")
        );
    }

    #[test]
    fn releases_without_a_signed_manifest_are_skipped() {
        let mut unsigned = release("v0.3.0", false, false);
        unsigned.assets.pop();
        let releases = [release("v0.2.0", false, false), unsigned];
        assert_eq!(
            chosen(&releases, "0.1.0", Channel::Stable).as_deref(),
            Some("0.2.0")
        );
    }
}
