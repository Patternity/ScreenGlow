//! Latest-state delivery: one replaceable frame per device and one task per link.
//!
//! The engine publishes the complete set of device frames. Each device keeps only its newest
//! frame (a replaced pending frame counts as coalesced), so a slow or reconnecting device
//! never accumulates a backlog and never blocks another one. Power requests travel in a
//! separate revisioned slot. All device tasks share one Tokio runtime on one worker thread.
//!
//! A device task owns its [`Endpoint`] for its whole life, and the task only ends once the
//! driver confirmed that the hardware is free. Nothing else may connect to that endpoint until
//! then, however the connection ended. Ownership therefore needs no separate bookkeeping.
//!
//! The scheduler works only through the driver contract. Hardware protocols, transports and
//! their quirks belong to drivers; nothing here may depend on a particular one.

use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use screenglow_core::color::Rgb8;
use screenglow_core::engine::backend::{DeviceOutput, LinkState, LinkStatus, OutputFrame};
use screenglow_core::model::{DeviceId, MAX_LIGHT_POINTS};
use thiserror::Error;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle as TaskHandle;
use tokio::time::{Instant, sleep, sleep_until, timeout, timeout_at};

use crate::api::{
    ConnectionHealth, DeviceCandidate, DeviceCapabilities, DeviceConnection, DeviceDriver, DeviceError,
    Endpoint, FrameOutcome,
};
use crate::registry::DriverRegistry;

/// First retry delay after a failed connection.
const RETRY_INITIAL: Duration = Duration::from_millis(600);
/// Longest retry delay.
const RETRY_MAX: Duration = Duration::from_secs(5);
/// First pause before asking a driver again whether it released a device.
const RECOVERY_INITIAL: Duration = Duration::from_secs(1);
/// Longest such pause; the questions never stop while the device is not confirmed free.
const RECOVERY_MAX: Duration = Duration::from_mins(1);
/// Default update rate when a frame carries none.
const DEFAULT_RATE: u32 = 20;
/// How often an idle link refreshes its status (the writes-per-second counter decays).
const IDLE_REFRESH: Duration = Duration::from_millis(250);
/// Shortest pause between scheduler passes while work is pending.
const MIN_PAUSE: Duration = Duration::from_millis(2);
/// Longest pause before a deferred frame is offered again.
const DEFER_MAX: Duration = Duration::from_millis(250);
/// Length of an explicit discovery scan.
const SCAN_DURATION: Duration = Duration::from_secs(6);
/// Time limits of a [`Scheduler`]. The defaults suit real hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerLimits {
    /// Waiting for one release step: closing a connection, or confirming that it is gone.
    pub release: Duration,
    /// Waiting for all devices together when the scheduler stops.
    pub shutdown: Duration,
    /// Waiting for blocking calls of drivers after that, and then for the thread itself.
    pub blocking: Duration,
    /// How long a power request may wait for its device before it is dropped.
    pub power_request: Duration,
}

impl Default for SchedulerLimits {
    fn default() -> Self {
        Self {
            release: Duration::from_secs(30),
            shutdown: Duration::from_secs(30),
            blocking: Duration::from_secs(5),
            power_request: Duration::from_secs(8),
        }
    }
}

/// What was still in use when the scheduler had to stop. The operating system reclaims
/// threads and handles when the process exits.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not released: {}", .0.join("; "))]
pub struct IncompleteShutdown(pub Vec<String>);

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

/// The power wish of one device and the command that carries it out.
///
/// The wish lasts: a device the user switched off gets no frames until it is switched on. The
/// command does not: it is sent within [`SchedulerLimits::power_request`] or never, and it is
/// not repeated on a later connection. The one exception keeps the wish true: a device that had
/// confirmed "off" and reports "on" after reconnecting is switched off again.
#[derive(Debug, Clone, Copy)]
struct Power {
    on: bool,
    revision: u64,
    requested: Instant,
    /// `None` for a wish restored from an earlier session, which has no command.
    deadline: Option<Instant>,
    progress: PowerProgress,
}

