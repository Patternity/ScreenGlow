//! Configuration files: the versioned ScreenGlow document and read-only import of the reference.
//!
//! The document lives in the platform's per-user configuration location ([`paths`]); it
//! never shares a file with the Python reference running on the same machine. The document
//! is the reference JSON layout with one extra top-level key, `format_version`. A file
//! without that key is a Python `room.json` and is migrated in memory: legacy
//! `address`/`transport` pairs become typed `device` objects and missing fields take their
//! defaults. Saves are atomic.
//!
//! Format 2 adds the projection model, per-fixture vertical fit, display names and event
//! blend modes. A format 1 document is migrated explicitly ([`migrate`]): its screen light
//! switches from the reference cone or sphere to the Physical Display projection, nothing
//! else changes, and [`load`] keeps the original document in the backups directory as
//! `config.v1.json`. Configuration written before the product rename (`screenglow-rs`) is
//! copied once by [`migration::migrate_legacy`].

pub mod migration;
pub mod paths;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;
use thiserror::Error;

pub use self::paths::{BaseDirectories, ConfigPaths, PathError, Platform, Profile, create_private_dir};
use crate::model::{MAX_LIGHT_POINTS, Settings};

/// Version of the Rust configuration document written by this build.
pub const FORMAT_VERSION: u64 = 4;
/// The oldest Rust configuration version this build migrates.
pub const OLDEST_VERSION: u64 = 1;

/// Errors while reading or writing a configuration file.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The file could not be read or written.
    #[error("cannot access {path}: {source}")]
    Io {
        /// The file involved.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// The file is not valid configuration JSON.
    #[error("invalid configuration in {path}: {source}")]
    Parse {
        /// The file involved.
        path: PathBuf,
        /// The underlying error.
        source: serde_json::Error,
    },
    /// Values would violate runtime geometry or scheduling invariants.
    #[error("invalid configuration in {path}: {reason}")]
    Invalid {
        /// The file involved.
        path: PathBuf,
        /// The invalid field or group of fields.
        reason: &'static str,
    },
    /// The file was written by a newer build.
    #[error(
        "{path} uses format version {found}, supported versions are {OLDEST_VERSION} to {FORMAT_VERSION}"
    )]
    UnsupportedVersion {
        /// The file involved.
        path: PathBuf,
        /// The version found in the file.
        found: u64,
    },
}

/// How the settings were obtained at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOrigin {
    /// Read from the ScreenGlow configuration file.
    Rust,
    /// Imported from the Python reference file, which was left untouched.
    ImportedFromPython,
    /// Read from an older Rust configuration, migrated, with the original kept at `backup`.
    Migrated {
        /// The version found in the file.
        from: u64,
        /// Where the original document was preserved.
        backup: PathBuf,
    },
    /// No configuration existed; defaults are in use.
    Defaults,
}

/// Parses a configuration document of either format, migrating older documents.
pub fn parse(text: &str, path: &Path) -> Result<Settings, ConfigError> {
    parse_versioned(text, path).map(|(settings, _)| settings)
}

/// Parses a document and reports its format version (`None` for a Python `room.json`).
pub fn parse_versioned(text: &str, path: &Path) -> Result<(Settings, Option<u64>), ConfigError> {
    let parse_error = |source| ConfigError::Parse {
        path: path.to_owned(),
        source,
    };
    let mut document: Value = serde_json::from_str(text).map_err(parse_error)?;
    let mut version = None;
    if let Some(object) = document.as_object_mut()
        && let Some(value) = object.remove("format_version")
    {
        let found = value.as_u64().unwrap_or(u64::MAX);
        if !(OLDEST_VERSION..=FORMAT_VERSION).contains(&found) {
            return Err(ConfigError::UnsupportedVersion {
                path: path.to_owned(),
                found,
            });
        }
        version = Some(found);
    }
    let mut settings = serde_json::from_value(document).map_err(parse_error)?;
    migrate(&mut settings, version);
    for profile in settings.scenarios.customized() {
        let mut candidate = Settings::default();
        profile.apply(&mut candidate);
        validate(&candidate, path)?;
    }
    settings.restore_scenario();
    validate(&settings, path)?;
    Ok((settings, version))
}

