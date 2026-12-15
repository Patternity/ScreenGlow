# Universal device driver architecture: corrections report

Answers the [independent review](UNIVERSAL_DEVICE_DRIVER_ARCHITECTURE_REVIEW.md) finding by finding.
Every finding was confirmed against the source; none is disputed. The architecture is **not** declared
accepted: that is for the re-review and the owner.

| Finding | Severity | Status |
| --- | --- | --- |
| 1. A failed release does not keep an endpoint reserved | High | RESOLVED |
| 2. Arbitration compares raw identity spellings | High | RESOLVED |
| 3. Discovery can add a light that cannot be saved | High | RESOLVED |
| 4. Learned capacity cannot decrease | Medium | RESOLVED |
| 5. Blocking work can hold up the shutdown | Medium | RESOLVED within the limits named below |
| 6. An expired power request can run later | Medium | RESOLVED |
| 7. Retry and rate behavior | Low | RESOLVED |
| 8. Compatibility evidence and downgrade policy | Informational | RESOLVED |

"Resolved" refers to the code and to simulated hardware. No physical light and no native Windows were used.

## Revisions

| | Commit |
| --- | --- |
| Reviewed HEAD, baseline of the corrections | `e0e400b663434809cae8a39b01d6899ea8482f69` |
| Final code revision, all results below | `2e6457e5412a9601d6be5702cc0fac4acb5314e1` |

Diff: `git diff e0e400b..2e6457e`. The commits are GPG-signed and local; nothing was pushed, and the remote
`main`, the tag `v0.1.0` and the release are unchanged.

| Commit | Content |
| --- | --- |
| `68f1e1f` | Store other drivers in a form that v0.1.0 keeps but never operates |
| `9e315be` | Keep hardware reserved until released and correct capabilities, power, shutdown and retries |
| `5bf5fcd` | Verify compatibility with v0.1.0 against fixtures written by its own code |
| `f58b50e` | Recognize when BlueZ no longer knows a device and test its release against a simulated service |
| `a3c5096` | Document endpoint ownership, point counts, shutdown limits and power requests for driver authors |
| `2e6457e` | Clear the refusal of a duplicate entry when its light is no longer used |

## Changes to the driver contract

| Before | Now |
| --- | --- |
| `validate(device) -> Result<()>` | `endpoint(device) -> Result<Endpoint>`: validates and names the hardware |
| `abandon(device)`, optional, no result | `release(device) -> Result<()>`, required: confirms that the device is free |
| `capabilities(&self)` | `capabilities(&mut self)`, so reports that arrived late can be taken in |
| `Unsupported` from `connect` was retried | final |
| `Scheduler::close()` | returns `Result<(), IncompleteShutdown>`; `start_with` takes `SchedulerLimits` |

Adding a driver still takes its module, the `pub mod` line and one `register` call.

## 1. A failed release does not keep an endpoint reserved (High)

**Root cause.** Ownership was implied by maps that were cleared when a task ended, whatever the result of
`close`. `abandon` could not report a failure at all.

