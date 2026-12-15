//! Automatic power: the lamps in the room are switched together with ScreenGlow, if the user asked
//! for it ([`PowerSettings`]).
//!
//! # Which wish counts
//!
//! An enabled option is the user's consent to exactly one kind of automatic request, and such a
//! request counts as much as one made by hand. The latest request decides:
//!
//! - an automatic "on" also switches on a light the user switched off earlier, and ends its
//!   remembered "off";
//! - a light the user switches by hand afterwards stays that way until the next automatic request;
//! - an automatic "off" is not remembered for the next start. It belongs to the lighting or to this
//!   session, not to the light. A remembered "off" the user made stays remembered.
//!
//! # How it is carried out
//!
//! Always through the power requests of the scheduler: absolute states, carried out within a time
//! limit or dropped, and confirmed only if the light said so. Only the request at start is made
//! again, because a light may not be reachable yet when ScreenGlow starts ([`StartupPower`]).
//!
//! [`PowerSettings`]: screenglow_core::model::PowerSettings

use std::time::{Duration, Instant};

use screenglow_core::engine::backend::DeviceOutput as _;
use screenglow_core::model::{DeviceId, Room};
use screenglow_devices::{PowerProgress, SchedulerHandle};

/// How long lights are looked for after the start while nothing else connects to them.
const STARTUP_SEARCH: Duration = Duration::from_mins(2);
/// Shortest pause between two requests to the same light at start.
const STARTUP_PAUSE: Duration = Duration::from_secs(5);
/// How long a request may take from the interface through the engine to the scheduler.
pub(crate) const HANDOVER: Duration = Duration::from_secs(2);
/// Longest wait for the lights at exit. It equals the time in which the scheduler may start a power
/// command, so nothing would be sent any more after it. Closing the connections follows with its own limits.
const EXIT_LIMIT: Duration = Duration::from_secs(8);
const EXIT_STEP: Duration = Duration::from_millis(20);

/// The lamps automatic power applies to: real hardware placed in the room. Emulated lights, lights
/// that were only found by a search and unconfirmed imports are left alone.
pub(crate) fn lamps(room: &Room) -> Vec<DeviceId> {
    let mut devices: Vec<DeviceId> = room
        .lights
        .iter()
        .filter_map(|light| light.device.as_ref())
        .filter(|device| device.is_physical())
        .cloned()
        .collect();
    devices.sort();
    devices.dedup();
    devices
}

/// The latest power request for several lamps, for the tray menu and messages.
#[derive(Debug, Clone)]
pub(crate) struct PowerReport {
    pub(crate) on: bool,
    pub(crate) devices: Vec<DeviceId>,
    pub(crate) since: Instant,
    /// Tell the user if something did not work: nobody watches an automatic request.
    pub(crate) announce: bool,
}

/// What became of the lamps of a [`PowerReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct PowerCount {
    pub(crate) pending: usize,
    pub(crate) confirmed: usize,
    /// Not reached, without an answer, or without power control.
    pub(crate) unconfirmed: usize,
}

impl PowerReport {
    pub(crate) fn count(&self, progress: impl Fn(&DeviceId) -> Option<PowerProgress>) -> PowerCount {
        let mut count = PowerCount::default();
        for device in &self.devices {
            match progress(device) {
                Some(PowerProgress::Confirmed) => count.confirmed += 1,
                Some(PowerProgress::Pending) => count.pending += 1,
                None if self.since.elapsed() < HANDOVER => count.pending += 1,
                _ => count.unconfirmed += 1,
            }
        }
        count
    }
}

/// The "on" at start, kept open for each lamp until it was delivered.
///
/// A single request is dropped if its lamp cannot be reached within seconds, which is normal while a
/// desktop and its Bluetooth adapter are still starting. The request is therefore made again when the
/// lamp answers. While the lighting is stopped nothing connects to the lamps, so for the first
/// minutes the requests themselves look for them.
#[derive(Debug, Default)]
pub(crate) struct StartupPower {
    /// Lamps that were not reached yet, and when they were last asked.
    waiting: Vec<(DeviceId, Instant)>,
    search_until: Option<Instant>,
}

