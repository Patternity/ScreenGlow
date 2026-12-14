//! Sampling Visualization: the capture pixels one light point reads, with their weights.
//!
//! The heatmap expands the light's baked taps exactly as the engine reads them
//! ([`SamplingMap::from_surface_taps`] for Physical sampling, [`SamplingMap::from_taps`] over
//! the live grouping for Traditional Ambilight), so it shows the production weights rather
//! than an approximation. It is rebuilt only when the room, the selection or the traditional
//! sampler's crop changes; nothing is captured for it and nothing is drawn outside this
//! window.
#![expect(
    clippy::cast_possible_truncation,
    reason = "normalized image coordinates are drawn as f32 pixels"
)]

use std::time::Instant;

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use screenglow_core::engine::backend::{CAPTURE_HEIGHT, CAPTURE_WIDTH};
use screenglow_core::geometry::Zone;
use screenglow_core::model::{ImageSource, LightId, LightingMode, ProjectionModel, SamplingModel, Screen};
use screenglow_core::sampling::{SampleLayout, section};
use screenglow_core::sampling_map::SamplingMap;
use screenglow_core::spatial::light_mapping;
use screenglow_core::surface::SurfaceGeometry;

use crate::app::ScreenGlowApp;
use crate::names::{display_title, light_title, shorten};
use crate::{theme, widgets};

/// Which points of the light the heatmap sums.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Points {
    #[default]
    All,
    One(usize),
}

/// Inputs of one built heatmap; a different key rebuilds it.
#[derive(Debug, Clone, PartialEq)]
struct Key {
    revision: u64,
    light: LightId,
    display: String,
    mode: LightingMode,
    sampling: SamplingModel,
    points: Points,
    compare: Option<usize>,
    count: usize,
    layout: SampleLayout,
}

/// The built heatmap and its statistics.
struct Built {
    key: Key,
    map: SamplingMap,
    compare: Option<SamplingMap>,
    zone: Option<Zone>,
    texture: egui::TextureHandle,
    build_ms: f64,
}

/// Selection and cached result of the Sampling Visualization.
#[derive(Default)]
pub(crate) struct SamplingPanel {
    light: Option<LightId>,
    display: Option<String>,
    mode: Option<LightingMode>,
    sampling: Option<SamplingModel>,
    points: Points,
    compare: Option<usize>,
    built: Option<Built>,
    builds: u64,
}

impl std::fmt::Debug for SamplingPanel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SamplingPanel")
            .field("light", &self.light)
            .field("display", &self.display)
            .field("mode", &self.mode)
            .field("sampling", &self.sampling)
            .field("points", &self.points)
            .field("builds", &self.builds)
            .finish_non_exhaustive()
    }
}

/// The selection made in the panel's selectors.
struct Selection {
    light: LightId,
    display: String,
    mode: LightingMode,
    sampling: SamplingModel,
    active: String,
}

/// Heat colors from faint violet (small weight) to bright yellow (the peak); pixels the
/// sampler never reads stay dark, with the read grid slightly lighter.
fn heat(weight: f64, peak: f64, sampled: bool) -> Color32 {
    if weight <= 0.0 {
        return if sampled {
            Color32::from_rgb(26, 30, 38)
        } else {
            Color32::from_rgb(12, 14, 18)
        };
    }
    let t = (weight / peak).clamp(0.0, 1.0).sqrt() as f32;
    #[expect(clippy::cast_sign_loss, reason = "clamped to 0..=255 first")]
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgb(
        channel(0.25 + 0.75 * t),
        channel(0.7 * t * t),
        channel(0.45 * (1.0 - t) + 0.1),
    )
}

/// The pixel of `size` pixels that contains normalized coordinate `fraction` (0..=1).
#[expect(clippy::cast_sign_loss, reason = "the fraction is clamped to 0..=1 first")]
fn pixel(fraction: f64, size: usize) -> usize {
    ((fraction.clamp(0.0, 1.0) * size as f64) as usize).min(size.saturating_sub(1))
}

