//! Exercise the real engine boundary at each negotiated field topology with 50 fixtures.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use screenglow_core::{
    engine::{
        Command, Engine,
        backend::{Backends, DeviceOutput, GameLink, LinkState, LinkStatus, OutputFrame},
    },
    game::{FieldShape, GameFrame, GameSession},
    model::{BaseSource, DeviceId, Light, Listener, Settings, Shape, Transport},
};

#[derive(Clone, Default)]
struct Sessions(Arc<Mutex<Vec<GameSession>>>);

impl GameLink for Sessions {
    fn sessions(&mut self, out: &mut Vec<GameSession>) {
        out.clone_from(&self.0.lock().expect("game sessions"));
    }

    fn select(&mut self, _session: Option<&str>) {}
}

struct Receivers(Vec<DeviceId>);

impl DeviceOutput for Receivers {
    fn publish(&self, _frames: HashMap<DeviceId, OutputFrame>) {}
    fn set_power(&self, _device: &DeviceId, _on: bool) {}

    fn statuses(&self) -> HashMap<DeviceId, LinkStatus> {
        self.0
            .iter()
            .map(|device| {
                (
                    device.clone(),
                    LinkStatus {
                        zones: Some(18),
                        ..LinkStatus::new(LinkState::Connected)
                    },
                )
            })
            .collect()
    }
}

fn producer(width: u16, fps: u32) -> GameSession {
    let shape = FieldShape {
        width,
        height: width / 2,
    };
    GameSession {
        id: "producer".into(),
        application_id: "org.example.game".into(),
        application_name: "Test game".into(),
        field: Some(shape),
        max_fps: fps,
        frame: Some(GameFrame {
            sequence: 0,
            rgb: vec![0; shape.bytes()].into(),
            fresh: true,
            fresh_for: 0.0,
        }),
        fields_received: 1,
        events_granted: false,
        events: Vec::new(),
    }
}

fn add_test_receivers(settings: &mut Settings) -> Vec<DeviceId> {
    let mut ids = Vec::new();
    for index in 0..50_u32 {
        let name = format!("fixture-{index}");
        let device = DeviceId::new(Transport::Simulated, &name);
        let mut light = Light::new(
            &name,
            &name,
            0.3 + f64::from(index % 10) * 0.56,
            0.2 + f64::from(index / 10) * 0.7,
        );
        light.device = Some(device.clone());
        light.shape = Shape::VerticalLightBar;
        light.pixel_height = 1.2;
        light.z = 1.1;
        light.zone_count = 18;
        settings.room.lights.push(light);
        ids.push(device);
    }
    ids
}

#[test]
fn continuous_native_frames_keep_the_geometry_cache_and_layer_controls() {
    for width in [16, 32, 64, 128] {
        for fps in [30, 60] {
            let mut settings = Settings::default();
            settings.set_base_source(BaseSource::Static);
            settings.static_hex = "#0000FF".into();
            settings.game.enabled = true;
            settings.lamp_confirmations = false;
            settings.smoothing = 0.0;
            settings.brightness = 0.20;
            settings.color_vibrance = 1.0;
            settings.shadow_depth = 1.0;
            settings.room.listener = Some(Listener {
                x: 3.0,
                y: 2.0,
                z: 1.3,
                yaw: 0.0,
                face_display: false,
                display: String::new(),
            });
            let ids = add_test_receivers(&mut settings);

            let source = Sessions::default();
            source.0.lock().expect("game sessions").push(producer(width, fps));
            let mut engine = Engine::new(
                Arc::new(settings.clone()),
                Backends {
                    display: None,
                    audio: None,
                    devices: Box::new(Receivers(ids)),
                    resources: None,
                },
                Vec::new(),
                0.0,
            );
            engine.set_game_link(Box::new(source.clone()));
            engine.handle(Command::SetRunning(true), 0.0);
            for index in 0..120_u32 {
                engine.game_changed();
                engine.tick(f64::from(index) / f64::from(fps));
            }
            assert!(engine.native_active());
            assert_eq!(engine.published().expect("fixture output").len(), 50);
            let initial_bakes = engine.bake_stats().bakes;

            for sequence in 120..1500_u32 {
                let mut data = source.0.lock().expect("game sessions");
                let producer = &mut data[0];
                producer.fields_received += 1;
                let frame = producer.frame.as_mut().expect("fresh frame");
                frame.sequence = sequence;
                let red = if sequence % 2 == 0 { 180 } else { 200 };
                frame.rgb = [red, 0, 0].repeat(frame.rgb.len() / 3).into();
                drop(data);
                engine.game_changed();
                engine.tick(f64::from(sequence) / f64::from(fps));
            }
            assert_eq!(
                engine.bake_stats().bakes,
                initial_bakes,
                "{width}×{} at {fps} Hz",
                width / 2
            );
            let native = engine.published().expect("native output");
            assert!(native.values().all(|frame| {
                frame
                    .colors
                    .iter()
                    .all(|color| color[0] > 0 && color[0] <= 51 && color[1] == 0 && color[2] == 0)
            }));

            // Rotating the physical listener requires a new plan. The still-running session keeps ownership.
            settings.room.listener.as_mut().expect("listener").yaw = 45.0;
            let now = 1500.0 / f64::from(fps);
            engine.apply_settings(Arc::new(settings), now);
            engine.tick(now + 0.1);
            assert_eq!(engine.bake_stats().bakes, initial_bakes + 1);
            assert!(engine.native_active());

            source.0.lock().expect("game sessions").clear();
            engine.game_changed();
            for step in 1..=90_u32 {
                engine.tick(now + f64::from(step) / 60.0);
            }
            assert!(!engine.native_active());
            assert!(
                engine
                    .published()
                    .expect("configured fallback")
                    .values()
                    .all(|frame| {
                        frame
                            .colors
                            .iter()
                            .all(|color| color[0] == 0 && color[1] == 0 && color[2] > 0 && color[2] <= 51)
                    })
            );
        }
    }
}

