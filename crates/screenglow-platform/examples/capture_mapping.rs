//! Measures where the production X11 capture samples the display (sampling audit).
//!
//! Paints every display column (then every row) of the root window with a unique, channel-
//! linear code, captures the 128×72 frame through the production `X11Display`, and decodes
//! which display position each capture pixel read. Bilinear blends of neighboring codes
//! decode to fractional positions. Prints one CSV line per axis:
//!
//! `axis,display,capture,max_error_px,mean_error_px,first,last` where errors compare the
//! measured position with the block center `(i + 0.5) · display / capture`.
//!
//! It paints the whole screen, so it refuses to run unless `SCREENGLOW_ALLOW_ROOT_PAINT=1`.
//! Run it only on a private Xvfb: `Xvfb :98 -screen 0 3440x1440x24`.

#[cfg(target_os = "linux")]
mod linux {
    use screenglow_core::engine::backend::{CAPTURE_HEIGHT, CAPTURE_WIDTH, DisplayBackend as _};
    use screenglow_platform::linux::X11Display;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ChangeGCAux, ConnectionExt as _, CreateGCAux, ImageFormat, Rectangle};

    type Error = Box<dyn std::error::Error>;

    /// Channel-linear code of display position `p`: fine (two phase-shifted 256 cycles) and
    /// coarse (32-pixel steps), so a bilinear blend of neighbors stays decodable.
    fn code(p: usize) -> [u8; 3] {
        let byte = |value: usize| u8::try_from(value).expect("display positions stay below 8192");
        [byte(p % 256), byte((p + 128) % 256), byte(p / 32)]
    }

    fn decode(rgb: [u8; 3]) -> f64 {
        let coarse = f64::from(rgb[2]) * 32.0 + 16.0;
        let (fine, shift) = if (32..224).contains(&rgb[0]) {
            (f64::from(rgb[0]), 0.0)
        } else {
            (f64::from(rgb[1]), 128.0)
        };
        let cycle = ((coarse + shift - fine) / 256.0).round();
        cycle * 256.0 + fine - shift
    }

    fn paint(connection: &impl Connection, root: u32, size: (u16, u16), vertical: bool) -> Result<(), Error> {
        let gc = connection.generate_id()?;
        connection.create_gc(gc, root, &CreateGCAux::new())?;
        let count = if vertical { size.1 } else { size.0 };
        for p in 0..count {
            let [r, g, b] = code(usize::from(p));
            let pixel = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
            connection.change_gc(gc, &ChangeGCAux::new().foreground(pixel))?;
            #[expect(clippy::cast_possible_wrap, reason = "screen coordinates fit i16")]
            let rectangle = if vertical {
                Rectangle {
                    x: 0,
                    y: p as i16,
                    width: size.0,
                    height: 1,
                }
            } else {
                Rectangle {
                    x: p as i16,
                    y: 0,
                    width: 1,
                    height: size.1,
                }
            };
            connection.poly_fill_rectangle(root, gc, &[rectangle])?;
        }
        connection.free_gc(gc)?;
        connection
            .get_image(ImageFormat::Z_PIXMAP, root, 0, 0, 1, 1, u32::MAX)?
            .reply()?;
        Ok(())
    }

    pub(super) fn main() -> Result<(), Error> {
        if std::env::var("SCREENGLOW_ALLOW_ROOT_PAINT").as_deref() != Ok("1") {
            return Err(
                "this paints the whole screen; set SCREENGLOW_ALLOW_ROOT_PAINT=1 on a private display".into(),
            );
        }
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let size = (
            connection.setup().roots[screen].width_in_pixels,
            connection.setup().roots[screen].height_in_pixels,
        );
        let mut display = X11Display::open()?;
        let output = display.outputs()?.into_iter().next().ok_or("no output")?;
        let mut frame = vec![0_u8; CAPTURE_WIDTH * CAPTURE_HEIGHT * 3];
        for vertical in [false, true] {
            paint(&connection, root, size, vertical)?;
            display.capture(&output, &mut frame)?;
            let (count, length) = if vertical {
                (CAPTURE_HEIGHT, f64::from(output.height))
            } else {
                (CAPTURE_WIDTH, f64::from(output.width))
            };
            let mut max_error: f64 = 0.0;
            let mut mean_error = 0.0;
            let mut measured = Vec::with_capacity(count);
            for i in 0..count {
                let (x, y) = if vertical {
                    (CAPTURE_WIDTH / 2, i)
                } else {
                    (i, CAPTURE_HEIGHT / 2)
                };
                let offset = (y * CAPTURE_WIDTH + x) * 3;
                // The code of pixel p describes its center p + 0.5.
                let position = decode([frame[offset], frame[offset + 1], frame[offset + 2]]) + 0.5;
                let expected = (i as f64 + 0.5) * length / count as f64;
                let error = position - expected;
                max_error = max_error.max(error.abs());
                mean_error += error / count as f64;
                measured.push(position);
            }
            println!(
                "{},{}x{},{},{max_error:.3},{mean_error:.4},{:.3},{:.3}",
                if vertical { "vertical" } else { "horizontal" },
                output.width,
                output.height,
                count,
                measured[0],
                measured[count - 1]
            );
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This example requires Linux.");
}