/// The capture column where each traditional section starts, as a fraction of the width.
fn section_edges(layout: &SampleLayout) -> Vec<f32> {
    let columns = layout.right.saturating_sub(layout.left);
    (1..columns)
        .filter(|column| section(*column, columns) != section(column - 1, columns))
        .map(|column| ((layout.left + column) * 2) as f32 / layout.width.max(1) as f32)
        .collect()
}

/// Share of weight two maps have in common: `Σ min(a, b) / Σ a` (1 for identical maps).
fn shared(a: &SamplingMap, b: &SamplingMap) -> f64 {
    let common: f64 = a.weights.iter().zip(&b.weights).map(|(x, y)| x.min(*y)).sum();
    common / a.stats.total.max(1e-12)
}

impl ScreenGlowApp {
    /// The Sampling Visualization section of Diagnostics.
    pub(crate) fn sampling_visualization(&mut self, ui: &mut Ui) {
        let lights: Vec<(LightId, String)> = self
            .settings
            .room
            .lights
            .iter()
            .filter(|light| light.is_physical())
            .map(|light| (light.id.clone(), light_title(light)))
            .collect();
        if lights.is_empty() || self.settings.room.screens.is_empty() {
            widgets::hint(
                ui,
                "Place a display and a light in the room to see where the light samples the image.",
            );
            return;
        }
        let selection = self.sampling_selection(ui, &lights);
        if self.sampling.light.as_ref() != Some(&selection.light) {
            self.sampling.points = Points::All;
            self.sampling.compare = None;
        }
        self.sampling.light = Some(selection.light.clone());
        self.sampling.display = (selection.display != selection.active).then(|| selection.display.clone());
        self.sampling.mode = (selection.mode != self.settings.lighting_mode).then_some(selection.mode);
        self.sampling.sampling = (selection.sampling != self.settings.sampling).then_some(selection.sampling);

        let Some(light) = self
            .settings
            .room
            .lights
            .iter()
            .find(|light| light.id == selection.light)
        else {
            return;
        };
        let count = self.point_count(light).max(1);
        self.point_selection(ui, count);

        let traditional = selection.sampling == SamplingModel::Ambilight;
        let live = self.view.sampling.filter(|layout| {
            traditional && self.settings.sampling == SamplingModel::Ambilight && layout.bands > 0
        });
        let layout = live.unwrap_or_else(|| SampleLayout::untrimmed(CAPTURE_WIDTH, CAPTURE_HEIGHT));
        let key = Key {
            revision: self.revision,
            light: selection.light,
            display: selection.display,
            mode: selection.mode,
            sampling: selection.sampling,
            points: self.sampling.points,
            compare: self.sampling.compare,
            count,
            layout,
        };
        if self.sampling.built.as_ref().is_none_or(|built| built.key != key) {
            self.rebuild_sampling(ui.ctx(), key);
        }
        let Some(built) = &self.sampling.built else {
            return;
        };
        let Some(screen) = self.settings.room.screen(&built.key.display) else {
            return;
        };
        draw_heatmap(ui, screen, built);
        self.sampling_details(ui, screen, built, live.is_some());
    }

