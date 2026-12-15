//! A minimal BlueZ adapter over D-Bus, reproducing the reference's Bleak calls.
//!
//! The sequence is: look up a known `Device1` (2 s), otherwise scan for the exact address
//! (6 s); open a dedicated D-Bus connection for the link; `Connect` unless already connected
//! and wait for `ServicesResolved`; resolve the SurpLife service and characteristics; use the
//! characteristic `MTU` property or `AcquireWrite` to learn the write capacity; subscribe with
//! `StartNotify`; write with `WriteValue` and `type=command`. Discovery runs only for an
//! explicit search or for a configured device BlueZ does not know yet.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use screenglow_core::protocol::{
    Advertisement, MANUFACTURER_ID, NOTIFY_UUID, SERVICE_UUID, WRITE_UUID, classify_advertisement,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};
use zbus::connection::Builder;
use zbus::message::Type as MessageType;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant};

use super::link::{GattChannels, LinkError};

const BLUEZ: &str = "org.bluez";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const SERVICE: &str = "org.bluez.GattService1";
const CHARACTERISTIC: &str = "org.bluez.GattCharacteristic1";
const IN_PROGRESS: &str = "org.bluez.Error.InProgress";
const NOT_CONNECTED: &str = "org.bluez.Error.NotConnected";

/// Time allowed for the known-device lookup.
const CACHE_LOOKUP: Duration = Duration::from_secs(2);
/// Time allowed to find an unknown device by scanning.
const FIND_SCAN: Duration = Duration::from_secs(6);
/// Time allowed to connect and resolve services.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(9);
/// Time allowed for a disconnect to be confirmed.
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Time BlueZ has to answer an ordinary request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Time BlueZ has to answer a request on the connection of a link, including `Connect`. It limits
/// how long we wait, not how long BlueZ works: see [`Attempt`].
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(45);
/// Polling interval while waiting for a scanned device.
const SCAN_POLL: Duration = Duration::from_millis(250);
/// Polling interval while waiting for a disconnect.
const STATE_POLL: Duration = Duration::from_millis(100);
/// Pause before retrying a write that BlueZ reported as in progress.
const IN_PROGRESS_RETRY: Duration = Duration::from_millis(10);
/// Notifications buffered per link.
const NOTIFICATION_CAPACITY: usize = 32;

type Properties = HashMap<String, OwnedVariant>;
type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;
type PropertiesChanged = (String, HashMap<String, OwnedVariant>, Vec<String>);

/// Opens connections to the system bus, or to a simulated BlueZ in tests.
#[derive(Debug, Clone)]
enum Bus {
    System,
    #[cfg(test)]
    Simulated(tests::FakeBluez),
}

impl Bus {
    async fn connect(&self, request: Duration) -> Result<Connection, LinkError> {
        let builder = match self {
            Self::System => Builder::system(),
            #[cfg(test)]
            Self::Simulated(bluez) => bluez.accept(),
        };
        builder
            .method_timeout(request)
            .build()
            .await
            .map_err(|error| transport(&error))
    }
}

fn transport(error: &zbus::Error) -> LinkError {
    LinkError::Transport(error.to_string())
}

/// Whether the error says that BlueZ itself is not running.
fn is_service_gone(error: &zbus::Error) -> bool {
    use zbus::fdo::Error::{NameHasNoOwner, ServiceUnknown};
    // zbus reports the standard D-Bus errors as a type of their own, not by name.
    matches!(error, zbus::Error::FDO(error)
        if matches!(**error, ServiceUnknown(_) | NameHasNoOwner(_)))
}

/// Whether the error says that there is no such object, or not with this interface.
fn is_object_missing(error: &zbus::Error) -> bool {
    use zbus::fdo::Error::{UnknownInterface, UnknownMethod, UnknownObject};
    matches!(error, zbus::Error::FDO(error)
        if matches!(**error, UnknownObject(_) | UnknownMethod(_) | UnknownInterface(_)))
}

/// Whether the error only says that no answer came. The bus sends it in the place of a service
/// that did not answer, so it says nothing about what the service did or still does.
fn is_missing_answer(error: &zbus::Error) -> bool {
    use zbus::fdo::Error::{Disconnected, NoReply, TimedOut, Timeout};
    matches!(error, zbus::Error::FDO(error)
        if matches!(**error, NoReply(_) | Timeout(_) | TimedOut(_) | Disconnected(_)))
}

