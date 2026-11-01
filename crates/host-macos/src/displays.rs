//! Display enumeration, size fitting and refresh-rate matching.
//!
//! A port of `fitSize` and `DisplayMode.swift`: the host never upscales, keeps
//! the display's aspect ratio, rounds to even dimensions, and can raise the
//! display's refresh rate to the frame rate the viewer asked for. The decision
//! logic is pure so it is unit-tested without a display attached.

use oyna_host_engine::DisplayInfo;

use crate::sys;

/// One usable display mode: pixel size and refresh rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayModeInfo {
    /// Whether the mode is usable for the desktop GUI.
    pub gui_usable: bool,
    /// Width in pixels.
    pub pixel_width: usize,
    /// Height in pixels.
    pub pixel_height: usize,
    /// Width in points.
    pub point_width: usize,
    /// Height in points.
    pub point_height: usize,
    /// Refresh rate in Hz; `0` when the display does not report one.
    pub refresh_rate: f64,
}

/// Fits a requested maximum into the display's native pixel size.
///
/// A zero cap means "native display size". The result is always even and at
/// most the native size: 1440p content must come from a 1440p desktop, never
/// from stretched 1080p pixels.
#[must_use]
// Both dimensions are positive and the ratio of two positive sizes is
// positive, so the rounded result can never be negative.
#[allow(clippy::cast_sign_loss)]
pub fn fit_size(
    pixel_width: u32,
    pixel_height: u32,
    max_width: u32,
    max_height: u32,
) -> (u32, u32) {
    let pixel_width = pixel_width.max(2);
    let pixel_height = pixel_height.max(2);
    let cap_width = if max_width > 0 {
        max_width.min(pixel_width)
    } else {
        pixel_width
    };
    let cap_height = if max_height > 0 {
        max_height.min(pixel_height)
    } else {
        pixel_height
    };
    let mut width = cap_width.max(2);
    let mut height =
        (f64::from(width) * f64::from(pixel_height) / f64::from(pixel_width)).round() as u32;
    if height > cap_height {
        height = cap_height.max(2);
        width =
            (f64::from(height) * f64::from(pixel_width) / f64::from(pixel_height)).round() as u32;
    }
    (width.max(2) & !1, height.max(2) & !1)
}

/// The display modes that could carry a `width`x`height` stream, with the
/// index of the mode the host should switch to.
#[derive(Debug, Clone, PartialEq)]
pub struct RefreshChoice {
    /// Index into the slice the choice was made from.
    pub index: usize,
    /// Refresh rate of the chosen mode.
    pub refresh_rate: f64,
}

