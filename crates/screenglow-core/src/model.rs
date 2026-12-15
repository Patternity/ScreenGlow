//! Room, display, fixture and engine settings, serialized in the reference JSON layout.
//!
//! The JSON keys and defaults match the Python `Settings`, `Room`, `Screen` and `Light`
//! dataclasses. Closed string sets become enums; an unrecognized string maps to the value
//! whose behavior the reference applies to it (for example, any mode other than `Virtual`
//! renders as Direct).

use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize};

/// Declares a string keyword enum with a fallback variant for unknown text.
macro_rules! keyword_enum {
    (
        $(#[$meta:meta])*
        $name:ident, fallback = $fallback:ident, { $($variant:ident => $text:literal),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(from = "String", into = "&'static str")]
        pub enum $name {
            $(
                #[doc = $text]
                $variant,
            )+
        }

        impl $name {
            /// Every variant in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The text stored in JSON and shown in the UI.
            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text,)+
                }
            }

            /// Parses the stored text, mapping unknown values to the reference fallback.
            pub fn parse(text: &str) -> Self {
                match text {
                    $($text => $name::$variant,)+
                    _ => $name::$fallback,
                }
            }
        }

        impl From<String> for $name {
            fn from(text: String) -> Self {
                Self::parse(&text)
            }
        }

        impl From<$name> for &'static str {
            fn from(value: $name) -> Self {
                value.as_str()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

keyword_enum!(
    /// How physical points receive screen light.
    LightingMode, fallback = Direct, {
        Direct => "Direct",
        Virtual => "Virtual",
    }
);

keyword_enum!(
    /// The base layer under audio, effects and notifications.
    BaseSource, fallback = Screen, {
        Screen => "Screen",
        Static => "Static",
        Events => "Events",
    }
);

keyword_enum!(
    /// How the captured display is chosen.
    DisplayMode, fallback = Manual, {
        Manual => "Manual",
        FollowCursor => "Follow Cursor",
    }
);

keyword_enum!(
    /// The universal pixel layout of a fixture.
    Shape, fallback = LinearStrip, {
        Legacy => "Legacy",
        SinglePoint => "Single Point",
        LinearStrip => "Linear Strip",
        VerticalLightBar => "Vertical Light Bar",
        HorizontalLightBar => "Horizontal Light Bar",
        AngledLightBar => "Angled Light Bar",
        RectanglePerimeter => "Rectangle Perimeter",
        PixelMatrix => "Pixel Matrix",
        Custom => "Custom",
    }
);

keyword_enum!(
    /// Orientation of a legacy zone sequence.
    ZoneAxis, fallback = Horizontal, {
        Vertical => "Vertical",
        Horizontal => "Horizontal",
    }
);

keyword_enum!(
    /// Which continuous source drives the base light when game integration is enabled.
    ///
    /// `ScreenCapture` keeps the configured base (screen, fixed color or events only) and never
    /// lets a game replace it. `NativeGameLighting` uses the selected game's directional field.
    /// `Automatic` uses a fresh game field when one is allowed and otherwise the configured base.
    LightingSource, fallback = Automatic, {
        ScreenCapture => "Screen Capture",
        NativeGameLighting => "Native Game Lighting",
        Automatic => "Automatic",
    }
);

keyword_enum!(
    /// What Native Game Lighting shows while no game delivers a fresh field.
    NativeFallback, fallback = NoBaseLight, {
        NoBaseLight => "No base light",
        ConfiguredBase => "Configured base",
    }
);

keyword_enum!(
    /// How screen colors are projected onto room points.
    ///
    /// `Physical` treats the display as a vertical plane whose image rows spread
    /// horizontally at their physical height. `Cone` is the reference Direct formula and
    /// `Directional` the reference spherical field; both are kept for compatibility.
    ProjectionModel, fallback = Physical, {
        Physical => "Physical",
        Cone => "Cone",
        Directional => "Directional",
    }
);

keyword_enum!(
    /// How a screen image is turned into light. `Physical` treats the display as a
    /// light-emitting surface: the complete image is always used, dark areas are valid light,
    /// and every point gets its own continuous sampling kernel. `Ambilight` is the traditional
    /// content-oriented model of the reference prototype: left, center and right region colors
    /// per band, brightness-weighted, with optional removal of black bars at the image edges.
    SamplingModel, fallback = Physical, {
        Physical => "Physical",
        Ambilight => "Ambilight",
    }
);

impl SamplingModel {
    /// A short user-facing name.
    pub fn label(self) -> &'static str {
        match self {
            SamplingModel::Physical => "Physical surface",
            SamplingModel::Ambilight => "Traditional Ambilight",
        }
    }
}

impl ProjectionModel {
    /// A short user-facing name.
    pub fn label(self) -> &'static str {
        match self {
            ProjectionModel::Physical => "Physical display",
            ProjectionModel::Cone => "Reference cone (v1 Direct)",
            ProjectionModel::Directional => "Directional field (sphere)",
        }
    }
}

keyword_enum!(
    /// How a fixture's vertical extent maps onto the rows of a display image.
    VerticalFit, fallback = Physical, {
        Physical => "Physical",
        Display => "Display",
    }
);

keyword_enum!(
    /// How a Glow Event pulse combines with the base color.
    EventBlend, fallback = Soft, {
        Soft => "Soft",
        Replace => "Replace",
    }
);

keyword_enum!(
    /// Color source of a virtual emitter.
    EmitterSource, fallback = Screen, {
        Screen => "Screen",
        Static => "Static",
    }
);

