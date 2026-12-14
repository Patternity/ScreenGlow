//! Physical Display projection regression tests with deterministic synthetic images.
//!
//! The display is a vertical plane: image rows spread horizontally at their physical
//! height. Moving a fixture across the room plan (X/Y) never shifts which rows its points
//! read; changing height (Z) or tilt does, point by point. These tests drive the real
//! sampler, the real bake and the real render; they never call a simplified model.
//!
//! They cover the Physical projection over the Traditional Ambilight palette (left, center and
//! right region colors per band). Physical surface sampling has its own suite in
//! `physical_sampling.rs`.

use std::collections::HashMap;

use screenglow_core::calibration::{BAND_COLORS, Pattern};
use screenglow_core::color::{BLACK, Rgb, rgb_to_hsv};
use screenglow_core::engine::backend::{CAPTURE_HEIGHT, CAPTURE_WIDTH};
use screenglow_core::frames::FrameSet;
use screenglow_core::model::{
    DeviceId, Light, LightId, LightIndex, LightingMode, ProjectionModel, Screen, Settings, Shape, Transport,
    VerticalFit, ZoneAxis,
};
use screenglow_core::projection::{Tap, palette_cell};
use screenglow_core::sampling::{LightingData, sample_rgb};
use screenglow_core::spatial::{BakeOptions, PaletteInput, RenderInput, SpatialPlan, light_mapping};

const POINTS: usize = 18;

/// A 1.6-unit wide 16:9 display (0.9 tall) centered 1.2 above the floor, facing +Y.
fn display() -> Screen {
    let mut screen = Screen::new("DP-1", 3.0, 1.0, 1.6);
    screen.z = 1.2;
    screen
}

/// A vertical light bar as tall as the display, aligned with its center height.
fn bar(id: &str, x: f64, y: f64, z: f64) -> Light {
    let mut light = Light::new(id, id, x, y);
    light.device = Some(DeviceId::new(Transport::Simulated, id));
    light.shape = Shape::VerticalLightBar;
    light.zone_count = 18;
    light.pixel_height = display().height();
    light.z = z;
    light
}

fn settings_with(lights: Vec<Light>) -> Settings {
    let mut settings = Settings {
        sampling: screenglow_core::model::SamplingModel::Ambilight,
        projection: ProjectionModel::Physical,
        ..Settings::default()
    };
    settings.room.screens.push(display());
    settings.room.lights = lights;
    settings.active = "DP-1".into();
    settings
}

fn image(pattern: Pattern) -> LightingData {
    let mut frame = vec![0_u8; CAPTURE_WIDTH * CAPTURE_HEIGHT * 3];
    pattern.render(0.0, CAPTURE_WIDTH, CAPTURE_HEIGHT, &mut frame);
    sample_rgb(&frame, CAPTURE_WIDTH, CAPTURE_HEIGHT)
}

fn plan(settings: &Settings, screen: &Screen, bands: usize) -> SpatialPlan {
    let counts: HashMap<LightId, usize> = settings
        .room
        .lights
        .iter()
        .filter(|light| light.is_physical())
        .map(|light| (light.id.clone(), POINTS))
        .collect();
    let options = BakeOptions {
        bands,
        preview: false,
        screen_enabled: true,
        local_enabled: true,
    };
    SpatialPlan::new(Some(screen), settings, &counts, options)
}

/// Renders every device of `settings` against `pattern` shown on `screen`.
fn render_on(settings: &Settings, screen: &Screen, pattern: Pattern) -> HashMap<String, Vec<Rgb>> {
    let data = image(pattern);
    let mut plan = plan(settings, screen, data.bands.len());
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
    out.iter()
        .map(|frame| (frame.id.as_str().to_owned(), frame.colors.clone()))
        .collect()
}

fn render(settings: &Settings, pattern: Pattern) -> HashMap<String, Vec<Rgb>> {
    render_on(settings, &display(), pattern)
}