/// Picks a mode with the same pixel size and the closest refresh rate at or
/// above `fps`, preferring an exact rate.
///
/// `width` and `height` are the stream's pixel size; a mode matches when either
/// its point size or its pixel size equals the stream, which is what the Swift
/// host compares. Returns `None` when no mode can carry the stream.
#[must_use]
pub fn choose_refresh_mode(
    modes: &[DisplayModeInfo],
    width: u32,
    height: u32,
    fps: u32,
) -> Option<RefreshChoice> {
    let (width, height) = (width as usize, height as usize);
    let mut candidates: Vec<(usize, &DisplayModeInfo)> = modes
        .iter()
        .enumerate()
        .filter(|(_, mode)| {
            mode.gui_usable
                && mode.refresh_rate > 0.0
                && ((mode.point_width == width && mode.point_height == height)
                    || (mode.pixel_width == width && mode.pixel_height == height))
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|left, right| left.1.refresh_rate.total_cmp(&right.1.refresh_rate));

    let target = f64::from(fps.max(1));
    let exact = candidates
        .iter()
        .find(|(_, mode)| mode.refresh_rate >= target - 1.0 && mode.refresh_rate <= target + 1.0);
    let above = candidates
        .iter()
        .find(|(_, mode)| mode.refresh_rate > target);
    let (index, mode) = exact.or(above).or_else(|| candidates.last())?;
    Some(RefreshChoice {
        index: *index,
        refresh_rate: mode.refresh_rate,
    })
}

/// Raises the display's refresh rate to at least `fps` at the same pixel size.
///
/// Returns the refresh rate in effect afterwards. When no matching mode exists,
/// the mode is left alone and the current rate is returned, exactly like
/// `matchDisplayRefresh`.
#[must_use]
pub fn match_refresh(display_id: u32, width: u32, height: u32, fps: u32) -> f64 {
    let current = sys::current_refresh_rate(display_id);
    let modes = sys::display_modes(display_id);
    if modes.is_empty() {
        tracing::info!(display_id, current, "cannot enumerate display modes");
        return current;
    }
    let Some(choice) = choose_refresh_mode(&modes, width, height, fps) else {
        tracing::info!(
            display_id,
            current,
            width,
            height,
            "no matching refresh mode; refresh unchanged"
        );
        return current;
    };
    if (choice.refresh_rate - current).abs() < 1.0 {
        tracing::info!(display_id, current, "refresh already matches");
        return current;
    }
    if !sys::apply_display_mode(display_id, choice.index) {
        tracing::warn!(
            display_id,
            current,
            wanted = choice.refresh_rate,
            "could not switch display refresh; refresh unchanged"
        );
        return current;
    }
    let actual = sys::current_refresh_rate(display_id);
    tracing::info!(
        display_id,
        previous = current,
        actual,
        "display refresh switched"
    );
    actual
}

/// A display list entry, as `--list-displays` prints it.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayRow {
    /// Index in ScreenCaptureKit's enumeration order.
    pub index: usize,
    /// Core Graphics display id.
    pub id: u32,
    /// Whether this display has the menu bar.
    pub main: bool,
    /// Point size.
    pub point_width: u32,
    /// Point size.
    pub point_height: u32,
    /// Pixel size.
    pub pixel_width: u32,
    /// Pixel size.
    pub pixel_height: u32,
}

/// Lists displays in ScreenCaptureKit's order.
///
/// # Errors
///
/// The ScreenCaptureKit error, including a missing Screen Recording grant.
pub fn list() -> Result<Vec<DisplayRow>, String> {
    Ok(sys::shareable_displays()?
        .into_iter()
        .enumerate()
        .map(|(index, display)| DisplayRow {
            index,
            id: display.id,
            main: display.main,
            point_width: display.point_width,
            point_height: display.point_height,
            pixel_width: display.pixel_width,
            pixel_height: display.pixel_height,
        })
        .collect())
}

/// Native size of the display the engine asked for.
///
/// Index `0` is the main display, `n` is the `n`th display in ScreenCaptureKit
/// order (`n - 1` in [`list`]), mirroring how the Windows host resolves
/// `--monitor` through `Monitor::primary()` and `Monitor::from_index`.
///
/// # Errors
///
/// A message naming the missing display.
pub(crate) fn display_info(index: usize) -> Result<DisplayInfo, String> {
    let displays = sys::shareable_displays()?;
    let display = resolve(&displays, index)?;
    Ok(DisplayInfo {
        index,
        width: display.pixel_width,
        height: display.pixel_height,
    })
}

/// The ScreenCaptureKit display id for an engine display index.
///
/// # Errors
///
/// A message naming the missing display.
pub(crate) fn display_id(index: usize) -> Result<u32, String> {
    let displays = sys::shareable_displays()?;
    Ok(resolve(&displays, index)?.id)
}