keyword_enum!(
    /// Which releases the updater offers.
    UpdateChannel, fallback = Stable, {
        Stable => "Stable",
        Prerelease => "Prerelease",
    }
);

/// Software update preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Check for new releases at startup and periodically.
    pub auto_check: bool,
    /// Install a downloaded, verified update when the user quits ScreenGlow.
    pub auto_install: bool,
    /// Stable releases only, or prereleases too.
    pub channel: UpdateChannel,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_install: false,
            channel: UpdateChannel::Stable,
        }
    }
}

keyword_enum!(
    /// Whether lighting runs when ScreenGlow starts.
    StartupLighting, fallback = Stopped, {
        Restore => "Restore previous lighting state",
        Start => "Start lighting automatically",
        Stopped => "Keep lighting stopped",
    }
);

/// What happens when ScreenGlow starts.
///
/// The login registration itself lives in the operating system (an XDG autostart entry or
/// the user's Run key); `launch_at_login` records the user's intent, so a registration that
/// was removed outside ScreenGlow can be reported instead of silently restored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartupSettings {
    /// The user asked ScreenGlow to start at login.
    pub launch_at_login: bool,
    /// A login launch stays in the system tray (or minimized without a tray).
    pub start_minimized: bool,
    /// Lighting when the application starts.
    pub lighting: StartupLighting,
}

impl Default for StartupSettings {
    fn default() -> Self {
        Self {
            launch_at_login: false,
            start_minimized: true,
            lighting: StartupLighting::Stopped,
        }
    }
}

/// Whether ScreenGlow switches the lamps in the room on and off by itself. Everything is off by
/// default: without the user's consent ScreenGlow never sends a power command of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PowerSettings {
    /// Switch the lamps on when the application starts.
    pub on_at_start: bool,
    /// Switch the lamps off when the application exits.
    pub off_at_exit: bool,
    /// Switch the lamps on and off together with the lighting.
    pub follow_lighting: bool,
}

impl PowerSettings {
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde calls this with a reference"
    )]
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Stable identifier of a light in the room.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct LightId(String);

impl LightId {
    /// Wraps an identifier string.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The identifier text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for LightId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LightId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// The stable identifier of a hardware driver, such as `surplife`.
///
/// It names the hardware protocol, never the transport: two drivers may both use Bluetooth.
/// Clones share the text, because device identities are cloned for every published frame.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub struct DriverId(Arc<str>);

/// The driver of every device record stored without a driver identifier.
///
/// Such records were written before drivers had identities, when SurpLife was the only
/// hardware protocol. This is a property of the stored format, not a default for new devices.
const LEGACY_DRIVER: &str = "surplife";

impl DriverId {
    /// Creates an identifier.
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }

    /// The driver of device records stored before drivers had identifiers.
    pub fn legacy() -> Self {
        Self::new(LEGACY_DRIVER)
    }

    /// Whether this is the driver implied by a record without an identifier.
    pub fn is_legacy(&self) -> bool {
        self.as_str() == LEGACY_DRIVER
    }

    /// The stored identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for DriverId {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

impl From<DriverId> for String {
    fn from(value: DriverId) -> Self {
        value.as_str().to_owned()
    }
}

impl fmt::Display for DriverId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// How a device is reached. The hardware protocol is the device's [`DriverId`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Transport {
    /// Bluetooth Low Energy; the value is the platform's device address.
    Ble,
    /// An emulated device without hardware.
    Simulated,
    /// Any other transport, named by the driver that uses it (such as `udp`; without `/`).
    Other(String),
}

/// Largest number of points a light's layout can have, and therefore the largest point count of
/// a device ScreenGlow can operate as one light.
pub const MAX_LIGHT_POINTS: u16 = 256;

/// Prefix of transports whose identity was imported from another system and must be confirmed
/// by the user before it may be driven.
const IMPORTED_PREFIX: &str = "imported-";

impl Transport {
    /// The stored transport name.
    pub fn as_str(&self) -> &str {
        match self {
            Transport::Ble => "ble",
            Transport::Simulated => "sim",
            Transport::Other(name) => name,
        }
    }
}

impl From<String> for Transport {
    fn from(text: String) -> Self {
        match text.as_str() {
            "ble" => Transport::Ble,
            "sim" => Transport::Simulated,
            _ => Transport::Other(text),
        }
    }
}

impl From<Transport> for String {
    fn from(value: Transport) -> Self {
        match value {
            Transport::Other(name) => name,
            known => known.as_str().to_owned(),
        }
    }
}

/// Platform-neutral identity of a device: its hardware driver, a transport and an address.
///
/// The driver defines what `value` means: a Bluetooth address, a host name, a serial number.
/// This is the name under which the room, presets and power state refer to a device; it is
/// never rewritten. Which hardware it names is decided by the driver.
///
/// # Stored form
///
/// `{"transport": "ble", "value": "…"}` for the original protocol, exactly as version 0.1.0
/// wrote it. Other drivers store `{"transport": "driver/transport", "value": "…"}`. Version
/// 0.1.0 does not know such a transport: it keeps the record unchanged and never operates the
/// device, which makes going back to it safe. A separate field would not be: that version would
/// ignore it, drive the device with the wrong protocol and drop the field when saving.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "StoredDevice", into = "StoredDevice")]
pub struct DeviceId {
    /// The transport that reaches the device.
    pub transport: Transport,
    /// Driver-specific address, such as a BLE MAC on Linux.
    pub value: String,
    /// The hardware driver that operates the device.
    pub driver: DriverId,
}

