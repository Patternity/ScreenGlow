//! Screen color analysis: a sparse sampler that turns a small RGB frame into a palette.
//!
//! The capture backend reduces the desktop to a small frame (128×72 on X11). The sampler
//! reads every second pixel of every second row, trims contiguous near-black borders, then
//! accumulates saturation-weighted colors into left/center/right thirds for the whole frame
//! and for up to nine horizontal bands.
//!
//! [`Sampler::sample_with_accents`] produces the same natural colors and, in the same pass
//! over the same samples, bounded per-region accent statistics for Selective Accents (see
//! [`crate::enhance`]). [`Sampler::sample`] never does accent work.

use crate::color::{BLACK, Rgb};
use crate::numeric::py_sum;

/// Brightness threshold above which a sampled pixel is not "dark".
const DARK_CHANNEL: u8 = 18;
/// Maximum number of horizontal bands.
pub const MAX_BANDS: usize = 9;

/// Accent statistics of one sampled region (a third of a band or of the whole frame).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RegionAccent {
    /// Sum of the accent strengths `q` of the region's samples.
    pub support: f64,
    /// Sum of `q × RGB`.
    pub rgb: Rgb,
    /// Sum of `q × chroma`.
    pub chroma: f64,
    /// Sum of every sample's peak channel `max(R, G, B)`.
    pub value: f64,
    /// Number of samples in the region (a sum of sample weights for weighted regions).
    pub count: f64,
}

impl RegionAccent {
    fn add(&mut self, other: &RegionAccent) {
        self.add_scaled(other, 1.0);
    }

    /// Adds `other` with every sum scaled by `weight` (a weighted region or kernel).
    pub fn add_scaled(&mut self, other: &RegionAccent, weight: f64) {
        self.support += other.support * weight;
        for (sum, value) in self.rgb.iter_mut().zip(other.rgb) {
            *sum += value * weight;
        }
        self.chroma += other.chroma * weight;
        self.value += other.value * weight;
        self.count += other.count * weight;
    }

    /// The statistics of one pixel.
    pub fn of_pixel(rgb: [u8; 3]) -> Self {
        let high = f64::from(rgb[0].max(rgb[1]).max(rgb[2]));
        let low = f64::from(rgb[0].min(rgb[1]).min(rgb[2]));
        let chroma = high - low;
        let strength = accent_strength(high, chroma);
        Self {
            support: strength,
            rgb: [0, 1, 2].map(|c| f64::from(rgb[c]) * strength),
            chroma: chroma * strength,
            value: high,
            count: 1.0,
        }
    }
}

/// Accent statistics of a frame, in the region layout of [`LightingData`]; fixed size.
#[derive(Debug, Clone, PartialEq)]
pub struct AccentStats {
    /// Whole-frame left, center and right thirds.
    pub whole: [RegionAccent; 3],
    /// Band thirds from the top; only the first `band_count` bands are valid.
    pub bands: [[RegionAccent; 3]; MAX_BANDS],
    /// Number of valid bands, equal to `LightingData::bands.len()`.
    pub band_count: usize,
}

impl Default for AccentStats {
    fn default() -> Self {
        Self {
            whole: [RegionAccent::default(); 3],
            bands: [[RegionAccent::default(); 3]; MAX_BANDS],
            band_count: 0,
        }
    }
}

impl AccentStats {
    /// The statistics of palette row `row` (0 = whole frame, 1… = bands) and `section`
    /// (0 left, 1 center, 2 right).
    pub fn region(&self, row: usize, section: usize) -> Option<&RegionAccent> {
        if row == 0 {
            self.whole.get(section)
        } else if row <= self.band_count {
            self.bands.get(row - 1).and_then(|band| band.get(section))
        } else {
            None
        }
    }
}

/// Accent strength of one sample: chroma above a floor, on a pixel that is not dark.
///
/// `q = clamp((C − 40) / 120) × clamp((V − 32) / 100)` on encoded 0–255 channels, with
/// `V = max(R, G, B)` and `C = V − min(R, G, B)`. Neutral and near-neutral pixels (C ≤ 40)
/// and dark pixels (V ≤ 32) never vote.
pub fn accent_strength(value: f64, chroma: f64) -> f64 {
    ((chroma - 40.0) / 120.0).clamp(0.0, 1.0) * ((value - 32.0) / 100.0).clamp(0.0, 1.0)
}

