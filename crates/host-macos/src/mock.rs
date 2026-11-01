//! A capture backend that replays an `--encodetest` clip.
//!
//! `--mock-stream PATH` is the Swift host's flag for "serve something without a
//! display": it replaces capture with a replayed clip, so the wire, the session
//! loop and every viewer can be tested on a locked screen, over SSH, or in CI.
//! The clip format is the one `--encodetest` writes
//! (`[u32 length][u8 keyframe][Annex-B access unit]`), so a host can make its own
//! fixture with `oyna-host --encodetest --seconds 5`.
//!
//! Only the pictures are synthetic. Encoding, transport, admission, input and
//! audio are the real code paths.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use oyna_host_engine::{
    CaptureConfig, CaptureHandle, CaptureTarget, DisplayInfo, DisplaySource, EncodedFrame,
    FrameSink,
};
use oyna_transport::codec::{Codec, CodecSet};

use crate::annexb::WireCodec;
use crate::sys;

/// One access unit of the clip.
#[derive(Debug, Clone)]
pub struct ClipFrame {
    /// Whether this is a keyframe.
    pub keyframe: bool,
    /// Annex-B bytes.
    pub data: Vec<u8>,
}

/// A display that does not exist, serving a clip instead.
#[derive(Debug, Clone)]
pub struct MockDisplaySource {
    frames: Arc<Vec<ClipFrame>>,
    codec: WireCodec,
    width: u32,
    height: u32,
    /// Frame rate the clip is replayed at when the engine does not override it.
    fps: u32,
}

impl MockDisplaySource {
    /// Parses `--encodetest` output.
    ///
    /// # Errors
    ///
    /// A message naming the file when it is missing, truncated or has no frames.
    pub fn load(path: &std::path::Path, codec: WireCodec, fps: u32) -> Result<Self, String> {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("mock stream {}: {error}", path.display()))?;
        let frames = parse_clip(&bytes)
            .map_err(|error| format!("mock stream {}: {error}", path.display()))?;
        // The clip carries no geometry, so the stream takes the viewer's
        // request; 1280x720 is the `--encodetest` default.
        Ok(Self {
            frames: Arc::new(frames),
            codec,
            width: 1280,
            height: 720,
            fps: fps.max(1),
        })
    }

    /// A mock display over frames the caller already has.
    #[must_use]
    pub fn from_frames(
        frames: Vec<ClipFrame>,
        codec: WireCodec,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Self {
        Self {
            frames: Arc::new(frames),
            codec,
            width: width.max(2) & !1,
            height: height.max(2) & !1,
            fps: fps.max(1),
        }
    }

    /// Number of access units in the clip.
    #[must_use]
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Frame rate the clip is replayed at when the engine asks for zero.
    #[must_use]
    pub const fn fps(&self) -> u32 {
        self.fps
    }
}

impl DisplaySource for MockDisplaySource {
    fn display_name(&self) -> &'static str {
        // Says plainly that the pixels are a replay, so a probe transcript is
        // never mistaken for a real capture.
        "Mock replay"
    }

    fn codecs(&self) -> CodecSet {
        let codec = match self.codec {
            WireCodec::H264 => Codec::H264,
            WireCodec::Hevc => Codec::Hevc,
        };
        CodecSet::EMPTY.with(codec)
    }

    fn display(&self, index: usize) -> Result<DisplayInfo, String> {
        if index > 1 {
            return Err(format!("mock stream has display 0 and 1, not {index}"));
        }
        Ok(DisplayInfo {
            index,
            width: self.width,
            height: self.height,
        })
    }

    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        if self.frames.is_empty() {
            return Err("mock stream has no frames".to_owned());
        }
        let stop = Arc::clone(&config.stop);
        let force_keyframe = Arc::clone(&config.force_keyframe);
        let epoch_us = Arc::clone(&config.epoch_us);
        let frames = Arc::clone(&self.frames);
        let fps = if config.fps == 0 {
            self.fps
        } else {
            config.fps.max(1)
        };
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("oyna-mock-stream".to_owned())
            .spawn(move || {
                sys::set_user_interactive_qos();
                if epoch_us.load(Ordering::Relaxed) == 0 {
                    epoch_us.store(sys::monotonic_now_us(), Ordering::Relaxed);
                }
                let frame_duration = Duration::from_micros(1_000_000 / u64::from(fps));
                let mut index = 0usize;
                // The clip loops and a forced keyframe rewinds it, but the
                // presentation timeline must not: a viewer would see time run
                // backwards.
                let mut tick = 0u64;
                while !thread_stop.load(Ordering::Relaxed) {
                    // The clip's own keyframe flags are honoured; a forced IDR
                    // restarts the clip from its first (key)frame.
                    let forced = force_keyframe.swap(false, Ordering::Relaxed);
                    if forced {
                        index = 0;
                    }
                    let frame = &frames[index % frames.len()];
                    let pts_us = tick * 1_000_000 / u64::from(fps);
                    tick = tick.wrapping_add(1);
                    let now = sys::monotonic_now_us();
                    sink.on_encoded(EncodedFrame {
                        data: &frame.data,
                        keyframe: frame.keyframe,
                        pts_us,
                        capture_host_us: now,
                        send_host_us: now,
                    });
                    index = index.wrapping_add(1);
                    std::thread::sleep(frame_duration);
                }
            })
            .map_err(|error| format!("mock stream thread: {error}"))?;
        Ok(Box::new(MockCaptureHandle {
            stop,
            thread: Some(handle),
        }))
    }
}

