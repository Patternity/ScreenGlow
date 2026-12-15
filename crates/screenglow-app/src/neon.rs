//! Light for the canvas: soft glows, luminous lines and glowing lettering.
//!
//! Everything is ordinary textured triangles with *additive* colors (premultiplied, alpha zero), so
//! overlapping glows brighten each other like real light and no custom shader is needed. Two kinds
//! of textures carry the softness: one radial falloff, shared by all round and linear glows, and
//! one blurred copy of each piece of glowing text.
#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "textures and meshes convert small pixel counts between f32 and integers"
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{
    self, Color32, ColorImage, FontFamily, FontId, Galley, Mesh, Painter, Pos2, Rect, Shape, TextureHandle,
    TextureOptions, Vec2, pos2, vec2,
};

/// Side of the radial falloff texture.
const FALLOFF_SIZE: usize = 128;
/// Softness of the two layers of a text halo, in points: the bright rim and the wide bloom.
const HALO_SIGMA: [f32; 2] = [2.2, 11.0];
/// Brightness of these layers; a blurred thin letter keeps only a fraction of its coverage.
const HALO_GAIN: [f32; 2] = [0.95, 2.1];
/// Room around the text for the bloom, in points.
const HALO_MARGIN: f32 = 30.0;
/// Halos kept before unused sizes (after many window resizes) are dropped.
const HALO_CACHE: usize = 64;

/// The additive color that adds `strength` of `color` to what is below.
pub(crate) fn light(color: Color32, strength: f32) -> Color32 {
    let channel = |value: u8| (f32::from(value) * strength.max(0.0)).round().min(255.0) as u8;
    Color32::from_rgba_premultiplied(channel(color.r()), channel(color.g()), channel(color.b()), 0)
}

/// `a` turning into `b` as `t` goes from 0 to 1.
pub(crate) fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

/// The typeface of the canvas lettering.
pub(crate) fn display_family() -> FontFamily {
    FontFamily::Name("display".into())
}

/// One line of glowing text: what it says and how it is set.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lettering<'a> {
    pub(crate) text: &'a str,
    /// Font size in points.
    pub(crate) size: f32,
    /// Extra space between letters in points.
    pub(crate) spacing: f32,
}

