//! Calibration Mode: pick a test image, watch the expected light on the plan and the side
//! view, optionally send it to the lights, then return to the live source.
use std::collections::HashMap;

use eframe::egui::{
    self, ColorImage, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use screenglow_core::calibration::Pattern;
use screenglow_core::engine::CalibrationRequest;

use crate::theme;
use crate::widgets;

/// Seconds between refreshes of an animated pattern's preview image.
const PREVIEW_PERIOD: f64 = 0.1;

/// Calibration choices kept between frames, with cached preview images.
pub(crate) struct CalibrationPanel {
    pub(crate) pattern: Pattern,
    pub(crate) send_to_lights: bool,
    started: f64,
    previews: HashMap<Pattern, (egui::TextureHandle, f64)>,
}

impl std::fmt::Debug for CalibrationPanel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CalibrationPanel")
            .field("pattern", &self.pattern)
            .field("send_to_lights", &self.send_to_lights)
            .finish_non_exhaustive()
    }
}

impl Default for CalibrationPanel {
    fn default() -> Self {
        Self {
            pattern: Pattern::HorizontalBands,
            send_to_lights: false,
            started: 0.0,
            previews: HashMap::new(),
        }
    }
}

/// What the panel asks the application to do: `Some(None)` ends calibration.
pub(crate) type CalibrationChange = Option<Option<CalibrationRequest>>;

impl CalibrationPanel {
    pub(crate) fn request(&self) -> CalibrationRequest {
        CalibrationRequest {
            pattern: self.pattern,
            send_to_lights: self.send_to_lights,
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        active: Option<CalibrationRequest>,
        running: bool,
        has_display: bool,
    ) -> CalibrationChange {
        let mut change: CalibrationChange = None;
        widgets::section(ui, "Calibration");
        widgets::hint(
            ui,
            "Shows a test image on the active display's place in the room and runs it through the real \
             screen sampling and projection. Move lights on the plan and watch their colors follow.",
        );
        if !has_display {
            ui.label(RichText::new("Add a display to the room first.").color(theme::WARNING));
            return None;
        }
        let time = ui.input(|input| input.time);
        if active.is_none() {
            self.started = time;
        }
        egui::Grid::new("patterns")
            .num_columns(2)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                for (index, pattern) in Pattern::ALL.into_iter().enumerate() {
                    let selected = self.pattern == pattern;
                    ui.vertical(|ui| {
                        let moving = active.is_some_and(|request| request.pattern == pattern);
                        let response = self.pattern_swatch(ui, pattern, time, moving, selected);
                        let label = RichText::new(pattern.name()).small().color(if selected {
                            theme::ACCENT
                        } else {
                            theme::TEXT
                        });
                        let clicked = response.clicked()
                            | ui.add(egui::Label::new(label).sense(Sense::click())).clicked();
                        if clicked && !selected {
                            self.pattern = pattern;
                            if active.is_some() {
                                change = Some(Some(self.request()));
                            }
                        }
                    });
                    if index % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
        // An animated calibration repaints with the engine's preview updates (at most 15 Hz);
        // no extra repaint loop is needed here.
        ui.add_space(6.0);
        let send = ui.add_enabled(
            running,
            egui::Checkbox::new(&mut self.send_to_lights, "Send calibration colors to the lights"),
        );
        if send.changed() && active.is_some() {
            change = Some(Some(self.request()));
        }
        if !running {
            widgets::hint(
                ui,
                "Lighting is stopped: the preview shows the expected colors; start lighting to send them.",
            );
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if active.is_some() {
                let finish = egui::Button::new(RichText::new("Finish calibration").strong())
                    .fill(theme::ACCENT_2.gamma_multiply(0.5));
                if ui.add(finish).clicked() {
                    change = Some(None);
                }
                ui.label(RichText::new("Calibration active").color(theme::ACCENT));
            } else {
                let start = egui::Button::new(RichText::new("Start calibration").strong())
                    .fill(theme::ACCENT.gamma_multiply(0.45));
                if ui.add(start).clicked() {
                    self.started = time;
                    change = Some(Some(self.request()));
                }
            }
        });
        widgets::hint(
            ui,
            "Calibration is never saved: finishing returns to the current lighting source and its live colors.",
        );
        change
    }
}

impl CalibrationPanel {
    /// A small cached rendering of a pattern; an animated pattern refreshes at most every
    /// [`PREVIEW_PERIOD`] and only while it is the running calibration.
    fn pattern_swatch(
        &mut self,
        ui: &mut Ui,
        pattern: Pattern,
        time: f64,
        moving: bool,
        selected: bool,
    ) -> egui::Response {
        const COLUMNS: usize = 64;
        const ROWS: usize = 36;
        let elapsed = if moving { time - self.started } else { 0.0 };
        let stale = self.previews.get(&pattern).is_none_or(|(_, rendered)| {
            moving && pattern.is_animated() && (elapsed - rendered).abs() >= PREVIEW_PERIOD
        });
        if stale {
            let mut rgb = vec![0_u8; COLUMNS * ROWS * 3];
            pattern.render(elapsed, COLUMNS, ROWS, &mut rgb);
            let image = ColorImage::from_rgb([COLUMNS, ROWS], &rgb);
            if let Some((texture, rendered)) = self.previews.get_mut(&pattern) {
                texture.set(image, egui::TextureOptions::NEAREST);
                *rendered = elapsed;
            } else {
                let texture = ui.ctx().load_texture(
                    format!("pattern-{pattern:?}"),
                    image,
                    egui::TextureOptions::NEAREST,
                );
                self.previews.insert(pattern, (texture, elapsed));
            }
        }
        let size = Vec2::new(128.0, 72.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let painter = ui.painter_at(rect);
        if let Some((texture, _)) = self.previews.get(&pattern) {
            painter.image(
                texture.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        let stroke = if selected {
            Stroke::new(2.5, theme::ACCENT)
        } else if response.hovered() {
            Stroke::new(1.5, theme::OUTLINE)
        } else {
            Stroke::new(1.0, theme::ROOM_EDGE)
        };
        painter.rect_stroke(rect, CornerRadius::same(4), stroke, StrokeKind::Inside);
        response
    }
}
