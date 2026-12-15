//! CoreBluetooth transport of the SurpLife driver (macOS).
//!
//! All CoreBluetooth objects live on one serial dispatch queue: the central manager delivers its
//! callbacks there, and this module sends its work there ([`Shared::run`]). Nothing else touches
//! them, so the async side only exchanges plain data with that queue.
//!
//! macOS does not tell an application the address of a device. Lamps that repeat it in their
//! advertisement keep the identity they have on other systems; others are identified by the UUID
//! that this Mac assigned to them (see [`endpoint`]).
#![expect(
    unsafe_code,
    reason = "Objective-C calls, all confined to the CoreBluetooth dispatch queue"
)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Weak};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AllocAnyThread as _, DefinedClass as _, define_class, msg_send};
use objc2_core_bluetooth::{
    CBAdvertisementDataLocalNameKey, CBAdvertisementDataManufacturerDataKey, CBCentralManager,
    CBCentralManagerDelegate, CBCentralManagerScanOptionAllowDuplicatesKey, CBCharacteristic,
    CBCharacteristicWriteType, CBManagerState, CBPeripheral, CBPeripheralDelegate, CBPeripheralState,
    CBService, CBUUID,
};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString, NSUUID,
};
use screenglow_core::protocol::{Advertisement, MANUFACTURER_ID, advertised_address, classify_advertisement};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, timeout};

use super::link::{GattChannels, LinkError};

const SERVICE: &str = "FFFF";
const WRITE: &str = "FF01";
const NOTIFY: &str = "FF02";

/// Waiting for the system to report the Bluetooth state, including a first permission dialog.
const READY_TIMEOUT: Duration = Duration::from_secs(5);
/// Searching for a lamp that was not seen yet in this session.
const FIND_TIMEOUT: Duration = Duration::from_secs(5);
/// Waiting for a known lamp to answer. The system itself would wait forever.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// Waiting for the services and characteristics.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);
/// Waiting for the system to report a lamp as disconnected.
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Between two looks at a state that has no reliable callback.
const POLL: Duration = Duration::from_millis(50);

/// What the system reports about its Bluetooth adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Adapter {
    Starting,
    On,
    Off,
    NotAllowed,
    Missing,
}

impl From<CBManagerState> for Adapter {
    fn from(state: CBManagerState) -> Self {
        match state {
            CBManagerState::PoweredOn => Self::On,
            CBManagerState::PoweredOff => Self::Off,
            CBManagerState::Unauthorized => Self::NotAllowed,
            CBManagerState::Unsupported => Self::Missing,
            _ => Self::Starting,
        }
    }
}

/// The steps of opening a connection, as the delegate reports them.
#[derive(Debug)]
enum Event {
    Connected,
    Disconnected,
    Services(Result<(), String>),
    Characteristics(Result<(), String>),
    Notifying(Result<(), String>),
}

/// A lamp this process has seen, and its connection if it has one.
struct Lamp {
    peripheral: Retained<CBPeripheral>,
    events: Option<mpsc::UnboundedSender<Event>>,
    notifications: Option<mpsc::Sender<Vec<u8>>>,
    connected: Option<watch::Sender<bool>>,
    /// Wakes a write that waits for space in the send buffer.
    writable: Option<oneshot::Sender<()>>,
    write: Option<Retained<CBCharacteristic>>,
    notify: Option<Retained<CBCharacteristic>>,
}

impl Lamp {
    fn new(peripheral: Retained<CBPeripheral>) -> Self {
        Self {
            peripheral,
            events: None,
            notifications: None,
            connected: None,
            writable: None,
            write: None,
            notify: None,
        }
    }

    fn state(&self) -> CBPeripheralState {
        // SAFETY: called on the queue of the central manager.
        unsafe { self.peripheral.state() }
    }

    fn report(&self, event: Event) {
        if let Some(events) = &self.events {
            let _ended = events.send(event);
        }
    }

