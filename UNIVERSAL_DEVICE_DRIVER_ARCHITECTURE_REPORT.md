# Universal device driver architecture: report and review handoff

**Question:** can an independent contributor support a fundamentally different light without changing the
engine or the device scheduler?

**Answer:** yes. A driver is one module plus one `register` call. The in-memory driver in
`crates/screenglow-devices/tests/memory_driver` uses only the public contract, shares nothing with SurpLife
and runs next to it in the same scheduler. This is shown with simulated hardware; no second physical
device has been integrated.

Status: ready for independent review. Not accepted, not published, not a release.

## 1. Release state

v0.1.0 **was already public** when publication was suspended. Read-only check on 2026-12-15:

| Item | State |
| --- | --- |
| `Patternity/ScreenGlow` | public; `main` at `1119e5c` |
| Tag `v0.1.0` | pushed, signed, points to `1119e5c`; a ruleset blocks moving or deleting `v*` tags |
| GitHub Release v0.1.0 | published 2026-12-14T23:06:21Z as stable and latest, with 5 assets |
| Update channel | live: the release endpoint and all assets are publicly downloadable |
| `Patternity/sglp` | public since the owner approved it during the release task |
| CI | build, Clippy and tests pass on Ubuntu 24.04 and Windows Server 2022; the `package` job fails (section 10) |

Nothing was pushed, uploaded, deleted or changed on GitHub after the suspension. The six code commits and
this report exist only locally.

| Revision | Commit |
| --- | --- |
| Baseline (local branch `driver-architecture-baseline`) | `1119e5cf4b7098bf052816a6650f2c17d015046d` |
| Final code revision, all verification below | `3750c8e51431b8c39a727cb014e5b530a456d913` |

Review with `git diff -M driver-architecture-baseline..3750c8e`. All commits are GPG-signed:

| Commit | Content |
| --- | --- |
| `6fc76ef` | driver identity in the device model; engine no longer limited to Bluetooth |
| `84b5fda` | driver contract, registry, generic scheduler, SurpLife behind the contract |
| `0f3da9c` | independent driver and contract tests |
| `a26b194` | architecture, contributor and changelog documentation |
| `5dbae5d`, `3750c8e` | fix found in self-review: an unusable record must not block a usable driver |

## 2. Problems found

Confirmed from the brief: the scheduler opened `SurpLifeLink` itself, encoded its payloads, sent its
command codes, held its power behavior and called one Bluetooth scan.

Additional couplings outside the scheduler:

- The engine published frames only for transports `ble` and `sim` (`DeviceId::is_driven`). A network light
  would have stayed dark with a perfect driver.
- "All lights on/off" and the tray menu were limited to `ble`.
- `DeviceId` had no protocol, so two Bluetooth protocols could not be told apart.
- The light dialog built every identity as `ble` and used SurpLife's naming function.
- WinRT thread initialization was part of the scheduler.
- Permanent errors, such as Bluetooth being disabled, were retried forever.

## 3. Architecture

`engine → DeviceOutput → Scheduler → DriverRegistry → DeviceDriver → DeviceConnection → transport`

| File (`crates/screenglow-devices`) | Responsibility |
| --- | --- |
| `src/api.rs` | the contract: `DeviceDriver`, `DeviceConnection`, `DeviceCapabilities`, `DeviceError`, `FrameOutcome`, `ConnectionHealth`, `DeviceCandidate` |
| `src/registry.rs` | `DriverRegistry` and `builtin_drivers`, the only place that lists drivers |
| `src/scheduler.rs` (was `driver.rs`) | tasks, newest frame, rates, refresh, retries, power requests, statistics |
| `src/surplife/` | the SurpLife driver: `mod.rs` is new; `link`, `bluez`, `winrt`, `simulated` were moved nearly unchanged |
| `tests/memory_driver/`, `tests/driver_contract.rs` | independent driver and 19 contract tests |

Contract decisions worth reviewing:

- **Boxed futures** keep the traits object-safe without a new dependency. They cost one small allocation
  per offered frame; the previous copy of the encoded payload is gone.
- **`ConnectionHealth`** is a watch channel taken once per connection, so waiting for a lost link neither
  allocates nor borrows the connection.
- **`FrameOutcome`** separates sent, unchanged, deferred and rejected from errors. Payload deduplication is
  in the driver; the scheduler only compares colors.
- **`Deferred`** lets a driver wake a light and then receive the *newest* frame. SurpLife uses it to switch
  on a lamp that reported "off" before a multi-point picture, as before.
- **`refresh_interval`** re-offers unchanged frames for hardware that needs it, never while the user has the
  light switched off.
- **`abandon`** covers cleanup that needs an `await` after a dropped connection attempt (BlueZ).
- **`DeviceError::is_retryable`** ends retries for configuration and permanent errors (`LinkState::Failed`).
- **Discovery** runs driver after driver, so scans never compete for an adapter.
- **Two drivers on one physical light** (same transport and value) are refused; a replacement waits for the
  previous driver's disconnect.

`docs/HARDWARE_DRIVER_DEVELOPMENT.md` documents the contract. Its example is compiled and run as a test.

## 4. Identity and compatibility

`DeviceId` gained `driver: DriverId`. A record without it means `surplife`, the only protocol that existed
when such records were written, and it is written back without the field. Therefore:

- no migration and no format change (configuration 4, state 1);
- layouts, presets, point order, rates and remembered power state refer to equal identities.

Verified with a copy of a real v0.1.0 profile: the new build loads and saves it byte for byte, and v0.1.0
reads it again. Unknown drivers are shown as a failure, never handed to SurpLife, and survive saving.

