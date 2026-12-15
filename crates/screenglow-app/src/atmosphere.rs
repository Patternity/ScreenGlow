//! How the room on the canvas is lit: an illustration of the light in the room.
//!
//! Every lamp and the active display become a few emitters with the colors they show right now. The
//! floor and the walls collect their light with a smooth falloff. This only decorates the plan: the
//! exact mapping of screen colors to lamps is drawn by the Light Mapping view.
#![expect(
    clippy::cast_possible_truncation,
    reason = "room coordinates are small and are drawn as f32 pixels"
)]

use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Vec2, pos2, vec2};
use screenglow_core::color::Rgb8;
use screenglow_core::geometry::Zone;
use screenglow_core::model::Screen;

use crate::neon::{Neon, light};

/// Distance at which the light of a lamp has lost most of its strength, in meters.
const LAMP_REACH: f32 = 0.5;
/// The same for the display, which is a large source.
const DISPLAY_REACH: f32 = 0.85;
/// Emitters a lamp is reduced to; neighboring points blend on the floor anyway.
const LAMP_EMITTERS: usize = 6;
/// Cells of the floor mesh along the longer side of the room.
const FLOOR_CELLS: f32 = 56.0;

#[derive(Debug, Clone, Copy)]
struct Emitter {
    /// Position in room units.
    position: Vec2,
    /// Linear light.
    color: [f32; 3],
    reach: f32,
    /// A display shines only to its front.
    facing: Option<Vec2>,
}

/// The light in the room, ready to be evaluated anywhere on the plan.
#[derive(Debug, Default)]
pub(crate) struct LightField {
    emitters: Vec<Emitter>,
}

/// Light of a color, a little more saturated than the color itself: on a dark floor pale light
/// looks like fog.
fn linear(color: Rgb8) -> [f32; 3] {
    let light = color.map(|channel| (f32::from(channel) / 255.0).powi(2));
    let gray = (light[0] + light[1] + light[2]) / 3.0;
    light.map(|channel| (gray + (channel - gray) * 1.45).max(0.0))
}

fn scaled(color: [f32; 3], factor: f32) -> [f32; 3] {
    color.map(|channel| channel * factor)
}

