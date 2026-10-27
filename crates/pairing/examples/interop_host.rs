//! Interop host for the pairing v2 matrix.
//!
//! Accepts one TLS connection on localhost, runs the version-negotiating
//! `accept_pairing` handshake with a fixed PIN, and prints one JSON result line.
//! The PIN, the token and the confirmation values are never logged; the token is
//! printed only when `--print-token` is given (test harnesses only).
//!
//! ```text
//! interop_host --pin 482190 [--port 0] [--key-file PATH] [--clients-file PATH]
//!              [--print-token] [--no-legacy] [--identity-only]
//! ```
//!
//! Output, one JSON object per line on stdout:
//!
//! ```text
//! {"event":"listening","port":54321,"fingerprint_hex":"..."}
//! {"event":"result","ok":true,"protocol":"v2","client_id":"client-...","token_hex":"..."}
//! ```
//!
//! `--identity-only` creates the certificate and prints
//! `{"event":"identity","fingerprint_hex":...,"cert_der":...,"key_der":...}`
//! instead, which the interop driver uses to build a certificate-swapping proxy.

#![expect(
    clippy::indexing_slicing,
    reason = "the interop example slices fixed-size command arguments"
)]

use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use orchardpane_pairing::{
    HostIdentity, PairingError, PairingPolicy, PinPolicy, PinTracker, ServerAuth, accept_pairing,
};
use tokio::net::TcpListener;

/// A host that fails this quickly is broken, not slow.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

struct Args {
    pin: Option<String>,
    port: u16,
    key_file: PathBuf,
    clients_file: Option<PathBuf>,
    print_token: bool,
    allow_legacy: bool,
    identity_only: bool,
}

fn next_value(values: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    values
        .get(*index)
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

impl Args {
    fn parse(values: &[String]) -> Result<Self, String> {
        let mut args = Self {
            pin: None,
            port: 0,
            key_file: env::temp_dir().join("orchardpane-interop-host.key"),
            clients_file: None,
            print_token: false,
            allow_legacy: true,
            identity_only: false,
        };
        let mut index = 0;
        while index < values.len() {
            let flag = values[index].as_str();
            match flag {
                "--pin" => args.pin = Some(next_value(values, &mut index, flag)?),
                "--port" => {
                    args.port = next_value(values, &mut index, flag)?
                        .parse()
                        .map_err(|_| "--port must be a number".to_string())?;
                }
                "--key-file" => {
                    args.key_file = PathBuf::from(next_value(values, &mut index, flag)?);
                }
                "--clients-file" => {
                    args.clients_file = Some(PathBuf::from(next_value(values, &mut index, flag)?));
                }
                "--print-token" => args.print_token = true,
                "--no-legacy" => args.allow_legacy = false,
                "--identity-only" => args.identity_only = true,
                other => return Err(format!("unknown argument: {other}")),
            }
            index += 1;
        }
        if !args.identity_only && args.pin.is_none() {
            return Err("--pin is required".to_string());
        }
        Ok(args)
    }
}

const USAGE: &str = "interop_host --pin <6 digits> [--port N] [--key-file PATH] \
[--clients-file PATH] [--print-token] [--no-legacy] [--identity-only]";

/// Escapes the few fields that reach JSON. Client ids are printable ASCII, but a
/// driver can pass anything, so do not trust them.
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character.is_control() => out.push('?'),
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Stable error names for the driver; never carries a secret.
fn error_kind(error: &PairingError) -> &'static str {
    match error {
        PairingError::InvalidCode => "invalid_code",
        PairingError::IncompleteIdentity(_) => "incomplete_identity",
        PairingError::KeyMismatch => "key_mismatch",
        PairingError::AuthenticationRejected => "authentication_rejected",
        PairingError::ConfirmMismatch => "confirm_mismatch",
        PairingError::PinExpired => "pin_expired",
        PairingError::TooManyAttempts => "too_many_attempts",
        PairingError::LegacyRejected => "legacy_rejected",
        PairingError::InvalidPin => "invalid_pin",
        PairingError::UnsupportedVersion(_) => "unsupported_version",
        PairingError::MalformedMessage(_) => "malformed",
        PairingError::UnexpectedProtocol => "unexpected_protocol",
        PairingError::ChannelBindingUnavailable => "channel_binding_unavailable",
        PairingError::KeyDerivation => "key_derivation",
        PairingError::Tls(_) => "tls",
        PairingError::Certificate(_) => "certificate",
        PairingError::Io(_) => "io",
    }
}

struct ClientToken {
    client_id: String,
    token: [u8; 32],
}

