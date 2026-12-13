//! Process CPU time and resident memory from procfs.

use screenglow_core::engine::backend::ResourceUsage;

/// CPU seconds (user + system, all threads) and RSS of this process.
pub fn resource_usage() -> Option<ResourceUsage> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // Fields after the parenthesized command name; utime and stime are fields 14 and 15.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    let ticks = rustix::param::clock_ticks_per_second().max(1);
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let resident: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    let page = u64::try_from(rustix::param::page_size()).ok()?;
    Some(ResourceUsage {
        cpu_seconds: (utime + stime) as f64 / ticks as f64,
        rss_mib: (resident * page) as f64 / 1_048_576.0,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_procfs() {
        let usage = super::resource_usage().expect("procfs is available on Linux");
        assert!(usage.rss_mib > 0.0);
        assert!(usage.cpu_seconds >= 0.0);
    }
}
