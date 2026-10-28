use super::CaptureFlags;
use super::CaptureHub;
use super::clock::host_monotonic_us;
use super::converter::Converter;
use super::converter::copy_texture_to_encoder;
use super::converter::render_converter;
use super::converter::sync_encoder_texture;
use super::encode::encode_and_send;
use super::encode::initialize_encoder;
use super::micros_u32;
use super::sync_sessions;
use crate::error::CaptureError;
use nvenc::bitstream::BitStream;
use nvenc::encoder::Encoder;
use nvenc::encoder::RegisteredResource;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows_capture::dxgi_duplication_api::DxgiDuplicationApi;
use windows_capture::dxgi_duplication_api::DxgiDuplicationFormat;
use windows_capture::monitor::Monitor;
pub(super) enum ActiveEncoder {
    Nvenc {
        encoder: Encoder,
        registered: RegisteredResource,
        bitstream: BitStream,
    },
    Wmf {
        encoder: crate::wmf::WmfH264Encoder,
        staging_texture: ID3D11Texture2D,
    },
}

pub(super) struct EncoderState {
    pub(super) active: ActiveEncoder,
    pub(super) converter: Converter,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) bitrate_bps: u32,
    pub(super) fps: u32,
    pub(super) frame_count: u64,
    pub(super) gop: u64,
    pub(super) last_encoded_capture_us: Option<u64>,
    pub(super) last_copied_capture_us: Option<u64>,
    pub(super) last_log: Instant,
    pub(super) captured_since_log: u64,
    pub(super) encoded_since_log: u64,
    pub(super) encode_us_since_log: u64,
}

/// One viewer's NVENC session on the shared desktop duplication.
pub(super) struct SessionPipeline {
    pub(super) flags: Arc<CaptureFlags>,
    pub(super) released: Arc<AtomicBool>,
    pub(super) state: Option<EncoderState>,
    pub(super) previous_acquisition_us: Option<u64>,
    pub(super) last_restart_attempt: Option<Instant>,
    /// After an encoder failure, wait before rebuilding so a persistent error
    /// cannot spin NVENC session creation at frame rate.
    pub(super) retry_after: Option<Instant>,
}

impl SessionPipeline {
    pub(super) fn new(flags: Arc<CaptureFlags>, released: Arc<AtomicBool>) -> Self {
        Self {
            flags,
            released,
            state: None,
            previous_acquisition_us: None,
            last_restart_attempt: None,
            retry_after: None,
        }
    }

    pub(super) fn reset_after_capture_loss(&mut self) {
        self.state = None;
        self.previous_acquisition_us = None;
        self.flags.force_keyframe.store(true, Ordering::Relaxed);
    }

    fn fail(&mut self, error: &dyn std::fmt::Display) {
        tracing::warn!(%error, "viewer encoder failed; rebuilding its NVENC session");
        self.state = None;
        self.flags.force_keyframe.store(true, Ordering::Relaxed);
        self.retry_after = Some(Instant::now() + Duration::from_secs(1));
    }

    /// When the capture loop next needs to service this pipeline, in the
    /// `capture_host_us` timebase.
    pub(super) fn next_deadline_us(&self, now_us: u64) -> u64 {
        if let Some(at) = self.retry_after
            && let Some(remaining) = at.checked_duration_since(Instant::now())
        {
            let remaining_us = u64::try_from(remaining.as_micros()).unwrap_or(u64::MAX);
            return now_us.saturating_add(remaining_us);
        }
        let desired_fps = self.flags.desired_fps.load(Ordering::Relaxed).clamp(1, 240);
        let frame_interval_us = 1_000_000 / u64::from(desired_fps);
        pipeline_deadline_us(
            self.state.is_some(),
            self.state.as_ref().and_then(|s| s.last_encoded_capture_us),
            self.state.as_ref().and_then(|s| s.last_copied_capture_us),
            frame_interval_us,
            now_us,
        )
    }
}

impl Drop for SessionPipeline {
    fn drop(&mut self) {
        // Encoder resources go first (field order), then wake `stop()`.
        self.state = None;
        self.released.store(true, Ordering::Release);
    }
}

/// What every viewer's pipeline needs from the shared duplication.
struct SharedSource<'a> {
    device: &'a ID3D11Device,
    desc: &'a D3D11_TEXTURE2D_DESC,
    /// Latest desktop frame, so a viewer that joins an idle desktop still gets
    /// a picture (Desktop Duplication only delivers changes).
    last_frame: Option<&'a ID3D11Texture2D>,
}

