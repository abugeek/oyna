//! What a Drop sounds like on Windows: the shared sounds, through XAudio2.

use std::sync::mpsc::{Receiver, channel};

use oyna_drop::scene::{DropCue, DropSide};
use oyna_drop::sound::{SOUND_RATE, hum, sound};
use windows::Win32::Media::Audio::XAudio2::{
    IXAudio2, IXAudio2MasteringVoice, IXAudio2SourceVoice, XAUDIO2_BUFFER, XAUDIO2_COMMIT_NOW,
    XAUDIO2_DEFAULT_CHANNELS, XAUDIO2_DEFAULT_FREQ_RATIO, XAUDIO2_DEFAULT_SAMPLERATE,
    XAUDIO2_END_OF_STREAM, XAUDIO2_LOOP_INFINITE, XAUDIO2_USE_DEFAULT_PROCESSOR,
    XAudio2CreateWithVersionInfo,
};
use windows::Win32::Media::Audio::{AudioCategory_GameEffects, WAVE_FORMAT_PCM, WAVEFORMATEX};
use windows::core::PCWSTR;

/// `NTDDI_WIN10`: the version of XAudio2 to behave like.
const WINDOWS_10: u32 = 0x0A00_0000;

const CUES: [DropCue; 6] = [
    DropCue::Meet,
    DropCue::Part,
    DropCue::Send,
    DropCue::Land,
    DropCue::Saved,
    DropCue::Back,
];

type Sounds = (Vec<(DropCue, Vec<i16>)>, Vec<i16>);

/// Silent until the sounds are made, and for good when nothing can play them.
pub(super) struct Feel {
    made: Option<Receiver<Sounds>>,
    speaker: Option<Speaker>,
}

impl Feel {
    pub(super) fn new(side: DropSide) -> Self {
        let (sender, made) = channel();
        // They take a few milliseconds, which the screen does not have.
        let maker = std::thread::Builder::new()
            .name("oyna-drop-sounds".to_owned())
            .spawn(move || {
                let cues = CUES
                    .into_iter()
                    .filter_map(|cue| Some((cue, sound(cue, side)?)))
                    .collect();
                if sender.send((cues, hum())).is_err() {
                    tracing::debug!("the Drop was over before its sounds were made");
                }
            });
        if let Err(error) = &maker {
            tracing::warn!(%error, "a Drop has no sounds");
        }
        Self {
            made: maker.is_ok().then_some(made),
            speaker: None,
        }
    }

    pub(super) fn hum(&mut self, volume: f32, rate: f32) {
        if let Some(sounds) = self.made.as_ref().and_then(|made| made.try_recv().ok()) {
            self.made = None;
            self.speaker = Speaker::new(sounds)
                .inspect_err(|error| tracing::info!(%error, "a Drop stays silent"))
                .ok();
        }
        if let Some(speaker) = &self.speaker {
            speaker.hum(volume, rate);
        }
    }

    pub(super) fn play(&mut self, cue: DropCue) {
        if let Some(speaker) = &self.speaker {
            speaker.play(cue);
        }
    }
}

struct Voice {
    voice: IXAudio2SourceVoice,
    /// The engine reads these while the voice exists.
    samples: Vec<i16>,
}

struct Speaker {
    hum: Voice,
    cues: Vec<(DropCue, Voice)>,
    engine: IXAudio2,
}

