//! The macOS implementations of the engine's backend traits.
//!
//! One adapter per trait, all thin: capture and encode are in [`crate::capture`]
//! (ScreenCaptureKit + VideoToolbox), input in [`crate::input`] (CGEvent),
//! clipboard in [`crate::clipboard`] (NSPasteboard), prompts in
//! [`crate::prompter`]. The engine owns every protocol decision; nothing here
//! chooses what to send.
//!
//! System audio is real: [`MacAudioSource`] captures ScreenCaptureKit audio and
//! sends 20 ms PCM or Opus frames. [`real_media`] builds it next to the display
//! source that shares its media timeline; [`mac_backends`] itself takes the
//! audio backend as a parameter, because a replayed clip has no live timeline
//! and the wire tests need a session with audio off.

use std::sync::Arc;

use oyna_host_engine::{
    AudioSource, Backends, CaptureConfig, CaptureHandle, DisplayInfo, DisplaySource, FrameSink,
    HostPrompter, InputSource, NoopObserver, SessionPower,
};
use oyna_transport::codec::{Codec, CodecSet};

use crate::annexb::WireCodec;
use crate::audio::MacAudioSource;
use crate::capture::MacDisplaySource;
use crate::clipboard::MacClipboard;
use crate::clock::MacClock;
use crate::files::MacFileSinks;
use crate::input::MacInputSource;
use crate::mdns::DnsSdAdvertiser;
use crate::permissions::MacPermissions;
use crate::power::MacPower;
use crate::prompter::{CliPrompter, PromptSwitches};
use crate::timeline::MediaTimeline;
use crate::wake::MacWake;

/// Everything the engine needs from this Mac.
///
/// `display` and `input` are parameters because `--mock-stream` replaces the
/// display with a clip replayer and the tests replace input with a recorder;
/// every other backend is the real one.
pub fn mac_backends(
    display: Arc<dyn DisplaySource>,
    input: Arc<dyn InputSource>,
    switches: PromptSwitches,
) -> Backends {
    mac_backends_with_audio(display, input, None, switches)
}

/// [`mac_backends`] with a chosen audio backend.
///
/// `None` serves video only, which is what a replayed clip with no live
/// timeline uses and what the wire tests assert for the no-audio case.
pub fn mac_backends_with_audio(
    display: Arc<dyn DisplaySource>,
    input: Arc<dyn InputSource>,
    audio: Option<Arc<dyn AudioSource>>,
    switches: PromptSwitches,
) -> Backends {
    let gamepads = oyna_host_engine::gamepads_from(&oyna_host_engine::pad_keys::KeyboardPads::new(
        Arc::clone(&input),
    ));
    Backends {
        display,
        input,
        // A Mac has no virtual pad without an Apple-granted entitlement, so a
        // viewer's pad types and clicks here (left stick WASD, right stick
        // mouse). That needs keyboard and pointer permission, so a
        // controller-only guest is not offered pads on this host.
        gamepads,
        audio,
        audio_mute: Some(Arc::new(crate::audio_output::MacAudioOutputMute::new())),
        clipboard: Arc::new(MacClipboard),
        // Incoming files land in ~/Downloads/Oyna. Advertised only when that
        // folder can actually be prepared, so a viewer never sees a `files`
        // capability this Mac cannot honour.
        files: MacFileSinks::advertised(),
        // Plan 14 A: DNSServiceRegister against the system responder, with a
        // neutral label and today's rid. The shared `mdns-sd` responder
        // registers without error on macOS but publishes nothing.
        advertiser: Some(Arc::new(DnsSdAdvertiser::new())),
        clock: Arc::new(MacClock),
        prompter: Arc::new(CliPrompter::new(switches)) as Arc<dyn HostPrompter>,
        observer: Arc::new(NoopObserver),
        // Plan 17 WK1: hold `IOPMAssertion`s while a session is served, and
        // release them when the last one ends (the engine owns the count).
        power: Some(SessionPower::new(Arc::new(MacPower::new()))),
        // Plan 17 WK2: wake details are only ever sent to a trusted device.
        wake: Some(Arc::new(MacWake)),
        // Plan 09 M4: preflight probes for Screen Recording and Accessibility.
        // A missing grant is a warning, never a reason to refuse to start.
        permissions: Some(Arc::new(MacPermissions)),
        // Plan 02 M5: the Mac host has no full-screen detector yet, so the
        // session never enters game mode on its own.
        fullscreen: None,
        // Plan 11: matching the viewer's screen needs a virtual display, which
        // is Windows-only for now.
        display_selector: None,
        // Plan 07 M6: the Mac host cannot read its own cursor yet.
        cursor: None,
        drops: None,
        coordinator: None,
    }
}

