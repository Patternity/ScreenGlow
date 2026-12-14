//! Spatial Baking: precompute every geometric dependency, then render only the light.
//!
//! A [`SpatialPlan`] bakes, for each physical point, a Direct palette lookup, an optional
//! directional-field lookup, up to four local-emitter influences and an optional Spatial
//! Audio gain. Rendering reads colors, multiplies by baked weights and blends. Nothing
//! geometric is recomputed per frame. [`SpatialCache`] keeps a bounded set of plans and
//! invalidates them only when a geometric input changes.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use crate::audio::boost;
use crate::color::{BLACK, Rgb, adjust, from_rgb8, mix, parse_hex, scale};
use crate::enhance::{accent_color, enhance_palette, shadow_depth};
use crate::events::Pulse;
use crate::frames::{FrameKind, FrameSet};
use crate::game::{FieldShape, ListenerBasis, field_taps};
use crate::geometry::{Zone, default_zones, device_zones};
use crate::masks::{MaskSpec, Masks, Selection, Side, pixel_indices, point_masks};
use crate::model::{
    Axes, BaseSource, DeviceId, EmitterSource, Light, LightId, LightIndex, LightingMode, ProjectionModel,
    SamplingModel, Screen, Settings, Shape, VerticalFit, ZoneAxis,
};
use crate::numeric::{dist, hypot};
use crate::projection::{
    Sample, Tap, bake_physical, bake_projection, bake_surface, sphere_taps, sphere_width,
};
use crate::sampling::{AccentStats, LightingData, RegionAccent};
use crate::surface::{Surface, SurfaceGeometry};

/// Maximum number of emitter influences kept per receiving point.
pub const MAX_INFLUENCES: usize = 4;
/// Maximum number of cached plans.
pub const CACHE_CAPACITY: usize = 12;

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Baked lookups of one physical point.
#[derive(Debug, Clone, PartialEq)]
pub struct PointProjection {
    /// Directional-field lookup into the plan's dense cell list (Virtual only).
    pub sphere: Option<Sample>,
    /// Direct palette lookup.
    pub direct: Option<Sample>,
}

/// One local emitter's influence on a receiving point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Influence {
    /// Emitter slot in the plan.
    pub emitter: usize,
    /// Nearest emitter pixel.
    pub index: usize,
    /// Second-nearest emitter pixel.
    pub second: usize,
    /// Blend from the nearest toward the second pixel.
    pub fraction: f64,
    /// Radius/falloff weight before intensity.
    pub weight: f64,
}

/// Baked data of one physical device.
#[derive(Debug, Clone, PartialEq)]
pub struct BakedDevice {
    /// The light.
    pub id: LightId,
    /// The device identity at bake time.
    pub device: DeviceId,
    /// Points at native resolution in hardware order.
    pub zones: Vec<Zone>,
    /// Lookups per point.
    pub projection: Vec<PointProjection>,
    /// Emitter influences per point, strongest first.
    pub local: Vec<Vec<Influence>>,
    /// Spatial Audio gain per point; empty when the field is off.
    pub audio: Vec<f64>,
    /// Geometric masks.
    pub masks: Masks,
}

/// Baked data of one virtual emitter.
#[derive(Debug, Clone, PartialEq)]
pub struct BakedEmitter {
    /// The light.
    pub id: LightId,
    /// All emitter points.
    pub zones: Vec<Zone>,
    /// Points whose color is evaluated: every point when previewed, otherwise only the
    /// points some receiver references.
    pub retained: Vec<(usize, Option<Sample>)>,
    /// Geometric masks, present when at least one point is retained.
    pub masks: Option<Masks>,
}

/// One baked directional-field cell.
#[derive(Debug, Clone, PartialEq)]
pub struct DirectionalCell {
    /// Grid index `row * width + column`.
    pub key: usize,
    /// Direct palette lookup of the cell's virtual point.
    pub sample: Sample,
}

/// Options that select what a bake contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BakeOptions {
    /// Number of horizontal palette bands.
    pub bands: usize,
    /// Whether emitter previews are produced (every emitter point is evaluated).
    pub preview: bool,
    /// Whether the base is the screen (projections are baked).
    pub screen_enabled: bool,
    /// Whether local emitters contribute.
    pub local_enabled: bool,
}

/// A captured palette with an identity used to skip redundant work.
#[derive(Debug, Clone, Copy)]
pub struct PaletteInput<'a> {
    /// Changes whenever the captured colors change.
    pub generation: u64,
    /// The analyzed colors.
    pub data: &'a LightingData,
    /// Accent statistics of the same frame, present when Color Vibrance is in use.
    pub accents: Option<&'a AccentStats>,
    /// Color Vibrance from 0 to 1 applied to the palette (needs `accents`).
    pub vibrance: f64,
    /// The physical surface behind `data` (Physical sampling); `None` for a traditional
    /// palette. Physical plans read its cells and rows after the region colors.
    pub surface: Option<&'a Surface>,
}

impl<'a> PaletteInput<'a> {
    /// A traditional palette of natural colors without enhancement.
    pub fn natural(generation: u64, data: &'a LightingData) -> Self {
        Self {
            generation,
            data,
            accents: None,
            vibrance: 0.0,
            surface: None,
        }
    }

    /// A physical surface of natural colors without enhancement.
    pub fn physical(generation: u64, surface: &'a Surface) -> Self {
        Self {
            generation,
            data: &surface.regions,
            accents: None,
            vibrance: 0.0,
            surface: Some(surface),
        }
    }

    /// A physical surface with Color Vibrance from its own accent statistics, if gathered.
    pub fn physical_enhanced(generation: u64, surface: &'a Surface, vibrance: f64) -> Self {
        Self {
            accents: surface.has_accents().then_some(&surface.accents),
            vibrance,
            ..Self::physical(generation, surface)
        }
    }

    /// Identifies the unpacked palette: the capture generation and the effective vibrance.
    fn revision(&self) -> (u64, u64) {
        let vibrance = if self.accents.is_some() {
            self.vibrance.max(0.0)
        } else {
            0.0
        };
        (self.generation, vibrance.to_bits())
    }
}

/// The latest native game field for a native plan.
#[derive(Debug, Clone, Copy)]
pub struct NativeInput<'a> {
    /// Changes whenever a new field arrives.
    pub generation: u64,
    /// RGB8 bytes of the field in SGLP row-major order.
    pub rgb: &'a [u8],
}

/// What a native plan samples: the field topology and the Listener Anchor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NativeBake {
    /// Field topology.
    pub dimensions: sglp_core::Dimensions,
    /// The anchor's SGLP viewing basis.
    pub basis: ListenerBasis,
}

