//! Free space and writability checks made before downloading and before replacing files.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

/// Bytes available to this user on the file system holding `path` (the closest existing
/// ancestor is queried when `path` does not exist yet).
pub fn available_space(path: &Path) -> io::Result<u64> {
    let existing = path
        .ancestors()
        .find(|ancestor| ancestor.exists())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no existing ancestor"))?;
    query(existing)
}

#[cfg(unix)]
fn query(path: &Path) -> io::Result<u64> {
    let stats = rustix::fs::statvfs(path)?;
    Ok(stats.f_bavail.saturating_mul(stats.f_frsize.max(1)))
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "queries the free space of a volume")]
fn query(path: &Path) -> io::Result<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;

    let mut available = 0_u64;
    // SAFETY: a valid wide path and one out pointer; the other outputs are not requested.
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(path.as_os_str()),
            Some(&raw mut available),
            None,
            None,
        )
    }
    .map_err(io::Error::other)?;
    Ok(available)
}

#[cfg(not(any(unix, windows)))]
fn query(_path: &Path) -> io::Result<u64> {
    Ok(u64::MAX)
}

/// Whether new files can be created in `directory` (tested with a temporary probe file).
pub fn writable(directory: &Path) -> bool {
    let probe = directory.join(format!(".screenglow-update-probe-{}", std::process::id()));
    let created = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|mut file| file.write_all(b"probe"));
    let _ = fs::remove_file(&probe);
    created.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_space_and_writability() {
        let directory = std::env::temp_dir();
        assert!(available_space(&directory.join("not-yet").join("created")).expect("space") > 0);
        assert!(writable(&directory));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let locked = directory.join(format!("screenglow-readonly-{}", std::process::id()));
            fs::create_dir_all(&locked).expect("directory");
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).expect("read-only");
            let root = fs::metadata("/proc/self").is_ok_and(|metadata| {
                use std::os::unix::fs::MetadataExt as _;
                metadata.uid() == 0
            });
            assert!(root || !writable(&locked));
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("restore");
            let _ = fs::remove_dir_all(&locked);
        }
    }
}
