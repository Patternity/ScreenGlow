//! Transport-free benchmark of the portable core, mirroring the reference `tools/benchmark.py`.
//!
//! Same scenes, 120 frames per scene (the first 10 discarded), medians in milliseconds.
//! Run with `cargo bench -p screenglow-core` (release profile). All fixtures are emulated.
//! `SCREENGLOW_BENCH_PROJECTION=physical` measures the Physical Display projection; the
//! default measures the reference models (cone in Direct, sphere in Virtual), which keeps
//! the numbers comparable with earlier reports. `SCREENGLOW_BENCH_ENHANCE=1` samples with
//! accent statistics and renders with Color Vibrance and Shadow Depth at 100%.
//! `SCREENGLOW_BENCH_SAMPLING=physical` samples the complete surface for Physical sampling
//! (continuous kernels with the Physical projection); the default is Traditional Ambilight.
#![expect(
    unsafe_code,
    reason = "a counting global allocator measures allocations per frame; it only delegates to System"
)]
#![expect(clippy::print_stdout, reason = "the benchmark reports to stdout")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use screenglow_core::color::BLACK;
use screenglow_core::compositor::{ComposeInput, Compositor};
use screenglow_core::events::Pulse;
use screenglow_core::frames::FrameSet;
use screenglow_core::masks::MaskSpec;
use screenglow_core::model::{
    DeviceId, EmitterSource, Light, LightIndex, LightingMode, ProjectionModel, Screen, Settings, Shape,
    Transport,
};
use screenglow_core::routing::Target;
use screenglow_core::sampling::{AccentStats, LightingData, Sampler};
use screenglow_core::spatial::{BakeOptions, PaletteInput, RenderInput, SpatialPlan};
use screenglow_core::surface::{Surface, SurfaceSampler};

/// Counts allocations; every call forwards unchanged to the system allocator.
struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method forwards its arguments unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the counters are plain atomics with no effect on allocation.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's layout requirements are passed through to `System`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: `pointer` was allocated by `System` with this layout (see `alloc`).
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        ALLOCATED.fetch_add(size, Ordering::Relaxed);
        // SAFETY: `pointer` came from `System` with `layout`; arguments pass through.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn distribution(mut values: Vec<f64>) -> (f64, f64, f64) {
    values.sort_by(f64::total_cmp);
    let len = values.len();
    (
        values[len / 2],
        values[(len * 95).div_ceil(100) - 1],
        values[len - 1],
    )
}

const SHAPES: [Shape; 6] = [
    Shape::VerticalLightBar,
    Shape::HorizontalLightBar,
    Shape::AngledLightBar,
    Shape::RectanglePerimeter,
    Shape::PixelMatrix,
    Shape::SinglePoint,
];

/// The reference `scene()`: Direct legacy bars, or mixed Virtual layouts with emitters.
/// Whether the run measures Physical surface sampling.
fn physical_sampling() -> bool {
    std::env::var("SCREENGLOW_BENCH_SAMPLING").is_ok_and(|value| value == "physical")
}

/// The analyzed frames of a run: traditional palettes or physical surfaces.
struct Frames {
    palettes: Vec<LightingData>,
    accents: Vec<AccentStats>,
    surfaces: Vec<Surface>,
}

impl Frames {
    fn input(&self, k: u32, vibrance: f64) -> PaletteInput<'_> {
        let generation = u64::from(k) + 1;
        if self.surfaces.is_empty() {
            let index = k as usize % self.palettes.len();
            PaletteInput {
                accents: (vibrance > 0.0).then(|| &self.accents[index]),
                vibrance,
                ..PaletteInput::natural(generation, &self.palettes[index])
            }
        } else {
            PaletteInput::physical_enhanced(
                generation,
                &self.surfaces[k as usize % self.surfaces.len()],
                vibrance,
            )
        }
    }

    fn bands(&self) -> usize {
        self.surfaces.first().map_or_else(
            || self.palettes[0].bands.len(),
            |surface| surface.regions.bands.len(),
        )
    }
}