/// Upgrades settings read from format `from` (`None`: Python) to [`FORMAT_VERSION`].
///
/// Format 1 and the reference rendered screen light with the cone formula (Direct) or the
/// directional sphere (Virtual), whose image rows drift with room depth. Format 2 renders
/// with the Physical Display projection; the previous models stay selectable. Geometry,
/// devices, routes, scenarios and events are unchanged: an event rule without a blend mode
/// keeps the original soft pulse.
pub fn migrate(settings: &mut Settings, from: Option<u64>) {
    if from.is_none_or(|version| version < 2) {
        settings.projection = crate::model::ProjectionModel::Physical;
    }
    if from.is_none_or(|version| version < 3) {
        for screen in &mut settings.room.screens {
            if screen.id.is_empty() && !screen.output.is_empty() {
                screen.bind_output(screen.output.clone());
            }
        }
    }
}

fn valid_screens(
    screens: &[crate::model::Screen],
    position: impl Fn(f64) -> bool + Copy,
    dimension: impl Fn(f64) -> bool,
) -> bool {
    let mut display_ids = std::collections::HashSet::new();
    !screens.iter().any(|screen| {
        !display_ids.insert(screen.key())
            || ![screen.x, screen.y, screen.z, screen.rotation]
                .into_iter()
                .all(position)
            || !dimension(screen.width)
            || (screen.aspect != 0.0 && !dimension(screen.aspect))
    })
}

/// Checks that settings can be saved, without touching any file.
pub fn check(settings: &Settings) -> Result<(), &'static str> {
    match validate(settings, Path::new("")) {
        Err(ConfigError::Invalid { reason, .. }) => Err(reason),
        _ => Ok(()),
    }
}

fn validate(settings: &Settings, path: &Path) -> Result<(), ConfigError> {
    let invalid = |reason| ConfigError::Invalid {
        path: path.to_owned(),
        reason,
    };
    let position = |value: f64| value.abs() <= 1e9;
    let dimension = |value: f64| (1e-9..=1e9).contains(&value);
    let color = |value: &str| {
        let hex = value.strip_prefix('#').unwrap_or(value);
        hex.len() == 6 && hex.bytes().all(|c| c.is_ascii_hexdigit())
    };
    if !dimension(settings.room.width) || !dimension(settings.room.height) {
        return Err(invalid("room dimensions must be finite and positive"));
    }
    if !dimension(settings.spread)
        || !(0.0..=1e9).contains(&settings.attenuation)
        || !(0.0..=1.0).contains(&settings.brightness)
        || !(0.0..=2.0).contains(&settings.saturation)
        || !(0.0..=1.0).contains(&settings.color_vibrance)
        || !(0.0..=1.0).contains(&settings.shadow_depth)
        || !(0.0..=600.0).contains(&settings.smoothing)
        || !(0.0..=600.0).contains(&settings.cursor_delay)
        || !(0.0..=1.0).contains(&settings.audio_strength)
        || !(0.0..=1.0).contains(&settings.audio_sensitivity)
        || !dimension(settings.audio_decay)
    {
        return Err(invalid("invalid lighting or audio controls"));
    }
    if ![16, 32, 64, 128].contains(&settings.sphere_width)
        || ![
            settings.capture_rate,
            settings.composition_rate,
            settings.field_rate,
        ]
        .into_iter()
        .all(|rate| (1..=60).contains(&rate))
        || !(1..=40).contains(&settings.update_rate)
    {
        return Err(invalid("unsupported resolution or update rate"));
    }
    if ![
        &settings.static_hex,
        &settings.connection_color,
        &settings.audio_output_color,
    ]
    .into_iter()
    .all(|value| color(value))
        || (!settings.manual_color.is_empty() && !color(&settings.manual_color))
        || settings.event_rules.values().any(|rule| {
            rule.color.as_deref().is_some_and(|value| !color(value))
                || rule
                    .duration
                    .is_some_and(|duration| !(0.0..=5.0).contains(&duration))
                || rule.intensity.is_some_and(|value| !(0.0..=1.0).contains(&value))
        })
    {
        return Err(invalid("invalid color or notification settings"));
    }
    if !valid_screens(&settings.room.screens, position, dimension) {
        return Err(invalid("invalid screen geometry or duplicate display key"));
    }
    let mut ids = std::collections::HashSet::new();
    let mut devices = std::collections::HashSet::new();
    for light in &settings.room.lights {
        if !ids.insert(&light.id)
            || light
                .device
                .as_ref()
                .is_some_and(|device| !devices.insert(device))
        {
            return Err(invalid("duplicate light or device identifier"));
        }
        if !(1..=u32::from(MAX_LIGHT_POINTS)).contains(&light.zone_count)
            || !(1..=16).contains(&light.rows)
            || !(1..=16).contains(&light.columns)
            || light.custom_points.len() > usize::from(MAX_LIGHT_POINTS)
            || light.device_rate > 40
            || ![light.x, light.y, light.z, light.zone_rotation, light.pitch]
                .into_iter()
                .all(position)
            || !light.custom_points.iter().flatten().copied().all(position)
            || !dimension(light.zone_span)
            || !dimension(light.pixel_height)
            || !dimension(light.radius)
            || !dimension(light.falloff)
            || !(0.0..=2.0).contains(&light.intensity)
            || !color(&light.color)
        {
            return Err(invalid("invalid light geometry, color or rate"));
        }
    }
    if !valid_game(settings) {
        return Err(invalid("invalid game integration settings"));
    }
    Ok(())
}