    /// Forgets everything that belonged to one connection and tells its owner.
    fn disconnected(&mut self) {
        self.report(Event::Disconnected);
        if let Some(connected) = self.connected.take() {
            connected.send_replace(false);
        }
        self.events = None;
        self.notifications = None;
        self.writable = None;
        self.write = None;
        self.notify = None;
    }
}

/// An advertisement of a lamp, for everybody who searches at the moment.
type Sighting = (String, Advertisement);

/// The objects confined to the queue.
#[derive(Default)]
struct Radio {
    central: Option<Retained<CBCentralManager>>,
    /// The manager and the peripherals only keep weak references to their delegate.
    delegate: Option<Retained<Delegate>>,
    /// By the UUID this Mac assigned.
    lamps: HashMap<String, Lamp>,
    /// The UUID of each identity seen in this session.
    identities: HashMap<String, String>,
    searches: BTreeMap<u64, mpsc::UnboundedSender<Sighting>>,
    next_search: u64,
}

impl Radio {
    fn start_scan(&self) {
        let Some(central) = &self.central else { return };
        // SAFETY: the key and the value type are those CoreBluetooth documents for this option.
        unsafe {
            let yes = NSNumber::new_bool(true);
            let value: &AnyObject = yes.as_ref();
            let options =
                NSDictionary::from_slices(&[CBCentralManagerScanOptionAllowDuplicatesKey], &[value]);
            // Lamps do not advertise their service, so nothing can be filtered here.
            central.scanForPeripheralsWithServices_options(None, Some(&options));
        }
    }

    fn lamp(&mut self, peripheral: &CBPeripheral) -> Option<&mut Lamp> {
        self.lamps.get_mut(&uuid(peripheral))
    }

    /// The lamp with this identity, if this session or this Mac knows it.
    fn resolve(&mut self, identity: &str) -> Option<String> {
        if let Some(uuid) = self.identities.get(identity) {
            return Some(uuid.clone());
        }
        let wanted = NSUUID::from_string(&NSString::from_str(identity))?;
        // SAFETY: called on the queue with an array of UUIDs.
        let known = unsafe {
            self.central
                .as_ref()?
                .retrievePeripheralsWithIdentifiers(&NSArray::from_retained_slice(&[wanted]))
        };
        let peripheral = known.firstObject()?;
        let uuid = uuid(&peripheral);
        self.identities.insert(identity.to_owned(), uuid.clone());
        self.lamps
            .entry(uuid.clone())
            .or_insert_with(|| Lamp::new(peripheral));
        Some(uuid)
    }
}

/// The UUID this Mac assigned to a peripheral.
fn uuid(peripheral: &CBPeripheral) -> String {
    // SAFETY: the identifier is immutable.
    unsafe { peripheral.identifier() }.UUIDString().to_string()
}

fn cbuuid(text: &str) -> Retained<CBUUID> {
    // SAFETY: only called with the valid 16-bit UUIDs above.
    unsafe { CBUUID::UUIDWithString(&NSString::from_str(text)) }
}

struct Shared {
    queue: DispatchRetained<DispatchQueue>,
    /// Borrowed only by work that runs on `queue`.
    radio: RefCell<Radio>,
    adapter: watch::Sender<Adapter>,
}

// SAFETY: `radio` is the only part that is not thread-safe by itself. It is private, and every access
// goes through `on_queue`, which is only called by blocks and delegate callbacks on the serial `queue`,
// never by two threads at once. `Drop` moves its contents back to that queue.
unsafe impl Send for Shared {}
// SAFETY: see above.
unsafe impl Sync for Shared {}

impl fmt::Debug for Shared {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CoreBluetooth")
            .field("adapter", &*self.adapter.borrow())
            .finish_non_exhaustive()
    }
}

/// Carries the contents of the radio to its queue when they are dropped.
struct Leftovers(Radio);
// SAFETY: only moved to the queue that owned the contents, and dropped there.
unsafe impl Send for Leftovers {}