    /// The light, display, lighting mode and sampling model chosen for the visualization.
    #[expect(clippy::too_many_lines, reason = "one selector grid")]
    fn sampling_selection(&self, ui: &mut Ui, lights: &[(LightId, String)]) -> Selection {
        let default_light = self
            .selected_light()
            .filter(|light| light.is_physical())
            .map_or_else(|| lights[0].0.clone(), |light| light.id.clone());
        let mut light_id = self
            .sampling
            .light
            .clone()
            .filter(|id| lights.iter().any(|(light, _)| light == id))
            .unwrap_or(default_light);
        let active = self
            .active_screen()
            .map(|screen| screen.key().to_owned())
            .unwrap_or_default();
        let mut display = self
            .sampling
            .display
            .clone()
            .filter(|key| self.settings.room.screen(key).is_some())
            .unwrap_or_else(|| active.clone());
        let mut mode = self.sampling.mode.unwrap_or(self.settings.lighting_mode);
        let mut sampling = self.sampling.sampling.unwrap_or(self.settings.sampling);
        egui::Grid::new("sampling-selection")
            .num_columns(2)
            .spacing([10.0, 4.0])
            .show(ui, |ui| {
                ui.label("Light");
                let title = lights
                    .iter()
                    .find(|(id, _)| *id == light_id)
                    .map_or("", |(_, title)| title.as_str());
                egui::ComboBox::from_id_salt("sampling-light")
                    .selected_text(shorten(title, 28))
                    .show_ui(ui, |ui| {
                        for (id, title) in lights {
                            ui.selectable_value(&mut light_id, id.clone(), title);
                        }
                    });
                ui.end_row();
                ui.label("Display");
                let titles: Vec<(String, String)> = self
                    .settings
                    .room
                    .screens
                    .iter()
                    .map(|screen| {
                        let mut title =
                            display_title(screen, &self.settings.room.screens, &self.view.outputs);
                        if screen.key() == active {
                            title.push_str(" (active)");
                        }
                        (screen.key().to_owned(), title)
                    })
                    .collect();
                let title = titles
                    .iter()
                    .find(|(key, _)| *key == display)
                    .map_or("", |(_, title)| title.as_str());
                egui::ComboBox::from_id_salt("sampling-display")
                    .selected_text(shorten(title, 28))
                    .show_ui(ui, |ui| {
                        for (key, title) in &titles {
                            ui.selectable_value(&mut display, key.clone(), title);
                        }
                    });
                ui.end_row();
                ui.label("Mode");
                ui.horizontal(|ui| {
                    widgets::segmented(
                        ui,
                        &mut mode,
                        &[
                            (LightingMode::Direct, "Direct"),
                            (LightingMode::Virtual, "Virtual"),
                        ],
                    );
                    if mode != self.settings.lighting_mode {
                        ui.label(RichText::new("preview only").small().color(theme::WARNING));
                    }
                });
                ui.end_row();
                ui.label("Sampling");
                ui.horizontal(|ui| {
                    widgets::segmented(
                        ui,
                        &mut sampling,
                        &[
                            (SamplingModel::Physical, "Physical"),
                            (SamplingModel::Ambilight, "Traditional"),
                        ],
                    );
                    if sampling != self.settings.sampling {
                        ui.label(RichText::new("preview only").small().color(theme::WARNING));
                    }
                });
                ui.end_row();
            });
        Selection {
            light: light_id,
            display,
            mode,
            sampling,
            active,
        }
    }

    /// All points or one point, and an optional second point to compare with.
    fn point_selection(&mut self, ui: &mut Ui, count: usize) {
        let mut all = self.sampling.points == Points::All;
        let mut index = match self.sampling.points {
            Points::One(index) => index.min(count - 1) + 1,
            Points::All => 1,
        };
        ui.horizontal(|ui| {
            ui.checkbox(&mut all, "All points");
            ui.add_enabled(
                !all,
                egui::Slider::new(&mut index, 1..=count).text(format!("of {count}")),
            );
        });
        self.sampling.points = if all { Points::All } else { Points::One(index - 1) };
        if all || count < 2 {
            self.sampling.compare = None;
            return;
        }
        let mut comparing = self.sampling.compare.is_some();
        let mut other = self
            .sampling
            .compare
            .map_or(index.min(count - 1) + 1, |other| other.min(count - 1) + 1);
        ui.horizontal(|ui| {
            ui.checkbox(&mut comparing, "Compare with point");
            ui.add_enabled(comparing, egui::Slider::new(&mut other, 1..=count));
        });
        self.sampling.compare = comparing.then_some(other - 1);
    }