impl StartupPower {
    /// Starts waiting for lamps that were asked at `now` for the first time.
    pub(crate) fn begin(devices: &[DeviceId], now: Instant) -> Self {
        Self {
            waiting: devices.iter().map(|device| (device.clone(), now)).collect(),
            search_until: Some(now + STARTUP_SEARCH),
        }
    }

    /// Another power request for `devices` replaces the one made at start.
    pub(crate) fn forget(&mut self, devices: &[DeviceId]) {
        self.waiting.retain(|(device, _)| !devices.contains(device));
    }

    /// Stops waiting for lamps that are no longer in the room.
    pub(crate) fn keep_only(&mut self, room: &Room) {
        if !self.waiting.is_empty() {
            let devices = lamps(room);
            self.waiting.retain(|(device, _)| devices.contains(device));
        }
    }

    pub(crate) fn is_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// The lamps to ask again now. `progress` reports the request made since the given time.
    pub(crate) fn due(
        &mut self,
        now: Instant,
        lighting: bool,
        progress: impl Fn(&DeviceId, Instant) -> Option<PowerProgress>,
        connected: impl Fn(&DeviceId) -> bool,
    ) -> Vec<DeviceId> {
        let searching = !lighting && self.search_until.is_some_and(|until| now < until);
        let mut due = Vec::new();
        self.waiting.retain_mut(|(device, asked)| {
            match progress(device, *asked) {
                Some(PowerProgress::Pending) => true,
                // Not handed over yet, or replaced by a request for the other state.
                None => now.duration_since(*asked) < HANDOVER,
                Some(PowerProgress::NotSent) => {
                    let rested = now.duration_since(*asked) >= STARTUP_PAUSE;
                    if rested && (searching || connected(device)) {
                        *asked = now;
                        due.push(device.clone());
                    }
                    true
                }
                // Delivered. What the lamp made of it is not repeated.
                Some(PowerProgress::Confirmed | PowerProgress::Unconfirmed | PowerProgress::Unsupported) => {
                    false
                }
            }
        });
        due
    }

    /// When to look again without any other event; `None` if only a connection can change something.
    pub(crate) fn next_check(&self, now: Instant, lighting: bool) -> Option<Duration> {
        let searching = !lighting && self.search_until.is_some_and(|until| now < until);
        let outstanding = self
            .waiting
            .iter()
            .any(|(_, asked)| now.duration_since(*asked) < EXIT_LIMIT + HANDOVER);
        (!self.waiting.is_empty() && (searching || outstanding)).then_some(Duration::from_millis(500))
    }

    #[cfg(test)]
    pub(crate) fn is_waiting_for(&self, device: &DeviceId) -> bool {
        self.waiting.iter().any(|(waiting, _)| waiting == device)
    }
}

/// The "off" at exit. Requested while the connections are still open, so that they are used for it
/// and closed only afterwards.
#[derive(Debug)]
pub(crate) struct ExitPower {
    handle: SchedulerHandle,
    devices: Vec<DeviceId>,
    since: Instant,
}

impl ExitPower {
    pub(crate) fn request(handle: SchedulerHandle, devices: Vec<DeviceId>) -> Self {
        let since = Instant::now();
        for device in &devices {
            handle.set_power(device, false);
        }
        Self {
            handle,
            devices,
            since,
        }
    }

