//! The `NSPasteboard` calls that name an extern static, for text and pictures.
//!
//! The pasteboard types are declared in an `extern "C"` block by the bindings,
//! so reading one is `unsafe`; everything else about the pasteboard is a safe
//! method call. Keeping them here means `clipboard.rs` stays safe Rust, as the
//! plan asks.
//!
//! A picture goes out as the PNG another app left, or as one made from its
//! TIFF, or as a JPEG when a PNG would be too big to send. It goes in as a PNG,
//! which macOS turns into a TIFF by itself for apps that ask for one.
#![allow(unsafe_code)]

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey, NSImageCompressionFactor,
    NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSData, NSDictionary, NSNumber, NSString};
use oyna_protocol::{
    CLIPBOARD_PICTURE_MAX_PIXELS, CLIPBOARD_PICTURE_MAX_SIDE, PictureFormat, clipboard_picture_info,
};

/// The pasteboard's text, if it holds any.
#[must_use]
pub fn read_text() -> Option<String> {
    let pasteboard = NSPasteboard::generalPasteboard();
    // SAFETY: `NSPasteboardTypeString` is an immutable `NSString` static that
    // the framework owns for the life of the process.
    let string = pasteboard.stringForType(unsafe { NSPasteboardTypeString })?;
    Some(string.to_string())
}

/// Replaces the pasteboard's text; `false` when the pasteboard refused.
pub fn write_text(text: &str) -> bool {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: as in `read_text`; the static is immutable and process-lifetime.
    pasteboard.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
}

/// The pasteboard's change count; it moves on every copy in any app.
#[must_use]
pub fn change_count() -> u64 {
    let count = NSPasteboard::generalPasteboard().changeCount();
    u64::try_from(count).unwrap_or_default()
}

/// The pasteboard's picture as a PNG or JPEG file small enough to send.
#[must_use]
pub fn read_picture() -> Option<Vec<u8>> {
    // Called from a worker thread, which has no pool of its own.
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        // SAFETY: as in `read_text`; the statics are immutable and live as long
        // as the process.
        let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
        let data = if let Some(data) = pasteboard.dataForType(png) {
            let bytes = data.to_vec();
            if clipboard_picture_info(&bytes).is_some() {
                return Some(bytes);
            }
            data
        } else {
            pasteboard.dataForType(tiff)?
        };
        let bitmap = NSBitmapImageRep::imageRepWithData(&data)?;
        fits(&bitmap).then(|| encode_to_fit(&bitmap)).flatten()
    })
}

/// Replaces the pasteboard with a picture that passed
/// [`clipboard_picture_info`]; `false` when it cannot be decoded or the
/// pasteboard refused.
pub fn write_picture(picture: &[u8]) -> bool {
    let Some(info) = clipboard_picture_info(picture) else {
        return false;
    };
    autoreleasepool(|_| {
        let data = NSData::with_bytes(picture);
        // Decoded even when it is a PNG already, so a broken file never
        // replaces what the person copied.
        let Some(bitmap) = NSBitmapImageRep::imageRepWithData(&data) else {
            return false;
        };
        let png = match info.format {
            PictureFormat::Png => Some(data),
            PictureFormat::Jpeg => encode(&bitmap, NSBitmapImageFileType::PNG, None),
        };
        let Some(png) = png else {
            return false;
        };
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        // SAFETY: as in `read_text`.
        pasteboard.setData_forType(Some(&png), unsafe { NSPasteboardTypePNG })
    })
}

/// Whether a bitmap is one the other side would accept at all.
fn fits(bitmap: &NSBitmapImageRep) -> bool {
    let side = |length: isize| {
        u32::try_from(length)
            .ok()
            .filter(|length| (1..=CLIPBOARD_PICTURE_MAX_SIDE).contains(length))
    };
    match (side(bitmap.pixelsWide()), side(bitmap.pixelsHigh())) {
        (Some(width), Some(height)) => {
            u64::from(width) * u64::from(height) <= CLIPBOARD_PICTURE_MAX_PIXELS
        }
        _ => false,
    }
}

fn encode_to_fit(bitmap: &NSBitmapImageRep) -> Option<Vec<u8>> {
    let tries = [
        (NSBitmapImageFileType::PNG, None),
        (NSBitmapImageFileType::JPEG, Some(0.85)),
        (NSBitmapImageFileType::JPEG, Some(0.6)),
        (NSBitmapImageFileType::JPEG, Some(0.3)),
    ];
    let picture = tries.into_iter().find_map(|(format, quality)| {
        let bytes = encode(bitmap, format, quality)?.to_vec();
        clipboard_picture_info(&bytes).is_some().then_some(bytes)
    });
    if picture.is_none() {
        tracing::info!("the picture on the clipboard is too big to send");
    }
    picture
}

fn encode(
    bitmap: &NSBitmapImageRep,
    format: NSBitmapImageFileType,
    quality: Option<f64>,
) -> Option<Retained<NSData>> {
    let number = quality.map(NSNumber::new_f64);
    let properties: Retained<NSDictionary<NSBitmapImageRepPropertyKey, AnyObject>> = match &number {
        // SAFETY: the key is an immutable static of the framework.
        Some(number) => NSDictionary::from_slices::<NSBitmapImageRepPropertyKey>(
            &[unsafe { NSImageCompressionFactor }],
            &[number.as_ref()],
        ),
        None => NSDictionary::new(),
    };
    // SAFETY: the compression factor is documented as an `NSNumber`, and it is
    // the only property passed.
    unsafe { bitmap.representationUsingType_properties(format, &properties) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// A 2 x 1 PNG, one red pixel and one blue.
    const TWO_PIXELS: &str = "89504e470d0a1a0a0000000d4948445200000002000000010802000000\
7b40e8dd0000000d49444154789c63f8cf0004ff01070001ffe2239e590000000049454e44ae426082";

    fn picture() -> Vec<u8> {
        oyna_protocol::vectors::decode_hex(TWO_PIXELS).unwrap()
    }

    #[test]
    fn a_picture_that_is_not_one_leaves_the_pasteboard_alone() {
        let before = change_count();
        assert!(!write_picture(b"not a picture"));
        let mut cut = picture();
        cut.truncate(30);
        assert!(!write_picture(&cut));
        assert_eq!(change_count(), before);
    }

    #[test]
    fn a_bitmap_is_encoded_both_ways() {
        let bitmap = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&picture())).unwrap();
        assert!(fits(&bitmap));
        let png = encode_to_fit(&bitmap).unwrap();
        assert_eq!(
            clipboard_picture_info(&png).unwrap().format,
            PictureFormat::Png
        );
        let jpeg = encode(&bitmap, NSBitmapImageFileType::JPEG, Some(0.6)).unwrap();
        let info = clipboard_picture_info(&jpeg.to_vec()).unwrap();
        assert_eq!(
            (info.format, info.width, info.height),
            (PictureFormat::Jpeg, 2, 1)
        );
    }

    #[test]
    #[ignore = "replaces what is on this Mac's clipboard"]
    fn the_real_pasteboard_takes_a_picture_and_gives_it_back() {
        assert!(write_text("words"));
        assert_eq!(read_picture(), None);
        assert!(write_picture(&picture()));
        assert_eq!(read_text(), None);
        assert_eq!(read_picture().unwrap(), picture());
    }
}