impl Drop for Shared {
    fn drop(&mut self) {
        let leftovers = Leftovers(self.radio.take());
        self.queue.exec_async(move || {
            let Leftovers(radio) = { leftovers };
            if let Some(central) = &radio.central {
                // SAFETY: on the queue of the manager; both calls are allowed in any state.
                unsafe {
                    central.setDelegate(None);
                    for lamp in radio.lamps.values() {
                        central.cancelPeripheralConnection(&lamp.peripheral);
                    }
                }
            }
        });
    }
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: DispatchQueue::new("org.patternity.screenglow.bluetooth", DispatchQueueAttr::SERIAL),
            radio: RefCell::default(),
            adapter: watch::channel(Adapter::Starting).0,
        })
    }

    /// Must be called on the queue.
    fn on_queue<T>(&self, work: impl FnOnce(&mut Radio) -> T) -> Option<T> {
        // CoreBluetooth queues its callbacks and never makes them from inside a call, so the borrow
        // is always free. If that changed, losing one event would be better than a second borrow.
        if let Ok(mut radio) = self.radio.try_borrow_mut() {
            Some(work(&mut radio))
        } else {
            tracing::error!("a Bluetooth callback arrived inside another one and was dropped");
            None
        }
    }

    /// Runs `work` on the queue and returns its result.
    async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&mut Radio) -> T + Send + 'static,
    ) -> Result<T, LinkError> {
        let (sender, result) = oneshot::channel();
        let shared = Arc::clone(self);
        self.queue.exec_async(move || {
            if let Some(value) = shared.on_queue(work) {
                let _gone = sender.send(value);
            }
        });
        result.await.map_err(|_| LinkError::Lost)
    }

    /// Runs `work` on the queue without waiting for it.
    fn post(self: &Arc<Self>, work: impl FnOnce(&mut Radio) + Send + 'static) {
        let shared = Arc::clone(self);
        self.queue.exec_async(move || {
            shared.on_queue(work);
        });
    }
}

