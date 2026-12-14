//! Physical surface sampling: content invariance, symmetry, continuity and spatial resolution.
//!
//! Every test drives production code: synthetic frames go through the real
//! [`SurfaceSampler`], the real bake ([`light_mapping`], [`SpatialPlan`]) and the real render.
//! Expected values come from the model's definition, not from the implementation: a point's
//! weight over the image is a box window of a third of the width and one ninth of the height,
//! centered at `u = 0.5 + p / 3`, `v = 0.5 − (z − display z) / display height` (both kept on
//! the image), plus `0.65 × blur` on the full-width rows of that height and `0.35 × blur` on
//! the whole image. `p` and `blur` follow the Physical projection's documented formulas.
//! [`reference_weights`] computes that from pixel coordinates alone.
//!
//! Conventions: the display is centered at the origin, faces +Y, is 1.6 units wide; a light's
//! lateral offset `s` and depth `d` are in half display widths. `u` runs from the left image
//! edge (0) to the right edge (1), `v` from the top (0) to the bottom (1).

use std::collections::HashMap;

use screenglow_core::color::{BLACK, Rgb};
use screenglow_core::frames::FrameSet;
use screenglow_core::geometry::Zone;
use screenglow_core::model::{
    DeviceId, Light, LightId, LightIndex, LightingMode, ProjectionModel, SamplingModel, Screen, Settings,
    Shape, Transport,
};
use screenglow_core::projection::bake_surface;
use screenglow_core::sampling::{Crop, Sampler};
use screenglow_core::sampling_map::SamplingMap;
use screenglow_core::spatial::{BakeOptions, PaletteInput, RenderInput, SpatialPlan, light_mapping};
use screenglow_core::surface::{Surface, SurfaceGeometry, SurfaceSampler};

const W: usize = 128;
const H: usize = 72;
/// Floating-point agreement of two evaluations of the same linear arithmetic.
const EXACT: f64 = 1e-9;

fn display(aspect: f64) -> Screen {
    let mut screen = Screen::new("REF", 0.0, 0.0, 1.6);
    screen.aspect = aspect;
    screen.z = 1.2;
    screen
}

fn neutral(screen: &Screen, lights: Vec<Light>, sampling: SamplingModel) -> Settings {
    let mut settings = Settings {
        projection: ProjectionModel::Physical,
        sampling,
        lighting_mode: LightingMode::Direct,
        smoothing: 0.0,
        saturation: 1.0,
        brightness: 1.0,
        color_vibrance: 0.0,
        shadow_depth: 0.0,
        attenuation: 0.0,
        audio_effects: false,
        spatial_audio: false,
        decorative: false,
        lamp_confirmations: false,
        ..Settings::default()
    };
    settings.room.width = 10.0;
    settings.room.height = 10.0;
    settings.room.screens.push(screen.clone());
    settings.room.lights = lights;
    screen.key().clone_into(&mut settings.active);
    settings
}

fn point(screen: &Screen, s: f64, depth: f64, z: f64) -> Light {
    let half = screen.width / 2.0;
    let mut light = Light::new("point", "point", screen.x + s * half, screen.y + depth * half);
    light.device = Some(DeviceId::new(Transport::Simulated, "point"));
    light.shape = Shape::SinglePoint;
    light.zone_count = 1;
    light.z = z;
    light
}

fn byte(level: usize) -> u8 {
    u8::try_from(level).expect("synthetic level fits a byte")
}

fn frame_of(width: usize, height: usize, color: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            frame.extend(color(x, y));
        }
    }
    frame
}

fn frame(color: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
    frame_of(W, H, color)
}

/// Normalized center of pixel `x` of `size`.
fn center(x: usize, size: usize) -> f64 {
    (x as f64 + 0.5) / size as f64
}

/// The production maps of every point of the first light (Physical sampling).
fn maps(settings: &Settings, screen: &Screen, count: usize, geometry: &SurfaceGeometry) -> Vec<SamplingMap> {
    light_mapping(screen, settings, &settings.room.lights[0], count, geometry.bands)
        .iter()
        .map(|mapping| SamplingMap::from_surface_taps(&mapping.taps, geometry))
        .collect()
}

/// The production kernel of a single point baked directly for any surface geometry (the
/// running engine always bakes for the capture size).
fn kernel(settings: &Settings, screen: &Screen, geometry: &SurfaceGeometry) -> SamplingMap {
    let light = &settings.room.lights[0];
    let zone = Zone {
        index: 0,
        x: light.x,
        y: light.y,
        image_y: None,
        z: light.z,
    };
    let sample = bake_surface(
        screen,
        &screen.axes(),
        &zone,
        light.z,
        settings.spread,
        0.0,
        geometry,
    );
    SamplingMap::from_surface_taps(&sample.taps, geometry)
}

