//! X11 display discovery and reduced capture through RandR and XRender.
//!
//! The X server scales the selected output into a reusable 128×72 pixmap with a bilinear
//! XRender transform (including child windows), and only that small pixmap is read back,
//! exactly as the reference `x11.c` helper does. The full desktop never enters this process.
//! The protocol is spoken by `x11rb` in pure Rust, so no C helper or Xlib is needed.

use screenglow_core::engine::backend::{BackendError, DisplayBackend, Output, WindowIdentity, WindowTarget};

mod window;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::render::{self, ConnectionExt as _, PictOp};
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder, Pixmap, Window};
use x11rb::rust_connection::RustConnection;

/// Width of the production reduced capture in protocol units.
const WIDTH: u16 = 128;
/// Height of the production reduced capture in protocol units.
const HEIGHT: u16 = 72;

fn error(context: &str, cause: impl std::fmt::Display) -> BackendError {
    BackendError(format!("{context}: {cause}"))
}

/// Converts to 16.16 fixed point, truncating like Xlib's `XDoubleToFixed`.
fn fixed(value: f64) -> render::Fixed {
    let scaled = (value * 65536.0).trunc();
    if scaled >= f64::from(i32::MAX) {
        i32::MAX
    } else if scaled <= f64::from(i32::MIN) {
        i32::MIN
    } else {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the value is integral and in range"
        )]
        let fixed = scaled as i32;
        fixed
    }
}

/// Extracts one channel and scales it to 0–255 with rounding, like `x11.c`.
#[derive(Debug, Clone, Copy)]
struct Channel {
    shift: u32,
    mask: u64,
}

impl Channel {
    fn new(mask: u32) -> Self {
        let shift = if mask == 0 { 0 } else { mask.trailing_zeros() };
        Self {
            shift,
            mask: u64::from(mask >> shift),
        }
    }

    fn extract(self, pixel: u32) -> u8 {
        if self.mask == 0 {
            return 0;
        }
        let value = (u64::from(pixel) >> self.shift) & self.mask;
        u8::try_from((value * 255 + self.mask / 2) / self.mask).unwrap_or(u8::MAX)
    }
}

/// Layout of a Z-format image of the root depth.
#[derive(Debug, Clone, Copy)]
struct ImageLayout {
    width: u16,
    height: u16,
    bytes_per_pixel: usize,
    stride: usize,
    msb_first: bool,
    red: Channel,
    green: Channel,
    blue: Channel,
}

impl ImageLayout {
    fn pixel(&self, data: &[u8], offset: usize) -> u32 {
        let bytes = &data[offset..offset + self.bytes_per_pixel];
        if self.msb_first {
            bytes
                .iter()
                .fold(0, |pixel, byte| (pixel << 8) | u32::from(*byte))
        } else {
            bytes
                .iter()
                .rev()
                .fold(0, |pixel, byte| (pixel << 8) | u32::from(*byte))
        }
    }

    /// Converts a `GetImage` reply into tightly packed RGB888.
    fn convert(&self, data: &[u8], rgb: &mut [u8]) -> Result<(), BackendError> {
        let width = usize::from(self.width);
        let height = usize::from(self.height);
        let needed = self.stride * (height - 1) + width * self.bytes_per_pixel;
        if data.len() < needed || rgb.len() < width * height * 3 {
            return Err(BackendError(format!(
                "unexpected capture size: {} bytes",
                data.len()
            )));
        }
        for (row, out) in rgb.chunks_exact_mut(width * 3).take(height).enumerate() {
            let base = row * self.stride;
            for (column, pixel_out) in out.chunks_exact_mut(3).enumerate() {
                let pixel = self.pixel(data, base + column * self.bytes_per_pixel);
                pixel_out[0] = self.red.extract(pixel);
                pixel_out[1] = self.green.extract(pixel);
                pixel_out[2] = self.blue.extract(pixel);
            }
        }
        Ok(())
    }
}

/// An X11 connection with a reusable XRender scaling pipeline.
#[derive(Debug)]
pub struct X11Display {
    connection: RustConnection,
    root: Window,
    target: Pixmap,
    source: render::Picture,
    destination: render::Picture,
    layout: ImageLayout,
    geometry: Option<(i32, i32, u32, u32)>,
    window_capture: Option<window::WindowCapture>,
    window_atoms: Option<window::WindowAtoms>,
    destroyed_window: Option<Window>,
}

