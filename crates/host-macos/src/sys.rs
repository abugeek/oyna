//! The macOS framework calls, and the only module allowed to contain `unsafe`.
//!
//! Everything above this module is safe Rust: [`super::capture`],
//! [`super::encoder`] and [`super::displays`] decide *what* to ask for, and this
//! module turns those requests into ScreenCaptureKit, VideoToolbox and Core
//! Graphics calls. Every `unsafe` block carries a `// SAFETY:` comment naming
//! the object whose lifetime makes it sound.
//!
//! The bindings come from `objc2-screen-capture-kit`, `objc2-video-toolbox`,
//! `objc2-core-media`, `objc2-core-video`, `objc2-core-graphics` and
//! `objc2-foundation`. The only hand-written declarations are the three
//! VideoToolbox property keys newer than the bindings ship
//! ([`constant_quality_key`], [`variable_bitrate_key`],
//! [`vbv_max_bitrate_key`]) and the Accessibility trust check from
//! `ApplicationServices`; VideoToolbox property keys are plain `CFString`s, so
//! the Swift host builds them the same way.
#![allow(unsafe_code)]
// Integer/float conversions are inherent here: screen sizes, bitrates and
// CMTime fields cross a C API whose widths Rust does not model.
#![allow(
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use dispatch2::{DispatchQoS, DispatchQueue, DispatchQueueAttr, GlobalQueueIdentifier};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_graphics::{
    CGBeginDisplayConfiguration, CGCompleteDisplayConfiguration, CGConfigureDisplayWithDisplayMode,
    CGConfigureOption, CGDirectDisplayID, CGDisplayBounds, CGDisplayCopyAllDisplayModes,
    CGDisplayCopyDisplayMode, CGDisplayIsMain, CGDisplayMode, CGDisplayPixelsHigh,
    CGDisplayPixelsWide, CGError, CGMainDisplayID, CGPreflightScreenCaptureAccess,
};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMTime, kCMSampleAttachmentKey_NotSync, kCMTimeInvalid,
    kCMVideoCodecType_H264, kCMVideoCodecType_HEVC,
};
use objc2_core_media::{
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferTransferFunction_ITU_R_709_2,
    kCVImageBufferYCbCrMatrix_ITU_R_709_2, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCDisplay, SCRunningApplication, SCScreenshotManager,
    SCShareableContent, SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamFrameInfoStatus,
    SCStreamOutput, SCWindow,
};

// Types that cross the `sys` boundary in shared signatures.
pub(crate) use objc2_core_media::CMSampleBuffer;
pub(crate) use objc2_screen_capture_kit::{SCFrameStatus, SCStreamOutputType};
use objc2_video_toolbox::{
    VTCompressionSession, VTCopyVideoEncoderList, VTEncodeInfoFlags, VTSessionSetProperty,
    kVTCompressionPropertyKey_AllowFrameReordering,
    kVTCompressionPropertyKey_AllowTemporalCompression, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_ColorPrimaries, kVTCompressionPropertyKey_DataRateLimits,
    kVTCompressionPropertyKey_ExpectedFrameRate, kVTCompressionPropertyKey_H264EntropyMode,
    kVTCompressionPropertyKey_MaxFrameDelayCount, kVTCompressionPropertyKey_MaxKeyFrameInterval,
    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
    kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
    kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
    kVTCompressionPropertyKey_TransferFunction, kVTCompressionPropertyKey_YCbCrMatrix,
    kVTEncodeFrameOptionKey_ForceKeyFrame, kVTH264EntropyMode_CABAC,
    kVTProfileLevel_H264_High_AutoLevel, kVTProfileLevel_HEVC_Main_AutoLevel,
    kVTVideoEncoderList_CodecType, kVTVideoEncoderList_IsHardwareAccelerated,
    kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder,
    kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
    kVTVideoEncoderSpecification_EncoderID,
};

use crate::annexb::WireCodec;
use crate::displays::DisplayModeInfo;
use crate::encoder::RateControl;

/// `noErr`: the CoreMedia/CoreVideo success status.
const NO_ERR: i32 = 0;
/// `kCVReturnSuccess`.
const CV_OK: i32 = 0;

// ---------------------------------------------------------------------------
// Clock and permissions
// ---------------------------------------------------------------------------

/// Monotonic microseconds since boot.
///
/// This is `CLOCK_UPTIME_RAW`, the clock `DispatchTime.now()` reads in the
/// Swift host, so timestamps produced by both hosts are the same number.
#[must_use]
pub(crate) fn monotonic_now_us() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a live, correctly sized `timespec` and `CLOCK_UPTIME_RAW`
    // is always a valid clock id on macOS.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &raw mut now) };
    if status != 0 {
        return 0;
    }
    (now.tv_sec as u64)
        .saturating_mul(1_000_000)
        .saturating_add((now.tv_nsec as u64) / 1_000)
}

/// Whether Screen Recording is already granted for this process.
#[must_use]
pub(crate) fn preflight_screen_recording() -> bool {
    CGPreflightScreenCaptureAccess()
}

// `ApplicationServices` (HIServices) owns the Accessibility trust check, and
// `objc2-core-graphics` covers CoreGraphics but not it. This is the only symbol
// the host needs from that framework, so it is declared here instead of adding
// another crate dependency.

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    /// Whether this process holds the Accessibility grant.
    ///
    /// This is the preflight form: it takes no options and never prompts.
    /// `AXIsProcessTrustedWithOptions` with `kAXTrustedCheckOptionPrompt` is the
    /// prompting variant, and only the app shell calls it.
    fn AXIsProcessTrusted() -> u8;
}

/// Whether Accessibility is already granted for this process.
#[must_use]
pub(crate) fn accessibility_trusted() -> bool {
    // SAFETY: `AXIsProcessTrusted` takes no arguments, has no preconditions and
    // only reads this process's TCC state.
    unsafe { AXIsProcessTrusted() != 0 }
}

// ---------------------------------------------------------------------------
// Displays
// ---------------------------------------------------------------------------

/// One display ScreenCaptureKit can capture, as plain data.
///
/// `SCDisplay` is an Objective-C object and therefore not `Send`; the capture
/// thread re-resolves the id instead of carrying the object across threads.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ShareableDisplay {
    /// Core Graphics display id, also the id the viewer selects.
    pub id: CGDirectDisplayID,
    /// Width in points.
    pub point_width: u32,
    /// Height in points.
    pub point_height: u32,
    /// Width in backing-store pixels.
    pub pixel_width: u32,
    /// Height in backing-store pixels.
    pub pixel_height: u32,
    /// Whether this is the display with the menu bar.
    pub main: bool,
}

/// Main-display routing needs only the current Core Graphics ID. Capture
/// still checks that the ID is present in fresh ScreenCaptureKit content.
pub(crate) fn main_display_id() -> Option<CGDirectDisplayID> {
    let id = CGMainDisplayID();
    (id != 0 && CGDisplayIsMain(id)).then_some(id)
}

/// The same pixel geometry used by shareable_displays, without waiting for
/// a full ScreenCaptureKit window listing before the main-display ACK.
pub(crate) fn main_display_pixels() -> Option<(u32, u32)> {
    if !preflight_screen_recording() {
        return None;
    }
    current_main_pixels(main_display_id()?)
}

/// Geometry only. For a greeting that already passed preflight, verify
/// the same display is still main without repeating the TCC round trip.
pub(crate) fn current_main_pixels(id: CGDirectDisplayID) -> Option<(u32, u32)> {
    let width = u32::try_from(CGDisplayPixelsWide(id)).ok()?;
    let height = u32::try_from(CGDisplayPixelsHigh(id)).ok()?;
    (width > 0 && height > 0 && main_display_id() == Some(id)).then_some((width, height))
}

/// Displays ScreenCaptureKit reports, in its own enumeration order.
///
/// # Errors
///
/// The ScreenCaptureKit error when the shareable content cannot be listed,
/// which is also how a missing Screen Recording grant first shows up.
pub(crate) fn shareable_displays() -> Result<Vec<ShareableDisplay>, String> {
    let content = shareable_content()?;
    // SAFETY: The content object is alive for this function and ScreenCaptureKit
    // returns owned objects for the display array.
    let displays = unsafe { content.displays() };
    let mut output = Vec::with_capacity(displays.count());
    for index in 0..displays.count() {
        let display = displays.objectAtIndex(index);
        // SAFETY: `display` is a live SCDisplay from the array above.
        let id = unsafe { display.displayID() };
        // The CG display readers accept any id and report zero for a display
        // that is no longer present, which `max(0)` handles.
        let bounds = CGDisplayBounds(id);
        output.push(ShareableDisplay {
            id,
            point_width: bounds.size.width.max(0.0) as u32,
            point_height: bounds.size.height.max(0.0) as u32,
            pixel_width: CGDisplayPixelsWide(id) as u32,
            pixel_height: CGDisplayPixelsHigh(id) as u32,
            main: CGDisplayIsMain(id),
        });
    }
    Ok(output)
}

/// Raises the calling thread to user-interactive QoS.
///
/// The capture and encode path must not compete with background work for CPU;
/// the Swift host gets the same class from its `.userInteractive` queue.
pub(crate) fn set_user_interactive_qos() {
    // SAFETY: `pthread_set_qos_class_self_np` only affects the calling thread
    // and accepts the documented QoS class constants. A failure (rejected
    // priority) leaves the thread at its default class, which is harmless.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

/// This process as ScreenCaptureKit sees it, when it owns any window.
fn own_application(content: &SCShareableContent) -> Option<Retained<SCRunningApplication>> {
    let pid = libc::pid_t::try_from(std::process::id()).ok()?;
    // SAFETY: The content object is alive for this call, and the array and
    // its elements are retained objects.
    let applications = unsafe { content.applications() };
    (0..applications.count())
        .map(|index| applications.objectAtIndex(index))
        // SAFETY: Each element is a live SCRunningApplication.
        .find(|app| unsafe { app.processID() } == pid)
}

/// Blocks until ScreenCaptureKit returns the shareable content.
fn shareable_content() -> Result<Retained<SCShareableContent>, String> {
    wait_for_content(&request_listing(Ok), || request_listing(Ok))
}

// Keep only the chosen display and the host application needed for window
// exclusion. A standby must never retain the full list of window titles.
struct VideoDisplay {
    display: Retained<SCDisplay>,
    own: Option<Retained<SCRunningApplication>>,
}

pub(crate) struct ContentRequest {
    id: u32,
    receiver: std::sync::mpsc::Receiver<Result<VideoDisplay, String>>,
    ready: Option<VideoDisplay>,
}

impl std::fmt::Debug for ContentRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentRequest").finish_non_exhaustive()
    }
}

// SAFETY: ScreenCaptureKit delivers immutable display and application
// descriptors on its own queue. The sole receiver owns the retained
// descriptors after handoff. No stream, delegate or filter crosses threads.
unsafe impl Send for ContentRequest {}

impl ContentRequest {
    #[cfg(test)]
    pub(crate) fn disconnected() -> Self {
        Self {
            id: 0,
            receiver: std::sync::mpsc::channel().1,
            ready: None,
        }
    }

    /// Never block the next session on speculative work or reuse an
    /// error. The menu bar host must still be able to exclude its windows.
    pub(crate) fn try_ready(mut self, id: u32, require_own_app: bool) -> Option<Self> {
        let selected = self.receiver.try_recv().ok()?.ok()?;
        // SAFETY: This request retains the immutable display descriptor.
        let selected_id = unsafe { selected.display.displayID() };
        if (require_own_app && selected.own.is_none()) || selected_id != id {
            return None;
        }
        self.ready = Some(selected);
        Some(self)
    }

    fn wait(self) -> Result<VideoDisplay, String> {
        match self.ready {
            Some(selected) => Ok(selected),
            None => wait_for_content(&self.receiver, || request_content(self.id).receiver),
        }
    }
}

pub(crate) fn request_content(id: u32) -> ContentRequest {
    let receiver = request_listing(move |content| {
        let display = find_display(&content, id)
            .ok_or_else(|| format!("display {id} is no longer available"))?;
        Ok(VideoDisplay {
            display,
            own: own_application(&content),
        })
    });
    ContentRequest {
        id,
        receiver,
        ready: None,
    }
}

fn wait_for_content<T>(
    receiver: &std::sync::mpsc::Receiver<Result<T, String>>,
    refresh: impl FnOnce() -> std::sync::mpsc::Receiver<Result<T, String>>,
) -> Result<T, String> {
    // A released completion block drops the only sender. A permission
    // denial, a removed display and a slow lookup are all distinct from
    // that loss. Only reissue a lost request, within the original deadline.
    const LIMIT: Duration = Duration::from_secs(10);
    let started = std::time::Instant::now();
    let result = receiver.recv_timeout(LIMIT).or_else(|error| {
        if error != std::sync::mpsc::RecvTimeoutError::Disconnected {
            return Err(error);
        }
        tracing::warn!("shareable content callback lost, requesting a fresh listing once");
        refresh().recv_timeout(LIMIT.saturating_sub(started.elapsed()))
    });
    result.map_err(|error| format!("shareable content lookup: {error}"))?
}

