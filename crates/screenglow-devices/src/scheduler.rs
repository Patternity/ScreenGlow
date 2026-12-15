//! Latest-state delivery: one replaceable frame per device and one task per link.
//!
//! The engine publishes the complete set of device frames. Each device keeps only its newest
//! frame (a replaced pending frame counts as coalesced), so a slow or reconnecting device
//! never accumulates a backlog and never blocks another one. Power requests travel in a
//! separate revisioned slot. All device tasks share one Tokio runtime on one worker thread.
//!
//! The scheduler works only through the driver contract. Hardware protocols, transports and
//! their quirks belong to drivers; nothing here may depend on a particular one.

use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use screenglow_core::color::Rgb8;
use screenglow_core::engine::backend::{DeviceOutput, LinkState, LinkStatus, OutputFrame};
use screenglow_core::model::DeviceId;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle as TaskHandle;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::api::{DeviceCandidate, DeviceConnection, DeviceDriver, DeviceError, FrameOutcome};
use crate::registry::DriverRegistry;

/// First retry delay after a failed connection.
const RETRY_INITIAL: Duration = Duration::from_millis(600);
/// Longest retry delay.
const RETRY_MAX: Duration = Duration::from_secs(5);
/// Maximum time a power request may hold a connection without any lighting frames.
const POWER_REQUEST_WINDOW: Duration = Duration::from_secs(8);
/// Default update rate when a frame carries none.
const DEFAULT_RATE: u32 = 20;
/// How often an idle link refreshes its status (the writes-per-second counter decays).
const IDLE_REFRESH: Duration = Duration::from_millis(250);
/// Shortest pause between scheduler passes while work is pending.
const MIN_PAUSE: Duration = Duration::from_millis(2);
/// Pause after a frame the device cannot show.
const REJECT_PAUSE: Duration = Duration::from_millis(200);
/// Length of an explicit discovery scan.
const SCAN_DURATION: Duration = Duration::from_secs(6);
/// Longest wait for a driver to release a connection. Drivers bound their own I/O; this only
/// keeps a faulty one from blocking shutdown.
const RELEASE_LIMIT: Duration = Duration::from_secs(30);

/// Discovery state shown by the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResults {
    /// Status text.
    pub message: String,
    /// Candidates in driver registration order, then in the order the driver reported.
    pub devices: Vec<DeviceCandidate>,
}

#[derive(Debug)]
struct Target {
    frame: OutputFrame,
    pending_since: Option<Instant>,
    coalesced: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct PowerRequest {
    revision: u64,
    on: bool,
    deadline: Option<Instant>,
    progress: PowerProgress,
}

/// Outcome of an explicit power request, independent of the current link state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PowerProgress {
    /// Waiting for the device.
    #[default]
    Pending,
    /// The device reported the requested state.
    Confirmed,
    /// The request expired or the device did not confirm.
    Unconfirmed,
    /// The device has no power control. Frames still follow the request: a light switched
    /// "off" keeps its last color until it is switched on again.
    Unsupported,
}

#[derive(Debug)]
struct State {
    targets: HashMap<DeviceId, Target>,
    power: HashMap<DeviceId, PowerRequest>,
    wakers: HashMap<DeviceId, Arc<Notify>>,
    statuses: HashMap<DeviceId, LinkStatus>,
    scan: ScanResults,
    scan_requested: bool,
    closed: bool,
}

