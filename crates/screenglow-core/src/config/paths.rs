//! Per-user storage locations, resolved once at startup from the platform conventions.
//!
//! Every file ScreenGlow keeps is named here: the configuration document and its backups,
//! persistent state, logs, credentials, data, cache and short-lived runtime files. Nothing
//! depends on the executable's location or the current working directory, so the program can
//! be unpacked anywhere, moved or replaced without losing settings.
//!
//! | Platform | Configuration | State, logs, credentials | Cache |
//! | --- | --- | --- | --- |
//! | Linux (XDG) | `$XDG_CONFIG_HOME/screenglow` | `$XDG_STATE_HOME/screenglow` | `$XDG_CACHE_HOME/screenglow` |
//! | Windows | `%LOCALAPPDATA%\ScreenGlow` | `…\ScreenGlow\state`, `logs`, `credentials` | `…\ScreenGlow\cache` |
//! | macOS (layout only) | `~/Library/Application Support/ScreenGlow` | same root; logs in `~/Library/Logs` | `~/Library/Caches/ScreenGlow` |
//!
//! An explicit profile root (`--config-root`) places everything below `<root>/screenglow`
//! and takes precedence over the environment.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Directory name on Linux and inside an explicit profile root.
const XDG_NAME: &str = "screenglow";
/// Directory name on Windows and macOS.
const PRODUCT_NAME: &str = "ScreenGlow";
/// Directory of the configuration written before the product rename.
const LEGACY_NAME: &str = "screenglow-rs";
/// The configuration document.
const CONFIG_FILE: &str = "config.json";
/// The Python reference document, read only for import.
const PYTHON_FILE: &str = "room.json";

/// Operating-system storage conventions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// Linux and other desktops following the XDG Base Directory Specification.
    Linux,
    /// Windows: everything below the user's Local AppData known folder.
    Windows,
    /// macOS: resolved for future ports; no native backend uses it yet.
    MacOs,
}

