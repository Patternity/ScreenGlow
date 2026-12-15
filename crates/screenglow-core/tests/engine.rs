//! Engine scheduling tests with fake platform backends and an injected clock.
//!
//! These cover the reference invariants that live in its GTK shell: events-only operation
//! without capture, static output deduplication, change-only screen analysis, preview
//! suppression, audio-output switches, follow-cursor delay, connection confirmations,
//! power gating and Stop.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use screenglow_core::audio::AudioBlock;
use screenglow_core::engine::backend::{
    AudioMonitor, BackendError, Backends, CAPTURE_BYTES, DeviceOutput, DisplayBackend, LinkState, LinkStatus,
    Output, OutputFrame,
};
use screenglow_core::engine::runner::EngineHandle;
use screenglow_core::engine::{Command, Engine, Presence};
use screenglow_core::model::{
    BaseSource, DeviceId, DisplayMode, DriverId, Light, LightId, LightingMode, Screen, Settings, Shape,
    Transport,
};

#[derive(Default)]
struct DisplayState {
    frame: Vec<u8>,
    captures: usize,
    cursor: Option<(i32, i32)>,
    topology: Option<Vec<Output>>,
    topology_changed: bool,
}

#[derive(Clone, Default)]
struct FakeDisplay(Arc<Mutex<DisplayState>>);

impl DisplayBackend for FakeDisplay {
    fn outputs(&mut self) -> Result<Vec<Output>, BackendError> {
        let state = self.0.lock().expect("display");
        Ok(state.topology.clone().unwrap_or_else(outputs))
    }

    fn outputs_changed(&mut self) -> bool {
        std::mem::take(&mut self.0.lock().expect("display").topology_changed)
    }

    fn capture(&mut self, _output: &Output, rgb: &mut [u8]) -> Result<(), BackendError> {
        let mut state = self.0.lock().expect("display");
        state.captures += 1;
        rgb.copy_from_slice(&state.frame);
        Ok(())
    }

    fn cursor(&mut self) -> Option<(i32, i32)> {
        self.0.lock().expect("display").cursor
    }
}

#[derive(Default)]
struct AudioState {
    started: bool,
    sink: Option<String>,
    generation: u64,
    blocks: VecDeque<AudioBlock>,
}

/// A scripted monitor; like the PipeWire monitor, it learns the sink while reading.
#[derive(Default)]
struct FakeAudio {
    script: Arc<Mutex<AudioState>>,
    sink: Option<String>,
}

impl AudioMonitor for FakeAudio {
    fn start(&mut self) -> Result<(), BackendError> {
        self.script.lock().expect("audio").started = true;
        Ok(())
    }

    fn read(
        &mut self,
        accepts: &mut dyn FnMut(Option<&str>) -> bool,
    ) -> Result<Vec<AudioBlock>, BackendError> {
        let mut state = self.script.lock().expect("audio");
        self.sink.clone_from(&state.sink);
        if !accepts(state.sink.as_deref()) {
            return Ok(Vec::new());
        }
        Ok(state.blocks.drain(..).collect())
    }

    fn sink(&self) -> Option<&str> {
        self.sink.as_deref()
    }

    fn status(&self) -> &'static str {
        "Monitoring default playback output"
    }

    fn generation(&self) -> u64 {
        self.script.lock().expect("audio").generation
    }

    fn stop(&mut self) {
        self.script.lock().expect("audio").started = false;
        self.sink = None;
    }
}

#[derive(Default)]
struct DeviceState {
    published: Vec<HashMap<DeviceId, OutputFrame>>,
    statuses: HashMap<DeviceId, LinkStatus>,
    power: Vec<(DeviceId, bool)>,
    latched: Vec<(DeviceId, bool)>,
}

#[derive(Clone, Default)]
struct FakeDevices(Arc<Mutex<DeviceState>>);

impl DeviceOutput for FakeDevices {
    fn publish(&self, frames: HashMap<DeviceId, OutputFrame>) {
        self.0.lock().expect("devices").published.push(frames);
    }

    fn set_power(&self, device: &DeviceId, on: bool) {
        self.0.lock().expect("devices").power.push((device.clone(), on));
    }

    fn latch_power(&self, device: &DeviceId, on: bool) {
        self.0.lock().expect("devices").latched.push((device.clone(), on));
    }

    fn statuses(&self) -> HashMap<DeviceId, LinkStatus> {
        self.0.lock().expect("devices").statuses.clone()
    }
}

impl FakeDevices {
    fn connect(&self, device: &DeviceId, zones: u16) {
        let status = LinkStatus {
            zones: Some(zones),
            ..LinkStatus::new(LinkState::Connected)
        };
        self.0
            .lock()
            .expect("devices")
            .statuses
            .insert(device.clone(), status);
    }

    fn published(&self) -> Vec<HashMap<DeviceId, OutputFrame>> {
        self.0.lock().expect("devices").published.clone()
    }
}

fn outputs() -> Vec<Output> {
    let output = |name: &str, x| Output {
        name: name.into(),
        label: None,
        x,
        y: 0,
        width: 1920,
        height: 1080,
        mode: "1920x1080".into(),
        hz: "60.00".into(),
    };
    vec![output("DP-1", 0), output("DP-2", 1920)]
}

fn device() -> DeviceId {
    DeviceId::new(Transport::Ble, "02:00:00:00:00:01")
}

fn settings(source: BaseSource) -> Settings {
    let mut settings = Settings::default();
    settings.set_base_source(source);
    settings.active = "DP-1".into();
    settings.smoothing = 0.0;
    settings.room.screens.push(Screen::new("DP-1", 3.0, 0.5, 2.0));
    let mut lamp = Light::new("lamp", "Lamp", 3.0, 2.0);
    lamp.device = Some(device());
    lamp.zone_count = 18;
    lamp.shape = Shape::VerticalLightBar;
    lamp.pixel_height = 1.2;
    settings.room.lights.push(lamp);
    settings
}

struct Harness {
    engine: Engine,
    display: FakeDisplay,
    audio: Arc<Mutex<AudioState>>,
    devices: FakeDevices,
}

