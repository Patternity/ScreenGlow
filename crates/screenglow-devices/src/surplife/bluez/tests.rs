//! Tests against a simulated BlueZ on private D-Bus connections, without Bluetooth.
//!
//! The simulation answers like BlueZ is documented to, and in ways it should not. It shows that
//! this code draws the right conclusions from such answers, not that a real BlueZ gives them.

use screenglow_core::color::Rgb8;
use screenglow_core::engine::backend::{DeviceOutput, LinkState, OutputFrame};
use screenglow_core::model::{DeviceId, Transport};

use super::super::{SimulatedNetwork, SurpLifeDriver};
use super::*;
use crate::{DriverRegistry, Scheduler, SchedulerHandle, SchedulerLimits};

fn variant(value: Variant<'static>) -> OwnedVariant {
    OwnedVariant::try_from(value).expect("owned variant")
}

/// Read-only check against the live system bus: `cargo test -- --ignored`.
#[test]
fn gatt_characteristic_service_is_an_object_path() {
    let path = "/org/bluez/hci0/dev_00_00_00_00_00_01/service0012";
    let value = zbus::ObjectPath::try_from(path).expect("valid path");
    let props = Properties::from([("Service".into(), OwnedVariant::from(value))]);
    assert_eq!(text(&props, "Service"), None);
    assert_eq!(object_path(&props, "Service"), Some(path));
}

#[test]
#[ignore = "needs the BlueZ system service"]
fn reads_managed_objects_from_the_system_bus() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let bus = Bus::System.connect(REQUEST_TIMEOUT).await.expect("system bus");
        let objects = managed_objects(&bus).await.expect("GetManagedObjects");
        let adapters = objects
            .values()
            .filter(|interfaces| interfaces.contains_key(ADAPTER))
            .count();
        let devices = objects
            .values()
            .filter(|interfaces| interfaces.contains_key(DEVICE))
            .count();
        let powered = default_adapter(&objects).is_some();
        println!("adapters={adapters} powered_default={powered} known_devices={devices}");
        assert!(adapters > 0 || objects.is_empty());
    });
}

#[tokio::test]
async fn saturated_notification_consumer_does_not_stall_dbus_stream() {
    let (sender, mut receiver) = mpsc::channel(1);
    let message = || {
        let properties = Properties::from([("Value".into(), variant(Variant::from(vec![0xea_u8, 0x81])))]);
        zbus::Message::signal("/mock", PROPERTIES, "PropertiesChanged")
            .build(&(CHARACTERISTIC, properties, Vec::<String>::new()))
            .expect("build")
    };
    let mut read = 0;
    timeout(
        Duration::from_secs(1),
        forward_notifications(
            futures_util::stream::iter((0..100).map(|_| {
                read += 1;
                Ok(message())
            })),
            sender,
        ),
    )
    .await
    .expect("must drain without a consumer");
    assert_eq!(read, 100);
    assert_eq!(receiver.recv().await, Some(vec![0xea, 0x81]));
    assert_eq!(receiver.recv().await, None);
}

#[tokio::test]
async fn a_device_this_process_never_connected_needs_no_release() {
    // Returns without opening a D-Bus connection at all.
    assert!(Bluez::new().release("02:00:00:00:00:0A").await.is_ok());
}

#[test]
fn property_helpers_read_bluez_shapes() {
    let mut properties = Properties::new();
    properties.insert("Address".into(), variant(Variant::from("AA:BB:CC:DD:EE:FF")));
    properties.insert("Powered".into(), variant(Variant::from(true)));
    assert_eq!(text(&properties, "Address"), Some("AA:BB:CC:DD:EE:FF"));
    assert_eq!(flag(&properties, "Powered"), Some(true));
    assert_eq!(flag(&properties, "Missing"), None);
    let value = Variant::from(vec![0xEA_u8, 0x81]);
    assert_eq!(bytes(&value), Some(vec![0xEA, 0x81]));
    let flags = Variant::from(vec!["read", "write-without-response"]);
    assert_eq!(
        strings(&flags),
        vec!["read".to_owned(), "write-without-response".to_owned()]
    );
}

