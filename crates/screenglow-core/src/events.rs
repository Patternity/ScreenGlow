//! Glow events: light as an information channel, independent of video frames.
//!
//! An event resolves to at most one active [`Pulse`] per recipient. Pulses of equal or
//! lower priority coalesce while a pulse and its cooldown are active; a higher priority
//! replaces it. Disconnected devices drop their pulses instead of queueing them.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::color::{Rgb8, parse_hex};
use crate::masks::MaskSpec;
use crate::model::{DeviceId, EventBlend, EventRule, LightId};

/// Seconds after a pulse ends during which equal or lower priorities are suppressed.
pub const COOLDOWN: f64 = 0.20;
/// Seconds an emitted event remains eligible for delivery.
pub const EXPIRY: f64 = 2.0;
/// Default pulse duration in seconds.
pub const DEFAULT_DURATION: f64 = 0.62;
/// Default pulse intensity.
pub const DEFAULT_INTENSITY: f64 = 0.38;
/// Duration of a newly created event rule in seconds.
pub const NEW_EVENT_DURATION: f64 = 2.0;
/// Intensity of a newly created event rule.
pub const NEW_EVENT_INTENSITY: f64 = 1.0;
/// Mask of a newly created event rule: the two physically highest points.
pub const NEW_EVENT_MASK: &str = "Top";
/// Longest fade-in of a Replace pulse in seconds (at most 20% of the pulse).
const REPLACE_FADE_IN: f64 = 0.25;
/// Longest fade-out of a Replace pulse in seconds (at most 30% of the pulse).
const REPLACE_FADE_OUT: f64 = 0.5;

/// Who receives a pulse: a physical device or a virtual emitter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Recipient {
    /// A connected physical device.
    Device(DeviceId),
    /// A virtual emitter in the active plan.
    Emitter(LightId),
}

/// A timed tint applied to a masked set of points.
#[derive(Debug, Clone, PartialEq)]
pub struct Pulse {
    /// Start time in seconds on the engine clock.
    pub started: f64,
    /// Duration in seconds.
    pub duration: f64,
    /// Tint color before brightness.
    pub color: Rgb8,
    /// Peak blend weight from 0 to 1.
    pub intensity: f64,
    /// Priority for coalescing.
    pub priority: i64,
    /// Points the tint touches.
    pub mask: MaskSpec,
    /// Envelope shape.
    pub blend: EventBlend,
}

impl Pulse {
    /// Blend weight at `now`, scaled by the intensity.
    ///
    /// `Soft` is a smoothstep ramp up over 24% and down over 76% of the pulse, so it peaks
    /// only briefly. `Replace` fades in over at most 0.25 s, holds, and fades out over at
    /// most 0.5 s, so at full intensity the event color replaces the base for most of the
    /// pulse. Neither shape strobes.
    pub fn weight(&self, now: f64) -> f64 {
        let ramp = match self.blend {
            EventBlend::Soft => {
                let progress = (now - self.started) / self.duration;
                1.0_f64.min(progress / 0.24).min((1.0 - progress) / 0.76).max(0.0)
            }
            EventBlend::Replace => {
                let elapsed = now - self.started;
                let fade_in = (0.2 * self.duration).min(REPLACE_FADE_IN);
                let fade_out = (0.3 * self.duration).min(REPLACE_FADE_OUT);
                1.0_f64
                    .min(elapsed / fade_in)
                    .min((self.duration - elapsed) / fade_out)
                    .max(0.0)
            }
        };
        self.intensity * ramp * ramp * (3.0 - 2.0 * ramp)
    }

    /// Whether the pulse is still visible at `now`.
    pub fn is_active(&self, now: f64) -> bool {
        now < self.started + self.duration
    }
}

/// Defaults an event falls back to when its rule omits a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDefaults {
    /// Default color as `#RRGGBB`.
    pub color: String,
    /// Default priority.
    pub priority: i64,
    /// Default mask.
    pub mask: String,
}

/// A named notification resolved from its rule.
#[derive(Debug, Clone, PartialEq)]
pub struct GlowEvent {
    /// Event name.
    pub name: String,
    /// Tint color.
    pub color: Rgb8,
    /// Requested duration in seconds.
    pub duration: f64,
    /// Requested intensity.
    pub intensity: f64,
    /// Priority.
    pub priority: i64,
    /// Target expression.
    pub target: String,
    /// Mask expression.
    pub mask: String,
    /// Envelope shape.
    pub blend: EventBlend,
    /// Time after which the event is no longer delivered.
    pub expires: f64,
}

