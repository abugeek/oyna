//! Audio negotiation (control 21) and OYN2 audio jitter, ported from the Tauri
//! viewer.
//!
//! The webview says whether audio is on and whether it decodes Opus; the host
//! says in its capabilities whether it encodes Opus. Opus is requested only
//! when both are true, so an old host or an old decoder keeps PCM. The value is
//! re-sent when capabilities change it, and never re-sent unchanged.

use std::time::Instant;

use oyna_transport::{
    AUDIO_ENCODING_OPUS, AudioDatagram, AudioJitter, AudioJitterConfig, ReleasedAudio,
};

/// Control 21: audio off.
pub(crate) const AUDIO_OFF: u32 = 0;
/// Control 21: PCM.
pub(crate) const AUDIO_PCM: u32 = 1;
/// Control 21: Opus.
pub(crate) const AUDIO_OPUS: u32 = 2;

const fn audio_control_value(enabled: bool, client_opus: bool, host_opus: bool) -> u32 {
    if !enabled {
        AUDIO_OFF
    } else if client_opus && host_opus {
        AUDIO_OPUS
    } else {
        AUDIO_PCM
    }
}

/// What this session has asked for, and what the host offered.
#[derive(Debug, Default)]
pub(crate) struct AudioNegotiation {
    pub(crate) enabled: bool,
    pub(crate) client_opus: bool,
    host_opus: bool,
    /// Last control 21 value sent, so repeated calls do not resend it.
    sent: Option<u32>,
}

impl AudioNegotiation {
    pub(crate) const fn value(&self) -> u32 {
        audio_control_value(self.enabled, self.client_opus, self.host_opus)
    }

    /// The value to send now, if it differs from the last one sent.
    pub(crate) fn pending(&mut self) -> Option<u32> {
        let value = self.value();
        if self.sent == Some(value) {
            return None;
        }
        self.sent = Some(value);
        Some(value)
    }

    /// Record the host's audio codecs and return the new control value when the
    /// person already chose and the choice changes.
    ///
    /// Before the shell calls `set_audio` nothing is sent: its first call sends
    /// the initial value, as the Tauri client does.
    pub(crate) fn note_host_opus(&mut self, host_opus: bool) -> Option<u32> {
        self.host_opus = host_opus;
        if self.sent.is_some() {
            self.pending()
        } else {
            None
        }
    }

    /// Record the shell's choice and return the value to send.
    pub(crate) fn set(&mut self, enabled: bool, client_opus: bool) -> Option<u32> {
        self.enabled = enabled;
        self.client_opus = client_opus;
        self.pending()
    }

    /// Forget what was sent, because a resumed host session has not been told
    /// yet. The shell re-calls `set_audio` on the resumed streaming state.
    pub(crate) fn reset(&mut self) {
        self.sent = None;
    }
}

/// OYN2 audio datagrams in, sequence-ordered Opus frames out.
#[derive(Debug)]
pub(crate) struct UdpAudio {
    jitter: AudioJitter,
    sample_rate: u32,
    channels: u8,
}

impl UdpAudio {
    pub(crate) fn new() -> Self {
        Self {
            jitter: AudioJitter::new(AudioJitterConfig::default()),
            sample_rate: 0,
            channels: 0,
        }
    }

    /// Frames still waiting for a predecessor, and the counters a shell logs.
    pub(crate) fn stats(&self) -> oyna_transport::AudioJitterStats {
        self.jitter.stats()
    }

    pub(crate) fn push(&mut self, datagram: &AudioDatagram, now: Instant) {
        if datagram.encoding != AUDIO_ENCODING_OPUS {
            return;
        }
        self.sample_rate = datagram.sample_rate;
        self.channels = datagram.channels;
        self.jitter.push(&datagram.frames, now);
    }

    pub(crate) fn release(&mut self, now: Instant) -> Vec<ReleasedAudio> {
        self.jitter.pop(now)
    }

    pub(crate) fn nack(&mut self, now: Instant) -> Option<oyna_transport::NackRequest> {
        self.jitter.nack(now)
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        if self.sample_rate == 0 {
            48_000
        } else {
            self.sample_rate
        }
    }

    pub(crate) fn channels(&self) -> u8 {
        if self.channels == 0 { 2 } else { self.channels }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn opus_is_asked_for_only_when_both_sides_have_it() {
        let mut audio = AudioNegotiation::default();
        assert_eq!(audio.set(true, true), Some(AUDIO_PCM), "no host answer yet");
        assert_eq!(audio.set(true, true), None, "unchanged is not resent");
        assert_eq!(audio.note_host_opus(true), Some(AUDIO_OPUS));
        assert_eq!(audio.set(false, true), Some(AUDIO_OFF));
        assert_eq!(audio.set(true, false), Some(AUDIO_PCM));
    }

    #[test]
    fn a_resume_resends_the_audio_choice() {
        let mut audio = AudioNegotiation::default();
        audio.note_host_opus(true);
        assert_eq!(audio.set(true, true), Some(AUDIO_OPUS));
        assert_eq!(audio.set(true, true), None, "unchanged is not resent");
        audio.reset();
        assert_eq!(audio.set(true, true), Some(AUDIO_OPUS));
    }

    #[test]
    fn a_host_that_offers_opus_before_the_choice_does_not_send_yet() {
        let mut audio = AudioNegotiation::default();
        assert_eq!(audio.note_host_opus(true), None);
        assert_eq!(audio.set(true, true), Some(AUDIO_OPUS));
    }
}
