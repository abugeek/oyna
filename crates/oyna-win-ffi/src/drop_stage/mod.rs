//! The moment of a Drop on a Windows screen: the scene and sounds all Oyna
//! devices share, drawn into a swap chain the shell puts in a panel.
//!
//! The shell calls [`oyna_drop_stage_frame`] for every frame and adds only the
//! words and buttons. One thread owns a stage; the shell's is the UI thread.

#[cfg(windows)]
mod feel;
#[cfg(windows)]
mod paint;

/// For the tests on other systems: everything but the picture and the sound.
#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps, clippy::unused_self)] // As on Windows.
mod paint {
    use std::ffi::c_void;

    pub(super) struct Painter;

    impl Painter {
        pub(super) fn new(_size: super::Size) -> Result<Self, String> {
            Ok(Self)
        }

        pub(super) fn swap_chain(&self) -> *mut c_void {
            std::ptr::null_mut()
        }

        pub(super) fn resize(&mut self, _size: super::Size) -> Result<(), String> {
            Ok(())
        }

        pub(super) fn photo(&mut self, _photo: &super::Photo) -> Result<(), String> {
            Ok(())
        }

        pub(super) fn draw(&mut self, _uniforms: &[f32; 32]) -> Result<(), String> {
            Ok(())
        }
    }
}

#[cfg(not(windows))]
#[allow(clippy::unused_self)]
mod feel {
    use oyna_drop::scene::{DropCue, DropSide};

    pub(super) struct Feel;

    impl Feel {
        pub(super) fn new(_side: DropSide) -> Self {
            Self
        }

        pub(super) fn hum(&mut self, _volume: f32, _rate: f32) {}

        pub(super) fn play(&mut self, _cue: DropCue) {}
    }
}

use std::ffi::c_void;
use std::ptr;

use oyna_drop::scene::{DropCue, DropPhase, DropScene, DropSide, Movement, UNIT_MM};

use crate::strings::{fail, fail_message};
use crate::{OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_AVAILABLE, OYNA_OK};
use feel::Feel;
use paint::Painter;

/// `oyna_drop_stage_new`: this PC gives, or gets.
pub const OYNA_DROP_SENDER: i32 = 0;
pub const OYNA_DROP_RECEIVER: i32 = 1;

/// `OynaDropFrame.phase`: the other device is not here, or no longer.
pub const OYNA_DROP_APART: i32 = 0;
/// The ring is whole. The photo can be pushed through.
pub const OYNA_DROP_TOGETHER: i32 = 1;
/// The pointer holds the photo.
pub const OYNA_DROP_HELD: i32 = 2;
/// It left the hand and has not arrived.
pub const OYNA_DROP_FLYING: i32 = 3;
/// Sender: it is gone. Receiver: it has landed.
pub const OYNA_DROP_LANDED: i32 = 4;

/// Bits of `OynaDropFrame.cues`: the ring closed.
pub const OYNA_DROP_CUE_MEET: u32 = 1 << 1;
/// The flick. The sender offers the files now.
pub const OYNA_DROP_CUE_SEND: u32 = 1 << 4;
/// The photo landed.
pub const OYNA_DROP_CUE_LAND: u32 = 1 << 5;
/// It is sharp and saved.
pub const OYNA_DROP_CUE_SAVED: u32 = 1 << 6;
/// It came back.
pub const OYNA_DROP_CUE_BACK: u32 = 1 << 7;

/// `oyna_drop_stage_act`: the other device is there.
pub const OYNA_DROP_ACT_NEAR: i32 = 0;
/// It went away before anything was sent.
pub const OYNA_DROP_ACT_APART: i32 = 1;
/// Send without the gesture.
pub const OYNA_DROP_ACT_SEND: i32 = 2;
/// Receiver: the files were offered and taken.
pub const OYNA_DROP_ACT_OFFERED: i32 = 3;
/// `value` of the bytes are here, 0 to 1.
pub const OYNA_DROP_ACT_RECEIVED: i32 = 4;
pub const OYNA_DROP_ACT_SAVED: i32 = 5;
pub const OYNA_DROP_ACT_FAILED: i32 = 6;