/// The stored form of a [`DeviceId`].
#[derive(Serialize, Deserialize)]
struct StoredDevice {
    transport: String,
    value: String,
    /// Accepted from unreleased development builds, which stored the driver separately.
    #[serde(default, skip_serializing)]
    driver: Option<DriverId>,
}

impl From<StoredDevice> for DeviceId {
    fn from(stored: StoredDevice) -> Self {
        let (driver, transport) = match stored.transport.split_once('/') {
            Some((driver, transport)) if !driver.is_empty() => {
                (Some(DriverId::new(driver)), transport.to_owned())
            }
            _ => (stored.driver, stored.transport),
        };
        Self {
            transport: Transport::from(transport),
            value: stored.value,
            driver: driver.unwrap_or_else(DriverId::legacy),
        }
    }
}

impl From<DeviceId> for StoredDevice {
    fn from(device: DeviceId) -> Self {
        Self {
            transport: if device.driver.is_legacy() {
                device.transport.into()
            } else {
                format!("{}/{}", device.driver, device.transport.as_str())
            },
            value: device.value,
            driver: None,
        }
    }
}

impl DeviceId {
    /// The identity of a record stored without a driver (see [`DriverId::legacy`]).
    ///
    /// New devices name their driver explicitly with [`Self::for_driver`].
    pub fn new(transport: Transport, value: impl Into<String>) -> Self {
        Self::for_driver(DriverId::legacy(), transport, value)
    }

    /// Creates the identity of a device operated by `driver`.
    pub fn for_driver(driver: DriverId, transport: Transport, value: impl Into<String>) -> Self {
        Self {
            transport,
            value: value.into(),
            driver,
        }
    }

    /// Whether frames may be delivered: false only for an imported identity the user has not
    /// confirmed. Whether a driver exists for the device is decided by the device output.
    pub fn is_driven(&self) -> bool {
        !self.is_imported()
    }

    /// Whether the identity was imported from another system and awaits confirmation.
    pub fn is_imported(&self) -> bool {
        self.transport.as_str().starts_with(IMPORTED_PREFIX)
    }

    /// Whether the device is real, drivable hardware: neither emulated nor an unconfirmed import.
    pub fn is_physical(&self) -> bool {
        self.is_driven() && self.transport != Transport::Simulated
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.driver.is_legacy() {
            write!(formatter, "{}/", self.driver)?;
        }
        write!(formatter, "{}:{}", self.transport.as_str(), self.value)
    }
}

/// A display placed in the room plan.
/// Independent binding for a room display. Window handles are never serialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageSource {
    /// A named physical desktop output.
    PhysicalDisplay { output: String },
    /// The latest eligible foreground window.
    ActiveWindow,
    /// The window pinned in the current process.
    PinnedWindow,
    /// A generated calibration image.
    CalibrationPattern { pattern: crate::calibration::Pattern },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Screen {
    /// Stable room identity, independent of the platform output.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Current image binding. No binding means the geometry remains in the room without input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_source: Option<ImageSource>,
    /// Operating-system output name, such as `DP-2`; the stable binding key.
    pub output: String,
    /// Excludes this display from image lighting when disabled.
    #[serde(default = "enabled", skip_serializing_if = "Clone::clone")]
    pub enabled: bool,
    /// User-defined display name; empty uses the system label or `Display N`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Center X in room units.
    pub x: f64,
    /// Center Y in room units (downward in the plan).
    pub y: f64,
    /// Physical width in room units.
    pub width: f64,
    /// Horizontal rotation in degrees, clockwise in plan view.
    #[serde(default)]
    pub rotation: f64,
    /// Center height in room units.
    #[serde(default)]
    pub z: f64,
    /// Width divided by height; zero means "fill from the live output".
    #[serde(default)]
    pub aspect: f64,
}

impl Screen {
    /// Creates a screen with the reference defaults (no rotation, floor height, 16:9).
    pub fn new(output: impl Into<String>, x: f64, y: f64, width: f64) -> Self {
        Self {
            id: String::new(),
            image_source: None,
            output: output.into(),
            enabled: true,
            name: String::new(),
            x,
            y,
            width,
            rotation: 0.0,
            z: 0.0,
            aspect: 16.0 / 9.0,
        }
    }

    /// Spatial key. Unmigrated in-memory fixtures retain the legacy key.
    pub fn key(&self) -> &str {
        if self.id.is_empty() {
            &self.output
        } else {
            &self.id
        }
    }

    /// The physical output used by this binding or by its window fallback.
    pub fn physical_output(&self) -> Option<&str> {
        match &self.image_source {
            Some(ImageSource::PhysicalDisplay { output }) => Some(output),
            Some(ImageSource::ActiveWindow | ImageSource::PinnedWindow) if !self.output.is_empty() => {
                Some(&self.output)
            }
            None if self.id.is_empty() && !self.output.is_empty() => Some(&self.output),
            _ => None,
        }
    }

    /// Whether both displays can reuse one capture and sampled palette.
    pub fn shares_image_with(&self, other: &Self) -> bool {
        match (&self.image_source, &other.image_source) {
            (
                None | Some(ImageSource::PhysicalDisplay { .. }),
                None | Some(ImageSource::PhysicalDisplay { .. }),
            ) => self
                .physical_output()
                .is_some_and(|output| other.physical_output() == Some(output)),
            (Some(source), Some(secondary)) => source == secondary,
            _ => false,
        }
    }

