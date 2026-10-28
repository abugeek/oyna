use serde::{Deserialize, Serialize};
use std::sync::Arc;
/// A frame broadcast from the screen capturer to all active RFB clients.
#[derive(Debug, Clone)]
pub struct ServerFrame {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
    pub dirty_rects: Vec<ServerRect>,
    pub cursor_pos: Option<(u16, u16)>,
}

/// A frame whose pixel buffer is shared between viewers instead of cloned.
///
/// `tokio::sync::broadcast` clones the value once per receiver, so the old
/// `ServerFrame` copied the full RGBA frame for every connected guest. With
/// `Arc<[u8]>` the clone only bumps a reference count.
#[derive(Debug, Clone)]
pub struct SharedServerFrame {
    pub width: u16,
    pub height: u16,
    pub rgba: Arc<[u8]>,
    pub dirty_rects: Vec<ServerRect>,
    pub cursor_pos: Option<(u16, u16)>,
}

impl SharedServerFrame {
    /// Builds a shared frame from any pixel buffer that converts into `Arc<[u8]>`.
    pub fn new(
        width: u16,
        height: u16,
        rgba: impl Into<Arc<[u8]>>,
        dirty_rects: Vec<ServerRect>,
        cursor_pos: Option<(u16, u16)>,
    ) -> Self {
        Self {
            width,
            height,
            rgba: rgba.into(),
            dirty_rects,
            cursor_pos,
        }
    }
}

pub(super) trait FrameView: Clone + Send + 'static {
    fn width(&self) -> u16;
    fn height(&self) -> u16;
    fn rgba(&self) -> &[u8];
    fn dirty_rects(&self) -> &[ServerRect];
    fn cursor_pos(&self) -> Option<(u16, u16)>;
}

impl FrameView for ServerFrame {
    fn width(&self) -> u16 {
        self.width
    }

    fn height(&self) -> u16 {
        self.height
    }

    fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    fn dirty_rects(&self) -> &[ServerRect] {
        &self.dirty_rects
    }

    fn cursor_pos(&self) -> Option<(u16, u16)> {
        self.cursor_pos
    }
}

impl FrameView for SharedServerFrame {
    fn width(&self) -> u16 {
        self.width
    }

    fn height(&self) -> u16 {
        self.height
    }

    fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    fn dirty_rects(&self) -> &[ServerRect] {
        &self.dirty_rects
    }

    fn cursor_pos(&self) -> Option<(u16, u16)> {
        self.cursor_pos
    }
}

/// Damaged rectangle coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}