/// Normalized weights per image band row (index 1..=bands) of a lookup, whole frame excluded.
fn rows(taps: &[Tap], bands: usize) -> Vec<f64> {
    let mut profile = vec![0.0; bands + 1];
    for tap in taps {
        let (row, _) = palette_cell(tap.index);
        if row > 0 {
            profile[row] += tap.weight;
        }
    }
    let total: f64 = profile.iter().sum();
    profile.iter().map(|weight| weight / total).collect()
}

/// The weighted mean band row of a lookup (1 = top band).
fn mean_row(taps: &[Tap], bands: usize) -> f64 {
    rows(taps, bands)
        .iter()
        .enumerate()
        .map(|(row, weight)| row as f64 * weight)
        .sum()
}

/// Row profiles of every point of the first device, in hardware order.
fn profiles(settings: &Settings, screen: &Screen, bands: usize) -> Vec<Vec<f64>> {
    let plan = plan(settings, screen, bands);
    plan.devices()[0]
        .projection
        .iter()
        .map(|point| rows(&point.direct.as_ref().expect("direct lookup").taps, bands))
        .collect()
}

fn assert_profiles_equal(a: &[Vec<f64>], b: &[Vec<f64>], context: &str) {
    assert_eq!(a.len(), b.len(), "{context}: point count");
    for (point, (left, right)) in a.iter().zip(b).enumerate() {
        for (row, (x, y)) in left.iter().zip(right).enumerate() {
            assert!(
                (x - y).abs() < 1e-12,
                "{context}: point {point} row {row}: {x} vs {y}"
            );
        }
    }
}

/// Index of the band color with the nearest hue.
fn band_of(color: Rgb) -> usize {
    let hue = rgb_to_hsv(color[0], color[1], color[2]).hue;
    let distance = |candidate: [u8; 3]| {
        let other = rgb_to_hsv(
            f64::from(candidate[0]),
            f64::from(candidate[1]),
            f64::from(candidate[2]),
        )
        .hue;
        let delta = (hue - other).abs();
        delta.min(1.0 - delta)
    };
    (0..BAND_COLORS.len())
        .min_by(|&a, &b| distance(BAND_COLORS[a]).total_cmp(&distance(BAND_COLORS[b])))
        .expect("six colors")
}

/// Band colors of a frame from the physically highest point down.
fn top_down(colors: &[Rgb], reversed: bool) -> Vec<usize> {
    let mut bands: Vec<usize> = colors.iter().map(|color| band_of(*color)).collect();
    if !reversed {
        bands.reverse();
    }
    bands
}

#[test]
fn horizontal_bands_appear_top_to_bottom_on_an_aligned_bar() {
    let settings = settings_with(vec![bar("lamp", 4.2, 1.6, 1.2)]);
    let frames = render(&settings, Pattern::HorizontalBands);
    let order = top_down(&frames["lamp"], false);
    assert_eq!(order.first(), Some(&0), "top point reads red: {order:?}");
    assert_eq!(order.last(), Some(&5), "bottom point reads magenta: {order:?}");
    assert!(
        order.windows(2).all(|pair| pair[0] <= pair[1]),
        "monotonic: {order:?}"
    );
    let distinct: std::collections::BTreeSet<usize> = order.iter().copied().collect();
    assert_eq!(distinct.len(), 6, "all six bands appear: {order:?}");
}

#[test]
fn room_depth_never_shifts_the_vertical_mapping() {
    let bands = 9;
    let reference = profiles(
        &settings_with(vec![bar("lamp", 4.2, 1.3, 1.2)]),
        &display(),
        bands,
    );
    for y in [1.05, 1.8, 2.6, 3.9] {
        let moved = profiles(&settings_with(vec![bar("lamp", 4.2, y, 1.2)]), &display(), bands);
        assert_profiles_equal(&reference, &moved, &format!("depth y={y}"));
    }
    // The colors keep their order too, even though blur grows with distance.
    for y in [1.3, 2.4, 3.6] {
        let frames = render(
            &settings_with(vec![bar("lamp", 4.2, y, 1.2)]),
            Pattern::HorizontalBands,
        );
        let order = top_down(&frames["lamp"], false);
        assert_eq!((order[0], order[17]), (0, 5), "y={y}: {order:?}");
    }
}

