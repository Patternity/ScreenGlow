//! Persistent application state: what ScreenGlow restores at the next start that is not a
//! user setting.
//!
//! The state is separate from the configuration document: it changes when the user starts
//! or stops lighting or switches a light's power, never per frame or per audio block, and it
//! is recoverable: a missing or unreadable file only means defaults (lighting stopped, no
//! remembered power-off). Captured frames, window handles, sessions, colors and queues are
//! never stored.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::create_private_dir;
use crate::model::DeviceId;

/// Version of the state document written by this build.
pub const STATE_VERSION: u64 = 1;

/// State restored across application starts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    /// Whether lighting was running when the user last started or stopped it.
    pub lighting_running: bool,
    /// Devices the user explicitly switched off; they stay off until switched on again.
    pub powered_off: BTreeSet<DeviceId>,
}

/// How the state file was read.
#[derive(Debug)]
pub enum StateLoad {
    /// The file was read.
    Loaded,
    /// There was no file yet.
    Missing,
    /// The file could not be used; defaults apply and the next save replaces it.
    Unreadable(String),
    /// A newer build wrote the file; defaults apply and the file is never overwritten.
    Newer(u64),
}

#[derive(Serialize, Deserialize)]
struct Document {
    format_version: u64,
    #[serde(flatten)]
    state: AppState,
}

impl AppState {
    /// Reads the state document at `path`.
    pub fn load(path: &Path) -> (Self, StateLoad) {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return (Self::default(), StateLoad::Missing);
            }
            Err(error) => return (Self::default(), StateLoad::Unreadable(error.to_string())),
        };
        match serde_json::from_str::<Document>(&text) {
            Ok(document) if document.format_version > STATE_VERSION => {
                (Self::default(), StateLoad::Newer(document.format_version))
            }
            Ok(document) => (document.state, StateLoad::Loaded),
            Err(error) => (Self::default(), StateLoad::Unreadable(error.to_string())),
        }
    }

    /// Atomically writes the state to `path` (user-only permissions on Unix).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let directory = path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "state path has no directory"))?;
        create_private_dir(directory)?;
        let document = Document {
            format_version: STATE_VERSION,
            state: self.clone(),
        };
        let mut text = serde_json::to_string_pretty(&document).map_err(io::Error::other)?;
        text.push('\n');
        let pending = directory.join(format!(".state.json.{}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let result = (|| {
            let mut file = options.open(&pending)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(&pending, path)
        })();
        if result.is_err() {
            let _removed = fs::remove_file(&pending);
        }
        result
    }

    /// Records an explicit power request; returns whether the state changed.
    pub fn record_power<'a>(&mut self, devices: impl IntoIterator<Item = &'a DeviceId>, on: bool) -> bool {
        let mut changed = false;
        for device in devices {
            changed |= if on {
                self.powered_off.remove(device)
            } else {
                self.powered_off.insert(device.clone())
            };
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Transport;

    fn directory(name: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!("screenglow-state-{name}-{}", std::process::id()));
        let _removed = fs::remove_dir_all(&directory);
        directory
    }

    #[test]
    fn round_trips_lighting_and_power_intent() {
        let root = directory("round-trip");
        let path = root.join("state").join("state.json");
        let (state, load) = AppState::load(&path);
        assert!(matches!(load, StateLoad::Missing));
        assert_eq!(state, AppState::default());
        let lamp = DeviceId::new(Transport::Ble, "02:00:00:00:00:09");
        let mut state = AppState {
            lighting_running: true,
            ..AppState::default()
        };
        assert!(state.record_power([&lamp], false));
        assert!(!state.record_power([&lamp], false), "unchanged");
        state.save(&path).expect("saved");
        let (loaded, load) = AppState::load(&path);
        assert!(matches!(load, StateLoad::Loaded));
        assert_eq!(loaded, state);
        let text = fs::read_to_string(&path).expect("text");
        assert!(text.contains("\"format_version\": 1"), "{text}");
        assert!(state.record_power([&lamp], true));
        assert!(state.powered_off.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&path).expect("metadata").permissions().mode() & 0o777,
                0o600
            );
        }
        let _removed = fs::remove_dir_all(&root);
    }

    #[test]
    fn unreadable_or_newer_state_falls_back_to_defaults() {
        let root = directory("fallback");
        let path = root.join("state.json");
        create_private_dir(&root).expect("mkdir");
        fs::write(&path, "not json").expect("write");
        let (state, load) = AppState::load(&path);
        assert!(matches!(load, StateLoad::Unreadable(_)));
        assert_eq!(state, AppState::default());
        fs::write(&path, r#"{"format_version": 9, "lighting_running": true}"#).expect("write");
        let (state, load) = AppState::load(&path);
        assert!(matches!(load, StateLoad::Newer(9)));
        assert!(!state.lighting_running);
        let _removed = fs::remove_dir_all(&root);
    }
}
