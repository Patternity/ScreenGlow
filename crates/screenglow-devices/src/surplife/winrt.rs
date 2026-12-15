//! Native WinRT BLE transport of the SurpLife driver.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use screenglow_core::protocol::{Advertisement, MANUFACTURER_ID, classify_advertisement};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, timeout};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEAdvertisementWatcherStatus, BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristic, GattCharacteristicProperties, GattClientCharacteristicConfigurationDescriptorValue,
    GattCommunicationStatus, GattDeviceService, GattSession, GattValueChangedEventArgs, GattWriteOption,
};
use windows::Devices::Bluetooth::{
    BluetoothAddressType, BluetoothCacheMode, BluetoothConnectionStatus, BluetoothLEDevice,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
use windows::core::{GUID, RuntimeType};
use windows_future::IAsyncOperation;

use super::link::{GattChannels, LinkError};

const SERVICE: GUID = GUID::from_u128(0x0000_ffff_0000_1000_8000_0080_5f9b_34fb);
const WRITE: GUID = GUID::from_u128(0x0000_ff01_0000_1000_8000_0080_5f9b_34fb);
const NOTIFY: GUID = GUID::from_u128(0x0000_ff02_0000_1000_8000_0080_5f9b_34fb);

#[expect(clippy::needless_pass_by_value, reason = "adapter for Result::map_err")]
fn transport(error: windows::core::Error) -> LinkError {
    LinkError::Transport(error.to_string())
}

#[derive(Debug)]
pub(crate) struct Apartment;

impl Apartment {
    #[expect(unsafe_code, reason = "initializes WinRT on the dedicated scheduler thread")]
    pub(crate) fn enter() -> windows::core::Result<Self> {
        // SAFETY: this is called once on the new scheduler thread before running WinRT tasks.
        unsafe {
            windows::Win32::System::WinRT::RoInitialize(
                windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
            )?;
        };
        Ok(Self)
    }
}

impl Drop for Apartment {
    #[expect(unsafe_code, reason = "balances successful RoInitialize on the same thread")]
    fn drop(&mut self) {
        unsafe { windows::Win32::System::WinRT::RoUninitialize() };
    }
}

struct Pending<T: RuntimeType + 'static>(Option<IAsyncOperation<T>>);
impl<T: RuntimeType + 'static> Drop for Pending<T> {
    fn drop(&mut self) {
        if let Some(operation) = &self.0 {
            let _ = operation.Cancel();
        }
    }
}

async fn operation<T: RuntimeType + 'static>(
    start: windows::core::Result<IAsyncOperation<T>>,
) -> Result<T, LinkError> {
    let op = start.map_err(transport)?;
    let mut pending = Pending(Some(op.clone()));
    let result = op.await.map_err(transport);
    pending.0 = None;
    result
}

fn status(result: GattCommunicationStatus) -> Result<(), LinkError> {
    if result == GattCommunicationStatus::Success {
        return Ok(());
    }
    if result == GattCommunicationStatus::Unreachable {
        return Err(LinkError::Lost);
    }
    Err(LinkError::Transport(format!("WinRT GATT status {}", result.0)))
}

pub(crate) fn parse_address(address: &str) -> Option<u64> {
    let mut value = 0;
    let mut count = 0;
    for octet in address.split(':') {
        if octet.len() != 2 || count >= 6 {
            return None;
        }
        value = (value << 8) | u64::from(u8::from_str_radix(octet, 16).ok()?);
        count += 1;
    }
    (count == 6).then_some(value)
}

fn format_address(address: u64) -> String {
    let [_, _, first, second, third, fourth, fifth, sixth] = address.to_be_bytes();
    format!("{first:02X}:{second:02X}:{third:02X}:{fourth:02X}:{fifth:02X}:{sixth:02X}")
}

fn bytes(buffer: &IBuffer) -> windows::core::Result<Vec<u8>> {
    let reader = DataReader::FromBuffer(buffer)?;
    let mut data = vec![0; reader.UnconsumedBufferLength()? as usize];
    reader.ReadBytes(&mut data)?;
    Ok(data)
}

fn candidate(
    args: &BluetoothLEAdvertisementReceivedEventArgs,
) -> Option<(u64, BluetoothAddressType, Advertisement)> {
    let address = args.BluetoothAddress().ok()?;
    let kind = args.BluetoothAddressType().ok()?;
    let advertisement = args.Advertisement().ok()?;
    let manufacturer = advertisement
        .ManufacturerData()
        .ok()?
        .into_iter()
        .find(|entry| entry.CompanyId().ok() == Some(MANUFACTURER_ID))
        .and_then(|entry| bytes(&entry.Data().ok()?).ok());
    let name = advertisement.LocalName().ok()?.to_string_lossy();
    let classified = classify_advertisement(
        &format_address(address),
        Some(&name),
        None,
        args.RawSignalStrengthInDBm().ok()?,
        manufacturer.as_deref(),
    )?;
    Some((address, kind, classified))
}