impl Platform {
    /// The platform this build runs on.
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// Per-user base directories reported by the operating system.
///
/// Only absolute, non-empty values are kept: the XDG specification says relative paths are
/// invalid and must be ignored, and an empty value means "unset".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BaseDirectories {
    /// The home directory.
    pub home: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME`.
    pub config_home: Option<PathBuf>,
    /// `$XDG_STATE_HOME`.
    pub state_home: Option<PathBuf>,
    /// `$XDG_DATA_HOME`.
    pub data_home: Option<PathBuf>,
    /// `$XDG_CACHE_HOME`.
    pub cache_home: Option<PathBuf>,
    /// `$XDG_RUNTIME_DIR`.
    pub runtime_dir: Option<PathBuf>,
    /// The Local AppData known folder on Windows (`%LOCALAPPDATA%` as a fallback).
    pub local_app_data: Option<PathBuf>,
    /// Environment variables that were set but ignored because they were not absolute.
    pub ignored: Vec<&'static str>,
}

impl BaseDirectories {
    /// Reads the process environment. On Windows the caller should replace
    /// [`local_app_data`](Self::local_app_data) with the Known Folder API result.
    pub fn from_environment() -> Self {
        let mut base = Self::from_lookup(|name| std::env::var_os(name));
        if base.home.is_none() {
            // The password database is the documented fallback when HOME is unset.
            base.home = std::env::home_dir().filter(|home| home.is_absolute());
        }
        base
    }

    /// Reads the directories through `lookup`, which returns an environment variable.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Self {
        let mut ignored = Vec::new();
        let mut absolute = |name: &'static str| {
            let value = lookup(name).filter(|value| !value.is_empty())?;
            let path = PathBuf::from(value);
            if path.is_absolute() {
                Some(path)
            } else {
                ignored.push(name);
                None
            }
        };
        let home = if cfg!(windows) {
            absolute("USERPROFILE")
        } else {
            absolute("HOME")
        };
        Self {
            home,
            config_home: absolute("XDG_CONFIG_HOME"),
            state_home: absolute("XDG_STATE_HOME"),
            data_home: absolute("XDG_DATA_HOME"),
            cache_home: absolute("XDG_CACHE_HOME"),
            runtime_dir: absolute("XDG_RUNTIME_DIR"),
            local_app_data: absolute("LOCALAPPDATA"),
            ignored,
        }
    }

    fn home_join(&self, parts: &[&str]) -> Result<PathBuf, PathError> {
        let mut path = self.home.clone().ok_or(PathError::NoHome)?;
        path.extend(parts);
        Ok(path)
    }
}

/// Why the storage locations could not be determined.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PathError {
    /// Neither the XDG variables nor a home directory were available.
    #[error("the home directory is unknown; set HOME or start with --config-root <DIR>")]
    NoHome,
    /// Windows reported no Local AppData folder.
    #[error("the Local AppData folder is unknown; start with --config-root <DIR>")]
    NoLocalAppData,
}

/// Whether the locations follow the platform conventions or an explicit profile root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Profile {
    /// The platform's standard per-user locations.
    Standard,
    /// An isolated profile below the given root (`--config-root`).
    Override(PathBuf),
}

/// Where ScreenGlow keeps its files.
///
/// Directories are created when something is written to them, never in advance: a
/// subsystem that has not stored anything leaves no empty folder behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    /// The versioned configuration document.
    pub config: PathBuf,
    /// Backups kept by version migrations and corrupt-file recovery.
    pub backups: PathBuf,
    /// Persistent application state that is not a user setting.
    pub state: PathBuf,
    /// Rotating diagnostic logs.
    pub logs: PathBuf,
    /// The private credential directory (the SGLP pairing token).
    pub credentials: PathBuf,
    /// Application data.
    pub data: PathBuf,
    /// Recoverable cache; deleting it never loses settings.
    pub cache: PathBuf,
    /// Short-lived runtime files, when the platform provides a runtime directory.
    pub runtime: Option<PathBuf>,
    /// The Python reference `room.json`, used only for import.
    pub python: PathBuf,
    /// The configuration directory used before the product rename, migrated once.
    pub legacy: Option<PathBuf>,
    /// How the locations were chosen.
    pub profile: Profile,
}

impl ConfigPaths {
    /// The platform's standard locations.
    pub fn standard(platform: Platform, base: &BaseDirectories) -> Result<Self, PathError> {
        match platform {
            Platform::Linux => Self::linux(base),
            Platform::Windows => {
                let local = match &base.local_app_data {
                    Some(local) => local.clone(),
                    None => base
                        .home_join(&["AppData", "Local"])
                        .map_err(|_| PathError::NoLocalAppData)?,
                };
                let mut paths = Self::rooted(&local.join(PRODUCT_NAME), Profile::Standard);
                paths.legacy = Some(local.join(LEGACY_NAME));
                Ok(paths)
            }
            Platform::MacOs => {
                let support = base.home_join(&["Library", "Application Support", PRODUCT_NAME])?;
                let mut paths = Self::rooted(&support, Profile::Standard);
                paths.cache = base.home_join(&["Library", "Caches", PRODUCT_NAME])?;
                paths.logs = base.home_join(&["Library", "Logs", PRODUCT_NAME])?;
                paths.legacy = None;
                Ok(paths)
            }
        }
    }

    /// An isolated profile below an explicit root, used by tests and `--config-root`.
    ///
    /// The layout matches the Windows one below `<root>/screenglow`; the configuration of
    /// an older build in `<root>/screenglow-rs` is migrated like the standard one.
    pub fn under(root: &Path) -> Self {
        let mut paths = Self::rooted(&root.join(XDG_NAME), Profile::Override(root.to_owned()));
        paths.legacy = Some(root.join(LEGACY_NAME));
        paths
    }

    fn linux(base: &BaseDirectories) -> Result<Self, PathError> {
        let home_or = |value: &Option<PathBuf>, parts: &[&str]| match value {
            Some(path) => Ok(path.clone()),
            None => base.home_join(parts),
        };
        let config_home = home_or(&base.config_home, &[".config"])?;
        let state_home = home_or(&base.state_home, &[".local", "state"])?;
        let data_home = home_or(&base.data_home, &[".local", "share"])?;
        let cache_home = home_or(&base.cache_home, &[".cache"])?;
        let config = config_home.join(XDG_NAME);
        let state = state_home.join(XDG_NAME);
        Ok(Self {
            backups: config.join("backups"),
            python: config.join(PYTHON_FILE),
            config: config.join(CONFIG_FILE),
            logs: state.join("logs"),
            credentials: state.join("credentials"),
            state,
            data: data_home.join(XDG_NAME),
            cache: cache_home.join(XDG_NAME),
            runtime: base.runtime_dir.as_ref().map(|runtime| runtime.join(XDG_NAME)),
            legacy: Some(config_home.join(LEGACY_NAME)),
            profile: Profile::Standard,
        })
    }

    /// Everything below one application root (Windows, macOS and explicit profiles).
    fn rooted(root: &Path, profile: Profile) -> Self {
        Self {
            config: root.join(CONFIG_FILE),
            backups: root.join("backups"),
            state: root.join("state"),
            logs: root.join("logs"),
            credentials: root.join("credentials"),
            data: root.join("data"),
            cache: root.join("cache"),
            runtime: None,
            python: root.join(PYTHON_FILE),
            legacy: None,
            profile,
        }
    }

    /// The directory that holds the configuration document.
    pub fn config_dir(&self) -> &Path {
        self.config.parent().unwrap_or_else(|| Path::new(""))
    }

    /// The SGLP pairing token.
    pub fn sglp_token(&self) -> PathBuf {
        self.credentials.join("sglp-token")
    }

    /// Downloads, staging files, transactions and history of software updates.
    pub fn updates(&self) -> PathBuf {
        self.state.join("updates")
    }

    /// Cached release metadata (recoverable).
    pub fn update_cache(&self) -> PathBuf {
        self.cache.join("releases.json")
    }

    /// The persistent application state document.
    pub fn state_file(&self) -> PathBuf {
        self.state.join("state.json")
    }

    /// Where single-instance coordination files live: the runtime directory when the
    /// platform has one, otherwise the state directory.
    pub fn instance_dir(&self) -> &Path {
        self.runtime.as_deref().unwrap_or(&self.state)
    }

    /// The legacy configuration document, when the platform had one.
    pub fn legacy_config(&self) -> Option<PathBuf> {
        self.legacy.as_ref().map(|legacy| legacy.join(CONFIG_FILE))
    }

    /// A stable identifier of this profile, used to name single-instance resources.
    ///
    /// Two launches share it exactly when they use the same configuration file.
    pub fn profile_key(&self) -> String {
        let mut text = self.config.as_os_str().to_owned();
        if cfg!(windows) {
            // NTFS names are case-insensitive: differently spelled paths are one profile.
            text = text.to_string_lossy().to_lowercase().into();
        }
        format!("{:016x}", fnv1a(text.as_encoded_bytes()))
    }
}

/// 64-bit FNV-1a: a stable, dependency-free name hash (not a security boundary).
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Creates `path` and any missing parents; new directories are private to the user on Unix
/// (0700, as the XDG specification asks). Existing directories keep their permissions.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[cfg(unix)]
    #[test]
    fn linux_defaults_follow_the_home_directory() {
        let base = BaseDirectories::from_lookup(lookup(&[("HOME", "/home/user")]));
        let paths = ConfigPaths::standard(Platform::Linux, &base).expect("home is known");
        let home = Path::new("/home/user");
        assert_eq!(paths.config, home.join(".config/screenglow/config.json"));
        assert_eq!(paths.backups, home.join(".config/screenglow/backups"));
        assert_eq!(paths.python, home.join(".config/screenglow/room.json"));
        assert_eq!(paths.state, home.join(".local/state/screenglow"));
        assert_eq!(paths.logs, home.join(".local/state/screenglow/logs"));
        assert_eq!(
            paths.credentials,
            home.join(".local/state/screenglow/credentials")
        );
        assert_eq!(paths.data, home.join(".local/share/screenglow"));
        assert_eq!(paths.cache, home.join(".cache/screenglow"));
        assert_eq!(paths.runtime, None);
        assert_eq!(paths.instance_dir(), paths.state);
        assert_eq!(paths.legacy, Some(home.join(".config/screenglow-rs")));
        assert_eq!(paths.profile, Profile::Standard);
    }

    #[cfg(unix)]
    #[test]
    fn xdg_variables_override_each_location_independently() {
        let base = BaseDirectories::from_lookup(lookup(&[
            ("HOME", "/home/user"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_STATE_HOME", "/st"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_CACHE_HOME", "/tmp/cache dir/кеш"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]));
        let paths = ConfigPaths::standard(Platform::Linux, &base).expect("resolved");
        assert_eq!(paths.config, Path::new("/cfg/screenglow/config.json"));
        assert_eq!(paths.state, Path::new("/st/screenglow"));
        assert_eq!(paths.data, Path::new("/data/screenglow"));
        assert_eq!(paths.cache, Path::new("/tmp/cache dir/кеш/screenglow"));
        assert_eq!(
            paths.runtime.as_deref(),
            Some(Path::new("/run/user/1000/screenglow"))
        );
        assert_eq!(paths.legacy.as_deref(), Some(Path::new("/cfg/screenglow-rs")));
        assert!(base.ignored.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn empty_and_relative_variables_are_ignored() {
        let base = BaseDirectories::from_lookup(lookup(&[
            ("HOME", "/home/user"),
            ("XDG_CONFIG_HOME", ""),
            ("XDG_STATE_HOME", "relative/state"),
            ("XDG_CACHE_HOME", "./cache"),
            ("XDG_RUNTIME_DIR", "run"),
        ]));
        assert_eq!(
            base.ignored,
            ["XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR"]
        );
        let paths = ConfigPaths::standard(Platform::Linux, &base).expect("resolved");
        assert_eq!(
            paths.config,
            Path::new("/home/user/.config/screenglow/config.json")
        );
        assert_eq!(paths.state, Path::new("/home/user/.local/state/screenglow"));
        assert_eq!(paths.cache, Path::new("/home/user/.cache/screenglow"));
        assert_eq!(paths.runtime, None);
        // No location ever depends on the working directory.
        for path in [
            &paths.config,
            &paths.state,
            &paths.logs,
            &paths.cache,
            &paths.data,
        ] {
            assert!(path.is_absolute(), "{}", path.display());
        }
    }

    #[test]
    fn a_missing_home_is_an_error_unless_every_variable_is_set() {
        let empty = BaseDirectories::default();
        assert_eq!(
            ConfigPaths::standard(Platform::Linux, &empty),
            Err(PathError::NoHome)
        );
        assert_eq!(
            ConfigPaths::standard(Platform::MacOs, &empty),
            Err(PathError::NoHome)
        );
        assert_eq!(
            ConfigPaths::standard(Platform::Windows, &empty),
            Err(PathError::NoLocalAppData)
        );
        let complete = BaseDirectories {
            config_home: Some("/c".into()),
            state_home: Some("/s".into()),
            data_home: Some("/d".into()),
            cache_home: Some("/k".into()),
            ..BaseDirectories::default()
        };
        assert!(ConfigPaths::standard(Platform::Linux, &complete).is_ok());
    }

    #[test]
    fn windows_keeps_one_product_folder_below_local_app_data() {
        let local = PathBuf::from(r"C:\Users\Анна Smith\AppData\Local");
        let base = BaseDirectories {
            local_app_data: Some(local.clone()),
            ..BaseDirectories::default()
        };
        let paths = ConfigPaths::standard(Platform::Windows, &base).expect("resolved");
        let root = local.join("ScreenGlow");
        assert_eq!(paths.config, root.join("config.json"));
        for (path, name) in [
            (&paths.state, "state"),
            (&paths.data, "data"),
            (&paths.cache, "cache"),
            (&paths.logs, "logs"),
            (&paths.backups, "backups"),
            (&paths.credentials, "credentials"),
        ] {
            assert_eq!(*path, root.join(name));
        }
        assert_eq!(paths.python, root.join("room.json"));
        assert_eq!(paths.legacy, Some(local.join("screenglow-rs")));
        assert_eq!(paths.runtime, None);
        // Without the known folder, the profile's AppData\Local is the fallback.
        let fallback = BaseDirectories {
            home: Some(PathBuf::from(r"C:\Users\me")),
            ..BaseDirectories::default()
        };
        let paths = ConfigPaths::standard(Platform::Windows, &fallback).expect("resolved");
        assert_eq!(
            paths.config,
            PathBuf::from(r"C:\Users\me")
                .join("AppData")
                .join("Local")
                .join("ScreenGlow")
                .join("config.json")
        );
    }

    #[test]
    fn macos_layout_uses_library_folders() {
        let base = BaseDirectories {
            home: Some(PathBuf::from("/Users/me")),
            ..BaseDirectories::default()
        };
        let paths = ConfigPaths::standard(Platform::MacOs, &base).expect("resolved");
        let library = Path::new("/Users/me").join("Library");
        assert_eq!(
            paths.config,
            library
                .join("Application Support")
                .join("ScreenGlow")
                .join("config.json")
        );
        assert_eq!(paths.cache, library.join("Caches").join("ScreenGlow"));
        assert_eq!(paths.logs, library.join("Logs").join("ScreenGlow"));
        assert_eq!(paths.legacy, None);
    }

    #[test]
    fn an_explicit_root_isolates_every_location() {
        let root = Path::new("profiles").join("demo profile ✓");
        let paths = ConfigPaths::under(&root);
        let profile = root.join("screenglow");
        assert_eq!(paths.config, profile.join("config.json"));
        assert_eq!(paths.python, profile.join("room.json"));
        assert_eq!(paths.logs, profile.join("logs"));
        assert_eq!(paths.sglp_token(), profile.join("credentials").join("sglp-token"));
        assert_eq!(paths.state_file(), profile.join("state").join("state.json"));
        assert_eq!(
            paths.legacy_config(),
            Some(root.join("screenglow-rs").join("config.json"))
        );
        assert_eq!(paths.profile, Profile::Override(root));
        for path in [
            &paths.state,
            &paths.cache,
            &paths.data,
            &paths.backups,
            &paths.credentials,
        ] {
            assert!(path.starts_with(&profile), "{}", path.display());
        }
    }

    #[test]
    fn profile_keys_distinguish_configurations() {
        let standard = ConfigPaths::under(Path::new("/a"));
        assert_eq!(
            standard.profile_key(),
            ConfigPaths::under(Path::new("/a")).profile_key()
        );
        assert_ne!(
            standard.profile_key(),
            ConfigPaths::under(Path::new("/b")).profile_key()
        );
        assert_eq!(standard.profile_key().len(), 16);
    }

    #[cfg(unix)]
    #[test]
    fn new_directories_are_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("screenglow-private-dir-{}", std::process::id()));
        let _removed = fs::remove_dir_all(&root);
        let nested = root.join("a").join("b");
        create_private_dir(&nested).expect("created");
        for path in [&root, &root.join("a"), &nested] {
            let mode = fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", path.display());
        }
        create_private_dir(&nested).expect("existing directories are accepted");
        let _removed = fs::remove_dir_all(&root);
    }
}