/// Per-frame inputs of [`SpatialPlan::render`].
#[derive(Debug, Clone, Copy)]
pub struct RenderInput<'a> {
    /// The latest screen palette, if the base is Screen and a frame exists.
    pub palette: Option<PaletteInput<'a>>,
    /// Color of points without a projection (Static base or black).
    pub static_color: Rgb,
    /// Current settings.
    pub settings: &'a Settings,
    /// Index of `settings.room.lights`.
    pub lights: &'a LightIndex,
    /// Audio gain and mask per targeted emitter.
    pub emitter_gain: &'a HashMap<LightId, (f64, MaskSpec)>,
    /// Engine time in seconds.
    pub now: f64,
    /// Active pulses per emitter.
    pub pulses: &'a HashMap<LightId, Pulse>,
    /// Events-only base: inactive emitters are omitted and active ones start from black.
    pub events_only: bool,
    /// The latest native field, read by native plans only.
    pub native: Option<NativeInput<'a>>,
}

#[derive(Debug, Clone, Default)]
struct EmitterColors {
    active: bool,
    colors: Vec<Rgb>,
}

#[derive(Debug, Clone)]
struct RenderState {
    palette_generation: Option<(u64, u64)>,
    palette: Vec<Rgb>,
    /// Packed index of the first surface cell and the per-cell accents when Color Vibrance
    /// applies to physical kernels.
    kernel_accents: Option<(usize, f64)>,
    cell_accents: Vec<RegionAccent>,
    field: Vec<Rgb>,
    field_ready: bool,
    field_input: Option<(u64, u64)>,
    field_at: f64,
    native_generation: Option<u64>,
    sources: Vec<EmitterColors>,
}

/// An immutable bake plus the small mutable state needed to reuse palette and field work.
#[derive(Debug, Clone)]
pub struct SpatialPlan {
    generation: u64,
    devices: Vec<BakedDevice>,
    emitters: Vec<BakedEmitter>,
    directional: Vec<DirectionalCell>,
    native: bool,
    native_cells: Vec<usize>,
    empty_previews: Vec<(LightId, usize)>,
    preview_emitters: bool,
    /// Whether any lookup reads physical surface rows or cells (only then are they unpacked).
    reads_surface: bool,
    state: RenderState,
}

impl SpatialPlan {
    /// Bakes the room for one display.
    ///
    /// `counts` holds native point counts reported by device transports, keyed by light.
    /// Without a display, a default 2-unit display at the origin is assumed.
    pub fn new(
        screen: Option<&Screen>,
        settings: &Settings,
        counts: &HashMap<LightId, usize>,
        options: BakeOptions,
    ) -> Self {
        Self::with_native(screen, settings, counts, options, None)
    }

    /// Bakes the room for a native game field instead of a display.
    ///
    /// Every receiver point (and every retained emitter point) gets bilinear taps into the
    /// SGLP grid from its canonical direction relative to the Listener Anchor; no screen
    /// projection is baked. Only the referenced grid cells are read per frame.
    pub fn native(
        settings: &Settings,
        counts: &HashMap<LightId, usize>,
        options: BakeOptions,
        native: NativeBake,
    ) -> Self {
        let options = BakeOptions {
            screen_enabled: false,
            ..options
        };
        Self::with_native(None, settings, counts, options, Some(native))
    }

    fn with_native(
        screen: Option<&Screen>,
        settings: &Settings,
        counts: &HashMap<LightId, usize>,
        options: BakeOptions,
        native: Option<NativeBake>,
    ) -> Self {
        let fallback = Screen::new("", 0.0, 0.0, 2.0);
        let screen = screen.unwrap_or(&fallback);
        let mut baker = Baker::new(screen, settings, options);
        baker.native = native;
        let lights = &settings.room.lights;
        let virtual_mode = settings.lighting_mode == LightingMode::Virtual;
        let virtual_lights: Vec<&Light> = if virtual_mode {
            lights.iter().filter(|light| !light.is_physical()).collect()
        } else {
            Vec::new()
        };
        let empty_previews = if options.preview && !options.local_enabled {
            virtual_lights
                .iter()
                .map(|light| (light.id.clone(), default_zones(light).len()))
                .collect()
        } else {
            Vec::new()
        };
        let mut field = LocalField::new(if options.local_enabled {
            virtual_lights
        } else {
            Vec::new()
        });

        let mut devices: Vec<BakedDevice> = Vec::new();
        for light in lights {
            let Some(device) = &light.device else {
                continue;
            };
            let count = counts
                .get(&light.id)
                .copied()
                .unwrap_or_else(|| usize::try_from(light.zone_count).unwrap_or(0));
            let baked = bake_device(light, device, count, settings, &mut baker, &mut field);
            if let Some(existing) = devices.iter_mut().find(|existing| existing.id == light.id) {
                *existing = baked;
            } else {
                devices.push(baked);
            }
        }

        let emitters = field.into_emitters(&mut baker, options);
        let sources = emitters
            .iter()
            .map(|emitter| EmitterColors {
                active: false,
                colors: vec![BLACK; emitter.zones.len()],
            })
            .collect();
        let directional = baker.cells;
        let reads_surface = baker.surface.is_some_and(|geometry| {
            let regions = geometry.regions();
            let beyond = |sample: &Sample| sample.taps.iter().any(|tap| tap.index >= regions);
            devices
                .iter()
                .flat_map(|device| &device.projection)
                .any(|projection| projection.direct.as_ref().is_some_and(beyond))
                || emitters
                    .iter()
                    .flat_map(|emitter| &emitter.retained)
                    .any(|(_, sample)| sample.as_ref().is_some_and(beyond))
        });
        Self {
            generation: NEXT_GENERATION.fetch_add(1, AtomicOrdering::Relaxed),
            state: RenderState {
                palette_generation: None,
                palette: Vec::new(),
                kernel_accents: None,
                cell_accents: Vec::new(),
                field: vec![BLACK; directional.len()],
                field_ready: false,
                field_input: None,
                field_at: f64::NEG_INFINITY,
                native_generation: None,
                sources,
            },
            devices,
            emitters,
            directional,
            native: native.is_some(),
            native_cells: baker.native_cells,
            empty_previews,
            preview_emitters: options.preview,
            reads_surface,
        }
    }

    /// A unique identity of this bake.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Baked physical devices in room order.
    pub fn devices(&self) -> &[BakedDevice] {
        &self.devices
    }

    /// Baked virtual emitters in room order.
    pub fn emitters(&self) -> &[BakedEmitter] {
        &self.emitters
    }

