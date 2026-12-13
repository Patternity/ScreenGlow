//! Playback loopback of the PipeWire default output (never a microphone).
//!
//! `pw-metadata` reports the effective `default.audio.sink`; one `pw-record` captures that
//! sink's monitor as 16 kHz stereo S16 with no fallback to another node. Reads are
//! non-blocking, at most the newest ten 10 ms blocks are analyzed per read, and partial PCM
//! stays sample-aligned. A sink change restarts the recorder and bumps the generation, which
//! resets the shared audio envelope. This mirrors the reference's subprocess approach; the
//! PipeWire C library headers are not required at build time.

use std::io::{ErrorKind, Read};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use screenglow_core::audio::AudioBlock;
use screenglow_core::engine::backend::{AudioMonitor, BackendError};

/// Sample rate of the monitor stream.
const RATE: usize = 16_000;
/// Frames per 10 ms block.
const FRAMES: usize = RATE / 100;
/// Bytes per block of stereo S16.
const BLOCK_BYTES: usize = FRAMES * 2 * 2;
/// Most recent blocks analyzed per read.
const MAX_BLOCKS: usize = 10;
/// Largest single read from a pipe.
const READ_CHUNK: usize = 65_536;
/// Delay before restarting a failed recorder.
const RETRY_DELAY: Duration = Duration::from_secs(1);
/// Time a subprocess gets to exit after SIGTERM.
const TERMINATE_GRACE: Duration = Duration::from_millis(250);

/// Longest partial metadata line kept while waiting for its newline.
const METADATA_LIMIT: usize = 65_536;

const SINK_KEY: &str = "default.audio.sink";

/// Parses `pw-metadata -m` output and yields each effective default-sink change.
///
/// `None` means the default sink was removed.
pub fn default_sink_events(text: &str) -> Vec<Option<String>> {
    let update = format!("update: id:0 key:'{SINK_KEY}' value:'");
    let remove = format!("remove: id:0 key:'{SINK_KEY}'");
    let mut events = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(update.as_str()) {
            let Some((value, _)) = rest.rsplit_once("' type:'") else {
                continue;
            };
            let Ok(entry) = serde_json::from_str::<serde_json::Value>(value) else {
                continue;
            };
            if let Some(name) = entry.get("name").and_then(serde_json::Value::as_str) {
                events.push((!name.is_empty()).then(|| name.to_owned()));
            }
        } else if line == remove || line == "remove: id:0 all keys" {
            events.push(None);
        }
    }
    events
}

/// A child process whose stdout is read without blocking.
#[derive(Debug)]
struct Pipe {
    child: Child,
    stdout: ChildStdout,
}

impl Pipe {
    fn spawn(program: &str, arguments: &[&str]) -> std::io::Result<Self> {
        let mut child = Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("missing stdout pipe"))?;
        let flags = rustix::fs::fcntl_getfl(&stdout)?;
        rustix::fs::fcntl_setfl(&stdout, flags | rustix::fs::OFlags::NONBLOCK)?;
        Ok(Self { child, stdout })
    }

    /// `Ok(None)` when no data is available yet, `Ok(Some(empty))` at end of stream.
    fn read(&mut self, buffer: &mut Vec<u8>) -> std::io::Result<Option<usize>> {
        let start = buffer.len();
        buffer.resize(start + READ_CHUNK, 0);
        let result = self.stdout.read(&mut buffer[start..]);
        match result {
            Ok(count) => {
                buffer.truncate(start + count);
                Ok(Some(count))
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                buffer.truncate(start);
                Ok(None)
            }
            Err(error) => {
                buffer.truncate(start);
                Err(error)
            }
        }
    }

    fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// SIGTERM, a short grace period, then SIGKILL; always reaps the child.
    fn close(mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            if let Some(pid) = i32::try_from(self.child.id()).ok().and_then(Pid::from_raw) {
                let _terminated = kill_process(pid, Signal::TERM);
            }
            let deadline = Instant::now() + TERMINATE_GRACE;
            while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if matches!(self.child.try_wait(), Ok(None)) {
                let _killed = self.child.kill();
            }
        }
        let _reaped = self.child.wait();
    }
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Follows the default playback output and records its monitor.
///
/// Prefer [`AudioMonitor::stop`]. Dropping the monitor also terminates both subprocesses
/// (SIGTERM, then SIGKILL after 250 ms) so no recorder outlives the application.
#[derive(Debug)]
pub struct PipeWireMonitor {
    watcher: Option<Pipe>,
    recorder: Option<Pipe>,
    sink: Option<String>,
    metadata: Vec<u8>,
    pending: Vec<u8>,
    generation: u64,
    retry_at: Option<Instant>,
    enabled: bool,
    status: String,
}

