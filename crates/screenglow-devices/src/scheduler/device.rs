//! The life of one device on its driver's thread: reserve, connect, feed, release.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::Poll;
use std::time::Duration;

use screenglow_core::color::Rgb8;
use screenglow_core::engine::backend::{LinkState, LinkStatus, OutputFrame};
use screenglow_core::model::{DeviceId, MAX_LIGHT_POINTS};
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::lane::panic_text;
use super::power::{Power, PowerProgress};
use super::state::Shared;
use crate::api::{
    ConnectionHealth, DeviceCapabilities, DeviceConnection, DeviceDriver, DeviceError, Endpoint,
    FrameOutcome, PowerControl,
};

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

/// What the manager wants from a device task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Order {
    /// Keep the device connected and fed.
    Run,
    /// Release the device and end, however long the release takes.
    Release,
    /// Release the device now; end even if that cannot be confirmed.
    Quit,
}

/// How a device task ended.
#[derive(Debug)]
pub(super) enum TaskEnd {
    /// The device is free.
    Released,
    /// The device is free, and connecting again cannot help.
    GaveUp(DeviceError),
    /// The device may still be in use and stays reserved; only after [`Order::Quit`].
    Unreleased(String),
}

/// What a device task works with.
#[derive(Debug)]
pub(super) struct Context {
    pub(super) shared: Arc<Shared>,
    pub(super) driver: Arc<dyn DeviceDriver>,
    pub(super) device: DeviceId,
    /// Failed attempts and broken sessions since the last stable one.
    pub(super) failures: Arc<AtomicU32>,
}

/// The pause after the given number of failures: 0.6 s, doubling to 5 s.
fn retry_pause(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(8);
    (RETRY_INITIAL * 2_u32.pow(doublings)).min(RETRY_MAX)
}

/// Resolves once the manager gives an order that `matches` (or is gone).
async fn ordered(orders: &mut watch::Receiver<Order>, matches: fn(Order) -> bool) {
    let _done = orders.wait_for(|order| matches(*order)).await;
}

/// Resolves once the device is no longer wanted.
async fn stopped(orders: &mut watch::Receiver<Order>) {
    ordered(orders, |order| order != Order::Run).await;
}

/// Reserves the device's hardware, operates it until told to stop, and frees it once the driver
/// confirmed the release. `recover` continues with a reservation whose task broke down.
pub(super) async fn operate(context: Context, mut orders: watch::Receiver<Order>, recover: bool) -> TaskEnd {
    if !recover {
        let endpoint = match context.driver.endpoint(&context.device) {
            Ok(endpoint) => endpoint,
            Err(error) => return TaskEnd::GaveUp(error),
        };
        if !context.reserve(&endpoint, &mut orders).await {
            return TaskEnd::Released;
        }
    }
    let end = context.operate_reserved(&mut orders, recover).await;
    // Left out on purpose when this panics: the reservation then outlives the task.
    if !matches!(end, TaskEnd::Unreleased(_)) {
        context.shared.free(&context.device);
    }
    end
}

impl Context {
    /// Waits until nobody else uses the hardware. Returns false if the device is no longer wanted.
    async fn reserve(&self, endpoint: &Endpoint, orders: &mut watch::Receiver<Order>) -> bool {
        let Self { shared, device, .. } = self;
        let waker = shared.waker(device);
        loop {
            if *orders.borrow() != Order::Run {
                return false;
            }
            let freed = shared.freed.notified();
            tokio::pin!(freed);
            // Registered before looking, so a release in between is not missed.
            freed.as_mut().enable();
            match shared.reserve(endpoint, device) {
                Ok(()) => return true,
                Err(user) if user.releasing => shared.report_state(device, LinkState::Waiting),
                Err(user) => {
                    let reason = format!("Already controlled as {}", user.owner);
                    shared.report_state(device, LinkState::Failed(reason));
                    shared.abandon_power(device);
                }
            }
            tokio::select! {
                () = freed => {}
                () = waker.notified() => {}
                () = stopped(orders) => return false,
            }
        }
    }

