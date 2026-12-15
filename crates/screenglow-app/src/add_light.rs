//! Adding lights to the room.
//!
//! A light is added only if the room can still be saved afterwards. Otherwise nothing changes:
//! one unsuitable device must never keep the user's other edits from being stored.

use std::fmt;

use screenglow_core::config;
use screenglow_core::model::{DeviceId, Light, LightId, MAX_LIGHT_POINTS, Screen, Settings};

use crate::alignment;
use crate::bootstrap::new_id;

/// Why a device cannot become a light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddError {
    /// The device has nothing to light up.
    NoPoints,
    /// The device has more points than one light can have.
    TooManyPoints(u16),
    /// The room would not be a valid configuration.
    Invalid(&'static str),
}

impl fmt::Display for AddError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPoints => formatter.write_str("This device reports no controllable points"),
            Self::TooManyPoints(points) => write!(
                formatter,
                "This device has {points} points; one light can have {MAX_LIGHT_POINTS}"
            ),
            Self::Invalid(reason) => write!(formatter, "This light cannot be added: {reason}"),
        }
    }
}

/// Adds a device beside `screen`. `points` is the count its driver already knows; without one
/// the light starts as a single point until the hardware reports its real count.
pub(crate) fn add_device(
    settings: &mut Settings,
    name: String,
    device: DeviceId,
    points: Option<u16>,
    screen: Option<&Screen>,
) -> Result<LightId, AddError> {
    match points {
        Some(0) => return Err(AddError::NoPoints),
        Some(points) if points > MAX_LIGHT_POINTS => return Err(AddError::TooManyPoints(points)),
        _ => {}
    }
    add(settings, name, |light, room| {
        light.device = Some(device);
        alignment::place_new_fixture(light, points.map_or(1, u32::from), screen, room);
    })
}

/// Adds a virtual light source in front of `screen`.
pub(crate) fn add_virtual(
    settings: &mut Settings,
    name: String,
    screen: Option<&Screen>,
) -> Result<LightId, AddError> {
    add(settings, name, |light, room| {
        alignment::place_new_virtual(light, screen, room);
    })
}

fn add(
    settings: &mut Settings,
    name: String,
    place: impl FnOnce(&mut Light, &screenglow_core::model::Room),
) -> Result<LightId, AddError> {
    let room = &settings.room;
    let mut light = Light::new(new_id(), name, room.width / 2.0, room.height / 2.0);
    place(&mut light, room);
    let id = light.id.clone();
    settings.room.lights.push(light);
    if let Err(reason) = config::check(settings) {
        settings.room.lights.pop();
        return Err(AddError::Invalid(reason));
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use screenglow_core::model::{DriverId, Transport};

    fn controller(name: &str) -> DeviceId {
        DeviceId::for_driver(DriverId::new("wall-panel"), Transport::Other("udp".into()), name)
    }

    /// Saves the way the application does and reads the file back.
    fn save_and_reload(settings: &Settings, name: &str) -> Settings {
        let root = std::env::temp_dir().join(format!("screenglow-add-{name}-{}", std::process::id()));
        let _removed = std::fs::remove_dir_all(&root);
        let path = root.join("config.json");
        config::save(settings, &path).expect("the room can be saved");
        let reloaded = config::read(&path).expect("and read back");
        std::fs::remove_dir_all(&root).expect("cleanup");
        reloaded
    }

    #[test]
    fn every_accepted_point_count_can_be_saved() {
        for (points, layout) in [(None, 1), (Some(1), 1), (Some(18), 18), (Some(256), 256)] {
            let mut settings = Settings::default();
            let screen = Screen::new("DP-1", 3.0, 1.0, 1.6);
            settings.room.screens.push(screen.clone());
            let id = add_device(
                &mut settings,
                "Panel".into(),
                controller("a"),
                points,
                Some(&screen),
            )
            .expect("added");
            let reloaded = save_and_reload(&settings, &format!("{layout}-{}", points.is_some()));
            let light = reloaded
                .room
                .lights
                .iter()
                .find(|light| light.id == id)
                .expect("stored");
            assert_eq!(light.zone_count, layout, "{points:?}");
            assert_eq!(light.device, Some(controller("a")));
        }
    }

    #[test]
    fn an_unsuitable_device_changes_nothing_and_blocks_no_other_edit() {
        let mut settings = Settings::default();
        add_device(&mut settings, "Kept".into(), controller("kept"), Some(12), None).expect("added");
        let before = settings.clone();
        for (points, expected) in [
            (0, AddError::NoPoints),
            (257, AddError::TooManyPoints(257)),
            (300, AddError::TooManyPoints(300)),
            (u16::MAX, AddError::TooManyPoints(u16::MAX)),
        ] {
            let result = add_device(&mut settings, "Big".into(), controller("big"), Some(points), None);
            assert_eq!(result, Err(expected));
            assert_eq!(settings, before, "{points} points");
        }
        // The same identity twice would also be refused by the writer.
        let twice = add_device(&mut settings, "Twice".into(), controller("kept"), Some(12), None);
        assert!(matches!(twice, Err(AddError::Invalid(_))), "{twice:?}");
        assert_eq!(settings, before);
        settings.room.width = 7.5;
        assert_eq!(save_and_reload(&settings, "rejected").room.width, 7.5);
        assert_eq!(
            AddError::TooManyPoints(300).to_string(),
            "This device has 300 points; one light can have 256"
        );
    }
}
