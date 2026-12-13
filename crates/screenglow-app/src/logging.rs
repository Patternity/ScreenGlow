//! Diagnostic logging to stderr and a bounded, rotating file in the user's state directory.
//!
//! Only engine and device diagnostics are logged: never captured pixels, audio samples or
//! clipboard contents. The file is rotated at [`MAX_BYTES`] and at most [`KEEP`] old files
//! are kept, so the log never grows without bound.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::MakeWriter;

/// Size at which the current log file is rotated.
pub(crate) const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// Rotated files kept next to the current one (`.1` is the newest).
pub(crate) const KEEP: usize = 2;
/// Name of the current log file.
pub(crate) const FILE_NAME: &str = "screenglow.log";

/// The log directory: `<config root>/screenglow-rs/logs` for an explicit root, otherwise
/// `%LOCALAPPDATA%\screenglow-rs\logs` on Windows and `$XDG_STATE_HOME/screenglow-rs/logs`
/// (or `~/.local/state/…`) on Linux.
pub(crate) fn directory(config_root: Option<&Path>) -> PathBuf {
    if let Some(root) = config_root {
        return root.join("screenglow-rs").join("logs");
    }
    let from_env = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        from_env("LOCALAPPDATA").unwrap_or_else(std::env::temp_dir)
    } else {
        from_env("XDG_STATE_HOME")
            .or_else(|| from_env("HOME").map(|home| home.join(".local").join("state")))
            .unwrap_or_else(std::env::temp_dir)
    };
    base.join("screenglow-rs").join("logs")
}

#[derive(Debug)]
struct State {
    file: Option<File>,
    written: u64,
}

/// A size-bounded log file shared by every tracing event.
#[derive(Debug)]
pub(crate) struct RotatingFile {
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
    state: Mutex<State>,
}

impl RotatingFile {
    /// Opens (appending to) `directory/screenglow.log`, creating the directory.
    pub(crate) fn open(directory: &Path, max_bytes: u64, keep: usize) -> io::Result<Arc<Self>> {
        fs::create_dir_all(directory)?;
        let path = directory.join(FILE_NAME);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata().map_or(0, |metadata| metadata.len());
        Ok(Arc::new(Self {
            path,
            max_bytes,
            keep,
            state: Mutex::new(State {
                file: Some(file),
                written,
            }),
        }))
    }

    /// The current log file.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    fn rotated(&self, index: usize) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    fn rotate(&self, state: &mut State) -> io::Result<()> {
        state.file = None;
        if self.keep == 0 {
            let _removed = fs::remove_file(&self.path);
        } else {
            let _removed = fs::remove_file(self.rotated(self.keep));
            for index in (1..self.keep).rev() {
                let from = self.rotated(index);
                if from.exists() {
                    fs::rename(&from, self.rotated(index + 1))?;
                }
            }
            fs::rename(&self.path, self.rotated(1))?;
        }
        state.file = Some(
            OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&self.path)?,
        );
        state.written = 0;
        Ok(())
    }

    fn write_record(&self, bytes: &[u8]) -> io::Result<()> {
        let mut state = self.state.lock().expect("log state lock poisoned");
        if state.written + bytes.len() as u64 > self.max_bytes && state.written > 0 {
            self.rotate(&mut state)?;
        }
        if let Some(file) = state.file.as_mut() {
            file.write_all(bytes)?;
            state.written += bytes.len() as u64;
        }
        Ok(())
    }
}

/// One formatted event; written as a whole when dropped.
#[derive(Debug)]
pub(crate) struct Record<'a> {
    file: &'a RotatingFile,
    buffer: Vec<u8>,
}

impl Write for Record<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Record<'_> {
    fn drop(&mut self) {
        if !self.buffer.is_empty() {
            // Logging must never take the application down; a failed write is dropped.
            let _ignored = self.file.write_record(&self.buffer);
        }
    }
}

/// Shares one rotating file between tracing writers.
#[derive(Debug, Clone)]
pub(crate) struct FileWriter(pub(crate) Arc<RotatingFile>);

impl<'a> MakeWriter<'a> for FileWriter {
    type Writer = Record<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        Record {
            file: &self.0,
            buffer: Vec::with_capacity(256),
        }
    }
}

/// Installs the global subscriber: stderr always, plus the rotating file when it opens.
///
/// Returns the log file path, or `None` when the file could not be opened.
pub(crate) fn init(level: tracing::Level, config_root: Option<&Path>) -> Option<PathBuf> {
    use tracing_subscriber::fmt::writer::MakeWriterExt as _;
    let file = RotatingFile::open(&directory(config_root), MAX_BYTES, KEEP).ok();
    let path = file.as_ref().map(|file| file.path().to_owned());
    let ansi = std::io::IsTerminal::is_terminal(&std::io::stderr());
    match file {
        Some(file) => {
            let writer = std::io::stderr.and(FileWriter(file));
            tracing_subscriber::fmt()
                .with_max_level(level)
                .with_target(false)
                .with_ansi(false)
                .with_writer(writer)
                .init();
        }
        None => {
            tracing_subscriber::fmt()
                .with_max_level(level)
                .with_target(false)
                .with_ansi(ansi)
                .with_writer(std::io::stderr)
                .init();
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_bounds_the_total_size() {
        let directory = std::env::temp_dir().join(format!("screenglow-log-test-{}", std::process::id()));
        let _removed = fs::remove_dir_all(&directory);
        let file = RotatingFile::open(&directory, 1000, 2).expect("open");
        let writer = FileWriter(Arc::clone(&file));
        for line in 0..200 {
            let mut record = writer.make_writer();
            writeln!(record, "line {line:04} with some diagnostic text").expect("write");
        }
        let total: u64 = fs::read_dir(&directory)
            .expect("list")
            .map(|entry| entry.expect("entry").metadata().expect("metadata").len())
            .sum();
        let files = fs::read_dir(&directory).expect("list").count();
        assert_eq!(files, 3, "the current file and two rotated ones");
        assert!(total <= 3 * 1000, "{total} bytes");
        let current = fs::read_to_string(file.path()).expect("current");
        assert!(current.contains("line 0199"));
        let _removed = fs::remove_dir_all(&directory);
    }
}
