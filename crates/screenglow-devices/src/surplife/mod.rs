//! The SurpLife driver: LunaLight and compatible Bluetooth LE lamps.
//!
//! This is the production reference for hardware drivers. Everything specific to the protocol
//! stays in this module: the GATT session with its sequence counter and write capacity
//! ([`link`]), the platform transports (`bluez`, `winrt`), the emulated lamps
//! ([`SimulatedNetwork`]), payload deduplication and the power behavior of the lamps. The wire
//! format itself is encoded and decoded by [`screenglow_core::protocol`].

#[cfg(target_os = "linux")]
mod bluez;
mod link;
mod simulated;
#[cfg(windows)]
mod winrt;

use std::time::Duration;

use screenglow_core::color::Rgb8;
use screenglow_core::model::{DeviceId, DriverId, Transport};
use screenglow_core::protocol::{Advertisement, HEADER_LEN, KIND_COMMAND, room_name};
use tokio::time::Instant;

use self::link::{Gatt, LinkError, SurpLifeLink};
pub use self::simulated::{SimulatedDevice, SimulatedNetwork, state_notification};
use crate::api::{
    BoxFuture, ConnectionHealth, DeviceCandidate, DeviceCapabilities, DeviceConnection, DeviceDriver,
    DeviceError, DriverInfo, FrameOutcome,
};

/// The driver's stable identifier.
pub const DRIVER_ID: &str = "surplife";
/// Native points of an emulated lamp that was not configured otherwise.
pub const EMULATED_POINTS: u16 = 18;

/// The identity of the emulated lamp with the given number.
pub fn emulated_light(number: u32) -> DeviceId {
    DeviceId::for_driver(
        DriverId::new(DRIVER_ID),
        Transport::Simulated,
        format!("sim-{number}"),
    )
}

/// The SurpLife hardware driver.
#[derive(Debug)]
pub struct SurpLifeDriver {
    simulated: SimulatedNetwork,
    bluetooth: bool,
    #[cfg(target_os = "linux")]
    bluez: bluez::Bluez,
}

impl SurpLifeDriver {
    /// A driver for the emulated lamps of `simulated` and, if `bluetooth` is set, real lamps
    /// through the platform's Bluetooth stack.
    pub fn new(simulated: SimulatedNetwork, bluetooth: bool) -> Self {
        Self {
            simulated,
            bluetooth,
            #[cfg(target_os = "linux")]
            bluez: bluez::Bluez::new(),
        }
    }

    /// Opens the transport and subscribes to notifications.
    async fn open(
        &self,
        device: &DeviceId,
        found: &(dyn Fn() + Send + Sync),
    ) -> Result<SurpLifeLink, LinkError> {
        let connection_started = Instant::now();
        let gatt = match &device.transport {
            Transport::Simulated => Gatt::Simulated(self.simulated.open(&device.value).await?),
            #[cfg(target_os = "linux")]
            Transport::Ble => Gatt::Bluez(self.bluez.open(&device.value, found).await?),
            #[cfg(windows)]
            Transport::Ble => {
                found();
                Gatt::WinRt(winrt::WinGatt::open(&device.value).await?)
            }
            other => return Err(LinkError::Transport(unsupported_transport(other))),
        };
        found();
        let gatt_started = Instant::now();
        let mut link = SurpLifeLink::new(gatt);
        if let Err(error) = link.establish().await {
            if let Err(close) = link.close().await {
                tracing::warn!(%device, %close, "closing a failed link");
            }
            return Err(error);
        }
        tracing::debug!(%device, connection_ms = (gatt_started - connection_started).as_secs_f64() * 1000.0, gatt_init_ms = gatt_started.elapsed().as_secs_f64() * 1000.0, "link ready");
        Ok(link)
    }

    async fn scan(&self, duration: Duration) -> Result<Vec<Advertisement>, DeviceError> {
        if !self.bluetooth {
            return Err(bluetooth_disabled());
        }
        #[cfg(target_os = "linux")]
        {
            self.bluez
                .scan(duration)
                .await
                .map_err(|error| DeviceError::Communication(error.to_string()))
        }
        #[cfg(windows)]
        {
            let found = winrt::scan(duration, None).await?;
            Ok(found
                .into_values()
                .map(|(_, advertisement)| advertisement)
                .collect())
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = duration;
            Err(DeviceError::Configuration(unsupported_transport(&Transport::Ble)))
        }
    }
}

fn bluetooth_disabled() -> DeviceError {
    DeviceError::Configuration("Bluetooth is disabled".to_owned())
}

fn unsupported_transport(transport: &Transport) -> String {
    format!(
        "SurpLife lights cannot be reached over transport {:?} on this platform",
        transport.as_str()
    )
}

fn candidate(advertisement: Advertisement) -> DeviceCandidate {
    DeviceCandidate {
        name: room_name(&advertisement.name),
        points: Some(advertisement.zones),
        signal: Some(advertisement.rssi),
        device: DeviceId::for_driver(DriverId::new(DRIVER_ID), Transport::Ble, advertisement.address),
    }
}

