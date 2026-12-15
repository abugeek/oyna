//! One still picture of a paired device's screen for its device card
//! (`CONTROL_THUMBNAIL`, `docs/design/oyn1-wire.md` section 3.6).
//!
//! The viewer opens a small pre-connected session, asks for one picture, reads
//! the first keyframe and closes. The host encodes it with the session's normal
//! codec, so the picture is decoded with the same decoder as a stream; this
//! module returns the encoded keyframe and leaves decoding to the shell.

use std::time::Duration;

use oyna_protocol::{CONTROL_THUMBNAIL, TYPE_VIDEO, VideoFrame, control_packet, packet};
use oyna_transport::codec::Codec;
use tokio::io::AsyncWriteExt;

use crate::connect::{Auth, ConnectRequest, ViewerRuntime};
use crate::error::ViewerError;
use crate::sink::MediaTransport;
use crate::tcp_reader::read_frame;

/// Width asked for in the hello. The host may answer with a nearby size.
pub const THUMBNAIL_WIDTH: u16 = 480;
/// Height asked for in the hello.
pub const THUMBNAIL_HEIGHT: u16 = 270;
/// How long to wait for the picture after the handshake. A host that does not
/// know the command never answers, and its pre-connect closes itself.
pub const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(3);
/// Largest keyframe accepted. A 480x270 keyframe is a few tens of KiB; this
/// only stops a confused host from handing the shell megabytes to decode.
pub const MAX_THUMBNAIL_BYTES: usize = 1024 * 1024;
/// Packets read while waiting before giving up, so a host that streams
/// something else cannot keep the loop busy until the timeout.
const MAX_PACKETS: usize = 64;

/// One encoded still picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    /// The codec the host encoded it with.
    pub codec: Codec,
    /// Picture size in pixels, from the hello acknowledgement.
    pub width: u16,
    pub height: u16,
    /// One keyframe: Annex-B for H.264 and HEVC (with parameter sets), a
    /// temporal unit for AV1.
    pub keyframe: Vec<u8>,
}

/// The request a thumbnail uses: the caller's host, port, identity and codecs,
/// at a small size over TCP, pre-connected so nothing streams.
#[must_use]
pub fn thumbnail_request(base: &ConnectRequest) -> ConnectRequest {
    let mut request = base.clone();
    request.width = THUMBNAIL_WIDTH;
    request.height = THUMBNAIL_HEIGHT;
    request.fps = 10;
    request.bitrate_kbps = 1_500;
    request.quality = 0;
    request.match_refresh = false;
    request.media = MediaTransport::Tcp;
    request.takeover = false;
    request.resume_token = None;
    request.preconnect = true;
    request.role_reverse = false;
    request.controller_only = false;
    request
}

impl ViewerRuntime {
    /// Fetches one still picture of a paired device's screen.
    ///
    /// Only for a device this viewer is paired with: the request must use
    /// [`Auth::Device`] and the session must be encrypted, so a picture of a
    /// screen never travels in the clear or to a one-off visitor.
    ///
    /// # Errors
    ///
    /// Any [`ViewerError`] from opening the session; [`ViewerError::Timeout`]
    /// when the host sends no picture in time (it may not support the command,
    /// or may only let this device watch); [`ViewerError::Handshake`] for a
    /// request that is not device-authenticated or a picture that is too big.
    pub async fn fetch_thumbnail(&self, base: &ConnectRequest) -> Result<Thumbnail, ViewerError> {
        let address = format!("{}:{}", base.host, base.port);
        if base.auth != Auth::Device {
            return Err(ViewerError::Handshake {
                address,
                detail: "thumbnails are only fetched from paired devices".to_owned(),
            });
        }
        let request = thumbnail_request(base);
        let mut opened = self.open_session(&request).await?;
        if !opened.info.encrypted {
            return Err(ViewerError::Handshake {
                address,
                detail: "refusing a thumbnail over an unencrypted connection".to_owned(),
            });
        }
        let ask = packet(
            oyna_protocol::TYPE_CONTROL,
            0,
            &control_packet(CONTROL_THUMBNAIL, 0),
        );
        opened
            .write_half
            .write_all(&ask)
            .await
            .map_err(|source| ViewerError::Connect {
                address: address.clone(),
                source,
            })?;

        let info = opened.info.clone();
        let read = async {
            for _ in 0..MAX_PACKETS {
                let (header, payload) =
                    read_frame(&mut opened.read_half).await.map_err(|error| {
                        ViewerError::Handshake {
                            address: address.clone(),
                            detail: error.to_string(),
                        }
                    })?;
                if header.raw_type != TYPE_VIDEO {
                    continue;
                }
                let frame =
                    VideoFrame::decode(&payload).map_err(|error| ViewerError::Handshake {
                        address: address.clone(),
                        detail: error.to_string(),
                    })?;
                if !frame.header.keyframe {
                    continue;
                }
                return keyframe_thumbnail(
                    &address,
                    info.codec,
                    info.width,
                    info.height,
                    frame.data,
                );
            }
            Err(ViewerError::Timeout {
                address: address.clone(),
            })
        };
        let result = tokio::time::timeout(THUMBNAIL_TIMEOUT, read)
            .await
            .map_err(|_| ViewerError::Timeout {
                address: address.clone(),
            })?;
        let _ = opened.write_half.shutdown().await;
        result
    }
}

fn keyframe_thumbnail(
    address: &str,
    codec: Codec,
    width: u16,
    height: u16,
    data: &[u8],
) -> Result<Thumbnail, ViewerError> {
    if data.is_empty() || data.len() > MAX_THUMBNAIL_BYTES {
        return Err(ViewerError::Handshake {
            address: address.to_owned(),
            detail: format!("thumbnail of {} bytes is outside the limit", data.len()),
        });
    }
    Ok(Thumbnail {
        codec,
        width,
        height,
        keyframe: data.to_vec(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_request_is_small_paused_and_never_takes_over() {
        let mut base = ConnectRequest::new("studio.local", 5901);
        base.auth = Auth::Device;
        base.takeover = true;
        base.controller_only = true;
        base.match_refresh = true;
        let request = thumbnail_request(&base);
        assert!(request.preconnect);
        assert!(!request.takeover);
        assert!(!request.controller_only);
        assert!(!request.match_refresh);
        assert_eq!(
            (request.width, request.height),
            (THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT)
        );
        assert_eq!(request.media, MediaTransport::Tcp);
        assert_eq!(request.auth, Auth::Device);
    }

    #[test]
    fn keyframes_outside_the_limit_are_refused() {
        assert!(keyframe_thumbnail("a:1", Codec::H264, 480, 270, &[]).is_err());
        let big = vec![0u8; MAX_THUMBNAIL_BYTES + 1];
        assert!(keyframe_thumbnail("a:1", Codec::H264, 480, 270, &big).is_err());
        let ok = keyframe_thumbnail("a:1", Codec::H264, 480, 270, &[0, 0, 0, 1, 0x65]).unwrap();
        assert_eq!(ok.keyframe.len(), 5);
    }

    #[tokio::test]
    async fn an_unpaired_request_is_refused_before_dialling() {
        let runtime = ViewerRuntime::new();
        let error = runtime
            .fetch_thumbnail(&ConnectRequest::new("192.0.2.1", 5901))
            .await
            .expect_err("plain auth");
        assert!(matches!(error, ViewerError::Handshake { .. }));
    }
}
