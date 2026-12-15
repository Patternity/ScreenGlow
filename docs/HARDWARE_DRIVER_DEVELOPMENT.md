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

## Who does what

```text
spatial engine → compositor → DeviceOutput → Scheduler → DriverRegistry → DeviceDriver
                                                                             └ DeviceConnection → transport → light
```

| The scheduler owns | The driver owns |
| --- | --- |
| one task per light, start, stop, cancellation | validating identities, finding lights, opening connections |
| the newest frame of each light (older ones are dropped) | encoding a frame and sending it now |
| rate limits, refresh timing | packets, channel order, fragmentation, sequence numbers, quirks |
| retries with growing pauses (0.6 s to 5 s) | reporting *why* something failed |
| power requests, the remembered "off" state | the power command and reading the state back |
| status and delivery statistics | detecting a lost connection |

The contract is in [`api.rs`](../crates/screenglow-devices/src/api.rs). The production example is the
[SurpLife driver](../crates/screenglow-devices/src/surplife/mod.rs). The
[memory driver](../crates/screenglow-devices/tests/memory_driver/mod.rs) is a second, unrelated
implementation used by the [contract tests](../crates/screenglow-devices/tests/driver_contract.rs).

A transport is not a driver. Two drivers may both use Bluetooth, and one driver may offer several
transports. There is no shared transport layer: use whatever suits the hardware inside your driver.

## A complete example

This driver controls imaginary lamps that print their colors. The code is compiled and run by
`cargo test --doc -p screenglow-devices`.

```rust
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use screenglow_core::color::Rgb8;
use screenglow_core::engine::backend::{DeviceOutput, OutputFrame};
use screenglow_core::model::{DeviceId, DriverId, Transport};
use screenglow_devices::{
    BoxFuture, ConnectionHealth, DeviceCapabilities, DeviceConnection, DeviceDriver, DeviceError,
    DriverInfo, DriverRegistry, FrameOutcome, HealthSignal, Scheduler,
};

type Shown = Arc<Mutex<Vec<Vec<Rgb8>>>>;

#[derive(Debug)]
struct PrinterDriver {
    shown: Shown,
}

impl DeviceDriver for PrinterDriver {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            id: DriverId::new("printer"),
            name: "Printer",
            hardware: "Imaginary lamps that print their colors",
        }
    }

    fn validate(&self, device: &DeviceId) -> Result<(), DeviceError> {
        match (device.transport.as_str(), device.value.as_str()) {
            ("paper", value) if !value.is_empty() => Ok(()),
            _ => Err(DeviceError::Configuration("a printer lamp needs a paper address".into())),
        }
    }

    fn connect<'a>(
        &'a self,
        _device: &'a DeviceId,
        found: &'a (dyn Fn() + Send + Sync),
    ) -> BoxFuture<'a, Result<Box<dyn DeviceConnection>, DeviceError>> {
        Box::pin(async move {
            // A real driver opens its transport here, every step bounded by a timeout.
            found();
            let (signal, health) = ConnectionHealth::channel();
            let lamp = PrinterLamp { shown: Arc::clone(&self.shown), health, _signal: signal };
            Ok(Box::new(lamp) as Box<dyn DeviceConnection>)
        })
    }
}

#[derive(Debug)]
struct PrinterLamp {
    shown: Shown,
    health: ConnectionHealth,
    // Call `lost()` when the connection breaks. Dropping it reports the same.
    _signal: HealthSignal,
}

impl DeviceConnection for PrinterLamp {
    fn capabilities(&self) -> DeviceCapabilities {
        DeviceCapabilities { points: Some(3), ..DeviceCapabilities::default() }
    }

    fn health(&self) -> ConnectionHealth {
        self.health.clone()
    }

    fn send_frame<'a>(
        &'a mut self,
        colors: &'a [Rgb8],
    ) -> BoxFuture<'a, Result<FrameOutcome, DeviceError>> {
        Box::pin(async move {
            if colors.len() != 3 {
                return Ok(FrameOutcome::Rejected("this lamp has 3 points".into()));
            }
            let started = Instant::now();
            self.shown.lock().expect("paper").push(colors.to_vec());
            Ok(FrameOutcome::Sent { transfer: started.elapsed() })
        })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, Result<(), DeviceError>> {
        Box::pin(async { Ok(()) })
    }
}

let shown = Shown::default();
let mut registry = DriverRegistry::new();
registry.register(Arc::new(PrinterDriver { shown: Arc::clone(&shown) })).expect("unique driver");
let scheduler = Scheduler::start(registry).expect("scheduler");

let lamp = DeviceId::for_driver(DriverId::new("printer"), Transport::Other("paper".into()), "tray-1");
let colors: Arc<[Rgb8]> = Arc::from([[255, 0, 0], [0, 255, 0], [0, 0, 255]]);
let frame = OutputFrame { colors: Arc::clone(&colors), rate: 20 };
scheduler.handle().publish(HashMap::from([(lamp, frame)]));

let deadline = Instant::now() + Duration::from_secs(5);
while shown.lock().expect("paper").is_empty() && Instant::now() < deadline {
    std::thread::sleep(Duration::from_millis(5));
}
assert_eq!(shown.lock().expect("paper")[..], [colors.to_vec()]);
scheduler.close();
```