#[test]
fn horizontal_position_never_shifts_the_vertical_mapping() {
    let bands = 9;
    let reference = profiles(
        &settings_with(vec![bar("lamp", 3.0, 1.6, 1.2)]),
        &display(),
        bands,
    );
    for x in [0.5, 2.2, 3.9, 5.5] {
        let moved = profiles(&settings_with(vec![bar("lamp", x, 1.6, 1.2)]), &display(), bands);
        assert_profiles_equal(&reference, &moved, &format!("x={x}"));
    }
}

#[test]
fn physical_height_shifts_the_vertical_mapping() {
    let bands = 9;
    let screen = display();
    let mapping = |z: f64| {
        let plan = plan(&settings_with(vec![bar("lamp", 4.2, 1.6, z)]), &screen, bands);
        let device = &plan.devices()[0];
        let middle = &device.projection[POINTS / 2];
        mean_row(&middle.direct.as_ref().expect("direct").taps, bands)
    };
    let aligned = mapping(1.2);
    let raised = mapping(1.2 + screen.height() / 4.0);
    let lowered = mapping(1.2 - screen.height() / 4.0);
    assert!(
        raised < aligned - 1.5,
        "raising reads higher rows: {raised} vs {aligned}"
    );
    assert!(
        lowered > aligned + 1.5,
        "lowering reads lower rows: {lowered} vs {aligned}"
    );
    // A bar entirely above the display reads only the top band.
    let above = settings_with(vec![bar("lamp", 4.2, 1.6, 1.2 + screen.height() * 1.2)]);
    let frames = render(&above, Pattern::HorizontalBands);
    assert!(frames["lamp"].iter().all(|color| band_of(*color) == 0));
}

#[test]
fn horizontal_movement_changes_the_horizontal_mapping() {
    let left = render(
        &settings_with(vec![bar("lamp", 1.4, 1.6, 1.2)]),
        Pattern::VerticalBands,
    );
    let right = render(
        &settings_with(vec![bar("lamp", 4.6, 1.6, 1.2)]),
        Pattern::VerticalBands,
    );
    let center = render(
        &settings_with(vec![bar("lamp", 3.0, 1.6, 1.2)]),
        Pattern::VerticalBands,
    );
    let middle = POINTS / 2;
    assert!(band_of(left["lamp"][middle]) <= 1, "left reads the left colors");
    assert!(
        band_of(right["lamp"][middle]) >= 4,
        "right reads the right colors"
    );
    let center_band = band_of(center["lamp"][middle]);
    assert!(
        (2..=3).contains(&center_band),
        "center reads the center: {center_band}"
    );
    let quadrants_left = render(
        &settings_with(vec![bar("lamp", 1.4, 1.6, 1.2)]),
        Pattern::Quadrants,
    );
    let quadrants_right = render(
        &settings_with(vec![bar("lamp", 4.6, 1.6, 1.2)]),
        Pattern::Quadrants,
    );
    let hue = |color: Rgb| rgb_to_hsv(color[0], color[1], color[2]).hue;
    // Top-left red, bottom-left blue, top-right green, bottom-right yellow.
    assert!(hue(quadrants_left["lamp"][17]) < 0.05 || hue(quadrants_left["lamp"][17]) > 0.95);
    assert!((hue(quadrants_left["lamp"][0]) - 2.0 / 3.0).abs() < 0.08);
    assert!((hue(quadrants_right["lamp"][17]) - 1.0 / 3.0).abs() < 0.08);
    assert!((hue(quadrants_right["lamp"][0]) - 1.0 / 6.0).abs() < 0.08);
}

#[test]
fn uniform_image_lights_every_point_alike() {
    let mut lights = vec![bar("lamp", 1.0, 3.5, 0.4), bar("far", 5.5, 0.2, 2.4)];
    lights[1].zone_reverse = true;
    let settings = settings_with(lights);
    let frames = render(&settings, Pattern::UniformPrimaries);
    let first = frames["lamp"][0];
    assert!(first[0] > 100.0 && first[1] < 1.0 && first[2] < 1.0, "{first:?}");
    for colors in frames.values() {
        for color in colors {
            for channel in 0..3 {
                assert!(
                    (color[channel] - first[channel]).abs() < 1e-9,
                    "{color:?} vs {first:?}"
                );
            }
        }
    }
}

