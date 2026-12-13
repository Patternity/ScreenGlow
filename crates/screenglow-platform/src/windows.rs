//! Native Windows desktop capture, system playback monitoring and process metrics.
mod audio;
mod display;

pub use audio::WasapiMonitor;
pub use display::DxgiDisplay;

use screenglow_core::engine::backend::ResourceUsage;

/// Reports process CPU time and current working set.
#[expect(
    unsafe_code,
    reason = "Win32 process counters write to fixed-size stack values"
)]
pub fn resource_usage() -> Option<ResourceUsage> {
    use ::windows::Win32::Foundation::FILETIME;
    use ::windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use ::windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    let mut memory = PROCESS_MEMORY_COUNTERS::default();
    let size = u32::try_from(std::mem::size_of_val(&memory)).ok()?;
    memory.cb = size;
    // SAFETY: the pseudo handle refers to this process and each output is writable.
    unsafe {
        let process = GetCurrentProcess();
        GetProcessTimes(
            process,
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
        .ok()?;
        GetProcessMemoryInfo(process, &raw mut memory, size).ok()?;
    }
    let seconds = |value: FILETIME| {
        f64::from(value.dwHighDateTime) * (4_294_967_296.0 / 10_000_000.0)
            + f64::from(value.dwLowDateTime) / 10_000_000.0
    };
    Some(ResourceUsage {
        cpu_seconds: seconds(kernel) + seconds(user),
        rss_mib: f64::from(u32::try_from(memory.WorkingSetSize / 1024).ok()?) / 1024.0,
    })
}