/// The name of an error BlueZ defines, such as `org.bluez.Error.NotConnected`.
fn method_error_name(error: &zbus::Error) -> Option<&str> {
    match error {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str()),
        _ => None,
    }
}

fn unwrap_variant<'a>(value: &'a Variant<'a>) -> &'a Variant<'a> {
    match value {
        Variant::Variant(inner) => unwrap_variant(inner),
        other => other,
    }
}

fn text<'a>(properties: &'a Properties, key: &str) -> Option<&'a str> {
    let value = properties.get(key)?;
    <&str>::try_from(unwrap_variant(value)).ok()
}

fn object_path<'a>(properties: &'a Properties, key: &str) -> Option<&'a str> {
    match unwrap_variant(properties.get(key)?) {
        Variant::ObjectPath(path) => Some(path.as_str()),
        _ => None,
    }
}

fn flag(properties: &Properties, key: &str) -> Option<bool> {
    bool::try_from(unwrap_variant(properties.get(key)?)).ok()
}

fn bytes(value: &Variant<'_>) -> Option<Vec<u8>> {
    match unwrap_variant(value) {
        Variant::Array(array) => array
            .inner()
            .iter()
            .map(|item| u8::try_from(unwrap_variant(item)).ok())
            .collect(),
        _ => None,
    }
}

fn strings(value: &Variant<'_>) -> Vec<String> {
    match unwrap_variant(value) {
        Variant::Array(array) => array
            .inner()
            .iter()
            .filter_map(|item| <&str>::try_from(unwrap_variant(item)).ok().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn manufacturer_data(properties: &Properties, company: u16) -> Option<Vec<u8>> {
    let Variant::Dict(entries) = unwrap_variant(properties.get("ManufacturerData")?) else {
        return None;
    };
    entries.iter().find_map(|(key, value)| {
        (u16::try_from(unwrap_variant(key)).ok() == Some(company))
            .then(|| bytes(value))
            .flatten()
    })
}

async fn managed_objects(connection: &Connection) -> zbus::Result<ManagedObjects> {
    connection
        .call_method(Some(BLUEZ), "/", Some(OBJECT_MANAGER), "GetManagedObjects", &())
        .await?
        .body()
        .deserialize()
}

async fn properties(
    connection: &Connection,
    path: &OwnedObjectPath,
    interface: &str,
) -> zbus::Result<Properties> {
    connection
        .call_method(
            Some(BLUEZ),
            path.as_str(),
            Some(PROPERTIES),
            "GetAll",
            &(interface,),
        )
        .await?
        .body()
        .deserialize()
}

async fn call(
    connection: &Connection,
    path: &OwnedObjectPath,
    interface: &str,
    method: &str,
) -> zbus::Result<()> {
    connection
        .call_method(Some(BLUEZ), path.as_str(), Some(interface), method, &())
        .await
        .map(drop)
}

async fn property_changes(connection: &Connection, path: &OwnedObjectPath) -> zbus::Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(BLUEZ)
        .interface(PROPERTIES)
        .member("PropertiesChanged")
        .path(path.as_str())
        .build()?;
    MessageStream::for_match_rule(rule, connection, None).await
}

/// The live `Device1` of a known address on a powered adapter, unless it is blocked.
fn known_device(objects: &ManagedObjects, address: &str) -> Option<OwnedObjectPath> {
    objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let device = interfaces.get(DEVICE)?;
            if !text(device, "Address")?.eq_ignore_ascii_case(address)
                || flag(device, "Blocked") == Some(true)
            {
                return None;
            }
            let adapter_path = text(device, "Adapter")?;
            let adapter = objects
                .iter()
                .find(|(candidate, _)| candidate.as_str() == adapter_path)
                .and_then(|(_, interfaces)| interfaces.get(ADAPTER))?;
            (flag(adapter, "Powered") == Some(true)).then(|| path.clone())
        })
        .min_by(|a, b| a.as_str().cmp(b.as_str()))
}