#[test]
fn tilt_uses_each_point_height() {
    let bands = 9;
    let mut light = bar("lamp", 4.0, 1.6, 1.2);
    light.shape = Shape::AngledLightBar;
    light.zone_span = display().height();
    light.pitch = 60.0;
    let settings = settings_with(vec![light]);
    let plan = plan(&settings, &display(), bands);
    let device = &plan.devices()[0];
    let heights: Vec<f64> = device.zones.iter().map(|zone| zone.z).collect();
    let rows: Vec<f64> = device
        .projection
        .iter()
        .map(|point| mean_row(&point.direct.as_ref().expect("direct").taps, bands))
        .collect();
    assert!(
        heights.windows(2).all(|pair| pair[1] > pair[0]),
        "pitch raises the far end"
    );
    assert!(
        rows.windows(2).all(|pair| pair[1] <= pair[0] + 1e-12),
        "higher points read higher (smaller) rows: {rows:?}"
    );
    // The same heights at a vertical bar read the same rows: only Z matters vertically.
    for (zone, row) in device.zones.iter().zip(&rows) {
        let mut probe = bar("probe", 2.0, 2.5, zone.z);
        probe.shape = Shape::SinglePoint;
        probe.zone_count = 1;
        let probe_settings = settings_with(vec![probe]);
        let probe_plan = SpatialPlan::new(
            Some(&display()),
            &probe_settings,
            &HashMap::from([(LightId::new("probe"), 1)]),
            BakeOptions {
                bands,
                preview: false,
                screen_enabled: true,
                local_enabled: true,
            },
        );
        let probe_row = mean_row(
            &probe_plan.devices()[0].projection[0]
                .direct
                .as_ref()
                .expect("direct")
                .taps,
            bands,
        );
        assert!(
            (probe_row - row).abs() < 1e-12,
            "height {} → {probe_row} vs {row}",
            zone.z
        );
    }
}

#[test]
fn reversed_hardware_order_keeps_the_geometry() {
    let normal = bar("lamp", 4.2, 1.6, 1.2);
    let mut reversed = normal.clone();
    reversed.zone_reverse = true;
    let a = render(&settings_with(vec![normal]), Pattern::HorizontalBands);
    let b = render(&settings_with(vec![reversed]), Pattern::HorizontalBands);
    let mut flipped = b["lamp"].clone();
    flipped.reverse();
    assert_eq!(a["lamp"], flipped, "reversal only renumbers the same points");
    assert_eq!(
        top_down(&b["lamp"], true)[0],
        0,
        "the physical top still reads red"
    );
}

#[test]
fn fixtures_behind_the_display_are_lit_like_ambilight() {
    let bands = 9;
    let front = profiles(
        &settings_with(vec![bar("lamp", 4.1, 1.3, 1.2)]),
        &display(),
        bands,
    );
    let behind = profiles(
        &settings_with(vec![bar("lamp", 4.1, 0.7, 1.2)]),
        &display(),
        bands,
    );
    assert_profiles_equal(&front, &behind, "mirror positions behind the display");
    let frames = render(
        &settings_with(vec![bar("lamp", 3.0, 0.8, 1.2)]),
        Pattern::HorizontalBands,
    );
    let order = top_down(&frames["lamp"], false);
    assert_eq!((order[0], order[17]), (0, 5), "{order:?}");
    // A perimeter strip on the back of the display reads each edge.
    let mut strip = bar("strip", 3.0, 0.95, 1.2);
    strip.shape = Shape::RectanglePerimeter;
    strip.zone_span = 1.6;
    strip.pixel_height = display().height();
    let frames = render(&settings_with(vec![strip]), Pattern::Quadrants);
    let hue = |color: Rgb| rgb_to_hsv(color[0], color[1], color[2]).hue;
    let colors = &frames["strip"];
    assert!(
        colors
            .iter()
            .all(|color| color.iter().any(|channel| *channel > 50.0))
    );
    // Point 0 is the bottom-left corner (blue); the walk reaches the top-right (green).
    assert!((hue(colors[0]) - 2.0 / 3.0).abs() < 0.1, "{:?}", colors[0]);
}

