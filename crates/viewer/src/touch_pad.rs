//! The on-screen gamepad's layout (Phase 3 plan 06 M1, decision G8).
//!
//! One description, shared by the iPad and Android overlays, so both apps load
//! the same defaults and a layout saved on one is readable by the other. The
//! schema is deliberately small: a list of controls with a normalised rectangle,
//! a scale and a visibility flag, plus the two options that change how the
//! sticks behave.
//!
//! Everything is a fraction of the safe area, never a pixel, so the same layout
//! works on a phone and on an iPad and survives a rotation. Validation and
//! normalisation are the same pass: a layout that arrives from storage is
//! clamped into range rather than refused, because a person who resized a
//! control past the edge should get a usable pad back, not an error screen.

use serde::{Deserialize, Serialize};

/// The schema version this build writes and reads.
pub const LAYOUT_VERSION: u8 = 1;

/// The smallest scale a control may have, as a percentage.
pub const MIN_SCALE_PERCENT: u16 = 50;
/// The largest scale a control may have, as a percentage.
pub const MAX_SCALE_PERCENT: u16 = 200;
/// The most translucent a control may be, as a percentage.
pub const MIN_OPACITY_PERCENT: u8 = 20;
/// The most opaque a control may be, as a percentage.
pub const MAX_OPACITY_PERCENT: u8 = 80;

/// Which way the device is held.
///
/// A layout is stored per orientation, because a pad that fits a landscape iPad
/// leaves no room for the picture in portrait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Orientation {
    /// Wider than tall: the only orientation the overlay is offered in today.
    Landscape,
    /// Taller than wide.
    Portrait,
}

/// One control on the overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TouchControl {
    /// The left stick, floating or fixed.
    LeftStick,
    /// The right stick.
    RightStick,
    /// The right half of the screen as a look area instead of a right stick.
    LookArea,
    /// The D-pad.
    Dpad,
    /// The A button.
    A,
    /// The B button.
    B,
    /// The X button.
    X,
    /// The Y button.
    Y,
    /// The left bumper.
    LeftBumper,
    /// The right bumper.
    RightBumper,
    /// The left trigger.
    LeftTrigger,
    /// The right trigger.
    RightTrigger,
    /// The View button.
    View,
    /// The Menu button.
    Menu,
    /// The Guide button. Hidden by default: a platform that reserves it would
    /// otherwise show a control that does nothing.
    Guide,
}

impl TouchControl {
    /// Every control, in the order the defaults lay them out.
    pub const ALL: [Self; 15] = [
        Self::LeftStick,
        Self::RightStick,
        Self::LookArea,
        Self::Dpad,
        Self::A,
        Self::B,
        Self::X,
        Self::Y,
        Self::LeftBumper,
        Self::RightBumper,
        Self::LeftTrigger,
        Self::RightTrigger,
        Self::View,
        Self::Menu,
        Self::Guide,
    ];

    /// Whether this control is shown unless a person hides it.
    ///
    /// The look area and the right stick are alternatives, so neither is on by
    /// default; the Guide button is hidden because a platform may reserve it.
    #[must_use]
    pub const fn visible_by_default(self) -> bool {
        !matches!(self, Self::LookArea | Self::Guide)
    }

    /// The wire name, for a log or a stored layout.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::LeftStick => "leftStick",
            Self::RightStick => "rightStick",
            Self::LookArea => "lookArea",
            Self::Dpad => "dpad",
            Self::A => "a",
            Self::B => "b",
            Self::X => "x",
            Self::Y => "y",
            Self::LeftBumper => "leftBumper",
            Self::RightBumper => "rightBumper",
            Self::LeftTrigger => "leftTrigger",
            Self::RightTrigger => "rightTrigger",
            Self::View => "view",
            Self::Menu => "menu",
            Self::Guide => "guide",
        }
    }
}

