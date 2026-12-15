//! The room plan: a top view of displays, lights and virtual sources.
//!
//! Dragging an object changes only its plan position (X, Y); height (Z) has its own control
//! in the inspector, so moving across the plan never changes elevation. The selected object
//! has a rotation handle. The canvas zooms with the scroll wheel and pans by dragging empty
//! space. Light Mapping lines are drawn from the exact baked weights of the selected light;
//! the light on the floor and the optional screen field in front of the display are approximate
//! illustrations.
#![expect(
    clippy::cast_possible_truncation,
    reason = "room coordinates are small and are drawn as f32 pixels"
)]

use std::collections::HashMap;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2};
use screenglow_core::color::Rgb8;
use screenglow_core::game::resolve_listener;
use screenglow_core::geometry::{Zone, default_zones, device_zones};
use screenglow_core::model::{DeviceId, Light, LightId, Room, Screen};
use screenglow_core::spatial::PointMapping;

use crate::atmosphere::{self, LightField};
use crate::names::{PLAN_LABEL_CHARS, light_title, shorten};
use crate::neon::{Lettering, Neon, light as glow, mix};
use crate::theme;

/// What is selected in the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Selection {
    /// A display, by output name.
    Screen(String),
    /// A light.
    Light(LightId),
    /// The Listener Anchor.
    Listener,
}

/// An active pointer gesture on the plan.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Drag {
    /// Moving an item; the grab offset is in room units.
    Move { item: Selection, offset: (f64, f64) },
    /// Turning an item with its rotation handle.
    Rotate { item: Selection },
    /// Panning the view.
    Pan,
}

impl Drag {
    /// Whether the gesture edits the room (rather than the view).
    pub(crate) fn edits_room(&self) -> bool {
        !matches!(self, Drag::Pan)
    }
}

/// View state of the canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent plan toggles and placement mode"
)]
pub(crate) struct CanvasState {
    /// Place the listener with the next click in the room.
    pub(crate) place_listener: bool,
    /// Zoom relative to "fit the room".
    pub(crate) zoom: f32,
    /// Pan offset in room units, relative to the center of the viewport.
    pub(crate) pan: Vec2,
    /// Draw the approximate screen field.
    pub(crate) show_field: bool,
    /// Draw the selected light's exact mapping.
    pub(crate) show_mapping: bool,
    /// Draw every virtual source's influence radius.
    pub(crate) show_influence: bool,
}

impl Default for CanvasState {
    fn default() -> Self {
        Self {
            place_listener: false,
            zoom: 1.0,
            pan: Vec2::ZERO,
            show_field: false,
            show_mapping: false,
            show_influence: false,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ObjectActions {
    pub(crate) selection: Selection,
    pub(crate) anchor: Pos2,
    pub(crate) bounds: Rect,
    pub(crate) confirm_delete: bool,
}

impl ObjectActions {
    pub(crate) fn position(&self, size: Vec2) -> Pos2 {
        self.anchor
            .clamp(self.bounds.min, (self.bounds.max - size).max(self.bounds.min))
    }
}

/// Inputs for drawing the plan.
pub(crate) struct PlanView<'a> {
    pub(crate) room: &'a mut Room,
    pub(crate) active: &'a str,
    pub(crate) listener_display: &'a str,
    pub(crate) game_enabled: bool,
    pub(crate) screen_overlays: bool,
    pub(crate) selection: &'a mut Option<Selection>,
    pub(crate) edit_requested: &'a mut bool,
    pub(crate) actions: &'a mut Option<ObjectActions>,
    pub(crate) drag: &'a mut Option<Drag>,
    pub(crate) canvas: &'a mut CanvasState,
    pub(crate) preview: &'a HashMap<LightId, Vec<Rgb8>>,
    pub(crate) capacities: &'a HashMap<DeviceId, u16>,
    /// The current screen palette (whole frame first); empty when unknown.
    pub(crate) palette: &'a [Rgb8],
    /// Exact mapping of the selected light on the active display.
    pub(crate) mapping: Option<&'a [PointMapping]>,
    /// Friendly display titles by output name.
    pub(crate) titles: &'a HashMap<String, String>,
    /// What keeps a light from showing the lighting, such as "off". Such a light does not shine on
    /// the plan either.
    pub(crate) notes: &'a HashMap<LightId, String>,
    pub(crate) look: Look<'a>,
}

impl PlanView<'_> {
    /// Whether the light shows its colors in the real room.
    fn shines(&self, light: &Light) -> bool {
        !self.notes.contains_key(&light.id)
    }
}

/// How the canvas is painted at this moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Look<'a> {
    pub(crate) neon: &'a Neon,
    /// The color of the active mode, and of the second light in the background.
    pub(crate) accent: Color32,
    pub(crate) second: Color32,
    /// How far the lighting engine is faded in: 0 stopped, 1 running.
    pub(crate) power: f32,
    /// The same for the colors in the room, which a calibration shows too.
    pub(crate) lit: f32,
    /// Seconds, for slow movements.
    pub(crate) time: f64,
}

/// The part of the canvas the room is fitted into; the controls around it stay clear of it.
pub(crate) fn stage(rect: Rect) -> Rect {
    let wide = rect.width() >= 1080.0;
    let (left, right) = if wide { (150.0, 150.0) } else { (124.0, 26.0) };
    let (top, bottom) = if rect.height() >= 640.0 {
        (96.0, 78.0)
    } else {
        (78.0, 66.0)
    };
    let stage = Rect::from_min_max(
        rect.min + Vec2::new(left, top),
        rect.max - Vec2::new(right, bottom),
    );
    if stage.is_positive() { stage } else { rect }
}

/// Pixel mapping of the room inside the canvas.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    scale: f32,
    origin: Pos2,
}

impl Geometry {
    fn fit_scale(rect: Rect, room: &Room) -> f32 {
        let width = room.width.max(0.1) as f32;
        let height = room.height.max(0.1) as f32;
        (rect.width() / width).min(rect.height() / height).max(1.0)
    }

    fn new(rect: Rect, room: &Room, canvas: &CanvasState) -> Self {
        let scale = Self::fit_scale(rect, room) * canvas.zoom;
        let size = Vec2::new(room.width as f32, room.height as f32) * scale;
        let origin = rect.center() - size / 2.0 + canvas.pan * scale;
        Self { scale, origin }
    }

    fn point(&self, x: f64, y: f64) -> Pos2 {
        self.origin + Vec2::new(x as f32, y as f32) * self.scale
    }

    fn room_rect(&self, room: &Room) -> Rect {
        Rect::from_min_max(self.origin, self.point(room.width, room.height))
    }

    fn room_units(&self, position: Pos2) -> (f64, f64) {
        let local = (position - self.origin) / self.scale;
        (f64::from(local.x), f64::from(local.y))
    }
}

