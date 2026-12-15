//! The SurpLife GATT protocol used by LunaLight LX42-BT and compatible single-HSV lamps.
//!
//! Every write is `00 seq 80 00 00 len len+1 kind payload…` through the write-without-response
//! characteristic. A full 18-point picture is 79 payload bytes, 87 bytes on the wire. This
//! module only encodes and decodes bytes; transports live in `screenglow-devices`.

use std::fmt;

use crate::color::{Rgb, Rgb8, from_rgb8, resample, rgb_to_hsv};
use crate::numeric::{round_half_even, trunc_i64};

/// GATT service UUID.
pub const SERVICE_UUID: &str = "0000ffff-0000-1000-8000-00805f9b34fb";
/// Write-without-response characteristic UUID.
pub const WRITE_UUID: &str = "0000ff01-0000-1000-8000-00805f9b34fb";
/// Notification characteristic UUID.
pub const NOTIFY_UUID: &str = "0000ff02-0000-1000-8000-00805f9b34fb";
/// Bluetooth SIG company identifier in SurpLife advertisements.
pub const MANUFACTURER_ID: u16 = 0x5A02;

/// Command kind of a state query.
pub const KIND_QUERY: u8 = 0x0A;
/// Command kind of power and color commands.
pub const KIND_COMMAND: u8 = 0x0B;
/// State query payload.
pub const STATE_QUERY: [u8; 4] = [0x81, 0x8A, 0x8B, 0x96];
/// Power-on payload.
pub const POWER_ON: [u8; 4] = [0x71, 0x23, 0x0F, 0xA3];
/// Power-off payload.
pub const POWER_OFF: [u8; 4] = [0x71, 0x24, 0x0F, 0xA4];
/// Write capacity a new link must provide (a single-color command).
pub const INITIAL_CAPACITY: usize = 21;
/// Largest native point count accepted from a state notification.
pub const MAX_POINTS: u16 = 61;
/// Length of the outer write header.
pub const HEADER_LEN: usize = 8;

/// Errors while encoding a command or picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// The payload does not fit the one-byte length field.
    PayloadTooLong(usize),
    /// A multi-color picture was sent to a device that reported a single point.
    NotAddressable,
    /// The picture has more colors than the device has points.
    TooManyPoints {
        /// Colors in the picture.
        colors: usize,
        /// Native points of the device.
        points: u16,
    },
    /// The picture is empty.
    EmptyPicture,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::PayloadTooLong(length) => write!(formatter, "payload of {length} bytes is too long"),
            EncodeError::NotAddressable => formatter.write_str("Device did not report addressable zones"),
            EncodeError::TooManyPoints { points, .. } => {
                write!(formatter, "Device has {points} addressable points")
            }
            EncodeError::EmptyPicture => formatter.write_str("empty picture"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// Wraps a payload with the outer header for sequence number `sequence`.
pub fn wrap(sequence: u8, kind: u8, payload: &[u8]) -> Result<Vec<u8>, EncodeError> {
    let length = u8::try_from(payload.len())
        .ok()
        .filter(|length| *length < u8::MAX)
        .ok_or(EncodeError::PayloadTooLong(payload.len()))?;
    let mut frame = Vec::with_capacity(HEADER_LEN + payload.len());
    frame.extend_from_slice(&[0, sequence, 0x80, 0, 0, length, length + 1, kind]);
    frame.extend_from_slice(payload);
    Ok(frame)
}

fn hue_degrees(hue: f64) -> i64 {
    trunc_i64(round_half_even(hue * 360.0)).rem_euclid(360)
}

fn percent(value: f64) -> i64 {
    trunc_i64(round_half_even(value * 100.0))
}

fn byte(value: i64) -> u8 {
    u8::try_from(value.clamp(0, 255)).unwrap_or(u8::MAX)
}

/// The compact single-color HSV payload.
///
/// `3B A1 hue/2 saturation% max(1, value%)` followed by eight zero bytes; black keeps value 1.
pub fn color_payload(rgb: Rgb) -> [u8; 13] {
    let hsv = rgb_to_hsv(rgb[0] / 255.0, rgb[1] / 255.0, rgb[2] / 255.0);
    let mut payload = [0_u8; 13];
    payload[0] = 0x3B;
    payload[1] = 0xA1;
    payload[2] = byte(hue_degrees(hsv.hue) / 2);
    payload[3] = byte(percent(hsv.saturation));
    payload[4] = byte(percent(hsv.value).max(1));
    payload
}

/// The segmented picture payload: header `E1 03 preview 14 00 00 count` and four bytes per point.
///
/// Each point is `A1`, the big-endian `(hue << 7) | saturation%`, then `value%`.
pub fn segment_payload(colors: &[Rgb], preview: bool) -> Vec<u8> {
    let count = byte(i64::try_from(colors.len()).unwrap_or(i64::MAX));
    let mut payload = Vec::with_capacity(7 + 4 * colors.len());
    payload.extend_from_slice(&[0xE1, 0x03, u8::from(preview), 0x14, 0, 0, count]);
    for rgb in colors {
        let hsv = rgb_to_hsv(rgb[0] / 255.0, rgb[1] / 255.0, rgb[2] / 255.0);
        let packed = (hue_degrees(hsv.hue) << 7) | percent(hsv.saturation);
        let packed = u16::try_from(packed.clamp(0, i64::from(u16::MAX))).unwrap_or(u16::MAX);
        let [high, low] = packed.to_be_bytes();
        payload.extend_from_slice(&[0xA1, high, low, byte(percent(hsv.value))]);
    }
    payload
}

/// Encodes a device frame for a link that reported `points` native points.
///
/// A single color uses the compact HSV command. A multi-color frame is expanded to the
/// native count by linear interpolation and sent as one segmented picture.
pub fn picture_payload(colors: &[Rgb8], points: u16) -> Result<Vec<u8>, EncodeError> {
    match colors {
        [] => Err(EncodeError::EmptyPicture),
        [single] => Ok(color_payload(from_rgb8(*single)).to_vec()),
        _ if points == 1 => Err(EncodeError::NotAddressable),
        _ if colors.len() > usize::from(points) => Err(EncodeError::TooManyPoints {
            colors: colors.len(),
            points,
        }),
        _ => {
            let floats: Vec<Rgb> = colors.iter().map(|color| from_rgb8(*color)).collect();
            Ok(segment_payload(&resample(&floats, usize::from(points)), true))
        }
    }
}

/// Decoded content of a state notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateNotification {
    /// Whether the lamp reports power on.
    pub power: bool,
    /// Native point count, when the notification carries a valid capability record.
    pub points: Option<u16>,
}

