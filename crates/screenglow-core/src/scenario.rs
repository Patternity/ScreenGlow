//! Ready-made lighting scenarios: presets over the shared engine settings.
//!
//! A scenario only changes engine parameters (base source, rates, smoothing, audio and
//! effect controls). It never touches room geometry, fixtures or device identities, so the
//! same room works with every scenario: configure the room, not the scenarios.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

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

/// Persisted lighting fields owned by a preset. Source bindings and room settings are global.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ScenarioSettings {
    source: BaseSource,
    static_hex: String,
    brightness: f64,
    saturation: f64,
    color_vibrance: f64,
    shadow_depth: f64,
    smoothing: f64,
    spread: f64,
    capture_rate: u32,
    composition_rate: u32,
    audio_effects: bool,
    audio_strength: f64,
    audio_sensitivity: f64,
    decorative: bool,
    lamp_confirmations: bool,
}

impl ScenarioSettings {
    fn capture(settings: &Settings) -> Self {
        Self {
            source: settings.source_kind(),
            static_hex: settings.static_hex.clone(),
            brightness: settings.brightness,
            saturation: settings.saturation,
            color_vibrance: settings.color_vibrance,
            shadow_depth: settings.shadow_depth,
            smoothing: settings.smoothing,
            spread: settings.spread,
            capture_rate: settings.capture_rate,
            composition_rate: settings.composition_rate,
            audio_effects: settings.audio_effects,
            audio_strength: settings.audio_strength,
            audio_sensitivity: settings.audio_sensitivity,
            decorative: settings.decorative,
            lamp_confirmations: settings.lamp_confirmations,
        }
    }

    pub(crate) fn apply(&self, settings: &mut Settings) {
        settings.set_base_source(self.source);
        settings.static_hex.clone_from(&self.static_hex);
        settings.brightness = self.brightness;
        settings.saturation = self.saturation;
        settings.color_vibrance = self.color_vibrance;
        settings.shadow_depth = self.shadow_depth;
        settings.smoothing = self.smoothing;
        settings.spread = self.spread;
        settings.capture_rate = self.capture_rate;
        settings.composition_rate = self.composition_rate;
        settings.audio_effects = self.audio_effects;
        settings.audio_strength = self.audio_strength;
        settings.audio_sensitivity = self.audio_sensitivity;
        settings.decorative = self.decorative;
        settings.lamp_confirmations = self.lamp_confirmations;
    }
}

/// Active preset and sparse customized profiles, addressed by permanent identifiers.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScenarioProfiles {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "read_active")]
    active: Option<String>,
    #[serde(
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "read_profiles"
    )]
    customized: BTreeMap<String, ScenarioSettings>,
}

fn read_active<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(input)?.filter(|id| Scenario::from_id(id).is_some()))
}

fn read_profiles<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<String, ScenarioSettings>, D::Error> {
    BTreeMap::<String, serde_json::Value>::deserialize(input)?
        .into_iter()
        .filter_map(|(id, stored)| {
            let scenario = Scenario::from_id(&id)?;
            Some((id, scenario, stored))
        })
        .map(|(id, scenario, stored)| {
            let stored = stored
                .as_object()
                .ok_or_else(|| serde::de::Error::custom("customized preset must be an object"))?;
            let mut defaults = serde_json::to_value(scenario.factory()).map_err(serde::de::Error::custom)?;
            defaults
                .as_object_mut()
                .expect("preset serializes as an object")
                .extend(stored.clone());
            let profile = serde_json::from_value(defaults).map_err(serde::de::Error::custom)?;
            Ok((id, profile))
        })
        .collect()
}

impl ScenarioProfiles {
    /// Whether there is any profile state to serialize.
    pub fn is_empty(&self) -> bool {
        self.active.is_none() && self.customized.is_empty()
    }

    /// The explicitly selected preset.
    pub fn active(&self) -> Option<Scenario> {
        self.active.as_deref().and_then(Scenario::from_id)
    }

    /// Whether the preset differs from its factory values.
    pub fn is_customized(&self, scenario: Scenario) -> bool {
        self.customized.contains_key(scenario.id())
    }

