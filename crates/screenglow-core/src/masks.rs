//! Pixel masks: geometric sides baked from room axes, and explicit hardware index lists.
//!
//! Masks are resolved from world coordinates, never from the assumption that hardware
//! indices run top to bottom: `Top` on a reversed bar selects its first indices.
//!
//! A `span:LOW,HIGH` mask selects a normalized physical range along the fixture's main
//! axis (0 at the bottom or start, 1 at the top or end), so the same zone works for any
//! native point count and for reversed hardware order. `pixels:` lists stay exact.

use std::cmp::Ordering;
use std::ops::Range;

use crate::geometry::Zone;
use crate::model::Axes;

/// A geometric side of a fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    /// Lowest world Z (or the low end of a flat fixture's widest axis).
    Bottom,
    /// Highest world Z.
    Top,
    /// Lowest projection on the display's right vector.
    Left,
    /// Highest projection on the display's right vector.
    Right,
    /// Lowest projection on the display's forward vector.
    Back,
    /// Highest projection on the display's forward vector.
    Front,
}

impl Side {
    /// All sides in the order the reference bakes them.
    pub const ALL: [Side; 6] = [
        Side::Bottom,
        Side::Top,
        Side::Left,
        Side::Right,
        Side::Back,
        Side::Front,
    ];

    /// The mask name.
    pub fn as_str(self) -> &'static str {
        match self {
            Side::Bottom => "Bottom",
            Side::Top => "Top",
            Side::Left => "Left",
            Side::Right => "Right",
            Side::Back => "Back",
            Side::Front => "Front",
        }
    }

    fn slot(self) -> usize {
        match self {
            Side::Bottom => 0,
            Side::Top => 1,
            Side::Left => 2,
            Side::Right => 3,
            Side::Back => 4,
            Side::Front => 5,
        }
    }
}

/// A parsed mask expression.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MaskSpec {
    /// Every point.
    #[default]
    All,
    /// A geometric side.
    Side(Side),
    /// Explicit zero-based hardware indices, sorted and deduplicated.
    Pixels(Vec<u64>),
    /// An inclusive normalized physical range along the main axis, in 1/10000 steps.
    Span {
        /// Lower bound (0 = bottom or start).
        low: u16,
        /// Upper bound (10000 = top or end).
        high: u16,
    },
    /// Anything else, which selects nothing.
    Unknown,
}

impl MaskSpec {
    /// Steps of a [`MaskSpec::Span`] bound per unit.
    pub const SPAN_STEPS: u16 = 10_000;

    /// A span from normalized bounds, clamped to [0, 1] and ordered.
    pub fn span(low: f64, high: f64) -> Self {
        let step = |value: f64| {
            let value = if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                0.0
            };
            crate::numeric::index_from_f64((value * f64::from(Self::SPAN_STEPS)).round())
                .try_into()
                .unwrap_or(Self::SPAN_STEPS)
        };
        let (low, high) = (step(low), step(high));
        MaskSpec::Span {
            low: low.min(high),
            high: low.max(high),
        }
    }

    /// The span covering physical ranks `first..=last` of `count` points, padded by half a
    /// step on each side so that boundaries fall between points.
    pub fn span_for_ranks(count: usize, first: usize, last: usize) -> Self {
        if count < 2 {
            return MaskSpec::All;
        }
        let steps = (count - 1) as f64;
        let (first, last) = (first.min(last), first.max(last).min(count - 1));
        MaskSpec::span((first as f64 - 0.5) / steps, (last as f64 + 0.5) / steps)
    }

    /// The stored text of the mask; `Unknown` has no canonical text and returns `None`.
    pub fn to_text(&self) -> Option<String> {
        Some(match self {
            MaskSpec::All => "All".to_owned(),
            MaskSpec::Side(side) => side.as_str().to_owned(),
            MaskSpec::Pixels(indices) => {
                let list: Vec<String> = indices.iter().map(u64::to_string).collect();
                format!("pixels:{}", list.join(","))
            }
            MaskSpec::Span { low, high } => {
                let format = |value: u16| {
                    let text = format!("{:.4}", f64::from(value) / f64::from(Self::SPAN_STEPS));
                    text.trim_end_matches('0').trim_end_matches('.').to_owned()
                };
                format!("span:{},{}", format(*low), format(*high))
            }
            MaskSpec::Unknown => return None,
        })
    }

    /// Parses `All`, a side name, `span:LOW,HIGH`, or `pixels:` followed by comma-separated
    /// decimal indices.
    ///
    /// Entries that are not plain decimal digits are ignored, as in the reference.
    pub fn parse(text: &str) -> Self {
        if text == "All" {
            return MaskSpec::All;
        }
        if let Some(side) = Side::ALL.into_iter().find(|side| side.as_str() == text) {
            return MaskSpec::Side(side);
        }
        if let Some(list) = text.strip_prefix("pixels:") {
            let mut indices: Vec<u64> = list
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty() && item.bytes().all(|b| b.is_ascii_digit()))
                .map(|item| item.parse().unwrap_or(u64::MAX))
                .collect();
            indices.sort_unstable();
            indices.dedup();
            return MaskSpec::Pixels(indices);
        }
        if let Some(range) = text.strip_prefix("span:")
            && let Some((low, high)) = range.split_once(',')
            && let (Ok(low), Ok(high)) = (low.trim().parse::<f64>(), high.trim().parse::<f64>())
            && low.is_finite()
            && high.is_finite()
        {
            return MaskSpec::span(low, high);
        }
        MaskSpec::Unknown
    }
}