/// One control's place on the overlay.
///
/// `x` and `y` are the centre as fractions of each axis, and `width` and
/// `height` the size as fractions of the **shorter** side. A centre plus a size
/// rather than two corners, because the editor drags a control by its middle
/// and resizes it around that middle.
///
/// The size unit is the shorter side so that a control with equal width and
/// height is a circle on any screen. A phone is close to 20:9, and sizing each
/// axis separately would draw the sticks as ellipses and the face buttons as
/// ovals — which is not what the defaults below describe.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchPlacement {
    /// Centre across, `0.0` left to `1.0` right.
    pub x: f32,
    /// Centre down, `0.0` top to `1.0` bottom.
    pub y: f32,
    /// Width as a fraction of the safe area.
    pub width: f32,
    /// Height as a fraction of the safe area.
    pub height: f32,
    /// Scale in percent, [`MIN_SCALE_PERCENT`]..=[`MAX_SCALE_PERCENT`].
    pub scale_percent: u16,
    /// Opacity in percent, [`MIN_OPACITY_PERCENT`]..=[`MAX_OPACITY_PERCENT`].
    pub opacity_percent: u8,
    /// Whether the person hid it.
    pub visible: bool,
}

impl TouchPlacement {
    /// A placement, clamped into range.
    #[must_use]
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        let mut placement = Self {
            x,
            y,
            width,
            height,
            scale_percent: 100,
            opacity_percent: 50,
            visible: true,
        };
        placement.normalise();
        placement
    }

    /// Clamps every field into range.
    ///
    /// A control is kept fully inside the safe area: the centre is pulled in by
    /// half the size, so a control dragged to the edge is still reachable
    /// instead of half off the screen.
    pub fn normalise(&mut self) {
        self.width = self.width.clamp(0.02, 1.0);
        self.height = self.height.clamp(0.02, 1.0);
        self.scale_percent = self
            .scale_percent
            .clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
        self.opacity_percent = self
            .opacity_percent
            .clamp(MIN_OPACITY_PERCENT, MAX_OPACITY_PERCENT);
        // The clamp uses the drawn size, which is the size times the scale: a
        // control at 200 % that was pulled to the edge at 100 % would otherwise
        // hang half off the screen.
        let (drawn_width, drawn_height) = self.drawn_size();
        let half_width = drawn_width / 2.0;
        let half_height = drawn_height / 2.0;
        // A control drawn larger than the safe area — the look area at 150 % is
        // one — cannot be pulled inside it, so it is centred instead of
        // panicking on an inverted clamp.
        self.x = if self.x.is_finite() && half_width < 0.5 {
            self.x.clamp(half_width, 1.0 - half_width)
        } else {
            0.5
        };
        self.y = if self.y.is_finite() && half_height < 0.5 {
            self.y.clamp(half_height, 1.0 - half_height)
        } else {
            0.5
        };
    }

    /// The size the control is drawn at, as fractions, with the scale applied.
    ///
    /// `width` and `height` are the size at 100 %; `scale_percent` is what the
    /// editor's pinch and the larger-controls preset change, so a control can be
    /// made easier to hit without moving it.
    #[must_use]
    pub fn drawn_size(&self) -> (f32, f32) {
        let scale = f32::from(self.scale_percent) / 100.0;
        (self.width * scale, self.height * scale)
    }

    /// The rectangle as `(left, top, right, bottom)`, all fractions, with the
    /// scale applied.
    #[must_use]
    pub fn rect(&self) -> (f32, f32, f32, f32) {
        let (width, height) = self.drawn_size();
        (
            self.x - width / 2.0,
            self.y - height / 2.0,
            self.x + width / 2.0,
            self.y + height / 2.0,
        )
    }
}

/// How the left stick behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LeftStickMode {
    /// The stick appears where the thumb lands in the left third.
    #[default]
    Floating,
    /// The stick stays where the layout puts it.
    Fixed,
}

/// What the right half of the screen does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RightSideMode {
    /// Drag for the right stick.
    #[default]
    RightStick,
    /// Drag for relative mouse motion, for a mouse-look game (plan 07).
    RelativeMouse,
}

/// One control and where it sits.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchEntry {
    /// Which control.
    pub control: TouchControl,
    /// Where it sits.
    pub placement: TouchPlacement,
}

