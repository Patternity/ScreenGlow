//! Finding, downloading and staging a verified update.
//!
//! [`find_update`] picks the newest eligible release, downloads its manifest and signature,
//! verifies the signature against the trusted keys and only then trusts the manifest's
//! version, platform artifact, size and configuration format. [`download`] streams the
//! archive to a `.part` file, refuses anything larger than the signed size, checks free
//! space first and the SHA-256 last, and renames the file only when everything matches.
//! [`stage`] extracts it into a fresh staging directory.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use semver::Version;
use thiserror::Error;

use crate::Platform;
use crate::archive::{self, ArchiveError};
use crate::github::{Provider, ProviderError};
use crate::manifest::{Artifact, MAX_MANIFEST_BYTES, Manifest, ManifestError};
use crate::release::{Asset, Channel, Release, manifest_name, newest_update, signature_name};
use crate::signature::{self, MAX_SIGNATURE_BYTES, SignatureError, TrustedKey};

/// Extra free space required beyond the archive and its extracted files.
const SPACE_MARGIN: u64 = 32 * 1024 * 1024;

/// A verified update offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The new version.
    pub version: Version,
    /// The provider's release.
    pub release: Release,
    /// The verified manifest.
    pub manifest: Manifest,
    /// The key that signed it.
    pub key_id: String,
}

impl Candidate {
    /// The artifact for `platform` (checked by [`find_update`]).
    pub fn artifact(&self, platform: Platform) -> Result<&Artifact, ManifestError> {
        self.manifest.artifact(platform)
    }

    /// Release notes: the signed manifest's, or the provider's when the manifest has none.
    pub fn notes(&self) -> &str {
        if self.manifest.notes.trim().is_empty() {
            &self.release.notes
        } else {
            &self.manifest.notes
        }
    }
}