/// `oyna_drop_stage_touch`.
pub const OYNA_DROP_TOUCH_DOWN: i32 = 0;
pub const OYNA_DROP_TOUCH_MOVE: i32 = 1;
pub const OYNA_DROP_TOUCH_UP: i32 = 2;
/// The system took the pointer away.
pub const OYNA_DROP_TOUCH_CANCEL: i32 = 3;

/// A photo comes at screen size; more would only cost memory.
const MOST_PIXELS: u32 = 4096;
/// The colours that arrive before the preview.
const GRID_SIDE: u32 = 16;
/// The hum stays under everything else.
const HUM: f32 = 0.5;

/// The screen's share for one stage.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    /// Pixels.
    width: u32,
    height: u32,
    /// Pixels in a point.
    scale: f32,
}

impl Size {
    fn new(width: f32, height: f32, scale: f32) -> Self {
        let scale = if scale.is_finite() {
            scale.clamp(0.5, 8.0)
        } else {
            1.0
        };
        // Out of range stops at the limits, and NaN becomes 0.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pixels = |points: f32| ((points * scale).round() as u32).clamp(1, 8192);
        Self {
            width: pixels(width),
            height: pixels(height),
            scale,
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
struct Photo {
    /// Blue, green, red and an unused byte, row by row.
    bgra: Vec<u8>,
    width: u32,
    height: u32,
}

/// What one frame says to the shell.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OynaDropFrame {
    /// `OYNA_DROP_APART` to `OYNA_DROP_LANDED`.
    pub phase: i32,
    /// `OYNA_DROP_CUE_*` bits.
    pub cues: u32,
    /// With `moved`, pass these on with `oyna_drop_send_moved`.
    pub through: f32,
    pub offset: f32,
    pub speed: f32,
    pub moved: u8,
    /// Letting go now would send.
    pub would_send: u8,
    /// Nothing moves: no more frames are needed until something changes.
    pub still: u8,
    pub reserved: u8,
}

/// One Drop on this screen. Opaque to C#.
pub struct OynaDropStage {
    scene: DropScene,
    painter: Painter,
    feel: Feel,
    size: Size,
    /// Kept for a new painter when the graphics driver restarts.
    photo: Option<Photo>,
}

impl std::fmt::Debug for OynaDropStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OynaDropStage")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Compiles the shader before the first Drop needs it.
pub(crate) fn warm_up() {
    #[cfg(windows)]
    if let Err(error) = paint::shaders() {
        tracing::warn!(%error, "a Drop cannot be drawn here");
    }
}

impl OynaDropStage {
    fn new(side: DropSide, calm: bool) -> Result<Self, String> {
        // The real size arrives with the first layout.
        let (width, height) = (400.0, 640.0);
        let room = Size::new(width, height, 1.0);
        Ok(Self {
            scene: DropScene::new(side, width, height, width, calm),
            painter: Painter::new(room)?,
            feel: Feel::new(side),
            size: room,
            photo: None,
        })
    }

    fn frame(&mut self, dt: f32) -> (OynaDropFrame, Result<(), String>) {
        let frame = self.scene.frame(dt);
        let uniforms = self.scene.uniforms(&frame);
        self.feel.hum(frame.hum * HUM, frame.hum_rate);
        for cue in &frame.cues {
            self.feel.play(*cue);
        }
        let motion = frame.motion.unwrap_or_default();
        let told = OynaDropFrame {
            phase: match self.scene.phase() {
                DropPhase::Apart => OYNA_DROP_APART,
                DropPhase::Together => OYNA_DROP_TOGETHER,
                DropPhase::Held => OYNA_DROP_HELD,
                DropPhase::Flying => OYNA_DROP_FLYING,
                DropPhase::Landed => OYNA_DROP_LANDED,
            },
            cues: frame.cues.iter().fold(0, |bits, cue| bits | cue_bit(*cue)),
            through: motion.through,
            offset: motion.offset,
            speed: motion.speed,
            moved: u8::from(frame.motion.is_some()),
            would_send: u8::from(self.scene.would_send()),
            still: u8::from(frame.still),
            reserved: 0,
        };
        (told, self.painter.draw(&uniforms))
    }

    /// The driver restarted or the graphics card is gone.
    fn repaint(&mut self) -> Result<(), String> {
        self.painter = Painter::new(self.size)?;
        self.photo
            .as_ref()
            .map_or(Ok(()), |photo| self.painter.photo(photo))
    }
}

fn cue_bit(cue: DropCue) -> u32 {
    1 << match cue {
        DropCue::Tick => 0,
        DropCue::Meet => 1,
        DropCue::Part => 2,
        DropCue::Grab => 3,
        DropCue::Send => 4,
        DropCue::Land => 5,
        DropCue::Saved => 6,
        DropCue::Back => 7,
    }
}

/// # Safety
///
/// `stage` must be null or a live handle that nothing else uses meanwhile.
unsafe fn handle<'a>(stage: *mut OynaDropStage) -> Result<&'a mut OynaDropStage, i32> {
    // SAFETY: null or live and unshared, per this function's contract.
    unsafe { stage.as_mut() }
        .ok_or_else(|| fail_message(OYNA_ERROR_INVALID_ARGUMENT, "stage is required"))
}

/// The real length that `unit` in [`oyna_drop_stage_resize`] stands for.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_drop_unit_mm() -> f32 {
    UNIT_MM
}

/// Opens the moment on this screen. `calm` is not 0 when Windows shows no
/// animations. Everything on a stage has to happen on one thread.
///
/// # Safety
///
/// `out_error` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_stage_new(
    side: i32,
    calm: i32,
    out_error: *mut i32,
) -> *mut OynaDropStage {
    let side = match side {
        OYNA_DROP_SENDER => DropSide::Sender,
        OYNA_DROP_RECEIVER => DropSide::Receiver,
        _ => {
            // SAFETY: null or writable, per the contract.
            unsafe { fail(OYNA_ERROR_INVALID_ARGUMENT, "no such side", out_error) };
            return ptr::null_mut();
        }
    };
    match OynaDropStage::new(side, calm != 0) {
        Ok(stage) => Box::into_raw(Box::new(stage)),
        Err(message) => {
            // SAFETY: null or writable, per the contract.
            unsafe { fail(OYNA_ERROR_NOT_AVAILABLE, &message, out_error) };
            ptr::null_mut()
        }
    }
}