/// The first powered adapter in path order (hci0 before hci1).
fn default_adapter(objects: &ManagedObjects) -> Option<OwnedObjectPath> {
    let mut adapters: Vec<&OwnedObjectPath> = objects
        .iter()
        .filter(|(_, interfaces)| {
            interfaces
                .get(ADAPTER)
                .and_then(|adapter| flag(adapter, "Powered"))
                == Some(true)
        })
        .map(|(path, _)| path)
        .collect();
    adapters.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    adapters.first().map(|path| (*path).clone())
}

/// Runs `body` while LE discovery is active on the default adapter.
async fn with_discovery<T>(
    connection: &Connection,
    body: impl AsyncFnOnce(&OwnedObjectPath) -> zbus::Result<T>,
) -> zbus::Result<Option<T>> {
    let objects = managed_objects(connection).await?;
    let Some(adapter) = default_adapter(&objects) else {
        return Ok(None);
    };
    let filter: HashMap<&str, Variant<'_>> = HashMap::from([
        ("Transport", Variant::from("le")),
        ("DuplicateData", Variant::from(false)),
    ]);
    connection
        .call_method(
            Some(BLUEZ),
            adapter.as_str(),
            Some(ADAPTER),
            "SetDiscoveryFilter",
            &(filter,),
        )
        .await?;
    if let Err(error) = call(connection, &adapter, ADAPTER, "StartDiscovery").await
        && method_error_name(&error) != Some(IN_PROGRESS)
    {
        return Err(error);
    }
    let result = body(&adapter).await;
    if let Err(error) = call(connection, &adapter, ADAPTER, "StopDiscovery").await {
        tracing::debug!(%error, "stopping discovery");
    }
    result.map(Some)
}

/// One run of BlueZ. A request it received ends with it. A bus never gives a unique name to a
/// second client, and a restarted bus has another identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Service {
    bus: String,
    name: String,
}

/// The BlueZ that runs now, if any.
async fn current_service(connection: &Connection) -> zbus::Result<Option<Service>> {
    let owner = connection
        .call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &(BLUEZ,))
        .await;
    let name = match owner {
        Ok(reply) => reply.body().deserialize()?,
        Err(error) if is_service_gone(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let bus = connection
        .call_method(Some(BUS), BUS_PATH, Some(BUS), "GetId", &())
        .await?
        .body()
        .deserialize()?;
    Ok(Some(Service { bus, name }))
}

/// What is known about the answer to a `Connect` request.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Answer {
    /// None yet.
    Awaited,
    /// None within the time limit of a D-Bus call. It can still come.
    Late,
    /// BlueZ answered, or the bus refused to deliver the request. Either way the request cannot
    /// connect the device any more.
    Given(Result<(), String>),
    /// None can be received any more, for the given reason.
    Unknown(String),
}

/// A `Connect` request that outlives the attempt that sent it. BlueZ goes on working on it when
/// we stop waiting, and can still connect the device afterwards.
///
/// Only [`Answer::Given`] proves that BlueZ has finished. A time limit on our side, a lost D-Bus
/// connection or the end of the observer proves nothing.
#[derive(Debug, Clone)]
struct Attempt {
    /// The BlueZ that got the request.
    service: Service,
    answer: watch::Receiver<Answer>,
    _observer: Arc<Observer>,
}

/// The task that waits for the answer, for as long as anyone needs to know it.
#[derive(Debug)]
struct Observer(JoinHandle<()>);

impl Drop for Observer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Attempt {
    fn start(connection: &Connection, service: Service, device: &OwnedObjectPath) -> Self {
        let (answers, answer) = watch::channel(Answer::Awaited);
        let (connection, name, device) = (connection.clone(), service.name.clone(), device.clone());
        let observer = tokio::spawn(async move {
            let late = || drop(answers.send_replace(Answer::Late));
            let answer = request_connect(&connection, &name, &device, late).await;
            tracing::debug!(device = device.as_str(), ?answer, "a connection request ended");
            answers.send_replace(answer);
        });
        Self {
            service,
            answer,
            _observer: Arc::new(Observer(observer)),
        }
    }