struct TestCapture(screenglow_core::engine::backend::Output, bool);

impl screenglow_core::engine::backend::DisplayBackend for TestCapture {
    fn outputs(
        &mut self,
    ) -> Result<Vec<screenglow_core::engine::backend::Output>, screenglow_core::engine::backend::BackendError>
    {
        Ok(vec![self.0.clone()])
    }

    fn capture(
        &mut self,
        output: &screenglow_core::engine::backend::Output,
        rgb: &mut [u8],
    ) -> Result<(), screenglow_core::engine::backend::BackendError> {
        if self.1 && output.name == self.0.name {
            for color in rgb.chunks_exact_mut(3) {
                color.copy_from_slice(&[0, 0, 160]);
            }
            return Ok(());
        }
        Err(screenglow_core::engine::backend::BackendError(
            "display temporarily unavailable".into(),
        ))
    }

    fn cursor(&mut self) -> Option<(i32, i32)> {
        None
    }
}

#[test]
fn broken_screen_fallback_releases_the_disconnected_games_frame() {
    use screenglow_core::{engine::backend::Output, model::Screen};

    let output = Output {
        name: "test".into(),
        label: None,
        width: 1920,
        height: 1080,
        x: 0,
        y: 0,
        mode: String::new(),
        hz: String::new(),
    };
    let mut settings = Settings::default();
    settings.set_base_source(BaseSource::Screen);
    settings.game.enabled = true;
    settings.active.clone_from(&output.name);
    settings.room.screens.push(Screen::new("test", 2.0, 0.5, 1.0));
    let device = DeviceId::new(Transport::Simulated, "fixture");
    let mut light = Light::new("fixture", "Fixture", 2.0, 2.0);
    light.device = Some(device.clone());
    settings.room.lights.push(light);

    let source = Sessions::default();
    source.0.lock().expect("game sessions").push(producer(16, 60));
    let mut engine = Engine::new(
        Arc::new(settings),
        Backends {
            display: Some(Box::new(TestCapture(output.clone(), false))),
            audio: None,
            devices: Box::new(Receivers(vec![device])),
            resources: None,
        },
        vec![output],
        0.0,
    );
    engine.set_game_link(Box::new(source.clone()));
    engine.handle(Command::SetRunning(true), 0.0);
    engine.game_changed();
    engine.tick(0.1);
    assert!(engine.native_active());
    assert!(engine.published().is_some());

    source.0.lock().expect("game sessions").clear();
    engine.game_changed();
    engine.tick(0.2);
    engine.tick(0.9);
    assert!(!engine.native_active());
    assert!(engine.published().is_none());
}