fn request_listing<T: 'static>(
    select: impl Fn(Retained<SCShareableContent>) -> Result<T, String> + Send + Sync + 'static,
) -> std::sync::mpsc::Receiver<Result<T, String>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let handler = block2::RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: ScreenCaptureKit hands the callback a live object for the
            // duration of the call; retaining it here keeps it alive after the
            // callback returns.
            let content = NonNull::new(content)
                .and_then(|content| unsafe { Retained::retain(content.as_ptr()) });
            catch_panics(|| {
                let result = content
                    .ok_or_else(|| {
                        nserror_message(error)
                            .unwrap_or_else(|| "shareable content unavailable".to_owned())
                    })
                    .and_then(&select);
                let _ = sender.send(result);
            });
        },
    );
    // SAFETY: The class method retains the completion handler until it fires,
    // and the handler outlives this statement.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false,
            true,
            &handler,
        );
    }
    receiver
}

/// The refresh rate a display scans out at, or `0` when it does not report one.
#[must_use]
pub(crate) fn current_refresh_rate(display_id: CGDirectDisplayID) -> f64 {
    // The call returns NULL for an absent display, which `map_or` turns into
    // zero; the mode reference is live for the call.
    CGDisplayCopyDisplayMode(display_id)
        .map_or(0.0, |mode| CGDisplayMode::refresh_rate(Some(&mode)))
}

fn display_modes_raw(display_id: CGDirectDisplayID) -> Option<CFRetained<CFArray<CFType>>> {
    // SAFETY: A NULL options dictionary means "every mode", which is what
    // CGDisplayCopyAllDisplayModes documents for its second argument. The cast
    // only refines the Rust type: Core Graphics builds the array with
    // kCFTypeArrayCallBacks, so every element is a CFObject.
    unsafe {
        CGDisplayCopyAllDisplayModes(display_id, None)
            .map(|modes| CFRetained::cast_unchecked(modes))
    }
}

fn display_mode_at(modes: &CFArray<CFType>, index: usize) -> Option<CFRetained<CGDisplayMode>> {
    modes.get(index)?.downcast::<CGDisplayMode>().ok()
}

/// Every mode the display reports, for [`super::displays::match_refresh`].
#[must_use]
pub(crate) fn display_modes(display_id: CGDirectDisplayID) -> Vec<DisplayModeInfo> {
    let Some(modes) = display_modes_raw(display_id) else {
        return Vec::new();
    };
    let mut output = Vec::with_capacity(modes.len());
    for index in 0..modes.len() {
        let Some(mode) = display_mode_at(&modes, index) else {
            continue;
        };
        // `mode` is a live CGDisplayMode owned by the array and every getter
        // accepts any mode reference.
        output.push(DisplayModeInfo {
            gui_usable: CGDisplayMode::is_usable_for_desktop_gui(Some(&mode)),
            pixel_width: CGDisplayMode::pixel_width(Some(&mode)),
            pixel_height: CGDisplayMode::pixel_height(Some(&mode)),
            point_width: CGDisplayMode::width(Some(&mode)),
            point_height: CGDisplayMode::height(Some(&mode)),
            refresh_rate: CGDisplayMode::refresh_rate(Some(&mode)),
        });
    }
    output
}

/// Applies the mode at `index` in [`display_modes`] persistently.
///
/// Persistence matters: `CGDisplaySetDisplayMode` can report success and then
/// silently revert to 60 Hz on recent macOS versions, so the Swift host goes
/// through a display configuration instead, and so do we.
#[must_use]
pub(crate) fn apply_display_mode(display_id: CGDirectDisplayID, index: usize) -> bool {
    let Some(modes) = display_modes_raw(display_id) else {
        return false;
    };
    let Some(mode) = display_mode_at(&modes, index) else {
        return false;
    };
    let mut configuration: objc2_core_graphics::CGDisplayConfigRef = std::ptr::null_mut();
    // SAFETY: `configuration` is a valid out-pointer; Core Graphics fills it
    // with a valid configuration and reports failure through `begin`.
    let begin = unsafe { CGBeginDisplayConfiguration(&raw mut configuration) };
    if begin != CGError::Success || configuration.is_null() {
        return false;
    }
    // SAFETY: `configuration` came from CGBeginDisplayConfiguration and `mode`
    // is a live CGDisplayMode retained by `modes` for the call.
    let configured =
        unsafe { CGConfigureDisplayWithDisplayMode(configuration, display_id, Some(&mode), None) };
    if configured != CGError::Success {
        // SAFETY: The configuration was created above, was not completed, and
        // is cancelled exactly once here.
        unsafe { objc2_core_graphics::CGCancelDisplayConfiguration(configuration) };
        return false;
    }
    // SAFETY: The configuration is still open and is completed exactly once.
    let completed =
        unsafe { CGCompleteDisplayConfiguration(configuration, CGConfigureOption::Permanently) };
    completed == CGError::Success
}

// ---------------------------------------------------------------------------
// ScreenCaptureKit stream
// ---------------------------------------------------------------------------

/// Receives the capture callbacks. Implemented by [`super::capture`].
pub(crate) trait CaptureDelegate: Send + Sync {
    /// One sample buffer of either kind, straight from the capture queue.
    fn sample(&self, kind: SCStreamOutputType, sample: &CMSampleBuffer);

    /// True if a complete live image arrived during the startup grace period.
    fn wait_for_image(&self, _timeout: Duration) -> bool {
        false
    }

    /// One still captured before the stream's first sample.
    fn prime(&self, _buffer: &RetainedBuffer, _pts_us: u64) {}

    /// The stream stopped on its own (display unplugged, permission revoked).
    fn stopped(&self, message: &str);
}

struct CaptureOutputIvars {
    delegate: Arc<dyn CaptureDelegate>,
}

define_class!(
    // The instance is retained by the stream and by `CaptureStream`; both
    // callbacks arrive on the capture queue, which is serial.
    #[unsafe(super(NSObject))]
    #[name = "OynaCaptureOutput"]
    #[ivars = CaptureOutputIvars]
    struct CaptureOutput;

    impl CaptureOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output_sample(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            catch_panics(|| self.ivars().delegate.sample(kind, sample));
        }
    }

    unsafe impl NSObjectProtocol for CaptureOutput {}

    unsafe impl SCStreamOutput for CaptureOutput {}

    unsafe impl SCStreamDelegate for CaptureOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop_with_error(&self, _stream: &SCStream, error: &NSError) {
            let message = error.localizedDescription().to_string();
            catch_panics(|| self.ivars().delegate.stopped(&message));
        }
    }
);

impl CaptureOutput {
    fn new(delegate: Arc<dyn CaptureDelegate>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(CaptureOutputIvars { delegate });
        // SAFETY: The ivars are set and `init` is NSObject's designated
        // initializer for a freshly allocated instance.
        unsafe { msg_send![super(this), init] }
    }
}

fn find_display(
    content: &SCShareableContent,
    display_id: CGDirectDisplayID,
) -> Option<Retained<SCDisplay>> {
    // SAFETY: The content object is alive for this function and the array
    // it returns is retained for as long as `displays`.
    let displays = unsafe { content.displays() };
    (0..displays.count())
        .map(|index| displays.objectAtIndex(index))
        // SAFETY: `display` is a live SCDisplay from the array above.
        .find(|display| unsafe { display.displayID() } == display_id)
}

fn video_filter(selected: VideoDisplay) -> Retained<SCContentFilter> {
    let VideoDisplay { display, own } = selected;
    // Oyna's own windows (the "who is watching" notice, consent and
    // pairing prompts) are for the person at this Mac, so the stream
    // leaves out every window of this process, now and later ones too.
    let windows: Retained<NSArray<SCWindow>> = NSArray::new();
    // SAFETY: Both objects are live, and the initializer retains its
    // arguments for the lifetime of the filter.
    unsafe {
        match own {
            Some(app) => SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::from_retained_slice(&[app]),
                &windows,
            ),
            None => SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &windows,
            ),
        }
    }
}

/// Initialize ScreenCaptureKit on the authorized host's existing warmup
/// thread. This stream has no outputs and is never started. Discard both the
/// filter and the display list so the real open observes current exclusions.
pub(crate) fn prepare_capture() -> Result<(), String> {
    let Some(id) = main_display_id() else {
        return Ok(());
    };
    let filter = video_filter(request_content(id).wait()?);
    // SAFETY: The new configuration and filter stay live for the initializer.
    // The delegate is optional, and no callbacks or capture are requested.
    unsafe {
        let config = SCStreamConfiguration::new();
        let _stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &config,
            None,
        );
    }
    Ok(())
}

/// A running `SCStream`, owned by the thread that opened it.
pub(crate) struct CaptureStream {
    still: Option<StartupStill>,
    stream: Retained<SCStream>,
    configuration: Retained<SCStreamConfiguration>,
    output: Retained<CaptureOutput>,
    _queue: dispatch2::DispatchRetained<DispatchQueue>,
}

impl CaptureStream {
    /// Starts a display stream with the Swift host's configuration: NV12 video
    /// range, `scalesToFit`, capture resolution `.best`, queue depth 3, and the
    /// same audio settings.
    ///
    /// # Errors
    ///
    /// A message naming the failing step; a missing Screen Recording grant
    /// fails in `startCapture` with ScreenCaptureKit's own error.
    pub(crate) fn start(
        request: ContentRequest,
        width: u32,
        height: u32,
        fps: u32,
        show_cursor: bool,
        delegate: &Arc<dyn CaptureDelegate>,
    ) -> Result<Self, String> {
        let started = std::time::Instant::now();
        let content = request.wait()?;
        // SAFETY: The selected display is retained until we consume the descriptor.
        let id = unsafe { content.display.displayID() };
        let open = |content| {
            Self::start_selected(content, width, height, fps, show_cursor, delegate, started)
        };
        retry_lost_start(open(content), || {
            let fresh = request_content(id)
                .wait()
                .map_err(CaptureStartError::Failed)?;
            open(fresh)
        })
    }