    /// Changes the capture binding and leaves the spatial identity untouched.
    pub fn bind_output(&mut self, output: String) {
        if self.id.is_empty() {
            self.id.clone_from(&self.output);
        }
        self.output.clone_from(&output);
        self.image_source = Some(ImageSource::PhysicalDisplay { output });
    }

    /// The image height in room units; a missing aspect assumes 16:9.
    pub fn height(&self) -> f64 {
        let aspect = if self.aspect > 0.0 {
            self.aspect
        } else {
            16.0 / 9.0
        };
        self.width / aspect
    }

    /// Unit right and forward vectors in the plan: `(cos a, sin a)` and `(-sin a, cos a)`.
    pub fn axes(&self) -> Axes {
        let angle = self.rotation.to_radians();
        let right = [angle.cos(), angle.sin()];
        Axes {
            right,
            forward: [-right[1], right[0]],
        }
    }
}

/// Right and forward unit vectors of a display in the room plan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Axes {
    /// Local +X of the display.
    pub right: [f64; 2],
    /// Direction the display faces.
    pub forward: [f64; 2],
}

/// A physical fixture or a virtual emitter with its universal pixel layout.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Light {
    /// Stable identifier.
    pub id: LightId,
    /// Display name.
    pub name: String,
    /// Anchor X in room units.
    pub x: f64,
    /// Anchor Y in room units.
    pub y: f64,
    /// Physical device; `None` for a virtual emitter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceId>,
    /// Number of generated layout points.
    pub zone_count: u32,
    /// Legacy zone orientation.
    pub zone_axis: ZoneAxis,
    /// Reverse the hardware order of the generated points.
    pub zone_reverse: bool,
    /// Horizontal rotation of the layout in degrees.
    pub zone_rotation: f64,
    /// Layout length or width in room units.
    pub zone_span: f64,
    /// Anchor height in room units.
    pub z: f64,
    /// Universal pixel layout.
    pub shape: Shape,
    /// Layout height in room units.
    pub pixel_height: f64,
    /// Pitch about the local Y axis in degrees.
    pub pitch: f64,
    /// Vertical light mapping: physical heights, or the extent fitted to the display span.
    pub vertical_fit: VerticalFit,
    /// Pixel matrix rows.
    pub rows: u32,
    /// Pixel matrix columns.
    pub columns: u32,
    /// Ordered local XYZ points of a Custom layout.
    pub custom_points: Vec<[f64; 3]>,
    /// Whether this virtual emitter contributes light.
    #[serde(skip_serializing_if = "Clone::clone")]
    pub enabled: bool,
    /// Emitter intensity.
    pub intensity: f64,
    /// Emitter influence radius in room units.
    pub radius: f64,
    /// Emitter distance falloff exponent.
    pub falloff: f64,
    /// Emitter color source.
    pub source: EmitterSource,
    /// Emitter static color as `#RRGGBB`.
    pub color: String,
    /// Comma-separated tags.
    pub tags: String,
    /// Group name.
    pub group: String,
    /// Per-device update-rate cap in Hz; zero uses the global rate.
    pub device_rate: u32,
}

impl Light {
    /// Creates a light with the reference defaults.
    pub fn new(id: impl Into<String>, name: impl Into<String>, x: f64, y: f64) -> Self {
        Self {
            id: LightId::new(id),
            name: name.into(),
            x,
            y,
            device: None,
            enabled: true,
            zone_count: 1,
            zone_axis: ZoneAxis::Vertical,
            zone_reverse: false,
            zone_rotation: 0.0,
            zone_span: 1.0,
            z: 0.0,
            shape: Shape::Legacy,
            pixel_height: 1.0,
            pitch: 0.0,
            vertical_fit: VerticalFit::Physical,
            rows: 4,
            columns: 4,
            custom_points: Vec::new(),
            intensity: 0.65,
            radius: 2.0,
            falloff: 1.0,
            source: EmitterSource::Screen,
            color: "#FF8040".to_owned(),
            tags: String::new(),
            group: String::new(),
            device_rate: 0,
        }
    }

    /// Whether the light is a physical device rather than a virtual emitter.
    pub fn is_physical(&self) -> bool {
        self.device.is_some()
    }

    /// The tags split at commas with surrounding whitespace removed.
    pub fn tag_list(&self) -> impl Iterator<Item = &str> {
        self.tags.split(',').map(str::trim)
    }
}

/// Deserialization view of a light that accepts both the current and legacy device fields.
#[derive(Deserialize)]
struct LightRecord {
    id: LightId,
    name: String,
    x: f64,
    y: f64,
    #[serde(default)]
    device: Option<DeviceRecord>,
    #[serde(default)]
    address: String,
    #[serde(default = "default_transport")]
    transport: String,
    #[serde(default = "one", deserialize_with = "lenient_u32")]
    zone_count: u32,
    #[serde(default = "vertical")]
    zone_axis: ZoneAxis,
    #[serde(default)]
    zone_reverse: bool,
    #[serde(default)]
    zone_rotation: f64,
    #[serde(default = "one_f64")]
    zone_span: f64,
    #[serde(default)]
    z: f64,
    #[serde(default = "legacy")]
    shape: Shape,
    #[serde(default = "one_f64")]
    pixel_height: f64,
    #[serde(default)]
    pitch: f64,
    #[serde(default = "physical_fit")]
    vertical_fit: VerticalFit,
    #[serde(default = "four", deserialize_with = "lenient_u32")]
    rows: u32,
    #[serde(default = "four", deserialize_with = "lenient_u32")]
    columns: u32,
    #[serde(default)]
    custom_points: Vec<[f64; 3]>,
    #[serde(default = "enabled")]
    enabled: bool,
    #[serde(default = "default_intensity")]
    intensity: f64,
    #[serde(default = "two_f64")]
    radius: f64,
    #[serde(default = "one_f64")]
    falloff: f64,
    #[serde(default = "screen_source")]
    source: EmitterSource,
    #[serde(default = "default_emitter_color")]
    color: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    group: String,
    #[serde(default, deserialize_with = "lenient_u32")]
    device_rate: u32,
}