#[test]
fn display_rotation_aspect_and_orientation_are_respected() {
    let bands = 9;
    // A portrait display rotated to face +X, its right vector pointing down the plan (+Y).
    let mut portrait = Screen::new("DP-2", 1.0, 2.0, 0.9);
    portrait.rotation = 90.0;
    portrait.aspect = 9.0 / 16.0;
    portrait.z = 1.4;
    let mut lamp = bar("lamp", 1.8, 2.0, 1.4);
    lamp.pixel_height = portrait.height();
    let mut settings = settings_with(vec![lamp]);
    settings.room.screens.push(portrait.clone());
    let order = top_down(
        &render_on(&settings, &portrait, Pattern::HorizontalBands)["lamp"],
        false,
    );
    assert_eq!((order[0], order[17]), (0, 5), "portrait: {order:?}");
    // Depth on a rotated display is along X; it must not shift rows either.
    let near = profiles(&settings, &portrait, bands);
    settings.room.lights[0].x = 3.5;
    let far = profiles(&settings, &portrait, bands);
    assert_profiles_equal(&near, &far, "rotated display depth");
    // Lateral on the rotated display is along +Y: larger Y reads the right colors.
    settings.room.lights[0].x = 1.8;
    settings.room.lights[0].y = 2.9;
    let right = render_on(&settings, &portrait, Pattern::VerticalBands);
    settings.room.lights[0].y = 1.1;
    let left = render_on(&settings, &portrait, Pattern::VerticalBands);
    assert!(band_of(right["lamp"][POINTS / 2]) >= 4);
    assert!(band_of(left["lamp"][POINTS / 2]) <= 1);
    // An ultrawide display with the same bar fitted to its span.
    let mut wide = display();
    wide.output = "DP-3".into();
    wide.aspect = 2.39;
    let mut fitted = bar("lamp", 4.2, 1.6, wide.z);
    fitted.vertical_fit = VerticalFit::Display;
    let mut wide_settings = settings_with(vec![fitted]);
    wide_settings.room.screens.push(wide.clone());
    let order = top_down(
        &render_on(&wide_settings, &wide, Pattern::HorizontalBands)["lamp"],
        false,
    );
    assert_eq!((order[0], order[17]), (0, 5), "ultrawide: {order:?}");
}

#[test]
fn multiple_displays_use_their_own_geometry() {
    let mut second = Screen::new("DP-2", 5.0, 3.0, 1.0);
    second.z = 0.6;
    second.rotation = 180.0;
    let mut settings = settings_with(vec![bar("lamp", 4.0, 2.0, 1.2)]);
    settings.room.screens.push(second.clone());
    let on_first = mean_row(
        &plan(&settings, &display(), 9).devices()[0].projection[9]
            .direct
            .as_ref()
            .expect("direct")
            .taps,
        9,
    );
    let on_second = mean_row(
        &plan(&settings, &second, 9).devices()[0].projection[9]
            .direct
            .as_ref()
            .expect("direct")
            .taps,
        9,
    );
    assert!(
        (on_first - 5.0).abs() < 0.6,
        "aligned with the first display: {on_first}"
    );
    assert!(
        on_second < 1.5,
        "well above the lower second display: {on_second}"
    );
}

