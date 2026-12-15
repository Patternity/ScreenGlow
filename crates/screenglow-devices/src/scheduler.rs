//! Latest-state delivery: one replaceable frame per device and one task per link.
//!
//! The engine publishes the complete set of device frames. Each device keeps only its newest
//! frame (a replaced pending frame counts as coalesced), so a slow or reconnecting device
//! never accumulates a backlog and never blocks another one. Power requests travel in a
//! separate revisioned slot.
//!
//! Each driver has a thread with its own Tokio runtime ([`lane`]), and each of its devices is a
//! task there ([`device`]). The driver object lives on that thread and dies there. Everything
//! else (the interface, the engine, [`Scheduler::close`], the coordinator of searches in
//! [`discovery`]) only exchanges data with it through [`state`]. A driver that blocks therefore
//! stops its own devices and nothing else.
//!
//! Hardware in use is listed as a reservation in the shared state. Only the driver's
//! confirmation removes it, so it also outlives a task that panicked and a thread that hangs.
//!
//! The scheduler works only through the driver contract. Hardware protocols, transports and
//! their quirks belong to drivers; nothing here may depend on a particular one.

mod device;
mod discovery;
mod lane;
mod power;
mod state;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use screenglow_core::engine::backend::{DeviceOutput, LinkStatus, OutputFrame};
use screenglow_core::model::{DeviceId, DriverId};
use tokio::time::Instant;

use self::lane::{Lane, LaneEnd};
use self::power::Power;
pub use self::power::PowerProgress;
use self::state::{Shared, Target};
use crate::api::DeviceCandidate;
use crate::registry::DriverRegistry;

/// Time limits of a [`Scheduler`]. The defaults suit real hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerLimits {
    /// Waiting for one release step: closing a connection, or confirming that it is gone.
    pub release: Duration,
    /// Waiting for all devices together when the scheduler stops.
    pub shutdown: Duration,
    /// Waiting for blocking calls of drivers after that, and then for the threads themselves.
    pub blocking: Duration,
    /// How long a power request may wait for its device before it is dropped.
    pub power_request: Duration,
    /// How long one power command may take once the driver started it.
    pub power_command: Duration,
    /// Waiting for the search of one driver.
    pub discovery: Duration,
    /// How long an initialized session must last before retry pauses start over.
    pub stable_session: Duration,
}

impl Default for SchedulerLimits {
    fn default() -> Self {
        Self {
            release: Duration::from_secs(30),
            shutdown: Duration::from_secs(30),
            blocking: Duration::from_secs(5),
            power_request: Duration::from_secs(8),
            power_command: Duration::from_secs(10),
            discovery: Duration::from_secs(10),
            stable_session: Duration::from_secs(3),
        }
    }
}

/// What was still in use when the scheduler had to stop. The operating system reclaims threads
/// and handles when the process exits; a system service may keep a connection even then.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IncompleteShutdown {
    /// Devices whose release was not confirmed, and why. They may still be connected.
    pub devices: Vec<(DeviceId, String)>,
    /// Drivers that did not end, and what they are still doing.
    pub drivers: Vec<(DriverId, &'static str)>,
}

impl fmt::Display for IncompleteShutdown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let devices = self
            .devices
            .iter()
            .map(|(device, problem)| format!("{device} not released: {problem}"));
        let drivers = self
            .drivers
            .iter()
            .map(|(driver, problem)| format!("driver {driver}: {problem}"));
        formatter.write_str(&devices.chain(drivers).collect::<Vec<_>>().join("; "))
    }
}

impl std::error::Error for IncompleteShutdown {}

/// Discovery state shown by the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResults {
    /// Status text.
    pub message: String,
    /// Candidates in driver registration order, then in the order the driver reported.
    pub devices: Vec<DeviceCandidate>,
}

/// Cloneable access to a running scheduler; implements [`DeviceOutput`]. None of its methods
/// runs driver code or waits for a driver.
#[derive(Debug, Clone)]
pub struct SchedulerHandle {
    shared: Arc<Shared>,
}