/// Game integration bounds: an unprivileged loopback port, an intensity limit, a bounded
/// application list and a finite Listener Anchor.
fn valid_game(settings: &Settings) -> bool {
    let game = &settings.game;
    game.port >= 1024
        && (0.0..=1.0).contains(&game.event_intensity)
        && game.applications.len() <= 256
        && game
            .applications
            .keys()
            .all(|id| !id.is_empty() && id.len() <= 128)
        && settings.room.listener.as_ref().is_none_or(|listener| {
            [listener.x, listener.y, listener.z, listener.yaw]
                .into_iter()
                .all(|value| value.abs() <= 1e9)
        })
}

/// Reads a configuration file of either format.
pub fn read(path: &Path) -> Result<Settings, ConfigError> {
    read_versioned(path).map(|(settings, _)| settings)
}

/// Reads a configuration file and reports its format version (`None` for Python).
pub fn read_versioned(path: &Path) -> Result<(Settings, Option<u64>), ConfigError> {
    let text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_owned(),
        source,
    })?;
    parse_versioned(&text, path)
}

/// Encodes settings as a Rust configuration document.
pub fn encode(settings: &Settings) -> String {
    let mut snapshot = settings.clone();
    snapshot.remember_scenario_edits();
    let mut document = serde_json::to_value(&snapshot).unwrap_or(Value::Null);
    if let Some(object) = document.as_object_mut() {
        object.insert("format_version".to_owned(), Value::from(FORMAT_VERSION));
    }
    let mut text = serde_json::to_string_pretty(&document).unwrap_or_default();
    text.push('\n');
    text
}

