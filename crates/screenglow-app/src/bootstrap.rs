//! Startup: configuration, display discovery and the reference's first-run room seeding.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use screenglow_core::config::{self, ConfigPaths, LoadOrigin};
use screenglow_core::engine::backend::{DisplayBackend, Output};
use screenglow_core::model::{Light, Screen, Settings};
#[cfg(target_os = "linux")]
use screenglow_platform::linux::X11Display as NativeDisplay;
#[cfg(target_os = "macos")]
use screenglow_platform::macos::QuartzDisplay as NativeDisplay;
#[cfg(windows)]
use screenglow_platform::windows::DxgiDisplay as NativeDisplay;

/// A random 32-digit hex identifier, like the reference's `uuid4().hex`.
pub(crate) fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut halves = [0_u64; 2];
    for (salt, half) in halves.iter_mut().enumerate() {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(nanos);
        hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        hasher.write_usize(salt);
        *half = hasher.finish();
    }
    format!("{:016x}{:016x}", halves[0], halves[1])
}

/// The default placement of a newly added display (alternating front and side walls).
pub(crate) fn default_screen(settings: &Settings, outputs: &[Output], name: &str, index: usize) -> Screen {
    let aspect = outputs
        .iter()
        .find(|output| output.name == name)
        .map_or(16.0 / 9.0, Output::aspect);
    let room = &settings.room;
    let mut screen = if index % 2 == 1 {
        let mut screen = Screen::new(name, room.width * 0.87, room.height * 0.58, 1.65);
        screen.rotation = 90.0;
        screen
    } else {
        Screen::new(name, room.width * 0.45, room.height * 0.18, 1.4)
    };
    screen.aspect = aspect;
    // New displays stand on a desk; existing displays keep their configured height.
    screen.z = crate::alignment::desk_center(&screen);
    screen
}

/// Loaded settings and how they were obtained.
#[derive(Debug)]
pub(crate) struct Loaded {
    pub(crate) settings: Settings,
    pub(crate) message: Option<String>,
}

/// Loads the Rust configuration or imports the Python one (read-only).
pub(crate) fn load_settings(paths: &ConfigPaths, import: Option<&std::path::Path>) -> Loaded {
    if let Some(path) = import {
        return match config::read(path) {
            Ok(settings) => Loaded {
                settings: imported_settings(settings),
                message: Some(format!("Imported {} (source file preserved)", path.display())),
            },
            Err(error) => Loaded {
                settings: config::load(paths).0,
                message: Some(format!("Import failed: {error}")),
            },
        };
    }
    let (settings, origin, error) = config::load(paths);
    let message = match (&origin, error) {
        (_, Some(error)) => Some(format!(
            "Configuration could not be loaded, defaults in use: {error}"
        )),
        (LoadOrigin::ImportedFromPython, None) => Some(format!(
            "Imported {} (left unchanged); saving to {}",
            paths.python.display(),
            paths.config.display()
        )),
        _ => None,
    };
    let settings = if origin == LoadOrigin::ImportedFromPython {
        imported_settings(settings)
    } else {
        settings
    };
    Loaded { settings, message }
}

fn imported_settings(settings: Settings) -> Settings {
    #[cfg(windows)]
    {
        use screenglow_core::model::Transport;
        let mut settings = settings;
        for light in &mut settings.room.lights {
            if let Some(device) = &mut light.device
                && device.transport == Transport::Ble
            {
                device.transport = Transport::Other("imported-ble".into());
            }
        }
        // Keep the wildcard rule; foreign endpoint IDs are kept for round trips and cannot
        // match a Windows endpoint unless the player explicitly configures a Windows ID.
        settings
    }
    #[cfg(not(windows))]
    settings
}

