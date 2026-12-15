//! Searches for devices, and the coordinator that runs them.
//!
//! The coordinator has a thread of its own and never runs driver code, so no driver can stop
//! it. It asks one driver after another to search and waits for each only for a limited time.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use screenglow_core::engine::backend::LinkState;
use screenglow_core::model::{DeviceId, DriverId};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle as TaskHandle;
use tokio::time::{sleep, timeout};

use super::state::Shared;
use crate::api::{DeviceCandidate, DeviceDriver, DeviceError};

/// Time a driver is asked to search for.
const SCAN_DURATION: Duration = Duration::from_secs(6);

/// What a driver found; `None` if it cannot search.
type Found = Option<Result<Vec<DeviceCandidate>, DeviceError>>;

/// A search for one driver thread. Dropping the receiver of `reply` cancels it.
#[derive(Debug)]
pub(super) struct SearchOrder {
    known: Vec<DeviceId>,
    reply: oneshot::Sender<Found>,
}

/// How the coordinator reaches one driver thread.
#[derive(Debug)]
pub(super) struct SearchLink {
    pub(super) driver: DriverId,
    pub(super) name: &'static str,
    pub(super) orders: mpsc::UnboundedSender<SearchOrder>,
    /// Set while the driver has a search that has not ended, even a cancelled one.
    pub(super) busy: Arc<AtomicBool>,
}

/// Clears the flag of a search however it ends.
struct Busy(Arc<AtomicBool>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Runs on the driver's thread: names the endpoints of known devices, then searches.
pub(super) fn start_search(
    shared: &Arc<Shared>,
    driver: &Arc<dyn DeviceDriver>,
    id: &DriverId,
    busy: &Arc<AtomicBool>,
    order: SearchOrder,
) -> TaskHandle<()> {
    let (shared, driver, id, busy) = (
        Arc::clone(shared),
        Arc::clone(driver),
        id.clone(),
        Busy(Arc::clone(busy)),
    );
    tokio::spawn(async move {
        let _busy = busy;
        let SearchOrder { known, mut reply } = order;
        if reply.is_closed() {
            return;
        }
        let name = |device: &DeviceId| {
            let endpoint = driver.endpoint(device).ok()?;
            shared.state().endpoints.insert(device.clone(), endpoint);
            Some(())
        };
        for device in known.iter().filter(|device| device.driver == id) {
            let _unusable = name(device);
        }
        let search = async {
            let found = driver.discover(SCAN_DURATION)?.await;
            Some(found.map(|mut found| {
                found.retain(|candidate| {
                    let usable = candidate.device.driver == id && name(&candidate.device).is_some();
                    if !usable {
                        tracing::warn!(driver = %id, device = %candidate.device, "ignoring a candidate its driver cannot use");
                    }
                    usable
                });
                found
            }))
        };
        let found = tokio::select! {
            found = search => found,
            // The coordinator stopped waiting; dropping the search cancels it.
            () = reply.closed() => return,
        };
        let _unwanted = reply.send(found);
    })
}

/// Serves search requests and devices whose driver is not registered.
pub(super) async fn coordinate(shared: Arc<Shared>, links: Vec<SearchLink>) {
    let links = Arc::new(links);
    let mut unknown: HashSet<DeviceId> = HashSet::new();
    let mut search: Option<TaskHandle<()>> = None;
    while let Some(active) = shared.active_devices(None) {
        for device in unknown.difference(&active) {
            shared.report_state(device, LinkState::Disconnected);
        }
        for device in &active {
            if !unknown.contains(device) {
                tracing::warn!(%device, "no driver for this light");
                let reason = format!(
                    "This version has no driver {:?} for this light",
                    device.driver.as_str()
                );
                shared.report_state(device, LinkState::Failed(reason));
            }
            shared.abandon_power(device);
        }
        unknown = active;
        if search.as_ref().is_none_or(TaskHandle::is_finished) {
            let request = shared.state().scan_request.take();
            search =
                request.map(|known| tokio::spawn(search_all(Arc::clone(&shared), Arc::clone(&links), known)));
        }
        tokio::select! {
            () = shared.coordinator.notified() => {}
            () = sleep(Duration::from_secs(1)) => {}
        }
    }
    if let Some(search) = search {
        search.abort();
    }
}

/// Asks every driver to search, one after another. A driver that does not answer in time is
/// reported and skipped; what the others found is kept.
async fn search_all(shared: Arc<Shared>, links: Arc<Vec<SearchLink>>, known: Vec<DeviceId>) {
    // The candidates of the last search stay selectable until new ones replace them, so what their
    // drivers said about their identity stays as well.
    "Scanning…".clone_into(&mut shared.state().scan.message);
    let mut searched = 0_usize;
    let mut devices = Vec::new();
    let mut errors = Vec::new();
    for link in links.iter() {
        let found = match ask(&shared, link, known.clone()).await {
            Ok(None) => continue,
            Ok(Some(found)) => found.map_err(|error| error.to_string()),
            Err(problem) => Err(problem.to_owned()),
        };
        searched += 1;
        match found {
            Ok(found) => {
                devices.extend(found);
                // Shown at once: a later driver may take its full time to fail.
                shared.state().scan.devices.clone_from(&devices);
            }
            Err(error) => {
                tracing::warn!(driver = %link.driver, %error, "searching for lights");
                errors.push((link.name, error));
            }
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
    shared.state().scan = super::ScanResults { message, devices };
    shared.coordinator.notify_one();
}

async fn ask(shared: &Shared, link: &SearchLink, known: Vec<DeviceId>) -> Result<Found, &'static str> {
    // At most one search per driver exists, so a stuck driver cannot collect them.
    if link.busy.swap(true, Ordering::AcqRel) {
        return Err("the previous search has not stopped yet");
    }
    let (reply, answer) = oneshot::channel();
    if link.orders.send(SearchOrder { known, reply }).is_err() {
        return Err("the driver has stopped");
    }
    match timeout(shared.limits.discovery, answer).await {
        Ok(Ok(found)) => Ok(found),
        Ok(Err(_)) => Err("the driver failed while searching"),
        Err(_) => Err("the search did not finish in time"),
    }
}