/// Geometric masks of one placed layout.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Masks {
    count: usize,
    sides: [Option<Vec<usize>>; 6],
    positions: Option<Vec<f64>>,
}

impl Masks {
    /// Number of points in the layout.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether the layout has no points.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The indices of a side, if the geometry defines it.
    pub fn side(&self, side: Side) -> Option<&[usize]> {
        self.sides[side.slot()].as_deref()
    }

    /// Normalized positions along the main axis per hardware index (0 bottom/start,
    /// 1 top/end), if the layout has an extent.
    pub fn positions(&self) -> Option<&[f64]> {
        self.positions.as_deref()
    }

    /// Hardware indices in physical order from bottom (or start) to top (or end).
    ///
    /// Ties keep hardware order; a layout without an extent keeps hardware order.
    pub fn physical_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.count).collect();
        if let Some(positions) = &self.positions {
            order.sort_by(|&a, &b| positions[a].total_cmp(&positions[b]));
        }
        order
    }
}

/// Bakes side masks from world coordinates and the active display's axes.
///
/// Each side keeps `min(2, n - 1)` indices. A flat fixture (no Z extent) exposes Top and
/// Bottom along its widest horizontal dimension; degenerate axes have no mask.
pub fn point_masks(zones: &[Zone], axes: &Axes) -> Masks {
    let count = zones.len();
    let mut masks = Masks {
        count,
        sides: Default::default(),
        positions: None,
    };
    if count < 2 {
        return masks;
    }
    let spread = |values: &[f64]| {
        let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let min = values.iter().copied().fold(f64::INFINITY, f64::min);
        max - min
    };
    let Axes { right, forward } = *axes;
    let axes_values: [(Side, Side, Vec<f64>); 3] = [
        (Side::Bottom, Side::Top, zones.iter().map(|p| p.z).collect()),
        (
            Side::Left,
            Side::Right,
            zones.iter().map(|p| p.x * right[0] + p.y * right[1]).collect(),
        ),
        (
            Side::Back,
            Side::Front,
            zones
                .iter()
                .map(|p| p.x * forward[0] + p.y * forward[1])
                .collect(),
        ),
    ];
    for (low, high, mut values) in axes_values {
        if spread(&values) < 1e-8 {
            if low != Side::Bottom {
                continue;
            }
            let xs: Vec<f64> = zones.iter().map(|p| p.x).collect();
            let ys: Vec<f64> = zones.iter().map(|p| p.y).collect();
            values = if spread(&xs) >= spread(&ys) { xs } else { ys };
        }
        if spread(&values) < 1e-8 {
            continue;
        }
        let mut order: Vec<usize> = (0..count).collect();
        // Python's stable sort treats -0.0 and 0.0 (and incomparable values) as equal.
        order.sort_by(|&a, &b| values[a].partial_cmp(&values[b]).unwrap_or(Ordering::Equal));
        let keep = 2.min(count - 1);
        masks.sides[low.slot()] = Some(order[..keep].to_vec());
        masks.sides[high.slot()] = Some(order[count - keep..].to_vec());
        if low == Side::Bottom {
            let min = values.iter().copied().fold(f64::INFINITY, f64::min);
            let extent = spread(&values);
            masks.positions = Some(values.iter().map(|value| (value - min) / extent).collect());
        }
    }
    masks
}