impl X11Display {
    /// Connects to `$DISPLAY` and prepares the capture pipeline at the production size,
    /// 128×72 (`CAPTURE_WIDTH`×`CAPTURE_HEIGHT` of the engine).
    pub fn open() -> Result<Self, BackendError> {
        Self::open_with_size(WIDTH, HEIGHT)
    }

    /// Like [`X11Display::open`] with another reduced size, for capture-size experiments.
    /// [`DisplayBackend::capture`] then fills `width × height × 3` bytes; the server still
    /// reduces the image before it is read back.
    #[expect(clippy::too_many_lines, reason = "one linear X11 and XRender setup sequence")]
    pub fn open_with_size(width: u16, height: u16) -> Result<Self, BackendError> {
        if width == 0 || height == 0 {
            return Err(BackendError("capture size must be positive".to_owned()));
        }
        let (connection, screen_number) =
            x11rb::connect(None).map_err(|cause| error("X11 connection failed", cause))?;
        connection
            .render_query_version(0, 11)
            .map_err(|cause| error("X11 XRender capture is unavailable", cause))?
            .reply()
            .map_err(|cause| error("X11 XRender capture is unavailable", cause))?;
        let setup = connection.setup();
        let screen = setup
            .roots
            .get(screen_number)
            .ok_or_else(|| BackendError("X11 screen not found".to_owned()))?;
        let root = screen.root;
        let depth = screen.root_depth;
        let visual = screen
            .allowed_depths
            .iter()
            .flat_map(|allowed| &allowed.visuals)
            .find(|visual| visual.visual_id == screen.root_visual)
            .ok_or_else(|| BackendError("X11 root visual not found".to_owned()))?;
        let format = setup
            .pixmap_formats
            .iter()
            .find(|format| format.depth == depth)
            .ok_or_else(|| BackendError(format!("no pixmap format for depth {depth}")))?;
        let bytes_per_pixel = usize::from(format.bits_per_pixel / 8);
        if !(2..=4).contains(&bytes_per_pixel) {
            return Err(BackendError(format!(
                "unsupported X11 pixel size of {} bits",
                format.bits_per_pixel
            )));
        }
        let pad = usize::from(format.scanline_pad / 8).max(1);
        let layout = ImageLayout {
            width,
            height,
            bytes_per_pixel,
            stride: (usize::from(width) * bytes_per_pixel).div_ceil(pad) * pad,
            msb_first: setup.image_byte_order == ImageOrder::MSB_FIRST,
            red: Channel::new(visual.red_mask),
            green: Channel::new(visual.green_mask),
            blue: Channel::new(visual.blue_mask),
        };
        let formats = connection
            .render_query_pict_formats()
            .map_err(|cause| error("XRender formats", cause))?
            .reply()
            .map_err(|cause| error("XRender formats", cause))?;
        let picture_format = formats
            .screens
            .get(screen_number)
            .into_iter()
            .flat_map(|screen| &screen.depths)
            .flat_map(|depth| &depth.visuals)
            .find(|candidate| candidate.visual == screen.root_visual)
            .map(|candidate| candidate.format)
            .ok_or_else(|| BackendError("no XRender format for the root visual".to_owned()))?;
        let id = |connection: &RustConnection| {
            connection
                .generate_id()
                .map_err(|cause| error("X11 resource allocation", cause))
        };
        let target = id(&connection)?;
        let source = id(&connection)?;
        let destination = id(&connection)?;
        let request = |cause| error("X11 capture setup", cause);
        connection
            .create_pixmap(depth, target, root, width, height)
            .map_err(request)?;
        connection
            .render_create_picture(
                source,
                root,
                picture_format,
                &render::CreatePictureAux::new()
                    .subwindowmode(x11rb::protocol::xproto::SubwindowMode::INCLUDE_INFERIORS),
            )
            .map_err(request)?;
        connection
            .render_create_picture(
                destination,
                target,
                picture_format,
                &render::CreatePictureAux::new(),
            )
            .map_err(request)?;
        connection
            .render_set_picture_filter(source, b"bilinear", &[])
            .map_err(request)?;
        subscribe_to_outputs(&connection, root);
        connection.flush().map_err(request)?;
        Ok(Self {
            connection,
            root,
            target,
            source,
            destination,
            layout,
            geometry: None,
            window_capture: None,
            window_atoms: None,
            destroyed_window: None,
        })
    }