const ADDRESS: &str = "02:00:00:00:00:0A";
const PATH: &str = "/org/bluez/hci0/dev_02_00_00_00_00_0A";

/// What `Disconnect` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnDisconnect {
    /// Disconnects the device, or answers `NotConnected`.
    Works,
    /// Answers without an error but changes nothing.
    Ignored,
    /// Fails and changes nothing.
    Fails,
    /// The device object disappears.
    RemovesDevice,
    /// BlueZ itself stops.
    StopsService,
}

/// How the state is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reports {
    Normally,
    /// `GetAll` has no properties, but the list of objects is complete.
    EmptyGetAll,
    /// `Connected` is missing everywhere.
    NoConnected,
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about the simulation"
)]
struct World {
    connected: bool,
    listed: bool,
    running: bool,
    reports: Reports,
    on_disconnect: OnDisconnect,
    /// Whether `Connect` stays unanswered until [`FakeBluez::finish_connect`].
    slow_connect: bool,
    pending: Vec<(Connection, zbus::Message)>,
    /// The unique name of this run of BlueZ.
    owner: String,
    /// A real bus to use instead of direct connections.
    bus: Option<String>,
    /// Whether a `Connect` ever came while the lamp was connected or being connected.
    overlapped: bool,
    links: Vec<Connection>,
    calls: Vec<String>,
}

/// A BlueZ with one adapter and one lamp.
#[derive(Debug, Clone)]
pub(super) struct FakeBluez(Arc<Mutex<World>>);