    /// Baked directional cells in first-reference order.
    pub fn directional(&self) -> &[DirectionalCell] {
        &self.directional
    }

    /// Whether this plan samples a native game field.
    pub fn is_native(&self) -> bool {
        self.native
    }

    /// Grid indices of the native field cells this plan reads, in slot order.
    pub fn native_cells(&self) -> &[usize] {
        &self.native_cells
    }

    /// Approximate heap bytes held by the baked lookups (excluding render scratch buffers).
    pub fn footprint(&self) -> usize {
        use std::mem::size_of;
        let sample = |sample: &Sample| size_of::<Sample>() + sample.taps.len() * size_of::<Tap>();
        let devices: usize = self
            .devices
            .iter()
            .map(|device| {
                size_of::<BakedDevice>()
                    + device.zones.capacity() * size_of::<Zone>()
                    + device.projection.capacity() * size_of::<PointProjection>()
                    + device
                        .projection
                        .iter()
                        .map(|p| p.sphere.as_ref().map_or(0, sample) + p.direct.as_ref().map_or(0, sample))
                        .sum::<usize>()
                    + device.local.capacity() * size_of::<Vec<Influence>>()
                    + device
                        .local
                        .iter()
                        .map(|list| list.capacity() * size_of::<Influence>())
                        .sum::<usize>()
                    + device.audio.capacity() * size_of::<f64>()
                    + Side::ALL
                        .iter()
                        .map(|side| device.masks.side(*side).map_or(0, std::mem::size_of_val))
                        .sum::<usize>()
            })
            .sum();
        let emitters: usize = self
            .emitters
            .iter()
            .map(|emitter| {
                size_of::<BakedEmitter>()
                    + emitter.zones.capacity() * size_of::<Zone>()
                    + emitter
                        .retained
                        .iter()
                        .map(|(_, tap)| size_of::<(usize, Option<Sample>)>() + tap.as_ref().map_or(0, sample))
                        .sum::<usize>()
            })
            .sum();
        let cells: usize = self
            .directional
            .iter()
            .map(|cell| sample(&cell.sample) + size_of::<usize>())
            .sum();
        devices + emitters + cells + self.native_cells.capacity() * size_of::<usize>()
    }

    /// Whether `id` is an emitter that this plan evaluates or previews.
    pub fn has_emitter(&self, id: &LightId) -> bool {
        self.is_emitter(id) || self.empty_previews.iter().any(|(preview, _)| preview == id)
    }

    /// Whether `id` is an emitter with baked pixels (eligible for pulses and audio gain).
    pub fn is_emitter(&self, id: &LightId) -> bool {
        self.emitters.iter().any(|emitter| emitter.id == *id)
    }

    /// The geometric masks of the layout that produced a frame.
    pub fn masks(&self, kind: FrameKind) -> Option<&Masks> {
        match kind {
            FrameKind::Device(slot) => self.devices.get(slot).map(|device| &device.masks),
            FrameKind::Emitter(slot) => self.emitters.get(slot).and_then(|emitter| emitter.masks.as_ref()),
            FrameKind::Placeholder => None,
        }
    }

    /// The Spatial Audio gains of a device frame; empty when uniform.
    pub fn audio_weights(&self, kind: FrameKind) -> &[f64] {
        match kind {
            FrameKind::Device(slot) => self.devices.get(slot).map_or(&[], |device| &device.audio),
            _ => &[],
        }
    }

    /// Whether the directional field should be refreshed for this palette at `now`.
    pub fn field_due(&self, palette: Option<PaletteInput<'_>>, now: f64, rate: u32) -> bool {
        let Some(palette) = palette else {
            return false;
        };
        !self.directional.is_empty()
            && self.state.field_input != Some(palette.revision())
            && now - self.state.field_at >= 1.0 / f64::from(rate.max(1))
    }

    /// Renders every device frame and, when previewing, every emitter frame into `out`.
    pub fn render(&mut self, input: &RenderInput<'_>, out: &mut FrameSet) {
        let has_palette = if self.native {
            match input.native {
                Some(native) => {
                    self.refresh_native(native);
                    true
                }
                None => false,
            }
        } else {
            match input.palette {
                Some(palette) => {
                    self.refresh_palette(palette, input.now, input.settings.field_rate);
                    true
                }
                None => false,
            }
        };
        let colors = has_palette.then(|| ScreenReader {
            colors: self.state.palette.as_slice(),
            kernel: self
                .state
                .kernel_accents
                .filter(|_| !self.native)
                .map(|(offset, vibrance)| (offset, self.state.cell_accents.as_slice(), vibrance)),
        });
        let tone = if self.native { Tone::Native } else { Tone::Screen };
        render_emitters(&self.emitters, &mut self.state.sources, input, colors, tone);
        out.clear();
        let field =
            (self.state.field_ready && !self.directional.is_empty()).then_some(self.state.field.as_slice());
        render_devices(
            &self.devices,
            &self.emitters,
            &self.state.sources,
            input,
            colors,
            field,
            out,
            tone,
        );
        if self.preview_emitters {
            for (id, length) in &self.empty_previews {
                out.push(id, FrameKind::Placeholder).resize(*length, BLACK);
            }
            for (slot, (emitter, source)) in self.emitters.iter().zip(&self.state.sources).enumerate() {
                if emitter.retained.is_empty() {
                    continue;
                }
                let frame = out.push(&emitter.id, FrameKind::Emitter(slot));
                if source.active {
                    frame.extend(emitter.retained.iter().map(|(index, _)| source.colors[*index]));
                } else {
                    frame.resize(emitter.retained.len(), BLACK);
                }
            }
        }
    }

    /// Unpacks the referenced cells of a new native field.
    fn refresh_native(&mut self, native: NativeInput<'_>) {
        if self.state.native_generation == Some(native.generation) {
            return;
        }
        self.state.palette.clear();
        self.state.palette.extend(self.native_cells.iter().map(|cell| {
            native.rgb.get(cell * 3..cell * 3 + 3).map_or(BLACK, |rgb| {
                [f64::from(rgb[0]), f64::from(rgb[1]), f64::from(rgb[2])]
            })
        }));
        self.state.native_generation = Some(native.generation);
    }

