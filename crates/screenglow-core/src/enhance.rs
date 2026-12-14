//! SDR color enhancement of screen-derived light: Selective Accents and Shadow Depth.
//!
//! Both controls are normalized 0–1 and exactly neutral at zero.
//!
//! **Color Vibrance (Selective Accents).** Each sampled region (a third of a band or of the
//! whole frame) keeps its natural chroma- and peak-weighted mean `B`. Samples with clear
//! chroma on a lit pixel vote with strength `q` (see [`crate::sampling::accent_strength`])
//! for an accent centroid `A`. The region moves from `B` toward `A` by
//! `a = vibrance × 0.72 × ramp(coverage) × coherence²`: sparse accents and disagreeing hues
//! (whose centroid has little chroma compared to its voters) get little or no boost, and
//! there is no hue binning or winner switching, so moving boundaries change color smoothly.
//! Neutral regions have no voters and stay exactly neutral. Ambient palette cells keep the
//! natural colors, so an isolated accent does not tint the whole room. A dark guard caps any
//! peak increase of a region at its natural peak while the region is dark and its accent
//! support is sparse, so enhancement never lifts dark scenes.
//!
//! **Shadow Depth.** A ratio-preserving tone curve on the peak channel `P` of screen-derived
//! light: `T = 255 × ((P − 12) / 243)^1.45` (0 at or below 12), `P_out = P + depth × (T − P)`,
//! every channel scaled by `P_out / P`. Hue and HSV saturation are kept, black stays black and
//! full scale stays full scale.

use crate::color::Rgb;
use crate::sampling::{AccentStats, RegionAccent};

/// Largest share of the way from the natural color to the accent centroid.
pub const VIBRANCE_GAIN: f64 = 0.72;
/// Accent coverage (share of a region's samples, strength-weighted) below which no boost applies.
pub const COVERAGE_FLOOR: f64 = 0.018;
/// Coverage above the floor at which the coverage ramp reaches full strength.
pub const COVERAGE_RANGE: f64 = 0.16;
/// Mean peak channel of a region below which it counts as fully dark for the guard.
pub const DARK_VALUE_FLOOR: f64 = 18.0;
/// Mean peak above the floor at which the guard no longer limits brightening.
pub const DARK_VALUE_RANGE: f64 = 55.0;
/// Accent coverage at which a dark region starts to allow brightening.
pub const SUPPORT_FLOOR: f64 = 0.10;
/// Coverage above the support floor at which a dark region allows full brightening.
pub const SUPPORT_RANGE: f64 = 0.20;
/// Peak channel at or below which Shadow Depth reaches black at full depth.
pub const SHADOW_THRESHOLD: f64 = 12.0;
/// Exponent of the Shadow Depth toe curve.
pub const SHADOW_POWER: f64 = 1.45;

fn ramp(value: f64, floor: f64, range: f64) -> f64 {
    ((value - floor) / range).clamp(0.0, 1.0)
}

fn peak(color: Rgb) -> f64 {
    color[0].max(color[1]).max(color[2])
}

fn chroma(color: Rgb) -> f64 {
    peak(color) - color[0].min(color[1]).min(color[2])
}

/// The enhanced color of one region with natural color `natural`.
///
/// Returns `natural` unchanged when `vibrance` is zero or the region has no accent voters.
pub fn accent_color(natural: Rgb, region: &RegionAccent, vibrance: f64) -> Rgb {
    if vibrance <= 0.0 || region.support <= 0.0 || region.count <= 0.0 || region.chroma <= 0.0 {
        return natural;
    }
    let accent = region.rgb.map(|sum| sum / region.support);
    let count = region.count;
    let coverage = region.support / count;
    let coherence = (chroma(accent) * region.support / region.chroma).clamp(0.0, 1.0);
    let amount = vibrance.min(1.0)
        * VIBRANCE_GAIN
        * ramp(coverage, COVERAGE_FLOOR, COVERAGE_RANGE)
        * coherence
        * coherence;
    if amount <= 0.0 {
        return natural;
    }
    let mut mixed: Rgb =
        std::array::from_fn(|channel| natural[channel] + amount * (accent[channel] - natural[channel]));
    let natural_peak = peak(natural);
    let mixed_peak = peak(mixed);
    if mixed_peak > natural_peak {
        let mean_value = region.value / count;
        let allowance = ramp(mean_value, DARK_VALUE_FLOOR, DARK_VALUE_RANGE).max(ramp(
            coverage,
            SUPPORT_FLOOR,
            SUPPORT_RANGE,
        ));
        let ceiling = natural_peak + (mixed_peak - natural_peak) * allowance;
        if mixed_peak > ceiling {
            let scale = ceiling / mixed_peak;
            mixed = mixed.map(|channel| channel * scale);
        }
    }
    mixed
}

/// Applies Selective Accents to a packed palette (see [`crate::sampling::LightingData::palette`]):
/// the left, center and right cells of every row move toward their accents; ambient cells
/// keep their natural colors. Rows without statistics are left unchanged.
pub fn enhance_palette(colors: &mut [Rgb], accents: &AccentStats, vibrance: f64) {
    if vibrance <= 0.0 {
        return;
    }
    for (row, cells) in colors.chunks_exact_mut(4).enumerate() {
        for (section, cell) in cells.iter_mut().take(3).enumerate() {
            if let Some(region) = accents.region(row, section) {
                *cell = accent_color(*cell, region, vibrance);
            }
        }
    }
}