fn rgb(color: Rgb8) -> Color32 {
    Color32::from_rgb(color[0], color[1], color[2])
}

/// Center, half-extent and facing vector of a display in pixels.
fn screen_line(geometry: &Geometry, screen: &Screen) -> (Pos2, Vec2, Vec2) {
    let center = geometry.point(screen.x, screen.y);
    let axes = screen.axes();
    let half = screen.width as f32 * geometry.scale / 2.0;
    let right = Vec2::new(axes.right[0] as f32, axes.right[1] as f32);
    let forward = Vec2::new(axes.forward[0] as f32, axes.forward[1] as f32);
    (center, right * half, forward)
}

/// Unit vector along a light's layout (its local X) in the plan.
fn light_axis(light: &Light) -> Vec2 {
    let angle = light.zone_rotation.to_radians() as f32;
    Vec2::new(angle.cos(), angle.sin())
}

/// The points of a light as placed in the room.
pub(crate) fn light_zones(light: &Light, capacities: &HashMap<DeviceId, u16>) -> Vec<Zone> {
    match &light.device {
        Some(device) => {
            let count = capacities.get(device).map_or_else(
                || usize::try_from(light.zone_count).unwrap_or(0),
                |count| usize::from(*count),
            );
            device_zones(light, count)
        }
        None => default_zones(light),
    }
}

/// Where the rotation handle of an item sits.
fn handle_position(geometry: &Geometry, room: &Room, item: &Selection) -> Option<Pos2> {
    match item {
        Selection::Screen(output) => {
            let screen = room.screen(output)?;
            let (center, _, forward) = screen_line(geometry, screen);
            Some(center + forward * 44.0)
        }
        Selection::Listener => None,
        Selection::Light(id) => {
            let light = room.lights.iter().find(|light| light.id == *id)?;
            Some(geometry.point(light.x, light.y) + light_axis(light) * 40.0)
        }
    }
}

/// Draws the plan and handles selection, moving, rotation, zoom and pan; returns whether
/// the room changed.
pub(crate) fn show(ui: &mut egui::Ui, view: &mut PlanView<'_>) -> bool {
    let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
    let rect = response.rect;
    let stage = stage(rect);
    zoom_on_scroll(ui, &response, stage, view);
    let geometry = Geometry::new(stage, view.room, view.canvas);
    let clipped = painter.with_clip_rect(rect);
    draw_room(&clipped, rect, &geometry, view);
    if view.canvas.show_influence {
        draw_influence(&clipped, &geometry, view);
    }
    if view.screen_overlays && view.canvas.show_mapping {
        draw_mapping(&clipped, &geometry, view);
    }
    draw_screens(&clipped, &geometry, view);
    draw_lights(&clipped, &geometry, view);
    draw_listener(&clipped, &geometry, view);
    draw_handle(&clipped, &geometry, view);
    let room_rect = geometry.room_rect(view.room);
    draw_scrims(&clipped, rect, stage, room_rect);
    draw_scale(&clipped, rect, &geometry);
    if view.canvas.place_listener && view.game_enabled {
        label(
            &clipped,
            Pos2::new(rect.center().x, rect.top() + 70.0),
            view.look.neon,
            "Click the room to place the Listener Anchor · Esc cancels",
            15.0,
            Color32::LIGHT_BLUE,
        );
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            view.canvas.place_listener = false;
        }
        if response.clicked()
            && let Some(point) = response
                .interact_pointer_pos()
                .filter(|point| room_rect.contains(*point))
        {
            let (x, y) = geometry.room_units(point);
            ensure_listener(view.room, view.listener_display);
            move_item(
                view.room,
                &Selection::Listener,
                x.clamp(0.0, view.room.width),
                y.clamp(0.0, view.room.height),
            );
            *view.selection = Some(Selection::Listener);
            view.canvas.place_listener = false;
            return true;
        }
        return false;
    }
    if response.secondary_clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        *view.actions = pick(&geometry, view, pointer).map(|selection| {
            *view.selection = Some(selection.clone());
            ObjectActions {
                selection,
                anchor: pointer + Vec2::new(8.0, 8.0),
                bounds: rect,
                confirm_delete: false,
            }
        });
    }
    if response.drag_started() {
        *view.actions = None;
    }
    if let Some(actions) = view.actions.as_mut() {
        actions.bounds = rect;
    }
    let changed = interact(ui, &response, &geometry, view);
    hover_details(&response, &geometry, view);
    changed
}

fn ensure_listener(room: &mut Room, preferred: &str) {
    if room.listener.is_none() {
        let basis = resolve_listener(room, preferred);
        let display = screenglow_core::game::associated_display(room, preferred)
            .map_or_else(String::new, |screen| screen.key().to_owned());
        let [x, y, z] = basis.origin;
        room.listener = Some(screenglow_core::model::Listener {
            x,
            y,
            z,
            yaw: basis.yaw(),
            face_display: !display.is_empty(),
            display,
        });
    }
}

fn draw_listener(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    if !view.game_enabled && view.room.listener.is_none() {
        return;
    }
    let listener = resolve_listener(view.room, view.listener_display);
    let point = geometry.point(listener.origin[0], listener.origin[1]);
    let direction = Vec2::new(listener.forward[0] as f32, listener.forward[1] as f32);
    let color = if *view.selection == Some(Selection::Listener) {
        view.look.accent
    } else {
        Color32::LIGHT_BLUE
    };
    view.look.neon.disc(painter, point, 26.0, glow(color, 0.35));
    painter.circle_filled(point, 5.0, color);
    painter.arrow(point, direction * 34.0, Stroke::new(1.6, color));
    label(
        painter,
        point + Vec2::new(0.0, 12.0),
        view.look.neon,
        "Listener",
        13.0,
        color,
    );
}

fn zoom_on_scroll(ui: &egui::Ui, response: &egui::Response, rect: Rect, view: &mut PlanView<'_>) {
    if !response.hovered() {
        return;
    }
    let (scroll, zoom) = ui.input(|input| (input.smooth_scroll_delta.y, input.zoom_delta()));
    let factor = zoom * (scroll * 0.0015).exp();
    if (factor - 1.0).abs() < 1e-4 {
        return;
    }
    let before = Geometry::new(rect, view.room, view.canvas);
    let pointer = response.hover_pos().unwrap_or(rect.center());
    let anchor = before.room_units(pointer);
    let zoom = (view.canvas.zoom * factor).clamp(0.4, 8.0);
    view.canvas.zoom = zoom;
    let scale = Geometry::fit_scale(rect, view.room) * zoom;
    let size = Vec2::new(view.room.width as f32, view.room.height as f32) * scale;
    let origin = pointer - Vec2::new(anchor.0 as f32, anchor.1 as f32) * scale;
    view.canvas.pan = (origin - (rect.center() - size / 2.0)) / scale;
}