impl Power {
    /// The command, if it is still to be carried out.
    fn command(&self, now: Instant) -> Option<u64> {
        (self.progress == PowerProgress::Pending && self.deadline.is_some_and(|deadline| now < deadline))
            .then_some(self.revision)
    }

    fn confirmed_off(&self) -> bool {
        !self.on && self.progress == PowerProgress::Confirmed
    }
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
    power: HashMap<DeviceId, Power>,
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
                    .filter(|(_, power)| power.command(now).is_some())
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
    registry: DriverRegistry,
    limits: SchedulerLimits,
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

    /// Records the outcome of the power command with this revision (of any waiting command
    /// without one) and lets the manager release a connection opened only for it.
    fn finish_power(&self, device: &DeviceId, revision: Option<u64>, progress: PowerProgress) {
        if let Some(power) = self.state().power.get_mut(device)
            && revision.map_or(power.command(Instant::now()).is_some(), |revision| {
                power.revision == revision
            })
        {
            power.progress = progress;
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
            request.on == on && request.deadline.is_some() && request.requested.into_std() >= since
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

    /// Whether two identities name the same hardware, whatever their spelling or driver.
    pub fn same_hardware(&self, a: &DeviceId, b: &DeviceId) -> bool {
        let endpoint = |device: &DeviceId| self.shared.registry.get(&device.driver)?.endpoint(device).ok();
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
            self.shared.manager.notify_one();
        }
    }

    fn set_power(&self, device: &DeviceId, on: bool) {
        let mut state = self.shared.state();
        let now = Instant::now();
        let revision = state.power.get(device).map_or(0, |power| power.revision) + 1;
        let power = Power {
            on,
            revision,
            requested: now,
            deadline: Some(now + self.shared.limits.power_request),
            progress: PowerProgress::Pending,
        };
        state.power.insert(device.clone(), power);
        let waker = Arc::clone(state.wakers.entry(device.clone()).or_default());
        drop(state);
        waker.notify_one();
        self.shared.manager.notify_one();
    }

    fn latch_power(&self, device: &DeviceId, on: bool) {
        let mut state = self.shared.state();
        // Without a deadline there is no command; only frames are held back.
        state.power.entry(device.clone()).or_insert(Power {
            on,
            revision: 0,
            requested: Instant::now(),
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
/// Prefer [`Scheduler::close`], which reports what could not be released. Dropping the
/// scheduler stops it in the same way.
#[derive(Debug)]
pub struct Scheduler {
    handle: SchedulerHandle,
    worker: Option<(JoinHandle<()>, Receiver<Vec<String>>)>,
}

impl Scheduler {
    /// Starts the worker thread, which operates devices through the registered drivers.
    pub fn start(registry: DriverRegistry) -> std::io::Result<Self> {
        Self::start_with(registry, SchedulerLimits::default())
    }

    /// [`Self::start`] with other time limits.
    pub fn start_with(registry: DriverRegistry, limits: SchedulerLimits) -> std::io::Result<Self> {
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
            registry,
            limits,
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let worker_shared = Arc::clone(&shared);
        let (report, finished) = channel();
        let worker = std::thread::Builder::new()
            .name("screenglow-devices".to_owned())
            .spawn(move || {
                let registry = &worker_shared.registry;
                let guards: Vec<_> = registry
                    .drivers()
                    .filter_map(|driver| driver.enter_thread())
                    .collect();
                let mut unreleased = runtime.block_on(manage(Arc::clone(&worker_shared)));
                // Dropping the runtime would wait for blocking calls without any limit. Nothing
                // can stop such a call; after the limit its thread is left to the process exit.
                let waiting = Instant::now();
                runtime.shutdown_timeout(limits.blocking);
                if waiting.elapsed() >= limits.blocking {
                    unreleased.push("a blocking call of a driver is still running".to_owned());
                }
                drop(guards);
                let _ = report.send(unreleased);
            })?;
        Ok(Self {
            handle: SchedulerHandle { shared },
            worker: Some((worker, finished)),
        })
    }

    /// A handle for publishing frames and reading statuses.
    pub fn handle(&self) -> SchedulerHandle {
        self.handle.clone()
    }

    /// Closes every connection and stops the worker, in bounded time even if a driver hangs:
    /// [`SchedulerLimits::shutdown`] plus twice [`SchedulerLimits::blocking`]. An error names
    /// what had to be left to the end of the process.
    pub fn close(mut self) -> Result<(), IncompleteShutdown> {
        self.stop()
    }

    fn stop(&mut self) -> Result<(), IncompleteShutdown> {
        let Some((worker, finished)) = self.worker.take() else {
            return Ok(());
        };
        let shared = &self.handle.shared;
        shared.state().closed = true;
        shared.manager.notify_one();
        let patience = shared.limits.shutdown + shared.limits.blocking * 2;
        let unreleased = match finished.recv_timeout(patience) {
            Ok(unreleased) => {
                // The report is the worker's last action, so this does not wait.
                let _ = worker.join();
                unreleased
            }
            Err(RecvTimeoutError::Disconnected) => vec!["the device worker panicked".to_owned()],
            // A driver blocks the shared thread itself. A thread cannot be stopped safely, so
            // it is left behind instead of keeping the application from exiting.
            Err(RecvTimeoutError::Timeout) => vec!["a driver blocks the device thread".to_owned()],
        };
        if unreleased.is_empty() {
            Ok(())
        } else {
            Err(IncompleteShutdown(unreleased))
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
                let usable = candidate.device.driver == info.id && driver.endpoint(&candidate.device).is_ok();
                if !usable {
                    tracing::warn!(driver = %info.id, device = %candidate.device, "ignoring a candidate its driver cannot use");
                }
                usable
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

/// What the manager wants from a device task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    /// Keep the device connected and fed.
    Run,
    /// Release the device and end, however long the release takes.
    Release,
    /// Release the device now; end even if that cannot be confirmed.
    Quit,
}

/// How a device task ended.
#[derive(Debug)]
enum TaskEnd {
    /// The device is free.
    Released,
    /// The device is free, and connecting again cannot help.
    GaveUp(DeviceError),
    /// The device may still be in use; only after [`Order::Quit`].
    Unreleased(String),
}

/// A running device task, which owns `endpoint` until it ends.
#[derive(Debug)]
struct DeviceTask {
    handle: TaskHandle<TaskEnd>,
    order: watch::Sender<Order>,
    endpoint: Endpoint,
}

impl DeviceTask {
    /// `recover` starts with a device whose previous task broke down while owning it.
    fn start(
        shared: &Arc<Shared>,
        device: &DeviceId,
        endpoint: Endpoint,
        order: Order,
        recover: bool,
    ) -> Self {
        let (order, orders) = watch::channel(order);
        let handle = tokio::spawn(operate(Arc::clone(shared), device.clone(), orders, recover));
        Self {
            handle,
            order,
            endpoint,
        }
    }
}

/// Reconciles one task per published device and serves discovery requests. Returns what could
/// not be released when the scheduler stopped.
async fn manage(shared: Arc<Shared>) -> Vec<String> {
    let mut tasks: HashMap<DeviceId, DeviceTask> = HashMap::new();
    // Devices that cannot work until the user changes the configuration.
    let mut given_up: HashSet<DeviceId> = HashSet::new();
    // Devices refused for as long as another entry uses their hardware.
    let mut refused: HashSet<DeviceId> = HashSet::new();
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
            (state.active_devices(), search)
        };
        if search {
            let shared = Arc::clone(&shared);
            discovery = Some(tokio::spawn(async move {
                let scan = discover(&shared.registry).await;
                shared.state().scan = scan;
            }));
        }
        given_up.retain(|device| {
            let keep = active.contains(device);
            if !keep {
                shared.report_state(device, LinkState::Disconnected);
            }
            keep
        });
        for (device, task) in &tasks {
            if !active.contains(device) && *task.order.borrow() == Order::Run {
                shared.report_state(device, LinkState::Disconnecting);
                task.order.send_replace(Order::Release);
            }
        }
        collect_finished(&shared, &mut tasks, &mut given_up).await;
        let still_refused = start_missing(&shared, &active, &mut tasks, &mut given_up);
        for device in refused.difference(&still_refused) {
            if !active.contains(device) {
                shared.report_state(device, LinkState::Disconnected);
            }
        }
        refused = still_refused;
        tokio::select! {
            () = shared.manager.notified() => {}
            () = sleep(Duration::from_secs(1)) => {}
        }
    }
    if let Some(discovery) = discovery {
        discovery.abort();
        let _ = discovery.await;
    }
    release_all(&shared, tasks).await
}

/// Takes the results of ended tasks, which frees their endpoints.
async fn collect_finished(
    shared: &Arc<Shared>,
    tasks: &mut HashMap<DeviceId, DeviceTask>,
    given_up: &mut HashSet<DeviceId>,
) {
    let finished: Vec<DeviceId> = tasks
        .iter()
        .filter(|(_, task)| task.handle.is_finished())
        .map(|(device, _)| device.clone())
        .collect();
    for device in finished {
        let Some(task) = tasks.remove(&device) else {
            continue;
        };
        let order = *task.order.borrow();
        match task.handle.await {
            Ok(TaskEnd::GaveUp(error)) if order == Order::Run => {
                give_up(shared, &device, &error);
                given_up.insert(device);
            }
            Ok(TaskEnd::Released | TaskEnd::GaveUp(_)) => {
                shared.report_state(&device, LinkState::Disconnected);
            }
            // The driver panicked, or ended without confirming the release: the endpoint stays
            // owned by a new task that first makes sure the device is free.
            result => {
                tracing::error!(%device, ?result, "device task ended unexpectedly");
                let task = DeviceTask::start(shared, &device, task.endpoint, order, true);
                tasks.insert(device, task);
            }
        }
    }
}

fn give_up(shared: &Shared, device: &DeviceId, error: &DeviceError) {
    tracing::warn!(%device, %error, "the light cannot be used as configured");
    shared.report_state(device, LinkState::Failed(error.to_string()));
    shared.finish_power(device, None, PowerProgress::Unconfirmed);
}

/// Starts a task for every active device without one. Returns those that have to stay without
/// because another entry uses their hardware.
fn start_missing(
    shared: &Arc<Shared>,
    active: &HashSet<DeviceId>,
    tasks: &mut HashMap<DeviceId, DeviceTask>,
    given_up: &mut HashSet<DeviceId>,
) -> HashSet<DeviceId> {
    let mut refused = HashSet::new();
    let mut starting: Vec<DeviceId> = active
        .iter()
        .filter(|device| !tasks.contains_key(device))
        .cloned()
        .collect();
    starting.sort();
    for device in starting {
        if given_up.contains(&device) {
            // A power request made since then cannot succeed either.
            shared.finish_power(&device, None, PowerProgress::Unconfirmed);
            continue;
        }
        let endpoint = match shared.registry.get(&device.driver) {
            Some(driver) => driver.endpoint(&device),
            None => Err(DeviceError::Configuration(format!(
                "This version has no driver {:?} for this light",
                device.driver.as_str()
            ))),
        };
        let endpoint = match endpoint {
            Ok(endpoint) => endpoint,
            Err(error) => {
                give_up(shared, &device, &error);
                given_up.insert(device);
                continue;
            }
        };
        let owner = tasks.iter().find(|(_, task)| task.endpoint == endpoint);
        match owner.map(|(other, task)| (other, *task.order.borrow())) {
            None => {
                let task = DeviceTask::start(shared, &device, endpoint, Order::Run, false);
                tasks.insert(device, task);
            }
            // Not final: the other entry may disappear.
            Some((other, Order::Run)) => {
                let reason = format!("Already controlled as {other}");
                shared.report_state(&device, LinkState::Failed(reason));
                shared.finish_power(&device, None, PowerProgress::Unconfirmed);
                refused.insert(device);
            }
            Some(_) => shared.report_state(&device, LinkState::Waiting),
        }
    }
    refused
}

/// Ends every task within the shutdown limit and describes what could not be released.
async fn release_all(shared: &Shared, tasks: HashMap<DeviceId, DeviceTask>) -> Vec<String> {
    for task in tasks.values() {
        task.order.send_replace(Order::Quit);
    }
    let deadline = Instant::now() + shared.limits.shutdown;
    let mut unreleased = Vec::new();
    for (device, mut task) in tasks {
        let problem = match timeout_at(deadline, &mut task.handle).await {
            Ok(Ok(TaskEnd::Released | TaskEnd::GaveUp(_))) => {
                shared.report_state(&device, LinkState::Disconnected);
                continue;
            }
            Ok(Ok(TaskEnd::Unreleased(reason))) => reason,
            Ok(Err(error)) => error.to_string(),
            Err(_) => {
                task.handle.abort();
                "the driver did not finish in time".to_owned()
            }
        };
        tracing::error!(%device, %problem, "the light was not released");
        unreleased.push(format!("{device}: {problem}"));
        shared.report_state(&device, LinkState::DisconnectError(problem));
    }
    unreleased
}

/// Resolves once the manager gives an order of at least this urgency (or is gone).
async fn ordered(orders: &mut watch::Receiver<Order>, matches: fn(Order) -> bool) {
    let _done = orders.wait_for(|order| matches(*order)).await;
}

/// Resolves once the device is no longer wanted.
async fn stopped(orders: &mut watch::Receiver<Order>) {
    ordered(orders, |order| order != Order::Run).await;
}

/// Owns one device: connects it, feeds it and reconnects it until told to stop, and ends only
/// when the hardware is free again. `recover` assumes a connection may already exist.
async fn operate(
    shared: Arc<Shared>,
    device: DeviceId,
    mut orders: watch::Receiver<Order>,
    recover: bool,
) -> TaskEnd {
    let end = match shared.registry.get(&device.driver) {
        Some(driver) => operate_with(&shared, driver.as_ref(), &device, &mut orders, recover).await,
        None => TaskEnd::Released,
    };
    shared.manager.notify_one();
    end
}

async fn operate_with(
    shared: &Shared,
    driver: &dyn DeviceDriver,
    device: &DeviceId,
    orders: &mut watch::Receiver<Order>,
    recover: bool,
) -> TaskEnd {
    let waker = shared.waker(device);
    let found = || shared.report_state(device, LinkState::Connecting);
    let mut retry = RETRY_INITIAL;
    if recover && let Err(problem) = release(shared, driver, device, orders, None).await {
        return TaskEnd::Unreleased(problem);
    }
    loop {
        if *orders.borrow() != Order::Run {
            return TaskEnd::Released;
        }
        shared.report_state(device, LinkState::Waiting);
        let opened = tokio::select! {
            opened = driver.connect(device, &found) => Some(opened),
            () = stopped(orders) => None,
        };
        // Whatever ended the attempt or the session, the device is released before anything
        // else can happen to it.
        let (failure, released) = match opened {
            Some(Ok(mut connection)) => {
                retry = RETRY_INITIAL;
                let failure = tokio::select! {
                    Err(failure) = send_latest(shared, device, connection.as_mut(), &waker) => Some(failure),
                    () = stopped(orders) => None,
                };
                let closed = match timeout(shared.limits.release, connection.close()).await {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(_) => Err("closing the connection took too long".to_owned()),
                };
                let released = match closed {
                    Ok(()) => Ok(()),
                    Err(problem) => release(shared, driver, device, orders, Some(problem)).await,
                };
                (failure, released)
            }
            Some(Err(failure)) => (Some(failure), release(shared, driver, device, orders, None).await),
            None => (None, release(shared, driver, device, orders, None).await),
        };
        if let Err(problem) = released {
            return TaskEnd::Unreleased(problem);
        }
        let Some(failure) = failure else {
            return TaskEnd::Released;
        };
        if !failure.is_retryable() {
            return TaskEnd::GaveUp(failure);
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
            () = stopped(orders) => {}
        }
        retry = (retry * 2).min(RETRY_MAX);
    }
}

/// Waits until the driver confirms that nothing uses the device any more, asking again after
/// growing pauses. Only [`Order::Quit`] ends this without a confirmation, after one last try.
async fn release(
    shared: &Shared,
    driver: &dyn DeviceDriver,
    device: &DeviceId,
    orders: &mut watch::Receiver<Order>,
    mut problem: Option<String>,
) -> Result<(), String> {
    let mut pause = RECOVERY_INITIAL;
    loop {
        if let Some(problem) = &problem {
            tracing::warn!(%device, %problem, "the light is kept reserved until it is released");
            shared.report_state(device, LinkState::DisconnectError(problem.clone()));
        }
        let quitting = *orders.borrow() == Order::Quit;
        let failed = match timeout(shared.limits.release, driver.release(device)).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => error.to_string(),
            Err(_) => "the driver did not confirm the release in time".to_owned(),
        };
        if quitting {
            return Err(failed);
        }
        problem = Some(failed);
        tokio::select! {
            () = sleep(pause) => {}
            () = ordered(orders, |order| order == Order::Quit) => {}
        }
        pause = (pause * 2).min(RECOVERY_MAX);
    }
}

/// A consistent snapshot of one device's mailbox.
struct Mailbox {
    frame: Option<OutputFrame>,
    queued: Option<Instant>,
    /// `None` if nobody ever asked for a power state: frames are welcome.
    power: Option<Power>,
}

fn mailbox(shared: &Shared, device: &DeviceId) -> Mailbox {
    let state = shared.state();
    let target = state.targets.get(device);
    Mailbox {
        frame: target.map(|target| target.frame.clone()),
        queued: target.and_then(|target| target.pending_since),
        power: state.power.get(device).copied(),
    }
}

/// Carries out a power command. After an error the next connection tries again, if the request
/// has not expired by then.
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

/// The confirmed point count, if the device can be operated as one light.
fn usable_points(capabilities: DeviceCapabilities) -> Result<Option<u16>, DeviceError> {
    match capabilities.points {
        Some(points) if points > MAX_LIGHT_POINTS => Err(DeviceError::Permanent(format!(
            "This device has {points} points; one light can have {MAX_LIGHT_POINTS}"
        ))),
        Some(0) => Err(DeviceError::Permanent(
            "This device reports no controllable points".to_owned(),
        )),
        points => Ok(points),
    }
}

/// Prepares a new session, without changing what the device shows.
async fn initialize(
    shared: &Shared,
    device: &DeviceId,
    connection: &mut dyn DeviceConnection,
) -> Result<(), DeviceError> {
    match connection.initialize().await {
        Ok(()) | Err(DeviceError::Unsupported(_)) => {}
        Err(error) => return Err(error),
    }
    let keep_off = mailbox(shared, device)
        .power
        .is_some_and(|power| power.confirmed_off());
    if keep_off && connection.power() == Some(true) {
        tracing::info!(%device, "the light came back on; switching it off again");
        switch_power(connection, false).await?;
    }
    Ok(())
}

/// A frame the device refused, and what it was capable of then.
struct Refusal {
    colors: Arc<[Rgb8]>,
    capabilities: DeviceCapabilities,
    reason: String,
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
    initialize(shared, device, connection).await?;
    let mut health = connection.health();
    // The colors the device last accepted.
    let mut shown: Option<Arc<[Rgb8]>> = None;
    let mut refusal: Option<Refusal> = None;
    let mut last_ms = 0.0;
    let mut wait_ms = 0.0;
    // No frame is offered before this time: rate limit, or pause after a deferral.
    let mut next_offer = Instant::now();
    let mut deferrals = 0_u32;
    let mut accepted = Instant::now();
    let mut recent: VecDeque<Instant> = VecDeque::new();
    loop {
        if !health.is_connected() {
            return Err(DeviceError::Lost);
        }
        let Mailbox { frame, queued, power } = mailbox(shared, device);
        if let Some((power, revision)) = power.and_then(|power| Some((power, power.command(Instant::now())?)))
        {
            let started = Instant::now();
            let progress = switch_power(connection, power.on).await?;
            // The device may have lost its picture, or be ready for one it refused before.
            shown = None;
            refusal = None;
            tracing::info!(%device, on = power.on, confirmed = progress == PowerProgress::Confirmed,
                elapsed_ms = started.elapsed().as_secs_f64() * 1000.0, "power request finished");
            shared.finish_power(device, Some(revision), progress);
            continue;
        }
        let capabilities = connection.capabilities();
        usable_points(capabilities)?;
        let Some(frame) = frame else {
            tokio::select! {
                () = waker.notified() => {}
                () = sleep(IDLE_REFRESH) => {}
                () = health.lost() => {}
            }
            continue;
        };
        let on = power.is_none_or(|power| power.on);
        let refuses =
            |refusal: &Refusal| refusal.colors == frame.colors && refusal.capabilities == capabilities;
        let refused = refusal.as_ref().is_some_and(refuses);
        let refresh_at = capabilities.refresh_interval.map(|interval| accepted + interval);
        let now = Instant::now();
        let due = shown.as_deref() != Some(&*frame.colors) || refresh_at.is_some_and(|at| now >= at);
        if on && due && !refused && now >= next_offer {
            let rate = if frame.rate == 0 { DEFAULT_RATE } else { frame.rate };
            let rate = capabilities.max_rate.map_or(rate, |limit| rate.min(limit.max(1)));
            let period = Duration::from_secs_f64(1.0 / f64::from(rate));
            let outcome = connection.send_frame(&frame.colors).await;
            deferrals = match &outcome {
                Ok(FrameOutcome::Deferred) => deferrals + 1,
                _ => 0,
            };
            match outcome {
                Ok(FrameOutcome::Sent { transfer }) => {
                    let finished = Instant::now();
                    wait_ms = queued.map_or(0.0, |queued| now.duration_since(queued).as_secs_f64() * 1000.0);
                    last_ms = transfer.as_secs_f64() * 1000.0;
                    tracing::trace!(%device, write_ms = last_ms, mailbox_ms = wait_ms, "frame written");
                    next_offer = (now + period).max(finished);
                    recent.push_back(finished);
                }
                Ok(FrameOutcome::Unchanged) => {}
                Ok(FrameOutcome::Deferred) => {
                    let pause = MIN_PAUSE * 2_u32.saturating_pow(deferrals - 1);
                    next_offer = Instant::now() + pause.min(DEFER_MAX);
                    continue_after(waker, next_offer, &mut health).await;
                    continue;
                }
                Ok(FrameOutcome::Rejected(reason)) | Err(DeviceError::Unsupported(reason)) => {
                    next_offer = now + period;
                    refusal = Some(Refusal {
                        colors: Arc::clone(&frame.colors),
                        capabilities,
                        reason,
                    });
                    // Let the status show the refusal before anything else.
                    continue;
                }
                Err(error) => {
                    tracing::debug!(%device, %error, "frame write failed");
                    return Err(error);
                }
            }
            shown = Some(Arc::clone(&frame.colors));
            refusal = None;
            accepted = Instant::now();
        }
        let horizon = Instant::now();
        while recent
            .front()
            .is_some_and(|sent| horizon.duration_since(*sent) >= Duration::from_secs(1))
        {
            recent.pop_front();
        }
        let visible = shown.as_deref() == Some(&*frame.colors);
        let delivered = visible || refused;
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
                state: match &refusal {
                    // Shown until a frame is accepted, also while the next one waits its turn.
                    Some(refusal) if on && !visible => LinkState::Rejected(refusal.reason.clone()),
                    _ => LinkState::Connected,
                },
                hz: recent.len() as f64,
                write_ms: last_ms,
                power: connection.power(),
                zones: usable_points(connection.capabilities())?,
                wait_ms,
                coalesced,
                pending,
            },
        );
        let idle = horizon + IDLE_REFRESH;
        let wake_at = if on && !delivered {
            next_offer
        } else if on
            && !refused
            && let Some(interval) = capabilities.refresh_interval
        {
            idle.min((accepted + interval).max(next_offer))
        } else {
            idle
        };
        continue_after(waker, wake_at.max(horizon + MIN_PAUSE), &mut health).await;
    }
}

/// Waits for a time, but wakes early for a new frame, a power request or a lost connection.
async fn continue_after(waker: &Notify, time: Instant, health: &mut ConnectionHealth) {
    tokio::select! {
        () = waker.notified() => {}
        () = sleep_until(time) => {}
        () = health.lost() => {}
    }
}