/// The real ScreenCaptureKit + VideoToolbox backend.
#[must_use]
pub fn real_display(show_cursor: bool, quality_factor: f64) -> Arc<dyn DisplaySource> {
    Arc::new(
        MacDisplaySource::new()
            .with_show_cursor(show_cursor)
            .with_quality_factor(quality_factor),
    )
}

/// The real capture and audio backends, sharing one media timeline.
///
/// They must be built together: the video encoder fixes the timeline's origin
/// on its first frame and the audio thread stamps every packet against it, so a
/// display and an audio source with different timelines would put sound and
/// picture on two clocks.
#[must_use]
pub fn real_media(
    show_cursor: bool,
    quality_factor: f64,
    display_index: usize,
    match_refresh: bool,
) -> (Arc<dyn DisplaySource>, Arc<dyn AudioSource>) {
    real_media_with_pause(
        show_cursor,
        quality_factor,
        display_index,
        match_refresh,
        None,
    )
}

/// [`real_media`] with a shared pause flag (the menu bar's Pause).
///
/// While the flag is set, both capture and the audio pipeline drop their
/// frames before encoding, so the viewer keeps the last picture and no CPU is
/// spent encoding frames nobody will see.
#[must_use]
pub fn real_media_with_pause(
    show_cursor: bool,
    quality_factor: f64,
    display_index: usize,
    match_refresh: bool,
    pause: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> (Arc<dyn DisplaySource>, Arc<dyn AudioSource>) {
    static WARMUP: std::sync::Once = std::sync::Once::new();
    let timeline = MediaTimeline::new();
    let display: Arc<dyn DisplaySource> = Arc::new(
        MacDisplaySource::new()
            .with_show_cursor(show_cursor)
            .with_quality_factor(quality_factor)
            .with_pause(pause.clone())
            .with_match_refresh(match_refresh)
            .with_timeline(Arc::clone(&timeline)),
    );
    // Initialize both native services once without starting capture, submitting
    // pixels or retaining a stream or encoder between sessions.
    WARMUP.call_once(|| {
        let source = Arc::clone(&display);
        if let Err(error) = std::thread::Builder::new()
            .name("oyna-video-warmup".into())
            .spawn(move || {
                if !crate::sys::preflight_screen_recording() {
                    return;
                }
                if source.codecs().contains(Codec::H264) {
                    crate::encoder::prepare_hardware();
                }
                if let Err(error) = crate::sys::prepare_capture() {
                    tracing::debug!(%error, "ScreenCaptureKit warmup unavailable");
                }
            })
        {
            tracing::debug!(%error, "encoder warmup unavailable");
        }
    });
    let audio: Arc<dyn AudioSource> =
        Arc::new(MacAudioSource::new(display_index, timeline).with_pause(pause));
    (display, audio)
}

/// The real CGEvent injector for the display the engine streams.
#[must_use]
pub fn real_input(display_index: usize) -> Arc<dyn InputSource> {
    Arc::new(MacInputSource::new(display_index))
}

/// `--codec h264|hevc`: serve only that codec.
///
/// The engine negotiates from the viewer's hello, so the restriction is
/// expressed where it belongs — in the host's advertised codec set. A viewer
/// that cannot decode the codec then gets the protocol's "no common codec"
/// reply instead of a stream it cannot play.
#[must_use]
pub fn restrict_codec(
    display: Arc<dyn DisplaySource>,
    codec: Option<WireCodec>,
) -> Arc<dyn DisplaySource> {
    match codec {
        None => display,
        Some(codec) => Arc::new(FixedCodec { display, codec }),
    }
}

/// `--max-width` / `--max-height`: cap what the host reports as the display
/// size.
///
/// The engine clamps a viewer's request to the size the backend reports, so
/// shrinking the report here is how the operator's ceiling reaches the stream
/// without a second negotiation. Aspect ratio is preserved and the result is
/// even, exactly like `--selftest` uses [`crate::displays::fit_size`].
#[must_use]
pub fn limit_size(
    display: Arc<dyn DisplaySource>,
    max_width: u32,
    max_height: u32,
) -> Arc<dyn DisplaySource> {
    if max_width == 0 && max_height == 0 {
        return display;
    }
    Arc::new(LimitedSize {
        display,
        max_width,
        max_height,
    })
}

/// A [`DisplaySource`] that reports a capped display size.
struct LimitedSize {
    display: Arc<dyn DisplaySource>,
    max_width: u32,
    max_height: u32,
}

impl std::fmt::Debug for LimitedSize {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LimitedSize")
            .field("max_width", &self.max_width)
            .field("max_height", &self.max_height)
            .finish_non_exhaustive()
    }
}

