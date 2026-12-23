//! Throwaway test: can a phone receive files with Oyna's own Rust code?
//!
//! A bare listener built from the real device identity, mutual TLS 1.3, file
//! receiver and Unix file sink. Only the one sender whose key was compiled in
//! is accepted. See ../README.md.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oyna_core::{KeyStore, KeyStoreError, PairingTier, Platform};
use oyna_device::{
    Accepted, DeviceRuntime, HostAcceptor, OneOffAccepted, PairingAnswer, PairingPrompt,
    PairingRequest,
};
use oyna_protocol::files::fs_unix::UnixFileSink;
use oyna_protocol::{FileReceiver, HEADER_SIZE, PacketType, decode_header};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

/// Each Android variant listens on its own port, so one run tests them all.
pub fn port() -> u16 {
    std::env::var("DROP_SPIKE_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(5977)
}

/// Largest message this test ever expects: one 16 KiB chunk or a small offer.
const MAX_PACKET: usize = 64 * 1024;
/// How long a silent sender is kept, so a stalled test still ends.
const IDLE: Duration = Duration::from_secs(120);

/// Not a key store: a test identity is stored as it is.
#[derive(Debug)]
struct NoSeal;
impl KeyStore for NoSeal {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        Ok(plaintext.to_vec())
    }
    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        Ok(sealed.to_vec())
    }
    fn authenticate(&self, _reason: &str) -> Result<(), KeyStoreError> {
        Ok(())
    }
}

struct Decline;
impl PairingPrompt for Decline {
    fn confirm<'a>(
        &'a self,
        _request: PairingRequest,
    ) -> std::pin::Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async { PairingAnswer::Accept(PairingTier::Once) })
    }
}

pub fn open_identity(dir: &Path) -> Result<Arc<DeviceRuntime>, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    DeviceRuntime::open(dir, Arc::new(NoSeal), "Drop test", Platform::Unknown)
        .map(Arc::new)
        .map_err(|e| e.to_string())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub async fn read_packet<R: AsyncRead + Unpin>(reader: &mut R) -> Result<(u8, Vec<u8>), String> {
    let mut header = [0u8; HEADER_SIZE];
    reader
        .read_exact(&mut header)
        .await
        .map_err(|e| format!("connection: {e}"))?;
    let header = decode_header(&header).map_err(|e| e.to_string())?;
    let length = header.payload_len as usize;
    if length > MAX_PACKET {
        return Err(format!("packet of {length} bytes"));
    }
    let mut payload = vec![0; length];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|e| format!("connection: {e}"))?;
    Ok((header.raw_type, payload))
}

fn log(dir: &Path, line: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("results.txt"))
    {
        let _ = writeln!(file, "{secs} {line}");
    }
}

fn sha256(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex(context.finish().as_ref()));
        }
        context.update(&buffer[..read]);
    }
}