/// # Safety
///
/// `stage` must be null or a live handle, which this frees. Take its swap chain
/// out of the panel first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_stage_free(stage: *mut OynaDropStage) {
    if !stage.is_null() {
        // SAFETY: made by `Box::into_raw` in new and freed only here.
        drop(unsafe { Box::from_raw(stage) });
    }
}

/// The borrowed `IDXGISwapChain1` for the panel. It is another one after
/// `oyna_drop_stage_frame` returned `OYNA_ERROR_NOT_AVAILABLE`.
///
/// # Safety
///
/// `stage` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_stage_swap_chain(stage: *mut OynaDropStage) -> *mut c_void {
    // SAFETY: per this function's contract.
    unsafe { handle(stage) }.map_or(ptr::null_mut(), |stage| stage.painter.swap_chain())
}

/// The panel's size in points, `scale` pixels in each, and how many points
/// `oyna_drop_unit_mm` is on this monitor.
///
/// # Safety
///
/// `stage` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_stage_resize(
    stage: *mut OynaDropStage,
    width: f32,
    height: f32,
    scale: f32,
    unit: f32,
) -> i32 {
    // SAFETY: per this function's contract.
    let stage = match unsafe { handle(stage) } {
        Ok(stage) => stage,
        Err(code) => return code,
    };
    stage.scene.resize(width, height, unit);
    let size = Size::new(width, height, scale);
    if size == stage.size {
        return OYNA_OK;
    }
    stage.size = size;
    match stage.painter.resize(size) {
        Ok(()) => OYNA_OK,
        Err(message) => fail_message(OYNA_ERROR_NOT_AVAILABLE, &message),
    }
}

