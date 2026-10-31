//! OYN1 control protocol used by the Windows OynaStream host.
//!
//! The bytes live in `oyna-protocol`; this module re-exports them unchanged so
//! the rest of the host keeps its existing names, and adds the only piece that
//! needs tokio: the async stream reader.

pub use oyna_protocol::*;

use tokio::io::{AsyncRead, AsyncReadExt};

/// Read exactly one OYN1 frame from a stream.
///
/// The header is validated before the payload is allocated, so a corrupt
/// length field cannot make the host reserve 4 GiB.
pub async fn read_packet<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; HEADER_SIZE];
    reader.read_exact(&mut header).await?;
    let header = decode_header(&header)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let length = header
        .payload_len_usize()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload).await?;
    Ok((header.raw_type, payload))
}
