//! The contract between the generic device scheduler and a hardware driver.
//!
//! A [`DeviceDriver`] knows one hardware protocol: it validates configured identities, finds
//! devices and opens connections. A [`DeviceConnection`] talks to one device. The scheduler
//! owns everything else: tasks, rate limits, retries, the newest frame, power requests and
//! statistics. A driver must not queue frames, retry connections or pace frames itself.
//!
//! Every method runs on the shared, single-threaded device runtime. Futures must bound their
//! I/O with timeouts and must not block the thread: move blocking platform calls to
//! [`tokio::task::spawn_blocking`] or a thread owned by the connection. The scheduler cancels
//! an operation by dropping its future.

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use screenglow_core::color::Rgb8;
use screenglow_core::model::{DeviceId, DriverId};
use thiserror::Error;
use tokio::sync::watch;

/// A boxed future, which keeps the driver traits usable as trait objects.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Why a device operation failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DeviceError {
    /// The device is not reachable now, such as a light that is not advertising. Retried, and
    /// shown as waiting rather than as a failure.
    #[error("{0}")]
    Unavailable(String),
    /// The connection could not be established. Retried.
    #[error("{0}")]
    Connect(String),
    /// The connection dropped. Retried.
    #[error("Link lost")]
    Lost,
    /// Communication failed on an open connection, which is closed and reopened.
    #[error("{0}")]
    Communication(String),
    /// The hardware has no such function. This is an answer, not a failure: the connection
    /// stays open.
    #[error("{0}")]
    Unsupported(String),
    /// The configured identity cannot work with this driver or build. Not retried.
    #[error("{0}")]
    Configuration(String),
    /// The device refused permanently, such as incompatible firmware. Not retried.
    #[error("{0}")]
    Permanent(String),
}

impl DeviceError {
    /// Whether a later attempt with the same configuration can succeed.
    pub fn is_retryable(&self) -> bool {
        !matches!(self, Self::Configuration(_) | Self::Permanent(_))
    }
}

/// What a connection reports about its hardware. Cheap to read; values may become known or
/// change while the connection is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeviceCapabilities {
    /// Independently controllable points; `None` until known.
    pub points: Option<u16>,
    /// Whether the device has a power command.
    pub power_control: bool,
    /// Fastest frame rate the device accepts, in Hz. It only lowers the user's rate.
    pub max_rate: Option<u32>,
    /// Offer an unchanged frame again after this time, for hardware that reverts to its own
    /// program without fresh data. `None` sends unchanged frames only once.
    pub refresh_interval: Option<Duration>,
}

/// What happened to an offered frame. Communication failures are [`DeviceError`]s instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameOutcome {
    /// The frame was handed to the device.
    Sent {
        /// Host-side duration of the transfer, without preparation or confirmation.
        transfer: Duration,
    },
    /// The device already shows this frame, so nothing was sent.
    Unchanged,
    /// The connection first had to prepare the device (wake it, for example). The scheduler
    /// offers the newest frame again at once.
    Deferred,
    /// This device cannot show this frame. The connection stays open, the reason is shown to
    /// the user and the newest frame is offered again later.
    Rejected(String),
}

/// The driver's side of [`ConnectionHealth`]; dropping it also reports a lost connection.
#[derive(Debug)]
pub struct HealthSignal(watch::Sender<bool>);

impl HealthSignal {
    /// Reports that the connection dropped.
    pub fn lost(&self) {
        self.0.send_replace(false);
    }
}

/// Tells the scheduler whether a connection is still up.
#[derive(Debug, Clone)]
pub struct ConnectionHealth(watch::Receiver<bool>);

impl ConnectionHealth {
    /// A healthy connection and the signal that ends it. A driver for connectionless hardware
    /// keeps the signal for the lifetime of the connection and may never use it.
    pub fn channel() -> (HealthSignal, Self) {
        let (sender, receiver) = watch::channel(true);
        (HealthSignal(sender), Self(receiver))
    }

    /// Whether the connection is up.
    pub fn is_connected(&self) -> bool {
        *self.0.borrow() && self.0.has_changed().is_ok()
    }

    /// Resolves when the connection drops.
    pub async fn lost(&mut self) {
        // An error means the driver dropped its signal, which is also a disconnect.
        let _closed = self.0.wait_for(|connected| !connected).await;
    }
}

impl From<watch::Receiver<bool>> for ConnectionHealth {
    /// Uses a channel whose value becomes `false` when the connection drops.
    fn from(receiver: watch::Receiver<bool>) -> Self {
        Self(receiver)
    }
}

