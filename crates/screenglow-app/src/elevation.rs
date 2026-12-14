//! Vertical correspondence views of the selected light: a side (elevation) view and a map
//! of the display image. Both are drawn from the exact baked mapping, never from a second
//! spatial model.
#![expect(
    clippy::cast_possible_truncation,
    reason = "room coordinates are small and are drawn as f32 pixels"
)]

use eframe::egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use screenglow_core::color::Rgb8;
use screenglow_core::model::Screen;
use screenglow_core::spatial::PointMapping;
use screenglow_core::surface::{SurfaceGeometry, SurfaceTarget};

use crate::theme;

/// Inputs shared by both views.
pub(crate) struct MappingView<'a> {
    /// The display the mapping was baked for.
    pub(crate) screen: &'a Screen,
    /// The exact per-point lookups in hardware order.
    pub(crate) mapping: &'a [PointMapping],
    /// Live colors per hardware index (preview), if any.
    pub(crate) colors: Option<&'a [Rgb8]>,
    /// The current screen palette (whole frame, then bands); may be empty.
    pub(crate) palette: &'a [Rgb8],
    /// Number of bands the mapping was baked with.
    pub(crate) bands: usize,
}

fn rgb(color: Rgb8) -> Color32 {
    Color32::from_rgb(color[0], color[1], color[2])
}

/// The image area one tap reads, in normalized coordinates: a horizontal span (`None` for
/// full-width means), a vertical span (`None` for the whole height), and whether it is an
/// ambient or whole-frame mean. Traditional palette taps use `bands` bands; Physical surface
/// taps (rows and cells after the region colors) use the capture grid.
pub(crate) struct TapArea {
    pub(crate) u: Option<(f64, f64)>,
    pub(crate) v: Option<(f64, f64)>,
    pub(crate) diffuse: bool,
}

pub(crate) fn tap_area(index: usize, bands: usize) -> Option<TapArea> {
    let geometry = SurfaceGeometry::capture();
    let span = |start: usize, count: usize| (start as f64 / count as f64, (start + 1) as f64 / count as f64);
    Some(match geometry.target(index)? {
        SurfaceTarget::Region { row, section } => TapArea {
            u: (section < 3).then(|| span(section, 3)),
            v: (row > 0 && bands > 0).then(|| span(row - 1, bands)),
            diffuse: row == 0 || section == 3,
        },
        SurfaceTarget::Row(y) => TapArea {
            u: None,
            v: Some(span(y, geometry.rows)),
            diffuse: true,
        },
        SurfaceTarget::Cell { x, y } => TapArea {
            u: Some(span(x, geometry.columns)),
            v: Some(span(y, geometry.rows)),
            diffuse: false,
        },
    })
}

/// Weighted image position of one point: `u` across (0 left … 1 right), `v` down (0 top … 1
/// bottom), and the share of ambient or whole-frame weight.
pub(crate) fn image_position(point: &PointMapping, bands: usize) -> Option<(f64, f64, f64)> {
    let mut row_weight = 0.0;
    let mut v = 0.0;
    let mut section_weight = 0.0;
    let mut u = 0.0;
    let mut diffuse = 0.0;
    let mut total = 0.0;
    for tap in &point.taps {
        let Some(area) = tap_area(tap.index, bands) else {
            continue;
        };
        total += tap.weight;
        if let Some((top, bottom)) = area.v {
            v += tap.weight * f64::midpoint(top, bottom);
            row_weight += tap.weight;
        }
        if let Some((left, right)) = area.u {
            u += tap.weight * f64::midpoint(left, right);
            section_weight += tap.weight;
        }
        if area.diffuse {
            diffuse += tap.weight;
        }
    }
    if total <= 0.0 {
        return None;
    }
    let v = if row_weight > 0.0 { v / row_weight } else { 0.5 };
    let u = if section_weight > 0.0 {
        u / section_weight
    } else {
        0.5
    };
    Some((u, v, diffuse / total))
}

/// The band color of row `row` (1-based), center section.
fn band_color(view: &MappingView<'_>, row: usize) -> Color32 {
    view.palette
        .get(row * 4 + 1)
        .map_or(Color32::from_rgb(44, 52, 64), |color| rgb(*color))
}