    /// Unpacks a new palette and refreshes the directional field when it is due.
    fn refresh_palette(&mut self, palette: PaletteInput<'_>, now: f64, field_rate: u32) {
        if self.state.palette_generation != Some(palette.revision()) {
            self.state.kernel_accents = None;
            self.state.cell_accents.clear();
            match palette.surface.filter(|_| self.reads_surface) {
                Some(surface) => {
                    surface.palette_into(&mut self.state.palette);
                    if palette.accents.is_some() && palette.vibrance > 0.0 && surface.has_accents() {
                        self.state.cell_accents.extend_from_slice(&surface.cell_accents);
                        self.state.kernel_accents = Some((surface.geometry.cells_offset(), palette.vibrance));
                    }
                }
                None => palette.data.palette_into(&mut self.state.palette),
            }
            if let Some(accents) = palette.accents {
                let regions = 4 * (1 + palette.data.bands.len());
                let end = regions.min(self.state.palette.len());
                enhance_palette(&mut self.state.palette[..end], accents, palette.vibrance);
            }
            self.state.palette_generation = Some(palette.revision());
        }
        if self.field_due(Some(palette), now, field_rate) {
            for (value, cell) in self.state.field.iter_mut().zip(&self.directional) {
                *value = cell.sample.read(&self.state.palette);
            }
            self.state.field_ready = true;
            self.state.field_input = Some(palette.revision());
            self.state.field_at = now;
        }
    }
}

/// Bakes one physical device: projections, influences, audio gains and masks.
fn bake_device(
    light: &Light,
    device: &DeviceId,
    count: usize,
    settings: &Settings,
    baker: &mut Baker<'_>,
    field: &mut LocalField<'_>,
) -> BakedDevice {
    let virtual_mode = settings.lighting_mode == LightingMode::Virtual;
    let zones = device_zones(light, count);
    let heights = baker.image_heights(light, &zones);
    let mut projection = Vec::with_capacity(zones.len());
    let mut local = Vec::with_capacity(zones.len());
    let mut audio = Vec::new();
    for (index, point) in zones.iter().enumerate() {
        projection.push(baker.point_projection(point, heights.get(index).copied().unwrap_or(point.z)));
        let position = point.position();
        local.push(field.influences(position));
        if virtual_mode && settings.spatial_audio {
            let room = &settings.room;
            let distance = dist(position, [room.width / 2.0, room.height / 2.0, 0.0]);
            audio.push(1.0 / (1.0 + distance / (room.width.min(room.height) / 2.0)));
        }
    }
    let masks = point_masks(&zones, &baker.axes);
    BakedDevice {
        id: light.id.clone(),
        device: device.clone(),
        zones,
        projection,
        local,
        audio,
        masks,
    }
}

/// Heights that select the image rows of a fixture's points in the Physical model.
///
/// A fixture fitted to the display span (or a legacy vertical fixture, whose explicit image
/// rows already span the display) keeps its center height but scales its vertical extent
/// so that its distinct height levels sit at the centers of equal segments covering the
/// display height. Moving the fixture up or down still shifts the rows it reads. Fixtures
/// without a vertical extent, and every fixture fitted physically, keep their own heights.
pub fn fitted_heights(light: &Light, zones: &[Zone], screen: &Screen) -> Vec<f64> {
    let heights: Vec<f64> = zones.iter().map(|zone| zone.z).collect();
    let fitted =
        light.vertical_fit == VerticalFit::Display || zones.iter().any(|zone| zone.image_y.is_some());
    if !fitted {
        return heights;
    }
    let low = heights.iter().copied().fold(f64::INFINITY, f64::min);
    let high = heights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let extent = high - low;
    // Also rejects NaN extents.
    if extent.is_nan() || extent <= 1e-9 {
        return heights;
    }
    let mut sorted = heights.clone();
    sorted.sort_by(f64::total_cmp);
    let levels = 1 + sorted
        .windows(2)
        .filter(|pair| pair[1] - pair[0] > extent * 1e-6)
        .count();
    if levels < 2 {
        return heights;
    }
    let levels = levels as f64;
    let factor = screen.height() * (levels - 1.0) / (levels * extent);
    let center = f64::midpoint(low, high);
    heights.iter().map(|z| center + (z - center) * factor).collect()
}

/// How sampled colors are graded before composition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    /// Screen colors: Shadow Depth, saturation, brightness and distance attenuation.
    Screen,
    /// Native game colors are curated by the game: only the brightness limit applies.
    Native,
}

impl Tone {
    fn grade(self, color: Rgb, settings: &Settings, attenuation: f64) -> Rgb {
        match self {
            Tone::Screen => adjust(
                shadow_depth(color, settings.shadow_depth),
                settings.saturation,
                settings.brightness,
                attenuation,
            ),
            Tone::Native => scale(color, settings.brightness),
        }
    }
}

/// Evaluates emitter colors: static, screen-projected or black, with audio gain and pulses.
/// Reads baked lookups from the unpacked palette; Color Vibrance applies to physical
/// kernels as a whole (see [`ScreenReader::read`]).
#[derive(Debug, Clone, Copy)]
struct ScreenReader<'a> {
    colors: &'a [Rgb],
    /// Packed index of the first surface cell, the per-cell accents and the vibrance.
    kernel: Option<(usize, &'a [RegionAccent], f64)>,
}

impl ScreenReader<'_> {
    /// The weighted sum of a lookup. With Color Vibrance on a physical surface, the cell
    /// taps form one kernel whose natural mean moves toward the kernel's own accent
    /// centroid (the same rule as a traditional region); row and whole-frame taps keep
    /// their natural colors, like ambient regions. Geometric weights never change.
    fn read(&self, sample: &Sample) -> Rgb {
        let Some((offset, accents, vibrance)) = self.kernel else {
            return sample.read(self.colors);
        };
        let mut ambient = BLACK;
        let mut kernel = BLACK;
        let mut weight = 0.0;
        let mut stats = RegionAccent::default();
        for tap in &*sample.taps {
            let color = self.colors.get(tap.index).copied().unwrap_or(BLACK);
            match tap.index.checked_sub(offset).and_then(|cell| accents.get(cell)) {
                Some(cell) => {
                    for (sum, channel) in kernel.iter_mut().zip(color) {
                        *sum += channel * tap.weight;
                    }
                    weight += tap.weight;
                    stats.add_scaled(cell, tap.weight);
                }
                None => {
                    for (sum, channel) in ambient.iter_mut().zip(color) {
                        *sum += channel * tap.weight;
                    }
                }
            }
        }
        if weight <= 0.0 {
            return ambient;
        }
        let natural = kernel.map(|sum| sum / weight);
        let enhanced = accent_color(natural, &stats, vibrance);
        std::array::from_fn(|c| ambient[c] + enhanced[c] * weight)
    }
}

