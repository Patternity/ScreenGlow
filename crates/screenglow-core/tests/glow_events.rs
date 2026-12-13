//! Glow Event point selection: physical ranges, sides, explicit masks and their conversions.
//!
//! The editor's Range Slider works on physical ranks (bottom to top along the fixture's main
//! axis) and stores a normalized `span:` mask; explicit `pixels:` masks stay exact. These
//! tests pin both against real baked geometry, including reversed hardware order.

use screenglow_core::geometry::device_zones;
use screenglow_core::masks::{MaskSpec, Masks, Side, pixel_indices, point_masks};
use screenglow_core::model::{Light, Screen, Shape};

fn masks_of(light: &Light, count: usize) -> Masks {
    point_masks(
        &device_zones(light, count),
        &Screen::new("DP-1", 3.0, 1.0, 1.6).axes(),
    )
}

fn vertical_bar(reverse: bool) -> Light {
    let mut light = Light::new("lamp", "Lamp", 3.0, 2.0);
    light.shape = Shape::VerticalLightBar;
    light.zone_count = 18;
    light.zone_reverse = reverse;
    light
}

fn select(masks: &Masks, mask: &MaskSpec) -> Vec<usize> {
    let mut selected = pixel_indices(Some(masks), mask, masks.len()).to_vec();
    selected.sort_unstable();
    selected
}

#[test]
fn physical_order_runs_bottom_to_top_for_either_hardware_order() {
    let normal = masks_of(&vertical_bar(false), 18);
    let reversed = masks_of(&vertical_bar(true), 18);
    assert_eq!(normal.physical_order(), (0..18).collect::<Vec<_>>());
    assert_eq!(reversed.physical_order(), (0..18).rev().collect::<Vec<_>>());
}

#[test]
fn top_two_bottom_two_center_and_whole_ranges() {
    for reverse in [false, true] {
        let masks = masks_of(&vertical_bar(reverse), 18);
        let order = masks.physical_order();
        let ranks = |first: usize, last: usize| {
            let mut indices: Vec<usize> = order[first..=last].to_vec();
            indices.sort_unstable();
            indices
        };
        let top = select(&masks, &MaskSpec::span_for_ranks(18, 16, 17));
        assert_eq!(top, ranks(16, 17), "reverse={reverse}");
        assert_eq!(
            top,
            select(&masks, &MaskSpec::Side(Side::Top)),
            "span equals the Top side"
        );
        let bottom = select(&masks, &MaskSpec::span_for_ranks(18, 0, 1));
        assert_eq!(bottom, select(&masks, &MaskSpec::Side(Side::Bottom)));
        assert_eq!(select(&masks, &MaskSpec::span_for_ranks(18, 6, 11)), ranks(6, 11));
        assert_eq!(select(&masks, &MaskSpec::span_for_ranks(18, 0, 17)).len(), 18);
        assert_eq!(select(&masks, &MaskSpec::span(0.0, 1.0)).len(), 18);
        assert_eq!(select(&masks, &MaskSpec::All).len(), 18);
    }
    let reversed = masks_of(&vertical_bar(true), 18);
    assert_eq!(select(&reversed, &MaskSpec::Side(Side::Top)), vec![0, 1]);
}

#[test]
fn single_point_selection_and_boundaries() {
    let masks = masks_of(&vertical_bar(false), 18);
    assert_eq!(select(&masks, &MaskSpec::span_for_ranks(18, 5, 5)), vec![5]);
    // A bound exactly at a point includes it; just past it excludes it.
    let at = 5.0 / 17.0;
    assert_eq!(select(&masks, &MaskSpec::span(at, at)), vec![5]);
    assert_eq!(select(&masks, &MaskSpec::span(at, 6.0 / 17.0)), vec![5, 6]);
    assert!(select(&masks, &MaskSpec::span(at + 0.001, 6.0 / 17.0 - 0.001)).is_empty());
    // Bounds outside [0, 1] clamp; reversed bounds are ordered.
    assert_eq!(select(&masks, &MaskSpec::span(1.5, -2.0)).len(), 18);
}

#[test]
fn spans_scale_across_native_point_counts() {
    let span = MaskSpec::span_for_ranks(18, 16, 17);
    let light = vertical_bar(false);
    let dense = masks_of(&light, 36);
    let sparse = masks_of(&light, 6);
    let selected_dense = select(&dense, &span);
    assert!(
        (3..=5).contains(&selected_dense.len()),
        "about the top ninth of 36 points: {selected_dense:?}"
    );
    assert!(selected_dense.iter().all(|&index| index >= 31));
    assert_eq!(select(&sparse, &span), vec![5], "the top point of six");
}

#[test]
fn matrix_and_custom_layouts_select_by_height() {
    let mut matrix = vertical_bar(false);
    matrix.shape = Shape::PixelMatrix;
    matrix.rows = 4;
    matrix.columns = 4;
    let masks = masks_of(&matrix, 16);
    // The top row of a 4×4 matrix: generated row 3, points 12..16.
    assert_eq!(select(&masks, &MaskSpec::span(0.9, 1.0)), vec![12, 13, 14, 15]);
    let mut custom = vertical_bar(false);
    custom.shape = Shape::Custom;
    custom.custom_points = vec![[0.0, 0.0, 0.5], [0.2, 0.0, 0.0], [0.4, 0.0, 1.0]];
    let masks = masks_of(&custom, 3);
    assert_eq!(masks.physical_order(), vec![1, 0, 2]);
    assert_eq!(select(&masks, &MaskSpec::span(0.4, 0.6)), vec![0]);
    // A flat horizontal bar uses its length as the axis.
    let mut horizontal = vertical_bar(false);
    horizontal.shape = Shape::HorizontalLightBar;
    let masks = masks_of(&horizontal, 18);
    assert_eq!(select(&masks, &MaskSpec::span_for_ranks(18, 0, 2)), vec![0, 1, 2]);
}

#[test]
fn masks_round_trip_through_their_text() {
    let span = MaskSpec::span_for_ranks(18, 16, 17);
    let text = span.to_text().expect("text");
    assert_eq!(text, "span:0.9118,1");
    assert_eq!(MaskSpec::parse(&text), span);
    for existing in ["All", "Top", "Bottom", "Left", "pixels:16,17", "pixels:0,1,5"] {
        assert_eq!(MaskSpec::parse(existing).to_text().as_deref(), Some(existing));
    }
    assert_eq!(MaskSpec::parse("span:0.2,0.4"), MaskSpec::span(0.2, 0.4));
    assert_eq!(MaskSpec::parse("span:x,0.4"), MaskSpec::Unknown);
    assert_eq!(MaskSpec::parse("span:nan,0.4"), MaskSpec::Unknown);
}

#[test]
fn existing_pixel_masks_keep_their_meaning() {
    let masks = masks_of(&vertical_bar(false), 18);
    assert_eq!(select(&masks, &MaskSpec::parse("pixels:16,17")), vec![16, 17]);
    // On a reversed bar the explicit indices stay hardware indices (the physical bottom).
    let reversed = masks_of(&vertical_bar(true), 18);
    assert_eq!(select(&reversed, &MaskSpec::parse("pixels:16,17")), vec![16, 17]);
    let order = reversed.physical_order();
    let ranks: Vec<usize> = [16, 17]
        .iter()
        .map(|index| order.iter().position(|item| item == index).expect("rank"))
        .collect();
    assert_eq!(
        ranks,
        vec![1, 0],
        "the editor shows them at the bottom of a reversed bar"
    );
}