impl PipeWireMonitor {
    /// A stopped monitor.
    pub fn new() -> Self {
        Self {
            watcher: None,
            recorder: None,
            sink: None,
            metadata: Vec::new(),
            pending: Vec::new(),
            generation: 0,
            retry_at: None,
            enabled: true,
            status: String::new(),
        }
    }

    fn refresh_status(&mut self) {
        let status = if self.sink.is_none() {
            "Waiting for a default playback output"
        } else if !self.enabled {
            "Playback route disabled"
        } else if self.recorder.is_none() {
            "Waiting for the playback monitor"
        } else {
            "Monitoring default playback output"
        };
        if self.status != status {
            status.clone_into(&mut self.status);
        }
    }

    fn update_sink(&mut self) -> Result<(), BackendError> {
        let Some(watcher) = self.watcher.as_mut() else {
            return Ok(());
        };
        let start = self.metadata.len();
        match watcher.read(&mut self.metadata) {
            Ok(Some(0)) => return Err(BackendError("PipeWire metadata monitor stopped".to_owned())),
            Ok(None) => return Ok(()),
            Ok(Some(_)) => {}
            Err(error) => return Err(BackendError(format!("PipeWire metadata monitor failed: {error}"))),
        }
        let Some(newline) = self.metadata[start..]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map(|position| start + position)
        else {
            if self.metadata.len() > METADATA_LIMIT {
                // A line this long is not metadata we understand; keep memory bounded.
                self.metadata.clear();
            }
            return Ok(());
        };
        let complete: Vec<u8> = self.metadata.drain(..=newline).collect();
        let mut sink = self.sink.clone();
        for event in default_sink_events(&String::from_utf8_lossy(&complete)) {
            sink = event;
        }
        if sink != self.sink {
            self.close_recorder();
            self.sink = sink;
            self.retry_at = None;
        }
        Ok(())
    }

    fn close_recorder(&mut self) {
        if let Some(recorder) = self.recorder.take() {
            recorder.close();
        }
        self.pending.clear();
        self.generation += 1;
    }

    fn start_recorder(&mut self, sink: &str) -> Result<(), BackendError> {
        let properties = "{ node.name = screenglow-audio-monitor stream.capture.sink = true node.dont-fallback = true node.dont-reconnect = true }";
        let rate = RATE.to_string();
        let recorder = Pipe::spawn(
            "pw-record",
            &[
                "--target",
                sink,
                "--latency",
                "10ms",
                "--rate",
                &rate,
                "--channels",
                "2",
                "--format",
                "s16",
                "-P",
                properties,
                "-",
            ],
        )
        .map_err(|error| BackendError(format!("Playback monitor unavailable: {error}")))?;
        self.recorder = Some(recorder);
        Ok(())
    }

    fn analyze_pending(&mut self) -> Vec<AudioBlock> {
        let end = self.pending.len() / BLOCK_BYTES * BLOCK_BYTES;
        // Drop old complete blocks after a stall while keeping sample alignment.
        let start = end.saturating_sub(MAX_BLOCKS * BLOCK_BYTES);
        let seconds = FRAMES as f64 / RATE as f64;
        let blocks = self.pending[start..end]
            .chunks_exact(BLOCK_BYTES)
            .map(|block| AudioBlock::from_s16le(block, seconds))
            .collect();
        self.pending.drain(..end);
        blocks
    }
}

