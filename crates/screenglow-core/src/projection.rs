//! Baked lookups: screen projection taps and directional-field (sphere) taps.
//!
//! A [`Sample`] is a short list of palette (or field) indices with weights, plus a distance
//! gain. Baking computes these once per geometry; rendering only reads and multiplies.
//!
//! [`bake_physical`] is the standard Physical Display projection: the display is a vertical
//! plane, each image row spreads horizontally at its physical height, and distance only
//! blurs, widens and attenuates. [`bake_projection`] is the reference cone formula, whose
//! vertical image coordinate also depends on depth and spread; it is kept for the reference
//! model and for the directional field's virtual points.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use crate::color::{BLACK, Rgb};
use crate::geometry::Zone;
use crate::model::{Axes, Screen};
use crate::numeric::{hypot, index_from_f64, py_mod};
use crate::surface::{KERNEL_WIDTH, SurfaceGeometry, cover};

/// Supported directional field widths; the height is half the width.
pub const SPHERE_WIDTHS: [u32; 4] = [16, 32, 64, 128];

/// One weighted lookup.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tap {
    /// Palette entry or directional grid cell.
    pub index: usize,
    /// Interpolation weight.
    pub weight: f64,
}

/// A baked weighted lookup and its distance attenuation gain.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// Weighted lookups in generation order.
    pub taps: Box<[Tap]>,
    /// Distance gain applied as brightness.
    pub attenuation: f64,
}

impl Sample {
    /// Sums the weighted colors; indices outside `colors` read as black.
    pub fn read(&self, colors: &[Rgb]) -> Rgb {
        let mut sum = BLACK;
        for tap in &*self.taps {
            let color = colors.get(tap.index).copied().unwrap_or(BLACK);
            sum[0] += color[0] * tap.weight;
            sum[1] += color[1] * tap.weight;
            sum[2] += color[2] * tap.weight;
        }
        sum
    }
}

/// Accumulates weights per index in first-insertion order and drops exact zeros.
#[derive(Debug, Default)]
struct WeightMap {
    entries: Vec<Tap>,
}

impl WeightMap {
    fn add(&mut self, index: usize, weight: f64) {
        if let Some(tap) = self.entries.iter_mut().find(|tap| tap.index == index) {
            tap.weight += weight;
        } else {
            self.entries.push(Tap { index, weight });
        }
    }

    fn into_taps(self) -> Box<[Tap]> {
        self.entries.into_iter().filter(|tap| tap.weight != 0.0).collect()
    }
}

/// Bakes the Direct projection of one room point onto the screen palette.
///
/// `bands` is the number of horizontal bands in the palette. The palette layout is the
/// whole-frame L/C/R/ambient entries followed by four entries per band.
pub fn bake_projection(
    screen: &Screen,
    axes: &Axes,
    point: &Zone,
    spread: f64,
    attenuation: f64,
    bands: usize,
) -> Sample {
    let Axes { right, forward } = *axes;
    let dx = point.x - screen.x;
    let dy = point.y - screen.y;
    let scale = screen.width / 2.0;
    let lateral = (right[0] * dx + right[1] * dy) / scale;
    let depth = (forward[0] * dx + forward[1] * dy) / scale;
    let dz = point.z - screen.z;
    let widening = 1.0 + 0.22 * depth.abs();
    let mut vertical = point.image_y;
    if vertical.is_none() && dz.abs() > 1e-9 {
        vertical = Some(0.5 - dz / (screen.width / screen.aspect * spread * widening));
    }
    let height_term = if point.image_y.is_none() { dz / scale } else { 0.0 };
    let distance = hypot(&[lateral, depth, height_term]);
    let position = lateral / (spread * widening);
    let edge = if position < 0.0 { 0 } else { 2 };
    let side = position.abs().min(1.0);
    let blur = 0.45 * distance / (distance + 4.0);
    let mut weights = WeightMap::default();
    weights.add(3, 0.35 * blur);
    let mut rows = [(0_usize, 1.0_f64), (0, 0.0)];
    let mut row_count = 1;
    if let Some(vertical) = vertical
        && bands > 0
    {
        let last = (bands - 1) as f64;
        let f = (vertical * bands as f64 - 0.5).min(last).max(0.0);
        let low = index_from_f64(f);
        rows = [
            (low + 1, 1.0 - f + low as f64),
            ((low + 1).min(bands - 1) + 1, f - low as f64),
        ];
        row_count = 2;
    }
    for &(row, row_weight) in &rows[..row_count] {
        for (index, value) in [
            (edge, side * (1.0 - blur)),
            (1, (1.0 - side) * (1.0 - blur)),
            (3, 0.65 * blur),
        ] {
            weights.add(row * 4 + index, row_weight * value);
        }
    }
    Sample {
        taps: weights.into_taps(),
        attenuation: 1.0 / (1.0 + attenuation * distance / 4.0),
    }
}