## Identity and configuration

A light is identified by `DeviceId { driver, transport, value }`:

- `driver` is the stable identifier from `DriverInfo`: lowercase letters, digits and `-`. It names the
  protocol, is stored in user configurations and can never be renamed.
- `transport` says how the light is reached: `ble`, `sim` (emulated), or any name your driver defines
  through `Transport::Other`, such as `udp`. Names starting with `imported-` are reserved.
- `value` is yours to define: a Bluetooth address, `host:port`, a serial number. Pick something stable
  across restarts, because the room layout, presets and remembered power state refer to it.

In `config.json` a light of another driver looks like this:

```json
"device": { "transport": "udp", "value": "panel.local:7777", "driver": "wall-panel" }
```

A record without `driver` belongs to `surplife`: it was written before drivers had identifiers. That
rule describes old files. It is not a fallback, and new drivers always name themselves.

Selection is an exact lookup by identifier. An unknown driver is reported as "This version has no
driver …", and the record is kept. `validate` is called before any connection. It does no I/O and
rejects only identities that can never work.

**Manual configuration.** The light dialog only lists discovered lights. Lights of a driver without
discovery are added to `config.json` by hand for now.

## Discovery

`discover` is optional. Return `None` if the hardware cannot be found automatically. Otherwise return
the lights that your driver can really operate, each with an identity naming your driver. Fill in
`points` and `signal` only if you know them.

The scheduler runs the drivers' searches one after another, so a search may use the Bluetooth adapter
exclusively. If two drivers claim the same light, the user sees both and chooses. The scheduler refuses
to operate one physical light (same transport and value) through two drivers at once.

## Connecting

1. `connect` opens the transport and performs the handshake. Call `found` once the light was located;
   this only changes the displayed state.
2. `initialize` reads the current state, such as power and point count. It must not change what the
   light shows.
3. Frames and power requests follow.
4. `close` releases everything and leaves the light showing its last color.

The scheduler never connects a light again before the previous connection has been closed.

**Cancellation.** The scheduler cancels by dropping the future it is waiting for. After a dropped
`send_frame` or `set_power` it still calls `close`. After a dropped `connect` there is no connection to
close, so sockets and tasks opened so far must be released by `Drop`. If the release itself needs an
`await`, as disconnecting in BlueZ does, implement `abandon`.

**Bounded I/O.** All lights share one thread. Give every wait a timeout, and never block: run blocking
platform calls in `tokio::task::spawn_blocking` or on a thread owned by the connection. `close` and
`abandon` are cut off after 30 seconds. Other calls are not, and a call that hangs leaves its light
stuck, although the other lights keep working.

**Background work**, such as a keep-alive ping or a reader, runs in a task owned by the connection.
Stop it in `close` and in `Drop`.