/// Parses a notification: an 8-byte wrapper followed by JSON with a hex `payload`.
///
/// The payload must start `EA 81`; byte 6 is `23` (on) or `24` (off). A capability record
/// (`00 AA` at bytes 3–4, at least 24 bytes, byte 23 equal to 1) carries the big-endian
/// point count at bytes 17–18, accepted from 1 to 61.
pub fn parse_notification(data: &[u8]) -> Option<StateNotification> {
    let json: serde_json::Value = serde_json::from_slice(data.get(HEADER_LEN..)?).ok()?;
    let raw = decode_hex(json.get("payload")?.as_str()?)?;
    let power = match raw.get(6)? {
        0x23 => true,
        0x24 => false,
        _ => return None,
    };
    if !raw.starts_with(&[0xEA, 0x81]) {
        return None;
    }
    let points = (raw.get(3..5) == Some(&[0x00, 0xAA][..]) && raw.len() >= 24 && raw[23] == 1)
        .then(|| u16::from_be_bytes([raw[17], raw[18]]))
        .filter(|points| (1..=MAX_POINTS).contains(points));
    Some(StateNotification { power, points })
}

/// Encodes bytes as lowercase hex digits.
pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    text
}

/// Decodes hex digits, skipping ASCII whitespace between bytes like `bytes.fromhex`.
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    digits
        .chunks_exact(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(text, 16).ok()
        })
        .collect()
}

/// A device seen in a discovery scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advertisement {
    /// Transport address.
    pub address: String,
    /// Display name.
    pub name: String,
    /// Signal strength in dBm.
    pub rssi: i16,
    /// Provisional point count; the real count is read after connecting.
    pub zones: u16,
}

/// Classifies an advertisement; `None` if it is not a SurpLife candidate.
///
/// Names starting with `IOTBT` or SurpLife manufacturer data qualify. The recognized
/// LunaLight name with manufacturer bytes `56 … 00 12` advertises 18 points.
pub fn classify_advertisement(
    address: &str,
    local_name: Option<&str>,
    alias: Option<&str>,
    rssi: i16,
    manufacturer_data: Option<&[u8]>,
) -> Option<Advertisement> {
    let mut name = local_name
        .filter(|name| !name.is_empty())
        .or(alias.filter(|alias| !alias.is_empty()))
        .unwrap_or(address)
        .to_owned();
    if !(name.to_uppercase().starts_with("IOTBT") || manufacturer_data.is_some()) {
        return None;
    }
    if name.eq_ignore_ascii_case("undefined") || name.eq_ignore_ascii_case(address) {
        let compact: Vec<char> = address.chars().filter(|c| *c != ':').collect();
        let suffix: String = compact[compact.len().saturating_sub(4)..].iter().collect();
        name = format!("SurpLife {suffix}");
    }
    let data = manufacturer_data.unwrap_or(&[]);
    let luna = matches!(name.to_uppercase().as_str(), "IOTBT1FA" | "SURPLIFE 51FA");
    let zones = if luna && data.first() == Some(&0x56) && data.get(12..14) == Some(&[0x00, 0x12][..]) {
        18
    } else {
        1
    };
    Some(Advertisement {
        address: address.to_owned(),
        name,
        rssi,
        zones,
    })
}

