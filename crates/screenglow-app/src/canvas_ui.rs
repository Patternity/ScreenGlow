//! The controls inside the canvas: modes, power, brightness, view and status.
//!
//! They are drawn as light in the room, not as a toolbar. Each one is an ordinary egui widget
//! underneath: it takes keyboard focus, has an accessible name, and reports clicks at once; only
//! its appearance is animated.
#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "percentages, animation phases and small positive counts are drawn as f32"
)]

use eframe::egui::{
    self, Color32, Galley, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2,
};
use screenglow_core::engine::Command;
use screenglow_core::engine::backend::{LinkState, LinkStatus};
use screenglow_core::scenario::Scenario;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

use crate::app::{Dialog, MESSAGE_TIME, ScreenGlowApp};
use crate::names::{light_title, shorten};
use crate::neon::{Lettering, Neon, light, mix};
use crate::room::{Look, Selection, stage};
use crate::settings_window::{Page, SettingsWindow};
use crate::theme;

/// Seconds until a newly chosen mode glows at full strength. The mode itself changes at once.
const MODE_FADE: f32 = 0.35;
/// Seconds in which the room lights up or goes dark.
const LIGHTING_FADE: f32 = 0.8;
/// Seconds of one slow pulse of lit controls.
const PULSE: f64 = 5.5;
/// Steps of the canvas zoom buttons and its limits.
const ZOOM_STEP: f32 = 1.25;
const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 0.4..=8.0;

/// A number between 0 and 1 that follows `on` smoothly.
fn fade(ui: &Ui, response: &Response, what: &str, on: bool, seconds: f32) -> f32 {
    ui.ctx().animate_bool_with_time_and_easing(
        response.id.with(what),
        on,
        seconds,
        egui::emath::easing::cubic_out,
    )
}

