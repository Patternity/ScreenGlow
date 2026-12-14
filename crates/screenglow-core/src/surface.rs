//! Physical spatial sampling: the complete screen image as a light-emitting surface.
//!
//! The captured frame is reduced to a symmetric grid of area means (two source pixels per
//! cell along each axis): every source pixel counts once with its area, nothing is cropped
//! and no pixel is weighted by its content, so black is ordinary light and the geometry of
//! the sampled surface never depends on the image. Cell `x` of `columns` covers
//! `[x / columns, (x + 1) / columns)` of the image width, so cell centers sit at
//! `(x + 0.5) / columns` and the grid is mirror-symmetric.
//!
//! A frame is analyzed into a [`Surface`]: the cells, the full-width mean of every cell row,
//! and the region colors (left, center and right thirds plus ambient, for the whole frame
//! and for each band) that the region-based projection models read. Region boundaries are
//! exact thirds and bands are exact fractions of the height, with partial cells weighted by
//! their covered area.
//!
//! A physical point is baked into taps over this surface (see
//! [`crate::projection::bake_surface`]): a continuous window of cells, the full-width rows
//! at its height, and the whole-frame mean. The taps index a packed palette laid out by
//! [`SurfaceGeometry`].

use crate::color::Rgb;
use crate::engine::backend::{CAPTURE_HEIGHT, CAPTURE_WIDTH};
use crate::sampling::{AccentStats, ColorBand, LightingData, MAX_BANDS, RegionAccent};

/// Width of a physical point's horizontal sampling window, as a share of the image width.
///
/// It equals the width of a traditional region, so a point straight in front of the display
/// center reads the center third and a point at the far edge of the spread reads an outer
/// third; in between the window slides continuously instead of blending two fixed regions.
pub const KERNEL_WIDTH: f64 = 1.0 / 3.0;

/// The shape of a [`Surface`] and the layout of its packed palette.
///
/// The packed palette holds the region colors (`4 × (1 + bands)` entries: whole frame,
/// then bands; left, center, right, ambient each), then one full-width mean per cell row,
/// then the cells row by row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct SurfaceGeometry {
    /// Source frame width in pixels.
    pub width: usize,
    /// Source frame height in pixels.
    pub height: usize,
    /// Grid columns.
    pub columns: usize,
    /// Grid rows.
    pub rows: usize,
    /// Horizontal bands of the region colors.
    pub bands: usize,
}

/// What a packed palette index of a [`Surface`] refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceTarget {
    /// A region color: row 0 is the whole frame, rows `1..=bands` are bands; sections are
    /// left, center, right and ambient.
    Region {
        /// Palette row.
        row: usize,
        /// Section within the row.
        section: usize,
    },
    /// The full-width mean of a cell row.
    Row(usize),
    /// One cell.
    Cell {
        /// Column.
        x: usize,
        /// Row.
        y: usize,
    },
}

impl SurfaceGeometry {
    /// The grid of a `width` × `height` frame.
    pub fn of_frame(width: usize, height: usize) -> Self {
        let columns = (width / 2).max(1);
        let rows = (height / 2).max(1);
        Self {
            width,
            height,
            columns,
            rows,
            bands: rows.min(MAX_BANDS),
        }
    }

    /// The grid of the production capture frame.
    pub fn capture() -> Self {
        Self::of_frame(CAPTURE_WIDTH, CAPTURE_HEIGHT)
    }

    /// Number of region entries at the start of the packed palette.
    pub fn regions(&self) -> usize {
        4 * (1 + self.bands)
    }

    /// Packed palette index of the mean of cell row `y`.
    pub fn row_index(&self, y: usize) -> usize {
        self.regions() + y
    }

    /// Packed palette index of the first cell.
    pub fn cells_offset(&self) -> usize {
        self.regions() + self.rows
    }

    /// Packed palette index of cell (`x`, `y`).
    pub fn cell_index(&self, x: usize, y: usize) -> usize {
        self.cells_offset() + y * self.columns + x
    }

    /// Length of the packed palette.
    pub fn len(&self) -> usize {
        self.cells_offset() + self.rows * self.columns
    }

