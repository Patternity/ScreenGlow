//! The lighting engine: independent capture, audio, composition, status and preview rates.
//!
//! [`Engine`] owns the shared computation (one capture, one palette, one audio analysis,
//! cached spatial plans) and composes an independent frame per device. Each activity has
//! its own deadline; [`Engine::next_deadline`] lets the runner sleep until the earliest one
//! and skips activities nobody consumes. Time is injected as seconds so tests are exact.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tracing::info;

use crate::audio::{AudioBlock, AudioEngine};
use crate::calibration::Pattern;
use crate::color::{BLACK, Rgb, Rgb8, from_rgb8, parse_hex, scale};
use crate::compositor::{ComposeInput, Compositor};
use crate::engine::backend::{
    AudioMonitor, Backends, CAPTURE_BYTES, CAPTURE_HEIGHT, CAPTURE_WIDTH, DeviceOutput, DisplayBackend,
    GameLink, LinkStatus, Output, OutputFrame, ResourceUsage,
};
use crate::events::{EventDefaults, GlowEvent, LampFeedback, PulseOutcome, PulseRequest, Recipient};
use crate::frames::{FrameKind, FrameSet};
use crate::game::{
    Arbiter, FieldShape, GameOverlay, GameSession, ListenerBasis, OverlayStats, SourceReason,
    resolve_listener,
};
use crate::masks::{MaskSpec, pixel_indices};
use crate::model::{
    BaseSource, DeviceId, DisplayMode, EventRule, Light, LightId, LightIndex, LightingMode, LightingSource,
    NativeFallback, SamplingModel, Settings,
};
use crate::numeric::channel_u8;
use crate::routing::{Route, Target};
use crate::sampling::{AccentStats, Crop, LightingData, SampleLayout, Sampler};
use crate::spatial::{NativeInput, PaletteInput, PlanKey, PlanSource, RenderInput, SpatialCache};
use crate::surface::{Surface, SurfaceSampler};

/// Seconds between link-status and follow-cursor checks.
const STATUS_PERIOD: f64 = 0.15;
/// Seconds between editor preview refreshes (15 FPS).
const PREVIEW_PERIOD: f64 = 1.0 / 15.0;
/// Seconds between metrics reports.
const METRICS_PERIOD: f64 = 2.0;
/// Seconds between playback-audio reads while audio is active.
const AUDIO_PERIOD: f64 = 0.016;
/// Seconds without audio after which silence is fed to the envelope.
const AUDIO_STALE: f64 = 0.10;
/// Audio modulation at or below this depth is ignored.
const AUDIO_FLOOR: f64 = 0.004;
/// While dragging, a cached bake is reused for this many seconds (rebakes at most 10 Hz).
const DRAG_REBAKE: f64 = 0.10;
/// Seconds between game session polls while games are connected (field staleness, status).
const GAME_POLL: f64 = 0.10;
/// Seconds of the smoothed transition when the base source changes.
const TRANSITION_SECONDS: f64 = 0.25;
/// Minimum smoothing time constant during a source transition.
const TRANSITION_TAU: f64 = 0.07;

/// Names of the built-in events offered by the editor.
pub const EVENT_NAMES: [&str; 6] = [
    "Task completed",
    "Tests passed",
    "Tests failed",
    "Warning",
    "Connection established",
    "Audio output changed",
];

/// The event that confirms a new device connection.
pub const CONNECTION_EVENT: &str = "Connection established";
/// The event that confirms a change of the default audio output.
pub const AUDIO_OUTPUT_EVENT: &str = "Audio output changed";

/// What the user interface currently shows; drives preview and audio-meter consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Presence {
    /// The window is mapped and not minimized.
    pub window_visible: bool,
    /// The audio controls are visible (the level meter is a consumer).
    pub audio_tab_visible: bool,
    /// A display or light is being dragged in the room editor.
    pub dragging: bool,
}

const WINDOW_SCAN_INTERVAL: f64 = 0.125;
const WINDOW_FOCUS_DEBOUNCE: f64 = 0.22;

#[derive(Debug, Default)]
struct WindowFocus {
    next_scan: f64,
    candidate: Option<(super::backend::WindowIdentity, f64)>,
    accepted: Option<super::backend::WindowTarget>,
}

impl WindowFocus {
    fn observe(&mut self, target: Option<super::backend::WindowTarget>, now: f64) {
        let Some(target) = target else {
            // Foreground ScreenGlow and transient UI do not replace the usable window.
            self.candidate = None;
            return;
        };
        if self
            .accepted
            .as_ref()
            .is_some_and(|accepted| accepted.identity == target.identity)
        {
            self.accepted = Some(target);
            self.candidate = None;
        } else if let Some((_, since)) = self.candidate.filter(|(id, _)| *id == target.identity) {
            if now - since >= WINDOW_FOCUS_DEBOUNCE {
                self.accepted = Some(target);
                self.candidate = None;
            }
        } else {
            self.candidate = Some((target.identity, now));
        }
    }
}

/// A discrete request from the user interface.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Start or stop lighting.
    SetRunning(bool),
    /// Rediscover display outputs.
    RefreshDisplays,
    /// Request a fresh list of selectable windows.
    RefreshWindows,
    /// Set or clear the process-local pinned window.
    PinWindow {
        display: String,
        window: Option<super::backend::WindowTarget>,
    },
    /// Emit a named event now.
    EmitEvent(String),
    /// Request a device power state.
    SetPower(DeviceId, bool),
    /// Sends explicit power commands to the configured physical fixtures (not emulated ones).
    SetAllPower(bool),
    /// Record the point count a scan advertised for a newly added device.
    ProvisionalCapacity(DeviceId, u16),
    /// Emit an unsaved event built from the rule's fields through the normal event path.
    TestEvent(EventRule),
    /// Start, change or (with `None`) end a calibration session.
    Calibrate(Option<CalibrationRequest>),
}

/// A calibration session: a synthetic test image replaces the captured display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalibrationRequest {
    /// The test image.
    pub pattern: Pattern,
    /// Whether running lights receive the calibration colors; otherwise they keep their
    /// last frame and only the editor preview shows the result.
    pub send_to_lights: bool,
}

/// The state of the last Test Event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventStatus {
    /// Pulses started and are visible.
    Active,
    /// Every pulse finished; the lights show the current base frame again.
    Completed,
    /// A recipient disconnected or was powered off while the event was visible.
    Interrupted,
    /// Lighting is stopped, so nothing receives events.
    NotRunning,
    /// No light matches the target.
    NoTargets,
    /// Matching devices are not connected or are powered off.
    Disconnected,
    /// The mask selects no point of any matching light.
    NoPoints,
    /// An active pulse of the same priority absorbed the event.
    Suppressed,
    /// The previous pulse's cooldown is still running.
    Cooldown,
    /// A higher-priority pulse is active.
    HigherPriority,
    /// The color is not a `#RRGGBB` value.
    InvalidColor,
}

impl EventStatus {
    /// A short user-facing description.
    pub fn label(self) -> &'static str {
        match self {
            EventStatus::Active => "Event active",
            EventStatus::Completed => "Event completed",
            EventStatus::Interrupted => "Device disconnected during the event",
            EventStatus::NotRunning => "Lighting is stopped: start lighting to test events",
            EventStatus::NoTargets => "No matching targets",
            EventStatus::Disconnected => "Device disconnected",
            EventStatus::NoPoints => "The selected range has no points on the target",
            EventStatus::Suppressed => "Event suppressed: an equal-priority event is active",
            EventStatus::Cooldown => "Cooldown active",
            EventStatus::HigherPriority => "Higher-priority event active",
            EventStatus::InvalidColor => "Invalid event color",
        }
    }
}

/// The outcome of the last Test Event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EventReport {
    /// Increments with every test.
    pub serial: u64,
    /// Current state.
    pub status: EventStatus,
    /// Physical devices that started a pulse.
    pub devices: usize,
    /// Virtual emitters that started a pulse.
    pub emitters: usize,
    /// Points the started pulses touch.
    pub points: usize,
    /// Matching devices that were disconnected or powered off.
    pub disconnected: usize,
    /// Engine time when the longest pulse ends.
    pub ends_at: f64,
}

/// What one emission reached.
#[derive(Debug, Default)]
struct Emission {
    matched: usize,
    devices: usize,
    emitters: usize,
    points: usize,
    disconnected: usize,
    pointless: usize,
    outcomes: Vec<PulseOutcome>,
    recipients: Vec<Recipient>,
    ends_at: f64,
}

/// Timing and throughput figures of the last metrics window.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Metrics {
    /// Captures per second.
    pub capture_fps: f64,
    /// Mean capture time in milliseconds.
    pub capture_ms: f64,
    /// Mean sampling time in milliseconds.
    pub sampling_ms: f64,
    /// Compositions per second.
    pub composition_fps: f64,
    /// Mean spatial render time in milliseconds.
    pub spatial_ms: f64,
    /// Mean composition time in milliseconds.
    pub compose_ms: f64,
    /// Duration of the last bake in milliseconds.
    pub bake_ms: f64,
    /// Process CPU usage in percent of one core.
    pub cpu_percent: f64,
    /// Resident memory in MiB.
    pub rss_mib: f64,
}

/// How a game session currently relates to the base light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameSessionState {
    /// Its field drives the base light.
    Active,
    /// It has a fresh field but another source owns the base.
    Standby,
    /// It is connected but its field is stale or has not arrived.
    Waiting,
    /// It sends events only.
    EventsOnly,
}

impl GameSessionState {
    /// A short user-facing label.
    pub fn label(self) -> &'static str {
        match self {
            GameSessionState::Active => "Active",
            GameSessionState::Standby => "Standby",
            GameSessionState::Waiting => "Waiting for frames",
            GameSessionState::EventsOnly => "Events only",
        }
    }
}

/// One connected game, for the interface.
#[derive(Debug, Clone, PartialEq)]
pub struct GameSessionView {
    /// Opaque session identifier.
    pub id: String,
    /// Self-declared application ID.
    pub application_id: String,
    /// Self-declared application name.
    pub application_name: String,
    /// Negotiated field topology.
    pub field: Option<FieldShape>,
    /// Negotiated maximum field rate.
    pub max_fps: u32,
    /// Measured incoming field rate.
    pub fps: f64,
    /// State relative to the base light.
    pub state: GameSessionState,
    /// Whether the session may send events.
    pub events_granted: bool,
    /// Its accepted events that are active now.
    pub events: usize,
}

/// Game integration state for the interface.
#[derive(Debug, Clone, PartialEq)]
pub struct GameView {
    /// Connected sessions in authorization order.
    pub sessions: Vec<GameSessionView>,
    /// The session whose field drives the base light.
    pub owner: Option<String>,
    /// Why the base source is what it is.
    pub reason: SourceReason,
    /// The latest field of the owner, while the preview is visible.
    pub field: Option<(FieldShape, Arc<[u8]>)>,
    /// Game events in the overlay.
    pub overlay: OverlayStats,
    /// Resolved Listener Anchor.
    pub listener: ListenerBasis,
}

impl Default for GameView {
    fn default() -> Self {
        Self {
            sessions: Vec::new(),
            owner: None,
            reason: SourceReason::Configured,
            field: None,
            overlay: OverlayStats::default(),
            listener: ListenerBasis::new([0.0; 3], 0.0),
        }
    }
}