    fn start_selected(
        content: VideoDisplay,
        width: u32,
        height: u32,
        fps: u32,
        show_cursor: bool,
        delegate: &Arc<dyn CaptureDelegate>,
        started: std::time::Instant,
    ) -> Result<Self, CaptureStartError> {
        let content_wait_us = started.elapsed().as_micros() as u64;
        let filter = video_filter(content);

        // SAFETY: The configuration is created here and only touched by this
        // thread until the stream retains it; every setter accepts its
        // documented value range.
        let configuration = unsafe { SCStreamConfiguration::new() };
        // SAFETY: Every setter below operates on the live configuration object
        // created just above, accepts its documented value range, and is called
        // from the thread that owns it.
        // Without `scalesToFit` ScreenCaptureKit crops a Retina display to the
        // configured size instead of scaling it, and the viewer sees only the
        // top-left corner.
        unsafe {
            configuration.setWidth(width as usize);
            configuration.setHeight(height as usize);
            configuration.setScalesToFit(true);
            configuration.setMinimumFrameInterval(capture_interval(fps));
            configuration.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
            let srgb = CFString::from_static_str("kCGColorSpaceSRGB");
            configuration.setColorSpaceName(&srgb);
            configuration.setColorMatrix(kCVImageBufferYCbCrMatrix_ITU_R_709_2);
            configuration.setQueueDepth(3);
            configuration.setShowsCursor(show_cursor);
            // Audio has its own stream across capture restarts.
            // Asking this stream for audio
            // too made the audio-only stream stop after ~1 s on macOS 27
            // (2026-11-03): the display's audio tap went to the video stream,
            // whose delegate discards it.
            configuration.setCapturesAudio(false);
        }
        // Ask WindowServer for the native backing resolution before scaling
        // instead of letting it pick a reduced capture size. The selector only
        // exists on macOS 14+, which is why the Swift host guards it with
        // `#available`; asking an older ScreenCaptureKit for it would abort.
        if responds_to_capture_resolution(&configuration) {
            // SAFETY: The selector exists (checked just above) and the
            // configuration is live.
            unsafe { configuration.setCaptureResolution(SCCaptureResolutionType::Best) };
        }

        let output = CaptureOutput::new(Arc::clone(delegate));
        // SAFETY: `output` is retained by this struct for as long as the stream
        // can call it.
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &configuration,
                Some(ProtocolObject::from_ref(&*output)),
            )
        };

        // A serial queue targeting the user-interactive global queue is what
        // the Swift host's `.userInteractive` DispatchQueue means: capture and
        // encode never compete with background work for CPU. The QoS has to be
        // set when the queue is created; libdispatch traps if a property is
        // changed after activation, and `DispatchQueue::new` activates.
        let target = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInteractive,
        ));
        let queue = DispatchQueue::new_with_target(
            "oyna.capture",
            DispatchQueueAttr::SERIAL,
            Some(&target),
        );

        // SAFETY: `output` conforms to `SCStreamOutput` (it is the delegate
        // class above) and `queue` is a live serial queue owned by this struct.
        unsafe {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|error| {
                    CaptureStartError::Failed(format!(
                        "add screen output: {}",
                        nserror_text(&error)
                    ))
                })?;
        }

        // A simultaneous screenshot competes with live startup in
        // WindowServer. Give live capture one bounded head start. Neither a
        // slow start callback nor an idle screen can suppress the fallback.
        let filter_ready_us = started.elapsed().as_micros() as u64;
        let live_start = std::time::Instant::now();
        let result = begin_capture(&stream);
        let mut still = None;
        let status = start_with_fallback(&result, delegate.as_ref(), || {
            still = Some(StartupStill::request(&filter, &configuration, delegate));
        });
        let capture = Self {
            still,
            stream,
            configuration,
            output,
            _queue: queue,
        };
        if let Err(error) = status {
            if error == CaptureStartError::LostCallback {
                // No completion means we cannot assume the old stream is inactive.
                capture.stop();
            }
            return Err(error);
        }
        tracing::info!(
            content_wait_us,
            filter_ready_us,
            live_us = live_start.elapsed().as_micros() as u64,
            fallback = capture.still.is_some(),
            "oyna_capture_setup"
        );

        Ok(capture)
    }

    /// Updates the frame interval; nothing else about capture changes.
    ///
    /// # Errors
    ///
    /// ScreenCaptureKit's error when the configuration is rejected, or a
    /// timeout message when it does not answer within five seconds.
    pub(crate) fn set_frame_rate(&mut self, fps: u32) -> Result<(), String> {
        let interval = capture_interval(fps);
        // SAFETY: The configuration object is live and owned by this struct.
        unsafe { self.configuration.setMinimumFrameInterval(interval) };
        let (sender, receiver) = std::sync::mpsc::channel();
        let handler = block2::RcBlock::new(move |error: *mut NSError| {
            let _ = sender.send(nserror_message(error));
        });
        // SAFETY: The stream and configuration are live and the completion
        // handler outlives the call.
        unsafe {
            self.stream
                .updateConfiguration_completionHandler(&self.configuration, Some(&handler));
        }
        match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(None) => Ok(()),
            Ok(Some(message)) => Err(message),
            Err(error) => Err(format!("frame rate update: {error}")),
        }
    }

    /// Stops capture (bounded to three seconds, as the Swift host does), then
    /// drops the stream.
    pub(crate) fn stop(self) {
        drop(self.still);
        let (sender, receiver) = std::sync::mpsc::channel();
        let handler = block2::RcBlock::new(move |_error: *mut NSError| {
            let _ = sender.send(());
        });
        // SAFETY: The stream is live and the completion handler outlives the
        // call.
        unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(&handler));
        }
        if let Err(error) = receiver.recv_timeout(Duration::from_secs(3)) {
            tracing::warn!(%error, "capture stop did not complete");
        }
        // Removing the outputs after the stop completes means no sample
        // callback can arrive once this function returns.
        // SAFETY: The output and stream are live and the output is registered
        // for both types.
        unsafe {
            let _ = self.stream.removeStreamOutput_type_error(
                ProtocolObject::from_ref(&*self.output),
                SCStreamOutputType::Audio,
            );
            let _ = self.stream.removeStreamOutput_type_error(
                ProtocolObject::from_ref(&*self.output),
                SCStreamOutputType::Screen,
            );
        }
    }
}

/// A running audio-only `SCStream`, owned by the thread that opened it.
///
/// Audio runs on its own stream rather than on the video stream for two
/// reasons the engine's backend traits impose: audio starts before capture and
/// must start even when capture fails, and the audio and video halves have
/// separate lifetimes (a viewer can mute audio, an ABR restart rebuilds video).
/// The configuration is otherwise the video stream's audio half: 48 kHz stereo
/// float, the same rate and channel count the Swift host asks for.
pub(crate) struct AudioStream {
    stream: Retained<SCStream>,
    output: Retained<CaptureOutput>,
    _queue: dispatch2::DispatchRetained<DispatchQueue>,
}

impl AudioStream {
    /// Starts capturing system audio for one display.
    ///
    /// # Errors
    ///
    /// A message naming the failing step; a missing Screen Recording grant
    /// fails in `startCapture` with ScreenCaptureKit's own error, and a Mac with
    /// no display fails in the content lookup.
    pub(crate) fn start(
        display_id: CGDirectDisplayID,
        delegate: &Arc<dyn CaptureDelegate>,
    ) -> Result<Self, String> {
        let content = shareable_content()?;
        // SAFETY: The content object is alive for this function and the array
        // it returns is retained for as long as `displays`.
        let displays = unsafe { content.displays() };
        let display = (0..displays.count())
            .map(|index| displays.objectAtIndex(index))
            // SAFETY: `display` is a live SCDisplay from the array above.
            .find(|display| unsafe { display.displayID() } == display_id)
            .ok_or_else(|| format!("display {display_id} is no longer available"))?;

        // SAFETY: The configuration is created here and only touched by this
        // thread until the stream retains it; every setter accepts its
        // documented value range.
        let configuration = unsafe { SCStreamConfiguration::new() };
        // The screen output registered below is only a consumer the delegate
        // discards, so it asks for the smallest picture at 1 fps. It used to
        // capture the whole display at 60 fps, a second full-size capture
        // beside the video stream; the audio stall that seemed to need it was
        // a leaked block buffer in `ffi_audio` (fixed 2026-11-09).
        // SAFETY: Every setter operates on the live configuration object above,
        // accepts its documented value range, and runs on the thread that owns
        // it.
        unsafe {
            configuration.setWidth(2);
            configuration.setHeight(2);
            configuration.setScalesToFit(true);
            configuration.setMinimumFrameInterval(CMTime::new(1, 1));
            configuration.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
            configuration.setShowsCursor(false);
            configuration.setCapturesAudio(true);
            configuration.setSampleRate(48_000);
            configuration.setChannelCount(2);
            configuration.setExcludesCurrentProcessAudio(true);
            configuration.setQueueDepth(3);
        }

        let windows: Retained<NSArray<SCWindow>> = NSArray::new();
        // SAFETY: Both objects are live, and the initializer retains its
        // arguments for the lifetime of the filter.
        let filter = unsafe {
            SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &windows,
            )
        };

        let output = CaptureOutput::new(Arc::clone(delegate));
        // SAFETY: `output` is retained by this struct for as long as the stream
        // can call it.
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &configuration,
                Some(ProtocolObject::from_ref(&*output)),
            )
        };

        let target = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInteractive,
        ));
        let queue =
            DispatchQueue::new_with_target("oyna.audio", DispatchQueueAttr::SERIAL, Some(&target));

        // SAFETY: `output` conforms to `SCStreamOutput` (it is the delegate
        // class above) and `queue` is a live serial queue owned by this struct.
        unsafe {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Audio,
                    Some(&queue),
                )
                .map_err(|error| format!("add audio output: {}", nserror_text(&error)))?;
            // A screen output keeps the stream alive; the delegate ignores its
            // samples (it filters on the output type).
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|error| {
                    format!("add audio stream screen output: {}", nserror_text(&error))
                })?;
        }

        await_capture(&begin_capture(&stream), Duration::from_secs(10))
            .map_err(CaptureStartError::message)?;

        // `initWithFilter:configuration:delegate:` copies the configuration,
        // and this stream never changes it, so the local one is dropped here.
        Ok(Self {
            stream,
            output,
            _queue: queue,
        })
    }

    /// Stops audio capture (bounded to three seconds, as the video stream does).
    pub(crate) fn stop(self) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let handler = block2::RcBlock::new(move |_error: *mut NSError| {
            if let Err(error) = sender.send(()) {
                tracing::debug!(?error, "audio stop signal dropped");
            }
        });
        // SAFETY: The stream is live and the completion handler outlives the
        // call.
        unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(&handler));
        }
        if let Err(error) = receiver.recv_timeout(Duration::from_secs(3)) {
            tracing::warn!(%error, "audio stop did not complete");
        }
        // Removing the output after the stop completes means no sample callback
        // can arrive once this function returns.
        // SAFETY: The output and stream are live and the output is registered
        // for audio.
        unsafe {
            let _ = self.stream.removeStreamOutput_type_error(
                ProtocolObject::from_ref(&*self.output),
                SCStreamOutputType::Audio,
            );
        }
    }
}

/// Whether this ScreenCaptureKit reports `captureResolution` (macOS 14+).
fn responds_to_capture_resolution(configuration: &SCStreamConfiguration) -> bool {
    // SAFETY: `respondsToSelector:` is safe to send to any object, and the
    // selector comes from `sel!`.
    unsafe {
        objc2::msg_send![configuration, respondsToSelector: objc2::sel!(setCaptureResolution:)]
    }
}

/// The callback owns only a weak reference. Closing or replacing a stream
/// revokes any pending still and drains an in-progress delivery before its
/// encoder can be replaced. No frame is retained by the completion block.
struct StartupStill(Arc<Mutex<Option<Arc<dyn CaptureDelegate>>>>);

impl StartupStill {
    fn request(
        filter: &SCContentFilter,
        configuration: &SCStreamConfiguration,
        delegate: &Arc<dyn CaptureDelegate>,
    ) -> Self {
        let slot = Self(Arc::new(Mutex::new(Some(Arc::clone(delegate)))));
        if objc2::runtime::AnyClass::get(c"SCScreenshotManager").is_none() {
            return slot;
        }
        let weak = Arc::downgrade(&slot.0);
        let started = std::time::Instant::now();
        let handler =
            block2::RcBlock::new(move |sample: *mut CMSampleBuffer, error: *mut NSError| {
                catch_panics(|| {
                    let Some(slot) = weak.upgrade() else { return };
                    let mut guard = slot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let Some(delegate) = guard.take() else { return };
                    if !error.is_null() || started.elapsed() >= Duration::from_secs(2) {
                        return;
                    }
                    let Some(sample) = NonNull::new(sample) else {
                        return;
                    };
                    // SAFETY: ScreenCaptureKit keeps the sample live during this
                    // callback. Only the retained pixel buffer escapes the call.
                    let sample = unsafe { sample.as_ref() };
                    if sample_is_valid(sample)
                        && let Some(buffer) = image_buffer(sample)
                    {
                        let still_us = started.elapsed().as_micros() as u64;
                        delegate.prime(&RetainedBuffer(buffer), sample_pts_us(sample));
                        tracing::info!(still_us, "oyna_capture_still");
                    }
                });
            });
        // SAFETY: The selector exists on this OS. Both arguments are live
        // and the framework retains the completion block.
        unsafe {
            SCScreenshotManager::captureSampleBufferWithFilter_configuration_completionHandler(
                filter,
                configuration,
                Some(&handler),
            );
        }
        slot
    }
}

impl Drop for StartupStill {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

type CaptureStart = std::sync::mpsc::Receiver<Option<String>>;

fn begin_capture(stream: &SCStream) -> CaptureStart {
    let (sender, receiver) = std::sync::mpsc::channel();
    let handler = block2::RcBlock::new(move |error: *mut NSError| {
        let _ = sender.send(nserror_message(error));
    });
    // SAFETY: The stream is live and the completion handler outlives the call.
    unsafe { stream.startCaptureWithCompletionHandler(Some(&handler)) };
    receiver
}

#[derive(Debug, PartialEq, Eq)]
enum CaptureStartError {
    LostCallback,
    Failed(String),
}

impl CaptureStartError {
    fn message(self) -> String {
        match self {
            Self::LostCallback => "capture start: completion callback lost".into(),
            Self::Failed(message) => message,
        }
    }
}

// A reconnect can reuse a display descriptor from before the interruption.
// When ScreenCaptureKit drops its completion block without calling it, try
// one new stream for the same display. Never retry a denial or a timeout.
fn retry_lost_start<T>(
    first: Result<T, CaptureStartError>,
    retry: impl FnOnce() -> Result<T, CaptureStartError>,
) -> Result<T, String> {
    first
        .or_else(|error| match error {
            CaptureStartError::LostCallback => {
                tracing::warn!("capture startup callback lost, refreshing display once");
                retry()
            }
            CaptureStartError::Failed(_) => Err(error),
        })
        .map_err(CaptureStartError::message)
}

fn start_with_fallback(
    result: &CaptureStart,
    delegate: &dyn CaptureDelegate,
    request: impl FnOnce(),
) -> Result<(), CaptureStartError> {
    // A still shares WindowServer with live startup. Avoid starting a
    // second capture when the first display transaction is just late.
    const HEAD_START: Duration = Duration::from_millis(80);
    const PENDING_LIMIT: Duration = Duration::from_millis(160);
    let started = std::time::Instant::now();
    match result.recv_timeout(PENDING_LIMIT) {
        Ok(None) => {
            if !delegate.wait_for_image(HEAD_START.saturating_sub(started.elapsed())) {
                request();
            }
            Ok(())
        }
        Ok(Some(message)) => Err(CaptureStartError::Failed(message)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            if !delegate.wait_for_image(Duration::ZERO) {
                request();
            }
            let remaining = Duration::from_secs(10).saturating_sub(started.elapsed());
            await_capture(result, remaining)
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(CaptureStartError::LostCallback)
        }
    }
}

fn await_capture(receiver: &CaptureStart, timeout: Duration) -> Result<(), CaptureStartError> {
    match receiver.recv_timeout(timeout) {
        Ok(None) => Ok(()),
        Ok(Some(message)) => Err(CaptureStartError::Failed(message)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(CaptureStartError::LostCallback)
        }
        Err(error) => Err(CaptureStartError::Failed(format!("capture start: {error}"))),
    }
}

#[cfg(test)]
mod capture_start_tests {
    use super::{
        CMSampleBuffer, CaptureDelegate, CaptureStartError, Duration, SCStreamOutputType,
        retry_lost_start, start_with_fallback, wait_for_content,
    };