    /// Waits for the answer, but not beyond the time limit of a D-Bus call.
    async fn result(&mut self) -> Result<(), LinkError> {
        let answer = self.answer.wait_for(|answer| *answer != Answer::Awaited).await;
        match answer.as_deref() {
            Ok(Answer::Given(Ok(()))) => Ok(()),
            Ok(Answer::Given(Err(error)) | Answer::Unknown(error)) => {
                Err(LinkError::Transport(error.clone()))
            }
            Ok(Answer::Late) => Err(LinkError::Timeout("connect")),
            Ok(Answer::Awaited) | Err(_) => Err(LinkError::Lost),
        }
    }

    /// Whether BlueZ has finished with the request.
    fn is_settled(&self) -> bool {
        matches!(*self.answer.borrow(), Answer::Given(_))
    }
}

/// Asks the given BlueZ to connect a device and waits for its answer as long as the D-Bus
/// connection lives. `late` runs when the time limit of an ordinary call has passed.
///
/// An ordinary call forgets the request after its time limit, and the answer is lost.
async fn request_connect(
    connection: &Connection,
    service: &str,
    device: &OwnedObjectPath,
    late: impl FnOnce(),
) -> Answer {
    let request = zbus::Message::method_call(device.as_str(), "Connect")
        .destination(service)
        .interface(DEVICE)
        .build(&());
    let request = match request {
        Ok(request) => request,
        Err(error) => return Answer::Given(Err(error.to_string())),
    };
    let serial = request.primary_header().serial_num();
    // Opened first, so no answer is missed.
    let mut messages = MessageStream::from(connection);
    if let Err(error) = connection.send(&request).await {
        // It may have left before the connection broke.
        return Answer::Unknown(error.to_string());
    }
    let answer = async {
        while let Some(message) = messages.next().await {
            match message {
                Ok(message) if message.header().reply_serial() == Some(serial) => return verdict(&message),
                Ok(_) => {}
                Err(error) => return Answer::Unknown(error.to_string()),
            }
        }
        Answer::Unknown("the D-Bus connection ended".to_owned())
    };
    tokio::pin!(answer);
    if let Some(limit) = connection.method_timeout() {
        match timeout(limit, &mut answer).await {
            Ok(answer) => return answer,
            Err(_) => late(),
        }
    }
    answer.await
}

/// What a reply to `Connect` says about the request.
fn verdict(reply: &zbus::Message) -> Answer {
    if reply.message_type() == MessageType::MethodReturn {
        return Answer::Given(Ok(()));
    }
    let error = zbus::Error::from(reply.clone());
    if is_missing_answer(&error) {
        Answer::Unknown(error.to_string())
    } else {
        Answer::Given(Err(error.to_string()))
    }
}

/// A device this process asked BlueZ to connect.
#[derive(Debug, Clone)]
struct HeldDevice {
    path: OwnedObjectPath,
    /// The request to connect, until BlueZ is known to have finished with it.
    attempt: Option<Attempt>,
}

impl HeldDevice {
    /// The request with which BlueZ can still connect the device, whatever its state is now.
    fn open_request(&self) -> Option<&Attempt> {
        self.attempt.as_ref().filter(|attempt| !attempt.is_settled())
    }
}

/// The devices this process asked BlueZ to connect and has not seen disconnected since.
#[derive(Debug, Clone, Default)]
struct Held(Arc<Mutex<HashMap<String, HeldDevice>>>);

impl Held {
    fn table(&self) -> std::sync::MutexGuard<'_, HashMap<String, HeldDevice>> {
        self.0.lock().expect("BlueZ connection table lock poisoned")
    }
}

/// BlueZ access shared by all links.
#[derive(Debug)]
pub(crate) struct Bluez {
    bus: Bus,
    held: Held,
    /// Time allowed for a disconnect to be confirmed.
    patience: Duration,
    /// Time BlueZ has to answer a request on the connection of a link.
    answer: Duration,
}

impl Bluez {
    pub(crate) fn new() -> Self {
        Self {
            bus: Bus::System,
            held: Held::default(),
            patience: DISCONNECT_TIMEOUT,
            answer: ATTEMPT_TIMEOUT,
        }
    }

