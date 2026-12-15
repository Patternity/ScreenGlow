//! A hardware driver that shares nothing with SurpLife: the contract's reference and test tool.
//!
//! It uses only the public driver API, exactly as a new driver would. Its "hardware" is an
//! in-memory controller that answers typed requests over a channel: no packets, no sequence
//! numbers, no notifications and no Bluetooth. The controller task belongs to the connection,
//! so a leaked connection is visible as a running controller.
#![allow(dead_code, reason = "each test target uses a part of the simulated world")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use screenglow_core::color::Rgb8;
use screenglow_core::model::{DeviceId, DriverId, Transport};
use screenglow_devices::{
    BoxFuture, ConnectionHealth, DeviceCandidate, DeviceCapabilities, DeviceConnection, DeviceDriver,
    DeviceError, DriverInfo, FrameOutcome, HealthSignal,
};
use tokio::sync::{mpsc, oneshot};
use tokio::time::sleep;

/// Identifier and transport of the driver unless a test chooses others.
pub(crate) const DRIVER: &str = "memory";
pub(crate) const TRANSPORT: &str = "memory";

/// How connection attempts end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Reach {
    #[default]
    Online,
    /// Not reachable now.
    Offline,
    /// Reachable, but connecting fails.
    Refusing,
    /// Reachable, but never usable.
    Incompatible,
}

/// A simulated light.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Light {
    pub(crate) points: u16,
    pub(crate) reach: Reach,
    pub(crate) powered: bool,
    pub(crate) power_control: bool,
    /// Whether the light can report its power state.
    pub(crate) reports_power: bool,
    pub(crate) connect_delay: Duration,
    pub(crate) frame_delay: Duration,
    pub(crate) close_delay: Duration,
    pub(crate) max_rate: Option<u32>,
    pub(crate) refresh_interval: Option<Duration>,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            points: 4,
            reach: Reach::Online,
            powered: true,
            power_control: true,
            reports_power: true,
            connect_delay: Duration::ZERO,
            frame_delay: Duration::ZERO,
            close_delay: Duration::ZERO,
            max_rate: None,
            refresh_interval: None,
        }
    }
}

/// What a light went through.
#[derive(Debug, Clone, Default)]
pub(crate) struct History {
    /// Every frame shown, oldest first.
    pub(crate) frames: Vec<Vec<Rgb8>>,
    pub(crate) power_commands: Vec<bool>,
    pub(crate) attempts: u32,
    pub(crate) abandoned: u32,
    /// Connection attempts and open connections that still hold the light.
    pub(crate) holders: u32,
    pub(crate) most_holders: u32,
    /// Running controller tasks.
    pub(crate) controllers: u32,
}

#[derive(Debug, Default)]
struct Inner {
    lights: HashMap<String, Light>,
    history: HashMap<String, History>,
    signals: HashMap<String, Arc<HealthSignal>>,
    searches: Vec<(Instant, Instant)>,
}

/// The simulated lights; clones share them, also between drivers.
#[derive(Debug, Clone, Default)]
pub(crate) struct World(Arc<Mutex<Inner>>);

impl World {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().expect("world lock")
    }

    pub(crate) fn set(&self, name: &str, light: Light) {
        self.inner().lights.insert(name.to_owned(), light);
    }

    pub(crate) fn change(&self, name: &str, change: impl FnOnce(&mut Light)) {
        change(self.inner().lights.entry(name.to_owned()).or_default());
    }

    pub(crate) fn light(&self, name: &str) -> Option<Light> {
        self.inner().lights.get(name).cloned()
    }

    pub(crate) fn history(&self, name: &str) -> History {
        self.inner().history.get(name).cloned().unwrap_or_default()
    }

    fn record(&self, name: &str, record: impl FnOnce(&mut History)) {
        record(self.inner().history.entry(name.to_owned()).or_default());
    }

    /// Breaks the current connection, as if the light lost power.
    pub(crate) fn drop_connection(&self, name: &str) {
        if let Some(signal) = self.inner().signals.remove(name) {
            signal.lost();
        }
    }

    /// Time spans of the searches so far.
    pub(crate) fn searches(&self) -> Vec<(Instant, Instant)> {
        self.inner().searches.clone()
    }
}

