//! Colors and type: the neon canvas and the quieter look of the settings window.

use std::sync::Arc;

use eframe::egui::epaint::text::VariationCoords;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Stroke, TextStyle,
    Visuals,
};
use screenglow_core::scenario::Scenario;

/// Canvas background around the room.
pub(crate) const CANVAS: Color32 = Color32::from_rgb(6, 8, 13);
/// The floor of the room without any light.
pub(crate) const FLOOR: Color32 = Color32::from_rgb(11, 15, 22);
/// The walls of the room without any light.
pub(crate) const WALL: Color32 = Color32::from_rgb(86, 104, 130);
/// Letters and icons of the canvas that are not lit.
pub(crate) const UNLIT: Color32 = Color32::from_rgb(112, 127, 150);
/// The page list of the settings window.
pub(crate) const SIDEBAR: Color32 = Color32::from_rgb(11, 14, 19);
/// Recessed areas in forms.
pub(crate) const ROOM: Color32 = Color32::from_rgb(22, 28, 36);
/// Outlines in forms.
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

/// The neon color of a lighting mode: one family around the two ScreenGlow accents. Only the
/// active mode shows its color, so the canvas always has a single mood.
pub(crate) fn mood(mode: Option<Scenario>) -> Color32 {
    match mode {
        None | Some(Scenario::Cinema) => ACCENT,
        Some(Scenario::Gaming) => ACCENT_2,
        Some(Scenario::Music) => Color32::from_rgb(162, 108, 255),
        Some(Scenario::Focus) => Color32::from_rgb(255, 190, 120),
        Some(Scenario::Notifications) => Color32::from_rgb(255, 120, 92),
        Some(Scenario::Ambient) => Color32::from_rgb(92, 160, 255),
    }
}

/// The color of the second light in the background of a mode.
pub(crate) fn second_mood(mode: Option<Scenario>) -> Color32 {
    match mode {
        Some(Scenario::Gaming | Scenario::Ambient) => ACCENT,
        _ => ACCENT_2,
    }
}

/// Adds the canvas typeface: Jost, a variable font, at the weight that suits luminous letters.
fn add_fonts(context: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let jost = FontData::from_static(include_bytes!("../fonts/Jost-Variable.ttf")).tweak(FontTweak {
        coords: VariationCoords::new([(b"wght", 400.0)]),
        ..FontTweak::default()
    });
    fonts.font_data.insert("Jost".to_owned(), Arc::new(jost));
    // Symbols and scripts that Jost lacks come from the interface fonts.
    let mut family = vec!["Jost".to_owned()];
    family.extend(
        fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default(),
    );
    fonts.families.insert(crate::neon::display_family(), family);
    context.set_fonts(fonts);
}

/// Applies the dark visuals and the fonts.
pub(crate) fn apply(context: &egui::Context) {
    add_fonts(context);
    let mut visuals = Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(15, 19, 26);
    visuals.window_fill = Color32::from_rgb(18, 23, 31);
    visuals.extreme_bg_color = Color32::from_rgb(9, 12, 16);
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.45);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(178, 189, 203);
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
    context.all_styles_mut(|style| {
        // Explanations are read, not skimmed: the stock size of 9 points is too small for them.
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(11.5));
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(13.5));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(13.5));
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.spacing.slider_width = 170.0;
    });
    context.set_visuals_of(egui::Theme::Dark, visuals.clone());
    context.set_visuals_of(egui::Theme::Light, visuals);
}