/// The Bluetooth address that a SurpLife controller repeats in its manufacturer data, for systems
/// that hide the address of a device (macOS).
///
/// The bytes are only accepted if the advertised name confirms them: `IOTBT1FA` carries the last
/// digits of `…:51:FA`. Anything else would risk an identity that is not the lamp's own.
pub fn advertised_address(name: &str, manufacturer_data: &[u8]) -> Option<String> {
    let octets = manufacturer_data.get(2..8)?;
    let name = name.to_uppercase();
    let suffix = name.strip_prefix("IOTBT")?;
    let digits = to_hex(octets).to_uppercase();
    if !(3..=12).contains(&suffix.len()) || !digits.ends_with(suffix) {
        return None;
    }
    let address: Vec<String> = octets.iter().map(|octet| format!("{octet:02X}")).collect();
    Some(address.join(":"))
}

/// The display name the room editor gives a newly added device.
pub fn room_name(advertised: &str) -> String {
    if matches!(advertised.to_uppercase().as_str(), "IOTBT1FA" | "SURPLIFE 51FA") {
        "LunaLight 51FA".to_owned()
    } else {
        advertised.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write;
        bytes.iter().fold(String::new(), |mut text, b| {
            write!(text, "{b:02x}").expect("writing to a String cannot fail");
            text
        })
    }

    /// Port of `ZoneTests.test_segment_packet_addresses_18_points_in_order`.
    #[test]
    fn test_segment_packet_addresses_18_points_in_order() {
        let mut picture = vec![[255, 0, 0]; 9];
        picture.extend(vec![[0, 0, 255]; 9]);
        let payload = picture_payload(&picture, 18).expect("encodable");
        assert_eq!(payload.len() + 8, 87);
        assert_eq!(hex(&payload[..7]), "e1030114000012");
        assert_eq!(hex(&payload[7..11]), "a1006464");
        assert_eq!(hex(&payload[payload.len() - 4..]), "a1786464");
        assert_eq!(picture_payload(&[[255, 0, 0]], 18).expect("single").len() + 8, 21);
        assert!(picture_payload(&[[255, 0, 0]; 19], 18).is_err());
    }

    /// Port of `ZoneTests.test_two_logical_zones_expand_to_native_point_count`.
    #[test]
    fn test_two_logical_zones_expand_to_native_point_count() {
        let payload = picture_payload(&[[255, 0, 0], [0, 0, 255]], 18).expect("encodable");
        assert_eq!(payload[6], 18);
        assert_ne!(payload[7..11], payload[11..15]);
        assert_eq!(hex(&payload[payload.len() - 4..]), "a1786464");
    }

    #[test]
    fn an_advertised_address_needs_the_confirmation_of_the_name() {
        let data = [0x56, 5, 0x02, 0, 0, 0, 0x51, 0xFA, 0, 0x1D, 4, 2, 0, 0x12];
        assert_eq!(
            advertised_address("IOTBT1FA", &data).as_deref(),
            Some("02:00:00:00:51:FA")
        );
        assert_eq!(
            advertised_address("iotbt51fa", &data).as_deref(),
            Some("02:00:00:00:51:FA")
        );
        assert_eq!(
            advertised_address("IOTBT2FA", &data),
            None,
            "another lamp or another layout"
        );
        assert_eq!(advertised_address("IOTBT", &data), None);
        assert_eq!(advertised_address("Speaker", &data), None);
        assert_eq!(advertised_address("IOTBT1FA", &data[..7]), None);
    }

    #[test]
    fn advertisement_classification() {
        let mut data = vec![0x56; 14];
        data[12] = 0;
        data[13] = 0x12;
        let luna = classify_advertisement("AA:BB:CC:DD:51:FA", Some("IOTBT1FA"), None, -60, Some(&data))
            .expect("candidate");
        assert_eq!(luna.zones, 18);
        assert_eq!(room_name(&luna.name), "LunaLight 51FA");
        let unnamed = classify_advertisement(
            "AA:BB:CC:DD:12:34",
            None,
            Some("AA:BB:CC:DD:12:34"),
            -70,
            Some(&[1]),
        )
        .expect("candidate");
        assert_eq!(unnamed.name, "SurpLife 1234");
        assert_eq!(unnamed.zones, 1);
        assert!(classify_advertisement("AA:BB", Some("Speaker"), None, -50, None).is_none());
        // Non-ASCII text from D-Bus must not panic on a char boundary.
        let odd = classify_advertisement("ä:ö:ü:ß:é", None, None, -60, Some(&[1])).expect("candidate");
        assert_eq!(odd.name, "SurpLife öüßé");
    }
}
