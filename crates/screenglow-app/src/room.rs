//! The room plan: a top view of displays, lights and virtual sources.
//!
//! Dragging an object changes only its plan position (X, Y); height (Z) has its own control
//! in the inspector, so moving across the plan never changes elevation. The selected object
//! has a rotation handle. The canvas zooms with the scroll wheel and pans by dragging empty
//! space. Light Mapping lines are drawn from the exact baked weights of the selected light;
//! the optional screen field in front of the display is an approximate illustration.
#![expect(
    clippy::cast_possible_truncation,
    reason = "room coordinates are small and are drawn as f32 pixels"
)]

use std::collections::HashMap;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2,
};
use screenglow_core::color::Rgb8;
use screenglow_core::game::resolve_listener;
use screenglow_core::geometry::{Zone, default_zones, device_zones};
use screenglow_core::model::{DeviceId, Light, LightId, Room, Screen};
use screenglow_core::spatial::PointMapping;

use crate::names::{PLAN_LABEL_CHARS, light_title, shorten};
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
        ((rect.width() - 64.0) / width)
            .min((rect.height() - 64.0) / height)
            .max(1.0)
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
    zoom_on_scroll(ui, &response, rect, view);
    let geometry = Geometry::new(rect, view.room, view.canvas);
    let room_rect = Rect::from_min_max(geometry.origin, geometry.point(view.room.width, view.room.height));
    painter.rect_filled(rect, 0.0, theme::CANVAS);
    painter.rect_filled(room_rect, 8.0, theme::ROOM);
    draw_grid(&painter.with_clip_rect(room_rect), &geometry, view.room);
    let clipped = painter.with_clip_rect(rect);
    if view.screen_overlays && view.canvas.show_field {
        draw_field(&clipped.with_clip_rect(room_rect), &geometry, view);
    }
    if view.canvas.show_influence {
        draw_influence(&clipped, &geometry, view);
    }
    painter.rect_stroke(
        room_rect,
        8.0,
        Stroke::new(1.5, theme::ROOM_EDGE),
        StrokeKind::Inside,
    );
    if view.screen_overlays && view.canvas.show_mapping {
        draw_mapping(&clipped, &geometry, view);
    }
    draw_screens(&clipped, &geometry, view);
    draw_lights(&clipped, &geometry, view);
    draw_listener(&clipped, &geometry, view);
    draw_handle(&clipped, &geometry, view);
    draw_scale(&clipped, rect, &geometry);
    if view.canvas.place_listener && view.game_enabled {
        painter.text(
            rect.center_top() + Vec2::new(0.0, 10.0),
            Align2::CENTER_TOP,
            "Click the room to place the Listener Anchor",
            FontId::proportional(14.0),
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
        theme::ACCENT
    } else {
        Color32::LIGHT_BLUE
    };
    painter.circle_filled(point, 6.0, color);
    painter.arrow(point, direction * 34.0, Stroke::new(2.0, color));
    painter.text(
        point + Vec2::new(10.0, 5.0),
        Align2::LEFT_TOP,
        "Listener",
        FontId::proportional(12.0),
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

fn draw_grid(painter: &egui::Painter, geometry: &Geometry, room: &Room) {
    let step = if geometry.scale > 90.0 { 0.25 } else { 0.5 };
    let stroke = Stroke::new(1.0, Color32::from_rgb(30, 37, 47));
    let major = Stroke::new(1.0, Color32::from_rgb(38, 47, 60));
    let mut x = 0.0;
    while x <= room.width + 1e-9 {
        let line = if (x % 1.0).abs() < 1e-9 { major } else { stroke };
        painter.line_segment([geometry.point(x, 0.0), geometry.point(x, room.height)], line);
        x += step;
    }
    let mut y = 0.0;
    while y <= room.height + 1e-9 {
        let line = if (y % 1.0).abs() < 1e-9 { major } else { stroke };
        painter.line_segment([geometry.point(0.0, y), geometry.point(room.width, y)], line);
        y += step;
    }
}

/// An approximate, illustrative spread of the whole-frame left/center/right colors in front
/// of the active display and its ambient color on the wall behind it. Not the exact mapping.
fn draw_field(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    const RINGS: usize = 7;
    if view.palette.len() < 4 {
        return;
    }
    let Some(screen) = view.room.screen(view.active) else {
        return;
    };
    let (center, half, forward) = screen_line(geometry, screen);
    let width = half.length() * 2.0;
    let right = if width > 0.0 {
        half / half.length()
    } else {
        Vec2::X
    };
    for ring in 0..RINGS {
        let near = ring as f32 / RINGS as f32;
        let far = (ring + 1) as f32 / RINGS as f32;
        let depth = |t: f32| t * width * 1.4;
        let spread = |t: f32| 1.0 + 0.6 * t;
        let alpha = 0.26 * (1.0 - near).powf(1.4);
        for (section, from, to) in [
            (0, -0.5_f32, -1.0 / 6.0),
            (1, -1.0 / 6.0, 1.0 / 6.0),
            (2, 1.0 / 6.0, 0.5),
        ] {
            let corner = |t: f32, u: f32| center + forward * depth(t) + right * (u * width * spread(t));
            let quad = vec![
                corner(near, from),
                corner(near, to),
                corner(far, to),
                corner(far, from),
            ];
            painter.add(Shape::convex_polygon(
                quad,
                rgb(view.palette[section]).gamma_multiply(alpha),
                Stroke::NONE,
            ));
        }
    }
    let ambient = rgb(view.palette[3]);
    for ring in 0..4 {
        let t = ring as f32 / 4.0;
        let quad = vec![
            center - right * width * 0.5 * (1.0 + t) - forward * (t * width * 0.25),
            center + right * width * 0.5 * (1.0 + t) - forward * (t * width * 0.25),
            center + right * width * 0.5 * (1.2 + t) - forward * ((t + 0.25) * width * 0.25),
            center - right * width * 0.5 * (1.2 + t) - forward * ((t + 0.25) * width * 0.25),
        ];
        painter.add(Shape::convex_polygon(
            quad,
            ambient.gamma_multiply(0.18 * (1.0 - t)),
            Stroke::NONE,
        ));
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
                    theme::ACCENT.gamma_multiply(0.15 + 0.6 * weight),
                ),
            );
            painter.circle_filled(*target, 2.0 + 3.0 * weight, theme::ACCENT.gamma_multiply(0.8));
        }
    }
}

