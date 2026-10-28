use super::AUDIO_OFF;
use super::AUDIO_OPUS;
use super::AUDIO_PCM;
use super::OPUS_FRAME_HEADER;
use super::OPUS_FRAME_MESSAGE_KIND;
use orchardpane_transport::AUDIO_ENCODING_OPUS;
use orchardpane_transport::AudioDatagram;
use orchardpane_transport::AudioJitter;
use orchardpane_transport::ReleasedAudio;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Instant;
/// Audio negotiation for one connection.
///
/// The webview says whether audio is on and whether WebCodecs decodes Opus;
/// the host says (in capabilities) whether it encodes Opus. Opus is asked for
/// only when both are true, so older hosts and older webviews keep PCM.
#[derive(Debug, Default)]
pub(super) struct AudioNegotiation {
    pub(super) enabled: bool,
    pub(super) client_opus: bool,
    pub(super) host_opus: bool,
    /// Last control 21 value sent, so repeated calls do not resend it.
    pub(super) sent: Option<u32>,
}

impl AudioNegotiation {
    pub(super) const fn value(&self) -> u32 {
        audio_control_value(self.enabled, self.client_opus, self.host_opus)
    }

    /// The value to send now, if it differs from the last one sent.
    pub(super) fn pending(&mut self) -> Option<u32> {
        let value = self.value();
        if self.sent == Some(value) {
            return None;
        }
        self.sent = Some(value);
        Some(value)
    }
}

pub(super) type AudioHandle = Arc<StdMutex<AudioNegotiation>>;

pub(super) const fn audio_control_value(enabled: bool, client_opus: bool, host_opus: bool) -> u32 {
    if !enabled {
        AUDIO_OFF
    } else if client_opus && host_opus {
        AUDIO_OPUS
    } else {
        AUDIO_PCM
    }
}

/// Whether capabilities JSON lists `"opus"` in `audioCodecs`. Absent or
/// malformed lists mean PCM only.
pub(super) fn host_lists_opus(capabilities: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(capabilities)
        .ok()
        .and_then(|value| {
            value
                .get("audioCodecs")?
                .as_array()
                .map(|codecs| codecs.iter().any(|codec| codec.as_str() == Some("opus")))
        })
        .unwrap_or(false)
}

/// Packs a frame released by the audio jitter buffer for the webview.
pub(super) fn opus_frame_message(
    released: &ReleasedAudio,
    sample_rate: u32,
    channels: u8,
) -> Vec<u8> {
    let frame = &released.frame;
    let mut message = Vec::with_capacity(OPUS_FRAME_HEADER + frame.data.len());
    message.extend_from_slice(&[OPUS_FRAME_MESSAGE_KIND, channels, 0, 0]);
    message.extend_from_slice(&frame.pts_us.to_be_bytes());
    message.extend_from_slice(&released.lost_before.to_be_bytes());
    message.extend_from_slice(&sample_rate.to_be_bytes());
    message.extend_from_slice(&frame.data);
    message
}

/// OPV2 audio datagrams in, sequence-ordered Opus frames out.
#[derive(Debug, Default)]
pub(super) struct UdpAudio {
    pub(super) jitter: AudioJitter,
    pub(super) sample_rate: u32,
    pub(super) channels: u8,
}

impl UdpAudio {
    pub(super) fn push(&mut self, datagram: &AudioDatagram, now: Instant) {
        if datagram.encoding != AUDIO_ENCODING_OPUS {
            return;
        }
        self.sample_rate = datagram.sample_rate;
        self.channels = datagram.channels;
        self.jitter.push(&datagram.frames, now);
    }

    pub(super) fn messages(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let (rate, channels) = if self.sample_rate == 0 {
            (48_000, 2)
        } else {
            (self.sample_rate, self.channels)
        };
        self.jitter
            .pop(now)
            .iter()
            .map(|released| opus_frame_message(released, rate, channels))
            .collect()
    }
}
