//! The release manifest: what a release contains, for which platforms, and how to check it.
//!
//! A manifest is a JSON document published next to the release artifacts and signed with
//! Ed25519 ([`crate::signature`]). The signature covers the exact bytes, so the manifest is
//! parsed only after it was verified. Every artifact names its platform, Rust target, size
//! and SHA-256 and lists the distribution files it contains; an updater replaces exactly
//! those files and nothing else.
//!
//! ```json
//! {
//!   "schema": 1, "product": "ScreenGlow", "version": "0.2.0", "prerelease": false,
//!   "commit": "<40 hex>", "sglp_revision": "<40 hex>", "toolchain": "rustc 1.97.1",
//!   "config_format": 3, "notes": "…",
//!   "artifacts": [{
//!     "os": "linux", "arch": "x86_64", "target": "x86_64-unknown-linux-gnu",
//!     "name": "ScreenGlow-0.2.0-linux-x86_64.zip", "size": 9000000, "sha256": "<64 hex>",
//!     "files": [{"path": "screenglow", "size": 17000000, "sha256": "<64 hex>", "executable": true}]
//!   }]
//! }
//! ```

use semver::Version;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{PRODUCT, Platform};

/// The manifest schema this build reads and writes.
pub const SCHEMA: u64 = 1;
/// The folder every archive entry lives under.
pub const ARCHIVE_ROOT: &str = "ScreenGlow";
/// Largest accepted manifest document.
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
/// Largest accepted artifact (compressed) and distribution (uncompressed).
pub const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;
/// Most files a distribution may contain.
pub const MAX_FILES: usize = 64;

/// A release manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Manifest schema version.
    pub schema: u64,
    /// Always `ScreenGlow`.
    pub product: String,
    /// Semantic version without a leading `v`.
    pub version: String,
    /// Whether the release belongs to the prerelease channel only.
    pub prerelease: bool,
    /// Source commit the artifacts were built from.
    pub commit: String,
    /// Pinned SGLP dependency revision.
    pub sglp_revision: String,
    /// Compiler used for the build.
    pub toolchain: String,
    /// Configuration format this version writes (`screenglow_core::config::FORMAT_VERSION`).
    pub config_format: u64,
    /// Release notes (plain text).
    pub notes: String,
    /// One artifact per platform.
    pub artifacts: Vec<Artifact>,
}

/// A downloadable distribution archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    /// Operating system (`linux`, `windows`).
    pub os: String,
    /// CPU architecture (`x86_64`).
    pub arch: String,
    /// Rust target triple of the build.
    pub target: String,
    /// Release asset name.
    pub name: String,
    /// Size of the archive in bytes.
    pub size: u64,
    /// SHA-256 of the archive.
    pub sha256: String,
    /// Every file of the distribution.
    pub files: Vec<DistFile>,
}

/// One file of a distribution, installed next to the executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DistFile {
    /// File name (distributions are flat: no directories).
    pub path: String,
    /// Size in bytes.
    pub size: u64,
    /// SHA-256 of the contents.
    pub sha256: String,
    /// Whether the file is a program (mode 0755 on Unix).
    pub executable: bool,
}

/// Why a manifest was rejected.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ManifestError {
    /// Not valid manifest JSON.
    #[error("invalid release manifest: {0}")]
    Syntax(String),
    /// A field has an unacceptable value.
    #[error("invalid release manifest: {0}")]
    Invalid(String),
    /// No artifact for this platform.
    #[error("the release has no {0} build")]
    NoArtifact(Platform),
}

fn invalid(reason: impl Into<String>) -> ManifestError {
    ManifestError::Invalid(reason.into())
}

/// Whether `text` is a SHA-256 digest in lower-case hex.
fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Whether `name` is a plain file name safe on every supported file system.
pub fn is_plain_name(name: &str) -> bool {
    const RESERVED: [&str; 22] = [
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
        "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    let stem = name.split('.').next().unwrap_or_default().to_ascii_lowercase();
    !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'+'))
        && !RESERVED.contains(&stem.as_str())
}