#[derive(Deserialize)]
struct DeviceRecord {
    #[serde(default)]
    transport: Option<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    driver: Option<DriverId>,
}

impl<'de> Deserialize<'de> for Light {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let record = LightRecord::deserialize(deserializer)?;
        // A non-empty `device` object wins over the legacy `address`/`transport` pair.
        let (address, transport, driver) = match record.device {
            Some(DeviceRecord {
                transport,
                value: Some(value),
                driver,
            }) => (value, transport.unwrap_or_else(default_transport), driver),
            Some(DeviceRecord {
                transport: Some(transport),
                value: None,
                driver,
            }) => (String::new(), transport, driver),
            _ => (record.address, record.transport, None),
        };
        let device = (!address.is_empty()).then(|| {
            DeviceId::from(StoredDevice {
                transport,
                value: address,
                driver,
            })
        });
        Ok(Light {
            id: record.id,
            name: record.name,
            x: record.x,
            y: record.y,
            device,
            zone_count: record.zone_count,
            zone_axis: record.zone_axis,
            zone_reverse: record.zone_reverse,
            zone_rotation: record.zone_rotation,
            zone_span: record.zone_span,
            z: record.z,
            shape: record.shape,
            pixel_height: record.pixel_height,
            pitch: record.pitch,
            vertical_fit: record.vertical_fit,
            rows: record.rows,
            columns: record.columns,
            custom_points: record.custom_points,
            enabled: record.enabled,
            intensity: record.intensity,
            radius: record.radius,
            falloff: record.falloff,
            source: record.source,
            color: record.color,
            tags: record.tags,
            group: record.group,
            device_rate: record.device_rate,
        })
    }
}

/// The room plan: dimensions, displays and lights.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Room {
    /// Plan width (X) in room units.
    #[serde(default = "six")]
    pub width: f64,
    /// Plan depth (Y) in room units.
    #[serde(default = "four_f64")]
    pub height: f64,
    /// Displays in the room.
    #[serde(default)]
    pub screens: Vec<Screen>,
    /// Physical fixtures and virtual emitters.
    #[serde(default)]
    pub lights: Vec<Light>,
    /// Where the player sits; native game lighting is evaluated from here. `None` uses the
    /// default position in front of the display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listener: Option<Listener>,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            width: 6.0,
            height: 4.0,
            screens: Vec::new(),
            lights: Vec::new(),
            listener: None,
        }
    }
}

/// The Listener Anchor: the viewer's position and heading in the room.
///
/// Game directions (SGLP: +X right, +Y forward, +Z up) are evaluated from this point. The
/// heading uses the display convention: degrees clockwise in plan view, where 0 faces up the
/// plan (toward smaller Y), so a listener facing a display head-on has the display's rotation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Listener {
    /// Plan X in room units.
    pub x: f64,
    /// Plan Y in room units.
    pub y: f64,
    /// Eye height above the floor in room units.
    #[serde(default)]
    pub z: f64,
    /// Heading in degrees when `face_display` is off.
    #[serde(default)]
    pub yaw: f64,
    /// Turn toward the associated display automatically.
    #[serde(default = "enabled")]
    pub face_display: bool,
    /// Associated display (output name); empty follows the active display.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display: String,
}

impl Listener {
    /// A comfortable starting position: in front of `screen` at eye level, facing it.
    ///
    /// The viewing distance is 1.2 display widths (at least 0.6 room units), kept inside the room.
    pub fn in_front_of(screen: &Screen, room_width: f64, room_height: f64) -> Self {
        let axes = screen.axes();
        let distance = (screen.width * 1.2).max(0.6);
        let x = (screen.x + axes.forward[0] * distance).clamp(0.0, room_width.max(0.0));
        let y = (screen.y + axes.forward[1] * distance).clamp(0.0, room_height.max(0.0));
        Self {
            x,
            y,
            z: screen.z,
            yaw: screen.rotation,
            face_display: true,
            display: screen.key().to_owned(),
        }
    }
}

/// A game application the user has seen, with its permission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameApplication {
    /// The self-declared application name (metadata, not proof of identity).
    #[serde(default)]
    pub name: String,
    /// Whether the application may connect.
    #[serde(default = "enabled")]
    pub allowed: bool,
}

/// Game integration through the ScreenGlow Lighting Protocol (SGLP).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent user switches persisted as plain JSON booleans"
)]
pub struct GameSettings {
    /// The embedded loopback listener runs only when enabled.
    pub enabled: bool,
    /// IPv4 loopback port.
    pub port: u16,
    /// The continuous base source.
    pub source: LightingSource,
    /// What Native Game Lighting shows without a fresh game field.
    pub native_fallback: NativeFallback,
    /// Games may provide the base light.
    pub allow_lighting: bool,
    /// Games may trigger lighting events.
    pub allow_events: bool,
    /// Unknown games are refused until the user allows them.
    pub ask_new_games: bool,
    /// Known games by application ID.
    pub applications: BTreeMap<String, GameApplication>,
    /// Application ID chosen explicitly for the base light; empty chooses automatically.
    pub selected_application: String,
    /// Upper limit of game event intensity from 0 to 1.
    pub event_intensity: f64,
    /// Lights that game events may reach (target expression).
    pub event_target: String,
    /// After a game-activated launch, exit when the last game session ends.
    pub exit_with_games: bool,
}

