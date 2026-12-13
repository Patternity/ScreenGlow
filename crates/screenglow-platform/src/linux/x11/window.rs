//! EWMH window selection and XComposite capture into the shared reduced XRender target.

use super::{Connection, ImageFormat, PictOp, Window, X11Display, error, fixed, render};
use screenglow_core::engine::backend::{BackendError, WindowIdentity, WindowTarget};
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::render::ConnectionExt as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, MapState,
};

x11rb::atom_manager! {
    pub(super) WindowAtoms: WindowAtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_WM_PID,
        _NET_WM_NAME,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_NORMAL,
        WM_TRANSIENT_FOR,
    }
}

#[derive(Debug)]
pub(super) struct WindowCapture {
    pub(super) id: Window,
    size: (u16, u16),
    pixmap: u32,
    picture: u32,
    redirected: bool,
}

fn window_transform(size: (u16, u16), target: (u16, u16)) -> render::Transform {
    render::Transform {
        matrix11: fixed(f64::from(size.0) / f64::from(target.0)),
        matrix22: fixed(f64::from(size.1) / f64::from(target.1)),
        matrix33: fixed(1.0),
        matrix12: 0,
        matrix13: 0,
        matrix21: 0,
        matrix23: 0,
        matrix31: 0,
        matrix32: 0,
    }
}

impl X11Display {
    fn window_atoms(&mut self) -> Option<WindowAtoms> {
        if self.window_atoms.is_none() {
            self.window_atoms = WindowAtoms::new(&self.connection).ok()?.reply().ok();
        }
        self.window_atoms
    }

    fn window_property(&self, id: Window, atom: Atom, kind: AtomEnum) -> Option<Vec<u32>> {
        let reply = self
            .connection
            .get_property(false, id, atom, kind, 0, 256)
            .ok()?
            .reply()
            .ok()?;
        Some(reply.value32()?.collect())
    }

    fn eligible_window(&self, id: Window, atoms: &WindowAtoms) -> Option<WindowTarget> {
        let attributes = self.connection.get_window_attributes(id).ok()?.reply().ok()?;
        if attributes.override_redirect || attributes.map_state != MapState::VIEWABLE {
            return None;
        }
        let process = *self
            .window_property(id, atoms._NET_WM_PID, AtomEnum::CARDINAL)?
            .first()?;
        if process == std::process::id()
            || self
                .window_property(id, atoms.WM_TRANSIENT_FOR, AtomEnum::WINDOW)
                .is_some_and(|ids| !ids.is_empty())
        {
            return None;
        }
        if self
            .window_property(id, atoms._NET_WM_WINDOW_TYPE, AtomEnum::ATOM)
            .is_some_and(|types| !types.is_empty() && !types.contains(&atoms._NET_WM_WINDOW_TYPE_NORMAL))
        {
            return None;
        }
        let title = self
            .connection
            .get_property(false, id, atoms._NET_WM_NAME, AtomEnum::ANY, 0, 128)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map_or_else(
                || String::from("Untitled window"),
                |reply| {
                    let title = String::from_utf8_lossy(&reply.value).trim().to_owned();
                    if title.is_empty() {
                        "Untitled window".into()
                    } else {
                        title
                    }
                },
            );
        Some(WindowTarget {
            identity: WindowIdentity {
                handle: u64::from(id),
                process,
            },
            title,
        })
    }

    pub(super) fn foreground_window(&mut self) -> Option<WindowTarget> {
        let atoms = self.window_atoms()?;
        let id = *self
            .window_property(self.root, atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW)?
            .first()?;
        self.eligible_window(id, &atoms)
    }