fn sum(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// Compresses any amount of light to a color of at most `strength`.
fn exposed(amount: [f32; 3], strength: f32) -> Color32 {
    let byte = |channel: f32| {
        let value = (1.0 - (-channel).exp()).powf(0.62) * strength;
        (value.clamp(0.0, 1.0) * 255.0).round()
    };
    #[expect(clippy::cast_sign_loss, reason = "clamped to a byte above")]
    let [red, green, blue] = amount.map(|channel| byte(channel) as u8);
    Color32::from_rgba_premultiplied(red, green, blue, 0)
}

impl LightField {
    /// Adds a lamp whose points show `colors`.
    pub(crate) fn add_lamp(&mut self, zones: &[Zone], colors: &[Rgb8]) {
        let count = zones.len().min(colors.len());
        if count == 0 {
            return;
        }
        let size = count.div_ceil(LAMP_EMITTERS);
        for start in (0..count).step_by(size) {
            let end = (start + size).min(count);
            let share = (end - start) as f32;
            let mut position = Vec2::ZERO;
            let mut color = [0.0; 3];
            for (zone, shown) in zones[start..end].iter().zip(&colors[start..end]) {
                position += vec2(zone.x as f32, zone.y as f32) / share;
                color = sum(color, scaled(linear(*shown), 1.0 / share));
            }
            self.emitters.push(Emitter {
                position,
                color: scaled(color, 4.2 * share / count as f32),
                reach: LAMP_REACH,
                facing: None,
            });
        }
    }

    /// Adds a display that shows the left, center and right colors of `palette`.
    pub(crate) fn add_display(&mut self, screen: &Screen, palette: &[Rgb8]) {
        let [left, center, right, ..] = palette else {
            return;
        };
        let axes = screen.axes();
        let along = vec2(axes.right[0] as f32, axes.right[1] as f32) * screen.width as f32;
        let middle = vec2(screen.x as f32, screen.y as f32);
        let facing = vec2(axes.forward[0] as f32, axes.forward[1] as f32);
        for (offset, color) in [(-0.34, left), (0.0, center), (0.34, right)] {
            self.emitters.push(Emitter {
                position: middle + along * offset,
                color: scaled(linear(*color), 0.62),
                reach: DISPLAY_REACH,
                facing: Some(facing),
            });
        }
    }

    /// The light arriving at a point of the plan, in room units.
    fn at(&self, point: Vec2) -> [f32; 3] {
        let mut total = [0.0; 3];
        for emitter in &self.emitters {
            let offset = point - emitter.position;
            let distance = offset.length_sq() / (emitter.reach * emitter.reach);
            let mut strength = 1.0 / ((1.0 + distance) * (1.0 + distance).sqrt());
            if let Some(facing) = emitter.facing {
                // Soft edge between the lit front and the dark back of the display.
                let toward = offset.dot(facing) / (offset.length() + 0.08);
                strength *= (0.12 + toward).clamp(0.0, 1.0);
            }
            total = sum(total, scaled(emitter.color, strength));
        }
        total
    }

    pub(crate) fn is_dark(&self) -> bool {
        self.emitters.is_empty()
    }

    /// Lights the floor: `room` is its rectangle in pixels, `size` in room units.
    pub(crate) fn paint_floor(&self, painter: &Painter, room: Rect, size: Vec2, corner: f32, strength: f32) {
        if self.is_dark() || strength <= 0.0 {
            return;
        }
        let cell = room.width().max(room.height()) / FLOOR_CELLS;
        #[expect(clippy::cast_sign_loss, reason = "a positive cell count")]
        let cells = |length: f32| ((length / cell).ceil() as u32).max(1);
        let (columns, rows) = (cells(room.width()), cells(room.height()));
        let mut mesh = Mesh::default();
        for row in 0..=rows {
            for column in 0..=columns {
                let part = vec2(column as f32 / columns as f32, row as f32 / rows as f32);
                let position = rounded(room, corner, room.min + part * room.size());
                mesh.colored_vertex(position, exposed(self.at(part * size), strength));
            }
        }
        let stride = columns + 1;
        for row in 0..rows {
            for column in 0..columns {
                let first = row * stride + column;
                mesh.add_triangle(first, first + 1, first + stride);
                mesh.add_triangle(first + 1, first + stride + 1, first + stride);
            }
        }
        painter.add(Shape::mesh(mesh));
    }

    /// Draws the walls: quiet lines that catch the light of the lamps next to them.
    pub(crate) fn paint_walls(
        &self,
        painter: &Painter,
        neon: &Neon,
        room: Rect,
        size: Vec2,
        corner: f32,
        (base, strength): (Color32, f32),
    ) {
        let outline = outline(room, corner);
        let lit: Vec<[f32; 3]> = outline
            .iter()
            .map(|point| {
                let part = (*point - room.min) / room.size();
                scaled(self.at(part * size), 1.8)
            })
            .collect();
        if strength > 0.0 && !self.is_dark() {
            neon.line(painter, &outline, true, corner, |index| {
                exposed(lit[index], 0.55 * strength)
            });
        }
        neon.line(painter, &outline, true, 7.0, |_| light(base, 0.16));
        neon.line(painter, &outline, true, 2.0, |index| {
            let glow = exposed(lit[index], strength);
            let line = light(base, 0.85 - 0.38 * strength);
            Color32::from_rgba_premultiplied(
                line.r().saturating_add(glow.r()),
                line.g().saturating_add(glow.g()),
                line.b().saturating_add(glow.b()),
                0,
            )
        });
    }
}

/// Moves a point outside the rounded corners of `rect` onto them.
fn rounded(rect: Rect, corner: f32, point: Pos2) -> Pos2 {
    let inner = rect.shrink(corner.min(rect.width() / 2.0).min(rect.height() / 2.0));
    let nearest = point.clamp(inner.min, inner.max);
    let offset = point - nearest;
    if offset.x == 0.0 || offset.y == 0.0 || offset.length() <= corner {
        point
    } else {
        nearest + offset.normalized() * corner
    }
}

/// A closed outline with enough points for a smooth change of color.
fn outline(rect: Rect, corner: f32) -> Vec<Pos2> {
    const SIDE: usize = 40;
    const ARC: usize = 8;
    let inner = rect.shrink(corner);
    let corners = [
        (pos2(inner.right(), inner.top()), -90.0_f32),
        (pos2(inner.right(), inner.bottom()), 0.0),
        (pos2(inner.left(), inner.bottom()), 90.0),
        (pos2(inner.left(), inner.top()), 180.0),
    ];
    let mut points = Vec::with_capacity(4 * (SIDE + ARC));
    for (index, (center, start)) in corners.iter().enumerate() {
        for step in 0..=ARC {
            let angle = (start + 90.0 * step as f32 / ARC as f32).to_radians();
            points.push(*center + Vec2::angled(angle) * corner);
        }
        let (next, next_start) = corners[(index + 1) % corners.len()];
        let from = *center + Vec2::angled((start + 90.0).to_radians()) * corner;
        let to = next + Vec2::angled(next_start.to_radians()) * corner;
        points.extend((1..SIDE).map(|step| from.lerp(to, step as f32 / SIDE as f32)));
    }
    points
}

/// The space around the room: large, slow, barely visible clouds of light.
pub(crate) fn paint_background(
    painter: &Painter,
    neon: &Neon,
    rect: Rect,
    (accent, second): (Color32, Color32),
    glow: f32,
    time: f64,
) {
    let drift = |period: f64, phase: f64| ((time / period + phase) * std::f64::consts::TAU).sin() as f32;
    let size = rect.size();
    let clouds = [
        (vec2(0.10, 0.12), vec2(0.62, 0.80), accent, 0.085, 47.0, 0.0),
        (vec2(0.95, 0.92), vec2(0.66, 0.85), second, 0.060, 61.0, 0.3),
        (vec2(0.82, 0.05), vec2(0.45, 0.55), accent, 0.035, 53.0, 0.6),
    ];
    for (center, radii, color, strength, period, phase) in clouds {
        let wander = vec2(drift(period, phase), drift(period * 1.31, phase + 0.2)) * 0.035;
        let breath = 1.0 + 0.12 * drift(period * 0.43, phase);
        neon.ellipse(
            painter,
            rect.min + (center + wander) * size,
            radii * size,
            light(color, strength * breath * (0.45 + 0.55 * glow)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(x: f64, y: f64) -> Zone {
        Zone {
            index: 0,
            x,
            y,
            image_y: None,
            z: 1.0,
        }
    }

    #[test]
    fn light_fades_with_distance_and_keeps_its_color() {
        let mut field = LightField::default();
        field.add_lamp(&[zone(1.0, 1.0)], &[[255, 0, 0]]);
        let near = field.at(vec2(1.1, 1.0));
        let far = field.at(vec2(3.0, 1.0));
        assert!(near[0] > 4.0 * far[0] && far[0] > 0.0);
        assert_eq!((near[1], near[2]), (0.0, 0.0));
    }

    #[test]
    fn the_light_of_a_lamp_does_not_depend_on_its_point_count() {
        let total = |count: usize| {
            let mut field = LightField::default();
            field.add_lamp(&vec![zone(1.0, 1.0); count], &vec![[90, 120, 200]; count]);
            field.at(vec2(2.0, 1.0))
        };
        let (few, many) = (total(3), total(150));
        for channel in 0..3 {
            assert!((few[channel] - many[channel]).abs() < 1e-4);
        }
    }

    #[test]
    fn a_display_lights_only_its_front() {
        let mut field = LightField::default();
        let screen = Screen::new("DP-1", 3.0, 1.0, 1.4);
        field.add_display(&screen, &[[200, 200, 200]; 4]);
        assert!(field.at(vec2(3.0, 2.0))[0] > 0.1);
        assert_eq!(field.at(vec2(3.0, 0.2))[0], 0.0);
    }

    #[test]
    fn corners_are_cut_onto_the_rounding() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0));
        let corner = rounded(rect, 20.0, rect.min);
        assert!((corner.distance(pos2(20.0, 20.0)) - 20.0).abs() < 1e-4);
        assert_eq!(rounded(rect, 20.0, pos2(50.0, 0.0)), pos2(50.0, 0.0));
        assert!(
            outline(rect, 20.0)
                .iter()
                .all(|point| rect.expand(1e-3).contains(*point))
        );
    }
}