fn resolve(
    displays: &[sys::ShareableDisplay],
    index: usize,
) -> Result<&sys::ShareableDisplay, String> {
    if displays.is_empty() {
        return Err("no displays found".to_owned());
    }
    if index == 0 {
        return displays
            .iter()
            .find(|display| display.main)
            .or_else(|| displays.first())
            .ok_or_else(|| "no displays found".to_owned());
    }
    displays
        .get(index - 1)
        .ok_or_else(|| format!("display {index} not found ({} present)", displays.len()))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn mode(point: usize, pixel: usize, refresh: f64) -> DisplayModeInfo {
        DisplayModeInfo {
            gui_usable: true,
            pixel_width: pixel,
            pixel_height: pixel,
            point_width: point,
            point_height: point,
            refresh_rate: refresh,
        }
    }

    #[test]
    fn fit_size_keeps_native_size_for_a_zero_cap() {
        assert_eq!(fit_size(3024, 1964, 0, 0), (3024, 1964));
    }

    #[test]
    fn fit_size_never_upscales() {
        assert_eq!(fit_size(1280, 720, 3840, 2160), (1280, 720));
    }

    #[test]
    fn fit_size_preserves_aspect_and_rounds_even() {
        let (width, height) = fit_size(3840, 2160, 1920, 1080);
        assert_eq!((width, height), (1920, 1080));
        let (width, height) = fit_size(3024, 1964, 1921, 4000);
        assert_eq!(width % 2, 0);
        assert_eq!(height % 2, 0);
        assert!((f64::from(width) / f64::from(height) - 3024.0 / 1964.0).abs() < 0.01);
    }

    #[test]
    fn fit_size_height_cap_wins_when_it_is_the_limit() {
        // 4K source, capped to 1080 pixels tall: width follows the aspect ratio.
        assert_eq!(fit_size(3840, 2160, 3840, 1080), (1920, 1080));
    }

    #[test]
    fn fit_size_clamps_degenerate_input() {
        assert_eq!(fit_size(0, 0, 0, 0), (2, 2));
        assert_eq!(fit_size(1, 1, 0, 0), (2, 2));
    }

    #[test]
    fn refresh_takes_the_slowest_rate_within_one_hz_of_the_target() {
        // The Swift host sorts ascending and takes the *first* rate within 1 Hz
        // of the target, so 119.88 wins over 120.00. Parity, not preference.
        let modes = [
            mode(3024, 3024, 60.0),
            mode(3024, 3024, 120.0),
            mode(3024, 3024, 119.88),
        ];
        let choice = choose_refresh_mode(&modes, 3024, 3024, 120).unwrap();
        assert_eq!(choice.index, 2);
        assert!((choice.refresh_rate - 119.88).abs() < f64::EPSILON);
    }

    #[test]
    fn refresh_accepts_a_rate_within_one_hz_of_the_target() {
        let modes = [mode(1920, 1920, 60.0), mode(1920, 1920, 119.88)];
        let choice = choose_refresh_mode(&modes, 1920, 1920, 120).unwrap();
        assert_eq!(choice.index, 1);
    }

    #[test]
    fn refresh_falls_to_the_next_rate_above() {
        let modes = [
            mode(1920, 1920, 60.0),
            mode(1920, 1920, 75.0),
            mode(1920, 1920, 144.0),
        ];
        let choice = choose_refresh_mode(&modes, 1920, 1920, 100).unwrap();
        assert_eq!(choice.index, 2);
    }

    #[test]
    fn refresh_falls_to_the_fastest_mode_when_nothing_reaches_the_target() {
        let modes = [mode(1920, 1920, 50.0), mode(1920, 1920, 60.0)];
        let choice = choose_refresh_mode(&modes, 1920, 1920, 120).unwrap();
        assert_eq!(choice.index, 1);
    }

    #[test]
    fn refresh_ignores_other_sizes_unusable_and_unknown_rates() {
        let mut unusable = mode(1920, 1920, 120.0);
        unusable.gui_usable = false;
        let mut unknown = mode(1920, 1920, 0.0);
        unknown.gui_usable = true;
        let modes = [
            mode(2560, 2560, 120.0),
            unusable,
            unknown,
            mode(1920, 1920, 60.0),
        ];
        let choice = choose_refresh_mode(&modes, 1920, 1920, 60).unwrap();
        assert_eq!(choice.index, 3);
    }

    #[test]
    fn refresh_matches_on_pixel_size_as_well_as_point_size() {
        // A Retina mode reports 1512 points but 3024 pixels.
        let mut retina = mode(1512, 3024, 120.0);
        retina.gui_usable = true;
        let choice = choose_refresh_mode(&[retina], 3024, 3024, 120).unwrap();
        assert_eq!(choice.index, 0);
    }

    #[test]
    fn refresh_has_no_choice_without_a_matching_size() {
        let modes = [mode(1920, 1920, 60.0)];
        assert!(choose_refresh_mode(&modes, 3024, 3024, 60).is_none());
        assert!(choose_refresh_mode(&[], 3024, 3024, 60).is_none());
    }
}