/// Why an update could not be found, downloaded or staged.
#[derive(Debug, Error)]
pub enum CheckError {
    /// Network or provider failure.
    #[error(transparent)]
    Provider(#[from] ProviderError),
    /// The manifest signature was rejected.
    #[error(transparent)]
    Signature(#[from] SignatureError),
    /// The manifest was rejected.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// The signed version differs from the release tag (a replayed or mislabeled manifest).
    #[error("release {tag} carries a manifest for version {manifest}")]
    VersionMismatch {
        /// The release tag's version.
        tag: Version,
        /// The manifest's version.
        manifest: Version,
    },
    /// A file named by the manifest is not attached to the release.
    #[error("the release lacks {0}")]
    MissingAsset(String),
    /// A release file differs from the size the manifest signs.
    #[error("{0} differs from the signed size")]
    SizeMismatch(String),
    /// A downloaded file differs from the signed SHA-256.
    #[error("{0} failed its SHA-256 check")]
    Checksum(String),
    /// The release cannot read the current configuration.
    #[error("the release writes configuration format {release}, older than the current format {current}")]
    IncompatibleConfig {
        /// The release's configuration format.
        release: u64,
        /// The installed configuration format.
        current: u64,
    },
    /// Not enough free space for the download and its extraction.
    #[error("not enough free space for the update ({} MiB needed)", .0.div_ceil(1024 * 1024))]
    DiskSpace(u64),
    /// Extraction failed.
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    /// Writing the download failed.
    #[error("cannot store the update: {0}")]
    Io(#[from] io::Error),
}

fn fetch(provider: &dyn Provider, asset: &Asset, limit: u64) -> Result<Vec<u8>, CheckError> {
    if asset.size > limit {
        return Err(ProviderError::TooLarge.into());
    }
    let mut bytes = Vec::new();
    provider.download(asset, limit, &mut bytes, &mut |_| true)?;
    Ok(bytes)
}

/// Finds and verifies the newest update on `channel` for `platform`.
///
/// `config_format` is the configuration format the installed version writes; a release with
/// an older format is not offered, because it could not read the user's configuration.
pub fn find_update(
    provider: &dyn Provider,
    releases: &[Release],
    current: &Version,
    channel: Channel,
    platform: Platform,
    trusted: &[TrustedKey],
    config_format: u64,
) -> Result<Option<Candidate>, CheckError> {
    let Some((version, release)) = newest_update(releases, current, channel) else {
        return Ok(None);
    };
    let asset = |name: String| {
        release
            .asset(&name)
            .cloned()
            .ok_or(CheckError::MissingAsset(name))
    };
    let manifest_bytes = fetch(provider, &asset(manifest_name(&version))?, MAX_MANIFEST_BYTES)?;
    let signature = fetch(provider, &asset(signature_name(&version))?, MAX_SIGNATURE_BYTES)?;
    let key_id = signature::verify(&manifest_bytes, &signature, trusted)?;
    let manifest = Manifest::parse(&manifest_bytes)?;
    if manifest.version() != version {
        return Err(CheckError::VersionMismatch {
            tag: version,
            manifest: manifest.version(),
        });
    }
    if channel == Channel::Stable && manifest.prerelease {
        return Ok(None);
    }
    let artifact = manifest.artifact(platform)?;
    let attached = asset(artifact.name.clone())?;
    if attached.size != artifact.size {
        return Err(CheckError::SizeMismatch(artifact.name.clone()));
    }
    if manifest.config_format < config_format {
        return Err(CheckError::IncompatibleConfig {
            release: manifest.config_format,
            current: config_format,
        });
    }
    Ok(Some(Candidate {
        version,
        release: release.clone(),
        manifest,
        key_id,
    }))
}

/// Hashes everything written through it.
struct Hashing<W> {
    inner: W,
    context: ring::digest::Context,
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(bytes)?;
        self.context.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Downloads the platform archive into `directory`; returns its path once verified.
///
/// `space` reports the free bytes of a directory (see [`crate::disk::available_space`]).
/// `progress` receives (bytes, total) and returns false to cancel. A verified archive that
/// is already present is reused; an interrupted or corrupt download leaves nothing behind.
pub fn download(
    provider: &dyn Provider,
    candidate: &Candidate,
    platform: Platform,
    directory: &Path,
    space: &dyn Fn(&Path) -> io::Result<u64>,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<PathBuf, CheckError> {
    let artifact = candidate.artifact(platform)?;
    let destination = directory.join(&artifact.name);
    if let Ok(file) = fs::File::open(&destination)
        && crate::sha256_reader(file)
            .is_ok_and(|(digest, size)| digest == artifact.sha256 && size == artifact.size)
    {
        return Ok(destination);
    }
    let needed = artifact.size.saturating_mul(2) + artifact.installed_size() + SPACE_MARGIN;
    if space(directory).is_ok_and(|available| available < needed) {
        return Err(CheckError::DiskSpace(needed));
    }
    let asset = candidate
        .release
        .asset(&artifact.name)
        .ok_or_else(|| CheckError::MissingAsset(artifact.name.clone()))?;
    fs::create_dir_all(directory)?;
    let part = directory.join(format!("{}.part", artifact.name));
    let result = (|| {
        let mut writer = Hashing {
            inner: io::BufWriter::new(fs::File::create(&part)?),
            context: ring::digest::Context::new(&ring::digest::SHA256),
        };
        let total = artifact.size;
        let size = provider.download(asset, total, &mut writer, &mut |done| progress(done, total))?;
        writer.flush()?;
        let Hashing { inner, context } = writer;
        inner
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?
            .sync_all()?;
        if size != artifact.size || crate::to_hex(context.finish().as_ref()) != artifact.sha256 {
            return Err(CheckError::Checksum(artifact.name.clone()));
        }
        fs::rename(&part, &destination)?;
        Ok(destination.clone())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Extracts a verified archive into `staging` (replacing an older staging directory).
pub fn stage(archive_path: &Path, staging: &Path, artifact: &Artifact) -> Result<(), CheckError> {
    match fs::remove_dir_all(staging) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    archive::extract(archive_path, staging, artifact)?;
    Ok(())
}

#[cfg(test)]
mod tests;