/// The palette row and section of a tap index: row 0 is the whole frame, rows `1..=bands`
/// are horizontal bands from top to bottom; sections are left, center, right and ambient.
pub fn palette_cell(index: usize) -> (usize, usize) {
    (index / 4, index % 4)
}

/// Bakes the Physical Display projection of one room point onto the screen palette.
///
/// `z` is the height used for the image row, which equals the point's own height unless a
/// vertical fit remaps it. The image row is `0.5 − (z − display z) / display height`,
/// clamped to the image: it does not depend on the point's distance or horizontal
/// position, so moving a fixture across the plan never shifts which rows it reads. The
/// horizontal L/C/R blend, the ambient blur and the attenuation use the lateral and depth
/// offsets (in half display widths) plus any height beyond the image, as in the cone model.
/// Points behind the display plane are treated like points in front of it.
pub fn bake_physical(
    screen: &Screen,
    axes: &Axes,
    point: &Zone,
    z: f64,
    spread: f64,
    attenuation: f64,
    bands: usize,
) -> Sample {
    let PhysicalTerms {
        vertical,
        distance,
        position,
        blur,
    } = physical_terms(screen, axes, point, z, spread);
    let edge = if position < 0.0 { 0 } else { 2 };
    let side = position.abs().min(1.0);
    let mut weights = WeightMap::default();
    weights.add(3, 0.35 * blur);
    let mut rows = [(0_usize, 1.0_f64), (0, 0.0)];
    let mut row_count = 1;
    if bands > 0 {
        let last = (bands - 1) as f64;
        let f = (vertical * bands as f64 - 0.5).min(last).max(0.0);
        let low = index_from_f64(f);
        rows = [
            (low + 1, 1.0 - f + low as f64),
            ((low + 1).min(bands - 1) + 1, f - low as f64),
        ];
        row_count = 2;
    }
    for &(row, row_weight) in &rows[..row_count] {
        for (index, value) in [
            (edge, side * (1.0 - blur)),
            (1, (1.0 - side) * (1.0 - blur)),
            (3, 0.65 * blur),
        ] {
            weights.add(row * 4 + index, row_weight * value);
        }
    }
    Sample {
        taps: weights.into_taps(),
        attenuation: 1.0 / (1.0 + attenuation * distance / 4.0),
    }
}

/// The geometric terms of the Physical Display projection shared by [`bake_physical`] and
/// [`bake_surface`].
struct PhysicalTerms {
    /// Image row from the top, clamped to the image.
    vertical: f64,
    /// Distance in half display widths, including height beyond the image.
    distance: f64,
    /// Lateral position over the spread: −1 … 1 spans the image's outer thirds.
    position: f64,
    /// Share of the light that comes from the ambient (row and whole-frame) means.
    blur: f64,
}

fn physical_terms(screen: &Screen, axes: &Axes, point: &Zone, z: f64, spread: f64) -> PhysicalTerms {
    let Axes { right, forward } = *axes;
    let dx = point.x - screen.x;
    let dy = point.y - screen.y;
    let scale = screen.width / 2.0;
    let lateral = (right[0] * dx + right[1] * dy) / scale;
    let depth = (forward[0] * dx + forward[1] * dy) / scale;
    let height = screen.height();
    let row = 0.5 - (z - screen.z) / height;
    let vertical = row.clamp(0.0, 1.0);
    let beyond = (row - vertical).abs() * height / scale;
    let widening = 1.0 + 0.22 * depth.abs();
    let distance = hypot(&[lateral, depth, beyond]);
    PhysicalTerms {
        vertical,
        distance,
        position: lateral / (spread * widening),
        blur: 0.45 * distance / (distance + 4.0),
    }
}

