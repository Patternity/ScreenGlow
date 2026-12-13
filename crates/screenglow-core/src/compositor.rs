//! Lighting composition: one independent final frame per consumer from shared results.
//!
//! The per-frame layer order is: base (spatial, native or static) → smoothing → audio gain →
//! decorative tint → game events → notification pulse → manual override. Game events sit
//! below local notifications and the manual override, so a game never outranks the user. Smoothing state stores the
//! unmodulated base, so an ended effect reveals the newest smoothed base rather than a
//! snapshot taken when the effect began.

use std::collections::HashMap;
use std::f64::consts::TAU;

use crate::audio::boost;
use crate::color::{Rgb, from_rgb8, mix, scale};
use crate::events::Pulse;
use crate::frames::{FrameSet, LightFrame};
use crate::game::GameOverlay;
use crate::masks::{MaskSpec, pixel_indices};
use crate::model::{DeviceId, LightIndex, Settings};
use crate::routing::Target;
use crate::spatial::SpatialPlan;

/// Channel difference below which smoothing snaps to the target.
const SNAP_THRESHOLD: f64 = 0.25;
/// Color of the decorative layer before brightness.
const DECORATIVE: Rgb = [30.0, 90.0, 170.0];

/// Per-frame inputs of [`Compositor::render`].
#[derive(Debug, Clone, Copy)]
pub struct ComposeInput<'a> {
    /// The plan that produced the base frames (masks and Spatial Audio gains).
    pub plan: &'a SpatialPlan,
    /// Current settings.
    pub settings: &'a Settings,
    /// Index of `settings.room.lights`.
    pub lights: &'a LightIndex,
    /// Active pulses of physical devices.
    pub pulses: &'a HashMap<DeviceId, Pulse>,
    /// Engine time in seconds.
    pub now: f64,
    /// Seconds since the previous composition.
    pub elapsed: f64,
    /// Audio modulation depth; zero disables the audio layer.
    pub audio: f64,
    /// Audio route target.
    pub route: &'a Target,
    /// Audio route mask.
    pub audio_mask: &'a MaskSpec,
    /// Manual override color and target, when set.
    pub manual: Option<(Rgb, &'a Target)>,
    /// Game (SGLP) events overlaid on the base, when any are active.
    pub game: Option<&'a GameOverlay>,
    /// Minimum smoothing time constant in seconds while the base source changes; 0 for none.
    pub transition: f64,
}

/// Composes final frames and keeps the smoothing state.
#[derive(Debug, Default, Clone)]
pub struct Compositor {
    base: FrameSet,
    next_base: FrameSet,
    settling: bool,
}

impl Compositor {
    /// A compositor without history.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the last render was still converging toward its target.
    pub fn settling(&self) -> bool {
        self.settling
    }

    /// The unmodulated smoothed base of the last render.
    pub fn base(&self) -> &FrameSet {
        &self.base
    }

    /// Forgets the smoothing history.
    pub fn reset(&mut self) {
        self.base.clear();
        self.settling = false;
    }

    /// Composes `frames` into `out`.
    pub fn render(&mut self, frames: &FrameSet, input: &ComposeInput<'_>, out: &mut FrameSet) {
        let settings = input.settings;
        self.settling = false;
        let smoothing = settings.smoothing.max(input.transition);
        let alpha = if smoothing == 0.0 {
            1.0
        } else {
            1.0 - (-input.elapsed / smoothing).exp()
        };
        self.next_base.clear();
        out.clear();
        for (position, frame) in frames.iter().enumerate() {
            let previous = previous_frame(&self.base, position, frame);
            let state = self.next_base.push(&frame.id, frame.kind);
            match previous {
                Some(previous) if previous.colors.len() == frame.colors.len() && alpha < 1.0 => {
                    let error = previous
                        .colors
                        .iter()
                        .zip(&frame.colors)
                        .flat_map(|(old, new)| (0..3).map(move |c| (old[c] - new[c]).abs()))
                        .fold(0.0_f64, f64::max);
                    if error > SNAP_THRESHOLD {
                        state.extend(
                            previous
                                .colors
                                .iter()
                                .zip(&frame.colors)
                                .map(|(old, new)| mix(*old, *new, alpha)),
                        );
                        self.settling = true;
                    } else {
                        state.extend_from_slice(&frame.colors);
                    }
                }
                _ => state.extend_from_slice(&frame.colors),
            }
            let colors = out.push(&frame.id, frame.kind);
            colors.extend_from_slice(state);
            let Some(light) = input.lights.get(&settings.room, &frame.id) else {
                continue;
            };
            let masks = input.plan.masks(frame.kind);
            let length = colors.len();

            if input.audio != 0.0 && light.is_physical() && input.route.matches(light) {
                let weights = input.plan.audio_weights(frame.kind);
                pixel_indices(masks, input.audio_mask, length).for_each(|index| {
                    let weight = weights.get(index).copied().unwrap_or(1.0);
                    if let Some(color) = colors.get_mut(index) {
                        *color = boost(*color, 1.0 + input.audio * weight);
                    }
                });
            }

            if settings.decorative {
                let strength = 0.14 * (0.5 + 0.5 * (input.now * TAU / 4.0).sin());
                let decorative = scale(DECORATIVE, settings.brightness);
                for color in colors.iter_mut() {
                    *color = mix(*color, decorative, strength);
                }
            }

            if let Some(game) = input.game {
                game.apply(frame.kind, colors, settings, input.now);
            }

            let pulse = light.device.as_ref().and_then(|device| input.pulses.get(device));
            if let Some(pulse) = pulse {
                let weight = pulse.weight(input.now);
                if weight != 0.0 {
                    let tint = scale(from_rgb8(pulse.color), settings.brightness);
                    pixel_indices(masks, &pulse.mask, length).for_each(|index| {
                        if let Some(color) = colors.get_mut(index) {
                            *color = mix(*color, tint, weight);
                        }
                    });
                }
            }

            // Apply the master ceiling after modulation for either base source.
            // Explicit manual colors retain their separate behavior.
            {
                let ceiling = 255.0 * settings.brightness;
                for color in colors.iter_mut() {
                    let peak = color.iter().copied().fold(0.0, f64::max);
                    if peak > ceiling {
                        *color = scale(*color, ceiling / peak);
                    }
                }
            }

            if let Some((color, target)) = input.manual
                && target.matches(light)
            {
                colors.fill(color);
            }
        }
        std::mem::swap(&mut self.base, &mut self.next_base);
    }
}

/// The previous smoothed frame of the same light, checking the same position first.
fn previous_frame<'a>(base: &'a FrameSet, position: usize, frame: &LightFrame) -> Option<&'a LightFrame> {
    base.as_slice()
        .get(position)
        .filter(|previous| previous.id == frame.id)
        .or_else(|| base.get(&frame.id))
}