/// Fills in what the reference fills at startup: default displays and lights on an empty
/// plan, missing aspect ratios, and the active output.
pub(crate) fn seed(settings: &mut Settings, outputs: &[Output]) {
    if settings.room.screens.is_empty() && settings.active.is_empty() {
        for (index, output) in outputs.iter().enumerate() {
            let screen = default_screen(settings, outputs, &output.name, index);
            settings.room.screens.push(screen);
        }
        if settings.room.lights.is_empty() {
            let (width, height) = (settings.room.width, settings.room.height);
            let z = settings.room.screens.first().map_or(0.0, |screen| screen.z);
            for (name, x, y) in [
                ("Virtual 1", width * 0.20, height * 0.56),
                ("Virtual 2", width * 0.76, height * 0.71),
            ] {
                let mut light = Light::new(new_id(), name, x, y);
                light.z = z;
                settings.room.lights.push(light);
            }
        }
    }
    for screen in &mut settings.room.screens {
        if screen.aspect == 0.0 {
            screen.aspect = outputs
                .iter()
                .find(|output| Some(output.name.as_str()) == screen.physical_output())
                .map_or(16.0 / 9.0, Output::aspect);
        }
    }
    if settings.active.is_empty()
        && let Some(first) = outputs.first()
    {
        settings.active.clone_from(&first.name);
    }
}

/// Opens the display backend and lists outputs; failures leave Static and Events usable.
pub(crate) fn open_display() -> (Option<Box<dyn DisplayBackend>>, Vec<Output>, Option<String>) {
    match NativeDisplay::open() {
        Ok(mut display) => match display.outputs() {
            Ok(outputs) => (Some(Box::new(display)), outputs, None),
            Err(error) => (Some(Box::new(display)), Vec::new(), Some(error.to_string())),
        },
        Err(error) => (None, Vec::new(), Some(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(name: &str) -> Output {
        Output {
            name: name.into(),
            label: None,
            x: 0,
            y: 0,
            width: 2560,
            height: 1080,
            mode: String::new(),
            hz: String::new(),
        }
    }

    #[cfg(windows)]
    #[test]
    fn imports_ble_as_inactive_without_losing_layout() {
        use screenglow_core::model::{DeviceId, Transport};
        let mut settings = Settings::default();
        let mut light = Light::new("lamp", "Imported lamp", 1.0, 3.0);
        light.device = Some(DeviceId::new(Transport::Ble, "02:00:00:00:00:01"));
        light.zone_count = 18;
        settings.room.lights.push(light);
        let imported = imported_settings(settings);
        let light = &imported.room.lights[0];
        let device = light.device.as_ref().expect("address preserved");
        assert_eq!(device.value, "02:00:00:00:00:01");
        assert!(!device.is_driven());
        assert_eq!(light.zone_count, 18);
    }

    #[test]
    fn first_run_seeds_displays_lights_and_active_output() {
        let mut settings = Settings::default();
        seed(&mut settings, &[output("DP-1"), output("HDMI-1")]);
        assert_eq!(settings.room.screens.len(), 2);
        assert_eq!(settings.room.screens[1].rotation, 90.0);
        assert!((settings.room.screens[0].aspect - 2560.0 / 1080.0).abs() < 1e-12);
        assert_eq!(settings.room.lights.len(), 2);
        assert_eq!(settings.active, "DP-1");
        assert_ne!(settings.room.lights[0].id, settings.room.lights[1].id);
        assert_eq!(new_id().len(), 32);
    }

    #[test]
    fn existing_plans_only_get_missing_aspects() {
        let mut settings = Settings::default();
        let mut screen = Screen::new("Gone", 1.0, 1.0, 2.0);
        screen.aspect = 0.0;
        settings.room.screens.push(screen);
        settings.active = "Gone".into();
        seed(&mut settings, &[output("DP-1")]);
        assert_eq!(settings.room.screens.len(), 1);
        assert!((settings.room.screens[0].aspect - 16.0 / 9.0).abs() < 1e-12);
        assert!(settings.room.lights.is_empty());
    }
}