    async fn operate_reserved(&self, orders: &mut watch::Receiver<Order>, recover: bool) -> TaskEnd {
        let Self {
            shared,
            driver,
            device,
            failures,
        } = self;
        let waker = shared.waker(device);
        let found = || shared.report_state(device, LinkState::Connecting);
        if recover {
            if let Err(problem) = self.release(orders, None).await {
                return TaskEnd::Unreleased(problem);
            }
            self.pause(orders).await;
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
                    let failure = self.session(connection.as_mut(), orders, &waker).await;
                    shared.stop_power(device);
                    let closed = match timeout(shared.limits.release, connection.close()).await {
                        Ok(Ok(())) => Ok(()),
                        Ok(Err(error)) => Err(error.to_string()),
                        Err(_) => Err("closing the connection took too long".to_owned()),
                    };
                    let released = match closed {
                        Ok(()) => Ok(()),
                        Err(problem) => self.release(orders, Some(problem)).await,
                    };
                    (failure, released)
                }
                Some(Err(failure)) => (Some(failure), self.release(orders, None).await),
                None => (None, self.release(orders, None).await),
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
            failures.fetch_add(1, Ordering::Relaxed);
            self.pause(orders).await;
        }
    }

    /// Waits before the next attempt, unless the device is no longer wanted.
    async fn pause(&self, orders: &mut watch::Receiver<Order>) {
        tokio::select! {
            () = sleep(retry_pause(self.failures.load(Ordering::Relaxed))) => {}
            () = stopped(orders) => {}
        }
    }

    /// Feeds an open connection until it fails or the device is no longer wanted (`None`).
    async fn session(
        &self,
        connection: &mut dyn DeviceConnection,
        orders: &mut watch::Receiver<Order>,
        waker: &Notify,
    ) -> Option<DeviceError> {
        let mut initialized = None;
        let failure = tokio::select! {
            Err(failure) = async {
                self.initialize(connection).await?;
                initialized = Some(Instant::now());
                self.send_latest(connection, waker).await
            } => Some(failure),
            () = stopped(orders) => None,
        };
        // Opening a connection proves little: only a session that was initialized and then
        // lasted starts the retry pauses over.
        if initialized.is_some_and(|since| since.elapsed() >= self.shared.limits.stable_session) {
            self.failures.store(0, Ordering::Relaxed);
        }
        failure
    }

    /// Waits until the driver confirms that nothing uses the device any more, asking again after
    /// growing pauses. Only [`Order::Quit`] ends this without a confirmation, after one last try.
    async fn release(
        &self,
        orders: &mut watch::Receiver<Order>,
        mut problem: Option<String>,
    ) -> Result<(), String> {
        let Self {
            shared,
            driver,
            device,
            ..
        } = self;
        let mut pause = RECOVERY_INITIAL;
        loop {
            if let Some(problem) = &problem {
                tracing::warn!(%device, %problem, "the light is kept reserved until it is released");
                shared.set_problem(device, problem);
            }
            let quitting = *orders.borrow() == Order::Quit;
            let release = caught(async { driver.release(device).await });
            let failed = match timeout(shared.limits.release, release).await {
                Ok(Ok(Ok(()))) => return Ok(()),
                Ok(Ok(Err(error))) => error.to_string(),
                // Like any other failure. Ending the task instead would repeat it at once.
                Ok(Err(panic)) => panic,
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

    /// Prepares a new session, without changing what the device shows.
    async fn initialize(&self, connection: &mut dyn DeviceConnection) -> Result<(), DeviceError> {
        match connection.initialize().await {
            Ok(()) | Err(DeviceError::Unsupported(_)) => {}
            Err(error) => return Err(error),
        }
        let keep_off = mailbox(&self.shared, &self.device)
            .power
            .is_some_and(|power| power.confirmed_off())
            && connection.capabilities().power_control == PowerControl::Absolute;
        if keep_off && connection.power() == Some(true) {
            tracing::info!(device = %self.device, "the light came back on; switching it off again");
            match timeout(self.shared.limits.power_command, connection.set_power(false)).await {
                Ok(Ok(_) | Err(DeviceError::Unsupported(_))) => {}
                Ok(Err(error)) => return Err(error),
                Err(_) => return Err(power_timeout()),
            }
        }
        Ok(())
    }

    /// Carries out a due power command. An error ends the connection; what that means for the
    /// command depends on whether it can be repeated safely.
    async fn carry_out(
        &self,
        connection: &mut dyn DeviceConnection,
        power: Power,
    ) -> Result<(), DeviceError> {
        let Self { shared, device, .. } = self;
        let started = Instant::now();
        let control = connection.capabilities().power_control;
        let progress = if power.sent && connection.power() == Some(power.on) {
            // Only the answer to the earlier attempt was lost: the new session read the result.
            PowerProgress::Confirmed
        } else if control == PowerControl::None {
            PowerProgress::Unsupported
        } else if control == PowerControl::NotRepeatable && power.sent {
            PowerProgress::Unconfirmed
        } else {
            shared.start_power(device, power.revision);
            match timeout(shared.limits.power_command, connection.set_power(power.on)).await {
                Ok(Ok(state)) if state == Some(power.on) => PowerProgress::Confirmed,
                Ok(Ok(_)) => PowerProgress::Unconfirmed,
                Ok(Err(DeviceError::Unsupported(_))) => PowerProgress::Unsupported,
                // The outcome is unknown, so the request stays open for the next connection.
                Ok(Err(error)) => return Err(error),
                Err(_) => return Err(power_timeout()),
            }
        };
        tracing::info!(%device, on = power.on, ?progress,
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0, "power request finished");
        shared.finish_power(device, power.revision, progress);
        Ok(())
    }

    /// Offers the newest frame whenever the device's rate gate allows it; ends only with an
    /// error.
    #[expect(
        clippy::too_many_lines,
        reason = "one loop mirrors the reference scheduler step by step"
    )]
    async fn send_latest(
        &self,
        connection: &mut dyn DeviceConnection,
        waker: &Notify,
    ) -> Result<Infallible, DeviceError> {
        let Self { shared, device, .. } = self;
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
            if let Some(power) = power.filter(|power| power.is_due(Instant::now())) {
                self.carry_out(connection, power).await?;
                // The device may have lost its picture, or be ready for one it refused before.
                shown = None;
                refusal = None;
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
                        wait_ms =
                            queued.map_or(0.0, |queued| now.duration_since(queued).as_secs_f64() * 1000.0);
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
}

/// Runs a driver's future to its end, or to its panic, which becomes an error text.
async fn caught<T>(future: impl Future<Output = T>) -> Result<T, String> {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|context| {
        catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(context))).map_or_else(
            |payload| Poll::Ready(Err(panic_text(payload.as_ref()))),
            |poll| poll.map(Ok),
        )
    })
    .await
}

fn power_timeout() -> DeviceError {
    DeviceError::Communication("the power command took too long".to_owned())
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

/// The frame the device refused last, and what it was capable of then.
struct Refusal {
    colors: Arc<[Rgb8]>,
    capabilities: DeviceCapabilities,
    reason: String,
}

/// Waits for a time, but wakes early for a new frame, a power request or a lost connection.
async fn continue_after(waker: &Notify, time: Instant, health: &mut ConnectionHealth) {
    tokio::select! {
        () = waker.notified() => {}
        () = sleep_until(time) => {}
        () = health.lost() => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_pauses_double_up_to_their_limit() {
        let pauses: Vec<u128> = [1, 2, 3, 4, 5, 100, u32::MAX]
            .into_iter()
            .map(|failures| retry_pause(failures).as_millis())
            .collect();
        assert_eq!(pauses, [600, 1200, 2400, 4800, 5000, 5000, 5000]);
    }
}