    /// Finds and connects a device by address; `found` runs once the device is located.
    pub(crate) async fn open(&self, address: &str, found: impl FnOnce()) -> Result<BluezGatt, LinkError> {
        let bus = self.bus.connect(REQUEST_TIMEOUT).await?;
        let cached = timeout(CACHE_LOOKUP, managed_objects(&bus))
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|objects| known_device(&objects, address));
        let device = match cached {
            Some(device) => device,
            None => find_device(&bus, address)
                .await?
                .ok_or(LinkError::NotAdvertising)?,
        };
        found();
        // A dedicated connection per link, as Bleak uses, so BlueZ does not restore the
        // notification subscriptions of a previous session on reconnect.
        let connection = self.bus.connect(self.answer).await?;
        // From here on BlueZ may hold a connection, whatever happens to this future. If this
        // fails or is dropped, `release` ends the connection and confirms it.
        let requested = |attempt| {
            let device = HeldDevice {
                path: device.clone(),
                attempt,
            };
            self.held.table().insert(address.to_owned(), device);
        };
        requested(None);
        timeout(
            CONNECT_TIMEOUT,
            connect(&connection, &device, |attempt| requested(Some(attempt))),
        )
        .await
        .map_err(|_| LinkError::Timeout("connect"))??;
        let (write, notify, max_write) = timeout(REQUEST_TIMEOUT, resolve(&connection, &device))
            .await
            .map_err(|_| LinkError::Timeout("service discovery"))??;
        let (connected_tx, connected_rx) = watch::channel(true);
        let monitor = tokio::spawn(monitor_connection(
            connection.clone(),
            device.clone(),
            connected_tx,
        ));
        Ok(BluezGatt {
            connection,
            write,
            notify,
            max_write,
            connected: connected_rx,
            tasks: vec![monitor],
            address: address.to_owned(),
            held: self.held.clone(),
            patience: self.patience,
        })
    }

    /// Ends a connection or connection attempt this process may have left behind, and returns
    /// only once BlueZ confirmed that the device is disconnected.
    pub(crate) async fn release(&self, address: &str) -> Result<(), LinkError> {
        if !self.held.table().contains_key(address) {
            return Ok(());
        }
        // The connection of the failed link may itself be the problem, so use a new one.
        let bus = self.bus.connect(REQUEST_TIMEOUT).await?;
        end_connection(&bus, &self.held, address, self.patience).await
    }

    /// Scans for compatible devices.
    pub(crate) async fn scan(&self, duration: Duration) -> Result<Vec<Advertisement>, LinkError> {
        let bus = self.bus.connect(REQUEST_TIMEOUT).await?;
        let found = with_discovery(&bus, async |adapter: &OwnedObjectPath| {
            sleep(duration).await;
            let objects = managed_objects(&bus).await?;
            let prefix = format!("{}/", adapter.as_str());
            Ok(objects
                .iter()
                .filter(|(path, _)| path.as_str().starts_with(&prefix))
                .filter_map(|(_, interfaces)| interfaces.get(DEVICE))
                .filter(|device| device.contains_key("RSSI"))
                .filter_map(|device| {
                    let address = text(device, "Address")?;
                    let rssi = device
                        .get("RSSI")
                        .and_then(|value| i16::try_from(unwrap_variant(value)).ok())
                        .unwrap_or(-127);
                    let data = manufacturer_data(device, MANUFACTURER_ID);
                    classify_advertisement(
                        address,
                        text(device, "Name"),
                        text(device, "Alias"),
                        rssi,
                        data.as_deref(),
                    )
                })
                .collect::<Vec<_>>())
        })
        .await
        .map_err(|error| transport(&error))?;
        let Some(mut devices) = found else {
            return Err(LinkError::Transport("No powered Bluetooth adapter".to_owned()));
        };
        devices.sort_by(|a, b| a.address.cmp(&b.address));
        Ok(devices)
    }
}