/// Left, center, right and ambient colors of a region.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorBand {
    /// Mean color of the left third.
    pub left: Rgb,
    /// Mean color of the center third.
    pub center: Rgb,
    /// Mean color of the right third.
    pub right: Rgb,
    /// Arithmetic mean of the three section colors.
    pub ambient: Rgb,
}

impl ColorBand {
    /// A black band.
    pub const BLACK: ColorBand = ColorBand {
        left: BLACK,
        center: BLACK,
        right: BLACK,
        ambient: BLACK,
    };

    pub(crate) fn from_totals(totals: &[[f64; 4]; 3]) -> Self {
        let color = |total: &[f64; 4]| {
            if total[3] == 0.0 {
                BLACK
            } else {
                [total[0] / total[3], total[1] / total[3], total[2] / total[3]]
            }
        };
        let left = color(&totals[0]);
        let center = color(&totals[1]);
        let right = color(&totals[2]);
        let ambient = [0, 1, 2].map(|c| py_sum([left[c], center[c], right[c]]) / 3.0);
        ColorBand {
            left,
            center,
            right,
            ambient,
        }
    }
}

/// The analyzed colors of one captured frame.
#[derive(Debug, Clone, PartialEq)]
pub struct LightingData {
    /// Whole-frame colors.
    pub whole: ColorBand,
    /// Horizontal bands from top to bottom.
    pub bands: Vec<ColorBand>,
}

impl Default for LightingData {
    fn default() -> Self {
        Self {
            whole: ColorBand::BLACK,
            bands: Vec::new(),
        }
    }
}

impl LightingData {
    /// Packs the colors as whole-frame L/C/R/ambient followed by each band's L/C/R/ambient.
    pub fn palette(&self) -> Vec<Rgb> {
        let mut colors = Vec::with_capacity(4 * (1 + self.bands.len()));
        self.palette_into(&mut colors);
        colors
    }

    /// Writes the packed palette into `colors`, reusing its allocation.
    pub fn palette_into(&self, colors: &mut Vec<Rgb>) {
        colors.clear();
        for band in std::iter::once(&self.whole).chain(&self.bands) {
            colors.extend([band.left, band.center, band.right, band.ambient]);
        }
    }
}

/// Which pixels of a captured frame the sampler reads and how it groups them.
///
/// The sampler reads every second pixel of every second row starting at (0, 0). Sample
/// coordinates (`column`, `row`) are capture pixel coordinates divided by two. After
/// trimming dark borders the sampled grid spans columns `left..right` and rows
/// `top..bottom`; rows are split into `bands` horizontal bands and columns into left,
/// center and right sections by [`section`] and [`band`]. This is the exact grouping
/// [`Sampler::sample`] uses, exposed for diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct SampleLayout {
    /// Captured frame width in pixels.
    pub width: usize,
    /// Captured frame height in pixels.
    pub height: usize,
    /// First sampled row kept after trimming (sample units).
    pub top: usize,
    /// One past the last sampled row kept (sample units).
    pub bottom: usize,
    /// First sampled column kept after trimming (sample units).
    pub left: usize,
    /// One past the last sampled column kept (sample units).
    pub right: usize,
    /// Number of horizontal bands; zero when nothing is sampled.
    pub bands: usize,
}

impl SampleLayout {
    /// The grouping of a `width` × `height` frame with nothing trimmed.
    pub fn untrimmed(width: usize, height: usize) -> Self {
        let rows = height.div_ceil(2);
        Self {
            width,
            height,
            top: 0,
            bottom: rows,
            left: 0,
            right: width.div_ceil(2),
            bands: rows.min(MAX_BANDS),
        }
    }

    /// Whether dark borders were trimmed on any side.
    pub fn trimmed(&self) -> bool {
        *self != Self::untrimmed(self.width, self.height)
    }

    /// The palette row (1-based band) and section (0 left, 1 center, 2 right) that capture
    /// pixel (`x`, `y`) contributes to, or `None` when the sampler does not read it.
    pub fn cell(&self, x: usize, y: usize) -> Option<(usize, usize)> {
        if !x.is_multiple_of(2) || !y.is_multiple_of(2) || self.bands == 0 {
            return None;
        }
        let (column, row) = (x / 2, y / 2);
        if !(self.left..self.right).contains(&column) || !(self.top..self.bottom).contains(&row) {
            return None;
        }
        let band = band(row - self.top, self.bands, self.bottom - self.top);
        Some((band + 1, section(column - self.left, self.right - self.left)))
    }
}

