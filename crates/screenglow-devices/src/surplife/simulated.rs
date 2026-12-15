//! Emulated SurpLife devices: the full protocol path without a radio.
//!
//! An emulated device answers state queries with a capability notification, follows power
//! commands and records every wire frame. It powers the editor's simulation mode, the
//! scheduler tests and the 50-device benchmarks. No Bluetooth traffic is produced.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use screenglow_core::protocol::{HEADER_LEN, KIND_COMMAND, KIND_QUERY, POWER_OFF, POWER_ON, STATE_QUERY};
use tokio::sync::{mpsc, watch};
use tokio::time::sleep;

use super::link::{GattChannels, LinkError};

/// Frames kept per emulated device for inspection.
const LOG_CAPACITY: usize = 1024;
/// Notifications buffered per link.
const NOTIFICATION_CAPACITY: usize = 32;

/// Behavior of one emulated device.
#[derive(Debug, Clone, PartialEq)]
pub struct SimulatedDevice {
    /// Native point count reported in state notifications.
    pub points: u16,
    /// Write-without-response capacity after MTU negotiation (MTU minus 3).
    pub capacity: usize,
    /// Initial power state.
    pub powered: bool,
    /// Host-side duration of every write.
    pub write_delay: Duration,
    /// Time to open a connection.
    pub connect_delay: Duration,
    /// Time to close a connection.
    pub close_delay: Duration,
    /// Whether the device is reachable.
    pub available: bool,
}

impl Default for SimulatedDevice {
    fn default() -> Self {
        Self {
            points: 18,
            capacity: 183,
            powered: true,
            write_delay: Duration::ZERO,
            connect_delay: Duration::ZERO,
            close_delay: Duration::ZERO,
            available: true,
        }
    }
}

#[derive(Debug, Default)]
struct Registry {
    devices: HashMap<String, SimulatedDevice>,
    power: HashMap<String, bool>,
    writes: HashMap<String, VecDeque<Vec<u8>>>,
    connections: HashMap<String, u32>,
    links: HashMap<String, Vec<watch::Sender<bool>>>,
}

/// The set of emulated devices, keyed by their address value.
///
/// Unknown addresses behave like a default 18-point device. Clones share state.
#[derive(Debug, Clone, Default)]
pub struct SimulatedNetwork {
    registry: Arc<Mutex<Registry>>,
}