impl Manifest {
    /// Parses and validates a (verified) manifest document.
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(invalid("the document is too large"));
        }
        let manifest: Self =
            serde_json::from_slice(bytes).map_err(|error| ManifestError::Syntax(error.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Encodes the manifest as the canonical pretty JSON that is signed.
    pub fn encode(&self) -> Vec<u8> {
        let mut text = serde_json::to_vec_pretty(self).unwrap_or_default();
        text.push(b'\n');
        text
    }

    /// The release version.
    pub fn version(&self) -> Version {
        Version::parse(&self.version).unwrap_or_else(|_| Version::new(0, 0, 0))
    }

    /// The artifact for `platform`.
    pub fn artifact(&self, platform: Platform) -> Result<&Artifact, ManifestError> {
        self.artifacts
            .iter()
            .find(|artifact| artifact.os == platform.os && artifact.arch == platform.arch)
            .ok_or(ManifestError::NoArtifact(platform))
    }

    fn validate(&self) -> Result<(), ManifestError> {
        if self.schema != SCHEMA {
            return Err(invalid(format!("unsupported schema {}", self.schema)));
        }
        if self.product != PRODUCT {
            return Err(invalid(format!("product {:?} is not {PRODUCT}", self.product)));
        }
        let version = Version::parse(&self.version).map_err(|error| invalid(format!("version: {error}")))?;
        if !version.build.is_empty() {
            return Err(invalid("build metadata is not allowed in release versions"));
        }
        if !version.pre.is_empty() && !self.prerelease {
            return Err(invalid("a prerelease version must be marked as a prerelease"));
        }
        if self.config_format == 0 || self.artifacts.is_empty() {
            return Err(invalid("missing configuration format or artifacts"));
        }
        let mut platforms = std::collections::HashSet::new();
        for artifact in &self.artifacts {
            if !platforms.insert((artifact.os.as_str(), artifact.arch.as_str())) {
                return Err(invalid(format!(
                    "two artifacts for {}-{}",
                    artifact.os, artifact.arch
                )));
            }
            artifact.validate(&self.version)?;
        }
        Ok(())
    }
}

impl Artifact {
    fn validate(&self, version: &str) -> Result<(), ManifestError> {
        let expected = format!("{PRODUCT}-{version}-{}-{}.zip", self.os, self.arch);
        if self.name != expected {
            return Err(invalid(format!(
                "artifact {:?} should be named {expected:?}",
                self.name
            )));
        }
        if !matches!(self.os.as_str(), "linux" | "windows" | "macos") || !is_plain_name(&self.arch) {
            return Err(invalid(format!("unknown platform {}-{}", self.os, self.arch)));
        }
        if !is_digest(&self.sha256) || self.size == 0 || self.size > MAX_ARTIFACT_BYTES {
            return Err(invalid(format!("{}: invalid size or digest", self.name)));
        }
        if self.files.is_empty() || self.files.len() > MAX_FILES {
            return Err(invalid(format!("{}: invalid file list", self.name)));
        }
        let mut names = std::collections::HashSet::new();
        let mut total = 0_u64;
        for file in &self.files {
            // NTFS and default macOS volumes ignore case: names must differ case-insensitively.
            if !is_plain_name(&file.path) || !names.insert(file.path.to_ascii_lowercase()) {
                return Err(invalid(format!(
                    "{}: unsafe or duplicate file {:?}",
                    self.name, file.path
                )));
            }
            if !is_digest(&file.sha256) || file.size == 0 {
                return Err(invalid(format!(
                    "{}: invalid size or digest for {}",
                    self.name, file.path
                )));
            }
            total = total.saturating_add(file.size);
        }
        if total > MAX_ARTIFACT_BYTES {
            return Err(invalid(format!("{}: the distribution is too large", self.name)));
        }
        let platform = Platform {
            os: if self.os == "windows" { "windows" } else { "linux" },
            arch: "",
        };
        for program in [platform.gui_executable(), platform.cli_executable()] {
            if !self
                .files
                .iter()
                .any(|file| file.path == program && file.executable)
            {
                return Err(invalid(format!("{}: {program} is missing", self.name)));
            }
        }
        Ok(())
    }

    /// The manifest entry of distribution file `name`.
    pub fn file(&self, name: &str) -> Option<&DistFile> {
        self.files.iter().find(|file| file.path == name)
    }

    /// Sum of the uncompressed file sizes.
    pub fn installed_size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn digest(seed: &str) -> String {
        crate::sha256_hex(seed.as_bytes())
    }

    pub(crate) fn sample(version: &str) -> Manifest {
        let files = |os: &str| {
            let suffix = if os == "windows" { ".exe" } else { "" };
            vec![
                DistFile {
                    path: format!("screenglow{suffix}"),
                    size: 10,
                    sha256: digest("gui"),
                    executable: true,
                },
                DistFile {
                    path: format!("screenglow-cli{suffix}"),
                    size: 10,
                    sha256: digest("cli"),
                    executable: true,
                },
                DistFile {
                    path: "README.txt".into(),
                    size: 5,
                    sha256: digest("readme"),
                    executable: false,
                },
            ]
        };
        Manifest {
            schema: SCHEMA,
            product: PRODUCT.into(),
            version: version.into(),
            prerelease: version.contains('-'),
            commit: "0".repeat(40),
            sglp_revision: "ca3d5cb97d9702afa3d075b64f9b6dc3dbe9ec3c".into(),
            toolchain: "rustc 1.97.1".into(),
            config_format: 3,
            notes: "Fixes.".into(),
            artifacts: ["linux", "windows"]
                .into_iter()
                .map(|os| Artifact {
                    os: os.into(),
                    arch: "x86_64".into(),
                    target: format!("x86_64-{os}"),
                    name: format!("ScreenGlow-{version}-{os}-x86_64.zip"),
                    size: 100,
                    sha256: digest(os),
                    files: files(os),
                })
                .collect(),
        }
    }

    #[test]
    fn a_valid_manifest_round_trips_and_selects_the_platform() {
        let manifest = sample("0.2.0");
        let parsed = Manifest::parse(&manifest.encode()).expect("valid");
        assert_eq!(parsed, manifest);
        let linux = Platform {
            os: "linux",
            arch: "x86_64",
        };
        assert_eq!(
            parsed.artifact(linux).expect("linux").name,
            "ScreenGlow-0.2.0-linux-x86_64.zip"
        );
        let arm = Platform {
            os: "linux",
            arch: "aarch64",
        };
        assert_eq!(parsed.artifact(arm), Err(ManifestError::NoArtifact(arm)));
        assert_eq!(parsed.version(), Version::new(0, 2, 0));
    }

    #[test]
    fn unsafe_or_inconsistent_manifests_are_rejected() {
        type Mutation = Box<dyn Fn(&mut Manifest)>;
        let mutations: Vec<(&str, Mutation)> = vec![
            ("product", Box::new(|m| m.product = "Other".into())),
            ("schema", Box::new(|m| m.schema = 2)),
            ("version", Box::new(|m| m.version = "latest".into())),
            ("prerelease flag", Box::new(|m| m.version = "0.2.0-rc.1".into())),
            (
                "artifact name",
                Box::new(|m| m.artifacts[0].name = "other.zip".into()),
            ),
            (
                "traversal",
                Box::new(|m| m.artifacts[0].files[2].path = "../README.txt".into()),
            ),
            (
                "absolute",
                Box::new(|m| m.artifacts[0].files[2].path = "/etc/passwd".into()),
            ),
            (
                "directory",
                Box::new(|m| m.artifacts[0].files[2].path = "docs/README.txt".into()),
            ),
            (
                "backslash",
                Box::new(|m| m.artifacts[0].files[2].path = "..\\README.txt".into()),
            ),
            (
                "device",
                Box::new(|m| m.artifacts[0].files[2].path = "CON.txt".into()),
            ),
            (
                "case duplicate",
                Box::new(|m| m.artifacts[0].files[2].path = "SCREENGLOW".into()),
            ),
            ("digest", Box::new(|m| m.artifacts[0].sha256 = "ABC".into())),
            ("size", Box::new(|m| m.artifacts[0].size = 0)),
            (
                "missing program",
                Box::new(|m| m.artifacts[0].files[0].executable = false),
            ),
            (
                "duplicate platform",
                Box::new(|m| m.artifacts[1] = m.artifacts[0].clone()),
            ),
        ];
        for (label, mutate) in mutations {
            let mut manifest = sample("0.2.0");
            mutate(&mut manifest);
            assert!(Manifest::parse(&manifest.encode()).is_err(), "{label}");
        }
        assert!(matches!(
            Manifest::parse(br#"{"schema":1,"unknown":true}"#),
            Err(ManifestError::Syntax(_))
        ));
        assert!(Manifest::parse(&sample("0.3.0-beta.1").encode()).is_ok());
    }
}