impl GlowEvent {
    /// Merges the rule for `name` with the defaults; `None` if the color is not valid hex.
    pub fn from_rules(
        name: &str,
        defaults: &EventDefaults,
        rules: &BTreeMap<String, EventRule>,
        now: f64,
    ) -> Option<Self> {
        let rule = rules.get(name).cloned().unwrap_or_default();
        let color = parse_hex(rule.color.as_deref().unwrap_or(&defaults.color))?;
        Some(Self {
            name: name.to_owned(),
            color,
            duration: rule.duration.unwrap_or(DEFAULT_DURATION),
            intensity: rule.intensity.unwrap_or(DEFAULT_INTENSITY),
            priority: rule.priority.unwrap_or(defaults.priority),
            target: rule.target.unwrap_or_else(|| "All".to_owned()),
            mask: rule.mask.unwrap_or_else(|| defaults.mask.clone()),
            blend: rule.blend.unwrap_or(EventBlend::Soft),
            expires: now + EXPIRY,
        })
    }

    /// The rule a newly created event starts from: a two-second Replace pulse at full
    /// intensity on the two physically highest points.
    pub fn new_rule(defaults: &EventDefaults) -> EventRule {
        EventRule {
            color: Some(defaults.color.clone()),
            duration: Some(NEW_EVENT_DURATION),
            intensity: Some(NEW_EVENT_INTENSITY),
            priority: Some(defaults.priority),
            target: Some("All".to_owned()),
            mask: Some(NEW_EVENT_MASK.to_owned()),
            blend: Some(EventBlend::Replace),
        }
    }
}

/// What happened to a pulse request for one recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PulseOutcome {
    /// The pulse started (possibly replacing a lower-priority one).
    Started,
    /// An active pulse of the same or higher priority absorbed it.
    Coalesced,
    /// An active pulse of higher priority blocked it.
    HigherPriority,
    /// The previous pulse just ended and its cooldown is still running.
    Cooldown,
}

/// Parameters of a pulse request.
#[derive(Debug, Clone, PartialEq)]
pub struct PulseRequest {
    /// Tint color.
    pub color: Rgb8,
    /// Requested duration in seconds.
    pub duration: f64,
    /// Requested intensity.
    pub intensity: f64,
    /// Priority.
    pub priority: i64,
    /// Mask.
    pub mask: MaskSpec,
    /// Envelope shape.
    pub blend: EventBlend,
}

impl PulseRequest {
    /// A request with the default duration, intensity, priority 0, the Top mask and the
    /// soft envelope.
    pub fn confirmation(color: Rgb8) -> Self {
        Self {
            color,
            duration: DEFAULT_DURATION,
            intensity: DEFAULT_INTENSITY,
            priority: 0,
            mask: MaskSpec::parse("Top"),
            blend: EventBlend::Soft,
        }
    }
}

/// Active pulses and the set of connected devices.
#[derive(Debug, Default, Clone)]
pub struct LampFeedback {
    connected: HashSet<DeviceId>,
    devices: HashMap<DeviceId, Pulse>,
    emitters: HashMap<LightId, Pulse>,
}

impl LampFeedback {
    /// An empty state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the connected set, dropping pulses of devices that left, and returns the
    /// newly connected devices in sorted order.
    pub fn update_connections(&mut self, connected: HashSet<DeviceId>) -> Vec<DeviceId> {
        for gone in self.connected.difference(&connected) {
            self.devices.remove(gone);
        }
        let mut new: Vec<DeviceId> = connected.difference(&self.connected).cloned().collect();
        new.sort();
        self.connected = connected;
        new
    }

    /// Starts a pulse for the recipient, respecting priority and cooldown.
    ///
    /// The duration is clamped to 0.1–5 s and extended to at least two device update
    /// intervals at `rate` Hz so a short effect is actually displayed.
    pub fn trigger(
        &mut self,
        recipient: Recipient,
        request: &PulseRequest,
        now: f64,
        rate: u32,
    ) -> PulseOutcome {
        if let Some(previous) = self.pulse(&recipient)
            && now < previous.started + previous.duration + COOLDOWN
            && request.priority <= previous.priority
        {
            return if !previous.is_active(now) {
                PulseOutcome::Cooldown
            } else if previous.priority > request.priority {
                PulseOutcome::HigherPriority
            } else {
                PulseOutcome::Coalesced
            };
        }
        let duration = request.duration.clamp(0.1, 5.0).max(2.0 / f64::from(rate.max(1)));
        let pulse = Pulse {
            started: now,
            duration,
            color: request.color,
            intensity: request.intensity.clamp(0.0, 1.0),
            priority: request.priority,
            mask: request.mask.clone(),
            blend: request.blend,
        };
        match recipient {
            Recipient::Device(device) => {
                self.devices.insert(device, pulse);
            }
            Recipient::Emitter(light) => {
                self.emitters.insert(light, pulse);
            }
        }
        PulseOutcome::Started
    }