/// A color that follows `target` smoothly.
fn fade_color(context: &egui::Context, id: egui::Id, target: Color32, seconds: f32) -> Color32 {
    let channel = |index: usize| {
        let value = f32::from(target.to_array()[index]);
        context
            .animate_value_with_time(id.with(index), value, seconds)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(channel(0), channel(1), channel(2))
}

/// How a control reacts to the pointer and the keyboard, as strengths between 0 and 1.
#[derive(Debug, Clone, Copy)]
struct Attention {
    hover: f32,
    pressed: bool,
}

impl Attention {
    fn of(ui: &Ui, response: &Response) -> Self {
        Self {
            hover: fade(
                ui,
                response,
                "hover",
                response.hovered() || response.has_focus(),
                0.16,
            ),
            pressed: response.is_pointer_button_down_on(),
        }
    }

    /// The color of something unlit that reacts to the pointer.
    fn unlit(self) -> Color32 {
        if self.pressed {
            Color32::WHITE
        } else {
            mix(theme::UNLIT, Color32::from_rgb(232, 240, 250), self.hover)
        }
    }
}

/// The identity of a canvas control, the same in every frame and layout.
pub(crate) fn control_id(name: &str) -> egui::Id {
    egui::Id::unique(("canvas", name))
}

/// A clickable area with an accessible name; it shows keyboard focus as a thin frame.
fn control(ui: &Ui, name: &str, rect: Rect, label: &str) -> Response {
    let response = ui.interact(rect, control_id(name), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if response.has_focus() {
        focus_frame(ui, rect);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn focus_frame(ui: &Ui, rect: Rect) {
    let stroke = Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.6));
    ui.painter()
        .rect_stroke(rect, 8.0, stroke, egui::StrokeKind::Inside);
}

// ----- line icons ---------------------------------------------------------------------------

/// The strokes of an icon around the origin, about one unit in radius; `true` closes a stroke.
type Strokes = Vec<(Vec<Pos2>, bool)>;

fn arc(center: Pos2, radius: f32, from: f32, sweep: f32) -> Vec<Pos2> {
    const STEPS: usize = 48;
    (0..=STEPS)
        .map(|step| center + Vec2::angled(from + sweep * step as f32 / STEPS as f32) * radius)
        .collect()
}

fn circle(radius: f32) -> (Vec<Pos2>, bool) {
    let mut points = arc(Pos2::ZERO, radius, 0.0, TAU);
    points.pop();
    (points, true)
}

fn gear() -> Strokes {
    const TEETH: usize = 8;
    let mut outline = Vec::with_capacity(4 * TEETH);
    for tooth in 0..TEETH {
        let middle = TAU * tooth as f32 / TEETH as f32;
        for (angle, radius) in [(-0.27, 0.76), (-0.17, 1.0), (0.17, 1.0), (0.27, 0.76)] {
            outline.push(Pos2::ZERO + Vec2::angled(middle + angle) * radius);
        }
    }
    vec![(outline, true), circle(0.36)]
}

fn minus() -> Strokes {
    vec![(vec![pos2(-0.8, 0.0), pos2(0.8, 0.0)], false)]
}

fn plus() -> Strokes {
    let mut strokes = minus();
    strokes.push((vec![pos2(0.0, -0.8), pos2(0.0, 0.8)], false));
    strokes
}

/// Four corners of a frame: fit the room in the view.
fn corners() -> Strokes {
    [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .into_iter()
        .map(|(x, y): (f32, f32)| {
            let (outer, inner) = (0.92, 0.4);
            let bracket = vec![
                pos2(x * inner, y * outer),
                pos2(x * outer, y * outer),
                pos2(x * outer, y * inner),
            ];
            (bracket, false)
        })
        .collect()
}

fn eye() -> Strokes {
    let lid = |side: f32| -> Vec<Pos2> {
        (0..=16)
            .map(|step| {
                let x = step as f32 / 8.0 - 1.0;
                pos2(x * 1.15, side * 0.68 * (1.0 - x * x))
            })
            .collect()
    };
    vec![(lid(-1.0), false), (lid(1.0), false), circle(0.30)]
}

fn power() -> Strokes {
    let gap = 40.0_f32.to_radians();
    vec![
        (arc(Pos2::ZERO, 0.86, -FRAC_PI_2 + gap, TAU - 2.0 * gap), false),
        (vec![pos2(0.0, -1.0), pos2(0.0, -0.2)], false),
    ]
}

fn cross() -> Strokes {
    vec![
        (vec![pos2(-0.66, -0.66), pos2(0.66, 0.66)], false),
        (vec![pos2(-0.66, 0.66), pos2(0.66, -0.66)], false),
    ]
}

/// What a small button next to an object in the room does.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ObjectIcon {
    Power,
    Settings,
    Remove,
}

/// A button of the small menu next to an object in the room.
pub(crate) fn object_button(ui: &mut Ui, look: Look<'_>, icon: ObjectIcon, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if response.has_focus() {
        focus_frame(ui, rect);
    }
    let attention = Attention::of(ui, &response);
    let (strokes, accent) = match icon {
        ObjectIcon::Power => (power(), look.accent),
        ObjectIcon::Settings => (gear(), look.accent),
        ObjectIcon::Remove => (cross(), theme::WARNING),
    };
    IconPaint {
        center: rect.center(),
        radius: 8.5,
        turn: 0.0,
        color: attention.unlit(),
        glow: light(accent, 0.6 * attention.hover),
    }
    .paint(ui.painter(), look.neon, &strokes);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

/// Paints an icon as thin luminous lines.
#[derive(Debug, Clone, Copy)]
struct IconPaint {
    center: Pos2,
    radius: f32,
    turn: f32,
    color: Color32,
    glow: Color32,
}

impl IconPaint {
    fn paint(self, painter: &Painter, neon: &Neon, strokes: &Strokes) {
        neon.disc(painter, self.center, self.radius * 2.6, self.glow);
        let turn = egui::emath::Rot2::from_angle(self.turn);
        for (stroke, closed) in strokes {
            let points: Vec<Pos2> = stroke
                .iter()
                .map(|point| self.center + turn * (point.to_vec2() * self.radius))
                .collect();
            let line = Stroke::new(1.5, self.color);
            painter.add(if *closed {
                Shape::closed_line(points, line)
            } else {
                Shape::line(points, line)
            });
        }
    }
}

// ----- lettering ----------------------------------------------------------------------------

/// Text of the canvas laid out and ready to be placed.
struct Sign<'a> {
    lettering: Lettering<'a>,
    galley: Arc<Galley>,
}

impl<'a> Sign<'a> {
    fn new(painter: &Painter, text: &'a str, size: f32, spacing: f32) -> Self {
        let lettering = Lettering { text, size, spacing };
        let galley = lettering.layout(painter);
        Self { lettering, galley }
    }

    /// The size of the visible letters: the space after the last one does not count.
    fn size(&self) -> Vec2 {
        self.galley.size() - vec2(self.lettering.spacing, 0.0)
    }

    fn paint(&self, painter: &Painter, neon: &Neon, position: Pos2, color: Color32, glow: Color32) {
        neon.halo(painter, position, &self.lettering, &self.galley, glow);
        painter.galley(position, Arc::clone(&self.galley), color);
    }

    fn paint_centered(&self, painter: &Painter, neon: &Neon, center: Pos2, color: Color32, glow: Color32) {
        self.paint(painter, neon, center - self.size() / 2.0, color, glow);
    }
}

/// Where the controls along one side of the room are placed.
#[derive(Debug, Clone, Copy)]
struct Places {
    canvas: Rect,
    /// Height of the modes and the gear.
    top: f32,
    /// Height of the view controls and the status.
    bottom: f32,
    power: Pos2,
    power_radius: f32,
}

impl Places {
    fn new(canvas: Rect) -> Self {
        let room = stage(canvas);
        let wide = room.left() - canvas.left() > 130.0;
        Self {
            canvas,
            top: canvas.top() + if canvas.height() >= 640.0 { 44.0 } else { 36.0 },
            bottom: canvas.bottom() - 30.0,
            power: pos2(
                canvas.left() + (room.left() - canvas.left()) / 2.0 + 2.0,
                room.center().y - 34.0,
            ),
            power_radius: if wide { 30.0 } else { 25.0 },
        }
    }
}

impl ScreenGlowApp {
    /// How the canvas looks now: the color of the mode and how far the light is faded in.
    pub(crate) fn look<'a>(&self, context: &egui::Context, neon: &'a Neon) -> Look<'a> {
        let mode = self.settings.scenarios.active();
        let shining = |what: &str, on: bool| {
            context.animate_bool_with_time_and_easing(
                egui::Id::unique(("shining", what)),
                on,
                LIGHTING_FADE,
                egui::emath::easing::cubic_in_out,
            )
        };
        Look {
            neon,
            accent: fade_color(context, egui::Id::unique("accent"), theme::mood(mode), MODE_FADE),
            second: fade_color(
                context,
                egui::Id::unique("second"),
                theme::second_mood(mode),
                MODE_FADE,
            ),
            power: shining("engine", self.view.running),
            // A calibration shows its colors on the plan even while the engine is stopped.
            lit: shining("room", self.view.running || self.view.calibration.is_some()),
            time: context.input(|input| input.time),
        }
    }

    /// Draws all controls over the room plan in `canvas`.
    pub(crate) fn canvas_controls(&mut self, ui: &mut Ui, canvas: Rect, look: Look<'_>, native: bool) {
        let places = Places::new(canvas);
        self.mode_selector(ui, places, look);
        self.power_control(ui, places, look);
        self.settings_control(ui, places, look);
        self.calibration_sign(ui, places, look);
        self.view_controls(ui, places, look, native);
        self.status_line(ui, places, look);
        self.center_line(ui, places, look);
    }

    fn mode_selector(&mut self, ui: &mut Ui, places: Places, look: Look<'_>) {
        const SIZE: f32 = 19.0;
        const GAP: f32 = 44.0;
        let Look {
            neon,
            accent,
            power: engine,
            ..
        } = look;
        let painter = ui.painter().clone();
        let names: Vec<String> = Scenario::ALL
            .iter()
            .map(|mode| mode.name().to_uppercase())
            .collect();
        let signs = |scale: f32| -> Vec<Sign<'_>> {
            // Quarter points: a continuous size would need a new bloom for every window width.
            let size = (SIZE * scale * 4.0).round() / 4.0;
            names
                .iter()
                .map(|name| Sign::new(&painter, name, size, size * 0.17))
                .collect()
        };
        let total = |signs: &[Sign<'_>], gap: f32| -> f32 {
            signs.iter().map(|sign| sign.size().x).sum::<f32>() + gap * (signs.len() - 1) as f32
        };
        let available = places.canvas.width() - 2.0 * 84.0;
        let mut row = signs(1.0);
        let mut gap = GAP;
        if total(&row, gap) > available {
            let scale = (available / total(&row, gap)).max(0.62);
            row = signs(scale);
            gap = ((available - total(&row, 0.0)) / (row.len() - 1) as f32).clamp(10.0, GAP);
        }
        let active = self.settings.scenarios.active();
        let pulse = pulse(look.time, 0.0);
        let mut left = places.canvas.center().x - total(&row, gap) / 2.0;
        let mut underline = None;
        let mut selected = None;
        for (mode, sign) in Scenario::ALL.into_iter().zip(&row) {
            let size = sign.size();
            let rect = Rect::from_min_size(pos2(left, places.top - size.y / 2.0), size);
            let area = rect.expand2(vec2(gap / 2.0, 14.0));
            let is_active = active == Some(mode);
            let response = ui.interact(area, control_id(mode.name()), Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::RadioButton, true, is_active, mode.name())
            });
            if response.has_focus() {
                focus_frame(ui, rect.expand2(vec2(10.0, 8.0)));
            }
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            let attention = Attention::of(ui, &response);
            let on = fade(ui, &response, "active", is_active, MODE_FADE);
            let strength =
                on * (0.62 + 0.38 * engine) * (0.88 + 0.12 * pulse) + 0.26 * attention.hover * (1.0 - on);
            sign.paint(
                &painter,
                neon,
                rect.min,
                mix(attention.unlit(), mix(Color32::WHITE, accent, 0.16), on),
                light(accent, strength),
            );
            if is_active {
                underline = Some(rect);
            }
            let description = if self.settings.scenarios.is_customized(mode) {
                format!("{}\nCustomized preset · right-click to reset", mode.description())
            } else {
                mode.description().to_owned()
            };
            if response.clicked() {
                selected = Some(mode);
            }
            response.context_menu(|ui| self.reset_mode_menu(ui, mode));
            response.on_hover_text(description);
            left += size.x + gap;
        }
        if let Some(rect) = underline {
            // Glides to the chosen mode; it also marks that mode without relying on color.
            let id = control_id("mode-underline");
            let context = ui.ctx();
            let center = context.animate_value_with_time(id.with("x"), rect.center().x, 0.28);
            let half = context.animate_value_with_time(id.with("w"), rect.width() / 2.0, 0.28);
            let y = rect.bottom() + 7.0;
            let line = [pos2(center - half, y), pos2(center, y), pos2(center + half, y)];
            let strength = 0.6 + 0.4 * engine;
            neon.line(&painter, &line, false, 13.0, |_| light(accent, 0.62 * strength));
            neon.line(&painter, &line, false, 2.6, |_| {
                light(mix(accent, Color32::WHITE, 0.5), strength)
            });
        }
        if let Some(mode) = selected {
            self.settings.select_scenario(mode);
            self.changed();
        }
    }

    /// The "Reset to defaults" menu of a mode.
    pub(crate) fn reset_mode_menu(&mut self, ui: &mut Ui, mode: Scenario) {
        ui.menu_button("Reset to defaults", |ui| {
            ui.label(format!("Reset {} settings?", mode.name()));
            if ui.button("Reset preset").clicked() {
                self.settings.reset_scenario(mode);
                self.changed();
                ui.close();
            }
        });
    }

    /// Starts and stops the lighting engine. It says nothing about the power of the lamps, which
    /// the status line and the labels in the room report.
    fn power_control(&mut self, ui: &mut Ui, places: Places, look: Look<'_>) {
        let Look {
            neon,
            accent,
            power: engine,
            ..
        } = look;
        let (center, radius) = (places.power, places.power_radius);
        let running = self.view.running;
        let label = match (running, self.settings.power.follow_lighting) {
            (true, false) => "Lighting is on. Stop lighting",
            (false, false) => "Lighting is off. Start lighting",
            (true, true) => "Lighting is on. Stop it and switch the lights off",
            (false, true) => "Lighting is off. Start it and switch the lights on",
        };
        let area = Rect::from_center_size(center, Vec2::splat(2.0 * radius + 34.0));
        let response = control(ui, "power", area, label);
        let attention = Attention::of(ui, &response);
        let painter = ui.painter();
        let pulse = pulse(look.time, 0.15);
        let power = engine * (0.86 + 0.14 * pulse) + 0.20 * attention.hover;
        let radius = radius * if attention.pressed { 0.94 } else { 1.0 };

        neon.disc(painter, center, radius * 4.4, light(accent, 0.24 * power));
        neon.disc(painter, center, radius * 1.7, light(accent, 0.16 * power));
        // An orbit around the symbol: a light travels along it while the lighting runs.
        let orbit = circle(1.0).0;
        let orbit: Vec<Pos2> = orbit
            .iter()
            .map(|point| center + point.to_vec2() * (radius + 15.0))
            .collect();
        let head = (look.time / 9.0).fract() as f32;
        neon.line(painter, &orbit, true, 1.7, |index| {
            let behind = (head - index as f32 / orbit.len() as f32).rem_euclid(1.0);
            let trail = (-behind * 5.0).exp();
            let quiet = 0.22 + 0.25 * attention.hover;
            let color = mix(theme::UNLIT, accent, engine);
            light(color, quiet + engine * (0.10 + 0.75 * trail))
        });

        let gap = 38.0_f32.to_radians();
        let ring = arc(center, radius, -FRAC_PI_2 + gap, TAU - 2.0 * gap);
        let bar = vec![
            center - vec2(0.0, radius * 1.12),
            center - vec2(0.0, radius * 0.28),
        ];
        let core = mix(
            mix(theme::UNLIT, Color32::from_rgb(205, 215, 230), attention.hover),
            mix(accent, Color32::WHITE, 0.62),
            engine,
        );
        for stroke in [&ring, &bar] {
            neon.line(painter, stroke, false, 19.0, |_| light(accent, 0.85 * power));
            neon.line(painter, stroke, false, 5.2, |_| light(core, 0.95));
        }

        let text = if running { "LIGHTING ON" } else { "LIGHTING OFF" };
        let sign = Sign::new(painter, text, 12.5, 2.2);
        let below = center + vec2(0.0, places.power_radius + 36.0);
        let color = mix(theme::UNLIT, mix(Color32::WHITE, accent, 0.25), engine);
        sign.paint_centered(painter, neon, below, color, light(accent, 0.45 * engine));
        if response.on_hover_text(label).clicked() {
            self.send(Command::SetRunning(!running));
        }
        self.brightness_control(ui, below + vec2(0.0, 34.0), look);
    }

    /// The overall brightness as a thin line of light below the power symbol.
    fn brightness_control(&mut self, ui: &mut Ui, center: Pos2, look: Look<'_>) {
        const HALF: f32 = 42.0;
        let Look {
            neon,
            accent,
            power: engine,
            ..
        } = look;
        let area = Rect::from_center_size(center, vec2(2.0 * HALF + 18.0, 26.0));
        let response = ui.interact(area, control_id("brightness"), Sense::click_and_drag());
        let mut value = self.settings.brightness.clamp(0.0, 1.0);
        let before = value;
        if let Some(pointer) = response.interact_pointer_pos()
            && (response.dragged() || response.clicked())
        {
            value = f64::from(((pointer.x - center.x) / (2.0 * HALF) + 0.5).clamp(0.0, 1.0));
        }
        if response.has_focus() {
            focus_frame(ui, area);
            let steps = ui.input(|input| {
                let pressed = |key| i32::from(input.key_pressed(key));
                pressed(egui::Key::ArrowUp) - pressed(egui::Key::ArrowDown)
            });
            value = (value + 0.05 * f64::from(steps)).clamp(0.0, 1.0);
        }
        let value = (value * 100.0).round() / 100.0;
        response.widget_info(|| egui::WidgetInfo::slider(true, value * 100.0, "Overall brightness"));
        if (value - before).abs() > 0.004 {
            self.settings.brightness = value;
            self.changed();
        }
        let busy = response.hovered() || response.dragged() || response.has_focus();
        let attention = fade(ui, &response, "hover", busy, 0.16);
        let painter = ui.painter();
        let (left, right) = (center - vec2(HALF, 0.0), center + vec2(HALF, 0.0));
        let knob = left + vec2(2.0 * HALF * value as f32, 0.0);
        painter.line_segment([left, right], Stroke::new(1.4, theme::WALL.gamma_multiply(0.55)));
        let color = mix(mix(theme::UNLIT, accent, 0.35), accent, engine);
        if knob.x - left.x > 1.0 {
            neon.line(painter, &[left, knob], false, 9.0, |_| {
                light(color, 0.18 + 0.42 * engine)
            });
            neon.line(painter, &[left, knob], false, 2.2, |_| light(color, 0.95));
        }
        neon.disc(
            painter,
            knob,
            13.0 + 4.0 * attention,
            light(color, 0.35 + 0.45 * attention),
        );
        painter.circle_filled(knob, 3.6 + attention, mix(color, Color32::WHITE, 0.55));
        let text = format!("Brightness {:.0} %", value * 100.0);
        let sign = Sign::new(painter, &text, 12.5, 0.3);
        let color = mix(theme::UNLIT, theme::TEXT, attention);
        sign.paint_centered(
            painter,
            neon,
            center + vec2(0.0, 18.0),
            color,
            Color32::TRANSPARENT,
        );
        response
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
            .on_hover_text("Overall brightness");
    }

    fn settings_control(&mut self, ui: &mut Ui, places: Places, look: Look<'_>) {
        let center = pos2(places.canvas.right() - 40.0, places.top);
        let open = self.settings_window.is_open();
        let area = Rect::from_center_size(center, Vec2::splat(44.0));
        let response = control(ui, "settings", area, "Settings");
        let attention = Attention::of(ui, &response);
        let on = fade(ui, &response, "open", open, 0.25);
        IconPaint {
            center,
            radius: 12.0,
            turn: PI / 8.0 * attention.hover,
            color: mix(attention.unlit(), mix(Color32::WHITE, look.accent, 0.3), on),
            glow: light(look.accent, 0.55 * on.max(attention.hover)),
        }
        .paint(ui.painter(), look.neon, &gear());
        if response.on_hover_text("Settings").clicked() {
            self.open_settings(ui.ctx(), None);
        }
    }

    /// While a calibration image is shown: what it is, and the way out.
    fn calibration_sign(&mut self, ui: &mut Ui, places: Places, look: Look<'_>) {
        let Some(calibration) = self.view.calibration else {
            return;
        };
        let text = format!("CALIBRATING · {}", calibration.pattern.name().to_uppercase());
        let y = places.top + 38.0;
        let painter = ui.painter().clone();
        let sign = Sign::new(&painter, &text, 13.0, 1.6);
        let finish = Sign::new(&painter, "FINISH", 13.0, 1.6);
        let width = sign.size().x + 30.0 + finish.size().x;
        let left = places.canvas.center().x - width / 2.0;
        let at = |sign: &Sign<'_>, x: f32| Rect::from_min_size(pos2(x, y - sign.size().y / 2.0), sign.size());
        let first = at(&sign, left);
        let second = at(&finish, first.right() + 30.0);
        for (sign, rect, name, hint) in [
            (&sign, first, "calibration", "Open the calibration page"),
            (&finish, second, "calibration-finish", "Finish the calibration"),
        ] {
            let response = control(ui, name, rect.expand2(vec2(10.0, 8.0)), hint);
            let attention = Attention::of(ui, &response);
            let color = mix(theme::WARNING, Color32::WHITE, 0.2 + 0.6 * attention.hover);
            let glow = light(theme::WARNING, 0.35 + 0.4 * attention.hover);
            sign.paint(&painter, look.neon, rect.min, color, glow);
            if response.on_hover_text(hint).clicked() {
                if name == "calibration" {
                    self.open_settings(ui.ctx(), Some(Page::Calibrate));
                } else {
                    self.send(Command::Calibrate(None));
                }
            }
        }
    }

    /// Zoom, fit and view options as small symbols at the lower right.
    fn view_controls(&mut self, ui: &mut Ui, places: Places, look: Look<'_>, native: bool) {
        const PITCH: f32 = 42.0;
        let spot = |index: f32| pos2(places.canvas.right() - 40.0 - PITCH * index, places.bottom);
        let icon =
            |ui: &Ui, name: &str, label: &str, center: Pos2, radius: f32, strokes: &Strokes, on: bool| {
                let area = Rect::from_center_size(center, Vec2::splat(PITCH - 4.0));
                let response = control(ui, name, area, label);
                let attention = Attention::of(ui, &response);
                let on = fade(ui, &response, "on", on, 0.25);
                IconPaint {
                    center,
                    radius: radius * (1.0 + 0.08 * attention.hover),
                    turn: 0.0,
                    color: mix(attention.unlit(), mix(Color32::WHITE, look.accent, 0.35), on),
                    glow: light(look.accent, (0.65 * attention.hover).max(0.5 * on)),
                }
                .paint(ui.painter(), look.neon, strokes);
                response
            };
        let zoom = self.canvas.zoom;
        let out = icon(ui, "zoom-out", "Zoom out", spot(3.0), 8.5, &minus(), false);
        if out.on_hover_text("Zoom out · scroll over the room").clicked() {
            self.canvas.zoom = (zoom / ZOOM_STEP).max(*ZOOM_RANGE.start());
        }
        let closer = icon(ui, "zoom-in", "Zoom in", spot(2.0), 8.5, &plus(), false);
        if closer.on_hover_text("Zoom in · scroll over the room").clicked() {
            self.canvas.zoom = (zoom * ZOOM_STEP).min(*ZOOM_RANGE.end());
        }
        let moved = (zoom - 1.0).abs() > 0.005 || self.canvas.pan.length() > 0.01;
        let fit = icon(
            ui,
            "fit",
            "Fit the room in the view",
            spot(1.0),
            8.5,
            &corners(),
            moved,
        );
        if fit
            .on_hover_text("Fit the room in the view · drag empty space to pan")
            .clicked()
        {
            self.canvas.zoom = 1.0;
            self.canvas.pan = Vec2::ZERO;
        }
        if (zoom - 1.0).abs() > 0.005 {
            let text = format!("{:.0} %", zoom * 100.0);
            let sign = Sign::new(ui.painter(), &text, 12.5, 0.6);
            let center = spot(3.0) - vec2(44.0, 0.0);
            sign.paint_centered(
                ui.painter(),
                look.neon,
                center,
                theme::UNLIT,
                Color32::TRANSPARENT,
            );
        }
        let any = self.canvas.show_influence
            || (!native && (self.side_view || self.canvas.show_mapping || self.canvas.show_field));
        let view = icon(ui, "view", "View options", spot(0.0), 9.5, &eye(), any);
        egui::Popup::menu(&view)
            .align(egui::RectAlign::TOP_END)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_min_width(150.0);
                ui.add_enabled_ui(!native, |ui| {
                    ui.checkbox(&mut self.side_view, "Side View");
                    ui.checkbox(&mut self.canvas.show_mapping, "Light Mapping");
                    ui.checkbox(&mut self.canvas.show_field, "Screen Field");
                });
                ui.checkbox(&mut self.canvas.show_influence, "Influence");
            });
        view.on_hover_text("View options");
    }

    /// The links to the lamps at a glance; hovering lists them.
    fn status_line(&mut self, ui: &mut Ui, places: Places, look: Look<'_>) {
        let links: Vec<(String, LinkStatus)> = self
            .settings
            .room
            .lights
            .iter()
            .filter_map(|light| {
                let status = self.view.statuses.get(light.device.as_ref()?).cloned();
                let status = status.unwrap_or_else(|| LinkStatus::new(LinkState::Disconnected));
                Some((light_title(light), status))
            })
            .collect();
        let text = link_summary(&links);
        let connected = links.iter().filter(|(_, status)| status.is_connected()).count();
        let painter = ui.painter();
        let sign = Sign::new(painter, &text, 13.5, 0.5);
        let origin = pos2(places.canvas.left() + 30.0, places.bottom);
        let color = if connected > 0 { look.accent } else { theme::UNLIT };
        if connected > 0 {
            look.neon.disc(painter, origin, 11.0, light(color, 0.6));
        }
        painter.circle_filled(origin, 2.8, color);
        let position = origin + vec2(13.0, -sign.size().y / 2.0);
        sign.paint(painter, look.neon, position, theme::MUTED, Color32::TRANSPARENT);
        let area = Rect::from_min_size(position - vec2(22.0, 6.0), sign.size() + vec2(28.0, 12.0));
        let response = control(ui, "lights", area, &text);
        let clicked = response.clicked();
        response.on_hover_ui(|ui| {
            for (name, status) in &links {
                let power = match status.power {
                    Some(true) => " · on",
                    Some(false) => " · off",
                    None => "",
                };
                ui.label(format!("{} · {}{power}", shorten(name, 32), status.state));
            }
            if self.view.running && !self.view.status_line.is_empty() {
                ui.label(
                    egui::RichText::new(&self.view.status_line)
                        .small()
                        .color(theme::MUTED),
                );
            }
            ui.label(
                egui::RichText::new("Click for the light settings")
                    .small()
                    .color(theme::MUTED),
            );
        });
        if clicked {
            self.open_settings(ui.ctx(), Some(Page::Lights));
        }
    }

    /// The middle of the bottom edge: what needs attention, and the way to edit the selection.
    fn center_line(&mut self, ui: &mut Ui, places: Places, look: Look<'_>) {
        let room = stage(places.canvas);
        let painter = ui.painter().clone();
        let center = pos2(places.canvas.center().x, places.bottom);
        let empty = self.settings.room.lights.is_empty();
        let selected = match &self.selection {
            Some(Selection::Light(id)) => self
                .settings
                .room
                .lights
                .iter()
                .find(|light| light.id == *id)
                .map(light_title),
            Some(Selection::Screen(id)) => self.titles().get(id).cloned(),
            Some(Selection::Listener) => Some("Listener Anchor".to_owned()),
            None => None,
        };
        let action = match selected {
            Some(name) => Some((
                "edit",
                format!("EDIT {}", shorten(&name, 22).to_uppercase()),
                "Edit selected object",
            )),
            // The first thing a new room needs.
            None if empty => Some(("add-light", "ADD A LIGHT".to_owned(), "Search for nearby lights")),
            None => None,
        };
        let mut message_center = center;
        if let Some((name, text, hint)) = action {
            let sign = Sign::new(&painter, &text, 13.0, 1.6);
            let rect = Rect::from_center_size(center, sign.size());
            let response = control(ui, name, rect.expand2(vec2(14.0, 9.0)), hint);
            let attention = Attention::of(ui, &response);
            let color = mix(
                mix(Color32::WHITE, look.accent, 0.45),
                Color32::WHITE,
                attention.hover,
            );
            let glow = light(look.accent, 0.30 + 0.45 * attention.hover);
            sign.paint(&painter, look.neon, rect.min, color, glow);
            if response.on_hover_text(hint).clicked() {
                self.edit_selection(ui.ctx());
                if name == "add-light" {
                    self.dialog = Some((Dialog::AddLight, SettingsWindow::id()));
                }
            }
            message_center.y -= 27.0;
        }
        let message = self
            .message
            .as_ref()
            .map(|(text, since)| (text.clone(), since.elapsed().as_secs_f32()))
            .filter(|(_, age)| *age < MESSAGE_TIME.as_secs_f32());
        let (text, strength) = if let Some((text, age)) = message {
            let left = MESSAGE_TIME.as_secs_f32() - age;
            (text, (age / 0.2).min(left / 0.6).clamp(0.0, 1.0))
        } else if self.view.running && !self.view.capture_error.is_empty() {
            (self.view.capture_error.clone(), 1.0)
        } else {
            return;
        };
        let letters = (room.width() / 7.2).clamp(24.0, 120.0) as usize;
        let short = shorten(&text, letters);
        let sign = Sign::new(&painter, &short, 14.0, 0.4);
        let color = theme::WARNING.gamma_multiply(strength);
        let glow = light(theme::WARNING, 0.28 * strength);
        sign.paint_centered(&painter, look.neon, message_center, color, glow);
        let rect = Rect::from_center_size(message_center, sign.size());
        ui.interact(rect, control_id("message"), Sense::hover())
            .on_hover_text(text);
    }
}