    struct Live(bool);

    impl CaptureDelegate for Live {
        fn sample(&self, _: SCStreamOutputType, _: &CMSampleBuffer) {}
        fn stopped(&self, _: &str) {}
        fn wait_for_image(&self, _: Duration) -> bool {
            self.0
        }
    }

    #[test]
    fn only_a_dropped_listing_is_reissued_once() {
        let missing = || std::sync::mpsc::channel::<Result<u32, String>>().1;
        let reply = |value| {
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(value).unwrap();
            rx
        };
        assert_eq!(wait_for_content(&missing(), || reply(Ok(7))), Ok(7));
        assert!(wait_for_content(&missing(), missing).is_err());
        for value in [Ok(42), Err("denied".to_owned())] {
            assert_eq!(
                wait_for_content(&reply(value.clone()), || panic!("completed listing")),
                value
            );
        }
    }

    #[test]
    #[ignore = "requires a Mac display and Screen Recording permission"]
    fn dropped_listing_recovers_a_live_screen_sample() {
        use std::sync::{Arc, mpsc};

        struct FirstImage(mpsc::SyncSender<()>);
        impl CaptureDelegate for FirstImage {
            fn sample(&self, _: SCStreamOutputType, sample: &CMSampleBuffer) {
                if super::sample_is_valid(sample) && super::image_buffer(sample).is_some() {
                    let _ = self.0.try_send(());
                }
            }
            fn stopped(&self, _: &str) {}
        }

        // Simulate only the discarded completion block. The replacement
        // listing, filter, stream and screen sample come from ScreenCaptureKit.
        let request = super::ContentRequest {
            id: super::main_display_id().unwrap(),
            ..super::ContentRequest::disconnected()
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let delegate: Arc<dyn CaptureDelegate> = Arc::new(FirstImage(tx));
        let stream = super::CaptureStream::start(request, 640, 360, 30, false, &delegate).unwrap();
        let sample = rx.recv_timeout(Duration::from_secs(2));
        stream.stop();
        sample.unwrap();
    }

    #[test]
    fn lost_callback_after_the_still_deadline_is_also_recoverable() {
        let (tx, rx) = std::sync::mpsc::channel();
        assert_eq!(
            start_with_fallback(&rx, &Live(false), || drop(tx)),
            Err(CaptureStartError::LostCallback)
        );
    }

    #[test]
    fn only_a_successful_start_without_an_image_needs_the_still() {
        for live in [true, false] {
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(None).unwrap();
            let mut requested = false;
            start_with_fallback(&rx, &Live(live), || requested = true).unwrap();
            assert_eq!(requested, !live);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Some("denied".to_string())).unwrap();
        let err = start_with_fallback(&rx, &Live(false), || panic!("failed start")).unwrap_err();
        assert_eq!(
            retry_lost_start::<()>(Err(err), || panic!("retry after denial")).unwrap_err(),
            "denied"
        );
    }

    #[test]
    fn lost_start_callback_refreshes_once_without_requesting_a_still() {
        let lost = || {
            let (_, rx) = std::sync::mpsc::channel();
            start_with_fallback(&rx, &Live(false), || panic!("no live stream"))
        };
        assert_eq!(lost(), Err(CaptureStartError::LostCallback));
        retry_lost_start(lost(), || Ok(())).unwrap();
        assert!(retry_lost_start(lost(), lost).is_err());
        retry_lost_start(Ok(()), || panic!("retry after success")).unwrap();
    }

    #[test]
    fn live_image_during_a_pending_start_suppresses_the_still_but_not_the_error() {
        struct Pending(std::sync::mpsc::Sender<Option<String>>);
        impl CaptureDelegate for Pending {
            fn sample(&self, _: SCStreamOutputType, _: &CMSampleBuffer) {}
            fn stopped(&self, _: &str) {}
            fn wait_for_image(&self, timeout: Duration) -> bool {
                assert!(timeout.is_zero());
                self.0.send(Some("start failed".into())).unwrap();
                true
            }
        }

        let (tx, rx) = std::sync::mpsc::channel();
        let error = start_with_fallback(&rx, &Pending(tx), || panic!("already live")).unwrap_err();
        assert_eq!(error, CaptureStartError::Failed("start failed".into()));
    }

    #[test]
    fn stalled_start_requests_one_still_and_still_checks_the_result() {
        let (tx, rx) = std::sync::mpsc::channel();
        let error = start_with_fallback(&rx, &Live(false), || {
            tx.send(Some("stream failed".into())).unwrap();
        })
        .unwrap_err();
        assert_eq!(error, CaptureStartError::Failed("stream failed".into()));
    }
}

/// `1/fps` seconds, scaled to 90% above 30 fps.
///
/// Requesting exactly `1/fps` lets ScreenCaptureKit quantize to its internal
/// cadence, which showed up as a ~108 fps ceiling on a 120 Hz display. Asking
/// for 90% of the interval (what OBS does) keeps a fresh display-buffer
/// notification queued every vblank. At 30 fps the exact interval is required,
/// otherwise the stream runs at 32-33 fps.
fn capture_interval(fps: u32) -> CMTime {
    // SAFETY: Both calls accept any value and return an invalid CMTime for
    // invalid input, which ScreenCaptureKit rejects rather than misbehaving.
    unsafe {
        let interval = CMTime::new(1, i32::try_from(fps.max(1)).unwrap_or(1));
        let multiplier = if fps <= 30 { 1.0 } else { 0.9 };
        interval.multiply_by_float64(multiplier)
    }
}

/// `kCMTimeInvalid`.
fn invalid_time() -> CMTime {
    // SAFETY: Reading a CoreMedia static constant.
    unsafe { kCMTimeInvalid }
}

// ---------------------------------------------------------------------------
// Sample-buffer access
// ---------------------------------------------------------------------------

/// The per-sample attachment dictionaries of a sample buffer.
fn sample_attachments(sample: &CMSampleBuffer) -> Option<CFRetained<CFArray<CFType>>> {
    // SAFETY: `sample` is alive for the call and CoreMedia returns a +1 array
    // reference, which `CFRetained` takes ownership of.
    let attachments = unsafe { sample.sample_attachments_array(false) }?;
    // SAFETY: CoreMedia builds the attachment array with
    // kCFTypeArrayCallBacks, so every element is a CFObject; the cast only
    // refines the Rust type.
    Some(unsafe { CFRetained::cast_unchecked(attachments) })
}

/// The ScreenCaptureKit frame status attachment.
#[must_use]
pub(crate) fn frame_status(sample: &CMSampleBuffer) -> Option<SCFrameStatus> {
    let attachments = sample_attachments(sample)?;
    let dictionary = attachments.get(0)?;
    // SAFETY: every element of the attachment array is a CFDictionary created
    // by CoreMedia with CFString keys.
    let dictionary: CFRetained<CFDictionary<CFString, CFType>> =
        unsafe { CFRetained::cast_unchecked(dictionary) };
    // SAFETY: Reading the extern static; ScreenCaptureKit defines it as a valid
    // NSString for the lifetime of the process.
    let status_key = unsafe { SCStreamFrameInfoStatus };
    let status = dictionary.get(cf_string(status_key))?;
    let status: CFRetained<CFNumber> = status.downcast().ok()?;
    Some(SCFrameStatus(status.as_isize()?))
}

/// Whether an encoded sample buffer carries the `NotSync` attachment.
///
/// VideoToolbox only attaches `NotSync` to frames that are *not* keyframes, so
/// a missing attachment means keyframe, exactly as in the Swift host.
#[must_use]
pub(crate) fn is_keyframe(sample: &CMSampleBuffer) -> bool {
    let Some(attachments) = sample_attachments(sample) else {
        return true;
    };
    let Some(dictionary) = attachments.get(0) else {
        return true;
    };
    // SAFETY: every element of the attachment array is a CFDictionary created
    // by CoreMedia with CFString keys.
    let dictionary: CFRetained<CFDictionary<CFString, CFType>> =
        unsafe { CFRetained::cast_unchecked(dictionary) };
    // SAFETY: Reading the extern static; CoreMedia defines it as a valid
    // CFString for the lifetime of the process.
    let not_sync_key = unsafe { kCMSampleAttachmentKey_NotSync };
    let Some(not_sync) = dictionary.get(not_sync_key) else {
        return true;
    };
    let Ok(not_sync) = not_sync.downcast::<CFBoolean>() else {
        return true;
    };
    !not_sync.as_bool()
}

/// Presentation timestamp of a capture sample, in microseconds.
///
/// Mirrors the Swift host: non-finite or negative timestamps are zero.
#[must_use]
pub(crate) fn sample_pts_us(sample: &CMSampleBuffer) -> u64 {
    // SAFETY: `sample` is alive for the call; `seconds` accepts any CMTime.
    let pts = unsafe { sample.presentation_time_stamp() };
    // SAFETY: `CMTimeGetSeconds` reports NaN/infinity for invalid times, which
    // the checks below handle.
    let seconds = unsafe { pts.seconds() };
    if seconds.is_finite() && seconds >= 0.0 {
        (seconds * 1_000_000.0) as u64
    } else {
        0
    }
}

/// Whether a capture sample is still valid.
#[must_use]
pub(crate) fn sample_is_valid(sample: &CMSampleBuffer) -> bool {
    // SAFETY: `sample` is alive for the call; the check has no other
    // preconditions.
    unsafe { sample.is_valid() }
}

/// One encoded sample buffer, borrowed from VideoToolbox.
///
/// The block buffer is retained for as long as the value lives, so
/// [`EncodedSample::payload`] can hand the bytes to the Annex-B writer without
/// copying them.
pub(crate) struct EncodedSample {
    block: CFRetained<CMBlockBuffer>,
    /// Length prefix width in bytes (1-4).
    pub length_size: usize,
    /// Parameter sets, only for a keyframe (VideoToolbox repeats them on the
    /// format description of every keyframe and the host writes them in front
    /// of it, exactly like the Swift host's `includeSets: isKeyframe`).
    pub parameter_sets: Vec<Vec<u8>>,
    /// Presentation time in microseconds, truncated like the Swift host.
    pub pts_us: u64,
}

impl EncodedSample {
    /// The length-prefixed NAL units of this access unit.
    #[must_use]
    pub(crate) fn payload(&self) -> &[u8] {
        block_payload(&self.block).unwrap_or(&[])
    }
}

/// Borrows an encoded sample buffer as AVCC pieces.
///
/// Returns `None` for a sample without a format description, a block buffer, or
/// a format description that cannot describe its parameter sets; the encoder
/// then drops the frame, as the Swift host does.
#[must_use]
pub(crate) fn encoded_sample(
    sample: &CMSampleBuffer,
    codec: WireCodec,
    keyframe: bool,
) -> Option<EncodedSample> {
    // SAFETY: `sample` is alive and the format description comes back retained.
    let format: CFRetained<CMFormatDescription> = unsafe { sample.format_description() }?;
    let (count, length_size) = parameter_set_count(&format, codec)?;
    let mut parameter_sets = Vec::new();
    if keyframe {
        parameter_sets.reserve(count);
        for index in 0..count {
            parameter_sets.push(parameter_set_at(&format, codec, index)?.to_vec());
        }
    }
    // SAFETY: `sample` is alive and the block buffer comes back retained.
    let block: CFRetained<CMBlockBuffer> = unsafe { sample.data_buffer() }?;
    Some(EncodedSample {
        block,
        length_size,
        parameter_sets,
        pts_us: sample_pts_us(sample),
    })
}

/// `(count, nal header length)` from the format description.
fn parameter_set_count(format: &CMFormatDescription, codec: WireCodec) -> Option<(usize, usize)> {
    let mut count = 0usize;
    let mut header_length: std::ffi::c_int = 4;
    let status = match codec {
        WireCodec::H264 => {
            // SAFETY: The out-pointers are valid for the duration of the call
            // and the format description is alive through `format`.
            unsafe {
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &raw mut count,
                    &raw mut header_length,
                )
            }
        }
        WireCodec::Hevc => {
            // SAFETY: Same contract as the H.264 call above.
            unsafe {
                CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                    format,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &raw mut count,
                    &raw mut header_length,
                )
            }
        }
    };
    if status != NO_ERR {
        return None;
    }
    let length_size = usize::try_from(header_length.clamp(1, 4)).unwrap_or(4);
    Some((count, length_size))
}