Limitation: **v0.1.0 ignores the new field.** If a later version stores a Bluetooth light of another driver
and the user goes back to v0.1.0, that version treats it as SurpLife and drops the field when saving. No
current build can create such a record. The first release with a second driver should consider raising the
configuration format.

## 5. SurpLife

Wire format, MTU handling, notifications, timeouts, power confirmation and retry timing are unchanged code.
The session logic moved from the scheduler into `SurpLifeConnection`. `tests/scheduler.rs` changed only in
imports and its start helper; all 10 tests pass, including exact wire bytes.

Intended differences:

- Bluetooth disabled, an invalid Windows address or an unsupported transport is shown once, not retried.
- After a deferred frame the scheduler waits 2 ms before offering the next one.
- Trace logs report the packet size in a separate driver event.
- Interface text: "Nearby lights", "Search for lights", and "This light has no power control".

`hardware_probe` and `power_off` keep their commands and remain SurpLife tools.

## 6. Verification of `3750c8e`

| Check | Result |
| --- | --- |
| `cargo fmt`, strict Clippy for Linux and for the Windows target | clean |
| `cargo test --workspace` | 350 passed, 0 failed, 3 ignored (baseline: 325, 0, 3) |
| Legacy reference vectors | 53 match the Python reference |
| Migration, preset, updater and rollback tests | pass (part of the workspace run) |
| Fault injection: 8 deliberate scheduler faults | each caught by at least one test |
| Device tests, 15 repetitions with 8 busy processes | no failure (run before the last two commits) |
| Linux release build; Windows cross-build | succeed |
| Windows-target tests of core and devices under Proton 11 | 229 passed |
| Interface on a private display: add an emulated light, start lighting | connected |

**Not tested:** native Windows, any physical light, real Bluetooth discovery. The Windows transport was
compiled and linted only. The user's lamp, running ScreenGlow, settings and autostart were not touched.

### Performance

Scheduler benchmark, median of 5 alternating runs per binary on the same machine:

| Lights | Writes/s per light | Coalesced | `publish()` µs | CPU % |
| ---: | --- | --- | --- | --- |
| 1 | 19.6 → 19.6 | 120 → 120 | 3.5 → 3.6 | 0.0 → 0.0 |
| 4 | 19.6 → 19.6 | 480 → 480 | 5.6 → 5.8 | 0.3 → 0.3 |
| 20 | 19.6 → 19.6 | 2400 → 2400 | 16.4 → 17.2 | 0.3 → 0.7 |
| 50 | 19.6 → 19.6 | 6000 → 6000 | 35.9 → 36.7 | 1.0 → 0.7 |

Delivery is identical. The CPU column resolves only about 0.3 %, and single runs vary more than these
differences. Allocations were not measured.

## 7. Development builds

`dist/driver-architecture-3750c8e/`: unsigned, for manual acceptance, with `SHA256SUMS`.

| File | SHA-256 |
| --- | --- |
| `linux-x86_64/screenglow` | `424b9340c5f9808cb9d9a918ba7c520b7ed7df378a28e5972feca50450995dd9` |
| `linux-x86_64/screenglow-cli` | `3d2912fb4d85e64d81adc25238955f83c577eaa0a6a3c77941160474ec49dc7d` |
| `windows-x86_64/screenglow.exe` | `2fc4c81947889f8b99a34e8e15a62163c972d327bed16793e13bc42f79554e3b` |
| `windows-x86_64/screenglow-cli.exe` | `5ca2b455a579bdee6378d07dd8156a1d966b3c374322e3f3c0582e390c5d050d` |

`dist/release-v0.1.0/` belongs to the previous source revision `1119e5c` and must not be reused.

## 8. Remaining hardware-specific places

- `screenglow_core::protocol` still holds the SurpLife encoder, because the reference vectors test it there.
  No generic module uses it.
- The legacy rule `LEGACY_DRIVER = "surplife"` in the device model.
- The application adds emulated lights through `surplife::emulated_light` and offers `--no-bluetooth`.
- `light_kind` shows "Bluetooth light" for transport `ble` and "Physical light" for other transports.

## 9. Limitations and review focus

1. The interface cannot add a light by address. Drivers without discovery need a `config.json` entry.
2. Switching "off" a light without power control stops its frames, so it keeps its last color. The alternative,
   sending black, was left to drivers.
3. A driver call that hangs blocks its own light; only `close` and `abandon` have a scheduler limit (30 s).
4. A permanent failure is cleared only by changing or re-adding the light, or by a restart.
5. Endpoint comparison is exact: differently written addresses of one light are not recognized as equal.

Please review in particular: cancellation between `connect`, `complete` and `abandon` for BlueZ
(`surplife/mod.rs`); `same_endpoint` and `has_failed` in the manager loop; the decision not to raise the
configuration format; and whether the contract is sufficient for real UDP and USB hardware.

## 10. Release blockers

1. Independent review and the owner's acceptance, including a physical lamp on Linux and native Windows.
2. **Version number.** v0.1.0 is already public and the updater offers only higher versions. A rebuilt
   v0.1.0 would never reach existing installations, and its tag is protected. A new version such as 0.1.1 is
   recommended; the owner decides.
3. The owner also decides whether the published v0.1.0 stays available meanwhile.
4. The CI `package` job fails because it runs `cargo metadata --offline` before dependencies are fetched. It
   needs a `cargo fetch --locked` step. Published archives are not affected. Not changed here.
5. Official archives must be rebuilt and signed from the accepted revision. The existing production key
   stays valid; nothing about signing or trust changed.
