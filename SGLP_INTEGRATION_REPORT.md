# ScreenGlow SGLP integration report

## Integration

ScreenGlow embeds the Phase 2 server at SGLP revision `ca3d5cb97d9702afa3d075b64f9b6dc3dbe9ec3c`. The workspace uses an authenticated Git dependency pinned to that revision. Packaged executables use the compiled libraries. The protocol and SGLP workspace were left unchanged.

Game Integration is disabled by default. The opt-in listener uses an isolated controller thread, a loopback port, and a user-profile token. Application approvals, capability grants, disconnect, rotation, and listener shutdown use the same worker in the GUI and headless modes. Changing capability permissions renegotiates connections. SGLP v1 authenticates the client to the listener. ScreenGlow leaves pairing and provider identity to explicit local setup.

Native frames carry RGB8 directly into the spatial plan. The Listener Anchor maps the room into right, forward, and up relative to the selected display or manual heading. The plan bakes taps, seam wrap, and canonical pole lookups for the current topology and configured receiver geometry. New input reuses those taps. Screen Color Vibrance and Shadow Depth remain on the existing screen path. Native output observes the configured brightness, and local/manual overlays retain precedence. Game overlays use the latest base and are released on cancellation, expiry, or disconnect. A failed screen fallback releases the former game field after the transition window.

## Validation

- Linux workspace tests, rustfmt, Clippy, and rustdoc completed. The Windows executables were cross-built for x86-64 MSVC. Core, bridge, and loopback tests also ran under Proton 11 Wine. Native Windows app, Bluetooth, and DXGI operation require separate validation.
- Independent SGLP vectors verified room orientation, the rear seam, canonical poles, and rightward camera rotation. The deterministic engine matrix drove 50 devices across all four resolutions and both rates and checked zero repeat bakes, the listener-heading invalidation, and configured fallback.
- Production `sglp-demo` exercised uniform, canonical, rotating, multiple, vertical, wave, seam, and pole input against the ScreenGlow executable. Directional and omnidirectional requests were accepted and cancelled. Loopback integration covered competing producers, heartbeat versus field staleness, events-only sessions, permissions, credential rotation, and reconnect/fallback behavior.
- An X11 test verified capture before the game, zero capture in the steady native window, and resumed capture after disconnect. Another X11 test iconified the window and continued to receive and schedule native output. The existing screen, audio, local Glow Events, and driver regressions ran with the workspace suite.

## 50-receiver measurements

The Linux release suite used the production sender, embedded server, engine, compositor, and 50 emulated schedulers. Each device was capped at 20 Hz and the engine used its configured 30 Hz composition rate. All eight resolution/rate combinations and one 38-second soak were measured.

| Measurement | Result |
| --- | --- |
| Incoming rate | Median 29.9–30.0 Hz or 60.0 Hz at the configured sender rate |
| Engine composition | Median 30.0 Hz under moving fields |
| Spatial render | Median 0.011–0.045 ms across cases |
| ScreenGlow CPU and memory | Median 1.0–2.5% of one CPU and peak RSS 12.2 MiB across cases |
| Emulated scheduler | Observed median 17–19 Hz, peak 20 Hz, maximum one pending frame per receiver |
| 128×64 at 60 Hz soak | Sender completed 2,276 frames, replaced four pending frames, and had one pending at the cutoff |
| Bake stability | One initial fallback plan and one native plan. Counters remained at two in each steady native run |
| Source change observation | Roughly 5–6 ms from sender spawn to logged native ownership and from sender interrupt to logged fallback in the local pattern run, sampled with 5 ms polling |

The switch timing includes the demo process and observation overhead. Simulator delivery rates reflect frame deduplication and latest-state replacement. They do not measure light emission. See [summary.csv](docs/sglp-demo/measurements/summary.csv), [raw measurements](docs/sglp-demo/measurements/), and the [interactive profile guide](docs/sglp-demo/README.md).

## Interactive LunaLight verification

The interactive Linux instance uses an isolated profile at 15% brightness with a LunaLight binding copied locally from the existing setup and five emulated lights. The Canonical sender is active. The real LunaLight reached the connected state and the scheduler recorded delivery at the profile's 15 Hz cap during the trial. Device writes establish software delivery. Optical color and directional accuracy require the user's visual observation.

- [Canonical room and link status](docs/sglp-demo/screenshots/canonical-room.png)
- [Game Integration and incoming spherical field](docs/sglp-demo/screenshots/game-integration.png)
- [Sanitized physical scheduler samples](docs/sglp-demo/measurements/physical-scheduler.csv)
- [Interactive acceptance checklist](SGLP_USER_ACCEPTANCE_CHECKLIST.md)

## Artifacts and remaining platform work

The local release directories are `dist/sglp-phase3-linux-x86_64/` and `dist/sglp-phase3-windows-x86_64/`. Each contains GUI and console executables with SHA-256 checksums. Existing release directories and personal profiles are separate.

[Background Mode](BACKGROUND_MODE_HANDOFF.md) covers future registration, authorized activation, single-instance coordination, and exit policy. This stage added no provider registration or automatic launch configuration.

## Audit follow-up

See [SGLP integration audit remediation](SGLP_INTEGRATION_AUDIT_REMEDIATION.md) for the current display-mask, Listener Anchor, credential and composition behavior, and [SDK findings](SGLP_UPSTREAM_FINDINGS.md) for limitations of the pinned dependency.
