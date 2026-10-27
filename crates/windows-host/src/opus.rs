//! 48 kHz stereo Opus for negotiated host audio (macos-host/PROTOCOL.md,
//! "Opus audio negotiation").
//!
//! Encoding uses `opus-rs`, a pure-Rust port of libopus, so the host needs no
//! cmake or C toolchain. Its CELT output decodes with AudioToolbox, Android
//! MediaCodec and WebCodecs like libopus output does.

use std::fmt;

use crate::error::EncodeError;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u8 = 2;
/// 20 ms at 48 kHz.
pub const FRAME_SAMPLES: usize = 960;
pub const FRAME_DURATION_US: u32 = 20_000;
/// Same target as the macOS host.
pub const DEFAULT_BITRATE_BPS: i32 = 192_000;
const MAX_PACKET_BYTES: usize = 1_275;

/// Encodes consecutive 20 ms frames of one stream. A new stream (audio
/// re-enabled, codec switched) gets a new encoder so no stale state leaks in.
pub struct OpusFrameEncoder {
    encoder: opus_rs::OpusEncoder,
    output: Vec<u8>,
}

impl fmt::Debug for OpusFrameEncoder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpusFrameEncoder")
            .field("bitrate_bps", &self.encoder.bitrate_bps)
            .finish_non_exhaustive()
    }
}

impl OpusFrameEncoder {
    pub fn new(bitrate_bps: i32) -> Result<Self, EncodeError> {
        let mut encoder =
            opus_rs::OpusEncoder::new(48_000, usize::from(CHANNELS), opus_rs::Application::Audio)
                .map_err(|error| format!("create Opus encoder: {error}"))?;
        encoder.bitrate_bps = bitrate_bps;
        // The library defaults to complexity 9. One stereo frame per 20 ms is
        // cheap enough for the maximum, which spends more effort on analysis.
        encoder.complexity = 10;
        Ok(Self {
            encoder,
            output: vec![0; MAX_PACKET_BYTES],
        })
    }

    /// Encodes one frame of interleaved stereo PCM16 into one Opus packet.
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, EncodeError> {
        let expected = FRAME_SAMPLES * usize::from(CHANNELS);
        if pcm.len() != expected {
            return Err(
                format!("Opus frame has {} samples, expected {expected}", pcm.len()).into(),
            );
        }
        let length = self
            .encoder
            .encode_i16(pcm, FRAME_SAMPLES, &mut self.output)
            .map_err(|error| format!("Opus encode: {error}"))?;
        if length == 0 || length > MAX_PACKET_BYTES {
            return Err(format!("Opus encoder produced {length} bytes").into());
        }
        Ok(self.output[..length].to_vec())
    }
}

/// Whether this build can encode Opus; decides the `audioCodecs` list.
pub fn available() -> bool {
    match OpusFrameEncoder::new(DEFAULT_BITRATE_BPS) {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(%error, "Opus encoder unavailable; offering PCM only");
            false
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::cast_precision_loss,
    reason = "metrics intentionally convert integers to floating point"
)]
mod tests {
    use super::*;

    fn tone(frame: usize) -> Vec<i16> {
        (0..FRAME_SAMPLES)
            .flat_map(|index| {
                let t = (frame * FRAME_SAMPLES + index) as f32 / SAMPLE_RATE as f32;
                let left = 0.4 * (2.0 * std::f32::consts::PI * 1_000.0 * t).sin();
                let right = 0.4 * (2.0 * std::f32::consts::PI * 3_000.0 * t).sin();
                [(left * 32_767.0) as i16, (right * 32_767.0) as i16]
            })
            .collect()
    }

    #[test]
    fn frames_are_fullband_stereo_celt_near_the_bitrate_target() {
        let mut encoder = OpusFrameEncoder::new(DEFAULT_BITRATE_BPS).unwrap();
        let packets: Vec<Vec<u8>> = (0..50)
            .map(|frame| encoder.encode(&tone(frame)).unwrap())
            .collect();
        // TOC 0xFC: CELT fullband 20 ms, stereo, one frame per packet.
        assert!(packets.iter().all(|packet| packet[0] == 0xFC));
        let kbps = packets.iter().map(Vec::len).sum::<usize>() * 8 / 1_000;
        assert!((140..=240).contains(&kbps), "{kbps} kbps for one second");
        assert!(encoder.encode(&[0; 10]).is_err(), "wrong frame size");
    }

    #[test]
    fn an_independent_decoder_reproduces_the_signal() {
        let mut encoder = OpusFrameEncoder::new(DEFAULT_BITRATE_BPS).unwrap();
        let mut reference = opus_decoder::OpusDecoder::new(SAMPLE_RATE, 2).unwrap();
        let mut sent = Vec::new();
        let mut received = Vec::new();
        for frame in 0..50 {
            let pcm = tone(frame);
            let packet = encoder.encode(&pcm).unwrap();
            let mut decoded = vec![0i16; FRAME_SAMPLES * 2];
            assert_eq!(
                reference.decode(&packet, &mut decoded, false).unwrap(),
                FRAME_SAMPLES
            );
            sent.extend(pcm);
            received.extend(decoded);
        }
        // The encoder's 6.5 ms lookahead (312 samples) delays the output.
        let lag = 312 * 2;
        let range = 9_600..(sent.len() - lag);
        let signal: f64 = range.clone().map(|i| f64::from(sent[i]).powi(2)).sum();
        let noise: f64 = range
            .map(|i| (f64::from(received[i + lag]) - f64::from(sent[i])).powi(2))
            .sum();
        let snr = 10.0 * (signal / noise).log10();
        assert!(snr > 10.0, "SNR {snr:.1} dB");
    }
}
