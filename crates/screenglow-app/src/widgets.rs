//! Small shared widgets: truncated labels, segmented choices, swatches and the point range
//! selector with its two independent handles.
#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "pixel layout converts small counts and coordinates between f32 and usize"
)]

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Response, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::theme;

/// A single-line label that ends with an ellipsis when it does not fit; hovering shows the
/// full text.
pub(crate) fn truncated(ui: &mut Ui, text: impl Into<egui::WidgetText>) -> Response {
    ui.add(egui::Label::new(text).truncate())
}

/// Converts hue, saturation and value (all 0–1) to an sRGB color.
pub(crate) fn hsv_to_rgb(hue: f32, saturation: f32, value: f32) -> [u8; 3] {
    let hue = hue.rem_euclid(1.0) * 6.0;
    let sector = hue.floor();
    let fraction = hue - sector;
    let (p, q, t) = (
        value * (1.0 - saturation),
        value * (1.0 - saturation * fraction),
        value * (1.0 - saturation * (1.0 - fraction)),
    );
    let (red, green, blue) = match sector as u8 % 6 {
        0 => (value, t, p),
        1 => (q, value, p),
        2 => (p, value, t),
        3 => (p, q, value),
        4 => (t, p, value),
        _ => (value, p, q),
    };
    let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    [byte(red), byte(green), byte(blue)]
}

/// Converts an sRGB color to hue, saturation and value (all 0–1).
pub(crate) fn rgb_to_hsv(color: [u8; 3]) -> (f32, f32, f32) {
    let hsv =
        screenglow_core::color::rgb_to_hsv(f64::from(color[0]), f64::from(color[1]), f64::from(color[2]));
    (hsv.hue as f32, hsv.saturation as f32, (hsv.value / 255.0) as f32)
}