fn single(settings: &Settings, screen: &Screen) -> SamplingMap {
    maps(settings, screen, 1, &SurfaceGeometry::capture()).remove(0)
}

/// Renders a frame through the production plan; colors of the first light.
fn render(settings: &Settings, screen: &Screen, count: usize, frame: &[u8]) -> Vec<Rgb> {
    let counts: HashMap<LightId, usize> = settings
        .room
        .lights
        .iter()
        .filter(|light| light.is_physical())
        .map(|light| (light.id.clone(), count))
        .collect();
    let surface: Surface;
    let traditional;
    let palette = match settings.sampling {
        SamplingModel::Physical => {
            surface = SurfaceSampler::new().sample(frame, W, H, false);
            PaletteInput::physical(1, &surface)
        }
        SamplingModel::Ambilight => {
            traditional = Sampler::new().sample(frame, W, H);
            PaletteInput::natural(1, &traditional)
        }
    };
    let options = BakeOptions {
        bands: palette.data.bands.len(),
        preview: false,
        screen_enabled: true,
        local_enabled: true,
    };
    let mut plan = SpatialPlan::new(Some(screen), settings, &counts, options);
    let lights = LightIndex::new(&settings.room);
    let (gains, pulses) = (HashMap::new(), HashMap::new());
    let input = RenderInput {
        palette: Some(palette),
        static_color: BLACK,
        settings,
        lights: &lights,
        emitter_gain: &gains,
        now: 0.0,
        pulses: &pulses,
        events_only: false,
        native: None,
    };
    let mut out = FrameSet::new();
    plan.render(&input, &mut out);
    let id = settings.room.lights[0].id.as_str();
    out.iter()
        .find(|frame| frame.id.as_str() == id)
        .map(|frame| frame.colors.clone())
        .expect("first light rendered")
}

/// The model's weights from its definition, per pixel of a `width` × `height` frame, for a
/// point at lateral `s`, depth `d` and height `beyond` the image (half widths) whose image
/// row is `row` (0 top … 1).
fn reference_weights(
    spread: f64,
    s: f64,
    d: f64,
    beyond: f64,
    row: f64,
    width: usize,
    height: usize,
) -> Vec<f64> {
    let distance = s.hypot(d).hypot(beyond);
    let p = (s / (spread * (1.0 + 0.22 * d.abs()))).clamp(-1.0, 1.0);
    let blur = 0.45 * distance / (distance + 4.0);
    let uc = 0.5 + p / 3.0;
    let band = 1.0 / 9.0;
    let vc = row.clamp(band / 2.0, 1.0 - band / 2.0);
    // Covered share of pixel interval [i/n, (i+1)/n] by [low, high], over the window length.
    let share = |i: usize, n: usize, low: f64, high: f64| {
        let start = (i as f64 / n as f64).max(low);
        let end = ((i + 1) as f64 / n as f64).min(high);
        (end - start).max(0.0) / (high - low)
    };
    let mut weights = vec![0.0; width * height];
    for y in 0..height {
        let wy = share(y, height, vc - band / 2.0, vc + band / 2.0);
        for x in 0..width {
            let wx = share(x, width, uc - 1.0 / 6.0, uc + 1.0 / 6.0);
            weights[y * width + x] = (1.0 - blur) * wx * wy
                + 0.65 * blur * wy / width as f64
                + 0.35 * blur / (width * height) as f64;
        }
    }
    weights
}

/// Red share `r / (r + b)` of a color over a dark background of `floor`.
fn red_share(color: Rgb, floor: f64) -> f64 {
    let (red, blue) = (color[0] - floor, color[2] - floor);
    red / (red + blue)
}

// ----- 17.1 content invariance --------------------------------------------------------------

