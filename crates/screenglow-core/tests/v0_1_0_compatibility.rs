//! Compatibility with configurations and state files of ScreenGlow 0.1.0.
//!
//! `fixtures/v0.1.0/*.json` were written by the code of that release.
//! `fixtures/v0.1.0/newer-drivers/*.json` are the same room with lights of drivers that release
//! does not know, as this version writes it. `tools/check-v0.1.0-compatibility.sh` runs the
//! code of v0.1.0 on all of them: it writes the first set, and loads and saves the second one
//! without changing a byte or operating the unknown lights.

use std::path::{Path, PathBuf};

use screenglow_core::config::{self, ConfigPaths, LoadOrigin};
use screenglow_core::model::{DeviceId, DriverId, Light, LightId, Settings, Shape, Transport};
use screenglow_core::scenario::Scenario;
use screenglow_core::state::{AppState, StateLoad};

const CONFIG: &str = include_str!("fixtures/v0.1.0/config.json");
const STATE: &str = include_str!("fixtures/v0.1.0/state.json");
const NEWER_CONFIG: &str = include_str!("fixtures/v0.1.0/newer-drivers/config.json");
const NEWER_STATE: &str = include_str!("fixtures/v0.1.0/newer-drivers/state.json");

/// A profile folder containing the given documents.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str, config: &str, state: &str) -> Self {
        let root = std::env::temp_dir().join(format!("screenglow-v010-{name}-{}", std::process::id()));
        let _removed = std::fs::remove_dir_all(&root);
        let folder = Self(root);
        let paths = folder.paths();
        std::fs::create_dir_all(paths.config.parent().expect("parent")).expect("folder");
        std::fs::write(&paths.config, config).expect("configuration");
        std::fs::write(folder.state(), state).expect("state");
        folder
    }

    fn paths(&self) -> ConfigPaths {
        ConfigPaths::under(&self.0)
    }

    fn state(&self) -> PathBuf {
        self.0.join("state.json")
    }

    fn load(&self) -> (Settings, AppState) {
        let (settings, origin, error) = config::load(&self.paths());
        assert!(error.is_none(), "{error:?}");
        assert_eq!(origin, LoadOrigin::Rust, "no migration and no backup");
        let (state, load) = AppState::load(&self.state());
        assert!(matches!(load, StateLoad::Loaded), "{load:?}");
        (settings, state)
    }

    /// Saves both documents and returns what was written.
    fn save(&self, settings: &Settings, state: &AppState) -> (String, String) {
        let read = |path: &Path| std::fs::read_to_string(path).expect("saved document");
        config::save(settings, &self.paths().config).expect("configuration saved");
        state.save(&self.state()).expect("state saved");
        (read(&self.paths().config), read(&self.state()))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

fn other_lamp() -> DeviceId {
    DeviceId::for_driver(DriverId::new("other-lamp"), Transport::Ble, "02:00:00:00:00:0B")
}

/// The v0.1.0 room with two more lights, one of them switched off.
fn with_newer_drivers(mut settings: Settings, mut state: AppState) -> (Settings, AppState) {
    let panel = DeviceId::for_driver(
        DriverId::new("wall-panel"),
        Transport::Other("udp".into()),
        "panel.local:7777",
    );
    for (id, device) in [("other", other_lamp()), ("panel", panel)] {
        let mut light = Light::new(id, id, 1.0, 1.0);
        light.device = Some(device);
        light.shape = Shape::VerticalLightBar;
        light.zone_count = 24;
        settings.room.lights.push(light);
    }
    state.record_power([&other_lamp()], false);
    (settings, state)
}

#[test]
fn a_v0_1_0_profile_loads_completely_and_is_saved_byte_for_byte() {
    let folder = Folder::new("legacy", CONFIG, STATE);
    let (settings, state) = folder.load();

    let bar = &settings.room.lights[0];
    let lamp = DeviceId::new(Transport::Ble, "02:00:00:00:00:0A");
    assert_eq!(bar.device.as_ref(), Some(&lamp));
    assert_eq!(lamp.driver.as_str(), "surplife");
    assert_eq!(
        (bar.shape, bar.zone_count, bar.zone_reverse, bar.device_rate),
        (Shape::VerticalLightBar, 18, true, 35)
    );
    let custom = settings
        .room
        .lights
        .iter()
        .find(|light| light.id == LightId::new("custom"))
        .expect("custom layout");
    assert_eq!(custom.device, Some(DeviceId::new(Transport::Simulated, "sim-1")));
    assert_eq!(custom.custom_points.len(), 3);
    assert_eq!((custom.zone_rotation, custom.pitch), (33.5, -12.0));
    assert_eq!(settings.room.screens.len(), 2);

    assert_eq!(settings.scenarios.active(), Some(Scenario::Gaming));
    assert_eq!(settings.color_vibrance, 0.48);
    let mut cinema = settings.clone();
    cinema.select_scenario(Scenario::Cinema);
    assert_eq!((cinema.brightness, cinema.shadow_depth), (0.62, 0.35));

    assert!(state.lighting_running);
    assert!(state.powered_off.contains(&lamp), "the lamp stays switched off");
    assert_eq!(state.powered_off.len(), 1);

    let (config, saved_state) = folder.save(&settings, &state);
    assert_eq!(config, CONFIG, "the configuration is unchanged");
    assert_eq!(saved_state, STATE);
}

#[test]
fn lights_of_newer_drivers_are_stored_so_that_v0_1_0_cannot_operate_them() {
    let folder = Folder::new("newer", CONFIG, STATE);
    let (settings, state) = folder.load();
    let (settings, state) = with_newer_drivers(settings, state);
    let (config, saved_state) = folder.save(&settings, &state);
    if std::env::var_os("SCREENGLOW_WRITE_FIXTURES").is_some() {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v0.1.0/newer-drivers");
        std::fs::write(target.join("config.json"), &config).expect("fixture");
        std::fs::write(target.join("state.json"), &saved_state).expect("fixture");
    }
    assert_eq!(config, NEWER_CONFIG, "the fixture is what this version writes");
    assert_eq!(saved_state, NEWER_STATE);

    // v0.1.0 operates exactly the transports "ble" and "sim" and keeps every other name.
    let document: serde_json::Value = serde_json::from_str(&config).expect("JSON");
    let transports: Vec<&str> = document["room"]["lights"]
        .as_array()
        .expect("lights")
        .iter()
        .filter_map(|light| light["device"]["transport"].as_str())
        .collect();
    assert_eq!(transports, ["ble", "sim", "other-lamp/ble", "wall-panel/udp"]);
}

#[test]
fn returning_from_v0_1_0_restores_every_light_and_its_power_state() {
    // v0.1.0 leaves these documents unchanged, so this is also the state after a visit there.
    let folder = Folder::new("return", NEWER_CONFIG, NEWER_STATE);
    let (settings, state) = folder.load();
    let legacy = Folder::new("return-legacy", CONFIG, STATE);
    let (legacy_settings, legacy_state) = legacy.load();
    let (expected, expected_state) = with_newer_drivers(legacy_settings, legacy_state);
    assert_eq!(settings, expected);
    assert_eq!(state, expected_state);
    assert!(state.powered_off.contains(&other_lamp()));
    assert!(
        !state
            .powered_off
            .contains(&DeviceId::new(Transport::Ble, "02:00:00:00:00:0B")),
        "never confused with a SurpLife lamp of that address"
    );
}
