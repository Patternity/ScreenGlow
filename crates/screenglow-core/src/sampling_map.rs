//! Effective screen sampling weights of one baked lookup, for diagnostics.
//!
//! A light point's screen color is `Σ tap.weight × palette[tap.index]` (see
//! [`crate::projection::Sample::read`]), and every palette cell is a weighted mean of the
//! pixels the [`Sampler`](crate::sampling::Sampler) groups into it
//! ([`SampleLayout`](crate::sampling::SampleLayout)), with the sampler's per-pixel weight
//! ([`sample_weight`](crate::sampling::sample_weight)). Ambient cells are the mean of the
//! row's three sections, and palette row 0 is the whole frame (all bands of a section).
//! Expanding that arithmetic gives each captured pixel an exact coefficient, so the point's
//! color is `Σ weight(pixel) × pixel color`. [`SamplingMap`] computes those coefficients from
//! the production taps and layout; it does not model the projection itself.
//!
//! Pixel coordinates are normalized to the captured frame: `u = (x + 0.5) / width` from the
//! left edge (0) to the right edge (1), `v = (y + 0.5) / height` from top to bottom. The
//! X11 and Windows captures scale the whole display into the frame, so `u` and `v` are also
//! normalized display coordinates.
//!
//! [`SamplingMap::from_taps`] expands Traditional Ambilight taps (content weighted, cropped
//! by the layout); [`SamplingMap::from_surface_taps`] expands Physical sampling taps, whose
//! weights never depend on the image.

use crate::projection::{Tap, palette_cell};
use crate::sampling::{SampleLayout, sample_weight};
use crate::surface::{SurfaceGeometry, SurfaceTarget, cover, overlaps};

/// Effective weights of every captured pixel for one lookup.
#[derive(Debug, Clone, PartialEq)]
pub struct SamplingMap {
    /// Captured frame width.
    pub width: usize,
    /// Captured frame height.
    pub height: usize,
    /// Row-major weight per captured pixel; unsampled pixels are zero.
    pub weights: Vec<f64>,
    /// Derived measurements.
    pub stats: SamplingStats,
}

/// Measurements derived from a [`SamplingMap`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SamplingStats {
    /// Sum of all pixel weights (the screen share of the lookup, before attenuation).
    pub total: f64,
    /// Pixels with a non-zero weight.
    pub samples: usize,
    /// Weighted mean `u` (horizontal, 0 left … 1 right).
    pub centroid_u: f64,
    /// Weighted mean `v` (vertical, 0 top … 1 bottom).
    pub centroid_v: f64,
    /// Weighted variance of `u`.
    pub variance_u: f64,
    /// Weighted variance of `v`.
    pub variance_v: f64,
    /// Smallest and largest `u` and `v` of contributing pixel centers.
    pub bounds: [f64; 4],
    /// Weight of pixels left of the display center (`u < 0.5`).
    pub left: f64,
    /// Weight of pixels right of the display center (`u > 0.5`).
    pub right: f64,
    /// Weight of pixels in the middle third (`1/3 ≤ u ≤ 2/3`).
    pub middle: f64,
    /// `u` and `v` of the largest pixel weight (the first one in row-major order on ties).
    pub peak: [f64; 2],
}

/// Adds `weight` spread as the area mean of the `sections` (thirds) of the image interval
/// `span` (an ambient cell is the mean of its three sections).
fn add_region(
    cells: &mut [f64],
    geometry: &SurfaceGeometry,
    weight: f64,
    span: (f64, f64),
    sections: &[usize],
) {
    let (columns, rows) = (geometry.columns, geometry.rows);
    let ys = overlaps(span.0, span.1, rows);
    for &section in sections {
        let xs = overlaps(section as f64 / 3.0, (section + 1) as f64 / 3.0, columns);
        let total = ys.iter().map(|(_, wy)| wy).sum::<f64>() * xs.iter().map(|(_, wx)| wx).sum::<f64>();
        if total <= 0.0 {
            continue;
        }
        let share = weight / sections.len() as f64 / total;
        for &(y, wy) in &ys {
            for &(x, wx) in &xs {
                cells[y * columns + x] += share * wx * wy;
            }
        }
    }
}