fn content_frames() -> Vec<(&'static str, Vec<u8>)> {
    let dark_left = |share: f64| {
        frame(move |x, _| {
            if center(x, W) < share {
                [0; 3]
            } else {
                [180, 150, 120]
            }
        })
    };
    vec![
        ("uniform white", frame(|_, _| [255; 3])),
        ("uniform black", frame(|_, _| [0; 3])),
        ("left 2 % black", dark_left(0.02)),
        ("left 10 % black", dark_left(0.10)),
        ("left 25 % black", dark_left(0.25)),
        (
            "right 25 % black",
            frame(|x, _| {
                if center(x, W) > 0.75 {
                    [0; 3]
                } else {
                    [180, 150, 120]
                }
            }),
        ),
        (
            "top and bottom bars",
            frame(|_, y| {
                if (9..63).contains(&y) {
                    [90, 200, 90]
                } else {
                    [0; 3]
                }
            }),
        ),
        (
            "black borders on all sides",
            frame(|x, y| {
                if (10..118).contains(&x) && (8..64).contains(&y) {
                    [200, 60, 60]
                } else {
                    [0; 3]
                }
            }),
        ),
        (
            "internal black region",
            frame(|x, y| {
                if (40..90).contains(&x) && (20..50).contains(&y) {
                    [0; 3]
                } else {
                    [120, 120, 220]
                }
            }),
        ),
        (
            "bright object in the dark",
            frame(|x, y| {
                if (90..100).contains(&x) && (30..40).contains(&y) {
                    [255, 230, 0]
                } else {
                    [0; 3]
                }
            }),
        ),
        (
            "dark object in the bright",
            frame(|x, y| {
                if (20..30).contains(&x) && (30..40).contains(&y) {
                    [0; 3]
                } else {
                    [230; 3]
                }
            }),
        ),
        (
            "gradient",
            frame(|x, y| [byte(x * 2), byte(y * 3), byte(255 - x)]),
        ),
    ]
}

#[test]
fn frame_content_never_changes_the_physical_sampling() {
    let screen = display(16.0 / 9.0);
    let positions = [-1.2, -0.4, 0.0, 0.3, 1.0];
    let reference: Vec<SamplingMap> = positions
        .iter()
        .map(|s| {
            single(
                &neutral(
                    &screen,
                    vec![point(&screen, *s, 1.0, 1.2)],
                    SamplingModel::Physical,
                ),
                &screen,
            )
        })
        .collect();
    let mut sampler = SurfaceSampler::new();
    for (name, image) in content_frames() {
        let surface = sampler.sample(&image, W, H, false);
        assert_eq!(
            surface.geometry,
            SurfaceGeometry::capture(),
            "{name}: surface geometry"
        );
        assert_eq!(
            surface.regions.bands.len(),
            9,
            "{name}: the complete image always has nine bands"
        );
        for (s, map) in positions.iter().zip(&reference) {
            let settings = neutral(
                &screen,
                vec![point(&screen, *s, 1.0, 1.2)],
                SamplingModel::Physical,
            );
            // The weights are baked without any frame; the render must apply exactly them.
            let color = render(&settings, &screen, 1, &image)[0];
            let expected = map.apply(&image);
            for c in 0..3 {
                assert!(
                    (color[c] - expected[c]).abs() < EXACT,
                    "{name}, s {s}: {color:?} vs {expected:?}"
                );
            }
        }
    }
    // The output still follows the content: blackening the left quarter removes exactly the
    // weight the centered point has there, and nothing moves.
    let settings = neutral(
        &screen,
        vec![point(&screen, 0.0, 1.0, 1.2)],
        SamplingModel::Physical,
    );
    let map = &reference[2];
    let lit = render(&settings, &screen, 1, &frame(|_, _| [180, 150, 120]))[0];
    let dark = render(
        &settings,
        &screen,
        1,
        &frame(|x, _| {
            if center(x, W) < 0.25 {
                [0; 3]
            } else {
                [180, 150, 120]
            }
        }),
    )[0];
    let left_quarter: f64 = (0..H)
        .flat_map(|y| (0..W / 4).map(move |x| (x, y)))
        .map(|(x, y)| map.weight(x, y))
        .sum();
    assert!(left_quarter > 0.0);
    assert!(
        (lit[0] - dark[0] - 180.0 * left_quarter).abs() < EXACT,
        "{lit:?} {dark:?}"
    );
}

#[test]
fn black_is_light_with_its_full_geometric_weight() {
    // 17.8: left half black, a bright object on the right. The centered point keeps its
    // geometric centroid, and the black half keeps its share of the normalization.
    let screen = display(16.0 / 9.0);
    let settings = neutral(
        &screen,
        vec![point(&screen, 0.0, 1.0, 1.2)],
        SamplingModel::Physical,
    );
    let map = single(&settings, &screen);
    assert!((map.stats.centroid_u - 0.5).abs() < EXACT);
    let image = frame(|x, _| if x < W / 2 { [0; 3] } else { [200; 3] });
    let color = render(&settings, &screen, 1, &image)[0];
    // A symmetric kernel reads exactly half the white level.
    assert!((color[0] - 100.0).abs() < EXACT, "{color:?}");
    // The traditional model trims the black half's edge and weights bright pixels up.
    let traditional = render(
        &neutral(
            &screen,
            vec![point(&screen, 0.0, 1.0, 1.2)],
            SamplingModel::Ambilight,
        ),
        &screen,
        1,
        &image,
    )[0];
    assert!(traditional[0] > 110.0, "traditional {traditional:?}");
}

