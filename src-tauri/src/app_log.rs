//! Lightweight file diagnostics for the OrchardStream client.
//!
//! A bundled macOS app launched by LaunchServices has no attached stderr, and
//! the WKWebView has no console that can be read over SSH. These helpers append
//! to `/tmp/orchard-app.log` so an end-to-end run can be inspected without
//! screen access.

/// Append one line to the client diagnostic log. Best effort: diagnostics must
/// never affect streaming.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn append(line: &str) {
    use std::io::Write;
    let path = if cfg!(target_os = "macos") {
        std::path::PathBuf::from("/tmp/orchard-app.log")
    } else {
        std::env::temp_dir().join("orchard-app.log")
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        if let Err(error) = writeln!(file, "{line}") {
            tracing::warn!(?error, "writeln! failed");
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn append(_line: &str) {}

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
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub(crate) fn ui_trace(event: String, detail: Option<String>) {
    append(&format!(
        "[ui] {event}{}",
        detail.map_or_else(String::new, |value| format!(" {value}"))
    ));
}