/// Bakes the Physical Display projection of one room point onto a physical [`Surface`]
/// palette (see [`crate::surface`]): a continuous per-point sampling kernel.
///
/// The geometry is that of [`bake_physical`]. Instead of blending fixed left, center and
/// right region colors, the point reads a window of [`KERNEL_WIDTH`] of the image width
/// and one band height, centered at `u = 0.5 + position / 3` (`position` clamped to −1 … 1,
/// so the window stays on the image and reaches exactly the outer thirds) and at the
/// point's image row (clamped so the window stays on the image). Cells partly inside the
/// window count with their covered area, so the window, its centroid and the response move
/// continuously with the point and mirrored points get mirrored weights. `1 − blur` of the
/// weight goes to the window, `0.65 × blur` to the full-width rows of the window's height and
/// `0.35 × blur` to the whole-frame mean, as in [`bake_physical`].
///
/// [`Surface`]: crate::surface::Surface
pub fn bake_surface(
    screen: &Screen,
    axes: &Axes,
    point: &Zone,
    z: f64,
    spread: f64,
    attenuation: f64,
    geometry: &SurfaceGeometry,
) -> Sample {
    let PhysicalTerms {
        vertical,
        distance,
        position,
        blur,
    } = physical_terms(screen, axes, point, z, spread);
    let reach = 0.5 - KERNEL_WIDTH / 2.0;
    let center = 0.5 + position.clamp(-1.0, 1.0) * reach;
    let band = 1.0 / geometry.bands.max(1) as f64;
    let middle = vertical.clamp(band / 2.0, 1.0 - band / 2.0);
    let columns = cover(
        center - KERNEL_WIDTH / 2.0,
        center + KERNEL_WIDTH / 2.0,
        geometry.columns,
    );
    let rows = cover(middle - band / 2.0, middle + band / 2.0, geometry.rows);
    let mut taps = Vec::with_capacity(1 + rows.len() * (1 + columns.len()));
    if blur > 0.0 {
        taps.push(Tap {
            index: 3,
            weight: 0.35 * blur,
        });
    }
    for &(y, row_weight) in &rows {
        if blur > 0.0 {
            taps.push(Tap {
                index: geometry.row_index(y),
                weight: 0.65 * blur * row_weight,
            });
        }
        for &(x, column_weight) in &columns {
            taps.push(Tap {
                index: geometry.cell_index(x, y),
                weight: (1.0 - blur) * row_weight * column_weight,
            });
        }
    }
    Sample {
        taps: taps.into_boxed_slice(),
        attenuation: 1.0 / (1.0 + attenuation * distance / 4.0),
    }
}

/// Bilinear taps into an azimuth/elevation grid of `width × width/2` cells.
///
/// Azimuth wraps; elevation is clamped. Both pole rows collapse onto column 0.
pub fn sphere_taps(width: usize, azimuth: f64, elevation: f64) -> Vec<Tap> {
    let height = width / 2;
    let top = height.saturating_sub(1);
    let mut x = py_mod(azimuth, TAU) * width as f64 / TAU;
    // Deliberate fix: an azimuth just below zero rounds `azimuth % τ` up to τ, which would put
    // the left column at `width` and spill into the next row (the reference does). Wrap it.
    if x >= width as f64 {
        x -= width as f64;
    }
    let y = ((elevation + FRAC_PI_2) / PI * top as f64)
        .min(top as f64)
        .max(0.0);
    let left = index_from_f64(x.floor());
    let low = index_from_f64(y.floor());
    let mut weights = WeightMap::default();
    for (row, row_weight) in [
        (low, 1.0 - (y - low as f64)),
        ((low + 1).min(top), y - low as f64),
    ] {
        for (column, column_weight) in [
            (left, 1.0 - (x - left as f64)),
            ((left + 1) % width.max(1), x - left as f64),
        ] {
            let column = if 0 < row && row < top { column } else { 0 };
            weights.add(row * width + column, column_weight * row_weight);
        }
    }
    weights.into_taps().into_vec()
}

/// The effective directional field width: a supported value, or 64.
pub fn sphere_width(requested: u32) -> usize {
    let width = if SPHERE_WIDTHS.contains(&requested) {
        requested
    } else {
        64
    };
    usize::try_from(width).unwrap_or(64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taps(width: usize, azimuth: f64, elevation: f64) -> Vec<(usize, f64)> {
        sphere_taps(width, azimuth, elevation)
            .into_iter()
            .map(|tap| (tap.index, tap.weight))
            .collect()
    }

    /// Divergence from the reference: a tiny negative azimuth stays in its own row.
    #[test]
    fn tiny_negative_azimuth_wraps_within_the_row() {
        let width = 16;
        // The reference returns cells 80 and 96 here: one row above the correct 64 and 80.
        assert_eq!(taps(width, -1e-17, 0.3), taps(width, 0.0, 0.3));
        let cells: Vec<usize> = taps(width, -1e-17, 0.3).iter().map(|(index, _)| *index).collect();
        assert_eq!(cells, vec![64, 80]);
    }

    /// Port of `SpatialTests.test_directional_wrap_and_poles`.
    #[test]
    fn test_directional_wrap_and_poles() {
        for size in [16, 32, 64, 128] {
            assert_eq!(taps(size, 0.0, 0.0), taps(size, TAU, 0.0));
            assert!(taps(size, -0.001, 0.0).iter().any(|(index, _)| index % size == 0));
            assert_eq!(taps(size, 1.0, -FRAC_PI_2), vec![(0, 1.0)]);
            assert_eq!(taps(size, 2.0, FRAC_PI_2), vec![((size / 2 - 1) * size, 1.0)]);
        }
    }
}