fn scene(devices: usize, emitters: usize, width: u32, legacy: bool) -> (Settings, Screen) {
    let physical = std::env::var("SCREENGLOW_BENCH_PROJECTION").is_ok_and(|value| value == "physical");
    let mut settings = Settings {
        sampling: if physical_sampling() {
            screenglow_core::model::SamplingModel::Physical
        } else {
            screenglow_core::model::SamplingModel::Ambilight
        },
        lighting_mode: if emitters > 0 {
            LightingMode::Virtual
        } else {
            LightingMode::Direct
        },
        projection: match (physical, emitters > 0) {
            (true, _) => ProjectionModel::Physical,
            (false, true) => ProjectionModel::Directional,
            (false, false) => ProjectionModel::Cone,
        },
        sphere_width: width,
        spatial_audio: emitters > 0,
        smoothing: 0.0,
        ..Settings::default()
    };
    let screen = Screen::new("reference", 2.0, 1.0, 1.5);
    for i in 0..devices {
        let (x, y) = if legacy {
            (3.0, 2.0)
        } else {
            (1.0 + (i % 7) as f64 * 0.55, 1.2 + (i / 7) as f64 * 0.36)
        };
        let mut light = Light::new(format!("d{i}"), format!("Device {i}"), x, y);
        light.device = Some(DeviceId::new(Transport::Ble, format!("device-{i}")));
        light.zone_count = if legacy || i % 6 != 5 { 18 } else { 1 };
        light.shape = if legacy {
            Shape::Legacy
        } else {
            SHAPES[i % SHAPES.len()]
        };
        light.pitch = if i % 6 == 2 { 30.0 } else { 0.0 };
        settings.room.lights.push(light);
    }
    for i in 0..emitters {
        let mut light = Light::new(
            format!("e{i}"),
            format!("Emitter {i}"),
            0.5 + (i % 8) as f64 * 0.66,
            0.6 + (i / 8) as f64 * 0.8,
        );
        light.zone_count = [1, 4, 16, 32][i % 4];
        light.shape = SHAPES[i % SHAPES.len()];
        light.radius = 1.5;
        light.source = if i % 2 == 1 {
            EmitterSource::Static
        } else {
            EmitterSource::Screen
        };
        settings.room.lights.push(light);
    }
    (settings, screen)
}

/// Whether the run measures the color enhancement path.
fn enhance() -> bool {
    std::env::var("SCREENGLOW_BENCH_ENHANCE").is_ok_and(|value| value == "1")
}

