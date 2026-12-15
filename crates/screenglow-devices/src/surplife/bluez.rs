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
/// Polling interval while waiting for a scanned device.
const SCAN_POLL: Duration = Duration::from_millis(250);
/// Pause before retrying a write that BlueZ reported as in progress.
const IN_PROGRESS_RETRY: Duration = Duration::from_millis(10);
/// Notifications buffered per link.
const NOTIFICATION_CAPACITY: usize = 32;

type Properties = HashMap<String, OwnedVariant>;
type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;
type PropertiesChanged = (String, HashMap<String, OwnedVariant>, Vec<String>);

async fn system_bus() -> zbus::Result<Connection> {
    Builder::system().method_timeout(DISCONNECT_TIMEOUT).build().await
}

fn transport(error: &zbus::Error) -> LinkError {
    LinkError::Transport(error.to_string())
}

/// Whether the object, or BlueZ itself, does not exist, so there is no connection either. zbus
/// reports the standard D-Bus errors as a type of their own, not by name.
fn is_gone(error: &zbus::Error) -> bool {
    use zbus::fdo::Error::{NameHasNoOwner, ServiceUnknown, UnknownObject};
    matches!(error, zbus::Error::FDO(error)
        if matches!(**error, UnknownObject(_) | ServiceUnknown(_) | NameHasNoOwner(_)))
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

/// The devices this process asked BlueZ to connect and has not seen disconnected since.
#[derive(Debug, Clone, Default)]
struct Held(Arc<Mutex<HashMap<String, OwnedObjectPath>>>);

impl Held {
    fn table(&self) -> std::sync::MutexGuard<'_, HashMap<String, OwnedObjectPath>> {
        self.0.lock().expect("BlueZ connection table lock poisoned")
    }
}

/// BlueZ access shared by all links.
#[derive(Debug, Default)]
pub(crate) struct Bluez {
    held: Held,
}

impl Bluez {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Finds and connects a device by address; `found` runs once the device is located.
    pub(crate) async fn open(&self, address: &str, found: impl FnOnce()) -> Result<BluezGatt, LinkError> {
        let bus = system_bus().await.map_err(|error| transport(&error))?;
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
        let connection = system_bus().await.map_err(|error| transport(&error))?;
        // From here on BlueZ may hold a connection, whatever happens to this future. If this
        // fails or is dropped, `release` ends the connection and confirms it.
        self.held.table().insert(address.to_owned(), device.clone());
        timeout(CONNECT_TIMEOUT, connect(&connection, &device))
            .await
            .map_err(|_| LinkError::Timeout("connect"))??;
        let (write, notify, max_write) = resolve(&connection, &device).await?;
        let (connected_tx, connected_rx) = watch::channel(true);
        let monitor = tokio::spawn(monitor_connection(
            connection.clone(),
            device.clone(),
            connected_tx,
        ));
        Ok(BluezGatt {
            connection,
            device,
            write,
            notify,
            max_write,
            connected: connected_rx,
            tasks: vec![monitor],
            address: address.to_owned(),
            held: self.held.clone(),
        })
    }

    /// Ends a connection or connection attempt this process may have left behind, and returns
    /// only once BlueZ reports the device disconnected.
    pub(crate) async fn release(&self, address: &str) -> Result<(), LinkError> {
        let Some(device) = self.held.table().get(address).cloned() else {
            return Ok(());
        };
        // The connection of the failed link may itself be the problem, so use a new one.
        let bus = system_bus().await.map_err(|error| transport(&error))?;
        timeout(DISCONNECT_TIMEOUT, end_connection(&bus, &device))
            .await
            .map_err(|_| LinkError::Timeout("disconnect"))?
            .map_err(|error| transport(&error))?;
        self.held.table().remove(address);
        Ok(())
    }