/// A complete on-screen gamepad layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchLayout {
    /// The schema version this layout was written with.
    pub version: u8,
    /// The orientation it was laid out for.
    pub orientation: Orientation,
    /// How the left stick behaves.
    pub left_stick: LeftStickMode,
    /// What the right half does.
    pub right_side: RightSideMode,
    /// Every control, in draw order.
    pub entries: Vec<TouchEntry>,
}

impl TouchLayout {
    /// The default layout for an orientation.
    ///
    /// Landscape puts the sticks in the bottom corners, the face buttons in a
    /// diamond above the right stick, the D-pad above the left stick, and the
    /// bumpers and triggers along the top edge. Portrait moves the sticks up
    /// and the face buttons in, because the bottom of a portrait screen is
    /// where a thumb rests.
    #[must_use]
    pub fn default_for(orientation: Orientation) -> Self {
        // The sticks sit in the bottom corners, the D-pad above the left one
        // and the face buttons in a diamond above the right one. The two
        // clusters are stacked rather than concentric: a D-pad drawn on top of
        // the left stick, or a face button on top of the right one, is a
        // control a thumb cannot reach without pressing the other.
        let (edge, stick_y, cluster_y) = match orientation {
            Orientation::Landscape => (0.15, 0.72, 0.38),
            Orientation::Portrait => (0.18, 0.68, 0.36),
        };
        let stick = 0.24;
        let face = 0.085;
        let dpad = 0.18;
        let bar = (0.12, 0.07);
        let mut entries = Vec::with_capacity(TouchControl::ALL.len());
        for control in TouchControl::ALL {
            let placement = match control {
                TouchControl::LeftStick => TouchPlacement::new(edge, stick_y, stick, stick),
                TouchControl::RightStick => TouchPlacement::new(1.0 - edge, stick_y, stick, stick),
                TouchControl::LookArea => TouchPlacement::new(0.75, 0.5, 0.5, 1.0),
                TouchControl::Dpad => TouchPlacement::new(edge, cluster_y, dpad, dpad),
                TouchControl::A => TouchPlacement::new(1.0 - edge, cluster_y + face, face, face),
                TouchControl::B => TouchPlacement::new(1.0 - edge + face, cluster_y, face, face),
                TouchControl::X => TouchPlacement::new(1.0 - edge - face, cluster_y, face, face),
                TouchControl::Y => TouchPlacement::new(1.0 - edge, cluster_y - face, face, face),
                TouchControl::LeftBumper => TouchPlacement::new(0.20, 0.14, bar.0, bar.1),
                TouchControl::RightBumper => TouchPlacement::new(0.80, 0.14, bar.0, bar.1),
                TouchControl::LeftTrigger => TouchPlacement::new(0.20, 0.06, bar.0, bar.1),
                TouchControl::RightTrigger => TouchPlacement::new(0.80, 0.06, bar.0, bar.1),
                TouchControl::View => TouchPlacement::new(0.44, 0.06, 0.07, 0.05),
                TouchControl::Menu => TouchPlacement::new(0.56, 0.06, 0.07, 0.05),
                TouchControl::Guide => TouchPlacement::new(0.50, 0.06, 0.07, 0.05),
            };
            let mut placement = placement;
            placement.visible = control.visible_by_default();
            entries.push(TouchEntry { control, placement });
        }
        Self {
            version: LAYOUT_VERSION,
            orientation,
            left_stick: LeftStickMode::Floating,
            right_side: RightSideMode::RightStick,
            entries,
        }
    }

    /// Sets every control's scale, which is the larger-controls preset.
    ///
    /// One number rather than a second layout: a person who needs bigger targets
    /// should not lose the layout they arranged. The layout is normalised
    /// afterwards, so a control pulled to the edge at 100 % is pulled back in
    /// rather than hanging half off the screen.
    pub fn set_scale(&mut self, percent: u16) {
        for entry in &mut self.entries {
            entry.placement.scale_percent = percent;
        }
        self.normalise();
    }

