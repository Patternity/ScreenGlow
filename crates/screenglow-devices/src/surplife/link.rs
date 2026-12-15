//! A SurpLife protocol session over a GATT transport.
//!
//! The session owns the sequence counter, the negotiated write capacity and the native point
//! count read from state notifications. Transports only move bytes: [`Gatt`] dispatches to
//! the emulated transport or to the Bluetooth stack of the platform.

use std::time::Duration;

use screenglow_core::color::Rgb8;
use screenglow_core::protocol::{
    self, EncodeError, INITIAL_CAPACITY, KIND_COMMAND, KIND_QUERY, POWER_OFF, POWER_ON, STATE_QUERY,
};
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, timeout, timeout_at};

#[cfg(target_os = "linux")]
use super::bluez::BluezGatt;
#[cfg(target_os = "macos")]
use super::corebluetooth::AppleGatt;
use super::simulated::SimulatedGatt;

/// Time allowed for one write to complete on the host.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Time allowed for a state notification after a query.
const STATE_TIMEOUT: Duration = Duration::from_millis(1200);
/// Time allowed to negotiate a larger ATT MTU.
const MTU_TIMEOUT: Duration = Duration::from_secs(4);
/// Time allowed to subscribe to notifications.
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(4);
/// Pauses before the two confirmation queries after a power command.
const POWER_CONFIRMATION_DELAYS: [Duration; 2] = [Duration::from_millis(120), Duration::from_millis(180)];