/// A snapshot of engine state for the user interface.
#[derive(Debug, Clone, Default)]
pub struct EngineView {
    /// Whether lighting is running.
    pub running: bool,
    /// The output currently captured (manual or followed).
    pub active: String,
    /// Known outputs.
    pub outputs: Vec<Output>,
    /// Link status per device.
    pub statuses: Arc<HashMap<DeviceId, LinkStatus>>,
    /// Native point counts reported or advertised per device.
    pub capacities: Arc<HashMap<DeviceId, u16>>,
    /// Audio monitor status text.
    pub audio_status: String,
    /// Audio level meter from 0 to 1.
    pub audio_meter: f64,
    /// The current default audio output.
    pub audio_sink: Option<String>,
    /// Preview colors per light, already gated by device power.
    pub preview: Arc<HashMap<LightId, Vec<Rgb8>>>,
    /// Capture/processing status line or the current error.
    pub status_line: String,
    /// A current error obtaining the configured screen input.
    pub capture_error: String,
    /// Current window source label, if a window is captured.
    pub captured_window: Option<String>,
    /// Last eligible foreground window chosen by the debounce.
    pub focused_window: Option<super::backend::WindowTarget>,
    /// Windows listed by the last explicit discovery request.
    pub windows: Arc<[super::backend::WindowTarget]>,
    /// Whether the backend offers individual window capture.
    pub window_capture_supported: bool,
    /// The latest metrics window.
    pub metrics: Metrics,
    /// The last Test Event and its state.
    pub event_report: Option<EventReport>,
    /// The running calibration session.
    pub calibration: Option<CalibrationRequest>,
    /// Horizontal bands of the current screen palette (while the preview is visible).
    pub bands: usize,
    /// The current screen palette (whole frame, then bands; L/C/R/ambient each) while the
    /// preview is visible; empty otherwise.
    pub palette: Arc<[Rgb8]>,
    /// How the sampler grouped the latest analyzed screen image (dark-border trim and
    /// bands) while the window is visible; `None` without a screen image.
    pub sampling: Option<SampleLayout>,
    /// Game integration state.
    pub game: GameView,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ImageInput {
    Display(Output),
    Pattern(crate::calibration::Pattern),
    Window(super::backend::WindowIdentity),
}

/// What an analysis of a source frame must provide: the sampling policy and whether accent
/// statistics are needed (Color Vibrance in use).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Need {
    sampling: SamplingModel,
    black_bars: bool,
    accents: bool,
}

/// The analysis of one source frame under the configured sampling policy.
///
/// Physical sampling reads the complete, unmodified frame into a [`Surface`]; Traditional
/// Ambilight runs the reference sampler with steady black-bar removal (or none). Both
/// policies analyze the same held frame, so switching re-analyzes without a new capture.
#[derive(Debug, Default)]
struct Analysis {
    sampler: Sampler,
    surface_sampler: SurfaceSampler,
    done: Option<Need>,
    data: Option<LightingData>,
    accents: AccentStats,
    surface: Surface,
}

impl Analysis {
    fn analyze(&mut self, frame: &[u8], need: Need) {
        match need.sampling {
            SamplingModel::Physical => {
                self.surface_sampler.sample_into(
                    frame,
                    CAPTURE_WIDTH,
                    CAPTURE_HEIGHT,
                    need.accents,
                    &mut self.surface,
                );
                self.data = None;
            }
            SamplingModel::Ambilight => {
                let crop = if need.black_bars { Crop::Stable } else { Crop::Off };
                let accents = need.accents.then_some(&mut self.accents);
                self.data =
                    Some(
                        self.sampler
                            .sample_cropped(frame, CAPTURE_WIDTH, CAPTURE_HEIGHT, crop, accents),
                    );
            }
        }
        self.done = Some(need);
    }

    fn ready(&self) -> bool {
        self.done.is_some()
    }

    /// Forgets the analysis; returns whether there was one.
    fn clear(&mut self) -> bool {
        self.data = None;
        self.done.take().is_some()
    }

    /// Whether the held analysis must be redone to provide `need`.
    fn stale(&self, need: Need) -> bool {
        self.done.is_some_and(|done| {
            done.sampling != need.sampling
                || (need.sampling == SamplingModel::Ambilight && done.black_bars != need.black_bars)
                || (need.accents && !done.accents)
        })
    }

    fn palette(&self, generation: u64, vibrance: f64) -> Option<PaletteInput<'_>> {
        let done = self.done?;
        let enhance = vibrance > 0.0 && done.accents;
        match done.sampling {
            SamplingModel::Physical if enhance => Some(PaletteInput::physical_enhanced(
                generation,
                &self.surface,
                vibrance,
            )),
            SamplingModel::Physical => Some(PaletteInput::physical(generation, &self.surface)),
            SamplingModel::Ambilight => self.data.as_ref().map(|data| PaletteInput {
                generation,
                data,
                accents: enhance.then_some(&self.accents),
                vibrance,
                surface: None,
            }),
        }
    }

    /// The traditional sampler's grouping (crop and bands); `None` for Physical sampling.
    fn layout(&self) -> Option<SampleLayout> {
        self.done
            .filter(|done| done.sampling == SamplingModel::Ambilight)
            .map(|_| self.sampler.layout())
    }

    /// Palette bands of the analysis.
    fn bands(&self) -> Option<usize> {
        let done = self.done?;
        match done.sampling {
            SamplingModel::Physical => Some(self.surface.regions.bands.len()),
            SamplingModel::Ambilight => self.data.as_ref().map(|data| data.bands.len()),
        }
    }
}

/// Captured frames of the active output and their analyzed palette.
#[derive(Debug)]
struct ScreenSource {
    input: ImageInput,
    current: Box<[u8]>,
    previous: Box<[u8]>,
    primed: bool,
    started_at: f64,
    analysis: Analysis,
    generation: u64,
    capture_ms: f64,
    sample_ms: f64,
}

impl ScreenSource {
    fn new(input: ImageInput, now: f64) -> Self {
        Self {
            input,
            current: vec![0; CAPTURE_BYTES].into_boxed_slice(),
            previous: vec![0; CAPTURE_BYTES].into_boxed_slice(),
            primed: false,
            started_at: now,
            analysis: Analysis::default(),
            generation: 0,
            capture_ms: 0.0,
            sample_ms: 0.0,
        }
    }

    /// Captures once and re-analyzes only if the reduced frame changed, under the sampling
    /// policy of `need` (accent statistics only when Color Vibrance is in use).
    fn sample(
        &mut self,
        display: Option<&mut (dyn DisplayBackend + 'static)>,
        now: f64,
        need: Need,
        next_generation: &mut u64,
    ) -> Result<bool, String> {
        let started = std::time::Instant::now();
        match &self.input {
            ImageInput::Display(output) => display
                .ok_or("Screen capture is unavailable: no display backend")?
                .capture(output, &mut self.current)
                .map_err(|error| error.to_string())?,
            ImageInput::Window(window) => {
                if !display
                    .ok_or("Window capture is unavailable: no display backend")?
                    .capture_window(*window, &mut self.current)
                    .map_err(|error| error.to_string())?
                {
                    return Ok(false);
                }
            }
            ImageInput::Pattern(pattern) => {
                pattern.render(now, CAPTURE_WIDTH, CAPTURE_HEIGHT, &mut self.current);
            }
        }
        self.capture_ms = started.elapsed().as_secs_f64() * 1000.0;
        let sampled = std::time::Instant::now();
        if !self.primed || self.current != self.previous {
            self.analysis.analyze(&self.current, need);
            *next_generation += 1;
            self.generation = *next_generation;
            std::mem::swap(&mut self.current, &mut self.previous);
            self.primed = true;
        }
        self.sample_ms = sampled.elapsed().as_secs_f64() * 1000.0;
        Ok(true)
    }

    /// Re-analyzes the last analyzed frame when the sampling policy changed or Color
    /// Vibrance was turned on for an unchanged capture; returns whether anything was done.
    fn ensure(&mut self, need: Need, next_generation: &mut u64) -> bool {
        if !self.analysis.stale(need) {
            return false;
        }
        self.analysis.analyze(&self.previous, need);
        *next_generation += 1;
        self.generation = *next_generation;
        true
    }

    fn palette(&self, vibrance: f64) -> Option<PaletteInput<'_>> {
        self.analysis.palette(self.generation, vibrance)
    }

    fn layout(&self) -> Option<SampleLayout> {
        self.analysis.layout()
    }
}

/// A synthetic display image for calibration, sampled like a capture.
#[derive(Debug)]
struct CalibrationSource {
    request: CalibrationRequest,
    started: f64,
    frame: Box<[u8]>,
    previous: Box<[u8]>,
    analysis: Analysis,
    generation: u64,
    next_frame: f64,
}

impl CalibrationSource {
    fn new(request: CalibrationRequest, now: f64) -> Self {
        Self {
            request,
            started: now,
            frame: vec![0; CAPTURE_BYTES].into_boxed_slice(),
            previous: vec![0; CAPTURE_BYTES].into_boxed_slice(),
            analysis: Analysis::default(),
            generation: 0,
            next_frame: now,
        }
    }

    /// Renders and samples the pattern when it is due; static patterns render once.
    fn update(&mut self, now: f64, rate: u32, need: Need, next_generation: &mut u64) {
        if self.analysis.ready() && (!self.request.pattern.is_animated() || now < self.next_frame) {
            return;
        }
        self.next_frame = advance_due(self.next_frame, now, rate);
        self.request
            .pattern
            .render(now - self.started, CAPTURE_WIDTH, CAPTURE_HEIGHT, &mut self.frame);
        if self.analysis.ready() && self.frame == self.previous {
            return;
        }
        self.analysis.analyze(&self.frame, need);
        std::mem::swap(&mut self.frame, &mut self.previous);
        *next_generation += 1;
        self.generation = *next_generation;
    }

    /// Re-analyzes the last pattern image; see [`ScreenSource::ensure`].
    fn ensure(&mut self, need: Need, next_generation: &mut u64) -> bool {
        if !self.analysis.stale(need) {
            return false;
        }
        self.analysis.analyze(&self.previous, need);
        *next_generation += 1;
        self.generation = *next_generation;
        true
    }

    fn palette(&self, vibrance: f64) -> Option<PaletteInput<'_>> {
        self.analysis.palette(self.generation, vibrance)
    }

    fn layout(&self) -> Option<SampleLayout> {
        self.analysis.layout()
    }
}

/// Inputs that decide whether the spatial render must run again.
#[derive(Debug, Clone, PartialEq)]
struct BaseKey {
    plan: u64,
    palette: Option<u64>,
    static_color: Rgb,
    native: Option<u64>,
    brightness: f64,
    saturation: f64,
    vibrance: f64,
    shadow: f64,
    gains: Vec<(LightId, f64, MaskSpec)>,
}

/// The owner's latest field, as rendered.
#[derive(Debug, Clone)]
struct NativeField {
    session: String,
    shape: FieldShape,
    sequence: u32,
    rgb: Arc<[u8]>,
}

/// Measures a session's incoming field rate over windows of at least one second.
#[derive(Debug, Clone, Copy)]
struct RateMeter {
    count: u64,
    at: f64,
    fps: f64,
}

/// Engine-side state of game integration.
#[derive(Debug)]
struct GameState {
    link: Option<Box<dyn GameLink>>,
    sessions: Vec<GameSession>,
    arbiter: Arbiter,
    selected: Option<String>,
    native: Option<NativeField>,
    native_generation: u64,
    overlay: GameOverlay,
    listener: ListenerBasis,
    rates: HashMap<String, RateMeter>,
    dirty: bool,
    next_poll: f64,
    last_source: Option<PlanSource>,
    last_owner: Option<String>,
    game_fallback_since: Option<f64>,
    transition_until: f64,
    reason: SourceReason,
}

impl std::fmt::Debug for dyn GameLink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("GameLink")
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Counters {
    captures: u32,
    compositions: u32,
    capture_ms: f64,
    sample_ms: f64,
    spatial_ms: f64,
    compose_ms: f64,
}

/// A device's point count and whether the hardware itself reported it.
#[derive(Debug, Clone, Copy)]
struct Capacity {
    points: u16,
    confirmed: bool,
}