    fn rebuild_sampling(&mut self, context: &egui::Context, key: Key) {
        let started = Instant::now();
        let (Some(screen), Some(light)) = (
            self.settings.room.screen(&key.display),
            self.settings
                .room
                .lights
                .iter()
                .find(|light| light.id == key.light),
        ) else {
            self.sampling.built = None;
            return;
        };
        let geometry = SurfaceGeometry::capture();
        let physical = key.sampling == SamplingModel::Physical;
        let bands = if physical {
            geometry.bands
        } else {
            key.layout.bands
        };
        let mapping = if key.mode == self.settings.lighting_mode && key.sampling == self.settings.sampling {
            light_mapping(screen, &self.settings, light, key.count, bands)
        } else {
            let mut settings = self.settings.clone();
            settings.lighting_mode = key.mode;
            settings.sampling = key.sampling;
            light_mapping(screen, &settings, light, key.count, bands)
        };
        let expand = |index: usize| {
            mapping.get(index).map(|point| {
                if physical {
                    SamplingMap::from_surface_taps(&point.taps, &geometry)
                } else {
                    SamplingMap::from_taps(&point.taps, &key.layout, None)
                }
            })
        };
        let map = match key.points {
            Points::All => SamplingMap::sum(&(0..mapping.len()).filter_map(expand).collect::<Vec<_>>()),
            Points::One(index) => expand(index),
        };
        let Some(map) = map else {
            self.sampling.built = None;
            return;
        };
        let compare = key.compare.and_then(expand);
        let zone = match key.points {
            Points::One(index) => mapping.get(index).map(|point| point.zone),
            Points::All => None,
        };
        let peak = map.weights.iter().copied().fold(0.0_f64, f64::max).max(1e-12);
        let pixels: Vec<Color32> = (0..map.height)
            .flat_map(|y| (0..map.width).map(move |x| (x, y)))
            .map(|(x, y)| {
                heat(
                    map.weight(x, y),
                    peak,
                    physical || key.layout.cell(x, y).is_some(),
                )
            })
            .collect();
        let image = ColorImage::new([map.width, map.height], pixels);
        let texture = match self.sampling.built.take() {
            Some(mut built) => {
                built.texture.set(image, egui::TextureOptions::NEAREST);
                built.texture
            }
            None => context.load_texture("sampling-heatmap", image, egui::TextureOptions::NEAREST),
        };
        self.sampling.builds += 1;
        self.sampling.built = Some(Built {
            key,
            map,
            compare,
            zone,
            texture,
            build_ms: started.elapsed().as_secs_f64() * 1000.0,
        });
    }

    /// The image source of a display as a label.
    fn source_label(&self, screen: &Screen) -> String {
        let output = screen
            .physical_output()
            .and_then(|name| self.view.outputs.iter().find(|output| output.name == name));
        match (&screen.image_source, screen.physical_output()) {
            (Some(ImageSource::ActiveWindow), _) => "Active window (the heatmap covers the window)".into(),
            (Some(ImageSource::PinnedWindow), _) => "Pinned window (the heatmap covers the window)".into(),
            (Some(ImageSource::CalibrationPattern { pattern }), _) => format!("Pattern · {}", pattern.name()),
            (_, Some(name)) => output.map_or_else(
                || format!("Monitor {name} (not connected)"),
                |output| {
                    format!(
                        "Monitor {name} · {}×{} at {:+}{:+}",
                        output.width, output.height, output.x, output.y
                    )
                },
            ),
            (_, None) => "No image source".into(),
        }
    }

