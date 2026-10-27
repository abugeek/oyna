//! Interop client for the pairing v2 matrix.
//!
//! Connects to a localhost TLS host, runs `open_paired_v2` with a PIN and a
//! client id, and prints one JSON result line. `--legacy` selects the OPA1 PIN
//! path instead, for hosts that predate pairing v2. The PIN, the token and the
//! confirmation values are never logged; the token is printed only with
//! `--print-token`.
//!
//! ```text
//! interop_client --host 127.0.0.1 --port N --pin 482190 --client-id client-0001
//!                [--print-token] [--legacy]
//! ```
//!
//! ```text
//! {"event":"result","ok":true,"protocol":"v2","fingerprint_hex":"..."}
//! {"event":"result","ok":false,"error":"confirm_mismatch"}
//! ```

#![expect(
    clippy::indexing_slicing,
    reason = "the interop example slices fixed-size command arguments"
)]

use std::env;
use std::error::Error;
use std::process::ExitCode;

use orchardpane_pairing::{PairingError, PairingKey, open_paired, open_paired_v2};
use tokio::net::TcpStream;

/// Must match the host's own handshake budget; a stalled peer is a failure.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

struct Args {
    host: String,
    port: u16,
    pin: String,
    client_id: String,
    print_token: bool,
    legacy: bool,
}

const USAGE: &str =
    "interop_client --host H --port N --pin <6 digits> --client-id ID [--print-token] [--legacy]";

fn next_value(values: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    values
        .get(*index)
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

impl Args {
    fn parse(values: &[String]) -> Result<Self, String> {
        let mut host = None;
        let mut port = None;
        let mut pin = None;
        let mut client_id = None;
        let mut print_token = false;
        let mut legacy = false;
        let mut index = 0;
        while index < values.len() {
            let flag = values[index].as_str();
            match flag {
                "--host" => host = Some(next_value(values, &mut index, flag)?),
                "--port" => {
                    port = Some(
                        next_value(values, &mut index, flag)?
                            .parse()
                            .map_err(|_| "--port must be a number".to_string())?,
                    );
                }
                "--pin" => pin = Some(next_value(values, &mut index, flag)?),
                "--client-id" => client_id = Some(next_value(values, &mut index, flag)?),
                "--print-token" => print_token = true,
                "--legacy" => legacy = true,
                other => return Err(format!("unknown argument: {other}")),
            }
            index += 1;
        }
        Ok(Self {
            host: host.ok_or_else(|| "--host is required".to_string())?,
            port: port.ok_or_else(|| "--port is required".to_string())?,
            pin: pin.ok_or_else(|| "--pin is required".to_string())?,
            client_id: client_id.ok_or_else(|| "--client-id is required".to_string())?,
            print_token,
            legacy,
        })
    }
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

async fn run_client(args: &Args) -> Result<(), Box<dyn Error>> {
    let address = format!("{}:{}", args.host, args.port);
    let connect = async {
        let stream = TcpStream::connect(&address).await?;
        if args.legacy {
            let key = PairingKey::parse(&args.pin)?;
            let _tls = open_paired(stream, &key).await?;
            Ok::<_, PairingError>((*key.fingerprint(), *key.token(), "v1"))
        } else {
            let (_tls, key) = open_paired_v2(stream, &args.pin, &args.client_id).await?;
            Ok::<_, PairingError>((*key.fingerprint(), *key.token(), "v2"))
        }
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
        Ok(Ok((fingerprint, token, protocol))) => {
            let token_field = if args.print_token {
                format!(",\"token_hex\":\"{}\"", hex(&token))
            } else {
                String::new()
            };
            println!(
                "{{\"event\":\"result\",\"ok\":true,\"protocol\":\"{protocol}\",\"fingerprint_hex\":\"{}\"{token_field}}}",
                hex(&fingerprint)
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
            eprintln!("interop_client: {message}");
            return ExitCode::from(2);
        }
    };
    match run_client(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("interop_client: {error}");
            ExitCode::FAILURE
        }
    }
}