/// Corner radius of the room outline in pixels.
const ROOM_CORNER: f32 = 20.0;

/// The background, the floor with the light on it, and the walls.
fn draw_room(painter: &egui::Painter, rect: Rect, geometry: &Geometry, view: &PlanView<'_>) {
    let Look {
        neon,
        accent,
        second,
        lit,
        time,
        ..
    } = view.look;
    let room = geometry.room_rect(view.room);
    let size = Vec2::new(view.room.width as f32, view.room.height as f32);
    painter.rect_filled(rect, 0.0, theme::CANVAS);
    atmosphere::paint_background(painter, neon, rect, (accent, second), lit, time);
    painter.rect_filled(room, ROOM_CORNER, theme::FLOOR);
    let inside = painter.with_clip_rect(room.intersect(rect));
    // A trace of light in the middle keeps the empty floor from looking flat.
    neon.ellipse(
        &inside,
        room.center(),
        room.size() * 0.75,
        glow(mix(theme::WALL, accent, 0.35), 0.075),
    );
    let mut field = LightField::default();
    for light in view.room.lights.iter().filter(|light| light.is_physical()) {
        if let Some(colors) = view.preview.get(&light.id).filter(|_| view.shines(light)) {
            field.add_lamp(&light_zones(light, view.capacities), colors);
        }
    }
    if let Some(screen) = view.room.screen(view.active).filter(|screen| screen.enabled) {
        field.add_display(screen, view.palette);
    }
    field.paint_floor(painter, room, size, ROOM_CORNER, 0.72 * lit);
    draw_grid(&inside, geometry, view.room);
    if view.screen_overlays && view.canvas.show_field {
        draw_field(&inside, geometry, view);
    }
    let walls = mix(theme::WALL, accent, 0.10 + 0.15 * lit);
    field.paint_walls(painter, neon, room, size, ROOM_CORNER, (walls, lit));
}

/// Fine marks at every half meter, stronger at full meters: a scale that light can fall on.
fn draw_grid(painter: &egui::Painter, geometry: &Geometry, room: &Room) {
    const STEP: f64 = 0.5;
    let line = Stroke::new(1.0, Color32::from_white_alpha(5));
    for column in 1..(room.width / 1.0).ceil() as i32 {
        let x = f64::from(column);
        painter.line_segment([geometry.point(x, 0.0), geometry.point(x, room.height)], line);
    }
    for row in 1..(room.height / 1.0).ceil() as i32 {
        let y = f64::from(row);
        painter.line_segment([geometry.point(0.0, y), geometry.point(room.width, y)], line);
    }
    for column in 1..(room.width / STEP).ceil() as i32 {
        for row in 1..(room.height / STEP).ceil() as i32 {
            let major = column % 2 == 0 && row % 2 == 0;
            painter.circle_filled(
                geometry.point(f64::from(column) * STEP, f64::from(row) * STEP),
                if major { 1.3 } else { 0.8 },
                Color32::from_white_alpha(if major { 46 } else { 22 }),
            );
        }
    }
}

/// Darkens the edges of the canvas where a zoomed or panned room reaches below the controls.
fn draw_scrims(painter: &egui::Painter, rect: Rect, stage: Rect, room: Rect) {
    let scrim = |overlap: f32, outer: [Pos2; 2], inner: [Pos2; 2]| {
        let strength = (overlap / 40.0).clamp(0.0, 1.0);
        if strength == 0.0 {
            return;
        }
        let mut mesh = egui::Mesh::default();
        let halfway = [outer[0].lerp(inner[0], 0.55), outer[1].lerp(inner[1], 0.55)];
        for (edge, alpha) in [(outer, 0.94), (halfway, 0.80), (inner, 0.0)] {
            for corner in edge {
                mesh.colored_vertex(corner, theme::CANVAS.gamma_multiply(alpha * strength));
            }
        }
        for first in [0, 2] {
            mesh.add_triangle(first, first + 1, first + 2);
            mesh.add_triangle(first + 1, first + 3, first + 2);
        }
        painter.add(Shape::mesh(mesh));
    };
    let (top, bottom, left) = (stage.top() + 14.0, stage.bottom() - 8.0, stage.left() + 14.0);
    scrim(
        left - room.left(),
        [rect.left_top(), rect.left_bottom()],
        [Pos2::new(left, rect.top()), Pos2::new(left, rect.bottom())],
    );
    scrim(
        top - room.top(),
        [rect.left_top(), rect.right_top()],
        [Pos2::new(rect.left(), top), Pos2::new(rect.right(), top)],
    );
    scrim(
        room.bottom() - bottom,
        [rect.left_bottom(), rect.right_bottom()],
        [Pos2::new(rect.left(), bottom), Pos2::new(rect.right(), bottom)],
    );
}

/// An approximate, illustrative spread of the whole-frame left/center/right colors in front
/// of the active display and its ambient color on the wall behind it. Not the exact mapping.
fn draw_field(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    const ACROSS: u32 = 18;
    const DEEP: u32 = 14;
    let [left, center_color, right, ambient, ..] = view.palette else {
        return;
    };
    let Some(screen) = view.room.screen(view.active) else {
        return;
    };
    let (center, half, forward) = screen_line(geometry, screen);
    let width = half.length() * 2.0;
    if width <= 0.0 {
        return;
    }
    let along = half / half.length();
    let [left, center_color, right] = [left, center_color, right].map(|color| vivid(rgb(*color)));
    // The front opens toward the room; the shorter back lies on the wall behind the display.
    for (depth, opening, strength, behind) in [(1.5, 0.9, 0.34, false), (-0.42, 0.7, 0.26, true)] {
        let mut mesh = egui::Mesh::default();
        for row in 0..=DEEP {
            let t = row as f32 / DEEP as f32;
            for column in 0..=ACROSS {
                let u = column as f32 / ACROSS as f32 * 2.0 - 1.0;
                let position =
                    center + forward * (t * depth * width) + along * (u * width * 0.5 * (1.15 + opening * t));
                let color = if behind {
                    vivid(rgb(*ambient))
                } else if u < 0.0 {
                    mix(center_color, left, (-u * 1.5).min(1.0))
                } else {
                    mix(center_color, right, (u * 1.5).min(1.0))
                };
                let side = (1.0 - u.abs().powi(3)).max(0.0);
                let fade = (1.0 - t).powf(1.6) * side;
                mesh.colored_vertex(position, glow(color, strength * fade));
            }
        }
        for row in 0..DEEP {
            for column in 0..ACROSS {
                let first = row * (ACROSS + 1) + column;
                let next = first + ACROSS + 1;
                mesh.add_triangle(first, first + 1, next);
                mesh.add_triangle(first + 1, next + 1, next);
            }
        }
        painter.add(Shape::mesh(mesh));
    }
}