    /// How the image is sampled, with the traditional crop when it applies.
    fn sampling_label(&self, built: &Built, live: bool) -> String {
        let layout = built.key.layout;
        if built.key.sampling == SamplingModel::Physical {
            let geometry = SurfaceGeometry::capture();
            return format!(
                "Physical surface · complete {}×{} image as {}×{} area means · no crop",
                geometry.width, geometry.height, geometry.columns, geometry.rows
            );
        }
        let crop = if !live {
            "assumed uncropped".to_owned()
        } else if layout.trimmed() {
            format!(
                "black bars removed: {} left, {} right, {} top, {} bottom capture px",
                layout.left * 2,
                layout.width.saturating_sub(layout.right * 2),
                layout.top * 2,
                layout.height.saturating_sub(layout.bottom * 2)
            )
        } else {
            "nothing cropped".to_owned()
        };
        format!(
            "Traditional Ambilight · {}×{} samples · {} bands · black bars {} · {crop}",
            layout.right - layout.left,
            layout.bottom - layout.top,
            layout.bands,
            if self.settings.black_bars { "on" } else { "off" }
        )
    }

    #[expect(clippy::too_many_lines, reason = "one table of labelled measurements")]
    fn sampling_details(&self, ui: &mut Ui, screen: &Screen, built: &Built, live: bool) {
        let stats = built.map.stats;
        let output = screen
            .physical_output()
            .and_then(|name| self.view.outputs.iter().find(|output| output.name == name));
        let pixels = output.map_or(String::new(), |output| {
            format!(", {:+.0} px", (stats.centroid_u - 0.5) * f64::from(output.width))
        });
        let total = stats.total.max(1e-12);
        let projection = match self.settings.projection {
            ProjectionModel::Physical => format!("Physical display · spread {:.2}", self.settings.spread),
            ProjectionModel::Directional => {
                format!("Directional field · width {}", self.settings.sphere_width)
            }
            ProjectionModel::Cone => ProjectionModel::Cone.label().to_owned(),
        };
        let points = match built.key.points {
            Points::All => format!("all {} points", built.key.count),
            Points::One(index) => format!("point {} of {} (index {index})", index + 1, built.key.count),
        };
        let mut rows = vec![("Points", points)];
        if let Some(zone) = built.zone {
            rows.push((
                "Point position",
                format!("x {:.3} · y {:.3} · z {:.3} m", zone.x, zone.y, zone.z),
            ));
        }
        rows.extend([
            (
                "Centroid",
                format!(
                    "u {:.4} ({:+.2} % of width{pixels}) · v {:.4}",
                    stats.centroid_u,
                    (stats.centroid_u - 0.5) * 100.0,
                    stats.centroid_v
                ),
            ),
            (
                "Left / right",
                format!(
                    "{:.1} % / {:.1} % · middle third {:.1} %",
                    stats.left / total * 100.0,
                    stats.right / total * 100.0,
                    stats.middle / total * 100.0
                ),
            ),
            (
                "Spread",
                format!(
                    "σu {:.3} · σv {:.3} · u {:.3}–{:.3}",
                    stats.variance_u.sqrt(),
                    stats.variance_v.sqrt(),
                    stats.bounds[0],
                    stats.bounds[2]
                ),
            ),
            (
                "Max sample",
                format!("u {:.3} · v {:.3}", stats.peak[0], stats.peak[1]),
            ),
        ]);
        if let (Some(other), Some(index)) = (&built.compare, built.key.compare) {
            rows.push((
                "Compared",
                format!(
                    "point {} · Δu {:+.4} · Δv {:+.4} · shared weight {:.1} %",
                    index + 1,
                    other.stats.centroid_u - stats.centroid_u,
                    other.stats.centroid_v - stats.centroid_v,
                    shared(&built.map, other) * 100.0
                ),
            ));
        }
        rows.extend([
            ("Capture source", self.source_label(screen)),
            ("Projection", projection),
            ("Sampling", self.sampling_label(built, live)),
            (
                "Rebuilt",
                format!("{:.2} ms · {} rebuilds", built.build_ms, self.sampling.builds),
            ),
        ]);
        egui::Grid::new("sampling-details")
            .num_columns(2)
            .spacing([10.0, 3.0])
            .show(ui, |ui| {
                for (label, value) in rows {
                    ui.label(RichText::new(label).small());
                    ui.add(egui::Label::new(RichText::new(value).small().monospace()).wrap());
                    ui.end_row();
                }
            });
        widgets::hint(
            ui,
            if built.key.sampling == SamplingModel::Physical {
                "Production weights over the complete image; they never depend on its content, and black \
                 pixels keep their weight. Gray lines: display center; green: weighted centroid; magenta: \
                 compared point; cyan: strongest sample; dashed box: weighted bounds."
            } else {
                "Weights for uniform image content: within each section the traditional sampler also \
                 favors bright, saturated pixels. Thin lines: its left, center and right sections; orange \
                 box and shading: the active image after black-bar removal. Gray lines: display center; \
                 green: weighted centroid; cyan: strongest sample; dashed box: weighted bounds."
            },
        );
        if self.settings.lighting_mode == LightingMode::Virtual && self.settings.blend_room_displays {
            widgets::hint(
                ui,
                "Blend room displays is on: every display's result is averaged with equal weight.",
            );
        }
    }
}