struct DelegateState {
    shared: Weak<Shared>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "ScreenGlowBluetoothDelegate"]
    #[ivars = DelegateState]
    struct Delegate;

    // SAFETY: the protocol has no requirements of its own.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the signatures are those of the protocol; the manager calls them on its queue.
    unsafe impl CBCentralManagerDelegate for Delegate {
        #[unsafe(method(centralManagerDidUpdateState:))]
        fn updated(&self, central: &CBCentralManager) {
            // SAFETY: called on the queue of the manager.
            let adapter = Adapter::from(unsafe { central.state() });
            tracing::info!(?adapter, "Bluetooth state");
            self.handle(|radio| {
                if adapter != Adapter::On {
                    // The system reports nothing for the single lamps then.
                    for lamp in radio.lamps.values_mut() {
                        lamp.disconnected();
                    }
                }
                if adapter == Adapter::On && !radio.searches.is_empty() {
                    radio.start_scan();
                }
            });
            if let Some(shared) = self.ivars().shared.upgrade() {
                shared.adapter.send_replace(adapter);
            }
        }

        #[unsafe(method(centralManager:didDiscoverPeripheral:advertisementData:RSSI:))]
        fn discovered(
            &self,
            _central: &CBCentralManager,
            peripheral: &CBPeripheral,
            data: &NSDictionary<NSString, AnyObject>,
            rssi: &NSNumber,
        ) {
            let Some(advertisement) = advertisement(peripheral, data, rssi) else {
                return;
            };
            self.handle(|radio| {
                let uuid = uuid(peripheral);
                radio
                    .lamps
                    .entry(uuid.clone())
                    .or_insert_with(|| Lamp::new(retain(peripheral)));
                radio
                    .identities
                    .insert(advertisement.address.clone(), uuid.clone());
                radio
                    .searches
                    .retain(|_, search| search.send((uuid.clone(), advertisement.clone())).is_ok());
            });
        }

        #[unsafe(method(centralManager:didConnectPeripheral:))]
        fn connected(&self, _central: &CBCentralManager, peripheral: &CBPeripheral) {
            self.lamp(peripheral, |lamp| lamp.report(Event::Connected));
        }

        #[unsafe(method(centralManager:didFailToConnectPeripheral:error:))]
        fn failed(&self, _central: &CBCentralManager, peripheral: &CBPeripheral, _error: Option<&NSError>) {
            self.lamp(peripheral, Lamp::disconnected);
        }

        #[unsafe(method(centralManager:didDisconnectPeripheral:error:))]
        fn disconnected(
            &self,
            _central: &CBCentralManager,
            peripheral: &CBPeripheral,
            _error: Option<&NSError>,
        ) {
            self.lamp(peripheral, Lamp::disconnected);
        }
    }

    // SAFETY: the signatures are those of the protocol; peripherals call them on the manager's queue.
    unsafe impl CBPeripheralDelegate for Delegate {
        #[unsafe(method(peripheral:didDiscoverServices:))]
        fn services(&self, peripheral: &CBPeripheral, error: Option<&NSError>) {
            self.lamp(peripheral, |lamp| lamp.report(Event::Services(outcome(error))));
        }

        #[unsafe(method(peripheral:didDiscoverCharacteristicsForService:error:))]
        fn characteristics(&self, peripheral: &CBPeripheral, _service: &CBService, error: Option<&NSError>) {
            self.lamp(peripheral, |lamp| {
                lamp.report(Event::Characteristics(outcome(error)));
            });
        }

        #[unsafe(method(peripheral:didUpdateNotificationStateForCharacteristic:error:))]
        fn notifying(
            &self,
            peripheral: &CBPeripheral,
            _characteristic: &CBCharacteristic,
            error: Option<&NSError>,
        ) {
            self.lamp(peripheral, |lamp| lamp.report(Event::Notifying(outcome(error))));
        }

        #[unsafe(method(peripheral:didUpdateValueForCharacteristic:error:))]
        fn value(
            &self,
            peripheral: &CBPeripheral,
            characteristic: &CBCharacteristic,
            error: Option<&NSError>,
        ) {
            // SAFETY: called on the queue of the manager.
            let Some(value) = (unsafe { characteristic.value() }).filter(|_| error.is_none()) else {
                return;
            };
            self.lamp(peripheral, |lamp| {
                if let Some(notifications) = &lamp.notifications {
                    let _full = notifications.try_send(value.to_vec());
                }
            });
        }

        #[unsafe(method(peripheralIsReadyToSendWriteWithoutResponse:))]
        fn writable(&self, peripheral: &CBPeripheral) {
            self.lamp(peripheral, |lamp| {
                if let Some(waiting) = lamp.writable.take() {
                    let _gone = waiting.send(());
                }
            });
        }
    }
);

impl Delegate {
    fn new(shared: &Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(DelegateState {
            shared: Arc::downgrade(shared),
        });
        // SAFETY: the initializer of NSObject, for a fully initialized instance.
        unsafe { msg_send![super(this), init] }
    }

    fn handle(&self, work: impl FnOnce(&mut Radio)) {
        if let Some(shared) = self.ivars().shared.upgrade() {
            shared.on_queue(work);
        }
    }

    fn lamp(&self, peripheral: &CBPeripheral, work: impl FnOnce(&mut Lamp)) {
        self.handle(|radio| {
            if let Some(lamp) = radio.lamp(peripheral) {
                work(lamp);
            }
        });
    }
}

fn retain(peripheral: &CBPeripheral) -> Retained<CBPeripheral> {
    objc2::Message::retain(peripheral)
}

fn outcome(error: Option<&NSError>) -> Result<(), String> {
    error.map_or(Ok(()), |error| Err(error.localizedDescription().to_string()))
}