fn harness(settings: Settings) -> Harness {
    let display = FakeDisplay::default();
    display.0.lock().expect("display").frame = vec![40; CAPTURE_BYTES];
    let audio = Arc::new(Mutex::new(AudioState::default()));
    let devices = FakeDevices::default();
    let backends = Backends {
        display: Some(Box::new(display.clone())),
        audio: Some(Box::new(FakeAudio {
            script: Arc::clone(&audio),
            sink: None,
        })),
        devices: Box::new(devices.clone()),
        resources: None,
    };
    let engine = Engine::new(Arc::new(settings), backends, outputs(), 0.0);
    Harness {
        engine,
        display,
        audio,
        devices,
    }
}

fn run_until(engine: &mut Engine, from: f64, to: f64, step: f64) {
    let mut now = from;
    while now <= to {
        engine.tick(now);
        now += step;
    }
}

fn colors(frame: &OutputFrame) -> Vec<[u8; 3]> {
    frame.colors.to_vec()
}

#[test]
fn every_driver_and_transport_gets_frames_and_power_except_unconfirmed_imports() {
    let network = DeviceId::for_driver(
        DriverId::new("wall-panel"),
        Transport::Other("udp".into()),
        "panel.local",
    );
    let emulated = DeviceId::new(Transport::Simulated, "sim-1");
    let imported = DeviceId::new(Transport::Other("imported-ble".into()), "02:00:00:00:00:02");
    let mut settings = settings(BaseSource::Static);
    for (index, id) in [&network, &emulated, &imported].into_iter().enumerate() {
        let mut light = settings.room.lights[0].clone();
        light.id = LightId::new(format!("light-{index}"));
        light.device = Some(id.clone());
        settings.room.lights.push(light);
    }
    let mut h = harness(settings);
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 0.5, 0.05);
    let published = h.devices.published().pop().expect("frames");
    for id in [&device(), &network, &emulated] {
        assert!(published.contains_key(id), "{id} gets frames");
    }
    assert!(!published.contains_key(&imported));

    h.engine.handle(Command::SetAllPower(false), 0.6);
    let mut switched = h.devices.0.lock().expect("devices").power.clone();
    switched.sort();
    let mut physical = vec![(device(), false), (network, false)];
    physical.sort();
    assert_eq!(switched, physical, "all real lights, whatever their driver");
}

#[test]
fn events_mode_starts_neither_capture_nor_audio() {
    let mut settings = settings(BaseSource::Events);
    settings.audio_effects = true;
    let mut h = harness(settings);
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 1.0, 0.016);
    assert_eq!(h.display.0.lock().expect("display").captures, 0);
    assert!(!h.audio.lock().expect("audio").started);
    assert!(!h.engine.capturing() && !h.engine.analyzing_audio());
    let black = h.devices.published().last().cloned().expect("published");
    assert!(colors(&black[&device()]).iter().all(|c| *c == [0, 0, 0]));

    h.devices.connect(&device(), 18);
    h.engine.tick(1.2);
    h.engine.handle(Command::EmitEvent("Warning".into()), 1.3);
    run_until(&mut h.engine, 1.3, 1.5, 0.016);
    let lit = h.devices.published().last().cloned().expect("published");
    assert!(
        colors(&lit[&device()]).iter().all(|c| c[0] > 0),
        "Warning uses the All mask"
    );
    run_until(&mut h.engine, 1.5, 3.0, 0.016);
    let after = h.devices.published().last().cloned().expect("published");
    assert!(
        colors(&after[&device()]).iter().all(|c| *c == [0, 0, 0]),
        "the pulse fades back to the base"
    );
}

#[test]
fn static_scene_publishes_once_and_stops_composing() {
    let mut h = harness(settings(BaseSource::Static));
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 2.0, 0.016);
    let published = h.devices.published();
    assert_eq!(published.len(), 1, "unchanged static output is deduplicated");
    assert_eq!(colors(&published[0][&device()])[0], [64, 224, 208]);
    // Driven by its own deadlines, a settled static scene only wakes for link status
    // (every 0.15 s) and metrics (every 2 s), not at the 30 Hz composition rate.
    let mut now = 2.0;
    let mut wakeups = 0;
    while now < 4.0 {
        now = h
            .engine
            .next_deadline()
            .expect("status polling continues while running")
            .max(now);
        h.engine.tick(now);
        wakeups += 1;
    }
    assert!(wakeups <= 16, "{wakeups} wakeups in two idle seconds");
    assert_eq!(h.devices.published().len(), 1);
    assert_eq!(h.display.0.lock().expect("display").captures, 0);
}

#[test]
fn screen_capture_reanalyzes_only_changed_frames() {
    let mut h = harness(settings(BaseSource::Screen));
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 1.0, 0.016);
    let captures = h.display.0.lock().expect("display").captures;
    assert!(
        (25..=35).contains(&captures),
        "capture follows its own 30 Hz rate, got {captures}"
    );
    assert_eq!(
        h.devices.published().len(),
        1,
        "an unchanged screen publishes once"
    );
    let baked = h.engine.bake_stats();
    h.display.0.lock().expect("display").frame = vec![200; CAPTURE_BYTES];
    run_until(&mut h.engine, 1.0, 1.5, 0.016);
    let published = h.devices.published();
    assert_eq!(published.len(), 2, "a changed screen publishes again");
    assert_ne!(published[0][&device()], published[1][&device()]);
    assert_eq!(h.engine.bake_stats().bakes, baked.bakes);
    assert_eq!(h.engine.bake_stats().signatures, baked.signatures);
}