impl SessionPipeline {
    fn step(
        &mut self,
        source: Option<&SharedSource<'_>>,
        frame: Option<&windows_capture::dxgi_duplication_api::DxgiDuplicationFrame<'_>>,
        capture_host_us: u64,
    ) -> Result<(), CaptureError> {
        if self.retry_after.is_some_and(|at| Instant::now() < at) {
            return Ok(());
        }
        self.retry_after = None;
        let flags = Arc::clone(&self.flags);
        let flags = &*flags;
        let desired_fps = flags.desired_fps.load(Ordering::Relaxed).clamp(1, 240);
        let frame_interval_us = 1_000_000 / u64::from(desired_fps);

        // ABR/client controls update these atomics from the TCP reader thread.
        // Rebuilding the NVENC session is the only way the current nvenc
        // wrapper can change bitrate, resolution, or frame rate on Windows.
        // Keep the previously converted source texture so a static desktop
        // continues streaming immediately instead of going black until the
        // next desktop update.
        let desired_width = flags.desired_width.load(Ordering::Relaxed).max(2) & !1;
        let desired_height = flags.desired_height.load(Ordering::Relaxed).max(2) & !1;
        let desired_bitrate = flags.desired_bitrate_bps.load(Ordering::Relaxed);
        if let Some(current) = self.state.as_ref() {
            let resolution_changed =
                current.width != desired_width || current.height != desired_height;
            let fps_changed = current.fps != desired_fps;
            // Damp bitrate adjustments: minor fluctuations (< 20%) are absorbed by NVENC rate control / VBV
            // without incurring full encoder teardown and keyframe bursts that cause visible stutter.
            let bitrate_diff = current.bitrate_bps.abs_diff(desired_bitrate);
            let bitrate_significantly_changed = bitrate_diff > (current.bitrate_bps / 5);
            let changed = resolution_changed || fps_changed || bitrate_significantly_changed;
            if changed
                && self
                    .last_restart_attempt
                    .is_none_or(|last| last.elapsed() >= Duration::from_millis(600))
            {
                self.last_restart_attempt = Some(Instant::now());
                if let Some(source) = source {
                    let reused_source = if current.converter.direct_copy {
                        current.converter.encoder_texture.clone()
                    } else {
                        current.converter.source.clone()
                    };
                    match initialize_encoder(
                        source.device,
                        source.desc,
                        desired_fps,
                        flags.codec,
                        desired_width,
                        desired_height,
                        desired_bitrate,
                        Some(&reused_source),
                        flags.encode_quality,
                    ) {
                        Ok(mut next) => {
                            // SAFETY: `source.device` is the live D3D11 device
                            // that owns the textures used by this pipeline.
                            if let Ok(context) = unsafe { source.device.GetImmediateContext() } {
                                render_converter(&next.converter, &context);
                                sync_encoder_texture(&next.converter, &context);
                            }
                            next.last_encoded_capture_us = Some(capture_host_us);
                            next.last_copied_capture_us = Some(capture_host_us);
                            flags.force_keyframe.store(true, Ordering::Relaxed);
                            tracing::info!(
                                width = next.width,
                                height = next.height,
                                bitrate_bps = next.bitrate_bps,
                                fps = next.fps,
                                "NVENC reconfigured by client/ABR control"
                            );
                            self.state = Some(next);
                        }
                        Err(error) => {
                            tracing::warn!(%error, "NVENC reconfigure failed; keeping current encoder");
                        }
                    }
                }
            }
        }

        let Some(frame) = frame else {
            // Desktop Duplication only produces a frame when the desktop
            // changes. Re-encode the last texture at the target cadence so a
            // static desktop still streams instead of freezing after one frame.
            if self.state.is_none()
                && let Some(source) = source
                && let Some(last) = source.last_frame
            {
                // A viewer joining an idle desktop: seed from the
                // newest captured frame instead of waiting for a change.
                let mut state = initialize_encoder(
                    source.device,
                    source.desc,
                    desired_fps,
                    flags.codec,
                    desired_width,
                    desired_height,
                    desired_bitrate,
                    None,
                    flags.encode_quality,
                )?;
                // SAFETY: `source.device` is the live D3D11 device that
                // created `last` and the converter textures.
                if let Ok(context) = unsafe { source.device.GetImmediateContext() } {
                    copy_texture_to_encoder(&mut state, &context, last);
                }
                self.state = Some(state);
            }
            if let Some(state) = self.state.as_mut() {
                let due = state
                    .last_encoded_capture_us
                    .is_none_or(|last| capture_host_us.saturating_sub(last) >= frame_interval_us);
                if due {
                    state.last_encoded_capture_us = Some(capture_host_us);
                    encode_and_send(state, flags, capture_host_us, 0)?;
                }
            }
            return Ok(());
        };

        let Some(source) = source else {
            return Ok(());
        };
        if self.state.is_none() {
            self.state = Some(initialize_encoder(
                source.device,
                source.desc,
                desired_fps,
                flags.codec,
                desired_width,
                desired_height,
                desired_bitrate,
                None,
                flags.encode_quality,
            )?);
        }
        let Some(state) = self.state.as_mut() else {
            return Ok(());
        };
        let acquisition_gap_us = self
            .previous_acquisition_us
            .map_or(0, |previous| capture_host_us.saturating_sub(previous));
        self.previous_acquisition_us = Some(capture_host_us);
        state.captured_since_log = state.captured_since_log.saturating_add(1);
        let encode_due = state
            .last_encoded_capture_us
            .is_none_or(|last| capture_host_us.saturating_sub(last) >= frame_interval_us);
        // Keep the encoder input at the newest desktop frame even when this
        // acquisition is not due for encoding. On 70 Hz desktops the next frame
        // can always arrive just under the 60 Hz deadline; skipping the copy
        // here leaves NVENC re-encoding a single stale frame forever. Copy at
        // most slightly faster than the encode cadence so a 300 Hz desktop does
        // not turn into a 300 Hz GPU copy loop.
        let copy_due = state
            .last_copied_capture_us
            .is_none_or(|last| capture_host_us.saturating_sub(last) >= frame_interval_us * 3 / 4);
        let mut capture_us = 0u32;
        if copy_due || encode_due {
            state.last_copied_capture_us = Some(capture_host_us);
            let capture_start = Instant::now();
            copy_texture_to_encoder(state, frame.device_context(), frame.texture());
            capture_us = micros_u32(capture_start.elapsed());
        }
        if !encode_due {
            return Ok(());
        }
        state.last_encoded_capture_us = Some(capture_host_us);

        // The caller keeps the duplication frame alive until every viewer has
        // consumed its copy; releasing it first can let the GPU copy race with
        // DXGI recycling the source and produce a black frame.
        encode_and_send(state, flags, capture_host_us, capture_us)?;
        // Duplication can wake only when the desktop changes (for example at
        // 60 Hz on a static test desktop). If the acquisition gap is longer than
        // 1.5 frame intervals, encode a duplicate with the next frame's PTS so
        // the stream still reaches the negotiated rate.
        if acquisition_gap_us > frame_interval_us * 3 / 2 {
            encode_and_send(
                state,
                flags,
                capture_host_us.saturating_add(frame_interval_us),
                0,
            )?;
            state.last_encoded_capture_us = Some(capture_host_us);
        }
        Ok(())
    }
}

