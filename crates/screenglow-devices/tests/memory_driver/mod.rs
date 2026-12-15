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
    DeviceError, DriverInfo, Endpoint, FrameOutcome, HealthSignal,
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
    /// Reachable, but lacking a function the driver needs.
    Lacking,
}

/// How releasing a connection goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Ending {
    #[default]
    Clean,
    Fails,
    /// Never finishes.
    Hangs,
    /// Keeps a blocking call busy for this long.
    Blocks(Duration),
    /// Blocks the shared device thread itself, which no driver may do.
    BlocksThread(Duration),
}

impl Ending {
    async fn run(self) -> Result<(), DeviceError> {
        match self {
            Self::Clean => Ok(()),
            Self::Fails => Err(DeviceError::Communication("the light does not answer".into())),
            Self::Hangs => std::future::pending().await,
            Self::Blocks(time) => tokio::task::spawn_blocking(move || std::thread::sleep(time))
                .await
                .map_err(|error| DeviceError::Communication(error.to_string())),
            Self::BlocksThread(time) => {
                std::thread::sleep(time);
                Ok(())
            }
        }
    }
}

/// A simulated light.
#[derive(Debug, Clone, PartialEq)]
#[expect(clippy::struct_excessive_bools, reason = "independent properties of a light")]
pub(crate) struct Light {
    /// Read whenever the connection reports its capabilities, so tests can change it.
    pub(crate) points: Option<u16>,
    pub(crate) reach: Reach,
    pub(crate) powered: bool,
    pub(crate) power_control: bool,
    /// Whether the light can report its power state.
    pub(crate) reports_power: bool,
    pub(crate) connect_delay: Duration,
    pub(crate) frame_delay: Duration,
    pub(crate) close_delay: Duration,
    /// Whether something outside the driver keeps a connection until told to end it, as a
    /// system Bluetooth service does. Dropping a connection then does not free the light.
    pub(crate) outlives_drop: bool,
    pub(crate) close: Ending,
    pub(crate) release: Ending,
    /// Whether frames are answered with "not ready".
    pub(crate) busy: bool,
    /// Whether the next frame makes the driver panic.
    pub(crate) panics: bool,
    pub(crate) max_rate: Option<u32>,
    pub(crate) refresh_interval: Option<Duration>,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            points: Some(4),
            reach: Reach::Online,
            powered: true,
            power_control: true,
            reports_power: true,
            connect_delay: Duration::ZERO,
            frame_delay: Duration::ZERO,
            close_delay: Duration::ZERO,
            outlives_drop: false,
            close: Ending::Clean,
            release: Ending::Clean,
            busy: false,
            panics: false,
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
    /// Frames offered by the scheduler, whatever became of them.
    pub(crate) offers: u32,
    pub(crate) attempts: u32,
    pub(crate) releases: u32,
    /// Connection attempts and open connections that still hold the light.
    pub(crate) holders: u32,
    /// Those of them that only `release` can end.
    pub(crate) left_behind: u32,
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
    outlives_drop: bool,
}

impl Hold {
    fn new(world: &World, name: &str, outlives_drop: bool) -> Self {
        world.record(name, |history| {
            history.attempts += 1;
            history.holders += 1;
            history.most_holders = history.most_holders.max(history.holders);
        });
        Self {
            world: world.clone(),
            name: name.to_owned(),
            outlives_drop,
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.world.record(&self.name, |history| {
            if self.outlives_drop {
                history.left_behind += 1;
            } else {
                history.holders -= 1;
            }
        });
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

    /// The simulated light behind an identity. Bluetooth addresses ignore case; the names of
    /// this driver's own transport do not.
    fn light_name(&self, device: &DeviceId) -> String {
        if self.transport == Transport::Ble {
            device.value.to_uppercase()
        } else {
            device.value.clone()
        }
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

    fn endpoint(&self, device: &DeviceId) -> Result<Endpoint, DeviceError> {
        if device.transport != self.transport {
            return Err(DeviceError::Configuration("unexpected transport".into()));
        }
        if device.value.contains(' ') {
            return Err(DeviceError::Configuration("invalid light name".into()));
        }
        if self.transport == Transport::Ble {
            return Endpoint::bluetooth(&device.value)
                .ok_or_else(|| DeviceError::Configuration("invalid address".into()));
        }
        Ok(Endpoint::new(self.transport.as_str(), &device.value))
    }

    fn connect<'a>(
        &'a self,
        device: &'a DeviceId,
        found: &'a (dyn Fn() + Send + Sync),
    ) -> BoxFuture<'a, Result<Box<dyn DeviceConnection>, DeviceError>> {
        Box::pin(async move {
            let name = self.light_name(device);
            let name = name.as_str();
            let light = self.world.light(name).unwrap_or_default();
            // Dropping the future anywhere below releases the light through this guard.
            let hold = Hold::new(&self.world, name, light.outlives_drop);
            if light.reach == Reach::Offline {
                return Err(DeviceError::Unavailable("the light is not there".into()));
            }
            found();
            sleep(light.connect_delay).await;
            match light.reach {
                Reach::Refusing => return Err(DeviceError::Connect("connection refused".into())),
                Reach::Incompatible => return Err(DeviceError::Permanent("incompatible light".into())),
                Reach::Lacking => return Err(DeviceError::Unsupported("no color control".into())),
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

    fn release<'a>(&'a self, device: &'a DeviceId) -> BoxFuture<'a, Result<(), DeviceError>> {
        Box::pin(async move {
            let name = self.light_name(device);
            self.world.record(&name, |history| history.releases += 1);
            let light = self.world.light(&name).unwrap_or_default();
            light.release.run().await?;
            self.world.record(&name, |history| {
                history.holders -= std::mem::take(&mut history.left_behind);
            });
            Ok(())
        })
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
                    points: self.world.light(name).and_then(|light| light.points),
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
    /// The light as it is now, rather than when the connection was opened.
    fn live(&self) -> Light {
        self.hold.world.light(&self.hold.name).unwrap_or_default()
    }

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
    fn capabilities(&mut self) -> DeviceCapabilities {
        DeviceCapabilities {
            points: self.live().points,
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
            self.hold
                .world
                .record(&self.hold.name, |history| history.offers += 1);
            let light = self.live();
            assert!(!light.panics, "simulated driver fault");
            if light.busy {
                return Ok(FrameOutcome::Deferred);
            }
            match light.points {
                Some(points) if colors.len() == usize::from(points) => {}
                Some(points) => {
                    return Ok(FrameOutcome::Rejected(format!("this light has {points} points")));
                }
                None => return Ok(FrameOutcome::Rejected("point count unknown".into())),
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

    fn close(mut self: Box<Self>) -> BoxFuture<'static, Result<(), DeviceError>> {
        Box::pin(async move {
            sleep(self.light.close_delay).await;
            self.live().close.run().await?;
            self.hold.outlives_drop = false;
            Ok(())
        })
    }
}