async fn receive(connection: OneOffAccepted, dir: &Path) -> Result<(), String> {
    let inbox = dir.join("inbox");
    let mut sink = UnixFileSink::open_in(&inbox).map_err(|e| format!("inbox: {e}"))?;
    let mut receiver = FileReceiver::with_defaults();
    let (mut reader, mut writer) = tokio::io::split(connection.stream);
    let started = Instant::now();
    let mut stall = Duration::ZERO;
    loop {
        let waiting = Instant::now();
        let packet = tokio::time::timeout(IDLE, read_packet(&mut reader))
            .await
            .map_err(|_| "sender went silent".to_string())
            .and_then(|r| r);
        stall = stall.max(waiting.elapsed());
        let (kind, payload) = match packet {
            Ok(packet) => packet,
            Err(error) => {
                receiver.abort(&mut sink);
                return Err(error);
            }
        };
        let mut done = false;
        for out in receiver.on_packet(kind, &payload, &mut sink) {
            done |= matches!(out.kind, PacketType::FileDone | PacketType::FileCancel);
            writer
                .write_all(&out.frame())
                .await
                .map_err(|e| format!("reply: {e}"))?;
        }
        writer.flush().await.map_err(|e| format!("reply: {e}"))?;
        if done {
            break;
        }
    }
    let seconds = started.elapsed().as_secs_f64();
    if receiver.saved_names().is_empty() {
        return Err("nothing was saved (final name refused?)".into());
    }
    for name in receiver.saved_names() {
        let path = inbox.join(name);
        let size = fs::metadata(&path).map_err(|e| e.to_string())?.len();
        let hash = sha256(&path).map_err(|e| e.to_string())?;
        log(
            dir,
            &format!(
                "SAVED {name} bytes={size} seconds={seconds:.1} stall={:.1} sha256={hash}",
                stall.as_secs_f64()
            ),
        );
        // Small files stay, to show what a second file of the same name becomes.
        if size > 1_000_000 {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

/// Reads and discards, so a plain copy can be timed next to a real transfer.
async fn discard() -> std::io::Result<()> {
    let listener = TcpListener::bind(("0.0.0.0", port() + 1)).await?;
    loop {
        let (mut stream, _) = listener.accept().await?;
        let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
        let _ = stream.write_all(b"k").await;
    }
}

async fn serve(dir: PathBuf, listener: TcpListener, device: Arc<DeviceRuntime>) {
    let _ = tokio::join!(drops(dir, listener, device), discard());
}

async fn drops(dir: PathBuf, listener: TcpListener, device: Arc<DeviceRuntime>) {
    let acceptor = Arc::new(HostAcceptor::new(device, None, Arc::new(Decline)));
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                log(&dir, &format!("LISTENER {error}"));
                return;
            }
        };
        let (dir, acceptor) = (dir.clone(), Arc::clone(&acceptor));
        tokio::spawn(async move {
            match acceptor.accept(stream).await {
                Ok(Accepted::OneOff(c))
                    if Some(hex(&c.peer_key).as_str()) == option_env!("DROP_SPIKE_SENDER") =>
                {
                    log(&dir, "CONNECTED");
                    if let Err(error) = receive(c, &dir).await {
                        log(&dir, &format!("FAILED {error}"));
                    }
                }
                Ok(_) => log(&dir, "REFUSED not the test sender"),
                Err(error) => log(&dir, &format!("REFUSED {error}")),
            }
        });
    }
}

fn start(dir: &Path) -> Result<(), String> {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    static LISTENER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
    let runtime = RUNTIME.get_or_init(|| Runtime::new().expect("tokio"));
    let mut slot = LISTENER.lock().map_err(|e| e.to_string())?;
    if let Some(old) = slot.take() {
        old.abort();
        let _ = runtime.block_on(old);
    }
    let device = open_identity(&dir.join("identity"))?;
    let listener = runtime
        .block_on(TcpListener::bind(("0.0.0.0", port())))
        .map_err(|e| e.to_string())?;
    // Picks the Wi-Fi address without sending anything.
    let ip = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|()| s.local_addr()))
        .map_or_else(|e| e.to_string(), |a| a.ip().to_string());
    log(dir, &format!("READY {ip}"));
    *slot = Some(runtime.spawn(serve(dir.to_path_buf(), listener, device)));
    Ok(())
}

/// Starts, or restarts, the listener. The app sets `DROP_SPIKE_DIR` first.
/// Returns 0 when it is listening.
#[unsafe(no_mangle)]
pub extern "C" fn drop_spike_start() -> i32 {
    let Some(dir) = std::env::var_os("DROP_SPIKE_DIR").map(PathBuf::from) else {
        return 1;
    };
    match start(&dir) {
        Ok(()) => 0,
        Err(error) => {
            log(&dir, &format!("START FAILED {error}"));
            2
        }
    }
}

/// The same call for Java; the two pointers (environment, class) are unused.
#[unsafe(no_mangle)]
pub extern "C" fn Java_oyna_abugeek_dropspike_Native_start(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> i32 {
    drop_spike_start()
}