    /// Whether the palette is empty (never for a grid of at least one cell).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// What packed palette index `index` refers to.
    pub fn target(&self, index: usize) -> Option<SurfaceTarget> {
        if index < self.regions() {
            Some(SurfaceTarget::Region {
                row: index / 4,
                section: index % 4,
            })
        } else if index < self.cells_offset() {
            Some(SurfaceTarget::Row(index - self.regions()))
        } else if index < self.len() {
            let cell = index - self.cells_offset();
            Some(SurfaceTarget::Cell {
                x: cell % self.columns,
                y: cell / self.columns,
            })
        } else {
            None
        }
    }

    /// The image interval `[low, high)` (0 = top) of band `band` (0-based).
    pub fn band_span(&self, band: usize) -> (f64, f64) {
        let bands = self.bands.max(1) as f64;
        (band as f64 / bands, (band + 1) as f64 / bands)
    }
}

/// Covered lengths of `cells` equal cells of `[0, 1]` by the interval `[low, high]`, in
/// cell units, for every cell with a positive overlap.
///
/// The computation is mirror-symmetric: covering `[1 − high, 1 − low]` gives the same
/// lengths in reverse cell order.
pub fn overlaps(low: f64, high: f64, cells: usize) -> Vec<(usize, f64)> {
    let n = cells as f64;
    let (low, high) = (low.clamp(0.0, 1.0) * n, high.clamp(0.0, 1.0) * n);
    if high <= low {
        return Vec::new();
    }
    let first = crate::numeric::index_from_f64(low.floor()).min(cells.saturating_sub(1));
    let last = crate::numeric::index_from_f64(high.ceil()).min(cells);
    (first..last)
        .filter_map(|cell| {
            let start = low.max(cell as f64);
            let end = high.min((cell + 1) as f64);
            (end > start).then_some((cell, end - start))
        })
        .collect()
}

/// [`overlaps`] normalized to sum to one: the weights of a box filter over the interval.
pub fn cover(low: f64, high: f64, cells: usize) -> Vec<(usize, f64)> {
    let mut weights = overlaps(low, high, cells);
    let total: f64 = weights.iter().map(|(_, weight)| weight).sum();
    if total > 0.0 {
        for (_, weight) in &mut weights {
            *weight /= total;
        }
    }
    weights
}

/// One analyzed frame for physical sampling.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Surface {
    /// The grid shape and palette layout.
    pub geometry: SurfaceGeometry,
    /// Area-mean colors of the cells, row by row.
    pub cells: Vec<Rgb>,
    /// Full-width mean color of every cell row.
    pub row_means: Vec<Rgb>,
    /// Region colors over the complete image (exact thirds and bands, area weighted).
    pub regions: LightingData,
    /// Accent statistics per cell (empty unless gathered).
    pub cell_accents: Vec<RegionAccent>,
    /// Accent statistics of the regions (valid when `cell_accents` is not empty).
    pub accents: AccentStats,
}

impl Surface {
    /// Packs the colors in the [`SurfaceGeometry`] layout: regions, row means, cells.
    pub fn palette_into(&self, colors: &mut Vec<Rgb>) {
        self.regions.palette_into(colors);
        colors.extend_from_slice(&self.row_means);
        colors.extend_from_slice(&self.cells);
    }

    /// Whether accent statistics were gathered.
    pub fn has_accents(&self) -> bool {
        !self.cell_accents.is_empty()
    }
}

/// Reusable state for [`Surface`] analysis.
#[derive(Debug, Default)]
pub struct SurfaceSampler {
    key: (usize, usize),
    horizontal: Vec<Vec<(usize, f64)>>,
    vertical: Vec<Vec<(usize, f64)>>,
    scratch: Vec<Rgb>,
    scratch_accents: Vec<RegionAccent>,
}

