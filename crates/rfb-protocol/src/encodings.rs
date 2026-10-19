//! RFB PixelFormat and Encoding definitions for macOS Screen Sharing.

use bytes::{BufMut, BytesMut};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    Raw,
    CopyRect,
    Rre,
    Hextile,
    Zlib,
    Tight,
    Zrle,
    /// Apple still-image codec `0x3ea` ("High Quality", 16-bit RGB 5-6-5 over
    /// the shared zlib pipeline). Apple's own Screen Sharing client prefers
    /// this over ZRLE for its fast path.
    AppleRgb565,
    DesktopSize,
    CursorPos,
    RichCursor,
    QemuExtendedKeyEvent,
    ExtendedDesktopSize,
    ContinuousUpdates,
    OrchardXorZstd,
}

impl Encoding {
    pub const fn code(self) -> i32 {
        match self {
            Self::Raw => 0,
            Self::CopyRect => 1,
            Self::Rre => 2,
            Self::Hextile => 5,
            Self::Zlib => 6,
            Self::Tight => 7,
            Self::Zrle => 16,
            Self::AppleRgb565 => 0x3ea,
            Self::DesktopSize => -223,
            Self::CursorPos => -232,
            Self::RichCursor => -239,
            Self::QemuExtendedKeyEvent => -258,
            Self::ExtendedDesktopSize => -308,
            Self::ContinuousUpdates => -313,
            Self::OrchardXorZstd => -320,
        }
    }
}

/// Human-readable name for a wire encoding identifier, used by telemetry so
/// the UI can report the codec the server actually chose instead of the
/// quality preset's preferred media codec.
pub fn encoding_label(encoding: i32) -> Option<&'static str> {
    Some(match encoding {
        0 => "Raw",
        1 => "CopyRect",
        6 => "Zlib (lossless)",
        7 => "Tight",
        16 => "ZRLE",
        0x3ea => "Apple 0x3ea (RGB565)",
        -320 => "OrchardXorZstd",
        _ => return None,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub depth: u8,
    pub big_endian_flag: u8,
    pub true_colour_flag: u8,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl PixelFormat {
    pub fn bgra32_little_endian() -> Self {
        Self {
            bits_per_pixel: 32,
            depth: 24,
            big_endian_flag: 0,
            true_colour_flag: 1,
            red_max: 255,
            green_max: 255,
            blue_max: 255,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        }
    }

    pub fn rgba32_little_endian() -> Self {
        Self {
            bits_per_pixel: 32,
            depth: 24,
            big_endian_flag: 0,
            true_colour_flag: 1,
            red_max: 255,
            green_max: 255,
            blue_max: 255,
            red_shift: 0,
            green_shift: 8,
            blue_shift: 16,
        }
    }

    pub fn write_to(&self, buf: &mut BytesMut) {
        buf.put_u8(self.bits_per_pixel);
        buf.put_u8(self.depth);
        buf.put_u8(self.big_endian_flag);
        buf.put_u8(self.true_colour_flag);
        buf.put_u16(self.red_max);
        buf.put_u16(self.green_max);
        buf.put_u16(self.blue_max);
        buf.put_u8(self.red_shift);
        buf.put_u8(self.green_shift);
        buf.put_u8(self.blue_shift);
        buf.put_bytes(0, 3);
    }
}
