# Window capture

## Shared behavior

The toolbar exposes **Follow active window**, a pin menu with a refreshable window list, and **Unpin window**. Foreground changes are sampled every 125 ms and require a 220 ms stable candidate. ScreenGlow-owned, transient and ineligible windows do not replace the last usable foreground window. Identity uses the native handle and owning process. Pins are scoped to a room display and the current process. The display's optional monitor binding supplies the fallback on closure, minimization, capture failure or a missing pin after restart.

Window size and position never modify room geometry. Window images use the existing reduced RGB sampler, color controls and baked projections. Capture stops when native SGLP owns the base; its end resumes the room display binding and any still-valid pin. Cache reuse depends on unchanged baked geometry and palette shape. Window titles are labels and do not key capture sessions.

## Linux

X11 selection reads EWMH properties and filters viewability, ownership, override-redirect, transient and normal-window type. Capture reads a genuine XComposite named window pixmap, applying XRender scaling on the server before reading the reduced 128×72 texture. On a composited desktop the backend uses an existing named pixmap where available. It can request automatic redirection when required. An explicit surface release covers switching, unmap, destroy and engine stop. Applications without an eligible EWMH process ID and native Wayland windows are outside the current path.

A controlled native GNOME/X11 fixture displayed an opaque red window underneath a blue one. All 30 reduced frames retained the red window's sampled center. Destruction caused capture to fail rather than reuse a retired image. The 30 reads took 46.830 ms in that synthetic, small-window test.

## Windows

Foreground selection and enumeration use Win32, with owner, visibility, minimized, tool-window, cloaking and process checks. Windows Graphics Capture creates a window item from the HWND with a free-threaded frame pool. WGC feeds the common D3D11 renderer and reduced staging texture. The pool is recreated when the content size changes. The WGC capture indicator may remain visible. Exact framing and eligibility for individual apps depend on Windows. Older user-visible window decorations can be included by the platform. Protected content is subject to platform policy.

The CreateForWindow API starts at Windows 10 version 1903. ScreenGlow's documented baseline remains Windows 10 version 2004 for its other backends. [Microsoft CreateForWindow requirements](https://learn.microsoft.com/en-us/windows/win32/api/windows.graphics.capture.interop/nf-windows-graphics-capture-interop-igraphicscaptureiteminterop-createforwindow).

MSVC Clippy and compilation establish API compatibility. Proton runs cover portable regressions. Real WGC, occlusion, mixed DPI and physical response remain native Windows acceptance items.
