# Universal device driver architecture: final fix report

Answers the two findings of the [final targeted review](UNIVERSAL_DEVICE_DRIVER_ARCHITECTURE_FINAL_REVIEW.md).
Both were confirmed and reproduced on the reviewed code before anything was changed.

| Finding | Status |
| --- | --- |
| 1. High: a D-Bus client timeout is mistaken for a settled `Connect` | Corrected; simulated BlueZ and a private `dbus-daemon`, no real lamp |
| 2. Medium: a rescan can hide the identity of a selectable result | Corrected |

## Revisions

| | Commit |
| --- | --- |
| Reviewed implementation | `4aee1bc3bd0a7c72b2f1050b31841ebe689b141e` |
| Baseline of this work (`main`, documentation only since then) | `d74ea25a5ca68783cdb972a8f8d522239219d0ff` |
| Final code revision, all results below | `7fceeabd68f3fb936da286f49dd8768a08caac5b` |

| Signed commit | Content |
| --- | --- |
| `1e815e4` | The review, unchanged |
| `2000d5f` | Finding 1 and its tests |
| `b328f24` | Finding 2 and its test |
| `7fceeab` | Driver guide and changelog |

The evidence and this report follow in later commits without code changes. Nothing was pushed or published.
Lanes, shutdown, panic recovery, reservations, power and discovery deadlines were not changed.

## 1. BlueZ `Connect` and endpoint ownership

**Cause.** An ordinary D-Bus call forgets its request after the client's time limit. The driver stored that local
error like an answer from BlueZ, treated a closed channel the same way, and then accepted `Connected=false`.

**Correction.** The request stays *open* until there is proof that it cannot connect the lamp any more.

| What is known | Request | Lamp |
| --- | --- | --- |
| BlueZ answered, with success or an error | settled | free once `Connected=false` is reported after another `Disconnect` |
| The bus refused to deliver the request | settled | the same |
| The device object is gone, or BlueZ is not running | settled | free |
| Another run of BlueZ owns the name | settled | free once `Connected=false` is reported |
| The local time limit passed | open | reserved |
| The D-Bus connection broke, or the bus answered `NoReply` in the place of BlueZ | open | reserved |
| The observer or its channel ended | open | reserved |
| `Connected=false` alone | open | reserved |