// ----- 17.2 traditional Ambilight cropping ---------------------------------------------------

#[test]
fn traditional_ambilight_crops_only_black_bars_at_the_edges() {
    assert!(
        Settings::default().black_bars,
        "black-bar detection is on by default"
    );
    let pillarbox = frame(|x, _| {
        if (16..112).contains(&x) {
            [200, 120, 40]
        } else {
            [0; 3]
        }
    });
    let letterbox = frame(|_, y| {
        if (12..60).contains(&y) {
            [200, 120, 40]
        } else {
            [0; 3]
        }
    });
    let interior = frame(|x, _| {
        if (48..80).contains(&x) {
            [0; 3]
        } else {
            [200, 120, 40]
        }
    });
    let mut sampler = Sampler::new();
    sampler.sample_cropped(&pillarbox, W, H, Crop::Stable, None);
    let layout = sampler.layout();
    assert_eq!((layout.left, layout.right), (8, 56), "pillarbox bars are removed");
    let mut sampler = Sampler::new();
    sampler.sample_cropped(&letterbox, W, H, Crop::Stable, None);
    let layout = sampler.layout();
    assert_eq!((layout.top, layout.bottom), (6, 30), "letterbox bars are removed");
    let mut sampler = Sampler::new();
    sampler.sample_cropped(&interior, W, H, Crop::Stable, None);
    assert!(
        !sampler.layout().trimmed(),
        "an internal black region is not a border"
    );
    let mut sampler = Sampler::new();
    sampler.sample_cropped(&pillarbox, W, H, Crop::Off, None);
    assert!(!sampler.layout().trimmed(), "detection can be disabled");
    // A fully black frame stays black and keeps the established rectangle.
    let mut sampler = Sampler::new();
    sampler.sample_cropped(&pillarbox, W, H, Crop::Stable, None);
    let established = sampler.layout();
    let black = sampler.sample_cropped(&frame(|_, _| [0; 3]), W, H, Crop::Stable, None);
    assert_eq!(sampler.layout(), established);
    assert!(black.palette().iter().all(|color| *color == BLACK));
    // The physical surface of the same frames is untouched by any crop.
    let surface = SurfaceSampler::new().sample(&pillarbox, W, H, false);
    assert_eq!(surface.cells.len(), 64 * 36);
    assert_eq!(
        surface.cells[0], [0.0; 3],
        "black bars stay black light on the surface"
    );
}

#[test]
fn steady_crop_waits_for_persistent_bars_and_releases_at_once() {
    let content = |level: u8, bars: bool| {
        frame(move |x, _| {
            if bars && !(16..112).contains(&x) {
                [0; 3]
            } else {
                [level, 100, 60]
            }
        })
    };
    let mut sampler = Sampler::new();
    sampler.sample_cropped(&content(150, false), W, H, Crop::Stable, None);
    assert!(!sampler.layout().trimmed());
    // A brief dark edge (a dark scene) does not crop.
    for step in 0..screenglow_core::sampling::CROP_CONFIRMATIONS - 1 {
        sampler.sample_cropped(
            &content(140 + byte(step as usize), true),
            W,
            H,
            Crop::Stable,
            None,
        );
        assert!(!sampler.layout().trimmed(), "step {step}");
    }
    sampler.sample_cropped(&content(200, true), W, H, Crop::Stable, None);
    assert!(sampler.layout().trimmed(), "persistent bars are removed");
    // Content in the bars returns at once.
    sampler.sample_cropped(&content(120, false), W, H, Crop::Stable, None);
    assert!(!sampler.layout().trimmed());
}

// ----- 17.3 / 17.4 symmetry ----------------------------------------------------------------

#[test]
fn centered_points_sample_the_center_exactly() {
    for (width, height) in [(128, 72), (127, 71), (126, 73), (64, 36)] {
        let geometry = SurfaceGeometry::of_frame(width, height);
        for aspect in [16.0 / 9.0, 3440.0 / 1440.0] {
            let screen = display(aspect);
            for depth in [0.25, 1.0, 3.0] {
                for z in [0.6, 1.2, 1.9] {
                    let settings = neutral(
                        &screen,
                        vec![point(&screen, 0.0, depth, z)],
                        SamplingModel::Physical,
                    );
                    let map = kernel(&settings, &screen, &geometry);
                    let stats = map.stats;
                    let context = format!("{width}x{height} aspect {aspect} depth {depth} z {z}");
                    assert!(
                        (stats.centroid_u - 0.5).abs() < EXACT,
                        "{context}: u {}",
                        stats.centroid_u
                    );
                    assert!(
                        (stats.left - stats.right).abs() < EXACT,
                        "{context}: {} vs {}",
                        stats.left,
                        stats.right
                    );
                    assert!(
                        (stats.total - 1.0).abs() < EXACT,
                        "{context}: total {}",
                        stats.total
                    );
                }
            }
        }
    }
}