    pub(crate) fn customized(&self) -> impl Iterator<Item = &ScenarioSettings> {
        self.customized.values()
    }
}

impl Settings {
    /// Capture edits in the current preset before saving or switching.
    pub fn remember_scenario_edits(&mut self) {
        if let Some(scenario) = self.scenarios.active() {
            let profile = ScenarioSettings::capture(self);
            if profile == scenario.factory() {
                self.scenarios.customized.remove(scenario.id());
            } else if self.scenarios.customized.get(scenario.id()) != Some(&profile) {
                self.scenarios
                    .customized
                    .insert(scenario.id().to_owned(), profile);
            }
        }
    }

    /// Switch profiles, including any edits made since the last disk save.
    pub fn select_scenario(&mut self, scenario: Scenario) {
        self.remember_scenario_edits();
        self.scenarios.active = Some(scenario.id().to_owned());
        self.restore_scenario();
    }

    /// Restore the selected profile from persisted data.
    pub(crate) fn restore_scenario(&mut self) {
        if let Some(scenario) = self.scenarios.active() {
            let profile = self
                .scenarios
                .customized
                .get(scenario.id())
                .cloned()
                .unwrap_or_else(|| scenario.factory());
            profile.apply(self);
        }
    }

    /// Reset one preset and immediately apply its factory values if selected.
    pub fn reset_scenario(&mut self, scenario: Scenario) {
        self.scenarios.customized.remove(scenario.id());
        if self.scenarios.active() == Some(scenario) {
            scenario.factory().apply(self);
        }
    }
}

/// Original factory values of one scenario.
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

    /// Permanent serialized identifier.
    pub fn id(self) -> &'static str {
        match self {
            Self::Cinema => "cinema",
            Self::Gaming => "gaming",
            Self::Music => "music",
            Self::Focus => "focus",
            Self::Notifications => "notifications",
            Self::Ambient => "ambient",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scenario| scenario.id() == id)
    }

    fn factory(self) -> ScenarioSettings {
        let mut settings = Settings::default();
        self.apply(&mut settings);
        ScenarioSettings::capture(&settings)
    }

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
    fn profiles_switch_and_reset_without_changing_global_settings() {
        let mut settings = Settings::default();
        settings.room.lights.push(Light::new("lamp", "Lamp", 1.0, 1.0));
        settings.mode = crate::model::DisplayMode::FollowCursor;
        settings.controls_expanded = true;
        let global = settings.clone();

        settings.select_scenario(Scenario::Cinema);
        assert_eq!(ScenarioSettings::capture(&settings), Scenario::Cinema.factory());
        settings.brightness = 0.41;
        settings.color_vibrance = 0.63;
        settings.shadow_depth = 0.19;
        settings.select_scenario(Scenario::Gaming);
        settings.brightness = 0.22;
        settings.select_scenario(Scenario::Cinema);
        assert_eq!(
            (
                settings.brightness,
                settings.color_vibrance,
                settings.shadow_depth
            ),
            (0.41, 0.63, 0.19)
        );
        assert!(settings.scenarios.is_customized(Scenario::Gaming));

        settings.reset_scenario(Scenario::Gaming);
        assert_eq!(settings.scenarios.active(), Some(Scenario::Cinema));
        assert_eq!(settings.brightness, 0.41);
        assert!(!settings.scenarios.is_customized(Scenario::Gaming));
        settings.reset_scenario(Scenario::Cinema);
        assert_eq!(ScenarioSettings::capture(&settings), Scenario::Cinema.factory());
        settings.select_scenario(Scenario::Gaming);
        assert_eq!(ScenarioSettings::capture(&settings), Scenario::Gaming.factory());

        assert_eq!(settings.room, global.room);
        assert_eq!(settings.mode, global.mode);
        assert_eq!(settings.game, global.game);
        assert_eq!(settings.startup, global.startup);
        assert_eq!(settings.updates, global.updates);
        assert_eq!(settings.sampling, global.sampling);
        assert_eq!(settings.projection, global.projection);
        assert!(settings.controls_expanded);
    }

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