impl State {
    fn active_devices(&self) -> HashSet<DeviceId> {
        let now = Instant::now();
        self.targets
            .keys()
            .chain(
                self.power
                    .iter()
                    .filter(|(_, request)| {
                        request.progress == PowerProgress::Pending
                            && request.deadline.is_some_and(|deadline| now < deadline)
                    })
                    .map(|(device, _)| device),
            )
            .cloned()
            .collect()
    }
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    manager: Notify,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("scheduler state lock poisoned")
    }

    fn waker(&self, device: &DeviceId) -> Arc<Notify> {
        Arc::clone(self.state().wakers.entry(device.clone()).or_default())
    }

    fn report(&self, device: &DeviceId, status: LinkStatus) {
        self.state().statuses.insert(device.clone(), status);
    }

    fn report_state(&self, device: &DeviceId, state: LinkState) {
        self.report(device, LinkStatus::new(state));
    }

    /// Whether the device was given up, so its task no longer touches any hardware.
    fn has_failed(&self, device: &DeviceId) -> bool {
        self.state()
            .statuses
            .get(device)
            .is_some_and(|status| matches!(status.state, LinkState::Failed(_)))
    }

    /// Records the outcome of the power request with this revision (of any pending request
    /// without one) and lets the manager release a connection opened only for it.
    fn finish_power(&self, device: &DeviceId, revision: Option<u64>, progress: PowerProgress) {
        if let Some(request) = self.state().power.get_mut(device)
            && revision.map_or(request.progress == PowerProgress::Pending, |revision| {
                request.revision == revision
            })
        {
            request.progress = progress;
            self.manager.notify_one();
        }
    }
}

/// Cloneable access to a running scheduler; implements [`DeviceOutput`].
#[derive(Debug, Clone)]
pub struct SchedulerHandle {
    shared: Arc<Shared>,
}

impl SchedulerHandle {
    /// Reads the latest explicit request for this device and desired state.
    pub fn power_progress(
        &self,
        device: &DeviceId,
        on: bool,
        since: std::time::Instant,
    ) -> Option<PowerProgress> {
        let state = self.shared.state();
        let request = state.power.get(device).filter(|request| {
            request.on == on
                && request
                    .deadline
                    .is_some_and(|deadline| (deadline - POWER_REQUEST_WINDOW).into_std() >= since)
        })?;
        let expired = request.deadline.is_none_or(|deadline| Instant::now() >= deadline);
        Some(if expired && request.progress == PowerProgress::Pending {
            PowerProgress::Unconfirmed
        } else {
            request.progress
        })
    }

    /// Asks every driver that can search for nearby devices to do so, one after another.
    pub fn search(&self) {
        self.shared.state().scan_requested = true;
        self.shared.manager.notify_one();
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
            self.shared.manager.notify_one();
        }
    }

    fn set_power(&self, device: &DeviceId, on: bool) {
        let mut state = self.shared.state();
        let request = state.power.entry(device.clone()).or_default();
        request.revision += 1;
        request.on = on;
        request.deadline = Some(Instant::now() + POWER_REQUEST_WINDOW);
        request.progress = PowerProgress::Pending;
        let waker = Arc::clone(state.wakers.entry(device.clone()).or_default());
        drop(state);
        waker.notify_one();
        self.shared.manager.notify_one();
    }

    fn latch_power(&self, device: &DeviceId, on: bool) {
        let mut state = self.shared.state();
        // Revision 0 is what every link starts from, so the latch never sends a command; it
        // only decides whether frames may be delivered.
        state.power.entry(device.clone()).or_insert(PowerRequest {
            revision: 0,
            on,
            deadline: None,
            progress: PowerProgress::default(),
        });
        let waker = Arc::clone(state.wakers.entry(device.clone()).or_default());
        drop(state);
        waker.notify_one();
    }

    fn statuses(&self) -> HashMap<DeviceId, LinkStatus> {
        self.shared.state().statuses.clone()
    }
}

/// The device scheduler: a worker thread hosting one task per device.
///
/// Prefer [`Scheduler::close`]. Dropping the scheduler also cancels every link and waits for
/// the disconnects to finish (bounded by the drivers' timeouts), so links are never leaked.
#[derive(Debug)]
pub struct Scheduler {
    handle: SchedulerHandle,
    worker: Option<JoinHandle<()>>,
}

