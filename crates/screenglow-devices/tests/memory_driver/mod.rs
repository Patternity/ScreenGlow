//! A hardware driver that shares nothing with SurpLife: the contract's reference and test tool.
//!
//! It uses only the public driver API, exactly as a new driver would. Its "hardware" is an
//! in-memory controller that answers typed requests over a channel: no packets, no sequence
//! numbers, no notifications and no Bluetooth. The controller task belongs to the connection,
//! so a leaked connection is visible as a running controller.
#![allow(dead_code, reason = "each test target uses a part of the simulated world")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use screenglow_core::color::Rgb8;
use screenglow_core::model::{DeviceId, DriverId, Transport};
use screenglow_devices::{
    BoxFuture, ConnectionHealth, DeviceCandidate, DeviceCapabilities, DeviceConnection, DeviceDriver,
    DeviceError, DriverInfo, Endpoint, FrameOutcome, HealthSignal, PowerControl,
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
    /// Blocks the driver's thread itself, which no driver may do.
    BlocksThread(Duration),
    Panics,
}

/// Blocking calls that run now, and the most that ever ran at once.
#[derive(Debug, Default)]
struct BlockingCalls {
    running: AtomicUsize,
    most: AtomicUsize,
}

impl BlockingCalls {
    fn block(&self, time: Duration) {
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(running, Ordering::SeqCst);
        std::thread::sleep(time);
        self.running.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Ending {
    async fn run(self, world: &World) -> Result<(), DeviceError> {
        match self {
            Self::Clean => Ok(()),
            Self::Fails => Err(DeviceError::Communication("the light does not answer".into())),
            Self::Hangs => std::future::pending().await,
            Self::Blocks(time) => {
                let calls = Arc::clone(&world.blocking);
                tokio::task::spawn_blocking(move || calls.block(time))
                    .await
                    .map_err(|error| DeviceError::Communication(error.to_string()))
            }
            Self::BlocksThread(time) => {
                std::thread::sleep(time);
                Ok(())
            }
            Self::Panics => panic!("simulated driver fault"),
        }
    }
}

/// What happens to a power command and its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PowerAnswer {
    #[default]
    Arrives,
    /// The light carries the command out, then the connection breaks before the answer.
    LostAfterExecution,
    /// The connection breaks before the light gets the command.
    LostBeforeExecution,
    /// The light carries the command out and answers much later.
    Late(Duration),
}

/// A simulated light.
#[derive(Debug, Clone, PartialEq)]
#[expect(clippy::struct_excessive_bools, reason = "independent properties of a light")]
pub(crate) struct Light {
    /// Read whenever the connection reports its capabilities, so tests can change it.
    pub(crate) points: Option<u16>,
    pub(crate) reach: Reach,
    pub(crate) powered: bool,
    pub(crate) power_control: PowerControl,
    pub(crate) power_answer: PowerAnswer,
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
    /// Whether a new connection can be initialized.
    pub(crate) initializes: bool,
    /// How long the destructor of a connection blocks the thread.
    pub(crate) drop_delay: Duration,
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
            power_control: PowerControl::Absolute,
            power_answer: PowerAnswer::Arrives,
            reports_power: true,
            connect_delay: Duration::ZERO,
            frame_delay: Duration::ZERO,
            close_delay: Duration::ZERO,
            outlives_drop: false,
            close: Ending::Clean,
            release: Ending::Clean,
            initializes: true,
            drop_delay: Duration::ZERO,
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
    /// When each attempt started.
    pub(crate) attempted: Vec<Instant>,
    pub(crate) releases: u32,
    /// When nothing held the light any more.
    pub(crate) released: Option<Instant>,
    /// Connection attempts and open connections that still hold the light.
    pub(crate) holders: u32,
    /// Those of them that only `release` can end.
    pub(crate) left_behind: u32,
    pub(crate) most_holders: u32,
    /// Running controller tasks.
    pub(crate) controllers: u32,
}

impl History {
    fn let_go(&mut self, holders: u32) {
        self.holders -= holders;
        if self.holders == 0 {
            self.released = Some(Instant::now());
        }
    }
}

#[derive(Debug, Default)]
struct Inner {
    lights: HashMap<String, Light>,
    history: HashMap<String, History>,
    signals: HashMap<String, Arc<HealthSignal>>,
    searches: Vec<(Instant, Instant)>,
    /// Names of the threads on which drivers and connections were destroyed.
    destroyed_on: Vec<String>,
}

/// The simulated lights; clones share them, also between drivers.
#[derive(Debug, Clone, Default)]
pub(crate) struct World {
    state: Arc<Mutex<Inner>>,
    blocking: Arc<BlockingCalls>,
}

impl World {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.state.lock().expect("world lock")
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

