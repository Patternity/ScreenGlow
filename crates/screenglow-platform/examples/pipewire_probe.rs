//! Read-only PipeWire check: follows the default output and reads its monitor for 5 s.
//!
//! Prints the sink name, status, block count and peak RMS. Playback is not affected.

#[cfg(target_os = "linux")]
mod linux {
    use std::time::{Duration, Instant};

    use screenglow_core::engine::backend::AudioMonitor;
    use screenglow_platform::linux::PipeWireMonitor;

    pub(super) fn main() -> Result<(), Box<dyn std::error::Error>> {
        let mut monitor = PipeWireMonitor::new();
        monitor.start()?;
        let started = Instant::now();
        let (mut blocks, mut loudest) = (0_usize, 0.0_f64);
        while started.elapsed() < Duration::from_secs(5) {
            for block in monitor.read(&mut |_| true)? {
                blocks += 1;
                loudest = loudest.max(block.rms);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        println!(
            "sink={:?} status={:?} generation={} blocks={blocks} ({:.0}/s) max_rms={loudest:.4}",
            monitor.sink().map(str::len),
            monitor.status(),
            monitor.generation(),
            blocks as f64 / 5.0
        );
        monitor.stop();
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