/// Scans until the exact address advertises.
async fn find_device(bus: &Connection, address: &str) -> Result<Option<OwnedObjectPath>, LinkError> {
    let found = with_discovery(bus, async |adapter: &OwnedObjectPath| {
        let prefix = format!("{}/", adapter.as_str());
        let deadline = Instant::now() + FIND_SCAN;
        while Instant::now() < deadline {
            sleep(SCAN_POLL).await;
            let objects = managed_objects(bus).await?;
            let seen = objects
                .iter()
                .filter(|(path, _)| path.as_str().starts_with(&prefix))
                .find_map(|(path, interfaces)| {
                    let device = interfaces.get(DEVICE)?;
                    (text(device, "Address")?.eq_ignore_ascii_case(address)
                        && device.contains_key("RSSI")
                        && flag(device, "Blocked") != Some(true))
                    .then(|| path.clone())
                });
            if seen.is_some() {
                return Ok(seen);
            }
        }
        Ok(None)
    })
    .await
    .map_err(|error| transport(&error))?;
    Ok(found.flatten())
}

/// Connects unless already connected, then waits until services are resolved. `requested`
/// receives the request to BlueZ, which may outlive this future.
async fn connect(
    connection: &Connection,
    device: &OwnedObjectPath,
    requested: impl FnOnce(Attempt),
) -> Result<(), LinkError> {
    let mut changes = property_changes(connection, device)
        .await
        .map_err(|error| transport(&error))?;
    let current = properties(connection, device, DEVICE)
        .await
        .map_err(|error| transport(&error))?;
    if flag(&current, "Connected") != Some(true) {
        let service = current_service(connection)
            .await
            .map_err(|error| transport(&error))?
            .ok_or_else(|| LinkError::Transport("BlueZ is not running".to_owned()))?;
        let mut attempt = Attempt::start(connection, service, device);
        requested(attempt.clone());
        attempt.result().await?;
    }
    let current = properties(connection, device, DEVICE)
        .await
        .map_err(|error| transport(&error))?;
    if flag(&current, "ServicesResolved") == Some(true) {
        return Ok(());
    }
    while let Some(message) = changes.next().await {
        let message = message.map_err(|error| transport(&error))?;
        let Ok((interface, changed, _)) = message.body().deserialize::<PropertiesChanged>() else {
            continue;
        };
        if interface != DEVICE {
            continue;
        }
        if flag(&changed, "Connected") == Some(false) {
            return Err(LinkError::Lost);
        }
        if flag(&changed, "ServicesResolved") == Some(true) {
            return Ok(());
        }
    }
    Err(LinkError::Lost)
}

/// What BlueZ says about the connection of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeviceState {
    /// `Connected` is true.
    Connected,
    /// `Connected` is false.
    Disconnected,
    /// BlueZ does not list the device any more, or is not running.
    Gone,
    /// BlueZ answered, but not this question.
    Unknown,
}

/// Asks BlueZ for the connection state. An error means that BlueZ could not be asked.
async fn device_state(bus: &Connection, device: &OwnedObjectPath) -> zbus::Result<DeviceState> {
    let state = |properties: &Properties| match flag(properties, "Connected") {
        Some(true) => DeviceState::Connected,
        Some(false) => DeviceState::Disconnected,
        None => DeviceState::Unknown,
    };
    match properties(bus, device, DEVICE).await {
        Ok(current) if state(&current) != DeviceState::Unknown => return Ok(state(&current)),
        Err(error) if is_service_gone(&error) => return Ok(DeviceState::Gone),
        Err(error) if !is_object_missing(&error) => return Err(error),
        // An incomplete answer or a missing object: the list of all objects decides.
        _ => {}
    }
    match managed_objects(bus).await {
        Ok(objects) => Ok(objects
            .get(device)
            .and_then(|interfaces| interfaces.get(DEVICE))
            .map_or(DeviceState::Gone, state)),
        Err(error) if is_service_gone(&error) => Ok(DeviceState::Gone),
        Err(error) => Err(error),
    }
}

/// Waits until an earlier `Connect` request cannot connect the device any more: BlueZ answered it,
/// or forgot it together with the device, or the BlueZ that got it has ended. "Not connected" does
/// not count, because BlueZ says so until the very moment it connects.
async fn settle(bus: &Connection, path: &OwnedObjectPath, attempt: &Attempt) -> zbus::Result<()> {
    while !attempt.is_settled()
        && device_state(bus, path).await? != DeviceState::Gone
        && current_service(bus).await?.as_ref() == Some(&attempt.service)
    {
        sleep(STATE_POLL).await;
    }
    Ok(())
}