impl SurfaceSampler {
    /// Creates a sampler with empty scratch buffers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Analyzes a tightly packed row-major RGB888 frame into `surface`, reusing its buffers.
    /// Accent statistics are gathered only when `accents` is set.
    ///
    /// # Panics
    ///
    /// Panics if `frame` is shorter than `width * height * 3` bytes.
    pub fn sample_into(
        &mut self,
        frame: &[u8],
        width: usize,
        height: usize,
        accents: bool,
        surface: &mut Surface,
    ) {
        assert!(
            frame.len() >= width * height * 3,
            "frame has {} bytes, expected {}",
            frame.len(),
            width * height * 3
        );
        let geometry = SurfaceGeometry::of_frame(width, height);
        surface.geometry = geometry;
        let (columns, rows) = (geometry.columns, geometry.rows);
        let pixel = |x: usize, y: usize| {
            let offset = (y * width + x) * 3;
            [frame[offset], frame[offset + 1], frame[offset + 2]]
        };
        surface.cells.clear();
        surface.cell_accents.clear();
        if width == 2 * columns && height == 2 * rows {
            // Exact 2 × 2 area means.
            for y in 0..rows {
                for x in 0..columns {
                    let quad = [
                        pixel(2 * x, 2 * y),
                        pixel(2 * x + 1, 2 * y),
                        pixel(2 * x, 2 * y + 1),
                        pixel(2 * x + 1, 2 * y + 1),
                    ];
                    surface.cells.push(std::array::from_fn(|c| {
                        quad.iter().map(|rgb| f64::from(rgb[c])).sum::<f64>() / 4.0
                    }));
                    if accents {
                        let mut cell = RegionAccent::default();
                        for rgb in quad {
                            cell.add_scaled(&RegionAccent::of_pixel(rgb), 1.0);
                        }
                        surface.cell_accents.push(cell);
                    }
                }
            }
        } else {
            self.resample(frame, width, height, geometry, accents, surface);
        }
        summarize(surface);
    }

    /// Analyzes a frame into a new [`Surface`] (see [`SurfaceSampler::sample_into`]).
    pub fn sample(&mut self, frame: &[u8], width: usize, height: usize, accents: bool) -> Surface {
        let mut surface = Surface::default();
        self.sample_into(frame, width, height, accents, &mut surface);
        surface
    }

    /// General separable area resampling for frames whose sides are not twice the grid.
    fn resample(
        &mut self,
        frame: &[u8],
        width: usize,
        height: usize,
        geometry: SurfaceGeometry,
        accents: bool,
        surface: &mut Surface,
    ) {
        let (columns, rows) = (geometry.columns, geometry.rows);
        if self.key != (width, height) {
            let spans = |source: usize, cells: usize| -> Vec<Vec<(usize, f64)>> {
                (0..cells)
                    .map(|cell| {
                        cover(
                            cell as f64 / cells as f64,
                            (cell + 1) as f64 / cells as f64,
                            source,
                        )
                    })
                    .collect()
            };
            self.horizontal = spans(width, columns);
            self.vertical = spans(height, rows);
            self.key = (width, height);
        }
        // Horizontal pass into source rows × grid columns.
        self.scratch.clear();
        self.scratch_accents.clear();
        let pixels_per_cell = (width as f64 / columns as f64) * (height as f64 / rows as f64);
        for y in 0..height {
            for span in &self.horizontal {
                let mut sum = [0.0; 3];
                let mut accent = RegionAccent::default();
                for &(x, weight) in span {
                    let offset = (y * width + x) * 3;
                    let rgb = [frame[offset], frame[offset + 1], frame[offset + 2]];
                    for (c, total) in sum.iter_mut().enumerate() {
                        *total += f64::from(rgb[c]) * weight;
                    }
                    if accents {
                        accent.add_scaled(&RegionAccent::of_pixel(rgb), weight);
                    }
                }
                self.scratch.push(sum);
                if accents {
                    self.scratch_accents.push(accent);
                }
            }
        }
        for span in &self.vertical {
            for x in 0..columns {
                let mut sum = [0.0; 3];
                let mut accent = RegionAccent::default();
                for &(y, weight) in span {
                    let value = self.scratch[y * columns + x];
                    for (c, total) in sum.iter_mut().enumerate() {
                        *total += value[c] * weight;
                    }
                    if accents {
                        accent.add_scaled(&self.scratch_accents[y * columns + x], weight);
                    }
                }
                surface.cells.push(sum);
                if accents {
                    // Back to sums over the cell's pixel area.
                    let mut cell = RegionAccent::default();
                    cell.add_scaled(&accent, pixels_per_cell);
                    surface.cell_accents.push(cell);
                }
            }
        }
    }
}

