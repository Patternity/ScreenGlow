//! Latest-state delivery: one replaceable frame per device and one task per link.
//!
//! The engine publishes the complete set of device frames. Each device keeps only its newest
//! frame (a replaced pending frame counts as coalesced), so a slow or reconnecting device
//! never accumulates a backlog and never blocks another one. Power requests travel in a
//! separate revisioned slot. All device tasks share one Tokio runtime on one worker thread.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use screenglow_core::engine::backend::{DeviceOutput, LinkState, LinkStatus, OutputFrame};
use screenglow_core::model::{DeviceId, Transport};
use screenglow_core::protocol::{Advertisement, KIND_COMMAND};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle as TaskHandle;
use tokio::time::{Instant, sleep, sleep_until};

use crate::link::{Gatt, LinkError, SurpLifeLink};
use crate::simulated::SimulatedNetwork;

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
/// Pause after a frame that cannot be encoded for the device.
const REJECT_PAUSE: Duration = Duration::from_millis(200);
/// Length of an explicit discovery scan.
const SCAN_DURATION: Duration = Duration::from_secs(6);

/// Which transports the driver may use.
#[derive(Debug, Clone, Default)]
pub struct DriverOptions {
    /// Emulated devices (transport `sim`).
    pub simulated: SimulatedNetwork,
    /// Whether BLE devices are driven through the platform Bluetooth stack.
    pub bluetooth: bool,
}

/// Discovery state shown by the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResults {
    /// Status text.
    pub message: String,
    /// Compatible candidates sorted by address.
    pub devices: Vec<Advertisement>,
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
    confirmed: Option<bool>,
}

/// Outcome of an explicit power request, independent of the current link state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerProgress {
    /// Waiting for an acknowledgment or status response.
    Pending,
    /// The device reported the requested state.
    Confirmed,
    /// The request expired or the device did not confirm.
    Unconfirmed,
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
                        request.confirmed.is_none() && request.deadline.is_some_and(|deadline| now < deadline)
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
        self.state.lock().expect("driver state lock poisoned")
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
}

/// Cloneable access to a running driver; implements [`DeviceOutput`].
#[derive(Debug, Clone)]
pub struct DriverHandle {
    shared: Arc<Shared>,
}

impl DriverHandle {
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
        Some(match request.confirmed {
            Some(true) => PowerProgress::Confirmed,
            None if request.deadline.is_some_and(|deadline| Instant::now() < deadline) => {
                PowerProgress::Pending
            }
            Some(false) | None => PowerProgress::Unconfirmed,
        })
    }

    /// Requests a discovery scan of nearby compatible devices.
    pub fn search(&self) {
        self.shared.state().scan_requested = true;
        self.shared.manager.notify_one();
    }

    /// The latest discovery results.
    pub fn scan_results(&self) -> ScanResults {
        self.shared.state().scan.clone()
    }
}

impl DeviceOutput for DriverHandle {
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
        request.confirmed = None;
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
            confirmed: None,
        });
        let waker = Arc::clone(state.wakers.entry(device.clone()).or_default());
        drop(state);
        waker.notify_one();
    }

    fn statuses(&self) -> HashMap<DeviceId, LinkStatus> {
        self.shared.state().statuses.clone()
    }
}

/// The device driver: a worker thread hosting every link task.
///
/// Prefer [`Driver::close`]. Dropping the driver also cancels every link and waits for the
/// disconnects to finish (bounded by the transport timeouts), so links are never leaked.
#[derive(Debug)]
pub struct Driver {
    handle: DriverHandle,
    worker: Option<JoinHandle<()>>,
}

impl Driver {
    /// Starts the worker thread.
    pub fn start(options: DriverOptions) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                targets: HashMap::new(),
                power: HashMap::new(),
                wakers: HashMap::new(),
                statuses: HashMap::new(),
                scan: ScanResults {
                    message: if options.bluetooth {
                        "Search for nearby SurpLife devices".to_owned()
                    } else {
                        "Bluetooth is disabled; emulated devices remain available".to_owned()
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
        let connector = Arc::new(Connector::new(options));
        let worker = std::thread::Builder::new()
            .name("screenglow-devices".to_owned())
            .spawn(move || {
                #[cfg(windows)]
                let _apartment = crate::winrt::Apartment::enter()
                    .map_err(|error| {
                        tracing::warn!(%error, "WinRT initialization failed");
                    })
                    .ok();
                runtime.block_on(manage(worker_shared, connector));
            })?;
        Ok(Self {
            handle: DriverHandle { shared },
            worker: Some(worker),
        })
    }

    /// A handle for publishing frames and reading statuses.
    pub fn handle(&self) -> DriverHandle {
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

impl Drop for Driver {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.stop();
        }
    }
}

/// Opens transports by device identity.
#[derive(Debug)]
struct Connector {
    simulated: SimulatedNetwork,
    #[cfg(target_os = "linux")]
    bluez: Option<crate::bluez::Bluez>,
    #[cfg(windows)]
    bluetooth: bool,
}

impl Connector {
    fn new(options: DriverOptions) -> Self {
        Self {
            simulated: options.simulated,
            #[cfg(windows)]
            bluetooth: options.bluetooth,
            #[cfg(target_os = "linux")]
            bluez: options.bluetooth.then(crate::bluez::Bluez::new),
        }
    }