impl FakeBluez {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(World {
            connected: false,
            listed: true,
            running: true,
            reports: Reports::Normally,
            on_disconnect: OnDisconnect::Works,
            slow_connect: false,
            pending: Vec::new(),
            owner: ":1.1".to_owned(),
            bus: None,
            overlapped: false,
            links: Vec::new(),
            calls: Vec::new(),
        })))
    }

    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.0.lock().expect("simulated BlueZ")
    }

    fn bluez(&self) -> Bluez {
        Bluez {
            bus: Bus::Simulated(self.clone()),
            held: Held::default(),
            patience: Duration::from_millis(1500),
            answer: ATTEMPT_TIMEOUT,
        }
    }

    fn count(&self, call: &str) -> usize {
        self.world().calls.iter().filter(|made| *made == call).count()
    }

    /// A new client connection, served by a task of its own.
    pub(super) fn accept(&self) -> Builder<'static> {
        if let Some(address) = &self.world().bus {
            return Builder::address(address.as_str());
        }
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let bluez = self.clone();
        tokio::spawn(async move {
            let service = Builder::unix_stream(theirs)
                .server(zbus::Guid::generate())
                .p2p()
                .build()
                .await
                .expect("service");
            let mut requests = MessageStream::from(&service);
            bluez.world().links.push(service.clone());
            while let Some(Ok(request)) = requests.next().await {
                bluez.answer(&service, request).await;
            }
        });
        Builder::unix_stream(ours).p2p()
    }

    /// Starts a run of BlueZ on a real bus. It ends when its connection is closed.
    async fn serve_on(&self, address: &str) -> Connection {
        let service = Builder::address(address)
            .name(BLUEZ)
            .build()
            .await
            .expect("the name is free");
        {
            let mut world = self.world();
            world.bus = Some(address.to_owned());
            world.owner = service.unique_name().expect("on a bus").to_string();
        }
        let (bluez, connection) = (self.clone(), service.clone());
        let mut requests = MessageStream::from(&service);
        tokio::spawn(async move {
            while let Some(Ok(request)) = requests.next().await {
                if request.message_type() == MessageType::MethodCall {
                    bluez.answer(&connection, request).await;
                }
            }
        });
        service
    }

    /// Breaks every open client connection, as a crash of the bus would.
    async fn cut_connections(&self) {
        let links = std::mem::take(&mut self.world().links);
        for link in links {
            link.close().await.expect("closed");
        }
    }

    /// Ends BlueZ, with everything it was doing, and starts it again.
    fn restart(&self) {
        let mut world = self.world();
        world.pending.clear();
        world.connected = false;
        world.owner = ":1.2".to_owned();
    }

    /// Answers a slow `Connect` in the place of BlueZ, as a bus with a time limit of its own does.
    async fn give_up_connect(&self) {
        let pending = std::mem::take(&mut self.world().pending);
        for (service, request) in pending {
            service
                .reply_error(
                    &request.header(),
                    "org.freedesktop.DBus.Error.NoReply",
                    &"simulated",
                )
                .await
                .expect("reply");
        }
    }

    /// Completes a slow `Connect`.
    async fn finish_connect(&self, success: bool) {
        let pending = std::mem::take(&mut self.world().pending);
        assert!(!pending.is_empty(), "a Connect request is waiting");
        for (service, request) in pending {
            let header = request.header();
            if success {
                self.world().connected = true;
                service.reply(&header, &()).await
            } else {
                service
                    .reply_error(&header, "org.bluez.Error.Failed", &"aborted")
                    .await
            }
            .expect("reply");
        }
    }

    fn device(&self, listing: bool) -> Properties {
        let world = self.world();
        if world.reports == Reports::EmptyGetAll && !listing {
            return Properties::new();
        }
        let mut device = Properties::from([
            ("Address".to_owned(), variant(Variant::from(ADDRESS))),
            ("Adapter".to_owned(), path("/org/bluez/hci0")),
            ("RSSI".to_owned(), variant(Variant::from(-60_i16))),
            (
                "ServicesResolved".to_owned(),
                variant(Variant::from(world.connected)),
            ),
        ]);
        if world.reports != Reports::NoConnected {
            device.insert("Connected".to_owned(), variant(Variant::from(world.connected)));
        }
        device
    }

    fn objects(&self) -> ManagedObjects {
        let characteristic = |uuid: &'static str| {
            let properties = Properties::from([
                ("UUID".to_owned(), variant(Variant::from(uuid))),
                ("Service".to_owned(), path(&format!("{PATH}/service0010"))),
                (
                    "Flags".to_owned(),
                    variant(Variant::from(vec!["write-without-response", "notify"])),
                ),
                ("MTU".to_owned(), variant(Variant::from(186_u16))),
            ]);
            HashMap::from([(CHARACTERISTIC.to_owned(), properties)])
        };
        let mut objects = HashMap::from([(
            "/org/bluez/hci0".to_owned(),
            HashMap::from([(
                ADAPTER.to_owned(),
                Properties::from([("Powered".to_owned(), variant(Variant::from(true)))]),
            )]),
        )]);
        if self.world().listed {
            let service = Properties::from([("UUID".to_owned(), variant(Variant::from(SERVICE_UUID)))]);
            objects.insert(
                PATH.to_owned(),
                HashMap::from([(DEVICE.to_owned(), self.device(true))]),
            );
            objects.insert(
                format!("{PATH}/service0010"),
                HashMap::from([(SERVICE.to_owned(), service)]),
            );
            objects.insert(format!("{PATH}/service0010/char0011"), characteristic(WRITE_UUID));
            objects.insert(
                format!("{PATH}/service0010/char0013"),
                characteristic(NOTIFY_UUID),
            );
        }
        objects
            .into_iter()
            .map(|(path, interfaces)| (OwnedObjectPath::try_from(path).expect("path"), interfaces))
            .collect()
    }

    async fn answer(&self, service: &Connection, request: zbus::Message) {
        let header = request.header();
        let call = header
            .member()
            .map(|member| member.as_str().to_owned())
            .unwrap_or_default();
        self.world().calls.push(call.clone());
        let error = |name: &'static str| service.reply_error(&header, name, &"simulated");
        let (running, owner) = {
            let world = self.world();
            (world.running, world.owner.clone())
        };
        // The bus itself, which also runs without BlueZ.
        if call == "GetId" {
            service.reply(&header, &"simulated bus").await.expect("reply");
            return;
        }
        if call == "GetNameOwner" && running {
            service.reply(&header, &owner).await.expect("reply");
            return;
        }
        if call == "GetNameOwner" {
            error("org.freedesktop.DBus.Error.NameHasNoOwner")
                .await
                .expect("reply");
            return;
        }
        let addressee = header.destination().map(ToString::to_string);
        if !running || (addressee.as_deref() != Some(BLUEZ) && addressee != Some(owner)) {
            error("org.freedesktop.DBus.Error.ServiceUnknown")
                .await
                .expect("reply");
            return;
        }
        let about_device = header.path().is_some_and(|path| path.as_str() == PATH);
        if about_device && !self.world().listed {
            error("org.freedesktop.DBus.Error.UnknownObject")
                .await
                .expect("reply");
            return;
        }
        let sent = match call.as_str() {
            "GetManagedObjects" => service.reply(&header, &self.objects()).await,
            "GetAll" => service.reply(&header, &self.device(false)).await,
            "Connect" => {
                {
                    let mut world = self.world();
                    world.overlapped |= world.connected || !world.pending.is_empty();
                    if world.slow_connect {
                        world.pending.push((service.clone(), request.clone()));
                        return;
                    }
                    world.connected = true;
                }
                service.reply(&header, &()).await
            }
            "Disconnect" => {
                let (behavior, connected) = {
                    let mut world = self.world();
                    let before = (world.on_disconnect, world.connected);
                    match world.on_disconnect {
                        OnDisconnect::Works => world.connected = false,
                        OnDisconnect::RemovesDevice => world.listed = false,
                        OnDisconnect::StopsService => world.running = false,
                        OnDisconnect::Ignored | OnDisconnect::Fails => {}
                    }
                    before
                };
                match behavior {
                    OnDisconnect::Fails => error("org.bluez.Error.Failed").await,
                    OnDisconnect::Works if !connected => error(NOT_CONNECTED).await,
                    _ => service.reply(&header, &()).await,
                }
            }
            _ => service.reply(&header, &()).await,
        };
        sent.expect("reply");
    }
}