/// Disconnects a held device and waits until BlueZ confirms it. Only then is it no longer held.
///
/// The answer to `Disconnect` decides nothing: it can fail for a device that is disconnected and
/// succeed while a connection is still being made. Neither does the end of our own monitoring or
/// waiting. What counts is that no request of ours is open any more, and then an explicit "not
/// connected", or a device or service that no longer exists.
async fn end_connection(
    bus: &Connection,
    held: &Held,
    address: &str,
    patience: Duration,
) -> Result<(), LinkError> {
    let Some(device) = held.table().get(address).cloned() else {
        return Ok(());
    };
    let path = &device.path;
    let disconnect = async || match call(bus, path, DEVICE, "Disconnect").await {
        Err(error) if method_error_name(&error) != Some(NOT_CONNECTED) => {
            tracing::debug!(%error, device = path.as_str(), "BlueZ refused to disconnect");
        }
        _ => {}
    };
    let confirmed = timeout(patience, async {
        let open = device.open_request();
        // This also asks BlueZ to cancel a request it is still working on.
        disconnect().await;
        if let Some(attempt) = open {
            settle(bus, path, attempt).await?;
            if let Some(device) = held.table().get_mut(address) {
                device.attempt = None;
            }
            // The request may have connected the device in the meantime.
            disconnect().await;
        }
        loop {
            match device_state(bus, path).await? {
                DeviceState::Disconnected | DeviceState::Gone => return Ok(()),
                DeviceState::Connected | DeviceState::Unknown => sleep(STATE_POLL).await,
            }
        }
    });
    let Ok(result) = confirmed.await else {
        let device = held.table().get(address).cloned();
        return Err(if device.is_some_and(|device| device.open_request().is_some()) {
            LinkError::Transport("BlueZ has not finished an earlier connection request".to_owned())
        } else {
            LinkError::Timeout("disconnect")
        });
    };
    result.map_err(|error: zbus::Error| transport(&error))?;
    held.table().remove(address);
    Ok(())
}

/// Finds the SurpLife write and notify characteristics and the initial write capacity.
async fn resolve(
    connection: &Connection,
    device: &OwnedObjectPath,
) -> Result<(OwnedObjectPath, OwnedObjectPath, usize), LinkError> {
    let objects = managed_objects(connection)
        .await
        .map_err(|error| transport(&error))?;
    let prefix = format!("{}/", device.as_str());
    let service = objects
        .iter()
        .filter(|(path, _)| path.as_str().starts_with(&prefix))
        .find(|(_, interfaces)| {
            interfaces
                .get(SERVICE)
                .and_then(|service| text(service, "UUID"))
                .is_some_and(|uuid| uuid.eq_ignore_ascii_case(SERVICE_UUID))
        })
        .map(|(path, _)| path.clone())
        .ok_or_else(|| LinkError::Transport("Missing SurpLife service".to_owned()))?;
    let characteristic = |uuid: &str| {
        objects.iter().find_map(|(path, interfaces)| {
            let properties = interfaces.get(CHARACTERISTIC)?;
            (object_path(properties, "Service") == Some(service.as_str())
                && text(properties, "UUID").is_some_and(|value| value.eq_ignore_ascii_case(uuid)))
            .then(|| (path.clone(), properties))
        })
    };
    let unsupported = || LinkError::Transport("Unsupported SurpLife GATT profile".to_owned());
    let (write, write_properties) = characteristic(WRITE_UUID).ok_or_else(unsupported)?;
    let (notify, _) = characteristic(NOTIFY_UUID).ok_or_else(unsupported)?;
    let flags = write_properties
        .get("Flags")
        .map(|value| strings(value))
        .unwrap_or_default();
    if !flags.iter().any(|flag| flag == "write-without-response") {
        return Err(unsupported());
    }
    // BlueZ 5.62+ exposes the ATT MTU; older versions imply the default 23.
    let mtu = write_properties
        .get("MTU")
        .and_then(|value| u16::try_from(unwrap_variant(value)).ok())
        .unwrap_or(23);
    Ok((write, notify, usize::from(mtu).saturating_sub(3)))
}