/// Loads the configuration, importing Python settings only when it is absent.
pub fn load(paths: &ConfigPaths) -> (Settings, LoadOrigin, Option<ConfigError>) {
    match read_versioned(&paths.config) {
        Ok((settings, Some(version))) if version < FORMAT_VERSION => {
            return match preserve_version(&paths.config, &paths.backups, version) {
                Ok(backup) => (
                    settings,
                    LoadOrigin::Migrated {
                        from: version,
                        backup,
                    },
                    None,
                ),
                Err(source) => (
                    settings,
                    LoadOrigin::Rust,
                    Some(ConfigError::Io {
                        path: paths.backups.clone(),
                        source,
                    }),
                ),
            };
        }
        Ok((settings, _)) => return (settings, LoadOrigin::Rust, None),
        Err(ConfigError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            if matches!(error, ConfigError::Parse { .. } | ConfigError::Invalid { .. })
                && let Err(source) = preserve_invalid(&paths.config, &paths.backups)
            {
                return (
                    Settings::default(),
                    LoadOrigin::Defaults,
                    Some(ConfigError::Io {
                        path: paths.config.clone(),
                        source,
                    }),
                );
            }
            return (Settings::default(), LoadOrigin::Defaults, Some(error));
        }
    }
    match read(&paths.python) {
        Ok(settings) => (settings, LoadOrigin::ImportedFromPython, None),
        Err(ConfigError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            (Settings::default(), LoadOrigin::Defaults, None)
        }
        Err(error) => (Settings::default(), LoadOrigin::Defaults, Some(error)),
    }
}

/// Keeps an older document as `backups/config.v{version}.json` (or
/// `config.v{version}.{n}.json`) before the first save replaces it; the original stays in
/// place until then.
fn preserve_version(path: &Path, backups: &Path, version: u64) -> io::Result<PathBuf> {
    let stem = path
        .file_stem()
        .map_or_else(|| "config".into(), |stem| stem.to_string_lossy().into_owned());
    create_private_dir(backups)?;
    for index in 0..1000 {
        let name = if index == 0 {
            format!("{stem}.v{version}.json")
        } else {
            format!("{stem}.v{version}.{index}.json")
        };
        let backup = backups.join(name);
        // A start that did not save leaves the original in place: reuse its backup.
        if let (Ok(existing), Ok(current)) = (fs::read(&backup), fs::read(path))
            && existing == current
        {
            return Ok(backup);
        }
        match link_or_copy(path, &backup) {
            Ok(()) => return Ok(backup),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "configuration backup limit reached",
    ))
}

