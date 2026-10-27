//! Lightweight file diagnostics for the OrchardStream client.
//!
//! A bundled macOS app launched by LaunchServices has no attached stderr, and
//! the WKWebView has no console that can be read over SSH. These helpers append
//! to `/tmp/orchard-app.log` so an end-to-end run can be inspected without
//! screen access.
//!
//! [`append`] used to open and write the file synchronously on whatever thread
//! called it, including Tokio worker threads. It now only hands the line to a
//! dedicated writer thread through a bounded queue, so a slow or unwritable
//! disk can never stall streaming.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};

/// Lines that may be waiting for the writer thread.
///
/// Full-queue policy: **drop the newest line**. Diagnostics are best effort and
/// a burst must never grow memory or block a caller; losing trace lines while
/// the disk is wedged is strictly better than losing frames.
const APP_LOG_CAPACITY: usize = 256;

struct LogWriter {
    tx: SyncSender<String>,
}

fn log_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/tmp/orchard-app.log")
    } else {
        std::env::temp_dir().join("orchard-app.log")
    }
}

/// The process-wide writer, started on first use.
fn writer() -> Option<&'static LogWriter> {
    static WRITER: OnceLock<Option<LogWriter>> = OnceLock::new();
    WRITER
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel(APP_LOG_CAPACITY);
            let path = log_path();
            // A plain OS thread rather than a Tokio task: `append` is called
            // from async code paths, and the log must keep working while the
            // runtime is shutting down.
            match std::thread::Builder::new()
                .name("orchard-app-log".to_string())
                .spawn(move || run_writer_to(rx, &path))
            {
                Ok(_) => Some(LogWriter { tx }),
                Err(error) => {
                    tracing::warn!(?error, "Failed to start the diagnostic log writer");
                    None
                }
            }
        })
        .as_ref()
}

/// Hands one line to the writer without blocking. Returns false when the line
/// was dropped because the queue is full or the writer has stopped.
fn enqueue(tx: &SyncSender<String>, line: String) -> bool {
    match tx.try_send(line) {
        Ok(()) => true,
        // Full queue (the documented drop policy) or a stopped writer: the
        // line is lost, but the caller is never blocked.
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
    }
}

/// Append one line to the client diagnostic log. Best effort: diagnostics must
/// never affect streaming.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn append(line: &str) {
    if let Some(writer) = writer() {
        // Dropped lines are intentional: see APP_LOG_CAPACITY.
        enqueue(&writer.tx, line.to_string());
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn append(_line: &str) {}

/// Drains queued lines into `path` until every sender is gone.
fn run_writer_to(rx: Receiver<String>, path: &Path) {
    let mut file: Option<std::fs::File> = None;
    for line in rx {
        if file.is_none() {
            file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok();
        }
        let Some(handle) = file.as_mut() else {
            continue;
        };
        if writeln!(handle, "{line}").is_err() {
            // Reopen on the next line: the file may have been rotated.
            file = None;
        }
    }
}

fn override_value(environment: &str, file: &str) -> Option<String> {
    std::env::var(environment)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::fs::read_to_string(file)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
}

/// Test-only connection overrides. Normal builds see empty values and keep the
/// saved or scan-discovered settings.
#[derive(Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StreamTestConfig {
    pub host: Option<String>,
    pub transport: Option<String>,
    pub codec: Option<String>,
    pub fps: Option<u16>,
    pub bitrate_kbps: Option<u32>,
    pub native: Option<bool>,
    pub pairing_key: Option<String>,
    pub auto_open: bool,
}

#[tauri::command]
pub(crate) fn stream_test_config() -> StreamTestConfig {
    let marker = std::env::temp_dir().join("orchard-auto-stream");
    StreamTestConfig {
        host: override_value("ORCHARD_STREAM_HOST", "/tmp/orchard-stream-host"),
        transport: override_value("ORCHARD_STREAM_TRANSPORT", "/tmp/orchard-stream-transport"),
        codec: override_value("ORCHARD_STREAM_CODEC", "/tmp/orchard-stream-codec"),
        fps: override_value("ORCHARD_STREAM_FPS", "/tmp/orchard-stream-fps")
            .and_then(|value| value.parse().ok()),
        bitrate_kbps: override_value("ORCHARD_STREAM_BITRATE", "/tmp/orchard-stream-bitrate")
            .and_then(|value| value.parse().ok()),
        native: override_value("ORCHARD_STREAM_NATIVE", "/tmp/orchard-stream-native")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true")),
        pairing_key: override_value(
            "ORCHARD_STREAM_PAIRING_KEY",
            "/tmp/orchard-stream-pairing-key",
        ),
        auto_open: std::env::var("ORCHARD_AUTO_STREAM").is_ok_and(|value| value == "1")
            || marker.exists()
            || std::path::Path::new("/tmp/orchard-auto-stream").exists(),
    }
}

/// Optional host seed for automated end-to-end runs. Normal builds have no
/// environment variable and keep using the saved/scan-discovered host.
#[tauri::command]
pub(crate) fn stream_default_host() -> Option<String> {
    override_value("ORCHARD_STREAM_HOST", "/tmp/orchard-stream-host")
}

/// Trace an event reported by the React UI. This is intentionally tiny and
/// unconditional on macOS; it is the only observability channel a packaged
/// webview exposes.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the API deliberately takes ownership"
)]
#[tauri::command]
pub(crate) fn ui_trace(event: String, detail: Option<String>) {
    append(&format!(
        "[ui] {event}{}",
        detail.map_or_else(String::new, |value| format!(" {value}"))
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_drops_instead_of_blocking_when_the_queue_is_full() {
        // Capacity one, no consumer: the second line must be dropped, not wait.
        let (tx, rx) = mpsc::sync_channel(1);
        assert!(enqueue(&tx, "first".to_string()));
        let started = std::time::Instant::now();
        assert!(!enqueue(&tx, "second".to_string()));
        assert!(
            started.elapsed() < std::time::Duration::from_millis(50),
            "enqueue must never block the caller"
        );

        // The queued line is intact and the queue accepts work again.
        assert_eq!(rx.recv().ok(), Some("first".to_string()));
        assert!(enqueue(&tx, "third".to_string()));
        assert_eq!(rx.recv().ok(), Some("third".to_string()));
    }

    #[test]
    fn enqueue_reports_a_stopped_writer() {
        let (tx, rx) = mpsc::sync_channel(1);
        drop(rx);
        assert!(!enqueue(&tx, "line".to_string()));
    }

    #[test]
    fn writer_thread_appends_queued_lines_in_order() {
        let path = std::env::temp_dir().join(format!(
            "orchard-app-log-test-{}-{}.log",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos())
        ));
        let (tx, rx) = mpsc::sync_channel(8);
        let writer_path = path.clone();
        let handle = std::thread::spawn(move || run_writer_to(rx, &writer_path));
        for line in ["alpha", "beta", "gamma"] {
            assert!(enqueue(&tx, line.to_string()));
        }
        drop(tx);
        assert!(handle.join().is_ok());

        let contents = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(contents, "alpha\nbeta\ngamma\n");
        let _ = std::fs::remove_file(&path);
    }
}