#[test]
fn mirrored_points_have_mirrored_weights_pixel_by_pixel() {
    for (width, height) in [(128, 72), (127, 71)] {
        let geometry = SurfaceGeometry::of_frame(width, height);
        let screen = display(16.0 / 9.0);
        for depth in [0.25, 1.0, 3.0] {
            for s in [0.05, 0.3, 0.7, 1.0, 1.6] {
                let map = |s: f64| {
                    let settings = neutral(
                        &screen,
                        vec![point(&screen, s, depth, 1.0)],
                        SamplingModel::Physical,
                    );
                    kernel(&settings, &screen, &geometry)
                };
                let (left, right) = (map(-s), map(s));
                for y in 0..height {
                    for x in 0..width {
                        let a = left.weight(x, y);
                        let b = right.weight(width - 1 - x, y);
                        assert!(
                            (a - b).abs() < 1e-12,
                            "{width}x{height} s {s} d {depth} at {x},{y}: {a} vs {b}"
                        );
                    }
                }
                assert!((left.stats.centroid_u + right.stats.centroid_u - 1.0).abs() < EXACT);
                assert!((left.stats.centroid_v - right.stats.centroid_v).abs() < EXACT);
                assert!((left.stats.variance_u - right.stats.variance_u).abs() < EXACT);
                assert!((left.stats.total - right.stats.total).abs() < EXACT);
            }
        }
    }
}

#[test]
fn production_weights_match_the_model_definition() {
    // The independent reference: weights from pixel coordinates and the documented formulas.
    for (width, height) in [(128, 72), (127, 71)] {
        let geometry = SurfaceGeometry::of_frame(width, height);
        // The grid of an odd frame averages fractional pixels: the reference box is exact only
        // at whole cells, so odd frames are compared through their moments.
        let exact = width % 2 == 0 && height % 2 == 0;
        let screen = display(16.0 / 9.0);
        for (s, depth, z) in [
            (0.0, 1.0, 1.2),
            (-0.45, 0.5, 1.5),
            (0.9, 2.0, 0.7),
            (1.8, 1.0, 1.2),
            (-0.2, 3.0, 2.5),
        ] {
            let settings = neutral(
                &screen,
                vec![point(&screen, s, depth, z)],
                SamplingModel::Physical,
            );
            let map = kernel(&settings, &screen, &geometry);
            let row = 0.5 - (z - screen.z) / screen.height();
            let beyond = (row - row.clamp(0.0, 1.0)).abs() * screen.height() / (screen.width / 2.0);
            let expected = reference_weights(
                settings.spread,
                s,
                depth,
                beyond,
                row.clamp(0.0, 1.0),
                width,
                height,
            );
            let reference = SamplingMap::from_weights(width, height, expected.clone());
            let context = format!("{width}x{height} s {s} d {depth} z {z}");
            if exact {
                // Cells average 2 × 2 pixels: compare at cell resolution.
                let cell = |weights: &[f64], x: usize, y: usize| {
                    weights[2 * y * width + 2 * x]
                        + weights[2 * y * width + 2 * x + 1]
                        + weights[(2 * y + 1) * width + 2 * x]
                        + weights[(2 * y + 1) * width + 2 * x + 1]
                };
                for y in 0..height / 2 {
                    for x in 0..width / 2 {
                        let (a, b) = (cell(&map.weights, x, y), cell(&expected, x, y));
                        assert!((a - b).abs() < 1e-12, "{context} cell {x},{y}: {a} vs {b}");
                    }
                }
            }
            assert!(
                (map.stats.centroid_u - reference.stats.centroid_u).abs() < 2e-3,
                "{context}: u"
            );
            assert!(
                (map.stats.centroid_v - reference.stats.centroid_v).abs() < 2e-3,
                "{context}: v"
            );
            assert!((map.stats.total - 1.0).abs() < EXACT, "{context}: total");
        }
    }
}

// ----- 17.5 / 17.7 continuity and impulse response -----------------------------------------