impl DeviceDriver for SurpLifeDriver {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            id: DriverId::new(DRIVER_ID),
            name: "SurpLife",
            hardware: "LunaLight and compatible SurpLife Bluetooth LE lamps",
        }
    }

    fn validate(&self, device: &DeviceId) -> Result<(), DeviceError> {
        match &device.transport {
            Transport::Simulated => Ok(()),
            #[cfg(any(target_os = "linux", windows))]
            Transport::Ble if !self.bluetooth => Err(bluetooth_disabled()),
            #[cfg(target_os = "linux")]
            Transport::Ble => Ok(()),
            #[cfg(windows)]
            Transport::Ble => winrt::parse_address(&device.value)
                .map(|_| ())
                .ok_or_else(|| DeviceError::Configuration("Invalid BLE address".to_owned())),
            other => Err(DeviceError::Configuration(unsupported_transport(other))),
        }
    }

    fn connect<'a>(
        &'a self,
        device: &'a DeviceId,
        found: &'a (dyn Fn() + Send + Sync),
    ) -> BoxFuture<'a, Result<Box<dyn DeviceConnection>, DeviceError>> {
        Box::pin(async move {
            let opened = self.open(device, found).await;
            // From here on the result owns the connection, so `abandon` must not touch it. There
            // is no await in between: the scheduler receives the result or drops it before this.
            #[cfg(target_os = "linux")]
            self.bluez.complete(&device.value);
            let link = opened.map_err(|error| match error {
                LinkError::NotAdvertising | LinkError::Lost => DeviceError::from(error),
                other => DeviceError::Connect(other.to_string()),
            })?;
            Ok(Box::new(SurpLifeConnection::new(link)) as Box<dyn DeviceConnection>)
        })
    }

    #[cfg(target_os = "linux")]
    fn abandon<'a>(&'a self, device: &'a DeviceId) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if device.transport == Transport::Ble {
                self.bluez.abort(&device.value).await;
            }
        })
    }

    fn discover(
        &self,
        duration: Duration,
    ) -> Option<BoxFuture<'_, Result<Vec<DeviceCandidate>, DeviceError>>> {
        Some(Box::pin(async move {
            let found = self.scan(duration).await?;
            Ok(found.into_iter().map(candidate).collect())
        }))
    }

    fn discovery_hint(&self) -> Option<String> {
        Some(if self.bluetooth {
            "Search for nearby SurpLife devices".to_owned()
        } else {
            "Bluetooth is disabled; emulated devices remain available".to_owned()
        })
    }

    #[cfg(windows)]
    fn enter_thread(&self) -> Option<Box<dyn std::any::Any>> {
        match winrt::Apartment::enter() {
            Ok(apartment) => Some(Box::new(apartment)),
            Err(error) => {
                tracing::warn!(%error, "WinRT initialization failed");
                None
            }
        }
    }
}

impl From<LinkError> for DeviceError {
    fn from(error: LinkError) -> Self {
        match error {
            LinkError::NotAdvertising => Self::Unavailable(error.to_string()),
            LinkError::Lost => Self::Lost,
            other => Self::Communication(other.to_string()),
        }
    }
}

/// An open SurpLife session with its delivery state.
#[derive(Debug)]
struct SurpLifeConnection {
    link: SurpLifeLink,
    /// The power state last reported by the lamp.
    power: Option<bool>,
    /// The payload the lamp shows: different colors can encode to the same bytes.
    shown: Option<Vec<u8>>,
}

impl SurpLifeConnection {
    fn new(link: SurpLifeLink) -> Self {
        Self {
            link,
            power: None,
            shown: None,
        }
    }

    async fn send(&mut self, colors: &[Rgb8]) -> Result<FrameOutcome, LinkError> {
        let payload = match self.link.picture_payload(colors) {
            Ok(payload) => payload,
            Err(error) => return Ok(FrameOutcome::Rejected(error.to_string())),
        };
        if self.shown.as_ref() == Some(&payload) {
            return Ok(FrameOutcome::Unchanged);
        }
        // A lamp that is off ignores pictures, while a single color switches it on by itself.
        if colors.len() > 1 && self.power == Some(false) {
            self.power = self.link.power(true).await?;
            return Ok(FrameOutcome::Deferred);
        }
        let started = Instant::now();
        self.link.send(KIND_COMMAND, &payload).await?;
        let transfer = started.elapsed();
        tracing::trace!(
            packet_bytes = payload.len() + HEADER_LEN,
            "SurpLife packet written"
        );
        self.shown = Some(payload);
        if self.power == Some(false) {
            match self.link.state().await {
                Ok(state) => self.power = Some(state),
                Err(LinkError::Timeout(_)) => {}
                Err(error) => return Err(error),
            }
            if self.power == Some(false) {
                self.power = None;
            }
        }
        Ok(FrameOutcome::Sent { transfer })
    }
}

impl DeviceConnection for SurpLifeConnection {
    fn capabilities(&self) -> DeviceCapabilities {
        DeviceCapabilities {
            points: self.link.points(),
            power_control: true,
            max_rate: None,
            refresh_interval: None,
        }
    }

    fn power(&self) -> Option<bool> {
        self.power
    }

    fn health(&self) -> ConnectionHealth {
        self.link
            .connected()
            // Without channels there is no session: a health whose signal is gone reads as lost.
            .map_or_else(|| ConnectionHealth::channel().1, ConnectionHealth::from)
    }

    fn initialize(&mut self) -> BoxFuture<'_, Result<(), DeviceError>> {
        Box::pin(async {
            self.power = match self.link.state().await {
                Ok(state) => Some(state),
                Err(LinkError::Timeout(_)) => None,
                Err(error) => return Err(error.into()),
            };
            Ok(())
        })
    }

    fn send_frame<'a>(&'a mut self, colors: &'a [Rgb8]) -> BoxFuture<'a, Result<FrameOutcome, DeviceError>> {
        Box::pin(async move { self.send(colors).await.map_err(DeviceError::from) })
    }

    fn set_power(&mut self, on: bool) -> BoxFuture<'_, Result<Option<bool>, DeviceError>> {
        Box::pin(async move {
            self.power = self.link.power(on).await?;
            // The lamp may have forgotten its picture, so the next frame is always sent.
            self.shown = None;
            Ok(self.power)
        })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, Result<(), DeviceError>> {
        Box::pin(async move { self.link.close().await.map_err(DeviceError::from) })
    }
}