/// The portable lighting engine.
pub struct Engine {
    settings: Arc<Settings>,
    lights: LightIndex,
    presence: Presence,
    running: bool,
    display: Option<Box<dyn DisplayBackend>>,
    audio: Option<Box<dyn AudioMonitor>>,
    devices: Box<dyn DeviceOutput>,
    resources: Option<fn() -> Option<ResourceUsage>>,
    outputs: Vec<Output>,
    active: String,
    candidate: Option<String>,
    candidate_since: f64,
    source: Option<ScreenSource>,
    window_focus: WindowFocus,
    pinned_windows: HashMap<String, super::backend::WindowTarget>,
    failed_window: Option<(super::backend::WindowIdentity, f64)>,
    calibration: Option<CalibrationSource>,
    test_serial: u64,
    test_recipients: Vec<Recipient>,
    palette_generation: u64,
    analyzer: Option<AudioEngine>,
    audio_generation: u64,
    last_audio_sink: Option<String>,
    last_audio: f64,
    last_audio_pump: f64,
    feedback: LampFeedback,
    compositor: Compositor,
    cache: SpatialCache,
    plan_key: Option<PlanKey>,
    dirty: Dirty,
    base_key: Option<BaseKey>,
    base_frames: FrameSet,
    shared_display_frames: FrameSet,
    shared_display_keys: Vec<(PlanKey, Option<usize>)>,
    additional_sources: Vec<ScreenSource>,
    next_additional_capture: f64,
    rendered: FrameSet,
    rendered_generation: u64,
    preview_generation: u64,
    published: Option<HashMap<DeviceId, OutputFrame>>,
    scratch: Vec<Rgb8>,
    physical_power: HashMap<DeviceId, bool>,
    capacities: HashMap<DeviceId, Capacity>,
    emitter_pulses_active: bool,
    last_dynamic: bool,
    last_baked_at: f64,
    next_status: f64,
    next_audio: f64,
    next_capture: f64,
    next_compose: f64,
    next_preview: f64,
    last_composition: f64,
    measure_at: f64,
    cpu_at: Option<f64>,
    counters: Counters,
    error: String,
    view: EngineView,
    game: GameState,
}

/// What must be recomputed or republished.
#[derive(Debug, Clone, Copy)]
struct Dirty {
    /// Geometry may have changed: check the cache signature before the next bake.
    layout: bool,
    /// Inputs changed: render and compose at the next composition deadline.
    compose: bool,
    /// The user-interface snapshot changed.
    view: bool,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Engine")
            .field("running", &self.running)
            .field("active", &self.active)
            .field("plan_key", &self.plan_key)
            .finish_non_exhaustive()
    }
}

/// `max(previous + period, now + period / 2)`: never replays missed slots.
fn advance_due(previous: f64, now: f64, rate: u32) -> f64 {
    let period = 1.0 / f64::from(rate.max(1));
    (previous + period).max(now + period / 2.0)
}

/// Default color, priority and mask of a named event.
pub fn event_defaults(settings: &Settings, name: &str) -> EventDefaults {
    let (color, priority, mask) = match name {
        CONNECTION_EVENT => (settings.connection_color.as_str(), 0, "Top"),
        AUDIO_OUTPUT_EVENT => (settings.audio_output_color.as_str(), 1, "Top"),
        "Tests failed" => ("#DD3055", 2, "All"),
        "Warning" => ("#FFA428", 2, "All"),
        _ => ("#39DA70", 2, "All"),
    };
    EventDefaults {
        color: color.to_owned(),
        priority,
        mask: mask.to_owned(),
    }
}

impl Engine {
    /// Creates a stopped engine for `settings` with already discovered `outputs`.
    pub fn new(settings: Arc<Settings>, backends: Backends, outputs: Vec<Output>, now: f64) -> Self {
        let lights = LightIndex::new(&settings.room);
        let active = settings.active.clone();
        let window_capture_supported = backends
            .display
            .as_ref()
            .is_some_and(|backend| backend.window_capture_supported());
        let mut engine = Self {
            lights,
            presence: Presence::default(),
            running: false,
            display: backends.display,
            audio: backends.audio,
            devices: backends.devices,
            resources: backends.resources,
            outputs,
            active,
            candidate: None,
            candidate_since: 0.0,
            source: None,
            window_focus: WindowFocus::default(),
            pinned_windows: HashMap::new(),
            failed_window: None,
            calibration: None,
            test_serial: 0,
            test_recipients: Vec::new(),
            palette_generation: 0,
            analyzer: None,
            audio_generation: 0,
            last_audio_sink: None,
            last_audio: now,
            last_audio_pump: now,
            feedback: LampFeedback::new(),
            compositor: Compositor::new(),
            cache: SpatialCache::new(),
            plan_key: None,
            dirty: Dirty {
                layout: true,
                compose: true,
                view: true,
            },
            base_key: None,
            base_frames: FrameSet::new(),
            shared_display_frames: FrameSet::new(),
            shared_display_keys: Vec::new(),
            additional_sources: Vec::new(),
            next_additional_capture: 0.0,
            rendered: FrameSet::new(),
            rendered_generation: 0,
            preview_generation: 0,
            published: None,
            scratch: Vec::new(),
            physical_power: HashMap::new(),
            capacities: HashMap::new(),
            emitter_pulses_active: false,
            last_dynamic: false,
            last_baked_at: f64::NEG_INFINITY,
            next_status: now,
            next_audio: now,
            next_capture: now,
            next_compose: now,
            next_preview: now,
            last_composition: now,
            measure_at: now,
            cpu_at: None,
            counters: Counters::default(),
            error: String::new(),
            view: EngineView {
                window_capture_supported,
                ..EngineView::default()
            },
            game: GameState {
                link: None,
                sessions: Vec::new(),
                arbiter: Arbiter::new(),
                selected: None,
                native: None,
                native_generation: 0,
                overlay: GameOverlay::new(),
                listener: resolve_listener(&settings.room, &settings.active),
                rates: HashMap::new(),
                dirty: false,
                next_poll: now,
                last_source: None,
                last_owner: None,
                game_fallback_since: None,
                transition_until: f64::NEG_INFINITY,
                reason: SourceReason::Configured,
            },
            settings,
        };
        engine.cpu_at = engine.resource_usage().map(|usage| usage.cpu_seconds);
        engine.view.outputs = engine.outputs.clone();
        engine.view.active = engine.active.clone();
        engine
    }

    /// Replaces the settings snapshot; geometry changes rebake on the next composition.
    pub fn apply_settings(&mut self, settings: Arc<Settings>, now: f64) {
        let previous = std::mem::replace(&mut self.settings, settings);
        self.lights = LightIndex::new(&self.settings.room);
        self.pinned_windows
            .retain(|display, _| self.settings.room.screen(display).is_some());
        if previous.mode != self.settings.mode || previous.active != self.settings.active {
            self.candidate = None;
            if self.settings.mode == DisplayMode::Manual {
                self.set_active(self.settings.active.clone());
            }
        }
        if previous.lamp_confirmations && !self.settings.lamp_confirmations {
            self.feedback.clear_pulses();
        }
        if previous.game != self.settings.game || previous.room.listener != self.settings.room.listener {
            if !self.settings.game.enabled {
                self.release_game();
            } else if !self.settings.game.allow_events {
                self.game.overlay.release_all(now);
            }
            self.game.dirty = true;
        }
        self.dirty.layout = true;
        self.dirty.compose = true;
        self.sync_audio(now);
    }

    /// Connects the protocol layer of native game lighting.
    pub fn set_game_link(&mut self, link: Box<dyn GameLink>) {
        self.game.link = Some(link);
        self.game.dirty = true;
    }

    /// The protocol layer reported a change (session, freshness or events); poll it now.
    pub fn game_changed(&mut self) {
        self.game.dirty = true;
    }

    /// Whether a native game field drives the base light.
    pub fn native_active(&self) -> bool {
        self.calibration.is_none() && self.game.native.is_some()
    }

    /// The game integration state as last published to the interface.
    pub fn game_view(&self) -> &GameView {
        &self.view.game
    }

    /// Game overlay counters for diagnostics and tests.
    pub fn game_overlay(&self) -> OverlayStats {
        self.game.overlay.stats()
    }

    /// Releases native ownership, game events and session state.
    fn release_game(&mut self) {
        if let Some(link) = self.game.link.as_mut()
            && self.game.selected.is_some()
        {
            link.select(None);
        }
        self.game.selected = None;
        self.game.arbiter.clear();
        self.game.sessions.clear();
        self.game.native = None;
        self.game.overlay.clear();
        self.game.rates.clear();
        self.dirty.compose = true;
        if self.view.game.owner.is_some()
            || !self.view.game.sessions.is_empty()
            || self.view.game.field.is_some()
        {
            self.view.game.owner = None;
            self.view.game.sessions.clear();
            self.view.game.field = None;
            self.dirty.view = true;
        }
    }

    /// Reads the sessions, arbitrates the native owner and reconciles game events.
    fn poll_game(&mut self, now: f64) {
        self.game.dirty = false;
        self.game.next_poll = now + GAME_POLL;
        if !self.settings.game.enabled {
            return;
        }
        let Some(link) = self.game.link.as_mut() else {
            return;
        };
        link.sessions(&mut self.game.sessions);
        let chosen = self
            .game
            .arbiter
            .decide(&self.settings, &self.game.sessions)
            .map(|session| (session.id.clone(), session.field, session.frame.clone()));
        let owner = chosen.as_ref().map(|(id, _, _)| id.clone());
        if owner != self.game.selected {
            link.select(owner.as_deref());
            info!(owner = owner.as_deref().unwrap_or("none"), "native game source");
            self.game.selected.clone_from(&owner);
        }
        let native = chosen.and_then(|(session, shape, frame)| {
            let shape = shape.filter(|shape| shape.dimensions().is_some())?;
            let frame = frame.filter(|frame| frame.rgb.len() == shape.bytes())?;
            Some(NativeField {
                session,
                shape,
                sequence: frame.sequence,
                rgb: frame.rgb,
            })
        });
        let changed = match (&self.game.native, &native) {
            (Some(old), Some(new)) => old.session != new.session || old.sequence != new.sequence,
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.game.native_generation += 1;
            self.dirty.compose = true;
        }
        let source_changed = self.game.native.is_some() != native.is_some();
        self.game.native = native;
        if source_changed && self.settings.source_kind() == BaseSource::Events {
            self.sync_audio(now);
        }
        let events_allowed = self.settings.game.allow_events && self.running;
        if self.game.overlay.sync(&self.game.sessions, events_allowed, now) {
            self.dirty.compose = true;
        }
        self.update_game_view(now);
    }

    /// Publishes session rates and states to the interface when they change.
    fn update_game_view(&mut self, now: f64) {
        let owner = self.game.selected.clone();
        let rates = &mut self.game.rates;
        rates.retain(|id, _| self.game.sessions.iter().any(|session| session.id == *id));
        let sessions: Vec<GameSessionView> = self
            .game
            .sessions
            .iter()
            .map(|session| {
                let meter = rates.entry(session.id.clone()).or_insert(RateMeter {
                    count: session.fields_received,
                    at: now,
                    fps: 0.0,
                });
                if now - meter.at >= 1.0 {
                    meter.fps = (session.fields_received - meter.count) as f64 / (now - meter.at);
                    meter.count = session.fields_received;
                    meter.at = now;
                }
                let fresh = session.frame.as_ref().is_some_and(|frame| frame.fresh);
                let state = if session.field.is_none() {
                    GameSessionState::EventsOnly
                } else if owner.as_deref() == Some(session.id.as_str()) {
                    GameSessionState::Active
                } else if fresh {
                    GameSessionState::Standby
                } else {
                    GameSessionState::Waiting
                };
                GameSessionView {
                    id: session.id.clone(),
                    application_id: session.application_id.clone(),
                    application_name: session.application_name.clone(),
                    field: session.field,
                    max_fps: session.max_fps,
                    fps: (meter.fps * 10.0).round() / 10.0,
                    state,
                    events_granted: session.events_granted,
                    events: session.events.len(),
                }
            })
            .collect();
        let overlay = self.game.overlay.stats();
        let view = &mut self.view.game;
        if view.sessions != sessions || view.owner != owner || view.overlay != overlay {
            view.sessions = sessions;
            view.owner = owner;
            view.overlay = overlay;
            self.dirty.view = true;
        }
    }

