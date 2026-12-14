//! Ports of the reference unit tests in `tests/test_spatial.py`, `tests/test_zones.py` and
//! `tests/test_feedback.py`. Each test name matches its Python counterpart.

use std::collections::HashMap;

use screenglow_core::color::{BLACK, Rgb, adjust};
use screenglow_core::compositor::{ComposeInput, Compositor};
use screenglow_core::config;
use screenglow_core::events::Pulse;
use screenglow_core::frames::{FrameKind, FrameSet};
use screenglow_core::geometry::{Zone, default_zones};
use screenglow_core::masks::{MaskSpec, pixel_indices};
use screenglow_core::model::{
    DeviceId, EmitterSource, Light, LightId, LightIndex, LightingMode, Screen, Settings, Shape, Transport,
};
use screenglow_core::projection::bake_projection;
use screenglow_core::protocol::segment_payload;
use screenglow_core::routing::Target;
use screenglow_core::sampling::{LightingData, sample_rgb};
use screenglow_core::spatial::{BakeOptions, PaletteInput, PlanKey, RenderInput, SpatialCache, SpatialPlan};

fn physical(id: &str, name: &str, x: f64, y: f64, address: &str) -> Light {
    let mut light = Light::new(id, name, x, y);
    light.device = Some(DeviceId::new(Transport::Ble, address));
    light
}

fn spatial_fixture() -> (Screen, Settings, Light, LightingData) {
    let screen = Screen::new("A", 0.0, 0.0, 2.0);
    let settings = Settings {
        smoothing: 0.0,
        ..Settings::default()
    };
    let mut light = physical("physical", "Physical", 1.0, 1.0, "lamp");
    light.zone_count = 18;
    let ramp: Vec<u8> = (0..=255).collect();
    let frame: Vec<u8> = ramp.iter().copied().cycle().take(256 * 108).collect();
    (screen, settings, light, sample_rgb(&frame, 128, 72))
}

fn options(preview: bool, screen_enabled: bool, local_enabled: bool) -> BakeOptions {
    BakeOptions {
        bands: 9,
        preview,
        screen_enabled,
        local_enabled,
    }
}

struct Render<'a> {
    settings: &'a Settings,
    palette: Option<&'a LightingData>,
    now: f64,
    pulses: HashMap<LightId, Pulse>,
    events_only: bool,
}

impl<'a> Render<'a> {
    fn new(settings: &'a Settings) -> Self {
        Self {
            settings,
            palette: None,
            now: 0.0,
            pulses: HashMap::new(),
            events_only: false,
        }
    }

    fn run(&self, plan: &mut SpatialPlan) -> FrameSet {
        let lights = LightIndex::new(&self.settings.room);
        let gains = HashMap::new();
        let input = RenderInput {
            palette: self.palette.map(|data| PaletteInput::natural(1, data)),
            static_color: BLACK,
            settings: self.settings,
            lights: &lights,
            emitter_gain: &gains,
            now: self.now,
            pulses: &self.pulses,
            events_only: self.events_only,
            native: None,
        };
        let mut out = FrameSet::new();
        plan.render(&input, &mut out);
        out
    }
}

fn colors<'a>(frames: &'a FrameSet, id: &str) -> &'a [Rgb] {
    &frames
        .get(&LightId::new(id))
        .unwrap_or_else(|| panic!("frame {id}"))
        .colors
}

#[test]
fn test_xyz_generators_and_hardware_resolution() {
    let (screen, mut settings, mut light, _) = spatial_fixture();
    light.shape = Shape::PixelMatrix;
    light.rows = 3;
    light.columns = 5;
    assert_eq!(default_zones(&light).len(), 15);
    settings.room.lights.push(light);
    let counts = HashMap::from([(LightId::new("physical"), 18)]);
    let plan = SpatialPlan::new(Some(&screen), &settings, &counts, options(true, true, true));
    assert_eq!(plan.devices()[0].zones.len(), 18);
}

#[test]
fn test_direct_omits_virtual_work_and_events_omit_projections() {
    let (screen, mut settings, light, data) = spatial_fixture();
    let virtual_light = Light::new("virtual", "Virtual", 1.0, 1.0);
    settings.room.lights = vec![light, virtual_light];
    let mut plan = SpatialPlan::new(
        Some(&screen),
        &settings,
        &HashMap::new(),
        options(true, true, true),
    );
    assert!(plan.emitters().is_empty() && plan.directional().is_empty());
    let mut render = Render::new(&settings);
    render.palette = Some(&data);
    let frames = render.run(&mut plan);
    let ids: Vec<&str> = frames.iter().map(|frame| frame.id.as_str()).collect();
    assert_eq!(ids, vec!["physical"]);

    settings.lighting_mode = LightingMode::Virtual;
    let mut plan = SpatialPlan::new(
        Some(&screen),
        &settings,
        &HashMap::new(),
        options(true, false, false),
    );
    assert!(plan.emitters().is_empty() && plan.directional().is_empty());
    let frames = Render::new(&settings).run(&mut plan);
    assert_eq!(colors(&frames, "virtual"), &[BLACK]);
}