    async fn open(&self, device: &DeviceId, shared: &Shared) -> Result<SurpLifeLink, LinkError> {
        let connection_started = Instant::now();
        let gatt = match &device.transport {
            Transport::Simulated => Gatt::Simulated(self.simulated.open(&device.value).await?),
            #[cfg(target_os = "linux")]
            Transport::Ble => match &self.bluez {
                Some(bluez) => {
                    let found = || shared.report_state(device, LinkState::Connecting);
                    Gatt::Bluez(bluez.open(&device.value, found).await?)
                }
                None => return Err(LinkError::Transport("Bluetooth is disabled".to_owned())),
            },
            #[cfg(windows)]
            Transport::Ble if self.bluetooth => {
                shared.report_state(device, LinkState::Connecting);
                Gatt::WinRt(crate::winrt::WinGatt::open(&device.value).await?)
            }
            other => {
                return Err(LinkError::Transport(format!(
                    "transport {} is not supported on this platform",
                    other.as_str()
                )));
            }
        };
        shared.report_state(device, LinkState::Connecting);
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

    #[cfg(target_os = "linux")]
    fn complete(&self, device: &DeviceId) {
        if device.transport == Transport::Ble
            && let Some(bluez) = &self.bluez
        {
            bluez.complete(&device.value);
        }
    }

    /// Cancels a connection attempt that was abandoned mid-way.
    #[cfg(target_os = "linux")]
    async fn abort(&self, device: &DeviceId) {
        if device.transport == Transport::Ble
            && let Some(bluez) = &self.bluez
        {
            bluez.abort(&device.value).await;
        }
    }

    async fn scan(&self) -> Result<Vec<Advertisement>, String> {
        #[cfg(target_os = "linux")]
        if let Some(bluez) = &self.bluez {
            return bluez.scan(SCAN_DURATION).await.map_err(|error| error.to_string());
        }
        #[cfg(windows)]
        if self.bluetooth {
            return crate::winrt::scan(SCAN_DURATION, None)
                .await
                .map(|found| {
                    found
                        .into_values()
                        .map(|(_, advertisement)| advertisement)
                        .collect()
                })
                .map_err(|error| error.to_string());
        }
        let _ = SCAN_DURATION;
        Err("Bluetooth is disabled".to_owned())
    }
}

#[derive(Debug)]
struct DeviceTask {
    handle: TaskHandle<Result<(), String>>,
    cancel: watch::Sender<bool>,
}

/// Reconciles one task per published device and serves discovery requests.
async fn manage(shared: Arc<Shared>, connector: Arc<Connector>) {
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
            let connector = Arc::clone(&connector);
            discovery = Some(tokio::spawn(async move {
                let scan = match connector.scan().await {
                    Ok(devices) => ScanResults {
                        message: format!("{} compatible candidates found", devices.len()),
                        devices,
                    },
                    Err(error) => ScanResults {
                        message: error,
                        devices: Vec::new(),
                    },
                };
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
        for device in active {
            if !tasks.contains_key(&device) && !closing.contains_key(&device) {
                let (cancel, cancelled) = watch::channel(false);
                let handle = tokio::spawn(stream(
                    Arc::clone(&shared),
                    Arc::clone(&connector),
                    device.clone(),
                    cancelled,
                ));
                tasks.insert(device, DeviceTask { handle, cancel });
            }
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

/// Keeps one device connected and fed until cancelled; returns the final disconnect result.
async fn stream(
    shared: Arc<Shared>,
    connector: Arc<Connector>,
    device: DeviceId,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    let waker = shared.waker(&device);
    let mut retry = RETRY_INITIAL;
    let result = loop {
        shared.report_state(&device, LinkState::Waiting);
        let opened = tokio::select! {
            opened = connector.open(&device, &shared) => opened,
            () = cancelled(&mut cancel) => {
                #[cfg(target_os = "linux")]
                connector.abort(&device).await;
                break Ok(());
            }
        };
        #[cfg(target_os = "linux")]
        connector.complete(&device);
        match opened {
            Ok(mut link) => {
                retry = RETRY_INITIAL;
                let outcome = tokio::select! {
                    outcome = send_latest(&shared, &device, &mut link, &waker) => Some(outcome),
                    () = cancelled(&mut cancel) => None,
                };
                // The disconnect always completes before this task ends, so a replacement
                // task for the same device never overlaps it.
                let closed = link.close().await.map_err(|error| error.to_string());
                match outcome {
                    None => break closed,
                    Some(Err(error)) => shared.report_state(&device, LinkState::Retrying(error.to_string())),
                    Some(Ok(())) => {}
                }
            }
            Err(LinkError::NotAdvertising) => shared.report_state(&device, LinkState::Waiting),
            Err(error) => shared.report_state(&device, LinkState::Retrying(error.to_string())),
        }
        tokio::select! {
            () = sleep(retry) => {}
            () = cancelled(&mut cancel) => break Ok(()),
        }
        retry = (retry * 2).min(RETRY_MAX);
    };
    shared.manager.notify_one();
    result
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

/// Sends the newest frame whenever the device's rate gate allows it.
#[expect(
    clippy::too_many_lines,
    reason = "one loop mirrors the reference scheduler step by step"
)]
async fn send_latest(
    shared: &Shared,
    device: &DeviceId,
    link: &mut SurpLifeLink,
    waker: &Notify,
) -> Result<(), LinkError> {
    let mut power = match link.state().await {
        Ok(state) => Some(state),
        Err(LinkError::Timeout(_)) => None,
        Err(error) => return Err(error),
    };
    let mut revision = 0_u64;
    let mut last: Option<Vec<u8>> = None;
    let mut payload: Option<Vec<u8>> = None;
    let mut picture: Option<Arc<[screenglow_core::color::Rgb8]>> = None;
    let mut last_ms = 0.0;
    let mut wait_ms = 0.0;
    let mut next_send = Instant::now();
    let mut recent: VecDeque<Instant> = VecDeque::new();
    loop {
        if !link.is_connected() {
            return Err(LinkError::Lost);
        }
        let Mailbox {
            frame,
            queued,
            power: request,
        } = mailbox(shared, device);
        if request.revision != revision {
            let started = Instant::now();
            power = link.power(request.on).await?;
            revision = request.revision;
            last = None;
            picture = None;
            payload = None;
            let confirmed = power == Some(request.on);
            {
                let mut state = shared.state();
                if let Some(current) = state.power.get_mut(device)
                    && current.revision == revision
                {
                    current.confirmed = Some(confirmed);
                }
            }
            tracing::info!(%device, on = request.on, confirmed,
                elapsed_ms = started.elapsed().as_secs_f64() * 1000.0, "power request finished");
            shared.manager.notify_one();
            continue;
        }
        let Some(frame) = frame else {
            tokio::select! {
                () = waker.notified() => {}
                () = sleep(IDLE_REFRESH) => {}
                () = link.disconnected() => {}
            }
            continue;
        };
        let on = request.on;
        let now = Instant::now();
        let changed = picture.as_deref() != Some(&*frame.colors);
        if on && changed && now >= next_send {
            match link.picture_payload(&frame.colors) {
                Ok(encoded) => payload = Some(encoded),
                Err(error) => {
                    shared.report(
                        device,
                        LinkStatus {
                            power,
                            zones: link.points(),
                            ..LinkStatus::new(LinkState::Rejected(error.to_string()))
                        },
                    );
                    sleep(REJECT_PAUSE).await;
                    continue;
                }
            }
            picture = Some(Arc::clone(&frame.colors));
        }
        if on && payload.is_some() && payload != last && now >= next_send {
            if frame.colors.len() > 1 && power == Some(false) {
                power = link.power(true).await?;
                continue;
            }
            let bytes = payload.clone().unwrap_or_default();
            let started = Instant::now();
            if let Err(error) = link.send(KIND_COMMAND, &bytes).await {
                tracing::debug!(%device, %error, "frame write failed");
                return Err(error);
            }
            let finished = Instant::now();
            wait_ms = queued.map_or(0.0, |queued| {
                started.duration_since(queued).as_secs_f64() * 1000.0
            });
            last_ms = finished.duration_since(started).as_secs_f64() * 1000.0;
            tracing::trace!(%device, write_ms = last_ms, mailbox_ms = wait_ms, packet_bytes = bytes.len() + screenglow_core::protocol::HEADER_LEN, "frame written");
            let rate = if frame.rate == 0 { DEFAULT_RATE } else { frame.rate };
            next_send = (started + Duration::from_secs_f64(1.0 / f64::from(rate))).max(finished);
            last = Some(bytes);
            recent.push_back(finished);
            if power == Some(false) {
                match link.state().await {
                    Ok(state) => power = Some(state),
                    Err(LinkError::Timeout(_)) => {}
                    Err(error) => return Err(error),
                }
                if power == Some(false) {
                    power = None;
                }
            }
        }
        let horizon = Instant::now();
        while recent
            .front()
            .is_some_and(|sent| horizon.duration_since(*sent) >= Duration::from_secs(1))
        {
            recent.pop_front();
        }
        let delivered = picture.as_deref() == Some(&*frame.colors) && payload == last;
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
                power,
                zones: link.points(),
                wait_ms,
                coalesced,
                pending,
            },
        );
        let pending_work = on && !delivered;
        let wake_at = if pending_work {
            next_send.max(Instant::now() + MIN_PAUSE)
        } else {
            Instant::now() + IDLE_REFRESH
        };
        tokio::select! {
            () = waker.notified() => {}
            () = sleep_until(wake_at) => {}
            () = link.disconnected() => {}
        }
    }
}