impl SamplingMap {
    /// The coefficients of `taps` over a frame grouped by `layout`.
    ///
    /// `frame` supplies the content-dependent per-pixel weights of the captured image
    /// (tightly packed RGB888 of `layout.width × layout.height`); `None` uses equal weights,
    /// which is exact for any image whose sampled pixels share one sampler weight.
    pub fn from_taps(taps: &[Tap], layout: &SampleLayout, frame: Option<&[u8]>) -> Self {
        let (width, height) = (layout.width, layout.height);
        let pixel_weight = |x: usize, y: usize| match frame {
            Some(frame) => {
                let offset = (y * width + x) * 3;
                frame
                    .get(offset..offset + 3)
                    .map_or(0.0, |rgb| sample_weight([rgb[0], rgb[1], rgb[2]]))
            }
            None => 1.0,
        };
        let bands = layout.bands;
        // Per (band, section) and per whole-frame section totals of the sampler weights.
        let mut band_totals = vec![[0.0_f64; 3]; bands];
        let mut whole_totals = [0.0_f64; 3];
        for y in 0..height {
            for x in 0..width {
                if let Some((row, section)) = layout.cell(x, y) {
                    let weight = pixel_weight(x, y);
                    band_totals[row - 1][section] += weight;
                    whole_totals[section] += weight;
                }
            }
        }
        // Weight each palette row/section receives from the taps (ambient splits in three).
        let mut band_share = vec![[0.0_f64; 3]; bands];
        let mut whole_share = [0.0_f64; 3];
        for tap in taps {
            let (row, section) = palette_cell(tap.index);
            let sections: &[(usize, f64)] = if section == 3 {
                &[(0, 1.0 / 3.0), (1, 1.0 / 3.0), (2, 1.0 / 3.0)]
            } else {
                &[(section, 1.0)]
            };
            for &(section, share) in sections {
                if row == 0 {
                    whole_share[section] += tap.weight * share;
                } else if let Some(cells) = band_share.get_mut(row - 1) {
                    // Rows beyond the band count read as black in production.
                    cells[section] += tap.weight * share;
                }
            }
        }
        let mut weights = vec![0.0; width * height];
        for y in 0..height {
            for x in 0..width {
                let Some((row, section)) = layout.cell(x, y) else {
                    continue;
                };
                let weight = pixel_weight(x, y);
                let mut value = 0.0;
                if whole_totals[section] > 0.0 {
                    value += whole_share[section] * weight / whole_totals[section];
                }
                let band_total = band_totals[row - 1][section];
                if band_total > 0.0 {
                    value += band_share[row - 1][section] * weight / band_total;
                }
                weights[y * width + x] = value;
            }
        }
        let stats = SamplingStats::measure(&weights, width, height);
        Self {
            width,
            height,
            weights,
            stats,
        }
    }

    /// The coefficients of `taps` baked for Physical sampling over a surface of `geometry`
    /// (see [`crate::surface`]).
    ///
    /// Cells are area means of their source pixels, rows are full-width means of their
    /// cells, and region colors are area means over exact thirds and bands; no weight
    /// depends on the image, so the map is exact for every frame.
    pub fn from_surface_taps(taps: &[Tap], geometry: &SurfaceGeometry) -> Self {
        let (columns, rows) = (geometry.columns, geometry.rows);
        let mut cells = vec![0.0; columns * rows];
        for tap in taps {
            match geometry.target(tap.index) {
                Some(SurfaceTarget::Cell { x, y }) => cells[y * columns + x] += tap.weight,
                Some(SurfaceTarget::Row(y)) => {
                    for cell in &mut cells[y * columns..(y + 1) * columns] {
                        *cell += tap.weight / columns as f64;
                    }
                }
                Some(SurfaceTarget::Region { row, section }) => {
                    let span = if row == 0 {
                        (0.0, 1.0)
                    } else if row <= geometry.bands {
                        geometry.band_span(row - 1)
                    } else {
                        continue;
                    };
                    let sections: &[usize] = if section == 3 { &[0, 1, 2] } else { &[section] };
                    add_region(&mut cells, geometry, tap.weight, span, sections);
                }
                None => {}
            }
        }
        // Spread every cell over the source pixels it averages.
        let (width, height) = (geometry.width, geometry.height);
        let spans = |source: usize, count: usize| -> Vec<Vec<(usize, f64)>> {
            (0..count)
                .map(|cell| {
                    cover(
                        cell as f64 / count as f64,
                        (cell + 1) as f64 / count as f64,
                        source,
                    )
                })
                .collect()
        };
        let (horizontal, vertical) = (spans(width, columns), spans(height, rows));
        let mut weights = vec![0.0; width * height];
        for (y, row_span) in vertical.iter().enumerate() {
            for (x, column_span) in horizontal.iter().enumerate() {
                let cell = cells[y * columns + x];
                if cell == 0.0 {
                    continue;
                }
                for &(py, wy) in row_span {
                    for &(px, wx) in column_span {
                        weights[py * width + px] += cell * wx * wy;
                    }
                }
            }
        }
        let stats = SamplingStats::measure(&weights, width, height);
        Self {
            width,
            height,
            weights,
            stats,
        }
    }

    /// A map of precomputed weights (for example the sum of a fixture's points).
    pub fn from_weights(width: usize, height: usize, weights: Vec<f64>) -> Self {
        let stats = SamplingStats::measure(&weights, width, height);
        Self {
            width,
            height,
            weights,
            stats,
        }
    }

