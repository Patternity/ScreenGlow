//! DXGI Desktop Duplication with a reusable 128×72 GPU render and staging pair.
#![expect(
    unsafe_code,
    reason = "Direct3D and Win32 pointer contracts are isolated in this adapter"
)]

use std::time::{Duration, Instant};

use screenglow_core::engine::backend::{
    BackendError, CAPTURE_BYTES, DisplayBackend, Output, WindowIdentity, WindowTarget,
};

mod window;
use windows::Win32::Foundation::{HMODULE, POINT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIEWPORT, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE90,
    DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication,
};
use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
use windows::Win32::UI::WindowsAndMessaging::GetPhysicalCursorPos;
use windows::core::{Error, Interface as _, PCSTR, PCWSTR, Result, s};

const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 1;
const WIDTH: u32 = 128;
const HEIGHT: u32 = 72;
const SHADER: &[u8] = include_bytes!("reduce.hlsl");

#[derive(Debug)]
struct Monitor {
    output: Output,
    adapter: IDXGIAdapter1,
    native: IDXGIOutput,
    rotation: DXGI_MODE_ROTATION,
}

fn wide_label(value: &[u16]) -> String {
    String::from_utf16_lossy(value.split(|&v| v == 0).next().unwrap_or_default())
}

fn monitor_id(name: &[u16]) -> (String, String) {
    let mut device = DISPLAY_DEVICEW {
        cb: u32::try_from(std::mem::size_of::<DISPLAY_DEVICEW>()).unwrap_or_default(),
        ..Default::default()
    };
    // SAFETY: name is a NUL-terminated DXGI device name and device is a correctly sized output.
    if unsafe {
        EnumDisplayDevicesW(
            PCWSTR(name.as_ptr()),
            0,
            &raw mut device,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
    }
    .as_bool()
    {
        let id = wide_label(&device.DeviceID);
        if !id.is_empty() {
            let full_name = format!("{} ({})", wide_label(&device.DeviceString), wide_label(name));
            return (format!("win:{id}"), full_name);
        }
    }
    let display = wide_label(name);
    (format!("win:{display}"), display)
}

fn discover() -> Result<Vec<Monitor>> {
    // SAFETY: all interfaces are typed COM references and descriptor calls initialize their outputs.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut displays = Vec::new();
        for index in 0.. {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(error) => return Err(error),
            };
            if adapter.GetDesc1()?.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned() != 0 {
                continue;
            }
            for output_index in 0.. {
                let native = match adapter.EnumOutputs(output_index) {
                    Ok(output) => output,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(error),
                };
                let desc = native.GetDesc()?;
                if !desc.AttachedToDesktop.as_bool() {
                    continue;
                }
                let rect = desc.DesktopCoordinates;
                let (name, label) = monitor_id(&desc.DeviceName);
                let mut output = Output {
                    name,
                    label: Some(label),
                    x: rect.left,
                    y: rect.top,
                    width: u32::try_from(rect.right.saturating_sub(rect.left)).unwrap_or_default(),
                    height: u32::try_from(rect.bottom.saturating_sub(rect.top)).unwrap_or_default(),
                    mode: format!("{}×{}", rect.right - rect.left, rect.bottom - rect.top),
                    hz: String::new(),
                };
                if displays.iter().any(|monitor: &Monitor| {
                    let previous = &monitor.output;
                    previous.name == output.name && previous.x == output.x && previous.y == output.y
                }) {
                    continue;
                }
                if displays.iter().any(|monitor| monitor.output.name == output.name) {
                    use std::fmt::Write as _;
                    let _ = write!(output.name, "#{}", wide_label(&desc.DeviceName));
                }
                if displays.iter().any(|monitor| monitor.output.name == output.name) {
                    continue;
                }
                displays.push(Monitor {
                    output,
                    adapter: adapter.clone(),
                    native,
                    rotation: desc.Rotation,
                });
            }
        }
        displays.sort_by_key(|m| (m.output.x != 0 || m.output.y != 0, m.output.y, m.output.x));
        Ok(displays)
    }
}

/// A producer for one selected output at a time.
#[derive(Debug)]
pub struct DxgiDisplay {
    displays: Vec<Monitor>,
    sessions: Vec<(String, Capture)>,
    retry_output: String,
    window_session: Option<(WindowIdentity, window::WindowCapture)>,
    next_poll: Instant,
    retry_after: Instant,
    retry_message: String,
}

