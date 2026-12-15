//! Tests against a simulated BlueZ on private D-Bus connections, without Bluetooth.
//!
//! The simulation answers like BlueZ is documented to, and in ways it should not. It shows that
//! this code draws the right conclusions from such answers, not that a real BlueZ gives them.

use super::*;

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
        }
    }

    fn count(&self, call: &str) -> usize {
        self.world().calls.iter().filter(|made| *made == call).count()
    }

    /// A new client connection, served by a task of its own.
    pub(super) fn accept(&self) -> Builder<'static> {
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

    /// Breaks every open client connection, as a crash of the bus would.
    async fn cut_connections(&self) {
        let links = std::mem::take(&mut self.world().links);
        for link in links {
            link.close().await.expect("closed");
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
        if !self.world().running {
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
                if self.world().slow_connect {
                    self.world().pending.push((service.clone(), request.clone()));
                    return;
                }
                self.world().connected = true;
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