/// Marks a light as held from the first connection attempt until everything is released.
#[derive(Debug)]
struct Hold {
    world: World,
    name: String,
}

impl Hold {
    fn new(world: &World, name: &str) -> Self {
        world.record(name, |history| {
            history.attempts += 1;
            history.holders += 1;
            history.most_holders = history.most_holders.max(history.holders);
        });
        Self {
            world: world.clone(),
            name: name.to_owned(),
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.world.record(&self.name, |history| history.holders -= 1);
    }
}

/// The driver. Several instances may coexist under different identifiers.
#[derive(Debug)]
pub(crate) struct MemoryDriver {
    id: DriverId,
    transport: Transport,
    world: World,
    /// Result of a search; `None` for hardware that cannot be discovered.
    discovery: Option<Result<Vec<String>, String>>,
}

impl MemoryDriver {
    pub(crate) fn new(world: &World) -> Self {
        Self::named(world, DRIVER, TRANSPORT)
    }

    pub(crate) fn named(world: &World, id: &str, transport: &str) -> Self {
        Self {
            id: DriverId::new(id),
            transport: Transport::from(transport.to_owned()),
            world: world.clone(),
            discovery: None,
        }
    }

    pub(crate) fn discovering(mut self, result: Result<&[&str], &str>) -> Self {
        self.discovery = Some(
            result
                .map(|names| names.iter().map(|name| (*name).to_owned()).collect())
                .map_err(str::to_owned),
        );
        self
    }

    pub(crate) fn device(&self, name: &str) -> DeviceId {
        DeviceId::for_driver(self.id.clone(), self.transport.clone(), name)
    }
}

impl DeviceDriver for MemoryDriver {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            id: self.id.clone(),
            name: "Memory",
            hardware: "Simulated controllers inside this process",
        }
    }

    fn validate(&self, device: &DeviceId) -> Result<(), DeviceError> {
        if device.transport != self.transport {
            return Err(DeviceError::Configuration("unexpected transport".into()));
        }
        if device.value.contains(' ') {
            return Err(DeviceError::Configuration("invalid light name".into()));
        }
        Ok(())
    }

    fn connect<'a>(
        &'a self,
        device: &'a DeviceId,
        found: &'a (dyn Fn() + Send + Sync),
    ) -> BoxFuture<'a, Result<Box<dyn DeviceConnection>, DeviceError>> {
        Box::pin(async move {
            let name = device.value.as_str();
            // Dropping the future anywhere below releases the light through this guard.
            let hold = Hold::new(&self.world, name);
            let light = self.world.light(name).unwrap_or_default();
            if light.reach == Reach::Offline {
                return Err(DeviceError::Unavailable("the light is not there".into()));
            }
            found();
            sleep(light.connect_delay).await;
            match light.reach {
                Reach::Refusing => return Err(DeviceError::Connect("connection refused".into())),
                Reach::Incompatible => return Err(DeviceError::Permanent("incompatible light".into())),
                Reach::Online | Reach::Offline => {}
            }
            let (signal, health) = ConnectionHealth::channel();
            let signal = Arc::new(signal);
            self.world
                .inner()
                .signals
                .insert(name.to_owned(), Arc::clone(&signal));
            let (requests, inbox) = mpsc::channel(1);
            tokio::spawn(controller(self.world.clone(), name.to_owned(), inbox));
            Ok(Box::new(MemoryConnection {
                requests,
                health,
                _signal: signal,
                power: None,
                light,
                hold,
            }) as Box<dyn DeviceConnection>)
        })
    }

    fn abandon<'a>(&'a self, device: &'a DeviceId) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.world.record(&device.value, |history| history.abandoned += 1) })
    }

    fn discover(
        &self,
        duration: Duration,
    ) -> Option<BoxFuture<'_, Result<Vec<DeviceCandidate>, DeviceError>>> {
        let result = self.discovery.clone()?;
        Some(Box::pin(async move {
            let started = Instant::now();
            sleep(duration.min(Duration::from_millis(30))).await;
            self.world.inner().searches.push((started, Instant::now()));
            let names = result.map_err(DeviceError::Communication)?;
            Ok(names
                .iter()
                .map(|name| DeviceCandidate {
                    device: self.device(name),
                    name: name.clone(),
                    points: self.world.light(name).map(|light| light.points),
                    signal: None,
                })
                .collect())
        }))
    }
}

