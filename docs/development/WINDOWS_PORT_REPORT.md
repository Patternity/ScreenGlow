# Windows port report

## Scope and baseline

The Linux baseline was Rust 1.97.1 on Ubuntu with 92 automated tests and 53 reference vectors. The prior physical report reproduced 18 native points, ATT MTU 186, and up to 20 writes/s to one LunaLight. The user confirmed the Linux Rust version worked on hardware. The Python checkout and HomeLight were outside the change scope.

The workspace now targets x64 Linux and x64 Windows MSVC. Linux still uses XRender, PipeWire and BlueZ. Spatial geometry and baking, frame composition, scheduler, emulation, protocol encoding, scene formats, settings and egui are shared. Windows 10 2004 (19041) is the API floor for full discovery because the backend reads the WinRT advertisement address type. Windows 11 is also targeted. No native Windows version has been tested yet. [Microsoft API additions for build 19041](https://learn.microsoft.com/en-us/windows/uwp/whats-new/windows-10-build-19041-api-diff).

## Windows adapters

- **Display.** DXGI enumerates outputs on their owning adapters and selects the monitor interface path as identifier, with a GDI device-name fallback for virtual outputs providing no monitor path. Windows labels include the desktop device name. The primary desktop origin sorts first, and physical coordinates and cursor use a per-monitor-v2 DPI context. Topology is refreshed about every two seconds while the engine watches outputs. DPI, topology changes, and portrait rotation require native multi-monitor tests.
- **Capture.** Desktop Duplication supplies a GPU texture. A small D3D11 HLSL shader rotates and linearly reduces it into a 128×72 texture, then the CPU reads a matching staging resource, respecting row pitch. The fallback for a surface without a shader resource view is a reusable GPU-only texture copy. Targets and staging textures are reused. The Windows in-box `d3dcompiler_47.dll` compiles the bundled shader source during session setup. Session stop drops GPU resources; acquisition is always paired with release. A timeout without a new frame can reuse the previous reduced frame from the same healthy session, which is deduplicated by the engine. A real failure drops the session and retries with backoff. Duplication provides an 8-bit desktop surface; HDR tone mapping and overall filter equivalence with XRender need measurement. No access to secure desktop or protected content is requested. [Microsoft Desktop Duplication API](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api).
- **Audio.** One worker owns its WASAPI COM apartment and default multimedia render stream, with an endpoint notification callback and bounded fallback polling. Friendly names describe the endpoint and IDs key routes. Shared-mode loopback consumes device-negotiated 8/16/24/32-bit PCM and 32/64-bit IEEE float, including extensible and multichannel formats. The worker sends RMS/peak/duration blocks, retains at most 24, and restarts on invalidation. The engine can disable the stream while retaining route monitoring, and Stop joins the worker. [Microsoft WASAPI loopback capture](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording).
- **Bluetooth.** WinRT is initialized once on the same scheduler thread as all device tasks. The watcher feeds the shared advertisement classifier. FF01 uses write-without-response; FF02 notifications feed the existing SurpLife state parser. WinRT owns MTU negotiation. `MaxPduSize - 3` bounds writes, and the complete 87 bytes are passed in one operation. Cancellation requests WinRT operation cancellation, removes handlers and drops client-owned resource guards; normal close attempts bounded CCCD cleanup and disables the session's connection hold. The OS may retain the link for other clients. [Microsoft GattSession and MaxPduSize](https://learn.microsoft.com/en-us/uwp/api/windows.devices.bluetooth.genericattributeprofile.gattsession).
- **Configuration/lifecycle.** Local AppData, Unicode paths through Rust filesystem APIs, same versioned settings and atomic replacement. Recovery tries a collision-free hard link, then a flushed exclusive copy on Windows if linking fails. Imported BLE identities remain inactive until the matching scanned address is enabled. Foreign monitor identifiers can be rebound without modifying geometry. GUI close, engine shutdown, console Ctrl+C/Break and timed headless exit are implemented. Session lock, suspend/resume and logoff behavior still need native Windows testing.

## Build, tests and measurement boundaries

Clang/LLD 18, cargo-xwin 0.24.2 and Rust 1.97.1 compiled the Windows MSVC target on Linux. The CRT is static and the PE imports only Windows DLLs, including DXGI, D3D11, D3DCompiler 47, OpenGL32, COM and WinRT. No DLLs from the SDK are distributed. The app keeps the console subsystem so command-line diagnostics and Ctrl+C remain available.

Both targets passed strict Clippy and compilation of their applicable test targets. Linux executed 92 tests (one physical BlueZ read-only test ignored) and reproduced all 53 reference vectors. Eight Windows test executables were built and executed through Proton 11 in a scratch prefix. All 87 Windows tests passed, including the 53 reference vectors. The Windows suite excludes Linux-only backend tests. A passing test run through Proton is not a native Windows test or a hardware test.

Linux post-integration release benchmarks measured median 128×72 sampling at 0.0119 ms, 50-device Direct spatial and compositor medians of 0.0201 and 0.0024 ms, and heavy Virtual bake at 5.38 ms. The warmed hot loops had zero measured allocations. The 50-device simulated scheduler coalesced 6000 replacements and delivered 19.6 completed writes per second per simulated receiver at the 20 Hz limit, using about 1.0% process CPU. These are Linux results. Real Windows BLE throughput, capture latency, rendering cost and impact on game frame time remain to be measured.

See [handoff](WINDOWS_HANDOFF.md) for paths and [native verification](WINDOWS_HARDWARE_CHECKLIST.md) for pending hardware checks.

## Proton smoke observations

Proton 11 used a separate compatibility prefix, with Bluetooth disabled for all app runs. Headless loading and configuration persistence passed. On the regular Linux X11 desktop using Proton's WineD3D option, the egui window opened, rendered and shut down on schedule in both Static and Events-only modes. Both modes connected to a simulated lamp and recorded frame writes in the shared scheduler. The private Xvfb/Proton GUI attempt terminated in the compatibility layer and did not open a window. DXGI discovery exposed the monitors under Proton, while WineD3D desktop duplication returned E_NOTIMPL (0x80004001) and produced no capture frames. WASAPI live routing and physical BLE were not tested in Proton. Native capture latency, GPU readback, audio routing, WinRT transport, and optical response remain unverified.

The cross linker reported LNK4099 for debug PDBs referenced by Microsoft static libraries. Release executables and tests linked and ran; those PDBs are not runtime files.

## Stage 2026-12-12: GUI subsystem, clipboard and new UI

- `screenglow.exe` uses the Windows GUI subsystem (PE subsystem 2) and no longer opens a
  console; `screenglow-cli.exe` (PE subsystem 3) keeps terminal diagnostics, exit codes and
  Ctrl+C. Both import only Windows system DLLs (advapi32, combase, d3d11, d3dcompiler_47,
  dwmapi, dxgi, gdi32, imm32, kernel32, ntdll, ole32, oleaut32, opengl32, propsys, psapi,
  shell32, user32, uxtheme and API sets); the CRT is static.
- The system clipboard is enabled through eframe's `clipboard` feature (arboard). The cause
  of the missing paste was the disabled feature; see [UX_REDESIGN_REPORT.md](UX_REDESIGN_REPORT.md).
- The theme is forced to dark: under a light Windows theme egui had used its light style.
- Cross-build with cargo-xwin 0.24.2 (`tools/build-windows.sh`), Windows Clippy with
  `-D warnings` and Windows test compilation passed. Twelve Windows test executables ran under
  Proton 11's wine in a new scratch prefix: 134 tests passed (19 app, 35 core, 19 engine,
  7 Glow Events selection, 15 parity, 16 physical projection, 11 reference, 2 devices,
  8 scheduler, 2 platform). The headless CLI migrated a format 1 configuration on a Windows
  path (`C:\sgtest`), kept `config.v1.json`, wrote logs under `C:\sgtest\screenglow-rs\logs`
  and exited 0; the GUI opened on Xvfb under Proton, drove two emulated lights in Static mode
  and exited 0 (screenshot `docs/screenshots/09-windows-build-under-proton.png`). Proton is
  not native Windows: console behavior of the GUI subsystem, the native clipboard, DXGI
  capture, WASAPI and WinRT Bluetooth remain for the user (USER_ACCEPTANCE_CHECKLIST.md).