#[test]
fn test_local_emitters_preserve_distance_and_skip_unused_points() {
    let (screen, mut settings, _, _) = spatial_fixture();
    settings.lighting_mode = LightingMode::Virtual;
    let near = physical("near", "Near", 0.0, 1.0, "near");
    let far = physical("far", "Far", 0.0, 4.0, "far");
    let mut emitter = Light::new("fire", "Fire", 0.0, 1.0);
    emitter.radius = 2.0;
    emitter.source = EmitterSource::Static;
    emitter.color = "#FF0000".into();
    emitter.zone_count = 24;
    settings.room.lights = vec![near, far, emitter];
    let mut plan = SpatialPlan::new(
        Some(&screen),
        &settings,
        &HashMap::new(),
        options(false, false, true),
    );
    let frames = Render::new(&settings).run(&mut plan);
    assert!(colors(&frames, "near")[0][0] > 95.0);
    assert_eq!(colors(&frames, "far"), &[BLACK]);
    assert_eq!(plan.emitters()[0].retained.len(), 2);
}

#[test]
fn test_cache_survives_color_and_uses_separate_display_bakes() {
    let (screen, mut settings, light, _) = spatial_fixture();
    let mut other = Screen::new("B", 2.0, 1.0, 2.0);
    other.rotation = 90.0;
    settings.room.screens = vec![screen.clone(), other.clone()];
    settings.room.lights.push(light);
    let counts = HashMap::new();
    let mut cache = SpatialCache::new();
    assert!(cache.invalidate_if_changed(&settings, &counts));
    let key = |display: &str| PlanKey {
        display: display.into(),
        bands: 9,
        preview: true,
        source: screenglow_core::spatial::PlanSource::Screen,
    };
    let first = cache
        .populate(key("A"), Some(&screen), &settings, &counts)
        .clone();
    let second = cache.populate(key("B"), Some(&other), &settings, &counts).clone();
    assert_ne!(first.devices()[0].projection, second.devices()[0].projection);
    settings.brightness = 0.4;
    settings.audio_strength = 0.7;
    assert!(!cache.invalidate_if_changed(&settings, &counts));
    assert_eq!(
        cache.get_mut(&key("A")).map(|plan| plan.generation()),
        Some(first.generation())
    );
    settings.room.screens[1].bind_output("different-monitor".into());
    assert!(!cache.invalidate_if_changed(&settings, &counts));
    settings.room.screens[1].rotation = 45.0;
    assert!(cache.invalidate_if_changed(&settings, &counts));
    assert!(cache.contains(&key("A")));
    assert!(!cache.contains(&key("B")));
}

#[test]
fn test_event_can_light_a_physical_point_via_a_virtual_emitter() {
    let (screen, mut settings, _, _) = spatial_fixture();
    settings.lighting_mode = LightingMode::Virtual;
    let near = physical("near", "Near", 0.0, 1.0, "near");
    let mut emitter = Light::new("fire", "Fire", 0.0, 1.0);
    emitter.radius = 2.0;
    emitter.source = EmitterSource::Static;
    settings.room.lights = vec![near, emitter];
    let mut plan = SpatialPlan::new(
        Some(&screen),
        &settings,
        &HashMap::new(),
        options(true, false, true),
    );
    let mut render = Render::new(&settings);
    render.events_only = true;
    assert_eq!(colors(&render.run(&mut plan), "near"), &[BLACK]);
    let pulse = Pulse {
        started: 0.0,
        duration: 1.0,
        color: [220, 40, 0],
        intensity: 0.38,
        priority: 0,
        mask: MaskSpec::All,
        blend: screenglow_core::model::EventBlend::Soft,
    };
    render.pulses.insert(LightId::new("fire"), pulse);
    render.now = 0.24;
    assert!(colors(&render.run(&mut plan), "near")[0][0] > 25.0);
    render.now = 2.0;
    assert_eq!(colors(&render.run(&mut plan), "near"), &[BLACK]);
}