impl Lettering<'_> {
    /// Lays the text out; the color is chosen when it is painted.
    pub(crate) fn layout(&self, painter: &Painter) -> Arc<Galley> {
        let format = egui::TextFormat {
            font_id: FontId::new(self.size, display_family()),
            extra_letter_spacing: self.spacing,
            color: Color32::PLACEHOLDER,
            ..egui::TextFormat::default()
        };
        painter.layout_job(egui::text::LayoutJob::single_section(
            self.text.to_owned(),
            format,
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct HaloKey {
    text: String,
    /// Size, spacing and pixels per point in hundredths.
    metrics: [u32; 3],
}

/// The blurred light around one laid out text.
struct Halo {
    texture: TextureHandle,
    size: Vec2,
}

/// The textures of all glows.
pub(crate) struct Neon {
    falloff: TextureHandle,
    halos: RefCell<HashMap<HaloKey, Halo>>,
}

impl std::fmt::Debug for Neon {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Neon")
            .field("halos", &self.halos.borrow().len())
            .finish_non_exhaustive()
    }
}

/// Brightness of a glow at `distance` from its center (0) to its edge (1).
fn falloff(distance: f32) -> f32 {
    const STEEPNESS: f32 = 4.2;
    let edge = (-STEEPNESS).exp();
    (((-STEEPNESS * distance * distance).exp() - edge) / (1.0 - edge)).max(0.0)
}

fn white(coverage: f32) -> Color32 {
    Color32::from_white_alpha((coverage.clamp(0.0, 1.0) * 255.0).round() as u8)
}

impl Neon {
    pub(crate) fn new(context: &egui::Context) -> Self {
        let center = (FALLOFF_SIZE - 1) as f32 / 2.0;
        let pixels = (0..FALLOFF_SIZE * FALLOFF_SIZE)
            .map(|index| {
                let (x, y) = ((index % FALLOFF_SIZE) as f32, (index / FALLOFF_SIZE) as f32);
                white(falloff(vec2(x - center, y - center).length() / center))
            })
            .collect();
        let image = ColorImage::new([FALLOFF_SIZE, FALLOFF_SIZE], pixels);
        Self {
            falloff: context.load_texture("glow-falloff", image, TextureOptions::LINEAR),
            halos: RefCell::default(),
        }
    }

    /// A round glow of `radius`.
    pub(crate) fn disc(&self, painter: &Painter, center: Pos2, radius: f32, color: Color32) {
        self.ellipse(painter, center, Vec2::splat(radius), color);
    }

    /// An axis-aligned elliptic glow with the given half axes.
    pub(crate) fn ellipse(&self, painter: &Painter, center: Pos2, radii: Vec2, color: Color32) {
        if color == Color32::TRANSPARENT {
            return;
        }
        painter.image(
            self.falloff.id(),
            Rect::from_center_size(center, radii * 2.0),
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            color,
        );
    }

    /// The glow of a luminous line through `points`, reaching `radius` to both sides.
    ///
    /// `color` gives the light at each point, so one line can change its color along the way.
    /// The line is one strip: its own bends never add up to bright knots.
    pub(crate) fn line(
        &self,
        painter: &Painter,
        points: &[Pos2],
        closed: bool,
        radius: f32,
        color: impl Fn(usize) -> Color32,
    ) {
        let count = points.len();
        if count < 2 {
            return;
        }
        let mut mesh = Mesh::with_texture(self.falloff.id());
        let direction = |from: usize, to: usize| (points[to] - points[from]).normalized();
        for (index, point) in points.iter().enumerate() {
            let (before, after) = if closed {
                ((index + count - 1) % count, (index + 1) % count)
            } else {
                (index.saturating_sub(1), (index + 1).min(count - 1))
            };
            let tangent = direction(before, after);
            // The strip keeps its width in bends; very sharp ones are cut off.
            let miter = if before == index || after == index {
                1.0
            } else {
                1.0 / direction(before, index).dot(tangent).max(0.5)
            };
            let side = tangent.rot90() * radius * miter;
            for (offset, v) in [(-side, 0.0), (side, 1.0)] {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: *point + offset,
                    uv: pos2(0.5, v),
                    color: color(index),
                });
            }
        }
        let segments = if closed { count } else { count - 1 };
        for segment in 0..segments {
            let (a, b) = (2 * segment as u32, 2 * ((segment + 1) % count) as u32);
            mesh.add_triangle(a, a + 1, b);
            mesh.add_triangle(a + 1, b + 1, b);
        }
        if !closed {
            for (end, inner) in [(0, 1), (count - 1, count - 2)] {
                let outward = direction(inner, end) * radius;
                let side = outward.rot90();
                let first = mesh.vertices.len() as u32;
                for (offset, uv) in [
                    (side, pos2(0.5, 0.0)),
                    (side + outward, pos2(1.0, 0.0)),
                    (outward - side, pos2(1.0, 1.0)),
                    (-side, pos2(0.5, 1.0)),
                ] {
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: points[end] + offset,
                        uv,
                        color: color(end),
                    });
                }
                mesh.add_triangle(first, first + 1, first + 2);
                mesh.add_triangle(first, first + 2, first + 3);
            }
        }
        painter.add(Shape::mesh(mesh));
    }

    /// The bloom around text laid out from `lettering` and painted at `position`.
    pub(crate) fn halo(
        &self,
        painter: &Painter,
        position: Pos2,
        lettering: &Lettering<'_>,
        galley: &Galley,
        color: Color32,
    ) {
        if color == Color32::TRANSPARENT {
            return;
        }
        let pixels_per_point = painter.ctx().pixels_per_point();
        let hundredths = |value: f32| (value * 100.0).round() as u32;
        let key = HaloKey {
            text: lettering.text.to_owned(),
            metrics: [
                hundredths(lettering.size),
                hundredths(lettering.spacing),
                hundredths(pixels_per_point),
            ],
        };
        let mut halos = self.halos.borrow_mut();
        if halos.len() >= HALO_CACHE && !halos.contains_key(&key) {
            halos.clear();
        }
        let halo = halos
            .entry(key)
            .or_insert_with(|| blurred(painter.ctx(), galley, pixels_per_point));
        painter.image(
            halo.texture.id(),
            Rect::from_min_size(position - Vec2::splat(HALO_MARGIN), halo.size),
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            color,
        );
    }
}