impl Scheduler {
    /// Starts the worker thread, which operates devices through the registered drivers.
    pub fn start(registry: DriverRegistry) -> std::io::Result<Self> {
        let hints: Vec<String> = registry
            .drivers()
            .filter_map(|driver| driver.discovery_hint())
            .collect();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                targets: HashMap::new(),
                power: HashMap::new(),
                wakers: HashMap::new(),
                statuses: HashMap::new(),
                scan: ScanResults {
                    message: if hints.is_empty() {
                        "Search for nearby lights".to_owned()
                    } else {
                        hints.join(" · ")
                    },
                    devices: Vec::new(),
                },
                scan_requested: false,
                closed: false,
            }),
            manager: Notify::new(),
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let worker_shared = Arc::clone(&shared);
        let registry = Arc::new(registry);
        let worker = std::thread::Builder::new()
            .name("screenglow-devices".to_owned())
            .spawn(move || {
                let guards: Vec<_> = registry
                    .drivers()
                    .filter_map(|driver| driver.enter_thread())
                    .collect();
                runtime.block_on(manage(worker_shared, registry));
                // Tasks a driver left behind end with the runtime, before its thread guard.
                drop(runtime);
                drop(guards);
            })?;
        Ok(Self {
            handle: SchedulerHandle { shared },
            worker: Some(worker),
        })
    }

    /// A handle for publishing frames and reading statuses.
    pub fn handle(&self) -> SchedulerHandle {
        self.handle.clone()
    }

    /// Cancels every link, waits for their disconnects and joins the worker.
    pub fn close(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.handle.shared.state().closed = true;
        self.handle.shared.manager.notify_one();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::error!("device worker panicked");
        }
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.stop();
        }
    }
}

/// Runs every driver's discovery in turn, so drivers never compete for shared hardware.
async fn discover(registry: &DriverRegistry) -> ScanResults {
    let mut searched = 0_usize;
    let mut devices = Vec::new();
    let mut errors = Vec::new();
    for driver in registry.drivers() {
        let Some(search) = driver.discover(SCAN_DURATION) else {
            continue;
        };
        searched += 1;
        let info = driver.info();
        match search.await {
            Ok(found) => devices.extend(found.into_iter().filter(|candidate| {
                let own = candidate.device.driver == info.id;
                if !own {
                    tracing::warn!(driver = %info.id, device = %candidate.device, "ignoring a candidate of another driver");
                }
                own
            })),
            Err(error) => errors.push((info.name, error.to_string())),
        }
    }
    let found = format!("{} compatible candidates found", devices.len());
    let message = match &errors[..] {
        _ if searched == 0 => "No driver can search for lights".to_owned(),
        [] => found,
        [(_, error)] if searched == 1 => error.clone(),
        errors => errors
            .iter()
            .fold(found, |text, (name, error)| format!("{text} · {name}: {error}")),
    };
    ScanResults { message, devices }
}

#[derive(Debug)]
struct DeviceTask {
    handle: TaskHandle<Result<(), String>>,
    cancel: watch::Sender<bool>,
}