impl DxgiDisplay {
    /// Opens a lazy adapter; DXGI sessions are created on first capture.
    pub fn open() -> std::result::Result<Self, BackendError> {
        let now = Instant::now();
        Ok(Self {
            displays: Vec::new(),
            sessions: Vec::new(),
            retry_output: String::new(),
            window_session: None,
            next_poll: now,
            retry_after: now,
            retry_message: String::new(),
        })
    }

    fn delay_retry(&mut self, output: &Output, delay: Duration, error: &Error) -> BackendError {
        self.retry_after = Instant::now() + delay;
        self.retry_output.clone_from(&output.name);
        self.retry_message = format!("Desktop duplication: {error}");
        BackendError(self.retry_message.clone())
    }

    fn refresh(&mut self) -> Result<bool> {
        let seen = discover()?;
        let changed = seen.len() != self.displays.len()
            || seen
                .iter()
                .zip(&self.displays)
                .any(|(a, b)| a.output != b.output || a.rotation != b.rotation);
        if changed {
            self.sessions.clear();
        }
        self.displays = seen;
        Ok(changed)
    }
}

impl DisplayBackend for DxgiDisplay {
    fn outputs(&mut self) -> std::result::Result<Vec<Output>, BackendError> {
        self.refresh().map_err(|e| BackendError(e.to_string()))?;
        Ok(self.displays.iter().map(|m| m.output.clone()).collect())
    }

    fn outputs_changed(&mut self) -> bool {
        let now = Instant::now();
        if now < self.next_poll {
            return false;
        }
        self.next_poll = now + Duration::from_secs(2);
        self.refresh().unwrap_or(false)
    }

    fn capture(&mut self, output: &Output, rgb: &mut [u8]) -> std::result::Result<(), BackendError> {
        if rgb.len() != CAPTURE_BYTES {
            return Err(BackendError("Invalid reduced frame buffer".into()));
        }
        let index = if let Some(index) = self.sessions.iter().position(|(id, _)| id == &output.name) {
            index
        } else {
            if self.retry_output == output.name && Instant::now() < self.retry_after {
                return Err(BackendError(self.retry_message.clone()));
            }
            let monitor = self
                .displays
                .iter()
                .find(|monitor| monitor.output.name == output.name)
                .ok_or_else(|| BackendError("Selected display is unavailable".into()))?;
            let capture = Capture::open(monitor)
                .map_err(|error| self.delay_retry(output, Duration::from_millis(750), &error))?;
            self.sessions.push((output.name.clone(), capture));
            self.sessions.len() - 1
        };
        match self.sessions[index].1.read(rgb) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                Err(BackendError(format!("Desktop duplication: {error}")))
            }
            Err(error) => {
                self.sessions.swap_remove(index);
                Err(self.delay_retry(output, Duration::from_millis(500), &error))
            }
        }
    }

    fn cursor(&mut self) -> Option<(i32, i32)> {
        let mut point = POINT::default();
        // SAFETY: Win32 writes a POINT to valid stack storage.
        unsafe { GetPhysicalCursorPos(&raw mut point) }.ok()?;
        Some((point.x, point.y))
    }

    fn window_capture_supported(&self) -> bool {
        true
    }

    fn active_window(&mut self) -> Option<WindowTarget> {
        window::foreground()
    }

    fn windows(&mut self) -> Vec<WindowTarget> {
        window::enumerate()
    }

    fn capture_window(
        &mut self,
        identity: WindowIdentity,
        rgb: &mut [u8],
    ) -> std::result::Result<bool, BackendError> {
        if rgb.len() != CAPTURE_BYTES {
            return Err(BackendError("Invalid reduced frame buffer".into()));
        }
        let failure = |error| BackendError(format!("Windows Graphics Capture: {error}"));
        if self
            .window_session
            .as_ref()
            .is_none_or(|(current, _)| *current != identity)
        {
            self.window_session = None;
            let adapter = self.displays.first().map(|monitor| &monitor.adapter);
            self.window_session = Some((
                identity,
                window::WindowCapture::open(identity, adapter).map_err(failure)?,
            ));
        }
        let Some((_, capture)) = self.window_session.as_mut() else {
            return Ok(false);
        };
        capture.read(identity, rgb).map_err(failure)
    }

    fn retain_capture_outputs(&mut self, outputs: &[&str]) {
        self.sessions.retain(|(id, _)| outputs.contains(&id.as_str()));
    }

    fn stop_capture(&mut self) {
        self.window_session = None;
        self.sessions.clear();
        self.retry_after = Instant::now();
        self.retry_message.clear();
    }
}