    /// The sum of several maps of one frame size, for example every point of a fixture.
    pub fn sum<'a>(maps: impl IntoIterator<Item = &'a SamplingMap>) -> Option<Self> {
        let mut maps = maps.into_iter();
        let first = maps.next()?;
        let mut weights = first.weights.clone();
        for map in maps {
            for (sum, weight) in weights.iter_mut().zip(&map.weights) {
                *sum += weight;
            }
        }
        Some(Self::from_weights(first.width, first.height, weights))
    }

    /// The weight of captured pixel (`x`, `y`).
    pub fn weight(&self, x: usize, y: usize) -> f64 {
        self.weights.get(y * self.width + x).copied().unwrap_or(0.0)
    }

    /// The color a frame produces through these coefficients: `Σ weight × pixel`.
    pub fn apply(&self, frame: &[u8]) -> [f64; 3] {
        let mut color = [0.0; 3];
        for (index, weight) in self.weights.iter().enumerate() {
            if *weight != 0.0 {
                for (channel, sum) in color.iter_mut().enumerate() {
                    *sum += weight * f64::from(frame[index * 3 + channel]);
                }
            }
        }
        color
    }

    /// Weight per column (summed over rows): the horizontal response.
    pub fn column_profile(&self) -> Vec<f64> {
        let mut profile = vec![0.0; self.width];
        for (index, weight) in self.weights.iter().enumerate() {
            profile[index % self.width] += weight;
        }
        profile
    }

    /// Weight per row (summed over columns): the vertical response.
    pub fn row_profile(&self) -> Vec<f64> {
        let mut profile = vec![0.0; self.height];
        for (index, weight) in self.weights.iter().enumerate() {
            profile[index / self.width] += weight;
        }
        profile
    }
}

impl SamplingStats {
    fn measure(weights: &[f64], width: usize, height: usize) -> Self {
        let mut stats = Self {
            bounds: [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY],
            ..Self::default()
        };
        let mut sum_u = 0.0;
        let mut sum_v = 0.0;
        let mut sum_uu = 0.0;
        let mut sum_vv = 0.0;
        let mut peak = f64::NEG_INFINITY;
        for (index, &weight) in weights.iter().enumerate() {
            if weight == 0.0 {
                continue;
            }
            let u = ((index % width) as f64 + 0.5) / width as f64;
            let v = ((index / width) as f64 + 0.5) / height as f64;
            stats.total += weight;
            stats.samples += 1;
            sum_u += weight * u;
            sum_v += weight * v;
            sum_uu += weight * u * u;
            sum_vv += weight * v * v;
            stats.bounds = [
                stats.bounds[0].min(u),
                stats.bounds[1].min(v),
                stats.bounds[2].max(u),
                stats.bounds[3].max(v),
            ];
            if u < 0.5 {
                stats.left += weight;
            } else if u > 0.5 {
                stats.right += weight;
            }
            if (1.0 / 3.0..=2.0 / 3.0).contains(&u) {
                stats.middle += weight;
            }
            if weight > peak {
                peak = weight;
                stats.peak = [u, v];
            }
        }
        if stats.total > 0.0 {
            stats.centroid_u = sum_u / stats.total;
            stats.centroid_v = sum_v / stats.total;
            stats.variance_u = (sum_uu / stats.total - stats.centroid_u * stats.centroid_u).max(0.0);
            stats.variance_v = (sum_vv / stats.total - stats.centroid_v * stats.centroid_v).max(0.0);
        } else {
            stats.bounds = [0.0; 4];
        }
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sampling::Sampler;

    fn tap(index: usize, weight: f64) -> Tap {
        Tap { index, weight }
    }

    #[test]
    fn coefficients_reproduce_the_palette_arithmetic_exactly() {
        let (width, height) = (32, 18);
        let mut frame = vec![0_u8; width * height * 3];
        for (index, pixel) in frame.chunks_exact_mut(3).enumerate() {
            let x = u8::try_from(index % width).expect("width fits u8");
            let y = u8::try_from(index / width).expect("height fits u8");
            pixel.copy_from_slice(&[40 + 6 * x, 30 + 9 * y, 200 - 5 * x]);
        }
        let mut sampler = Sampler::new();
        let data = sampler.sample(&frame, width, height);
        let palette = data.palette();
        let layout = sampler.layout();
        // Whole-frame cells, a band's three sections and its ambient, with odd weights.
        let taps = [
            tap(0, 0.1),
            tap(1, 0.2),
            tap(3, 0.05),
            tap(5, 0.3),
            tap(6, 0.15),
            tap(7, 0.2),
        ];
        let expected = crate::projection::Sample {
            taps: taps.into(),
            attenuation: 1.0,
        }
        .read(&palette);
        let map = SamplingMap::from_taps(&taps, &layout, Some(&frame));
        let measured = map.apply(&frame);
        for channel in 0..3 {
            assert!(
                (measured[channel] - expected[channel]).abs() < 1e-9,
                "{measured:?} vs {expected:?}"
            );
        }
        assert!((map.stats.total - 1.0).abs() < 1e-12, "{}", map.stats.total);
    }
}