#[test]
fn fine_movement_moves_the_window_continuously_without_region_steps() {
    let screen = display(16.0 / 9.0);
    let spread = Settings::default().spread;
    let depth = 1.0;
    // Lateral offsets whose positions stay within the spread (|p| < 1): 65 steps.
    let reach = spread * (1.0 + 0.22 * depth);
    let offsets: Vec<f64> = (0..65)
        .map(|i| -0.98 * reach + 1.96 * reach * f64::from(i) / 64.0)
        .collect();
    let centroids: Vec<f64> = offsets
        .iter()
        .map(|s| {
            single(
                &neutral(
                    &screen,
                    vec![point(&screen, *s, depth, 1.2)],
                    SamplingModel::Physical,
                ),
                &screen,
            )
            .stats
            .centroid_u
        })
        .collect();
    let steps: Vec<f64> = centroids.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(
        steps.iter().all(|step| *step > 0.0),
        "strictly monotonic: {steps:?}"
    );
    // The window moves `Δp / 3` minus the blur's pull toward the center; steps vary only
    // smoothly with distance (no plateaus or jumps at the former thirds).
    let (low, high) = steps.iter().fold((f64::MAX, 0.0_f64), |(low, high), step| {
        (low.min(*step), high.max(*step))
    });
    assert!(high / low < 1.5, "smooth steps: {low} … {high}");
    let curvature = steps
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f64::max);
    assert!(curvature < 0.1 * low, "no step changes abruptly: {curvature}");
    // The traditional model reaches its region anchors through a two-region blend: its
    // centroid moves too, but a narrow stripe at a fixed spot gives every point in a third
    // the same hue (see the region test below).
}

#[test]
fn moving_stripes_reproduce_the_baked_weights_and_follow_the_point() {
    let screen = display(16.0 / 9.0);
    let background = [40_u8, 40, 40];
    let stripe = [40_u8, 40, 240];
    let contrast = 200.0;
    for (depth, spread) in [(0.5, 1.0), (1.0, 1.5), (2.5, 1.5)] {
        let mut previous = f64::NEG_INFINITY;
        for s in [-1.0, -0.25, 0.0, 0.25, 1.0] {
            let mut settings = neutral(
                &screen,
                vec![point(&screen, s, depth, 1.2)],
                SamplingModel::Physical,
            );
            settings.spread = spread;
            let map = single(&settings, &screen);
            let base = render(&settings, &screen, 1, &frame(|_, _| background))[0][2];
            let columns: Vec<f64> = (0..W)
                .map(|column| {
                    let image = frame(|x, _| if x == column { stripe } else { background });
                    (render(&settings, &screen, 1, &image)[0][2] - base) / contrast
                })
                .collect();
            for (column, (runtime, baked)) in columns.iter().zip(map.column_profile()).enumerate() {
                assert!(
                    (runtime - baked).abs() < EXACT,
                    "d {depth} spread {spread} s {s} column {column}"
                );
            }
            let rows: Vec<f64> = (0..H)
                .map(|line| {
                    let image = frame(|_, y| if y == line { stripe } else { background });
                    (render(&settings, &screen, 1, &image)[0][2] - base) / contrast
                })
                .collect();
            for (line, (runtime, baked)) in rows.iter().zip(map.row_profile()).enumerate() {
                assert!(
                    (runtime - baked).abs() < EXACT,
                    "d {depth} spread {spread} s {s} row {line}"
                );
            }
            let centroid = columns
                .iter()
                .enumerate()
                .map(|(x, w)| center(x, W) * w)
                .sum::<f64>()
                / columns.iter().sum::<f64>();
            assert!(
                centroid > previous,
                "the response follows the point: d {depth} s {s}"
            );
            previous = centroid;
        }
    }
}

// ----- 17.6 / 17.9 spatial resolution -------------------------------------------------------

#[test]
fn nearby_points_resolve_sources_inside_one_former_region() {
    // A red and a blue stripe, both inside the left third, on a dim field that the
    // traditional sampler does not trim (channels above its dark threshold of 18).
    let floor = 30.0;
    let image = frame(|x, _| match center(x, W) {
        u if (0.02..0.08).contains(&u) => [250, 30, 30],
        u if (0.26..0.31).contains(&u) => [30, 30, 250],
        _ => [30, 30, 30],
    });
    let screen = display(16.0 / 9.0);
    let spread = Settings::default().spread;
    let depth = 0.2;
    // Window centers at u = 0.17 and u = 0.30 (p = −0.99 and −0.6): both inside the left third.
    let offset = |p: f64| p * spread * (1.0 + 0.22 * depth);
    let share = |sampling: SamplingModel, p: f64| {
        let settings = neutral(&screen, vec![point(&screen, offset(p), depth, 1.2)], sampling);
        red_share(render(&settings, &screen, 1, &image)[0], floor)
    };
    let (near_edge, inner) = (
        share(SamplingModel::Physical, -0.99),
        share(SamplingModel::Physical, -0.6),
    );
    assert!(
        near_edge > 0.3 && inner < 0.05,
        "physical: {near_edge} vs {inner}"
    );
    // The traditional model pre-aggregates the third: every point sees the same red/blue mix.
    let (a, b) = (
        share(SamplingModel::Ambilight, -0.99),
        share(SamplingModel::Ambilight, -0.6),
    );
    assert!((a - b).abs() < 1e-9, "traditional: {a} vs {b}");
}