fn create_last_frame_texture(
    device: &ID3D11Device,
    desc: &D3D11_TEXTURE2D_DESC,
) -> Option<ID3D11Texture2D> {
    let mut create = *desc;
    create.BindFlags = 0;
    create.Usage = D3D11_USAGE_DEFAULT;
    create.CPUAccessFlags = 0;
    create.MiscFlags = 0;
    let mut texture = None;
    // SAFETY: `create` is a valid texture description for this device and
    // `texture` is a valid out-pointer that lives until the call returns.
    let created =
        unsafe { device.CreateTexture2D(&raw const create, None, Some(&raw mut texture)) };
    if let Err(error) = created {
        tracing::warn!(%error, "last-frame texture unavailable; late joiners wait for a desktop change");
        return None;
    }
    texture
}

/// Next wake-up for one pipeline in the `capture_host_us` timebase. A
/// pipeline without encoder state (or without its first timestamps) must be
/// serviced on the next iteration, so the deadline is "now".
pub(super) fn pipeline_deadline_us(
    has_state: bool,
    last_encoded_us: Option<u64>,
    last_copied_us: Option<u64>,
    frame_interval_us: u64,
    now_us: u64,
) -> u64 {
    if !has_state {
        return now_us;
    }
    match (last_encoded_us, last_copied_us) {
        (None, _) | (_, None) => now_us,
        (Some(encoded), Some(copied)) => {
            let encode_due = encoded.saturating_add(frame_interval_us);
            let copy_due = copied.saturating_add(frame_interval_us * 3 / 4);
            encode_due.min(copy_due)
        }
    }
}

