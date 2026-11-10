//! A one-off visitor that connects and sends one file, for rig checks.
//!
//! Plan 13 rule 7: a visitor's file offer must make the Mac ask the person,
//! naming every file and marking risky types. The WinUI shell only sends files
//! by drag-and-drop, which is awkward to drive from a script, so this example
//! is the smallest client that produces the real offer. It uses a throwaway
//! device identity and `Auth::OneOff`, exactly like an unknown visitor.
//!
//! Usage:
//!
//! ```text
//! cargo run -p oyna-viewer --example visitor_send -- <host> <file> [wait-seconds]
//! ```

// A rig tool: failures are the report.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use oyna_core::testing::MemoryKeyStore;
use oyna_core::{Platform, StoreMode};
use oyna_device::DeviceRuntime;
use oyna_viewer::{
    Auth, ConnectRequest, FileTransferListener, MediaTransport, SessionSink, TransferOutcome,
    ViewerRuntime,
};

struct Quiet;

impl SessionSink for Quiet {}

#[derive(Clone, Default)]
struct Transfer(Arc<Mutex<Option<TransferOutcome>>>);

impl FileTransferListener for Transfer {
    fn on_finished(&self, outcome: &TransferOutcome) {
        *self.0.lock().expect("outcome") = Some(outcome.clone());
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let host = args
        .next()
        .expect("usage: visitor_send <host> <file> [wait]");
    let path = PathBuf::from(args.next().expect("file path"));
    let wait: u64 = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(12);

    // A throwaway identity in a temp directory: the host has never seen it.
    let directory = tempfile::tempdir()?;
    let device = Arc::new(DeviceRuntime::open(
        directory.path(),
        Arc::new(MemoryKeyStore::new()),
        StoreMode::Personal,
        "Rig visitor",
        Platform::Unknown,
    )?);
    let runtime = ViewerRuntime::with_device(device);

    let mut request = ConnectRequest::new(host, oyna_policy::DEFAULT_PORT);
    request.auth = Auth::OneOff;
    request.width = 1920;
    request.height = 1080;
    request.fps = 30;
    request.media = MediaTransport::Udp;

    let session = runtime.connect(&request, Arc::new(Quiet)).await?;
    println!("connected; waiting {wait}s for the visitor control delay");
    tokio::time::sleep(Duration::from_secs(wait)).await;

    let transfer = Transfer::default();
    session.send_files([path], Arc::new(transfer.clone()))?;
    // A 2 GB offer over Wi-Fi takes minutes, so the outcome wait is generous
    // (10 min at the 500 ms poll).
    for _ in 0..1_200 {
        if let Some(outcome) = transfer.0.lock().expect("outcome").clone() {
            println!("{outcome}");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    eprintln!("timed out waiting for the transfer");
    std::process::exit(2);
}