#[test]
fn test_event_and_audio_use_geometry_and_restore_latest_base() {
    let (screen, mut settings, mut light, _) = spatial_fixture();
    light.zone_reverse = true;
    light.group = "desk".into();
    light.tags = "primary, tall".into();
    assert!(Target::parse("region:1,1,0,1").matches(&light));
    assert!(Target::parse("tag:tall").matches(&light));
    settings.room.lights.push(light.clone());
    let plan = SpatialPlan::new(
        Some(&screen),
        &settings,
        &HashMap::new(),
        options(true, true, true),
    );
    let layout = &plan.devices()[0];
    let mut top = pixel_indices(Some(&layout.masks), &MaskSpec::parse("Top"), 18).to_vec();
    top.sort_unstable();
    assert_eq!(top, vec![0, 1]);

    let lights = LightIndex::new(&settings.room);
    let pulses: HashMap<DeviceId, Pulse> = HashMap::from([(
        DeviceId::new(Transport::Ble, "lamp"),
        Pulse {
            started: 0.0,
            duration: 1.0,
            color: [100, 19, 20],
            intensity: 0.38,
            priority: 0,
            mask: MaskSpec::parse("Top"),
            blend: screenglow_core::model::EventBlend::Soft,
        },
    )]);
    let base = [[0.0, 50.0, 80.0]; 18];
    let frame = |color: &[Rgb]| {
        let mut frames = FrameSet::new();
        frames
            .push(&light.id, FrameKind::Device(0))
            .extend_from_slice(color);
        frames
    };
    let mut compositor = Compositor::new();
    let route = Target::parse("group:desk");
    let audio_mask = MaskSpec::parse("pixels:8,9");
    let mut input = ComposeInput {
        plan: &plan,
        settings: &settings,
        lights: &lights,
        pulses: &pulses,
        now: 0.24,
        elapsed: 0.24,
        audio: 0.5,
        route: &route,
        audio_mask: &audio_mask,
        manual: None,
        game: None,
        transition: 0.0,
    };
    let mut out = FrameSet::new();
    compositor.render(&frame(&base), &input, &mut out);
    let edited = colors(&out, "physical");
    let differences: Vec<usize> = (0..18).filter(|&i| edited[i] != base[i]).collect();
    assert_eq!(differences, vec![0, 1, 8, 9]);

    let latest = [[50.0, 0.0, 80.0]; 18];
    let all = Target::All;
    let all_mask = MaskSpec::All;
    input.now = 1.1;
    input.elapsed = 0.2;
    input.audio = 0.0;
    input.route = &all;
    input.audio_mask = &all_mask;
    compositor.render(&frame(&latest), &input, &mut out);
    assert_eq!(colors(&out, "physical"), &latest);
}

/// Reference `lighting.project`: bake, read and adjust one point.
fn project(data: &LightingData, screen: &Screen, zone: &Zone, settings: &Settings) -> Rgb {
    let tap = bake_projection(
        screen,
        &screen.axes(),
        zone,
        settings.spread,
        settings.attenuation,
        data.bands.len(),
    );
    adjust(
        tap.read(&data.palette()),
        settings.saturation,
        settings.brightness,
        tap.attenuation,
    )
}

#[test]
fn test_vertical_zones_and_reverse_order() {
    let screen = Screen::new("DP-2", 3.0, 1.0, 2.0);
    let settings = Settings::default();
    let mut light = Light::new("lamp", "Lamp", 3.0, 2.0);
    light.zone_count = 18;
    let (width, height) = (128, 72);
    let palette = [[0_u8, 0, 255], [0, 255, 0], [255, 0, 0]];
    let frame: Vec<u8> = (0..height)
        .flat_map(|y| std::iter::repeat_n(palette[y / 24], width))
        .flatten()
        .collect();
    let data = sample_rgb(&frame, width, height);
    let render = |light: &Light| -> Vec<Rgb> {
        default_zones(light)
            .iter()
            .map(|zone| project(&data, &screen, zone, &settings))
            .collect()
    };
    let result = render(&light);
    assert!(result[0][0] > 240.0);
    assert!(result[17][2] > 240.0);
    assert!(result[8][1] > 230.0);
    assert!(
        result
            .iter()
            .any(|c| 0.0 < c[0] && c[0] < 240.0 && 0.0 < c[1] && c[1] < 240.0)
    );
    light.zone_reverse = true;
    for (expected, actual) in result.iter().rev().zip(render(&light)) {
        for channel in 0..3 {
            assert!((expected[channel] - actual[channel]).abs() < 1e-7);
        }
    }
}