fn benchmark(devices: usize, emitters: usize, width: u32, rate: u32, frames: &Frames, legacy: bool) {
    let (mut settings, screen) = scene(devices, emitters, width, legacy);
    settings.field_rate = rate;
    let vibrance = if enhance() { 1.0 } else { 0.0 };
    settings.color_vibrance = vibrance;
    settings.shadow_depth = vibrance;
    let options = BakeOptions {
        bands: frames.bands(),
        preview: false,
        screen_enabled: true,
        local_enabled: true,
    };
    let started = Instant::now();
    let mut plan = SpatialPlan::new(Some(&screen), &settings, &HashMap::new(), options);
    let bake = started.elapsed().as_secs_f64() * 1000.0;
    let lights = LightIndex::new(&settings.room);
    let gains = HashMap::new();
    let emitter_pulses = HashMap::new();
    let pulse = Pulse {
        started: 0.0,
        duration: 5.0,
        color: [20, 200, 30],
        intensity: 0.38,
        priority: 0,
        mask: MaskSpec::parse("Top"),
        blend: screenglow_core::model::EventBlend::Soft,
    };
    let pulses: HashMap<DeviceId, Pulse> = if emitters > 0 {
        HashMap::from([(DeviceId::new(Transport::Ble, "device-0"), pulse)])
    } else {
        HashMap::new()
    };
    let route = Target::All;
    let mut compositor = Compositor::new();
    let mut base = FrameSet::new();
    let mut out = FrameSet::new();
    let (mut spatial, mut compose, mut allocations) = (Vec::new(), Vec::new(), Vec::new());
    for k in 0..120_u32 {
        let stamp = f64::from(k) / f64::from(rate);
        let before = ALLOCATIONS.load(Ordering::Relaxed);
        let start = Instant::now();
        let input = RenderInput {
            palette: Some(frames.input(k, vibrance)),
            static_color: BLACK,
            settings: &settings,
            lights: &lights,
            emitter_gain: &gains,
            now: stamp,
            pulses: &emitter_pulses,
            events_only: false,
            native: None,
        };
        plan.render(&input, &mut base);
        let middle = Instant::now();
        let compose_input = ComposeInput {
            plan: &plan,
            settings: &settings,
            lights: &lights,
            pulses: &pulses,
            now: stamp,
            elapsed: 1.0 / f64::from(rate),
            audio: if emitters > 0 { 0.35 } else { 0.0 },
            route: &route,
            audio_mask: &MaskSpec::All,
            manual: None,
            game: None,
            transition: 0.0,
        };
        compositor.render(&base, &compose_input, &mut out);
        let stop = Instant::now();
        // Read the counter before the benchmark's own bookkeeping can allocate.
        let frame_allocations = ALLOCATIONS.load(Ordering::Relaxed) - before;
        black_box(&out);
        if k >= 10 {
            spatial.push(middle.duration_since(start).as_secs_f64() * 1000.0);
            compose.push(stop.duration_since(middle).as_secs_f64() * 1000.0);
            allocations.push(frame_allocations);
        }
    }
    let footprint = plan.footprint() as f64 / 1024.0;
    let sphere = if emitters > 0 {
        format!("{width}×{}", width / 2)
    } else {
        "Off".to_owned()
    };
    let (spatial_med, spatial_p95, spatial_max) = distribution(spatial);
    let (mix_med, mix_p95, mix_max) = distribution(compose);
    println!(
        "| {devices} | {emitters} | {sphere} | {rate} | {} | {bake:.3} | {footprint:.1} | {spatial_med:.4}/{spatial_p95:.4}/{spatial_max:.4} | {mix_med:.4}/{mix_p95:.4}/{mix_max:.4} | {} |",
        plan.directional().len(),
        allocations.iter().max().copied().unwrap_or(0),
    );
}

#[derive(Debug)]
struct Sink;

impl screenglow_core::engine::backend::DeviceOutput for Sink {
    fn publish(&self, frames: HashMap<DeviceId, screenglow_core::engine::backend::OutputFrame>) {
        black_box(frames);
    }

    fn set_power(&self, _: &DeviceId, _: bool) {}

    fn statuses(&self) -> HashMap<DeviceId, screenglow_core::engine::backend::LinkStatus> {
        HashMap::new()
    }
}