/// Recognizes a lamp by its advertisement.
fn advertisement(
    peripheral: &CBPeripheral,
    data: &NSDictionary<NSString, AnyObject>,
    rssi: &NSNumber,
) -> Option<Advertisement> {
    // SAFETY: the keys are constants of the framework; the values are checked for their class.
    let (local_name, manufacturer, alias) = unsafe {
        let name = data
            .objectForKey(CBAdvertisementDataLocalNameKey)
            .and_then(|value| value.downcast::<NSString>().ok())
            .map(|name| name.to_string());
        let manufacturer = data
            .objectForKey(CBAdvertisementDataManufacturerDataKey)
            .and_then(|value| value.downcast::<NSData>().ok())
            .map(|data| data.to_vec());
        (name, manufacturer, peripheral.name().map(|name| name.to_string()))
    };
    // The value starts with the company identifier, which other systems report separately.
    let payload = manufacturer.as_deref().and_then(|data| {
        let (company, payload) = data.split_at_checked(2)?;
        (u16::from_le_bytes([company[0], company[1]]) == MANUFACTURER_ID).then_some(payload)
    });
    let address = payload
        .and_then(|payload| advertised_address(local_name.as_deref().or(alias.as_deref())?, payload))
        .unwrap_or_else(|| uuid(peripheral));
    classify_advertisement(
        &address,
        local_name.as_deref(),
        alias.as_deref(),
        rssi.as_i16(),
        payload,
    )
}

/// Ends a search when it is dropped.
struct Search {
    shared: Arc<Shared>,
    id: u64,
    sightings: mpsc::UnboundedReceiver<Sighting>,
}

impl Drop for Search {
    fn drop(&mut self) {
        let id = self.id;
        self.shared.post(move |radio| {
            radio.searches.remove(&id);
            if let Some(central) = radio.central.as_ref().filter(|_| radio.searches.is_empty()) {
                // SAFETY: called on the queue; allowed in any state.
                unsafe { central.stopScan() };
            }
        });
    }
}

/// The Bluetooth stack of this process. Nothing is opened, and the user is not asked for permission,
/// before the first lamp or search needs it.
#[derive(Debug, Clone)]
pub(crate) struct CoreBluetooth {
    shared: Arc<Shared>,
}

impl CoreBluetooth {
    pub(crate) fn new() -> Self {
        Self {
            shared: Shared::new(),
        }
    }

    /// Starts the manager if necessary and waits until Bluetooth can be used.
    async fn ready(&self) -> Result<(), LinkError> {
        let delegate = Arc::clone(&self.shared);
        self.shared
            .run(move |radio| {
                if radio.central.is_some() {
                    return;
                }
                let delegate = Delegate::new(&delegate);
                // SAFETY: the queue is serial and the delegate is kept alive in `radio`.
                let central = unsafe {
                    CBCentralManager::initWithDelegate_queue(
                        CBCentralManager::alloc(),
                        Some(ProtocolObject::from_ref(&*delegate)),
                        Some(&delegate.queue()),
                    )
                };
                radio.central = Some(central);
                radio.delegate = Some(delegate);
            })
            .await?;
        let mut adapter = self.shared.adapter.subscribe();
        let state = timeout(
            READY_TIMEOUT,
            adapter.wait_for(|adapter| *adapter != Adapter::Starting),
        )
        .await
        .map_err(|_| LinkError::Timeout("the start of Bluetooth"))?
        .map_err(|_| LinkError::Lost)
        .map(|adapter| *adapter)?;
        let problem = match state {
            Adapter::On => return Ok(()),
            Adapter::Off => "Bluetooth is turned off",
            Adapter::NotAllowed => {
                "ScreenGlow may not use Bluetooth: allow it in System Settings → Privacy & Security → Bluetooth"
            }
            Adapter::Missing | Adapter::Starting => "This Mac has no usable Bluetooth",
        };
        Err(LinkError::Transport(problem.to_owned()))
    }

    async fn search(&self) -> Result<Search, LinkError> {
        let (sender, sightings) = mpsc::unbounded_channel();
        let id = self
            .shared
            .run(move |radio| {
                let id = radio.next_search;
                radio.next_search += 1;
                radio.searches.insert(id, sender);
                // Also restarts a running scan, which would not repeat what it already reported.
                radio.start_scan();
                id
            })
            .await?;
        Ok(Search {
            shared: Arc::clone(&self.shared),
            id,
            sightings,
        })
    }