#[test]
fn the_sampler_layout_is_published_while_visible_and_follows_the_trim() {
    use screenglow_core::engine::backend::{CAPTURE_HEIGHT, CAPTURE_WIDTH};
    use screenglow_core::sampling::SampleLayout;

    // Traditional Ambilight with black-bar detection (the default for that model).
    let mut settings = settings(BaseSource::Screen);
    settings.sampling = screenglow_core::model::SamplingModel::Ambilight;
    let mut h = harness(settings);
    h.display.0.lock().expect("display").frame = vec![120; CAPTURE_BYTES];
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    assert_eq!(
        h.engine.take_view().and_then(|view| view.sampling),
        None,
        "hidden window"
    );
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    run_until(&mut h.engine, 0.5, 1.0, 0.016);
    let view = h.engine.take_view().expect("view changed");
    assert_eq!(
        view.sampling,
        Some(SampleLayout::untrimmed(CAPTURE_WIDTH, CAPTURE_HEIGHT))
    );
    run_until(&mut h.engine, 1.0, 1.5, 0.016);
    assert!(
        h.engine.take_view().is_none(),
        "an unchanged layout is not republished"
    );
    // A dark bar over the left eighth of a playing video is trimmed once it persists over
    // the confirmation frames, and moves every section to the right.
    let mut now = 1.5;
    let mut layout = None;
    for step in 0..2 * screenglow_core::sampling::CROP_CONFIRMATIONS {
        let level = 100 + u8::try_from(step % 50).expect("small step");
        let mut frame = vec![level; CAPTURE_BYTES];
        for row in frame.chunks_exact_mut(CAPTURE_WIDTH * 3) {
            row[..CAPTURE_WIDTH / 8 * 3].fill(0);
        }
        h.display.0.lock().expect("display").frame = frame;
        run_until(&mut h.engine, now, now + 0.05, 0.016);
        now += 0.05;
        if let Some(view) = h.engine.take_view() {
            layout = view.sampling.or(layout);
        }
    }
    let layout = layout.expect("layout");
    assert!(layout.trimmed());
    assert_eq!(layout.left, CAPTURE_WIDTH / 16, "{layout:?}");
}

#[test]
fn frame_content_never_rebakes_physical_plans() {
    let mut h = harness(settings(BaseSource::Screen));
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    let baked = h.engine.bake_stats();
    let width = screenglow_core::engine::backend::CAPTURE_WIDTH;
    let frames: [Box<dyn Fn(usize, usize) -> u8>; 5] = [
        Box::new(|x, _| if x < width / 4 { 0 } else { 150 }),
        Box::new(|_, _| 0),
        Box::new(|_, _| 255),
        Box::new(|x, y| {
            if (12..116).contains(&x) && (9..63).contains(&y) {
                200
            } else {
                0
            }
        }),
        Box::new(|x, y| {
            if (40..90).contains(&x) && (20..50).contains(&y) {
                0
            } else {
                90
            }
        }),
    ];
    let mut now = 0.5;
    for pattern in &frames {
        let mut frame = Vec::with_capacity(CAPTURE_BYTES);
        for y in 0..72 {
            for x in 0..width {
                frame.extend([pattern(x, y); 3]);
            }
        }
        h.display.0.lock().expect("display").frame = frame;
        run_until(&mut h.engine, now, now + 0.3, 0.016);
        now += 0.3;
    }
    assert_eq!(h.engine.bake_stats().bakes, baked.bakes, "content never rebakes");
    // Switching the sampling model is a geometric change: one rebake, no new capture needed.
    let ambilight = with(settings(BaseSource::Screen), |s| {
        s.sampling = screenglow_core::model::SamplingModel::Ambilight;
    });
    h.engine.apply_settings(ambilight, now);
    run_until(&mut h.engine, now, now + 0.3, 0.016);
    assert_eq!(h.engine.bake_stats().bakes, baked.bakes + 1);
}

#[test]
fn physical_sampling_never_crops_and_publishes_no_crop_layout() {
    // Physical sampling (the default) has no content-dependent grouping to publish.
    let mut h = harness(settings(BaseSource::Screen));
    let mut frame = vec![120; CAPTURE_BYTES];
    for row in frame.chunks_exact_mut(screenglow_core::engine::backend::CAPTURE_WIDTH * 3) {
        row[..48].fill(0);
    }
    h.display.0.lock().expect("display").frame = frame;
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 1.0, 0.016);
    let view = h.engine.take_view().expect("view");
    assert_eq!(view.sampling, None);
}

#[test]
fn stopped_hidden_engine_blocks_and_hidden_preview_is_skipped() {
    let mut settings = settings(BaseSource::Screen);
    settings.room.lights[0].device = None;
    settings.lighting_mode = LightingMode::Virtual;
    let mut h = harness(settings);
    h.engine.tick(0.0);
    assert_eq!(
        h.engine.next_deadline(),
        None,
        "a stopped engine with a hidden window waits for commands"
    );
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    assert!(
        !h.engine.capturing(),
        "a hidden virtual preview is not a consumer"
    );
    assert_eq!(h.display.0.lock().expect("display").captures, 0);
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    run_until(&mut h.engine, 0.5, 1.0, 0.016);
    assert!(
        h.engine.capturing(),
        "a visible virtual preview consumes the screen"
    );
    let view = h.engine.take_view().expect("view changed");
    assert_eq!(
        view.preview[&screenglow_core::model::LightId::new("lamp")].len(),
        18
    );
}

#[test]
fn audio_output_change_resets_envelope_and_confirms_on_top_points() {
    let mut settings = settings(BaseSource::Static);
    settings.static_hex = "#000000".into();
    settings.audio_effects = true;
    let mut h = harness(settings);
    h.devices.connect(&device(), 18);
    h.audio.lock().expect("audio").sink = Some("speakers".into());
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 1.0, 0.016);
    assert!(h.engine.analyzing_audio());
    run_until(&mut h.engine, 1.0, 1.7, 0.016);
    let baked = h.engine.bake_stats();
    h.audio.lock().expect("audio").blocks.extend([
        AudioBlock {
            rms: 0.01,
            peak: 0.02,
            seconds: 0.01,
        },
        AudioBlock {
            rms: 0.8,
            peak: 1.0,
            seconds: 0.01,
        },
    ]);
    run_until(&mut h.engine, 1.7, 1.8, 0.016);
    assert_eq!(h.engine.bake_stats().bakes, baked.bakes);
    assert_eq!(h.engine.bake_stats().signatures, baked.signatures);
    let before = h.devices.published().len();
    {
        let mut audio = h.audio.lock().expect("audio");
        audio.sink = Some("headphones".into());
        audio.generation += 1;
    }
    run_until(&mut h.engine, 1.8, 2.0, 0.016);
    assert_eq!(h.engine.bake_stats().bakes, baked.bakes);
    let published = h.devices.published();
    assert!(published.len() > before);
    let frame = colors(&published.last().expect("frame")[&device()]);
    let lit: Vec<usize> = (0..18).filter(|&i| frame[i] != [0, 0, 0]).collect();
    assert_eq!(
        lit,
        vec![16, 17],
        "the confirmation touches the two geometric Top points"
    );
    let view = h.engine.take_view().expect("view");
    assert_eq!(view.audio_sink.as_deref(), Some("headphones"));
}

