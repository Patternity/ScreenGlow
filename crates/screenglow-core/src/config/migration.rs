//! One-time move of the configuration written before the product rename (`screenglow-rs`).
//!
//! The migration copies, it never moves: the legacy directory stays exactly as it was, so an
//! older build keeps working and nothing is lost if the copy is interrupted. It runs only
//! while the canonical `config.json` is absent, which makes it idempotent: once the copy
//! exists, later starts use it and never overwrite or merge it with the legacy file.
//! Version and recovery backups go to the backups directory; `config.json` is written last,
//! so an interrupted migration is simply repeated at the next start.
//!
//! Credentials are not part of this module: the SGLP adapter adopts the legacy pairing token
//! into its private credential directory.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use super::paths::{ConfigPaths, create_private_dir};

/// What happened to a legacy configuration at startup.
#[derive(Debug)]
pub enum Migration {
    /// There was no legacy configuration.
    NotNeeded,
    /// The legacy files were copied; the legacy directory was left in place.
    Copied {
        /// The legacy directory.
        from: PathBuf,
        /// Number of files copied, including the configuration.
        files: usize,
    },
    /// A canonical configuration already exists; the legacy one was not read or changed.
    Kept {
        /// The legacy directory.
        legacy: PathBuf,
    },
    /// Copying failed; the legacy configuration must stay in use for this session.
    Failed {
        /// The legacy configuration document.
        legacy: PathBuf,
        /// The failure.
        error: io::Error,
    },
}

/// Copies a legacy configuration into the canonical locations when needed.
pub fn migrate_legacy(paths: &ConfigPaths) -> Migration {
    let (Some(legacy_dir), Some(legacy_config)) = (paths.legacy.as_ref(), paths.legacy_config()) else {
        return Migration::NotNeeded;
    };
    if !fs::metadata(&legacy_config).is_ok_and(|metadata| metadata.is_file()) {
        return Migration::NotNeeded;
    }
    if fs::symlink_metadata(&paths.config).is_ok() {
        return Migration::Kept {
            legacy: legacy_dir.clone(),
        };
    }
    match copy_legacy(legacy_dir, &legacy_config, paths) {
        Ok(files) => Migration::Copied {
            from: legacy_dir.clone(),
            files,
        },
        Err(error) => Migration::Failed {
            legacy: legacy_config,
            error,
        },
    }
}

/// Whether `name` is a backup written by the version migration or corrupt-file recovery.
fn is_backup(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("config.") else {
        return false;
    };
    let version_backup = rest
        .strip_prefix('v')
        .and_then(|rest| rest.strip_suffix(".json"))
        .is_some_and(|middle| {
            !middle.is_empty()
                && middle
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        });
    let invalid_backup = rest.strip_prefix("json.invalid").is_some_and(|suffix| {
        suffix.is_empty()
            || suffix
                .strip_prefix('.')
                .is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
    });
    version_backup || invalid_backup
}

fn copy_legacy(legacy_dir: &Path, legacy_config: &Path, paths: &ConfigPaths) -> io::Result<usize> {
    let mut copied = 0;
    let mut backups: Vec<PathBuf> = fs::read_dir(legacy_dir)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(is_backup))
        .map(|entry| entry.path())
        .collect();
    backups.sort();
    for source in backups {
        if !fs::metadata(&source).is_ok_and(|metadata| metadata.is_file()) {
            continue;
        }
        let Some(name) = source.file_name() else {
            continue;
        };
        if copy_new(&source, &paths.backups.join(name))? {
            copied += 1;
        }
    }
    if copy_new(legacy_config, &paths.config)? {
        copied += 1;
    }
    Ok(copied)
}