    /// Moves one control's centre, which is what the editor's drag does.
    ///
    /// The centre is a fraction of each axis, so the same drag lands in the same
    /// place on any screen. The layout is normalised afterwards, so a control
    /// dragged past the edge stops at the edge instead of leaving the screen.
    ///
    /// Returns whether the control is in this layout.
    pub fn move_control(&mut self, control: TouchControl, x: f32, y: f32) -> bool {
        let Some(placement) = self.placement_mut(control) else {
            return false;
        };
        placement.x = x;
        placement.y = y;
        self.normalise();
        true
    }

    /// Resizes one control, which is what the editor's pinch does.
    ///
    /// Per control rather than the whole layout: a person may want one big
    /// button and the rest as they were. [`TouchLayout::set_scale`] is the
    /// preset that moves every control at once.
    ///
    /// Returns whether the control is in this layout.
    pub fn resize_control(&mut self, control: TouchControl, percent: u16) -> bool {
        let Some(placement) = self.placement_mut(control) else {
            return false;
        };
        placement.scale_percent = percent;
        self.normalise();
        true
    }

    /// Shows or hides one control, which is what the editor's eye does.
    ///
    /// Returns whether the control is in this layout.
    pub fn set_visible(&mut self, control: TouchControl, visible: bool) -> bool {
        let Some(placement) = self.placement_mut(control) else {
            return false;
        };
        placement.visible = visible;
        true
    }

    /// Puts every control back where the defaults put it.
    ///
    /// The orientation and the two mode choices are kept: a person who resets
    /// the arrangement has not asked to be turned back to a right stick.
    pub fn reset(&mut self) {
        let defaults = Self::default_for(self.orientation);
        self.entries = defaults.entries;
        self.version = LAYOUT_VERSION;
    }

    /// The placement of one control.
    #[must_use]
    pub fn placement(&self, control: TouchControl) -> Option<&TouchPlacement> {
        self.entries
            .iter()
            .find(|entry| entry.control == control)
            .map(|entry| &entry.placement)
    }

    /// The placement of one control, for the editor.
    pub fn placement_mut(&mut self, control: TouchControl) -> Option<&mut TouchPlacement> {
        self.entries
            .iter_mut()
            .find(|entry| entry.control == control)
            .map(|entry| &mut entry.placement)
    }

    /// Clamps every placement into range and fills in a missing control.
    ///
    /// A layout from storage may be older than this build, so a control added
    /// since is placed at its default rather than left out; a control this build
    /// no longer knows is dropped. Returns whether anything changed, so a caller
    /// can write the repaired layout back once instead of on every load.
    pub fn normalise(&mut self) -> bool {
        let before = self.clone();
        self.version = LAYOUT_VERSION;
        let defaults = Self::default_for(self.orientation);
        let mut repaired = Vec::with_capacity(TouchControl::ALL.len());
        for control in TouchControl::ALL {
            let mut placement = self
                .entries
                .iter()
                .find(|entry| entry.control == control)
                .map_or_else(
                    || {
                        defaults
                            .placement(control)
                            .copied()
                            .unwrap_or_else(|| TouchPlacement::new(0.5, 0.5, 0.1, 0.1))
                    },
                    |entry| entry.placement,
                );
            placement.normalise();
            repaired.push(TouchEntry { control, placement });
        }
        self.entries = repaired;
        *self != before
    }

    /// The layout as JSON, for app storage.
    ///
    /// # Errors
    ///
    /// A serialisation failure, which cannot happen for this shape.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Reads a layout from app storage, repairing it.
    ///
    /// A layout this build cannot parse at all is not an error the person should
    /// see: the caller falls back to [`TouchLayout::default_for`].
    ///
    /// # Errors
    ///
    /// A parse failure, for a document that is not a layout at all.
    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        let mut layout: Self = serde_json::from_str(text)?;
        layout.normalise();
        Ok(layout)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_place_every_control_inside_the_safe_area() {
        for orientation in [Orientation::Landscape, Orientation::Portrait] {
            let layout = TouchLayout::default_for(orientation);
            assert_eq!(layout.entries.len(), TouchControl::ALL.len());
            for entry in &layout.entries {
                let (left, top, right, bottom) = entry.placement.rect();
                assert!(
                    left >= -0.001 && top >= -0.001 && right <= 1.001 && bottom <= 1.001,
                    "{:?} in {orientation:?} is outside the safe area: {entry:?}",
                    entry.control
                );
            }
        }
    }

