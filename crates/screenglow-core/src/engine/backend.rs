//! Platform boundaries of the engine: display capture, playback audio and device output.
//!
//! Linux implements these with X11 (RandR/XRender) and PipeWire, Windows with its own capture
//! and audio interfaces. Hardware protocols stay behind [`DeviceOutput`]: the engine publishes
//! colors per device and never learns which driver or transport delivers them.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use crate::audio::AudioBlock;
use crate::color::Rgb8;
use crate::model::DeviceId;

/// Width of the reduced capture frame.
pub const CAPTURE_WIDTH: usize = 128;
/// Height of the reduced capture frame.
pub const CAPTURE_HEIGHT: usize = 72;
/// Bytes of one reduced RGB888 capture frame.
pub const CAPTURE_BYTES: usize = CAPTURE_WIDTH * CAPTURE_HEIGHT * 3;

/// A connected display output in desktop coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Operating-system output name, such as `DP-2`.
    pub name: String,
    /// User-facing monitor label, when the platform provides one.
    pub label: Option<String>,
    /// Left edge in desktop pixels (may be negative).
    pub x: i32,
    /// Top edge in desktop pixels (may be negative).
    pub y: i32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Current mode name, such as `2560x1440`.
    pub mode: String,
    /// Refresh rate text, such as `59.95`.
    pub hz: String,
}

impl Output {
    /// Display name suitable for menus while `name` remains the configuration key.
    pub fn label(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }

    /// Whether a desktop point lies in the half-open output rectangle.
    pub fn contains(&self, point: (i32, i32)) -> bool {
        let (x, y) = (i64::from(point.0), i64::from(point.1));
        let (left, top) = (i64::from(self.x), i64::from(self.y));
        left <= x && x < left + i64::from(self.width) && top <= y && y < top + i64::from(self.height)
    }

    /// Width divided by height.
    pub fn aspect(&self) -> f64 {
        if self.height == 0 {
            16.0 / 9.0
        } else {
            f64::from(self.width) / f64::from(self.height)
        }
    }
}

/// A failure reported by a platform backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendError(pub String);

impl fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for BackendError {}

/// Process-scoped window identity. This value is never persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowIdentity {
    /// Platform-native handle.
    pub handle: u64,
    /// Window owner, checked again before capture.
    pub process: u32,
}

/// A transient selectable window entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowTarget {
    /// Identity independent of the title.
    pub identity: WindowIdentity,
    /// Label to show in the UI.
    pub title: String,
}

/// Display discovery, reduced capture and pointer position.
pub trait DisplayBackend: Send {
    /// Lists connected, active outputs in system order.
    fn outputs(&mut self) -> Result<Vec<Output>, BackendError>;

    /// Reports a pending display topology change, where supported.
    fn outputs_changed(&mut self) -> bool {
        false
    }

    /// Captures `output` reduced to [`CAPTURE_WIDTH`]×[`CAPTURE_HEIGHT`] RGB888 into `rgb`.
    ///
    /// The reduction must happen before pixels reach this process where the platform
    /// allows it; `rgb` has exactly [`CAPTURE_BYTES`] bytes.
    fn capture(&mut self, output: &Output, rgb: &mut [u8]) -> Result<(), BackendError>;

    /// Whether this backend supports capture of individual windows.
    fn window_capture_supported(&self) -> bool {
        false
    }

    /// The eligible foreground window, if any.
    fn active_window(&mut self) -> Option<WindowTarget> {
        None
    }

    /// Enumerates eligible windows.
    fn windows(&mut self) -> Vec<WindowTarget> {
        Vec::new()
    }

    /// Reads only the selected window, reduced to the capture size.
    /// A successful false result means the capture session is still preparing its first frame.
    fn capture_window(&mut self, _window: WindowIdentity, _rgb: &mut [u8]) -> Result<bool, BackendError> {
        Err(BackendError(
            "Window capture is unavailable on this backend".into(),
        ))
    }

    /// Discards capture sessions for physical outputs no longer sampled.
    fn retain_capture_outputs(&mut self, _outputs: &[&str]) {}

    /// Releases an inactive capture session.
    fn stop_capture(&mut self) {}

    /// The pointer position in desktop coordinates, if known.
    fn cursor(&mut self) -> Option<(i32, i32)>;
}

/// Playback (loopback) audio monitor of the default output. Never a microphone.
pub trait AudioMonitor: Send {
    /// Starts watching the default output. Idempotent.
    fn start(&mut self) -> Result<(), BackendError>;

    /// Returns new complete blocks; `accepts` decides whether the current output's route is
    /// enabled, and a disabled route stops recording while keeping the output watcher.
    fn read(
        &mut self,
        accepts: &mut dyn FnMut(Option<&str>) -> bool,
    ) -> Result<Vec<AudioBlock>, BackendError>;

    /// The current default output, once known.
    fn sink(&self) -> Option<&str>;

    /// Human-readable monitor state.
    fn status(&self) -> &str;

    /// Increments whenever the recorder restarts, which resets the audio envelope.
    fn generation(&self) -> u64;

