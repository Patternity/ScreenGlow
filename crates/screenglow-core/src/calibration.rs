//! Calibration patterns: deterministic synthetic display images for checking the projection.
//!
//! A pattern renders into the same reduced RGB888 frame a capture backend produces, so the
//! engine samples and projects it exactly like a captured desktop. Nothing here is a
//! simplified model of the lighting: it only replaces the pixels.

use std::f64::consts::TAU;

use crate::color::Rgb8;

/// The six band colors from top to bottom (or left to right).
pub const BAND_COLORS: [Rgb8; 6] = [
    [255, 0, 0],
    [255, 255, 0],
    [0, 255, 0],
    [0, 255, 255],
    [0, 0, 255],
    [255, 0, 255],
];

/// Background of the moving marker; bright enough not to be trimmed as a black border.
const MARKER_BACKGROUND: Rgb8 = [40, 40, 48];
/// Seconds for the marker to travel around the image once.
const MARKER_PERIOD: f64 = 8.0;
/// Seconds each uniform primary color is shown.
const PRIMARY_PERIOD: f64 = 2.0;

/// A calibration test image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Pattern {
    /// Six horizontal bands: red, yellow, green, cyan, blue, magenta from the top.
    HorizontalBands,
    /// The same six colors as vertical bands from the left.
    VerticalBands,
    /// Red, green and blue thirds from the left.
    RgbSections,
    /// Red, green, blue and yellow quadrants (top left, top right, bottom left, bottom right).
    Quadrants,
    /// A hue sweep from left to right.
    HorizontalGradient,
    /// A hue sweep from top to bottom.
    VerticalGradient,
    /// A white marker circling the image edge over a dark background.
    MovingMarker,
    /// Uniform red, green, blue and white, two seconds each.
    UniformPrimaries,
}

impl Pattern {
    /// Every pattern in menu order.
    pub const ALL: [Pattern; 8] = [
        Pattern::HorizontalBands,
        Pattern::VerticalBands,
        Pattern::RgbSections,
        Pattern::Quadrants,
        Pattern::HorizontalGradient,
        Pattern::VerticalGradient,
        Pattern::MovingMarker,
        Pattern::UniformPrimaries,
    ];

    /// The user-facing name.
    pub fn name(self) -> &'static str {
        match self {
            Pattern::HorizontalBands => "Horizontal color bands",
            Pattern::VerticalBands => "Vertical color bands",
            Pattern::RgbSections => "RGB screen sections",
            Pattern::Quadrants => "Four colored quadrants",
            Pattern::HorizontalGradient => "Smooth horizontal gradient",
            Pattern::VerticalGradient => "Smooth vertical gradient",
            Pattern::MovingMarker => "Moving color marker",
            Pattern::UniformPrimaries => "Uniform primary colors",
        }
    }

    /// Whether the image changes over time.
    pub fn is_animated(self) -> bool {
        matches!(self, Pattern::MovingMarker | Pattern::UniformPrimaries)
    }

    /// The color at normalized image coordinates (`u` right, `v` down, both in [0, 1)) at
    /// `time` seconds since the pattern started.
    pub fn color(self, u: f64, v: f64, time: f64) -> Rgb8 {
        let band = |t: f64| BAND_COLORS[index(t, BAND_COLORS.len())];
        match self {
            Pattern::HorizontalBands => band(v),
            Pattern::VerticalBands => band(u),
            Pattern::RgbSections => [[255, 0, 0], [0, 255, 0], [0, 0, 255]][index(u, 3)],
            Pattern::Quadrants => match (u < 0.5, v < 0.5) {
                (true, true) => [255, 0, 0],
                (false, true) => [0, 255, 0],
                (true, false) => [0, 0, 255],
                (false, false) => [255, 255, 0],
            },
            Pattern::HorizontalGradient => hue(u * 300.0 / 360.0),
            Pattern::VerticalGradient => hue(v * 300.0 / 360.0),
            Pattern::MovingMarker => marker_color(u, v, marker_position(time)),
            Pattern::UniformPrimaries => {
                let colors = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
                let step = (time.max(0.0) / PRIMARY_PERIOD).floor();
                colors[index(step / 4.0 - (step / 4.0).floor(), 4)]
            }
        }
    }

    /// Renders the pattern into a tightly packed `width × height` RGB888 frame.
    ///
    /// # Panics
    ///
    /// Panics if `frame` is shorter than `width * height * 3` bytes.
    pub fn render(self, time: f64, width: usize, height: usize, frame: &mut [u8]) {
        assert!(
            frame.len() >= width * height * 3,
            "frame has {} bytes, expected {}",
            frame.len(),
            width * height * 3
        );
        if self == Pattern::UniformPrimaries {
            let color = self.color(0.0, 0.0, time);
            for pixel in frame[..width * height * 3].chunks_exact_mut(3) {
                pixel.copy_from_slice(&color);
            }
            return;
        }
        let marker = (self == Pattern::MovingMarker).then(|| marker_position(time));
        for row in 0..height {
            let v = (row as f64 + 0.5) / height as f64;
            for column in 0..width {
                let u = (column as f64 + 0.5) / width as f64;
                let offset = (row * width + column) * 3;
                let color =
                    marker.map_or_else(|| self.color(u, v, time), |center| marker_color(u, v, center));
                frame[offset..offset + 3].copy_from_slice(&color);
            }
        }
    }
}