/// The section (0 left, 1 center, 2 right) of kept sample column `x` of `columns`.
#[inline]
pub fn section(x: usize, columns: usize) -> usize {
    (x * 3 / columns).min(2)
}

/// The band of kept sample row `y` of `rows` split into `bands` bands.
#[inline]
pub fn band(y: usize, bands: usize, rows: usize) -> usize {
    y * bands / rows
}

/// The sampler's weight of one pixel: brighter and more saturated pixels count more.
pub fn sample_weight(rgb: [u8; 3]) -> f64 {
    let high = f64::from(rgb[0].max(rgb[1]).max(rgb[2]));
    let low = f64::from(rgb[0].min(rgb[1]).min(rgb[2]));
    range_weight(high, low)
}

/// [`sample_weight`] from a pixel's highest and lowest channel.
#[inline]
fn range_weight(high: f64, low: f64) -> f64 {
    0.25 + 0.75 * high / 255.0 + 1.5 * (high - low) / 255.0
}

/// How the traditional sampler treats dark lines touching the image edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Crop {
    /// The reference behavior: every frame is trimmed on its own (see [`Sampler::sample`]).
    Reference,
    /// Nothing is trimmed; the complete image is sampled.
    Off,
    /// Black bars are detected like [`Crop::Reference`] but the kept rectangle changes
    /// steadily: it grows (less cropping) at once, shrinks only after the same detection
    /// over [`CROP_CONFIRMATIONS`] analyzed frames, and is kept while a frame has no lit
    /// sample at all (a fade to black stays black without moving the rectangle).
    Stable,
}

/// Consecutive analyzed frames that must agree before [`Crop::Stable`] crops more.
pub const CROP_CONFIRMATIONS: u32 = 15;

/// Kept sample lines `[top, bottom, left, right]` of a crop.
type Rect = [usize; 4];

/// Reusable scratch state for [`sample_rgb`] so repeated analysis does not reallocate.
#[derive(Debug, Default)]
pub struct Sampler {
    row_bright: Vec<u32>,
    column_bright: Vec<u32>,
    layout: SampleLayout,
    held: Option<Rect>,
    pending: Option<(Rect, u32)>,
}

impl Sampler {
    /// Creates a sampler with empty scratch buffers.
    pub fn new() -> Self {
        Self::default()
    }

    /// The grouping used by the latest analysis.
    pub fn layout(&self) -> SampleLayout {
        self.layout
    }

    /// Analyzes a tightly packed row-major RGB888 frame.
    ///
    /// # Panics
    ///
    /// Panics if `frame` is shorter than `width * height * 3` bytes.
    pub fn sample(&mut self, frame: &[u8], width: usize, height: usize) -> LightingData {
        self.analyze(frame, width, height, None)
    }

    /// Analyzes a frame like [`Sampler::sample`] (identical natural colors) and fills
    /// `accents` from the same cropped samples, band boundaries and thirds.
    ///
    /// # Panics
    ///
    /// Panics if `frame` is shorter than `width * height * 3` bytes.
    pub fn sample_with_accents(
        &mut self,
        frame: &[u8],
        width: usize,
        height: usize,
        accents: &mut AccentStats,
    ) -> LightingData {
        self.analyze(frame, width, height, Some(accents))
    }

    /// Analyzes a frame with an explicit crop policy, gathering accent statistics into
    /// `accents` when given. [`Crop::Reference`] equals [`Sampler::sample`].
    ///
    /// # Panics
    ///
    /// Panics if `frame` is shorter than `width * height * 3` bytes.
    pub fn sample_cropped(
        &mut self,
        frame: &[u8],
        width: usize,
        height: usize,
        crop: Crop,
        accents: Option<&mut AccentStats>,
    ) -> LightingData {
        self.analyze_with(frame, width, height, accents, crop)
    }

    fn analyze(
        &mut self,
        frame: &[u8],
        width: usize,
        height: usize,
        accents: Option<&mut AccentStats>,
    ) -> LightingData {
        self.analyze_with(frame, width, height, accents, Crop::Reference)
    }

