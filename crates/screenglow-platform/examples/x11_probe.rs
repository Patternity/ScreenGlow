//! Read-only X11 check: lists RandR outputs and captures each once into PPM files.
//!
//! Usage: `cargo run --release -p screenglow-platform --example x11_probe -- <output dir>`.
//! Nothing is drawn on screen; capture composites into a private offscreen pixmap.

#[cfg(target_os = "linux")]
mod linux {
    use std::io::Write;
    use std::time::Instant;

    use screenglow_core::engine::backend::{CAPTURE_BYTES, CAPTURE_HEIGHT, CAPTURE_WIDTH, DisplayBackend};
    use screenglow_platform::linux::X11Display;

    pub(super) fn main() -> Result<(), Box<dyn std::error::Error>> {
        let directory = std::env::args().nth(1).ok_or("missing output directory")?;
        let mut display = X11Display::open()?;
        let outputs = display.outputs()?;
        let mut rgb = vec![0_u8; CAPTURE_BYTES];
        let mut stdout = std::io::stdout().lock();
        for output in &outputs {
            writeln!(
                stdout,
                "{} {}x{}{:+}{:+} mode {} @ {} Hz",
                output.name, output.width, output.height, output.x, output.y, output.mode, output.hz
            )?;
            if directory == "--list-only" {
                continue;
            }
            display.capture(output, &mut rgb)?;
            let started = Instant::now();
            let rounds = 100;
            for _ in 0..rounds {
                display.capture(output, &mut rgb)?;
            }
            writeln!(
                stdout,
                "  capture {:.3} ms median-free mean over {rounds}",
                started.elapsed().as_secs_f64() * 1000.0 / f64::from(rounds)
            )?;
            let path = std::path::Path::new(&directory).join(format!("{}.ppm", output.name));
            let mut file = std::fs::File::create(path)?;
            write!(file, "P6\n{CAPTURE_WIDTH} {CAPTURE_HEIGHT}\n255\n")?;
            file.write_all(&rgb)?;
        }
        writeln!(stdout, "cursor {:?}", display.cursor())?;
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