#[derive(Debug)]
struct Capture {
    duplication: Option<IDXGIOutputDuplication>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    target: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
    fallback: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    previous: Option<Box<[u8]>>,
}

fn required<T>(value: Option<T>) -> Result<T> {
    value.ok_or_else(|| Error::from_hresult(windows::Win32::Foundation::E_FAIL))
}

fn compile(entry: PCSTR, profile: PCSTR) -> Result<ID3DBlob> {
    let mut code = None;
    let mut errors = None;
    // SAFETY: HLSL points to a static byte slice and entry/profile are NUL-terminated literals.
    unsafe {
        if let Err(error) = D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            profile,
            0,
            0,
            &raw mut code,
            Some(&raw mut errors),
        ) {
            if let Some(log) = errors {
                let bytes =
                    std::slice::from_raw_parts(log.GetBufferPointer().cast::<u8>(), log.GetBufferSize());
                tracing::warn!(shader = %String::from_utf8_lossy(bytes), "D3D shader compilation failed");
            }
            return Err(error);
        }
    }
    required(code)
}

fn texture(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    // SAFETY: the descriptor and output live through the synchronous call.
    unsafe { device.CreateTexture2D(desc, None, Some(&raw mut texture))? };
    required(texture)
}

fn open_device(adapter: Option<&IDXGIAdapter1>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let adapter = adapter
        .map(windows::core::Interface::cast::<windows::Win32::Graphics::Dxgi::IDXGIAdapter>)
        .transpose()?;
    // SAFETY: descriptors and out pointers have their SDK-defined layouts.
    unsafe {
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            adapter.as_ref(),
            if adapter.is_some() {
                D3D_DRIVER_TYPE_UNKNOWN
            } else {
                windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE
            },
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&raw mut device),
            None,
            Some(&raw mut context),
        )?;
        Ok((required(device)?, required(context)?))
    }
}