    /// The most blocking calls that ever ran at once.
    pub(crate) fn most_blocking_calls(&self) -> usize {
        self.blocking.most.load(Ordering::SeqCst)
    }

    /// The threads on which destructors of drivers and connections ran.
    pub(crate) fn destroyed_on(&self) -> Vec<String> {
        self.inner().destroyed_on.clone()
    }

    fn destroyed_here(&self) {
        let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
        self.inner().destroyed_on.push(thread);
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
            history.attempted.push(Instant::now());
            history.holders += 1;
            history.released = None;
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
                history.let_go(1);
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
    discovery: Search,
    /// How long the destructor of the driver blocks.
    drop_delay: Duration,
    /// How long naming an endpoint blocks, which no driver may do.
    endpoint_delay: Duration,
}

/// How a search goes.
#[derive(Debug, Clone, Default)]
pub(crate) enum Search {
    /// The hardware cannot be discovered.
    #[default]
    Impossible,
    Finds(Vec<String>),
    Fails(String),
    Hangs,
    /// Finds nothing the first time and hangs from then on.
    HangsLater,
    Panics,
    /// Blocks the driver's thread itself.
    BlocksThread(Duration),
}

impl Drop for MemoryDriver {
    fn drop(&mut self) {
        std::thread::sleep(self.drop_delay);
        self.world.destroyed_here();
    }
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
            discovery: Search::Impossible,
            drop_delay: Duration::ZERO,
            endpoint_delay: Duration::ZERO,
        }
    }

    pub(crate) fn discovering(mut self, result: Result<&[&str], &str>) -> Self {
        self.discovery = match result {
            Ok(names) => Search::Finds(names.iter().map(|name| (*name).to_owned()).collect()),
            Err(problem) => Search::Fails(problem.to_owned()),
        };
        self
    }

    pub(crate) fn searching(mut self, search: Search) -> Self {
        self.discovery = search;
        self
    }

    pub(crate) fn blocking_destructor(mut self, time: Duration) -> Self {
        self.drop_delay = time;
        self
    }

    pub(crate) fn blocking_endpoint(mut self, time: Duration) -> Self {
        self.endpoint_delay = time;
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
            discovery_hint: None,
        }
    }

    fn endpoint(&self, device: &DeviceId) -> Result<Endpoint, DeviceError> {
        std::thread::sleep(self.endpoint_delay);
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
            light.release.run(&self.world).await?;
            self.world.record(&name, |history| {
                let left_behind = std::mem::take(&mut history.left_behind);
                history.let_go(left_behind);
            });
            Ok(())
        })
    }

    fn discover(
        &self,
        duration: Duration,
    ) -> Option<BoxFuture<'_, Result<Vec<DeviceCandidate>, DeviceError>>> {
        let search = self.discovery.clone();
        if matches!(search, Search::Impossible) {
            return None;
        }
        Some(Box::pin(async move {
            let started = Instant::now();
            sleep(duration.min(Duration::from_millis(30))).await;
            let found = match search {
                Search::HangsLater if self.world.searches().is_empty() => Ok(Vec::new()),
                Search::Impossible | Search::Hangs | Search::HangsLater => std::future::pending().await,
                Search::Finds(names) => Ok(names),
                Search::Fails(problem) => Err(DeviceError::Communication(problem)),
                Search::Panics => panic!("simulated driver fault"),
                Search::BlocksThread(time) => {
                    std::thread::sleep(time);
                    Ok(Vec::new())
                }
            };
            self.world.inner().searches.push((started, Instant::now()));
            let names = found?;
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

impl Drop for MemoryConnection {
    fn drop(&mut self) {
        std::thread::sleep(self.live().drop_delay);
        self.hold.world.destroyed_here();
    }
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
            if !self.live().initializes {
                return Err(DeviceError::Communication(
                    "the light does not introduce itself".into(),
                ));
            }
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
            let answer = self.live().power_answer;
            if answer == PowerAnswer::LostBeforeExecution {
                return Err(DeviceError::Lost);
            }
            self.ask(|done| Request::Power(on, done)).await?;
            match answer {
                PowerAnswer::LostAfterExecution => return Err(DeviceError::Lost),
                PowerAnswer::Late(time) => sleep(time).await,
                PowerAnswer::Arrives | PowerAnswer::LostBeforeExecution => {}
            }
            self.power = self.ask(Request::Report).await?;
            Ok(self.power)
        })
    }

    fn close(mut self: Box<Self>) -> BoxFuture<'static, Result<(), DeviceError>> {
        Box::pin(async move {
            sleep(self.light.close_delay).await;
            self.live().close.run(&self.hold.world).await?;
            self.hold.outlives_drop = false;
            Ok(())
        })
    }
}