**Correction.** A device task owns its endpoint for its whole life, and it ends only when the driver has
confirmed the release ([scheduler.rs:815](crates/screenglow-devices/src/scheduler.rs#L815), [scheduler.rs:744](crates/screenglow-devices/src/scheduler.rs#L744)). After a failed or
timed-out `close`, a failed or cancelled `connect`, or a panic, the scheduler calls `release` and repeats it after
1 s, doubling to 60 s, without giving up. Until then no entry, spelling or driver can connect
([scheduler.rs:638](crates/screenglow-devices/src/scheduler.rs#L638)). Other lights are unaffected. Only the end of the process ends a quarantine early.

BlueZ: the driver remembers each device it asked BlueZ to connect until BlueZ reports it disconnected
([bluez.rs:258](crates/screenglow-devices/src/surplife/bluez.rs#L258), [bluez.rs:443](crates/screenglow-devices/src/surplife/bluez.rs#L443)). The new test also exposed an older defect: zbus
reports "unknown object" as a separate type, so the existing check for a vanished device never matched
([bluez.rs:66](crates/screenglow-devices/src/surplife/bluez.rs#L66)).

**Tests.** `a_failed_close_keeps…`, `a_hanging_close_keeps…`, `a_cancelled_handshake_that_cannot_be_undone…`,
`a_failed_handshake_is_released_before_the_next_attempt`, `reconnecting_waits_until_the_lost_connection_is_released`,
`a_panicking_driver_does_not_free_the_light_early`, `one_light_is_never_operated_by_two_drivers`
([driver_contract.rs:745](crates/screenglow-devices/tests/driver_contract.rs#L745)), and
`a_release_is_confirmed_only_when_bluez_reports_no_connection` against a simulated BlueZ.

**Limitations.** On Windows, `release` confirms that this process closed its WinRT objects. Windows offers no
confirmation that the radio link ended. A driver that wrongly returns `Ok` cannot be detected.

## 2. Arbitration compares raw identity spellings (High)

**Root cause.** The scheduler compared transport and value as text, and only across drivers.

**Correction.** The driver maps an identity to a canonical `Endpoint` with a namespace
([api.rs:78](crates/screenglow-devices/src/api.rs#L78)). `Endpoint::bluetooth` is shared by all Bluetooth drivers; `Endpoint::new` changes
nothing, because other identifiers can be case-sensitive. The scheduler compares endpoints only. Stored
identities keep their spelling. The light dialog uses the same comparison
([scheduler.rs:242](crates/screenglow-devices/src/scheduler.rs#L242), [app.rs:845](crates/screenglow-app/src/app.rs#L845)).

The configuration check still accepts two spellings of one address: v0.1.0 could save them, and refusing the
file would discard the user's room. The second entry shows "Already controlled as …".

**Tests.** `spellings_of_one_address_name_one_light_even_within_one_driver`,
`endpoints_are_canonical_only_where_the_transport_says_so` (including the SurpLife driver), the cross-driver
tests of finding 1 with different spellings, and `discovery_combines_drivers…`.

**Limitations.** One device reachable over two transports, or under a host name and an address, has several
endpoints. This is documented.

## 3. Discovery can add a light that cannot be saved (High)

**Root cause.** The add flow changed the settings first and only the writer checked them.

**Correction.** One function creates every light. It refuses 0 or more than 256 points and then runs the writer's own
check; on failure the settings are exactly as before and the user sees the reason
([add_light.rs:40](crates/screenglow-app/src/add_light.rs#L40), [config.rs:166](crates/screenglow-core/src/config.rs#L166)). The limit is one constant
([model.rs:372](crates/screenglow-core/src/model.rs#L372)) and was not raised. Nothing is truncated or mapped. A controller that reports an
unusable count only after connecting is refused before any frame is sent ([scheduler.rs:879](crates/screenglow-devices/src/scheduler.rs#L879)).

**Tests.** `every_accepted_point_count_can_be_saved` (unknown, 1, 18, 256) and
`an_unsuitable_device_changes_nothing_and_blocks_no_other_edit` (0, 257, 300, 65535, duplicate) create, save and
reload real files. `devices_beyond_the_layout_limit_are_refused_without_a_frame` covers the connection.

**Limitations.** The tests call the function behind the dialog, not the dialog itself. Controllers above 256 points
need a driver that offers their outputs as separate devices.

## 4. Learned capacity cannot decrease (Medium)

**Root cause.** "Unknown" was stored as 1, and the engine only accepted higher counts.

**Correction.** The status carries `Option<u16>`. The engine distinguishes guessed from confirmed counts; a
confirmed count always wins, up or down ([engine.rs:726](crates/screenglow-core/src/engine/engine.rs#L726), [engine.rs:1217](crates/screenglow-core/src/engine/engine.rs#L1217)). The engine
reads the settings and cannot change the stored layout. SurpLife no longer reports a count of one that only meant
"not recognized".

**Tests.** `layouts_follow_the_confirmed_point_count_up_and_down` runs engine, scheduler and driver together:
unknown, guess 9, then 4, 12, and 3 after a reconnect, each with accepted frames.

**Limitations.** Between a change and the next engine pass (up to about 150 ms), frames of the old length are
refused. This is visible only as a short status.

## 5. Blocking work can hold up the shutdown (Medium)

**Root cause.** Dropping the runtime waits without limit for blocking calls, and the worker was joined
unconditionally.

**Correction.** Shutdown has fixed limits: 30 s for all devices, 5 s for blocking calls, 5 s for the thread
([scheduler.rs:56](crates/screenglow-devices/src/scheduler.rs#L56), [scheduler.rs:414](crates/screenglow-devices/src/scheduler.rs#L414)). `close` names everything left behind, and the
application logs it. No thread is killed. The guide no longer suggests that `spawn_blocking` or a timeout ends a call;
it requires calls with their own limit and an honest `release`.

**Tests.** `shutdown_is_bounded_and_names_what_could_not_be_released`, `a_blocking_call_cannot_hold_up_the_shutdown`
(a 4 s blocking call, and a driver that blocks the device thread itself).

**Limitations.** A blocking call cannot be stopped inside the process. It, its handles and its thread end with the
process. A driver that blocks the device thread during operation stops all lights until it returns; that cannot be
enforced for drivers in the same process.

## 6. An expired power request can run later (Medium)

**Root cause.** One record served as command and as lasting wish, and every connection replayed it.

**Correction.** The wish ("off" holds frames back) lasts. The command runs within 8 s of the request or never, and
once ([scheduler.rs:107](crates/screenglow-devices/src/scheduler.rs#L107), [scheduler.rs:118](crates/screenglow-devices/src/scheduler.rs#L118)). Reconnecting repeats nothing, with one documented
exception: a light that confirmed "off" in this session and reports "on" after reconnecting is switched off again
([scheduler.rs:904](crates/screenglow-devices/src/scheduler.rs#L904)). A remembered "off" from an earlier session never sends a command, as before.

**Tests.** `an_expired_power_request_is_never_carried_out_later` (on and off),
`a_power_request_survives_a_short_outage_but_runs_once`,
`reconnecting_repeats_no_power_command_except_to_keep_a_light_off`, `a_remembered_power_off_never_sends_a_command`.

**Behavior change.** v0.1.0 repeated the last command on every reconnect. "On" is no longer repeated.

## 7. Retry and rate behavior (Low)

**Correction** ([scheduler.rs:923](crates/screenglow-devices/src/scheduler.rs#L923)). `Deferred` backs off from 2 ms to 250 ms and is the answer for
backpressure. A rejected frame is offered again only if the capabilities changed or a power request was carried out;
other frames are, at the frame rate. `max_rate` applies to sent and rejected frames. `Unsupported` is final from
`connect` and local everywhere else ([api.rs:60](crates/screenglow-devices/src/api.rs#L60)). The guide lists every outcome and error per call.

**Tests.** `endless_deferral_backs_off_and_recovers_with_the_newest_frame`,
`a_rejected_frame_is_offered_again_only_for_a_reason`, `a_missing_function_during_connecting_is_final`.

**Limitation.** The small allocations the review mentions (boxed calls, status keys) remain and were not profiled.

## 8. Compatibility evidence and downgrade policy (Informational)

**Evidence.** `crates/screenglow-core/tests/fixtures/v0.1.0/` holds a made-up room and state written by the code of the
`v0.1.0` tag. This version loads them completely and saves them byte for byte.
`tools/check-v0.1.0-compatibility.sh` regenerates and compares them, and optionally runs the released program.

**Downgrade.** The reviewed form (`"driver"` as a separate field) was unsafe, as the review says, and was never
released. Now the driver is part of the transport name, for example `wall-panel/udp`
([model.rs:434](crates/screenglow-core/src/model.rs#L434)). v0.1.0 operates only `ble` and `sim` and keeps every other name. Verified with its
source and with the published binary: it loads such a room, leaves the foreign lights alone and saves the same bytes.
Remembered power states survive as well. The configuration format stays 4, so the published updater keeps the files
during a rollback and nothing is lost.

**Tests.** `v0_1_0_compatibility.rs` (3) and `a_rollback_to_v0_1_0_keeps_lights_of_newer_drivers`.

**Limitations.** Verified for v0.1.0, the only release. In v0.1.0 such lights appear as "Imported light", and pressing
their power button shows an unsupported transport. The field form of development builds is still read.

## Verification of `2e6457e`

| Check | Result |
| --- | --- |
| `cargo fmt`, strict Clippy for Linux and for the Windows target | clean |
| `cargo test --workspace` | 377 passed, 0 failed, 3 ignored (reviewed revision: 350, 0, 3) |
| Driver contract tests | 38 (before: 19) |
| SurpLife scheduler tests | 10 pass; only the handling of `close()` changed |
| Reference vectors | 53 match |
| Fault injection: 13 deliberate faults in the corrected code | each caught |
| Timing tests, 12 repetitions with 12 busy processes | no failure |
| Linux release build, Windows cross-build | succeed |
| Windows-target tests under Proton 11 | 251 passed |
| Guide example (a manually configured UDP light) | compiled and run as a test |

Fault injection, the timing repetitions and 201 of the 251 Proton tests (the core crate) ran on earlier commits of this
series; the scheduler changed afterwards only in the status of refused entries. The 50 device tests were repeated.

Scheduler benchmark, median of 5 alternating runs, v0.1.0 against `a3c5096`: the writes per second are equal in all
five rows (19.6 at a 20 Hz limit, 8.0 with slow devices), `publish()` for 50 lights took 55.7 µs against 55.3 µs, and the
CPU share stayed within its resolution of about 0.3 %.

## Development builds

`dist/driver-corrections-2e6457e/`: unsigned, not a release. The version number is still 0.1.0.

| File | SHA-256 |
| --- | --- |
| `linux-x86_64/screenglow` | `06fc82ecd907c4a1b5f960b22271cf519e3571022639b3d4cb97ad9d61849ee7` |
| `linux-x86_64/screenglow-cli` | `5dcf9595e20966f15cf0c940d1a365d20d44e4847c4e6b741163ba46a7a5a82a` |
| `windows-x86_64/screenglow-cli.exe` | `c569b08c91af05706542b4bbbb4f2f69ccc457914a90b1f1042c821b73a15ae1` |
| `windows-x86_64/screenglow.exe` | `67854dbe1cb2d4315a821f1abde83fb87aa71d6758a9e260698906b744948334` |

## Documentation

[docs/HARDWARE_DRIVER_DEVELOPMENT.md](docs/HARDWARE_DRIVER_DEVELOPMENT.md) was rewritten to match. `ARCHITECTURE.md`,
`UPDATE_PROTOCOL.md` and `CHANGELOG.md` were updated. No EngiScroll was created.

## Suggested focus of the re-review

- `release` after a cancelled `connect` in BlueZ, where a connection attempt may still be running.
- The decision to keep asking for a release without an end instead of freeing the device after some time.
- The exception that switches a confirmed-off light off again.

## Remaining before v0.2.0

1. Re-review and the owner's acceptance.
2. Native tests with a SurpLife lamp on Linux and Windows: discovery, point order, reconnecting, removal while
   connecting, pulling the lamp's plug, restarting the Bluetooth service, and closing the application.
3. The GitHub Actions `package` job still fails (a separate task, not touched).
4. Version number, release notes, and archives built and signed from the accepted revision.

One actual non-Bluetooth light should be tested before claiming support for other transports.