    /// The rectangle a placement covers in a viewport, using the shorter side
    /// as the size unit.
    fn pixels(placement: &TouchPlacement, width: f32, height: f32) -> (f32, f32, f32, f32) {
        let unit = width.min(height);
        let w = placement.width * unit;
        let h = placement.height * unit;
        let cx = placement.x * width;
        let cy = placement.y * height;
        (cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0)
    }

    #[test]
    fn no_two_visible_default_controls_overlap_on_a_phone() {
        // A D-pad drawn on top of the left stick, or a face button on top of
        // the right one, is a control a thumb cannot reach without pressing the
        // other. The defaults used to do exactly that, which only showed up once
        // the overlay was drawn.
        for (orientation, width, height) in [
            (Orientation::Landscape, 2400.0, 1080.0),
            (Orientation::Portrait, 1080.0, 2400.0),
        ] {
            let layout = TouchLayout::default_for(orientation);
            let visible: Vec<_> = layout
                .entries
                .iter()
                .filter(|entry| entry.placement.visible)
                .filter(|entry| entry.control != TouchControl::LookArea)
                .collect();
            for (index, first) in visible.iter().enumerate() {
                for second in &visible[index + 1..] {
                    let a = pixels(&first.placement, width, height);
                    let b = pixels(&second.placement, width, height);
                    let apart = a.2 <= b.0 || b.2 <= a.0 || a.3 <= b.1 || b.3 <= a.1;
                    assert!(
                        apart,
                        "{:?} and {:?} overlap in {orientation:?}",
                        first.control, second.control
                    );
                }
            }
        }
    }

    #[test]
    fn the_scale_is_applied_to_the_drawn_size() {
        let mut placement = TouchPlacement::new(0.5, 0.5, 0.2, 0.2);
        assert_eq!(placement.drawn_size(), (0.2, 0.2));
        placement.scale_percent = 150;
        assert!((placement.drawn_size().0 - 0.3).abs() < 1e-6);
        let (left, _, right, _) = placement.rect();
        assert!((right - left - 0.3).abs() < 1e-6);
    }

    #[test]
    fn the_larger_controls_preset_scales_every_control_and_pulls_it_back_in() {
        let mut layout = TouchLayout::default_for(Orientation::Landscape);
        // A control dragged to the very edge at 100 %.
        let mut edge = *layout.placement(TouchControl::A).unwrap();
        edge.x = 1.0;
        edge.y = 1.0;
        *layout.placement_mut(TouchControl::A).unwrap() = edge;

        layout.set_scale(150);
        for entry in &layout.entries {
            assert_eq!(entry.placement.scale_percent, 150);
        }
        // The bigger control is pulled back inside the safe area rather than
        // hanging half off the screen. The look area is a region, not a control:
        // it is the whole right half, so it is allowed to be bigger than the
        // screen and is centred instead.
        for entry in layout
            .entries
            .iter()
            .filter(|entry| entry.control != TouchControl::LookArea)
        {
            let (left, top, right, bottom) = entry.placement.rect();
            assert!(
                left >= -0.001 && top >= -0.001 && right <= 1.001 && bottom <= 1.001,
                "{:?} is outside the safe area at 150 %: {entry:?}",
                entry.control
            );
        }
    }

    #[test]
    fn the_defaults_hide_the_look_area_and_the_guide_button() {
        let layout = TouchLayout::default_for(Orientation::Landscape);
        assert!(!layout.placement(TouchControl::LookArea).unwrap().visible);
        assert!(!layout.placement(TouchControl::Guide).unwrap().visible);
        assert!(layout.placement(TouchControl::A).unwrap().visible);
        assert_eq!(layout.left_stick, LeftStickMode::Floating);
        assert_eq!(layout.right_side, RightSideMode::RightStick);
    }