fn path(text: &str) -> OwnedVariant {
    OwnedVariant::from(zbus::ObjectPath::try_from(text.to_owned()).expect("path"))
}

fn is_held(bluez: &Bluez) -> bool {
    bluez.held.table().contains_key(ADDRESS)
}

async fn open(bluez: &Bluez) -> BluezGatt {
    bluez.open(ADDRESS, || {}).await.expect("connected")
}

/// The two ways a connection ends. Both must draw the same conclusions.
#[derive(Debug, Clone, Copy)]
enum Ending {
    Close,
    Release,
}

/// Opens a link, changes the world, and ends the link in one of the two ways.
async fn end(
    fake: &FakeBluez,
    ending: Ending,
    change: impl FnOnce(&mut World),
) -> (Bluez, Result<(), LinkError>) {
    let bluez = fake.bluez();
    let link = open(&bluez).await;
    assert!(is_held(&bluez) && fake.world().connected);
    change(&mut fake.world());
    let result = match ending {
        Ending::Close => link.close().await,
        Ending::Release => {
            drop(link);
            bluez.release(ADDRESS).await
        }
    };
    (bluez, result)
}

#[tokio::test]
async fn close_and_release_accept_only_an_explicit_confirmation() {
    use OnDisconnect::{Fails, Ignored, RemovesDevice, StopsService, Works};
    use Reports::{EmptyGetAll, NoConnected, Normally};
    let cases = [
        (Works, Normally, true),
        // The state is missing in one answer, but the list of objects has it.
        (Works, EmptyGetAll, true),
        (Ignored, EmptyGetAll, false),
        // Nobody says whether the lamp is connected.
        (Works, NoConnected, false),
        (Ignored, Normally, false),
        (Fails, Normally, false),
        (RemovesDevice, Normally, true),
        (RemovesDevice, NoConnected, true),
        (StopsService, Normally, true),
    ];
    let mut checks = tokio::task::JoinSet::new();
    for ending in [Ending::Close, Ending::Release] {
        for (on_disconnect, reports, confirmed) in cases {
            checks.spawn(async move {
                let fake = FakeBluez::new();
                let (bluez, result) = end(&fake, ending, |world| {
                    world.on_disconnect = on_disconnect;
                    world.reports = reports;
                })
                .await;
                let case = format!("{ending:?} {on_disconnect:?} {reports:?}: {result:?}");
                assert_eq!(result.is_ok(), confirmed, "{case}");
                assert_eq!(is_held(&bluez), !confirmed, "{case}");
            });
        }
    }
    while let Some(check) = checks.join_next().await {
        check.expect("case");
    }
}