- **The late answer is not lost.** The driver sends the request as a message and looks for the reply to its serial
  number for as long as the D-Bus connection lives, also after the local time limit ([bluez.rs:402](crates/screenglow-devices/src/surplife/bluez.rs#L402), [bluez.rs:327](crates/screenglow-devices/src/surplife/bluez.rs#L327)).
- **The request is addressed to one run of BlueZ**, by its unique name. A different owner, or a different bus,
  proves that the old request is dead ([bluez.rs:302](crates/screenglow-devices/src/surplife/bluez.rs#L302), [bluez.rs:723](crates/screenglow-devices/src/surplife/bluez.rs#L723)).
- **One rule for both endings.** `close` and `release` share [bluez.rs:739](crates/screenglow-devices/src/surplife/bluez.rs#L739), which first waits for the request to be
  settled and then for the lamp to be disconnected.
- **No endless waiting.** Each release still ends after 10 s, with the error "BlueZ has not finished an earlier
  connection request". The scheduler keeps the reservation, asks again after its usual pauses, and names the lamp
  at shutdown. One observer task per reserved lamp remains; it ends with the reservation.

## 2. Identity during a new search

**Correction.** A new search no longer clears the endpoints that drivers named before
([discovery.rs:140](crates/screenglow-devices/src/scheduler/discovery.rs#L140), [state.rs:46](crates/screenglow-devices/src/scheduler/state.rs#L46)). An endpoint
depends on the identity alone, so an earlier answer cannot be outdated. The entries are kept for the session, one
small entry per light ever found. The interface is unchanged.

## Regression tests

| Scenario | Test |
| --- | --- |
| Real local method timeout (100 ms), two refused releases, late success, then a safe release | [bluez/tests.rs:646](crates/screenglow-devices/src/surplife/bluez/tests.rs#L646) |
| The same, but BlueZ reports a failure late | [bluez/tests.rs:730](crates/screenglow-devices/src/surplife/bluez/tests.rs#L730) |
| Timeout, lost connection, `NoReply`, lost observer — each with nothing, device removed, service stopped, service restarted | [bluez/tests.rs:681](crates/screenglow-devices/src/surplife/bluez/tests.rs#L681) |
| Normal `close` with an open request | [bluez/tests.rs:740](crates/screenglow-devices/src/surplife/bluez/tests.rs#L740) |
| Through the scheduler: the same lamp under another spelling waits, and connects only after the late connection was ended | [bluez/tests.rs:850](crates/screenglow-devices/src/surplife/bluez/tests.rs#L850) |
| Shutdown names the lamp with the open request | [bluez/tests.rs:880](crates/screenglow-devices/src/surplife/bluez/tests.rs#L880) |
| The assumptions about the bus, on a private `dbus-daemon`; run explicitly | [bluez/tests.rs:891](crates/screenglow-devices/src/surplife/bluez/tests.rs#L891) |
| First driver stalls; the second driver's old result has another spelling of a lamp in the room | [driver_isolation.rs:557](crates/screenglow-devices/tests/driver_isolation.rs#L557) |

[before-fix.txt](docs/results/driver-architecture/final-fix/before-fix.txt) shows both main tests failing on the
reviewed production code.

## Mutations

**11 of 11 detected** ([evidence](docs/results/driver-architecture/final-fix/README.md)): the baseline passes, the
mutant compiles, and the test fails as predicted. Four of them restore the rules of the reviewed revision; with
them, the scheduler test sees a second `Connect` while the first is still open. One mutation first named an
unsuitable test and survived; the evidence describes the correction. The 35 earlier mutations were not repeated.

## Verification

Details: [tests.txt](docs/results/driver-architecture/final-fix/tests.txt).

| Check | Result |
| --- | --- |
| Workspace tests, Linux | 422 passed, 0 failed, 4 ignored |
| Ignored test on a private `dbus-daemon`, run by hand | passed |
| Formatting; strict Clippy for Linux and Windows | clean |
| Reference vectors | 53 of 53 |
| Compatibility with v0.1.0, including the released program | passed |
| Driver suites with all processors busy | 40 runs, 0 failures |
| Driver, application and compatibility suites of the Windows build under Proton 11 | 130 passed, 0 failed, 1 ignored |

The BlueZ code and its tests are not part of the Windows build. The SGLP suites were not run under Proton.

## Development artifacts

Unsigned builds of `7fceeab` for hardware acceptance, in `dist/driver-ownership-7fceeab/`:

| File | SHA-256 |
| --- | --- |
| `linux-x86_64/screenglow` | `d55097ddab32bd5c64db27fb08f337cb7b6a3dc2754d88b8f941ec77530159b5` |
| `linux-x86_64/screenglow-cli` | `bc2016f0f596476cf5ac7277795c8095295725accd89023af6dc9582768380e6` |
| `windows-x86_64/screenglow-cli.exe` | `24b84e2aca7a02aafcc89c884630672eec7da9dbdb6cb335fe131d1553795e97` |
| `windows-x86_64/screenglow.exe` | `73f625482f8f55afa6ff9ea56f6a0c809cd1670eb1434770b0d2b563f9626df8` |

## Remaining limitations

- **No real lamp and no native Windows were used.** How quickly the real BlueZ answers `Connect` after a
  `Disconnect` must be observed during hardware acceptance.
- **A lamp can stay reserved for long.** If BlueZ never answers, or the D-Bus connection breaks while BlueZ goes
  on, only a restart of BlueZ, the removal of the device or a restart of ScreenGlow ends the reservation. This is
  intended: nothing else proves that the lamp is free.
- **Only requests of this process are tracked.** A `Connect` by another program, or by a ScreenGlow that was
  killed, is not.
- **Identities are learned during a search.** Until the driver of a light has been asked once, another spelling of
  that light is not recognized as a duplicate. The reservation still prevents a second connection.
- The lookup of lamps BlueZ already knows still falls back to a scan, as in v0.1.0. It is unrelated and unchanged.

## Scope of the next review

1. `bluez.rs`: `Attempt`, `request_connect`, `verdict`, `settle`, `end_connection`, and the tests above.
2. `discovery.rs`: the start of `search_all`, and `SchedulerHandle::same_hardware`.