**Connection loss** is reported through `ConnectionHealth`. Connectionless hardware keeps its
`HealthSignal` without using it.

## Frames

`send_frame` receives one RGB color per point, in the light's own order (index 0 is the first point of
the hardware). Geometry, rotation and reversed mounting are already applied. Colors are 8-bit sRGB;
any conversion the hardware needs is yours.

The scheduler offers the newest frame when its colors changed, after every power request and after
`refresh_interval`. It never offers frames to a light the user switched off.

| Outcome | Meaning |
| --- | --- |
| `Sent { transfer }` | handed to the light; `transfer` is the time the transfer itself took |
| `Unchanged` | the light already shows it, for example because the encoded bytes are identical |
| `Deferred` | the light had to be prepared first; the newest frame is offered again at once |
| `Rejected(reason)` | this light cannot show this frame; the reason is displayed, the connection stays |
| `Err(error)` | communication failed; the connection is closed and reopened |

- Reject frames with a point count you cannot show, including empty ones.
- If you skip identical payloads, forget the last payload in `set_power`, because the light may have
  lost its picture.
- Set `refresh_interval` if the hardware falls back to its own program without fresh data, and do not
  skip identical payloads in that case.

**Rates.** The user sets the rate per light. `max_rate` lowers it to what the hardware can take. A slow
`send_frame` lowers the real rate by itself, and frames published meanwhile replace each other.

## Capabilities

`capabilities` is read often and must be cheap: return stored values. Report what you know. `points:
None` means unknown, and a value learned later is picked up automatically. Do not claim
`power_control` for hardware without a power command.

## Power

- `set_power` is called only for explicit requests and only with `power_control`.
- Return the state the light **reported** afterwards, or `None` if it cannot tell. `None` is shown as
  "not confirmed". Never return the requested state as if it had been confirmed.
- `power()` is the last reported state, or `None`.
- A request for a light without power control is reported as unsupported. The light then keeps its
  last color, because no frames are sent until the user switches it on again.
- If frames do not wake a sleeping light, wake it inside `send_frame` and return `Deferred`. This is
  safe: frames are never offered after the user switched the light off.

## Errors

| Error | Use it for | Effect |
| --- | --- | --- |
| `Unavailable` | not reachable now | shown as waiting, retried |
| `Connect` | connecting failed | retried |
| `Lost` | the connection broke | reopened |
| `Communication` | a failed or timed-out transfer | reopened |
| `Unsupported` | the hardware has no such function | connection stays open |
| `Configuration` | the identity cannot work | shown, not retried |
| `Permanent` | this light can never work, such as wrong firmware | shown, not retried |

Error texts are shown to the user. Do not retry inside the driver beyond a protocol's own immediate
repeat; the scheduler does it without overlapping attempts.

## Diagnostics

Log with `tracing`: connection steps at `debug`, per-frame details at `trace`. The scheduler already
logs transfer times, and `screenglow-cli --metrics` prints the status of every light. A driver may add
its own tools under `crates/screenglow-devices/examples/`.
[`hardware_probe`](../crates/screenglow-devices/examples/hardware_probe.rs) is the interactive probe
for SurpLife lamps.

## Testing

Tests must not need hardware. Provide:

- unit tests for encoding and decoding, with byte sequences captured from a real light;
- scheduler tests against an emulated light: frame order, identical frames, rejected frames, power,
  connection loss, removal while connecting, and shutdown. `driver_contract.rs` shows all of them;
- a run on real hardware, described in the pull request: light model, operating system, what worked.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
```

## Common mistakes

- Queueing frames in the driver. The light then lags behind the screen. Send now, or fail.
- Sleeping to limit the rate. Use `max_rate`.
- Reconnecting inside the driver. Report `Lost`.
- Reporting an unreachable light as `Configuration`. It would never be retried.
- Returning `Err` for a frame with the wrong number of points. The link would reconnect forever; use
  `Rejected`.
- Starting a task in `connect` that survives a dropped future.
- Switching the light on in `connect` or `initialize`.