/// One parameter set from the format description.
///
/// The pointer is internal to the format description and only valid while the
/// sample buffer is alive, which is exactly the lifetime of the returned slice.
fn parameter_set_at(format: &CMFormatDescription, codec: WireCodec, index: usize) -> Option<&[u8]> {
    let mut pointer: *const u8 = std::ptr::null();
    let mut size = 0usize;
    let status = match codec {
        WireCodec::H264 => {
            // SAFETY: The out-pointers are valid for the duration of the call
            // and `index` is below the count read a moment ago.
            unsafe {
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format,
                    index,
                    &raw mut pointer,
                    &raw mut size,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            }
        }
        WireCodec::Hevc => {
            // SAFETY: Same contract as the H.264 call above.
            unsafe {
                CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                    format,
                    index,
                    &raw mut pointer,
                    &raw mut size,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            }
        }
    };
    if status != NO_ERR || pointer.is_null() || size == 0 {
        return None;
    }
    // SAFETY: The call reported `size` readable bytes at `pointer`, inside the
    // format description that `'a` ties the slice to.
    Some(unsafe { std::slice::from_raw_parts(pointer, size) })
}

/// The length-prefixed NAL units of one block buffer.
fn block_payload(block: &CMBlockBuffer) -> Option<&[u8]> {
    let mut total = 0usize;
    let mut pointer: *mut std::ffi::c_char = std::ptr::null_mut();
    // SAFETY: The out-pointers are valid and the block buffer is alive. Asking
    // for the whole buffer at offset 0 is what the Swift host does.
    let status =
        unsafe { block.data_pointer(0, std::ptr::null_mut(), &raw mut total, &raw mut pointer) };
    if status != NO_ERR || pointer.is_null() || total == 0 {
        return None;
    }
    // SAFETY: The call reported `total` contiguous, readable bytes at
    // `pointer`; the slice is tied to the block buffer's lifetime.
    Some(unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), total) })
}

/// A retained pixel buffer from a complete screen sample.
pub(crate) type CapturedBuffer = CFRetained<CVImageBuffer>;

/// A CoreVideo buffer kept across the delegate/thread boundary.
///
/// `CFRetained<CVImageBuffer>` is not declared `Send`/`Sync`, but a captured
/// pixel buffer is immutable and the encoder already reads it from another
/// thread (VideoToolbox consumes it asynchronously after `encode`).
pub(crate) struct RetainedBuffer(pub(crate) CapturedBuffer);

// SAFETY: read-only, retained, never mutated after capture.
unsafe impl Send for RetainedBuffer {}
// SAFETY: same as the Send impl: shared access is read-only.
unsafe impl Sync for RetainedBuffer {}

impl Clone for RetainedBuffer {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// The captured pixel buffer of a screen sample, retained for the encoder.
#[must_use]
pub(crate) fn image_buffer(sample: &CMSampleBuffer) -> Option<CapturedBuffer> {
    // SAFETY: `sample` is alive for the call and the returned buffer is
    // retained, so VideoToolbox can read it asynchronously.
    unsafe { sample.image_buffer() }
}

#[must_use]
/// A small luma thumbnail of one captured frame, for duplicate suppression.
///
/// 160x90 (a 1/16 scale of the 2560x1440 stream) is fine enough to see a
/// pointer: a 24 px cursor covers ~2-4 thumbnail pixels, which lifts one 8x8
/// block well above the threshold. A 64x36 mean (the first version) could not
/// see it at all, and hashing every change (the second) also encoded the
/// slowly drifting macOS wallpaper at ~22 fps, starving the encoder.
pub(crate) fn pixel_buffer_signature<const WIDTH: usize>(
    buffer: &CVPixelBuffer,
    out: &mut [u8],
) -> bool {
    if WIDTH == 0 || !out.len().is_multiple_of(WIDTH) || out.is_empty() {
        return false;
    }
    let height = out.len() / WIDTH;
    let source_width = CVPixelBufferGetWidth(buffer);
    let source_height = CVPixelBufferGetHeight(buffer);
    if source_width == 0 || source_height == 0 {
        return false;
    }
    if CVPixelBufferGetPlaneCount(buffer) == 0 {
        return false;
    }
    // SAFETY: the buffer is alive for the call; read-only locking does not
    // invalidate the encoder's later access.
    if unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) } != CV_OK {
        return false;
    }
    // SAFETY: plane 0 exists (checked above) and the lock keeps it valid.
    let base = CVPixelBufferGetBaseAddressOfPlane(buffer, 0).cast::<u8>();
    // SAFETY: a locked, valid buffer reports its own stride.
    let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0);
    let sampled = if base.is_null() || stride < source_width {
        false
    } else {
        // Reuse column offsets across all rows of this thumbnail.
        let columns: [usize; WIDTH] = std::array::from_fn(|x| x * source_width / WIDTH);
        for (y, out_row) in out.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
            let source_y = y * source_height / height;
            // SAFETY: source_y < source_height and the row is `source_width` bytes.
            let row =
                unsafe { std::slice::from_raw_parts(base.add(source_y * stride), source_width) };
            for (value, &column) in out_row.iter_mut().zip(&columns) {
                *value = row[column];
            }
        }
        true
    };
    // SAFETY: this function took the lock above.
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) };
    sampled
}

/// Pixel size and pixel format of a captured buffer, for the one-time log.
#[must_use]
pub(crate) fn pixel_buffer_description(buffer: &CVPixelBuffer) -> (usize, usize, u32) {
    (
        CVPixelBufferGetWidth(buffer),
        CVPixelBufferGetHeight(buffer),
        CVPixelBufferGetPixelFormatType(buffer),
    )
}

/// Allocates an IOSurface-backed NV12 pixel buffer for the encode test.
///
/// # Errors
///
/// The CoreVideo error when the allocation fails.
pub(crate) fn create_pixel_buffer(
    width: usize,
    height: usize,
) -> Result<CFRetained<CVPixelBuffer>, String> {
    let surface = CFDictionary::<CFString, CFType>::empty();
    let surface: &CFType = surface.as_ref();
    // SAFETY: The IOSurface attribute key is a static CFString from CoreVideo.
    let attributes = CFDictionary::from_slices(
        &[unsafe { kCVPixelBufferIOSurfacePropertiesKey }],
        &[surface],
    );
    let attributes: &CFDictionary = attributes.as_ref();
    let mut buffer: *mut CVPixelBuffer = std::ptr::null_mut();
    let Some(out) = NonNull::new(&raw mut buffer) else {
        return Err("pixel buffer out-pointer was null".to_owned());
    };
    // SAFETY: `out` is a valid out-pointer and the attributes dictionary is a
    // live CFDictionary of the documented shape.
    let status = unsafe {
        CVPixelBufferCreate(
            None,
            width,
            height,
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            Some(attributes),
            out,
        )
    };
    if status != CV_OK {
        return Err(format!("CVPixelBufferCreate({width}x{height}): {status}"));
    }
    // SAFETY: A successful create returns one owned reference.
    NonNull::new(buffer)
        .map(|buffer| unsafe { CFRetained::from_raw(buffer) })
        .ok_or_else(|| "CVPixelBufferCreate returned no buffer".to_owned())
}

/// Fills a pixel buffer with the Swift host's moving test pattern.
///
/// # Errors
///
/// A message when the buffer cannot be locked or has no luma plane.
pub(crate) fn fill_test_pattern(buffer: &CVPixelBuffer, index: usize) -> Result<(), String> {
    let width = CVPixelBufferGetWidth(buffer);
    let height = CVPixelBufferGetHeight(buffer);
    // SAFETY: The buffer is alive and exclusively owned by this call.
    if unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::empty()) } != CV_OK {
        return Err("CVPixelBufferLockBaseAddress failed".to_owned());
    }
    let result = fill_planes(buffer, index, width, height);
    // SAFETY: The buffer was locked above and is unlocked exactly once here.
    let _ = unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::empty()) };
    result
}

fn fill_planes(
    buffer: &CVPixelBuffer,
    index: usize,
    width: usize,
    height: usize,
) -> Result<(), String> {
    // The buffer is locked, so the luma plane pointer is valid for the whole
    // plane and `y_stride` is its row pitch.
    let y_base = CVPixelBufferGetBaseAddressOfPlane(buffer, 0);
    if y_base.is_null() {
        return Err("pixel buffer has no luma plane".to_owned());
    }
    let y_stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0);
    let row_bytes = width.min(y_stride);
    let shift = (index * 12) % width.max(1);
    for row in 0..height {
        // SAFETY: Row `row` is inside the locked plane (`height` rows of
        // `y_stride` bytes) and `row_bytes` does not cross the row end.
        let row_pointer = unsafe {
            std::slice::from_raw_parts_mut(y_base.cast::<u8>().add(row * y_stride), row_bytes)
        };
        let vertical = (row * 255 / height.max(1)) as u32;
        for (column, pixel) in row_pointer.iter_mut().enumerate() {
            let band: u32 = if ((column + shift) / 64).is_multiple_of(2) {
                32
            } else {
                224
            };
            // The Swift host averages in `Int`, so the sum must not overflow
            // `u8`; `midpoint` is exactly that average.
            *pixel = band.midpoint(vertical) as u8;
        }
    }
    if CVPixelBufferGetPlaneCount(buffer) < 2 {
        return Ok(());
    }
    // Plane 1 is the chroma plane of the same locked buffer.
    let uv_base = CVPixelBufferGetBaseAddressOfPlane(buffer, 1);
    if uv_base.is_null() {
        return Ok(());
    }
    let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 1);
    let chroma_height = CVPixelBufferGetHeightOfPlane(buffer, 1);
    let chroma_bytes = (width.min(uv_stride) / 2) * 2;
    let colour = (index * 3) % 256;
    // Signed, like the Swift host: (colour - 128) / 8 is -16..=15.
    let offset = (colour as i64 - 128) / 8;
    for row in 0..chroma_height {
        // SAFETY: Row `row` is inside the locked chroma plane and the slice
        // stops at the row end.
        let row_pointer = unsafe {
            std::slice::from_raw_parts_mut(uv_base.cast::<u8>().add(row * uv_stride), chroma_bytes)
        };
        for column in (0..chroma_bytes.saturating_sub(1)).step_by(2) {
            row_pointer[column] = (128 + offset) as u8;
            row_pointer[column + 1] = (128 - offset) as u8;
        }
    }
    Ok(())
}

/// The VideoToolbox property and specification keys this backend uses.
///
/// They are `extern` statics that VideoToolbox initializes at load time and
/// never mutates, so reading each one once keeps the FFI noise out of the
/// encoder configuration.
struct VtKeys {
    real_time: &'static CFString,
    allow_frame_reordering: &'static CFString,
    allow_temporal_compression: &'static CFString,
    max_frame_delay_count: &'static CFString,
    prioritize_encoding_speed: &'static CFString,
    expected_frame_rate: &'static CFString,
    max_keyframe_interval: &'static CFString,
    max_keyframe_interval_duration: &'static CFString,
    profile_level: &'static CFString,
    entropy_mode: &'static CFString,
    average_bit_rate: &'static CFString,
    data_rate_limits: &'static CFString,
    profile_h264_high_auto: &'static CFString,
    profile_hevc_main_auto: &'static CFString,
    entropy_cabac: &'static CFString,
    color_primaries: &'static CFString,
    transfer_function: &'static CFString,
    ycbcr_matrix: &'static CFString,
    primaries_bt709: &'static CFString,
    transfer_bt709: &'static CFString,
    matrix_bt709: &'static CFString,
    force_keyframe: &'static CFString,
    spec_hardware_accelerated: &'static CFString,
    spec_low_latency: &'static CFString,
    spec_encoder_id: &'static CFString,
    encoder_list_is_hardware: &'static CFString,
    encoder_list_codec_type: &'static CFString,
}