/// Publishes `false` once BlueZ reports the device disconnected, or once it can no longer be
/// observed. Either way the link is unusable. It is never taken as proof that the device is free.
async fn monitor_connection(connection: Connection, device: OwnedObjectPath, connected: watch::Sender<bool>) {
    if let Ok(mut changes) = property_changes(&connection, &device).await {
        if let Ok(current) = properties(&connection, &device, DEVICE).await
            && flag(&current, "Connected") == Some(false)
        {
            let _sent = connected.send(false);
            return;
        }
        while let Some(Ok(message)) = changes.next().await {
            if let Ok((interface, changed, _)) = message.body().deserialize::<PropertiesChanged>()
                && interface == DEVICE
                && flag(&changed, "Connected") == Some(false)
            {
                break;
            }
        }
    }
    let _sent = connected.send(false);
}

/// Forwards characteristic value changes to the link.
async fn forward_notifications(
    mut changes: impl futures_util::Stream<Item = zbus::Result<zbus::Message>> + Unpin,
    sender: mpsc::Sender<Vec<u8>>,
) {
    while let Some(Ok(message)) = changes.next().await {
        let Ok((interface, changed, _)) = message.body().deserialize::<PropertiesChanged>() else {
            continue;
        };
        if interface != CHARACTERISTIC {
            continue;
        }
        if let Some(value) = changed.get("Value").and_then(|value| bytes(value)) {
            // Never await here: a blocked reader would stop the whole connection, including
            // write replies. A full buffer means nobody waits for a state reply, so drop it.
            if let Err(mpsc::error::TrySendError::Closed(_)) = sender.try_send(value) {
                return;
            }
        }
    }
}

/// A connected BlueZ device.
#[derive(Debug)]
pub(crate) struct BluezGatt {
    connection: Connection,
    write: OwnedObjectPath,
    notify: OwnedObjectPath,
    max_write: usize,
    connected: watch::Receiver<bool>,
    tasks: Vec<JoinHandle<()>>,
    address: String,
    held: Held,
    patience: Duration,
}

impl BluezGatt {
    pub(crate) fn max_write(&self) -> usize {
        self.max_write
    }

    pub(crate) async fn write(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        let options: HashMap<&str, Variant<'_>> = HashMap::from([("type", Variant::from("command"))]);
        loop {
            match self
                .connection
                .call_method(
                    Some(BLUEZ),
                    self.write.as_str(),
                    Some(CHARACTERISTIC),
                    "WriteValue",
                    &(frame, &options),
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(error) if method_error_name(&error) == Some(IN_PROGRESS) => {
                    sleep(IN_PROGRESS_RETRY).await;
                }
                Err(error) => return Err(transport(&error)),
            }
        }
    }

    /// `AcquireWrite` makes BlueZ negotiate the ATT MTU; the returned descriptor is closed.
    pub(crate) async fn acquire_mtu(&mut self) -> Result<usize, LinkError> {
        let options: HashMap<&str, Variant<'_>> = HashMap::new();
        let reply = self
            .connection
            .call_method(
                Some(BLUEZ),
                self.write.as_str(),
                Some(CHARACTERISTIC),
                "AcquireWrite",
                &(options,),
            )
            .await
            .map_err(|error| transport(&error))?;
        let (descriptor, mtu): (zbus::OwnedFd, u16) =
            reply.body().deserialize().map_err(|error| transport(&error))?;
        drop(descriptor);
        Ok(usize::from(mtu))
    }

    pub(crate) async fn start_notifications(&mut self) -> Result<GattChannels, LinkError> {
        let changes = property_changes(&self.connection, &self.notify)
            .await
            .map_err(|error| transport(&error))?;
        let (sender, receiver) = mpsc::channel(NOTIFICATION_CAPACITY);
        self.tasks
            .push(tokio::spawn(forward_notifications(changes, sender)));
        call(&self.connection, &self.notify, CHARACTERISTIC, "StartNotify")
            .await
            .map_err(|error| transport(&error))?;
        Ok(GattChannels {
            notifications: receiver,
            connected: self.connected.clone(),
        })
    }

    /// Disconnects and waits for BlueZ to confirm it.
    pub(crate) async fn close(self) -> Result<(), LinkError> {
        end_connection(&self.connection, &self.held, &self.address, self.patience).await
    }
}

impl Drop for BluezGatt {
    fn drop(&mut self) {
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests;
