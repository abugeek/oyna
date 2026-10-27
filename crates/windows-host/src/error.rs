//! Typed errors for the Windows host library.
//!
//! `String` is kept at the binary edge only; every library path returns one of
//! these enums (RUST-14).

use thiserror::Error;

/// A screen-capture or encoder-setup failure.
#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("DXGI duplication: {0}")]
    Dxgi(String),
    #[error("acquire frame: {0}")]
    Acquire(String),
    #[error("capture thread: {0}")]
    Thread(String),
    #[error("WGC worker: {0}")]
    Wgc(String),
    #[error("capture I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("NVENC: {0}")]
    Nvenc(String),
    #[error("encoder: {0}")]
    Encode(#[from] EncodeError),
    #[error("unsupported desktop capture format: {0}")]
    UnsupportedFormat(String),
    #[error("Windows API: {0}")]
    Windows(#[from] windows::core::Error),
    #[error("{0}")]
    Message(String),
}

impl From<String> for CaptureError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for CaptureError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_string())
    }
}

impl From<std::ffi::NulError> for CaptureError {
    fn from(error: std::ffi::NulError) -> Self {
        Self::Message(format!("string contains a NUL byte: {error}"))
    }
}

/// An audio or video encode failure.
#[derive(Debug, Error)]
pub enum EncodeError {
    #[error("Windows Media Foundation: {0}")]
    Windows(#[from] windows::core::Error),
    #[error("Opus: {0}")]
    Opus(String),
    #[error("{0}")]
    Message(String),
}

impl From<String> for EncodeError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for EncodeError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_string())
    }
}

/// A host/session failure.
#[derive(Debug, Error)]
pub enum HostError {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("capture: {0}")]
    Capture(#[from] CaptureError),
    #[error("encode: {0}")]
    Encode(#[from] EncodeError),
    #[error("pairing: {0}")]
    Pairing(String),
    #[error("protocol: {0}")]
    Protocol(String),
    #[error("timed out: {0}")]
    Timeout(&'static str),
    #[error("busy: {0}")]
    Busy(String),
    #[error("audio: {0}")]
    Audio(String),
    #[error("writer channel closed")]
    Channel,
    #[error("{0}")]
    Message(String),
}

impl From<String> for HostError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for HostError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_string())
    }
}