fn draw_screens(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    let font = FontId::proportional(13.0);
    for screen in &view.room.screens {
        let (center, half, forward) = screen_line(geometry, screen);
        let selected = view.selection.as_ref() == Some(&Selection::Screen(screen.key().to_owned()));
        let active = screen.key() == view.active;
        let color = if active { theme::ACCENT } else { theme::MUTED };
        // Body: the back is dark, the front face is a bright line on the facing side.
        let body = Stroke::new(if selected { 9.0 } else { 7.0 }, Color32::from_rgb(52, 60, 72));
        painter.line_segment([center - half, center + half], body);
        let face = forward * 3.5;
        painter.line_segment(
            [center - half + face, center + half + face],
            Stroke::new(3.0, color),
        );
        if selected {
            painter.line_segment(
                [center - half - forward * 6.0, center + half - forward * 6.0],
                Stroke::new(1.0, theme::OUTLINE.gamma_multiply(0.5)),
            );
            painter.line_segment(
                [center - half + forward * 9.0, center + half + forward * 9.0],
                Stroke::new(1.0, theme::OUTLINE.gamma_multiply(0.5)),
            );
        }
        let tip = center + forward * 26.0;
        let side = Vec2::new(-forward.y, forward.x) * 5.0;
        painter.add(Shape::convex_polygon(
            vec![tip, tip - forward * 8.0 + side, tip - forward * 8.0 - side],
            color,
            Stroke::NONE,
        ));
        let title = view
            .titles
            .get(screen.key())
            .map_or_else(|| screen.key().to_owned(), Clone::clone);
        label(
            painter,
            center - forward * 24.0,
            Align2::CENTER_CENTER,
            shorten(&title, PLAN_LABEL_CHARS),
            font.clone(),
            if active { theme::TEXT } else { theme::MUTED },
        );
    }
}

/// Colors of a light in hardware order, black when unknown.
fn light_colors(view: &PlanView<'_>, light: &Light, count: usize) -> Vec<Color32> {
    let preview = view.preview.get(&light.id);
    (0..count.max(1))
        .map(|index| {
            preview
                .and_then(|colors| colors.get(index))
                .map_or(Color32::from_rgb(70, 78, 92), |color| rgb(*color))
        })
        .collect()
}