#[tokio::test]
async fn a_device_that_is_already_gone_or_disconnected_is_confirmed() {
    for ending in [Ending::Close, Ending::Release] {
        for change in [
            (|world: &mut World| world.listed = false) as fn(&mut World),
            |world| world.running = false,
            |world| world.connected = false,
            // BlueZ refuses to disconnect what is not connected; its report is what counts.
            |world| (world.connected, world.on_disconnect) = (false, OnDisconnect::Fails),
        ] {
            let (bluez, result) = end(&FakeBluez::new(), ending, change).await;
            assert!(result.is_ok() && !is_held(&bluez), "{ending:?}: {result:?}");
        }
    }
}

#[tokio::test]
async fn losing_the_bus_ends_the_link_but_confirms_nothing() {
    let fake = FakeBluez::new();
    let bluez = fake.bluez();
    let mut link = open(&bluez).await;
    let mut channels = link.start_notifications().await.expect("subscribed");
    fake.cut_connections().await;
    channels
        .connected
        .wait_for(|connected| !connected)
        .await
        .expect("the monitor reports that it cannot observe the lamp");
    assert!(link.close().await.is_err(), "BlueZ could not be asked");
    assert!(is_held(&bluez) && fake.world().connected);
    // The fallback uses a new connection and gets an answer.
    bluez.release(ADDRESS).await.expect("confirmed");
    assert!(!is_held(&bluez) && !fake.world().connected);
}

#[tokio::test]
async fn a_failed_subscription_ends_the_link_but_confirms_nothing() {
    let fake = FakeBluez::new();
    let connection = Bus::Simulated(fake.clone())
        .connect(REQUEST_TIMEOUT)
        .await
        .expect("connection");
    fake.world().connected = true;
    fake.cut_connections().await;
    let device = OwnedObjectPath::try_from(PATH).expect("path");
    let (sender, connected) = watch::channel(true);
    timeout(
        Duration::from_secs(5),
        monitor_connection(connection.clone(), device.clone(), sender),
    )
    .await
    .expect("the monitor ends");
    assert!(!*connected.borrow(), "the link is unusable");
    assert!(device_state(&connection, &device).await.is_err(), "not a state");
    assert!(fake.world().connected);
}

/// Starts a connection that BlueZ does not finish, and gives up on it.
async fn abandoned_connect(fake: &FakeBluez) -> Bluez {
    let bluez = fake.bluez();
    fake.world().slow_connect = true;
    tokio::select! {
        opened = bluez.open(ADDRESS, || {}) => panic!("not finished yet: {:?}", opened.is_ok()),
        () = async {
            while fake.count("Connect") == 0 {
                sleep(Duration::from_millis(10)).await;
            }
        } => {}
    }
    assert_eq!(fake.count("Connect"), 1);
    assert!(is_held(&bluez));
    bluez
}

#[tokio::test]
async fn a_connection_made_after_its_cancellation_is_ended_before_the_release() {
    let fake = FakeBluez::new();
    let bluez = abandoned_connect(&fake).await;
    let release = bluez.release(ADDRESS);
    tokio::pin!(release);
    // BlueZ reports "not connected", which proves nothing while the request is open.
    let early = timeout(Duration::from_millis(500), &mut release).await;
    assert!(early.is_err(), "not released while BlueZ may still connect");
    assert_eq!(fake.count("Disconnect"), 1);
    // The cancelled request succeeds after all.
    fake.finish_connect(true).await;
    release.await.expect("confirmed");
    assert_eq!(fake.count("Disconnect"), 2, "the late connection was ended too");
    assert!(!fake.world().connected && !is_held(&bluez));
}

