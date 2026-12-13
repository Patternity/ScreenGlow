//! Window-only Graphics Capture backed by the same D3D11 reducer as desktop capture.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{CAPTURE_BYTES, Capture, ID3D11Texture2D, IDXGIAdapter1, open_device};
use screenglow_core::engine::backend::{WindowIdentity, WindowTarget};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{E_FAIL, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{AgileReference, BOOL, Error, IInspectable, Interface as _, Result, factory, s};

fn hwnd(identity: WindowIdentity) -> HWND {
    HWND(std::ptr::without_provenance_mut(
        usize::try_from(identity.handle).unwrap_or_default(),
    ))
}

fn eligible(hwnd: HWND) -> Option<WindowIdentity> {
    let mut process = 0;
    let mut cloaked = 0_u32;
    // SAFETY: HWND values are opaque, and these APIs validate them. The out pointers
    // have the documented sizes and are writable through the synchronous calls.
    unsafe {
        if hwnd.is_invalid()
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
            || GetWindow(hwnd, GW_OWNER).is_ok()
            || GetWindowLongPtrW(hwnd, GWL_EXSTYLE).cast_unsigned()
                & usize::try_from(WS_EX_TOOLWINDOW.0).unwrap_or_default()
                != 0
            || GetWindowThreadProcessId(hwnd, Some(&raw mut process)) == 0
            || process == std::process::id()
        {
            return None;
        }
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
    }
    (cloaked == 0).then_some(WindowIdentity {
        handle: hwnd.0.addr() as u64,
        process,
    })
}

fn describe(hwnd: HWND) -> Option<WindowTarget> {
    let identity = eligible(hwnd)?;
    let mut label = [0_u16; 256];
    // SAFETY: Win32 writes into this bounded UTF-16 buffer.
    let length = usize::try_from(unsafe { GetWindowTextW(hwnd, &mut label) }).ok()?;
    if length == 0 {
        return None;
    }
    Some(WindowTarget {
        identity,
        title: String::from_utf16_lossy(label.get(..length)?),
    })
}

pub(super) fn foreground() -> Option<WindowTarget> {
    // SAFETY: the foreground HWND is an opaque system handle and may be null.
    describe(unsafe { GetForegroundWindow() })
}

pub(super) fn enumerate() -> Vec<WindowTarget> {
    unsafe extern "system" fn append(hwnd: HWND, context: LPARAM) -> BOOL {
        // SAFETY: EnumWindows runs the callback synchronously with a pointer to this Vec.
        let windows = unsafe { &mut *(context.0 as *mut Vec<WindowTarget>) };
        if let Some(window) = describe(hwnd) {
            windows.push(window);
        }
        true.into()
    }
    let mut windows = Vec::new();
    // SAFETY: the pointer and callback remain valid for the duration of enumeration.
    let _ = unsafe { EnumWindows(Some(append), LPARAM((&raw mut windows).addr().cast_signed())) };
    windows
}

#[derive(Debug)]
struct Apartment(std::thread::ThreadId);

impl Apartment {
    fn enter() -> Result<Self> {
        // SAFETY: balanced by Drop on the same engine thread.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self(std::thread::current().id()))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: an Apartment exists only after a successful initialization.
        if std::thread::current().id() == self.0 {
            unsafe { RoUninitialize() };
        }
    }
}

#[derive(Debug)]
pub(super) struct WindowCapture {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    device: AgileReference<IDirect3DDevice>,
    item: GraphicsCaptureItem,
    arrival_handler: i64,
    closed_handler: i64,
    arrived: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    size: SizeInt32,
    reducer: Capture,
    previous: Option<Box<[u8]>>,
    _apartment: Apartment,
}

impl WindowCapture {
    pub(super) fn open(identity: WindowIdentity, adapter: Option<&IDXGIAdapter1>) -> Result<Self> {
        let handle = hwnd(identity);
        if eligible(handle) != Some(identity) {
            return Err(Error::new(E_FAIL, "Selected window is unavailable"));
        }
        let apartment = Apartment::enter()?;
        if !GraphicsCaptureSession::IsSupported()? {
            return Err(Error::new(E_FAIL, "Graphics Capture is not supported"));
        }
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let (device, context) = open_device(adapter)?;
        // SAFETY: the HWND was validated, and the DXGI interface belongs to this D3D11 device.
        let (item, winrt_device): (GraphicsCaptureItem, IDirect3DDevice) = unsafe {
            (
                interop.CreateForWindow(handle)?,
                CreateDirect3D11DeviceFromDXGIDevice(
                    &device.cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice>()?,
                )?
                .cast()?,
            )
        };
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        let reducer = Capture::with_device(device, context, s!("Identity"), None)?;
        let arrived = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));
        let ready = Arc::clone(&arrived);
        let arrival_handler = pool.FrameArrived(&TypedEventHandler::<
            Direct3D11CaptureFramePool,
            IInspectable,
        >::new(move |_, _| {
            ready.store(true, Ordering::Release);
            Ok(())
        }))?;
        let ended = Arc::clone(&closed);
        let closed_handler = item.Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(
            move |_, _| {
                ended.store(true, Ordering::Release);
                Ok(())
            },
        ))?;
        let capture = Self {
            session,
            pool,
            device: AgileReference::new(&winrt_device)?,
            item,
            arrival_handler,
            closed_handler,
            arrived,
            closed,
            size,
            reducer,
            previous: None,
            _apartment: apartment,
        };
        capture.session.StartCapture()?;
        Ok(capture)
    }

    pub(super) fn read(&mut self, identity: WindowIdentity, rgb: &mut [u8]) -> Result<bool> {
        if self.closed.load(Ordering::Acquire) || eligible(hwnd(identity)) != Some(identity) {
            return Err(Error::new(
                E_FAIL,
                "Selected window closed, minimized, or became unavailable",
            ));
        }
        if self.arrived.swap(false, Ordering::AcqRel) {
            let frame = self.pool.TryGetNextFrame()?;
            let size = frame.ContentSize()?;
            if size.Width != self.size.Width || size.Height != self.size.Height {
                frame.Close()?;
                if size.Width <= 0 || size.Height <= 0 {
                    return Err(Error::new(E_FAIL, "Window has no capturable content"));
                }
                self.pool.Recreate(
                    &self.device.resolve()?,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    2,
                    size,
                )?;
                self.size = size;
                self.previous = None;
                self.reducer.fallback = None;
                return Ok(false);
            }
            let surface = frame.Surface()?;
            let access = surface.cast::<IDirect3DDxgiInterfaceAccess>()?;
            // SAFETY: Windows supplies a surface on the same device used by the reducer.
            let source: ID3D11Texture2D = unsafe { access.GetInterface()? };
            self.reducer.reduce(&source, rgb)?;
            frame.Close()?;
            self.previous
                .get_or_insert_with(|| vec![0; CAPTURE_BYTES].into_boxed_slice())
                .copy_from_slice(rgb);
            return Ok(true);
        }
        if let Some(previous) = &self.previous {
            rgb.copy_from_slice(previous);
            return Ok(true);
        }
        Ok(false)
    }
}

impl Drop for WindowCapture {
    fn drop(&mut self) {
        let _ = self.pool.RemoveFrameArrived(self.arrival_handler);
        let _ = self.item.RemoveClosed(self.closed_handler);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
