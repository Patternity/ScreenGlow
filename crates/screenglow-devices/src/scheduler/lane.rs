//! One thread per driver.
//!
//! A driver object moves to its thread when the scheduler starts. From then on all of its code
//! runs there, including the destructors of the driver, its connections and its futures. A
//! driver that blocks stops its own lights, and nothing else: not other drivers, not the
//! interface and not the caller of [`Scheduler::close`](super::Scheduler::close).

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use screenglow_core::engine::backend::LinkState;
use screenglow_core::model::{DeviceId, DriverId};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinHandle as TaskHandle};
use tokio::time::{Instant, sleep, sleep_until, timeout_at};

use super::device::{Context, Order, TaskEnd, operate};
use super::discovery::{SearchLink, SearchOrder, start_search};
use super::state::Shared;
use crate::api::{DeviceDriver, DeviceError, DriverInfo};

/// Blocking calls one driver can have at a time. More wait for a free place, so calls that
/// never return cannot pile up threads without limit.
const BLOCKING_CALLS: usize = 16;

/// The last message of a driver thread. Nothing of the driver exists any more, except blocking
/// calls that outlived their limit.
#[derive(Debug)]
pub(super) struct LaneEnd {
    pub(super) blocking_call: bool,
}

/// The scheduler's side of a driver thread.
#[derive(Debug)]
pub(super) struct Lane {
    pub(super) driver: DriverId,
    pub(super) finished: Receiver<LaneEnd>,
}

/// Moves a driver to its own thread.
pub(super) fn start(
    shared: &Arc<Shared>,
    info: DriverInfo,
    driver: Box<dyn DeviceDriver>,
) -> std::io::Result<(Lane, SearchLink)> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(BLOCKING_CALLS)
        .build()?;
    let (orders, searches) = mpsc::unbounded_channel();
    let busy = Arc::new(AtomicBool::new(false));
    let (report, finished) = channel();
    let worker = Worker {
        shared: Arc::clone(shared),
        id: info.id.clone(),
        searching: Arc::clone(&busy),
    };
    std::thread::Builder::new()
        .name(format!("lights-{}", info.id))
        .spawn(move || {
            let end = worker.run(runtime, driver, searches);
            let _ = report.send(end);
        })?;
    let lane = Lane {
        driver: info.id.clone(),
        finished,
    };
    let link = SearchLink {
        driver: info.id,
        name: info.name,
        orders,
        busy,
    };
    Ok((lane, link))
}

/// Runs driver code outside a task, where nothing else would contain its panic.
fn contained<T>(driver: &DriverId, what: &str, run: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(run))
        .map_err(
            |payload| tracing::error!(%driver, problem = panic_text(payload.as_ref()), "{what} panicked"),
        )
        .ok()
}

pub(super) fn panic_text(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
    text.map_or_else(
        || "the driver panicked".to_owned(),
        |text| format!("the driver panicked: {text}"),
    )
}

fn failure(error: JoinError) -> String {
    match error.try_into_panic() {
        Ok(payload) => panic_text(payload.as_ref()),
        Err(error) => error.to_string(),
    }
}

/// Everything that happens on one driver's thread.
#[derive(Debug)]
struct Worker {
    shared: Arc<Shared>,
    id: DriverId,
    searching: Arc<AtomicBool>,
}

/// A running device task.
#[derive(Debug)]
struct DeviceTask {
    handle: TaskHandle<TaskEnd>,
    order: watch::Sender<Order>,
    /// Attempts since the last stable session, kept when the task breaks down.
    failures: Arc<AtomicU32>,
}

/// Wakes the manager when a task ends, also by a panic.
struct WakeOnEnd(Arc<Shared>, DriverId);

impl Drop for WakeOnEnd {
    fn drop(&mut self) {
        self.0.wake(&self.1);
    }
}

impl Worker {
    fn run(
        self,
        runtime: Runtime,
        driver: Box<dyn DeviceDriver>,
        searches: mpsc::UnboundedReceiver<SearchOrder>,
    ) -> LaneEnd {
        let guard = contained(&self.id, "preparing the thread", || driver.enter_thread()).flatten();
        let driver: Arc<dyn DeviceDriver> = Arc::from(driver);
        runtime.block_on(self.manage(&driver, searches));
        // Dropping the runtime would wait for blocking calls without any limit. Nothing can
        // stop such a call; after the limit its thread is left to the end of the process.
        let limit = self.shared.limits.blocking;
        let waiting = Instant::now();
        runtime.shutdown_timeout(limit);
        let blocking_call = waiting.elapsed() >= limit;
        // Every task is gone, so this is the last owner.
        let _destroyed = contained(&self.id, "destroying the driver", || drop(driver));
        let _left = contained(&self.id, "leaving the thread", || drop(guard));
        LaneEnd { blocking_call }
    }

    fn start_task(
        &self,
        driver: &Arc<dyn DeviceDriver>,
        device: &DeviceId,
        order: Order,
        failures: Arc<AtomicU32>,
        recover: bool,
    ) -> DeviceTask {
        let (order, orders) = watch::channel(order);
        let context = Context {
            shared: Arc::clone(&self.shared),
            driver: Arc::clone(driver),
            device: device.clone(),
            failures: Arc::clone(&failures),
        };
        let wake = WakeOnEnd(Arc::clone(&self.shared), self.id.clone());
        let handle = tokio::spawn(async move {
            let _wake = wake;
            operate(context, orders, recover).await
        });
        DeviceTask {
            handle,
            order,
            failures,
        }
    }