/// Reconciles one task per published device and serves discovery requests.
async fn manage(shared: Arc<Shared>, registry: Arc<DriverRegistry>) {
    let mut tasks: HashMap<DeviceId, DeviceTask> = HashMap::new();
    let mut closing: HashMap<DeviceId, TaskHandle<Result<(), String>>> = HashMap::new();
    let mut discovery: Option<TaskHandle<()>> = None;
    loop {
        let (active, search) = {
            let mut state = shared.state();
            if state.closed {
                break;
            }
            let idle = discovery.as_ref().is_none_or(TaskHandle::is_finished);
            let search = state.scan_requested && idle;
            if search {
                state.scan_requested = false;
                "Scanning…".clone_into(&mut state.scan.message);
            }
            let active = state.active_devices();
            (active, search)
        };
        if search {
            let shared = Arc::clone(&shared);
            let registry = Arc::clone(&registry);
            discovery = Some(tokio::spawn(async move {
                let scan = discover(&registry).await;
                shared.state().scan = scan;
            }));
        }
        for device in tasks.keys().cloned().collect::<Vec<_>>() {
            if !active.contains(&device) {
                if let Some(task) = tasks.remove(&device) {
                    shared.report_state(&device, LinkState::Disconnecting);
                    let _cancelled = task.cancel.send(true);
                    closing.insert(device, task.handle);
                }
            } else if tasks.get(&device).is_some_and(|task| task.handle.is_finished())
                && let Some(task) = tasks.remove(&device)
                && let Err(error) = task.handle.await
            {
                tracing::error!(%device, %error, "device task ended unexpectedly");
            }
        }
        for device in closing.keys().cloned().collect::<Vec<_>>() {
            if closing.get(&device).is_some_and(TaskHandle::is_finished)
                && let Some(handle) = closing.remove(&device)
            {
                let state = match handle.await {
                    Ok(Ok(())) => LinkState::Disconnected,
                    Ok(Err(error)) => LinkState::DisconnectError(error),
                    Err(error) => LinkState::DisconnectError(error.to_string()),
                };
                shared.report_state(&device, state);
            }
        }
        let mut starting: Vec<DeviceId> = active
            .into_iter()
            .filter(|device| !tasks.contains_key(device) && !closing.contains_key(device))
            .collect();
        starting.sort();
        for device in starting {
            if held_by_another_driver(&shared, &device, tasks.keys(), closing.keys()) {
                continue;
            }
            let (cancel, cancelled) = watch::channel(false);
            let handle = tokio::spawn(stream(
                Arc::clone(&shared),
                Arc::clone(&registry),
                device.clone(),
                cancelled,
            ));
            tasks.insert(device, DeviceTask { handle, cancel });
        }
        tokio::select! {
            () = shared.manager.notified() => {}
            () = sleep(Duration::from_secs(1)) => {}
        }
    }
    for task in tasks.values() {
        let _cancelled = task.cancel.send(true);
    }
    if let Some(discovery) = discovery {
        discovery.abort();
        let _ = discovery.await;
    }
    for (device, handle) in tasks
        .into_iter()
        .map(|(device, task)| (device, task.handle))
        .chain(closing)
    {
        match handle.await {
            Ok(Ok(())) => shared.report_state(&device, LinkState::Disconnected),
            Ok(Err(error)) => shared.report_state(&device, LinkState::DisconnectError(error)),
            Err(error) => tracing::error!(%device, %error, "device task failed during shutdown"),
        }
    }
}

/// Resolves once cancellation is requested (or the canceller is gone).
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let _done = cancel.wait_for(|cancelled| *cancelled).await;
}

/// Whether two identities of different drivers name the same hardware. Emulated devices exist
/// only inside their own driver.
fn same_endpoint(a: &DeviceId, b: &DeviceId) -> bool {
    a.driver != b.driver && a.transport == b.transport && a.value == b.value && a.is_physical()
}

/// Whether another driver still operates the hardware `device` names, because the configuration
/// names both or has just replaced one by the other. Two drivers must never talk to one device.
fn held_by_another_driver<'a>(
    shared: &Shared,
    device: &DeviceId,
    mut running: impl Iterator<Item = &'a DeviceId>,
    mut closing: impl Iterator<Item = &'a DeviceId>,
) -> bool {
    if closing.any(|other| same_endpoint(other, device)) {
        return true;
    }
    let Some(other) = running.find(|other| same_endpoint(other, device) && !shared.has_failed(other)) else {
        return false;
    };
    let reason = format!("Driver {:?} already controls this light", other.driver.as_str());
    shared.report_state(device, LinkState::Failed(reason));
    true
}

/// Waits for `release`, but not forever.
async fn released<T>(release: impl Future<Output = T>) -> Result<T, String> {
    timeout(RELEASE_LIMIT, release)
        .await
        .map_err(|_| "the driver did not release the connection in time".to_owned())
}