/// Moves an unreadable document to `backups/config.json.invalid` (or a numbered name).
fn preserve_invalid(path: &Path, backups: &Path) -> io::Result<()> {
    let name = path.file_name().map_or_else(
        || "config.json".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    create_private_dir(backups)?;
    for index in 0..1000 {
        let backup = if index == 0 {
            backups.join(format!("{name}.invalid"))
        } else {
            backups.join(format!("{name}.invalid.{index}"))
        };
        match link_or_copy(path, &backup) {
            Ok(()) => return fs::remove_file(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "configuration backup limit reached",
    ))
}

/// Creates `backup` as a hard link to `path`, or as a copy where links are unavailable
/// (FAT volumes, different file systems); fails with `AlreadyExists` if `backup` exists.
fn link_or_copy(path: &Path, backup: &Path) -> io::Result<()> {
    match fs::hard_link(path, backup) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => copy_backup(path, backup),
        result => result,
    }
}

fn copy_backup(path: &Path, backup: &Path) -> io::Result<()> {
    let mut source = fs::File::open(path)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut target = options.open(backup)?;
    let result = io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
    drop(target);
    if result.is_err() {
        let _ = fs::remove_file(backup);
    }
    result
}

/// Atomically writes settings to `path` through a temporary file in the same directory.
pub fn save(settings: &Settings, path: &Path) -> Result<(), ConfigError> {
    validate(settings, path)?;
    match read(path) {
        Ok(_) => {}
        Err(ConfigError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let io_error = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    create_private_dir(directory).map_err(io_error)?;
    let file_name = path
        .file_name()
        .map_or_else(|| "config.json".into(), |name| name.to_string_lossy());
    let pending = directory.join(format!(".{file_name}.{}.tmp", std::process::id()));
    let mut created = false;
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&pending)?;
        created = true;
        file.write_all(encode(settings).as_bytes())?;
        file.sync_all()?;
        fs::rename(&pending, path)
    })();
    if result.is_err() && created {
        let _removed = fs::remove_file(&pending);
    }
    result.map_err(io_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DeviceId, Transport};

    fn temporary_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("screenglow-config-test-{name}-{}", std::process::id()));
        let _removed = fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn automatic_power_needs_consent_and_leaves_other_profiles_unchanged() {
        use crate::model::PowerSettings;

        // A profile of v0.1.0 has no such setting: nothing is switched automatically.
        let old: Settings = serde_json::from_str(r#"{"brightness": 0.5}"#).expect("older settings");
        assert_eq!(old.power, PowerSettings::default());
        let text = serde_json::to_string(&old).expect("settings");
        assert!(
            !text.contains("\"power\""),
            "not stored before the user decides: {text}"
        );
        // Each option stands alone, also in a file written by hand.
        let one: Settings = serde_json::from_str(r#"{"power": {"off_at_exit": true}}"#).expect("settings");
        let expected = PowerSettings {
            off_at_exit: true,
            ..PowerSettings::default()
        };
        assert_eq!(one.power, expected);
        let text = serde_json::to_string(&one).expect("settings");
        let again: Settings = serde_json::from_str(&text).expect("stored settings");
        assert_eq!(again, one);
    }

    #[test]
    fn version_two_display_binding_preserves_spatial_identity_and_geometry() {
        let path = Path::new("config.json");
        let text = r#"{"format_version":2,"active":"DP-2","room":{"screens":[
          {"output":"DP-2","name":"Office","x":2.0,"y":1.0,"z":0.4,"width":0.8,"rotation":90.0}
        ],"listener":{"x":2.5,"y":3.0,"z":0.5,"display":"DP-2"}}}"#;
        let (mut settings, version) = parse_versioned(text, path).expect("v2 settings migrate");
        assert_eq!(version, Some(2));
        let screen = &mut settings.room.screens[0];
        let key = screen.key().to_owned();
        assert_eq!(screen.physical_output(), Some("DP-2"));
        screen.bind_output("HDMI-1".into());
        assert_eq!(screen.key(), key);
        assert_eq!(screen.physical_output(), Some("HDMI-1"));
        assert_eq!(
            (screen.x, screen.y, screen.z, screen.width, screen.rotation),
            (2.0, 1.0, 0.4, 0.8, 90.0)
        );
        assert_eq!(settings.active, key);
        assert_eq!(settings.room.listener.as_ref().expect("listener").display, key);
        let saved = encode(&settings);
        let (reloaded, next_version) = parse_versioned(&saved, path).expect("v3 round trips");
        assert_eq!(next_version, Some(FORMAT_VERSION));
        assert_eq!(settings, reloaded);
    }

    #[test]
    fn inspector_visibility_defaults_to_compact_and_round_trips() {
        let old: Settings = serde_json::from_str("{}").expect("old configuration");
        assert!(!old.inspector_visible);
        let open = Settings {
            inspector_visible: true,
            ..old
        };
        let saved = serde_json::to_string(&open).expect("serialize inspector setting");
        let reloaded: Settings = serde_json::from_str(&saved).expect("saved configuration");
        assert!(reloaded.inspector_visible);
    }

    #[test]
    fn imports_python_file_without_modifying_it() {
        let root = temporary_root("import");
        let paths = ConfigPaths::under(&root);
        fs::create_dir_all(paths.python.parent().expect("parent")).expect("mkdir");
        let legacy = r#"{"room":{"width":6,"height":4,"screens":[{"output":"S","x":1,"y":2,"width":2}],
            "lights":[{"id":"t","name":"T","x":1,"y":1,"address":"02:00:00:00:00:01"}]}}"#;
        fs::write(&paths.python, legacy).expect("write");
        let (settings, origin, error) = load(&paths);
        assert!(error.is_none());
        assert_eq!(origin, LoadOrigin::ImportedFromPython);
        assert_eq!(
            settings.room.lights[0].device,
            Some(DeviceId::new(Transport::Ble, "02:00:00:00:00:01"))
        );
        assert_eq!(settings.room.screens[0].aspect, 0.0);
        save(&settings, &paths.config).expect("save");
        assert_eq!(fs::read_to_string(&paths.python).expect("read"), legacy);
        let (reloaded, origin, _) = load(&paths);
        assert_eq!(origin, LoadOrigin::Rust);
        assert_eq!(reloaded, settings);
        let _removed = fs::remove_dir_all(&root);
    }

    #[test]
    fn preserves_every_corrupt_document_and_uses_private_permissions() {
        let root = temporary_root("repeated-invalid");
        let paths = ConfigPaths::under(&root);
        fs::create_dir_all(paths.config.parent().expect("parent")).expect("mkdir");
        for text in ["first broken file", "second broken file"] {
            fs::write(&paths.config, text).expect("write broken file");
            let (settings, _, error) = load(&paths);
            assert!(matches!(error, Some(ConfigError::Parse { .. })));
            save(&settings, &paths.config).expect("save after backup");
        }
        assert_eq!(
            fs::read_to_string(paths.backups.join("config.json.invalid")).expect("first backup"),
            "first broken file"
        );
        assert_eq!(
            fs::read_to_string(paths.backups.join("config.json.invalid.1")).expect("second backup"),
            "second broken file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&paths.config)
                    .expect("metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let _removed = fs::remove_dir_all(&root);
    }

    #[test]
    fn validates_external_geometry_rates_and_colors() {
        let path = Path::new("synthetic.json");
        for text in [
            r#"{"room":{"width":0}}"#,
            r#"{"room":{"height":-1}}"#,
            r#"{"room":{"lights":[{"id":"test","name":"L","x":0,"y":0,"shape":"Pixel Matrix","rows":4294967295}]}}"#,
            r#"{"room":{"lights":[{"id":"test","name":"L","x":0,"y":0,"radius":0}]}}"#,
            r#"{"room":{"screens":[{"output":"test","x":0,"y":0,"width":0}]}}"#,
            r#"{"sphere_width":17}"#,
            r#"{"update_rate":0}"#,
            r#"{"manual_color":"💡"}"#,
            r#"{"color_vibrance":1.5}"#,
            r#"{"shadow_depth":-0.1}"#,
            r#"{"game":{"port":80}}"#,
            r#"{"game":{"event_intensity":2}}"#,
            r#"{"room":{"listener":{"x":1e12,"y":0}}}"#,
        ] {
            assert!(
                matches!(parse(text, path), Err(ConfigError::Invalid { .. })),
                "{text}"
            );
        }
        assert!(
            parse(
                r#"{"room":{"lights":[{"id":"test","name":"Ночной свет 💡","y":0,"x":100000000,"radius":0.000001}]},
            "unknown_future_field":true}"#,
                path
            )
            .is_ok()
        );
        let bad = Settings {
            spread: f64::NAN,
            ..Settings::default()
        };
        assert!(matches!(validate(&bad, path), Err(ConfigError::Invalid { .. })));
    }

    /// A format 1 document like the ones written before the Physical Display projection.
    const VERSION_1: &str = r##"{
  "active": "DP-2", "brightness": 1.0, "lighting_mode": "Virtual", "format_version": 1,
  "event_rules": {"Warning": {"color": "#FF0000", "duration": 1.5, "intensity": 0.9,
                  "priority": 3, "target": "All", "mask": "pixels:16,17"}},
  "audio_routes": {"*": "group:Desk|Top"},
  "room": {"width": 6.0, "height": 4.0,
    "screens": [{"output": "DP-2", "x": 1.95, "y": 1.29, "width": 1.4, "rotation": 0.0,
                 "z": 0.0, "aspect": 2.388888888888889}],
    "lights": [{"id": "lamp", "name": "LunaLight", "x": 2.68, "y": 0.78, "z": 0.0,
                "device": {"transport": "ble", "value": "02:00:00:00:00:09"},
                "shape": "Legacy", "zone_axis": "Vertical", "zone_count": 18,
                "zone_reverse": true, "pixel_height": 1.0}]}
}"##;

    #[test]
    fn migrates_version_3_without_guessing_an_active_preset() {
        let root = temporary_root("migrate-presets");
        let paths = ConfigPaths::under(&root);
        let mut old = serde_json::from_str::<Value>(VERSION_1).expect("fixture");
        old["format_version"] = Value::from(3);
        old["brightness"] = Value::from(0.37);
        old["color_vibrance"] = Value::from(0.21);
        old["room"]["screens"][0]["id"] = Value::from("display");
        let original = old.to_string();
        fs::create_dir_all(paths.config.parent().expect("parent")).expect("mkdir");
        fs::write(&paths.config, &original).expect("write");

        let (settings, origin, error) = load(&paths);
        assert!(error.is_none(), "{error:?}");
        let LoadOrigin::Migrated { from: 3, backup } = origin else {
            panic!("expected migration, got {origin:?}");
        };
        assert_eq!(settings.scenarios.active(), None);
        assert_eq!((settings.brightness, settings.color_vibrance), (0.37, 0.21));
        assert_eq!(settings.room.screens[0].id, "display");
        assert_eq!(settings.room.lights[0].zone_count, 18);
        assert!(!settings.controls_expanded);
        save(&settings, &paths.config).expect("save migration");
        assert_eq!(read(&paths.config).expect("reload"), settings);
        assert_eq!(fs::read_to_string(backup).expect("backup"), original);
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn existing_documents_keep_their_devices_without_a_migration() {
        let root = temporary_root("driver-identity");
        let paths = ConfigPaths::under(&root);
        let mut settings = Settings::default();
        settings.select_scenario(crate::scenario::Scenario::Gaming);
        settings.brightness = 0.31;
        let mut lamp: crate::model::Light = serde_json::from_str(
            r#"{"id":"lamp","name":"LunaLight","x":2.68,"y":0.78,"z":0.4,"shape":"Vertical Light Bar",
                "zone_count":18,"zone_reverse":true,"pixel_height":1.0,"device_rate":35,
                "device":{"transport":"ble","value":"02:00:00:00:00:09"}}"#,
        )
        .expect("light");
        settings.room.lights.push(lamp.clone());
        save(&settings, &paths.config).expect("save");
        let settings = read(&paths.config).expect("saved profile");
        let before = fs::read_to_string(&paths.config).expect("read");
        assert!(!before.contains("\"driver\""), "the stored form is unchanged");

        let (mut reloaded, origin, error) = load(&paths);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(origin, LoadOrigin::Rust, "no migration is needed");
        assert_eq!(reloaded, settings);
        assert_eq!(
            reloaded.room.lights[0].device,
            Some(DeviceId::new(Transport::Ble, "02:00:00:00:00:09"))
        );
        save(&reloaded, &paths.config).expect("save again");
        assert_eq!(fs::read_to_string(&paths.config).expect("read"), before);

        // A light of a driver this build does not know survives loading and saving.
        lamp.id = crate::model::LightId::new("panel");
        lamp.device = Some(DeviceId::for_driver(
            crate::model::DriverId::new("not-in-this-build"),
            Transport::Other("udp".into()),
            "192.0.2.7",
        ));
        reloaded.room.lights.push(lamp);
        save(&reloaded, &paths.config).expect("save the unknown driver");
        assert_eq!(read(&paths.config).expect("reload"), reloaded);
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn presets_and_control_visibility_survive_an_atomic_save_and_restart() {
        use crate::scenario::Scenario;
        let root = temporary_root("preset-restart");
        let paths = ConfigPaths::under(&root);
        let mut settings = Settings {
            controls_expanded: true,
            ..Settings::default()
        };
        settings.select_scenario(Scenario::Cinema);
        settings.brightness = 0.33;
        settings.select_scenario(Scenario::Gaming);
        settings.color_vibrance = 0.46;
        save(&settings, &paths.config).expect("save before debounce");

        let mut reloaded = read(&paths.config).expect("restart");
        assert!(reloaded.controls_expanded);
        assert_eq!(reloaded.scenarios.active(), Some(Scenario::Gaming));
        assert_eq!(reloaded.color_vibrance, 0.46);
        reloaded.select_scenario(Scenario::Cinema);
        assert_eq!(reloaded.brightness, 0.33);
        reloaded.controls_expanded = false;
        save(&reloaded, &paths.config).expect("collapse and save");
        assert!(!read(&paths.config).expect("restart collapsed").controls_expanded);
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn unknown_preset_ids_are_ignored_and_partial_profiles_use_their_own_defaults() {
        let path = Path::new("config.json");
        let settings = parse(
            r#"{"format_version":4,"brightness":0.41,"scenarios":{
            "active":"unknown","customized":{"unknown":false,"gaming":{"brightness":0.32}}
        }}"#,
            path,
        )
        .expect("unknown ID is ignored");
        assert_eq!(settings.brightness, 0.41);
        assert_eq!(settings.scenarios.active(), None);
        let mut settings = settings;
        settings.select_scenario(crate::scenario::Scenario::Gaming);
        assert_eq!(settings.brightness, 0.32);
        assert_eq!(settings.capture_rate, 60);
        assert!(settings.audio_effects);
    }

    #[test]
    fn migrates_version_1_and_keeps_the_original() {
        let root = temporary_root("migrate");
        let paths = ConfigPaths::under(&root);
        fs::create_dir_all(paths.config.parent().expect("parent")).expect("mkdir");
        fs::write(&paths.config, VERSION_1).expect("write");
        let (settings, origin, error) = load(&paths);
        assert!(error.is_none(), "{error:?}");
        let LoadOrigin::Migrated { from: 1, backup } = origin else {
            panic!("expected a migration, got {origin:?}");
        };
        // Starting again without saving reuses the identical backup.
        let (_, again, _) = load(&paths);
        assert_eq!(
            again,
            LoadOrigin::Migrated {
                from: 1,
                backup: backup.clone()
            }
        );
        assert_eq!(backup, paths.backups.join("config.v1.json"));
        assert_eq!(fs::read_to_string(&backup).expect("backup"), VERSION_1);
        assert_eq!(settings.projection, crate::model::ProjectionModel::Physical);
        assert_eq!(settings.lighting_mode, crate::model::LightingMode::Virtual);
        let light = &settings.room.lights[0];
        assert_eq!((light.x, light.y, light.z), (2.68, 0.78, 0.0));
        assert!(light.zone_reverse);
        assert_eq!(light.vertical_fit, crate::model::VerticalFit::Physical);
        let rule = &settings.event_rules["Warning"];
        assert_eq!(rule.mask.as_deref(), Some("pixels:16,17"));
        assert_eq!(rule.blend, None);
        assert_eq!(settings.audio_routes["*"], "group:Desk|Top");
        save(&settings, &paths.config).expect("save migrated");
        let (saved, version) = read_versioned(&paths.config).expect("read back");
        assert_eq!(version, Some(FORMAT_VERSION));
        assert_eq!(saved, settings);
        assert_eq!(fs::read_to_string(&backup).expect("backup kept"), VERSION_1);
        // A second start reads format 2 and makes no further backup.
        let (_, origin, _) = load(&paths);
        assert_eq!(origin, LoadOrigin::Rust);
        assert!(!paths.backups.join("config.v1.1.json").exists());
        let _removed = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_newer_format_and_keeps_the_file() {
        let root = temporary_root("newer");
        let paths = ConfigPaths::under(&root);
        fs::create_dir_all(paths.config.parent().expect("parent")).expect("mkdir");
        fs::write(&paths.config, r#"{"format_version": 99}"#).expect("write");
        let (settings, origin, error) = load(&paths);
        assert_eq!(settings, Settings::default());
        assert_eq!(origin, LoadOrigin::Defaults);
        assert!(matches!(
            error,
            Some(ConfigError::UnsupportedVersion { found: 99, .. })
        ));
        assert_eq!(
            fs::read_to_string(&paths.config).expect("future config retained"),
            r#"{"format_version": 99}"#
        );
        assert!(matches!(
            save(&settings, &paths.config),
            Err(ConfigError::UnsupportedVersion { .. })
        ));
        let _removed = fs::remove_dir_all(&root);
    }
}