    /// The steady crop for a newly detected rectangle (see [`Crop::Stable`]).
    fn stabilize(&mut self, detected: Rect, full: Rect, lit: bool) -> Rect {
        if !lit {
            // Nothing distinguishes bars from content in an unlit frame.
            self.pending = None;
            return self.held.unwrap_or(full);
        }
        let Some(held) = self.held else {
            self.held = Some(detected);
            return detected;
        };
        // Less cropping on a side applies at once: content never stays hidden.
        let relaxed = [
            held[0].min(detected[0]),
            held[1].max(detected[1]),
            held[2].min(detected[2]),
            held[3].max(detected[3]),
        ];
        let next = if relaxed == detected {
            self.pending = None;
            detected
        } else {
            let seen = match self.pending {
                Some((rect, seen)) if rect == detected => seen + 1,
                _ => 1,
            };
            if seen >= CROP_CONFIRMATIONS {
                self.pending = None;
                detected
            } else {
                self.pending = Some((detected, seen));
                relaxed
            }
        };
        self.held = Some(next);
        next
    }

    /// The kept sample rectangle `[top, bottom, left, right]` under `crop`.
    fn crop(&mut self, frame: &[u8], width: usize, height: usize, crop: Crop) -> Rect {
        let sample_columns = width.div_ceil(2);
        let sample_rows = height.div_ceil(2);
        let pixel = |row: usize, column: usize| {
            let offset = (2 * row * width + 2 * column) * 3;
            [frame[offset], frame[offset + 1], frame[offset + 2]]
        };
        let bright = |rgb: [u8; 3]| rgb[0].max(rgb[1]).max(rgb[2]) > DARK_CHANNEL;
        if crop == Crop::Off {
            [0, sample_rows, 0, sample_columns]
        } else {
            self.row_bright.clear();
            self.row_bright.extend((0..sample_rows).map(|row| {
                (0..sample_columns)
                    .map(|column| u32::from(bright(pixel(row, column))))
                    .sum::<u32>()
            }));
            let (top, bottom) = trim(&self.row_bright, sample_columns);

            self.column_bright.clear();
            self.column_bright.extend((0..sample_columns).map(|column| {
                (top..bottom)
                    .map(|row| u32::from(bright(pixel(row, column))))
                    .sum::<u32>()
            }));
            let (left, right) = trim(&self.column_bright, bottom - top);
            if crop == Crop::Stable {
                let lit = self.row_bright.iter().any(|count| *count > 0);
                self.stabilize(
                    [top, bottom, left, right],
                    [0, sample_rows, 0, sample_columns],
                    lit,
                )
            } else {
                [top, bottom, left, right]
            }
        }
    }

    fn analyze_with(
        &mut self,
        frame: &[u8],
        width: usize,
        height: usize,
        mut accents: Option<&mut AccentStats>,
        crop: Crop,
    ) -> LightingData {
        assert!(
            frame.len() >= width * height * 3,
            "frame has {} bytes, expected {}",
            frame.len(),
            width * height * 3
        );
        let pixel = |row: usize, column: usize| {
            let offset = (2 * row * width + 2 * column) * 3;
            [frame[offset], frame[offset + 1], frame[offset + 2]]
        };
        let [top, bottom, left, right] = self.crop(frame, width, height, crop);

        let rows = bottom - top;
        let columns = right - left;
        let band_count = rows.min(MAX_BANDS);
        self.layout = SampleLayout {
            width,
            height,
            top,
            bottom,
            left,
            right,
            bands: band_count,
        };
        if let Some(accents) = accents.as_deref_mut() {
            *accents = AccentStats {
                band_count,
                ..AccentStats::default()
            };
        }
        if band_count == 0 {
            return LightingData {
                whole: ColorBand::BLACK,
                bands: Vec::new(),
            };
        }
        let mut totals = [[[0.0_f64; 4]; 3]; MAX_BANDS];
        for (y, row) in (top..bottom).enumerate() {
            let band_index = band(y, band_count, rows);
            let band = &mut totals[band_index];
            for (x, column) in (left..right).enumerate() {
                let [r, g, b] = pixel(row, column);
                let high = f64::from(r.max(g).max(b));
                let low = f64::from(r.min(g).min(b));
                let weight = range_weight(high, low);
                let section = section(x, columns);
                let total = &mut band[section];
                total[0] += f64::from(r) * weight;
                total[1] += f64::from(g) * weight;
                total[2] += f64::from(b) * weight;
                total[3] += weight;
                if let Some(accents) = accents.as_deref_mut() {
                    let region = &mut accents.bands[band_index][section];
                    let chroma = high - low;
                    let strength = accent_strength(high, chroma);
                    region.support += strength;
                    region.rgb[0] += f64::from(r) * strength;
                    region.rgb[1] += f64::from(g) * strength;
                    region.rgb[2] += f64::from(b) * strength;
                    region.chroma += chroma * strength;
                    region.value += high;
                    region.count += 1.0;
                }
            }
        }
        if let Some(accents) = accents {
            for section in 0..3 {
                let mut whole = RegionAccent::default();
                for band in &accents.bands[..band_count] {
                    whole.add(&band[section]);
                }
                accents.whole[section] = whole;
            }
        }
        let bands = &totals[..band_count];
        let whole: [[f64; 4]; 3] =
            [0, 1, 2].map(|section| [0, 1, 2, 3].map(|c| py_sum(bands.iter().map(|b| b[section][c]))));
        LightingData {
            whole: ColorBand::from_totals(&whole),
            bands: bands.iter().map(ColorBand::from_totals).collect(),
        }
    }
}