#[tokio::test]
async fn a_cancelled_connection_that_bluez_aborts_is_released() {
    let fake = FakeBluez::new();
    let bluez = abandoned_connect(&fake).await;
    let (released, ()) = tokio::join!(bluez.release(ADDRESS), async {
        sleep(Duration::from_millis(200)).await;
        fake.finish_connect(false).await;
    });
    released.expect("confirmed");
    assert!(!is_held(&bluez));
}

#[tokio::test]
async fn an_unanswered_request_keeps_the_lamp_held() {
    let fake = FakeBluez::new();
    let bluez = abandoned_connect(&fake).await;
    assert!(bluez.release(ADDRESS).await.is_err());
    assert!(is_held(&bluez));
    // Asked again later, as the scheduler does, after BlueZ has finished.
    fake.finish_connect(true).await;
    bluez.release(ADDRESS).await.expect("confirmed");
    assert!(!fake.world().connected && !is_held(&bluez));
}

/// Starts a connection that BlueZ does not finish before the D-Bus call itself times out.
async fn timed_out_connect(fake: &FakeBluez) -> Bluez {
    let bluez = Bluez {
        patience: Duration::from_millis(400),
        answer: Duration::from_millis(100),
        ..fake.bluez()
    };
    fake.world().slow_connect = true;
    let started = Instant::now();
    let opened = bluez.open(ADDRESS, || {}).await;
    assert!(opened.is_err(), "the local call gave up");
    assert!(
        started.elapsed() < CONNECT_TIMEOUT / 2,
        "because of its own time limit"
    );
    let world = fake.world();
    assert_eq!(world.pending.len(), 1, "BlueZ still works on the request");
    assert!(!world.connected);
    drop(world);
    bluez
}

#[tokio::test]
async fn a_local_timeout_does_not_settle_the_request() {
    let fake = FakeBluez::new();
    let bluez = timed_out_connect(&fake).await;
    // BlueZ reports "not connected", however often it is asked.
    for _ in 0..2 {
        let released = bluez.release(ADDRESS).await;
        assert!(released.is_err(), "released while BlueZ may still connect");
        assert!(is_held(&bluez));
    }
    // The request that timed out here succeeds there.
    fake.finish_connect(true).await;
    assert!(fake.world().connected && is_held(&bluez));
    bluez.release(ADDRESS).await.expect("confirmed");
    assert!(!fake.world().connected && !is_held(&bluez));
}

/// How this process stops seeing the answer to its request.
#[derive(Debug, Clone, Copy)]
enum Blindness {
    LocalTimeout,
    ConnectionLost,
    BusGaveUp,
    ObserverGone,
}

/// What happens to BlueZ afterwards, while it says that the lamp is not connected.
#[derive(Debug, Clone, Copy)]
enum Then {
    Nothing,
    DeviceRemoved,
    ServiceStopped,
    ServiceRestarted,
}

#[tokio::test]
async fn an_unseen_answer_is_settled_only_by_the_end_of_the_device_or_the_service() {
    use Blindness::{BusGaveUp, ConnectionLost, LocalTimeout, ObserverGone};
    use Then::{DeviceRemoved, Nothing, ServiceRestarted, ServiceStopped};
    let mut checks = tokio::task::JoinSet::new();
    for blindness in [LocalTimeout, ConnectionLost, BusGaveUp, ObserverGone] {
        for then in [Nothing, DeviceRemoved, ServiceStopped, ServiceRestarted] {
            checks.spawn(async move {
                let case = format!("{blindness:?}, then {then:?}");
                let fake = FakeBluez::new();
                let bluez = match blindness {
                    LocalTimeout => timed_out_connect(&fake).await,
                    _ => Bluez {
                        patience: Duration::from_millis(400),
                        ..abandoned_connect(&fake).await
                    },
                };
                match blindness {
                    LocalTimeout => {}
                    ConnectionLost => fake.cut_connections().await,
                    BusGaveUp => fake.give_up_connect().await,
                    ObserverGone => {
                        let mut held = bluez.held.table();
                        let device = held.get_mut(ADDRESS).expect("held");
                        // Nobody will ever send an answer through this channel.
                        device.attempt.as_mut().expect("a request").answer =
                            watch::channel(Answer::Awaited).1;
                    }
                }
                let early = bluez.release(ADDRESS).await;
                assert!(early.is_err() && is_held(&bluez), "{case}: {early:?}");
                match then {
                    Nothing => {}
                    DeviceRemoved => fake.world().listed = false,
                    ServiceStopped => fake.world().running = false,
                    ServiceRestarted => fake.restart(),
                }
                let confirmed = !matches!(then, Nothing);
                let result = bluez.release(ADDRESS).await;
                assert_eq!(result.is_ok(), confirmed, "{case}: {result:?}");
                assert_eq!(is_held(&bluez), !confirmed, "{case}");
            });
        }
    }
    while let Some(check) = checks.join_next().await {
        check.expect("case");
    }
}