// SAFETY: Every field is a `&'static` reference to a VideoToolbox constant that
// is initialized before `main` and never mutated, so sharing the set across
// threads is sound.
unsafe impl Send for VtKeys {}
// SAFETY: same as the `Send` rationale above.
unsafe impl Sync for VtKeys {}

fn vt_keys() -> &'static VtKeys {
    static KEYS: OnceLock<VtKeys> = OnceLock::new();
    KEYS.get_or_init(|| {
        // SAFETY: Every key is a VideoToolbox extern static, initialized before
        // `main` and never mutated, so reading it is always sound.
        unsafe {
            VtKeys {
                real_time: kVTCompressionPropertyKey_RealTime,
                allow_frame_reordering: kVTCompressionPropertyKey_AllowFrameReordering,
                allow_temporal_compression: kVTCompressionPropertyKey_AllowTemporalCompression,
                max_frame_delay_count: kVTCompressionPropertyKey_MaxFrameDelayCount,
                prioritize_encoding_speed:
                    kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
                expected_frame_rate: kVTCompressionPropertyKey_ExpectedFrameRate,
                max_keyframe_interval: kVTCompressionPropertyKey_MaxKeyFrameInterval,
                max_keyframe_interval_duration:
                    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                profile_level: kVTCompressionPropertyKey_ProfileLevel,
                entropy_mode: kVTCompressionPropertyKey_H264EntropyMode,
                average_bit_rate: kVTCompressionPropertyKey_AverageBitRate,
                data_rate_limits: kVTCompressionPropertyKey_DataRateLimits,
                profile_h264_high_auto: kVTProfileLevel_H264_High_AutoLevel,
                profile_hevc_main_auto: kVTProfileLevel_HEVC_Main_AutoLevel,
                entropy_cabac: kVTH264EntropyMode_CABAC,
                color_primaries: kVTCompressionPropertyKey_ColorPrimaries,
                transfer_function: kVTCompressionPropertyKey_TransferFunction,
                ycbcr_matrix: kVTCompressionPropertyKey_YCbCrMatrix,
                primaries_bt709: kCVImageBufferColorPrimaries_ITU_R_709_2,
                transfer_bt709: kCVImageBufferTransferFunction_ITU_R_709_2,
                matrix_bt709: kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                force_keyframe: kVTEncodeFrameOptionKey_ForceKeyFrame,
                spec_hardware_accelerated:
                    kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder,
                spec_low_latency: kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
                spec_encoder_id: kVTVideoEncoderSpecification_EncoderID,
                encoder_list_is_hardware: kVTVideoEncoderList_IsHardwareAccelerated,
                encoder_list_codec_type: kVTVideoEncoderList_CodecType,
            }
        }
    })
}

// ---------------------------------------------------------------------------
// VideoToolbox
// ---------------------------------------------------------------------------

/// The consumer of encoded sample buffers; implemented by
/// [`super::encoder::EncoderCallback`].
pub(crate) trait VtOutput: Send + Sync {
    /// One compressed sample buffer, from VideoToolbox's callback thread.
    fn on_sample(&self, sample: &CMSampleBuffer);
}

/// Thin wrapper so the output refcon stays one pointer.
struct VtOutputHolder(Arc<dyn VtOutput>);

unsafe extern "C-unwind" fn output_callback(
    refcon: *mut c_void,
    _source_frame_refcon: *mut c_void,
    status: i32,
    _info_flags: VTEncodeInfoFlags,
    sample_buffer: *mut CMSampleBuffer,
) {
    if status != NO_ERR || refcon.is_null() || sample_buffer.is_null() {
        return;
    }
    // SAFETY: `refcon` is the `Arc<VtOutputHolder>` pointer passed to
    // VTCompressionSessionCreate; `VtEncoder` holds that Arc for strictly
    // longer than the session (field order in the struct guarantees the Arc is
    // dropped after the session is released).
    let holder = unsafe { &*(refcon.cast::<VtOutputHolder>()) };
    // SAFETY: VideoToolbox passes a live CMSampleBuffer that is valid for the
    // duration of the callback.
    let sample = unsafe { &*sample_buffer };
    catch_panics(|| holder.0.on_sample(sample));
}

/// A `VTCompressionSession` with the thread-safety VideoToolbox documents.
///
/// Apple documents `VTCompressionSessionEncodeFrame` and
/// `VTSessionSetProperty` as safe to call from multiple threads; the generated
/// binding cannot express that (the opaque type has no `Send`/`Sync`), so this
/// wrapper carries the assertion in one place instead of scattering
/// `unsafe impl` blocks.
pub(crate) struct VtSession(CFRetained<VTCompressionSession>);

// SAFETY: Apple documents VTCompressionSession as thread safe: encoding a
// frame and setting properties may happen concurrently from the capture queue
// and the session-control thread.
unsafe impl Send for VtSession {}
// SAFETY: same as the `Send` rationale above.
unsafe impl Sync for VtSession {}

impl VtSession {
    fn session(&self) -> &VTCompressionSession {
        &self.0
    }
}

/// The VideoToolbox encoder, configured like the Swift host's `VideoEncoder`.
pub(crate) struct VtEncoder {
    // Declared before `output` so the session is released first: VideoToolbox
    // may call the output refcon until the session is invalidated.
    session: Option<VtSession>,
    // Never read: kept alive so VideoToolbox's output refcon stays valid for
    // the whole session.
    _output: Arc<VtOutputHolder>,
    codec: WireCodec,
    rate_control: RateControl,
    quality_factor: f64,
}

impl VtEncoder {
    /// Independent software path for an overdue H.264 opening. Never
    /// fall back to the busy hardware encoder or the platform default.
    pub(crate) fn software_avc(
        width: u32,
        height: u32,
        bitrate_kbps: u32,
        fps: u32,
        output: Arc<dyn VtOutput>,
    ) -> Option<Self> {
        let codec = WireCodec::H264;
        let keys = vt_keys();
        let disabled: &CFType = CFBoolean::new(false);
        let id = CFString::from_static_str("com.apple.videotoolbox.videoencoder.h264");
        let settings = CFDictionary::from_slices(
            &[keys.spec_hardware_accelerated, keys.spec_encoder_id],
            &[disabled, &id],
        );
        let output = Arc::new(VtOutputHolder(output));
        let refcon = Arc::as_ptr(&output).cast_mut().cast::<c_void>();
        let session = create_session(codec, width, height, Some(&settings), refcon)?;
        let encoder = Self {
            session: Some(VtSession(session)),
            _output: output,
            codec,
            rate_control: RateControl::Vbr,
            quality_factor: 0.0,
        };
        let session = encoder.session.as_ref()?.session();
        configure_session(
            session,
            codec,
            fps,
            bitrate_kbps,
            RateControl::Vbr,
            0.0,
            false,
        );
        // Permit compact inter-frame refreshes of the same picture.
        set_bool(session, keys.allow_temporal_compression, true);
        prepare(session).ok()?;
        Some(encoder)
    }

    /// Creates a session, retrying the same three encoder specifications as the
    /// Swift host and re-applying the settings to whichever survived.
    ///
    /// # Errors
    ///
    /// A message describing the failing specification or preparation step.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create(
        codec: WireCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        rate_control: RateControl,
        quality_factor: f64,
        output: Arc<dyn VtOutput>,
    ) -> Result<Self, String> {
        let quality_factor = quality_factor.clamp(0.5, 0.95);
        let output = Arc::new(VtOutputHolder(output));
        let refcon = Arc::as_ptr(&output).cast_mut().cast::<c_void>();

        // Low-latency rate control rejects ConstantQualityFactor. Opening it
        // just to throw it away briefly occupies two hardware sessions.
        let mut failure = None;
        for spec in encoder_order(rate_control) {
            let settings = spec.map(|kind| encoder_specification(codec, kind));
            let Some(session) = create_session(codec, width, height, settings.as_deref(), refcon)
            else {
                continue;
            };
            let session = VtSession(session);
            let low_latency = matches!(spec, Some(EncoderSpec::LowLatency));
            let configured = configure_session(
                session.session(),
                codec,
                fps,
                bitrate_kbps,
                rate_control,
                quality_factor,
                low_latency,
            );
            if let Err(error) = prepare(session.session()) {
                // SAFETY: This session is ours and has not encoded any frames.
                unsafe { session.session().invalidate() };
                tracing::debug!(?spec, %error, "encoder preparation failed");
                failure = Some(error);
                continue;
            }
            if rate_control == RateControl::Quality && !configured {
                tracing::warn!(
                    "encoder does not support constant quality; using its fallback rate control"
                );
            }
            tracing::info!(
                width,
                height,
                codec = codec.label(),
                bitrate_kbps,
                fps,
                ?rate_control,
                configured,
                ?spec,
                "encoder ready"
            );
            return Ok(Self {
                session: Some(session),
                _output: output,
                codec,
                rate_control,
                quality_factor,
            });
        }
        Err(failure
            .unwrap_or_else(|| format!("VTCompressionSessionCreate({}) failed", codec.label())))
    }

    /// Latches a new bitrate, exactly like `setBitrate` in the Swift encoder.
    pub(crate) fn set_bitrate(&self, bitrate_kbps: u32) {
        let Some(session) = &self.session else {
            return;
        };
        let quality_applied = apply_rate_control(
            session.session(),
            self.rate_control,
            bitrate_kbps,
            self.quality_factor,
        );
        tracing::info!(
            bitrate_kbps,
            codec = self.codec.label(),
            rate_control = ?self.rate_control,
            quality = quality_applied,
            "encoder bitrate changed"
        );
    }

    /// Queues one frame.
    ///
    /// # Errors
    ///
    /// The VideoToolbox status when the frame was rejected.
    pub(crate) fn encode(
        &self,
        buffer: &CVImageBuffer,
        pts_us: i64,
        force_keyframe: bool,
    ) -> Result<(), i32> {
        let keys = vt_keys();
        let Some(session) = &self.session else {
            // The session was flushed and invalidated before this frame
            // reached the encoder, which happens when a viewer disconnects
            // during startup. Dropping the frame is correct; it is not an
            // encode error and nothing is watching.
            return Ok(());
        };
        let mut frame_properties: Option<CFRetained<CFDictionary<CFString, CFType>>> = None;
        if force_keyframe {
            let key = keys.force_keyframe;
            let value: &CFType = CFBoolean::new(true);
            frame_properties = Some(CFDictionary::from_slices(&[key], &[value]));
        }
        // SAFETY: `CMTimeMake` accepts any value/timescale pair; an invalid
        // result is rejected by VideoToolbox rather than misbehaving.
        let pts = unsafe { CMTime::new(pts_us, 1_000_000) };
        let mut info_flags = VTEncodeInfoFlags::empty();
        // SAFETY: `buffer` is a live NV12 IOSurface-backed image buffer, the
        // session is alive, and `info_flags` is a valid out-pointer.
        let status = unsafe {
            session.session().encode_frame(
                buffer,
                pts,
                invalid_time(),
                frame_properties.as_ref().map(AsRef::as_ref),
                std::ptr::null_mut(),
                &raw mut info_flags,
            )
        };
        if status == NO_ERR {
            Ok(())
        } else {
            Err(status)
        }
    }

    /// Wait for output on a private software session before scheduling its refresh.
    pub(crate) fn complete_pending(&self) {
        if let Some(session) = &self.session {
            // SAFETY: the session is live. An invalid timestamp selects all pending frames.
            unsafe {
                session.session().complete_frames(invalid_time());
            }
        }
    }

    /// Flushes buffered frames, then invalidates the session.
    pub(crate) fn finish(&mut self) {
        self.complete_pending();
        if let Some(session) = self.session.take() {
            // SAFETY: we own the session and have drained its pending frames.
            unsafe {
                session.session().invalidate();
            }
        }
    }
}

