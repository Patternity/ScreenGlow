//! Spatial sampling accuracy of the Traditional Ambilight sampler (the legacy measurements
//! of the sampling audit, kept as its regression suite).
//!
//! These tests pin the reference prototype's region sampler: stride-2 samples, 22/21/21
//! thirds, brightness weighting and dark-border trimming. Physical surface sampling is
//! covered by `physical_sampling.rs`.
//!
//!
//! Every measurement drives production code: synthetic frames at the production capture size
//! (128×72) go through the real [`Sampler`], the real bake ([`light_mapping`] and
//! [`SpatialPlan`]) and the real render. [`SamplingMap`] only expands the baked palette taps
//! over the sampler's own pixel grouping; the impulse test checks that expansion against the
//! runtime render.
//!
//! Conventions (reference geometry): the display is centered at the plan origin, faces +Y,
//! is 1.6 units wide and 16:9. A light's lateral position `s` is in half display widths
//! (−1 left edge, 0 center, +1 right edge), its depth in half display widths in front.
//! Normalized image coordinates are `u` (0 left edge … 1 right edge) and `v` (0 top … 1
//! bottom); `u = (x + 0.5) / 128` for capture column `x`.
//!
//! Tolerances follow from the sampler, which reads capture columns 0, 2, …, 126:
//! - the sampled grid's own centroid is half a capture pixel left of the display center, and
//!   no section can be centered better than half a capture pixel: [`HALF_PIXEL`] = 1/256;
//! - a mirrored pair maps sampled columns onto unsampled ones, so mirrored centroids agree to
//!   one capture pixel: [`PIXEL`] = 1/128;
//! - the center third holds 21 sampled columns, which cannot split evenly at the center:
//!   colors meeting there are balanced to one column of 21.

use std::collections::HashMap;

use screenglow_core::color::{BLACK, Rgb};
use screenglow_core::engine::backend::{CAPTURE_HEIGHT, CAPTURE_WIDTH};
use screenglow_core::frames::FrameSet;
use screenglow_core::model::{
    DeviceId, Light, LightId, LightIndex, LightingMode, ProjectionModel, Screen, Settings, Shape, Transport,
};
use screenglow_core::projection::Tap;
use screenglow_core::sampling::{SampleLayout, Sampler};
use screenglow_core::sampling_map::SamplingMap;
use screenglow_core::spatial::{BakeOptions, PaletteInput, RenderInput, SpatialPlan, light_mapping};

const W: usize = CAPTURE_WIDTH;
const H: usize = CAPTURE_HEIGHT;
/// Half a capture pixel in `u`: the best possible centering of a stride-2 grid.
const HALF_PIXEL: f64 = 0.5 / CAPTURE_WIDTH as f64;
/// One capture pixel in `u`.
const PIXEL: f64 = 1.0 / CAPTURE_WIDTH as f64;
/// One capture row in `v`.
const ROW: f64 = 1.0 / CAPTURE_HEIGHT as f64;

/// Two colors with the same maximum and minimum channel: equal sampler weights, so the
/// palette means are exact linear mixes of them.
const RED: [u8; 3] = [200, 40, 40];
const BLUE: [u8; 3] = [40, 40, 200];
const GREEN: [u8; 3] = [40, 200, 40];

/// Lateral positions from far left to far right, in half display widths.
const POSITIONS: [f64; 7] = [-1.4, -0.7, -0.15, 0.0, 0.15, 0.7, 1.4];

fn display(aspect: f64) -> Screen {
    let mut screen = Screen::new("REF", 0.0, 0.0, 1.6);
    screen.aspect = aspect;
    screen.z = 1.2;
    screen
}