/// Static description of a driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverInfo {
    /// Stable identifier stored in configurations: lowercase letters, digits and `-`.
    pub id: DriverId,
    /// Name shown to users.
    pub name: &'static str,
    /// Supported hardware or protocol family, in one sentence.
    pub hardware: &'static str,
}

/// A device found by a driver's discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCandidate {
    /// The identity stored when the user adds the device; it names the driver.
    pub device: DeviceId,
    /// Name shown to the user and given to the new light.
    pub name: String,
    /// Point count, if it is known before connecting.
    pub points: Option<u16>,
    /// Signal strength in dBm, if the transport has one.
    pub signal: Option<i16>,
}

/// A hardware driver: one protocol, over any transports it needs.
pub trait DeviceDriver: fmt::Debug + Send + Sync {
    /// Identity and description. Must always return the same value.
    fn info(&self) -> DriverInfo;

    /// Checks a configured identity without any I/O. An error is final until the user changes
    /// the configuration, so report only what cannot work; unreachable devices are reported by
    /// [`Self::connect`].
    fn validate(&self, device: &DeviceId) -> Result<(), DeviceError>;

    /// Opens a connection to a validated device. `found` reports that the device was located
    /// and is being connected; it only affects the displayed state.
    ///
    /// On error everything opened so far must be closed. If the scheduler drops the future,
    /// resources must be released by `Drop` or by [`Self::abandon`].
    fn connect<'a>(
        &'a self,
        device: &'a DeviceId,
        found: &'a (dyn Fn() + Send + Sync),
    ) -> BoxFuture<'a, Result<Box<dyn DeviceConnection>, DeviceError>>;

    /// Releases what a dropped [`Self::connect`] left open and cannot release in `Drop`. The
    /// same device is not connected again before this finishes.
    fn abandon<'a>(&'a self, device: &'a DeviceId) -> BoxFuture<'a, ()> {
        let _ = device;
        Box::pin(async {})
    }

    /// Searches for devices for about `duration`; `None` if the hardware cannot be discovered
    /// and is always configured by hand. The scheduler never runs two searches at once, so
    /// drivers may use shared resources such as a Bluetooth adapter.
    fn discover(
        &self,
        duration: Duration,
    ) -> Option<BoxFuture<'_, Result<Vec<DeviceCandidate>, DeviceError>>> {
        let _ = duration;
        None
    }

    /// Text shown before the first search, such as why searching is unavailable.
    fn discovery_hint(&self) -> Option<String> {
        None
    }

    /// Prepares the device thread for platform interfaces bound to a thread. Called once on
    /// that thread; the returned guard is dropped there after every connection closed.
    fn enter_thread(&self) -> Option<Box<dyn Any>> {
        None
    }
}

/// An open connection to one device, used by exactly one scheduler task.
pub trait DeviceConnection: fmt::Debug + Send {
    /// What is known about the hardware.
    fn capabilities(&self) -> DeviceCapabilities;

    /// The last power state the device reported; `None` if unknown or not reportable. Never
    /// return an assumed state.
    fn power(&self) -> Option<bool> {
        None
    }

    /// Watches the connection. Called once, after [`DeviceDriver::connect`].
    fn health(&self) -> ConnectionHealth;

    /// Reads the device's initial state before the first frame. It must not change what the
    /// device shows or power it on. An error closes the connection and is retried.
    fn initialize(&mut self) -> BoxFuture<'_, Result<(), DeviceError>> {
        Box::pin(async { Ok(()) })
    }

    /// Shows a frame: one RGB color per native point, in the device's own order.
    ///
    /// The scheduler offers the newest frame when its colors changed, after every power
    /// request, and after [`DeviceCapabilities::refresh_interval`]. Send it now; never queue
    /// it. An empty frame is valid input and must be rejected, not treated as black.
    fn send_frame<'a>(&'a mut self, colors: &'a [Rgb8]) -> BoxFuture<'a, Result<FrameOutcome, DeviceError>>;

    /// Switches the device on or off and returns the state it then reported, or `None` if the
    /// device accepted the command but cannot confirm it. Called only for explicit requests
    /// and only with [`DeviceCapabilities::power_control`].
    fn set_power(&mut self, on: bool) -> BoxFuture<'_, Result<Option<bool>, DeviceError>> {
        let _ = on;
        Box::pin(async {
            Err(DeviceError::Unsupported(
                "This light has no power control".to_owned(),
            ))
        })
    }

    /// Closes the connection and releases its resources, leaving the light as it is. The
    /// scheduler waits for it before it connects the same device again and before it stops.
    fn close(self: Box<Self>) -> BoxFuture<'static, Result<(), DeviceError>>;
}