fn render_emitters(
    emitters: &[BakedEmitter],
    sources: &mut [EmitterColors],
    input: &RenderInput<'_>,
    colors: Option<ScreenReader<'_>>,
    tone: Tone,
) {
    let settings = input.settings;
    for (emitter, source) in emitters.iter().zip(sources) {
        source.active = false;
        let Some(light) = input.lights.get(&settings.room, &emitter.id) else {
            continue;
        };
        if !light.enabled {
            continue;
        }
        let pulse = input.pulses.get(&emitter.id);
        let weight = pulse.map_or(0.0, |pulse| pulse.weight(input.now));
        if input.events_only && weight == 0.0 {
            continue;
        }
        let force_color = (!input.events_only && light.source == EmitterSource::Static).then(|| {
            parse_hex(&light.color).map_or(BLACK, |color| scale(from_rgb8(color), settings.brightness))
        });
        let (gain, mask) = input
            .emitter_gain
            .get(&emitter.id)
            .map_or((1.0, &MaskSpec::All), |(gain, mask)| (*gain, mask));
        let length = emitter.zones.len();
        let masks = emitter.masks.as_ref();
        let selected = if masks.is_some() && gain > 1.0 {
            pixel_indices(masks, mask, length)
        } else {
            Selection::EMPTY
        };
        let (event_pixels, tint) = match pulse {
            Some(pulse) if masks.is_some() && weight != 0.0 => (
                pixel_indices(masks, &pulse.mask, length),
                scale(from_rgb8(pulse.color), settings.brightness),
            ),
            _ => (Selection::EMPTY, BLACK),
        };
        for (index, tap) in &emitter.retained {
            let mut rgb = match (force_color, tap, colors) {
                (Some(color), _, _) => color,
                (None, Some(tap), Some(colors)) => tone.grade(colors.read(tap), settings, 1.0),
                _ => input.static_color,
            };
            if selected.contains(*index) {
                rgb = boost(rgb, gain);
            }
            if event_pixels.contains(*index) {
                rgb = mix(rgb, tint, weight);
            }
            source.colors[*index] = rgb;
        }
        source.active = true;
    }
}

/// Evaluates every physical point and blends active local emitters into it.
#[expect(
    clippy::too_many_arguments,
    reason = "the shared per-frame render inputs of one plan"
)]
fn render_devices(
    devices: &[BakedDevice],
    emitters: &[BakedEmitter],
    sources: &[EmitterColors],
    input: &RenderInput<'_>,
    colors: Option<ScreenReader<'_>>,
    field: Option<&[Rgb]>,
    out: &mut FrameSet,
    tone: Tone,
) {
    let settings = input.settings;
    let grade = |sample: &Sample, color: Rgb| tone.grade(color, settings, sample.attenuation);
    for (slot, device) in devices.iter().enumerate() {
        let frame = out.push(&device.id, FrameKind::Device(slot));
        for (projection, influences) in device.projection.iter().zip(&device.local) {
            let sphere = projection.sphere.as_ref().zip(field);
            let mut base = match (sphere, &projection.direct, colors) {
                (Some((sample, field)), _, Some(_)) => grade(sample, sample.read(field)),
                (None, Some(sample), Some(colors)) => grade(sample, colors.read(sample)),
                _ => input.static_color,
            };
            if !influences.is_empty() {
                let mut sum = base;
                let mut total = 1.0;
                for influence in influences {
                    let source = &sources[influence.emitter];
                    if !source.active {
                        continue;
                    }
                    let Some(light) = input.lights.get(&settings.room, &emitters[influence.emitter].id)
                    else {
                        continue;
                    };
                    let w = influence.weight * light.intensity;
                    let mut rgb = source.colors[influence.index];
                    if influence.fraction != 0.0 {
                        rgb = mix(rgb, source.colors[influence.second], influence.fraction);
                    }
                    sum = [sum[0] + rgb[0] * w, sum[1] + rgb[1] * w, sum[2] + rgb[2] * w];
                    total += w;
                }
                base = [sum[0] / total, sum[1] / total, sum[2] / total];
            }
            frame.push(base);
        }
    }
}

/// One point's screen mapping: its placed position and the palette weights it reads.
#[derive(Debug, Clone, PartialEq)]
pub struct PointMapping {
    /// The placed point, in hardware order.
    pub zone: Zone,
    /// Palette taps (see [`crate::projection::palette_cell`]); a directional lookup is
    /// expanded through the grid cells it reads.
    pub taps: Vec<Tap>,
    /// Distance gain applied as brightness.
    pub attenuation: f64,
}

/// The exact baked screen mapping of one fixture, for the editor's Light Mapping view.
///
/// A physical fixture is baked by the same code as [`SpatialPlan::new`] at `count` native
/// points, so the taps equal the plan's per-point lookups; a virtual emitter uses the
/// lookups its screen-sourced points would read. Nothing is approximated.
pub fn light_mapping(
    screen: &Screen,
    settings: &Settings,
    light: &Light,
    count: usize,
    bands: usize,
) -> Vec<PointMapping> {
    let options = BakeOptions {
        bands,
        preview: false,
        screen_enabled: true,
        local_enabled: false,
    };
    let mut baker = Baker::new(screen, settings, options);
    if light.device.is_none() {
        return default_zones(light)
            .into_iter()
            .map(|zone| {
                let sample = baker.project(&zone);
                PointMapping {
                    zone,
                    taps: sample.taps.into_vec(),
                    attenuation: sample.attenuation,
                }
            })
            .collect();
    }
    let zones = device_zones(light, count);
    let heights = baker.image_heights(light, &zones);
    let projections: Vec<_> = zones
        .iter()
        .enumerate()
        .map(|(index, zone)| baker.point_projection(zone, heights.get(index).copied().unwrap_or(zone.z)))
        .collect();
    zones
        .into_iter()
        .zip(projections)
        .map(
            |(zone, projection)| match (projection.sphere, projection.direct) {
                (Some(sphere), _) => {
                    let mut weights: Vec<Tap> = Vec::new();
                    for cell_tap in &*sphere.taps {
                        for tap in &*baker.cells[cell_tap.index].sample.taps {
                            let weight = cell_tap.weight * tap.weight;
                            match weights.iter_mut().find(|existing| existing.index == tap.index) {
                                Some(existing) => existing.weight += weight,
                                None => weights.push(Tap {
                                    index: tap.index,
                                    weight,
                                }),
                            }
                        }
                    }
                    PointMapping {
                        zone,
                        taps: weights,
                        attenuation: sphere.attenuation,
                    }
                }
                (None, Some(direct)) => PointMapping {
                    zone,
                    taps: direct.taps.into_vec(),
                    attenuation: direct.attenuation,
                },
                (None, None) => PointMapping {
                    zone,
                    taps: Vec::new(),
                    attenuation: 1.0,
                },
            },
        )
        .collect()
}