/// A slow pulse between 0 and 1; `phase` keeps neighboring lights from moving together.
fn pulse(time: f64, phase: f64) -> f32 {
    (0.5 + 0.5 * ((time / PULSE + phase) * std::f64::consts::TAU).sin()) as f32
}

/// "3 of 4 lights connected".
fn link_summary(links: &[(String, LinkStatus)]) -> String {
    let connected = links.iter().filter(|(_, status)| status.is_connected()).count();
    let off = links
        .iter()
        .filter(|(_, status)| status.power == Some(false))
        .count();
    let text = match (links, connected) {
        ([], _) => return "No lights in the room".to_owned(),
        ([(name, status)], _) => {
            let state = status.state.to_string();
            format!("{} · {}", shorten(name, 24), shorten(&state, 30))
        }
        (all, 0) => format!("{} lights · not connected", all.len()),
        (all, count) if count == all.len() => format!("{count} lights connected"),
        (all, count) => format!("{count} of {} lights connected", all.len()),
    };
    match (links.len(), off) {
        (_, 0) => text,
        (1, _) => format!("{text} · off"),
        (_, off) => format!("{text} · {off} off"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(name: &str, state: LinkState, power: Option<bool>) -> (String, LinkStatus) {
        let status = LinkStatus {
            power,
            ..LinkStatus::new(state)
        };
        (name.to_owned(), status)
    }

    #[test]
    fn the_status_names_one_light_and_counts_several() {
        use LinkState::{Connected, Disconnected};
        assert_eq!(link_summary(&[]), "No lights in the room");
        let lamp = link("Lamp", Connected, Some(false));
        assert_eq!(
            link_summary(std::slice::from_ref(&lamp)),
            "Lamp · Connected · off"
        );
        let idle = link("Bar", Disconnected, None);
        assert_eq!(
            link_summary(&[idle.clone(), idle.clone()]),
            "2 lights · not connected"
        );
        assert_eq!(
            link_summary(&[lamp.clone(), idle]),
            "1 of 2 lights connected · 1 off"
        );
        assert_eq!(link_summary(&[lamp.clone(), lamp]), "2 lights connected · 2 off");
    }

    #[test]
    fn the_controls_stay_clear_of_the_room_at_every_supported_size() {
        for size in [
            vec2(760.0, 520.0),
            vec2(1000.0, 640.0),
            vec2(1320.0, 820.0),
            vec2(2560.0, 1400.0),
        ] {
            let canvas = Rect::from_min_size(Pos2::ZERO, size);
            let places = Places::new(canvas);
            let room = stage(canvas);
            // With its orbit, the widest part of the power control.
            let reach = places.power_radius + 17.0;
            assert!(places.power.x + reach < room.left(), "{size:?}");
            assert!(places.power.x - reach > canvas.left(), "{size:?}");
            assert!(places.top + 20.0 < room.top(), "{size:?}");
            assert!(places.bottom - 20.0 > room.bottom(), "{size:?}");
            // Power, its label and the brightness fit between the modes and the status.
            assert!(places.power.y - reach > places.top, "{size:?}");
            assert!(
                places.power.y + places.power_radius + 36.0 + 34.0 + 26.0 < places.bottom,
                "{size:?}"
            );
        }
    }
}