fn draw_lights(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    let font = FontId::proportional(13.0);
    let small = FontId::proportional(11.0);
    for light in &view.room.lights {
        let selected = view.selection.as_ref() == Some(&Selection::Light(light.id.clone()));
        let center = geometry.point(light.x, light.y);
        let outline = Stroke::new(
            if selected { 2.5 } else { 1.2 },
            if selected { theme::ACCENT } else { theme::OUTLINE },
        );
        let mut label_offset = 22.0;
        if light.is_physical() {
            let zones = light_zones(light, view.capacities);
            let colors = light_colors(view, light, zones.len());
            let positions: Vec<Pos2> = zones.iter().map(|zone| geometry.point(zone.x, zone.y)).collect();
            let extent = positions
                .iter()
                .map(|position| position.distance(center))
                .fold(0.0_f32, f32::max);
            if extent < 6.0 {
                // A vertical stack: draw the points as a capsule, physically highest on top.
                let mut order: Vec<usize> = (0..zones.len()).collect();
                order.sort_by(|&a, &b| zones[b].z.total_cmp(&zones[a].z));
                let count = order.len().max(1);
                let height = (8.0 + count as f32 * 2.6).min(52.0);
                let capsule = Rect::from_center_size(center, Vec2::new(14.0, height));
                painter.rect_filled(capsule.expand(2.0), CornerRadius::same(7), theme::CANVAS);
                let cell = height / count as f32;
                for (row, index) in order.iter().enumerate() {
                    let top = capsule.top() + row as f32 * cell;
                    let cell_rect = Rect::from_min_max(
                        Pos2::new(capsule.left(), top),
                        Pos2::new(capsule.right(), top + cell + 0.4),
                    );
                    painter.rect_filled(cell_rect, CornerRadius::ZERO, colors[*index]);
                }
                painter.rect_stroke(
                    capsule.expand(1.0),
                    CornerRadius::same(7),
                    outline,
                    StrokeKind::Outside,
                );
                label_offset = height / 2.0 + 10.0;
            } else {
                if positions.len() > 1 {
                    painter.add(Shape::line(positions.clone(), Stroke::new(7.0, theme::CANVAS)));
                }
                for (position, color) in positions.iter().zip(&colors) {
                    painter.circle_filled(*position, 4.5, *color);
                }
                painter.circle_stroke(center, 6.0, outline);
                if selected {
                    for position in &positions {
                        painter.circle_stroke(*position, 5.5, Stroke::new(1.0, theme::ACCENT));
                    }
                }
            }
        } else {
            let color = light_colors(view, light, 1)[0];
            painter.circle_filled(center, 11.0, color.gamma_multiply(0.85));
            painter.extend(Shape::dashed_line(
                &circle_points(center, 13.0),
                outline,
                3.0,
                3.0,
            ));
            label_offset = 18.0;
        }
        label(
            painter,
            center + Vec2::new(0.0, label_offset),
            Align2::CENTER_TOP,
            shorten(&light_title(light), PLAN_LABEL_CHARS),
            font.clone(),
            theme::TEXT,
        );
        label(
            painter,
            center + Vec2::new(0.0, label_offset + 16.0),
            Align2::CENTER_TOP,
            format!("height {:.2} m", light.z),
            small.clone(),
            theme::MUTED,
        );
    }
}

fn draw_handle(painter: &egui::Painter, geometry: &Geometry, view: &PlanView<'_>) {
    let Some(item) = view.selection.as_ref() else {
        return;
    };
    let Some(handle) = handle_position(geometry, view.room, item) else {
        return;
    };
    let anchor = match item {
        Selection::Listener => None,
        Selection::Screen(output) => view
            .room
            .screen(output)
            .map(|screen| geometry.point(screen.x, screen.y)),
        Selection::Light(id) => view
            .room
            .lights
            .iter()
            .find(|light| light.id == *id)
            .map(|light| geometry.point(light.x, light.y)),
    };
    if let Some(anchor) = anchor {
        painter.line_segment(
            [anchor, handle],
            Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.6)),
        );
    }
    painter.circle_filled(handle, 6.5, theme::CANVAS);
    painter.circle_stroke(handle, 6.5, Stroke::new(2.0, theme::ACCENT));
}

fn draw_scale(painter: &egui::Painter, rect: Rect, geometry: &Geometry) {
    let start = Pos2::new(rect.left() + 14.0, rect.bottom() - 16.0);
    let end = start + Vec2::new(geometry.scale, 0.0);
    let stroke = Stroke::new(1.5, theme::MUTED);
    painter.line_segment([start, end], stroke);
    painter.line_segment([start, start - Vec2::new(0.0, 5.0)], stroke);
    painter.line_segment([end, end - Vec2::new(0.0, 5.0)], stroke);
    painter.text(
        end + Vec2::new(6.0, 0.0),
        Align2::LEFT_CENTER,
        "1 m · top view · scroll to zoom, drag empty space to pan",
        FontId::proportional(11.0),
        theme::MUTED,
    );
}

/// Text with a translucent backdrop so labels stay legible over the plan.
fn label(painter: &egui::Painter, anchor: Pos2, align: Align2, text: String, font: FontId, color: Color32) {
    let galley = painter.layout_no_wrap(text, font, color);
    let rect = align.anchor_size(anchor, galley.size());
    painter.rect_filled(
        rect.expand2(Vec2::new(4.0, 1.0)),
        4.0,
        theme::CANVAS.gamma_multiply(0.75),
    );
    painter.galley(rect.min, galley, color);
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
                    point = ui.available_rect_before_wrap().center();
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