/// Reach of an emitter beyond its anchor: half the layout diagonal, or the farthest custom point.
fn extent(light: &Light) -> f64 {
    if light.shape == Shape::Custom && !light.custom_points.is_empty() {
        return light
            .custom_points
            .iter()
            .map(|point| hypot(point))
            .fold(f64::NEG_INFINITY, f64::max);
    }
    hypot(&[light.zone_span, light.pixel_height]) / 2.0
}

/// Local emitters at bake time, with the pixels that receivers reference.
struct LocalField<'a> {
    emitters: Vec<&'a Light>,
    zones: Vec<Vec<Zone>>,
    extents: Vec<f64>,
    used: Vec<Vec<bool>>,
}

impl<'a> LocalField<'a> {
    fn new(emitters: Vec<&'a Light>) -> Self {
        let zones: Vec<Vec<Zone>> = emitters.iter().map(|light| default_zones(light)).collect();
        Self {
            extents: emitters.iter().map(|light| extent(light)).collect(),
            used: zones.iter().map(|zones| vec![false; zones.len()]).collect(),
            emitters,
            zones,
        }
    }

    /// Finds the strongest emitter influences on one point and marks the pixels they read.
    ///
    /// Each emitter within reach contributes its nearest pixel strictly inside the radius,
    /// blended toward the second-nearest pixel. Influences are ranked by their radius/falloff
    /// weight, ties keeping room order, and the four strongest are kept.
    fn influences(&mut self, position: [f64; 3]) -> Vec<Influence> {
        let mut found: Vec<Influence> = Vec::new();
        for (slot, emitter) in self.emitters.iter().enumerate() {
            if dist(position, [emitter.x, emitter.y, emitter.z]) > emitter.radius + self.extents[slot] {
                continue;
            }
            let mut nearest = (f64::INFINITY, 0_usize);
            let mut second = (f64::INFINITY, 0_usize);
            for pixel in &self.zones[slot] {
                let distance = dist(position, pixel.position());
                if distance >= emitter.radius {
                    continue;
                }
                let entry = (distance, pixel.index);
                if tuple_less(entry, nearest) {
                    second = nearest;
                    nearest = entry;
                } else if tuple_less(entry, second) {
                    second = entry;
                }
            }
            let (distance, index) = nearest;
            if distance < emitter.radius {
                let weight = (1.0 - distance / emitter.radius).powf(emitter.falloff);
                let fraction = if distance == 0.0 {
                    0.0
                } else {
                    distance / (distance + second.0)
                };
                found.push(Influence {
                    emitter: slot,
                    index,
                    second: second.1,
                    fraction,
                    weight,
                });
            }
        }
        found.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap_or(Ordering::Equal));
        found.truncate(MAX_INFLUENCES);
        for influence in &found {
            self.used[influence.emitter][influence.index] = true;
            if influence.fraction != 0.0 {
                self.used[influence.emitter][influence.second] = true;
            }
        }
        found
    }

    /// Bakes the retained points of every emitter.
    fn into_emitters(self, baker: &mut Baker<'_>, options: BakeOptions) -> Vec<BakedEmitter> {
        let sampled = options.screen_enabled || baker.native.is_some();
        self.emitters
            .iter()
            .zip(self.zones)
            .zip(&self.used)
            .map(|((light, zones), used)| {
                let retained: Vec<(usize, Option<Sample>)> = zones
                    .iter()
                    .filter(|point| options.preview || used[point.index])
                    .map(|point| (point.index, sampled.then(|| baker.project(point))))
                    .collect();
                let masks = (!retained.is_empty()).then(|| point_masks(&zones, &baker.axes));
                BakedEmitter {
                    id: light.id.clone(),
                    zones,
                    retained,
                    masks,
                }
            })
            .collect()
    }
}

/// Python tuple ordering of `(distance, index)`.
fn tuple_less(a: (f64, usize), b: (f64, usize)) -> bool {
    a.0 < b.0 || (a.0 == b.0 && a.1 < b.1)
}

/// Bake-time helpers bound to one display.
struct Baker<'a> {
    screen: &'a Screen,
    options: BakeOptions,
    model: ProjectionModel,
    /// The physical surface the Physical projection bakes kernels over (Physical sampling).
    surface: Option<SurfaceGeometry>,
    axes: Axes,
    spread: f64,
    attenuation: f64,
    width: usize,
    cells: Vec<DirectionalCell>,
    cell_slots: HashMap<usize, usize>,
    native: Option<NativeBake>,
    native_cells: Vec<usize>,
    native_slots: HashMap<usize, usize>,
}

impl<'a> Baker<'a> {
    fn new(screen: &'a Screen, settings: &Settings, options: BakeOptions) -> Self {
        Self {
            screen,
            options,
            model: settings.projection,
            surface: (settings.sampling == SamplingModel::Physical).then(SurfaceGeometry::capture),
            axes: screen.axes(),
            spread: settings.spread,
            attenuation: settings.attenuation,
            width: sphere_width(settings.sphere_width),
            cells: Vec::new(),
            cell_slots: HashMap::new(),
            native: None,
            native_cells: Vec::new(),
            native_slots: HashMap::new(),
        }
    }

    fn image_heights(&self, light: &Light, zones: &[Zone]) -> Vec<f64> {
        if self.native.is_none() && self.options.screen_enabled && self.model == ProjectionModel::Physical {
            fitted_heights(light, zones, self.screen)
        } else {
            Vec::new()
        }
    }

    fn point_projection(&mut self, zone: &Zone, height: f64) -> PointProjection {
        if self.native.is_some() {
            return PointProjection {
                sphere: None,
                direct: Some(self.native_sample(zone)),
            };
        }
        PointProjection {
            sphere: if self.options.screen_enabled && self.model == ProjectionModel::Directional {
                self.directional(zone)
            } else {
                None
            },
            direct: self.options.screen_enabled.then(|| self.project_at(zone, height)),
        }
    }

    /// The lookup of an emitter point: the native field when baking one, else the screen.
    fn project(&mut self, point: &Zone) -> Sample {
        if self.native.is_some() {
            return self.native_sample(point);
        }
        self.project_at(point, point.z)
    }