#[tokio::test]
async fn a_failed_request_that_timed_out_locally_is_settled_by_the_late_answer() {
    let fake = FakeBluez::new();
    let bluez = timed_out_connect(&fake).await;
    assert!(bluez.release(ADDRESS).await.is_err());
    fake.finish_connect(false).await;
    bluez.release(ADDRESS).await.expect("confirmed");
    assert!(!is_held(&bluez));
}

#[tokio::test]
async fn an_open_request_also_keeps_a_closed_link_held() {
    let fake = FakeBluez::new();
    let bluez = Bluez {
        patience: Duration::from_millis(400),
        ..fake.bluez()
    };
    let link = open(&bluez).await;
    // The lamp is disconnected while another request of ours is open.
    fake.world().slow_connect = true;
    let service = current_service(&link.connection)
        .await
        .expect("answer")
        .expect("runs");
    let path = OwnedObjectPath::try_from(PATH).expect("path");
    let attempt = Attempt::start(&link.connection, service, &path);
    bluez.held.table().get_mut(ADDRESS).expect("held").attempt = Some(attempt);
    while fake.world().pending.is_empty() {
        sleep(Duration::from_millis(10)).await;
    }
    let closed = link.close().await;
    assert!(!fake.world().connected);
    assert_eq!(
        closed.expect_err("not confirmed").to_string(),
        "BlueZ has not finished an earlier connection request"
    );
    assert!(is_held(&bluez));
    fake.finish_connect(true).await;
    bluez.release(ADDRESS).await.expect("confirmed");
    assert!(!fake.world().connected && !is_held(&bluez));
}

// ----- the same through the scheduler --------------------------------------------------

/// Runs the driver, with a BlueZ that does not finish the first connection before the D-Bus call
/// times out, for one lamp that the room has under two spellings.
struct Contest {
    fake: FakeBluez,
    scheduler: Scheduler,
    handle: SchedulerHandle,
    first: DeviceId,
    second: DeviceId,
}

const UNFINISHED: &str = "BlueZ has not finished an earlier connection request";

impl Contest {
    fn start() -> Self {
        let fake = FakeBluez::new();
        fake.world().slow_connect = true;
        let mut registry = DriverRegistry::new();
        registry
            .register(SurpLifeDriver {
                simulated: SimulatedNetwork::new(),
                bluetooth: true,
                bluez: Bluez {
                    patience: Duration::from_millis(300),
                    answer: Duration::from_millis(100),
                    ..fake.bluez()
                },
            })
            .expect("registered");
        let limits = SchedulerLimits {
            shutdown: Duration::from_secs(2),
            ..SchedulerLimits::default()
        };
        let scheduler = Scheduler::start_with(registry, limits).expect("started");
        let light = |address: &str| DeviceId::new(Transport::Ble, address);
        let contest = Self {
            fake,
            handle: scheduler.handle(),
            scheduler,
            first: light(ADDRESS),
            second: light(&ADDRESS.to_lowercase()),
        };
        contest.show(&contest.first);
        // Either the release fails, or the lamp is taken for free and connected again.
        wait("the end of the first attempt", || {
            contest.state(&contest.first) == LinkState::DisconnectError(UNFINISHED.to_owned())
                || contest.fake.count("Connect") > 1
        });
        assert_eq!(contest.fake.count("Connect"), 1, "nobody else may connect");
        contest
    }