/// Copies `source` to `destination` unless the destination exists; returns whether it copied.
///
/// The bytes, Unix permission bits and modification time are preserved. The copy goes
/// through a temporary file in the destination directory, so a reader never sees a partial
/// file.
fn copy_new(source: &Path, destination: &Path) -> io::Result<bool> {
    if fs::symlink_metadata(destination).is_ok() {
        return Ok(false);
    }
    let directory = destination
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no directory"))?;
    create_private_dir(directory)?;
    let metadata = fs::metadata(source)?;
    let bytes = fs::read(source)?;
    let name = destination
        .file_name()
        .map_or_else(|| "file".into(), |name| name.to_string_lossy());
    let pending = directory.join(format!(".{name}.{}.migrate.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        options.mode(metadata.permissions().mode() & 0o777);
    }
    let result = (|| {
        let mut file = options.open(&pending)?;
        file.write_all(&bytes)?;
        if let Ok(modified) = metadata.modified() {
            file.set_modified(modified)?;
        }
        file.sync_all()?;
        drop(file);
        if fs::symlink_metadata(destination).is_ok() {
            return Ok(false);
        }
        fs::rename(&pending, destination).map(|()| true)
    })();
    if !matches!(result, Ok(true)) {
        let _removed = fs::remove_file(&pending);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LoadOrigin, load};

    fn temporary_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("screenglow migration {name} ✓ {}", std::process::id()));
        let _removed = fs::remove_dir_all(&root);
        root
    }

    const LEGACY: &str = r##"{"format_version":2,"active":"DP-2","brightness":0.5,
      "room":{"width":6.0,"height":4.0,
        "screens":[{"output":"DP-2","x":1.0,"y":1.0,"width":1.4,"rotation":90.0,"virtual":false}],
        "lights":[{"id":"lamp","name":"LunaLight","x":2.68,"y":0.78,"z":0.4,
          "device":{"transport":"ble","value":"02:00:00:00:00:09"},"shape":"Vertical Light Bar",
          "zone_count":18,"zone_reverse":true}],
        "listener":{"x":3.0,"y":3.0,"z":1.3,"display":"DP-2"}},
      "event_rules":{"Warning":{"color":"#FF0000","duration":1.5}},
      "game":{"enabled":true,"port":47681,"applications":{"org.example.game":{"name":"Game","allowed":true}}}}"##;

    fn legacy_profile(name: &str) -> (PathBuf, ConfigPaths) {
        let root = temporary_root(name);
        let paths = ConfigPaths::under(&root);
        let legacy = paths.legacy.clone().expect("profiles have a legacy directory");
        create_private_dir(&legacy).expect("mkdir");
        fs::write(legacy.join("config.json"), LEGACY).expect("write legacy");
        fs::write(legacy.join("config.v1.json"), "{\"format_version\":1}").expect("write v1");
        fs::write(legacy.join("config.json.invalid"), "broken").expect("write invalid");
        fs::write(legacy.join("sglp-token"), "secret").expect("write token");
        fs::write(legacy.join("notes.txt"), "unrelated").expect("write other");
        (root, paths)
    }

    #[test]
    fn recognizes_only_configuration_backups() {
        for name in [
            "config.v1.json",
            "config.v2.json",
            "config.v2.3.json",
            "config.json.invalid",
            "config.json.invalid.12",
        ] {
            assert!(is_backup(name), "{name}");
        }
        for name in [
            "config.json",
            "config.v.json",
            "config.vx.json",
            "config.json.invalid.",
            "config.json.invalidx",
            "sglp-token",
            "room.json",
            ".config.json.1.tmp",
        ] {
            assert!(!is_backup(name), "{name}");
        }
    }

    #[test]
    fn copies_configuration_and_backups_and_keeps_the_legacy_directory() {
        let (root, paths) = legacy_profile("copy");
        let legacy = paths.legacy.clone().expect("legacy");
        let before: Vec<_> = [
            "config.json",
            "config.v1.json",
            "config.json.invalid",
            "sglp-token",
        ]
        .iter()
        .map(|name| fs::read(legacy.join(name)).expect("legacy file"))
        .collect();
        let Migration::Copied { from, files } = migrate_legacy(&paths) else {
            panic!("expected a copy");
        };
        assert_eq!((from, files), (legacy.clone(), 3));
        assert_eq!(fs::read_to_string(&paths.config).expect("copied"), LEGACY);
        assert_eq!(
            fs::read_to_string(paths.backups.join("config.v1.json")).expect("v1 backup"),
            "{\"format_version\":1}"
        );
        assert!(paths.backups.join("config.json.invalid").exists());
        assert!(!paths.backups.join("notes.txt").exists());
        // Credentials are adopted by the SGLP adapter, never copied with the configuration.
        assert!(!paths.config_dir().join("sglp-token").exists());
        assert!(!paths.backups.join("sglp-token").exists());
        let after: Vec<_> = [
            "config.json",
            "config.v1.json",
            "config.json.invalid",
            "sglp-token",
        ]
        .iter()
        .map(|name| fs::read(legacy.join(name)).expect("legacy file kept"))
        .collect();
        assert_eq!(before, after);

        // The copied document loads with its geometry, devices, events and SGLP settings.
        let (settings, origin, error) = load(&paths);
        assert!(error.is_none(), "{error:?}");
        assert!(matches!(origin, LoadOrigin::Migrated { from: 2, .. }));
        let light = &settings.room.lights[0];
        assert_eq!(
            (light.x, light.y, light.z, light.zone_count),
            (2.68, 0.78, 0.4, 18)
        );
        assert!(light.zone_reverse);
        assert_eq!(
            light.device.as_ref().map(|device| device.value.as_str()),
            Some("02:00:00:00:00:09")
        );
        assert_eq!(settings.room.screens[0].rotation, 90.0);
        assert!(settings.room.listener.is_some());
        assert_eq!(settings.event_rules["Warning"].duration, Some(1.5));
        assert_eq!(settings.game.port, 47681);
        assert!(settings.game.applications["org.example.game"].allowed);
        let _removed = fs::remove_dir_all(&root);
    }

    #[test]
    fn migration_is_idempotent_and_never_overwrites_the_canonical_file() {
        let (root, paths) = legacy_profile("idempotent");
        assert!(matches!(migrate_legacy(&paths), Migration::Copied { .. }));
        fs::write(&paths.config, "{\"format_version\":3,\"brightness\":0.25}").expect("user edit");
        fs::write(
            paths.legacy_config().expect("legacy"),
            "{\"format_version\":2,\"brightness\":0.9}",
        )
        .expect("older build edits its own file");
        for _ in 0..2 {
            assert!(matches!(migrate_legacy(&paths), Migration::Kept { .. }));
        }
        assert_eq!(
            fs::read_to_string(&paths.config).expect("canonical"),
            "{\"format_version\":3,\"brightness\":0.25}"
        );
        let _removed = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_interrupted_migration_is_completed_without_duplicates() {
        let (root, paths) = legacy_profile("interrupted");
        create_private_dir(&paths.backups).expect("mkdir");
        fs::write(paths.backups.join("config.v1.json"), "already copied").expect("partial copy");
        let Migration::Copied { files, .. } = migrate_legacy(&paths) else {
            panic!("expected a copy");
        };
        assert_eq!(files, 2, "the existing backup is not copied again");
        assert_eq!(
            fs::read_to_string(paths.backups.join("config.v1.json")).expect("kept"),
            "already copied"
        );
        let leftovers: Vec<_> = fs::read_dir(paths.config_dir())
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _removed = fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_happens_without_a_legacy_configuration() {
        let root = temporary_root("none");
        let paths = ConfigPaths::under(&root);
        assert!(matches!(migrate_legacy(&paths), Migration::NotNeeded));
        assert!(!root.exists(), "no directory is created");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_copy_reports_the_legacy_file_and_writes_no_configuration() {
        use std::os::unix::fs::PermissionsExt as _;
        let (root, paths) = legacy_profile("failed");
        create_private_dir(paths.config_dir()).expect("mkdir");
        fs::set_permissions(paths.config_dir(), fs::Permissions::from_mode(0o500)).expect("read-only");
        let outcome = migrate_legacy(&paths);
        fs::set_permissions(paths.config_dir(), fs::Permissions::from_mode(0o700)).expect("restore");
        // Root ignores directory permissions; the copy then succeeds legitimately.
        if rustix_is_root() {
            let _removed = fs::remove_dir_all(&root);
            return;
        }
        let Migration::Failed { legacy, .. } = outcome else {
            panic!("expected a failure, got {outcome:?}");
        };
        assert_eq!(Some(legacy), paths.legacy_config());
        assert!(!paths.config.exists());
        let _removed = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    fn rustix_is_root() -> bool {
        use std::os::unix::fs::MetadataExt as _;
        fs::metadata("/proc/self").is_ok_and(|metadata| metadata.uid() == 0)
    }

    #[cfg(unix)]
    #[test]
    fn copies_keep_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let (root, paths) = legacy_profile("permissions");
        let legacy_config = paths.legacy_config().expect("legacy");
        fs::set_permissions(&legacy_config, fs::Permissions::from_mode(0o600)).expect("chmod");
        assert!(matches!(migrate_legacy(&paths), Migration::Copied { .. }));
        let mode = fs::metadata(&paths.config)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let _removed = fs::remove_dir_all(&root);
    }
}
