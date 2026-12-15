# Writing a hardware driver

ScreenGlow drives lights through *hardware drivers*. A driver knows one hardware protocol and
nothing about rooms, displays or effects. This guide is the reference for adding one.

Adding a driver takes three changes:

| File | Change |
| --- | --- |
| `crates/screenglow-devices/src/<driver>.rs` (or a folder) | the driver and its tests |
| `crates/screenglow-devices/src/lib.rs` | `pub mod <driver>;` |
| `crates/screenglow-devices/src/registry.rs` | one `register` call in `builtin_drivers` |

A protocol that needs a new crate also changes `crates/screenglow-devices/Cargo.toml`, and user
documentation lists the new hardware. If anything else has to change (the scheduler, the engine, the
compositor, another driver), the contract is missing something. Please open an issue instead of
adding a special case.

- [Who does what](#who-does-what)
- [A complete example](#a-complete-example-a-manually-configured-network-light)
- [Identity and stored configuration](#identity-and-stored-configuration)
- [Endpoints: one connection per device](#endpoints-one-connection-per-device)
- [Point counts](#point-counts)
- [Discovery and manual configuration](#discovery-and-manual-configuration)
- [Connecting and releasing](#connecting-and-releasing)
- [Blocking calls and shutdown](#blocking-calls-and-shutdown)
- [Frames](#frames), [Power](#power), [Errors](#errors)
- [Diagnostics](#diagnostics), [Testing](#testing), [Common mistakes](#common-mistakes)

## Who does what

```text
spatial engine → compositor → DeviceOutput → Scheduler → DriverRegistry → DeviceDriver
                                                                             └ DeviceConnection → transport → light
```

| The scheduler owns | The driver owns |
| --- | --- |
| one task per light, start, stop, cancellation | finding lights, opening and closing connections |
| exclusive use of each device | naming the device behind an identity, confirming its release |
| the newest frame of each light (older ones are dropped) | encoding a frame and sending it now |
| rate limits, refresh timing, retry pauses | packets, channel order, fragmentation, quirks |
| power requests and the remembered "off" | the power command and reading the state back |
| status and delivery statistics | reporting lost connections and *why* something failed |

The contract is in [`api.rs`](../crates/screenglow-devices/src/api.rs). The production example is the
[SurpLife driver](../crates/screenglow-devices/src/surplife/mod.rs). The
[memory driver](../crates/screenglow-devices/tests/memory_driver/mod.rs) is an unrelated implementation
used by the [contract tests](../crates/screenglow-devices/tests/driver_contract.rs), which also show how
every rule below is checked.

A transport is not a driver. Two drivers may both use Bluetooth, and one driver may offer several
transports. There is no shared transport layer: use whatever suits the hardware inside your driver.

## A complete example: a manually configured network light

This driver sends colors to a panel over UDP. The panel cannot be discovered and reports nothing, so the
user enters its address and point count in `config.json`. The example starts from that file and ends with a
real datagram. It is compiled and run by `cargo test --doc -p screenglow-devices`.

```rust
use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use screenglow_core::color::Rgb8;
use screenglow_core::engine::backend::{DeviceOutput, OutputFrame};
use screenglow_core::model::{DeviceId, DriverId};
use screenglow_devices::{
    BoxFuture, ConnectionHealth, DeviceCapabilities, DeviceConnection, DeviceDriver, DeviceError,
    DriverInfo, DriverRegistry, Endpoint, FrameOutcome, HealthSignal, Scheduler,
};

#[derive(Debug)]
struct WallPanelDriver;

fn address(device: &DeviceId) -> Result<SocketAddr, DeviceError> {
    if device.transport.as_str() != "udp" {
        return Err(DeviceError::Configuration("a wall panel uses the transport udp".into()));
    }
    device.value.parse().map_err(|_| {
        DeviceError::Configuration("enter the panel as address:port, such as 192.0.2.7:7777".into())
    })
}

impl DeviceDriver for WallPanelDriver {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            id: DriverId::new("wall-panel"),
            name: "Wall panel",
            hardware: "Example panels that show RGB datagrams",
        }
    }

    fn endpoint(&self, device: &DeviceId) -> Result<Endpoint, DeviceError> {
        // Printing the parsed address gives every spelling of it the same endpoint.
        Ok(Endpoint::new("udp", address(device)?.to_string()))
    }

    fn connect<'a>(
        &'a self,
        device: &'a DeviceId,
        found: &'a (dyn Fn() + Send + Sync),
    ) -> BoxFuture<'a, Result<Box<dyn DeviceConnection>, DeviceError>> {
        Box::pin(async move {
            let panel = address(device)?;
            found();
            let open = || {
                let local = if panel.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
                let socket = UdpSocket::bind(local)?;
                socket.set_nonblocking(true)?;
                socket.connect(panel)?;
                Ok(socket)
            };
            let socket = open().map_err(|error: std::io::Error| DeviceError::Connect(error.to_string()))?;
            let (signal, health) = ConnectionHealth::channel();
            Ok(Box::new(WallPanel { socket, health, _signal: signal }) as Box<dyn DeviceConnection>)
        })
    }

    fn release<'a>(&'a self, _device: &'a DeviceId) -> BoxFuture<'a, Result<(), DeviceError>> {
        // The socket closes when the connection or the `connect` future is dropped, which has
        // happened by now, and the panel keeps no session. Nothing is left to wait for.
        Box::pin(async { Ok(()) })
    }
}

#[derive(Debug)]
struct WallPanel {
    socket: UdpSocket,
    health: ConnectionHealth,
    // UDP has no connection that could break, so this is only kept alive.
    _signal: HealthSignal,
}

impl DeviceConnection for WallPanel {
    fn capabilities(&mut self) -> DeviceCapabilities {
        // The panel cannot tell its point count, so the light's layout decides it.
        DeviceCapabilities { points: None, max_rate: Some(30), ..DeviceCapabilities::default() }
    }

    fn health(&self) -> ConnectionHealth {
        self.health.clone()
    }

    fn send_frame<'a>(
        &'a mut self,
        colors: &'a [Rgb8],
    ) -> BoxFuture<'a, Result<FrameOutcome, DeviceError>> {
        Box::pin(async move {
            if colors.is_empty() {
                return Ok(FrameOutcome::Rejected("there is nothing to show".into()));
            }
            let started = Instant::now();
            match self.socket.send(colors.as_flattened()) {
                Ok(_) => Ok(FrameOutcome::Sent { transfer: started.elapsed() }),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(FrameOutcome::Deferred),
                Err(error) => Err(DeviceError::Communication(error.to_string())),
            }
        })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, Result<(), DeviceError>> {
        Box::pin(async { Ok(()) })
    }
}

// The panel, played by a socket on this computer.
let panel = UdpSocket::bind("127.0.0.1:0").expect("panel");
panel.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");

// What the user writes into config.json.
let document = serde_json::json!({
    "format_version": 4,
    "room": { "lights": [{
        "id": "panel", "name": "Wall panel", "x": 2.0, "y": 0.4,
        "shape": "Vertical Light Bar", "zone_count": 3,
        "device": { "transport": "wall-panel/udp", "value": panel.local_addr().expect("address").to_string() }
    }] }
});
let settings = screenglow_core::config::parse(&document.to_string(), "config.json".as_ref())
    .expect("valid configuration");
let light = settings.room.lights[0].device.clone().expect("device");

// What the application does. A built-in driver is registered in `builtin_drivers` instead.
let mut registry = DriverRegistry::new();
registry.register(Arc::new(WallPanelDriver)).expect("unique driver");
let scheduler = Scheduler::start(registry).expect("scheduler");
let colors: [Rgb8; 3] = [[255, 0, 0], [0, 255, 0], [0, 0, 255]];
let frame = OutputFrame { colors: Arc::from(colors), rate: 20 };
scheduler.handle().publish(HashMap::from([(light, frame)]));

let mut received = [0; 64];
let length = panel.recv(&mut received).expect("a datagram");
assert_eq!(received[..length], [255, 0, 0, 0, 255, 0, 0, 0, 255]);
scheduler.close().expect("everything released");
```

## Identity and stored configuration

A light is identified by `DeviceId { driver, transport, value }`:

- `driver` is the stable identifier from `DriverInfo`: lowercase letters, digits and `-`. It names the
  protocol, is stored in user configurations and can never be renamed.
- `transport` says how the light is reached: `ble`, `sim` (emulated), or any name your driver defines,
  such as `udp`. It must not contain `/`. Names starting with `imported-` are reserved.
- `value` is yours to define: a Bluetooth address, `address:port`, a serial number. Pick something stable
  across restarts, because the room layout, presets and remembered power state refer to it.

The stored form joins the first two:

```json
"device": { "transport": "wall-panel/udp", "value": "192.0.2.7:7777" }
```

A transport without a driver, such as `"ble"`, belongs to `surplife`. Version 0.1.0 wrote such records
before drivers had identifiers, and they are still written that way. This describes old files. It is not a
fallback: new drivers always name themselves.

**Why the driver is part of the transport.** Version 0.1.0 operates exactly the transports `ble` and `sim`.
It keeps any other name as it is and never connects to it. A user who goes back to 0.1.0, by hand or through
the updater's rollback, therefore cannot drive your hardware with the SurpLife protocol, and nothing is lost
on the way. `tools/check-v0.1.0-compatibility.sh` proves this with the code of that release.

Selection is an exact lookup by identifier. A light of an unknown driver shows "This version has no
driver …", and its record is kept.

## Endpoints: one connection per device

An identity is a name in a file. An `Endpoint` is the device itself. `endpoint` turns the first into the
second, without I/O, and the scheduler gives each endpoint to one connection at a time. That holds across
drivers, so two entries for one device never compete: the second shows "Already controlled as …".

Two rules make this work:

1. **Canonical.** All spellings of one address must give equal endpoints. Parse the address and print it,
   or use the constructor for the transport. Do not change what does not need it: serial numbers and paths
   can be case-sensitive. The stored identity is never rewritten.
2. **Shared namespace.** Drivers on the same transport use the same namespace and canonical form.

| Transport | Use |
| --- | --- |
| Bluetooth | `Endpoint::bluetooth(address)`, required for every Bluetooth driver |
| UDP, TCP | `Endpoint::new("udp", …)`, `Endpoint::new("tcp", …)` with a printed `SocketAddr` |
| USB, serial | `Endpoint::new("usb", …)`, `Endpoint::new("serial", …)` with a stable serial number or path |
| Emulation | `Endpoint::private(&driver, …)`: never equal to anything of another driver |

**Limits.** Equality only works within a namespace. A light that can be reached over Bluetooth and over the
network, or under a host name and its address, has several endpoints, and ScreenGlow cannot see that they
belong together. Nor can it see other programs that use the device.

An error from `endpoint` is final until the user changes the configuration, so report only identities that
can never work. An unreachable device is reported by `connect`.

## Point counts

Three different numbers are involved:

| Number | Meaning | Where |
| --- | --- | --- |
| Layout points | how many points the user's drawing of the light has, 1 to 256 | stored with the light |
| Discovered points | what a search revealed; only shapes the first layout | `DeviceCandidate::points` |
| Confirmed points | what the hardware reported on this connection | `DeviceCapabilities::points` |

- `None` means *unknown*. Never report a guess as a confirmed count.
- Once a count is confirmed, every frame has that many colors. It replaces discovered and earlier counts,
  higher or lower, also while connected and after a reconnect. Frames of the previous length can still
  arrive for a moment: reject them.
- Without a confirmed count, frames have the discovered count or the number of layout points.
- The stored layout never changes by itself. ScreenGlow spreads the confirmed points over the shape the user
  drew. If the hardware reports its old count again, everything looks as before.
- **One light can have at most 256 points.** A device that reports more, or none, is refused with a message.
  It is not truncated, because nobody could tell which points are missing. If the controller has independent
  outputs, offer each output as its own device.

## Discovery and manual configuration

`discover` is optional. Return `None` if the hardware cannot be found automatically. Otherwise return the
lights your driver can really operate, each with an identity naming your driver. Fill in `points` and
`signal` only if the search revealed them.

- Searches run one after another, so yours may use the Bluetooth adapter exclusively.
- A candidate your own `endpoint` refuses is dropped.
- If two drivers claim the same device, the user sees both with the driver's name and chooses.
- A candidate that is already in the room is not added twice, whatever its spelling or driver.
- A light is added only if the room can be saved afterwards. A candidate with 0 or more than 256 points is
  refused with a message, and the room stays as it was.

**Manual configuration.** The light dialog only lists discovered lights. Lights of a driver without
discovery are entered in `config.json` while ScreenGlow is closed, as in the example above. `id` must be
unique in the room; everything except `id`, `name`, `x`, `y` and `device` has a default. If the hardware
reports no point count, `zone_count` decides the length of each frame. Afterwards the light can be placed and
shaped in the room editor like any other.

## Connecting and releasing

1. `connect` opens the transport and performs the handshake. Call `found` once the light was located; this
   only changes the displayed state.
2. `initialize` reads the current state, such as power and point count. It must not change what the light
   shows.
3. Frames and power requests follow.
4. `close` ends the connection and leaves the light showing its last color.

**The device stays reserved until it is confirmed free.** Only two answers count as a confirmation: `Ok`
from `close`, and `Ok` from `release`.

| What happened | What follows |
| --- | --- |
| `close` returned `Ok` | the device is free |
| `close` failed, or took longer than 30 s | `release` |
| `connect` failed, or was cancelled | `release` |
| the driver panicked | `release` |
| `release` failed, or took longer than 30 s | the device is quarantined |

In quarantine the light shows the reason, and `release` is called again after 1 s, 2 s, 4 s and so on, at
most every 60 s. This goes on until it succeeds, also if the light was removed from the room. Nobody else can
connect to the device meanwhile: not the same entry, another spelling or another driver. Other lights keep
working. Restarting ScreenGlow ends a quarantine.

So `release` must be honest:

- If dropping your connection and your futures frees everything, return `Ok`, as in the example.
- If a system service holds the connection, ask it. The SurpLife driver disconnects through BlueZ and waits
  until BlueZ reports the device as disconnected.
- If a thread of yours may still use the device, return an error until it has ended.

**Cancellation.** The scheduler cancels by dropping the future it is waiting for. After a dropped
`send_frame` or `set_power` it calls `close`; after a dropped `connect` it calls `release`. A dropped future
stops at its last `await`. It does not stop threads, blocking calls or system services.

**Background work**, such as a keep-alive ping or a reader, runs in a task owned by the connection. Stop it
in `close` and in `Drop`.

**Connection loss** is reported through `ConnectionHealth`. The scheduler then closes the connection and
connects again. Connectionless hardware keeps its `HealthSignal` without using it.

## Blocking calls and shutdown

All lights share one thread, so a driver must never block it. Give every asynchronous wait a timeout.

A blocking library call belongs in `tokio::task::spawn_blocking` or on a thread owned by the connection.
That keeps other lights running, but **it makes the call neither cancellable nor limited in time**. Neither
dropping the future, nor `tokio::time::timeout`, nor the limits below stop a call that has started.
Therefore:

- Use only calls with a time limit of their own, such as a socket or serial read timeout of a second or less.
- Keep track of running calls in the driver, for example with a counter, and let `release` fail while one can
  still touch the device.
- If the library offers no limit, do not use it inside ScreenGlow's process.

When ScreenGlow stops, it asks every light to close, then to confirm the release once more:

| Step | Limit | If it is exceeded |
| --- | --- | --- |
| all `close` and `release` calls together | 30 s | the light is logged as not released |
| blocking calls still running | 5 s | logged, and the call is left behind |
| the device thread itself | 5 s | logged, and the thread is left behind |

`Scheduler::close` returns within the sum of these limits and names everything left behind. ScreenGlow does
not kill threads, because that could corrupt memory. The operating system ends them, and closes their
handles, when the process exits moments later. What a *device* or *system service* does then is outside its
control: a Bluetooth connection held by BlueZ, for example, can outlive the process.

**Platform thread affinity.** `enter_thread` prepares the device thread, for example for WinRT, and its guard
is dropped there after the steps above. A blocking call left behind may still run at that moment, so it must
not rely on that guard.

## Frames

`send_frame` receives one RGB color per point, in the light's own order (index 0 is the first point of the
hardware). Geometry, rotation and reversed mounting are already applied. Colors are 8-bit sRGB; any
conversion the hardware needs is yours.

The scheduler offers the newest frame when its colors changed, after every power request, and after
`refresh_interval`. It never offers frames to a light the user switched off.

| Outcome | Use it when | Next offer |
| --- | --- | --- |
| `Sent { transfer }` | the frame was handed to the light | a new frame, after the rate limit |
| `Unchanged` | the encoded frame is what the light already shows | a new frame, at once |
| `Deferred` | nothing was sent: the light had to be woken, or its buffer is full | the newest frame after 2 ms, then 4 ms and so on up to 250 ms while the answer repeats |
| `Rejected(reason)` | this light cannot show this frame | a *different* frame after the rate limit; the same one only if the capabilities changed or a power request was carried out |
| `Err(error)` | communication failed | the newest frame, on the next connection |

- Only `Sent` counts as a delivered frame in the statistics. `transfer` is the time the transfer itself took,
  without preparation or confirmation.
- **Backpressure** is `Deferred`. Never queue frames and never sleep.
- **Rates.** The user sets the rate per light, and `max_rate` lowers it to what the hardware can take. The
  limit applies to sent and rejected frames. A slow `send_frame` lowers the real rate by itself, and frames
  published meanwhile replace each other.
- **Identical payloads.** Different colors can encode to the same bytes. A driver may remember the last
  payload and answer `Unchanged`. It must forget it in `set_power`, because the light may have lost its
  picture.
- **Refresh.** Set `refresh_interval` if the hardware falls back to its own program without fresh data. A
  refresh arrives as an ordinary unchanged frame, so such a driver must not skip identical payloads.

## Power

Two things are kept apart: what the user *wants*, and the *command* that brings it about.

- **The wish lasts.** A light the user switched off gets no frames until it is switched on, also after a
  restart.
- **The command does not.** It is sent within 8 seconds of the request or never. A light that was unreachable
  for longer is not switched on or off later, when it comes back or when lighting starts. The user sees "not
  confirmed".
- A request that arrives while the link is down is carried out if the light returns within those 8 seconds.
  If the connection breaks during the command, it is repeated within the same time.
- **Reconnecting repeats nothing**, with one exception that keeps a wish true: if the light had confirmed
  "off" in this session and reports "on" after reconnecting, as lamps do after a power cut, it is switched
  off again. A remembered "off" from an earlier session only holds frames back and never sends a command.

For the driver:

- `set_power` is called only with `power_control`. Return the state the light **reported** afterwards, or
  `None` if it cannot tell. `None` is shown as "not confirmed". Never return the requested state as if it had
  been confirmed. A late confirmation still counts.
- `power()` is the last reported state, or `None` if it is unknown.
- A request for a light without power control is reported as unsupported. The light then keeps its last
  color, because no frames are sent until the user switches it on again.
- If frames do not wake a sleeping light, wake it inside `send_frame` and return `Deferred`. This is safe:
  frames are never offered after the user switched the light off.

## Errors

| Error | Use it for | From `connect` | On an open connection |
| --- | --- | --- | --- |
| `Unavailable` | not reachable now | shown as waiting, retried | reopened |
| `Connect` | connecting failed | retried | reopened |
| `Lost` | the connection broke | retried | reopened |
| `Communication` | a failed or timed-out transfer | retried | reopened |
| `Unsupported` | a missing function | **final** | `initialize`: skipped; `send_frame`: rejected; `set_power`: unsupported; the connection stays |
| `Configuration` | the identity cannot work | final | final, after closing |
| `Permanent` | this light can never work, such as wrong firmware | final | final, after closing |

Retries start after 0.6 s and slow down to every 5 s. A *final* error is shown and not retried until the
light is changed, removed or added again, or ScreenGlow restarts. An error from `close` or `release` never
affects retries; it only keeps the device reserved.

Error texts are shown to the user. Do not retry inside the driver beyond a protocol's own immediate repeat.

## Diagnostics

Log with `tracing`: connection steps at `debug`, per-frame details at `trace`. The scheduler already logs
transfer times, and `screenglow-cli --metrics` prints the status of every light. A driver may add its own
tools under `crates/screenglow-devices/examples/`.
[`hardware_probe`](../crates/screenglow-devices/examples/hardware_probe.rs) is the interactive probe for
SurpLife lamps.

## Testing

Tests must not need hardware. Provide:

- unit tests for encoding and decoding, with byte sequences captured from a real light;
- a test that all spellings of an address give the same endpoint;
- scheduler tests against an emulated light: frame order, identical and rejected frames, changed point
  counts, power, connection loss, removal while connecting, a failing `close` and `release`, and shutdown.
  `driver_contract.rs` shows all of them. `Scheduler::start_with` takes shorter limits for such tests;
- a run on real hardware, described in the pull request: light model, operating system, what worked.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
```

## Common mistakes

- Returning `Ok` from `release` without knowing. Two connections may then compete for the light.
- Believing that a timeout stops a blocking call. It only stops waiting for it.
- Building an `Endpoint` from the text the user typed.
- Queueing frames in the driver. The light then lags behind the screen. Send now, defer, or fail.
- Sleeping to limit the rate. Use `max_rate`.
- Reconnecting inside the driver. Report `Lost`.
- Reporting an unreachable light as `Configuration`. It would never be retried.
- Returning `Err` for a frame with the wrong number of points. The link would reconnect forever; use
  `Rejected`.
- Reporting a guessed point count as confirmed.
- Switching the light on in `connect` or `initialize`.