    /// The source the next plan samples, and why.
    fn plan_source(&self) -> (PlanSource, SourceReason) {
        let configured = PlanSource::from(self.settings.source_kind());
        if self.calibration.is_some() {
            return (PlanSource::Screen, SourceReason::Configured);
        }
        let game = &self.settings.game;
        if !game.enabled || game.source == LightingSource::ScreenCapture {
            return (configured, SourceReason::Configured);
        }
        if let Some(native) = &self.game.native {
            return (PlanSource::Native(native.shape), SourceReason::Native);
        }
        if !game.allow_lighting {
            return if game.source == LightingSource::NativeGameLighting {
                (PlanSource::Static, SourceReason::WaitingDark)
            } else {
                (configured, SourceReason::NotAllowed)
            };
        }
        match (game.source, game.native_fallback) {
            (LightingSource::NativeGameLighting, NativeFallback::NoBaseLight) => {
                (PlanSource::Static, SourceReason::WaitingDark)
            }
            (LightingSource::NativeGameLighting, NativeFallback::ConfiguredBase) => {
                (configured, SourceReason::WaitingFallback)
            }
            _ => (configured, SourceReason::Fallback),
        }
    }

    /// Updates what the user interface shows.
    pub fn set_presence(&mut self, presence: Presence) {
        if presence != self.presence {
            self.presence = presence;
            self.dirty.compose = true;
        }
    }

    /// Applies one user command.
    pub fn handle(&mut self, command: Command, now: f64) {
        match command {
            Command::SetRunning(running) => self.set_running(running, now),
            Command::RefreshDisplays => self.refresh_outputs(),
            Command::RefreshWindows => {
                self.view.windows = self
                    .display
                    .as_mut()
                    .map_or_else(Vec::new, |display| display.windows())
                    .into();
                self.dirty.view = true;
            }
            Command::PinWindow { display, window } => {
                if let Some(window) = window {
                    if self.settings.room.screen(&display).is_some() {
                        self.pinned_windows.insert(display, window);
                    }
                } else {
                    self.pinned_windows.remove(&display);
                }
                self.failed_window = None;
                self.next_capture = now;
            }
            Command::EmitEvent(name) => self.emit_event(&name, None, None, now),
            Command::TestEvent(rule) => self.test_event(rule, now),
            Command::Calibrate(request) => self.set_calibration(request, now),
            Command::SetPower(device, on) => self.set_device_power(&device, on),
            Command::SetAllPower(on) => {
                let devices = self
                    .settings
                    .room
                    .lights
                    .iter()
                    .filter_map(|light| light.device.as_ref())
                    .filter(|device| device.is_physical())
                    .cloned()
                    .collect::<std::collections::HashSet<_>>();
                for device in devices {
                    self.set_device_power(&device, on);
                }
            }
            Command::ProvisionalCapacity(device, points) => {
                if self.capacities.get(&device).is_none_or(|known| !known.confirmed) {
                    let capacity = Capacity {
                        points,
                        confirmed: false,
                    };
                    self.capacities.insert(device, capacity);
                    self.capacities_changed();
                }
            }
        }
    }

    /// Publishes the point counts and lays the affected lights out again. The stored layouts
    /// are never changed: they describe the room, and the same hardware may come back.
    fn capacities_changed(&mut self) {
        let points = self
            .capacities
            .iter()
            .map(|(device, capacity)| (device.clone(), capacity.points));
        self.view.capacities = Arc::new(points.collect());
        self.dirty.layout = true;
        self.dirty.compose = true;
        self.dirty.view = true;
    }

    /// Restores devices the user switched off in an earlier session: they stay dark and
    /// receive no frames, so lighting never powers them on, until an explicit power request.
    pub fn restore_power_off(&mut self, devices: impl IntoIterator<Item = DeviceId>) {
        for device in devices {
            self.devices.latch_power(&device, false);
            self.physical_power.insert(device, false);
        }
        self.dirty.compose = true;
    }

    fn set_device_power(&mut self, device: &DeviceId, on: bool) {
        self.physical_power.insert(device.clone(), on);
        self.feedback.cancel_device(device);
        self.devices.set_power(device, on);
        self.dirty.compose = true;
    }

    /// Whether lighting is running.
    pub fn running(&self) -> bool {
        self.running
    }

    /// The last Test Event report.
    pub fn event_report(&self) -> Option<EventReport> {
        self.view.event_report
    }

    /// The running calibration session.
    pub fn calibration(&self) -> Option<CalibrationRequest> {
        self.calibration.as_ref().map(|calibration| calibration.request)
    }

    /// The last composed frames (device frames and previewed emitters).
    pub fn rendered(&self) -> &FrameSet {
        &self.rendered
    }

    /// The frames last handed to the device output.
    pub fn published(&self) -> Option<&HashMap<DeviceId, OutputFrame>> {
        self.published.as_ref()
    }

    /// Whether the screen is being captured.
    pub fn capturing(&self) -> bool {
        self.source.is_some()
    }

    /// Whether playback audio is being analyzed.
    pub fn analyzing_audio(&self) -> bool {
        self.analyzer.is_some()
    }

    /// Takes the view if it changed since the last call.
    pub fn take_view(&mut self) -> Option<EngineView> {
        if !self.dirty.view {
            return None;
        }
        self.dirty.view = false;
        Some(self.view.clone())
    }

    fn set_running(&mut self, running: bool, now: f64) {
        if running == self.running {
            return;
        }
        self.running = running;
        self.dirty.compose = true;
        self.published = None;
        self.next_compose = now;
        self.next_capture = now;
        self.sync_audio(now);
        if !running {
            self.feedback.reset();
            self.game.overlay.clear();
            self.release_capture();
            self.devices.publish(HashMap::new());
        }
        self.view.running = running;
        self.dirty.view = true;
    }

    fn set_active(&mut self, name: String) {
        if self.active != name {
            self.active = name;
            self.view.active = self.active.clone();
            self.dirty.view = true;
            self.dirty.compose = true;
        }
    }

    fn refresh_outputs(&mut self) {
        let Some(display) = self.display.as_mut() else {
            "Screen capture is unavailable: no display backend".clone_into(&mut self.error);
            return;
        };
        match display.outputs() {
            Ok(outputs) => {
                self.outputs = outputs;
                self.view.outputs = self.outputs.clone();
                self.dirty.view = true;
            }
            Err(error) => {
                self.error = error.to_string();
                self.dirty.view = true;
            }
        }
    }

    fn resource_usage(&self) -> Option<ResourceUsage> {
        self.resources.and_then(|probe| probe())
    }

    fn preview_visible(&self) -> bool {
        (self.settings.room_preview || self.calibration.is_some()) && self.presence.window_visible
    }

    /// Whether composed light is produced: lighting runs or a calibration is shown.
    fn rendering(&self) -> bool {
        self.running || self.calibration.is_some()
    }

    /// Whether device frames are handed to the device output.
    fn publishing(&self) -> bool {
        self.running
            && self
                .calibration
                .as_ref()
                .is_none_or(|calibration| calibration.request.send_to_lights)
    }

