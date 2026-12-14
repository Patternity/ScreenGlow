//! Distribution archives: strict extraction into a staging directory, and packaging.
//!
//! An archive is a ZIP whose entries are `ScreenGlow/<file>` for exactly the files the
//! verified manifest lists (plus the `ScreenGlow/` folder entry). Extraction rejects absolute
//! paths, drive prefixes, backslashes, `.`/`..` components, nested folders, symbolic links,
//! encrypted entries, duplicates, unlisted files and any size that differs from the manifest.
//! Bytes are counted while decompressing, so a lying header cannot inflate past the expected
//! size. Every file is written with `create_new` inside a fresh staging directory and
//! checked against its SHA-256.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use thiserror::Error;

use crate::manifest::{ARCHIVE_ROOT, Artifact};

/// Why an archive was rejected.
#[derive(Debug, Error)]
pub enum ArchiveError {
    /// The file is not a readable ZIP archive.
    #[error("the update archive is damaged: {0}")]
    Corrupt(String),
    /// An entry is unsafe or unexpected.
    #[error("the update archive contains an unexpected entry {0:?}")]
    Unexpected(String),
    /// Contents differ from the signed manifest.
    #[error("{0} does not match the signed release manifest")]
    Mismatch(String),
    /// A listed file is absent.
    #[error("the update archive lacks {0}")]
    Missing(String),
    /// Writing the staging directory failed.
    #[error("cannot write the update: {0}")]
    Io(#[from] io::Error),
}

/// `S_IFMT` and `S_IFLNK` from the Unix mode stored in ZIP external attributes.
const FILE_TYPE: u32 = 0o170_000;
const SYMLINK: u32 = 0o120_000;

/// Extracts `archive` into `staging`, which must not exist yet.
pub fn extract(archive: &Path, staging: &Path, artifact: &Artifact) -> Result<(), ArchiveError> {
    fs::create_dir_all(staging.parent().unwrap_or(staging))?;
    fs::create_dir(staging)?;
    let result = extract_into(archive, staging, artifact);
    if result.is_err() {
        let _ = fs::remove_dir_all(staging);
    }
    result
}

fn extract_into(archive: &Path, staging: &Path, artifact: &Artifact) -> Result<(), ArchiveError> {
    let corrupt = |error: zip::result::ZipError| ArchiveError::Corrupt(error.to_string());
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?).map_err(corrupt)?;
    if zip.len() > artifact.files.len() + 1 {
        return Err(ArchiveError::Unexpected(format!("{} entries", zip.len())));
    }
    let mut seen = std::collections::HashSet::new();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(corrupt)?;
        let raw = String::from_utf8(entry.name_raw().to_vec())
            .map_err(|_| ArchiveError::Unexpected("a name that is not UTF-8".into()))?;
        let unsafe_name = raw.contains('\\')
            || raw.contains(':')
            || raw.contains('\0')
            || raw.starts_with('/')
            || raw.split('/').any(|part| part == "." || part == "..");
        if unsafe_name || entry.encrypted() {
            return Err(ArchiveError::Unexpected(raw));
        }
        if entry.is_symlink() || entry.unix_mode().is_some_and(|mode| mode & FILE_TYPE == SYMLINK) {
            return Err(ArchiveError::Unexpected(raw));
        }
        if entry.is_dir() {
            if raw.trim_end_matches('/') == ARCHIVE_ROOT {
                continue;
            }
            return Err(ArchiveError::Unexpected(raw));
        }
        let name = raw
            .strip_prefix(ARCHIVE_ROOT)
            .and_then(|rest| rest.strip_prefix('/'))
            .ok_or_else(|| ArchiveError::Unexpected(raw.clone()))?;
        let expected = artifact
            .file(name)
            .ok_or_else(|| ArchiveError::Unexpected(raw.clone()))?;
        if !seen.insert(name.to_owned()) {
            return Err(ArchiveError::Unexpected(raw));
        }
        if entry.size() != expected.size {
            return Err(ArchiveError::Mismatch(name.to_owned()));
        }
        let path = staging.join(name);
        let mut output = fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        let mut context = ring::digest::Context::new(&ring::digest::SHA256);
        let mut limited = (&mut entry).take(expected.size + 1);
        let mut buffer = vec![0_u8; 64 * 1024];
        let mut total = 0_u64;
        loop {
            let read = limited
                .read(&mut buffer)
                .map_err(|error| ArchiveError::Corrupt(error.to_string()))?;
            if read == 0 {
                break;
            }
            total += read as u64;
            if total > expected.size {
                return Err(ArchiveError::Mismatch(name.to_owned()));
            }
            context.update(&buffer[..read]);
            output.write_all(&buffer[..read])?;
        }
        output.sync_all()?;
        if total != expected.size || crate::to_hex(context.finish().as_ref()) != expected.sha256 {
            return Err(ArchiveError::Mismatch(name.to_owned()));
        }
        set_mode(&path, expected.executable)?;
    }
    if let Some(missing) = artifact.files.iter().find(|file| !seen.contains(&file.path)) {
        return Err(ArchiveError::Missing(missing.path.clone()));
    }
    Ok(())
}