    /// Native field taps of a point from the Listener Anchor, in dense cell slots.
    fn native_sample(&mut self, point: &Zone) -> Sample {
        let Some(native) = self.native else {
            return Sample {
                taps: Box::new([]),
                attenuation: 1.0,
            };
        };
        let taps = field_taps(native.dimensions, native.basis.canonical(point.position()));
        let taps = taps
            .iter()
            .map(|tap| {
                let slot = if let Some(&slot) = self.native_slots.get(&tap.index) {
                    slot
                } else {
                    let slot = self.native_cells.len();
                    self.native_cells.push(tap.index);
                    self.native_slots.insert(tap.index, slot);
                    slot
                };
                Tap {
                    index: slot,
                    weight: tap.weight,
                }
            })
            .collect();
        Sample {
            taps,
            attenuation: 1.0,
        }
    }

    /// The screen lookup of a point whose image row is chosen by `height` (Physical model).
    fn project_at(&self, point: &Zone, height: f64) -> Sample {
        match (self.model, &self.surface) {
            (ProjectionModel::Physical, Some(geometry)) => bake_surface(
                self.screen,
                &self.axes,
                point,
                height,
                self.spread,
                self.attenuation,
                geometry,
            ),
            (ProjectionModel::Physical, None) => bake_physical(
                self.screen,
                &self.axes,
                point,
                height,
                self.spread,
                self.attenuation,
                self.options.bands,
            ),
            (ProjectionModel::Cone | ProjectionModel::Directional, _) => self.cone(point),
        }
    }

    /// The reference cone lookup, also used for the directional field's virtual points.
    fn cone(&self, point: &Zone) -> Sample {
        bake_projection(
            self.screen,
            &self.axes,
            point,
            self.spread,
            self.attenuation,
            self.options.bands,
        )
    }

    /// Bakes the directional lookup of a receiver and any grid cells it references.
    fn directional(&mut self, point: &Zone) -> Option<Sample> {
        let screen = self.screen;
        let Axes { right, forward } = self.axes;
        let dx = point.x - screen.x;
        let dy = point.y - screen.y;
        let dz = match point.image_y {
            Some(image_y) => (0.5 - image_y) * screen.width / screen.aspect * self.spread,
            None => point.z - screen.z,
        };
        let x = dx * right[0] + dy * right[1];
        let y = dx * forward[0] + dy * forward[1];
        let radius = hypot(&[x, y, dz]);
        if radius < 1e-8 {
            return None;
        }
        let taps = sphere_taps(self.width, x.atan2(y), (dz / radius).clamp(-1.0, 1.0).asin());
        let slotted: Box<[Tap]> = taps
            .into_iter()
            .map(|tap| Tap {
                index: self.cell_slot(tap.index),
                weight: tap.weight,
            })
            .collect();
        Some(Sample {
            taps: slotted,
            attenuation: 1.0 / (1.0 + self.attenuation * radius / screen.width / 2.0),
        })
    }

    /// The dense slot of a grid cell, baking the cell on first reference.
    ///
    /// A cell's color is the Direct lookup of a virtual point at 1.5 display widths in the
    /// cell's direction, with an explicit image row derived from its elevation.
    fn cell_slot(&mut self, key: usize) -> usize {
        if let Some(&slot) = self.cell_slots.get(&key) {
            return slot;
        }
        let screen = self.screen;
        let Axes { right, forward } = self.axes;
        let height = self.width / 2;
        let row = key / self.width;
        let column = key % self.width;
        let azimuth = column as f64 * TAU / self.width as f64;
        let elevation = row as f64 * PI / height.saturating_sub(1).max(1) as f64 - FRAC_PI_2;
        let length = screen.width * 1.5;
        let along_right = azimuth.sin() * elevation.cos() * length;
        let along_forward = azimuth.cos() * elevation.cos() * length;
        let virtual_point = Zone {
            index: 0,
            x: screen.x + along_right * right[0] + along_forward * forward[0],
            y: screen.y + along_right * right[1] + along_forward * forward[1],
            image_y: Some(0.5 - elevation / PI),
            z: screen.z + elevation.sin() * length,
        };
        let sample = self.cone(&virtual_point);
        let slot = self.cells.len();
        self.cells.push(DirectionalCell { key, sample });
        self.cell_slots.insert(key, slot);
        slot
    }
}

/// What a plan samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanSource {
    /// The captured (or calibration) display image.
    Screen,
    /// A fixed color.
    Static,
    /// Events only.
    Events,
    /// A native game field of this topology, from the Listener Anchor.
    Native(FieldShape),
}

impl From<BaseSource> for PlanSource {
    fn from(source: BaseSource) -> Self {
        match source {
            BaseSource::Screen => PlanSource::Screen,
            BaseSource::Static => PlanSource::Static,
            BaseSource::Events => PlanSource::Events,
        }
    }
}

/// Identifies one cached plan: display, palette shape, preview visibility and base source.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlanKey {
    /// Active output name.
    pub display: String,
    /// Palette band count.
    pub bands: usize,
    /// Whether the editor preview is visible.
    pub preview: bool,
    /// The effective base source.
    pub source: PlanSource,
}

/// Every geometric input of a bake; a change invalidates all cached plans.
#[derive(Debug, Clone, PartialEq)]
struct Signature {
    lighting_mode: LightingMode,
    projection: ProjectionModel,
    sampling: SamplingModel,
    sphere_width: u32,
    spread: f64,
    attenuation: f64,
    spatial_audio: bool,
    room_width: f64,
    room_height: f64,
    screens: Vec<Screen>,
    lights: Vec<LightGeometry>,
    counts: Vec<(LightId, usize)>,
}

#[derive(Debug, Clone, PartialEq)]
struct LightGeometry {
    id: LightId,
    device: Option<DeviceId>,
    position: [f64; 3],
    zone_count: u32,
    zone_axis: ZoneAxis,
    zone_reverse: bool,
    zone_rotation: f64,
    zone_span: f64,
    shape: Shape,
    pixel_height: f64,
    pitch: f64,
    vertical_fit: VerticalFit,
    rows: u32,
    columns: u32,
    custom_points: Vec<[f64; 3]>,
    radius: f64,
    falloff: f64,
}