/// Settings with every color stage that is not spatial sampling turned off.
fn neutral(screen: &Screen, lights: Vec<Light>, mode: LightingMode, projection: ProjectionModel) -> Settings {
    let mut settings = Settings {
        projection,
        sampling: screenglow_core::model::SamplingModel::Ambilight,
        lighting_mode: mode,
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

fn light(id: &str, shape: Shape, x: f64, y: f64, z: f64) -> Light {
    let mut light = Light::new(id, id, x, y);
    light.device = Some(DeviceId::new(Transport::Simulated, id));
    light.shape = shape;
    light.zone_count = 1;
    light.z = z;
    light
}

/// A single point at lateral `s` and `depth` (half display widths) and height `z`.
fn point(screen: &Screen, s: f64, depth: f64, z: f64) -> Light {
    let half = screen.width / 2.0;
    light(
        "point",
        Shape::SinglePoint,
        screen.x + s * half,
        screen.y + depth * half,
        z,
    )
}

/// A synthetic level that must fit a channel.
fn byte(level: usize) -> u8 {
    u8::try_from(level).expect("synthetic level fits a byte")
}

fn frame(color: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
    let mut frame = vec![0_u8; W * H * 3];
    for y in 0..H {
        for x in 0..W {
            frame[(y * W + x) * 3..(y * W + x) * 3 + 3].copy_from_slice(&color(x, y));
        }
    }
    frame
}

fn analyze(frame: &[u8]) -> (screenglow_core::sampling::LightingData, SampleLayout) {
    let mut sampler = Sampler::new();
    let data = sampler.sample(frame, W, H);
    (data, sampler.layout())
}

/// Production taps of every point of `settings.room.lights[0]` for a palette of `bands`.
fn taps(settings: &Settings, screen: &Screen, count: usize, bands: usize) -> Vec<Vec<Tap>> {
    light_mapping(screen, settings, &settings.room.lights[0], count, bands)
        .into_iter()
        .map(|mapping| mapping.taps)
        .collect()
}

/// Sampling maps of every point of the first light for `frame`.
fn maps(settings: &Settings, screen: &Screen, count: usize, frame: &[u8]) -> Vec<SamplingMap> {
    let (_, layout) = analyze(frame);
    taps(settings, screen, count, layout.bands)
        .iter()
        .map(|taps| SamplingMap::from_taps(taps, &layout, Some(frame)))
        .collect()
}

/// The composed device colors of the first light, rendered by the production plan.
fn render(settings: &Settings, screen: &Screen, count: usize, frame: &[u8]) -> Vec<Rgb> {
    let (data, layout) = analyze(frame);
    let counts: HashMap<LightId, usize> = settings
        .room
        .lights
        .iter()
        .filter(|light| light.is_physical())
        .map(|light| (light.id.clone(), count))
        .collect();
    let options = BakeOptions {
        bands: layout.bands,
        preview: false,
        screen_enabled: true,
        local_enabled: true,
    };
    let mut plan = SpatialPlan::new(Some(screen), settings, &counts, options);
    let lights = LightIndex::new(&settings.room);
    let gains = HashMap::new();
    let pulses = HashMap::new();
    let input = RenderInput {
        palette: Some(PaletteInput::natural(1, &data)),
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
        .expect("rendered device")
}

/// A frame that the sampler never trims (no dark borders), with equal sampler weights.
fn neutral_frame() -> Vec<u8> {
    frame(|_, _| [200, 100, 100])
}

fn single_map(settings: &Settings, screen: &Screen) -> SamplingMap {
    maps(settings, screen, 1, &neutral_frame()).remove(0)
}

fn direct(screen: &Screen, light: Light) -> Settings {
    neutral(
        screen,
        vec![light],
        LightingMode::Direct,
        ProjectionModel::Physical,
    )
}

#[test]
fn the_sampled_grid_and_its_thirds_are_measured_exactly() {
    let (_, layout) = analyze(&neutral_frame());
    assert_eq!(
        layout,
        SampleLayout {
            width: 128,
            height: 72,
            top: 0,
            bottom: 36,
            left: 0,
            right: 64,
            bands: 9
        }
    );
    assert_eq!(layout, SampleLayout::untrimmed(W, H));
    assert!(!layout.trimmed());
    // Columns per third: the reference split x·3/64 gives 22, 21 and 21 sampled columns.
    let mut sections = [0; 3];
    for x in (0..W).step_by(2) {
        sections[layout.cell(x, 0).expect("sampled").1] += 1;
    }
    assert_eq!(sections, [22, 21, 21]);
    assert!(layout.cell(1, 0).is_none(), "odd capture columns are never read");
}

#[test]
fn a_centered_point_samples_the_center_at_every_height() {
    let screen = display(16.0 / 9.0);
    for z in [0.75, 1.0, 1.2, 1.4, 1.65] {
        for depth in [0.25, 1.0, 2.5] {
            let map = single_map(&direct(&screen, point(&screen, 0.0, depth, z)), &screen);
            let stats = map.stats;
            assert!(
                (stats.centroid_u - 0.5).abs() <= HALF_PIXEL + 1e-12,
                "z {z} depth {depth}: u {}",
                stats.centroid_u
            );
            // Left and right halves: equal up to the one sampled column the center third
            // cannot split evenly (its centroid sits half a capture pixel right).
            let imbalance = (stats.right - stats.left) / stats.total;
            assert!(
                (0.0..=1.0 / 21.0 + 1e-12).contains(&imbalance),
                "z {z}: {imbalance}"
            );
            assert!(
                (stats.total - 1.0).abs() < 1e-12,
                "no brightness loss: {}",
                stats.total
            );
        }
    }
}

#[test]
fn horizontal_displacement_moves_the_centroid_monotonically_and_continuously() {
    let screen = display(16.0 / 9.0);
    let mut previous: Option<(f64, f64)> = None;
    for step in 0..=280 {
        let s = -1.4 + f64::from(step) * 0.01;
        let u = single_map(&direct(&screen, point(&screen, s, 1.0, 1.2)), &screen)
            .stats
            .centroid_u;
        if let Some((previous_s, previous_u)) = previous {
            assert!(u >= previous_u - 1e-12, "reversed at s {s}: {previous_u} → {u}");
            // The model blends thirds linearly in s / (spread × widening): no jumps.
            assert!(
                u - previous_u < 0.005,
                "jump between s {previous_s} and {s}: {previous_u} → {u}"
            );
        }
        previous = Some((s, u));
    }
    let ends: Vec<f64> = POSITIONS
        .iter()
        .map(|s| {
            single_map(&direct(&screen, point(&screen, *s, 1.0, 1.2)), &screen)
                .stats
                .centroid_u
        })
        .collect();
    assert!(ends.windows(2).all(|pair| pair[1] > pair[0]), "{ends:?}");
}

#[test]
fn mirrored_positions_produce_mirrored_distributions() {
    let screen = display(16.0 / 9.0);
    for depth in [0.25, 1.0, 3.0] {
        for z in [0.8, 1.2, 1.6] {
            for s in [0.15, 0.5, 1.0, 1.4] {
                let left = single_map(&direct(&screen, point(&screen, -s, depth, z)), &screen).stats;
                let right = single_map(&direct(&screen, point(&screen, s, depth, z)), &screen).stats;
                assert!(
                    (left.centroid_u + right.centroid_u - 1.0).abs() <= PIXEL + 1e-12,
                    "s ±{s} depth {depth} z {z}: {} + {}",
                    left.centroid_u,
                    right.centroid_u
                );
                assert!((left.centroid_v - right.centroid_v).abs() < 1e-12);
                assert!((left.total - right.total).abs() < 1e-12);
                assert!((left.variance_u.sqrt() - right.variance_u.sqrt()).abs() <= PIXEL);
                assert!((left.left - right.right).abs() <= 1.0 / 21.0 + 1e-12);
            }
        }
    }
}

/// Red share of a rendered color mixed from [`RED`] and [`BLUE`] (exact for these colors).
fn red_share(color: Rgb) -> f64 {
    (color[0] - 40.0) / ((color[0] - 40.0) + (color[2] - 40.0))
}

#[test]
fn a_red_blue_split_is_balanced_for_the_centered_point() {
    let screen = display(16.0 / 9.0);
    let split = frame(|x, _| if x < W / 2 { RED } else { BLUE });
    let swapped = frame(|x, _| if x < W / 2 { BLUE } else { RED });
    let mut shares = Vec::new();
    for s in POSITIONS {
        let settings = direct(&screen, point(&screen, s, 1.0, 1.2));
        let share = red_share(render(&settings, &screen, 1, &split)[0]);
        let swapped_share = red_share(render(&settings, &screen, 1, &swapped)[0]);
        assert!(
            (share + swapped_share - 1.0).abs() < 1e-9,
            "swapping colors swaps shares"
        );
        shares.push(share);
    }
    assert!(
        shares.windows(2).all(|pair| pair[1] < pair[0]),
        "red falls to the right: {shares:?}"
    );
    let center = shares[3];
    assert!(
        center < 0.5 && 0.5 - center <= 0.5 / 21.0 + 1e-9,
        "center red share {center}"
    );
    for (left, right) in shares.iter().zip(shares.iter().rev()).take(3) {
        assert!(
            (left + right - 1.0).abs() <= 1.0 / 21.0 + 1e-9,
            "{left} + {right}"
        );
    }
}

#[test]
fn a_gradient_reads_monotonically_and_mirrors() {
    let screen = display(16.0 / 9.0);
    // 40 … 167, exactly one level per capture pixel; no column is dark enough to be trimmed.
    let level = |x: usize| byte(40 + x);
    let forward = frame(|x, _| [level(x); 3]);
    let reversed = frame(|x, _| [level(W - 1 - x); 3]);
    let values: Vec<f64> = POSITIONS
        .iter()
        .map(|s| {
            render(
                &direct(&screen, point(&screen, *s, 1.0, 1.2)),
                &screen,
                1,
                &forward,
            )[0][0]
        })
        .collect();
    assert!(values.windows(2).all(|pair| pair[1] > pair[0]), "{values:?}");
    // The sampler weights brighter pixels more (by design), which pulls a luminance ramp
    // toward its bright end; mirroring the ramp mirrors that pull (checked below).
    for (index, s) in POSITIONS.iter().enumerate() {
        let mirrored = render(
            &direct(&screen, point(&screen, -s, 1.0, 1.2)),
            &screen,
            1,
            &reversed,
        )[0][0];
        // Mirroring maps sampled columns onto unsampled ones: one capture pixel, one level.
        assert!(
            (values[index] - mirrored).abs() <= 1.0 + 1e-9,
            "s {s}: {} vs {mirrored}",
            values[index]
        );
    }
}

#[test]
fn an_equal_weight_ramp_is_read_at_the_display_center() {
    // Green rises one level per capture pixel while the maximum and minimum channels stay
    // fixed, so every sampled pixel has the same weight and colors mix linearly.
    let screen = display(16.0 / 9.0);
    let ramp = frame(|x, _| [200, byte(40 + x), 40]);
    let green = render(&direct(&screen, point(&screen, 0.0, 1.0, 1.2)), &screen, 1, &ramp)[0][1];
    // The display center (u = 0.5) is capture position 63.5, level 103.5.
    let center = 40.0 + 63.5;
    assert!(
        green >= center && green - center <= 0.5 + 1e-9,
        "green {green} vs {center}"
    );
}

#[test]
fn black_borders_on_one_side_shift_the_sampled_region() {
    // A gradient that starts at black: its dark left columns are trimmed as a border, so the
    // thirds (and a centered point) move right. This is the reference letterbox trimming.
    let screen = display(16.0 / 9.0);
    let ramp = frame(|x, _| [byte(x * 255 / (W - 1)); 3]);
    let (_, layout) = analyze(&ramp);
    assert!(layout.left > 0 && layout.right == 64, "{layout:?}");
    let map = maps(&direct(&screen, point(&screen, 0.0, 1.0, 1.2)), &screen, 1, &ramp).remove(0);
    assert!(
        map.stats.centroid_u > 0.5 + 2.0 * PIXEL,
        "{}",
        map.stats.centroid_u
    );
}

#[test]
fn three_zones_contribute_symmetrically_to_the_centered_point() {
    let screen = display(16.0 / 9.0);
    let zones = frame(|x, _| match x * 3 / W {
        0 => RED,
        1 => GREEN,
        _ => BLUE,
    });
    let settings = direct(&screen, point(&screen, 0.0, 1.0, 1.2));
    let map = maps(&settings, &screen, 1, &zones).remove(0);
    let mut share = [0.0; 3];
    for x in 0..W {
        let column: f64 = (0..H).map(|y| map.weight(x, y)).sum();
        share[x * 3 / W] += column;
    }
    assert!((share[0] - share[2]).abs() <= 1.0 / 64.0, "{share:?}");
    assert!(share[1] > share[0] && share[1] > 0.6, "{share:?}");
    let color = render(&settings, &screen, 1, &zones)[0];
    let applied = map.apply(&zones);
    for channel in 0..3 {
        assert!(
            (color[channel] - applied[channel]).abs() < 1e-9,
            "{color:?} vs {applied:?}"
        );
    }
}

#[test]
fn a_moving_stripe_reproduces_the_baked_weights_at_runtime() {
    let screen = display(16.0 / 9.0);
    for s in [-0.8, 0.0, 0.8] {
        let settings = direct(&screen, point(&screen, s, 1.0, 1.2));
        let background = frame(|_, _| RED);
        let map = maps(&settings, &screen, 1, &background).remove(0);
        let baked = map.column_profile();
        let base = render(&settings, &screen, 1, &background)[0][2];
        let mut response = Vec::with_capacity(W);
        for stripe in 0..W {
            let image = frame(|x, _| if x == stripe { BLUE } else { RED });
            let blue = render(&settings, &screen, 1, &image)[0][2];
            response.push((blue - base) / f64::from(BLUE[2] - RED[2]));
        }
        for (column, (measured, expected)) in response.iter().zip(&baked).enumerate() {
            assert!(
                (measured - expected).abs() < 1e-9,
                "s {s} column {column}: {measured} vs {expected}"
            );
        }
        let total: f64 = response.iter().sum();
        let centroid = response
            .iter()
            .enumerate()
            .map(|(x, weight)| (x as f64 + 0.5) / W as f64 * weight)
            .sum::<f64>()
            / total;
        assert!((centroid - map.stats.centroid_u).abs() < 1e-9);
    }
}

#[test]
fn uniform_frames_give_every_position_the_same_color() {
    let screen = display(16.0 / 9.0);
    for color in [
        [0, 0, 0],
        [255, 255, 255],
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [128, 128, 128],
    ] {
        let uniform = frame(|_, _| color);
        for s in POSITIONS {
            for depth in [0.25, 2.0] {
                let rendered = render(
                    &direct(&screen, point(&screen, s, depth, 1.2)),
                    &screen,
                    1,
                    &uniform,
                )[0];
                for channel in 0..3 {
                    assert!(
                        (rendered[channel] - f64::from(color[channel])).abs() < 1e-6,
                        "{color:?} at s {s}: {rendered:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn vertical_sampling_follows_height_and_mirrors_about_the_display_center() {
    let screen = display(16.0 / 9.0);
    let half_height = screen.height() / 2.0;
    let mut previous = f64::NEG_INFINITY;
    for step in 0..=20 {
        let z = screen.z + half_height - f64::from(step) * screen.height() / 20.0;
        let v = single_map(&direct(&screen, point(&screen, 0.0, 1.0, z)), &screen)
            .stats
            .centroid_v;
        assert!(v >= previous - 1e-12, "row order reversed at z {z}");
        previous = v;
    }
    for offset in [0.1, 0.25, 0.4] {
        let up = single_map(
            &direct(&screen, point(&screen, 0.3, 1.0, screen.z + offset)),
            &screen,
        )
        .stats;
        let down = single_map(
            &direct(&screen, point(&screen, 0.3, 1.0, screen.z - offset)),
            &screen,
        )
        .stats;
        assert!(
            (up.centroid_v + down.centroid_v - 1.0).abs() <= ROW + 1e-12,
            "{} + {}",
            up.centroid_v,
            down.centroid_v
        );
        assert!(
            (up.centroid_u - down.centroid_u).abs() < 1e-12,
            "height never moves sampling sideways"
        );
    }
}

#[test]
fn horizontal_accuracy_does_not_depend_on_the_display_aspect() {
    let reference = {
        let screen = display(16.0 / 9.0);
        single_map(&direct(&screen, point(&screen, 0.5, 1.0, 1.2)), &screen)
            .stats
            .centroid_u
    };
    for (width, height) in [
        (1920.0, 1080.0),
        (2560.0, 1440.0),
        (3440.0, 1440.0),
        (3840.0, 2160.0),
        (5504.0, 2304.0),
        (1080.0, 1920.0),
        (1919.0, 1079.0),
    ] {
        let screen = display(width / height);
        for s in [0.0, 0.5] {
            let stats = single_map(&direct(&screen, point(&screen, s, 1.0, screen.z)), &screen).stats;
            if s == 0.0 {
                assert!(
                    (stats.centroid_u - 0.5).abs() <= HALF_PIXEL + 1e-12,
                    "{width}×{height}"
                );
            } else {
                assert!(
                    (stats.centroid_u - reference).abs() < 1e-12,
                    "{width}×{height}: {}",
                    stats.centroid_u
                );
            }
        }
    }
}

#[test]
fn every_pixel_layout_uses_its_own_geometry() {
    let screen = display(16.0 / 9.0);
    let frame = neutral_frame();
    // An 18-point vertical bar centered on the display: every point reads the center.
    let mut bar = light("bar", Shape::VerticalLightBar, 0.0, 0.8, 1.2);
    bar.zone_count = 18;
    bar.pixel_height = screen.height();
    for map in maps(&direct(&screen, bar), &screen, 18, &frame) {
        assert!((map.stats.centroid_u - 0.5).abs() <= HALF_PIXEL + 1e-12);
    }
    // A horizontal bar across the display: centroids rise left to right, mirror about the
    // center, and reversed addressing only reverses the order.
    let mut horizontal = light("bar", Shape::HorizontalLightBar, 0.0, 0.8, 1.2);
    horizontal.zone_count = 18;
    horizontal.zone_span = screen.width;
    let forward: Vec<f64> = maps(&direct(&screen, horizontal.clone()), &screen, 18, &frame)
        .iter()
        .map(|map| map.stats.centroid_u)
        .collect();
    assert!(forward.windows(2).all(|pair| pair[1] > pair[0]), "{forward:?}");
    for (first, last) in forward.iter().zip(forward.iter().rev()) {
        assert!((first + last - 1.0).abs() <= PIXEL + 1e-12, "{first} + {last}");
    }
    horizontal.zone_reverse = true;
    let reversed: Vec<f64> = maps(&direct(&screen, horizontal), &screen, 18, &frame)
        .iter()
        .map(|map| map.stats.centroid_u)
        .collect();
    let mut expected = forward;
    expected.reverse();
    assert_eq!(reversed, expected);
    // An angled bar and its plan mirror image.
    let mut angled = light("bar", Shape::AngledLightBar, 0.0, 0.8, 1.2);
    angled.zone_count = 6;
    angled.zone_span = 1.0;
    angled.zone_rotation = 30.0;
    let right: Vec<f64> = maps(&direct(&screen, angled.clone()), &screen, 6, &frame)
        .iter()
        .map(|map| map.stats.centroid_u)
        .collect();
    angled.zone_rotation = -30.0;
    angled.zone_reverse = true;
    let mirrored: Vec<f64> = maps(&direct(&screen, angled), &screen, 6, &frame)
        .iter()
        .map(|map| map.stats.centroid_u)
        .collect();
    for (a, b) in right.iter().zip(mirrored.iter()) {
        // The mirrored layout's points are the same points mirrored, in reversed order.
        assert!((a + b - 1.0).abs() <= PIXEL + 1e-12, "{right:?} vs {mirrored:?}");
    }
    // Custom points mirrored about the display axis.
    let mut custom = light("custom", Shape::Custom, 0.0, 0.8, 1.2);
    custom.custom_points = vec![[-0.5, 0.0, 0.0], [0.5, 0.0, 0.0]];
    custom.zone_count = 2;
    let custom_maps = maps(&direct(&screen, custom), &screen, 2, &frame);
    assert!((custom_maps[0].stats.centroid_u + custom_maps[1].stats.centroid_u - 1.0).abs() <= PIXEL + 1e-12);
}

#[test]
fn direct_and_virtual_paths_share_the_physical_projection() {
    let screen = display(16.0 / 9.0);
    for s in POSITIONS {
        let light = point(&screen, s, 1.0, 1.2);
        let direct = neutral(
            &screen,
            vec![light.clone()],
            LightingMode::Direct,
            ProjectionModel::Physical,
        );
        let virtual_mode = neutral(
            &screen,
            vec![light],
            LightingMode::Virtual,
            ProjectionModel::Physical,
        );
        assert_eq!(
            taps(&direct, &screen, 1, 9),
            taps(&virtual_mode, &screen, 1, 9),
            "s {s}"
        );
        let frame = frame(|x, _| if x < W / 2 { RED } else { BLUE });
        assert_eq!(
            render(&direct, &screen, 1, &frame),
            render(&virtual_mode, &screen, 1, &frame)
        );
    }
}

#[test]
fn the_directional_field_is_symmetric_at_every_resolution() {
    let screen = display(16.0 / 9.0);
    for width in [16, 32, 64, 128] {
        let field = |s: f64| {
            let mut settings = neutral(
                &screen,
                vec![point(&screen, s, 1.0, 1.2)],
                LightingMode::Virtual,
                ProjectionModel::Directional,
            );
            settings.sphere_width = width;
            single_map(&settings, &screen).stats
        };
        let center = field(0.0);
        assert!(
            (center.centroid_u - 0.5).abs() <= HALF_PIXEL + 1e-12,
            "{width}: {}",
            center.centroid_u
        );
        for s in [0.15, 0.7, 1.4] {
            let (left, right) = (field(-s), field(s));
            assert!(
                (left.centroid_u + right.centroid_u - 1.0).abs() <= PIXEL + 1e-12,
                "{width} ±{s}: {} + {}",
                left.centroid_u,
                right.centroid_u
            );
            assert!(right.centroid_u > center.centroid_u && left.centroid_u < center.centroid_u);
        }
    }
}

#[test]
fn display_position_and_rotation_do_not_bias_sampling() {
    let reference = {
        let screen = display(16.0 / 9.0);
        single_map(&direct(&screen, point(&screen, 0.4, 1.0, 1.2)), &screen).stats
    };
    for rotation in [0.0_f64, 90.0, 180.0, 270.0, 37.0] {
        for (x, y) in [(0.0, 0.0), (-6.0, 2.0), (12.5, -3.0)] {
            let mut screen = display(16.0 / 9.0);
            screen.x = x;
            screen.y = y;
            screen.rotation = rotation;
            let axes = screen.axes();
            // The same display-local position: 0.4 half widths right, 1 half width in front.
            let half = screen.width / 2.0;
            let light = light(
                "point",
                Shape::SinglePoint,
                x + 0.4 * half * axes.right[0] + half * axes.forward[0],
                y + 0.4 * half * axes.right[1] + half * axes.forward[1],
                1.2,
            );
            let stats = single_map(&direct(&screen, light), &screen).stats;
            assert!(
                (stats.centroid_u - reference.centroid_u).abs() < 1e-9,
                "rotation {rotation} at ({x}, {y}): {}",
                stats.centroid_u
            );
        }
    }
}
