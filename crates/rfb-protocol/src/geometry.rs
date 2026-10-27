//! Geometry helpers shared by the RFB encoders and decoders.

/// A framebuffer size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

impl Size {
    pub const fn new(width: u16, height: u16) -> Self {
        Self { width, height }
    }
}

/// A rectangle in framebuffer coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns `self` when it lies completely inside `fb`, otherwise `None`.
    ///
    /// The additions are done in `usize` and are explicitly checked so a
    /// malformed wire rectangle cannot wrap around into an in-bounds slice.
    pub fn checked_within(self, fb: Size) -> Option<Self> {
        let x_end = usize::from(self.x).checked_add(usize::from(self.width))?;
        let y_end = usize::from(self.y).checked_add(usize::from(self.height))?;
        if x_end <= usize::from(fb.width) && y_end <= usize::from(fb.height) {
            Some(self)
        } else {
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn checked_within_accepts_exact_edges() {
        let fb = Size::new(16, 8);
        assert_eq!(
            Rect::new(12, 4, 4, 4).checked_within(fb),
            Some(Rect::new(12, 4, 4, 4))
        );
        assert_eq!(
            Rect::new(0, 0, 16, 8).checked_within(fb),
            Some(Rect::new(0, 0, 16, 8))
        );
    }

    #[test]
    fn checked_within_rejects_overflowing_edges() {
        let fb = Size::new(16, 8);
        assert_eq!(Rect::new(13, 0, 4, 4).checked_within(fb), None);
        assert_eq!(Rect::new(0, 5, 4, 4).checked_within(fb), None);
        assert_eq!(Rect::new(0, 0, 65_535, 4).checked_within(fb), None);
        assert_eq!(Rect::new(0, 0, 4, 65_535).checked_within(fb), None);
    }
}