impl Drop for VtEncoder {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Explicit hardware preferences before the platform default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EncoderSpec {
    /// Hardware encoder plus VideoToolbox's low-latency rate control.
    LowLatency,
    /// The named AVE hardware encoder.
    Hardware,
}

fn encoder_order(rate: RateControl) -> [Option<EncoderSpec>; 3] {
    let quality = Some(EncoderSpec::Hardware);
    let realtime = Some(EncoderSpec::LowLatency);
    match rate {
        RateControl::Quality => [quality, realtime, None],
        RateControl::Vbr => [realtime, quality, None],
    }
}

#[test]
fn encoder_selection_preserves_both_fallbacks() {
    use EncoderSpec::{Hardware, LowLatency};
    assert_eq!(
        encoder_order(RateControl::Quality),
        [Some(Hardware), Some(LowLatency), None]
    );
    assert_eq!(
        encoder_order(RateControl::Vbr),
        [Some(LowLatency), Some(Hardware), None]
    );
}

fn encoder_specification(
    codec: WireCodec,
    spec: EncoderSpec,
) -> CFRetained<CFDictionary<CFString, CFType>> {
    let keys = vt_keys();
    let hardware = keys.spec_hardware_accelerated;
    let hardware_value: &CFType = CFBoolean::new(true);
    match spec {
        EncoderSpec::LowLatency => {
            let low_latency = keys.spec_low_latency;
            let value: &CFType = CFBoolean::new(true);
            CFDictionary::from_slices(&[hardware, low_latency], &[hardware_value, value])
        }
        EncoderSpec::Hardware => {
            let key = keys.spec_encoder_id;
            let id = CFString::from_static_str(hardware_encoder_id(codec));
            let id: &CFType = &id;
            CFDictionary::from_slices(&[hardware, key], &[hardware_value, id])
        }
    }
}

/// The named hardware encoder for `codec`, as the Swift host spells it.
fn hardware_encoder_id(codec: WireCodec) -> &'static str {
    match codec {
        WireCodec::H264 => "com.apple.videotoolbox.videoencoder.ave.avc",
        WireCodec::Hevc => "com.apple.videotoolbox.videoencoder.ave.hevc",
    }
}

fn create_session(
    codec: WireCodec,
    width: u32,
    height: u32,
    specification: Option<&CFDictionary<CFString, CFType>>,
    refcon: *mut c_void,
) -> Option<CFRetained<VTCompressionSession>> {
    let Ok(width) = i32::try_from(width) else {
        return None;
    };
    let Ok(height) = i32::try_from(height) else {
        return None;
    };
    let mut session: *mut VTCompressionSession = std::ptr::null_mut();
    let out = NonNull::new(&raw mut session)?;
    let specification: Option<&CFDictionary> = specification.map(AsRef::as_ref);
    // SAFETY: All arguments are plain values or live CF objects, `refcon` is the
    // holder the caller keeps alive for the session's lifetime, and `out` is a
    // valid out-pointer.
    let status = unsafe {
        VTCompressionSession::create(
            None,
            width,
            height,
            codec_type(codec),
            specification,
            None,
            None,
            Some(output_callback),
            refcon,
            out,
        )
    };
    if status != NO_ERR {
        tracing::debug!(
            status,
            codec = codec.label(),
            "VTCompressionSessionCreate failed"
        );
        return None;
    }
    // SAFETY: A successful create returns one owned reference.
    NonNull::new(session).map(|session| unsafe { CFRetained::from_raw(session) })
}

fn codec_type(codec: WireCodec) -> u32 {
    match codec {
        WireCodec::H264 => kCMVideoCodecType_H264,
        WireCodec::Hevc => kCMVideoCodecType_HEVC,
    }
}

fn prepare(session: &VTCompressionSession) -> Result<(), String> {
    // SAFETY: A freshly created session needs this before the first frame; the
    // status is reported to the caller.
    let status = unsafe { session.prepare_to_encode_frames() };
    if status == NO_ERR {
        Ok(())
    } else {
        Err(format!("PrepareToEncodeFrames failed ({status})"))
    }
}

/// Applies the common properties, the profile and the rate control.
///
/// Returns whether constant quality was accepted (or, for VBR, whether one of
/// its paths was). A rejected optional property is logged but does not fail
/// setup, matching the Swift host.
fn configure_session(
    session: &VTCompressionSession,
    codec: WireCodec,
    fps: u32,
    bitrate_kbps: u32,
    rate_control: RateControl,
    quality_factor: f64,
    low_latency: bool,
) -> bool {
    let keys = vt_keys();
    let mut ok = true;
    ok &= set_bool(session, keys.real_time, true);
    ok &= set_bool(session, keys.allow_frame_reordering, false);
    // No temporal layers: every frame is useful immediately, which keeps
    // latency down and lets the viewer decode each access unit on arrival.
    ok &= set_bool(session, keys.allow_temporal_compression, false);
    if low_latency {
        // Only the low-latency encoder advertises support; the hardware-only
        // fallback rejects it and relies on RealTime + no reordering.
        ok &= set_i64(session, keys.max_frame_delay_count, 0);
    }
    ok &= set_bool(session, keys.prioritize_encoding_speed, true);
    // The hint also picks the encoder block's clock. At the true rate the named
    // hardware encoder runs just fast enough and holds each frame most of an
    // interval: 1080p60 HEVC on an M1 Pro (2026-12-22) took 12.2 ms at 60, and
    // 6.4 ms at 180; 240 was no faster. Low-latency rate control budgets bits
    // from this value, so there it stays the true rate.
    let clock_factor = if rate_control == RateControl::Quality && !low_latency {
        3
    } else {
        1
    };
    ok &= set_i64(
        session,
        keys.expected_frame_rate,
        i64::from(fps) * clock_factor,
    );
    // One IDR at the start, then every 10 s: TCP delivers every frame, so
    // periodic IDRs only create bitrate spikes and visible quality dips.
    ok &= set_i64(session, keys.max_keyframe_interval, i64::from(fps) * 10);
    ok &= set_f64(session, keys.max_keyframe_interval_duration, 10.0);
    match codec {
        WireCodec::H264 => {
            ok &= set_cfstring(session, keys.profile_level, keys.profile_h264_high_auto);
            ok &= set_cfstring(session, keys.entropy_mode, keys.entropy_cabac);
        }
        WireCodec::Hevc => {
            // Main 8-bit 4:2:0 is what ScreenCaptureKit gives us and what
            // Windows hardware decoders support everywhere.
            ok &= set_cfstring(session, keys.profile_level, keys.profile_hevc_main_auto);
        }
    }
    if !set_cfstring(session, keys.color_primaries, keys.primaries_bt709) {
        tracing::debug!("encoder did not accept BT.709 color primaries");
    }
    if !set_cfstring(session, keys.transfer_function, keys.transfer_bt709) {
        tracing::debug!("encoder did not accept BT.709 transfer function");
    }
    if !set_cfstring(session, keys.ycbcr_matrix, keys.matrix_bt709) {
        tracing::debug!("encoder did not accept BT.709 YCbCr matrix");
    }
    let quality_applied = apply_rate_control(session, rate_control, bitrate_kbps, quality_factor);
    ok && quality_applied
}

/// The constant-quality key, newer than the macOS 14 SDK the Swift host builds
/// against, so both hosts construct it from its literal name.
fn constant_quality_key() -> CFRetained<CFString> {
    CFString::from_static_str("ConstantQualityFactor")
}

fn variable_bitrate_key() -> CFRetained<CFString> {
    CFString::from_static_str("VariableBitRate")
}

fn vbv_max_bitrate_key() -> CFRetained<CFString> {
    CFString::from_static_str("VBVMaxBitRate")
}

/// Constant quality with a hard ceiling, then the native VBR keys, then the
/// long-standing average + data-rate-limit pair, exactly like `applyRateControl`
/// in the Swift host.
fn apply_rate_control(
    session: &VTCompressionSession,
    rate_control: RateControl,
    bitrate_kbps: u32,
    quality_factor: f64,
) -> bool {
    let keys = vt_keys();
    let kbps = bitrate_kbps.max(500);
    let bps = i64::from(kbps) * 1000;

    if rate_control == RateControl::Quality
        && set_f64(session, &constant_quality_key(), quality_factor)
        && set_data_rate_limits(session, kbps, 1.15)
    {
        return true;
    }

    // Native variable-rate mode: the encoder allocates bits to complex frames
    // and clamps the peak to 1.5x the target.
    let native_vbr = set_f64(session, &variable_bitrate_key(), bps as f64)
        && set_f64(session, &vbv_max_bitrate_key(), (bps * 3 / 2) as f64);
    if native_vbr {
        return rate_control == RateControl::Vbr;
    }
    let _ = set_i64(session, keys.average_bit_rate, bps);
    let _ = set_data_rate_limits(session, kbps, 1.5);
    rate_control == RateControl::Vbr
}

/// `[bytes_per_second * factor, 1.0]` over a one-second window.
fn set_data_rate_limits(session: &VTCompressionSession, kbps: u32, factor: f64) -> bool {
    let bytes_per_second = i64::from(kbps.max(500)) * 1000 / 8;
    // Swift passes `Int(Double(bytesPerSecond) * factor)` and `1.0`, so the
    // first element is an integer CFNumber; keeping the same types keeps the
    // encoder's HRD parameters (and therefore the SPS) byte-identical.
    // SAFETY: `CFRetained::cast_unchecked` only changes the static type; a
    // CFNumber is a CFType.
    let values: Vec<CFRetained<CFType>> = unsafe {
        vec![
            CFRetained::cast_unchecked(CFNumber::new_i64(
                (bytes_per_second as f64 * factor) as i64,
            )),
            CFRetained::cast_unchecked(CFNumber::new_f64(1.0)),
        ]
    };
    let array = CFArray::from_retained_objects(&values);
    set_property(session, vt_keys().data_rate_limits, Some(&array))
}

fn set_property(session: &VTCompressionSession, key: &CFString, value: Option<&CFType>) -> bool {
    // SAFETY: The session is alive for the call and `value`, when present, is a
    // CFType of the kind the key expects.
    let status = unsafe { VTSessionSetProperty(session, key, value) };
    if status == NO_ERR {
        return true;
    }
    tracing::debug!(key = %key, status, "encoder property rejected");
    false
}

fn set_bool(session: &VTCompressionSession, key: &CFString, value: bool) -> bool {
    let value: &CFType = CFBoolean::new(value);
    set_property(session, key, Some(value))
}

fn set_i64(session: &VTCompressionSession, key: &CFString, value: i64) -> bool {
    let number = CFNumber::new_i64(value);
    set_property(session, key, Some(&number))
}

fn set_f64(session: &VTCompressionSession, key: &CFString, value: f64) -> bool {
    let number = CFNumber::new_f64(value);
    set_property(session, key, Some(&number))
}

fn set_cfstring(session: &VTCompressionSession, key: &CFString, value: &CFString) -> bool {
    set_property(session, key, Some(value))
}

/// Hardware-encoder probe for [`oyna_host_engine::DisplaySource::codecs`].
///
/// Reads VideoToolbox's encoder list and keeps the codecs with a hardware
/// entry; the host never advertises a codec it cannot hardware-encode.
#[must_use]
pub(crate) fn hardware_codecs() -> (bool, bool) {
    let mut list: *const CFArray = std::ptr::null();
    let Some(out) = NonNull::new(&raw mut list) else {
        return (false, false);
    };
    // SAFETY: `out` is a valid out-pointer and a NULL options dictionary means
    // "defaults".
    let status = unsafe { VTCopyVideoEncoderList(None, out) };
    if status != NO_ERR || list.is_null() {
        return (false, false);
    }
    let Some(list) = NonNull::new(list.cast_mut()) else {
        return (false, false);
    };
    // SAFETY: A successful call returns one owned array reference, and its
    // elements are encoder-info dictionaries built with kCFTypeArrayCallBacks.
    let entries: CFRetained<CFArray<CFType>> =
        unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(list)) };
    let keys = vt_keys();
    let mut h264 = false;
    let mut hevc = false;
    // SAFETY: The list keys are static CFStrings from VideoToolbox.
    let hardware_key = keys.encoder_list_is_hardware;
    let codec_key = keys.encoder_list_codec_type;
    let h264_type = codec_type(WireCodec::H264) as i32;
    let hevc_type = codec_type(WireCodec::Hevc) as i32;
    for index in 0..entries.len() {
        let Some(entry) = entries.get(index) else {
            continue;
        };
        // SAFETY: Videotoolbox builds every entry as a CFDictionary with
        // CFString keys, created with kCFTypeDictionaryKeyCallBacks.
        let entry: CFRetained<CFDictionary<CFString, CFType>> =
            unsafe { CFRetained::cast_unchecked(entry) };
        let hardware = entry
            .get(hardware_key)
            .and_then(|value| value.downcast::<CFBoolean>().ok())
            .is_some_and(|value| value.as_bool());
        if !hardware {
            continue;
        }
        let Some(codec) = entry
            .get(codec_key)
            .and_then(|value| value.downcast::<CFNumber>().ok())
            .and_then(|value| value.as_i32())
        else {
            continue;
        };
        h264 |= codec == h264_type;
        hevc |= codec == hevc_type;
    }
    (h264, hevc)
}

// ---------------------------------------------------------------------------
// Power assertions (plan 17, WK1)
// ---------------------------------------------------------------------------