struct Watcher {
    watcher: BluetoothLEAdvertisementWatcher,
    token: i64,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.watcher.RemoveReceived(self.token);
        let _ = self.watcher.Stop();
    }
}

type Candidates = BTreeMap<u64, (BluetoothAddressType, Advertisement)>;

pub(crate) async fn scan(length: Duration, target: Option<u64>) -> Result<Candidates, LinkError> {
    let found = Arc::new(Mutex::new(Candidates::new()));
    let collector = Arc::clone(&found);
    let watcher = BluetoothLEAdvertisementWatcher::new().map_err(transport)?;
    watcher
        .SetScanningMode(BluetoothLEScanningMode::Active)
        .map_err(transport)?;
    let token = watcher
        .Received(&TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementReceivedEventArgs,
        >::new(move |_, args| {
            if let Some(args) = args.as_ref()
                && let Some((address, kind, advertisement)) = candidate(args)
                && target.is_none_or(|target| target == address)
                && let Ok(mut seen) = collector.lock()
            {
                seen.insert(address, (kind, advertisement));
            }
            Ok(())
        }))
        .map_err(transport)?;
    let guard = Watcher { watcher, token };
    guard.watcher.Start().map_err(transport)?;
    let deadline = Instant::now() + length;
    while Instant::now() < deadline {
        sleep(Duration::from_millis(100)).await;
        if guard.watcher.Status().map_err(transport)? == BluetoothLEAdvertisementWatcherStatus::Aborted {
            return Err(LinkError::Transport(
                "Windows Bluetooth scanner stopped unexpectedly".into(),
            ));
        }
        if target.is_some_and(|target| found.lock().is_ok_and(|seen| seen.contains_key(&target))) {
            break;
        }
    }
    drop(guard);
    let mut locked = found
        .lock()
        .map_err(|error| LinkError::Transport(error.to_string()))?;
    Ok(std::mem::take(&mut *locked))
}

#[derive(Debug)]
struct Device(BluetoothLEDevice);
impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

#[derive(Debug)]
struct Service(GattDeviceService);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

#[derive(Debug)]
struct Session(GattSession);
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.SetMaintainConnection(false);
        let _ = self.0.Close();
    }
}

/// A connection owned by exactly one scheduler task.
#[derive(Debug)]
pub(crate) struct WinGatt {
    write: GattCharacteristic,
    notify: GattCharacteristic,
    session: Session,
    _service: Service,
    device: Device,
    notification_token: Option<i64>,
    connection_token: Option<i64>,
}

impl WinGatt {
    pub(crate) async fn open(address: &str) -> Result<Self, LinkError> {
        let address =
            parse_address(address).ok_or_else(|| LinkError::Transport("Invalid BLE address".into()))?;
        timeout(Duration::from_secs(14), Self::open_address(address))
            .await
            .map_err(|_| LinkError::Timeout("WinRT connect"))?
    }

    async fn open_address(address: u64) -> Result<Self, LinkError> {
        let device = if let Ok(device) =
            operation(BluetoothLEDevice::FromBluetoothAddressAsync(address)).await
        {
            device
        } else {
            let found = scan(Duration::from_secs(5), Some(address)).await?;
            let (kind, _) = found.get(&address).ok_or(LinkError::NotAdvertising)?;
            operation(BluetoothLEDevice::FromBluetoothAddressWithBluetoothAddressTypeAsync(address, *kind))
                .await?
        };
        let device = Device(device);
        let services = operation(
            device
                .0
                .GetGattServicesForUuidWithCacheModeAsync(SERVICE, BluetoothCacheMode::Uncached),
        )
        .await?;
        status(services.Status().map_err(transport)?)?;
        let service = Service(
            services
                .Services()
                .map_err(transport)?
                .GetAt(0)
                .map_err(transport)?,
        );
        let write = Self::characteristic(&service.0, WRITE).await?;
        let notify = Self::characteristic(&service.0, NOTIFY).await?;
        if !write
            .CharacteristicProperties()
            .map_err(transport)?
            .contains(GattCharacteristicProperties::WriteWithoutResponse)
        {
            return Err(LinkError::Transport(
                "FF01 does not support write without response".into(),
            ));
        }
        let session = Session(service.0.Session().map_err(transport)?);
        session.0.SetMaintainConnection(true).map_err(transport)?;
        tracing::debug!(
            att_mtu = session.0.MaxPduSize().unwrap_or_default(),
            "WinRT GATT session ready"
        );
        Ok(Self {
            write,
            notify,
            session,
            _service: service,
            device,
            notification_token: None,
            connection_token: None,
        })
    }