#[test]
fn points_at_different_heights_resolve_horizontal_lines() {
    // Two thin horizontal lines; points at their heights see their own line most.
    let screen = display(16.0 / 9.0);
    let image = frame(|_, y| match y {
        16..=19 => [250, 10, 10],
        52..=55 => [10, 10, 250],
        _ => [10, 10, 10],
    });
    let height = screen.height();
    let z_of = |v: f64| screen.z + (0.5 - v) * height;
    let share = |v: f64| {
        let settings = neutral(
            &screen,
            vec![point(&screen, 0.0, 0.3, z_of(v))],
            SamplingModel::Physical,
        );
        red_share(render(&settings, &screen, 1, &image)[0], 10.0)
    };
    assert!(share(0.25) > 0.9 && share(0.75) < 0.1);
}

// ----- 17.10 / 17.11 / 17.12 geometry, layouts and modes -----------------------------------

#[test]
fn display_position_and_rotation_only_change_relative_geometry() {
    let reference_screen = display(16.0 / 9.0);
    let reference = single(
        &neutral(
            &reference_screen,
            vec![point(&reference_screen, 0.4, 1.2, 1.0)],
            SamplingModel::Physical,
        ),
        &reference_screen,
    );
    for (x, y, rotation) in [
        (-3.5, -2.0, 0.0),
        (4.0, 1.0, 90.0),
        (-1.0, 6.0, 180.0),
        (2.0, -4.0, 270.0),
        (0.7, 0.3, 37.0),
    ] {
        let mut screen = display(16.0 / 9.0);
        screen.x = x;
        screen.y = y;
        screen.rotation = rotation;
        let (right, forward) = {
            let axes = screen.axes();
            (axes.right, axes.forward)
        };
        let half = screen.width / 2.0;
        let mut light = point(&screen, 0.0, 0.0, 1.0);
        light.x = x + right[0] * 0.4 * half + forward[0] * 1.2 * half;
        light.y = y + right[1] * 0.4 * half + forward[1] * 1.2 * half;
        let map = single(&neutral(&screen, vec![light], SamplingModel::Physical), &screen);
        for (a, b) in map.weights.iter().zip(&reference.weights) {
            assert!((a - b).abs() < 1e-9, "display at {x},{y} rotated {rotation}");
        }
    }
}

#[test]
fn every_point_of_a_fixture_uses_its_own_position() {
    let screen = display(16.0 / 9.0);
    let geometry = SurfaceGeometry::capture();
    // A vertical bar of 18 in front of the display center: rows follow height, u stays 0.5.
    let mut bar = point(&screen, 0.0, 1.0, 1.2);
    bar.shape = Shape::VerticalLightBar;
    bar.zone_count = 18;
    bar.pixel_height = 0.8;
    let settings = neutral(&screen, vec![bar.clone()], SamplingModel::Physical);
    let bar_maps = maps(&settings, &screen, 18, &geometry);
    let rows: Vec<f64> = bar_maps.iter().map(|map| map.stats.centroid_v).collect();
    assert!(
        rows.windows(2).all(|pair| pair[1] < pair[0]),
        "bottom to top: {rows:?}"
    );
    assert!(
        bar_maps
            .iter()
            .all(|map| (map.stats.centroid_u - 0.5).abs() < EXACT)
    );
    // Reversed addressing reverses the output order, not the sampled positions.
    let mut reversed = bar;
    reversed.zone_reverse = true;
    let reversed_maps = maps(
        &neutral(&screen, vec![reversed], SamplingModel::Physical),
        &screen,
        18,
        &geometry,
    );
    for (a, b) in bar_maps.iter().zip(reversed_maps.iter().rev()) {
        assert_eq!(a.weights, b.weights);
    }
    // A horizontal bar across the display: every point has its own window.
    let mut horizontal = point(&screen, 0.0, 0.6, 1.2);
    horizontal.shape = Shape::HorizontalLightBar;
    horizontal.zone_count = 18;
    horizontal.zone_span = 1.4;
    let columns: Vec<f64> = maps(
        &neutral(&screen, vec![horizontal], SamplingModel::Physical),
        &screen,
        18,
        &geometry,
    )
    .iter()
    .map(|map| map.stats.centroid_u)
    .collect();
    assert!(
        columns.windows(2).all(|pair| pair[1] > pair[0]),
        "left to right: {columns:?}"
    );
    let distinct = columns
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .fold(f64::MAX, f64::min);
    assert!(distinct > 0.005, "neighbors differ: {distinct}");
    // Angled and custom layouts get positions from their own geometry.
    let mut angled = point(&screen, -0.3, 0.8, 1.2);
    angled.shape = Shape::AngledLightBar;
    angled.zone_count = 8;
    angled.zone_span = 0.8;
    angled.zone_rotation = 30.0;
    let angled_maps = maps(
        &neutral(&screen, vec![angled], SamplingModel::Physical),
        &screen,
        8,
        &geometry,
    );
    let us: Vec<f64> = angled_maps.iter().map(|map| map.stats.centroid_u).collect();
    assert!(
        us.windows(2).all(|pair| (pair[1] - pair[0]).abs() > 1e-6),
        "{us:?}"
    );
}