fn draw_influence(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    for light in view.room.lights.iter().filter(|light| !light.is_physical()) {
        let selected = view.selection.as_ref() == Some(&Selection::Light(light.id.clone()));
        let center = geometry.point(light.x, light.y);
        let radius = light.radius as f32 * geometry.scale;
        let color = view
            .preview
            .get(&light.id)
            .and_then(|colors| colors.first())
            .map_or(theme::ACCENT_2, |color| rgb(*color));
        painter.circle_filled(
            center,
            radius,
            color.gamma_multiply(if selected { 0.10 } else { 0.05 }),
        );
        painter.extend(Shape::dashed_line(
            &circle_points(center, radius),
            Stroke::new(1.0, theme::ACCENT_2.gamma_multiply(0.7)),
            6.0,
            5.0,
        ));
    }
}

/// Lines from each point of the selected light to the display sections it reads, with
/// opacity equal to the baked weight. Exact: drawn from the plan's own taps.
fn draw_mapping(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    let (Some(mapping), Some(screen)) = (view.mapping, view.room.screen(view.active)) else {
        return;
    };
    let (center, half, _) = screen_line(geometry, screen);
    // Where on the display line an image position `u` lies (0 left … 1 right).
    let at = |u: f64| center + half * (2.0 * u as f32 - 1.0);
    for point in mapping {
        // Horizontal targets: traditional region anchors, or the centroid of a physical
        // kernel; full-width means (ambient, rows, whole frame) have no horizontal target.
        let mut targets: Vec<(f64, f64)> = Vec::with_capacity(3);
        let mut kernel = (0.0, 0.0);
        let mut total = 0.0;
        for tap in &point.taps {
            total += tap.weight;
            match crate::elevation::tap_area(tap.index, 9) {
                Some(area) if !area.diffuse && point.taps.len() > 16 => {
                    if let Some((left, right)) = area.u {
                        kernel.0 += tap.weight * f64::midpoint(left, right);
                        kernel.1 += tap.weight;
                    }
                }
                Some(area) => {
                    if let (Some((left, right)), false) = (area.u, area.diffuse && area.v.is_some()) {
                        let u = f64::midpoint(left, right);
                        match targets.iter_mut().find(|(target, _)| (*target - u).abs() < 1e-9) {
                            Some((_, weight)) => *weight += tap.weight,
                            None => targets.push((u, tap.weight)),
                        }
                    }
                }
                None => {}
            }
        }
        if kernel.1 > 0.0 {
            targets.push((kernel.0 / kernel.1, kernel.1));
        }
        if total <= 0.0 {
            continue;
        }
        let from = geometry.point(point.zone.x, point.zone.y);
        for (u, weight) in &targets {
            let target = &at(*u);
            let weight = (weight / total) as f32;
            if weight < 0.02 {
                continue;
            }
            painter.line_segment(
                [from, *target],
                Stroke::new(
                    1.0 + 2.0 * weight,
                    view.look.accent.gamma_multiply(0.15 + 0.6 * weight),
                ),
            );
            painter.circle_filled(*target, 2.0 + 3.0 * weight, view.look.accent.gamma_multiply(0.8));
        }
    }
}

fn draw_screens(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    const PIECES: usize = 12;
    let Look {
        neon, accent, lit, ..
    } = view.look;
    for screen in &view.room.screens {
        let (center, half, forward) = screen_line(geometry, screen);
        let selected = view.selection.as_ref() == Some(&Selection::Screen(screen.key().to_owned()));
        let active = screen.key() == view.active;
        let quiet = if active {
            mix(theme::UNLIT, accent, 0.55)
        } else {
            theme::UNLIT
        };
        // The picture: its left, center and right colors along the bright front. A display that does
        // not light the room, because the mode has another source, stays quiet.
        let palette = view.palette.get(..3).filter(|_| active);
        let lit = if palette.is_some() { lit } else { 0.0 };
        let picture = |part: f32| {
            let palette = palette?;
            let (from, to, t) = if part < 0.5 {
                (palette[0], palette[1], part * 2.0)
            } else {
                (palette[1], palette[2], part * 2.0 - 1.0)
            };
            Some(vivid(mix(rgb(from), rgb(to), t)))
        };
        let face: Vec<Pos2> = (0..=PIECES)
            .map(|piece| center + half * (2.0 * piece as f32 / PIECES as f32 - 1.0) + forward * 4.0)
            .collect();
        let color_at = |index: usize| {
            picture(index as f32 / PIECES as f32).map_or(quiet, |color| mix(quiet, color, lit))
        };
        if selected {
            neon.line(painter, &[center - half, center + half], false, 26.0, |_| {
                glow(accent, 0.45)
            });
        }
        painter.line_segment(
            [center - half - forward, center + half - forward],
            Stroke::new(7.0, Color32::from_rgb(26, 32, 43)),
        );
        painter.line_segment(
            [center - half - forward * 4.5, center + half - forward * 4.5],
            Stroke::new(1.0, theme::WALL.gamma_multiply(if selected { 1.0 } else { 0.45 })),
        );
        let bloom = if active { 0.22 + 0.55 * lit } else { 0.08 };
        neon.line(painter, &face, false, 20.0, |index| glow(color_at(index), bloom));
        neon.line(painter, &face, false, 3.6, |index| {
            glow(mix(color_at(index), Color32::WHITE, 0.25 * lit), 1.0)
        });
        let tip = center + forward * 24.0;
        let side = forward.rot90();
        painter.add(Shape::line(
            vec![
                tip - forward * 5.0 + side * 6.0,
                tip,
                tip - forward * 5.0 - side * 6.0,
            ],
            Stroke::new(
                1.6,
                if selected {
                    accent
                } else {
                    quiet.gamma_multiply(0.8)
                },
            ),
        ));
        let title = view
            .titles
            .get(screen.key())
            .map_or_else(|| screen.key().to_owned(), Clone::clone);
        label(
            painter,
            center - forward * 24.0 - Vec2::new(0.0, 9.0),
            neon,
            &shorten(&title, PLAN_LABEL_CHARS),
            15.0,
            if active { theme::TEXT } else { theme::MUTED },
        );
    }
}

/// Brightness of a color between 0 and 1.
fn peak(color: Color32) -> f32 {
    f32::from(color.r().max(color.g()).max(color.b())) / 255.0
}

/// How much a point that shows `color` shines, from 0 for unlit glass to 1 for anything clearly lit.
fn shine(color: Color32) -> f32 {
    ((peak(color) - 0.13) / 0.12).clamp(0.0, 1.0)
}

