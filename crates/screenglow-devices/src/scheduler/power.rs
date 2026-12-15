//! Power requests: the wish that lasts and the command that carries it out.

use std::time::Duration;

use tokio::time::Instant;

/// Outcome of an explicit power request, independent of the current link state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PowerProgress {
    /// The command waits for the device or is being carried out.
    #[default]
    Pending,
    /// The device reported the requested state.
    Confirmed,
    /// The command was sent, but whether it took effect is unknown.
    Unconfirmed,
    /// The command was never sent: the device could not be used in time, and it will not be
    /// sent later either.
    NotSent,
    /// The device has no power control. Frames still follow the request: a light switched
    /// "off" keeps its last color until it is switched on again.
    Unsupported,
}

/// The power wish of one device and the command that carries it out.
///
/// The wish lasts: a device the user switched off gets no frames until it is switched on. The
/// command does not: it is first sent before its deadline or never.
#[derive(Debug, Clone, Copy)]
pub(super) struct Power {
    pub(super) on: bool,
    pub(super) revision: u64,
    pub(super) requested: Instant,
    /// `None` for a wish restored from an earlier session, which has no command.
    deadline: Option<Instant>,
    /// Whether the driver was asked to send the command, so it may have taken effect.
    pub(super) sent: bool,
    /// While the driver works on the command. Time-limited, so nothing has to reset it.
    running_until: Option<Instant>,
    progress: PowerProgress,
}

impl Power {
    /// A request the user has just made; it replaces any older one.
    pub(super) fn request(on: bool, revision: u64, now: Instant, window: Duration) -> Self {
        Self {
            deadline: Some(now + window),
            ..Self::remembered(on, revision, now)
        }
    }

    /// A wish without a command.
    pub(super) fn remembered(on: bool, revision: u64, now: Instant) -> Self {
        Self {
            on,
            revision,
            requested: now,
            deadline: None,
            sent: false,
            running_until: None,
            progress: PowerProgress::Pending,
        }
    }

    pub(super) fn is_request(&self) -> bool {
        self.deadline.is_some()
    }

    /// Whether the command may still be sent.
    pub(super) fn is_due(&self, now: Instant) -> bool {
        self.progress == PowerProgress::Pending && self.deadline.is_some_and(|deadline| now < deadline)
    }

    /// Whether the command needs a connection: it may be sent, or the driver works on it. A
    /// command that started in time may finish after its deadline.
    pub(super) fn needs_connection(&self, now: Instant) -> bool {
        self.is_due(now) || self.is_running(now)
    }

    fn is_running(&self, now: Instant) -> bool {
        self.progress == PowerProgress::Pending && self.running_until.is_some_and(|until| now < until)
    }

    pub(super) fn start(&mut self, now: Instant, limit: Duration) {
        self.sent = true;
        self.running_until = Some(now + limit);
    }

    /// The driver no longer works on the command, without a result.
    pub(super) fn stop(&mut self) {
        self.running_until = None;
    }

    pub(super) fn finish(&mut self, progress: PowerProgress) {
        self.running_until = None;
        self.progress = progress;
    }

    /// The command will not be sent (again).
    pub(super) fn abandon(&mut self) {
        if self.progress == PowerProgress::Pending {
            self.finish(self.unfinished());
        }
    }

    fn unfinished(&self) -> PowerProgress {
        if self.sent {
            PowerProgress::Unconfirmed
        } else {
            PowerProgress::NotSent
        }
    }

    pub(super) fn progress(&self, now: Instant) -> PowerProgress {
        if self.progress == PowerProgress::Pending && !self.needs_connection(now) {
            self.unfinished()
        } else {
            self.progress
        }
    }

    pub(super) fn confirmed_off(&self) -> bool {
        !self.on && self.progress == PowerProgress::Confirmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Duration = Duration::from_secs(8);

    #[test]
    fn a_command_is_sent_in_time_or_never_and_its_outcome_is_never_guessed() {
        let now = Instant::now();
        let late = now + WINDOW;
        let mut power = Power::request(false, 1, now, WINDOW);
        assert!(power.is_due(now) && !power.is_due(late));
        assert_eq!(power.progress(now), PowerProgress::Pending);
        assert_eq!(power.progress(late), PowerProgress::NotSent);

        // Sent just before the deadline: it may finish afterwards.
        let start = late - Duration::from_millis(1);
        power.start(start, Duration::from_secs(10));
        assert!(power.needs_connection(late + Duration::from_secs(5)));
        assert_eq!(
            power.progress(late + Duration::from_secs(5)),
            PowerProgress::Pending
        );
        // The connection broke meanwhile, so the outcome is unknown, not "not sent".
        power.stop();
        assert_eq!(power.progress(start), PowerProgress::Pending);
        assert_eq!(power.progress(late), PowerProgress::Unconfirmed);
        power.finish(PowerProgress::Confirmed);
        assert_eq!(power.progress(late), PowerProgress::Confirmed);
        assert!(power.confirmed_off());
    }

    #[test]
    fn a_remembered_wish_has_no_command() {
        let now = Instant::now();
        let power = Power::remembered(false, 0, now);
        assert!(!power.is_request() && !power.needs_connection(now) && !power.confirmed_off());
    }
}