    /// The screen palette in effect: the calibration image or the captured display.
    fn screen_palette(&self) -> Option<PaletteInput<'_>> {
        let vibrance = self.settings.color_vibrance;
        match &self.calibration {
            Some(calibration) => calibration.palette(vibrance),
            None => self.source.as_ref().and_then(|source| source.palette(vibrance)),
        }
    }

    /// The sampler grouping of the image behind [`Self::screen_palette`].
    fn screen_layout(&self) -> Option<SampleLayout> {
        match &self.calibration {
            Some(calibration) => calibration.layout(),
            None => self.source.as_ref().and_then(ScreenSource::layout),
        }
    }

    /// What source analyses must provide under the current settings.
    fn need(&self) -> Need {
        Need {
            sampling: self.settings.sampling,
            black_bars: self.settings.black_bars,
            accents: self.settings.color_vibrance > 0.0,
        }
    }

    /// Re-analyzes held frames when the sampling policy changed or Color Vibrance needs
    /// accent statistics, so a setting change applies without waiting for a new frame.
    fn ensure_analysis(&mut self) {
        let need = self.need();
        let generation = &mut self.palette_generation;
        let mut refreshed = match self.calibration.as_mut() {
            Some(calibration) => calibration.ensure(need, generation),
            None => self
                .source
                .as_mut()
                .is_some_and(|source| source.ensure(need, generation)),
        };
        for source in &mut self.additional_sources {
            refreshed |= source.ensure(need, generation);
        }
        if refreshed {
            self.dirty.compose = true;
        }
    }

    /// The display whose plan is rendered: the active one, or during calibration the first
    /// display in the room when the active one is not placed.
    fn render_display(&self) -> String {
        if self.calibration.is_some() && self.settings.room.screen(&self.active).is_none() {
            return self
                .settings
                .room
                .screens
                .first()
                .map_or_else(|| self.active.clone(), |screen| screen.key().to_owned());
        }
        self.active.clone()
    }

    /// Whether any composed frame has a consumer: a published physical device, or a visible
    /// preview (every light during calibration or while stopped, virtual lights in Virtual).
    fn has_consumers(&self, preview: bool) -> bool {
        let publishing = self.publishing();
        let virtual_preview = self.settings.lighting_mode == LightingMode::Virtual && preview;
        self.settings
            .room
            .lights
            .iter()
            .any(|light| (light.is_physical() && (publishing || preview)) || virtual_preview)
    }

    /// Starts, changes or ends calibration.
    fn set_calibration(&mut self, request: Option<CalibrationRequest>, now: f64) {
        match (request, self.calibration.as_mut()) {
            (Some(request), Some(current)) if current.request.pattern == request.pattern => {
                current.request = request;
            }
            (Some(request), _) => {
                self.calibration = Some(CalibrationSource::new(request, now));
                self.release_capture();
            }
            (None, None) => return,
            (None, Some(_)) => {
                self.calibration = None;
                self.next_capture = now;
                if !self.running {
                    self.release_frames();
                    self.view.preview = Arc::new(HashMap::new());
                    self.view.palette = Arc::from(Vec::new());
                    self.view.bands = 0;
                }
            }
        }
        self.view.calibration = self.calibration.as_ref().map(|calibration| calibration.request);
        self.base_key = None;
        self.dirty.compose = true;
        self.dirty.view = true;
        self.next_compose = now;
        self.next_preview = now;
    }

    /// Runs every activity that is due at `now`.
    pub fn tick(&mut self, now: f64) {
        if now >= self.next_status {
            if self
                .display
                .as_mut()
                .is_some_and(|display| display.outputs_changed())
            {
                self.refresh_outputs();
            }
            if self.settings.mode == DisplayMode::FollowCursor {
                self.follow_cursor(now);
            }
            self.update_links(now);
            self.next_status = now + STATUS_PERIOD;
        }
        if self.game.link.is_some() && self.settings.game.enabled {
            let native_due = self.rendering() && self.game.native.is_some() && now >= self.next_compose;
            let watching = self.running || self.presence.window_visible;
            let periodic = watching && !self.game.sessions.is_empty() && now >= self.game.next_poll;
            if self.game.dirty || native_due || periodic {
                self.poll_game(now);
            }
        }
        if self.rendering() {
            if self.analyzer.is_some() && now >= self.next_audio {
                self.update_audio(now);
                self.next_audio = now + AUDIO_PERIOD;
            }
            self.capture_lighting(now);
            if self.view.capture_error != self.error {
                self.view.capture_error.clone_from(&self.error);
                self.dirty.view = true;
            }
            if self.calibration.is_some()
                && self.has_consumers(self.preview_visible())
                && let Some(calibration) = self.calibration.as_mut()
            {
                let need = Need {
                    sampling: self.settings.sampling,
                    black_bars: self.settings.black_bars,
                    accents: self.settings.color_vibrance > 0.0,
                };
                calibration.update(
                    now,
                    self.settings.capture_rate,
                    need,
                    &mut self.palette_generation,
                );
            }
            if now >= self.next_compose {
                self.render_lighting(now - self.last_composition, now);
                self.last_composition = now;
                self.next_compose = advance_due(self.next_compose, now, self.settings.composition_rate);
            }
            self.update_preview(now);
        }
        self.update_test_event(now);
        if now >= self.measure_at + METRICS_PERIOD {
            self.update_metrics(now);
        }
    }

    /// The earliest time an activity is due, or `None` when the engine can wait for a command.
    pub fn next_deadline(&self) -> Option<f64> {
        let mut deadline: Option<f64> = None;
        let mut consider = |time: f64| {
            deadline = Some(deadline.map_or(time, |current| current.min(time)));
        };
        let watching = self.running || self.presence.window_visible;
        if watching {
            consider(self.next_status);
            consider(self.measure_at + METRICS_PERIOD);
            if self.game.link.is_some() && self.settings.game.enabled && !self.game.sessions.is_empty() {
                consider(self.game.next_poll);
            }
        }
        if let Some(report) = self.view.event_report
            && report.status == EventStatus::Active
        {
            consider(report.ends_at);
        }
        if self.rendering() {
            if self.analyzer.is_some() {
                consider(self.next_audio);
            }
            // Only an existing capture source has a capture cadence, so a missing display
            // cannot turn a stale deadline into a busy loop.
            let capturing = self.source.is_some();
            if capturing {
                consider(self.next_capture);
            }
            if let Some(calibration) = &self.calibration
                && self.has_consumers(self.preview_visible())
                && calibration.request.pattern.is_animated()
            {
                consider(calibration.next_frame);
            }
            // A native field arrives continuously, like a capture.
            let capturing = capturing || self.calibration.is_some() || self.native_active();
            // Screen-based light needs a capture; other bases compose only when something changed.
            let producible = capturing || self.plan_source().0 != PlanSource::Screen;
            if producible
                && self.has_consumers(self.preview_visible())
                && (capturing || self.needs_composition())
            {
                consider(self.next_compose);
            }
            if self.preview_visible() && self.preview_generation != self.rendered_generation {
                consider(self.next_preview);
            }
        }
        deadline
    }

    /// Whether composition has pending or time-varying work without new captures.
    fn needs_composition(&self) -> bool {
        self.dirty.compose
            || self.game.overlay.is_active()
            || self.last_dynamic
            || self.analyzer.is_some()
            || self.settings.decorative
            || self.compositor.settling()
            || !self.feedback.device_pulses().is_empty()
            || !self.feedback.emitter_pulses().is_empty()
    }

    fn follow_cursor(&mut self, now: f64) {
        let point = self.display.as_mut().and_then(|display| display.cursor());
        let name = point.and_then(|point| {
            self.outputs
                .iter()
                .find(|output| output.contains(point))
                .map(|output| {
                    self.settings
                        .room
                        .screen_for_output(&output.name)
                        .map_or_else(|| output.name.clone(), |screen| screen.key().to_owned())
                })
        });
        if name != self.candidate {
            self.candidate.clone_from(&name);
            self.candidate_since = now;
        }
        if let Some(name) = name
            && self.active != name
            && now - self.candidate_since >= self.settings.cursor_delay
        {
            self.set_active(name);
        }
    }

    fn update_links(&mut self, now: f64) {
        let statuses = self.devices.statuses();
        let mut connected = HashSet::new();
        let mut capacity_changed = false;
        for light in &self.settings.room.lights {
            let Some(device) = &light.device else {
                continue;
            };
            let Some(status) = statuses.get(device) else {
                continue;
            };
            if self.running && status.is_connected() {
                connected.insert(device.clone());
            }
            // What the hardware reports replaces any guess and any earlier report, up or down.
            // An unknown count changes nothing.
            if let Some(points) = status.zones {
                let reported = Capacity {
                    points,
                    confirmed: true,
                };
                let known = self.capacities.insert(device.clone(), reported);
                capacity_changed |= known.map(|known| known.points) != Some(points);
            }
        }
        if capacity_changed {
            self.capacities_changed();
        }
        if *self.view.statuses != statuses {
            self.view.statuses = Arc::new(statuses);
            self.dirty.view = true;
        }
        let new = self.feedback.update_connections(connected);
        if !new.is_empty() {
            let defaults = event_defaults(&self.settings, CONNECTION_EVENT);
            self.emit_event(CONNECTION_EVENT, Some(defaults), Some(&new), now);
        }
    }

    /// Emits a named event to connected devices and planned emitters that it targets.
    fn emit_event(
        &mut self,
        name: &str,
        defaults: Option<EventDefaults>,
        only: Option<&[DeviceId]>,
        now: f64,
    ) {
        if !self.running || !self.settings.lamp_confirmations {
            return;
        }
        let defaults = defaults.unwrap_or_else(|| event_defaults(&self.settings, name));
        let Some(event) = GlowEvent::from_rules(name, &defaults, &self.settings.event_rules, now) else {
            tracing::warn!(event = name, "event color is not a valid #RRGGBB value");
            return;
        };
        self.emit(&event, only, now);
    }

    /// Emits an unsaved event from the editor and reports what it reached.
    ///
    /// The event takes the same path as a named one (targets, masks, priorities, cooldown,
    /// compositor); only the Lamp Confirmations switch is bypassed, because the user asked
    /// for this event explicitly.
    fn test_event(&mut self, rule: EventRule, now: f64) {
        self.test_serial += 1;
        self.test_recipients.clear();
        let mut report = EventReport {
            serial: self.test_serial,
            status: EventStatus::NotRunning,
            devices: 0,
            emitters: 0,
            points: 0,
            disconnected: 0,
            ends_at: now,
        };
        let defaults = event_defaults(&self.settings, "");
        let rules = std::collections::BTreeMap::from([(String::new(), rule)]);
        if !self.running {
            report.status = EventStatus::NotRunning;
        } else if let Some(event) = GlowEvent::from_rules("", &defaults, &rules, now) {
            let emission = self.emit(&event, None, now);
            report.devices = emission.devices;
            report.emitters = emission.emitters;
            report.points = emission.points;
            report.disconnected = emission.disconnected;
            report.ends_at = emission.ends_at;
            let any = |outcome: PulseOutcome| emission.outcomes.contains(&outcome);
            report.status = if any(PulseOutcome::Started) {
                EventStatus::Active
            } else if emission.matched == 0 {
                EventStatus::NoTargets
            } else if any(PulseOutcome::HigherPriority) {
                EventStatus::HigherPriority
            } else if any(PulseOutcome::Cooldown) {
                EventStatus::Cooldown
            } else if any(PulseOutcome::Coalesced) {
                EventStatus::Suppressed
            } else if emission.pointless > 0 && emission.disconnected == 0 {
                EventStatus::NoPoints
            } else {
                EventStatus::Disconnected
            };
            self.test_recipients = emission.recipients;
        } else {
            report.status = EventStatus::InvalidColor;
        }
        self.view.event_report = Some(report);
        self.dirty.view = true;
    }

    /// Marks the Test Event completed, or interrupted when its recipients lost their pulses.
    fn update_test_event(&mut self, now: f64) {
        let Some(report) = self.view.event_report.as_mut() else {
            return;
        };
        if report.status != EventStatus::Active {
            return;
        }
        if now >= report.ends_at {
            report.status = EventStatus::Completed;
            self.dirty.view = true;
        } else if !self.test_recipients.is_empty()
            && self
                .test_recipients
                .iter()
                .all(|recipient| self.feedback.pulse(recipient).is_none())
        {
            report.status = EventStatus::Interrupted;
            self.dirty.view = true;
        }
    }

    /// Delivers an event to connected devices and planned emitters that it targets.
    fn emit(&mut self, event: &GlowEvent, only: Option<&[DeviceId]>, now: f64) -> Emission {
        let mut emission = Emission {
            ends_at: now,
            ..Emission::default()
        };
        let target = Target::parse(&event.target);
        let mask = MaskSpec::parse(&event.mask);
        let request = PulseRequest {
            color: event.color,
            duration: event.duration,
            intensity: event.intensity,
            priority: event.priority,
            mask: mask.clone(),
            blend: event.blend,
        };
        let statuses = self.devices.statuses();
        let plan = self.plan_key.as_ref().and_then(|key| self.cache.get_mut(key));
        let plan = plan.as_deref();
        for light in &self.settings.room.lights {
            if !target.matches(light) {
                continue;
            }
            let (recipient, points) = if let Some(device) = &light.device {
                if only.is_some_and(|only| !only.contains(device)) {
                    continue;
                }
                emission.matched += 1;
                let Some(status) = statuses.get(device) else {
                    emission.disconnected += 1;
                    continue;
                };
                if !status.is_connected() || !self.physical_power.get(device).copied().unwrap_or(true) {
                    emission.disconnected += 1;
                    continue;
                }
                if event.mask != "All" && status.zones.is_none_or(|points| points < 2) {
                    emission.pointless += 1;
                    continue;
                }
                let baked = plan.and_then(|plan| plan.devices().iter().find(|baked| baked.id == light.id));
                let points = match baked {
                    Some(baked) => pixel_indices(Some(&baked.masks), &mask, baked.zones.len())
                        .to_vec()
                        .len(),
                    None => pixel_indices(None, &mask, usize::from(status.zones.unwrap_or(1)))
                        .to_vec()
                        .len(),
                };
                (Recipient::Device(device.clone()), points)
            } else {
                if only.is_some() {
                    continue;
                }
                emission.matched += 1;
                let Some(baked) =
                    plan.and_then(|plan| plan.emitters().iter().find(|baked| baked.id == light.id))
                else {
                    if plan.is_some_and(|plan| plan.has_emitter(&light.id)) {
                        emission.pointless += 1;
                    }
                    continue;
                };
                let points = pixel_indices(baked.masks.as_ref(), &mask, baked.zones.len())
                    .to_vec()
                    .len();
                (Recipient::Emitter(light.id.clone()), points)
            };
            if points == 0 {
                emission.pointless += 1;
                continue;
            }
            if event.expires > now {
                let rate = if light.device_rate == 0 {
                    self.settings.update_rate
                } else {
                    light.device_rate
                };
                let outcome = self.feedback.trigger(recipient.clone(), &request, now, rate);
                if outcome == PulseOutcome::Started {
                    if let Some(pulse) = self.feedback.pulse(&recipient) {
                        emission.ends_at = emission.ends_at.max(pulse.started + pulse.duration);
                    }
                    match recipient {
                        Recipient::Device(_) => emission.devices += 1,
                        Recipient::Emitter(_) => emission.emitters += 1,
                    }
                    emission.points += points;
                    emission.recipients.push(recipient);
                }
                emission.outcomes.push(outcome);
            }
        }
        self.dirty.compose = true;
        emission
    }

    fn sync_audio(&mut self, now: f64) {
        let wanted =
            self.running && self.settings.audio_effects && self.plan_source().0 != PlanSource::Events;
        if wanted {
            if self.analyzer.is_some() {
                return;
            }
            let status = match self.audio.as_mut() {
                None => "Playback audio capture is unavailable on this system".to_owned(),
                Some(monitor) => match monitor.start() {
                    Ok(()) => {
                        self.analyzer = Some(AudioEngine::new());
                        self.last_audio = now;
                        self.last_audio_pump = now;
                        self.next_audio = now;
                        monitor.status().to_owned()
                    }
                    Err(error) => error.to_string(),
                },
            };
            self.set_audio_status(status);
        } else {
            self.stop_audio();
            let status = if self.running && self.settings.audio_effects {
                "Audio paused in Events mode"
            } else {
                ""
            };
            self.set_audio_status(status.to_owned());
        }
    }

    fn stop_audio(&mut self) {
        if let Some(monitor) = self.audio.as_mut() {
            monitor.stop();
        }
        self.analyzer = None;
        self.last_audio_sink = None;
        if self.view.audio_meter != 0.0 || self.view.audio_sink.is_some() {
            self.view.audio_meter = 0.0;
            self.view.audio_sink = None;
            self.dirty.view = true;
        }
    }

    fn set_audio_status(&mut self, status: String) {
        if self.view.audio_status != status {
            self.view.audio_status = status;
            self.dirty.view = true;
        }
    }

    /// Whether audio for `sink` has a consumer under its route.
    fn audio_consumed(settings: &Settings, presence: Presence, sink: Option<&str>) -> bool {
        let route = Route::parse(settings.audio_route(sink));
        if route.is_disabled() {
            return false;
        }
        if presence.window_visible && presence.audio_tab_visible {
            return true;
        }
        let virtual_mode = settings.lighting_mode == LightingMode::Virtual;
        let preview = settings.room_preview && presence.window_visible;
        let physical_present = settings.room.lights.iter().any(Light::is_physical);
        settings.room.lights.iter().any(|light| {
            route.target.matches(light)
                && (light.is_physical() || (virtual_mode && (physical_present || preview)))
        })
    }

    fn update_audio(&mut self, now: f64) {
        let elapsed = now - self.last_audio_pump;
        self.last_audio_pump = now;
        let (Some(monitor), Some(_)) = (self.audio.as_mut(), self.analyzer.as_ref()) else {
            return;
        };
        let settings = &self.settings;
        let presence = self.presence;
        let mut accepts = |sink: Option<&str>| Self::audio_consumed(settings, presence, sink);
        let mut blocks = match monitor.read(&mut accepts) {
            Ok(blocks) => blocks,
            Err(error) => {
                self.stop_audio();
                self.set_audio_status(error.to_string());
                return;
            }
        };
        let sink = monitor.sink().map(str::to_owned);
        let status = monitor.status().to_owned();
        let generation = monitor.generation();
        if sink.is_some() && sink != self.last_audio_sink {
            if self.last_audio_sink.is_some() {
                let defaults = event_defaults(&self.settings, AUDIO_OUTPUT_EVENT);
                self.emit_event(AUDIO_OUTPUT_EVENT, Some(defaults), None, now);
            }
            self.last_audio_sink.clone_from(&sink);
            self.view.audio_sink = sink;
            self.dirty.view = true;
        }
        self.set_audio_status(status);
        if self.audio_generation != generation {
            self.audio_generation = generation;
            self.analyzer = Some(AudioEngine::new());
            self.last_audio = now;
        }
        let Some(engine) = self.analyzer.as_mut() else {
            return;
        };
        if !blocks.is_empty() {
            self.last_audio = now;
        } else if engine.age() != 0.0 && now - self.last_audio > AUDIO_STALE {
            blocks.push(AudioBlock {
                rms: 0.0,
                peak: 0.0,
                seconds: elapsed.min(AUDIO_STALE),
            });
        }
        for block in blocks {
            engine.process(block, self.settings.audio_sensitivity, self.settings.audio_decay);
        }
        let meter = engine.meter();
        if (meter - self.view.audio_meter).abs() > 1e-3 {
            self.view.audio_meter = meter;
            self.dirty.view = true;
        }
    }

    fn release_capture(&mut self) {
        self.additional_sources.clear();
        self.next_additional_capture = 0.0;
        if self.source.take().is_some()
            && let Some(display) = self.display.as_mut()
        {
            display.stop_capture();
        }
    }

    fn capture_lighting(&mut self, now: f64) {
        self.capture_primary(now);
        self.capture_additional_displays(now);
    }

    fn capture_primary(&mut self, now: f64) {
        if self.calibration.is_some()
            || self.plan_source().0 != PlanSource::Screen
            || !self.has_consumers(self.preview_visible())
        {
            self.release_capture();
            self.set_captured_window(None);
            self.error.clear();
            return;
        }
        let window_screen = self
            .settings
            .room
            .screen(&self.active)
            .or_else(|| self.settings.room.screen(&self.settings.active))
            .filter(|screen| {
                screen.enabled
                    && matches!(
                        screen.image_source,
                        Some(
                            crate::model::ImageSource::ActiveWindow | crate::model::ImageSource::PinnedWindow
                        )
                    )
            })
            .cloned();
        if let Some(screen) = window_screen {
            self.capture_bound_window(&screen, now);
            return;
        }
        self.set_captured_window(None);
        let room = &self.settings.room;
        let live_output = |screen: &crate::model::Screen| {
            let name = screen.physical_output()?;
            self.outputs.iter().find(|output| output.name == name)
        };
        let selection = room
            .screen(&self.active)
            .or_else(|| room.screen(&self.settings.active));
        if let Some(screen) = selection
            && screen.enabled
            && let Some(crate::model::ImageSource::CalibrationPattern { pattern }) = screen.image_source
        {
            let id = screen.key().to_owned();
            self.set_active(id);
            self.capture_image(ImageInput::Pattern(pattern), now);
            return;
        }
        if selection.is_some_and(|screen| screen.enabled && screen.physical_output().is_none()) {
            self.release_capture();
            "Assign an image source to the selected display".clone_into(&mut self.error);
            return;
        }
        let eligible = |screen: &&crate::model::Screen| screen.enabled && live_output(screen).is_some();
        let screen = selection
            .filter(eligible)
            .or_else(|| room.screen(&self.settings.active).filter(eligible))
            .or_else(|| {
                let mut candidates = room.screens.iter().filter(eligible);
                let candidate = candidates.next()?;
                candidates.next().is_none().then_some(candidate)
            });
        let Some((id, output)) =
            screen.and_then(|screen| Some((screen.key().to_owned(), live_output(screen)?.clone())))
        else {
            self.release_capture();
            "Select a connected display placed in the room".clone_into(&mut self.error);
            return;
        };
        self.set_active(id);
        self.capture_image(ImageInput::Display(output), now);
    }

    fn set_captured_window(&mut self, title: Option<String>) {
        if self.view.captured_window != title {
            self.view.captured_window = title;
            self.dirty.view = true;
        }
    }

    fn capture_bound_window(&mut self, screen: &crate::model::Screen, now: f64) {
        self.set_active(screen.key().to_owned());
        let target = if screen.image_source == Some(crate::model::ImageSource::PinnedWindow) {
            self.pinned_windows.get(screen.key()).cloned()
        } else {
            if now >= self.window_focus.next_scan {
                self.window_focus.next_scan = now + WINDOW_SCAN_INTERVAL;
                let active = self.display.as_mut().and_then(|backend| backend.active_window());
                self.window_focus.observe(active, now);
                if self.view.focused_window != self.window_focus.accepted {
                    self.view.focused_window.clone_from(&self.window_focus.accepted);
                    self.dirty.view = true;
                }
            }
            self.window_focus.accepted.clone()
        };
        if let Some(target) = target
            && !self
                .failed_window
                .is_some_and(|(key, until)| key == target.identity && now < until)
        {
            self.capture_image(ImageInput::Window(target.identity), now);
            if self.error.is_empty() {
                self.set_captured_window(Some(target.title));
                return;
            }
            if self.error == "Waiting for a window frame"
                && self
                    .source
                    .as_ref()
                    .is_some_and(|source| now - source.started_at < 0.75)
            {
                self.set_captured_window(None);
                return;
            }
            self.failed_window = Some((target.identity, now + 0.5));
            self.release_capture();
        }
        self.set_captured_window(None);
        let fallback = screen
            .physical_output()
            .and_then(|name| self.outputs.iter().find(|output| output.name == name))
            .cloned();
        if let Some(output) = fallback {
            self.capture_image(ImageInput::Display(output), now);
            if self.error.is_empty() {
                "Window unavailable; using the bound monitor".clone_into(&mut self.error);
            }
        } else {
            self.release_capture();
            "Window unavailable; no monitor fallback is bound".clone_into(&mut self.error);
        }
    }

    fn capture_image(&mut self, input: ImageInput, now: f64) {
        if self.source.as_ref().is_none_or(|source| source.input != input) {
            self.release_capture();
            self.source = Some(ScreenSource::new(input, now));
            self.next_additional_capture = now;
            self.next_capture = 0.0;
        }
        if now < self.next_capture {
            return;
        }
        self.next_capture = advance_due(self.next_capture, now, self.settings.capture_rate);
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let need = Need {
            sampling: self.settings.sampling,
            black_bars: self.settings.black_bars,
            accents: self.settings.color_vibrance > 0.0,
        };
        match source.sample(
            self.display.as_mut().map(Box::as_mut),
            now,
            need,
            &mut self.palette_generation,
        ) {
            Ok(true) => {
                self.counters.captures += 1;
                self.counters.capture_ms += source.capture_ms;
                self.counters.sample_ms += source.sample_ms;
                self.error.clear();
            }
            Ok(false) => "Waiting for a window frame".clone_into(&mut self.error),
            Err(error) => self.error = error,
        }
    }

    /// Whether to keep the current frames while the screen capture of a fallback starts.
    ///
    /// Allows time for screen capture to start, but never holds a disconnected game's last
    /// field indefinitely when the fallback display repeatedly fails to capture.
    fn hold_for_capture(&mut self, waiting: bool, now: f64) -> bool {
        if waiting && self.published.is_some() && self.source.is_some() {
            if !matches!(self.game.last_source, Some(PlanSource::Native(_))) {
                return true;
            }
            let started = *self.game.game_fallback_since.get_or_insert(now);
            if now - started < TRANSITION_SECONDS {
                return true;
            }
        }
        self.game.game_fallback_since = None;
        false
    }

    /// Records the resolved Listener Anchor and the reason for the base source.
    fn track_source(&mut self, reason: SourceReason) {
        let listener = resolve_listener(&self.settings.room, &self.settings.active);
        if listener != self.game.listener {
            self.game.listener = listener;
            self.view.game.listener = listener;
            self.dirty.view = true;
        }
        if self.game.reason != reason {
            self.game.reason = reason;
            self.view.game.reason = reason;
            self.dirty.view = true;
        }
    }

    /// Hands the anchor to native plans and starts a smoothed transition when the source changes.
    fn prepare_source(&mut self, key: &PlanKey, now: f64) {
        if matches!(key.source, PlanSource::Native(_)) {
            let throttled =
                self.presence.dragging && self.cache.contains(key) && now - self.last_baked_at < DRAG_REBAKE;
            if !throttled && self.cache.set_listener(self.game.listener) {
                self.dirty.compose = true;
            }
        }
        let switched = self
            .game
            .last_source
            .is_some_and(|previous| previous != key.source && self.published.is_some());
        let owner = self.game.native.as_ref().map(|native| native.session.as_str());
        let owner_changed = owner.is_some() && self.game.last_owner.as_deref() != owner;
        if switched || (owner_changed && self.game.last_owner.is_some()) {
            self.game.transition_until = now + TRANSITION_SECONDS;
        }
        self.game.last_source = Some(key.source);
        self.game.last_owner = owner.map(str::to_owned);
    }

    /// Returns the plan for `key`, baking it if needed and honoring the drag throttle.
    fn prepare_plan(&mut self, key: &PlanKey, now: f64) {
        if self.dirty.layout
            && self.presence.dragging
            && self.cache.contains(key)
            && now - self.last_baked_at < DRAG_REBAKE
        {
            return;
        }
        let cached = self.cache.contains(key);
        if self.plan_key.as_ref() != Some(key) {
            self.plan_key = Some(key.clone());
            self.dirty.compose = true;
        }
        if cached && !self.dirty.layout {
            self.cache.hit();
            return;
        }

        let counts: HashMap<LightId, usize> = self
            .settings
            .room
            .lights
            .iter()
            .filter_map(|light| {
                let device = light.device.as_ref()?;
                let count = self.capacities.get(device).map_or_else(
                    || usize::try_from(light.zone_count).unwrap_or(0),
                    |capacity| usize::from(capacity.points),
                );
                Some((light.id.clone(), count))
            })
            .collect();
        if self.dirty.layout {
            self.cache.invalidate_if_changed(&self.settings, &counts);
            self.dirty.layout = false;
        }
        if self.cache.contains(key) {
            self.cache.hit();
        } else {
            let started = std::time::Instant::now();
            let screen = self.settings.room.screen(&key.display);
            self.cache.populate(key.clone(), screen, &self.settings, &counts);
            self.view.metrics.bake_ms = started.elapsed().as_secs_f64() * 1000.0;
            self.last_baked_at = now;
        }
    }

    /// Returns spatial cache counters for diagnostics and deterministic tests.
    pub fn bake_stats(&self) -> crate::spatial::BakeStats {
        self.cache.stats()
    }

    /// Releases consumers when nothing needs the composed light.
    fn release_frames(&mut self) {
        if self.published.is_some() {
            self.devices.publish(HashMap::new());
            self.published = None;
        }
        self.plan_key = None;
        self.base_frames.clear();
        self.compositor.reset();
        if !self.rendered.is_empty() {
            self.rendered.clear();
            self.rendered_generation += 1;
        }
    }

    fn render_lighting(&mut self, elapsed: f64, now: f64) {
        self.ensure_analysis();
        let settings = Arc::clone(&self.settings);
        let preview = self.preview_visible();
        let (source_kind, reason) = self.plan_source();
        self.track_source(reason);
        let palette = if source_kind == PlanSource::Screen {
            self.screen_palette()
        } else {
            None
        };
        let ready = match source_kind {
            PlanSource::Screen => palette.is_some(),
            PlanSource::Native(_) => self.game.native.is_some(),
            _ => true,
        };
        let bands = palette.map_or(9, |palette| palette.data.bands.len());
        if self.hold_for_capture(source_kind == PlanSource::Screen && !ready, now) {
            return;
        }
        if !self.has_consumers(preview) || !ready {
            self.release_frames();
            return;
        }
        let key = PlanKey {
            display: if matches!(source_kind, PlanSource::Native(_)) {
                crate::game::associated_display(&settings.room, &settings.active)
                    .map_or_else(String::new, |screen| screen.key().to_owned())
            } else {
                self.render_display()
            },
            bands,
            preview: preview
                && (!matches!(source_kind, PlanSource::Native(_))
                    || settings.lighting_mode == LightingMode::Virtual),
            source: source_kind,
        };
        self.prepare_source(&key, now);
        self.prepare_plan(&key, now);
        let audio = self
            .analyzer
            .as_ref()
            .map_or(0.0, |engine| engine.envelope() * settings.audio_strength);
        let audio = if audio > AUDIO_FLOOR { audio } else { 0.0 };
        let route = Route::parse(settings.audio_route(self.last_audio_sink.as_deref()));
        self.render_base(&settings, &key, audio, &route, now);
        let active_effect = self.feedback.expire(now);
        if self.game.overlay.expire(now) {
            self.dirty.compose = true;
        }
        let transition = now < self.game.transition_until;
        let dynamic = active_effect
            || audio != 0.0
            || settings.decorative
            || self.compositor.settling()
            || self.game.overlay.is_active()
            || transition;
        if !self.dirty.compose && !dynamic && !self.last_dynamic {
            return;
        }
        self.last_dynamic = dynamic;
        let started = std::time::Instant::now();
        let Some(plan) = self.cache.get_mut(&key) else {
            return;
        };
        let overlay = if self.game.overlay.is_active() {
            self.game
                .overlay
                .prepare(plan, &self.game.listener, &settings, &self.lights);
            Some(&self.game.overlay)
        } else {
            None
        };
        let manual_target = Target::parse(&settings.manual_target);
        let manual = (!settings.manual_color.is_empty())
            .then(|| parse_hex(&settings.manual_color))
            .flatten()
            .map(|color| (from_rgb8(color), &manual_target));
        let input = ComposeInput {
            plan,
            settings: &settings,
            lights: &self.lights,
            pulses: self.feedback.device_pulses(),
            now,
            elapsed,
            audio,
            route: &route.target,
            audio_mask: &route.mask,
            manual,
            game: overlay,
            transition: if transition { TRANSITION_TAU } else { 0.0 },
        };
        self.compositor
            .render(&self.base_frames, &input, &mut self.rendered);
        self.rendered_generation += 1;
        if self.publishing() {
            self.publish_frames(&settings);
        }
        self.counters.compose_ms += started.elapsed().as_secs_f64() * 1000.0;
        self.counters.compositions += 1;
        self.dirty.compose = false;
    }

    fn blending_displays(&self) -> bool {
        self.settings.blend_room_displays
            && self.settings.lighting_mode == LightingMode::Virtual
            && self.calibration.is_none()
            && self.source.is_some()
    }

    fn additional_input(
        &self,
        alias: &crate::model::Screen,
        primary: &crate::model::Screen,
    ) -> Option<ImageInput> {
        use crate::model::ImageSource;
        let primary_input = &self.source.as_ref()?.input;
        let same_pin = alias.image_source != Some(ImageSource::PinnedWindow)
            || self
                .pinned_windows
                .get(primary.key())
                .map(|window| window.identity)
                == self.pinned_windows.get(alias.key()).map(|window| window.identity);
        if same_pin
            && primary.shares_image_with(alias)
            && !matches!(primary_input, ImageInput::Display(output) if alias.physical_output() != Some(&output.name))
        {
            return Some(primary_input.clone());
        }
        if let Some(ImageSource::CalibrationPattern { pattern }) = alias.image_source {
            return Some(ImageInput::Pattern(pattern));
        }
        let output = alias.physical_output()?;
        self.outputs
            .iter()
            .find(|candidate| candidate.name == output)
            .cloned()
            .map(ImageInput::Display)
    }

    fn capture_additional_displays(&mut self, now: f64) {
        if !self.blending_displays() {
            if !self.additional_sources.is_empty() {
                self.additional_sources.clear();
                self.retain_capture_outputs();
            }
            return;
        }
        if now < self.next_additional_capture {
            return;
        }
        self.next_additional_capture =
            advance_due(self.next_additional_capture, now, self.settings.capture_rate);
        let Some(primary) = self.settings.room.screen(&self.active) else {
            return;
        };
        let Some(source) = self.source.as_ref() else {
            return;
        };
        let mut inputs = Vec::new();
        for alias in self
            .settings
            .room
            .screens
            .iter()
            .filter(|alias| alias.enabled && alias.key() != primary.key())
            .filter_map(|alias| self.additional_input(alias, primary))
            .take(3)
        {
            if alias != source.input && !inputs.contains(&alias) {
                inputs.push(alias);
            }
        }
        self.additional_sources
            .retain(|source| inputs.contains(&source.input));
        for input in inputs {
            if !self.additional_sources.iter().any(|source| source.input == input) {
                self.additional_sources.push(ScreenSource::new(input, now));
            }
        }
        self.retain_capture_outputs();
        let need = self.need();
        for source in &mut self.additional_sources {
            let previous = source.generation;
            if source
                .sample(
                    self.display.as_mut().map(Box::as_mut),
                    now,
                    need,
                    &mut self.palette_generation,
                )
                .is_err()
            {
                if source.analysis.clear() {
                    source.primed = false;
                    self.dirty.compose = true;
                }
            } else if previous != source.generation {
                self.dirty.compose = true;
            }
        }
    }

    fn retain_capture_outputs(&mut self) {
        let outputs = self
            .source
            .iter()
            .chain(&self.additional_sources)
            .filter_map(|source| match &source.input {
                ImageInput::Display(output) => Some(output.name.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if let Some(display) = self.display.as_mut() {
            display.retain_capture_outputs(&outputs);
        }
    }

    fn prepare_shared_displays(&mut self, settings: &Settings, primary: &PlanKey, now: f64) {
        let mut keys = std::mem::take(&mut self.shared_display_keys);
        keys.clear();
        if self.blending_displays()
            && primary.source == PlanSource::Screen
            && let Some(screen) = settings.room.screen(&primary.display)
            && let Some(source) = self.source.as_ref()
        {
            for alias in settings
                .room
                .screens
                .iter()
                .filter(|alias| alias.enabled && alias.key() != screen.key())
            {
                let Some(input) = self.additional_input(alias, screen) else {
                    continue;
                };
                let secondary = if input == source.input {
                    None
                } else {
                    let Some(index) = self
                        .additional_sources
                        .iter()
                        .position(|source| source.input == input)
                    else {
                        continue;
                    };
                    Some(index)
                };
                let bands = secondary
                    .map_or(source, |index| &self.additional_sources[index])
                    .analysis
                    .bands();
                if let Some(bands) = bands {
                    keys.push((
                        PlanKey {
                            display: alias.key().to_owned(),
                            bands,
                            ..primary.clone()
                        },
                        secondary,
                    ));
                    if keys.len() == 3 {
                        break;
                    }
                }
            }
        }
        for (key, secondary) in &keys {
            self.prepare_plan(key, now);
            let source = secondary.map_or(self.source.as_ref(), |index| self.additional_sources.get(index));
            let palette = source.and_then(|source| source.palette(settings.color_vibrance));
            if self
                .cache
                .get_mut(key)
                .is_some_and(|plan| plan.field_due(palette, now, settings.field_rate))
            {
                self.dirty.compose = true;
            }
        }
        self.shared_display_keys = keys;
    }

    /// Re-renders the spatial base when its inputs, effects or the directional field changed.
    fn render_base(&mut self, settings: &Settings, key: &PlanKey, audio: f64, route: &Route, now: f64) {
        self.prepare_shared_displays(settings, key, now);
        let source_kind = key.source;
        let dark = self.game.reason == SourceReason::WaitingDark;
        let static_color = if source_kind == PlanSource::Static && !dark {
            parse_hex(&settings.static_hex)
                .map_or(BLACK, |color| scale(from_rgb8(color), settings.brightness))
        } else {
            BLACK
        };
        let Some(plan) = self.cache.get_mut(key) else {
            return;
        };
        let mut emitter_gain: HashMap<LightId, (f64, MaskSpec)> = HashMap::new();
        if audio != 0.0 && settings.lighting_mode == LightingMode::Virtual {
            for emitter in plan.emitters() {
                if self
                    .lights
                    .get(&settings.room, &emitter.id)
                    .is_some_and(|light| route.target.matches(light))
                {
                    emitter_gain.insert(emitter.id.clone(), (1.0 + audio, route.mask.clone()));
                }
            }
        }
        let mut gains: Vec<(LightId, f64, MaskSpec)> = emitter_gain
            .iter()
            .map(|(id, (gain, mask))| (id.clone(), *gain, mask.clone()))
            .collect();
        gains.sort_by(|a, b| a.0.cmp(&b.0));
        let palette = if source_kind == PlanSource::Screen {
            match &self.calibration {
                Some(calibration) => calibration.palette(settings.color_vibrance),
                None => self
                    .source
                    .as_ref()
                    .and_then(|source| source.palette(settings.color_vibrance)),
            }
        } else {
            None
        };
        let base_key = BaseKey {
            plan: plan.generation(),
            palette: palette.map(|palette| palette.generation),
            static_color,
            native: matches!(source_kind, PlanSource::Native(_)).then_some(self.game.native_generation),
            brightness: settings.brightness,
            saturation: settings.saturation,
            vibrance: settings.color_vibrance,
            shadow: settings.shadow_depth,
            gains,
        };
        let emitter_pulses_active = self.feedback.emitter_pulse_active(now);
        if emitter_pulses_active || self.emitter_pulses_active {
            self.dirty.compose = true;
        }
        self.emitter_pulses_active = emitter_pulses_active;
        if self.base_key.as_ref() == Some(&base_key)
            && !self.dirty.compose
            && !plan.field_due(palette, now, settings.field_rate)
        {
            return;
        }
        let started = std::time::Instant::now();
        let input = RenderInput {
            palette,
            static_color,
            settings,
            lights: &self.lights,
            emitter_gain: &emitter_gain,
            now,
            pulses: self.feedback.emitter_pulses(),
            events_only: source_kind == PlanSource::Events,
            native: self.game.native.as_ref().map(|native| NativeInput {
                generation: self.game.native_generation,
                rgb: &native.rgb,
            }),
        };
        plan.render(&input, &mut self.base_frames);
        let mut samples = 1;
        for (key, secondary) in &self.shared_display_keys {
            if let Some(plan) = self.cache.get_mut(key) {
                let alias = RenderInput {
                    palette: secondary.map_or(input.palette, |index| {
                        self.additional_sources[index].palette(settings.color_vibrance)
                    }),
                    ..input
                };
                plan.render(&alias, &mut self.shared_display_frames);
                samples += 1;
                self.base_frames
                    .average_toward(&self.shared_display_frames, samples);
            }
        }
        self.counters.spatial_ms += started.elapsed().as_secs_f64() * 1000.0;
        self.base_key = Some(base_key);
        self.dirty.compose = true;
    }

    /// Quantizes device frames and hands them to the device output when anything changed.
    fn publish_frames(&mut self, settings: &Settings) {
        let mut changed = self.published.is_none();
        let published = self.published.get_or_insert_with(HashMap::new);
        let mut present = 0;
        for frame in &self.rendered {
            if !matches!(frame.kind, FrameKind::Device(_)) {
                continue;
            }
            let Some(light) = self.lights.get(&settings.room, &frame.id) else {
                continue;
            };
            let Some(device) = light.device.as_ref().filter(|device| device.is_driven()) else {
                continue;
            };
            present += 1;
            self.scratch.clear();
            self.scratch
                .extend(frame.colors.iter().map(|color| color.map(channel_u8)));
            let rate = if light.device_rate == 0 {
                settings.update_rate
            } else {
                light.device_rate
            };
            match published.get_mut(device) {
                Some(existing) if existing.rate == rate && *existing.colors == *self.scratch => {}
                Some(existing) => {
                    *existing = OutputFrame {
                        colors: Arc::from(self.scratch.as_slice()),
                        rate,
                    };
                    changed = true;
                }
                None => {
                    published.insert(
                        device.clone(),
                        OutputFrame {
                            colors: Arc::from(self.scratch.as_slice()),
                            rate,
                        },
                    );
                    changed = true;
                }
            }
        }
        if published.len() != present {
            let current: HashSet<&DeviceId> = self
                .rendered
                .iter()
                .filter_map(|frame| self.lights.get(&settings.room, &frame.id))
                .filter_map(|light| light.device.as_ref())
                .collect();
            published.retain(|device, _| current.contains(device));
            changed = true;
        }
        if changed {
            self.devices.publish(published.clone());
        }
    }

    fn update_preview(&mut self, now: f64) {
        // A few integers that change only when the dark-border trim does.
        let sampling = self
            .screen_layout()
            .filter(|_| self.presence.window_visible && self.plan_source().0 == PlanSource::Screen);
        if self.view.sampling != sampling {
            self.view.sampling = sampling;
            self.dirty.view = true;
        }
        if !self.preview_visible() {
            self.preview_generation = self.rendered_generation;
            if !self.view.preview.is_empty()
                || !self.view.palette.is_empty()
                || self.view.game.field.is_some()
            {
                self.view.preview = Arc::new(HashMap::new());
                self.view.palette = Arc::from(Vec::new());
                self.view.bands = 0;
                self.view.game.field = None;
                self.dirty.view = true;
            }
            return;
        }
        if now < self.next_preview || self.preview_generation == self.rendered_generation {
            return;
        }
        self.next_preview = now + PREVIEW_PERIOD;
        self.preview_generation = self.rendered_generation;
        let mut drawing: HashMap<LightId, Vec<Rgb8>> = HashMap::new();
        for light in &self.settings.room.lights {
            let Some(frame) = self.rendered.get(&light.id) else {
                continue;
            };
            if frame.colors.is_empty() {
                continue;
            }
            let powered = light
                .device
                .as_ref()
                .is_none_or(|device| self.physical_power.get(device).copied().unwrap_or(true));
            let colors = if powered {
                frame.colors.iter().map(|color| color.map(channel_u8)).collect()
            } else {
                vec![[0, 0, 0]; frame.colors.len()]
            };
            drawing.insert(light.id.clone(), colors);
        }
        if *self.view.preview != drawing {
            self.view.preview = Arc::new(drawing);
            self.dirty.view = true;
        }
        let field = self
            .game
            .native
            .as_ref()
            .filter(|_| self.native_active())
            .map(|native| (native.shape, Arc::clone(&native.rgb)));
        let same = match (&self.view.game.field, &field) {
            (Some((a, x)), Some((b, y))) => a == b && Arc::ptr_eq(x, y),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.view.game.field = field;
            self.dirty.view = true;
        }
        let palette = self
            .screen_palette()
            .filter(|_| self.plan_source().0 == PlanSource::Screen);
        let bands = palette.map_or(0, |palette| palette.data.bands.len());
        let colors: Vec<Rgb8> = palette.map_or_else(Vec::new, |palette| {
            palette
                .data
                .palette()
                .iter()
                .map(|color| color.map(channel_u8))
                .collect()
        });
        if self.view.bands != bands || *self.view.palette != *colors {
            self.view.bands = bands;
            self.view.palette = Arc::from(colors);
            self.dirty.view = true;
        }
    }

    fn update_metrics(&mut self, now: f64) {
        let elapsed = now - self.measure_at;
        let counters = std::mem::take(&mut self.counters);
        let captures = f64::from(counters.captures);
        let compositions = f64::from(counters.compositions);
        let usage = self.resource_usage();
        let cpu_percent = match (usage, self.cpu_at) {
            (Some(usage), Some(before)) if elapsed > 0.0 => (usage.cpu_seconds - before) * 100.0 / elapsed,
            _ => 0.0,
        };
        self.cpu_at = usage.map(|usage| usage.cpu_seconds);
        let metrics = Metrics {
            capture_fps: captures / elapsed,
            capture_ms: counters.capture_ms / captures.max(1.0),
            sampling_ms: counters.sample_ms / captures.max(1.0),
            composition_fps: compositions / elapsed,
            spatial_ms: counters.spatial_ms / compositions.max(1.0),
            compose_ms: counters.compose_ms / compositions.max(1.0),
            bake_ms: self.view.metrics.bake_ms,
            cpu_percent,
            rss_mib: usage.map_or(0.0, |usage| usage.rss_mib),
        };
        self.view.metrics = metrics;
        self.view.status_line = if let Some(calibration) = &self.calibration {
            format!(
                "Calibration · {} · Processing {:.1} FPS",
                calibration.request.pattern.name(),
                metrics.composition_fps
            )
        } else if let Some(native) = self.game.native.as_ref().filter(|_| self.native_active()) {
            let name = self
                .game
                .sessions
                .iter()
                .find(|session| session.id == native.session)
                .map_or("Game", |session| session.application_name.as_str());
            let fps = self
                .game
                .rates
                .get(&native.session)
                .map_or(0.0, |meter| meter.fps);
            format!(
                "Game · {name} · {} · {fps:.0} Hz in · Processing {:.1} FPS",
                native.shape, metrics.composition_fps
            )
        } else if self.error.is_empty() {
            let active = if self.active.is_empty() {
                "—"
            } else {
                &self.active
            };
            format!(
                "{active} · Capture {:.1} FPS · Processing {:.1} FPS",
                metrics.capture_fps, metrics.composition_fps
            )
        } else {
            self.error.clone()
        };
        self.dirty.view = true;
        info!(
            active = %self.active,
            capture_error = %self.error,
            capture_fps = format_args!("{:.1}", metrics.capture_fps),
            capture_ms = format_args!("{:.2}", metrics.capture_ms),
            sampling_ms = format_args!("{:.3}", metrics.sampling_ms),
            composition_fps = format_args!("{:.1}", metrics.composition_fps),
            spatial_ms = format_args!("{:.3}", metrics.spatial_ms),
            compose_ms = format_args!("{:.3}", metrics.compose_ms),
            bake_ms = format_args!("{:.3}", metrics.bake_ms),
            bakes = self.cache.stats().bakes,
            bake_hits = self.cache.stats().hits,
            bake_invalidations = self.cache.stats().invalidations,
            bake_signatures = self.cache.stats().signatures,
            plans = self.cache.len(),
            game_sessions = self.game.sessions.len(),
            native = self.game.native.as_ref().map_or_else(String::new, |native| native.shape.to_string()),
            native_fps = format_args!(
                "{:.1}",
                self.game
                    .native
                    .as_ref()
                    .and_then(|native| self.game.rates.get(&native.session))
                    .map_or(0.0, |meter| meter.fps)
            ),
            game_events = self.game.overlay.stats().active,
            cpu_percent = format_args!("{:.1}", metrics.cpu_percent),
            rss_mib = format_args!("{:.1}", metrics.rss_mib),
            links = %self.link_summary(),
            "metrics"
        );
        self.measure_at = now;
    }

    fn link_summary(&self) -> String {
        let mut entries: Vec<String> = self
            .view
            .statuses
            .iter()
            .map(|(device, status)| {
                format!(
                    "{device}: {:.0} Hz, write {:.2} ms, wait {:.2} ms, overwritten {}, pending {} ({})",
                    status.hz,
                    status.write_ms,
                    status.wait_ms,
                    status.coalesced,
                    u8::from(status.pending),
                    status.state
                )
            })
            .collect();
        entries.sort();
        if entries.is_empty() {
            "none".to_owned()
        } else {
            entries.join("; ")
        }
    }

    /// Releases capture and audio resources; device links are released by publishing nothing.
    pub fn shutdown(&mut self) {
        self.release_game();
        self.stop_audio();
        self.release_capture();
        self.display = None;
        if self.running {
            self.devices.publish(HashMap::new());
        }
    }
}

#[cfg(test)]
mod window_tests {
    use super::WindowFocus;
    use crate::engine::backend;

    #[test]
    fn focus_ignores_transients_and_debounces_identity_changes() {
        let make = |handle, title: &str| backend::WindowTarget {
            identity: backend::WindowIdentity { handle, process: 42 },
            title: title.into(),
        };
        let mut focus = WindowFocus::default();
        focus.observe(Some(make(3, "Video")), 0.0);
        assert!(focus.accepted.is_none());
        focus.observe(Some(make(3, "Video (renamed)")), 0.25);
        assert_eq!(
            focus.accepted.as_ref().expect("accepted").title,
            "Video (renamed)"
        );
        focus.observe(None, 0.3);
        focus.observe(Some(make(4, "Brief focus")), 0.4);
        focus.observe(None, 0.5);
        assert_eq!(focus.accepted.as_ref().expect("retained").identity.handle, 3);
        focus.observe(Some(make(4, "New focus")), 1.0);
        focus.observe(Some(make(4, "New focus")), 1.3);
        assert_eq!(focus.accepted.expect("accepted new window").identity.handle, 4);
    }
}