    fn query_outputs(&self) -> Result<Vec<Output>, BackendError> {
        let request = |cause| error("RandR query failed", cause);
        self.connection
            .randr_query_version(1, 3)
            .map_err(request)?
            .reply()
            .map_err(|cause| error("RandR is unavailable", cause))?;
        let resources = self
            .connection
            .randr_get_screen_resources_current(self.root)
            .map_err(request)?
            .reply()
            .map_err(|cause| error("RandR resources", cause))?;
        let mut mode_names = Vec::with_capacity(resources.modes.len());
        let mut offset = 0;
        for mode in &resources.modes {
            let end = (offset + usize::from(mode.name_len)).min(resources.names.len());
            mode_names.push(String::from_utf8_lossy(&resources.names[offset.min(end)..end]).into_owned());
            offset = end;
        }
        let mut outputs = Vec::new();
        for &output in &resources.outputs {
            let info = self
                .connection
                .randr_get_output_info(output, resources.config_timestamp)
                .map_err(request)?
                .reply()
                .map_err(|cause| error("RandR output", cause))?;
            if info.connection != randr::Connection::CONNECTED || info.crtc == 0 {
                continue;
            }
            let crtc = self
                .connection
                .randr_get_crtc_info(info.crtc, resources.config_timestamp)
                .map_err(request)?
                .reply()
                .map_err(|cause| error("RandR CRTC", cause))?;
            let mode = resources
                .modes
                .iter()
                .zip(&mode_names)
                .find(|(mode, _)| mode.id == crtc.mode);
            outputs.push(Output {
                name: String::from_utf8_lossy(&info.name).into_owned(),
                label: None,
                x: i32::from(crtc.x),
                y: i32::from(crtc.y),
                width: u32::from(crtc.width),
                height: u32::from(crtc.height),
                mode: mode.map(|(_, name)| name.clone()).unwrap_or_default(),
                hz: mode
                    .map(|(mode, _)| format!("{:.2}", refresh(mode)))
                    .unwrap_or_default(),
            });
        }
        Ok(outputs)
    }
}

fn subscribe_to_outputs(connection: &RustConnection, root: Window) {
    let notify =
        randr::NotifyMask::SCREEN_CHANGE | randr::NotifyMask::CRTC_CHANGE | randr::NotifyMask::OUTPUT_CHANGE;
    let subscribe = || -> Result<(), BackendError> {
        connection
            .randr_select_input(root, notify)
            .map_err(|cause| error("RandR subscription", cause))?
            .check()
            .map_err(|cause| error("RandR subscription", cause))
    };
    if let Err(cause) = subscribe() {
        tracing::debug!(%cause, "RandR change subscription unavailable; use Refresh Displays");
    }
}

/// Refresh rate of a mode, computed like `xrandr`.
fn refresh(mode: &randr::ModeInfo) -> f64 {
    let mut vertical = f64::from(mode.vtotal);
    if mode.mode_flags.contains(randr::ModeFlag::DOUBLE_SCAN) {
        vertical *= 2.0;
    }
    if mode.mode_flags.contains(randr::ModeFlag::INTERLACE) {
        vertical /= 2.0;
    }
    let horizontal = f64::from(mode.htotal);
    if horizontal == 0.0 || vertical == 0.0 {
        0.0
    } else {
        f64::from(mode.dot_clock) / (horizontal * vertical)
    }
}

impl DisplayBackend for X11Display {
    fn outputs(&mut self) -> Result<Vec<Output>, BackendError> {
        self.query_outputs()
    }

    fn outputs_changed(&mut self) -> bool {
        let mut changed = false;
        while let Ok(Some(event)) = self.connection.poll_for_event() {
            changed |= matches!(event, Event::RandrNotify(_) | Event::RandrScreenChangeNotify(_));
            match event {
                Event::DestroyNotify(event) => {
                    self.destroyed_window = Some(event.window);
                    if self
                        .window_capture
                        .as_ref()
                        .is_some_and(|window| window.id == event.window)
                    {
                        self.release_window();
                    }
                }
                Event::UnmapNotify(event)
                    if self
                        .window_capture
                        .as_ref()
                        .is_some_and(|window| window.id == event.window) =>
                {
                    self.release_window();
                }
                _ => {}
            }
        }
        changed
    }