/// Fills the row means, region colors and region accents of a surface from its cells.
fn summarize(surface: &mut Surface) {
    let geometry = surface.geometry;
    let (columns, rows) = (geometry.columns, geometry.rows);
    surface.row_means.clear();
    surface.row_means.extend(
        surface
            .cells
            .chunks_exact(columns)
            .map(|row| std::array::from_fn(|c| row.iter().map(|cell| cell[c]).sum::<f64>() / columns as f64)),
    );
    let thirds: [Vec<(usize, f64)>; 3] =
        std::array::from_fn(|section| overlaps(section as f64 / 3.0, (section + 1) as f64 / 3.0, columns));
    let has_accents = !surface.cell_accents.is_empty();
    let mut accents = AccentStats {
        band_count: geometry.bands,
        ..AccentStats::default()
    };
    let mut region = |low: f64, high: f64, band: Option<usize>| -> ColorBand {
        let ys = overlaps(low, high, rows);
        let totals: [[f64; 4]; 3] = std::array::from_fn(|section| {
            let mut total = [0.0; 4];
            let mut accent = RegionAccent::default();
            for &(y, wy) in &ys {
                for &(x, wx) in &thirds[section] {
                    let weight = wx * wy;
                    let cell = surface.cells[y * columns + x];
                    total[0] += cell[0] * weight;
                    total[1] += cell[1] * weight;
                    total[2] += cell[2] * weight;
                    total[3] += weight;
                    if has_accents {
                        accent.add_scaled(&surface.cell_accents[y * columns + x], weight);
                    }
                }
            }
            if has_accents {
                match band {
                    Some(band) => accents.bands[band][section] = accent,
                    None => accents.whole[section] = accent,
                }
            }
            total
        });
        ColorBand::from_totals(&totals)
    };
    let whole = region(0.0, 1.0, None);
    let bands = (0..geometry.bands)
        .map(|band| {
            let (low, high) = geometry.band_span(band);
            region(low, high, Some(band))
        })
        .collect();
    surface.regions = LightingData { whole, bands };
    surface.accents = accents;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_is_exact_and_mirror_symmetric() {
        let weights = overlaps(1.0 / 3.0, 2.0 / 3.0, 64);
        let total: f64 = weights.iter().map(|(_, weight)| weight).sum();
        assert!((total - 64.0 / 3.0).abs() < 1e-12);
        let mirrored = overlaps(1.0 - 2.0 / 3.0, 1.0 - 1.0 / 3.0, 64);
        for ((a, wa), (b, wb)) in weights.iter().zip(mirrored.iter().rev()) {
            assert_eq!(*a, 63 - *b);
            assert!((wa - wb).abs() < 1e-12);
        }
        assert!(overlaps(0.5, 0.5, 64).is_empty());
    }

    #[test]
    fn two_by_two_and_general_resampling_agree() {
        let (width, height) = (16, 8);
        let frame: Vec<u8> = (0..width * height * 3)
            .map(|i| u8::try_from(i % 251).expect("byte"))
            .collect();
        let mut sampler = SurfaceSampler::new();
        let fast = sampler.sample(&frame, width, height, true);
        let mut general = Surface::default();
        sampler.resample(&frame, width, height, fast.geometry, true, &mut general);
        for (a, b) in fast.cells.iter().zip(&general.cells) {
            for c in 0..3 {
                assert!((a[c] - b[c]).abs() < 1e-9);
            }
        }
        for (a, b) in fast.cell_accents.iter().zip(&general.cell_accents) {
            assert!((a.count - b.count).abs() < 1e-9 && (a.value - b.value).abs() < 1e-9);
        }
    }

    #[test]
    fn regions_are_area_means_over_the_complete_image() {
        // Left half black, right half white: the center third is exactly half white.
        let (width, height) = (128, 72);
        let mut frame = vec![0_u8; width * height * 3];
        for y in 0..height {
            for x in width / 2..width {
                frame[(y * width + x) * 3..(y * width + x) * 3 + 3].fill(240);
            }
        }
        let surface = SurfaceSampler::new().sample(&frame, width, height, false);
        assert_eq!(surface.geometry, SurfaceGeometry::capture());
        assert_eq!(surface.regions.bands.len(), 9);
        assert_eq!(surface.regions.whole.left, [0.0; 3]);
        assert!((surface.regions.whole.center[0] - 120.0).abs() < 1e-9);
        assert!((surface.regions.whole.right[0] - 240.0).abs() < 1e-9);
        assert!((surface.regions.whole.ambient[0] - 120.0).abs() < 1e-9);
        let mut palette = Vec::new();
        surface.palette_into(&mut palette);
        assert_eq!(palette.len(), surface.geometry.len());
        assert_eq!(
            surface.geometry.target(surface.geometry.cell_index(5, 7)),
            Some(SurfaceTarget::Cell { x: 5, y: 7 })
        );
    }
}