    #[test]
    fn a_control_dragged_past_the_edge_is_pulled_back() {
        let mut placement = TouchPlacement::new(1.5, -0.5, 0.2, 0.2);
        assert!(
            (placement.x - 0.9).abs() < 1e-6,
            "half the width from the edge"
        );
        assert!((placement.y - 0.1).abs() < 1e-6);
        placement.normalise();
        let (left, top, right, bottom) = placement.rect();
        assert!(left >= 0.0 && top >= 0.0 && right <= 1.0 && bottom <= 1.0);
    }

    #[test]
    fn a_scale_and_an_opacity_are_clamped() {
        let mut placement = TouchPlacement::new(0.5, 0.5, 0.2, 0.2);
        placement.scale_percent = 1;
        placement.opacity_percent = 100;
        placement.normalise();
        assert_eq!(placement.scale_percent, MIN_SCALE_PERCENT);
        assert_eq!(placement.opacity_percent, MAX_OPACITY_PERCENT);
        placement.scale_percent = 10_000;
        placement.opacity_percent = 0;
        placement.normalise();
        assert_eq!(placement.scale_percent, MAX_SCALE_PERCENT);
        assert_eq!(placement.opacity_percent, MIN_OPACITY_PERCENT);
    }

    #[test]
    fn a_nan_centre_becomes_the_middle() {
        let mut placement = TouchPlacement::new(f32::NAN, f32::INFINITY, 0.2, 0.2);
        placement.normalise();
        assert!((placement.x - 0.5).abs() < 1e-6);
        assert!((placement.y - 0.5).abs() < 1e-6);
    }

    #[test]
    fn a_layout_round_trips_through_json() {
        let layout = TouchLayout::default_for(Orientation::Portrait);
        let text = layout.to_json().unwrap();
        let back = TouchLayout::from_json(&text).unwrap();
        assert_eq!(back, layout);
        // The document is camelCase, which is what the Swift and Kotlin sides
        // decode.
        assert!(text.contains("\"leftStick\""));
        assert!(text.contains("\"scalePercent\""));
    }

    #[test]
    fn a_layout_from_an_older_build_gains_the_controls_it_is_missing() {
        let mut layout = TouchLayout::default_for(Orientation::Landscape);
        layout
            .entries
            .retain(|entry| entry.control != TouchControl::Guide);
        layout.version = 0;
        assert!(layout.normalise(), "the repair is reported");
        assert_eq!(layout.version, LAYOUT_VERSION);
        assert!(layout.placement(TouchControl::Guide).is_some());
        // A second pass changes nothing, so a caller writes back once.
        assert!(!layout.normalise());
    }

    #[test]
    fn a_layout_with_an_unknown_control_drops_it() {
        let mut layout = TouchLayout::default_for(Orientation::Landscape);
        let text = layout.to_json().unwrap();
        // A control this build does not know cannot be parsed at all, so the
        // caller falls back to the defaults rather than half-loading.
        let broken = text.replace("\"dpad\"", "\"hyperStick\"");
        assert!(TouchLayout::from_json(&broken).is_err());
        // And a duplicate is collapsed to one entry.
        let mut duplicate = layout.entries[0];
        duplicate.placement.x = 0.3;
        layout.entries.push(duplicate);
        assert!(layout.normalise());
        assert_eq!(
            layout
                .entries
                .iter()
                .filter(|entry| entry.control == duplicate.control)
                .count(),
            1
        );
    }

    #[test]
    fn a_drag_moves_one_control_and_leaves_the_rest() {
        let mut layout = TouchLayout::default_for(Orientation::Landscape);
        let defaults = TouchLayout::default_for(Orientation::Landscape);
        assert!(layout.move_control(TouchControl::A, 0.5, 0.5));
        let moved = *layout.placement(TouchControl::A).unwrap();
        assert!((moved.x - 0.5).abs() < 1e-6);
        assert!((moved.y - 0.5).abs() < 1e-6);
        for control in TouchControl::ALL {
            if control == TouchControl::A {
                continue;
            }
            assert_eq!(
                layout.placement(control),
                defaults.placement(control),
                "{control:?} moved with the A button"
            );
        }
    }