impl AudioMonitor for PipeWireMonitor {
    fn start(&mut self) -> Result<(), BackendError> {
        if self.watcher.is_some() {
            return Ok(());
        }
        if !on_path("pw-record") {
            return Err(BackendError(
                "PipeWire loopback unavailable: pw-record not found".to_owned(),
            ));
        }
        let watcher = Pipe::spawn(
            "stdbuf",
            &["-oL", "pw-metadata", "-m", "-n", "default", "0", SINK_KEY],
        )
        .map_err(|error| BackendError(format!("PipeWire metadata monitor unavailable: {error}")))?;
        self.watcher = Some(watcher);
        self.refresh_status();
        Ok(())
    }

    fn read(
        &mut self,
        accepts: &mut dyn FnMut(Option<&str>) -> bool,
    ) -> Result<Vec<AudioBlock>, BackendError> {
        if self.watcher.is_none() {
            return Ok(Vec::new());
        }
        self.update_sink()?;
        self.enabled = accepts(self.sink.as_deref());
        if !self.enabled {
            if self.recorder.is_some() {
                self.close_recorder();
            }
            self.refresh_status();
            return Ok(Vec::new());
        }
        let due = self.retry_at.is_none_or(|retry| Instant::now() >= retry);
        if self.recorder.is_none()
            && due
            && let Some(sink) = self.sink.clone()
        {
            self.start_recorder(&sink)?;
        }
        self.refresh_status();
        let Some(recorder) = self.recorder.as_mut() else {
            return Ok(Vec::new());
        };
        let outcome = recorder.read(&mut self.pending);
        let exited = recorder.exited();
        match outcome {
            Ok(Some(0)) => {}
            Ok(None) if !exited => return Ok(Vec::new()),
            Ok(Some(_)) if !exited => return Ok(self.analyze_pending()),
            Ok(_) => {}
            Err(error) => return Err(BackendError(format!("Playback monitor unavailable: {error}"))),
        }
        self.close_recorder();
        self.retry_at = Some(Instant::now() + RETRY_DELAY);
        self.refresh_status();
        Ok(Vec::new())
    }

    fn sink(&self) -> Option<&str> {
        self.sink.as_deref()
    }

    fn status(&self) -> &str {
        &self.status
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn stop(&mut self) {
        if let Some(watcher) = self.watcher.take() {
            watcher.close();
        }
        self.close_recorder();
        self.sink = None;
        self.metadata.clear();
        self.retry_at = None;
        self.refresh_status();
    }
}

impl Default for PipeWireMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PipeWireMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Port of `SinkMetadataTests.test_only_effective_default_sink_changes_are_used`.
    #[test]
    fn test_only_effective_default_sink_changes_are_used() {
        let lines = [
            r#"Found "default" metadata 36"#,
            r#"update: id:0 key:'default.audio.sink' value:'{"name":"headset"}' type:'Spa:String:JSON'"#,
            r#"update: id:0 key:'default.configured.audio.sink' value:'{"name":"hdmi"}' type:'Spa:String:JSON'"#,
            r#"update: id:0 key:'default.audio.source' value:'{"name":"headset-mic"}' type:'Spa:String:JSON'"#,
            r#"update: id:0 key:'default.audio.sink' value:'{"name":0}' type:'Spa:String:JSON'"#,
            r#"update: id:0 key:'default.audio.sink' value:'{"name":"hdmi"}' type:'Spa:String:JSON'"#,
            "remove: id:0 key:'default.audio.sink'",
        ]
        .join("\n");
        assert_eq!(
            default_sink_events(&lines),
            vec![Some("headset".to_owned()), Some("hdmi".to_owned()), None]
        );
    }

    /// Port of `SinkMetadataTests.test_reset_all_default_metadata_clears_sink`.
    #[test]
    fn test_reset_all_default_metadata_clears_sink() {
        assert_eq!(default_sink_events("remove: id:0 all keys"), vec![None]);
    }

    #[test]
    fn pending_pcm_keeps_alignment_and_the_newest_ten_blocks() {
        let mut monitor = PipeWireMonitor::new();
        monitor.pending = vec![0; BLOCK_BYTES * 12 + 3];
        monitor.pending[BLOCK_BYTES * 11..BLOCK_BYTES * 12].fill(0x40);
        let blocks = monitor.analyze_pending();
        assert_eq!(blocks.len(), MAX_BLOCKS);
        assert!(blocks[MAX_BLOCKS - 1].rms > 0.0);
        assert_eq!(monitor.pending.len(), 3);
    }
}
