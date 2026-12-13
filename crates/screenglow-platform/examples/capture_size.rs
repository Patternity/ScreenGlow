//! Capture-size experiment: 128×72 versus 256×144 versus 512×288 through the real XRender
//! reduction, the production sampler and the production Physical projection taps.
//!
//! `capture_size quality OUT_DIR` paints full-resolution synthetic scenes on the root window
//! and captures them at each size. It refuses to run unless `SCREENGLOW_ALLOW_ROOT_PAINT=1`,
//! because it draws over the whole screen: use it on a private Xvfb display only.
//!
//! `capture_size timing OUT_DIR [OUTPUT] [COUNT]` only measures capture/readback and sampling
//! cost at each size on the current display (any display; no pixels are stored).
//!
//! Two sampling variants keep capture size and sampling density apart: "native" samples the
//! larger frame with the production stride of two (4× and 16× the samples), "box" averages
//! the larger frame back to 128×72 on the CPU first (the production sample count, but from a
//! finer reduction).
#![cfg_attr(
    target_os = "linux",
    expect(
        unsafe_code,
        reason = "a counting global allocator measures allocations; it only delegates to System"
    )
)]
#![cfg_attr(
    target_os = "linux",
    expect(clippy::print_stdout, reason = "an experiment tool reporting to stdout")
)]