/// Traditional overlays: section boundaries and the active image after black-bar removal.
fn draw_traditional(painter: &egui::Painter, rect: Rect, layout: &SampleLayout) {
    let at = |u: f64, v: f64| rect.min + Vec2::new(u as f32 * rect.width(), v as f32 * rect.height());
    for edge in section_edges(layout) {
        let x = rect.min.x + edge * rect.width();
        painter.line_segment(
            [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(214, 222, 232, 60)),
        );
    }
    if !layout.trimmed() {
        return;
    }
    let kept = Rect::from_min_max(
        at(
            (layout.left * 2) as f64 / layout.width as f64,
            (layout.top * 2) as f64 / layout.height as f64,
        ),
        at(
            ((layout.right * 2).min(layout.width)) as f64 / layout.width as f64,
            ((layout.bottom * 2).min(layout.height)) as f64 / layout.height as f64,
        ),
    );
    let shade = Color32::from_rgba_unmultiplied(0, 0, 0, 120);
    for band in [
        Rect::from_min_max(rect.min, Pos2::new(rect.max.x, kept.min.y)),
        Rect::from_min_max(Pos2::new(rect.min.x, kept.max.y), rect.max),
        Rect::from_min_max(
            Pos2::new(rect.min.x, kept.min.y),
            Pos2::new(kept.min.x, kept.max.y),
        ),
        Rect::from_min_max(
            Pos2::new(kept.max.x, kept.min.y),
            Pos2::new(rect.max.x, kept.max.y),
        ),
    ] {
        if band.width() > 0.0 && band.height() > 0.0 {
            painter.rect_filled(band, CornerRadius::ZERO, shade);
        }
    }
    painter.rect_stroke(
        kept,
        CornerRadius::ZERO,
        Stroke::new(1.0, theme::WARNING),
        StrokeKind::Inside,
    );
}