impl Default for GameSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 47680,
            source: LightingSource::Automatic,
            native_fallback: NativeFallback::NoBaseLight,
            allow_lighting: true,
            allow_events: true,
            ask_new_games: false,
            applications: BTreeMap::new(),
            selected_application: String::new(),
            event_intensity: 1.0,
            event_target: "All".to_owned(),
            exit_with_games: false,
        }
    }
}

impl Room {
    /// Finds the first enabled room display bound to this live output.
    pub fn screen_for_output(&self, output: &str) -> Option<&Screen> {
        self.screens
            .iter()
            .find(|screen| screen.enabled && screen.physical_output() == Some(output))
    }

    /// Looks up a room display by its spatial key.
    pub fn screen(&self, output: &str) -> Option<&Screen> {
        self.screens.iter().find(|screen| screen.key() == output)
    }
}

/// Lookup from light id to its position in a room's light list.
///
/// Built once per settings snapshot so per-frame code resolves the current light (with its
/// latest color, intensity, group and tags) without rebaking. Later duplicates win, as in
/// the reference's `{light.id: light}` dictionary.
#[derive(Debug, Clone, Default)]
pub struct LightIndex {
    positions: std::collections::HashMap<LightId, usize>,
}

impl LightIndex {
    /// Indexes the lights of a room.
    pub fn new(room: &Room) -> Self {
        Self {
            positions: room
                .lights
                .iter()
                .enumerate()
                .map(|(position, light)| (light.id.clone(), position))
                .collect(),
        }
    }

    /// The light with `id` in `room`, which must be the room this index was built from.
    pub fn get<'a>(&self, room: &'a Room, id: &LightId) -> Option<&'a Light> {
        self.positions
            .get(id)
            .and_then(|&position| room.lights.get(position))
            .filter(|light| light.id == *id)
    }
}

/// A user-edited notification rule; absent fields use the event's defaults.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct EventRule {
    /// Notification color as `#RRGGBB`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Pulse duration in seconds.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_opt_f64"
    )]
    pub duration: Option<f64>,
    /// Pulse intensity from 0 to 1.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_opt_f64"
    )]
    pub intensity: Option<f64>,
    /// Priority; a higher value replaces an active lower-priority pulse.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_opt_i64"
    )]
    pub priority: Option<i64>,
    /// Target expression such as `All` or `group:Desk`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Pixel mask such as `Top`, `span:0.9,1` or `pixels:0,1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<String>,
    /// Blend mode; absent keeps the original soft pulse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<EventBlend>,
}