impl SimulatedNetwork {
    /// An empty network.
    pub fn new() -> Self {
        Self::default()
    }

    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().expect("simulated network lock poisoned")
    }

    /// Configures the device at `address`.
    pub fn configure(&self, address: &str, device: SimulatedDevice) {
        self.registry().devices.insert(address.to_owned(), device);
    }

    /// The wire frames written to `address`, oldest first (bounded).
    pub fn writes(&self, address: &str) -> Vec<Vec<u8>> {
        self.registry()
            .writes
            .get(address)
            .map(|frames| frames.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The emulated power state of `address`.
    pub fn powered(&self, address: &str) -> Option<bool> {
        self.registry().power.get(address).copied()
    }

    /// Drops every open connection to `address`, as if the device went out of range.
    pub fn drop_connections(&self, address: &str) {
        let links = self.registry().links.remove(address).unwrap_or_default();
        for link in links {
            let _changed = link.send(false);
        }
    }

    /// Number of currently open connections to `address`.
    pub fn connections(&self, address: &str) -> u32 {
        self.registry().connections.get(address).copied().unwrap_or(0)
    }

    pub(crate) async fn open(&self, address: &str) -> Result<SimulatedGatt, LinkError> {
        let device = self.registry().devices.get(address).cloned().unwrap_or_default();
        if !device.available {
            return Err(LinkError::NotAdvertising);
        }
        pause(device.connect_delay).await;
        let mut registry = self.registry();
        registry.power.entry(address.to_owned()).or_insert(device.powered);
        *registry.connections.entry(address.to_owned()).or_insert(0) += 1;
        let (connected_tx, connected_rx) = watch::channel(true);
        registry
            .links
            .entry(address.to_owned())
            .or_default()
            .push(connected_tx.clone());
        drop(registry);
        Ok(SimulatedGatt {
            address: address.to_owned(),
            device,
            network: self.clone(),
            notifications: None,
            connected_tx,
            connected_rx,
            mtu_acquired: false,
        })
    }
}

/// A connection to an emulated device.
#[derive(Debug)]
pub(crate) struct SimulatedGatt {
    address: String,
    device: SimulatedDevice,
    network: SimulatedNetwork,
    notifications: Option<mpsc::Sender<Vec<u8>>>,
    connected_tx: watch::Sender<bool>,
    connected_rx: watch::Receiver<bool>,
    mtu_acquired: bool,
}

impl SimulatedGatt {
    pub(crate) fn max_write(&self) -> usize {
        if self.mtu_acquired {
            self.device.capacity
        } else {
            20
        }
    }

    pub(crate) fn acquire_mtu(&mut self) -> usize {
        self.mtu_acquired = true;
        self.device.capacity + 3
    }

    pub(crate) fn start_notifications(&mut self) -> GattChannels {
        let (sender, receiver) = mpsc::channel(NOTIFICATION_CAPACITY);
        self.notifications = Some(sender);
        GattChannels {
            notifications: receiver,
            connected: self.connected_rx.clone(),
        }
    }

    pub(crate) async fn write(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        if !*self.connected_rx.borrow() {
            return Err(LinkError::Lost);
        }
        pause(self.device.write_delay).await;
        let (kind, payload) = match frame.get(..HEADER_LEN) {
            Some(header) => (header[7], &frame[HEADER_LEN..]),
            None => return Err(LinkError::Transport("short frame".to_owned())),
        };
        let reply = {
            let mut registry = self.network.registry();
            let log = registry.writes.entry(self.address.clone()).or_default();
            if log.len() == LOG_CAPACITY {
                log.pop_front();
            }
            log.push_back(frame.to_vec());
            if kind == KIND_COMMAND && payload == POWER_ON {
                registry.power.insert(self.address.clone(), true);
            } else if kind == KIND_COMMAND && payload == POWER_OFF {
                registry.power.insert(self.address.clone(), false);
            }
            (kind == KIND_QUERY && payload == STATE_QUERY).then(|| {
                state_notification(
                    registry.power.get(&self.address).copied().unwrap_or(true),
                    self.device.points,
                )
            })
        };
        if let (Some(reply), Some(sender)) = (reply, &self.notifications) {
            // A full buffer means nobody is reading; dropping a state reply is harmless.
            let _sent = sender.try_send(reply);
        }
        Ok(())
    }

    pub(crate) async fn close(self) {
        pause(self.device.close_delay).await;
        drop(self);
    }
}

impl Drop for SimulatedGatt {
    fn drop(&mut self) {
        let _changed = self.connected_tx.send(false);
        let mut registry = self.network.registry();
        if let Some(count) = registry.connections.get_mut(&self.address) {
            *count = count.saturating_sub(1);
        }
        if let Some(links) = registry.links.get_mut(&self.address) {
            links.retain(|link| !link.same_channel(&self.connected_tx));
            if links.is_empty() {
                registry.links.remove(&self.address);
            }
        }
    }
}

/// Sleeps for a configured delay; zero means no timer at all.
async fn pause(delay: Duration) {
    if !delay.is_zero() {
        sleep(delay).await;
    }
}

/// Encodes a state notification exactly as the lamp reports it.
pub fn state_notification(powered: bool, points: u16) -> Vec<u8> {
    let mut reply = [0_u8; 24];
    reply[0] = 0xEA;
    reply[1] = 0x81;
    reply[3] = 0x00;
    reply[4] = 0xAA;
    reply[6] = if powered { 0x23 } else { 0x24 };
    reply[17..19].copy_from_slice(&points.to_be_bytes());
    reply[23] = 1;
    let hex = screenglow_core::protocol::to_hex(&reply);
    let mut data = vec![0_u8; HEADER_LEN];
    data.extend_from_slice(serde_json::json!({ "payload": hex }).to_string().as_bytes());
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_simulated_sessions_releases_only_their_own_watch_channels() {
        let network = SimulatedNetwork::new();
        let other_link = network.open("lamp").await.expect("persistent link");
        for _ in 0..4 {
            network.open("lamp").await.expect("transient link").close().await;
            assert_eq!(network.registry().links["lamp"].len(), 1);
            assert_eq!(network.connections("lamp"), 1);
        }
        other_link.close().await;
        assert!(!network.registry().links.contains_key("lamp"));
    }
}
