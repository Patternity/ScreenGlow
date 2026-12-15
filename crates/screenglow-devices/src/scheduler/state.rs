//! State shared by the engine, the interface and the driver threads.
//!
//! Driver code never runs while this state is locked and is never reachable from it, so no
//! driver can block or poison it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use screenglow_core::engine::backend::{LinkState, LinkStatus, OutputFrame};
use screenglow_core::model::{DeviceId, DriverId};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::power::{Power, PowerProgress};
use super::{ScanResults, SchedulerLimits};
use crate::api::Endpoint;

#[derive(Debug)]
pub(super) struct Target {
    pub(super) frame: OutputFrame,
    pub(super) pending_since: Option<Instant>,
    pub(super) coalesced: u64,
}

/// One piece of hardware in use. It stays listed until its driver confirmed the release, however
/// the task that used it ended, so nothing else can connect to it.
#[derive(Debug)]
pub(super) struct Reservation {
    owner: DeviceId,
    /// Whether the owner no longer wants the hardware.
    releasing: bool,
    /// Why the last release failed.
    problem: Option<String>,
}

#[derive(Debug)]
pub(super) struct State {
    pub(super) targets: HashMap<DeviceId, Target>,
    pub(super) power: HashMap<DeviceId, Power>,
    pub(super) wakers: HashMap<DeviceId, Arc<Notify>>,
    pub(super) statuses: HashMap<DeviceId, LinkStatus>,
    pub(super) reservations: HashMap<Endpoint, Reservation>,
    /// Endpoints the drivers named during searches. Never outdated, because an endpoint depends on
    /// the identity alone, and never removed, because any of these devices may be in the room or
    /// selectable.
    pub(super) endpoints: HashMap<DeviceId, Endpoint>,
    pub(super) scan: ScanResults,
    /// A requested search, with the devices that are already in the room.
    pub(super) scan_request: Option<Vec<DeviceId>>,
    closed: bool,
}

/// Why an endpoint could not be reserved.
pub(super) struct InUse {
    pub(super) owner: DeviceId,
    pub(super) releasing: bool,
}

#[derive(Debug)]
pub(super) struct Shared {
    state: Mutex<State>,
    /// Wakes the thread of each registered driver.
    drivers: HashMap<DriverId, Notify>,
    /// Wakes the coordinator.
    pub(super) coordinator: Notify,
    /// Wakes tasks waiting for an endpoint.
    pub(super) freed: Notify,
    pub(super) limits: SchedulerLimits,
}

impl Shared {
    pub(super) fn new(
        drivers: impl IntoIterator<Item = DriverId>,
        scan: String,
        limits: SchedulerLimits,
    ) -> Self {
        Self {
            state: Mutex::new(State {
                targets: HashMap::new(),
                power: HashMap::new(),
                wakers: HashMap::new(),
                statuses: HashMap::new(),
                reservations: HashMap::new(),
                endpoints: HashMap::new(),
                scan: ScanResults {
                    message: scan,
                    devices: Vec::new(),
                },
                scan_request: None,
                closed: false,
            }),
            drivers: drivers.into_iter().map(|id| (id, Notify::new())).collect(),
            coordinator: Notify::new(),
            freed: Notify::new(),
            limits,
        }
    }