/// Copies the letters from the font atlas and blurs them.
fn blurred(context: &egui::Context, galley: &Galley, pixels_per_point: f32) -> Halo {
    let size = galley.size() + Vec2::splat(2.0 * HALO_MARGIN);
    let width = ((size.x * pixels_per_point).ceil() as usize).max(1);
    let height = ((size.y * pixels_per_point).ceil() as usize).max(1);
    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the method itself is not general enough over the lifetime of the fonts"
    )]
    let atlas = context.fonts(|fonts| fonts.image());
    let mut letters = vec![0.0_f32; width * height];
    for row in &galley.rows {
        for glyph in &row.glyphs {
            let uv = glyph.uv_rect;
            let corner = (row.pos + glyph.pos.to_vec2() + uv.offset + Vec2::splat(HALO_MARGIN)).to_vec2()
                * pixels_per_point;
            let (left, top) = (
                corner.x.round().max(0.0) as usize,
                corner.y.round().max(0.0) as usize,
            );
            for (y, source_y) in (uv.min[1]..uv.max[1]).enumerate() {
                for (x, source_x) in (uv.min[0]..uv.max[0]).enumerate() {
                    if left + x < width && top + y < height {
                        let coverage = atlas[(usize::from(source_x), usize::from(source_y))].a();
                        let target = &mut letters[(top + y) * width + left + x];
                        *target = target.max(f32::from(coverage) / 255.0);
                    }
                }
            }
        }
    }
    let mut bloom = vec![0.0_f32; letters.len()];
    for (sigma, gain) in HALO_SIGMA.into_iter().zip(HALO_GAIN) {
        let mut layer = letters.clone();
        blur(&mut layer, width, sigma * pixels_per_point);
        for (sum, value) in bloom.iter_mut().zip(&layer) {
            *sum += gain * value;
        }
    }
    let image = ColorImage::new([width, height], bloom.into_iter().map(white).collect());
    Halo {
        texture: context.load_texture("glow-text", image, TextureOptions::LINEAR),
        size: vec2(width as f32, height as f32) / pixels_per_point,
    }
}

/// An approximate Gaussian blur: three box blurs in each direction.
fn blur(image: &mut [f32], width: usize, sigma: f32) {
    let radius = ((sigma * sigma * 4.0 + 1.0).sqrt() / 2.0).round().max(1.0) as usize;
    let height = image.len() / width;
    let mut line = Vec::new();
    for _ in 0..3 {
        for y in 0..height {
            box_blur(image, y * width, 1, width, radius, &mut line);
        }
        for x in 0..width {
            box_blur(image, x, width, height, radius, &mut line);
        }
    }
}

/// Replaces `count` values starting at `start`, `step` apart, by their mean over ±`radius`.
fn box_blur(image: &mut [f32], start: usize, step: usize, count: usize, radius: usize, line: &mut Vec<f32>) {
    line.clear();
    line.extend((0..count).map(|index| image[start + index * step]));
    let scale = 1.0 / (2 * radius + 1) as f32;
    let at = |index: usize| line.get(index).copied().unwrap_or(0.0);
    let mut sum: f32 = line.iter().take(radius + 1).sum();
    for index in 0..count {
        image[start + index * step] = sum * scale;
        sum += at(index + radius + 1);
        if index >= radius {
            sum -= at(index - radius);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glow_is_brightest_in_the_middle_and_ends_at_its_edge() {
        assert!((falloff(0.0) - 1.0).abs() < 1e-6);
        assert!(falloff(0.5) < falloff(0.25));
        assert_eq!(falloff(1.0), 0.0);
        assert_eq!(falloff(1.4), 0.0);
    }

    #[test]
    fn blurring_spreads_light_without_creating_any() {
        let (width, height) = (61, 61);
        let mut image = vec![0.0; width * height];
        image[30 * width + 30] = 1.0;
        blur(&mut image, width, 4.0);
        let total: f32 = image.iter().sum();
        assert!((total - 1.0).abs() < 1e-3, "{total}");
        assert!(image[30 * width + 30] < 0.05);
        assert!(
            (image[30 * width + 20] - image[30 * width + 40]).abs() < 1e-5,
            "symmetric"
        );
        assert!(
            (image[20 * width + 30] - image[40 * width + 30]).abs() < 1e-5,
            "symmetric"
        );
    }

    #[test]
    fn light_only_adds() {
        let color = light(Color32::from_rgb(200, 100, 50), 0.5);
        assert_eq!(color.to_array(), [100, 50, 25, 0]);
        assert_eq!(light(Color32::WHITE, 4.0).to_array(), [255, 255, 255, 0]);
        assert_eq!(light(Color32::WHITE, -1.0), Color32::TRANSPARENT);
    }
}