#[test]
fn horizontal_single_point_and_custom_fixtures_follow_height() {
    let screen = display();
    let mut horizontal = bar("bar", 3.0, 1.4, screen.z + screen.height() / 2.0);
    horizontal.shape = Shape::HorizontalLightBar;
    horizontal.zone_span = 1.6;
    let mut single = bar("single", 3.0, 1.5, screen.z - screen.height() / 2.0);
    single.shape = Shape::SinglePoint;
    single.zone_count = 1;
    let mut custom = bar("custom", 4.5, 1.5, 0.0);
    custom.shape = Shape::Custom;
    custom.custom_points = vec![[0.0, 0.0, 0.85], [0.0, 0.0, 1.2], [0.0, 0.0, 1.55]];
    let mut settings = settings_with(vec![horizontal, single, custom]);
    for light in &mut settings.room.lights {
        if light.id.as_str() == "single" {
            light.zone_count = 1;
        }
    }
    let counts = HashMap::from([
        (LightId::new("bar"), POINTS),
        (LightId::new("single"), 1),
        (LightId::new("custom"), 3),
    ]);
    let data = image(Pattern::HorizontalBands);
    let mut plan = SpatialPlan::new(
        Some(&screen),
        &settings,
        &counts,
        BakeOptions {
            bands: data.bands.len(),
            preview: false,
            screen_enabled: true,
            local_enabled: true,
        },
    );
    let lights = LightIndex::new(&settings.room);
    let empty = HashMap::new();
    let pulses = HashMap::new();
    let mut out = FrameSet::new();
    plan.render(
        &RenderInput {
            palette: Some(PaletteInput::natural(1, &data)),
            static_color: BLACK,
            settings: &settings,
            lights: &lights,
            emitter_gain: &empty,
            now: 0.0,
            pulses: &pulses,
            events_only: false,
            native: None,
        },
        &mut out,
    );
    let frame = |id: &str| out.get(&LightId::new(id)).expect("frame").colors.clone();
    // A horizontal bar on top of the display reads the top band along its whole length.
    assert!(frame("bar").iter().all(|color| band_of(*color) == 0));
    // A single point at the bottom edge reads the bottom band.
    assert_eq!(band_of(frame("single")[0]), 5);
    // Custom points read the rows of their own heights: bottom, middle, top.
    let custom: Vec<usize> = frame("custom").iter().map(|color| band_of(*color)).collect();
    assert_eq!(custom[0], 5);
    assert!((2..=3).contains(&custom[1]), "{custom:?}");
    assert_eq!(custom[2], 0);
}

#[test]
fn display_fit_matches_the_display_span_without_changing_physical_size() {
    let bands = 9;
    let screen = display();
    let mut tall = bar("lamp", 4.2, 1.6, screen.z);
    tall.pixel_height = screen.height() * 2.0;
    let physical = profiles(&settings_with(vec![tall.clone()]), &screen, bands);
    // Physically twice as tall: the outer quarters clamp to the edge bands.
    let clamped = vec![physical[0].clone(); 4];
    assert_profiles_equal(&physical[..4], &clamped, "clamped bottom");
    let mut fitted = tall.clone();
    fitted.vertical_fit = VerticalFit::Display;
    let fitted_profiles = profiles(&settings_with(vec![fitted.clone()]), &screen, bands);
    let aligned = profiles(
        &settings_with(vec![bar("lamp", 4.2, 1.6, screen.z)]),
        &screen,
        bands,
    );
    assert_profiles_equal(
        &fitted_profiles,
        &aligned,
        "fit equals an aligned bar of display height",
    );
    // The fit keeps the center offset: raising the bar still shifts the mapping.
    fitted.z += screen.height() / 4.0;
    let raised = profiles(&settings_with(vec![fitted]), &screen, bands);
    assert_ne!(raised[9], fitted_profiles[9]);
    // A legacy vertical fixture behaves like a display-fitted bar.
    let mut legacy = tall;
    legacy.shape = Shape::Legacy;
    legacy.zone_axis = ZoneAxis::Vertical;
    legacy.vertical_fit = VerticalFit::Physical;
    let legacy_profiles = profiles(&settings_with(vec![legacy]), &screen, bands);
    assert_profiles_equal(&legacy_profiles, &aligned, "legacy fixture");
}