impl SchedulerHandle {
    /// The progress of the latest request for this device and state made since `since`.
    pub fn power_progress(
        &self,
        device: &DeviceId,
        on: bool,
        since: std::time::Instant,
    ) -> Option<PowerProgress> {
        let state = self.shared.state();
        let request = state.power.get(device).filter(|request| {
            request.on == on && request.is_request() && request.requested.into_std() >= since
        })?;
        Some(request.progress(Instant::now()))
    }

    /// Asks every driver that can search for nearby devices to do so, one after another.
    /// `known` are the devices already in the room, for [`Self::same_hardware`].
    pub fn search(&self, known: Vec<DeviceId>) {
        self.shared.state().scan_request = Some(known);
        self.shared.coordinator.notify_one();
    }

    /// Whether two identities name the same hardware, whatever their spelling or driver.
    ///
    /// Drivers name the hardware of found and known devices during a search, and these names are
    /// kept. Before that, only equal identities are recognized; the scheduler still never connects
    /// one device twice.
    pub fn same_hardware(&self, a: &DeviceId, b: &DeviceId) -> bool {
        let state = self.shared.state();
        let endpoint = |device| state.endpoints.get(device);
        a == b || endpoint(a).is_some_and(|known| endpoint(b) == Some(known))
    }

    /// The latest discovery results.
    pub fn scan_results(&self) -> ScanResults {
        self.shared.state().scan.clone()
    }
}

impl DeviceOutput for SchedulerHandle {
    fn publish(&self, frames: HashMap<DeviceId, OutputFrame>) {
        let now = Instant::now();
        let mut state = self.shared.state();
        let before = state.targets.len();
        state.targets.retain(|device, _| frames.contains_key(device));
        let mut membership_changed = state.targets.len() != before;
        let mut wakers = Vec::with_capacity(frames.len());
        for (device, frame) in frames {
            wakers.push(Arc::clone(state.wakers.entry(device.clone()).or_default()));
            if let Some(target) = state.targets.get_mut(&device) {
                if target.frame.colors != frame.colors {
                    if target.pending_since.is_some() {
                        target.coalesced += 1;
                    }
                    target.pending_since = Some(now);
                }
                target.frame = frame;
            } else {
                membership_changed = true;
                let target = Target {
                    frame,
                    pending_since: Some(now),
                    coalesced: 0,
                };
                state.targets.insert(device, target);
            }
        }
        drop(state);
        // Wake tasks only after the lock is released so they can read their slot at once.
        for waker in wakers {
            waker.notify_one();
        }
        if membership_changed {
            self.shared.wake_all();
        }
    }

    fn set_power(&self, device: &DeviceId, on: bool) {
        let mut state = self.shared.state();
        let now = Instant::now();
        let revision = state.power.get(device).map_or(0, |power| power.revision) + 1;
        let power = Power::request(on, revision, now, self.shared.limits.power_request);
        state.power.insert(device.clone(), power);
        let waker = Arc::clone(state.wakers.entry(device.clone()).or_default());
        drop(state);
        waker.notify_one();
        self.shared.wake(&device.driver);
    }

    fn latch_power(&self, device: &DeviceId, on: bool) {
        let mut state = self.shared.state();
        // Without a command, only frames are held back.
        state
            .power
            .entry(device.clone())
            .or_insert_with(|| Power::remembered(on, 0, Instant::now()));
        let waker = Arc::clone(state.wakers.entry(device.clone()).or_default());
        drop(state);
        waker.notify_one();
    }

    fn statuses(&self) -> HashMap<DeviceId, LinkStatus> {
        self.shared.state().statuses.clone()
    }
}

/// The device scheduler: one thread per driver, one task per device, and a coordinator.
///
/// Prefer [`Scheduler::close`], which reports what could not be released. Dropping the
/// scheduler stops it in the same way.
#[derive(Debug)]
pub struct Scheduler {
    handle: SchedulerHandle,
    /// Taken when the scheduler stops.
    running: Option<Running>,
}