    /// Everything that advertises as a SurpLife lamp within `duration`.
    pub(crate) async fn scan(&self, duration: Duration) -> Result<Vec<Advertisement>, LinkError> {
        self.ready().await?;
        let mut search = self.search().await?;
        let deadline = Instant::now() + duration;
        let mut found = BTreeMap::new();
        while let Ok(Some((uuid, advertisement))) =
            tokio::time::timeout_at(deadline, search.sightings.recv()).await
        {
            found.insert(uuid, advertisement);
        }
        Ok(found.into_values().collect())
    }

    /// The UUID of the lamp with `identity`, searching for it if this session has not seen it.
    async fn find(&self, identity: &str) -> Result<String, LinkError> {
        let wanted = identity.to_uppercase();
        let lookup = wanted.clone();
        if let Some(uuid) = self.shared.run(move |radio| radio.resolve(&lookup)).await? {
            return Ok(uuid);
        }
        let mut search = self.search().await?;
        timeout(FIND_TIMEOUT, async {
            while let Some((uuid, advertisement)) = search.sightings.recv().await {
                if advertisement.address.to_uppercase() == wanted {
                    return Some(uuid);
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
        .ok_or(LinkError::NotAdvertising)
    }

    /// Connects to the lamp with `identity` and finds its characteristics.
    pub(crate) async fn open(
        &self,
        identity: &str,
        found: &(dyn Fn() + Send + Sync),
    ) -> Result<AppleGatt, LinkError> {
        self.ready().await?;
        let uuid = self.find(identity).await?;
        let (events, received) = mpsc::unbounded_channel();
        let name = uuid.clone();
        let started = self
            .shared
            .run(move |radio| {
                let Radio {
                    central: Some(central),
                    delegate: Some(delegate),
                    lamps,
                    ..
                } = radio
                else {
                    return false;
                };
                let Some(lamp) = lamps.get_mut(&name) else {
                    return false;
                };
                // Whoever had this lamp before lost it: the scheduler opens one connection at a time.
                lamp.disconnected();
                lamp.events = Some(events);
                // SAFETY: on the queue; the delegate is kept alive in `radio`.
                unsafe {
                    lamp.peripheral
                        .setDelegate(Some(ProtocolObject::from_ref(&**delegate)));
                    central.connectPeripheral_options(&lamp.peripheral, None);
                }
                true
            })
            .await?;
        if !started {
            return Err(LinkError::NotAdvertising);
        }
        // From here on dropping `gatt` also ends a connection that is still being made.
        let mut gatt = AppleGatt {
            shared: Arc::clone(&self.shared),
            uuid,
            events: received,
            capacity: 20,
            closed: false,
        };
        match timeout(CONNECT_TIMEOUT, gatt.events.recv()).await {
            Ok(Some(Event::Connected)) => found(),
            Ok(_) => return Err(LinkError::Lost),
            Err(_) => return Err(LinkError::NotAdvertising),
        }
        timeout(DISCOVERY_TIMEOUT, gatt.discover())
            .await
            .map_err(|_| LinkError::Timeout("GATT discovery"))??;
        Ok(gatt)
    }

    /// Makes sure that this process neither has nor attempts a connection to the lamp.
    pub(crate) async fn release(&self, identity: &str) -> Result<(), LinkError> {
        let identity = identity.to_uppercase();
        let uuid = self
            .shared
            .run(move |radio| radio.identities.get(&identity).cloned())
            .await?;
        // A lamp this session never saw was never connected.
        match uuid {
            Some(uuid) => disconnect(&self.shared, &uuid).await,
            None => Ok(()),
        }
    }
}

/// Ends a connection or an attempt, and waits until the system reports the lamp as disconnected.
async fn disconnect(shared: &Arc<Shared>, uuid: &str) -> Result<(), LinkError> {
    let deadline = Instant::now() + DISCONNECT_TIMEOUT;
    loop {
        let name = uuid.to_owned();
        let free = shared
            .run(move |radio| {
                let (Some(central), Some(lamp)) = (&radio.central, radio.lamps.get(&name)) else {
                    return true;
                };
                // Without power there is no connection, and the state of a peripheral is stale.
                // SAFETY: called on the queue of the manager.
                let powered = unsafe { central.state() } == CBManagerState::PoweredOn;
                if !powered || lamp.state() == CBPeripheralState::Disconnected {
                    return true;
                }
                // Asking again does no harm, and an attempt may become a connection in between.
                // SAFETY: as above.
                unsafe { central.cancelPeripheralConnection(&lamp.peripheral) };
                false
            })
            .await?;
        if free {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(LinkError::Transport(
                "macOS has not confirmed the end of the connection".to_owned(),
            ));
        }
        sleep(POLL).await;
    }
}

impl Delegate {
    /// The queue the manager has to use.
    fn queue(&self) -> DispatchRetained<DispatchQueue> {
        self.ivars()
            .shared
            .upgrade()
            .map(|shared| shared.queue.clone())
            .expect("the radio exists while its manager is created")
    }
}

/// What happened to an attempt to write.
enum Write {
    Sent,
    /// The send buffer is full; the receiver wakes when it has space again.
    Full(oneshot::Receiver<()>),
    Lost,
}

/// A connection owned by exactly one scheduler task.
#[derive(Debug)]
pub(crate) struct AppleGatt {
    shared: Arc<Shared>,
    uuid: String,
    events: mpsc::UnboundedReceiver<Event>,
    /// Longest write without response.
    capacity: usize,
    closed: bool,
}

impl AppleGatt {
    /// Runs `work` for this lamp; `None` if the lamp is gone.
    async fn with<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Lamp) -> T + Send + 'static,
    ) -> Result<T, LinkError> {
        let uuid = self.uuid.clone();
        self.shared
            .run(move |radio| radio.lamps.get_mut(&uuid).map(work))
            .await?
            .ok_or(LinkError::Lost)
    }

    async fn discover(&mut self) -> Result<(), LinkError> {
        // SAFETY (this and the following calls): on the queue, for a connected peripheral.
        self.with(|lamp| unsafe {
            let service = NSArray::from_retained_slice(&[cbuuid(SERVICE)]);
            lamp.peripheral.discoverServices(Some(&service));
        })
        .await?;
        match self.events.recv().await {
            Some(Event::Services(result)) => result.map_err(LinkError::Transport)?,
            _ => return Err(LinkError::Lost),
        }
        let asked = self
            .with(|lamp| unsafe {
                let wanted = cbuuid(SERVICE);
                let services = lamp.peripheral.services();
                let service = services
                    .iter()
                    .flat_map(|services| services.iter())
                    .find(|service| *service.UUID() == *wanted);
                let Some(service) = service else { return false };
                let characteristics = NSArray::from_retained_slice(&[cbuuid(WRITE), cbuuid(NOTIFY)]);
                lamp.peripheral
                    .discoverCharacteristics_forService(Some(&characteristics), &service);
                true
            })
            .await?;
        if !asked {
            return Err(LinkError::Transport(
                "the lamp has no SurpLife service".to_owned(),
            ));
        }
        match self.events.recv().await {
            Some(Event::Characteristics(result)) => result.map_err(LinkError::Transport)?,
            _ => return Err(LinkError::Lost),
        }
        let capacity = self
            .with(|lamp| unsafe {
                for service in lamp.peripheral.services().iter().flat_map(|all| all.iter()) {
                    for characteristic in service.characteristics().iter().flat_map(|all| all.iter()) {
                        let uuid = characteristic.UUID();
                        if *uuid == *cbuuid(WRITE) {
                            lamp.write = Some(characteristic);
                        } else if *uuid == *cbuuid(NOTIFY) {
                            lamp.notify = Some(characteristic);
                        }
                    }
                }
                (lamp.write.is_some() && lamp.notify.is_some()).then(|| {
                    lamp.peripheral
                        .maximumWriteValueLengthForType(CBCharacteristicWriteType::WithoutResponse)
                })
            })
            .await?
            .ok_or_else(|| LinkError::Transport("the lamp lacks FF01 or FF02".to_owned()))?;
        self.capacity = capacity;
        tracing::debug!(capacity, "CoreBluetooth GATT session ready");
        Ok(())
    }

    pub(crate) fn max_write(&self) -> usize {
        self.capacity
    }

    /// The system negotiates the ATT MTU by itself, mostly right after connecting: wait for it briefly.
    pub(crate) async fn acquire_mtu(&mut self) -> Result<usize, LinkError> {
        for attempt in 0..10 {
            if attempt > 0 {
                sleep(Duration::from_millis(40)).await;
            }
            self.capacity = self
                // SAFETY: called on the queue.
                .with(|lamp| unsafe {
                    lamp.peripheral
                        .maximumWriteValueLengthForType(CBCharacteristicWriteType::WithoutResponse)
                })
                .await?;
            if self.capacity >= 87 {
                break;
            }
        }
        Ok(self.capacity + 3)
    }

    pub(crate) async fn write(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        if frame.len() > self.capacity {
            return Err(LinkError::Capacity {
                capacity: self.capacity,
                required: frame.len(),
            });
        }
        loop {
            let frame = frame.to_vec();
            let result = self
                // SAFETY: on the queue, for a characteristic of this connected peripheral.
                .with(move |lamp| unsafe {
                    let Some(characteristic) = lamp
                        .write
                        .clone()
                        .filter(|_| lamp.state() == CBPeripheralState::Connected)
                    else {
                        return Write::Lost;
                    };
                    if !lamp.peripheral.canSendWriteWithoutResponse() {
                        let (sender, space) = oneshot::channel();
                        lamp.writable = Some(sender);
                        return Write::Full(space);
                    }
                    lamp.peripheral.writeValue_forCharacteristic_type(
                        &NSData::with_bytes(&frame),
                        &characteristic,
                        CBCharacteristicWriteType::WithoutResponse,
                    );
                    Write::Sent
                })
                .await?;
            match result {
                Write::Sent => return Ok(()),
                Write::Full(space) => space.await.map_err(|_| LinkError::Lost)?,
                Write::Lost => return Err(LinkError::Lost),
            }
        }
    }

    pub(crate) async fn start_notifications(&mut self) -> Result<GattChannels, LinkError> {
        let (sender, notifications) = mpsc::channel(32);
        let (state, connected) = watch::channel(true);
        let subscribed = self
            // SAFETY: on the queue, for a characteristic of this connected peripheral.
            .with(move |lamp| unsafe {
                let Some(characteristic) = lamp
                    .notify
                    .clone()
                    .filter(|_| lamp.state() == CBPeripheralState::Connected)
                else {
                    return false;
                };
                lamp.notifications = Some(sender);
                lamp.connected = Some(state);
                lamp.peripheral
                    .setNotifyValue_forCharacteristic(true, &characteristic);
                true
            })
            .await?;
        if !subscribed {
            return Err(LinkError::Lost);
        }
        match self.events.recv().await {
            Some(Event::Notifying(result)) => result.map_err(LinkError::Transport)?,
            _ => return Err(LinkError::Lost),
        }
        Ok(GattChannels {
            notifications,
            connected,
        })
    }

    pub(crate) async fn close(mut self) -> Result<(), LinkError> {
        let result = disconnect(&self.shared, &self.uuid).await;
        self.closed = result.is_ok();
        result
    }
}

impl Drop for AppleGatt {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        let uuid = std::mem::take(&mut self.uuid);
        self.shared.post(move |radio| {
            if let (Some(central), Some(lamp)) = (&radio.central, radio.lamps.get(&uuid)) {
                // SAFETY: on the queue; ends a connection as well as an attempt.
                unsafe { central.cancelPeripheralConnection(&lamp.peripheral) };
            }
        });
    }
}