/// The indices a mask selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection<'a> {
    /// A contiguous range.
    Range(Range<usize>),
    /// A baked side list.
    List(&'a [usize]),
    /// An explicit index list bounded by the frame length.
    Owned(Vec<usize>),
}

impl Selection<'_> {
    /// Selects nothing.
    pub const EMPTY: Selection<'static> = Selection::Range(0..0);

    /// Whether `index` is selected.
    pub fn contains(&self, index: usize) -> bool {
        match self {
            Selection::Range(range) => range.contains(&index),
            Selection::List(list) => list.contains(&index),
            Selection::Owned(list) => list.contains(&index),
        }
    }

    /// The selected indices in mask order.
    pub fn to_vec(&self) -> Vec<usize> {
        match self {
            Selection::Range(range) => range.clone().collect(),
            Selection::List(list) => list.to_vec(),
            Selection::Owned(list) => list.clone(),
        }
    }

    /// Calls `visit` for each selected index in mask order.
    pub fn for_each(&self, mut visit: impl FnMut(usize)) {
        match self {
            Selection::Range(range) => range.clone().for_each(visit),
            Selection::List(list) => list.iter().for_each(|&index| visit(index)),
            Selection::Owned(list) => list.iter().for_each(|&index| visit(index)),
        }
    }
}

/// Resolves a mask against a layout's baked sides and a frame of `length` points.
///
/// A missing Top mask on a multi-point frame falls back to the last up-to-two indices,
/// always preserving the first point.
pub fn pixel_indices<'a>(masks: Option<&'a Masks>, mask: &MaskSpec, length: usize) -> Selection<'a> {
    match mask {
        MaskSpec::All => Selection::Range(0..length),
        MaskSpec::Side(side) => {
            if let Some(list) = masks.and_then(|masks| masks.side(*side)) {
                Selection::List(list)
            } else if *side == Side::Top && length > 1 {
                Selection::Range(length.saturating_sub(2).max(1)..length)
            } else {
                Selection::EMPTY
            }
        }
        MaskSpec::Pixels(indices) => Selection::Owned(
            indices
                .iter()
                .filter_map(|&index| usize::try_from(index).ok())
                .filter(|&index| index < length)
                .collect(),
        ),
        MaskSpec::Span { low, high } => {
            // Bounds are stored rounded to 1/10000; a point within half a step of a bound
            // rounds onto it, so both bounds are inclusive.
            let steps = f64::from(MaskSpec::SPAN_STEPS);
            let tolerance = 0.5 / steps + 1e-12;
            let (low, high) = (
                f64::from(*low) / steps - tolerance,
                f64::from(*high) / steps + tolerance,
            );
            let selected = |position: f64| low <= position && position <= high;
            let positions = masks
                .and_then(Masks::positions)
                .filter(|list| list.len() == length);
            Selection::Owned(match positions {
                Some(positions) => (0..length).filter(|&index| selected(positions[index])).collect(),
                None if length > 1 => (0..length)
                    .filter(|&index| selected(index as f64 / (length - 1) as f64))
                    .collect(),
                None => (0..length).filter(|_| selected(0.5)).collect(),
            })
        }
        MaskSpec::Unknown => Selection::EMPTY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pixels_keeps_sorted_unique_decimal_entries() {
        assert_eq!(
            MaskSpec::parse("pixels:5,1,1,99,-2, 3 ,x"),
            MaskSpec::Pixels(vec![1, 3, 5, 99])
        );
        let selection = pixel_indices(None, &MaskSpec::parse("pixels:5,1,1,99,-2"), 6);
        assert_eq!(selection.to_vec(), vec![1, 5]);
        assert_eq!(
            pixel_indices(None, &MaskSpec::parse("Top"), 6).to_vec(),
            vec![4, 5]
        );
        assert_eq!(pixel_indices(None, &MaskSpec::parse("Top"), 2).to_vec(), vec![1]);
        assert_eq!(
            pixel_indices(None, &MaskSpec::parse("Top"), 1).to_vec(),
            Vec::<usize>::new()
        );
        assert_eq!(
            pixel_indices(None, &MaskSpec::parse("Bogus"), 4),
            Selection::EMPTY
        );
    }
}
