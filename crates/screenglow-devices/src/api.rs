//! The contract between the generic device scheduler and a hardware driver.
//!
//! A [`DeviceDriver`] knows one hardware protocol: it names the hardware behind a configured
//! identity, finds devices and opens connections. A [`DeviceConnection`] talks to one device.
//! The scheduler owns everything else: tasks, exclusive use of the hardware, rate limits,
//! retries, the newest frame, power requests and statistics. A driver must not queue frames,
//! retry connections or pace frames itself.
//!
//! # Where driver code runs
//!
//! Each driver has a thread of its own, with a single-threaded Tokio runtime. The scheduler moves
//! the driver object there when it starts, and everything below runs there.
//!
//! | Code | Runs | May block |
//! | --- | --- | --- |
//! | constructor, [`DeviceDriver::info`] | once at startup, on the application's main thread | no |
//! | [`DeviceDriver::enter_thread`] | once, on the driver's thread, before anything else | briefly |
//! | [`DeviceDriver::endpoint`] | often, on the driver's thread | no: pure computation |
//! | futures of the driver and its connections | on the driver's thread | no |
//! | `capabilities`, `power`, `health` | several times per second, on the driver's thread | no |
//! | `Drop` of futures, connections, the driver and the thread guard | on the driver's thread | briefly |
//!
//! Code that blocks the thread stops every light of *this* driver, including their release. Other
//! drivers, the interface and the end of the application are not affected. A driver that has not
//! finished when the application ends is left behind with whatever it still holds.
//!
//! The scheduler cancels an operation by dropping its future. That does **not** stop blocking work
//! the driver started elsewhere, so such work needs its own time limit: see
//! [`DeviceDriver::release`] and `docs/HARDWARE_DRIVER_DEVELOPMENT.md`.
//!
//! # Panics
//!
//! A panic ends the task of one device. Its hardware stays reserved, and
//! [`DeviceDriver::release`] is called on the same driver object before anything else happens to
//! it, also while the application stops. A driver must therefore keep its own state usable after a
//! panic. Panics that abort the process (a panic during unwinding, or in a C callback) end
//! ScreenGlow without any release.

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
    /// The hardware has no such function. On an open connection this is an answer, not a
    /// failure, and the connection stays open: a frame counts as rejected, a power request as
    /// unsupported, and initialization is skipped. From [`DeviceDriver::connect`] it means that
    /// the device cannot be used at all and is not retried.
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
    /// Whether connecting again with the same configuration can succeed.
    pub fn is_retryable(&self) -> bool {
        !matches!(
            self,
            Self::Configuration(_) | Self::Permanent(_) | Self::Unsupported(_)
        )
    }
}

/// One piece of hardware, named the same way by every driver that can reach it.
///
/// The scheduler gives each endpoint to at most one connection at a time. Two configured
/// identities that name the same hardware, such as two spellings of a Bluetooth address, must
/// therefore resolve to equal endpoints, while their stored spelling stays as it is.
///
/// Addresses are only comparable within a namespace. Drivers that share a transport must use
/// the same namespace and the same canonical spelling. One device reachable over two transports
/// has two endpoints: the scheduler cannot know that they belong together.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Endpoint {
    namespace: String,
    address: String,
}

impl Endpoint {
    /// An endpoint whose `address` is already canonical in `namespace`. Nothing is normalized
    /// here, because only the driver knows whether case or punctuation matters.
    pub fn new(namespace: impl Into<String>, address: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            address: address.into(),
        }
    }

    /// The Bluetooth device with a 48-bit address such as `02:00:00:00:00:0A`, in either case;
    /// `None` if the text is not such an address. Every Bluetooth driver must use this.
    pub fn bluetooth(address: &str) -> Option<Self> {
        let octets: Vec<&str> = address.split(':').collect();
        let valid = octets.len() == 6
            && octets
                .iter()
                .all(|octet| octet.len() == 2 && octet.bytes().all(|byte| byte.is_ascii_hexdigit()));
        valid.then(|| Self::new("bluetooth", address.to_ascii_uppercase()))
    }

    /// Something that exists only inside `driver`, such as an emulated device.
    pub fn private(driver: &DriverId, address: impl Into<String>) -> Self {
        Self::new(format!("driver:{driver}"), address)
    }
}

