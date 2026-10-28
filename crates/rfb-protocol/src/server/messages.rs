use crate::OrchardWireControl;
use crate::RfbError;
use crate::limits::MAX_CUT_TEXT_LEN;
use crate::limits::MAX_FILE_CHUNK_LEN;
use crate::limits::MAX_WIRE_CONTROL_LEN;
use serde::Deserialize;
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
#[derive(Debug, Deserialize)]
pub(super) struct WireChunk {
    pub(super) transfer_id: u32,
    pub(super) file_name: String,
    pub(super) offset: u64,
    pub(super) total_bytes: u64,
    pub(super) data: Vec<u8>,
    pub(super) is_last: bool,
}

/// One parsed client-to-server RFB message.
///
/// Parsing happens before the view-only gate so every payload is consumed
/// exactly once, keeping the stream aligned even when the message is dropped.
#[derive(Debug)]
pub(super) enum ClientMessage {
    SetPixelFormat { bgra: bool },
    SetEncodings(Vec<i32>),
    FramebufferUpdateRequest { full: bool },
    Key { down: bool, keysym: u32 },
    Pointer { button_mask: u8, x: u16, y: u16 },
    CutText(Vec<u8>),
    EnableContinuousUpdates,
    FileChunk(WireChunk),
    Control(OrchardWireControl),
    Unknown,
}

impl ClientMessage {
    /// True when acting on this message could change host state (input,
    /// clipboard, display, or encoder quality). A view-only guest may still
    /// send the messages that only describe its own stream.
    pub(super) fn requires_control(&self) -> bool {
        match self {
            Self::Key { .. } | Self::Pointer { .. } | Self::CutText(_) | Self::FileChunk(_) => true,
            Self::Control(control) => matches!(
                control,
                OrchardWireControl::SetQualityMode { .. }
                    | OrchardWireControl::SwitchDisplay { .. }
            ),
            Self::SetPixelFormat { .. }
            | Self::SetEncodings(_)
            | Self::FramebufferUpdateRequest { .. }
            | Self::EnableContinuousUpdates
            | Self::Unknown => false,
        }
    }
}

/// Reads a length-prefixed payload, rejecting oversized lengths before the
/// allocation happens.
pub(super) async fn read_bounded<R: AsyncRead + Unpin>(
    reader: &mut R,
    len: u32,
    max: u32,
    what: &'static str,
) -> Result<Vec<u8>, RfbError> {
    if len > max {
        return Err(RfbError::MessageTooLarge { what, len, max });
    }
    let len = usize::try_from(len).map_err(|_| RfbError::MessageTooLarge { what, len, max })?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(buf)
}

pub(super) async fn read_client_message<R: AsyncRead + Unpin>(
    msg_type: u8,
    reader: &mut R,
) -> Result<ClientMessage, RfbError> {
    match msg_type {
        0 => {
            // SetPixelFormat (19 bytes after msg_type)
            let mut buf = [0u8; 19];
            reader.read_exact(&mut buf).await?;
            // buf[13] is red_shift, buf[15] is blue_shift
            Ok(ClientMessage::SetPixelFormat {
                bgra: buf[13] == 16 && buf[15] == 0,
            })
        }
        2 => {
            // SetEncodings
            let mut pad = [0u8; 1];
            reader.read_exact(&mut pad).await?;
            let count = reader.read_u16().await?;
            let enc_len = usize::from(count)
                .checked_mul(4)
                .ok_or_else(|| RfbError::Protocol("SetEncodings length overflow".to_string()))?;
            let mut enc_bytes = vec![0u8; enc_len];
            reader.read_exact(&mut enc_bytes).await?;
            let encodings = enc_bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| i32::from_be_bytes(*chunk))
                .collect();
            Ok(ClientMessage::SetEncodings(encodings))
        }
        3 => {
            // FramebufferUpdateRequest (incremental: u8, x: u16, y: u16, w: u16, h: u16)
            let mut req = [0u8; 9];
            reader.read_exact(&mut req).await?;
            Ok(ClientMessage::FramebufferUpdateRequest { full: req[0] == 0 })
        }
        4 => {
            // KeyEvent (down: u8, pad: 2, keysym: u32)
            let mut buf = [0u8; 7];
            reader.read_exact(&mut buf).await?;
            Ok(ClientMessage::Key {
                down: buf[0] != 0,
                keysym: u32::from_be_bytes([buf[3], buf[4], buf[5], buf[6]]),
            })
        }
        5 => {
            // PointerEvent (button_mask: u8, x: u16, y: u16)
            let mut buf = [0u8; 5];
            reader.read_exact(&mut buf).await?;
            Ok(ClientMessage::Pointer {
                button_mask: buf[0],
                x: u16::from_be_bytes([buf[1], buf[2]]),
                y: u16::from_be_bytes([buf[3], buf[4]]),
            })
        }
        6 => {
            // ClientCutText: 3 bytes of padding then a bounded text payload.
            let mut pad = [0u8; 3];
            reader.read_exact(&mut pad).await?;
            let len = reader.read_u32().await?;
            let text = read_bounded(reader, len, MAX_CUT_TEXT_LEN, "ClientCutText").await?;
            Ok(ClientMessage::CutText(text))
        }
        150 => {
            // EnableContinuousUpdates (9 bytes)
            let mut buf = [0u8; 9];
            reader.read_exact(&mut buf).await?;
            Ok(ClientMessage::EnableContinuousUpdates)
        }
        251 => {
            // OrchardPane File Transfer Extension
            let len = reader.read_u32().await?;
            let payload = read_bounded(reader, len, MAX_FILE_CHUNK_LEN, "FileChunk").await?;
            match serde_json::from_slice::<WireChunk>(&payload) {
                Ok(chunk) => Ok(ClientMessage::FileChunk(chunk)),
                Err(_) => Ok(ClientMessage::Unknown),
            }
        }
        252 => {
            // OrchardWireControl Extension
            let len = reader.read_u32().await?;
            let payload =
                read_bounded(reader, len, MAX_WIRE_CONTROL_LEN, "OrchardWireControl").await?;
            match serde_json::from_slice::<OrchardWireControl>(&payload) {
                Ok(control) => Ok(ClientMessage::Control(control)),
                Err(_) => Ok(ClientMessage::Unknown),
            }
        }
        _ => Ok(ClientMessage::Unknown),
    }
}