fn calibration_benchmark() {
    use screenglow_core::calibration::Pattern;
    use screenglow_core::engine::backend::{Backends, CAPTURE_BYTES, CAPTURE_HEIGHT, CAPTURE_WIDTH};
    use screenglow_core::engine::{CalibrationRequest, Command, Engine, Presence};
    use std::sync::Arc;

    let mut buffer = vec![0; CAPTURE_BYTES];
    for pattern in [Pattern::MovingMarker, Pattern::UniformPrimaries] {
        let timings = (0..120)
            .map(|frame| {
                let time = f64::from(frame) / 30.0;
                let start = Instant::now();
                pattern.render(black_box(time), CAPTURE_WIDTH, CAPTURE_HEIGHT, &mut buffer);
                black_box(&buffer);
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        let stats = distribution(timings);
        println!(
            "{pattern:?} generation ms median/p95/max {:.4}/{:.4}/{:.4}",
            stats.0, stats.1, stats.2
        );
    }
    println!("Calibration ticks: ms median/p95/max; allocation count and requested bytes per tick");
    for &projection in ProjectionModel::ALL {
        for count in [1, 4, 20, 50] {
            for preview in [false, true] {
                let (mut settings, screen) = scene(count, 0, 64, true);
                settings.projection = projection;
                settings.active.clone_from(&screen.output);
                settings.lamp_confirmations = false;
                settings.room.screens.push(screen);
                let mut engine = Engine::new(
                    Arc::new(settings),
                    Backends {
                        display: None,
                        audio: None,
                        devices: Box::new(Sink),
                        resources: None,
                    },
                    Vec::new(),
                    0.0,
                );
                engine.set_presence(Presence {
                    window_visible: preview,
                    ..Presence::default()
                });
                engine.handle(Command::SetRunning(true), 0.0);
                engine.handle(
                    Command::Calibrate(Some(CalibrationRequest {
                        pattern: Pattern::MovingMarker,
                        send_to_lights: true,
                    })),
                    0.0,
                );
                for frame in 0..15 {
                    engine.tick(f64::from(frame) / 30.0);
                    black_box(engine.take_view());
                }
                let warm = engine.bake_stats();
                let mut timings = Vec::with_capacity(150);
                let allocations = ALLOCATIONS.load(Ordering::Relaxed);
                let bytes = ALLOCATED.load(Ordering::Relaxed);
                for frame in 15..165 {
                    let start = Instant::now();
                    engine.tick(f64::from(frame) / 30.0);
                    black_box(engine.take_view());
                    timings.push(start.elapsed().as_secs_f64() * 1000.0);
                }
                let allocs_per_tick = (ALLOCATIONS.load(Ordering::Relaxed) - allocations) as f64 / 150.0;
                let bytes_per_tick = (ALLOCATED.load(Ordering::Relaxed) - bytes) as f64 / 150.0;
                let (median, p95, max) = distribution(timings);
                let stats = engine.bake_stats();
                assert_eq!(warm.bakes, 1);
                assert_eq!(warm.bakes, stats.bakes);
                println!(
                    "{projection:?} devices={count} preview={preview} bake={} reused={} ms={median:.4}/{p95:.4}/{max:.4} allocs={allocs_per_tick:.1} bytes={bytes_per_tick:.0}",
                    stats.bakes, stats.hits,
                );
            }
        }
    }
}

fn main() {
    if std::env::var_os("SCREENGLOW_BENCH_CALIBRATION").is_some() {
        calibration_benchmark();
        return;
    }
    let raw: Vec<u8> = (0..=255_u8).cycle().take(256 * 108).collect();
    let mut sampler = Sampler::new();
    let mut surface_sampler = SurfaceSampler::new();
    let mut frames = Frames {
        palettes: Vec::new(),
        accents: Vec::new(),
        surfaces: Vec::new(),
    };
    let mut samples = Vec::new();
    let mut accents = AccentStats::default();
    let mut surface = Surface::default();
    for i in 0..80 {
        let mut frame = raw[i..].to_vec();
        frame.extend_from_slice(&raw[..i]);
        let start = Instant::now();
        if physical_sampling() {
            surface_sampler.sample_into(black_box(&frame), 128, 72, enhance(), &mut surface);
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            if i % 10 == 0 {
                frames.surfaces.push(surface.clone());
            }
            continue;
        }
        let data = if enhance() {
            sampler.sample_with_accents(black_box(&frame), 128, 72, &mut accents)
        } else {
            sampler.sample(black_box(&frame), 128, 72)
        };
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        if i % 10 == 0 {
            frames.palettes.push(data);
            frames.accents.push(accents.clone());
        }
    }
    let (median, p95, max) = distribution(samples);
    let model = if physical_sampling() {
        "physical surface"
    } else {
        "traditional palette"
    };
    println!(
        "Changed-frame color sampling ({model}): {median:.4}/{p95:.4}/{max:.4} ms median/p95/max (80 frames, 128×72)\n"
    );
    println!(
        "| Devices | Emitters | Sphere | Target FPS | Used cells | Bake ms | Mapping KiB | Spatial ms med/p95/max | Mix ms med/p95/max | Max allocs/frame |"
    );
    println!("| ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    for devices in [1, 4, 20, 50] {
        benchmark(devices, 0, 0, 30, &frames, true);
    }
    for (devices, emitters, width, rate) in [
        (1, 1, 16, 15),
        (4, 4, 32, 30),
        (4, 4, 64, 30),
        (20, 16, 64, 60),
        (50, 32, 128, 60),
    ] {
        benchmark(devices, emitters, width, rate, &frames, false);
    }
    // Additional configurations requested for the port: every pixel layout alone, and
    // Direct versus Virtual at 15/30/60 FPS on the same 20-device scene.
    println!("\n| Scene | Target FPS | Bake ms | Spatial ms | Mix ms |");
    println!("| --- | ---: | ---: | ---: | ---: |");
    for rate in [15, 30, 60] {
        for emitters in [0, 8] {
            let (mut settings, screen) = scene(20, emitters, 64, false);
            settings.field_rate = rate;
            settings.lighting_mode = if emitters > 0 {
                LightingMode::Virtual
            } else {
                LightingMode::Direct
            };
            let label = if emitters > 0 {
                "20 devices, Virtual 64×32, 8 emitters"
            } else {
                "20 devices, Direct"
            };
            bench_simple(label, &settings, &screen, rate, &frames);
        }
    }
    for shape in SHAPES {
        let (mut settings, screen) = scene(1, 0, 64, false);
        settings.room.lights[0].shape = shape;
        settings.room.lights[0].zone_count = 18;
        bench_simple(
            &format!("1 device, {}", shape.as_str()),
            &settings,
            &screen,
            30,
            &frames,
        );
    }
    println!(
        "\nTotal allocations during the run: {} ({} KiB requested)",
        ALLOCATIONS.load(Ordering::Relaxed),
        ALLOCATED.load(Ordering::Relaxed) / 1024
    );
}

fn bench_simple(label: &str, settings: &Settings, screen: &Screen, rate: u32, frames: &Frames) {
    let options = BakeOptions {
        bands: frames.bands(),
        preview: false,
        screen_enabled: true,
        local_enabled: true,
    };
    let started = Instant::now();
    let mut plan = SpatialPlan::new(Some(screen), settings, &HashMap::new(), options);
    let bake = started.elapsed().as_secs_f64() * 1000.0;
    let lights = LightIndex::new(&settings.room);
    let (gains, pulses, device_pulses) = (HashMap::new(), HashMap::new(), HashMap::new());
    let mut compositor = Compositor::new();
    let (mut base, mut out) = (FrameSet::new(), FrameSet::new());
    let (mut spatial, mut compose) = (Vec::new(), Vec::new());
    for k in 0..120_u32 {
        let stamp = f64::from(k) / f64::from(rate);
        let start = Instant::now();
        let input = RenderInput {
            palette: Some(frames.input(k, 0.0)),
            static_color: BLACK,
            settings,
            lights: &lights,
            emitter_gain: &gains,
            now: stamp,
            pulses: &pulses,
            events_only: false,
            native: None,
        };
        plan.render(&input, &mut base);
        let middle = Instant::now();
        let compose_input = ComposeInput {
            plan: &plan,
            settings,
            lights: &lights,
            pulses: &device_pulses,
            now: stamp,
            elapsed: 1.0 / f64::from(rate),
            audio: 0.0,
            route: &Target::All,
            audio_mask: &MaskSpec::All,
            manual: None,
            game: None,
            transition: 0.0,
        };
        compositor.render(&base, &compose_input, &mut out);
        if k >= 10 {
            spatial.push(middle.duration_since(start).as_secs_f64() * 1000.0);
            compose.push(Instant::now().duration_since(middle).as_secs_f64() * 1000.0);
        }
    }
    println!(
        "| {label} | {rate} | {bake:.3} | {:.4} | {:.4} |",
        median(spatial),
        median(compose)
    );
}
