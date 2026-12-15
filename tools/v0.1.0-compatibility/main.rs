//! Runs the configuration and state code of ScreenGlow 0.1.0.
//!
//! Built by `tools/check-v0.1.0-compatibility.sh` against the source of the `v0.1.0` tag, so
//! whatever this program reads and writes is what that release reads and writes.
//!
//! ```text
//! write DIR         writes config.json and state.json for a made-up room
//! resave IN OUT     loads config.json and state.json from IN and saves them to OUT
//! ```

use std::path::{Path, PathBuf};

use screenglow_core::config;
use screenglow_core::model::{DeviceId, Light, Screen, Settings, Shape, Transport, VerticalFit};
use screenglow_core::scenario::Scenario;
use screenglow_core::state::{AppState, StateLoad};

/// A room with made-up devices, edited presets and a light the user switched off.
fn room() -> (Settings, AppState) {
    let mut settings = Settings::default();
    settings.room.width = 5.4;
    settings.room.height = 3.8;
    for (id, x, width) in [("DP-1", 1.9, 1.4), ("HDMI-1", 3.6, 0.6)] {
        let mut screen = Screen::new(id, x, 0.6, width);
        screen.id = format!("display-{id}");
        screen.aspect = 16.0 / 9.0;
        screen.z = 1.1;
        settings.room.screens.push(screen);
    }
    settings.active = "display-DP-1".to_owned();

    let lamp = DeviceId::new(Transport::Ble, "02:00:00:00:00:0A");
    let mut bar = Light::new("bar", "Vertical bar", 2.68, 0.78);
    bar.device = Some(lamp.clone());
    bar.shape = Shape::VerticalLightBar;
    bar.zone_count = 18;
    bar.zone_reverse = true;
    bar.pixel_height = 1.05;
    bar.vertical_fit = VerticalFit::Display;
    bar.z = 1.1;
    bar.device_rate = 35;
    settings.room.lights.push(bar);

    let mut custom = Light::new("custom", "Corner ✓", 0.4, 3.1);
    custom.device = Some(DeviceId::new(Transport::Simulated, "sim-1"));
    custom.shape = Shape::Custom;
    custom.zone_count = 3;
    custom.custom_points = vec![[0.0, 0.0, 0.1], [0.2, 0.0, 0.5], [0.4, 0.1, 0.9]];
    custom.zone_rotation = 33.5;
    custom.pitch = -12.0;
    custom.group = "Desk".to_owned();
    custom.tags = "wall, left".to_owned();
    settings.room.lights.push(custom);

    let mut source = Light::new("virtual", "Virtual 1", 4.2, 2.2);
    source.intensity = 0.4;
    settings.room.lights.push(source);

    settings.select_scenario(Scenario::Cinema);
    settings.brightness = 0.62;
    settings.shadow_depth = 0.35;
    settings.select_scenario(Scenario::Gaming);
    settings.color_vibrance = 0.48;
    settings.remember_scenario_edits();

    let mut state = AppState {
        lighting_running: true,
        ..AppState::default()
    };
    state.record_power([&lamp], false);
    (settings, state)
}

fn save(directory: &Path, settings: &Settings, state: &AppState) {
    std::fs::create_dir_all(directory).expect("output directory");
    config::save(settings, &directory.join("config.json")).expect("config.json");
    state.save(&directory.join("state.json")).expect("state.json");
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let path = |index: usize| PathBuf::from(arguments.get(index).expect("missing directory"));
    match arguments.first().map(String::as_str) {
        Some("write") => {
            let (settings, state) = room();
            save(&path(1), &settings, &state);
        }
        Some("resave") => {
            let settings = config::read(&path(1).join("config.json")).expect("v0.1.0 reads the configuration");
            let (state, load) = AppState::load(&path(1).join("state.json"));
            assert!(matches!(load, StateLoad::Loaded), "v0.1.0 reads the state: {load:?}");
            for device in settings.room.lights.iter().filter_map(|light| light.device.as_ref()) {
                // `is_driven` is what decides in v0.1.0 whether a device gets any frames.
                println!("{device} {}", if device.is_driven() { "operated" } else { "left alone" });
            }
            save(&path(2), &settings, &state);
        }
        _ => panic!("usage: write DIR | resave IN OUT"),
    }
}