    /// Waits, at most [`EXIT_LIMIT`], until every lamp confirmed or failed. Call this after the engine
    /// stopped: it may have carried out an older request for "on" in the meantime.
    pub(crate) fn finish(self) -> PowerCount {
        let progress = |device: &DeviceId| self.handle.power_progress(device, false, self.since);
        for device in &self.devices {
            if progress(device).is_none() {
                self.handle.set_power(device, false);
            }
        }
        let report = PowerReport {
            on: false,
            devices: self.devices.clone(),
            since: self.since,
            announce: false,
        };
        let deadline = self.since + EXIT_LIMIT;
        while report.count(progress).pending > 0 && Instant::now() < deadline {
            std::thread::sleep(EXIT_STEP);
        }
        for device in &self.devices {
            match progress(device) {
                Some(PowerProgress::Confirmed) => tracing::info!(%device, "switched off at exit"),
                outcome => {
                    tracing::warn!(%device, ?outcome, "the light did not confirm that it is off");
                }
            }
        }
        report.count(progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use screenglow_core::model::{Light, Transport};

    fn lamp(name: &str) -> DeviceId {
        DeviceId::new(Transport::Ble, name)
    }

    #[test]
    fn only_real_lamps_in_the_room_take_part_once_each() {
        let mut room = Room::default();
        let mut add = |id: &str, device: Option<DeviceId>| {
            let mut light = Light::new(id, id, 1.0, 1.0);
            light.device = device;
            room.lights.push(light);
        };
        add("b", Some(lamp("02:00:00:00:00:0B")));
        add("a", Some(lamp("02:00:00:00:00:0A")));
        add("again", Some(lamp("02:00:00:00:00:0A")));
        add("emulated", Some(DeviceId::new(Transport::Simulated, "sim-1")));
        add(
            "imported",
            Some(DeviceId::new(
                Transport::from("imported-wifi".to_owned()),
                "192.0.2.1",
            )),
        );
        add("virtual", None);
        assert_eq!(
            lamps(&room),
            [lamp("02:00:00:00:00:0A"), lamp("02:00:00:00:00:0B")]
        );
    }

    #[test]
    fn a_lamp_that_appears_late_is_asked_again_until_it_was_reached() {
        use PowerProgress::{Confirmed, NotSent, Pending};
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let device = lamp("late");
        let mut power = StartupPower::begin(std::slice::from_ref(&device), start);
        let due = |power: &mut StartupPower, now, lighting, progress, connected| {
            power.due(now, lighting, |_, _| progress, |_| connected)
        };
        assert!(due(&mut power, at(1), false, Some(Pending), false).is_empty());
        let again = due(&mut power, at(8), false, Some(NotSent), false);
        assert_eq!(again, std::slice::from_ref(&device));
        // Refused at once, for example without Bluetooth: no more than one request per pause.
        assert!(due(&mut power, at(9), false, Some(NotSent), false).is_empty());
        assert_eq!(due(&mut power, at(13), false, Some(NotSent), false).len(), 1);
        // Later nothing is searched any more, but a connection made for the lighting is used.
        assert!(due(&mut power, at(600), false, Some(NotSent), false).is_empty());
        assert!(due(&mut power, at(600), true, Some(NotSent), false).is_empty());
        assert_eq!(due(&mut power, at(601), true, Some(NotSent), true).len(), 1);
        assert!(due(&mut power, at(602), true, Some(Confirmed), true).is_empty());
        assert!(!power.is_waiting_for(&device));
    }

    #[test]
    fn a_delivered_request_is_never_repeated() {
        for outcome in [
            PowerProgress::Confirmed,
            PowerProgress::Unconfirmed,
            PowerProgress::Unsupported,
        ] {
            let start = Instant::now();
            let mut power = StartupPower::begin(&[lamp("a")], start);
            let later = start + Duration::from_mins(1);
            assert!(power.due(later, false, |_, _| Some(outcome), |_| true).is_empty());
            assert!(!power.is_waiting_for(&lamp("a")), "{outcome:?}");
        }
    }

    #[test]
    fn a_later_request_replaces_the_one_made_at_start() {
        let start = Instant::now();
        let mut power = StartupPower::begin(&[lamp("a"), lamp("b")], start);
        power.forget(&[lamp("a")]);
        assert!(!power.is_waiting_for(&lamp("a")) && power.is_waiting_for(&lamp("b")));
        // Replaced by "off" somewhere else: the scheduler no longer knows this "on".
        let later = start + Duration::from_secs(3);
        assert!(power.due(later, false, |_, _| None, |_| true).is_empty());
        assert!(!power.is_waiting_for(&lamp("b")));
    }

    #[test]
    fn nothing_is_polled_when_only_a_connection_can_help() {
        let start = Instant::now();
        let power = StartupPower::begin(&[lamp("a")], start);
        assert!(
            power.next_check(start, true).is_some(),
            "the first request is open"
        );
        let later = start + Duration::from_secs(30);
        assert!(power.next_check(later, false).is_some(), "still searching");
        assert!(power.next_check(later, true).is_none());
        assert!(power.next_check(start + Duration::from_mins(10), false).is_none());
        assert!(StartupPower::default().next_check(start, false).is_none());
    }
}