/// The core of a light that shows `color`: the brighter it is, the closer to white.
fn hot(color: Color32) -> Color32 {
    let peak = peak(color);
    mix(vivid(color), Color32::WHITE, 0.6 * peak * peak)
}

/// The housing of a light. It disappears in a bright light of its own.
fn housing(color: Color32, colors: &[Color32], bloom: f32) -> Color32 {
    let brightness = colors
        .iter()
        .map(|color| peak(*color) * shine(*color))
        .sum::<f32>()
        / colors.len().max(1) as f32;
    color.gamma_multiply(1.0 - 0.92 * bloom * brightness.sqrt())
}

/// A picture color close to full brightness, for lines that stand for light rather than show a value.
/// Darkness stays dark: a point without light must not look lit.
fn vivid(color: Color32) -> Color32 {
    let amount = 0.6 * shine(color);
    if amount == 0.0 {
        return color;
    }
    let peak = color.r().max(color.g()).max(color.b());
    let scale = |channel: u8| u16::from(channel) * 255 / u16::from(peak);
    let [red, green, blue] = [color.r(), color.g(), color.b()].map(|channel| scale(channel) as u8);
    mix(color, Color32::from_rgb(red, green, blue), amount)
}

/// Unlit glass: the darkest a point of a light looks is half of this.
const GLASS: Color32 = Color32::from_rgb(44, 52, 66);

/// Colors of a light in hardware order. A point that is dark looks like unlit glass, and so does the
/// whole light, almost, while it does not shine.
fn light_colors(view: &PlanView<'_>, light: &Light, count: usize) -> Vec<Color32> {
    let preview = view.preview.get(&light.id);
    let lit = if view.shines(light) { view.look.lit } else { 0.0 };
    (0..count.max(1))
        .map(|index| {
            preview
                .and_then(|colors| colors.get(index))
                .map_or(GLASS, |color| {
                    // The glass shows through where there is no light to cover it.
                    let color = rgb(*color);
                    let glass = mix(GLASS, Color32::BLACK, 0.5 + 0.5 * shine(color));
                    let shown = Color32::from_rgb(
                        color.r().max(glass.r()),
                        color.g().max(glass.g()),
                        color.b().max(glass.b()),
                    );
                    mix(GLASS, shown, 0.25 + 0.75 * lit)
                })
        })
        .collect()
}

fn draw_lights(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    let Look {
        neon, accent, lit, ..
    } = view.look;
    let floor = geometry.room_rect(view.room).bottom();
    for light in &view.room.lights {
        let selected = view.selection.as_ref() == Some(&Selection::Light(light.id.clone()));
        let center = geometry.point(light.x, light.y);
        let shown = view.preview.contains_key(&light.id) && view.shines(light);
        let bloom = if shown { lit } else { 0.0 };
        // The caption goes below the lowest part of the light.
        let mut below = center.y + 18.0;
        let mut highest = center.y - 18.0;
        if light.is_physical() {
            let zones = light_zones(light, view.capacities);
            let colors = light_colors(view, light, zones.len());
            let positions: Vec<Pos2> = zones.iter().map(|zone| geometry.point(zone.x, zone.y)).collect();
            let extent = positions
                .iter()
                .map(|position| position.distance(center))
                .fold(0.0_f32, f32::max);
            if extent < 6.0 {
                // A vertical stack: draw the points as a tube, physically highest on top.
                let mut order: Vec<usize> = (0..zones.len()).collect();
                order.sort_by(|&a, &b| zones[b].z.total_cmp(&zones[a].z));
                let height = (14.0 + order.len() as f32 * 2.6).min(60.0);
                let colors: Vec<Color32> = order.iter().map(|index| colors[*index]).collect();
                draw_tube(painter, view.look, center, height, &colors, (bloom, selected));
                below = center.y + height / 2.0 + 10.0;
                highest = center.y - height / 2.0;
            } else {
                let y = |pick: fn(f32, f32) -> f32| {
                    positions.iter().map(|position| position.y).fold(center.y, pick)
                };
                (highest, below) = (y(f32::min), y(f32::max) + 13.0);
                draw_strip(painter, view.look, center, &positions, &colors, (bloom, selected));
            }
        } else {
            let color = light_colors(view, light, 1)[0];
            let ring = if selected { accent } else { theme::UNLIT };
            neon.disc(painter, center, 46.0, glow(color, 0.5 * bloom));
            painter.circle_filled(center, 8.0, color);
            painter.extend(Shape::dashed_line(
                &circle_points(center, 13.0),
                Stroke::new(if selected { 1.8 } else { 1.1 }, ring),
                3.0,
                3.0,
            ));
        }
        let title = shorten(&light_title(light), PLAN_LABEL_CHARS);
        // A caption that would cross the wall moves above its light.
        let crossing = center.y < floor && below + 22.0 > floor;
        let position = Pos2::new(center.x, if crossing { highest - 32.0 } else { below });
        label(
            painter,
            position,
            neon,
            &title,
            15.0,
            if selected { Color32::WHITE } else { theme::TEXT },
        );
        let note = view.notes.get(&light.id);
        let height = || format!("height {:.2} m", light.z);
        if let Some(detail) = note.cloned().or_else(|| selected.then(height)) {
            let color = if note.is_some() {
                theme::WARNING
            } else {
                theme::MUTED
            };
            label(
                painter,
                position + Vec2::new(0.0, 17.0),
                neon,
                &detail,
                12.5,
                color,
            );
        }
    }
}

/// Points that lie apart on the plan, as a strip of light.
fn draw_strip(
    painter: &egui::Painter,
    look: Look<'_>,
    center: Pos2,
    positions: &[Pos2],
    colors: &[Color32],
    (bloom, selected): (f32, bool),
) {
    let Look { neon, accent, .. } = look;
    if selected {
        neon.line(painter, positions, false, 24.0, |_| glow(accent, 0.40));
    }
    let body = housing(Color32::from_rgb(20, 25, 34), colors, bloom);
    painter.add(Shape::line(positions.to_vec(), Stroke::new(6.0, body)));
    neon.line(painter, positions, false, 24.0, |index| {
        glow(colors[index], 0.85 * bloom * shine(colors[index]))
    });
    // Light between the points, as through a diffuser, and the points themselves.
    neon.line(painter, positions, false, 5.0, |index| {
        glow(hot(colors[index]), 0.55 * bloom * shine(colors[index]))
    });
    for (position, color) in positions.iter().zip(colors) {
        let unlit = 1.0 - bloom * peak(*color).sqrt() * shine(*color);
        painter.circle_filled(*position, 3.4, color.gamma_multiply(unlit));
        let point = mix(hot(*color), Color32::WHITE, 0.35 * peak(*color));
        neon.disc(painter, *position, 5.0, glow(point, 0.9 * bloom * shine(*color)));
    }
    if selected {
        painter.circle_stroke(center, 7.0, Stroke::new(1.6, accent));
    }
}