/// A hue, saturation and brightness picker: a saturation/brightness square above a hue
/// strip. Returns whether the color changed.
pub(crate) fn hsv_picker(ui: &mut Ui, id: Id, color: &mut [u8; 3]) -> bool {
    const COLUMNS: usize = 24;
    const ROWS: usize = 12;
    let width = ui.available_width().clamp(160.0, 260.0);
    // Keep the hue while saturation or brightness is zero, when the color alone loses it.
    let stored: Option<(f32, f32, f32)> = ui.data(|data| data.get_temp(id));
    let (mut hue, mut saturation, mut value) = match stored {
        Some(hsv) if hsv_to_rgb(hsv.0, hsv.1, hsv.2) == *color => hsv,
        _ => rgb_to_hsv(*color),
    };
    let (square, square_response) = ui.allocate_exact_size(Vec2::new(width, 120.0), Sense::click_and_drag());
    ui.add_space(4.0);
    let (strip, strip_response) = ui.allocate_exact_size(Vec2::new(width, 16.0), Sense::click_and_drag());
    let painter = ui.painter();
    let mut mesh = egui::Mesh::default();
    for row in 0..=ROWS {
        for column in 0..=COLUMNS {
            let s = column as f32 / COLUMNS as f32;
            let v = 1.0 - row as f32 / ROWS as f32;
            let [red, green, blue] = hsv_to_rgb(hue, s, v);
            let position = square.min + Vec2::new(s * square.width(), (1.0 - v) * square.height());
            mesh.colored_vertex(position, Color32::from_rgb(red, green, blue));
        }
    }
    let stride = (COLUMNS + 1) as u32;
    for row in 0..ROWS as u32 {
        for column in 0..COLUMNS as u32 {
            let corner = row * stride + column;
            mesh.add_triangle(corner, corner + 1, corner + stride);
            mesh.add_triangle(corner + 1, corner + stride + 1, corner + stride);
        }
    }
    let mut hues = egui::Mesh::default();
    for step in 0..=36 {
        let h = step as f32 / 36.0;
        let [red, green, blue] = hsv_to_rgb(h, 1.0, 1.0);
        let x = strip.left() + h * strip.width();
        hues.colored_vertex(Pos2::new(x, strip.top()), Color32::from_rgb(red, green, blue));
        hues.colored_vertex(Pos2::new(x, strip.bottom()), Color32::from_rgb(red, green, blue));
        if step > 0 {
            let base = (step as u32 - 1) * 2;
            hues.add_triangle(base, base + 1, base + 2);
            hues.add_triangle(base + 1, base + 3, base + 2);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
    painter.add(egui::Shape::mesh(hues));
    painter.rect_stroke(
        square,
        CornerRadius::same(3),
        Stroke::new(1.0, theme::ROOM_EDGE),
        StrokeKind::Outside,
    );
    painter.rect_stroke(
        strip,
        CornerRadius::same(3),
        Stroke::new(1.0, theme::ROOM_EDGE),
        StrokeKind::Outside,
    );
    let mut changed = false;
    if (square_response.dragged() || square_response.clicked())
        && let Some(pointer) = square_response.interact_pointer_pos()
    {
        saturation = ((pointer.x - square.left()) / square.width()).clamp(0.0, 1.0);
        value = 1.0 - ((pointer.y - square.top()) / square.height()).clamp(0.0, 1.0);
        changed = true;
    }
    if (strip_response.dragged() || strip_response.clicked())
        && let Some(pointer) = strip_response.interact_pointer_pos()
    {
        hue = ((pointer.x - strip.left()) / strip.width()).clamp(0.0, 0.999);
        changed = true;
    }
    let marker = square.min + Vec2::new(saturation * square.width(), (1.0 - value) * square.height());
    let painter = ui.painter();
    painter.circle_stroke(marker, 6.0, Stroke::new(2.0, Color32::WHITE));
    painter.circle_stroke(marker, 7.5, Stroke::new(1.0, Color32::BLACK));
    let hue_x = strip.left() + hue * strip.width();
    painter.rect_stroke(
        Rect::from_center_size(
            Pos2::new(hue_x, strip.center().y),
            Vec2::new(6.0, strip.height() + 4.0),
        ),
        CornerRadius::same(2),
        Stroke::new(2.0, Color32::WHITE),
        StrokeKind::Outside,
    );
    square_response.on_hover_text("Saturation (left to right) and brightness (bottom to top)");
    strip_response.on_hover_text("Hue");
    if changed {
        *color = hsv_to_rgb(hue, saturation, value);
    }
    ui.data_mut(|data| data.insert_temp(id, (hue, saturation, value)));
    changed
}

/// A small round status indicator.
pub(crate) fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

/// A small button with a drawn power symbol (a circle open at the top and a vertical bar).
///
/// No bundled font has the Unicode power symbol, so it is drawn, in the button's text color.
pub(crate) fn power_button(ui: &mut Ui) -> Response {
    // Two spaces give the same size as the neighboring glyph buttons.
    let response = ui.add(egui::Button::new("  ").small());
    let color = ui.style().interact(&response).fg_stroke.color;
    paint_power_symbol(ui, response.rect, color, 1.6);
    response
}

pub(crate) fn lighting_power_button(ui: &mut Ui, running: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(52.0), Sense::click());
    let label = if running {
        "Lighting is on. Stop lighting"
    } else {
        "Lighting is off. Start lighting"
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let visuals = ui.style().interact(&response);
    let fill = if running {
        theme::ACCENT.gamma_multiply(if response.hovered() { 0.65 } else { 0.45 })
    } else {
        visuals.bg_fill
    };
    let radius = rect.width()
        * if response.is_pointer_button_down_on() {
            0.44
        } else {
            0.48
        };
    ui.painter()
        .circle(rect.center(), radius, fill, visuals.bg_stroke);
    paint_power_symbol(
        ui,
        rect.shrink(5.0),
        if running {
            theme::ACCENT
        } else {
            visuals.fg_stroke.color
        },
        2.5,
    );
    response.on_hover_text(label)
}

pub(crate) fn controls_toggle(ui: &mut Ui, expanded: bool) -> Response {
    let label = if expanded {
        "Collapse lighting controls"
    } else {
        "Expand lighting controls"
    };
    let response = ui.add(egui::Button::new(" ").min_size(Vec2::splat(26.0)));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let center = response.rect.center();
    let rise = if expanded { 3.0 } else { -3.0 };
    let stroke = Stroke::new(1.7, ui.style().interact(&response).fg_stroke.color);
    let tip = center - Vec2::new(0.0, rise);
    ui.painter()
        .line_segment([center + Vec2::new(-5.0, rise), tip], stroke);
    ui.painter()
        .line_segment([tip, center + Vec2::new(5.0, rise)], stroke);
    response.on_hover_text(label)
}

fn paint_power_symbol(ui: &Ui, rect: egui::Rect, color: Color32, width: f32) {
    let center = rect.center();
    let radius = 0.3 * rect.height().min(rect.width());
    let stroke = Stroke::new(width, color);
    let gap = 40_f32.to_radians();
    let start = -std::f32::consts::FRAC_PI_2 + gap;
    let sweep = std::f32::consts::TAU - 2.0 * gap;
    let points: Vec<Pos2> = (0..=24)
        .map(|step| {
            let angle = start + sweep * step as f32 / 24.0;
            center + radius * Vec2::new(angle.cos(), angle.sin())
        })
        .collect();
    let painter = ui.painter();
    painter.add(egui::Shape::line(points, stroke));
    painter.line_segment(
        [
            center - Vec2::new(0.0, radius * 1.2),
            center - Vec2::new(0.0, radius * 0.15),
        ],
        stroke,
    );
}

/// A muted secondary line.
pub(crate) fn hint(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).small().color(theme::MUTED)).wrap());
}