    /// Reconciles one task per published device until the scheduler stops, then releases all.
    async fn manage(
        &self,
        driver: &Arc<dyn DeviceDriver>,
        mut searches: mpsc::UnboundedReceiver<SearchOrder>,
    ) {
        let shared = &self.shared;
        let mut tasks: HashMap<DeviceId, DeviceTask> = HashMap::new();
        // Devices that cannot work until the user changes the configuration.
        let mut given_up: HashSet<DeviceId> = HashSet::new();
        let mut search: Option<TaskHandle<()>> = None;
        while let Some(active) = shared.active_devices(Some(&self.id)) {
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
                    shared.set_releasing(device, true);
                    task.order.send_replace(Order::Release);
                }
            }
            self.collect_finished(driver, &mut tasks, &mut given_up).await;
            let mut starting: Vec<DeviceId> = active
                .into_iter()
                .filter(|device| !tasks.contains_key(device))
                .collect();
            starting.sort();
            for device in starting {
                if given_up.contains(&device) {
                    // A power request made since then cannot succeed either.
                    shared.abandon_power(&device);
                } else {
                    let task = self.start_task(driver, &device, Order::Run, Arc::default(), false);
                    tasks.insert(device, task);
                }
            }
            tokio::select! {
                () = shared.changed(&self.id) => {}
                Some(order) = searches.recv() => {
                    search = Some(start_search(shared, driver, &self.id, &self.searching, order));
                }
                () = sleep(Duration::from_secs(1)) => {}
            }
        }
        let deadline = Instant::now() + shared.limits.shutdown;
        if let Some(search) = &search {
            search.abort();
        }
        self.release_all(driver, tasks, deadline).await;
        if let Some(search) = search {
            let _ended = timeout_at(deadline, search).await;
        }
    }

    /// Takes the results of ended tasks.
    async fn collect_finished(
        &self,
        driver: &Arc<dyn DeviceDriver>,
        tasks: &mut HashMap<DeviceId, DeviceTask>,
        given_up: &mut HashSet<DeviceId>,
    ) {
        let shared = &self.shared;
        for (device, task) in take_finished(tasks) {
            let order = *task.order.borrow();
            let problem = match task.handle.await {
                Ok(TaskEnd::GaveUp(error)) if order == Order::Run => {
                    self.give_up(&device, &error);
                    given_up.insert(device);
                    continue;
                }
                Ok(TaskEnd::Released | TaskEnd::GaveUp(_)) => {
                    shared.report_state(&device, LinkState::Disconnected);
                    continue;
                }
                Ok(TaskEnd::Unreleased(problem)) => problem,
                Err(error) => failure(error),
            };
            tracing::error!(%device, %problem, "the device task broke down");
            shared.stop_power(&device);
            if shared.is_reserved_by(&device) {
                // The hardware may still be in use: make sure it is free before anything else.
                task.failures.fetch_add(1, Ordering::Relaxed);
                let task = self.start_task(driver, &device, order, task.failures, true);
                tasks.insert(device, task);
            } else {
                self.give_up(&device, &DeviceError::Permanent(problem));
                given_up.insert(device);
            }
        }
    }

    fn give_up(&self, device: &DeviceId, error: &DeviceError) {
        tracing::warn!(%device, %error, "the light cannot be used as configured");
        self.shared
            .report_state(device, LinkState::Failed(error.to_string()));
        self.shared.abandon_power(device);
    }

    /// Ends every task before `deadline`. A device whose task breaks down is released by a new
    /// one, like during normal operation; what stays reserved is reported by the scheduler.
    async fn release_all(
        &self,
        driver: &Arc<dyn DeviceDriver>,
        mut tasks: HashMap<DeviceId, DeviceTask>,
        deadline: Instant,
    ) {
        let shared = &self.shared;
        for (device, task) in &tasks {
            shared.set_releasing(device, true);
            task.order.send_replace(Order::Quit);
        }
        let mut recovered: HashSet<DeviceId> = HashSet::new();
        loop {
            for (device, task) in take_finished(&mut tasks) {
                let problem = match task.handle.await {
                    Ok(TaskEnd::Released | TaskEnd::GaveUp(_)) => {
                        shared.report_state(&device, LinkState::Disconnected);
                        continue;
                    }
                    Ok(TaskEnd::Unreleased(problem)) => problem,
                    Err(error) => {
                        let problem = failure(error);
                        tracing::error!(%device, %problem, "the device task broke down while stopping");
                        if !shared.is_reserved_by(&device) {
                            shared.report_state(&device, LinkState::Disconnected);
                            continue;
                        }
                        if recovered.insert(device.clone()) {
                            let task = self.start_task(driver, &device, Order::Quit, task.failures, true);
                            tasks.insert(device, task);
                            continue;
                        }
                        problem
                    }
                };
                tracing::error!(%device, %problem, "the light was not released");
                shared.set_problem(&device, &problem);
            }
            if tasks.is_empty() {
                return;
            }
            tokio::select! {
                () = shared.changed(&self.id) => {}
                () = sleep_until(deadline) => break,
            }
        }
        for (device, task) in tasks {
            task.handle.abort();
            tracing::error!(%device, "the light was not released in time");
            shared.set_problem(&device, "the driver did not release it in time");
        }
    }
}

fn take_finished(tasks: &mut HashMap<DeviceId, DeviceTask>) -> Vec<(DeviceId, DeviceTask)> {
    tasks.extract_if(|_, task| task.handle.is_finished()).collect()
}