/// Keeps one device connected and fed until cancelled; returns the final disconnect result.
async fn stream(
    shared: Arc<Shared>,
    registry: Arc<DriverRegistry>,
    device: DeviceId,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    let waker = shared.waker(&device);
    let usable = match registry.get(&device.driver) {
        Some(driver) => driver.validate(&device).map(|()| driver),
        None => Err(DeviceError::Configuration(format!(
            "This version has no driver {:?} for this light",
            device.driver.as_str()
        ))),
    };
    let result = match usable {
        Ok(driver) => operate(&shared, driver.as_ref(), &device, &waker, &mut cancel).await,
        Err(error) => Ok(Some(error)),
    };
    let result = match result {
        Ok(Some(error)) => {
            tracing::warn!(%device, %error, "the light cannot be used as configured");
            shared.report_state(&device, LinkState::Failed(error.to_string()));
            // Nothing can succeed before the configuration changes, which ends this task.
            loop {
                shared.finish_power(&device, None, PowerProgress::Unconfirmed);
                tokio::select! {
                    () = waker.notified() => {}
                    () = cancelled(&mut cancel) => break Ok(()),
                }
            }
        }
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    shared.manager.notify_one();
    result
}

/// Connects, feeds and reconnects a device until cancelled. Returns an error that retrying
/// cannot fix, or `Err` with the reason why the final disconnect failed.
async fn operate(
    shared: &Shared,
    driver: &dyn DeviceDriver,
    device: &DeviceId,
    waker: &Notify,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<DeviceError>, String> {
    let found = || shared.report_state(device, LinkState::Connecting);
    let mut retry = RETRY_INITIAL;
    loop {
        shared.report_state(device, LinkState::Waiting);
        let opened = tokio::select! {
            opened = driver.connect(device, &found) => opened,
            () = cancelled(cancel) => {
                released(driver.abandon(device)).await?;
                return Ok(None);
            }
        };
        let failure = match opened {
            Ok(mut connection) => {
                retry = RETRY_INITIAL;
                let outcome = tokio::select! {
                    outcome = send_latest(shared, device, connection.as_mut(), waker) => Some(outcome),
                    () = cancelled(cancel) => None,
                };
                // The disconnect always completes before this task ends, so a replacement
                // task for the same device never overlaps it.
                let closed = released(connection.close())
                    .await
                    .and_then(|closed| closed.map_err(|error| error.to_string()));
                match outcome {
                    None => return closed.map(|()| None),
                    Some(Err(error)) => error,
                    Some(Ok(never)) => match never {},
                }
            }
            Err(error) => error,
        };
        if !failure.is_retryable() {
            return Ok(Some(failure));
        }
        shared.report_state(
            device,
            match failure {
                DeviceError::Unavailable(_) => LinkState::Waiting,
                error => LinkState::Retrying(error.to_string()),
            },
        );
        tokio::select! {
            () = sleep(retry) => {}
            () = cancelled(cancel) => return Ok(None),
        }
        retry = (retry * 2).min(RETRY_MAX);
    }
}

/// A consistent snapshot of one device's mailbox.
struct Mailbox {
    frame: Option<OutputFrame>,
    queued: Option<Instant>,
    power: PowerRequest,
}

fn mailbox(shared: &Shared, device: &DeviceId) -> Mailbox {
    let state = shared.state();
    let target = state.targets.get(device);
    Mailbox {
        frame: target.map(|target| target.frame.clone()),
        queued: target.and_then(|target| target.pending_since),
        power: state.power.get(device).copied().unwrap_or(PowerRequest {
            on: true,
            ..PowerRequest::default()
        }),
    }
}

/// Carries out a power request; an error ends the connection and the request is repeated on
/// the next one.
async fn switch_power(connection: &mut dyn DeviceConnection, on: bool) -> Result<PowerProgress, DeviceError> {
    if !connection.capabilities().power_control {
        return Ok(PowerProgress::Unsupported);
    }
    match connection.set_power(on).await {
        Ok(state) if state == Some(on) => Ok(PowerProgress::Confirmed),
        Ok(_) => Ok(PowerProgress::Unconfirmed),
        Err(DeviceError::Unsupported(_)) => Ok(PowerProgress::Unsupported),
        Err(error) => Err(error),
    }
}

/// Offers the newest frame whenever the device's rate gate allows it; ends only with an error.
#[expect(
    clippy::too_many_lines,
    reason = "one loop mirrors the reference scheduler step by step"
)]
async fn send_latest(
    shared: &Shared,
    device: &DeviceId,
    connection: &mut dyn DeviceConnection,
    waker: &Notify,
) -> Result<Infallible, DeviceError> {
    match connection.initialize().await {
        Ok(()) | Err(DeviceError::Unsupported(_)) => {}
        Err(error) => return Err(error),
    }
    let mut health = connection.health();
    let mut revision = 0_u64;
    // The colors the device last accepted.
    let mut shown: Option<Arc<[Rgb8]>> = None;
    let mut last_ms = 0.0;
    let mut wait_ms = 0.0;
    let mut next_send = Instant::now();
    let mut offered = Instant::now();
    let mut recent: VecDeque<Instant> = VecDeque::new();
    loop {
        if !health.is_connected() {
            return Err(DeviceError::Lost);
        }
        let Mailbox {
            frame,
            queued,
            power: request,
        } = mailbox(shared, device);
        if request.revision != revision {
            let started = Instant::now();
            let progress = switch_power(connection, request.on).await?;
            revision = request.revision;
            shown = None;
            tracing::info!(%device, on = request.on, confirmed = progress == PowerProgress::Confirmed,
                elapsed_ms = started.elapsed().as_secs_f64() * 1000.0, "power request finished");
            shared.finish_power(device, Some(revision), progress);
            continue;
        }
        let Some(frame) = frame else {
            tokio::select! {
                () = waker.notified() => {}
                () = sleep(IDLE_REFRESH) => {}
                () = health.lost() => {}
            }
            continue;
        };
        let on = request.on;
        let limits = connection.capabilities();
        let refresh_at = limits.refresh_interval.map(|interval| offered + interval);
        let now = Instant::now();
        let due = shown.as_deref() != Some(&*frame.colors) || refresh_at.is_some_and(|at| now >= at);
        if on && due && now >= next_send {
            match connection.send_frame(&frame.colors).await {
                Ok(FrameOutcome::Sent { transfer }) => {
                    let finished = Instant::now();
                    wait_ms = queued.map_or(0.0, |queued| now.duration_since(queued).as_secs_f64() * 1000.0);
                    last_ms = transfer.as_secs_f64() * 1000.0;
                    tracing::trace!(%device, write_ms = last_ms, mailbox_ms = wait_ms, "frame written");
                    let rate = if frame.rate == 0 { DEFAULT_RATE } else { frame.rate };
                    let rate = limits.max_rate.map_or(rate, |limit| rate.min(limit.max(1)));
                    next_send = (now + Duration::from_secs_f64(1.0 / f64::from(rate))).max(finished);
                    recent.push_back(finished);
                }
                Ok(FrameOutcome::Unchanged) => {}
                Ok(FrameOutcome::Deferred) => {
                    sleep(MIN_PAUSE).await;
                    continue;
                }
                Ok(FrameOutcome::Rejected(reason)) | Err(DeviceError::Unsupported(reason)) => {
                    shared.report(
                        device,
                        LinkStatus {
                            power: connection.power(),
                            zones: limits.points.unwrap_or(1),
                            ..LinkStatus::new(LinkState::Rejected(reason))
                        },
                    );
                    sleep(REJECT_PAUSE).await;
                    continue;
                }
                Err(error) => {
                    tracing::debug!(%device, %error, "frame write failed");
                    return Err(error);
                }
            }
            shown = Some(Arc::clone(&frame.colors));
            offered = Instant::now();
        }
        let horizon = Instant::now();
        while recent
            .front()
            .is_some_and(|sent| horizon.duration_since(*sent) >= Duration::from_secs(1))
        {
            recent.pop_front();
        }
        let delivered = shown.as_deref() == Some(&*frame.colors);
        let (coalesced, pending) = {
            let mut state = shared.state();
            if let Some(target) = state.targets.get_mut(device) {
                if queued.is_some() && (!on || delivered) && target.pending_since == queued {
                    target.pending_since = None;
                }
                (target.coalesced, target.pending_since.is_some())
            } else {
                (0, false)
            }
        };
        shared.report(
            device,
            LinkStatus {
                state: LinkState::Connected,
                hz: recent.len() as f64,
                write_ms: last_ms,
                power: connection.power(),
                zones: connection.capabilities().points.unwrap_or(1),
                wait_ms,
                coalesced,
                pending,
            },
        );
        let idle = horizon + IDLE_REFRESH;
        let wake_at = if on && !delivered {
            next_send
        } else if on && let Some(interval) = limits.refresh_interval {
            idle.min((offered + interval).max(next_send))
        } else {
            idle
        };
        tokio::select! {
            () = waker.notified() => {}
            () = sleep_until(wake_at.max(horizon + MIN_PAUSE)) => {}
            () = health.lost() => {}
        }
    }
}