/// What a device's power command can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PowerControl {
    /// There is no power command.
    #[default]
    None,
    /// The command sets a state: "off" leaves the light off, however often it arrives. If the
    /// answer is lost, the scheduler repeats the command while the request is still valid.
    Absolute,
    /// Sending the command again could undo it, as with a toggle. The scheduler calls
    /// [`DeviceConnection::set_power`] at most once per request. If the outcome is unknown, it is
    /// reported as unknown. Such a driver must read the state directly before it sends a toggle,
    /// and answer [`DeviceError::Unsupported`] if it cannot.
    NotRepeatable,
}

/// What a connection reports about its hardware. Values may become known or change while the
/// connection is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeviceCapabilities {
    /// Independently controllable points the hardware has confirmed, `None` until then. Never
    /// report a guess: the light is laid out again for every confirmed count, higher or lower.
    /// More than [`MAX_LIGHT_POINTS`](screenglow_core::model::MAX_LIGHT_POINTS) cannot be
    /// operated as one light and ends the connection with a message.
    pub points: Option<u16>,
    /// What the power command can do.
    pub power_control: PowerControl,
    /// Most frames per second the device accepts. It only lowers the user's rate.
    pub max_rate: Option<u32>,
    /// Offer an unchanged frame again after this time, for hardware that reverts to its own
    /// program without fresh data. `None` offers an accepted frame only once.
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
    /// The device already shows this frame, so nothing was sent. Does not count as a sent
    /// frame and does not delay the next one.
    Unchanged,
    /// Nothing was sent because the device was not ready: it had to be woken, or its buffer is
    /// full. The newest frame is offered again after 2 ms, and after twice as long each time
    /// the answer repeats, up to 250 ms.
    Deferred,
    /// This device cannot show this frame. The connection stays open and the reason is shown to
    /// the user. The same frame is not offered again in a row until the capabilities change or a
    /// power request was carried out; a different frame is, at the normal frame rate.
    ///
    /// Only the last refusal is remembered. After frames A, B and A again, the second A is a new
    /// newest frame and is offered, even if the first one was refused.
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
    /// Text shown before the first search, such as why searching is unavailable.
    pub discovery_hint: Option<String>,
}

/// A device found by a driver's discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCandidate {
    /// The identity stored when the user adds the device; it names the driver.
    pub device: DeviceId,
    /// Name shown to the user and given to the new light.
    pub name: String,
    /// Point count, if the search already revealed it. It only shapes the new light's first
    /// layout until the connection reports the confirmed count. A light with no points, or with
    /// more than one light can have, is not added.
    pub points: Option<u16>,
    /// Signal strength in dBm, if the transport has one.
    pub signal: Option<i16>,
}

/// A hardware driver: one protocol, over any transports it needs.
///
/// The object is created by the application, moved to its own thread, used only there and dropped
/// there. See the [module documentation](self) for what may block.
pub trait DeviceDriver: fmt::Debug + Send + Sync {
    /// Identity and description. Called once, at registration.
    fn info(&self) -> DriverInfo;

    /// Names the hardware behind a configured identity.
    ///
    /// This is a pure computation on the identity: no I/O, no name resolution, no waiting for a
    /// lock that an operation may hold. An error is final until the user changes the
    /// configuration, so report only what cannot work; unreachable devices are reported by
    /// [`Self::connect`].
    fn endpoint(&self, device: &DeviceId) -> Result<Endpoint, DeviceError>;