impl Speaker {
    fn new((cues, hum): Sounds) -> windows::core::Result<Self> {
        let mut engine = None;
        // SAFETY: `engine` is a valid place for the new object.
        unsafe {
            XAudio2CreateWithVersionInfo(
                &raw mut engine,
                0,
                XAUDIO2_USE_DEFAULT_PROCESSOR,
                WINDOWS_10,
            )?;
        }
        let engine: IXAudio2 = engine.ok_or_else(windows::core::Error::empty)?;
        // Every sound goes through this one, and the engine keeps it.
        let mut master: Option<IXAudio2MasteringVoice> = None;
        // SAFETY: as above; the other arguments are plain values.
        unsafe {
            engine.CreateMasteringVoice(
                &raw mut master,
                XAUDIO2_DEFAULT_CHANNELS,
                XAUDIO2_DEFAULT_SAMPLERATE,
                0,
                PCWSTR::null(),
                None,
                AudioCategory_GameEffects,
            )?;
        }
        let speaker = Self {
            hum: Voice::new(&engine, hum)?,
            cues: cues
                .into_iter()
                .map(|(cue, samples)| Ok((cue, Voice::new(&engine, samples)?)))
                .collect::<windows::core::Result<_>>()?,
            engine,
        };
        let hum = &speaker.hum;
        // SAFETY: the voice is live, and its samples stay until it is destroyed.
        unsafe {
            hum.voice.SetVolume(0.0, XAUDIO2_COMMIT_NOW)?;
            hum.voice
                .SubmitSourceBuffer(&hum.buffer(XAUDIO2_LOOP_INFINITE), None)?;
            hum.voice.Start(0, XAUDIO2_COMMIT_NOW)?;
        }
        Ok(speaker)
    }

    fn hum(&self, volume: f32, rate: f32) {
        let rate = rate.clamp(0.1, XAUDIO2_DEFAULT_FREQ_RATIO);
        // SAFETY: the voice is live while `self` is.
        let set = unsafe {
            self.hum
                .voice
                .SetVolume(volume.clamp(0.0, 1.0), XAUDIO2_COMMIT_NOW)
                .and_then(|()| self.hum.voice.SetFrequencyRatio(rate, XAUDIO2_COMMIT_NOW))
        };
        if let Err(error) = set {
            tracing::debug!(%error, "the hum did not change");
        }
    }

    fn play(&self, cue: DropCue) {
        let Some((_, voice)) = self.cues.iter().find(|(other, _)| *other == cue) else {
            return;
        };
        // SAFETY: the voice is live, and its samples stay until it is destroyed.
        let played = unsafe {
            voice
                .voice
                .Stop(0, XAUDIO2_COMMIT_NOW)
                .and_then(|()| voice.voice.FlushSourceBuffers())
                .and_then(|()| voice.voice.SubmitSourceBuffer(&voice.buffer(0), None))
                .and_then(|()| voice.voice.Start(0, XAUDIO2_COMMIT_NOW))
        };
        if let Err(error) = played {
            tracing::debug!(%error, "a sound was not played");
        }
    }
}

impl Voice {
    fn new(engine: &IXAudio2, samples: Vec<i16>) -> windows::core::Result<Self> {
        #[allow(clippy::cast_possible_truncation)] // 1
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: SOUND_RATE,
            nAvgBytesPerSec: SOUND_RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut voice = None;
        // SAFETY: `voice` is a valid place for the new object, and `format` is
        // read during the call only.
        unsafe {
            engine.CreateSourceVoice(
                &raw mut voice,
                &raw const format,
                0,
                XAUDIO2_DEFAULT_FREQ_RATIO,
                None,
                None,
                None,
            )?;
        }
        let voice = voice.ok_or_else(windows::core::Error::empty)?;
        Ok(Self { voice, samples })
    }

    #[allow(clippy::cast_possible_truncation)] // A few seconds of sound.
    fn buffer(&self, loops: u32) -> XAUDIO2_BUFFER {
        XAUDIO2_BUFFER {
            Flags: XAUDIO2_END_OF_STREAM,
            AudioBytes: (self.samples.len() * 2) as u32,
            pAudioData: self.samples.as_ptr().cast(),
            LoopCount: loops,
            ..Default::default()
        }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        // SAFETY: live until here and used by nobody after it. This waits until
        // the engine no longer reads the samples.
        unsafe { self.voice.DestroyVoice() };
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        // The voices go next, then the engine. When it stands still they need
        // not wait for it one by one.
        // SAFETY: the engine is live while `self` is.
        unsafe { self.engine.StopEngine() };
    }
}