#[test]
fn follow_cursor_switches_after_the_delay() {
    let mut settings = settings(BaseSource::Static);
    settings.mode = DisplayMode::FollowCursor;
    settings.cursor_delay = 0.35;
    let mut h = harness(settings);
    h.display.0.lock().expect("display").cursor = Some((2500, 300));
    h.engine.tick(0.0);
    h.engine.tick(0.2);
    assert_eq!(h.engine.take_view().expect("view").active, "DP-1");
    h.engine.tick(0.4);
    assert_eq!(h.engine.take_view().expect("view").active, "DP-2");
}

#[test]
fn connection_confirmation_requires_addressable_points() {
    let mut settings = settings(BaseSource::Static);
    settings.static_hex = "#000000".into();
    let mut h = harness(settings);
    h.engine.handle(Command::SetRunning(true), 0.0);
    h.devices.connect(&device(), 1);
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    let frame = colors(&h.devices.published().last().expect("frame")[&device()]);
    assert!(
        frame.iter().all(|c| *c == [0, 0, 0]),
        "a Top mask is not shown on a single-color device"
    );
}

#[test]
fn power_off_is_forwarded_and_blacks_the_preview() {
    let mut h = harness(settings(BaseSource::Static));
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    h.engine.handle(Command::SetRunning(true), 0.0);
    h.engine.handle(Command::SetPower(device(), false), 0.0);
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    assert_eq!(
        h.devices.0.lock().expect("devices").power,
        vec![(device(), false)]
    );
    let view = h.engine.take_view().expect("view");
    let preview = &view.preview[&screenglow_core::model::LightId::new("lamp")];
    assert!(preview.iter().all(|c| *c == [0, 0, 0]));
}

#[test]
fn a_restored_power_off_stays_dark_without_a_power_command() {
    let mut h = harness(settings(BaseSource::Static));
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    h.engine.restore_power_off([device()]);
    h.devices.connect(&device(), 18);
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 0.3, 0.016);
    h.engine.handle(Command::SetRunning(false), 0.3);
    h.engine.handle(Command::SetRunning(true), 0.4);
    run_until(&mut h.engine, 0.4, 0.5, 0.016);
    {
        let state = h.devices.0.lock().expect("devices");
        // The driver withholds frames from a latched device; no command is sent to it.
        assert_eq!(state.latched, vec![(device(), false)]);
        assert!(state.power.is_empty(), "restoring sends no power command");
    }
    let lamp = screenglow_core::model::LightId::new("lamp");
    let view = h.engine.take_view().expect("view");
    assert!(
        view.preview[&lamp].iter().all(|c| *c == [0, 0, 0]),
        "shown as off"
    );
    // Switching it on explicitly resumes lighting.
    h.engine.handle(Command::SetPower(device(), true), 0.5);
    run_until(&mut h.engine, 0.5, 1.0, 0.016);
    assert_eq!(h.devices.0.lock().expect("devices").power, vec![(device(), true)]);
    let view = h.engine.take_view().expect("view");
    assert!(
        view.preview[&lamp].iter().any(|c| *c != [0, 0, 0]),
        "lit after power on"
    );
}

#[test]
fn stop_releases_devices_and_capture() {
    let mut h = harness(settings(BaseSource::Screen));
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    assert!(h.engine.capturing());
    h.engine.handle(Command::SetRunning(false), 0.5);
    assert!(!h.engine.capturing());
    assert!(h.devices.published().last().expect("release").is_empty());
}

