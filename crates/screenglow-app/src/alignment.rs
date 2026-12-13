//! Placement and alignment of fixtures relative to a display.
//!
//! New objects get a starting geometry in which a vertical fixture's light range matches the
//! display's vertical span. Explicit actions realign existing fixtures; nothing here runs on
//! its own, so manually configured geometry is never changed behind the user's back.

use screenglow_core::geometry::default_zones;
use screenglow_core::model::{Light, Room, Screen, Shape, VerticalFit};

/// Height of a desk surface in room units (meters); new displays stand on it.
pub(crate) const DESK_HEIGHT: f64 = 0.75;
/// Gap between a display edge and a fixture placed beside it.
const SIDE_GAP: f64 = 0.25;

/// Center height for a new display of `screen`'s size standing on a desk.
pub(crate) fn desk_center(screen: &Screen) -> f64 {
    DESK_HEIGHT + screen.height() / 2.0
}

/// The vertical center of a fixture's points.
fn vertical_center(light: &Light) -> f64 {
    let zones = default_zones(light);
    if zones.is_empty() {
        return light.z;
    }
    let low = zones.iter().map(|zone| zone.z).fold(f64::INFINITY, f64::min);
    let high = zones.iter().map(|zone| zone.z).fold(f64::NEG_INFINITY, f64::max);
    f64::midpoint(low, high)
}

/// Moves the fixture vertically so that its center matches the display's center height.
pub(crate) fn align_with_display_height(light: &mut Light, screen: &Screen) {
    light.z += screen.z - vertical_center(light);
}

/// Moves the fixture sideways onto the display's center line, keeping its depth and height.
pub(crate) fn center_on_display(light: &mut Light, screen: &Screen) {
    let axes = screen.axes();
    let depth = (light.x - screen.x) * axes.forward[0] + (light.y - screen.y) * axes.forward[1];
    light.x = screen.x + axes.forward[0] * depth;
    light.y = screen.y + axes.forward[1] * depth;
}

/// Maps the fixture's vertical extent onto the display span without changing its size.
pub(crate) fn match_display_span(light: &mut Light, enabled: bool) {
    light.vertical_fit = if enabled {
        VerticalFit::Display
    } else {
        VerticalFit::Physical
    };
}

/// Restores the starting alignment: centered on the display height, span matched.
pub(crate) fn reset_alignment(light: &mut Light, screen: &Screen) {
    light.pitch = 0.0;
    align_with_display_height(light, screen);
    match_display_span(light, true);
}

/// A new physical fixture placed beside `screen` with the starting alignment.
///
/// Multi-point devices start as a vertical light bar whose real size is unknown: its layout
/// height is the display height and its light range is matched to the display span, so the
/// top of the image lights the top of the bar from the first frame. Single-color devices are
/// a single point at the display's center height.
pub(crate) fn place_new_fixture(light: &mut Light, points: u32, screen: Option<&Screen>, room: &Room) {
    light.zone_count = points.max(1);
    light.shape = if points > 1 {
        Shape::VerticalLightBar
    } else {
        Shape::SinglePoint
    };
    let Some(screen) = screen else {
        light.z = DESK_HEIGHT + 0.4;
        light.vertical_fit = VerticalFit::Display;
        return;
    };
    light.pixel_height = screen.height();
    light.vertical_fit = VerticalFit::Display;
    let axes = screen.axes();
    let taken = room.lights.len();
    let side = if taken.is_multiple_of(2) { 1.0 } else { -1.0 };
    let offset = screen.width / 2.0 + SIDE_GAP + 0.15 * (taken / 2) as f64;
    light.x = (screen.x + axes.right[0] * offset * side + axes.forward[0] * 0.05).clamp(0.0, room.width);
    light.y = (screen.y + axes.right[1] * offset * side + axes.forward[1] * 0.05).clamp(0.0, room.height);
    align_with_display_height(light, screen);
}

/// A new virtual source in front of `screen`, at the display's center height.
pub(crate) fn place_new_virtual(light: &mut Light, screen: Option<&Screen>, room: &Room) {
    light.shape = Shape::SinglePoint;
    light.zone_count = 1;
    let Some(screen) = screen else {
        light.z = DESK_HEIGHT + 0.4;
        return;
    };
    let axes = screen.axes();
    let lateral = (room.lights.len() % 3) as f64 - 1.0;
    light.x = (screen.x + axes.forward[0] * 1.2 + axes.right[0] * lateral * screen.width / 2.0)
        .clamp(0.0, room.width);
    light.y = (screen.y + axes.forward[1] * 1.2 + axes.right[1] * lateral * screen.width / 2.0)
        .clamp(0.0, room.height);
    light.z = screen.z;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Screen {
        let mut screen = Screen::new("DP-1", 3.0, 1.0, 1.6);
        screen.z = 1.2;
        screen
    }

    #[test]
    fn new_fixture_matches_the_display_span() {
        let room = Room::default();
        let mut light = Light::new("a", "A", 0.0, 0.0);
        place_new_fixture(&mut light, 18, Some(&screen()), &room);
        assert_eq!(light.shape, Shape::VerticalLightBar);
        assert_eq!(light.vertical_fit, VerticalFit::Display);
        assert!((light.z - 1.2).abs() < 1e-12);
        assert!((light.pixel_height - screen().height()).abs() < 1e-12);
        assert!(light.x > 3.8, "placed beside the right edge: {}", light.x);
        let mut single = Light::new("b", "B", 0.0, 0.0);
        place_new_fixture(&mut single, 1, Some(&screen()), &room);
        assert_eq!(single.shape, Shape::SinglePoint);
    }

    #[test]
    fn alignment_actions_change_only_what_they_name() {
        let mut light = Light::new("a", "A", 4.5, 3.0);
        light.shape = Shape::VerticalLightBar;
        light.zone_count = 18;
        light.pixel_height = 0.5;
        light.z = 0.3;
        let before = light.clone();
        align_with_display_height(&mut light, &screen());
        assert!((light.z - 1.2).abs() < 1e-12);
        assert_eq!(
            (light.x, light.y, light.pixel_height),
            (before.x, before.y, before.pixel_height)
        );
        center_on_display(&mut light, &screen());
        assert!((light.x - 3.0).abs() < 1e-12 && (light.y - 3.0).abs() < 1e-12);
        assert!((light.z - 1.2).abs() < 1e-12);
        match_display_span(&mut light, true);
        assert_eq!(light.vertical_fit, VerticalFit::Display);
        assert!((light.pixel_height - 0.5).abs() < 1e-12, "physical size kept");
        light.pitch = 30.0;
        light.z = 2.0;
        reset_alignment(&mut light, &screen());
        assert_eq!(light.pitch, 0.0);
        assert!((light.z - 1.2).abs() < 1e-12);
    }

    #[test]
    fn custom_layouts_align_by_their_point_center() {
        let mut light = Light::new("a", "A", 1.0, 1.0);
        light.shape = Shape::Custom;
        light.custom_points = vec![[0.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        align_with_display_height(&mut light, &screen());
        assert!((light.z - 0.7).abs() < 1e-12, "{}", light.z);
    }
}
