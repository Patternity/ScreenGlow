//! The dark neon look of the editor.

use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

/// Canvas background around the room.
pub(crate) const CANVAS: Color32 = Color32::from_rgb(11, 14, 19);
/// Room floor.
pub(crate) const ROOM: Color32 = Color32::from_rgb(22, 28, 36);
/// Room outline.
pub(crate) const ROOM_EDGE: Color32 = Color32::from_rgb(74, 88, 104);
/// Active display and primary accent.
pub(crate) const ACCENT: Color32 = Color32::from_rgb(46, 230, 214);
/// Secondary neon accent.
pub(crate) const ACCENT_2: Color32 = Color32::from_rgb(255, 61, 203);
/// Inactive items.
pub(crate) const MUTED: Color32 = Color32::from_rgb(148, 161, 176);
/// Marker outlines.
pub(crate) const OUTLINE: Color32 = Color32::from_rgb(242, 245, 250);
/// Labels.
pub(crate) const TEXT: Color32 = Color32::from_rgb(214, 222, 232);
/// Errors.
pub(crate) const WARNING: Color32 = Color32::from_rgb(255, 164, 40);

/// Applies the dark neon visuals.
pub(crate) fn apply(context: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(15, 19, 26);
    visuals.window_fill = Color32::from_rgb(18, 23, 31);
    visuals.extreme_bg_color = Color32::from_rgb(9, 12, 16);
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.45);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.7));
    for widgets in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widgets.corner_radius = CornerRadius::same(6);
    }
    visuals.window_corner_radius = CornerRadius::same(10);
    // Always dark: a light system theme (common on Windows) must not switch styles.
    context.set_theme(egui::Theme::Dark);
    context.set_visuals_of(egui::Theme::Dark, visuals.clone());
    context.set_visuals_of(egui::Theme::Light, visuals);
}