#[test]
fn runner_applies_latest_settings_and_shuts_down() {
    let h = harness(settings(BaseSource::Static));
    let devices = h.devices.clone();
    let handle = EngineHandle::spawn(h.engine, Instant::now(), Box::new(|| {})).expect("spawn");
    handle.send(Command::SetRunning(true)).expect("start command");
    let mut latest = settings(BaseSource::Static);
    for hex in ["#100000", "#200000", "#FF0000"] {
        latest.static_hex = hex.into();
        handle.update_settings(Arc::new(latest.clone()));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let last = devices.published().last().cloned();
        if last.is_some_and(|frames| frames.get(&device()).is_some_and(|f| f.colors[0] == [255, 0, 0])) {
            break;
        }
        assert!(Instant::now() < deadline, "the newest settings were not applied");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(handle.view().running);
    handle.shutdown();
}

#[test]
fn missing_active_display_does_not_spin() {
    let mut settings = settings(BaseSource::Screen);
    settings.room.screens.clear();
    let mut h = harness(settings);
    h.engine.handle(Command::SetRunning(true), 0.0);
    h.engine.tick(0.0);
    let mut now = 0.0;
    let mut wakeups = 0;
    while now < 1.0 {
        now = h.engine.next_deadline().expect("status polling").max(now + 1e-6);
        h.engine.tick(now);
        wakeups += 1;
    }
    assert!(
        wakeups <= 10,
        "{wakeups} wakeups in one second without a capturable display"
    );
    assert!(!h.engine.capturing());
    assert!(h.engine.take_view().expect("view").running);
}

#[test]
fn topology_changes_refresh_capture_without_a_ui_command() {
    let mut h = harness(settings(BaseSource::Screen));
    h.engine.handle(Command::SetRunning(true), 0.0);
    h.engine.tick(0.0);
    assert!(h.engine.capturing());
    {
        let mut display = h.display.0.lock().expect("display");
        display.topology = Some(vec![]);
        display.topology_changed = true;
    }
    h.engine.tick(0.2);
    assert!(!h.engine.capturing());
    {
        let mut display = h.display.0.lock().expect("display");
        let mut restored = outputs();
        restored[0].width = 1280;
        restored[0].height = 720;
        display.topology = Some(restored);
        display.topology_changed = true;
    }
    h.engine.tick(0.4);
    assert!(h.engine.capturing());
}

// ----- Glow Events: Test Event, priorities, completion and calibration ---------------------

use screenglow_core::calibration::Pattern;
use screenglow_core::engine::{CalibrationRequest, EventStatus};
use screenglow_core::model::{EventBlend, EventRule};

fn test_rule(color: &str, priority: i64, mask: &str) -> EventRule {
    EventRule {
        color: Some(color.into()),
        duration: Some(2.0),
        intensity: Some(1.0),
        priority: Some(priority),
        target: Some("All".into()),
        mask: Some(mask.into()),
        blend: Some(EventBlend::Replace),
    }
}

/// A running Static scene with the lamp connected and its plan baked.
///
/// Lamp Confirmations are off, so no connection pulse overlaps the test; Test Event
/// bypasses that switch because the user asks for the event explicitly.
fn running_static() -> Harness {
    let mut settings = settings(BaseSource::Static);
    settings.lamp_confirmations = false;
    let mut h = harness(settings);
    h.devices.connect(&device(), 18);
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    h
}

fn last_frame(h: &Harness) -> Vec<[u8; 3]> {
    colors(&h.devices.published().last().cloned().expect("published")[&device()])
}

#[test]
fn test_event_uses_unsaved_parameters_and_touches_only_selected_points() {
    let mut h = running_static();
    let base = last_frame(&h);
    h.engine
        .handle(Command::TestEvent(test_rule("#FF0000", 2, "pixels:16,17")), 0.6);
    let report = h.engine.event_report().expect("report");
    assert_eq!(report.status, EventStatus::Active);
    assert_eq!((report.devices, report.points), (1, 2));
    run_until(&mut h.engine, 0.6, 1.6, 0.016);
    let lit = last_frame(&h);
    assert_eq!(lit[16], [255, 0, 0], "full intensity replaces the base");
    assert_eq!(lit[17], [255, 0, 0]);
    assert_eq!(&lit[..16], &base[..16], "other points keep the base color");
    // The rule was never saved.
    let view = h.engine.take_view().expect("view");
    assert!(view.event_report.is_some());
    run_until(&mut h.engine, 1.6, 3.0, 0.016);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::Completed
    );
    assert_eq!(last_frame(&h), base, "the base returns after the event");
}

#[test]
fn event_completion_reveals_the_current_base_not_a_stale_one() {
    let mut h = running_static();
    h.engine
        .handle(Command::TestEvent(test_rule("#FF0000", 2, "All")), 0.6);
    run_until(&mut h.engine, 0.6, 1.0, 0.016);
    let mut changed = settings(BaseSource::Static);
    changed.lamp_confirmations = false;
    changed.static_hex = "#0000FF".into();
    h.engine.apply_settings(Arc::new(changed), 1.0);
    run_until(&mut h.engine, 1.0, 3.2, 0.016);
    assert!(last_frame(&h).iter().all(|color| *color == [0, 0, 255]));
}

#[test]
fn test_event_reports_priority_cooldown_and_coalescing() {
    let mut h = running_static();
    h.engine
        .handle(Command::TestEvent(test_rule("#FF0000", 2, "Top")), 0.6);
    assert_eq!(h.engine.event_report().expect("report").points, 2);
    h.engine
        .handle(Command::TestEvent(test_rule("#00FF00", 2, "Top")), 0.8);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::Suppressed
    );
    h.engine
        .handle(Command::TestEvent(test_rule("#00FF00", 1, "Top")), 0.9);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::HigherPriority
    );
    h.engine
        .handle(Command::TestEvent(test_rule("#0000FF", 3, "Top")), 1.0);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::Active
    );
    run_until(&mut h.engine, 1.0, 3.05, 0.016);
    h.engine
        .handle(Command::TestEvent(test_rule("#00FF00", 3, "Top")), 3.1);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::Cooldown
    );
    h.engine
        .handle(Command::TestEvent(test_rule("#00FF00", 3, "Top")), 3.3);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::Active
    );
}

#[test]
fn test_event_reports_missing_targets_and_stopped_lighting() {
    let mut h = harness(settings(BaseSource::Static));
    h.engine
        .handle(Command::TestEvent(test_rule("#FF0000", 2, "Top")), 0.0);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::NotRunning
    );
    h.engine.handle(Command::SetRunning(true), 0.1);
    run_until(&mut h.engine, 0.1, 0.4, 0.016);
    h.engine
        .handle(Command::TestEvent(test_rule("#FF0000", 2, "Top")), 0.5);
    let report = h.engine.event_report().expect("report");
    assert_eq!(
        (report.status, report.disconnected),
        (EventStatus::Disconnected, 1)
    );
    let mut rule = test_rule("#FF0000", 2, "Top");
    rule.target = Some("group:Nowhere".into());
    h.engine.handle(Command::TestEvent(rule), 0.6);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::NoTargets
    );
    h.engine
        .handle(Command::TestEvent(test_rule("red", 2, "Top")), 0.7);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::InvalidColor
    );
}

#[test]
fn device_disconnect_during_an_event_interrupts_it() {
    let mut h = running_static();
    h.engine
        .handle(Command::TestEvent(test_rule("#FF0000", 2, "All")), 0.6);
    run_until(&mut h.engine, 0.6, 0.9, 0.016);
    h.devices.0.lock().expect("devices").statuses.clear();
    run_until(&mut h.engine, 0.9, 1.2, 0.016);
    assert_eq!(
        h.engine.event_report().expect("report").status,
        EventStatus::Interrupted
    );
}