    /// Scans for compatible devices.
    pub(crate) async fn scan(&self, duration: Duration) -> zbus::Result<Vec<Advertisement>> {
        let bus = system_bus().await?;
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
        .await?;
        let Some(mut devices) = found else {
            return Err(zbus::Error::Failure("No powered Bluetooth adapter".to_owned()));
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

/// Connects unless already connected, then waits until services are resolved.
async fn connect(connection: &Connection, device: &OwnedObjectPath) -> Result<(), LinkError> {
    let mut changes = property_changes(connection, device)
        .await
        .map_err(|error| transport(&error))?;
    let current = properties(connection, device, DEVICE)
        .await
        .map_err(|error| transport(&error))?;
    if flag(&current, "Connected") != Some(true) {
        call(connection, device, DEVICE, "Connect")
            .await
            .map_err(|error| transport(&error))?;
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

/// Ends a connection, or an attempt BlueZ has not finished yet, and waits until BlueZ reports
/// the device disconnected. Without the object, or without BlueZ, there is no connection.
async fn end_connection(bus: &Connection, device: &OwnedObjectPath) -> zbus::Result<()> {
    match call(bus, device, DEVICE, "Disconnect").await {
        Err(error) if is_gone(&error) => return Ok(()),
        Err(error) if method_error_name(&error) != Some(NOT_CONNECTED) => return Err(error),
        _ => {}
    }
    loop {
        match properties(bus, device, DEVICE).await {
            Ok(current) if flag(&current, "Connected") != Some(true) => return Ok(()),
            Err(error) if is_gone(&error) => return Ok(()),
            Err(error) => return Err(error),
            Ok(_) => sleep(SCAN_POLL).await,
        }
    }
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

/// Publishes `false` once BlueZ reports the device disconnected or the bus closes.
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
    device: OwnedObjectPath,
    write: OwnedObjectPath,
    notify: OwnedObjectPath,
    max_write: usize,
    connected: watch::Receiver<bool>,
    tasks: Vec<JoinHandle<()>>,
    address: String,
    held: Held,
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
    pub(crate) async fn close(mut self) -> Result<(), LinkError> {
        let closed = self.disconnect().await;
        if closed.is_ok() {
            self.held.table().remove(&self.address);
        }
        closed
    }

    async fn disconnect(&mut self) -> Result<(), LinkError> {
        match call(&self.connection, &self.device, DEVICE, "Disconnect").await {
            Ok(()) => {
                let confirmed = timeout(
                    DISCONNECT_TIMEOUT,
                    self.connected.wait_for(|connected| !connected),
                )
                .await;
                if confirmed.is_err() {
                    Err(LinkError::Timeout("disconnect"))
                } else {
                    Ok(())
                }
            }
            Err(error) if is_gone(&error) || method_error_name(&error) == Some(NOT_CONNECTED) => Ok(()),
            Err(error) => Err(transport(&error)),
        }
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
mod tests {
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
            let bus = system_bus().await.expect("system bus");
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
            let properties =
                Properties::from([("Value".into(), variant(Variant::from(vec![0xea_u8, 0x81])))]);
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

    const UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";
    const SERVICE_UNKNOWN: &str = "org.freedesktop.DBus.Error.ServiceUnknown";

    /// Plays BlueZ on a private connection: `disconnect` is its error, if any, and the device
    /// is reported as connected for the first `polls` questions.
    async fn release_against(disconnect: Option<&'static str>, polls: usize) -> zbus::Result<()> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let service = Builder::unix_stream(theirs)
            .server(zbus::Guid::generate())
            .p2p()
            .build();
        let client = Builder::unix_stream(ours).p2p().build();
        let (service, client) = tokio::join!(service, client);
        let (service, client) = (service.expect("service"), client.expect("client"));
        let mut requests = MessageStream::from(&service);
        let bluez = tokio::spawn(async move {
            let mut asked = 0;
            while let Some(Ok(request)) = requests.next().await {
                let header = request.header();
                match header
                    .member()
                    .map(|member| member.as_str().to_owned())
                    .as_deref()
                {
                    Some("Disconnect") => match disconnect {
                        Some(name) => service.reply_error(&header, name, &"refused").await,
                        None => service.reply(&header, &()).await,
                    },
                    Some("GetAll") => {
                        asked += 1;
                        let connected = variant(Variant::from(asked <= polls));
                        let properties = Properties::from([("Connected".into(), connected)]);
                        service.reply(&header, &properties).await
                    }
                    _ => continue,
                }
                .expect("reply");
            }
        });
        let device = OwnedObjectPath::try_from("/org/bluez/hci0/dev_02_00_00_00_00_0A").expect("path");
        let result = timeout(Duration::from_secs(3), end_connection(&client, &device)).await;
        bluez.abort();
        result.unwrap_or_else(|_| Err(zbus::Error::Failure("still connected".into())))
    }

    #[tokio::test]
    async fn a_release_is_confirmed_only_when_bluez_reports_no_connection() {
        assert!(release_against(None, 0).await.is_ok());
        assert!(release_against(None, 2).await.is_ok(), "waits for the report");
        assert!(release_against(Some(NOT_CONNECTED), 0).await.is_ok());
        assert!(
            release_against(Some(UNKNOWN_OBJECT), 99).await.is_ok(),
            "no device"
        );
        assert!(
            release_against(Some(SERVICE_UNKNOWN), 99).await.is_ok(),
            "no BlueZ"
        );
        assert!(release_against(Some("org.bluez.Error.Failed"), 0).await.is_err());
        assert!(release_against(None, 99).await.is_err(), "still connected");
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
}
