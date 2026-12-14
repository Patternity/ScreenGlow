# ScreenGlow for Windows x64

The native MSVC build uses the same workspace, UI, engine and SurpLife protocol as Linux. The output is `target/x86_64-pc-windows-msvc/release/screenglow.exe`. The distributable directory is `dist/windows-x86_64/`; the adjacent ZIP and SHA-256 file are for local transfer. See [the port report](WINDOWS_PORT_REPORT.md) for verification scope and [the native checklist](WINDOWS_HARDWARE_CHECKLIST.md) for the next hardware session.

## Run on Windows

Target Windows 10 version 2004 (build 19041) or later, or Windows 11, x64, with a working Direct3D 11 and OpenGL-capable display driver. Build 19041 is the documented API floor for the advertisement address type. Initial native acceptance should use Windows 10 22H2 or a supported Windows 11 build. Python, WSL and third-party runtime installers are unnecessary for the binary as packaged.

Extract the ZIP and open `screenglow.exe`: it is a GUI-subsystem program, so no console
window opens. `screenglow-cli.exe` is the same program as a console application for
PowerShell and cmd: the shell waits for it, diagnostics print to the console, it returns exit
codes (0 success, 1 failure, 2 invalid options) and stops cleanly on Ctrl+C. Logs are also
written to `%LOCALAPPDATA%\ScreenGlow\logs\screenglow.log` (2 MiB, two old files kept).

```powershell
.\screenglow-cli.exe --no-bluetooth --metrics
.\screenglow-cli.exe --headless --no-bluetooth --seconds 5 --metrics
.\screenglow-cli.exe --import-config 'D:\transfer\room.json'
```

Minimizing hides the window to the notification area (**Settings → Startup & Behavior**; on by
default); the tray icon shows or hides it and its menu starts or stops lighting and quits.
`.\screenglow.exe --tray` starts hidden. **Settings → Lighting** has **Color vibrance** and
**Shadow depth** (0 % keeps the natural colors). See
[COLOR_ENHANCEMENT_REPORT.md](COLOR_ENHANCEMENT_REPORT.md).

A format 1 configuration from the previous build is upgraded on first save and the original
is kept as `config.v1.json`. The clipboard now uses the native Windows clipboard (eframe
`clipboard` feature); the interface is always dark.

Local settings are stored at `%LOCALAPPDATA%\ScreenGlow\config.json` by default (an earlier `%LOCALAPPDATA%\screenglow-rs\config.json` is copied there once; see [INSTALLATION_FREE_USAGE.md](../../INSTALLATION_FREE_USAGE.md)). Import reads either Python `room.json` or the versioned Rust file. In Room, select each unavailable display already on the plan and use **Bind to Windows display** to preserve its geometry. On the Audio tab, configure a route for the current Windows default render endpoint (or the wildcard route when none is known). For imported BLE devices, use Devices > Search, then select the existing room light and use **Enable Discovered Device**. Matching time-varying private BLE addresses across machines is outside this import workflow.

## Build and test

On Windows, install Rust 1.95 or later and Visual Studio Build Tools with **Desktop development with C++**, the x64 MSVC toolset and a Windows 10/11 SDK. The verified compiler was 1.97.1.

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --locked --release --target x86_64-pc-windows-msvc
cargo test --locked --workspace --target x86_64-pc-windows-msvc
cargo clippy --locked --workspace --all-targets --all-features --target x86_64-pc-windows-msvc -- -D warnings
cargo build --locked --release --target x86_64-pc-windows-msvc --example hardware_probe
.\target\x86_64-pc-windows-msvc\release\examples\hardware_probe.exe BLE_ADDRESS
```

Set `$env:SCREENGLOW_PROBE_TRACE = '1'` for transport diagnostics. The probe shares discovery, notifications, scheduler and packet encoding with the app.

On Linux, use LLVM Clang plus LLD, the Rust MSVC target and cargo-xwin 0.24.2. Review [cargo-xwin's setup and licensing notice](https://github.com/rust-cross/cargo-xwin) and the [Microsoft terms](https://go.microsoft.com/fwlink/?LinkId=2086102) before the initial SDK/CRT download. The cache is reused. For an already prepared toolchain, put `clang` and `lld-link` on PATH. An existing cross sysroot can be selected with `XWIN_MSVC_SYSROOT`.

```sh
cargo install cargo-xwin --locked --version 0.24.2
rustup target add x86_64-pc-windows-msvc
tools/build-windows.sh
cargo xwin test --locked --workspace --release --target x86_64-pc-windows-msvc --no-run
```
`ring` (TLS and release signatures) compiles C with the cross Clang, which needs Clang's builtin headers
(`stdalign.h`). Without root, unpack `libclang-common-18-dev` into the toolchain:
`apt download libclang-common-18-dev && dpkg-deb -x libclang-common-18-dev*.deb ~/.local/share/screenglow-cross`.


The Windows SDK and CRT are build inputs in the user cache. They are excluded from the source and archive. Use the normal Linux Cargo commands for Linux releases.

## Continue on native Windows

Run the checklist in order, starting with the emulated lamp and the real desktop. Validate DXGI rotation and mixed DPI before measuring optical behavior. Repeat loopback with at least two render endpoints and confirm input port routing. The first BLE session should collect WinRT status codes and ATT PDU sizes and verify a single full 87-byte frame followed by a point sweep. Use a named scratch config root so native tests can be repeated without altering user settings.
