//! Ready-made lighting scenarios: presets over the shared engine settings.
//!
//! A scenario only changes engine parameters (base source, rates, smoothing, audio and
//! effect controls). It never touches room geometry, fixtures or device identities, so the
//! same room works with every scenario: configure the room, not the scenarios.

use crate::model::{BaseSource, Settings};

/// A named preset of engine settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scenario {
    /// Smooth, faithful screen light for films.
    Cinema,
    /// Fast, saturated screen light with subtle audio punch.
    Gaming,
    /// Static color driven by playback audio onsets.
    Music,
    /// Calm warm static light without effects.
    Focus,
    /// Dark room that only shows Glow Events.
    Notifications,
    /// Slow, soft screen-derived ambience.
    Ambient,
}

/// The preset values of one scenario.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Preset {
    source: BaseSource,
    static_hex: Option<&'static str>,
    brightness: f64,
    saturation: f64,
    smoothing: f64,
    spread: f64,
    capture_rate: u32,
    composition_rate: u32,
    audio_effects: bool,
    audio_strength: f64,
    audio_sensitivity: f64,
    decorative: bool,
}

impl Scenario {
    /// Every scenario in display order.
    pub const ALL: [Scenario; 6] = [
        Scenario::Cinema,
        Scenario::Gaming,
        Scenario::Music,
        Scenario::Focus,
        Scenario::Notifications,
        Scenario::Ambient,
    ];

    /// The display name.
    pub fn name(self) -> &'static str {
        match self {
            Scenario::Cinema => "Cinema",
            Scenario::Gaming => "Gaming",
            Scenario::Music => "Music",
            Scenario::Focus => "Focus",
            Scenario::Notifications => "Notifications",
            Scenario::Ambient => "Ambient",
        }
    }

    /// A one-line description for the user interface.
    pub fn description(self) -> &'static str {
        match self {
            Scenario::Cinema => "Smooth, faithful light from the active display",
            Scenario::Gaming => "Fast, saturated screen light with audio punch",
            Scenario::Music => "Static color pulsing with playback audio",
            Scenario::Focus => "Calm warm light, no effects",
            Scenario::Notifications => "Dark room that lights up only for events",
            Scenario::Ambient => "Slow, soft ambience from the display",
        }
    }

    fn preset(self) -> Preset {
        let screen = Preset {
            source: BaseSource::Screen,
            static_hex: None,
            brightness: 1.0,
            saturation: 1.2,
            smoothing: 0.24,
            spread: 1.5,
            capture_rate: 30,
            composition_rate: 30,
            audio_effects: false,
            audio_strength: 0.65,
            audio_sensitivity: 0.55,
            decorative: false,
        };
        match self {
            Scenario::Cinema => Preset {
                brightness: 0.85,
                saturation: 1.1,
                smoothing: 0.35,
                ..screen
            },
            Scenario::Gaming => Preset {
                saturation: 1.35,
                smoothing: 0.08,
                capture_rate: 60,
                composition_rate: 60,
                audio_effects: true,
                audio_strength: 0.45,
                ..screen
            },
            Scenario::Music => Preset {
                source: BaseSource::Static,
                static_hex: Some("#6A3CFF"),
                brightness: 0.8,
                smoothing: 0.12,
                audio_effects: true,
                audio_strength: 0.85,
                audio_sensitivity: 0.65,
                decorative: true,
                ..screen
            },
            Scenario::Focus => Preset {
                source: BaseSource::Static,
                static_hex: Some("#FFB070"),
                brightness: 0.6,
                saturation: 1.0,
                smoothing: 0.5,
                ..screen
            },
            Scenario::Notifications => Preset {
                source: BaseSource::Events,
                ..screen
            },
            Scenario::Ambient => Preset {
                brightness: 0.7,
                saturation: 1.0,
                smoothing: 0.8,
                spread: 2.0,
                capture_rate: 15,
                composition_rate: 20,
                decorative: true,
                ..screen
            },
        }
    }

    /// Applies the preset to `settings`, leaving the room untouched.
    pub fn apply(self, settings: &mut Settings) {
        let preset = self.preset();
        settings.set_base_source(preset.source);
        if let Some(hex) = preset.static_hex {
            hex.clone_into(&mut settings.static_hex);
        }
        settings.brightness = preset.brightness;
        settings.saturation = preset.saturation;
        settings.smoothing = preset.smoothing;
        settings.spread = preset.spread;
        settings.capture_rate = preset.capture_rate;
        settings.composition_rate = preset.composition_rate;
        settings.audio_effects = preset.audio_effects;
        settings.audio_strength = preset.audio_strength;
        settings.audio_sensitivity = preset.audio_sensitivity;
        settings.decorative = preset.decorative;
        if self == Scenario::Notifications {
            settings.lamp_confirmations = true;
        }
    }

    /// The scenario whose preset `settings` currently matches, if any.
    pub fn detect(settings: &Settings) -> Option<Scenario> {
        Scenario::ALL.into_iter().find(|scenario| {
            let mut candidate = settings.clone();
            scenario.apply(&mut candidate);
            candidate == *settings
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Light;

    #[test]
    fn scenarios_change_engine_settings_but_not_the_room() {
        let mut settings = Settings::default();
        settings.room.lights.push(Light::new("lamp", "Lamp", 1.0, 1.0));
        let room = settings.room.clone();
        for scenario in Scenario::ALL {
            scenario.apply(&mut settings);
            assert_eq!(settings.room, room);
            assert_eq!(Scenario::detect(&settings), Some(scenario));
        }
        settings.brightness = 0.123;
        assert_eq!(Scenario::detect(&settings), None);
    }
}