/// A request to the simulated hardware.
#[derive(Debug)]
enum Request {
    Show(Vec<Rgb8>, oneshot::Sender<()>),
    Power(bool, oneshot::Sender<()>),
    /// Answered with `None` by lights that cannot report their power state.
    Report(oneshot::Sender<Option<bool>>),
}

/// The simulated hardware: runs while its connection exists.
async fn controller(world: World, name: String, mut inbox: mpsc::Receiver<Request>) {
    world.record(&name, |history| history.controllers += 1);
    while let Some(request) = inbox.recv().await {
        let light = world.light(&name).unwrap_or_default();
        match request {
            Request::Show(frame, done) => {
                sleep(light.frame_delay).await;
                world.record(&name, |history| history.frames.push(frame));
                let _ = done.send(());
            }
            Request::Power(on, done) => {
                world.record(&name, |history| history.power_commands.push(on));
                world.change(&name, |light| light.powered = on);
                let _ = done.send(());
            }
            Request::Report(answer) => {
                let _ = answer.send(light.reports_power.then_some(light.powered));
            }
        }
    }
    world.record(&name, |history| history.controllers -= 1);
}

#[derive(Debug)]
struct MemoryConnection {
    requests: mpsc::Sender<Request>,
    health: ConnectionHealth,
    _signal: Arc<HealthSignal>,
    power: Option<bool>,
    light: Light,
    hold: Hold,
}

impl MemoryConnection {
    async fn ask<T>(&self, request: impl FnOnce(oneshot::Sender<T>) -> Request) -> Result<T, DeviceError> {
        if !self.health.is_connected() {
            return Err(DeviceError::Lost);
        }
        let (answer, answered) = oneshot::channel();
        self.requests
            .send(request(answer))
            .await
            .map_err(|_| DeviceError::Lost)?;
        answered.await.map_err(|_| DeviceError::Lost)
    }
}

impl DeviceConnection for MemoryConnection {
    fn capabilities(&self) -> DeviceCapabilities {
        DeviceCapabilities {
            points: Some(self.light.points),
            power_control: self.light.power_control,
            max_rate: self.light.max_rate,
            refresh_interval: self.light.refresh_interval,
        }
    }

    fn power(&self) -> Option<bool> {
        self.power
    }

    fn health(&self) -> ConnectionHealth {
        self.health.clone()
    }

    fn initialize(&mut self) -> BoxFuture<'_, Result<(), DeviceError>> {
        Box::pin(async {
            self.power = self.ask(Request::Report).await?;
            Ok(())
        })
    }

    fn send_frame<'a>(&'a mut self, colors: &'a [Rgb8]) -> BoxFuture<'a, Result<FrameOutcome, DeviceError>> {
        Box::pin(async move {
            if colors.len() != usize::from(self.light.points) {
                return Ok(FrameOutcome::Rejected(format!(
                    "this light has {} points",
                    self.light.points
                )));
            }
            let started = Instant::now();
            self.ask(|done| Request::Show(colors.to_vec(), done)).await?;
            Ok(FrameOutcome::Sent {
                transfer: started.elapsed(),
            })
        })
    }

    fn set_power(&mut self, on: bool) -> BoxFuture<'_, Result<Option<bool>, DeviceError>> {
        Box::pin(async move {
            self.ask(|done| Request::Power(on, done)).await?;
            self.power = self.ask(Request::Report).await?;
            Ok(self.power)
        })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, Result<(), DeviceError>> {
        Box::pin(async move {
            sleep(self.light.close_delay).await;
            drop(self);
            Ok(())
        })
    }
}