    pub(super) fn list_windows(&mut self) -> Vec<WindowTarget> {
        let Some(atoms) = self.window_atoms() else {
            return Vec::new();
        };
        self.window_property(self.root, atoms._NET_CLIENT_LIST, AtomEnum::WINDOW)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|id| self.eligible_window(id, &atoms))
            .collect()
    }

    pub(super) fn release_window(&mut self) {
        if let Some(window) = self.window_capture.take() {
            let _ = self.connection.render_free_picture(window.picture);
            let _ = self.connection.free_pixmap(window.pixmap);
            if window.redirected {
                let _ = self
                    .connection
                    .composite_unredirect_window(window.id, Redirect::AUTOMATIC);
            }
            let _ = self.connection.flush();
        }
    }

    fn prepare_window(&mut self, id: Window, visual: u32, size: (u16, u16)) -> Result<u32, BackendError> {
        if let Some(window) = &self.window_capture
            && window.id == id
            && window.size == size
        {
            return Ok(window.picture);
        }
        self.release_window();
        let conn = &self.connection;
        let failure = |cause| error("XComposite window capture", cause);
        let extension = conn
            .composite_query_version(0, 2)
            .map_err(failure)?
            .reply()
            .map_err(|cause| error("XComposite unavailable", cause))?;
        if (extension.major_version, extension.minor_version) < (0, 2) {
            return Err(BackendError("XComposite 0.2 or newer is required".into()));
        }
        let formats = conn
            .render_query_pict_formats()
            .map_err(failure)?
            .reply()
            .map_err(|cause| error("XRender window format", cause))?;
        let format = formats
            .screens
            .iter()
            .flat_map(|screen| &screen.depths)
            .flat_map(|depth| &depth.visuals)
            .find(|entry| entry.visual == visual)
            .ok_or_else(|| BackendError("Window has no XRender format".into()))?
            .format;
        let resource = |cause| error("X11 window resource ID", cause);
        let pixmap = conn.generate_id().map_err(resource)?;
        let picture = conn.generate_id().map_err(resource)?;
        let mut redirected = false;
        let mut named = false;
        let mut picture_created = false;
        let prepare = (|| {
            let name_pixmap = || {
                conn.composite_name_window_pixmap(id, pixmap)
                    .map_err(failure)?
                    .check()
                    .map_err(|cause| error("XComposite named window pixmap", cause))
            };
            if name_pixmap().is_err() {
                conn.composite_redirect_window(id, Redirect::AUTOMATIC)
                    .map_err(failure)?
                    .check()
                    .map_err(|cause| error("XComposite window redirect", cause))?;
                redirected = true;
                name_pixmap()?;
            }
            named = true;
            conn.render_create_picture(picture, pixmap, format, &render::CreatePictureAux::new())
                .map_err(failure)?
                .check()
                .map_err(|cause| error("XRender window picture", cause))?;
            picture_created = true;
            conn.render_set_picture_filter(picture, b"bilinear", &[])
                .map_err(failure)?
                .check()
                .map_err(|cause| error("XRender window filter", cause))?;
            let transform = window_transform(size, (self.layout.width, self.layout.height));
            conn.render_set_picture_transform(picture, transform)
                .map_err(failure)?
                .check()
                .map_err(|cause| error("XRender window transform", cause))?;
            conn.change_window_attributes(
                id,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
            )
            .map_err(failure)?
            .check()
            .map_err(|cause| error("X11 window lifecycle subscription", cause))
        })();
        if let Err(failure) = prepare {
            if picture_created {
                let _ = conn.render_free_picture(picture);
            }
            if named {
                let _ = conn.free_pixmap(pixmap);
            }
            if redirected {
                let _ = conn.composite_unredirect_window(id, Redirect::AUTOMATIC);
            }
            let _ = conn.flush();
            return Err(failure);
        }
        self.window_capture = Some(WindowCapture {
            id,
            size,
            pixmap,
            picture,
            redirected,
        });
        Ok(picture)
    }

    pub(super) fn read_window(&mut self, key: WindowIdentity, rgb: &mut [u8]) -> Result<(), BackendError> {
        let id = u32::try_from(key.handle).map_err(|_| BackendError("Invalid X11 window identity".into()))?;
        if self.destroyed_window == Some(id) {
            return Err(BackendError("Selected window was destroyed".into()));
        }
        let atoms = self
            .window_atoms()
            .ok_or_else(|| BackendError("X11 window properties unavailable".into()))?;
        let failure = |cause| error("X11 window capture", cause);
        let attributes = self.connection.get_window_attributes(id).map_err(failure)?;
        let geometry = self.connection.get_geometry(id).map_err(failure)?;
        let pid = self
            .connection
            .get_property(false, id, atoms._NET_WM_PID, AtomEnum::CARDINAL, 0, 1)
            .map_err(failure)?;
        let attributes = attributes
            .reply()
            .map_err(|cause| error("Selected window unavailable", cause))?;
        let geometry = geometry
            .reply()
            .map_err(|cause| error("Window geometry unavailable", cause))?;
        let pid = pid
            .reply()
            .map_err(|cause| error("Window owner unavailable", cause))?;
        if attributes.map_state != MapState::VIEWABLE
            || pid.value32().and_then(|mut values| values.next()) != Some(key.process)
        {
            self.release_window();
            return Err(BackendError("Selected window is not available".into()));
        }
        let source = self.prepare_window(id, attributes.visual, (geometry.width, geometry.height))?;
        let (width, height) = (self.layout.width, self.layout.height);
        let composite = self
            .connection
            .render_composite(
                PictOp::SRC,
                source,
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
            .map_err(failure)?;
        let image = self
            .connection
            .get_image(ImageFormat::Z_PIXMAP, self.target, 0, 0, width, height, u32::MAX)
            .map_err(failure)?
            .reply()
            .map_err(|cause| error("Reduced window readback", cause))?;
        composite
            .check()
            .map_err(|cause| error("XRender window composite", cause))?;
        self.layout.convert(&image.data, rgb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use screenglow_core::engine::backend::CAPTURE_BYTES;
    use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};

    #[test]
    #[ignore = "opens two small synthetic windows on the selected X11 display"]
    fn composite_ignores_an_overlapping_window_and_releases_destroyed_target() {
        let mut capture = X11Display::open().expect("X11 capture");
        let (client, screen) = x11rb::connect(None).expect("fixture connection");
        let screen = &client.setup().roots[screen];
        let atoms = capture.window_atoms().expect("EWMH atoms");
        let color = |pixel| {
            let id = client.generate_id().expect("window ID");
            client
                .create_window(
                    screen.root_depth,
                    id,
                    screen.root,
                    80,
                    80,
                    224,
                    132,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    screen.root_visual,
                    &CreateWindowAux::new()
                        .background_pixel(pixel)
                        .override_redirect(1),
                )
                .expect("create window command")
                .check()
                .expect("create window");
            client
                .change_property(
                    x11rb::protocol::xproto::PropMode::REPLACE,
                    id,
                    atoms._NET_WM_PID,
                    AtomEnum::CARDINAL,
                    32,
                    1,
                    &std::process::id().to_ne_bytes(),
                )
                .expect("owner command")
                .check()
                .expect("owner property");
            client
                .map_window(id)
                .expect("map command")
                .check()
                .expect("map window");
            id
        };
        let red = color(0xff_00_00);
        let mut rgb = vec![0; CAPTURE_BYTES];
        let key = WindowIdentity {
            handle: u64::from(red),
            process: std::process::id(),
        };
        capture.read_window(key, &mut rgb).expect("first window frame");
        let blue = color(0x00_00_ff);
        let start = std::time::Instant::now();
        for _ in 0..30 {
            capture.read_window(key, &mut rgb).expect("occluded window frame");
            let center = 3 * (128 * 36 + 64);
            assert_eq!(&rgb[center..center + 3], &[255, 0, 0]);
        }
        println!(
            "30 reduced occluded frames: {:.3} ms total",
            start.elapsed().as_secs_f64() * 1000.0
        );
        client
            .destroy_window(red)
            .expect("destroy command")
            .check()
            .expect("destroy target");
        assert!(capture.read_window(key, &mut rgb).is_err());
        client.destroy_window(blue).expect("destroy occluder");
    }
}
