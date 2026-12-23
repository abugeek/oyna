//! Reads and writes Drop packets, refusing what a Drop may not carry before
//! any memory is set aside for it.

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use oyna_protocol::{HEADER_SIZE, decode_header, max_drop_payload};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::DropError;

/// How long one write may stall before the peer counts as gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a side that is done waits for the other to hang up.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const READ_CHUNK: usize = 16 * 1024;

pub(crate) struct PacketReader<R> {
    inner: R,
    buffer: BytesMut,
}

impl<R: AsyncRead + Unpin> PacketReader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            buffer: BytesMut::new(),
        }
    }

    /// The next packet's type and payload. Safe to cancel: a half-read packet
    /// stays in the buffer for the next call.
    pub(crate) async fn next(&mut self) -> Result<(u8, Bytes), DropError> {
        loop {
            if let Some(packet) = self.take()? {
                return Ok(packet);
            }
            self.buffer.reserve(READ_CHUNK);
            if self.inner.read_buf(&mut self.buffer).await? == 0 {
                return Err(DropError::Closed);
            }
        }
    }

    fn take(&mut self) -> Result<Option<(u8, Bytes)>, DropError> {
        if self.buffer.len() < HEADER_SIZE {
            return Ok(None);
        }
        let header = decode_header(&self.buffer)?;
        let cap = max_drop_payload(header.raw_type)
            .ok_or(DropError::Violation("a message a Drop may not carry"))?;
        let len = usize::try_from(header.payload_len).unwrap_or(usize::MAX);
        if len > cap {
            return Err(DropError::Violation("a message over its size limit"));
        }
        if self.buffer.len() < HEADER_SIZE + len {
            return Ok(None);
        }
        let mut frame = self.buffer.split_to(HEADER_SIZE + len);
        Ok(Some((
            header.raw_type,
            frame.split_off(HEADER_SIZE).freeze(),
        )))
    }

    /// Reads and forgets until the peer hangs up, so that closing with unread
    /// bytes does not reset the connection and destroy our last answer.
    async fn drain(&mut self) {
        loop {
            self.buffer.clear();
            self.buffer.reserve(READ_CHUNK);
            if !matches!(self.inner.read_buf(&mut self.buffer).await, Ok(1..)) {
                return;
            }
        }
    }
}

pub(crate) async fn write<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &[u8],
) -> Result<(), DropError> {
    tokio::time::timeout(WRITE_TIMEOUT, async {
        writer.write_all(frame).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| DropError::Timeout)??;
    Ok(())
}

/// Ends a connection after its last packet was written.
pub(crate) async fn close<R, W>(reader: &mut PacketReader<R>, writer: &mut W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let closing = tokio::time::timeout(CLOSE_TIMEOUT, async {
        if writer.shutdown().await.is_ok() {
            reader.drain().await;
        }
    });
    if closing.await.is_err() {
        tracing::debug!("the other device did not hang up in time");
    }
}