#[test]
fn saved_events_keep_their_soft_pulse() {
    let mut settings = settings(BaseSource::Static);
    settings.event_rules.insert(
        "Warning".into(),
        EventRule {
            color: Some("#FF0000".into()),
            duration: Some(1.0),
            intensity: Some(1.0),
            mask: Some("pixels:16,17".into()),
            ..EventRule::default()
        },
    );
    let mut h = harness(settings);
    h.devices.connect(&device(), 18);
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    let base = last_frame(&h);
    h.engine.handle(Command::EmitEvent("Warning".into()), 0.6);
    // The soft envelope peaks at 24% and is already fading at 60%.
    run_until(&mut h.engine, 0.6, 0.84, 0.016);
    let peak = last_frame(&h);
    assert!(peak[16][0] > 240, "{:?}", peak[16]);
    run_until(&mut h.engine, 0.84, 1.2, 0.016);
    let fading = last_frame(&h);
    assert!(fading[16][0] < peak[16][0], "{:?}", fading[16]);
    assert_eq!(&fading[..16], &base[..16]);
}

#[test]
fn calibration_projects_the_pattern_and_restores_the_live_light() {
    let mut settings = settings(BaseSource::Screen);
    settings.room.screens[0].z = 0.0;
    settings.room.lights[0].pixel_height = settings.room.screens[0].height();
    settings.room_preview = true;
    let mut h = harness(settings);
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    // Stopped: calibration previews without publishing to devices.
    let request = CalibrationRequest {
        pattern: Pattern::HorizontalBands,
        send_to_lights: false,
    };
    h.engine.handle(Command::Calibrate(Some(request)), 0.0);
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    assert!(
        h.devices.published().is_empty(),
        "nothing reaches devices while stopped"
    );
    assert_eq!(
        h.display.0.lock().expect("display").captures,
        0,
        "no screen capture"
    );
    let view = h.engine.take_view().expect("view");
    let preview = &view.preview[&screenglow_core::model::LightId::new("lamp")];
    assert!(
        preview[17][0] > 200 && preview[17][2] < 60,
        "top is red: {:?}",
        preview[17]
    );
    assert!(
        preview[0][0] > 150 && preview[0][2] > 150,
        "bottom is magenta: {:?}",
        preview[0]
    );
    assert!(view.bands > 0 && !view.palette.is_empty());
    // Running and sending: devices receive the same colors.
    h.devices.connect(&device(), 18);
    h.engine.handle(Command::SetRunning(true), 0.6);
    h.engine.handle(
        Command::Calibrate(Some(CalibrationRequest {
            send_to_lights: true,
            ..request
        })),
        0.6,
    );
    // Wait for the connection confirmation on the top points to finish.
    run_until(&mut h.engine, 0.6, 1.8, 0.016);
    let sent = last_frame(&h);
    assert_eq!(sent[17], preview[17]);
    assert_eq!(sent[0], preview[0]);
    // Ending calibration resumes the captured display (a uniform gray frame here).
    h.engine.handle(Command::Calibrate(None), 1.8);
    run_until(&mut h.engine, 1.8, 2.3, 0.016);
    assert!(h.display.0.lock().expect("display").captures > 0);
    let live = last_frame(&h);
    assert!(
        live.iter()
            .all(|color| color[0] == color[1] && color[1] == color[2]),
        "{live:?}"
    );
    assert!(h.engine.calibration().is_none());
}

#[test]
fn animated_calibration_paces_view_updates() {
    let mut settings = settings(BaseSource::Screen);
    settings.room_preview = true;
    let mut h = harness(settings);
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    h.devices.connect(&device(), 18);
    h.engine.handle(Command::SetRunning(true), 0.0);
    h.engine.handle(
        Command::Calibrate(Some(CalibrationRequest {
            pattern: Pattern::MovingMarker,
            send_to_lights: false,
        })),
        0.0,
    );
    let mut views = 0;
    let mut now = 0.0;
    while now < 4.0 {
        h.engine.tick(now);
        if now >= 2.0 && h.engine.take_view().is_some() {
            views += 1;
        } else if now < 2.0 {
            let _ = h.engine.take_view();
        }
        now += 0.001;
    }
    // Two seconds at the 15 Hz preview cadence plus link-status polls (150 ms).
    assert!(views <= 2 * (15 + 7) + 2, "{views} view updates in two seconds");
}

#[test]
fn animation_and_events_reuse_each_models_spatial_plan() {
    use screenglow_core::model::ProjectionModel;
    for &projection in ProjectionModel::ALL {
        let mut settings = settings(BaseSource::Screen);
        settings.projection = projection;
        settings.room_preview = true;
        let mut h = harness(settings.clone());
        h.engine.set_presence(Presence {
            window_visible: true,
            ..Presence::default()
        });
        h.devices.connect(&device(), 18);
        h.engine.handle(Command::SetRunning(true), 0.0);
        h.engine.handle(
            Command::Calibrate(Some(CalibrationRequest {
                pattern: Pattern::MovingMarker,
                send_to_lights: true,
            })),
            0.0,
        );
        run_until(&mut h.engine, 0.0, 0.8, 0.005);
        let warm = h.engine.bake_stats();
        assert_eq!(warm.bakes, 1, "{projection:?}");
        h.engine.handle(Command::EmitEvent("Warning".into()), 0.81);
        run_until(&mut h.engine, 0.81, 2.4, 0.005);
        let after = h.engine.bake_stats();
        assert_eq!(after.bakes, warm.bakes);
        assert_eq!(after.signatures, warm.signatures);
        assert!(after.hits > warm.hits);
        assert_eq!(h.display.0.lock().expect("display").captures, 0);
        settings.room.screens[0].name = "Renamed display".into();
        h.engine.apply_settings(Arc::new(settings.clone()), 2.41);
        run_until(&mut h.engine, 2.41, 2.6, 0.005);
        assert_eq!(h.engine.bake_stats().bakes, warm.bakes);
        settings.room.lights[0].x += 0.5;
        h.engine.apply_settings(Arc::new(settings), 2.61);
        run_until(&mut h.engine, 2.61, 2.8, 0.005);
        assert_eq!(h.engine.bake_stats().bakes, warm.bakes + 1);
    }
}