    #[test]
    fn a_drag_past_the_edge_stops_at_the_edge() {
        let mut layout = TouchLayout::default_for(Orientation::Landscape);
        // A thumb that slides off the screen is still a drag, not a request to
        // put the button where nobody can reach it.
        assert!(layout.move_control(TouchControl::A, 4.0, -3.0));
        let (left, top, right, bottom) = layout.placement(TouchControl::A).unwrap().rect();
        assert!(left >= -0.001 && top >= -0.001 && right <= 1.001 && bottom <= 1.001);
    }

    #[test]
    fn a_pinch_resizes_one_control_and_leaves_the_rest() {
        let mut layout = TouchLayout::default_for(Orientation::Landscape);
        assert!(layout.resize_control(TouchControl::A, 180));
        assert_eq!(
            layout.placement(TouchControl::A).unwrap().scale_percent,
            180
        );
        assert_eq!(
            layout.placement(TouchControl::B).unwrap().scale_percent,
            100
        );
        // The pinch is clamped to the same range as the preset.
        assert!(layout.resize_control(TouchControl::A, 900));
        assert_eq!(
            layout.placement(TouchControl::A).unwrap().scale_percent,
            MAX_SCALE_PERCENT
        );
        assert!(layout.resize_control(TouchControl::A, 1));
        assert_eq!(
            layout.placement(TouchControl::A).unwrap().scale_percent,
            MIN_SCALE_PERCENT
        );
    }

    #[test]
    fn the_eye_hides_and_shows_a_control() {
        let mut layout = TouchLayout::default_for(Orientation::Landscape);
        assert!(layout.set_visible(TouchControl::A, false));
        assert!(!layout.placement(TouchControl::A).unwrap().visible);
        assert!(layout.set_visible(TouchControl::A, true));
        assert!(layout.placement(TouchControl::A).unwrap().visible);
    }

    #[test]
    fn reset_puts_the_arrangement_back_and_keeps_the_choices() {
        let mut layout = TouchLayout::default_for(Orientation::Portrait);
        layout.move_control(TouchControl::A, 0.5, 0.5);
        layout.resize_control(TouchControl::A, 180);
        layout.set_visible(TouchControl::A, false);
        layout.set_scale(150);
        layout.left_stick = LeftStickMode::Fixed;
        layout.right_side = RightSideMode::RelativeMouse;
        layout.reset();
        let defaults = TouchLayout::default_for(Orientation::Portrait);
        assert_eq!(layout.entries, defaults.entries);
        // A person who resets the arrangement has not asked to be turned back
        // to a right stick.
        assert_eq!(layout.left_stick, LeftStickMode::Fixed);
        assert_eq!(layout.right_side, RightSideMode::RelativeMouse);
        assert_eq!(layout.orientation, Orientation::Portrait);
    }

    #[test]
    fn an_edit_survives_the_json_round_trip() {
        let mut layout = TouchLayout::default_for(Orientation::Landscape);
        layout.move_control(TouchControl::A, 0.42, 0.58);
        layout.resize_control(TouchControl::A, 175);
        layout.set_visible(TouchControl::B, false);
        let stored = layout.to_json().unwrap();
        let read = TouchLayout::from_json(&stored).unwrap();
        assert_eq!(read, layout);
    }

    #[test]
    fn the_editor_can_move_one_control_without_touching_the_others() {
        let mut layout = TouchLayout::default_for(Orientation::Landscape);
        let before = *layout.placement(TouchControl::A).unwrap();
        let moved = layout.placement_mut(TouchControl::A).unwrap();
        moved.x = 0.5;
        moved.y = 0.5;
        moved.normalise();
        assert_ne!(*layout.placement(TouchControl::A).unwrap(), before);
        assert_eq!(
            *layout.placement(TouchControl::B).unwrap(),
            *TouchLayout::default_for(Orientation::Landscape)
                .placement(TouchControl::B)
                .unwrap()
        );
    }
}