impl Capture {
    fn open(monitor: &Monitor) -> Result<Self> {
        let (device, context) = open_device(Some(&monitor.adapter))?;
        // SAFETY: the capture device was created on the output's adapter.
        let duplication = unsafe { monitor.native.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)? };
        let entry = match monitor.rotation {
            DXGI_MODE_ROTATION_ROTATE90 => s!("Rotate90"),
            DXGI_MODE_ROTATION_ROTATE180 => s!("Rotate180"),
            DXGI_MODE_ROTATION_ROTATE270 => s!("Rotate270"),
            _ => s!("Identity"),
        };
        Self::with_device(device, context, entry, Some(duplication))
    }

    fn with_device(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        entry: PCSTR,
        duplication: Option<IDXGIOutputDuplication>,
    ) -> Result<Self> {
        // SAFETY: resource descriptors match this device and its single-owner immediate context.
        unsafe {
            let vs = compile(s!("Vertex"), s!("vs_4_0"))?;
            let ps = compile(entry, s!("ps_4_0"))?;
            let mut vertex = None;
            let mut pixel = None;
            device.CreateVertexShader(
                std::slice::from_raw_parts(vs.GetBufferPointer().cast(), vs.GetBufferSize()),
                None,
                Some(&raw mut vertex),
            )?;
            device.CreatePixelShader(
                std::slice::from_raw_parts(ps.GetBufferPointer().cast(), ps.GetBufferSize()),
                None,
                Some(&raw mut pixel),
            )?;
            let mut sampler = None;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    ..Default::default()
                },
                Some(&raw mut sampler),
            )?;
            let mut desc = D3D11_TEXTURE2D_DESC {
                Width: WIDTH,
                Height: HEIGHT,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0.cast_unsigned(),
                ..Default::default()
            };
            let target = texture(&device, &desc)?;
            let mut view = None;
            device.CreateRenderTargetView(&target, None, Some(&raw mut view))?;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0.cast_unsigned();
            let staging = texture(&device, &desc)?;
            Ok(Self {
                duplication,
                device,
                context,
                vertex: required(vertex)?,
                pixel: required(pixel)?,
                sampler: required(sampler)?,
                target,
                view: required(view)?,
                staging,
                fallback: None,
                previous: None,
            })
        }
    }

    fn read(&mut self, rgb: &mut [u8]) -> Result<()> {
        let duplication = required(self.duplication.clone())?;
        let mut resource = None;
        let mut information = DXGI_OUTDUPL_FRAME_INFO::default();
        // SAFETY: both output pointers are writable and the previous acquisition was released.
        let result = unsafe { duplication.AcquireNextFrame(0, &raw mut information, &raw mut resource) };
        if let Err(error) = result {
            if error.code() == DXGI_ERROR_WAIT_TIMEOUT
                && let Some(previous) = &self.previous
            {
                rgb.copy_from_slice(previous);
                return Ok(());
            }
            return Err(error);
        }
        let lease = FrameLease(Some(duplication));
        let source = required(resource)?.cast::<ID3D11Texture2D>()?;
        self.reduce(&source, rgb)?;
        lease.release()?;
        self.previous
            .get_or_insert_with(|| vec![0; CAPTURE_BYTES].into_boxed_slice())
            .copy_from_slice(rgb);
        Ok(())
    }

    fn reduce(&mut self, source: &ID3D11Texture2D, rgb: &mut [u8]) -> Result<()> {
        // SAFETY: all resources belong to this device; source is leased until rendering
        // completes. The staging map is read only and is unmapped before any resource is reused.
        unsafe {
            let mut input = None;
            if self.fallback.is_some()
                || self
                    .device
                    .CreateShaderResourceView(source, None, Some(&raw mut input))
                    .is_err()
            {
                if self.fallback.is_none() {
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    source.GetDesc(&raw mut desc);
                    desc.Usage = D3D11_USAGE_DEFAULT;
                    desc.CPUAccessFlags = 0;
                    desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0.cast_unsigned();
                    desc.MiscFlags = 0;
                    let copy = texture(&self.device, &desc)?;
                    let mut view = None;
                    self.device
                        .CreateShaderResourceView(&copy, None, Some(&raw mut view))?;
                    self.fallback = Some((copy, required(view)?));
                }
                let (copy, view) = self
                    .fallback
                    .as_ref()
                    .ok_or_else(|| Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
                self.context.CopyResource(copy, source);
                input = Some(view.clone());
            }
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.VSSetShader(&self.vertex, None);
            self.context.PSSetShader(&self.pixel, None);
            self.context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.context.PSSetShaderResources(0, Some(&[input]));
            self.context
                .OMSetRenderTargets(Some(&[Some(self.view.clone())]), None);
            self.context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: 128.0,
                Height: 72.0,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            self.context.Draw(3, 0);
            self.context.PSSetShaderResources(0, Some(&[None]));
            self.context.OMSetRenderTargets(None, None);
            self.context.CopyResource(&self.staging, &self.target);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            if !mapped.pData.is_null() && pitch >= 128 * 4 {
                for (y, row) in rgb.chunks_exact_mut(128 * 3).enumerate() {
                    let rgba = std::slice::from_raw_parts(mapped.pData.cast::<u8>().add(y * pitch), 128 * 4);
                    unpack_rgba(rgba, row);
                }
            }
            self.context.Unmap(&self.staging, 0);
            if mapped.pData.is_null() || pitch < 128 * 4 {
                return Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL));
            }
        }
        Ok(())
    }
}

struct FrameLease(Option<IDXGIOutputDuplication>);

impl FrameLease {
    fn release(mut self) -> Result<()> {
        let duplication = required(self.0.take())?;
        // SAFETY: this is the one outstanding frame for the duplication.
        unsafe { duplication.ReleaseFrame() }
    }
}

impl Drop for FrameLease {
    fn drop(&mut self) {
        if let Some(duplication) = &self.0 {
            // SAFETY: only successfully acquired frames construct this guard.
            let _ = unsafe { duplication.ReleaseFrame() };
        }
    }
}

fn unpack_rgba(rgba: &[u8], rgb: &mut [u8]) {
    for (dst, src) in rgb.chunks_exact_mut(3).zip(rgba.chunks_exact(4)) {
        dst.copy_from_slice(&src[..3]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readback_ignores_alpha_and_pitch_padding() {
        let mut rgb = [0; 6];
        unpack_rgba(&[1, 2, 3, 255, 4, 5, 6, 0, 99, 99, 99, 99], &mut rgb);
        assert_eq!(rgb, [1, 2, 3, 4, 5, 6]);
    }
}