#[test]
fn hiding_stopped_calibration_suspends_animation_without_discarding_its_plan() {
    let mut h = harness(settings(BaseSource::Screen));
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    h.engine.handle(
        Command::Calibrate(Some(CalibrationRequest {
            pattern: Pattern::MovingMarker,
            send_to_lights: false,
        })),
        0.0,
    );
    run_until(&mut h.engine, 0.0, 0.5, 0.01);
    let initial = h.engine.bake_stats();
    assert_eq!(initial.bakes, 1);
    h.engine.set_presence(Presence::default());
    h.engine.tick(0.6);
    assert!(h.engine.next_deadline().is_none());
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    run_until(&mut h.engine, 1.0, 1.5, 0.01);
    assert_eq!(h.engine.bake_stats().bakes, 1);
}

// ----- SDR color enhancement: Color Vibrance and Shadow Depth ---------------------------

use screenglow_core::model::ProjectionModel;

/// A 128×72 frame: `background` with a `color` block over the center of the picture.
fn block_frame(background: [u8; 3], color: [u8; 3]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(CAPTURE_BYTES);
    for y in 0..72 {
        for x in 0..128 {
            let inside = (55..73).contains(&x) && (25..45).contains(&y);
            frame.extend(if inside { color } else { background });
        }
    }
    frame
}

/// A running Screen scene showing `frame`, settled for one second.
fn running_screen(mut settings: Settings, frame: Vec<u8>) -> Harness {
    settings.lamp_confirmations = false;
    let mut h = harness(settings);
    h.display.0.lock().expect("display").frame = frame;
    h.devices.connect(&device(), 18);
    h.engine.handle(Command::SetRunning(true), 0.0);
    run_until(&mut h.engine, 0.0, 1.0, 0.016);
    h
}

fn with(mut settings: Settings, change: impl FnOnce(&mut Settings)) -> Arc<Settings> {
    change(&mut settings);
    Arc::new(settings)
}

fn saturation(colors: &[[u8; 3]]) -> f64 {
    colors
        .iter()
        .map(|c| {
            let high = f64::from(c[0].max(c[1]).max(c[2]));
            let low = f64::from(c[0].min(c[1]).min(c[2]));
            if high == 0.0 { 0.0 } else { (high - low) / high }
        })
        .sum::<f64>()
        / colors.len() as f64
}

#[test]
fn switching_presets_with_only_cosmetic_differences_keeps_the_baked_plan() {
    use screenglow_core::scenario::Scenario;

    let mut scene = settings(BaseSource::Screen);
    scene.select_scenario(Scenario::Cinema);
    let cinema = scene.clone();
    scene.select_scenario(Scenario::Gaming);
    scene.spread = cinema.spread;
    scene.capture_rate = cinema.capture_rate;
    scene.composition_rate = cinema.composition_rate;
    scene.audio_effects = cinema.audio_effects;
    scene.color_vibrance = 0.7;
    scene.select_scenario(Scenario::Cinema);
    let mut h = running_screen(scene.clone(), block_frame([245; 3], [242, 22, 24]));
    let before = h.engine.bake_stats();
    let published = h.devices.published().len();

    scene.select_scenario(Scenario::Gaming);
    h.engine.apply_settings(Arc::new(scene), 1.0);
    run_until(&mut h.engine, 1.0, 2.0, 0.016);

    assert_eq!(h.engine.bake_stats().bakes, before.bakes);
    assert_eq!(h.engine.bake_stats().invalidations, before.invalidations);
    let output = h.devices.published();
    assert!(output.len() > published);
    assert!(
        output[published..]
            .iter()
            .all(|frames| frames.contains_key(&device()))
    );
}

#[test]
fn vibrance_changes_live_on_an_unchanged_capture_without_rebaking() {
    for projection in [
        ProjectionModel::Physical,
        ProjectionModel::Cone,
        ProjectionModel::Directional,
    ] {
        let mut base = settings(BaseSource::Screen);
        base.projection = projection;
        let mut h = running_screen(base.clone(), block_frame([245; 3], [242, 22, 24]));
        let natural = last_frame(&h);
        let bakes = h.engine.bake_stats().bakes;
        let publishes = h.devices.published().len();
        h.engine
            .apply_settings(with(base.clone(), |s| s.color_vibrance = 1.0), 1.0);
        run_until(&mut h.engine, 1.0, 2.0, 0.016);
        let vivid = last_frame(&h);
        assert!(
            saturation(&vivid) > saturation(&natural) + 0.05,
            "{projection:?}: {} → {}",
            saturation(&natural),
            saturation(&vivid)
        );
        assert_eq!(
            h.engine.bake_stats().bakes,
            bakes,
            "{projection:?}: no rebake for a color control"
        );
        assert!(
            h.devices.published()[publishes..]
                .iter()
                .all(|frames| frames.contains_key(&device())),
            "{projection:?}: the device output never restarts"
        );
        h.engine
            .apply_settings(with(base, |s| s.color_vibrance = 0.0), 2.0);
        run_until(&mut h.engine, 2.0, 3.0, 0.016);
        assert_eq!(
            last_frame(&h),
            natural,
            "{projection:?}: zero restores the exact natural colors"
        );
    }
}

#[test]
fn neutral_scenes_stay_neutral_with_full_vibrance() {
    let base = settings(BaseSource::Screen);
    for frame in [block_frame([150; 3], [200; 3]), block_frame([30; 3], [240; 3])] {
        let natural = last_frame(&running_screen(base.clone(), frame.clone()));
        let vivid = last_frame(&running_screen(
            with(base.clone(), |s| s.color_vibrance = 1.0).as_ref().clone(),
            frame,
        ));
        assert_eq!(vivid, natural);
        assert!(vivid.iter().all(|c| c[0] == c[1] && c[1] == c[2]), "{vivid:?}");
    }
}

