//! 48 kHz stereo Opus for negotiated host audio (PROTOCOL.md, "Opus audio
//! negotiation"). This is the one encoder path every desktop host uses, so a
//! change here reaches Windows and macOS together and the packets are identical
//! for the same input.
//!
//! Encoding uses `opus-rs`, a pure-Rust port of libopus 1.6, so no host needs
//! cmake or a C toolchain. Its CELT output decodes with AudioToolbox, Android
//! MediaCodec and WebCodecs like libopus output does.
//!
//! What is tuned, and what is deliberately left alone:
//! - 20 ms frames, fullband stereo CELT (`Application::Audio`), complexity 10.
//! - 128 kbps default, constrained VBR (the library default for CELT): packets
//!   stay bounded for the datagram path while quiet passages cost less.
//! - `packet_loss_perc` and in-band FEC are left at 0 / off. In this library
//!   neither reaches the CELT layer, so setting them would change nothing;
//!   loss is handled by the transport (redundancy, NACK) and the viewers'
//!   concealment instead.

use std::fmt;

/// Sample rate the host always sends.
pub const SAMPLE_RATE: u32 = 48_000;
/// Channel count the host always sends.
pub const CHANNELS: u8 = 2;
/// 20 ms at 48 kHz.
pub const FRAME_SAMPLES: usize = 960;
/// Duration of one frame, in microseconds.
pub const FRAME_DURATION_US: u32 = 20_000;
/// Default Opus bitrate in kbps, the single source for every host and CLI.
pub const DEFAULT_BITRATE_KBPS: u32 = 128;
/// [`DEFAULT_BITRATE_KBPS`] in bits per second.
pub const DEFAULT_BITRATE_BPS: i32 = 128_000;
/// Largest Opus packet RFC 6716 can produce.
const MAX_PACKET_BYTES: usize = 1_275;

/// Encodes consecutive 20 ms frames of one stream.
///
/// A new stream (audio re-enabled, encoding switched) gets a new encoder so no
/// stale predictor state leaks in.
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
    /// Creates an encoder for `bitrate_bps`.
    ///
    /// # Errors
    ///
    /// A message when `opus-rs` refuses the configuration.
    pub fn new(bitrate_bps: i32) -> Result<Self, String> {
        let mut encoder =
            opus_rs::OpusEncoder::new(48_000, usize::from(CHANNELS), opus_rs::Application::Audio)
                .map_err(|error| format!("create Opus encoder: {error}"))?;
        encoder.bitrate_bps = bitrate_bps;
        // The library defaults to complexity 9; the Windows host asks for the
        // maximum, which spends the most effort on analysis. One stereo frame
        // per 20 ms is cheap at either setting, and matching Windows keeps the
        // packets identical for the same input.
        encoder.complexity = 10;
        Ok(Self {
            encoder,
            output: vec![0; MAX_PACKET_BYTES],
        })
    }

    /// Encodes one frame of interleaved stereo PCM16 into one Opus packet.
    ///
    /// # Errors
    ///
    /// A message when the frame is not exactly 20 ms, or the encoder fails.
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, String> {
        let expected = FRAME_SAMPLES * usize::from(CHANNELS);
        if pcm.len() != expected {
            return Err(format!(
                "Opus frame has {} samples, expected {expected}",
                pcm.len()
            ));
        }
        let length = self
            .encoder
            .encode_i16(pcm, FRAME_SAMPLES, &mut self.output)
            .map_err(|error| format!("Opus encode: {error}"))?;
        if length == 0 || length > MAX_PACKET_BYTES {
            return Err(format!("Opus encoder produced {length} bytes"));
        }
        Ok(self.output[..length].to_vec())
    }
}

/// Whether this build can encode Opus; decides the `audioCodecs` list.
#[must_use]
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
#[allow(clippy::cast_precision_loss, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// 20 ms of two tones: 1 kHz left, 3 kHz right, at -8 dBFS.
    pub(crate) fn tone(frame: usize) -> Vec<i16> {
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
        println!(
            "opus tone: 50 packets, {kbps} kbps, TOC {:#04x}",
            packets[0][0]
        );
        assert!((95..=170).contains(&kbps), "{kbps} kbps for one second");
        assert!(encoder.encode(&[0; 10]).is_err(), "wrong frame size");
    }

    #[test]
    fn an_independent_decoder_reproduces_the_signal() {
        let mut encoder = OpusFrameEncoder::new(DEFAULT_BITRATE_BPS).unwrap();
        let mut reference = opus_decoder::OpusDecoder::new(SAMPLE_RATE, 2).unwrap();
        let mut sent = Vec::new();
        let mut received = Vec::new();
        let mut silent_packets = 0;
        for frame in 0..50 {
            let pcm = tone(frame);
            let packet = encoder.encode(&pcm).unwrap();
            let mut decoded = vec![0i16; FRAME_SAMPLES * 2];
            assert_eq!(
                reference.decode(&packet, &mut decoded, false).unwrap(),
                FRAME_SAMPLES
            );
            if decoded.iter().all(|sample| *sample == 0) {
                silent_packets += 1;
            }
            sent.extend(pcm);
            received.extend(decoded);
        }
        assert_eq!(silent_packets, 0, "a decoded tone packet was all zeros");
        // The encoder's 6.5 ms lookahead (312 samples) delays the output.
        let lag = 312 * 2;
        let range = 9_600..(sent.len() - lag);
        let signal: f64 = range.clone().map(|i| f64::from(sent[i]).powi(2)).sum();
        let noise: f64 = range
            .map(|i| (f64::from(received[i + lag]) - f64::from(sent[i])).powi(2))
            .sum();
        let snr = 10.0 * (signal / noise).log10();
        println!("opus round trip: 50 packets, SNR {snr:.1} dB");
        assert!(snr > 10.0, "SNR {snr:.1} dB");
    }

    #[test]
    fn the_encoder_is_available() {
        assert!(available(), "opus-rs must build and run here");
    }
}