/// Stops the replay thread.
struct MockCaptureHandle {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CaptureHandle for MockCaptureHandle {
    fn reconfigure(&mut self, target: CaptureTarget) {
        // The clip is replayed at its own size; a viewer's resolution rung is
        // accepted and ignored, which is what a mock stream is for.
        tracing::info!(
            width = target.width,
            height = target.height,
            bitrate_bps = target.bitrate_bps,
            "mock stream ignores a reconfigure"
        );
    }

    fn set_bitrate_bps(&mut self, bitrate_bps: u32) {
        tracing::info!(bitrate_bps, "mock stream ignores a bitrate change");
    }

    fn set_fps(&mut self, fps: u32) {
        tracing::info!(fps, "mock stream ignores a frame-rate change");
    }

    fn request_keyframe(&mut self) {
        // The clip restarts at its keyframe on the next iteration.
        tracing::debug!("mock stream restarts the clip for a keyframe");
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("mock stream thread panicked");
        }
    }
}

impl Drop for MockCaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Parses the `--encodetest` record format.
///
/// # Errors
///
/// A message when a record header or payload runs past the end of the file.
pub fn parse_clip(bytes: &[u8]) -> Result<Vec<ClipFrame>, String> {
    let mut frames = Vec::new();
    let mut offset = 0usize;
    while offset + 5 <= bytes.len() {
        let length = u32::from_be_bytes(
            bytes[offset..offset + 4]
                .try_into()
                .map_err(|_| "truncated record length".to_owned())?,
        ) as usize;
        let keyframe = bytes[offset + 4] != 0;
        // The length counts the keyframe byte and the access unit, so the
        // record ends four bytes after its start plus that length.
        let data_start = offset + 5;
        let end = offset
            .checked_add(4)
            .and_then(|start| start.checked_add(length))
            .ok_or_else(|| "record length overflows".to_owned())?;
        if end > bytes.len() || end < data_start {
            return Err(format!(
                "record at byte {offset} claims {length} bytes, {} left",
                bytes.len() - offset
            ));
        }
        frames.push(ClipFrame {
            keyframe,
            data: bytes[data_start..end].to_vec(),
        });
        offset = end;
    }
    if frames.is_empty() {
        return Err("no frames in the clip".to_owned());
    }
    Ok(frames)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn clip_records_round_trip() {
        let mut bytes = Vec::new();
        let records: [(bool, &[u8]); 2] = [(true, b"\x00\x00\x00\x01\x67spss"), (false, b"delta")];
        for (keyframe, data) in records {
            bytes.extend_from_slice(&u32::try_from(data.len() + 1).unwrap().to_be_bytes());
            bytes.push(u8::from(keyframe));
            bytes.extend_from_slice(data);
        }
        let frames = parse_clip(&bytes).expect("parse");
        assert_eq!(frames.len(), 2);
        assert!(frames[0].keyframe);
        assert_eq!(frames[0].data, b"\x00\x00\x00\x01\x67spss");
        assert!(!frames[1].keyframe);
        assert_eq!(frames[1].data, b"delta");
    }

    #[test]
    fn a_truncated_clip_is_an_error() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&10u32.to_be_bytes());
        bytes.push(1);
        bytes.extend_from_slice(b"short");
        assert!(parse_clip(&bytes).is_err());
        assert!(parse_clip(&[]).is_err());
    }

    /// The frame sink the engine would be, counting what the replay delivered.
    #[derive(Default)]
    struct CountingSink {
        frames: Mutex<Vec<(bool, usize)>>,
    }

    impl FrameSink for CountingSink {
        fn on_encoded(&self, frame: EncodedFrame<'_>) {
            if let Ok(mut frames) = self.frames.lock() {
                frames.push((frame.keyframe, frame.data.len()));
            }
        }
    }

    #[tokio::test]
    async fn mock_capture_delivers_frames_at_the_requested_rate() {
        let source = MockDisplaySource::from_frames(
            vec![
                ClipFrame {
                    keyframe: true,
                    data: vec![0, 0, 0, 1, 0x67, 1, 2, 3],
                },
                ClipFrame {
                    keyframe: false,
                    data: vec![0, 0, 0, 1, 0x41, 4, 5],
                },
            ],
            WireCodec::H264,
            320,
            180,
            200,
        );
        let sink = Arc::new(CountingSink::default());
        let stop = Arc::new(AtomicBool::new(false));
        let mut handle = source
            .open(
                CaptureConfig {
                    display_index: 0,
                    display_width: 320,
                    display_height: 180,
                    width: 320,
                    height: 180,
                    fps: 200,
                    bitrate_bps: 1_000_000,
                    codec: 1,
                    encode_quality: false,
                    epoch_us: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                    stop: Arc::clone(&stop),
                    force_keyframe: Arc::new(AtomicBool::new(false)),
                },
                sink.clone(),
            )
            .expect("open mock capture");
        tokio::time::sleep(Duration::from_millis(60)).await;
        handle.stop();
        let frames = sink.frames.lock().expect("frames").clone();
        assert!(frames.len() >= 5, "only {} frames in 60 ms", frames.len());
        assert!(frames.iter().any(|(keyframe, _)| *keyframe));
        assert_eq!(source.display(0).expect("display").width, 320);
        assert!(source.display(2).is_err());
        assert!(stop.load(Ordering::Relaxed));
    }

    #[test]
    fn mock_codecs_are_the_clips_codec() {
        let frames = vec![ClipFrame {
            keyframe: true,
            data: vec![0, 0, 0, 1, 0x40, 1],
        }];
        let h264 = MockDisplaySource::from_frames(frames.clone(), WireCodec::H264, 320, 180, 30);
        assert_eq!(h264.codecs().txt_list(), "h264");
        let hevc = MockDisplaySource::from_frames(frames, WireCodec::Hevc, 320, 180, 30);
        assert_eq!(hevc.codecs().txt_list(), "hevc");
    }
}