/// Programs are 0755 and other files 0644 on Unix; Windows has no execute bit.
pub fn set_mode(path: &Path, executable: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }),
        )?;
    }
    #[cfg(not(unix))]
    let _ = (path, executable);
    Ok(())
}

/// Writes a distribution archive with entries `ScreenGlow/<name>` (release tool and tests).
#[cfg(any(test, feature = "release-tool"))]
pub fn create(archive: &Path, files: &[(String, Vec<u8>, bool)]) -> Result<(), ArchiveError> {
    use zip::write::SimpleFileOptions;

    let corrupt = |error: zip::result::ZipError| ArchiveError::Corrupt(error.to_string());
    let mut writer = zip::ZipWriter::new(fs::File::create(archive)?);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default());
    writer
        .add_directory(format!("{ARCHIVE_ROOT}/"), options.unix_permissions(0o755))
        .map_err(corrupt)?;
    for (name, bytes, executable) in files {
        writer
            .start_file(
                format!("{ARCHIVE_ROOT}/{name}"),
                options.unix_permissions(if *executable { 0o755 } else { 0o644 }),
            )
            .map_err(corrupt)?;
        writer.write_all(bytes)?;
    }
    writer.finish().map_err(corrupt)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use zip::write::SimpleFileOptions;

    use super::*;
    use crate::manifest::DistFile;

    fn directory(name: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("screenglow-archive-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("directory");
        directory
    }

    fn files() -> Vec<(String, Vec<u8>, bool)> {
        vec![
            ("screenglow".into(), b"#!gui".to_vec(), true),
            ("screenglow-cli".into(), b"#!cli".to_vec(), true),
            ("README.txt".into(), b"Read me".to_vec(), false),
        ]
    }

    fn artifact(files: &[(String, Vec<u8>, bool)]) -> Artifact {
        Artifact {
            os: "linux".into(),
            arch: "x86_64".into(),
            target: "x86_64-unknown-linux-gnu".into(),
            name: "ScreenGlow-0.2.0-linux-x86_64.zip".into(),
            size: 1,
            sha256: crate::sha256_hex(b""),
            files: files
                .iter()
                .map(|(name, bytes, executable)| DistFile {
                    path: name.clone(),
                    size: bytes.len() as u64,
                    sha256: crate::sha256_hex(bytes),
                    executable: *executable,
                })
                .collect(),
        }
    }

    #[test]
    fn extracts_exactly_the_listed_files() {
        let root = directory("ok");
        let archive = root.join("a.zip");
        create(&archive, &files()).expect("created");
        let staging = root.join("staging");
        extract(&archive, &staging, &artifact(&files())).expect("extracted");
        assert_eq!(fs::read(staging.join("screenglow-cli")).expect("cli"), b"#!cli");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |name: &str| {
                fs::metadata(staging.join(name))
                    .expect("mode")
                    .permissions()
                    .mode()
                    & 0o777
            };
            assert_eq!((mode("screenglow"), mode("README.txt")), (0o755, 0o644));
        }
        assert!(
            extract(&archive, &staging, &artifact(&files())).is_err(),
            "staging must be new"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// Writes an archive with raw entries for the malicious cases.
    fn raw_archive(path: &Path, build: impl FnOnce(&mut zip::ZipWriter<fs::File>)) {
        let mut writer = zip::ZipWriter::new(fs::File::create(path).expect("file"));
        build(&mut writer);
        writer.finish().expect("finish");
    }

    type Entry<'a> = Box<dyn Fn(&mut zip::ZipWriter<fs::File>) + 'a>;

    #[test]
    #[expect(clippy::too_many_lines, reason = "one table of malicious archive shapes")]
    fn malicious_and_inconsistent_archives_are_rejected() {
        let root = directory("malicious");
        let expected = artifact(&files());
        let options = SimpleFileOptions::default();
        let good = |writer: &mut zip::ZipWriter<fs::File>| {
            for (name, bytes, _) in files() {
                writer
                    .start_file(format!("ScreenGlow/{name}"), options)
                    .expect("entry");
                writer.write_all(&bytes).expect("bytes");
            }
        };
        let cases: Vec<(&str, Entry<'_>)> = vec![
            (
                "parent traversal",
                Box::new(|w| {
                    w.start_file("ScreenGlow/../evil", options).expect("entry");
                }),
            ),
            (
                "absolute",
                Box::new(|w| {
                    w.start_file("/tmp/evil", options).expect("entry");
                }),
            ),
            (
                "backslash",
                Box::new(|w| {
                    w.start_file("ScreenGlow\\..\\evil", options).expect("entry");
                }),
            ),
            (
                "drive",
                Box::new(|w| {
                    w.start_file("C:/evil", options).expect("entry");
                }),
            ),
            (
                "symlink",
                Box::new(|w| {
                    w.add_symlink("ScreenGlow/LICENSE.txt", "/etc/passwd", options)
                        .expect("link");
                }),
            ),
            (
                "nested",
                Box::new(|w| {
                    w.start_file("ScreenGlow/sub/README.txt", options).expect("entry");
                }),
            ),
            (
                "unlisted",
                Box::new(|w| {
                    w.start_file("ScreenGlow/extra.dll", options).expect("entry");
                    w.write_all(b"x").expect("bytes");
                }),
            ),
            (
                "outside the root",
                Box::new(|w| {
                    w.start_file("README.txt", options).expect("entry");
                }),
            ),
        ];
        for (label, extra) in cases {
            let archive = root.join(format!("{}.zip", label.replace(' ', "-")));
            raw_archive(&archive, |writer| {
                extra(writer);
                good(writer);
            });
            let staging = root.join(format!("staging-{}", label.replace(' ', "-")));
            let result = extract(&archive, &staging, &expected);
            assert!(result.is_err(), "{label}");
            assert!(!staging.exists(), "{label}: the staging directory is removed");
        }
        assert!(!root.join("evil").exists() && !Path::new("/tmp/evil").exists());

        // Size and content mismatches, and a missing file.
        let mut tampered = files();
        tampered[2].1 = b"Read us".to_vec();
        let archive = root.join("tampered.zip");
        create(&archive, &tampered).expect("created");
        assert!(matches!(
            extract(&archive, &root.join("s1"), &expected),
            Err(ArchiveError::Mismatch(name)) if name == "README.txt"
        ));
        let mut longer = files();
        longer[2].1 = b"Read me, please".to_vec();
        create(&archive, &longer).expect("created");
        assert!(matches!(
            extract(&archive, &root.join("s2"), &expected),
            Err(ArchiveError::Mismatch(_))
        ));
        create(&archive, &files()[..2]).expect("created");
        assert!(matches!(
            extract(&archive, &root.join("s3"), &expected),
            Err(ArchiveError::Missing(_))
        ));
        fs::write(&archive, b"PK\x03\x04 truncated").expect("corrupt");
        assert!(matches!(
            extract(&archive, &root.join("s4"), &expected),
            Err(ArchiveError::Corrupt(_))
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_decompression_bomb_stops_at_the_manifest_size() {
        let root = directory("bomb");
        let archive = root.join("bomb.zip");
        let mut bomb = files();
        bomb[2].1 = vec![b'A'; 8 * 1024 * 1024];
        create(&archive, &bomb).expect("created");
        // The manifest promises 7 bytes; the entry header says 8 MiB.
        let result = extract(&archive, &root.join("staging"), &artifact(&files()));
        assert!(matches!(result, Err(ArchiveError::Mismatch(_))));
        assert!(
            fs::metadata(&archive).expect("size").len() < 64 * 1024,
            "highly compressed"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