impl DisplaySource for LimitedSize {
    fn codecs(&self) -> CodecSet {
        self.display.codecs()
    }

    fn display_name(&self) -> &'static str {
        self.display.display_name()
    }

    fn prepare_display(&self, index: usize) {
        self.display.prepare_display(index);
    }

    fn display(&self, index: usize) -> Result<DisplayInfo, String> {
        let native = self.display.display(index)?;
        let (width, height) =
            crate::displays::fit_size(native.width, native.height, self.max_width, self.max_height);
        Ok(DisplayInfo {
            index,
            width,
            height,
        })
    }

    fn displays(&self) -> Result<Vec<DisplayInfo>, String> {
        Ok(self
            .display
            .displays()?
            .into_iter()
            .map(|native| {
                let (width, height) = crate::displays::fit_size(
                    native.width,
                    native.height,
                    self.max_width,
                    self.max_height,
                );
                DisplayInfo {
                    index: native.index,
                    width,
                    height,
                }
            })
            .collect())
    }

    fn supports_multi_display(&self) -> bool {
        self.display.supports_multi_display()
    }

    fn match_refresh(&self, index: usize, width: u32, height: u32, fps: u32) -> Option<u32> {
        self.display.match_refresh(index, width, height, fps)
    }

    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        self.display.open(config, sink)
    }
}

/// A [`DisplaySource`] that advertises exactly one codec.
struct FixedCodec {
    display: Arc<dyn DisplaySource>,
    codec: WireCodec,
}

impl std::fmt::Debug for FixedCodec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FixedCodec")
            .field("codec", &self.codec)
            .finish_non_exhaustive()
    }
}

impl DisplaySource for FixedCodec {
    fn display_name(&self) -> &'static str {
        self.display.display_name()
    }

    fn codecs(&self) -> CodecSet {
        let codec = match self.codec {
            WireCodec::H264 => Codec::H264,
            WireCodec::Hevc => Codec::Hevc,
        };
        if self.display.codecs().contains(codec) {
            CodecSet::EMPTY.with(codec)
        } else {
            tracing::warn!(
                requested = self.codec.wire_id(),
                available = %self.display.codecs().txt_list(),
                "--codec asks for a codec this Mac cannot encode"
            );
            CodecSet::EMPTY
        }
    }

    fn prepare_display(&self, index: usize) {
        self.display.prepare_display(index);
    }

    fn display(&self, index: usize) -> Result<DisplayInfo, String> {
        self.display.display(index)
    }

    fn displays(&self) -> Result<Vec<DisplayInfo>, String> {
        self.display.displays()
    }

    fn supports_multi_display(&self) -> bool {
        self.display.supports_multi_display()
    }

    fn match_refresh(&self, index: usize, width: u32, height: u32, fps: u32) -> Option<u32> {
        self.display.match_refresh(index, width, height, fps)
    }

    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        self.display.open(config, sink)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::mock::{ClipFrame, MockDisplaySource};

    fn mock(width: u32, height: u32) -> Arc<dyn DisplaySource> {
        Arc::new(MockDisplaySource::from_frames(
            vec![ClipFrame {
                keyframe: true,
                data: vec![0, 0, 0, 1, 0x67, 1],
            }],
            WireCodec::H264,
            width,
            height,
            30,
        ))
    }

    #[test]
    fn a_size_cap_reaches_the_size_the_engine_streams() {
        let capped = limit_size(mock(3840, 2160), 1920, 1080);
        let info = capped.display(0).expect("display");
        assert_eq!((info.width, info.height), (1920, 1080));
        // A cap that only limits height still keeps the aspect ratio.
        let capped = limit_size(mock(3840, 2160), 0, 1080);
        let info = capped.display(0).expect("display");
        assert_eq!((info.width, info.height), (1920, 1080));
        // No cap is a no-op, not a wrapper.
        let native = mock(1280, 720);
        assert_eq!(
            limit_size(Arc::clone(&native), 0, 0)
                .display(0)
                .expect("display"),
            DisplayInfo {
                index: 0,
                width: 1280,
                height: 720
            }
        );
    }

    #[test]
    fn a_codec_restriction_is_the_advertised_set() {
        let h264 = restrict_codec(mock(1280, 720), Some(WireCodec::H264));
        assert_eq!(h264.codecs().txt_list(), "h264");
        let hevc = restrict_codec(mock(1280, 720), Some(WireCodec::Hevc));
        // The mock only encodes H.264, so asking for HEVC leaves nothing to
        // negotiate rather than promising a codec that cannot start.
        assert_eq!(hevc.codecs().txt_list(), "");
        let auto = restrict_codec(mock(1280, 720), None);
        assert_eq!(auto.codecs().txt_list(), "h264");
    }
}