/// The name `pmset -g assertions` shows for a host that is streaming.
const ASSERTION_NAME: &str = "Oyna is serving a viewer";
/// `kIOPMAssertionLevelOn`.
const ASSERTION_LEVEL_ON: u32 = 255;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    /// Creates an idle-sleep assertion and writes its id to `assertion_id`.
    fn IOPMAssertionCreateWithName(
        assertion_type: *const c_void,
        assertion_level: u32,
        assertion_name: *const c_void,
        assertion_id: *mut u32,
    ) -> i32;

    /// Releases an assertion previously created by
    /// `IOPMAssertionCreateWithName`.
    fn IOPMAssertionRelease(assertion_id: u32) -> i32;
}

/// Creates `kIOPMAssertPreventUserIdleSystemSleep`, or the display variant.
///
/// # Errors
///
/// The IOKit status when the assertion cannot be created (for example on a
/// machine that forbids it).
pub(crate) fn create_power_assertion(display: bool) -> Result<u32, String> {
    let assertion_type = if display {
        "PreventUserIdleDisplaySleep"
    } else {
        "PreventUserIdleSystemSleep"
    };
    let kind = CFString::from_static_str(assertion_type);
    let name = CFString::from_static_str(ASSERTION_NAME);
    let mut id: u32 = 0;
    // SAFETY: Both CFStrings are alive for the call and IOKit copies the name;
    // `id` is a live u32 the function writes on success.
    let status = unsafe {
        IOPMAssertionCreateWithName(
            CFRetained::as_ptr(&kind).as_ptr().cast(),
            ASSERTION_LEVEL_ON,
            CFRetained::as_ptr(&name).as_ptr().cast(),
            &raw mut id,
        )
    };
    if status == 0 {
        Ok(id)
    } else {
        Err(format!(
            "IOPMAssertionCreateWithName({assertion_type}) failed with 0x{status:x}"
        ))
    }
}

/// Releases an assertion from [`create_power_assertion`].
///
/// # Errors
///
/// The IOKit status when the id is not held.
pub(crate) fn release_power_assertion(id: u32) -> Result<(), String> {
    // SAFETY: IOKit accepts any id and reports an error instead of touching
    // memory when it is unknown.
    let status = unsafe { IOPMAssertionRelease(id) };
    if status == 0 {
        Ok(())
    } else {
        Err(format!(
            "IOPMAssertionRelease({id}) failed with 0x{status:x}"
        ))
    }
}

// ---------------------------------------------------------------------------
// Network interfaces (plan 17, WK2)
// ---------------------------------------------------------------------------

/// One up, non-loopback IPv4 interface with a hardware address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InterfaceV4 {
    /// BSD name, for logs only (`en0`, `en1`).
    pub name: String,
    /// The interface's six-byte hardware address.
    pub mac: [u8; 6],
    /// IPv4 address in network order.
    pub address: [u8; 4],
    /// IPv4 netmask in network order.
    pub netmask: [u8; 4],
}

/// Enumerates the interfaces a magic packet can be sent from.
///
/// Loopback, interfaces that are down, interfaces without a six-byte hardware
/// address (a `utun`, a bridge member) and interfaces without an IPv4 address
/// are skipped. The list is sorted by name so two calls on the same machine
/// produce the same document.
pub(crate) fn ipv4_interfaces() -> Vec<InterfaceV4> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` writes an owned linked list into `head`; every node
    // is read below before `freeifaddrs` releases the list.
    if unsafe { libc::getifaddrs(&raw mut head) } != 0 || head.is_null() {
        return Vec::new();
    }

    let mut macs: Vec<(String, [u8; 6])> = Vec::new();
    let mut addresses: Vec<(String, [u8; 4], [u8; 4])> = Vec::new();
    let mut cursor = head;
    while !cursor.is_null() {
        // SAFETY: every node returned by `getifaddrs` is valid until
        // `freeifaddrs`.
        let ifa = unsafe { &*cursor };
        let flags = ifa.ifa_flags;
        let up = flags & (libc::IFF_UP as u32) != 0;
        let loopback = flags & (libc::IFF_LOOPBACK as u32) != 0;
        if up && !loopback && !ifa.ifa_addr.is_null() && !ifa.ifa_name.is_null() {
            // SAFETY: `ifa_name` is a NUL-terminated string in the list.
            let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
                .to_string_lossy()
                .into_owned();
            // SAFETY: `ifa_addr` is non-null and points at a sockaddr whose
            // family byte is valid.
            let family = i32::from(unsafe { (*ifa.ifa_addr).sa_family });
            if family == libc::AF_LINK {
                if let Some(mac) = link_address(ifa) {
                    macs.push((name, mac));
                }
            } else if family == libc::AF_INET {
                // SAFETY: the family says this is a `sockaddr_in`.
                let socket = unsafe { &*ifa.ifa_addr.cast::<libc::sockaddr_in>() };
                let address = socket.sin_addr.s_addr.to_ne_bytes();
                let netmask = if ifa.ifa_netmask.is_null() {
                    [0u8; 4]
                } else {
                    // SAFETY: a netmask for an AF_INET address is a
                    // `sockaddr_in`.
                    unsafe { &*ifa.ifa_netmask.cast::<libc::sockaddr_in>() }
                        .sin_addr
                        .s_addr
                        .to_ne_bytes()
                };
                if address != [0, 0, 0, 0] && netmask != [0, 0, 0, 0] {
                    addresses.push((name, address, netmask));
                }
            }
        }
        cursor = ifa.ifa_next;
    }
    // SAFETY: the list came from `getifaddrs` and is no longer used.
    unsafe { libc::freeifaddrs(head) };

    let mut output: Vec<InterfaceV4> = addresses
        .into_iter()
        .filter_map(|(name, address, netmask)| {
            let mac = macs
                .iter()
                .find(|(candidate, _)| *candidate == name)
                .map(|(_, mac)| *mac)?;
            Some(InterfaceV4 {
                name,
                mac,
                address,
                netmask,
            })
        })
        .collect();
    output.sort_by(|left, right| left.name.cmp(&right.name));
    output.dedup_by(|left, right| left.mac == right.mac && left.address == right.address);
    output
}

/// The six-byte hardware address of an `AF_LINK` interface, if it has one.
///
/// `sdl_data` is a variable-length tail (`LLADDR` is `sdl_data + sdl_nlen`),
/// so the bytes are read from the raw sockaddr and bounded by `sa_len`.
fn link_address(ifa: &libc::ifaddrs) -> Option<[u8; 6]> {
    // SAFETY: the caller checked the family is `AF_LINK`.
    let link = unsafe { &*ifa.ifa_addr.cast::<libc::sockaddr_dl>() };
    let name_len = usize::from(link.sdl_nlen);
    let address_len = usize::from(link.sdl_alen);
    let offset = std::mem::offset_of!(libc::sockaddr_dl, sdl_data) + name_len;
    if address_len != 6 || offset + address_len > usize::from(link.sdl_len) {
        return None;
    }
    let mut mac = [0u8; 6];
    // SAFETY: `sa_len` bounds the variable-length address, checked above, and
    // the bytes are copied into an owned array.
    unsafe {
        std::ptr::copy_nonoverlapping(ifa.ifa_addr.cast::<u8>().add(offset), mac.as_mut_ptr(), 6);
    }
    if mac == [0; 6] { None } else { Some(mac) }
}

// ---------------------------------------------------------------------------
// DNS-SD (Bonjour)
// ---------------------------------------------------------------------------

/// A `DNSServiceRef` from the system responder; opaque outside this module.
type DnsServiceRef = *mut c_void;

type DnsServiceRegisterReply = unsafe extern "C" fn(
    DnsServiceRef,
    u32,
    i32,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_void,
);

// These live in libSystem (`libsystem_dnssd`), which every Rust binary links,
// so no `#[link]` is needed.
unsafe extern "C" {
    fn DNSServiceRegister(
        sd_ref: *mut DnsServiceRef,
        flags: u32,
        interface_index: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        txt_len: u16,
        txt_record: *const c_void,
        callback: Option<DnsServiceRegisterReply>,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceSetDispatchQueue(sd_ref: DnsServiceRef, queue: *mut c_void) -> i32;
    fn DNSServiceRefDeallocate(sd_ref: DnsServiceRef);
}

/// The system responder delivers registration replies and conflicts on a
/// private serial queue. An idle host needs no dedicated thread or timer.
pub(crate) struct DnsRegistration {
    reference: DnsServiceRef,
    queue: dispatch2::DispatchRetained<DispatchQueue>,
}

impl std::fmt::Debug for DnsRegistration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DnsRegistration")
            .field("live", &!self.reference.is_null())
            .finish_non_exhaustive()
    }
}

// SAFETY: after scheduling, the only operation on this reference is
// deallocation on the same serial queue, regardless of which thread drops it.
unsafe impl Send for DnsRegistration {}

impl DnsRegistration {
    /// Publishes `name` on `_oyna._tcp` at `port`, with the raw `txt` record.
    ///
    /// # Errors
    ///
    /// A message when the name has a NUL, the TXT record exceeds 64 KiB, or the
    /// system responder refuses the registration.
    pub(crate) fn register(name: &str, port: u16, txt: &[u8]) -> Result<Self, String> {
        let name = CString::new(name)
            .map_err(|_| "the Bonjour instance name contains a NUL".to_string())?;
        let txt_len =
            u16::try_from(txt.len()).map_err(|_| "the TXT record is too long".to_string())?;
        let mut reference: DnsServiceRef = std::ptr::null_mut();
        // SAFETY: every pointer is valid for the call; `reference` is written
        // out and owned by the value returned below. The port must be in
        // network byte order.
        let status = unsafe {
            DNSServiceRegister(
                std::ptr::addr_of_mut!(reference),
                0,
                0,
                name.as_ptr(),
                c"_oyna._tcp.".as_ptr(),
                c"local.".as_ptr(),
                std::ptr::null(),
                port.to_be(),
                txt_len,
                if txt.is_empty() {
                    std::ptr::null()
                } else {
                    txt.as_ptr().cast()
                },
                Some(register_reply),
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(format!("DNSServiceRegister failed with error {status}"));
        }
        if reference.is_null() {
            return Err("DNSServiceRegister returned no reference".to_string());
        }
        let queue = DispatchQueue::new("oyna.dnssd", DispatchQueueAttr::SERIAL);
        // SAFETY: both objects are live. The registration owns the queue until
        // after deallocation. DNS-SD alone consumes the socket from here on.
        let status = unsafe {
            DNSServiceSetDispatchQueue(
                reference,
                dispatch2::DispatchRetained::as_ptr(&queue).as_ptr().cast(),
            )
        };
        if status != 0 {
            // SAFETY: scheduling failed so we still have exclusive ownership.
            unsafe { DNSServiceRefDeallocate(reference) };
            return Err(format!(
                "DNSServiceSetDispatchQueue failed with error {status}"
            ));
        }
        Ok(Self { reference, queue })
    }
}

impl Drop for DnsRegistration {
    fn drop(&mut self) {
        let address = self.reference as usize;
        // DNS-SD requires deallocation on the scheduling queue. Only the
        // registration callback runs there and it never owns this handle.
        self.queue.exec_sync(move || {
            // SAFETY: serialized with all replies, and called once by Drop.
            unsafe { DNSServiceRefDeallocate(address as DnsServiceRef) };
        });
    }
}

unsafe extern "C" fn register_reply(
    _reference: DnsServiceRef,
    _flags: u32,
    error: i32,
    name: *const c_char,
    _regtype: *const c_char,
    _domain: *const c_char,
    _context: *mut c_void,
) {
    // DNS-SD passes a NUL-terminated instance name valid for this call.
    let name = if name.is_null() {
        "?".to_string()
    } else {
        // SAFETY: checked non-NULL above; the string is valid for the call.
        unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned()
    };
    catch_panics(|| {
        if error == 0 {
            tracing::info!(name = %name, "bonjour published");
        } else {
            tracing::warn!(name = %name, error, "bonjour publish failed");
        }
    });
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// `SCStreamFrameInfoStatus` and `kCMSampleAttachmentKey_NotSync` are declared
/// as `NSString`; CoreFoundation dictionaries are keyed by `CFString` and the
/// two are toll-free bridged.
fn cf_string(key: &objc2_foundation::NSString) -> &CFString {
    // SAFETY: NSString and CFString are toll-free bridged: the same object is
    // valid as either type for its whole lifetime.
    unsafe { &*std::ptr::from_ref(key).cast::<CFString>() }
}

fn nserror_message(error: *mut NSError) -> Option<String> {
    // SAFETY: ScreenCaptureKit passes either NULL or a live NSError.
    NonNull::new(error).map(|error| unsafe { error.as_ref() }.localizedDescription().to_string())
}

fn nserror_text(error: &NSError) -> String {
    error.localizedDescription().to_string()
}

/// Keeps a Rust panic from unwinding into Objective-C, which would be undefined
/// behaviour.
fn catch_panics(body: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(body)).is_err() {
        tracing::error!("panic in a capture/encode callback; frame dropped");
    }
}