#[test]
fn local_virtual_emitters_still_blend_in() {
    let mut settings = settings_with(vec![bar("lamp", 4.2, 2.0, 1.2)]);
    settings.lighting_mode = LightingMode::Virtual;
    let mut emitter = Light::new("glow", "Glow", 4.2, 2.3);
    emitter.z = 1.2;
    emitter.source = screenglow_core::model::EmitterSource::Static;
    emitter.color = "#00FF00".into();
    emitter.radius = 1.0;
    emitter.intensity = 2.0;
    settings.room.lights.push(emitter);
    let with = render(&settings, Pattern::HorizontalBands);
    settings.lighting_mode = LightingMode::Direct;
    let without = render(&settings, Pattern::HorizontalBands);
    let green = |colors: &[Rgb]| colors.iter().map(|color| color[1]).sum::<f64>();
    assert!(green(&with["lamp"]) > green(&without["lamp"]) + 100.0);
}

#[test]
fn light_mapping_preview_equals_the_baked_lookups() {
    for model in [
        ProjectionModel::Physical,
        ProjectionModel::Cone,
        ProjectionModel::Directional,
    ] {
        let mut lamp = bar("lamp", 4.2, 1.9, 1.1);
        lamp.pitch = 20.0;
        lamp.shape = Shape::AngledLightBar;
        let mut settings = settings_with(vec![lamp.clone()]);
        settings.projection = model;
        settings.lighting_mode = LightingMode::Virtual;
        let plan = plan(&settings, &display(), 9);
        let mapping = light_mapping(&display(), &settings, &lamp, POINTS, 9);
        let device = &plan.devices()[0];
        assert_eq!(mapping.len(), device.zones.len());
        for (point, (mapped, projection)) in mapping.iter().zip(&device.projection).enumerate() {
            assert_eq!(mapped.zone, device.zones[point]);
            match (&projection.sphere, &projection.direct) {
                (Some(sphere), _) => {
                    // Compose the plan's directional lookup through its cells.
                    let mut expected: HashMap<usize, f64> = HashMap::new();
                    for cell_tap in &*sphere.taps {
                        for tap in &*plan.directional()[cell_tap.index].sample.taps {
                            *expected.entry(tap.index).or_default() += cell_tap.weight * tap.weight;
                        }
                    }
                    assert_eq!(mapped.taps.len(), expected.len(), "{model:?} point {point}");
                    for tap in &mapped.taps {
                        assert!((expected[&tap.index] - tap.weight).abs() < 1e-12);
                    }
                    assert_eq!(mapped.attenuation, sphere.attenuation);
                }
                (None, Some(direct)) => {
                    assert_eq!(mapped.taps.as_slice(), &*direct.taps, "{model:?} point {point}");
                    assert_eq!(mapped.attenuation, direct.attenuation);
                }
                (None, None) => panic!("screen lookups are baked"),
            }
        }
    }
}

/// The cause of the reported behavior: the reference models move a fixture's rows when it
/// moves in room depth. The directional sphere (the former Virtual mode) derives the row from
/// the elevation angle seen from the display center; the cone formula divides the height
/// offset by a depth-dependent widening. Both remain selectable, so this documents them.
#[test]
fn reference_models_shift_rows_with_depth() {
    let bands = 9;
    for model in [ProjectionModel::Directional, ProjectionModel::Cone] {
        let mapping = |y: f64| {
            let mut settings = settings_with(vec![bar("lamp", 3.4, y, 1.2)]);
            settings.projection = model;
            settings.lighting_mode = LightingMode::Virtual;
            let plan = plan(&settings, &display(), bands);
            light_mapping(&display(), &settings, &settings.room.lights[0], POINTS, bands)
                .iter()
                .map(|point| mean_row(&point.taps, bands))
                .collect::<Vec<f64>>()
                .into_iter()
                .zip(plan.devices()[0].zones.iter().map(|zone| zone.z))
                .collect::<Vec<(f64, f64)>>()
        };
        let near = mapping(1.3);
        let far = mapping(3.8);
        let spread = |points: &[(f64, f64)]| points[POINTS - 1].0 - points[0].0;
        assert!(
            spread(&near).abs() > spread(&far).abs() + 0.5,
            "{model:?}: the top-to-bottom row span shrinks with depth ({:?} vs {:?})",
            spread(&near),
            spread(&far)
        );
    }
}