#[test]
fn native_masks_use_the_associated_display_axes_at_floor_height() {
    use screenglow_core::{
        frames::FrameKind,
        game::{associated_display, resolve_listener},
        masks::Side,
        model::Screen,
        spatial::{PlanKey, PlanSource, SpatialCache},
    };
    let mut settings = Settings::default();
    settings.room.screens = vec![
        Screen::new("associated", 1.0, 1.0, 2.0),
        Screen::new("other", 0.0, 0.0, 2.0),
    ];
    settings.room.screens[0].rotation = 180.0;
    let mut light = Light::new("bar", "Bar", 2.0, 2.0);
    light.device = Some(DeviceId::new(Transport::Simulated, "bar"));
    light.shape = Shape::HorizontalLightBar;
    light.zone_count = 3;
    light.zone_span = 1.0;
    settings.room.lights = vec![light];
    let display = &settings.room.screens[0];
    settings.room.listener = Some(Listener::in_front_of(display, 4.0, 4.0));
    let basis = resolve_listener(&settings.room, "other");
    assert_eq!(basis.origin[2].to_bits(), 0.0_f64.to_bits());
    let display = associated_display(&settings.room, "other").expect("explicit display");
    assert_eq!(display.output, "associated");
    let mut cache = SpatialCache::new();
    cache.set_listener(basis);
    let shape = FieldShape { width: 16, height: 8 };
    let plan = cache.populate(
        PlanKey {
            display: display.output.clone(),
            bands: 9,
            preview: false,
            source: PlanSource::Native(shape),
        },
        Some(display),
        &settings,
        &HashMap::new(),
    );
    let mut left = plan
        .masks(FrameKind::Device(0))
        .expect("native masks")
        .side(Side::Left)
        .expect("left")
        .to_vec();
    let mut unrotated = display.clone();
    unrotated.rotation = 0.0;
    let plan = cache.populate(
        PlanKey {
            display: unrotated.output.clone(),
            bands: 9,
            preview: false,
            source: PlanSource::Native(shape),
        },
        Some(&unrotated),
        &settings,
        &HashMap::new(),
    );
    let mut right = plan
        .masks(FrameKind::Device(0))
        .expect("native masks")
        .side(Side::Right)
        .expect("right")
        .to_vec();
    left.sort_unstable();
    right.sort_unstable();
    assert_eq!(left, right);
}

#[test]
fn matching_screen_and_native_colors_share_audio_headroom_and_master_ceiling() {
    use screenglow_core::{
        compositor::{ComposeInput, Compositor},
        frames::{FrameKind, FrameSet},
        masks::MaskSpec,
        model::{LightIndex, Screen},
        routing::Target,
        spatial::{PlanKey, PlanSource, SpatialCache},
    };
    let mut settings = Settings {
        smoothing: 0.0,
        ..Settings::default()
    };
    let device = DeviceId::new(Transport::Simulated, "audio");
    let mut light = Light::new("audio", "Audio fixture", 1.0, 1.0);
    light.device = Some(device);
    let id = light.id.clone();
    settings.room.lights.push(light);
    let lights = LightIndex::new(&settings.room);
    let display = Screen::new("display", 0.0, 0.0, 2.0);
    for brightness in [0.15, 0.7] {
        settings.brightness = brightness;
        let ceiling = 255.0 * brightness;
        let mut frames = FrameSet::new();
        frames.push(&id, FrameKind::Device(0)).extend([
            [ceiling * 0.4, ceiling * 0.2, 0.0],
            [ceiling * 0.8, ceiling * 0.4, 0.0],
        ]);
        for source in [
            PlanSource::Screen,
            PlanSource::Native(FieldShape { width: 16, height: 8 }),
        ] {
            let mut cache = SpatialCache::new();
            let plan = cache.populate(
                PlanKey {
                    display: display.output.clone(),
                    bands: 9,
                    preview: false,
                    source,
                },
                Some(&display),
                &settings,
                &HashMap::new(),
            );
            let input = ComposeInput {
                plan,
                settings: &settings,
                lights: &lights,
                pulses: &HashMap::new(),
                now: 1.0,
                elapsed: 0.1,
                audio: 0.5,
                route: &Target::All,
                audio_mask: &MaskSpec::All,
                manual: None,
                game: None,
                transition: 0.0,
            };
            let mut out = FrameSet::new();
            Compositor::new().render(&frames, &input, &mut out);
            let colors = &out.get(&id).expect("audio frame").colors;
            for (rgb, factor) in colors.iter().zip([0.6, 1.0]) {
                assert!((rgb[0] - ceiling * factor).abs() < 1e-9);
                assert!((rgb[1] - rgb[0] * 0.5).abs() < 1e-9);
            }
        }
    }
}

