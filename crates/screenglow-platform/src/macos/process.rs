//! Process CPU time and resident memory.
#![expect(unsafe_code, reason = "process counters write to fixed-size stack values")]

use screenglow_core::engine::backend::ResourceUsage;

/// CPU seconds (user + system, all threads) and resident memory of this process.
pub fn resource_usage() -> Option<ResourceUsage> {
    // SAFETY: an all-zero value is valid for both plain C structures, and each call writes at most the
    // size it is given.
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &raw mut usage) != 0 {
            return None;
        }
        let mut task: libc::proc_taskinfo = std::mem::zeroed();
        let size = libc::c_int::try_from(size_of_val(&task)).ok()?;
        let written = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            (&raw mut task).cast(),
            size,
        );
        let seconds = |time: libc::timeval| time.tv_sec as f64 + f64::from(time.tv_usec) / 1e6;
        (written == size).then_some(ResourceUsage {
            cpu_seconds: seconds(usage.ru_utime) + seconds(usage.ru_stime),
            rss_mib: task.pti_resident_size as f64 / 1_048_576.0,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_counters_of_this_process() {
        let usage = super::resource_usage().expect("always available on macOS");
        assert!(usage.rss_mib > 0.0 && usage.cpu_seconds >= 0.0);
    }
}