/// All persisted engine and room settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors the persisted reference settings schema key for key"
)]
#[serde(default)]
pub struct Settings {
    /// The room plan.
    pub room: Room,
    /// Manually selected output name.
    pub active: String,
    /// Display selection mode.
    pub mode: DisplayMode,
    /// Seconds the cursor must stay on an output before Follow Cursor switches.
    pub cursor_delay: f64,
    /// Global brightness from 0 to 1.
    pub brightness: f64,
    /// Saturation multiplier.
    pub saturation: f64,
    /// Color Vibrance (Selective Accents) from 0 to 1; zero keeps the natural screen colors.
    pub color_vibrance: f64,
    /// Shadow Depth from 0 to 1; zero keeps the natural screen tone.
    pub shadow_depth: f64,
    /// Smoothing time constant in seconds; zero disables smoothing.
    pub smoothing: f64,
    /// Horizontal spread of the screen projection.
    pub spread: f64,
    /// Distance attenuation strength.
    pub attenuation: f64,
    /// Default device update rate in Hz.
    #[serde(deserialize_with = "lenient_u32")]
    pub update_rate: u32,
    /// Legacy Static flag that overrides `base_source` when set.
    #[serde(rename = "static")]
    pub static_flag: bool,
    /// Static base color as `#RRGGBB`.
    pub static_hex: String,
    /// Audio reactivity enabled.
    pub audio_effects: bool,
    /// Onset sensitivity from 0 to 1.
    pub audio_sensitivity: f64,
    /// Audio effect strength from 0 to 1.
    pub audio_strength: f64,
    /// Audio envelope decay in seconds.
    pub audio_decay: f64,
    /// Connection and output-change confirmations, and named events.
    pub lamp_confirmations: bool,
    /// Connection confirmation color.
    pub connection_color: String,
    /// Audio-output change confirmation color.
    pub audio_output_color: String,
    /// Direct or Virtual lighting (Virtual adds local emitters and the Spatial Audio Field).
    pub lighting_mode: LightingMode,
    /// How screen colors are projected onto room points.
    pub projection: ProjectionModel,
    /// How the screen image is sampled (see [`SamplingModel`]).
    pub sampling: SamplingModel,
    /// Traditional Ambilight only: remove black bars touching the image edges. Physical
    /// sampling never crops.
    pub black_bars: bool,
    /// Screen, Static or Events base.
    pub base_source: BaseSource,
    /// Directional field width (16, 32, 64 or 128).
    #[serde(deserialize_with = "lenient_u32")]
    pub sphere_width: u32,
    /// Radial Spatial Audio Field in Virtual mode.
    pub spatial_audio: bool,
    /// Audio routes keyed by output node name, then `*`.
    pub audio_routes: BTreeMap<String, String>,
    /// Draw live light colors in the room editor.
    pub room_preview: bool,
    /// Whether the control panel of v0.1.0 is expanded. The canvas has no such panel any more; the
    /// value is kept for profiles that are also used with v0.1.0.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub controls_expanded: bool,
    /// Independently editable lighting presets.
    #[serde(skip_serializing_if = "crate::scenario::ScenarioProfiles::is_empty")]
    pub scenarios: crate::scenario::ScenarioProfiles,
    /// Whether the side panel of v0.1.0 is open; kept like `controls_expanded`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub inspector_visible: bool,
    /// Blend up to four enabled room displays in Virtual mode.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub blend_room_displays: bool,
    /// Minimizing the window hides it to the system tray (when a tray is available).
    pub minimize_to_tray: bool,
    /// The window's close button hides it to the system tray instead of quitting.
    pub close_to_tray: bool,
    /// Login autostart and the initial lighting state.
    pub startup: StartupSettings,
    /// Automatic power of the lamps.
    #[serde(skip_serializing_if = "PowerSettings::is_default")]
    pub power: PowerSettings,
    /// Software updates.
    pub updates: UpdateSettings,
    /// Slow decorative tint layer.
    pub decorative: bool,
    /// Screen capture rate in Hz.
    #[serde(deserialize_with = "lenient_u32")]
    pub capture_rate: u32,
    /// Lighting composition rate in Hz.
    #[serde(deserialize_with = "lenient_u32")]
    pub composition_rate: u32,
    /// Directional field update rate in Hz.
    #[serde(deserialize_with = "lenient_u32")]
    pub field_rate: u32,
    /// Notification rules keyed by event name.
    pub event_rules: BTreeMap<String, EventRule>,
    /// Manual override color as `#RRGGBB`; empty disables the override.
    pub manual_color: String,
    /// Manual override target expression.
    pub manual_target: String,
    /// Game integration (SGLP).
    pub game: GameSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            room: Room::default(),
            active: String::new(),
            mode: DisplayMode::Manual,
            cursor_delay: 0.35,
            brightness: 1.0,
            saturation: 1.2,
            color_vibrance: 0.0,
            shadow_depth: 0.0,
            smoothing: 0.24,
            spread: 1.5,
            attenuation: 0.0,
            update_rate: 20,
            static_flag: false,
            static_hex: "#40E0D0".to_owned(),
            audio_effects: false,
            audio_sensitivity: 0.55,
            audio_strength: 0.65,
            audio_decay: 0.28,
            lamp_confirmations: true,
            connection_color: "#28E0D0".to_owned(),
            audio_output_color: "#FFA428".to_owned(),
            lighting_mode: LightingMode::Direct,
            projection: ProjectionModel::Physical,
            sampling: SamplingModel::Physical,
            black_bars: true,
            base_source: BaseSource::Screen,
            sphere_width: 64,
            spatial_audio: false,
            audio_routes: BTreeMap::new(),
            room_preview: true,
            blend_room_displays: false,
            inspector_visible: false,
            controls_expanded: false,
            scenarios: crate::scenario::ScenarioProfiles::default(),
            minimize_to_tray: true,
            close_to_tray: false,
            startup: StartupSettings::default(),
            power: PowerSettings::default(),
            updates: UpdateSettings::default(),
            decorative: false,
            capture_rate: 30,
            composition_rate: 30,
            field_rate: 30,
            event_rules: BTreeMap::new(),
            manual_color: String::new(),
            manual_target: String::new(),
            game: GameSettings::default(),
        }
    }
}

impl Settings {
    /// The effective base source; the legacy `static` flag selects Static.
    pub fn source_kind(&self) -> BaseSource {
        if self.static_flag {
            BaseSource::Static
        } else {
            self.base_source
        }
    }

    /// Selects a base source and keeps the legacy flag consistent with it.
    pub fn set_base_source(&mut self, source: BaseSource) {
        self.base_source = source;
        self.static_flag = source == BaseSource::Static;
    }

    /// The route for an audio output: its own entry, then `*`, then `All`.
    pub fn audio_route(&self, sink: Option<&str>) -> &str {
        sink.and_then(|name| self.audio_routes.get(name))
            .or_else(|| self.audio_routes.get("*"))
            .map_or("All", String::as_str)
    }
}

fn enabled() -> bool {
    true
}
fn default_transport() -> String {
    "ble".to_owned()
}
fn one() -> u32 {
    1
}
fn four() -> u32 {
    4
}
fn one_f64() -> f64 {
    1.0
}
fn two_f64() -> f64 {
    2.0
}
fn four_f64() -> f64 {
    4.0
}
fn six() -> f64 {
    6.0
}
fn default_intensity() -> f64 {
    0.65
}
fn vertical() -> ZoneAxis {
    ZoneAxis::Vertical
}
fn legacy() -> Shape {
    Shape::Legacy
}
fn physical_fit() -> VerticalFit {
    VerticalFit::Physical
}
fn screen_source() -> EmitterSource {
    EmitterSource::Screen
}
fn default_emitter_color() -> String {
    "#FF8040".to_owned()
}

/// A JSON number accepted where the reference stores an integer.
#[derive(Deserialize)]
#[serde(untagged)]
enum Number {
    Integer(i64),
    Float(f64),
    Text(String),
}