    pub(super) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("scheduler state lock poisoned")
    }

    // ----- wake-ups --------------------------------------------------------------------

    /// Wakes whoever manages the devices of a driver.
    pub(super) fn wake(&self, driver: &DriverId) {
        self.drivers.get(driver).unwrap_or(&self.coordinator).notify_one();
    }

    pub(super) fn wake_all(&self) {
        for driver in self.drivers.values() {
            driver.notify_one();
        }
        self.coordinator.notify_one();
    }

    /// Resolves when the devices of `driver` may have changed.
    pub(super) async fn changed(&self, driver: &DriverId) {
        if let Some(driver) = self.drivers.get(driver) {
            driver.notified().await;
        }
    }

    pub(super) fn waker(&self, device: &DeviceId) -> Arc<Notify> {
        Arc::clone(self.state().wakers.entry(device.clone()).or_default())
    }

    // ----- devices ---------------------------------------------------------------------

    pub(super) fn close(&self) {
        self.state().closed = true;
        self.wake_all();
    }

    /// The devices that need a connection and belong to `driver`, or to no registered driver.
    /// `None` once the scheduler is stopping.
    pub(super) fn active_devices(&self, driver: Option<&DriverId>) -> Option<HashSet<DeviceId>> {
        let now = Instant::now();
        let state = self.state();
        if state.closed {
            return None;
        }
        let wanted = |device: &&DeviceId| match driver {
            Some(driver) => device.driver == *driver,
            None => !self.drivers.contains_key(&device.driver),
        };
        let powering = state
            .power
            .iter()
            .filter(|(_, power)| power.needs_connection(now));
        let devices = state.targets.keys().chain(powering.map(|(device, _)| device));
        Some(devices.filter(wanted).cloned().collect())
    }

    pub(super) fn report(&self, device: &DeviceId, status: LinkStatus) {
        self.state().statuses.insert(device.clone(), status);
    }

    pub(super) fn report_state(&self, device: &DeviceId, state: LinkState) {
        self.report(device, LinkStatus::new(state));
    }

    // ----- power -----------------------------------------------------------------------

    fn with_power(&self, device: &DeviceId, revision: Option<u64>, change: impl FnOnce(&mut Power)) {
        if let Some(power) = self.state().power.get_mut(device)
            && revision.is_none_or(|revision| power.revision == revision)
        {
            change(power);
        }
    }

    pub(super) fn start_power(&self, device: &DeviceId, revision: u64) {
        let limit = self.limits.power_command;
        self.with_power(device, Some(revision), |power| power.start(Instant::now(), limit));
    }

    /// Whatever ended the driver's work on a command, it is no longer running.
    pub(super) fn stop_power(&self, device: &DeviceId) {
        self.with_power(device, None, Power::stop);
    }

    /// Records the outcome of one command; a newer request is not affected. The manager may
    /// then release a connection opened only for it.
    pub(super) fn finish_power(&self, device: &DeviceId, revision: u64, progress: PowerProgress) {
        self.with_power(device, Some(revision), |power| power.finish(progress));
        self.wake(&device.driver);
    }

    /// The device cannot be used, so a waiting command will not be sent.
    pub(super) fn abandon_power(&self, device: &DeviceId) {
        self.with_power(device, None, |power| {
            if power.is_request() {
                power.abandon();
            }
        });
    }

    // ----- exclusive use of the hardware -----------------------------------------------

    pub(super) fn reserve(&self, endpoint: &Endpoint, device: &DeviceId) -> Result<(), InUse> {
        let mut state = self.state();
        if let Some(reservation) = state.reservations.get(endpoint) {
            return Err(InUse {
                owner: reservation.owner.clone(),
                releasing: reservation.releasing,
            });
        }
        let reservation = Reservation {
            owner: device.clone(),
            releasing: false,
            problem: None,
        };
        state.reservations.insert(endpoint.clone(), reservation);
        Ok(())
    }

    pub(super) fn is_reserved_by(&self, device: &DeviceId) -> bool {
        self.state()
            .reservations
            .values()
            .any(|reservation| reservation.owner == *device)
    }

    fn with_reservation(&self, device: &DeviceId, change: impl FnOnce(&mut Reservation)) {
        let mut state = self.state();
        let mut reservations = state.reservations.values_mut();
        if let Some(reservation) = reservations.find(|reservation| reservation.owner == *device) {
            change(reservation);
        }
    }

    pub(super) fn set_releasing(&self, device: &DeviceId, releasing: bool) {
        self.with_reservation(device, |reservation| reservation.releasing = releasing);
    }

    /// Records why the hardware of `device` could not be released.
    pub(super) fn set_problem(&self, device: &DeviceId, problem: &str) {
        self.with_reservation(device, |reservation| {
            reservation.problem = Some(problem.to_owned());
        });
        self.report_state(device, LinkState::DisconnectError(problem.to_owned()));
    }

    /// The driver confirmed that nothing uses the hardware of `device` any more.
    pub(super) fn free(&self, device: &DeviceId) {
        self.state()
            .reservations
            .retain(|_, reservation| reservation.owner != *device);
        self.freed.notify_waiters();
    }

    /// The hardware whose release is not confirmed, and why.
    pub(super) fn unreleased(&self) -> Vec<(DeviceId, String)> {
        let state = self.state();
        let mut unreleased: Vec<_> = state
            .reservations
            .values()
            .map(|reservation| {
                let problem = reservation.problem.clone();
                let unknown = || "its driver did not finish in time".to_owned();
                (reservation.owner.clone(), problem.unwrap_or_else(unknown))
            })
            .collect();
        unreleased.sort();
        unreleased
    }
}