impl Signature {
    fn new(settings: &Settings, counts: &HashMap<LightId, usize>) -> Self {
        let virtual_mode = settings.lighting_mode == LightingMode::Virtual;
        let room = &settings.room;
        let mut counts: Vec<(LightId, usize)> =
            counts.iter().map(|(id, count)| (id.clone(), *count)).collect();
        counts.sort();
        Self {
            lighting_mode: settings.lighting_mode,
            projection: settings.projection,
            sampling: settings.sampling,
            sphere_width: settings.sphere_width,
            spread: settings.spread,
            attenuation: settings.attenuation,
            spatial_audio: settings.spatial_audio,
            room_width: room.width,
            room_height: room.height,
            screens: room
                .screens
                .iter()
                .cloned()
                .map(|mut screen| {
                    screen.id = screen.key().to_owned();
                    screen.name.clear();
                    screen.output.clear();
                    screen.image_source = None;
                    screen.enabled = true;
                    screen
                })
                .collect(),
            lights: room
                .lights
                .iter()
                .filter(|light| light.is_physical() || virtual_mode)
                .map(|light| LightGeometry {
                    id: light.id.clone(),
                    device: light.device.clone(),
                    position: [light.x, light.y, light.z],
                    zone_count: light.zone_count,
                    zone_axis: light.zone_axis,
                    zone_reverse: light.zone_reverse,
                    zone_rotation: light.zone_rotation,
                    zone_span: light.zone_span,
                    shape: light.shape,
                    pixel_height: light.pixel_height,
                    pitch: light.pitch,
                    vertical_fit: light.vertical_fit,
                    rows: light.rows,
                    columns: light.columns,
                    custom_points: light.custom_points.clone(),
                    radius: light.radius,
                    falloff: light.falloff,
                })
                .collect(),
            counts,
        }
    }
}

/// Lifetime totals for spatial-plan preparation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BakeStats {
    /// New plans built, including the first plan.
    pub bakes: u64,
    /// Composition calls that reused an existing plan.
    pub hits: u64,
    /// Geometry signatures computed.
    pub signatures: u64,
    /// Geometry changes after the initial signature.
    pub invalidations: u64,
    /// Plans dropped by geometry changes or capacity eviction.
    pub retired: u64,
}

/// A bounded cache of plans for the current geometry.
#[derive(Debug, Default)]
pub struct SpatialCache {
    plans: Vec<(PlanKey, SpatialPlan)>,
    signature: Option<Signature>,
    listener: Option<ListenerBasis>,
    stats: BakeStats,
}

impl SpatialCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops every plan if a geometric input changed; returns whether it did.
    ///
    /// Color, brightness, audio level and effects are not geometric and never invalidate.
    pub fn invalidate_if_changed(&mut self, settings: &Settings, counts: &HashMap<LightId, usize>) -> bool {
        self.stats.signatures += 1;
        let signature = Signature::new(settings, counts);
        if self.signature.as_ref() == Some(&signature) {
            return false;
        }
        if let Some(previous) = &self.signature {
            self.stats.invalidations += 1;
            tracing::debug!(
                model = previous.projection != signature.projection
                    || previous.lighting_mode != signature.lighting_mode,
                display = previous.screens != signature.screens,
                fixtures = previous.lights != signature.lights,
                capacity = previous.counts != signature.counts,
                room = previous.room_width != signature.room_width
                    || previous.room_height != signature.room_height,
                parameters = previous.spread != signature.spread
                    || previous.attenuation != signature.attenuation
                    || previous.spatial_audio != signature.spatial_audio
                    || previous.sphere_width != signature.sphere_width,
                "spatial signature changed"
            );
        }
        let before = self.plans.len();
        if let Some(previous) = &mut self.signature {
            let old_screens = std::mem::take(&mut previous.screens);
            let mut signature = signature;
            let new_screens = std::mem::take(&mut signature.screens);
            if previous == &signature {
                self.plans.retain(|(key, _)| {
                    old_screens.iter().find(|screen| screen.key() == key.display)
                        == new_screens.iter().find(|screen| screen.key() == key.display)
                });
            } else {
                self.plans.clear();
            }
            signature.screens = new_screens;
            self.signature = Some(signature);
        } else {
            self.plans.clear();
            self.signature = Some(signature);
        }
        self.stats.retired += (before - self.plans.len()) as u64;
        true
    }

    /// Sets the Listener Anchor used by native plans; a change retires only native plans,
    /// so screen plans are never rebaked because the listener moved. Returns whether it changed.
    pub fn set_listener(&mut self, basis: ListenerBasis) -> bool {
        if self.listener == Some(basis) {
            return false;
        }
        let first = self.listener.is_none();
        self.listener = Some(basis);
        let before = self.plans.len();
        self.plans
            .retain(|(key, _)| !matches!(key.source, PlanSource::Native(_)));
        let retired = before - self.plans.len();
        self.stats.retired += retired as u64;
        if !first && retired > 0 {
            self.stats.invalidations += 1;
        }
        true
    }

    /// The cached plan for `key`.
    pub fn get_mut(&mut self, key: &PlanKey) -> Option<&mut SpatialPlan> {
        self.plans
            .iter_mut()
            .find(|(cached, _)| cached == key)
            .map(|(_, plan)| plan)
    }

    /// Whether a plan for `key` is cached.
    pub fn contains(&self, key: &PlanKey) -> bool {
        self.plans.iter().any(|(cached, _)| cached == key)
    }

    /// Bakes and stores a plan, evicting the oldest one at capacity.
    pub fn populate(
        &mut self,
        key: PlanKey,
        screen: Option<&Screen>,
        settings: &Settings,
        counts: &HashMap<LightId, usize>,
    ) -> &mut SpatialPlan {
        self.stats.bakes += 1;
        let before = self.plans.len();
        self.plans.retain(|(cached, _)| *cached != key);
        self.stats.retired += (before - self.plans.len()) as u64;
        if self.plans.len() >= CACHE_CAPACITY {
            self.stats.retired += 1;
            self.plans.remove(0);
        }
        let options = BakeOptions {
            bands: key.bands,
            preview: key.preview,
            screen_enabled: key.source == PlanSource::Screen,
            local_enabled: true,
        };
        let native = match key.source {
            PlanSource::Native(shape) => shape.dimensions().map(|dimensions| NativeBake {
                dimensions,
                basis: self.listener.unwrap_or_else(|| {
                    ListenerBasis::new([settings.room.width / 2.0, settings.room.height / 2.0, 0.0], 0.0)
                }),
            }),
            _ => None,
        };
        let plan = match native {
            Some(native) => SpatialPlan::with_native(screen, settings, counts, options, Some(native)),
            None => SpatialPlan::new(screen, settings, counts, options),
        };
        self.plans.push((key, plan));
        let (_, plan) = self.plans.last_mut().expect("a plan was just pushed");
        plan
    }

    /// Records a plan reuse without baking.
    pub(crate) fn hit(&mut self) {
        self.stats.hits += 1;
    }

    /// Returns lifetime counters.
    pub fn stats(&self) -> BakeStats {
        self.stats
    }

    /// Number of cached plans.
    pub fn len(&self) -> usize {
        self.plans.len()
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.plans.is_empty()
    }

    /// Drops every plan and the signature.
    pub fn clear(&mut self) {
        self.plans.clear();
        self.signature = None;
        self.listener = None;
    }
}