    fn show(&self, device: &DeviceId) {
        let colors = vec![Rgb8::default(); 18];
        let frame = OutputFrame {
            colors: colors.into(),
            rate: 20,
        };
        self.handle.publish(HashMap::from([(device.clone(), frame)]));
    }

    fn state(&self, device: &DeviceId) -> LinkState {
        let statuses = self.handle.statuses();
        statuses
            .get(device)
            .map_or(LinkState::Disconnected, |status| status.state.clone())
    }
}

fn wait(what: &str, condition: impl Fn() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < Duration::from_secs(8), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn nobody_connects_to_a_lamp_while_bluez_may_still_finish_an_older_request() {
    let contest = Contest::start();
    let fake = &contest.fake;
    // The other spelling wants the lamp now.
    contest.show(&contest.second);
    let releases = fake.count("Disconnect");
    wait("more attempts to release", || {
        assert_eq!(fake.count("Connect"), 1, "nobody else may connect");
        fake.count("Disconnect") >= releases + 2
    });
    assert_eq!(contest.state(&contest.second), LinkState::Waiting);
    assert_eq!(
        contest.state(&contest.first),
        LinkState::DisconnectError(UNFINISHED.to_owned())
    );

    // BlueZ connects the lamp after all. That connection is ended before the next one starts.
    fake.world().slow_connect = false;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fake.finish_connect(true));
    wait("the second spelling", || fake.count("Connect") == 2);
    assert!(!fake.world().overlapped, "never two connections at once");
    contest.scheduler.close().expect("everything released");
    assert!(!fake.world().connected);
}

#[test]
fn an_unfinished_request_is_reported_when_the_scheduler_stops() {
    let Contest { scheduler, first, .. } = Contest::start();
    let error = scheduler.close().expect_err("BlueZ may still connect the lamp");
    assert_eq!(error.devices, [(first, UNFINISHED.to_owned())]);
    assert!(error.drivers.is_empty(), "{error}");
}

/// The simulation behind a real message bus, which delivers, refuses and replaces answers by its
/// own rules: `cargo test -- --ignored a_real_bus`.
#[tokio::test]
#[ignore = "needs dbus-daemon"]
async fn a_real_bus_behaves_as_the_simulation_assumes() {
    use std::io::BufRead;

    struct Daemon(std::process::Child);
    impl Drop for Daemon {
        fn drop(&mut self) {
            self.0.kill().expect("stopped");
            self.0.wait().expect("stopped");
        }
    }

    let mut daemon = Daemon(
        std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("dbus-daemon"),
    );
    let mut address = String::new();
    std::io::BufReader::new(daemon.0.stdout.take().expect("output"))
        .read_line(&mut address)
        .expect("address");
    let address = address.trim();

    // An answer that comes after the local time limit still settles the request.
    let fake = FakeBluez::new();
    let service = fake.serve_on(address).await;
    let bluez = timed_out_connect(&fake).await;
    assert!(bluez.release(ADDRESS).await.is_err() && is_held(&bluez));
    fake.finish_connect(true).await;
    bluez.release(ADDRESS).await.expect("settled by the answer");
    assert!(!fake.world().connected && !is_held(&bluez));

    // When BlueZ ends, the bus answers in its place. That settles nothing; the end itself does.
    let bluez = timed_out_connect(&fake).await;
    assert!(bluez.release(ADDRESS).await.is_err() && is_held(&bluez));
    let unanswered = bluez.held.table()[ADDRESS].attempt.clone().expect("a request");
    fake.world().pending.clear();
    service.close().await.expect("closed");
    let _second_run = fake.serve_on(address).await;
    let mut answer = unanswered.answer.clone();
    let answer = answer.wait_for(|answer| *answer != Answer::Late).await;
    assert!(matches!(answer.as_deref(), Ok(Answer::Unknown(_))), "{answer:?}");
    assert!(!unanswered.is_settled());
    bluez
        .release(ADDRESS)
        .await
        .expect("settled by the end of that BlueZ");
    assert!(!is_held(&bluez));
}