/// A vertical light bar seen from above, drawn upright so that all its points are visible.
fn draw_tube(
    painter: &egui::Painter,
    look: Look<'_>,
    center: Pos2,
    height: f32,
    colors: &[Color32],
    (bloom, selected): (f32, bool),
) {
    const RADIUS: f32 = 6.0;
    /// Half the width of the light inside.
    const HALF: f32 = 4.6;
    const ROWS: usize = 40;
    let top = center.y - height / 2.0 + RADIUS;
    let length = height - 2.0 * RADIUS;
    let steps = colors.len().max(2) - 1;
    let spine: Vec<Pos2> = (0..=steps)
        .map(|step| Pos2::new(center.x, top + length * step as f32 / steps as f32))
        .collect();
    let color_at = |index: usize| colors[index.min(colors.len() - 1)];
    if selected {
        look.neon
            .line(painter, &spine, false, 34.0, |_| glow(look.accent, 0.45));
    }
    // Overlapping round glows: along a line, every change of color would show as a band.
    let stride = spine.len().div_ceil(8);
    let share = stride as f32 / spine.len() as f32;
    for (index, point) in spine.iter().enumerate().skip(stride / 2).step_by(stride) {
        look.neon.disc(
            painter,
            *point,
            36.0,
            glow(color_at(index), 1.8 * share * bloom * shine(color_at(index))),
        );
    }
    let body = Rect::from_center_size(center, Vec2::new(2.0 * RADIUS, height));
    let glass = housing(Color32::from_rgb(13, 17, 25), colors, bloom);
    painter.rect_filled(body.expand(1.0), RADIUS + 1.0, glass);
    // The light inside: the colors run into each other, and the ends are round.
    let inner = body.shrink2(Vec2::new(RADIUS - HALF, 2.0));
    let mut light = egui::Mesh::default();
    for row in 0..=ROWS {
        let part = row as f32 / ROWS as f32;
        let y = inner.top() + part * inner.height();
        let to_end = (y - inner.top()).min(inner.bottom() - y).min(HALF);
        let half = (HALF * HALF - (HALF - to_end) * (HALF - to_end)).max(0.0).sqrt();
        let place = row * (colors.len() - 1);
        let (from, t) = (place / ROWS, (place % ROWS) as f32 / ROWS as f32);
        let color = mix(color_at(from), color_at(from + 1), t);
        let shade = mix(color, hot(color), 0.9 * bloom);
        light.colored_vertex(Pos2::new(center.x - half, y), shade);
        light.colored_vertex(Pos2::new(center.x + half, y), shade);
        if row > 0 {
            let first = 2 * (row as u32 - 1);
            light.add_triangle(first, first + 1, first + 2);
            light.add_triangle(first + 1, first + 3, first + 2);
        }
    }
    painter.add(Shape::mesh(light));
    look.neon.line(painter, &spine, false, 4.6, |index| {
        glow(hot(color_at(index)), 0.6 * bloom * shine(color_at(index)))
    });
    let outline = if selected {
        Stroke::new(1.6, look.accent)
    } else {
        Stroke::new(1.0, theme::WALL.gamma_multiply(0.7 - 0.5 * bloom))
    };
    painter.rect_stroke(body.expand(1.0), RADIUS + 1.0, outline, StrokeKind::Outside);
}

fn draw_handle(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    let Look { neon, accent, .. } = view.look;
    let Some(item) = view.selection.as_ref() else {
        return;
    };
    let Some(handle) = handle_position(geometry, view.room, item) else {
        return;
    };
    if let Some((x, y)) = position(view.room, item) {
        painter.line_segment(
            [geometry.point(x, y), handle],
            Stroke::new(1.0, accent.gamma_multiply(0.5)),
        );
    }
    neon.disc(painter, handle, 20.0, glow(accent, 0.5));
    painter.circle_filled(handle, 5.5, theme::CANVAS);
    painter.circle_stroke(handle, 5.5, Stroke::new(1.8, accent));
}

/// One meter, drawn at the lower left edge of the canvas.
fn draw_scale(painter: &egui::Painter, rect: Rect, geometry: &Geometry) {
    let start = Pos2::new(rect.left() + 26.0, rect.bottom() - 54.0);
    let end = start + Vec2::new(geometry.scale.min(rect.width() * 0.3), 0.0);
    let stroke = Stroke::new(1.0, theme::UNLIT.gamma_multiply(0.7));
    painter.line_segment([start, end], stroke);
    for tick in [start, end] {
        painter.line_segment([tick, tick - Vec2::new(0.0, 4.0)], stroke);
    }
    painter.text(
        end + Vec2::new(7.0, 0.0),
        Align2::LEFT_CENTER,
        if geometry.scale <= rect.width() * 0.3 {
            "1 m"
        } else {
            ""
        },
        FontId::new(12.0, crate::neon::display_family()),
        theme::UNLIT,
    );
}

/// A caption centered below `anchor`, with a soft shadow so that it stays legible over light.
fn label(painter: &egui::Painter, anchor: Pos2, neon: &Neon, text: &str, size: f32, color: Color32) {
    let lettering = Lettering {
        text,
        size,
        spacing: 0.3,
    };
    let galley = lettering.layout(painter);
    let position = anchor - Vec2::new(galley.size().x / 2.0, 0.0);
    neon.halo(
        painter,
        position,
        &lettering,
        &galley,
        Color32::from_black_alpha(230),
    );
    painter.galley(position, galley, color);
}

fn circle_points(center: Pos2, radius: f32) -> Vec<Pos2> {
    (0..=48)
        .map(|step| {
            let angle = step as f32 / 48.0 * std::f32::consts::TAU;
            center + Vec2::angled(angle) * radius
        })
        .collect()
}

fn hover_details(response: &egui::Response, geometry: &Geometry, view: &PlanView<'_>) {
    if view.drag.is_some() {
        return;
    }
    let Some(pointer) = response.hover_pos() else {
        return;
    };
    let text = match pick(geometry, view, pointer) {
        Some(Selection::Light(id)) => view.room.lights.iter().find(|light| light.id == id).map(|light| {
            format!(
                "{}\n{} · X {:.2} m, Y {:.2} m, height {:.2} m",
                light_title(light),
                crate::names::light_kind(light),
                light.x,
                light.y,
                light.z
            )
        }),
        Some(Selection::Screen(output)) => view.room.screen(&output).map(|screen| {
            let title = view.titles.get(&output).cloned().unwrap_or(output.clone());
            format!(
                "{title}\nDisplay · {:.2} m wide · center height {:.2} m · facing the arrow",
                screen.width, screen.z
            )
        }),
        Some(Selection::Listener) => Some("Listener Anchor · drag to move".into()),
        None => None,
    };
    if let Some(text) = text {
        response.clone().on_hover_text_at_pointer(text);
    }
}

