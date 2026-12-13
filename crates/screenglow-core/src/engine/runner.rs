//! Hosts an [`Engine`] on its own thread.
//!
//! The user interface hands over settings and its visibility as latest-state slots, so a
//! fast drag never queues stale snapshots, and sends discrete commands through a small
//! bounded queue. The engine thread sleeps until its next deadline or until a message
//! arrives; with nothing due it blocks without a timeout.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::engine::{Command, Engine, EngineView, Presence};
use crate::model::Settings;

const COMMAND_CAPACITY: usize = 64;
const EVENT_CAPACITY: usize = 48;

/// The engine cannot accept another queued command yet.
#[derive(Debug, thiserror::Error)]
#[error("The engine command queue is full. Try again.")]
pub struct QueueFull;

#[derive(Debug, Default)]
struct Inbox {
    settings: Option<Arc<Settings>>,
    presence: Option<Presence>,
    commands: VecDeque<Command>,
    game_changed: bool,
    shutdown: bool,
}

impl Inbox {
    fn enqueue(&mut self, command: Command) -> Result<(), QueueFull> {
        if self.commands.len() >= COMMAND_CAPACITY
            || (matches!(command, Command::EmitEvent(_)) && self.commands.len() >= EVENT_CAPACITY)
        {
            return Err(QueueFull);
        }
        self.commands.push_back(command);
        Ok(())
    }

    fn has_work(&self) -> bool {
        self.settings.is_some()
            || self.presence.is_some()
            || !self.commands.is_empty()
            || self.game_changed
            || self.shutdown
    }
}

#[derive(Debug, Default)]
struct Shared {
    inbox: Mutex<Inbox>,
    wake: Condvar,
    view: Mutex<EngineView>,
}

impl Shared {
    fn inbox(&self) -> MutexGuard<'_, Inbox> {
        self.inbox.lock().expect("engine inbox lock poisoned")
    }
}

/// Control of an engine running on its own thread.
///
/// Prefer [`EngineHandle::shutdown`]. Dropping the handle also stops the engine and waits for
/// it to release capture and audio resources, so the thread is never left running.
#[derive(Debug)]
pub struct EngineHandle {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<Engine>();
    assert_send::<EngineHandle>();
};

impl EngineHandle {
    /// Starts `engine` on a new thread.
    ///
    /// `origin` is the instant the engine's time zero refers to. `notify` is called after
    /// the view changed, typically to request a user-interface repaint.
    pub fn spawn(mut engine: Engine, origin: Instant, notify: Box<dyn Fn() + Send>) -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("screenglow-engine".to_owned())
            .spawn(move || run(&mut engine, &worker, origin, notify.as_ref()))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Replaces the settings snapshot (latest wins).
    pub fn update_settings(&self, settings: Arc<Settings>) {
        self.shared.inbox().settings = Some(settings);
        self.shared.wake.notify_one();
    }

    /// Updates what the user interface shows (latest wins).
    pub fn set_presence(&self, presence: Presence) {
        self.shared.inbox().presence = Some(presence);
        self.shared.wake.notify_one();
    }

    /// Queues a discrete command, preserving the order of accepted requests.
    /// Notification bursts leave room for interactive control requests.
    pub fn send(&self, command: Command) -> Result<(), QueueFull> {
        self.shared.inbox().enqueue(command)?;
        self.shared.wake.notify_one();
        Ok(())
    }

    /// Coalesced notification for a change from the embedded SGLP worker.
    pub fn sglp_waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let shared = Arc::downgrade(&self.shared);
        Arc::new(move || {
            if let Some(shared) = shared.upgrade() {
                shared.inbox().game_changed = true;
                shared.wake.notify_one();
            }
        })
    }

    /// The latest view published by the engine.
    pub fn view(&self) -> EngineView {
        self.shared
            .view
            .lock()
            .expect("engine view lock poisoned")
            .clone()
    }

    /// Stops the engine and waits for it to release capture and audio resources.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.shared.inbox().shutdown = true;
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("engine thread panicked");
        }
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.stop();
        }
    }
}

fn seconds_since(origin: Instant) -> f64 {
    origin.elapsed().as_secs_f64()
}

fn run(engine: &mut Engine, shared: &Shared, origin: Instant, notify: &dyn Fn()) {
    loop {
        let (settings, presence, commands, game_changed, shutdown) = {
            let mut inbox = shared.inbox();
            while !inbox.has_work() {
                let now = seconds_since(origin);
                match engine.next_deadline() {
                    Some(deadline) if deadline <= now => break,
                    Some(deadline) => {
                        let timeout = Duration::from_secs_f64((deadline - now).min(3600.0));
                        inbox = shared
                            .wake
                            .wait_timeout(inbox, timeout)
                            .expect("engine inbox lock poisoned")
                            .0;
                    }
                    None => inbox = shared.wake.wait(inbox).expect("engine inbox lock poisoned"),
                }
            }
            (
                inbox.settings.take(),
                inbox.presence.take(),
                std::mem::take(&mut inbox.commands),
                std::mem::take(&mut inbox.game_changed),
                inbox.shutdown,
            )
        };
        if shutdown {
            engine.shutdown();
            publish_view(engine, shared, notify);
            return;
        }
        let now = seconds_since(origin);
        if let Some(settings) = settings {
            engine.apply_settings(settings, now);
        }
        if let Some(presence) = presence {
            engine.set_presence(presence);
        }
        for command in commands {
            engine.handle(command, now);
        }
        if game_changed {
            engine.game_changed();
        }
        engine.tick(now);
        publish_view(engine, shared, notify);
    }
}

fn publish_view(engine: &mut Engine, shared: &Shared, notify: &dyn Fn()) {
    if let Some(view) = engine.take_view() {
        *shared.view.lock().expect("engine view lock poisoned") = view;
        notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_pressure_preserves_accepted_control_commands() {
        let mut inbox = Inbox::default();
        inbox.enqueue(Command::SetRunning(true)).expect("start");
        while inbox.enqueue(Command::EmitEvent("Warning".into())).is_ok() {}
        inbox.enqueue(Command::SetRunning(false)).expect("reserved slot");
        assert_eq!(inbox.commands.front(), Some(&Command::SetRunning(true)));
        assert_eq!(inbox.commands.back(), Some(&Command::SetRunning(false)));
        assert_eq!(inbox.commands.len(), EVENT_CAPACITY + 1);
    }
}