/// The picture on the card: blue, green, red and one unused byte, row by row
/// without gaps. 16x16 are only its colours.
///
/// # Safety
///
/// `stage` must be null or a live handle; `bgra` must point to
/// `width * height * 4` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_stage_photo(
    stage: *mut OynaDropStage,
    bgra: *const u8,
    width: u32,
    height: u32,
) -> i32 {
    // SAFETY: per this function's contract.
    let stage = match unsafe { handle(stage) } {
        Ok(stage) => stage,
        Err(code) => return code,
    };
    if bgra.is_null() || !(1..=MOST_PIXELS).contains(&width) || !(1..=MOST_PIXELS).contains(&height)
    {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "1 to 4096 pixels a side");
    }
    let bytes = width as usize * height as usize * 4;
    let photo = Photo {
        // SAFETY: that many readable bytes, per the contract.
        bgra: unsafe { std::slice::from_raw_parts(bgra, bytes) }.to_vec(),
        width,
        height,
    };
    // Sixteen colours say nothing about the shape.
    if width > GRID_SIDE {
        #[allow(clippy::cast_precision_loss)] // At most 4096.
        stage.scene.set_aspect(width as f32 / height as f32);
    }
    let shown = stage.painter.photo(&photo);
    stage.photo = Some(photo);
    match shown {
        Ok(()) => OYNA_OK,
        Err(message) => fail_message(OYNA_ERROR_NOT_AVAILABLE, &message),
    }
}

/// The pointer, in points from the top left corner, and the time in seconds
/// since the stage opened. `action` is an `OYNA_DROP_TOUCH_*`. Returns 1 when a
/// press took the photo, else 0.
///
/// # Safety
///
/// `stage` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_stage_touch(
    stage: *mut OynaDropStage,
    action: i32,
    x: f32,
    y: f32,
    time: f32,
) -> i32 {
    // SAFETY: per this function's contract.
    let Ok(stage) = (unsafe { handle(stage) }) else {
        return 0;
    };
    match action {
        OYNA_DROP_TOUCH_DOWN => return i32::from(stage.scene.touch_down(x, y, time)),
        OYNA_DROP_TOUCH_MOVE => stage.scene.touch_move(x, y, time),
        OYNA_DROP_TOUCH_UP => stage.scene.touch_up(time, false),
        _ => stage.scene.touch_up(time, true),
    }
    0
}

/// Something happened: one of `OYNA_DROP_ACT_*`. `value` is for
/// `OYNA_DROP_ACT_RECEIVED`.
///
/// # Safety
///
/// `stage` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_stage_act(
    stage: *mut OynaDropStage,
    act: i32,
    value: f32,
) -> i32 {
    // SAFETY: per this function's contract.
    let scene = match unsafe { handle(stage) } {
        Ok(stage) => &mut stage.scene,
        Err(code) => return code,
    };
    match act {
        OYNA_DROP_ACT_NEAR => scene.set_near(true),
        OYNA_DROP_ACT_APART => scene.set_near(false),
        OYNA_DROP_ACT_SEND => scene.send(),
        OYNA_DROP_ACT_OFFERED => scene.offered(),
        OYNA_DROP_ACT_RECEIVED => scene.set_received(value),
        OYNA_DROP_ACT_SAVED => scene.saved(),
        OYNA_DROP_ACT_FAILED => scene.failed(),
        _ => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "no such act"),
    }
    OYNA_OK
}

/// The other hand moved: the numbers of an `OYNA_DROP_MOVED`.
///
/// # Safety
///
/// `stage` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_stage_moved(
    stage: *mut OynaDropStage,
    through: f32,
    offset: f32,
    speed: f32,
) -> i32 {
    // SAFETY: per this function's contract.
    match unsafe { handle(stage) } {
        Ok(stage) => {
            stage.scene.peer_moved(Movement {
                through,
                offset,
                speed,
            });
            OYNA_OK
        }
        Err(code) => code,
    }
}

/// Moves everything on by `dt` seconds, draws it, plays what is to be heard and
/// says what happened. After `OYNA_ERROR_NOT_AVAILABLE` the frame still counts,
/// but the panel needs the new swap chain, or null when there is none.
///
/// # Safety
///
/// `stage` must be null or a live handle; `out_frame` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_drop_stage_frame(
    stage: *mut OynaDropStage,
    dt: f32,
    out_frame: *mut OynaDropFrame,
) -> i32 {
    // SAFETY: per this function's contract.
    let stage = match unsafe { handle(stage) } {
        Ok(stage) => stage,
        Err(code) => return code,
    };
    if out_frame.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "out_frame is required");
    }
    let (frame, drawn) = stage.frame(dt);
    // SAFETY: checked non-null and writable per the contract.
    unsafe { *out_frame = frame };
    let Err(message) = drawn else { return OYNA_OK };
    tracing::warn!(%message, "a Drop starts drawing again");
    if let Err(again) = stage.repaint() {
        tracing::warn!(%again, "a Drop cannot be drawn");
    }
    fail_message(OYNA_ERROR_NOT_AVAILABLE, &message)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::undocumented_unsafe_blocks)]