    async fn characteristic(
        service: &GattDeviceService,
        uuid: GUID,
    ) -> Result<GattCharacteristic, LinkError> {
        let result = operation(
            service.GetCharacteristicsForUuidWithCacheModeAsync(uuid, BluetoothCacheMode::Uncached),
        )
        .await?;
        status(result.Status().map_err(transport)?)?;
        result
            .Characteristics()
            .map_err(transport)?
            .GetAt(0)
            .map_err(transport)
    }

    pub(crate) fn max_write(&self) -> usize {
        usize::from(self.session.0.MaxPduSize().unwrap_or(23)).saturating_sub(3)
    }

    pub(crate) async fn acquire_mtu(&mut self) -> Result<usize, LinkError> {
        // WinRT owns MTU negotiation. Briefly wait for it to update the session PDU.
        for _ in 0..10 {
            let mtu = self.session.0.MaxPduSize().map_err(transport)?;
            if mtu >= 90 {
                tracing::debug!(att_mtu = mtu, "WinRT negotiated ATT capacity");
                return Ok(usize::from(mtu));
            }
            sleep(Duration::from_millis(40)).await;
        }
        self.session.0.MaxPduSize().map(usize::from).map_err(transport)
    }

    pub(crate) async fn write(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        let available = self.max_write();
        if frame.len() > available {
            return Err(LinkError::Capacity {
                capacity: available,
                required: frame.len(),
            });
        }
        let write = {
            let writer = DataWriter::new().map_err(transport)?;
            writer.WriteBytes(frame).map_err(transport)?;
            let value = writer.DetachBuffer().map_err(transport)?;
            self.write
                .WriteValueWithResultAndOptionAsync(&value, GattWriteOption::WriteWithoutResponse)
        };
        let result = operation(write).await?;
        status(result.Status().map_err(transport)?)
    }

    pub(crate) async fn start_notifications(&mut self) -> Result<GattChannels, LinkError> {
        let (sender, notifications) = mpsc::channel(32);
        let (state, connected) = watch::channel(true);
        let token = self
            .device
            .0
            .ConnectionStatusChanged(
                &TypedEventHandler::<BluetoothLEDevice, windows::core::IInspectable>::new(
                    move |device, _| {
                        if let Some(device) = device.as_ref()
                            && device.ConnectionStatus()? == BluetoothConnectionStatus::Disconnected
                        {
                            let _ = state.send(false);
                        }
                        Ok(())
                    },
                ),
            )
            .map_err(transport)?;
        self.connection_token = Some(token);
        let token = self
            .notify
            .ValueChanged(
                &TypedEventHandler::<GattCharacteristic, GattValueChangedEventArgs>::new(move |_, args| {
                    if let Some(args) = args.as_ref()
                        && let Ok(raw) = args.CharacteristicValue()
                        && let Ok(data) = bytes(&raw)
                    {
                        let _ = sender.try_send(data);
                    }
                    Ok(())
                }),
            )
            .map_err(transport)?;
        self.notification_token = Some(token);
        let result = operation(self.notify.WriteClientCharacteristicConfigurationDescriptorAsync(
            GattClientCharacteristicConfigurationDescriptorValue::Notify,
        ))
        .await?;
        status(result)?;
        if self.device.0.ConnectionStatus().map_err(transport)? != BluetoothConnectionStatus::Connected {
            return Err(LinkError::Lost);
        }
        Ok(GattChannels {
            notifications,
            connected,
        })
    }

    pub(crate) async fn close(self) -> Result<(), LinkError> {
        if self.notification_token.is_some() {
            let _ = timeout(
                Duration::from_millis(500),
                operation(self.notify.WriteClientCharacteristicConfigurationDescriptorAsync(
                    GattClientCharacteristicConfigurationDescriptorValue::None,
                )),
            )
            .await;
        }
        // Drop removes handlers and closes only this client's WinRT objects.
        Ok(())
    }
}

impl Drop for WinGatt {
    fn drop(&mut self) {
        if let Some(token) = self.notification_token.take() {
            let _ = self.notify.RemoveValueChanged(token);
        }
        if let Some(token) = self.connection_token.take() {
            let _ = self.device.0.RemoveConnectionStatusChanged(token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_roundtrip_preserves_leading_zero_and_octet_order() {
        assert_eq!(parse_address("02:00:00:00:00:01"), Some(0x0200_0000_0001));
        assert_eq!(format_address(0x0200_0000_0001), "02:00:00:00:00:01");
        assert_eq!(parse_address("02:00:00:00:00"), None);
    }
}