#[test]
fn test_persistent_configuration_and_legacy_default() {
    let root = std::env::temp_dir().join(format!("screenglow-reference-test-{}", std::process::id()));
    let _removed = std::fs::remove_dir_all(&root);
    let paths = config::ConfigPaths::under(&root);
    let mut settings = Settings::default();
    let mut light = Light::new("lamp", "Lamp", 3.0, 2.0);
    light.zone_count = 18;
    settings.room.lights.push(light);
    config::save(&settings, &paths.config).expect("save");
    assert_eq!(config::read(&paths.config).expect("load"), settings);
    let mut content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&paths.config).expect("read")).expect("json");
    let entry = content["room"]["lights"][0].as_object_mut().expect("light");
    entry.retain(|key, _| !key.starts_with("zone_"));
    std::fs::write(&paths.config, content.to_string()).expect("write");
    let reloaded = config::read(&paths.config).expect("legacy load");
    assert_eq!(default_zones(&reloaded.room.lights[0]).len(), 1);
    let _removed = std::fs::remove_dir_all(&root);
}

#[test]
fn test_only_two_native_points_change_in_the_encoded_frame() {
    let zones: [[f64; 3]; 3] = [[100.0, 30.0, 60.0], [30.0, 65.0, 110.0], [33.0, 155.0, 87.0]];
    // The reference encodes floating frames; with 18 colors on an 18-point link
    // `picture_payload` is exactly `segment_payload` of the frame.
    let points = screenglow_core::color::resample(&zones, 18);
    let base = segment_payload(&points, true);
    let screen = Screen::new("A", 0.0, 0.0, 2.0);
    let settings = Settings {
        smoothing: 0.0,
        ..Settings::default()
    };
    for reverse in [false, true] {
        let mut light = physical("d", "Lamp", 0.0, 0.0, "device");
        light.zone_count = 18;
        light.zone_reverse = reverse;
        let mut room_settings = settings.clone();
        room_settings.room.screens.push(screen.clone());
        room_settings.room.lights.push(light.clone());
        let plan = SpatialPlan::new(
            Some(&screen),
            &room_settings,
            &HashMap::new(),
            options(true, true, true),
        );
        let lights = LightIndex::new(&room_settings.room);
        let pulses = HashMap::from([(
            DeviceId::new(Transport::Ble, "device"),
            Pulse {
                started: 0.0,
                duration: 1.0,
                color: [230, 160, 40],
                intensity: 0.38,
                priority: 0,
                mask: MaskSpec::parse("Top"),
                blend: screenglow_core::model::EventBlend::Soft,
            },
        )]);
        let mut frames = FrameSet::new();
        frames
            .push(&light.id, FrameKind::Device(0))
            .extend_from_slice(&points);
        let all = Target::All;
        let input = ComposeInput {
            plan: &plan,
            settings: &room_settings,
            lights: &lights,
            pulses: &pulses,
            now: 0.24,
            elapsed: 0.24,
            audio: 0.0,
            route: &all,
            audio_mask: &MaskSpec::All,
            manual: None,
            game: None,
            transition: 0.0,
        };
        let mut out = FrameSet::new();
        Compositor::new().render(&frames, &input, &mut out);
        let packet = segment_payload(colors(&out, "d"), true);
        let changed: Vec<usize> = (0..18)
            .filter(|i| base[7 + i * 4..11 + i * 4] != packet[7 + i * 4..11 + i * 4])
            .collect();
        assert_eq!(changed, if reverse { vec![0, 1] } else { vec![16, 17] });
    }
}

#[test]
fn coincident_custom_pixels_keep_native_indices_and_allow_large_coordinates() {
    let (screen, mut settings, mut light, data) = spatial_fixture();
    light.x = -1e8;
    light.y = 1e8;
    light.shape = Shape::Custom;
    light.custom_points = vec![[0.0; 3], [0.0; 3], [0.0, 0.0, 0.25]];
    light.zone_count = 3;
    light.zone_reverse = true;
    let zones = default_zones(&light);
    assert_eq!(zones[0].z, 0.25);
    assert_eq!(zones[1].z, zones[2].z);
    settings.room.lights.push(light);
    let mut plan = SpatialPlan::new(
        Some(&screen),
        &settings,
        &HashMap::new(),
        options(false, true, false),
    );
    let mut render = Render::new(&settings);
    render.palette = Some(&data);
    let frame = render.run(&mut plan);
    let colors = colors(&frame, "physical");
    assert_eq!(colors.len(), 3);
    assert_eq!(colors[1], colors[2]);
    assert!(colors.iter().flatten().all(|value| value.is_finite()));
}

#[test]
fn virtual_plan_with_no_consumers_produces_no_frames() {
    let (screen, mut settings, _, data) = spatial_fixture();
    settings.lighting_mode = LightingMode::Virtual;
    settings
        .room
        .lights
        .push(Light::new("unused", "Unused", 1.0, 1.0));
    let mut plan = SpatialPlan::new(
        Some(&screen),
        &settings,
        &HashMap::new(),
        options(false, true, true),
    );
    let mut render = Render::new(&settings);
    render.palette = Some(&data);
    assert!(render.run(&mut plan).get(&LightId::new("unused")).is_none());
}