    /// Stops the watcher and the recorder. Idempotent.
    fn stop(&mut self);
}

/// The protocol layer of native game lighting (SGLP) as seen by the engine.
///
/// Implementations wrap an embedded listener; both calls must return promptly and never wait
/// for network I/O, so the engine thread is never blocked by a game.
pub trait GameLink: Send {
    /// Replaces `out` with the live sessions in authorization order.
    fn sessions(&mut self, out: &mut Vec<crate::game::GameSession>);

    /// Publishes the native owner to the protocol layer (`None` releases ownership), which
    /// reports it to the games as SOURCE_STATUS.
    fn select(&mut self, session: Option<&str>);
}

/// The newest frame for one device together with its rate cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputFrame {
    /// Colors in native index order.
    pub colors: Arc<[Rgb8]>,
    /// Maximum update rate in Hz.
    pub rate: u32,
}

/// Connection state of one device link.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LinkState {
    /// No task exists for the device.
    #[default]
    Disconnected,
    /// The device is not advertising or not yet found.
    Waiting,
    /// The device was found and a connection is being opened.
    Connecting,
    /// Frames are being delivered.
    Connected,
    /// The link is being closed.
    Disconnecting,
    /// The previous attempt failed and will be retried.
    Retrying(String),
    /// The link is up but this device cannot show the frame.
    Rejected(String),
    /// The device cannot be used as configured (for example, its driver is not part of this
    /// build). It is not retried until the configuration changes.
    Failed(String),
    /// Closing failed.
    DisconnectError(String),
}

impl fmt::Display for LinkState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinkState::Disconnected => formatter.write_str("Disconnected"),
            LinkState::Waiting => formatter.write_str("Waiting for the light to become available"),
            LinkState::Connecting => formatter.write_str("Connecting…"),
            LinkState::Connected => formatter.write_str("Connected"),
            LinkState::Disconnecting => formatter.write_str("Disconnecting…"),
            LinkState::Retrying(error) => write!(formatter, "Retrying · {error}"),
            LinkState::Rejected(error) | LinkState::Failed(error) => formatter.write_str(error),
            LinkState::DisconnectError(error) => write!(formatter, "Disconnect error: {error}"),
        }
    }
}

/// Status and delivery statistics of one device link.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LinkStatus {
    /// Connection state.
    pub state: LinkState,
    /// Writes completed during the last second.
    pub hz: f64,
    /// Duration of the last host-side frame transfer in milliseconds.
    pub write_ms: f64,
    /// Power state reported by the device; `None` when unknown or not reportable.
    pub power: Option<bool>,
    /// Native point count confirmed by the device; `None` until it is known.
    pub zones: Option<u16>,
    /// Time the last sent frame waited in the mailbox, in milliseconds.
    pub wait_ms: f64,
    /// Frames replaced before they were sent.
    pub coalesced: u64,
    /// Whether a newer frame is pending.
    pub pending: bool,
}

impl LinkStatus {
    /// A status with only a state.
    pub fn new(state: LinkState) -> Self {
        Self {
            state,
            ..Self::default()
        }
    }

    /// Whether frames are being delivered.
    pub fn is_connected(&self) -> bool {
        self.state == LinkState::Connected
    }
}

/// Latest-state delivery of device frames.
pub trait DeviceOutput: Send {
    /// Replaces the whole set of device frames; devices absent from `frames` are released.
    fn publish(&self, frames: HashMap<DeviceId, OutputFrame>);

    /// Requests a power state; the newest request replaces an unsent older one.
    ///
    /// The command is carried out soon or not at all: it is never repeated later because a
    /// device came back or lighting started. What lasts is the wish: a device switched off
    /// receives no frames until it is switched on.
    fn set_power(&self, device: &DeviceId, on: bool);

    /// Restores a power state remembered from an earlier session without sending a command.
    ///
    /// A device latched off receives no frames, so a lamp the user switched off is not
    /// powered on by lighting; the next [`set_power`](Self::set_power) replaces the latch.
    /// An explicit request made earlier in this session is kept.
    fn latch_power(&self, device: &DeviceId, on: bool) {
        let _ = (device, on);
    }

    /// The current link statuses.
    fn statuses(&self) -> HashMap<DeviceId, LinkStatus>;
}

/// Process resource usage for metrics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResourceUsage {
    /// Total CPU time consumed by the process, in seconds.
    pub cpu_seconds: f64,
    /// Resident set size in MiB.
    pub rss_mib: f64,
}

/// The platform services an engine runs with.
pub struct Backends {
    /// Display capture; `None` when no supported display server is available.
    pub display: Option<Box<dyn DisplayBackend>>,
    /// Playback audio; `None` when no supported audio system is available.
    pub audio: Option<Box<dyn AudioMonitor>>,
    /// Device output.
    pub devices: Box<dyn DeviceOutput>,
    /// Process resource probe for metrics.
    pub resources: Option<fn() -> Option<ResourceUsage>>,
}

impl fmt::Debug for Backends {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Backends")
            .field("display", &self.display.is_some())
            .field("audio", &self.audio.is_some())
            .finish_non_exhaustive()
    }
}
