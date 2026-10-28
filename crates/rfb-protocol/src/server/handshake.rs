use super::HostAuthMode;
use super::HostConfig;
use crate::RfbError;
use crate::auth::compute_vnc_response;
use crate::encodings::PixelFormat;
use rand::RngCore;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
/// Performs the RFB 3.8 banner, security and `ServerInit` exchange.
pub(super) async fn server_handshake<S>(stream: &mut S, config: &HostConfig) -> Result<(), RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    stream.write_all(b"RFB 003.008\n").await?;
    stream.flush().await?;

    let mut client_banner = [0u8; 12];
    stream.read_exact(&mut client_banner).await?;

    match &config.auth_mode {
        HostAuthMode::None => {
            // 1 security type offered: 1 (None)
            stream.write_all(&[1, 1]).await?;
            stream.flush().await?;

            let chosen_sec = stream.read_u8().await?;
            if chosen_sec != 1 {
                return Err(RfbError::AuthFailed(
                    "Client rejected security type None".to_string(),
                ));
            }

            // SecurityResult OK
            stream.write_all(&[0, 0, 0, 0]).await?;
            stream.flush().await?;
        }
        HostAuthMode::Pin(pin) | HostAuthMode::Password(pin) => {
            // 1 security type offered: 2 (VNC Auth)
            stream.write_all(&[1, 2]).await?;
            stream.flush().await?;

            let chosen_sec = stream.read_u8().await?;
            if chosen_sec != 2 {
                return Err(RfbError::AuthFailed("Client rejected VNC Auth".to_string()));
            }

            let mut challenge = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut challenge);
            stream.write_all(&challenge).await?;
            stream.flush().await?;

            let mut response = [0u8; 16];
            stream.read_exact(&mut response).await?;

            let expected = compute_vnc_response(&challenge, pin)?;
            if response != expected {
                stream.write_all(&[0, 0, 0, 1]).await?; // Auth Failed
                let reason = b"Invalid PIN or password";
                stream
                    .write_all(
                        &u32::try_from(reason.len())
                            .unwrap_or(u32::MAX)
                            .to_be_bytes(),
                    )
                    .await?;
                stream.write_all(reason).await?;
                stream.flush().await?;
                return Err(RfbError::AuthFailed(
                    "Authentication PIN / password mismatch".to_string(),
                ));
            }

            stream.write_all(&[0, 0, 0, 0]).await?; // Auth OK
            stream.flush().await?;
        }
    }

    // ClientInit (shared flag)
    let _shared = stream.read_u8().await?;

    // ServerInit
    let name_bytes = config.name.as_bytes();
    let name_len = u32::try_from(name_bytes.len())
        .map_err(|_| RfbError::Protocol("desktop name exceeds u32".to_string()))?;
    let pf = PixelFormat::rgba32_little_endian();

    let mut init_buf = Vec::with_capacity(24 + name_bytes.len());
    init_buf.extend_from_slice(&config.width.to_be_bytes());
    init_buf.extend_from_slice(&config.height.to_be_bytes());
    init_buf.push(pf.bits_per_pixel);
    init_buf.push(pf.depth);
    init_buf.push(pf.big_endian_flag);
    init_buf.push(pf.true_colour_flag);
    init_buf.extend_from_slice(&pf.red_max.to_be_bytes());
    init_buf.extend_from_slice(&pf.green_max.to_be_bytes());
    init_buf.extend_from_slice(&pf.blue_max.to_be_bytes());
    init_buf.push(pf.red_shift);
    init_buf.push(pf.green_shift);
    init_buf.push(pf.blue_shift);
    init_buf.extend_from_slice(&[0, 0, 0]); // padding
    init_buf.extend_from_slice(&name_len.to_be_bytes());
    init_buf.extend_from_slice(name_bytes);

    stream.write_all(&init_buf).await?;
    stream.flush().await?;
    Ok(())
}