/// A section title.
pub(crate) fn section(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).size(15.0).strong().color(theme::TEXT));
    ui.add_space(2.0);
}

/// One row of mutually exclusive buttons; returns whether the value changed.
pub(crate) fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (option, label) in options {
            let selected = *value == *option;
            let text = RichText::new(*label).color(if selected { theme::ACCENT } else { theme::TEXT });
            if ui.add(egui::Button::new(text).selected(selected)).clicked() && !selected {
                *value = *option;
                changed = true;
            }
        }
    });
    changed
}

/// A clickable color swatch.
pub(crate) fn swatch(ui: &mut Ui, color: Color32, size: f32, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(4), color);
    let stroke = if selected {
        Stroke::new(2.0, theme::OUTLINE)
    } else if response.hovered() {
        Stroke::new(1.5, theme::ACCENT)
    } else {
        Stroke::new(1.0, theme::ROOM_EDGE)
    };
    painter.rect_stroke(rect, CornerRadius::same(4), stroke, StrokeKind::Inside);
    response
}

/// One point of a fixture in the range selector, in physical order (index 0 = bottom).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PointCell {
    /// Hardware index.
    pub(crate) index: usize,
    /// Current preview color.
    pub(crate) color: Color32,
    /// Whether the current mask selects it.
    pub(crate) selected: bool,
}