#[cfg(target_os = "linux")]
mod linux {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::fmt::Write as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use screenglow_core::color::Rgb;
    use screenglow_core::engine::backend::{DisplayBackend, Output};
    use screenglow_core::enhance::enhance_palette;
    use screenglow_core::geometry::Zone;
    use screenglow_core::model::Screen;
    use screenglow_core::projection::{Sample, bake_physical};
    use screenglow_core::sampling::{AccentStats, Sampler};
    use screenglow_platform::linux::X11Display;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, CreateGCAux, ImageFormat};

    type Error = Box<dyn std::error::Error>;

    pub(super) struct Counting;

    pub(super) static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
    pub(super) static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

    // SAFETY: every method forwards unchanged to `System`; the counters are plain atomics.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
            // SAFETY: the caller's layout requirements pass through to `System`.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            // SAFETY: `pointer` was allocated by `System` with this layout.
            unsafe { System.dealloc(pointer, layout) }
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            ALLOCATED.fetch_add(size, Ordering::Relaxed);
            // SAFETY: `pointer` came from `System` with `layout`.
            unsafe { System.realloc(pointer, layout, size) }
        }
    }

    const SIZES: [(u16, u16); 3] = [(128, 72), (256, 144), (512, 288)];
    const RED: [u8; 3] = [242, 22, 24];

    /// One synthetic scene: background plus rectangles in full-resolution pixels.
    struct Scene {
        name: String,
        background: [u8; 3],
        boxes: Vec<(f64, f64, f64, f64, [u8; 3])>,
    }

    /// Scenes as fractions of the screen: x, y, width, height and color of each object.
    fn scenes(width: f64, height: f64) -> Vec<Scene> {
        let (cell_x, cell_y) = (width / 128.0, height / 72.0);
        let mut scenes = Vec::new();
        for pixels in [12.0, 24.0, 48.0, 96.0] {
            for (alignment, column, row) in [("aligned", 64.0, 36.0), ("offset", 65.0, 37.0)] {
                // Centered on a 128×72 pixel the stride-two sampler reads (even column and
                // row), or on its unread neighbor.
                let cx = (column + 0.5) * cell_x;
                let cy = (row + 0.5) * cell_y;
                scenes.push(Scene {
                    name: format!("gray+red {pixels}px {alignment}"),
                    background: [144; 3],
                    boxes: vec![(cx - pixels / 2.0, cy - pixels / 2.0, pixels, pixels, RED)],
                });
            }
        }
        let red = width * 0.02;
        scenes.push(Scene {
            name: "white+red 2%".into(),
            background: [245; 3],
            boxes: vec![(width / 2.0 - red / 2.0, height / 2.0 - red / 2.0, red, red, RED)],
        });
        let light = 24.0;
        scenes.push(Scene {
            name: "black+lights 24px".into(),
            background: [10; 3],
            boxes: vec![
                (width * 0.30, height * 0.45, light, light, [250, 140, 27]),
                (width * 0.62, height * 0.55, light, light, [47, 168, 255]),
            ],
        });
        scenes.push(Scene {
            name: "neutral gray".into(),
            background: [150; 3],
            boxes: vec![(width * 0.4, height * 0.4, width * 0.2, height * 0.2, [200; 3])],
        });
        scenes
    }

    /// Paints a scene on the root window with solid rectangles.
    fn paint(connection: &impl Connection, root: u32, size: (u16, u16), scene: &Scene) -> Result<(), Error> {
        let gc = connection.generate_id()?;
        let pixel = |c: [u8; 3]| (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2]);
        connection.create_gc(gc, root, &CreateGCAux::new().foreground(pixel(scene.background)))?;
        connection.poly_fill_rectangle(
            root,
            gc,
            &[x11rb::protocol::xproto::Rectangle {
                x: 0,
                y: 0,
                width: size.0,
                height: size.1,
            }],
        )?;
        for &(x, y, w, h, color) in &scene.boxes {
            connection.change_gc(
                gc,
                &x11rb::protocol::xproto::ChangeGCAux::new().foreground(pixel(color)),
            )?;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "small positive screen coordinates"
            )]
            let rectangle = x11rb::protocol::xproto::Rectangle {
                x: x.round() as i16,
                y: y.round() as i16,
                width: w.round().max(1.0) as u16,
                height: h.round().max(1.0) as u16,
            };
            connection.poly_fill_rectangle(root, gc, &[rectangle])?;
        }
        connection.free_gc(gc)?;
        // A round trip ensures the drawing is done before the capture.
        connection
            .get_image(ImageFormat::Z_PIXMAP, root, 0, 0, 1, 1, u32::MAX)?
            .reply()?;
        Ok(())
    }

    /// Area average of an RGB888 frame down to 128×72.
    fn box_to_base(frame: &[u8], width: usize, height: usize) -> Vec<u8> {
        let (fx, fy) = (width / 128, height / 72);
        let mut out = vec![0_u8; 128 * 72 * 3];
        for y in 0..72 {
            for x in 0..128 {
                let mut sum = [0_u32; 3];
                for dy in 0..fy {
                    for dx in 0..fx {
                        let at = ((y * fy + dy) * width + x * fx + dx) * 3;
                        for c in 0..3 {
                            sum[c] += u32::from(frame[at + c]);
                        }
                    }
                }
                let count = u32::try_from(fx * fy).unwrap_or(1);
                for c in 0..3 {
                    out[(y * 128 + x) * 3 + c] =
                        u8::try_from((sum[c] + count / 2) / count).unwrap_or(u8::MAX);
                }
            }
        }
        out
    }

    /// The research's nine Physical projection taps on a fixed display.
    fn taps() -> [Sample; 9] {
        let mut screen = Screen::new("synthetic", 0.0, 0.0, 2.0);
        screen.z = 1.3;
        screen.aspect = 16.0 / 9.0;
        std::array::from_fn(|i| {
            let z = 1.3 + (1.0 - (i / 3) as f64) * 0.34;
            let point = Zone {
                index: i,
                x: (i % 3) as f64 - 1.0,
                y: 1.0,
                z,
                image_y: None,
            };
            bake_physical(&screen, &screen.axes(), &point, z, 1.0, 0.0, 9)
        })
    }

    fn saturation(color: Rgb) -> f64 {
        let high = color[0].max(color[1]).max(color[2]);
        let low = color[0].min(color[1]).min(color[2]);
        if high <= 0.0 { 0.0 } else { (high - low) / high }
    }

    fn hex(color: Rgb) -> String {
        let byte = screenglow_core::numeric::channel_u8;
        format!(
            "#{:02X}{:02X}{:02X}",
            byte(color[0]),
            byte(color[1]),
            byte(color[2])
        )
    }

    /// Center tap color (natural, vibrance 1), mean tap saturation and center-third accent
    /// coverage of a frame.
    fn evaluate(
        sampler: &mut Sampler,
        frame: &[u8],
        width: usize,
        height: usize,
        taps: &[Sample; 9],
    ) -> (Rgb, Rgb, f64, f64) {
        let mut accents = AccentStats::default();
        let data = sampler.sample_with_accents(frame, width, height, &mut accents);
        let natural = data.palette();
        let mut vivid = natural.clone();
        enhance_palette(&mut vivid, &accents, 1.0);
        let center = taps[4].read(&natural);
        let center_vivid = taps[4].read(&vivid);
        let mean_saturation = taps.iter().map(|tap| saturation(tap.read(&natural))).sum::<f64>() / 9.0;
        let region = accents.whole[1];
        let coverage = if region.count == 0 {
            0.0
        } else {
            region.support / f64::from(region.count)
        };
        (center, center_vivid, mean_saturation, coverage)
    }

    fn percentile(values: &mut [f64], fraction: f64) -> f64 {
        values.sort_by(f64::total_cmp);
        let index = screenglow_core::numeric::index_from_f64((values.len() as f64 * fraction).ceil())
            .clamp(1, values.len())
            - 1;
        values[index]
    }

    fn output_named(display: &mut X11Display, name: Option<&str>) -> Result<Output, Error> {
        let outputs = display.outputs()?;
        let found = match name {
            Some(name) => outputs.into_iter().find(|output| output.name == name),
            None => outputs.into_iter().next(),
        };
        Ok(found.ok_or("output not found")?)
    }

    fn timing(directory: &std::path::Path, name: Option<&str>, count: usize) -> Result<(), Error> {
        let mut csv = String::from(
            "size,rgb_bytes,capture_median_ms,capture_p95_ms,sample_median_ms,sample_p95_ms,accent_sample_median_ms,max_rate_hz,allocations_per_capture,allocated_bytes_per_capture\n",
        );
        for (width, height) in SIZES {
            let mut display = X11Display::open_with_size(width, height)?;
            let output = output_named(&mut display, name)?;
            let (w, h) = (usize::from(width), usize::from(height));
            let mut frame = vec![0_u8; w * h * 3];
            let mut sampler = Sampler::new();
            let mut accents = AccentStats::default();
            for _ in 0..10 {
                display.capture(&output, &mut frame)?;
            }
            let (mut capture, mut sample, mut accent) = (Vec::new(), Vec::new(), Vec::new());
            let allocations = ALLOCATIONS.load(Ordering::Relaxed);
            let allocated = ALLOCATED.load(Ordering::Relaxed);
            for _ in 0..count {
                let started = Instant::now();
                display.capture(&output, &mut frame)?;
                capture.push(started.elapsed().as_secs_f64() * 1000.0);
                let started = Instant::now();
                std::hint::black_box(sampler.sample(&frame, w, h));
                sample.push(started.elapsed().as_secs_f64() * 1000.0);
                let started = Instant::now();
                std::hint::black_box(sampler.sample_with_accents(&frame, w, h, &mut accents));
                accent.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            let per = |total: usize| total as f64 / count as f64;
            let allocation_count = per(ALLOCATIONS.load(Ordering::Relaxed) - allocations);
            let allocation_bytes = per(ALLOCATED.load(Ordering::Relaxed) - allocated);
            let capture_median = percentile(&mut capture, 0.5);
            writeln!(
                csv,
                "{width}x{height},{},{capture_median:.3},{:.3},{:.4},{:.4},{:.4},{:.0},{allocation_count:.1},{allocation_bytes:.0}",
                w * h * 3,
                percentile(&mut capture, 0.95),
                percentile(&mut sample, 0.5),
                percentile(&mut sample, 0.95),
                percentile(&mut accent, 0.5),
                1000.0 / capture_median.max(1e-6),
            )?;
        }
        print!("{csv}");
        std::fs::write(directory.join("timing.csv"), csv)?;
        Ok(())
    }

    fn quality(directory: &std::path::Path) -> Result<(), Error> {
        if std::env::var("SCREENGLOW_ALLOW_ROOT_PAINT").as_deref() != Ok("1") {
            return Err("quality mode paints the whole screen; set SCREENGLOW_ALLOW_ROOT_PAINT=1 on a private display".into());
        }
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let full = (
            connection.setup().roots[screen].width_in_pixels,
            connection.setup().roots[screen].height_in_pixels,
        );
        let taps = taps();
        let mut displays: Vec<(u16, u16, X11Display, Output)> = Vec::new();
        for (width, height) in SIZES {
            let mut display = X11Display::open_with_size(width, height)?;
            let output = output_named(&mut display, None)?;
            displays.push((width, height, display, output));
        }
        let mut sampler = Sampler::new();
        let mut csv = String::from(
            "scene,size,variant,center_natural,center_saturation,center_vivid,center_vivid_saturation,mean_tap_saturation,center_third_accent_coverage\n",
        );
        for scene in scenes(f64::from(full.0), f64::from(full.1)) {
            paint(&connection, root, full, &scene)?;
            for (width, height, display, output) in &mut displays {
                let (w, h) = (usize::from(*width), usize::from(*height));
                let mut frame = vec![0_u8; w * h * 3];
                display.capture(output, &mut frame)?;
                let mut variants = vec![("native", frame.clone(), w, h)];
                if w != 128 {
                    variants.push(("box", box_to_base(&frame, w, h), 128, 72));
                }
                for (variant, pixels, vw, vh) in variants {
                    let (natural, vivid, mean, coverage) = evaluate(&mut sampler, &pixels, vw, vh, &taps);
                    writeln!(
                        csv,
                        "{},{width}x{height},{variant},{},{:.3},{},{:.3},{mean:.3},{coverage:.4}",
                        scene.name,
                        hex(natural),
                        saturation(natural),
                        hex(vivid),
                        saturation(vivid),
                    )?;
                }
            }
        }
        print!("{csv}");
        std::fs::write(directory.join("quality.csv"), csv)?;
        Ok(())
    }

    pub(super) fn main() -> Result<(), Error> {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let directory = std::path::PathBuf::from(
            arguments
                .get(1)
                .ok_or("usage: capture_size quality|timing OUT_DIR")?,
        );
        std::fs::create_dir_all(&directory)?;
        match arguments.first().map(String::as_str) {
            Some("quality") => quality(&directory),
            Some("timing") => {
                let name = arguments.get(2).map(String::as_str).filter(|name| *name != "-");
                let count = arguments.get(3).map_or(Ok(120), |value| value.parse())?;
                timing(&directory, name, count)
            }
            _ => Err("usage: capture_size quality|timing OUT_DIR [OUTPUT] [COUNT]".into()),
        }
    }
}

#[cfg(target_os = "linux")]
#[global_allocator]
static GLOBAL: linux::Counting = linux::Counting;

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This example requires Linux.");
}