#[test]
fn automatic_recovers_live_capture_without_releasing_receivers() {
    use screenglow_core::{
        engine::backend::Output,
        model::{LightingSource, Screen},
    };

    let output = Output {
        name: "DP-2".into(),
        label: None,
        width: 1920,
        height: 1080,
        x: 0,
        y: 0,
        mode: String::new(),
        hz: String::new(),
    };
    let mut settings = Settings::default();
    settings.set_base_source(BaseSource::Screen);
    settings.game.enabled = true;
    settings.active = "SG-Lab".into();
    settings.room.screens = vec![
        Screen::new("SG-Lab", 1.0, 0.5, 1.0),
        Screen::new("DP-2", 2.0, 0.5, 1.0),
    ];
    let device = DeviceId::new(Transport::Simulated, "fixture");
    let mut light = Light::new("fixture", "Fixture", 2.0, 2.0);
    light.device = Some(device.clone());
    settings.room.lights.push(light);
    let source = Sessions::default();
    let mut engine = Engine::new(
        Arc::new(settings.clone()),
        Backends {
            display: Some(Box::new(TestCapture(output.clone(), true))),
            audio: None,
            devices: Box::new(Receivers(vec![device])),
            resources: None,
        },
        vec![output],
        0.0,
    );
    engine.set_game_link(Box::new(source.clone()));
    engine.handle(Command::SetRunning(true), 0.0);
    engine.tick(0.1);
    assert_eq!(engine.take_view().expect("view").active, "DP-2");
    assert!(engine.capturing());
    for iteration in 1..=3 {
        let now = f64::from(iteration);
        source.0.lock().expect("sessions").push(producer(16, 60));
        engine.game_changed();
        engine.tick(now);
        assert!(engine.native_active());
        assert!(!engine.capturing());
        assert_eq!(engine.published().expect("native receivers").len(), 1);
        source.0.lock().expect("sessions").clear();
        engine.game_changed();
        engine.tick(now + 0.2);
        assert!(engine.capturing());
        assert!(!engine.native_active());
        assert_eq!(engine.published().expect("same screen receiver").len(), 1);
    }
    source.0.lock().expect("sessions").push(producer(16, 60));
    settings.game.source = LightingSource::ScreenCapture;
    engine.apply_settings(Arc::new(settings), 4.0);
    engine.game_changed();
    engine.tick(4.1);
    assert!(engine.capturing());
    assert!(!engine.native_active());
    assert_eq!(engine.published().expect("screen receiver").len(), 1);
}

#[derive(Default)]
struct SourceProbe {
    captures: Vec<String>,
    window_alive: bool,
    secondary_gray: Option<u8>,
}

struct MultipleCapture {
    outputs: Vec<screenglow_core::engine::backend::Output>,
    probe: Arc<Mutex<SourceProbe>>,
}

impl screenglow_core::engine::backend::DisplayBackend for MultipleCapture {
    fn outputs(
        &mut self,
    ) -> Result<Vec<screenglow_core::engine::backend::Output>, screenglow_core::engine::backend::BackendError>
    {
        Ok(self.outputs.clone())
    }

    fn capture(
        &mut self,
        output: &screenglow_core::engine::backend::Output,
        frame: &mut [u8],
    ) -> Result<(), screenglow_core::engine::backend::BackendError> {
        let mut probe = self.probe.lock().expect("probe");
        probe.captures.push(output.name.clone());
        frame.fill(if output.name == "monitor-b" {
            probe.secondary_gray.unwrap_or(90)
        } else {
            90
        });
        Ok(())
    }

    fn capture_window(
        &mut self,
        _: screenglow_core::engine::backend::WindowIdentity,
        frame: &mut [u8],
    ) -> Result<bool, screenglow_core::engine::backend::BackendError> {
        use screenglow_core::engine::backend::BackendError;
        let mut probe = self.probe.lock().expect("probe");
        if !probe.window_alive {
            return Err(BackendError("window destroyed".into()));
        }
        probe.captures.push("window".into());
        frame.fill(110);
        Ok(true)
    }

    fn cursor(&mut self) -> Option<(i32, i32)> {
        None
    }
}