    /// Opens a connection to a device [`Self::endpoint`] accepted. `found` reports that the
    /// device was located and is being connected; it only affects the displayed state.
    ///
    /// If this fails, or the scheduler drops the future, [`Self::release`] follows.
    fn connect<'a>(
        &'a self,
        device: &'a DeviceId,
        found: &'a (dyn Fn() + Send + Sync),
    ) -> BoxFuture<'a, Result<Box<dyn DeviceConnection>, DeviceError>>;

    /// Makes sure that nothing this driver opened still uses the device, and confirms it.
    ///
    /// Called after [`Self::connect`] failed or was dropped, and after
    /// [`DeviceConnection::close`] failed or ran out of time. Return `Ok` only if the device is
    /// free: until then the scheduler lets nobody connect to it, and it asks again after growing
    /// pauses of 1 s to 60 s. Other devices are not affected. "I cannot tell" is an error: an
    /// empty answer, a lost monitor or a vanished notification is not a confirmation.
    ///
    /// Also called after a panic of this device's task, and once more when the application stops.
    ///
    /// A driver whose connections and futures release everything when dropped has nothing left
    /// to do here and returns `Ok`. A driver that hands work to a thread or a system service
    /// must check that this work really ended.
    fn release<'a>(&'a self, device: &'a DeviceId) -> BoxFuture<'a, Result<(), DeviceError>>;

    /// Searches for devices for about `duration`; `None` if the hardware cannot be discovered and
    /// is always configured by hand.
    ///
    /// The search ends with an error for the user if it takes more than 10 seconds in total; the
    /// scheduler then drops the future, keeps what other drivers found and goes on. Whatever the
    /// search started must end when the future is dropped, without waiting.
    ///
    /// Searches of different drivers never overlap. They do overlap with connecting, feeding and
    /// releasing lights, of this and of other drivers: nothing gives a search exclusive use of a
    /// Bluetooth adapter.
    fn discover(
        &self,
        duration: Duration,
    ) -> Option<BoxFuture<'_, Result<Vec<DeviceCandidate>, DeviceError>>> {
        let _ = duration;
        None
    }

    /// Prepares the driver's thread for platform interfaces bound to a thread. Called once on
    /// that thread, first of all. The returned guard is dropped there after every connection and
    /// the driver itself.
    fn enter_thread(&self) -> Option<Box<dyn Any>> {
        None
    }
}

/// An open connection to one device, used by exactly one scheduler task.
pub trait DeviceConnection: fmt::Debug + Send {
    /// What is known about the hardware now. Called several times per second: return stored
    /// values, or take in reports that already arrived, but do no I/O.
    fn capabilities(&mut self) -> DeviceCapabilities;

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
    /// it. The frame can have any length, also right after the point count changed: reject what
    /// the device cannot show, including an empty frame.
    fn send_frame<'a>(&'a mut self, colors: &'a [Rgb8]) -> BoxFuture<'a, Result<FrameOutcome, DeviceError>>;

    /// Switches the device on or off and returns the state it then reported, or `None` if the
    /// device accepted the command but cannot confirm it. Called only with
    /// [`DeviceCapabilities::power_control`].
    ///
    /// The scheduler first calls this within 8 seconds of the user's request, or never, and waits
    /// at most 10 seconds for it. An error means that the outcome is unknown, whether or not
    /// anything was sent: the connection is closed, and an [`PowerControl::Absolute`] command is
    /// repeated on the next one if the request is still valid. Never return a state the device
    /// did not report. Also called to switch off a light that had confirmed "off" and came back on.
    fn set_power(&mut self, on: bool) -> BoxFuture<'_, Result<Option<bool>, DeviceError>> {
        let _ = on;
        Box::pin(async {
            Err(DeviceError::Unsupported(
                "This light has no power control".to_owned(),
            ))
        })
    }

    /// Closes the connection and leaves the light as it is. `Ok` confirms that the device is
    /// free for another connection, by the same rules as [`DeviceDriver::release`]. After an error, or after 30 seconds, the scheduler treats
    /// the device as still in use until [`DeviceDriver::release`] confirms otherwise.
    fn close(self: Box<Self>) -> BoxFuture<'static, Result<(), DeviceError>>;
}