/// Trims dark lines at both ends, at most a quarter of the lines per end.
///
/// A line is dark when no more than `length / 20` of its samples are bright.
fn trim(bright_counts: &[u32], length: usize) -> (usize, usize) {
    let threshold = u32::try_from(length / 20).unwrap_or(u32::MAX);
    let dark = |count: u32| count <= threshold;
    let limit = bright_counts.len() / 4;
    let mut start = 0;
    let mut end = bright_counts.len();
    while start < limit && dark(bright_counts[start]) {
        start += 1;
    }
    while end > bright_counts.len() - limit && dark(bright_counts[end - 1]) {
        end -= 1;
    }
    (start, end)
}

/// Convenience wrapper around [`Sampler::sample`] with fresh scratch buffers.
pub fn sample_rgb(frame: &[u8], width: usize, height: usize) -> LightingData {
    Sampler::new().sample(frame, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_pass_keeps_the_natural_colors_and_sample_membership() {
        let (width, height) = (32, 24);
        let mut frame = vec![0_u8; width * height * 3];
        for y in 0..height {
            for x in 0..width {
                let offset = (y * width + x) * 3;
                // Black letterbox rows, a neutral field, and a red object.
                let color = if !(4..20).contains(&y) {
                    [0, 0, 0]
                } else if (14..20).contains(&x) && (8..14).contains(&y) {
                    [240, 20, 24]
                } else {
                    [150, 150, 150]
                };
                frame[offset..offset + 3].copy_from_slice(&color);
            }
        }
        let mut sampler = Sampler::new();
        let natural = sampler.sample(&frame, width, height);
        let mut accents = AccentStats::default();
        let with = sampler.sample_with_accents(&frame, width, height, &mut accents);
        assert_eq!(natural, with, "identical natural colors");
        assert_eq!(accents.band_count, natural.bands.len());
        let samples: f64 = accents.whole.iter().map(|region| region.count).sum();
        // Letterbox rows are cropped from both paths: 8 of 12 sample rows, 16 columns.
        assert_eq!(samples, f64::from(8 * 16));
        let band_samples: f64 = accents.bands[..accents.band_count]
            .iter()
            .flatten()
            .map(|region| region.count)
            .sum();
        assert_eq!(band_samples, samples);
        assert!(accents.whole[1].support > 0.0, "the red object votes");
        assert_eq!(accents.whole[0].support, 0.0, "the neutral left third does not");
    }

    #[test]
    fn black_borders_are_trimmed_but_dark_interiors_kept() {
        let (width, height) = (16, 16);
        let mut frame = vec![0_u8; width * height * 3];
        for y in 4..16 {
            for x in 0..width {
                let offset = (y * width + x) * 3;
                frame[offset] = if (8..10).contains(&y) { 0 } else { 200 };
            }
        }
        let data = sample_rgb(&frame, width, height);
        // Two of eight sampled rows are trimmed from the top; the dark interior row stays.
        assert_eq!(data.bands.len(), 6);
        assert_eq!(data.bands[2].center, BLACK);
        assert!(data.whole.center[0] > 100.0);
    }
}