/// What the user did in the point range selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointAction {
    /// Nothing changed.
    None,
    /// The handles moved: inclusive physical ranks from bottom.
    Range(usize, usize),
    /// A single point was clicked (physical rank from bottom).
    Toggle(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grip {
    Low,
    High,
    Both { low: usize, high: usize, from: usize },
}

#[expect(
    clippy::too_many_lines,
    reason = "one custom widget: drawing and pointer handling"
)]
/// Draws a fixture as a column of points (top at the top) with a two-handle range slider
/// beside it. Each handle moves independently; dragging between them moves both; clicking a
/// point toggles it.
pub(crate) fn point_range(
    ui: &mut Ui,
    id: Id,
    cells: &[PointCell],
    range: (usize, usize),
    highlight: Color32,
) -> PointAction {
    let count = cells.len();
    if count == 0 {
        return PointAction::None;
    }
    let cell_height = (280.0 / count as f32).clamp(5.0, 18.0);
    let column_width = 34.0;
    let track_offset = column_width + 30.0;
    let height = cell_height * count as f32;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(track_offset + 150.0, height + 16.0),
        Sense::click_and_drag(),
    );
    let painter = ui.painter_at(rect);
    let top = rect.top() + 8.0;
    let bottom = top + height;
    let column = Rect::from_min_max(
        Pos2::new(rect.left() + 4.0, top),
        Pos2::new(rect.left() + 4.0 + column_width, bottom),
    );
    // Rank r occupies the cell whose center is at center(r); rank 0 is the bottom cell.
    let center = |rank: usize| bottom - (rank as f32 + 0.5) * cell_height;
    let rank_at = |y: f32| {
        let value = ((bottom - y) / cell_height - 0.5).round();
        (value.max(0.0) as usize).min(count - 1)
    };
    painter.rect_filled(column.expand(3.0), CornerRadius::same(6), theme::ROOM);
    for (rank, cell) in cells.iter().enumerate() {
        let cell_rect = Rect::from_center_size(
            Pos2::new(column.center().x, center(rank)),
            Vec2::new(column_width, (cell_height - 1.5).max(2.0)),
        );
        let fill = if cell.selected { highlight } else { cell.color };
        painter.rect_filled(cell_rect, CornerRadius::same(2), fill);
        if cell.selected {
            painter.rect_stroke(
                cell_rect,
                CornerRadius::same(2),
                Stroke::new(1.5, theme::OUTLINE),
                StrokeKind::Inside,
            );
        }
    }
    let (low, high) = (range.0.min(range.1), range.0.max(range.1).min(count - 1));
    let track_x = rect.left() + track_offset;
    painter.line_segment(
        [
            Pos2::new(track_x, center(count - 1)),
            Pos2::new(track_x, center(0)),
        ],
        Stroke::new(4.0, theme::ROOM_EDGE),
    );
    painter.line_segment(
        [Pos2::new(track_x, center(high)), Pos2::new(track_x, center(low))],
        Stroke::new(6.0, highlight),
    );
    // Bracket from the column to the selected range.
    let bracket = Stroke::new(1.5, highlight.gamma_multiply(0.8));
    painter.line_segment(
        [
            Pos2::new(column.right() + 4.0, center(high)),
            Pos2::new(track_x - 9.0, center(high)),
        ],
        bracket,
    );
    painter.line_segment(
        [
            Pos2::new(column.right() + 4.0, center(low)),
            Pos2::new(track_x - 9.0, center(low)),
        ],
        bracket,
    );
    let font = FontId::proportional(12.0);
    for (rank, name) in [(high, "End"), (low, "Start")] {
        let handle = Pos2::new(track_x, center(rank));
        painter.circle_filled(handle, 8.0, theme::OUTLINE);
        painter.circle_stroke(handle, 8.0, Stroke::new(2.0, highlight));
        if name == "Start" && low == high {
            continue;
        }
        let offset = if name == "End" && low != high { -2.0 } else { 2.0 };
        painter.text(
            Pos2::new(track_x + 14.0, center(rank) + offset),
            Align2::LEFT_CENTER,
            format!("{name}: point {}", rank + 1),
            font.clone(),
            theme::TEXT,
        );
    }
    painter.text(
        Pos2::new(column.right() + 8.0, top - 2.0),
        Align2::LEFT_BOTTOM,
        "top",
        FontId::proportional(10.0),
        theme::MUTED,
    );

    let mut action = PointAction::None;
    let grip_id = id.with("grip");
    if response.drag_started()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let near =
            |rank: usize| (pointer.y - center(rank)).abs() <= 10.0 && (pointer.x - track_x).abs() <= 14.0;
        let pointed = rank_at(pointer.y);
        let grip = if near(high) && (pointer.y < center(high) || !near(low)) {
            Some(Grip::High)
        } else if near(low) {
            Some(Grip::Low)
        } else if pointer.x > column.right() + 6.0 && (low..=high).contains(&pointed) && low != high {
            Some(Grip::Both {
                low,
                high,
                from: pointed,
            })
        } else if pointer.x > column.right() + 6.0 {
            // Jump the nearer handle to the pointer.
            if pointed.abs_diff(high) <= pointed.abs_diff(low) {
                Some(Grip::High)
            } else {
                Some(Grip::Low)
            }
        } else {
            None
        };
        ui.data_mut(|data| data.insert_temp(grip_id, grip));
    }
    if response.dragged()
        && let Some(pointer) = response.interact_pointer_pos()
        && let Some(Some(grip)) = ui.data(|data| data.get_temp::<Option<Grip>>(grip_id))
    {
        let pointed = rank_at(pointer.y);
        let next = match grip {
            Grip::Low => (pointed.min(high), high),
            Grip::High => (low, pointed.max(low)),
            Grip::Both {
                low: start_low,
                high: start_high,
                from,
            } => {
                let width = start_high - start_low;
                let shifted = (start_low + pointed).saturating_sub(from).min(count - 1 - width);
                (shifted, shifted + width)
            }
        };
        if next != (low, high) {
            action = PointAction::Range(next.0, next.1);
        }
    }
    if response.drag_stopped() {
        ui.data_mut(|data| data.remove::<Option<Grip>>(grip_id));
    }
    if response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
        && column.expand(3.0).contains(pointer)
    {
        action = PointAction::Toggle(rank_at(pointer.y));
    }
    if let Some(pointer) = response.hover_pos()
        && column.contains(pointer)
    {
        let rank = rank_at(pointer.y);
        response.on_hover_text_at_pointer(format!(
            "Point {} from the bottom · hardware index {}",
            rank + 1,
            cells[rank].index
        ));
    }
    action
}

/// Toggles the inspector using a pane icon with its own accessible label.
pub(crate) fn inspector_button(ui: &mut egui::Ui, visible: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(34.0, 28.0), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, visible, "Inspector"));
    let visuals = ui.style().interact_selectable(&response, visible);
    let painter = ui.painter();
    painter.rect(
        rect,
        visuals.corner_radius,
        visuals.weak_bg_fill,
        visuals.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let icon = egui::Rect::from_center_size(rect.center(), egui::vec2(18.0, 14.0));
    let stroke = visuals.fg_stroke;
    painter.rect_stroke(icon, 2.0, stroke, egui::StrokeKind::Inside);
    let divider = icon.right() - 6.0;
    painter.vline(divider, icon.y_range(), stroke);
    if visible {
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(divider + 1.0, icon.top() + 2.0),
                icon.max - egui::vec2(2.0, 2.0),
            ),
            1.0,
            stroke.color,
        );
    }
    response
}