/// The Shadow Depth tone curve on a peak channel value (0–255).
pub fn shadow_peak(value: f64, depth: f64) -> f64 {
    if depth <= 0.0 || value <= 0.0 {
        return value;
    }
    let target = if value <= SHADOW_THRESHOLD {
        0.0
    } else {
        255.0
            * ((value - SHADOW_THRESHOLD) / (255.0 - SHADOW_THRESHOLD))
                .clamp(0.0, 1.0)
                .powf(SHADOW_POWER)
    };
    value + depth.min(1.0) * (target - value)
}

/// Applies Shadow Depth to a screen-derived color, preserving channel ratios.
pub fn shadow_depth(color: Rgb, depth: f64) -> Rgb {
    if depth <= 0.0 {
        return color;
    }
    let value = peak(color);
    if value <= 0.0 {
        return color;
    }
    let scale = shadow_peak(value, depth) / value;
    color.map(|channel| channel * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(samples: &[([f64; 3], u32)]) -> RegionAccent {
        let mut region = RegionAccent::default();
        for (color, count) in samples {
            let value = peak(*color);
            let chroma = chroma(*color);
            let strength = crate::sampling::accent_strength(value, chroma);
            let count_f = f64::from(*count);
            region.support += strength * count_f;
            for (sum, channel) in region.rgb.iter_mut().zip(color) {
                *sum += channel * strength * count_f;
            }
            region.chroma += chroma * strength * count_f;
            region.value += value * count_f;
            region.count += f64::from(*count);
        }
        region
    }

    #[test]
    fn zero_controls_are_exact_identity() {
        let color = [37.25, 199.5, 3.0];
        let stats = region(&[([240.0, 20.0, 20.0], 10), ([200.0; 3], 90)]);
        assert_eq!(accent_color(color, &stats, 0.0), color);
        assert_eq!(shadow_depth(color, 0.0), color);
        let mut palette = vec![color; 8];
        enhance_palette(&mut palette, &AccentStats::default(), 0.0);
        assert!(palette.iter().all(|cell| *cell == color));
    }

    #[test]
    fn neutral_regions_stay_neutral() {
        let natural = [180.0; 3];
        let stats = region(&[([180.0; 3], 50), ([90.0, 95.0, 92.0], 50)]);
        assert_eq!(accent_color(natural, &stats, 1.0), natural);
    }

    #[test]
    fn coherent_accents_gain_saturation_and_opposing_hues_do_not() {
        // A red object covering 15% of a white region.
        let natural = [243.0, 113.0, 114.0];
        let red = region(&[([242.0, 22.0, 24.0], 15), ([245.0; 3], 85)]);
        let boosted = accent_color(natural, &red, 1.0);
        let saturation = |c: Rgb| chroma(c) / peak(c);
        assert!(saturation(boosted) > saturation(natural) + 0.15, "{boosted:?}");
        assert!(peak(boosted) <= peak(natural) + 1e-9, "no brightening on white");
        // Equal red and green voters: the centroid is olive with little chroma.
        let natural_mix = [140.0, 130.0, 40.0];
        let opposing = region(&[
            ([240.0, 20.0, 20.0], 30),
            ([20.0, 240.0, 20.0], 30),
            ([60.0; 3], 40),
        ]);
        let mixed = accent_color(natural_mix, &opposing, 1.0);
        let moved: f64 = (0..3).map(|c| (mixed[c] - natural_mix[c]).abs()).sum();
        assert!(moved < 15.0, "opposing hues barely move the color: {mixed:?}");
    }

    #[test]
    fn dark_sparse_regions_are_not_lifted() {
        // Black room with a small bright orange light (3% of samples).
        let natural = [24.0, 16.0, 10.0];
        let stats = region(&[([250.0, 140.0, 27.0], 3), ([10.0; 3], 97)]);
        let enhanced = accent_color(natural, &stats, 1.0);
        assert!(peak(enhanced) <= peak(natural) + 1e-9, "{enhanced:?}");
        // A large bright accent in a dark room may brighten.
        let big = region(&[([250.0, 140.0, 27.0], 40), ([10.0; 3], 60)]);
        let natural_big = [150.0, 85.0, 20.0];
        let enhanced_big = accent_color(natural_big, &big, 1.0);
        assert!(peak(enhanced_big) >= peak(natural_big) - 1e-9);
    }

    #[test]
    fn shadow_depth_preserves_ratios_black_and_white() {
        assert_eq!(shadow_depth([0.0; 3], 1.0), [0.0; 3]);
        assert_eq!(shadow_depth([255.0, 255.0, 255.0], 1.0), [255.0; 3]);
        assert_eq!(shadow_depth([10.0, 5.0, 0.0], 1.0), [0.0; 3]);
        let color = [120.0, 60.0, 30.0];
        let dark = shadow_depth(color, 1.0);
        assert!(dark[0] < color[0]);
        assert!((dark[1] / dark[0] - 0.5).abs() < 1e-12 && (dark[2] / dark[0] - 0.25).abs() < 1e-12);
        let half = shadow_depth(color, 0.5);
        assert!(half[0] < color[0] && half[0] > dark[0]);
        // Monotonic in the input peak.
        let mut previous = -1.0;
        for value in 0..=255 {
            let out = shadow_peak(f64::from(value), 0.7);
            assert!(out >= previous, "{value}");
            previous = out;
        }
    }
}