/// Which of `count` equal parts of [0, 1) contains `t`.
fn index(t: f64, count: usize) -> usize {
    crate::numeric::index_from_f64((t.clamp(0.0, 1.0) * count as f64).floor()).min(count - 1)
}

/// A fully saturated color with the given hue (0–1).
fn hue(hue: f64) -> Rgb8 {
    let channel = |offset: f64| {
        let angle = (hue + offset) * TAU;
        let value = 0.5 + 0.5 * angle.cos();
        crate::numeric::channel_u8(255.0 * value)
    };
    [channel(0.0), channel(-1.0 / 3.0), channel(1.0 / 3.0)]
}

fn marker_color(u: f64, v: f64, (mu, mv): (f64, f64)) -> Rgb8 {
    if (u - mu).abs() < 0.09 && (v - mv).abs() < 0.16 {
        [255, 255, 255]
    } else {
        MARKER_BACKGROUND
    }
}

/// The marker center walking clockwise along an inset rectangle.
fn marker_position(time: f64) -> (f64, f64) {
    let phase = (time.max(0.0) / MARKER_PERIOD).fract() * 4.0;
    let along = phase.fract();
    let (low, high) = (0.12, 0.88);
    let travel = |t: f64| low + (high - low) * t;
    match crate::numeric::index_from_f64(phase.floor()) {
        0 => (travel(along), low),
        1 => (high, travel(along)),
        2 => (travel(1.0 - along), high),
        _ => (low, travel(1.0 - along)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_follow_the_documented_order() {
        assert_eq!(Pattern::HorizontalBands.color(0.5, 0.01, 0.0), [255, 0, 0]);
        assert_eq!(Pattern::HorizontalBands.color(0.5, 0.99, 0.0), [255, 0, 255]);
        assert_eq!(Pattern::VerticalBands.color(0.01, 0.5, 0.0), [255, 0, 0]);
        assert_eq!(Pattern::Quadrants.color(0.9, 0.9, 0.0), [255, 255, 0]);
        assert_eq!(Pattern::UniformPrimaries.color(0.5, 0.5, 2.5), [0, 255, 0]);
        assert_eq!(Pattern::UniformPrimaries.color(0.5, 0.5, 8.5), [255, 0, 0]);
    }

    #[test]
    fn marker_moves_and_stays_inside() {
        let start = marker_position(0.0);
        let later = marker_position(1.0);
        assert_ne!(start, later);
        for step in 0..80 {
            let (u, v) = marker_position(f64::from(step) * 0.1);
            assert!((0.1..=0.9).contains(&u) && (0.1..=0.9).contains(&v), "{u} {v}");
        }
    }
}