## Stage 2026-12-13: color controls and tray

- The Color vibrance and Shadow depth controls are portable core code and behave the same
  on Windows; DXGI capture still reduces to 128×72 (the capture-size experiment covered
  Linux XRender only). See [COLOR_ENHANCEMENT_REPORT.md](COLOR_ENHANCEMENT_REPORT.md).
- The tray uses `tray-icon` 0.28 without default features (menu through `muda`): left click
  toggles the window, the context menu has Show/Hide, Start/Stop lighting and Quit, and
  `screenglow.exe --tray` starts hidden. It is created on the UI thread inside the eframe
  creation closure, whose message loop serves it.
- Cross-build with `tools/build-windows.sh`, strict Windows Clippy and the release build
  passed; `screenglow.exe` is PE subsystem 2 and `screenglow-cli.exe` subsystem 3. Twelve
  Windows test executables ran under Proton 11's wine in a scratch prefix: 153 passed,
  0 failed (21 app, 41 core, 30 engine, 7 Glow Events selection, 15 parity, 16 physical
  projection, 11 reference, 2 devices, 8 scheduler, 2 platform;
  `docs/results/color-enhancement/tests-windows-proton.txt`).
- Not verified on native Windows: the notification-area icon and its menu, hiding on
  minimize, and the color controls on a real lamp (USER_ACCEPTANCE_CHECKLIST.md).