/// Why a link could not be opened or used.
#[derive(Debug, Error)]
pub enum LinkError {
    /// The device is not known and did not advertise during the scan.
    #[error("Waiting for Bluetooth advertisement")]
    NotAdvertising,
    /// An operation did not finish in time.
    #[error("timed out during {0}")]
    Timeout(&'static str),
    /// The connection dropped.
    #[error("Link lost")]
    Lost,
    /// The device cannot accept a write of this size.
    #[error("ATT payload capacity {capacity} < {required} bytes")]
    Capacity {
        /// Usable write capacity.
        capacity: usize,
        /// Required write size.
        required: usize,
    },
    /// The frame cannot be encoded for this device.
    #[error("{0}")]
    Encode(#[from] EncodeError),
    /// The transport reported an error.
    #[error("{0}")]
    Transport(String),
}

/// The notification and connection channels every transport provides.
#[derive(Debug)]
pub(crate) struct GattChannels {
    /// Raw notification values in arrival order.
    pub(crate) notifications: mpsc::Receiver<Vec<u8>>,
    /// Becomes `false` when the connection drops.
    pub(crate) connected: watch::Receiver<bool>,
}

/// A connected GATT transport.
#[derive(Debug)]
pub(crate) enum Gatt {
    /// An emulated device.
    Simulated(SimulatedGatt),
    /// A BlueZ device.
    #[cfg(target_os = "linux")]
    Bluez(BluezGatt),
    #[cfg(windows)]
    WinRt(super::winrt::WinGatt),
    /// A CoreBluetooth peripheral.
    #[cfg(target_os = "macos")]
    Apple(AppleGatt),
}

impl Gatt {
    async fn write(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        match self {
            Gatt::Simulated(gatt) => gatt.write(frame).await,
            #[cfg(target_os = "linux")]
            Gatt::Bluez(gatt) => gatt.write(frame).await,
            #[cfg(windows)]
            Gatt::WinRt(gatt) => gatt.write(frame).await,
            #[cfg(target_os = "macos")]
            Gatt::Apple(gatt) => gatt.write(frame).await,
        }
    }

    /// Write-without-response capacity reported before any negotiation.
    fn max_write(&self) -> usize {
        match self {
            Gatt::Simulated(gatt) => gatt.max_write(),
            #[cfg(target_os = "linux")]
            Gatt::Bluez(gatt) => gatt.max_write(),
            #[cfg(windows)]
            Gatt::WinRt(gatt) => gatt.max_write(),
            #[cfg(target_os = "macos")]
            Gatt::Apple(gatt) => gatt.max_write(),
        }
    }

    /// Triggers ATT MTU negotiation and returns the MTU.
    async fn acquire_mtu(&mut self) -> Result<usize, LinkError> {
        match self {
            Gatt::Simulated(gatt) => Ok(gatt.acquire_mtu()),
            #[cfg(target_os = "linux")]
            Gatt::Bluez(gatt) => gatt.acquire_mtu().await,
            #[cfg(windows)]
            Gatt::WinRt(gatt) => gatt.acquire_mtu().await,
            #[cfg(target_os = "macos")]
            Gatt::Apple(gatt) => gatt.acquire_mtu().await,
        }
    }

    /// Subscribes to notifications and returns the channels.
    async fn start_notifications(&mut self) -> Result<GattChannels, LinkError> {
        match self {
            Gatt::Simulated(gatt) => Ok(gatt.start_notifications()),
            #[cfg(target_os = "linux")]
            Gatt::Bluez(gatt) => gatt.start_notifications().await,
            #[cfg(windows)]
            Gatt::WinRt(gatt) => gatt.start_notifications().await,
            #[cfg(target_os = "macos")]
            Gatt::Apple(gatt) => gatt.start_notifications().await,
        }
    }

    async fn close(self) -> Result<(), LinkError> {
        match self {
            Gatt::Simulated(gatt) => {
                gatt.close().await;
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Gatt::Bluez(gatt) => gatt.close().await,
            #[cfg(windows)]
            Gatt::WinRt(gatt) => gatt.close().await,
            #[cfg(target_os = "macos")]
            Gatt::Apple(gatt) => gatt.close().await,
        }
    }
}

/// An open SurpLife session.
#[derive(Debug)]
pub(crate) struct SurpLifeLink {
    gatt: Gatt,
    channels: Option<GattChannels>,
    sequence: u8,
    points: Option<u16>,
    capacity: usize,
}

impl SurpLifeLink {
    /// Wraps a connected transport; [`Self::establish`] must succeed before use.
    pub(crate) fn new(gatt: Gatt) -> Self {
        Self {
            gatt,
            channels: None,
            sequence: 0,
            points: None,
            capacity: 20,
        }
    }

    /// Ensures the single-color write fits, then subscribes to state notifications.
    pub(crate) async fn establish(&mut self) -> Result<(), LinkError> {
        self.ensure_capacity(INITIAL_CAPACITY).await?;
        let channels = timeout(NOTIFY_TIMEOUT, self.gatt.start_notifications())
            .await
            .map_err(|_| LinkError::Timeout("notification subscription"))??;
        self.channels = Some(channels);
        Ok(())
    }

    /// Native point count, once the device reported it.
    pub(crate) fn points(&self) -> Option<u16> {
        self.points
    }

    /// The transport's connection state, which becomes `false` when the connection drops.
    pub(crate) fn connected(&self) -> Option<watch::Receiver<bool>> {
        self.channels.as_ref().map(|channels| channels.connected.clone())
    }

    /// Ensures the write capacity, negotiating the ATT MTU if needed.
    async fn ensure_capacity(&mut self, required: usize) -> Result<(), LinkError> {
        self.capacity = self.capacity.max(self.gatt.max_write());
        if self.capacity < required {
            let mtu = timeout(MTU_TIMEOUT, self.gatt.acquire_mtu())
                .await
                .map_err(|_| LinkError::Timeout("MTU negotiation"))??;
            self.capacity = mtu.saturating_sub(3);
        }
        if self.capacity < required {
            return Err(LinkError::Capacity {
                capacity: self.capacity,
                required,
            });
        }
        Ok(())
    }

    /// Sends one wrapped command; the sequence advances before the write.
    pub(crate) async fn send(&mut self, kind: u8, payload: &[u8]) -> Result<(), LinkError> {
        self.sequence = self.sequence.wrapping_add(1);
        let frame = protocol::wrap(self.sequence, kind, payload)?;
        if frame.len() > self.capacity {
            self.ensure_capacity(frame.len()).await?;
        }
        timeout(WRITE_TIMEOUT, self.gatt.write(&frame))
            .await
            .map_err(|_| LinkError::Timeout("write"))?
    }

    /// Applies notifications that arrived while no query was pending.
    pub(crate) fn drain_notifications(&mut self) {
        let Some(channels) = self.channels.as_mut() else {
            return;
        };
        while let Ok(data) = channels.notifications.try_recv() {
            if let Some(points) = protocol::parse_notification(&data).and_then(|state| state.points) {
                self.points = Some(points);
            }
        }
    }

    /// Queries the power state; also refreshes the native point count.
    pub(crate) async fn state(&mut self) -> Result<bool, LinkError> {
        self.drain_notifications();
        self.send(KIND_QUERY, &STATE_QUERY).await?;
        let deadline = Instant::now() + STATE_TIMEOUT;
        loop {
            let channels = self.channels.as_mut().ok_or(LinkError::Lost)?;
            let data = timeout_at(deadline, channels.notifications.recv())
                .await
                .map_err(|_| LinkError::Timeout("state query"))?
                .ok_or(LinkError::Lost)?;
            if let Some(state) = protocol::parse_notification(&data) {
                if state.points.is_some() {
                    self.points = state.points;
                }
                return Ok(state.power);
            }
        }
    }

    /// Sends a power command and confirms it with up to two state queries.
    ///
    /// Returns the confirmed state, or `None` when it could not be confirmed.
    pub(crate) async fn power(&mut self, on: bool) -> Result<Option<bool>, LinkError> {
        self.send(KIND_COMMAND, if on { &POWER_ON } else { &POWER_OFF })
            .await?;
        for delay in POWER_CONFIRMATION_DELAYS {
            sleep(delay).await;
            match self.state().await {
                Ok(state) if state == on => return Ok(Some(on)),
                Ok(_) | Err(LinkError::Timeout(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    /// Encodes a device frame for this link's native point count (one until reported).
    pub(crate) fn picture_payload(&self, colors: &[Rgb8]) -> Result<Vec<u8>, EncodeError> {
        protocol::picture_payload(colors, self.points.unwrap_or(1))
    }

    /// Disconnects; completes even if the session is being cancelled by its owner.
    pub(crate) async fn close(self) -> Result<(), LinkError> {
        self.gatt.close().await
    }
}
