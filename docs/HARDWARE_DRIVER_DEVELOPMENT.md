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
- [Who owns what](#who-owns-what)
- [Connecting and releasing](#connecting-and-releasing)
- [Threads and blocking](#threads-and-blocking)
- [Shutdown](#shutdown), [Panics](#panics)
- [Frames](#frames), [Power](#power), [Errors and pauses](#errors-and-pauses)
- [Not supported](#not-supported)
- [Diagnostics](#diagnostics), [Testing](#testing), [Common mistakes](#common-mistakes)

## Who does what

```text
spatial engine → compositor → DeviceOutput → Scheduler ─┬─ thread of driver A: DeviceDriver → DeviceConnection → light
                                                         ├─ thread of driver B: …
                                                         └─ coordinator: searches
```

Each driver has its own thread with its own asynchronous runtime, and each light is a task on the thread of
its driver. A driver that hangs or blocks stops its own lights, not those of other drivers.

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
            discovery_hint: None,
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
registry.register(WallPanelDriver).expect("unique driver");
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

`endpoint` is a pure computation on the identity: no I/O, no DNS lookup, no waiting for a lock. It runs often,
and its result is remembered: the same identity must always give the same endpoint.

**Several outputs on one controller.** Each output that is a light of its own needs its own identity and its
own endpoint, for example `192.0.2.7:7777/2`. The scheduler then opens one connection per output, at the same
time. If the controller accepts only one connection, the driver has to share it itself: open it for the first
output and end it after the last. There is no ready-made support for this.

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

- **A search has a deadline.** It is asked to take about 6 seconds and is cancelled after 10. The user then
  sees that it did not finish, keeps what other drivers found, and the next driver searches. A driver whose
  cancelled search is still running is not asked again until it has ended.
- **Cancelling means dropping the future.** Whatever the search started must end with it, without waiting:
  stop scanners in `Drop`, keep no background task alive. According to its documentation, BlueZ ends a search
  when the D-Bus connection that started it closes, which is why the SurpLife driver owns one per search.
- **A search has no exclusive use of the adapter.** Searches never overlap each other. They do overlap with
  connecting, feeding and releasing lights, of your own and of other drivers. Expect "in progress" answers
  and lost advertisements, and never reset an adapter you share.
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

## Who owns what

| Thing | Owner | Ends |
| --- | --- | --- |
| driver object | the application until the scheduler starts, then the driver's thread | dropped on that thread, last of all |
| endpoint (the right to use a device) | the scheduler, for one light | when the driver confirmed the release |
| `DeviceConnection` | the task of that light | given to `close` |
| futures of your driver | the task of that light | dropped when finished or cancelled |
| tasks, threads and sockets you start | your connection, or your driver | you end them: in `close`, in `Drop`, or in `release` |
| what a system service or the device keeps for you | nobody inside ScreenGlow | you end it in `close` or `release`, and check that it ended |

The last line is the important one. A Bluetooth service, a vendor daemon or the controller itself can keep a
connection after every Rust object is gone. Only your driver knows about it, so `release` is called on the
driver, not on the connection.

A child task must not outlive its owner. Abort it in `Drop`; an aborted task stops at its next `await`. If a
task has to outlive a cancelled future, because an external request is still open, remember it in the driver
and wait for it in `release`. The SurpLife driver does this with a `Connect` request that BlueZ has not
answered yet.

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

**What confirms a release.** Return `Ok` only for what you know:

- Dropping your connection and your futures frees everything: `Ok`, as in the example.
- A service reports explicitly that the device is disconnected, or that it no longer exists: `Ok`.
- A service does not answer, answers without the state, or your monitoring ended: an error. Missing
  information is not a confirmation.
- A request that could still connect the device is open: wait for its answer, then end what it did. A
  "not connected" before that proves nothing.
- Your own time limit for that answer ran out, or you can no longer receive it: an error. The service does not
  know that you stopped waiting. Most libraries forget a call after its time limit, so keep listening for the
  late answer, or wait until the device or the service is gone. Restarting the service ends its requests.
- A thread of yours may still use the device: an error until it has ended.

`close` follows the same rules. The SurpLife driver uses one function for both.

**Cancellation.** The scheduler cancels by dropping the future it is waiting for. After a dropped
`send_frame` or `set_power` it calls `close`; after a dropped `connect` it calls `release`. A dropped future
stops at its last `await`. It does not stop threads, blocking calls, system services or the device.

**Connection loss** is reported through `ConnectionHealth`. The scheduler then closes the connection and
connects again. Report a loss also when you can no longer observe the connection. Connectionless hardware
keeps its `HealthSignal` without using it.

## Threads and blocking

| Code | Runs | May block |
| --- | --- | --- |
| constructor, `info` | once at startup, on the application's main thread | no |
| `enter_thread` | once, on the driver's thread, before anything else | briefly |
| `endpoint` | often, on the driver's thread | no |
| all futures of the driver and its connections | on the driver's thread | no |
| `capabilities`, `power`, `health` | several times per second, on the driver's thread | no |
| `Drop` of futures, connections, the driver and the thread guard | on the driver's thread | briefly |

"No" means that the code returns at once or awaits. Nothing of your driver runs on the interface thread, on
the engine thread or on the thread that ends the application, and the interface never waits for your driver.
After the scheduler has started, the driver object never leaves its thread.

**What a blocked thread costs.** Every light of *this* driver stops, including its release. Their displayed
state freezes. Lights of other drivers, the interface and the search of other drivers go on. A blocked thread
is not restarted: it may still hold the devices.

**Blocking library calls** belong in `tokio::task::spawn_blocking`. That keeps your other lights running, but
**it makes the call neither cancellable nor limited in time**. Neither dropping the future, nor
`tokio::time::timeout`, nor the limits below stop a call that has started. At most 16 such calls run per
driver; further ones wait. Therefore:

- Use only calls with a time limit of their own, such as a socket or serial read timeout of a second or less.
- Keep track of running calls in the driver, for example with a counter, and let `release` fail while one can
  still touch the device.
- If the library offers no limit, it does not belong into ScreenGlow's process.

**Thread affinity.** `enter_thread` prepares the driver's thread for platform interfaces bound to a thread,
such as WinRT. Its guard is dropped there after every connection and the driver itself. A blocking call runs
on another thread and cannot rely on it.

**What this cannot isolate.** All drivers share one process. A driver can still harm others by crashing or
corrupting the process, by aborting it, by using up memory or processor time, or by holding a lock of a
library that another driver needs. Only separate processes would prevent that; ScreenGlow has none.

## Shutdown

When ScreenGlow stops, every driver stops at the same time and on its own: `close` for every open connection,
`release` where that failed, then the end of its blocking calls, its destructor and its thread guard.

| Step | Limit | If it is exceeded |
| --- | --- | --- |
| all `close` and `release` calls of the driver | 30 s | the light is reported as not released |
| its blocking calls | 5 s | reported, and the call is left behind |
| the rest, including destructors | 5 s | reported, and the thread is left behind |

`Scheduler::close` returns after at most 40 seconds, whatever the drivers do, and as soon as all of them have
finished. A driver that uses its limits delays this answer, but not the release of other drivers' lights.

The result names every device whose release was not confirmed, and every driver that did not end. It is taken
from the reservations, so a device that nobody confirmed is never reported as released. In this last phase a
failed `release` is not repeated: the application is about to end.

ScreenGlow does not kill threads, because that could corrupt memory. The operating system ends them, and
closes their handles, when the process exits moments later. What a *device* or a *system service* does then is
outside its control: a connection held by BlueZ, for example, can outlive the process. The 40 seconds are the
limit of this call, not a promise that the hardware is free.

## Panics

A panic in your code ends the task of one light. The device stays reserved. The scheduler then calls `release`
on the same driver object, also during shutdown, and only connects again once that succeeded, after a pause
that grows like after any other failure. So the driver must stay usable: do not keep a mutex that a panic can
poison, or accept poisoned ones, and do not rely on code after the panic.

A panic in `release` itself counts as a failed release: the device stays in quarantine, and `release` is called
again after the usual pauses.

A panic in `endpoint` before anything was reserved makes the light unusable until it is changed. A panic while
searching ends only that search. Panics in `enter_thread` and in the driver's destructor are logged.

Nothing helps against a panic that aborts the process: a panic during another panic's cleanup, one that
leaves a C callback, or a build with `panic = "abort"`. Then no light is released.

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
| `Rejected(reason)` | this light cannot show this frame | a *different* frame after the rate limit; the same one again in a row only if the capabilities changed or a power request was carried out |
| `Err(error)` | communication failed | the newest frame, on the next connection |

- **Only the last refusal is remembered.** After the frames A, B and A again, the second A is the newest frame
  and is offered, even if the first one was refused. Answer it the same way.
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

**The wish lasts.** A light the user switched off gets no frames until it is switched on, also after a restart.

**The command does not.** The driver is first asked to send it within 8 seconds of the request, or never. A
light that was unreachable for longer is not switched later, when it comes back or when lighting starts.

State what your command does:

| `PowerControl` | Meaning | If the outcome is unknown |
| --- | --- | --- |
| `None` | there is no power command | the request is reported as unsupported |
| `Absolute` | "on" and "off" set a state; sending one twice changes nothing more | it is sent again on the next connection, within the 8 seconds |
| `NotRepeatable` | sending it twice could undo it, like a toggle | it is never sent again |

Prefer `Absolute`. If the protocol offers only a toggle, `set_power` must read the state directly before it
sends one, send nothing if the light is already as requested, and answer `Unsupported` if the state cannot be
read.

`set_power` returns the state the light **reported** afterwards, or `None` if it cannot tell. Never return the
requested state as if it had been confirmed. An error means "I do not know what happened".

| Situation | Result for the user |
| --- | --- |
| the light reports the requested state | confirmed |
| no connection within 8 seconds, nothing was sent | not reached; nothing is sent later |
| the link broke before or during the command | on the next connection: confirmed if the light already reports the requested state; otherwise `Absolute` is sent again, `NotRepeatable` is "not confirmed" |
| the command was accepted, but the light cannot report its state | not confirmed |
| the 8 seconds end while the command is being carried out | it may finish; its result counts |
| the command takes longer than 10 seconds | the connection is closed; as for a broken link |
| the user asks again meanwhile | the running command finishes, then the newer one is carried out; only the newer result counts |

A command can therefore reach an `Absolute` light more than once for one request. It is never reported as
confirmed unless the light said so.

**Reconnecting repeats nothing**, with one exception that keeps a wish true: if an `Absolute` light had
confirmed "off" in this session and reports "on" after reconnecting, as lamps do after a power cut, it is
switched off again. A remembered "off" from an earlier session only holds frames back and never sends a
command.

- `power()` is the last reported state, or `None` if it is unknown. Read it in `initialize`: it settles
  commands whose answer was lost.
- A light without power control keeps its last color after "off", because no frames are sent until the user
  switches it on again.
- If frames do not wake a sleeping light, wake it inside `send_frame` and return `Deferred`. This is safe:
  frames are never offered after the user switched the light off.

## Errors and pauses

| Error | Use it for | From `connect` | On an open connection |
| --- | --- | --- | --- |
| `Unavailable` | not reachable now | shown as waiting, retried | reopened |
| `Connect` | connecting failed | retried | reopened |
| `Lost` | the connection broke | retried | reopened |
| `Communication` | a failed or timed-out transfer | retried | reopened |
| `Unsupported` | a missing function | **final** | `initialize`: skipped; `send_frame`: rejected; `set_power`: unsupported; the connection stays |
| `Configuration` | the identity cannot work | final | final, after closing |
| `Permanent` | this light can never work, such as wrong firmware | final | final, after closing |

Pauses between attempts grow from 0.6 s to 5 s, doubling each time. Opening a connection does not reset them,
because a light that connects and then fails would be tried without rest. They start over after a session
that was initialized and lasted at least 3 seconds.

A *final* error is shown and not retried until the light is changed, removed or added again, or ScreenGlow
restarts. An error from `close` or `release` never affects retries; it only keeps the device reserved.

Error texts are shown to the user. Do not retry inside the driver beyond a protocol's own immediate repeat.

## Not supported

Plan around these limits, or propose a change first:

- **Driver-specific settings.** The only setting a driver gets is the text in `value`, next to the general
  ones of the light (rate, layout). There is no place for options such as a color order or a segment.
- **Credentials.** There is no protected storage for tokens or passwords. Do not put them into `value`: it is
  stored as plain text, shown in the interface and written to logs.
- **A dialog for manual lights.** They are entered in `config.json`.
- **Several outputs behind one connection** and **one device on several transports**: see
  [Endpoints](#endpoints-one-connection-per-device).
- **Isolation in a separate process**, and drivers loaded at run time.

None of this concerns the lighting engine: a driver never sees rooms, displays or effects, and the engine never
sees a protocol.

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
  counts, power including a lost answer, connection loss, removal while connecting, a failing `close` and
  `release`, and shutdown. `driver_contract.rs` and `driver_isolation.rs` show all of them.
  `Scheduler::start_with` takes shorter limits for such tests;
- checks of what the emulated light says, such as who still holds it, not only of returned results;
- a run on real hardware, described in the pull request: light model, operating system, what worked.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
```

## Common mistakes

- Returning `Ok` from `release` without knowing. Two connections may then compete for the light.
- Taking an empty answer, or the end of your own monitoring, for "disconnected".
- Forgetting that a cancelled request can still succeed in a service or in the device.
- Declaring a toggle as `Absolute`.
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