    /// Pulses of physical devices.
    pub fn device_pulses(&self) -> &HashMap<DeviceId, Pulse> {
        &self.devices
    }

    /// Pulses of virtual emitters.
    pub fn emitter_pulses(&self) -> &HashMap<LightId, Pulse> {
        &self.emitters
    }

    /// The pulse of one recipient.
    pub fn pulse(&self, recipient: &Recipient) -> Option<&Pulse> {
        match recipient {
            Recipient::Device(device) => self.devices.get(device),
            Recipient::Emitter(light) => self.emitters.get(light),
        }
    }

    /// Removes the pulse of one device.
    pub fn cancel_device(&mut self, device: &DeviceId) {
        self.devices.remove(device);
    }

    /// Removes every pulse but keeps the connected set.
    pub fn clear_pulses(&mut self) {
        self.devices.clear();
        self.emitters.clear();
    }

    /// Drops pulses whose cooldown has ended; returns whether any pulse is still visible.
    pub fn expire(&mut self, now: f64) -> bool {
        let live = |pulse: &Pulse| now < pulse.started + pulse.duration + COOLDOWN;
        self.devices.retain(|_, pulse| live(pulse));
        self.emitters.retain(|_, pulse| live(pulse));
        self.devices
            .values()
            .chain(self.emitters.values())
            .any(|pulse| pulse.is_active(now))
    }

    /// Whether an emitter pulse is visible at `now`.
    pub fn emitter_pulse_active(&self, now: f64) -> bool {
        self.emitters.values().any(|pulse| pulse.is_active(now))
    }

    /// Forgets connections and pulses (Stop).
    pub fn reset(&mut self) {
        self.connected.clear();
        self.clear_pulses();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Transport;

    fn device(name: &str) -> DeviceId {
        DeviceId::new(Transport::Ble, name)
    }

    /// Port of `LampConfirmationTests.test_pulse_starts_and_ends_at_zero`.
    #[test]
    fn test_pulse_starts_and_ends_at_zero() {
        let pulse = Pulse {
            started: 1.0,
            duration: 0.62,
            color: [40, 224, 208],
            intensity: 0.38,
            priority: 0,
            mask: MaskSpec::parse("Top"),
            blend: EventBlend::Soft,
        };
        assert_eq!(pulse.weight(1.0), 0.0);
        assert!((pulse.weight(1.1488) - 0.38).abs() < 1e-7);
        assert_eq!(pulse.weight(2.0), 0.0);
    }

    /// Port of `LampConfirmationTests.test_connection_events_and_cooldown`.
    #[test]
    fn test_connection_events_and_cooldown() {
        let mut feedback = LampFeedback::new();
        let turquoise = PulseRequest::confirmation([40, 224, 208]);
        let amber = PulseRequest::confirmation([255, 164, 40]);
        let both: HashSet<DeviceId> = [device("a"), device("b")].into();
        for new in feedback.update_connections(both.clone()) {
            feedback.trigger(Recipient::Device(new), &turquoise, 1.0, 20);
        }
        let a = Recipient::Device(device("a"));
        let same = feedback.pulse(&a).cloned();
        assert!(feedback.update_connections(both.clone()).is_empty());
        feedback.trigger(a.clone(), &amber, 1.5, 20);
        assert_eq!(feedback.pulse(&a).cloned(), same);
        feedback.trigger(a.clone(), &amber, 2.0, 20);
        assert_eq!(feedback.pulse(&a).map(|p| p.color), Some([255, 164, 40]));
        feedback.update_connections([device("b")].into());
        assert!(feedback.pulse(&a).is_none());
        for new in feedback.update_connections(both) {
            feedback.trigger(Recipient::Device(new), &turquoise, 3.0, 20);
        }
        assert_eq!(feedback.pulse(&a).map(|p| p.color), Some([40, 224, 208]));
    }
}
