# Development milestone: virtual displays, window capture and room actions

## Baseline and ownership

The current source matched the audit's missing features and showed no concurrent edits while the baseline was established. An existing Claude session was idle for this repository. ScreenGlow had no Git metadata. The local baseline is `f308c7f58c8be00ec5ad5f942faa0e5f38302e8b`. Local ignores exclude artifacts, credentials, personal logs and temporary profiles. A pre-existing physical fixture identifier was omitted from the session report and replaced by a synthetic value in the address parser test. Commit `c152c31` completed replacement of the expected parser output. The previous toolchain was 1.97.1, schema 2, SGLP pin `ca3d5cb`. Audit baseline was 185 Linux tests, one ignored, 180 Windows tests under Proton and 53 reference cases. The observed baseline Linux GUI image SHA-256 was `a1e70684810b7a31636061e8138a48ae47fd1af3ede299979eb2a533eed5ca74`, and the Windows GUI build was `03217e465d955ffedde23aedb50ee4b6bd1bfcb73a3ddfe29854406babd6a2fe`. SGLP, Python and HomeLight remained read-only.

## Scope delivered

- [Contextual object actions](CONTEXTUAL_OBJECT_ACTIONS_REPORT.md) reuse production power, settings and object lifecycle paths.
- [Virtual displays](VIRTUAL_DISPLAY_REPORT.md) preserve geometry across provider changes. [Format 3 migration](CONFIGURATION_V3.md) safely backs up an older document and retains display associations and fixture layouts. Virtual mode can average up to four display contributions. Independently bound monitors and calibration patterns participate, while equal inputs share the capture and sampler. Direct uses the selected display.
- [Window capture](WINDOW_CAPTURE_REPORT.md) uses XComposite/XRender or native Windows Graphics Capture/D3D11. Foreground tracking and pins feed the same sampler and lighting engine. The configured monitor fallback and active-source status remain visible. SGLP restoration, cache reuse, source deduplication and pending directional field refresh have automated coverage.

## Remaining limits

Native Windows Graphics Capture, notification area and physical hardware need the [native checklist](WINDOWS_HARDWARE_CHECKLIST.md). Arbitrary simultaneous distinct window capture is not offered in this build. The selected display activates the window session; additional displays can share it or contribute their monitor/calibration sources. Pins are per-display and process-local. Window eligibility depends on the platform and ineligible or vanished windows fall back to their bound monitor. Current native Linux verification used controlled overlapping synthetic windows and the existing user room for normal Ambilight. It did not establish optical field behavior for every renderer, window type or projector geometry.

## Results

- Linux formatting and strict Clippy passed. Workspace tests passed with 192 tests and two ignored. The X11 occlusion/closure test was run separately on the real desktop and passed. The second ignored case requires the BlueZ system service; the production link separately reported connected and active. All 53 Python reference vectors still match.
- Windows x64 strict Clippy, release build and applicable test target compilation passed. All 187 Windows-target tests passed under Proton 11; this is software compatibility coverage. MSVC link diagnostics about unavailable SDK PDB symbols do not affect the deliverable.
- Linux was launched on the actual user configuration using normal configuration discovery. A private backup was made before replacing the process, and the previous receiver exited before opening the same lamp. Room fixture geometry and the 18-point Pixel Layout stayed intact. The migrated original is also retained as config.v2.json.
- The controlled 30-frame XComposite test took 46.830 ms in total on the native desktop, about 1.56 ms per reduced frame. The user-room physical screen remained at about 30 capture and composition Hz. Example settled current-build samples were 2.0–3.5% of one logical CPU and 81.1 MiB RSS, versus the earlier 2.0–2.5% and 81.8 MiB from a different scene. Active content, room and preview differ. These figures are spot checks, not a measured resource difference. Stable samples showed two baked plans and zero invalidations. Real multi-source and tray-only long-run profiling remains pending.

## Development commits and builds

- `f308c7f` baseline and `c152c31` synthetic parser fixture correction.
- `0fdc43f` room-object actions.
- `ad7f687` independent display identity, schema and provider bindings.
- `9dd667a` active/pinned X11 capture.
- `3e61dde` Windows Graphics Capture.
- `e322b69` multi-display composition and source restoration tests.
- `ffd7685` secondary directional field scheduling and regression coverage.

See [build manifest](DEVELOPMENT_BUILD_MANIFEST.md) for development paths, source revision and hashes. The next acceptance step is native Windows, then a short controlled Linux and Windows multi-source session with real window lifecycle events, SGLP transitions, BLE and visual output recorded separately.