fn draw_heatmap(ui: &mut Ui, screen: &Screen, built: &Built) {
    let width = ui.available_width().min(360.0);
    let aspect = if screen.aspect > 0.0 {
        screen.aspect as f32
    } else {
        16.0 / 9.0
    };
    let height = (width / aspect).clamp(60.0, 240.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter_at(rect.expand(4.0));
    painter.image(
        built.texture.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    let at = |u: f64, v: f64| rect.min + Vec2::new(u as f32 * rect.width(), v as f32 * rect.height());
    let layout = built.key.layout;
    let traditional = built.key.sampling == SamplingModel::Ambilight;
    if traditional {
        draw_traditional(&painter, rect, &layout);
    }
    let center = rect.center();
    let gray = Stroke::new(1.0, theme::MUTED);
    painter.line_segment(
        [Pos2::new(center.x, rect.min.y), Pos2::new(center.x, rect.max.y)],
        gray,
    );
    painter.line_segment(
        [Pos2::new(rect.min.x, center.y), Pos2::new(rect.max.x, center.y)],
        gray,
    );
    let stats = built.map.stats;
    let bounds = Rect::from_min_max(
        at(stats.bounds[0], stats.bounds[1]),
        at(stats.bounds[2], stats.bounds[3]),
    );
    painter.extend(egui::Shape::dashed_line(
        &[
            bounds.left_top(),
            bounds.right_top(),
            bounds.right_bottom(),
            bounds.left_bottom(),
            bounds.left_top(),
        ],
        Stroke::new(1.0, theme::TEXT),
        5.0,
        4.0,
    ));
    painter.circle_stroke(
        at(stats.peak[0], stats.peak[1]),
        5.0,
        Stroke::new(1.5, Color32::from_rgb(0, 220, 255)),
    );
    let cross = |position: Pos2, color: Color32| {
        let stroke = Stroke::new(2.0, color);
        painter.line_segment(
            [position - Vec2::new(8.0, 0.0), position + Vec2::new(8.0, 0.0)],
            stroke,
        );
        painter.line_segment(
            [position - Vec2::new(0.0, 8.0), position + Vec2::new(0.0, 8.0)],
            stroke,
        );
    };
    if let Some(other) = &built.compare {
        cross(
            at(other.stats.centroid_u, other.stats.centroid_v),
            theme::ACCENT_2,
        );
    }
    cross(
        at(stats.centroid_u, stats.centroid_v),
        Color32::from_rgb(60, 255, 90),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0, theme::ROOM_EDGE),
        StrokeKind::Outside,
    );
    if let Some(pointer) = response.hover_pos() {
        let u = f64::from((pointer.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
        let v = f64::from((pointer.y - rect.min.y) / rect.height()).clamp(0.0, 1.0);
        let (x, y) = (pixel(u, built.map.width), pixel(v, built.map.height));
        let weight = built.map.weight(x, y) / built.map.stats.total.max(1e-12);
        let cell = if traditional {
            layout.cell(x, y).map_or_else(
                || "not sampled".to_owned(),
                |(band, section)| format!("band {band}, {}", ["left", "center", "right"][section]),
            )
        } else {
            format!("surface cell {}, {}", x / 2, y / 2)
        };
        response.on_hover_text(format!(
            "capture pixel {x}, {y} · u {u:.3} v {v:.3}\n{cell} · {:.4} % of the weight",
            weight * 100.0
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_edges_follow_the_traditional_thirds() {
        let layout = SampleLayout::untrimmed(CAPTURE_WIDTH, CAPTURE_HEIGHT);
        // 22, 21 and 21 sampled columns: the center third starts at capture pixel 44.
        assert_eq!(section_edges(&layout), [44.0 / 128.0, 86.0 / 128.0]);
        let trimmed = SampleLayout { left: 8, ..layout };
        assert_eq!(
            section_edges(&trimmed),
            [(16.0 + 38.0) / 128.0, (16.0 + 76.0) / 128.0]
        );
    }

    #[test]
    fn pointer_fractions_map_to_capture_pixels() {
        assert_eq!(pixel(0.0, 128), 0);
        assert_eq!(pixel(0.5, 128), 64);
        assert_eq!(pixel(1.0, 128), 127);
        assert_eq!(pixel(-0.2, 72), 0);
    }

    #[test]
    fn shared_weight_is_one_for_identical_maps_and_zero_for_disjoint_ones() {
        let a = SamplingMap::from_weights(4, 1, vec![0.5, 0.5, 0.0, 0.0]);
        let b = SamplingMap::from_weights(4, 1, vec![0.0, 0.0, 0.5, 0.5]);
        assert!((shared(&a, &a) - 1.0).abs() < 1e-12);
        assert!(shared(&a, &b).abs() < 1e-12);
    }
}