impl Number {
    fn to_f64(&self) -> Option<f64> {
        match self {
            #[expect(clippy::cast_precision_loss, reason = "configuration integers are small")]
            Number::Integer(value) => Some(*value as f64),
            Number::Float(value) => Some(*value),
            Number::Text(text) => text.trim().parse().ok(),
        }
    }
}

fn lenient_u32<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let number = Number::deserialize(deserializer)?;
    let value = number
        .to_f64()
        .ok_or_else(|| serde::de::Error::custom("expected a number"))?;
    u32::try_from(crate::numeric::trunc_i64(value))
        .map_err(|_| serde::de::Error::custom(format!("{value} is outside the u32 range")))
}

fn lenient_opt_f64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f64>, D::Error> {
    Ok(Option::<Number>::deserialize(deserializer)?.and_then(|number| number.to_f64()))
}

fn lenient_opt_i64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    Ok(Option::<Number>::deserialize(deserializer)?
        .and_then(|number| number.to_f64())
        .map(crate::numeric::trunc_i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_fallbacks_follow_reference_semantics() {
        assert_eq!(LightingMode::parse("Virtual"), LightingMode::Virtual);
        assert_eq!(LightingMode::parse("virtual"), LightingMode::Direct);
        assert_eq!(Shape::parse("Spiral"), Shape::LinearStrip);
        assert_eq!(ZoneAxis::parse("Diagonal"), ZoneAxis::Horizontal);
        assert_eq!(DisplayMode::parse("Follow Cursor"), DisplayMode::FollowCursor);
    }

    #[test]
    fn device_records_without_a_driver_keep_their_meaning_and_stored_form() {
        for text in [
            r#"{"transport":"ble","value":"02:00:00:00:00:09"}"#,
            r#"{"transport":"sim","value":"sim-1"}"#,
            r#"{"transport":"imported-ble","value":"02:00:00:00:00:09"}"#,
        ] {
            let device: DeviceId = serde_json::from_str(text).expect("stored identity");
            assert_eq!(device.driver.as_str(), "surplife");
            assert_eq!(serde_json::to_string(&device).expect("JSON"), text);
        }
        let light: Light = serde_json::from_str(
            r#"{"id":"a","name":"A","x":1,"y":2,"device":{"transport":"ble","value":"x"}}"#,
        )
        .expect("light");
        assert_eq!(light.device, Some(DeviceId::new(Transport::Ble, "x")));
        assert_eq!(light.device.expect("device").to_string(), "ble:x");
    }

    #[test]
    fn device_identity_distinguishes_drivers_and_transports() {
        let json = r#"{"transport":"other-lamp/ble","value":"x"}"#;
        let other: DeviceId = serde_json::from_str(json).expect("identity");
        assert_ne!(other, DeviceId::new(Transport::Ble, "x"));
        assert_eq!(serde_json::to_string(&other).expect("JSON"), json);
        assert_eq!(other.to_string(), "other-lamp/ble:x");

        let light: Light = serde_json::from_str(
            r#"{"id":"a","name":"A","x":1,"y":2,
                "device":{"transport":"wall-panel/udp","value":"panel.local:7777"}}"#,
        )
        .expect("light");
        let panel = light.device.clone().expect("device");
        assert_eq!(
            panel,
            DeviceId::for_driver(
                DriverId::new("wall-panel"),
                Transport::Other("udp".into()),
                "panel.local:7777"
            )
        );
        assert!(panel.is_driven() && panel.is_physical());
        // The separate field of development builds is still understood, and then normalized.
        let field = r#"{"transport":"udp","value":"panel.local:7777","driver":"wall-panel"}"#;
        assert_eq!(serde_json::from_str::<DeviceId>(field).expect("identity"), panel);
        let stored = serde_json::to_string(&light).expect("JSON");
        assert_eq!(serde_json::from_str::<Light>(&stored).expect("round trip"), light);

        assert!(!DeviceId::new(Transport::Simulated, "sim-1").is_physical());
        let imported = DeviceId::new(Transport::Other("imported-ble".into()), "x");
        assert!(!imported.is_driven() && !imported.is_physical());
    }

    #[test]
    fn device_object_wins_over_legacy_address() {
        let light: Light = serde_json::from_str(
            r#"{"id":"a","name":"A","x":1,"y":2,"address":"old","transport":"ble",
                "device":{"transport":"ble","value":"02:00:00:00:00:09"}}"#,
        )
        .expect("valid light");
        assert_eq!(
            light.device,
            Some(DeviceId::new(Transport::Ble, "02:00:00:00:00:09"))
        );
        let legacy: Light =
            serde_json::from_str(r#"{"id":"a","name":"A","x":1,"y":2,"address":"x"}"#).expect("valid light");
        assert_eq!(legacy.device, Some(DeviceId::new(Transport::Ble, "x")));
        let virtual_light: Light =
            serde_json::from_str(r#"{"id":"a","name":"A","x":1,"y":2,"device":{}}"#).expect("valid light");
        assert_eq!(virtual_light.device, None);
    }

    #[test]
    fn audio_route_falls_back_to_star_then_all() {
        let mut settings = Settings::default();
        assert_eq!(settings.audio_route(Some("hdmi")), "All");
        settings.audio_routes.insert("*".into(), "Disabled".into());
        assert_eq!(settings.audio_route(Some("hdmi")), "Disabled");
        settings.audio_routes.insert("hdmi".into(), "group:Desk".into());
        assert_eq!(settings.audio_route(Some("hdmi")), "group:Desk");
        assert_eq!(settings.audio_route(None), "Disabled");
    }
}