/// How long `acquire_next_frame` may block before a pipeline deadline, in
/// milliseconds. Capped at 8 ms: on a static desktop the loop must still
/// wake fast enough to refresh the stream from the last encoded texture at
/// up to 120 fps, and a full 16 ms wait would cap that at roughly 60 fps.
/// `acquire_next_frame` itself returns as soon as the desktop changes, so
/// this only bounds the idle wait; it never makes the loop spin (the result
/// is never 0).
pub(super) fn next_pipeline_wait_ms(deadlines: impl Iterator<Item = u64>, now_us: u64) -> u32 {
    const CAP_MS: u64 = 8;
    let wait_us = deadlines
        .min()
        .map_or(CAP_MS * 1_000, |due| due.saturating_sub(now_us));
    u32::try_from(wait_us.div_ceil(1_000).clamp(1, CAP_MS)).unwrap_or(CAP_MS as u32)
}

pub(super) fn capture_loop(
    monitor: Monitor,
    hub: &CaptureHub,
    pipelines: &mut Vec<SessionPipeline>,
) -> Result<(), CaptureError> {
    let mut dup = DxgiDuplicationApi::new_options(monitor, &[DxgiDuplicationFormat::Bgra8])
        .map_err(|error| -> CaptureError { format!("DXGI duplication: {error:?}").into() })?;
    let mut source_device: Option<ID3D11Device> = None;
    let mut source_desc: Option<D3D11_TEXTURE2D_DESC> = None;
    let mut last_frame: Option<ID3D11Texture2D> = None;
    let mut timeouts_since_log = 0u64;
    let mut acquired_since_log = 0u64;
    let mut last_acquire_log = Instant::now();

    loop {
        if sync_sessions(hub, pipelines) {
            return Ok(());
        }
        // Wake before the frame deadline so a static desktop can be refreshed
        // from the last encoded texture. A full 16 ms wait would cap a static
        // 120 fps stream at roughly 60 fps. The deadline-based wait replaces
        // the previous acquire(0) busy spin: acquire_next_frame still returns
        // as soon as the desktop changes, and on a static desktop it blocks
        // until the earliest pipeline deadline (capped at 8 ms).
        let now_us = host_monotonic_us();
        let timeout_ms =
            next_pipeline_wait_ms(pipelines.iter().map(|p| p.next_deadline_us(now_us)), now_us);
        let acquired = match dup.acquire_next_frame(timeout_ms) {
            Ok(frame) => {
                acquired_since_log = acquired_since_log.saturating_add(1);
                Some(frame)
            }
            Err(windows_capture::dxgi_duplication_api::Error::Timeout) => {
                timeouts_since_log = timeouts_since_log.saturating_add(1);
                None
            }
            Err(error) => return Err(format!("acquire frame: {error:?}").into()),
        };

        let capture_host_us = host_monotonic_us();
        if last_acquire_log.elapsed() >= Duration::from_secs(1) {
            tracing::debug!(
                acquired = acquired_since_log,
                timeouts = timeouts_since_log,
                "DXGI duplication frames"
            );
            timeouts_since_log = 0;
            acquired_since_log = 0;
            last_acquire_log = Instant::now();
        }

        if let Some(frame) = acquired.as_ref() {
            if source_device.is_none() {
                source_device = Some(frame.device().clone());
                source_desc = Some(*frame.texture_desc());
                last_frame = create_last_frame_texture(frame.device(), frame.texture_desc());
            }
            if let Some(last) = last_frame.as_ref() {
                // SAFETY: `last` and `frame.texture()` are textures on the
                // same device, and the duplication frame is alive here.
                unsafe {
                    frame.device_context().CopyResource(last, frame.texture());
                }
            }
        }

        let source = match (source_device.as_ref(), source_desc.as_ref()) {
            (Some(device), Some(desc)) => Some(SharedSource {
                device,
                desc,
                last_frame: last_frame.as_ref(),
            }),
            _ => None,
        };
        for pipeline in pipelines.iter_mut() {
            if let Err(error) = pipeline.step(source.as_ref(), acquired.as_ref(), capture_host_us) {
                pipeline.fail(&error);
            }
        }
        drop(acquired);
    }
}