fn interact(ui: &egui::Ui, response: &egui::Response, geometry: &Geometry, view: &mut PlanView<'_>) -> bool {
    let primary = response.drag_started_by(egui::PointerButton::Primary);
    let secondary = response.drag_started_by(egui::PointerButton::Secondary)
        || response.drag_started_by(egui::PointerButton::Middle);
    if (primary || secondary)
        && let Some(pointer) = response.interact_pointer_pos()
    {
        *view.drag = if secondary {
            Some(Drag::Pan)
        } else {
            begin_drag(geometry, view, pointer)
        };
    }
    if response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let picked = pick(geometry, view, pointer);
        let on_handle = view
            .selection
            .as_ref()
            .and_then(|item| handle_position(geometry, view.room, item))
            .is_some_and(|handle| handle.distance(pointer) <= 9.0);
        if response.double_clicked() {
            if let Some(item) = picked {
                *view.selection = Some(item);
                *view.edit_requested = true;
            } else if !on_handle {
                view.canvas.zoom = 1.0;
                view.canvas.pan = Vec2::ZERO;
            }
        } else if !on_handle {
            *view.selection = picked;
        }
    }
    let mut changed = false;
    if response.dragged()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        match view.drag.clone() {
            Some(Drag::Move { item, offset }) => {
                let (px, py) = geometry.room_units(pointer);
                let x = (px + offset.0).clamp(0.0, view.room.width);
                let y = (py + offset.1).clamp(0.0, view.room.height);
                let placed_listener = item == Selection::Listener && view.room.listener.is_none();
                if placed_listener {
                    ensure_listener(view.room, view.listener_display);
                }
                changed = move_item(view.room, &item, x, y) || placed_listener;
            }
            Some(Drag::Rotate { item }) => {
                let shift = ui.input(|input| input.modifiers.shift);
                changed = rotate_item(view.room, &item, geometry, pointer, if shift { 1.0 } else { 5.0 });
            }
            Some(Drag::Pan) => view.canvas.pan += response.drag_delta() / geometry.scale,
            None => {}
        }
    }
    if response.drag_stopped() {
        *view.drag = None;
    }
    changed
}

fn begin_drag(geometry: &Geometry, view: &mut PlanView<'_>, pointer: Pos2) -> Option<Drag> {
    if let Some(item) = view.selection.clone()
        && handle_position(geometry, view.room, &item).is_some_and(|handle| handle.distance(pointer) <= 9.0)
    {
        return Some(Drag::Rotate { item });
    }
    let Some(item) = pick(geometry, view, pointer) else {
        return Some(Drag::Pan);
    };
    *view.selection = Some(item.clone());
    let (x, y) = if item == Selection::Listener {
        let [x, y, _] = resolve_listener(view.room, view.listener_display).origin;
        (x, y)
    } else {
        position(view.room, &item)?
    };
    let (px, py) = geometry.room_units(pointer);
    Some(Drag::Move {
        item,
        offset: (x - px, y - py),
    })
}

fn position(room: &Room, item: &Selection) -> Option<(f64, f64)> {
    match item {
        Selection::Listener => None,
        Selection::Screen(output) => room.screen(output).map(|screen| (screen.x, screen.y)),
        Selection::Light(id) => room
            .lights
            .iter()
            .find(|light| light.id == *id)
            .map(|light| (light.x, light.y)),
    }
}

/// Moves an item in the plan: only X and Y change, never the height.
pub(crate) fn move_item(room: &mut Room, item: &Selection, x: f64, y: f64) -> bool {
    let target = match item {
        Selection::Listener => room
            .listener
            .as_mut()
            .map(|anchor| (&mut anchor.x, &mut anchor.y)),
        Selection::Screen(output) => room
            .screens
            .iter_mut()
            .find(|screen| screen.key() == output)
            .map(|screen| (&mut screen.x, &mut screen.y)),
        Selection::Light(id) => room
            .lights
            .iter_mut()
            .find(|light| light.id == *id)
            .map(|light| (&mut light.x, &mut light.y)),
    };
    match target {
        Some((tx, ty)) if (*tx, *ty) != (x, y) => {
            *tx = x;
            *ty = y;
            true
        }
        _ => false,
    }
}

/// Turns an item toward the pointer, snapped to `step` degrees: a display's facing, or a
/// light's layout axis.
fn rotate_item(room: &mut Room, item: &Selection, geometry: &Geometry, pointer: Pos2, step: f64) -> bool {
    let snap = |degrees: f64| {
        let snapped = (degrees / step).round() * step;
        if snapped > 180.0 { snapped - 360.0 } else { snapped }
    };
    match item {
        Selection::Listener => false,
        Selection::Screen(output) => {
            let Some(screen) = room.screens.iter_mut().find(|screen| screen.key() == output) else {
                return false;
            };
            let delta = pointer - geometry.point(screen.x, screen.y);
            // forward = (−sin a, cos a)
            let angle = snap(f64::from((-delta.x).atan2(delta.y)).to_degrees());
            let changed = screen.rotation != angle;
            screen.rotation = angle;
            changed
        }
        Selection::Light(id) => {
            let Some(light) = room.lights.iter_mut().find(|light| light.id == *id) else {
                return false;
            };
            let delta = pointer - geometry.point(light.x, light.y);
            let angle = snap(f64::from(delta.y.atan2(delta.x)).to_degrees());
            let changed = light.zone_rotation != angle;
            light.zone_rotation = angle;
            changed
        }
    }
}