#[test]
fn dark_scenes_are_not_lifted_by_vibrance() {
    // Traditional Ambilight: brightness-weighted region colors.
    let base = with(settings(BaseSource::Screen), |s| {
        s.sampling = screenglow_core::model::SamplingModel::Ambilight;
    })
    .as_ref()
    .clone();
    let peak = |c: &[u8; 3]| c[0].max(c[1]).max(c[2]);
    // A small bright light on black, and a sparse light in a dim room (letterbox crop applies).
    for frame in [block_frame([8; 3], [250, 140, 27]), sparse_lights_frame()] {
        let natural = last_frame(&running_screen(base.clone(), frame.clone()));
        let vivid = last_frame(&running_screen(
            with(base.clone(), |s| s.color_vibrance = 1.0).as_ref().clone(),
            frame,
        ));
        for (n, v) in natural.iter().zip(&vivid) {
            if peak(n) < 48 {
                assert!(peak(v) <= peak(n) + 1, "shadow lifted: {n:?} → {v:?}");
            } else {
                assert!(peak(v) + 2 >= peak(n), "highlight lost: {n:?} → {v:?}");
                assert!(peak(v) <= peak(n) + 8, "highlight overdriven: {n:?} → {v:?}");
            }
        }
    }
}

/// A dim gray room (value 20) with two small lights near the top and bottom edges.
fn sparse_lights_frame() -> Vec<u8> {
    let mut frame = Vec::with_capacity(CAPTURE_BYTES);
    for y in 0..72 {
        for x in 0..128 {
            let color = if (60..66).contains(&x) && (6..10).contains(&y) {
                [255, 200, 40]
            } else if (20..26).contains(&x) && (60..64).contains(&y) {
                [40, 120, 255]
            } else {
                [20, 20, 20]
            };
            frame.extend(color);
        }
    }
    frame
}

#[test]
fn shadow_depth_deepens_dark_light_and_keeps_full_scale() {
    let base = settings(BaseSource::Screen);
    let mut h = running_screen(base.clone(), block_frame([60; 3], [60; 3]));
    let natural = last_frame(&h);
    h.engine.apply_settings(with(base, |s| s.shadow_depth = 1.0), 1.0);
    run_until(&mut h.engine, 1.0, 2.0, 0.016);
    let deep = last_frame(&h);
    assert!(
        deep.iter().zip(&natural).all(|(d, n)| d[0] < n[0]),
        "{natural:?} → {deep:?}"
    );
    let mut white = settings(BaseSource::Screen);
    white.saturation = 1.0;
    let full = last_frame(&running_screen(white.clone(), block_frame([255; 3], [255; 3])));
    let full_deep = last_frame(&running_screen(
        with(white, |s| s.shadow_depth = 1.0).as_ref().clone(),
        block_frame([255; 3], [255; 3]),
    ));
    assert_eq!(full_deep, full, "full scale stays full scale");
}

#[test]
fn events_and_manual_override_keep_their_exact_colors() {
    let mut base = settings(BaseSource::Screen);
    base.color_vibrance = 1.0;
    base.shadow_depth = 1.0;
    let mut h = running_screen(base.clone(), block_frame([245; 3], [242, 22, 24]));
    h.engine
        .handle(Command::TestEvent(test_rule("#FF0000", 2, "All")), 1.0);
    run_until(&mut h.engine, 1.0, 1.8, 0.016);
    assert!(
        last_frame(&h).iter().all(|c| *c == [255, 0, 0]),
        "{:?}",
        last_frame(&h)
    );
    run_until(&mut h.engine, 1.8, 3.5, 0.016);
    h.engine.apply_settings(
        with(base, |s| {
            s.manual_color = "#204060".into();
            s.manual_target = "All".into();
        }),
        3.5,
    );
    run_until(&mut h.engine, 3.5, 4.0, 0.016);
    assert!(last_frame(&h).iter().all(|c| *c == [32, 64, 96]));
}

#[test]
fn events_expire_to_the_current_enhanced_base() {
    let base = settings(BaseSource::Screen);
    let frame = block_frame([245; 3], [242, 22, 24]);
    let mut with_event = running_screen(base.clone(), frame.clone());
    let mut reference = running_screen(base.clone(), frame);
    with_event
        .engine
        .handle(Command::TestEvent(test_rule("#00FF00", 2, "pixels:16,17")), 1.0);
    for h in [&mut with_event, &mut reference] {
        run_until(&mut h.engine, 1.0, 1.5, 0.016);
        h.engine.apply_settings(
            with(base.clone(), |s| {
                s.color_vibrance = 0.8;
                s.shadow_depth = 0.5;
            }),
            1.5,
        );
        run_until(&mut h.engine, 1.5, 4.0, 0.016);
    }
    assert_eq!(last_frame(&with_event), last_frame(&reference));
}

#[test]
fn static_and_events_only_do_no_sampling_work() {
    for source in [BaseSource::Static, BaseSource::Events] {
        let mut s = settings(source);
        s.color_vibrance = 1.0;
        s.shadow_depth = 1.0;
        let h = running_screen(s, block_frame([245; 3], [242, 22, 24]));
        assert_eq!(h.display.0.lock().expect("display").captures, 0, "{source:?}");
    }
    let mut fixed = settings(BaseSource::Static);
    fixed.shadow_depth = 1.0;
    let deep = last_frame(&running_screen(fixed, block_frame([245; 3], [242, 22, 24])));
    let plain = last_frame(&running_screen(
        settings(BaseSource::Static),
        block_frame([245; 3], [242, 22, 24]),
    ));
    assert_eq!(deep, plain, "a fixed color is not screen-derived light");
}

#[test]
fn calibration_input_follows_the_sliders_live() {
    let mut base = settings(BaseSource::Screen);
    base.room_preview = true;
    let mut h = harness(base.clone());
    h.engine.set_presence(Presence {
        window_visible: true,
        ..Presence::default()
    });
    h.engine.handle(
        Command::Calibrate(Some(CalibrationRequest {
            pattern: Pattern::Quadrants,
            send_to_lights: false,
        })),
        0.0,
    );
    run_until(&mut h.engine, 0.0, 0.5, 0.016);
    let lamp = screenglow_core::model::LightId::new("lamp");
    let natural = h.engine.take_view().expect("view").preview[&lamp].clone();
    h.engine.apply_settings(with(base, |s| s.shadow_depth = 1.0), 0.5);
    run_until(&mut h.engine, 0.5, 1.0, 0.016);
    let deep = h.engine.take_view().expect("view").preview[&lamp].clone();
    assert_ne!(deep, natural);
    assert_eq!(h.display.0.lock().expect("display").captures, 0);
}