mod tests {
    use super::*;

    struct Stage(*mut OynaDropStage);

    impl Drop for Stage {
        fn drop(&mut self) {
            unsafe { oyna_drop_stage_free(self.0) };
        }
    }

    impl Stage {
        fn new(side: i32) -> Self {
            let mut error = OYNA_OK;
            let stage = unsafe { oyna_drop_stage_new(side, 0, &raw mut error) };
            assert_eq!(error, OYNA_OK);
            assert!(!stage.is_null());
            Self(stage)
        }

        /// The cues heard in that time, and the last frame.
        fn run(&self, seconds: f32) -> (u32, OynaDropFrame) {
            let mut frame = OynaDropFrame::default();
            let mut cues = 0;
            let mut left = seconds;
            while left > 0.0 {
                let code = unsafe { oyna_drop_stage_frame(self.0, 1.0 / 60.0, &raw mut frame) };
                assert_eq!(code, OYNA_OK);
                cues |= frame.cues;
                left -= 1.0 / 60.0;
            }
            (cues, frame)
        }

        fn act(&self, act: i32) {
            assert_eq!(unsafe { oyna_drop_stage_act(self.0, act, 0.0) }, OYNA_OK);
        }
    }

    #[test]
    fn a_photo_is_pushed_through_the_ring_and_saved() {
        let stage = Stage::new(OYNA_DROP_SENDER);
        let red = [0u8, 0, 255, 255].repeat(64 * 80);
        unsafe {
            assert_eq!(
                oyna_drop_stage_resize(stage.0, 460.0, 720.0, 1.5, 340.0),
                OYNA_OK
            );
            assert_eq!(
                oyna_drop_stage_photo(stage.0, red.as_ptr(), 64, 80),
                OYNA_OK
            );
        }
        stage.act(OYNA_DROP_ACT_NEAR);
        let (cues, frame) = stage.run(2.0);
        assert_eq!(frame.phase, OYNA_DROP_TOGETHER);
        assert!(cues & OYNA_DROP_CUE_MEET != 0);

        stage.act(OYNA_DROP_ACT_SEND);
        let (cues, _) = stage.run(1.0);
        assert!(cues & OYNA_DROP_CUE_SEND != 0);
        stage.act(OYNA_DROP_ACT_SAVED);
        let (cues, frame) = stage.run(3.0);
        assert!(cues & OYNA_DROP_CUE_SAVED != 0, "{cues:b}");
        assert_eq!(frame.phase, OYNA_DROP_LANDED);
    }

    #[test]
    fn what_the_shell_gets_wrong_is_refused() {
        let stage = Stage::new(OYNA_DROP_RECEIVER);
        let mut error = OYNA_OK;
        unsafe {
            assert!(oyna_drop_stage_new(2, 0, &raw mut error).is_null());
            assert_eq!(error, OYNA_ERROR_INVALID_ARGUMENT);
            let byte = 0u8;
            for (width, height) in [(0, 1), (1, 0), (5000, 1)] {
                assert_eq!(
                    oyna_drop_stage_photo(stage.0, &raw const byte, width, height),
                    OYNA_ERROR_INVALID_ARGUMENT
                );
            }
            assert_eq!(
                oyna_drop_stage_act(stage.0, 7, 0.0),
                OYNA_ERROR_INVALID_ARGUMENT
            );
            assert_eq!(
                oyna_drop_stage_resize(stage.0, f32::NAN, -1.0, f32::NAN, f32::NAN),
                OYNA_OK
            );
            assert_eq!(oyna_drop_stage_touch(ptr::null_mut(), 0, 0.0, 0.0, 0.0), 0);
            oyna_drop_stage_free(ptr::null_mut());
        }
        stage.run(0.1);
    }
}