#[derive(Debug, Default)]
struct Running {
    lanes: Vec<Lane>,
    coordinator: Option<Receiver<()>>,
}

impl Scheduler {
    /// Moves every registered driver to a thread of its own and starts operating devices.
    pub fn start(registry: DriverRegistry) -> std::io::Result<Self> {
        Self::start_with(registry, SchedulerLimits::default())
    }

    /// [`Self::start`] with other time limits.
    pub fn start_with(registry: DriverRegistry, limits: SchedulerLimits) -> std::io::Result<Self> {
        let drivers = registry.into_drivers();
        let hints: Vec<&str> = drivers
            .iter()
            .filter_map(|(info, _)| info.discovery_hint.as_deref())
            .collect();
        let hint = if hints.is_empty() {
            "Search for nearby lights".to_owned()
        } else {
            hints.join(" · ")
        };
        let ids = drivers.iter().map(|(info, _)| info.id.clone());
        let shared = Arc::new(Shared::new(ids, hint, limits));
        // From here on an error drops the scheduler, which stops the threads already started.
        let mut scheduler = Self {
            handle: SchedulerHandle {
                shared: Arc::clone(&shared),
            },
            running: Some(Running::default()),
        };
        let mut links = Vec::new();
        for (info, driver) in drivers {
            let (lane, link) = lane::start(&shared, info, driver)?;
            links.push(link);
            if let Some(running) = &mut scheduler.running {
                running.lanes.push(lane);
            }
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        let (report, finished) = channel();
        std::thread::Builder::new()
            .name("lights".to_owned())
            .spawn(move || {
                runtime.block_on(discovery::coordinate(shared, links));
                let _ = report.send(());
            })?;
        if let Some(running) = &mut scheduler.running {
            running.coordinator = Some(finished);
        }
        Ok(scheduler)
    }

    /// A handle for publishing frames and reading statuses.
    pub fn handle(&self) -> SchedulerHandle {
        self.handle.clone()
    }

    /// Closes every connection and stops all threads.
    ///
    /// Returns within [`SchedulerLimits::shutdown`] plus twice [`SchedulerLimits::blocking`],
    /// whatever the drivers do: no driver code and no destructor of a driver runs on the calling
    /// thread. Every driver stops on its own, so one that hangs delays this call but not the
    /// release of other drivers' devices. An error names what had to be left behind.
    pub fn close(mut self) -> Result<(), IncompleteShutdown> {
        self.stop()
    }

    fn stop(&mut self) -> Result<(), IncompleteShutdown> {
        let Some(Running { lanes, coordinator }) = self.running.take() else {
            return Ok(());
        };
        let shared = &self.handle.shared;
        let limits = shared.limits;
        let deadline = std::time::Instant::now() + limits.shutdown + limits.blocking * 2;
        let remaining = || deadline.saturating_duration_since(std::time::Instant::now());
        shared.close();
        // The threads are never joined: thread-local destructors of a library could block even
        // then. Their last message is as good, and an unfinished thread ends with the process.
        let drivers: Vec<_> = lanes
            .into_iter()
            .filter_map(|lane| {
                let problem = match lane.finished.recv_timeout(remaining()) {
                    Ok(LaneEnd { blocking_call: false }) => return None,
                    Ok(LaneEnd { blocking_call: true }) => "a blocking call is still running",
                    Err(RecvTimeoutError::Timeout) => "its thread is still busy",
                    Err(RecvTimeoutError::Disconnected) => "its thread broke down",
                };
                Some((lane.driver, problem))
            })
            .collect();
        if let Some(coordinator) = coordinator {
            let _ended = coordinator.recv_timeout(remaining());
        }
        // Taken from the reservations, not from what the threads reported: a thread that never
        // answered may still have released its devices, or not.
        let devices = shared.unreleased();
        if devices.is_empty() && drivers.is_empty() {
            Ok(())
        } else {
            Err(IncompleteShutdown { devices, drivers })
        }
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            tracing::error!(%error, "stopping the device scheduler");
        }
    }
}