    fn capture(&mut self, output: &Output, rgb: &mut [u8]) -> Result<(), BackendError> {
        let failed = |cause| error(&format!("Capture failed on {}", output.name), cause);
        let geometry = (output.x, output.y, output.width, output.height);
        if output.width == 0 || output.height == 0 {
            return Err(error("Capture failed", "invalid output dimensions"));
        }
        let changed = self.geometry != Some(geometry);
        let transform_request = if changed {
            let transform = render::Transform {
                matrix11: fixed(f64::from(output.width) / f64::from(self.layout.width)),
                matrix12: 0,
                matrix13: fixed(f64::from(output.x)),
                matrix21: 0,
                matrix22: fixed(f64::from(output.height) / f64::from(self.layout.height)),
                matrix23: fixed(f64::from(output.y)),
                matrix31: 0,
                matrix32: 0,
                matrix33: fixed(1.0),
            };
            Some(
                self.connection
                    .render_set_picture_transform(self.source, transform)
                    .map_err(failed)?,
            )
        } else {
            None
        };
        let (width, height) = (self.layout.width, self.layout.height);
        let composite = self
            .connection
            .render_composite(
                PictOp::SRC,
                self.source,
                x11rb::NONE,
                self.destination,
                0,
                0,
                0,
                0,
                0,
                0,
                width,
                height,
            )
            .map_err(failed)?;
        let image = self
            .connection
            .get_image(ImageFormat::Z_PIXMAP, self.target, 0, 0, width, height, u32::MAX)
            .map_err(failed)?
            .reply()
            .map_err(|cause| error(&format!("Capture failed on {}", output.name), cause))?;
        if let Some(request) = transform_request {
            request
                .check()
                .map_err(|cause| error("XRender transform failed", cause))?;
            self.geometry = Some(geometry);
        }
        composite
            .check()
            .map_err(|cause| error("XRender composite failed", cause))?;
        self.layout.convert(&image.data, rgb)
    }

    fn window_capture_supported(&self) -> bool {
        true
    }

    fn active_window(&mut self) -> Option<WindowTarget> {
        self.foreground_window()
    }

    fn windows(&mut self) -> Vec<WindowTarget> {
        self.list_windows()
    }

    fn capture_window(&mut self, identity: WindowIdentity, rgb: &mut [u8]) -> Result<bool, BackendError> {
        self.read_window(identity, rgb).map(|()| true)
    }

    fn stop_capture(&mut self) {
        self.release_window();
    }

    fn cursor(&mut self) -> Option<(i32, i32)> {
        let reply = self.connection.query_pointer(self.root).ok()?.reply().ok()?;
        reply
            .same_screen
            .then(|| (i32::from(reply.root_x), i32::from(reply.root_y)))
    }
}

impl Drop for X11Display {
    fn drop(&mut self) {
        self.release_window();
        // Best effort: the server frees these with the connection anyway.
        let _source = self.connection.render_free_picture(self.source);
        let _destination = self.connection.render_free_picture(self.destination);
        let _pixmap = self.connection.free_pixmap(self.target);
        let _flushed = self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_scale_like_the_c_helper() {
        let red = Channel::new(0x00ff_0000);
        assert_eq!(red.extract(0x00ab_cdef), 0xab);
        let five = Channel::new(0b1111_1000_0000_0000);
        assert_eq!(five.extract(0b1111_1000_0000_0000), 255);
        assert_eq!(five.extract(0b1000_0000_0000_0000), 132, "(16 * 255 + 15) / 31");
        assert_eq!(Channel::new(0).extract(0xffff_ffff), 0);
        assert_eq!(fixed(1.5), 98304);
        assert_eq!(fixed(-1920.0), -1920 * 65536);
    }

    #[test]
    fn converts_padded_little_endian_rows() {
        let layout = ImageLayout {
            width: WIDTH,
            height: HEIGHT,
            bytes_per_pixel: 4,
            stride: usize::from(WIDTH) * 4,
            msb_first: false,
            red: Channel::new(0x00ff_0000),
            green: Channel::new(0x0000_ff00),
            blue: Channel::new(0x0000_00ff),
        };
        let mut data = vec![0_u8; layout.stride * usize::from(HEIGHT)];
        data[..4].copy_from_slice(&0x0011_2233_u32.to_le_bytes());
        let mut rgb = vec![0_u8; usize::from(WIDTH) * usize::from(HEIGHT) * 3];
        layout.convert(&data, &mut rgb).expect("convert");
        assert_eq!(rgb[..3], [0x11, 0x22, 0x33]);
    }
}