/// The nearest light within its marker or display within 14 px of its line.
fn pick(geometry: &Geometry, view: &PlanView<'_>, pointer: Pos2) -> Option<Selection> {
    let room = &*view.room;
    if view.game_enabled || room.listener.is_some() {
        let [x, y, _] = resolve_listener(room, view.listener_display).origin;
        if geometry.point(x, y).distance(pointer) <= 12.0 {
            return Some(Selection::Listener);
        }
    }
    let mut best: Option<(f32, Selection)> = None;
    let mut consider = |distance: f32, item: Selection| {
        if best.as_ref().is_none_or(|(current, _)| distance < *current) {
            best = Some((distance, item));
        }
    };
    for light in room.lights.iter().rev() {
        let distance = geometry.point(light.x, light.y).distance(pointer);
        if distance <= 20.0 {
            consider(distance, Selection::Light(light.id.clone()));
        }
    }
    for screen in room.screens.iter().rev() {
        let (center, half, _) = screen_line(geometry, screen);
        let length = half.length();
        let direction = if length > 0.0 { half / length } else { Vec2::X };
        let offset = pointer - center;
        let along = offset.dot(direction).clamp(-length, length);
        let distance = (offset - direction * along).length();
        if distance <= 14.0 {
            consider(distance + 4.0, Selection::Screen(screen.key().to_owned()));
        }
    }
    best.map(|(_, item)| item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_light_looks_hot() {
        let dark = mix(Color32::BLACK, GLASS, 0.5);
        assert_eq!(shine(dark), 0.0);
        assert!(peak(hot(dark)) < 0.16, "a dark point stays dark: {:?}", hot(dark));
        let red = Color32::from_rgb(160, 20, 10);
        assert!(peak(hot(red)) > peak(red));
        assert!(hot(red).r() > hot(red).g());
    }

    #[test]
    fn object_actions_are_clamped_to_the_plan() {
        let bounds = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(200.0, 100.0));
        let actions = ObjectActions {
            selection: Selection::Listener,
            anchor: bounds.max,
            bounds,
            confirm_delete: false,
        };
        let size = Vec2::new(100.0, 40.0);
        assert!(bounds.contains_rect(Rect::from_min_size(actions.position(size), size)));
    }

    #[test]
    fn canvas_requests_an_inspector_only_on_double_click() {
        use egui::{Context, Event, Modifiers, PointerButton, RawInput};

        let context = Context::default();
        theme::apply(&context);
        let neon = Neon::new(&context);
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 500.0));
        let mut room = Room::default();
        let lamp = Light::new("lamp", "Lamp", room.width / 2.0, room.height / 2.0);
        let id = lamp.id.clone();
        room.lights.push(lamp);
        let mut canvas = CanvasState::default();
        let mut selection = None;
        let mut drag = None;
        let mut point = viewport.center();
        let mut frame = |time, pressed: Option<bool>| {
            let events = pressed.map_or_else(Vec::new, |pressed| {
                vec![
                    Event::PointerMoved(point),
                    Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]
            });
            let mut edit_requested = false;
            let mut actions = None;
            let mut output = context.run_ui(
                RawInput {
                    screen_rect: Some(viewport),
                    time: Some(time),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    point = stage(ui.available_rect_before_wrap()).center();
                    show(
                        ui,
                        &mut PlanView {
                            room: &mut room,
                            active: "",
                            listener_display: "",
                            game_enabled: false,
                            screen_overlays: false,
                            selection: &mut selection,
                            edit_requested: &mut edit_requested,
                            actions: &mut actions,
                            drag: &mut drag,
                            canvas: &mut canvas,
                            preview: &HashMap::new(),
                            capacities: &HashMap::new(),
                            palette: &[],
                            mapping: None,
                            titles: &HashMap::new(),
                            notes: &HashMap::new(),
                            look: Look {
                                neon: &neon,
                                accent: theme::ACCENT,
                                second: theme::ACCENT_2,
                                power: 1.0,
                                lit: 1.0,
                                time: 0.0,
                            },
                        },
                    );
                },
            );
            output.textures_delta.clear();
            (selection.clone(), edit_requested)
        };
        frame(0.0, None);
        frame(0.1, Some(true));
        assert_eq!(
            frame(0.15, Some(false)),
            (Some(Selection::Light(id.clone())), false)
        );
        frame(0.25, Some(true));
        assert_eq!(frame(0.3, Some(false)), (Some(Selection::Light(id)), true));
    }

    #[test]
    fn viewport_width_changes_preserve_the_camera_center() {
        let room = Room::default();
        let canvas = CanvasState {
            zoom: 1.6,
            pan: Vec2::new(0.65, -0.5),
            ..CanvasState::default()
        };
        let center = |width| {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0));
            Geometry::new(rect, &room, &canvas).room_units(rect.center())
        };
        let narrow = center(480.0);
        let wide = center(900.0);
        assert!((narrow.0 - wide.0).abs() < 1e-5);
        assert!((narrow.1 - wide.1).abs() < 1e-5);
    }

    #[test]
    fn moving_the_listener_preserves_its_height_heading_and_display() {
        let mut room = Room::default();
        let mut screen = Screen::new("primary", 1.0, 1.0, 1.8);
        screen.z = 1.25;
        room.screens.push(screen);
        ensure_listener(&mut room, "primary");
        let anchor = room.listener.as_mut().expect("explicit anchor");
        anchor.face_display = false;
        anchor.yaw = 75.0;
        let mut expected = anchor.clone();
        expected.x = 2.0;
        expected.y = 2.5;
        assert!(move_item(&mut room, &Selection::Listener, 2.0, 2.5));
        assert_eq!(room.listener, Some(expected));
    }

    #[test]
    fn dragging_changes_plan_position_but_never_height() {
        let mut room = Room::default();
        let mut light = Light::new("lamp", "Lamp", 1.0, 1.0);
        light.z = 1.37;
        room.lights.push(light);
        let mut screen = Screen::new("DP-1", 3.0, 0.5, 1.4);
        screen.z = 1.1;
        room.screens.push(screen);
        assert!(move_item(
            &mut room,
            &Selection::Light(LightId::new("lamp")),
            2.5,
            3.0
        ));
        let light = &room.lights[0];
        assert_eq!((light.x, light.y, light.z), (2.5, 3.0, 1.37));
        assert!(move_item(&mut room, &Selection::Screen("DP-1".into()), 4.0, 1.0));
        assert_eq!(
            (room.screens[0].x, room.screens[0].y, room.screens[0].z),
            (4.0, 1.0, 1.1)
        );
        assert!(!move_item(&mut room, &Selection::Screen("DP-1".into()), 4.0, 1.0));
    }

    #[test]
    fn rotation_handle_turns_toward_the_pointer() {
        let mut room = Room::default();
        room.screens.push(Screen::new("DP-1", 3.0, 2.0, 1.4));
        room.lights.push(Light::new("lamp", "Lamp", 1.0, 1.0));
        let geometry = Geometry {
            scale: 100.0,
            origin: Pos2::ZERO,
        };
        let screen = Selection::Screen("DP-1".into());
        // Pointer to the right of the display center: it faces +X, rotation −90°.
        assert!(rotate_item(
            &mut room,
            &screen,
            &geometry,
            Pos2::new(400.0, 200.0),
            5.0
        ));
        assert_eq!(room.screens[0].rotation, -90.0);
        let axes = room.screens[0].axes();
        assert!((axes.forward[0] - 1.0).abs() < 1e-9);
        let lamp = Selection::Light(LightId::new("lamp"));
        assert!(rotate_item(
            &mut room,
            &lamp,
            &geometry,
            Pos2::new(100.0, 200.0),
            5.0
        ));
        assert_eq!(room.lights[0].zone_rotation, 90.0);
        assert_eq!(room.lights[0].z, 0.0, "rotation leaves height alone");
    }
}