#[test]
fn direct_and_virtual_follow_the_same_physical_sampling() {
    let screen = display(16.0 / 9.0);
    for s in [-0.8, 0.0, 0.5] {
        let direct = neutral(
            &screen,
            vec![point(&screen, s, 1.0, 1.2)],
            SamplingModel::Physical,
        );
        let mut virtual_mode = direct.clone();
        virtual_mode.lighting_mode = LightingMode::Virtual;
        let geometry = SurfaceGeometry::capture();
        let a = light_mapping(&screen, &direct, &direct.room.lights[0], 1, geometry.bands);
        let b = light_mapping(
            &screen,
            &virtual_mode,
            &virtual_mode.room.lights[0],
            1,
            geometry.bands,
        );
        assert_eq!(a[0].taps, b[0].taps, "s {s}");
        for (_, image) in content_frames() {
            let (x, y) = (
                render(&direct, &screen, 1, &image)[0],
                render(&virtual_mode, &screen, 1, &image)[0],
            );
            assert_eq!(x, y, "s {s}");
        }
    }
}

#[test]
fn color_controls_never_change_the_sampling_weights() {
    let screen = display(16.0 / 9.0);
    let base = neutral(
        &screen,
        vec![point(&screen, 0.35, 1.0, 1.2)],
        SamplingModel::Physical,
    );
    let reference = single(&base, &screen);
    for change in [
        |s: &mut Settings| s.color_vibrance = 1.0,
        |s: &mut Settings| s.shadow_depth = 1.0,
        |s: &mut Settings| s.brightness = 0.3,
        |s: &mut Settings| s.smoothing = 0.8,
        |s: &mut Settings| s.saturation = 2.0,
        |s: &mut Settings| s.black_bars = false,
    ] {
        let mut settings = base.clone();
        change(&mut settings);
        assert_eq!(single(&settings, &screen).weights, reference.weights);
    }
}

#[test]
fn vibrance_enhances_physical_kernels_without_touching_neutral_or_black_light() {
    let screen = display(16.0 / 9.0);
    let settings = neutral(
        &screen,
        vec![point(&screen, 0.0, 1.0, 1.2)],
        SamplingModel::Physical,
    );
    let counts: HashMap<LightId, usize> = [(LightId::new("point"), 1)].into();
    let render_with = |image: &[u8], vibrance: f64| {
        let surface = SurfaceSampler::new().sample(image, W, H, true);
        let options = BakeOptions {
            bands: 9,
            preview: false,
            screen_enabled: true,
            local_enabled: true,
        };
        let mut plan = SpatialPlan::new(Some(&screen), &settings, &counts, options);
        let lights = LightIndex::new(&settings.room);
        let (gains, pulses) = (HashMap::new(), HashMap::new());
        let input = RenderInput {
            palette: Some(PaletteInput::physical_enhanced(1, &surface, vibrance)),
            static_color: BLACK,
            settings: &settings,
            lights: &lights,
            emitter_gain: &gains,
            now: 0.0,
            pulses: &pulses,
            events_only: false,
            native: None,
        };
        let mut out = FrameSet::new();
        plan.render(&input, &mut out);
        out.iter().next().expect("rendered").colors[0]
    };
    for image in [frame(|_, _| [128; 3]), frame(|_, _| [0; 3])] {
        let (vivid, natural) = (render_with(&image, 1.0), render_with(&image, 0.0));
        for c in 0..3 {
            assert!(
                (vivid[c] - natural[c]).abs() < EXACT,
                "no accent voters, no change"
            );
        }
    }
    // A saturated object inside the window moves the kernel color toward it.
    let image = frame(|x, y| {
        if (56..72).contains(&x) && (30..42).contains(&y) {
            [240, 30, 30]
        } else {
            [120; 3]
        }
    });
    let (natural, vivid) = (render_with(&image, 0.0), render_with(&image, 1.0));
    assert!(
        vivid[0] - vivid[1] > natural[0] - natural[1],
        "{natural:?} → {vivid:?}"
    );
}