#[test]
fn shared_image_is_captured_once_while_a_distinct_provider_is_also_sampled() {
    use screenglow_core::{
        engine::backend::Output,
        model::{LightingMode, ProjectionModel, Screen},
    };

    let outputs = ["monitor-a", "monitor-b"]
        .map(|name| Output {
            name: name.into(),
            label: None,
            width: 1920,
            height: 1080,
            x: 0,
            y: 0,
            mode: String::new(),
            hz: String::new(),
        })
        .to_vec();
    let mut settings = Settings {
        lighting_mode: LightingMode::Virtual,
        blend_room_displays: true,
        projection: ProjectionModel::Directional,
        field_rate: 1,
        smoothing: 0.0,
        active: "first".into(),
        ..Settings::default()
    };
    for (id, output, x) in [
        ("first", "monitor-a", 1.0),
        ("second", "monitor-a", 3.0),
        ("third", "monitor-b", 4.0),
    ] {
        let mut screen = Screen::new(output, x, 0.5, 1.0);
        id.clone_into(&mut screen.id);
        screen.bind_output(output.into());
        settings.room.screens.push(screen);
    }
    let ids = add_test_receivers(&mut settings);
    let probe = Arc::new(Mutex::new(SourceProbe::default()));
    let mut engine = Engine::new(
        Arc::new(settings),
        Backends {
            display: Some(Box::new(MultipleCapture {
                outputs: outputs.clone(),
                probe: Arc::clone(&probe),
            })),
            audio: None,
            devices: Box::new(Receivers(ids)),
            resources: None,
        },
        outputs,
        0.0,
    );
    engine.handle(Command::SetRunning(true), 0.0);
    engine.tick(0.1);
    assert_eq!(probe.lock().expect("probe").captures, ["monitor-a", "monitor-b"]);
    assert_eq!(engine.bake_stats().bakes, 3);
    engine.tick(0.2);
    assert_eq!(
        probe.lock().expect("probe").captures,
        ["monitor-a", "monitor-b", "monitor-a", "monitor-b"]
    );
    assert_eq!(engine.bake_stats().bakes, 3);
    let before = engine.published().expect("first frames").clone();
    probe.lock().expect("probe").secondary_gray = Some(190);
    engine.tick(0.3);
    engine.tick(1.3);
    assert_ne!(engine.published().expect("updated directional frames"), &before);
    assert_eq!(engine.bake_stats().bakes, 3);
}

#[test]
fn pinned_window_is_restored_after_a_game_then_falls_back_to_its_monitor() {
    use screenglow_core::{
        engine::backend::{Output, WindowIdentity, WindowTarget},
        model::{ImageSource, Screen},
    };

    let output = Output {
        name: "monitor".into(),
        label: None,
        width: 1920,
        height: 1080,
        x: 0,
        y: 0,
        mode: String::new(),
        hz: String::new(),
    };
    let mut settings = Settings {
        active: "fixture-display".into(),
        ..Settings::default()
    };
    settings.game.enabled = true;
    let mut screen = Screen::new("monitor", 1.0, 0.5, 1.0);
    "fixture-display".clone_into(&mut screen.id);
    screen.image_source = Some(ImageSource::PinnedWindow);
    settings.room.screens.push(screen);
    let ids = add_test_receivers(&mut settings);
    let probe = Arc::new(Mutex::new(SourceProbe {
        window_alive: true,
        ..SourceProbe::default()
    }));
    let sessions = Sessions::default();
    let mut engine = Engine::new(
        Arc::new(settings),
        Backends {
            display: Some(Box::new(MultipleCapture {
                outputs: vec![output.clone()],
                probe: Arc::clone(&probe),
            })),
            audio: None,
            devices: Box::new(Receivers(ids)),
            resources: None,
        },
        vec![output],
        0.0,
    );
    engine.set_game_link(Box::new(sessions.clone()));
    engine.handle(
        Command::PinWindow {
            display: "fixture-display".into(),
            window: Some(WindowTarget {
                identity: WindowIdentity {
                    handle: 17,
                    process: 42,
                },
                title: "Video".into(),
            }),
        },
        0.0,
    );
    engine.handle(Command::SetRunning(true), 0.0);
    engine.tick(0.1);
    assert_eq!(probe.lock().expect("probe").captures, ["window"]);
    sessions.0.lock().expect("sessions").push(producer(16, 60));
    engine.game_changed();
    engine.tick(0.2);
    assert!(engine.native_active());
    assert_eq!(probe.lock().expect("probe").captures, ["window"]);
    sessions.0.lock().expect("sessions").clear();
    engine.game_changed();
    engine.tick(0.3);
    assert_eq!(probe.lock().expect("probe").captures, ["window", "window"]);
    let bakes = engine.bake_stats().bakes;
    probe.lock().expect("probe").window_alive = false;
    engine.tick(0.4);
    assert_eq!(
        probe.lock().expect("probe").captures,
        ["window", "window", "monitor"]
    );
    assert!(
        engine
            .take_view()
            .expect("view")
            .capture_error
            .contains("bound monitor")
    );
    assert_eq!(engine.bake_stats().bakes, bakes);
}