/// Side view: the display's image rows at their physical heights and the light's points at
/// their heights and distances, each linked to the image height it reads.
#[expect(clippy::too_many_lines, reason = "one drawing routine with labels")]
pub(crate) fn side_view(ui: &mut Ui, view: &MappingView<'_>) {
    let size = Vec2::new(ui.available_width(), ui.available_height().clamp(100.0, 210.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(8), theme::CANVAS);
    let screen = view.screen;
    let height = screen.height();
    let axes = screen.axes();
    let depth = |x: f64, y: f64| ((x - screen.x) * axes.forward[0] + (y - screen.y) * axes.forward[1]).abs();
    let screen_top = screen.z + height / 2.0;
    let screen_bottom = screen.z - height / 2.0;
    let points_low = view
        .mapping
        .iter()
        .map(|point| point.zone.z)
        .fold(f64::INFINITY, f64::min);
    let points_high = view
        .mapping
        .iter()
        .map(|point| point.zone.z)
        .fold(f64::NEG_INFINITY, f64::max);
    let low = 0.0_f64.min(screen_bottom).min(points_low) - 0.1;
    let high = screen_top.max(points_high).max(0.5) + 0.15;
    let far = view
        .mapping
        .iter()
        .map(|point| depth(point.zone.x, point.zone.y))
        .fold(0.6_f64, f64::max)
        * 1.15;
    let inner = rect.shrink2(Vec2::new(70.0, 18.0));
    let y_of = |z: f64| inner.bottom() - ((z - low) / (high - low)) as f32 * inner.height();
    let x_of = |d: f64| inner.left() + 30.0 + (d / far) as f32 * (inner.width() - 40.0);
    let font = FontId::proportional(11.0);
    // Floor.
    painter.line_segment(
        [
            Pos2::new(rect.left() + 8.0, y_of(0.0)),
            Pos2::new(rect.right() - 8.0, y_of(0.0)),
        ],
        Stroke::new(1.0, theme::ROOM_EDGE),
    );
    painter.text(
        Pos2::new(rect.left() + 10.0, y_of(0.0) - 2.0),
        Align2::LEFT_BOTTOM,
        "floor",
        font.clone(),
        theme::MUTED,
    );
    // The display seen from the side, with its image rows.
    let display_x = x_of(0.0);
    let bands = view.bands.max(1);
    for row in 1..=bands {
        let v_top = (row - 1) as f64 / bands as f64;
        let v_bottom = row as f64 / bands as f64;
        let cell = Rect::from_min_max(
            Pos2::new(display_x - 9.0, y_of(screen_top - v_top * height)),
            Pos2::new(display_x, y_of(screen_top - v_bottom * height)),
        );
        painter.rect_filled(cell, CornerRadius::ZERO, band_color(view, row));
    }
    painter.rect_stroke(
        Rect::from_min_max(
            Pos2::new(display_x - 9.0, y_of(screen_top)),
            Pos2::new(display_x, y_of(screen_bottom)),
        ),
        CornerRadius::same(1),
        Stroke::new(1.0, theme::ACCENT),
        StrokeKind::Outside,
    );
    painter.text(
        Pos2::new(display_x - 14.0, y_of(screen_top)),
        Align2::RIGHT_TOP,
        format!("display\n{screen_bottom:.2}–{screen_top:.2} m"),
        font.clone(),
        theme::MUTED,
    );
    // Points and the image height each one reads.
    for (index, point) in view.mapping.iter().enumerate() {
        let Some((_, v, diffuse)) = image_position(point, view.bands) else {
            continue;
        };
        let read_z = screen_top - v * height;
        let from = Pos2::new(x_of(depth(point.zone.x, point.zone.y)), y_of(point.zone.z));
        let to = Pos2::new(display_x + 2.0, y_of(read_z));
        let alpha = (1.0 - diffuse as f32).clamp(0.25, 1.0);
        painter.line_segment(
            [from, to],
            Stroke::new(1.2, theme::ACCENT.gamma_multiply(0.55 * alpha)),
        );
        let color = view
            .colors
            .and_then(|colors| colors.get(index))
            .map_or(Color32::from_rgb(90, 98, 112), |color| rgb(*color));
        painter.circle_filled(from, 4.0, color);
        painter.circle_stroke(from, 4.0, Stroke::new(1.0, theme::OUTLINE.gamma_multiply(0.7)));
    }
    if let (Some(first), Some(last)) = (view.mapping.first(), view.mapping.last()) {
        let x = x_of(depth(first.zone.x, first.zone.y));
        painter.text(
            Pos2::new(x + 10.0, y_of(points_high)),
            Align2::LEFT_TOP,
            format!("light\n{points_low:.2}–{points_high:.2} m"),
            font.clone(),
            theme::MUTED,
        );
        let _ = last;
    }
    painter.text(
        Pos2::new(rect.right() - 10.0, rect.top() + 8.0),
        Align2::RIGHT_TOP,
        "Side view · rows follow height, not distance",
        font,
        theme::MUTED,
    );
    response.on_hover_text(
        "Each line joins a light point to the image height it reads. With the physical display \
         model the lines stay level as the light moves closer or farther.",
    );
}

/// The display image as bands × left/center/right cells with the light's points marked where
/// their weights land. Hovering a point highlights the cells it reads.
pub(crate) fn screen_map(ui: &mut Ui, view: &MappingView<'_>) {
    let width = ui.available_width().min(340.0);
    let aspect = if view.screen.aspect > 0.0 {
        view.screen.aspect as f32
    } else {
        16.0 / 9.0
    };
    let height = (width / aspect).clamp(80.0, 220.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter_at(rect.expand(2.0));
    let bands = view.bands.max(1);
    let cell = Vec2::new(rect.width() / 3.0, rect.height() / bands as f32);
    for row in 1..=bands {
        for section in 0..3 {
            let color = view
                .palette
                .get(row * 4 + section)
                .map_or(Color32::from_rgb(40, 48, 60), |color| rgb(*color));
            let min = rect.min + Vec2::new(section as f32 * cell.x, (row - 1) as f32 * cell.y);
            painter.rect_filled(
                Rect::from_min_size(min, cell + Vec2::splat(0.5)),
                CornerRadius::ZERO,
                color,
            );
        }
    }
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0, theme::ROOM_EDGE),
        StrokeKind::Outside,
    );
    let mut positions = Vec::with_capacity(view.mapping.len());
    for (index, point) in view.mapping.iter().enumerate() {
        let Some((u, v, _)) = image_position(point, view.bands) else {
            continue;
        };
        let position = rect.min + Vec2::new(u as f32 * rect.width(), v as f32 * rect.height());
        positions.push((index, position));
    }
    let hovered = response.hover_pos().and_then(|pointer| {
        positions
            .iter()
            .filter(|(_, position)| position.distance(pointer) < 9.0)
            .min_by(|a, b| a.1.distance(pointer).total_cmp(&b.1.distance(pointer)))
            .map(|(index, _)| *index)
    });
    if let Some(index) = hovered {
        let taps = &view.mapping[index].taps;
        // Physical kernels have many small taps: scale their outline by the strongest one.
        let strongest = taps
            .iter()
            .map(|tap| tap.weight)
            .fold(0.0_f64, f64::max)
            .max(1e-12);
        let physical = taps.len() > 16;
        for tap in taps {
            let Some(area) = tap_area(tap.index, view.bands) else {
                continue;
            };
            let weight = if physical {
                tap.weight / strongest
            } else {
                tap.weight
            };
            let alpha = (weight as f32).clamp(0.0, 1.0);
            let (left, right) = area.u.unwrap_or((0.0, 1.0));
            let (top, bottom) = area.v.unwrap_or((0.0, 1.0));
            let cells = vec![Rect::from_min_max(
                rect.min + Vec2::new(left as f32 * rect.width(), top as f32 * rect.height()),
                rect.min + Vec2::new(right as f32 * rect.width(), bottom as f32 * rect.height()),
            )];
            for highlight in cells {
                painter.rect_stroke(
                    highlight.shrink(1.0),
                    CornerRadius::ZERO,
                    Stroke::new(
                        1.0 + 3.0 * alpha,
                        theme::OUTLINE.gamma_multiply(0.3 + 0.7 * alpha),
                    ),
                    StrokeKind::Inside,
                );
            }
        }
    }
    for (index, position) in &positions {
        let color = view
            .colors
            .and_then(|colors| colors.get(*index))
            .map_or(theme::ACCENT, |color| rgb(*color));
        let radius = if hovered == Some(*index) { 6.0 } else { 4.0 };
        painter.circle_filled(*position, radius, color);
        painter.circle_stroke(*position, radius, Stroke::new(1.5, theme::OUTLINE));
    }
    if let Some(index) = hovered {
        response.on_hover_text_at_pointer(format!("Point with hardware index {index}"));
    } else {
        response.on_hover_text(
            "Where each light point takes its color from; hover a point to see the exact cells.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use screenglow_core::geometry::Zone;
    use screenglow_core::projection::Tap;

    #[test]
    fn image_position_weights_rows_and_sections() {
        let zone = Zone {
            index: 0,
            x: 0.0,
            y: 0.0,
            image_y: None,
            z: 0.0,
        };
        // Row 1 (top band) left section and row 2 center, equally weighted, of 4 bands.
        let point = PointMapping {
            zone,
            taps: vec![
                Tap {
                    index: 4,
                    weight: 0.5,
                },
                Tap {
                    index: 9,
                    weight: 0.5,
                },
            ],
            attenuation: 1.0,
        };
        let (u, v, diffuse) = image_position(&point, 4).expect("position");
        assert!((u - f64::midpoint(1.0 / 6.0, 0.5)).abs() < 1e-12);
        assert!((v - f64::midpoint(0.125, 0.375)).abs() < 1e-12);
        assert_eq!(diffuse, 0.0);
    }
}