/// Reads `client_id<TAB>hex-token` lines. An example-grade store: the real hosts
/// keep their own format.
fn read_clients(path: &Path) -> Result<Vec<ClientToken>, Box<dyn Error>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let mut clients = Vec::new();
    for line in std::fs::read_to_string(path)?.lines() {
        let Some((client_id, token)) = line.split_once('\t') else {
            continue;
        };
        let bytes = token.trim();
        if bytes.len() != 64 {
            continue;
        }
        let mut token = [0u8; 32];
        for (index, byte) in token.iter_mut().enumerate() {
            let start = index * 2;
            *byte = u8::from_str_radix(&bytes[start..start + 2], 16)?;
        }
        clients.push(ClientToken {
            client_id: client_id.to_string(),
            token,
        });
    }
    Ok(clients)
}

fn write_clients(path: &Path, clients: &[ClientToken]) -> Result<(), Box<dyn Error>> {
    let mut text = String::new();
    for client in clients {
        text.push_str(&client.client_id);
        text.push('\t');
        text.push_str(&hex(&client.token));
        text.push('\n');
    }
    std::fs::write(path, text)?;
    Ok(())
}

async fn run_host(args: &Args) -> Result<(), Box<dyn Error>> {
    let identity = HostIdentity::load_or_create(&args.key_file)?;

    if args.identity_only {
        let identity_dir = PathBuf::from(format!("{}.identity", args.key_file.display()));
        println!(
            "{{\"event\":\"identity\",\"fingerprint_hex\":\"{}\",\"cert_der\":{},\"key_der\":{}}}",
            hex(identity.fingerprint()),
            json_string(&identity_dir.join("host.cert.der").display().to_string()),
            json_string(&identity_dir.join("private-key.der").display().to_string())
        );
        return Ok(());
    }

    let pin = args
        .pin
        .as_deref()
        .ok_or_else(|| "missing --pin".to_string())?;
    let mut tracker = PinTracker::from_pin(pin, PinPolicy::default())?;
    let policy = PairingPolicy {
        allow_legacy_pairing: args.allow_legacy,
        ..PairingPolicy::default()
    };
    let mut clients = match &args.clients_file {
        Some(path) => read_clients(path)?,
        None => Vec::new(),
    };
    let tokens: Vec<[u8; 32]> = clients.iter().map(|client| client.token).collect();

    let acceptor = identity.acceptor()?;
    let listener = TcpListener::bind(("127.0.0.1", args.port)).await?;
    let port = listener.local_addr()?.port();
    println!(
        "{{\"event\":\"listening\",\"port\":{port},\"fingerprint_hex\":\"{}\"}}",
        hex(identity.fingerprint())
    );

    let (stream, peer) = listener.accept().await?;
    let peer_text = peer.to_string();
    let handshake = async {
        let mut tls = acceptor.accept(stream).await?;
        let auth = if args.clients_file.is_some() {
            ServerAuth::PinOrTokens {
                pin: &mut tracker,
                tokens: &tokens,
            }
        } else {
            ServerAuth::Pin(&mut tracker)
        };
        accept_pairing(&mut tls, auth, identity.fingerprint(), &policy, &peer_text).await
    };
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake).await {
        Ok(Ok(pairing)) => {
            let protocol = match pairing.protocol() {
                orchardpane_pairing::PairingProtocol::V1 => "v1",
                orchardpane_pairing::PairingProtocol::V2 => "v2",
            };
            let client_id = pairing.client_id().map(str::to_string);
            if let (Some(client_id), Some(path)) = (client_id.as_deref(), &args.clients_file) {
                clients.retain(|client| client.client_id != client_id);
                clients.push(ClientToken {
                    client_id: client_id.to_string(),
                    token: *pairing.token(),
                });
                write_clients(path, &clients)?;
            }
            let token = if args.print_token {
                format!(",\"token_hex\":\"{}\"", hex(pairing.token()))
            } else {
                String::new()
            };
            let client = client_id.map_or_else(|| "null".to_string(), |id| json_string(&id));
            println!(
                "{{\"event\":\"result\",\"ok\":true,\"protocol\":\"{protocol}\",\"client_id\":{client}{token}}}"
            );
            Ok(())
        }
        Ok(Err(error)) => {
            println!(
                "{{\"event\":\"result\",\"ok\":false,\"error\":\"{}\"}}",
                error_kind(&error)
            );
            Err(Box::new(error))
        }
        Err(_) => {
            println!("{{\"event\":\"result\",\"ok\":false,\"error\":\"timeout\"}}");
            Err("pairing timed out".into())
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let values: Vec<String> = env::args().skip(1).collect();
    if values
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let args = match Args::parse(&values) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("interop_host: {message}");
            return ExitCode::from(2);
        }
    };
    match run_host(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("interop_host: {error}");
            ExitCode::FAILURE
        }
    }
}
