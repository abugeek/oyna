//! Pictures on the Windows clipboard, in and out as PNG or JPEG files.
//!
//! Apps leave a picture in one of two ways. Browsers, Office and the Snipping
//! Tool put a real PNG under the registered format "PNG", which keeps
//! transparency; everything else puts a `CF_DIB`, and Windows makes one from a
//! `CF_BITMAP` by itself. Reading prefers the PNG. Writing sets both, a PNG for
//! the apps that look for it and a `CF_DIBV5` for the rest (Windows derives the
//! older formats from that one).
//!
//! The clipboard is open only while bytes are copied; the Windows Imaging
//! Component does the encoding and decoding before or after.

#![allow(unsafe_code, clippy::undocumented_unsafe_blocks)]

use std::ptr;

use oyna_protocol::{
    CLIPBOARD_PICTURE_LIMIT, CLIPBOARD_PICTURE_MAX_PIXELS, CLIPBOARD_PICTURE_MAX_SIDE,
    PictureFormat, clipboard_picture_info, picture_info,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA, IWICBitmapSource,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache,
    WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{GUID, Interface};
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::Graphics::Gdi::{BI_BITFIELDS, BITMAPV5HEADER};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_DIBV5};

use crate::clipboard::retry_open;

/// Biggest block copied off the clipboard: the largest bitmap the protocol
/// would describe, and room for its header.
const LARGEST_BLOCK: usize = CLIPBOARD_PICTURE_MAX_PIXELS as usize * 4 + 4_096;
const FILE_HEADER: usize = 14;

/// The clipboard's picture as a PNG, or as a JPEG when a PNG would be too big
/// to send. `None` when there is no picture.
#[must_use]
pub fn read() -> Option<Vec<u8>> {
    let png = png_format();
    if !retry_open() {
        return None;
    }
    let (ready, bitmap) = unsafe {
        let ready = copy_out(png);
        let bitmap = if ready.is_none() {
            copy_out(u32::from(CF_DIB))
        } else {
            None
        };
        CloseClipboard();
        (ready, bitmap)
    };
    if let Some(bytes) = &ready
        && let Some(info) = clipboard_picture_info(bytes)
        && info.format == PictureFormat::Png
    {
        return ready;
    }
    let file = match (ready, bitmap) {
        (Some(bytes), _) => {
            picture_info(&bytes)?;
            bytes
        }
        (None, Some(dib)) => bitmap_file(&dib)?,
        (None, None) => return None,
    };
    match encode_to_fit(&file) {
        Ok(picture) => picture,
        Err(error) => {
            tracing::warn!(%error, "could not read the picture on the clipboard");
            None
        }
    }
}

/// Puts a PNG or JPEG file on the clipboard; `false` when it cannot be decoded
/// or the clipboard is taken.
#[must_use]
pub fn write(picture: &[u8]) -> bool {
    let Some(info) = clipboard_picture_info(picture) else {
        return false;
    };
    let block = match decode(picture) {
        Ok(block) => block,
        Err(error) => {
            tracing::warn!(%error, "could not decode a picture for the clipboard");
            return false;
        }
    };
    let png = png_format();
    if !retry_open() {
        return false;
    }
    unsafe {
        let mut written = EmptyClipboard() != 0;
        if written && info.format == PictureFormat::Png {
            written = copy_in(png, picture);
        }
        written = written && copy_in(u32::from(CF_DIBV5), &block);
        CloseClipboard();
        written
    }
}

fn png_format() -> u32 {
    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

/// Copies one format's block. The clipboard must be open.
unsafe fn copy_out(format: u32) -> Option<Vec<u8>> {
    unsafe {
        if format == 0 || IsClipboardFormatAvailable(format) == 0 {
            return None;
        }
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return None;
        }
        let size = GlobalSize(handle);
        if size == 0 || size > LARGEST_BLOCK {
            return None;
        }
        let pointer = GlobalLock(handle);
        if pointer.is_null() {
            return None;
        }
        // SAFETY: GlobalLock returned a readable block of `GlobalSize` bytes.
        let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), size).to_vec();
        GlobalUnlock(handle);
        Some(bytes)
    }
}

/// Hands one format's bytes to the clipboard, which must be open and emptied.
unsafe fn copy_in(format: u32, bytes: &[u8]) -> bool {
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if handle.is_null() {
            return false;
        }
        let pointer = GlobalLock(handle);
        if pointer.is_null() {
            GlobalFree(handle);
            return false;
        }
        // SAFETY: the block was just allocated with exactly this many bytes.
        ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.cast::<u8>(), bytes.len());
        GlobalUnlock(handle);
        if SetClipboardData(format, handle).is_null() {
            // The clipboard did not take ownership.
            GlobalFree(handle);
            return false;
        }
        true
    }
}

/// Puts the file header in front of a `CF_DIB` block, which makes it a `.bmp`.
///
/// `None` when the block is not a bitmap this app sends. The sizes come from
/// another app, so nothing is trusted before it is checked.
fn bitmap_file(dib: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |at: usize| {
        dib.get(at..at + 2)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u16::from_le_bytes)
    };
    let u32_at = |at: usize| {
        dib.get(at..at + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_le_bytes)
    };
    let header = u32_at(0)?;
    if !(40..=124).contains(&header) {
        return None;
    }
    let width = u32_at(4)?;
    // Negative for a bitmap stored top row first.
    let height = i32::from_le_bytes(u32_at(8)?.to_le_bytes()).unsigned_abs();
    if width == 0
        || height == 0
        || width > CLIPBOARD_PICTURE_MAX_SIDE
        || height > CLIPBOARD_PICTURE_MAX_SIDE
        || u64::from(width) * u64::from(height) > CLIPBOARD_PICTURE_MAX_PIXELS
    {
        return None;
    }
    let bits = u16_at(14)?;
    let compression = u32_at(16)?;
    let used = u32_at(32)?;
    // The short header keeps its three colour masks after itself; the longer
    // ones have them inside.
    let masks = if header == 40 && compression == BI_BITFIELDS {
        12
    } else {
        0
    };
    let colours = match (used, bits) {
        (0, 1..=8) => 1_u32 << bits,
        (used, _) if used <= 256 => used,
        _ => return None,
    };
    let offset = u32::try_from(FILE_HEADER).ok()? + header + masks + colours * 4;
    let size = u32::try_from(FILE_HEADER + dib.len()).ok()?;
    if offset >= size {
        return None;
    }
    let mut file = Vec::with_capacity(FILE_HEADER + dib.len());
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&size.to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&offset.to_le_bytes());
    file.extend_from_slice(dib);
    Some(file)
}

/// COM for this thread, for as long as it is needed.
struct Com(bool);

impl Com {
    fn enter() -> Self {
        // Fails when the thread already runs in the other mode; the imaging
        // component works in either.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn open(factory: &IWICImagingFactory, file: &[u8]) -> windows::core::Result<IWICBitmapSource> {
    unsafe {
        let stream = SHCreateMemStream(Some(file))
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        decoder.GetFrame(0)?.cast()
    }
}

fn converted(
    factory: &IWICImagingFactory,
    source: &IWICBitmapSource,
    format: &GUID,
) -> windows::core::Result<IWICBitmapSource> {
    unsafe {
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            source,
            format,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        converter.cast()
    }
}

fn encode(
    factory: &IWICImagingFactory,
    source: &IWICBitmapSource,
    container: &GUID,
) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let stream = SHCreateMemStream(None)
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))?;
        let encoder = factory.CreateEncoder(container, ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&raw mut frame, ptr::null_mut())?;
        let frame =
            frame.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        frame.Initialize(None)?;
        frame.WriteSource(source, ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
        contents(&stream)
    }
}

fn contents(stream: &IStream) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let mut stat = STATSTG::default();
        stream.Stat(&raw mut stat, STATFLAG_NONAME)?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0_u8; usize::try_from(stat.cbSize).unwrap_or_default()];
        let mut filled = 0;
        while filled < bytes.len() {
            let room = u32::try_from(bytes.len() - filled).unwrap_or(u32::MAX);
            let mut read = 0;
            stream
                .Read(
                    bytes[filled..].as_mut_ptr().cast(),
                    room,
                    Some(&raw mut read),
                )
                .ok()?;
            if read == 0 {
                break;
            }
            filled += read as usize;
        }
        bytes.truncate(filled);
        Ok(bytes)
    }
}

/// Encodes a picture file as a PNG, then as a JPEG, then as smaller JPEGs,
/// until it can be sent.
fn encode_to_fit(file: &[u8]) -> windows::core::Result<Option<Vec<u8>>> {
    let _com = Com::enter();
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
    let source = open(&factory, file)?;
    let png = encode(&factory, &source, &GUID_ContainerFormatPng)?;
    if clipboard_picture_info(&png).is_some() {
        return Ok(Some(png));
    }
    let (mut width, mut height) = (0, 0);
    unsafe { source.GetSize(&raw mut width, &raw mut height)? };
    let flat = converted(&factory, &source, &GUID_WICPixelFormat24bppBGR)?;
    for quarters in [4_u32, 3, 2, 1] {
        let sized: IWICBitmapSource = if quarters == 4 {
            flat.clone()
        } else {
            unsafe {
                let scaler = factory.CreateBitmapScaler()?;
                scaler.Initialize(
                    &flat,
                    (width * quarters / 4).max(1),
                    (height * quarters / 4).max(1),
                    WICBitmapInterpolationModeFant,
                )?;
                scaler.cast()?
            }
        };
        let jpeg = encode(&factory, &sized, &GUID_ContainerFormatJpeg)?;
        if clipboard_picture_info(&jpeg).is_some() {
            return Ok(Some(jpeg));
        }
    }
    tracing::info!(
        limit = CLIPBOARD_PICTURE_LIMIT,
        "the picture on the clipboard is too big to send"
    );
    Ok(None)
}

/// Decodes a picture file into a `CF_DIBV5` block: header, then rows from the
/// bottom up, four bytes a pixel with transparency.
fn decode(picture: &[u8]) -> windows::core::Result<Vec<u8>> {
    let _com = Com::enter();
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
    let source = converted(
        &factory,
        &open(&factory, picture)?,
        &GUID_WICPixelFormat32bppBGRA,
    )?;
    let (mut width, mut height) = (0, 0);
    unsafe { source.GetSize(&raw mut width, &raw mut height)? };
    // The packet's own header was checked before; this is what it decoded to.
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > CLIPBOARD_PICTURE_MAX_PIXELS
    {
        return Err(windows::Win32::Foundation::E_INVALIDARG.into());
    }
    let stride = width as usize * 4;
    let mut pixels = vec![0_u8; stride * height as usize];
    unsafe { source.CopyPixels(ptr::null(), width * 4, &mut pixels)? };

    let header = BITMAPV5HEADER {
        bV5Size: HEADER_BYTES as u32,
        bV5Width: width.cast_signed(),
        bV5Height: height.cast_signed(),
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: width * 4 * height,
        bV5RedMask: 0x00ff_0000,
        bV5GreenMask: 0x0000_ff00,
        bV5BlueMask: 0x0000_00ff,
        bV5AlphaMask: 0xff00_0000,
        // "sRGB"
        bV5CSType: 0x7352_4742,
        // LCS_GM_IMAGES
        bV5Intent: 4,
        ..unsafe { std::mem::zeroed() }
    };
    let mut block = Vec::with_capacity(HEADER_BYTES + pixels.len());
    // SAFETY: the header is plain old data, fully initialised above, and is
    // read for its own size.
    block.extend_from_slice(unsafe {
        std::slice::from_raw_parts((&raw const header).cast::<u8>(), HEADER_BYTES)
    });
    for row in pixels.chunks_exact(stride).rev() {
        block.extend_from_slice(row);
    }
    Ok(block)
}

const HEADER_BYTES: usize = std::mem::size_of::<BITMAPV5HEADER>();

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// A 24-bit bitmap block, bottom row first, `colour(x, y)` from the top.
    fn dib(width: u32, height: u32, colour: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut block = Vec::new();
        block.extend_from_slice(&40_u32.to_le_bytes());
        block.extend_from_slice(&width.to_le_bytes());
        block.extend_from_slice(&height.to_le_bytes());
        block.extend_from_slice(&1_u16.to_le_bytes());
        block.extend_from_slice(&24_u16.to_le_bytes());
        block.extend_from_slice(&[0; 24]);
        for y in (0..height).rev() {
            for x in 0..width {
                let [red, green, blue] = colour(x, y);
                block.extend_from_slice(&[blue, green, red]);
            }
            let padding = (4 - (width * 3) % 4) % 4;
            block.extend(std::iter::repeat_n(0, padding as usize));
        }
        block
    }

    /// Blue, green, red, alpha of the pixel at `(x, y)` from the top.
    fn pixel(block: &[u8], x: usize, y: usize) -> [u8; 4] {
        let width = u32::from_le_bytes(block[4..8].try_into().unwrap()) as usize;
        let height = u32::from_le_bytes(block[8..12].try_into().unwrap()) as usize;
        let at = HEADER_BYTES + ((height - 1 - y) * width + x) * 4;
        block[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn a_bitmap_becomes_a_png_and_back_without_losing_a_pixel() {
        let source = dib(3, 2, |x, y| [x as u8 * 50, y as u8 * 90, 7]);
        let png = encode_to_fit(&bitmap_file(&source).unwrap())
            .unwrap()
            .unwrap();
        let info = clipboard_picture_info(&png).unwrap();
        assert_eq!(
            (info.format, info.width, info.height),
            (PictureFormat::Png, 3, 2)
        );
        let back = decode(&png).unwrap();
        for y in 0..2 {
            for x in 0..3 {
                assert_eq!(
                    pixel(&back, x, y),
                    [7, y as u8 * 90, x as u8 * 50, 255],
                    "{x},{y}"
                );
            }
        }
    }

    #[test]
    fn a_picture_too_big_for_a_png_goes_as_a_jpeg() {
        // Noise does not compress: about 9 MB as a PNG.
        let mut state = 1_u32;
        let mut noise = Vec::new();
        for _ in 0..2_000 * 1_500 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            noise.push([(state >> 24) as u8, (state >> 16) as u8, (state >> 8) as u8]);
        }
        let source = dib(2_000, 1_500, |x, y| noise[(y * 2_000 + x) as usize]);
        let picture = encode_to_fit(&bitmap_file(&source).unwrap())
            .unwrap()
            .unwrap();
        let info = clipboard_picture_info(&picture).unwrap();
        assert_eq!(info.format, PictureFormat::Jpeg);
        assert!(info.width >= 500);
    }

    #[test]
    fn a_block_that_lies_about_its_size_is_refused() {
        let good = dib(4, 4, |_, _| [1, 2, 3]);
        assert!(bitmap_file(&good).is_some());
        for end in 0..40 {
            assert!(bitmap_file(&good[..end]).is_none(), "{end}");
        }
        let mut huge = good.clone();
        huge[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(bitmap_file(&huge).is_none());
        let mut palette = good;
        palette[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(bitmap_file(&palette).is_none());
        assert!(decode(b"\x89PNG\r\n\x1a\n and then nothing").is_err());
    }

    /// Uses the real clipboard, so it is one test and not run by default: it
    /// would replace what the person running it has copied.
    #[test]
    #[ignore = "replaces what is on this computer's clipboard"]
    fn the_real_clipboard_takes_a_picture_and_gives_it_back() {
        let source = dib(5, 4, |x, y| [x as u8 * 40, y as u8 * 60, 200]);
        let png = encode_to_fit(&bitmap_file(&source).unwrap())
            .unwrap()
            .unwrap();
        assert!(crate::clipboard::write_text("words"));
        assert_eq!(read(), None, "text is not a picture");
        let before = crate::clipboard::sequence_number();
        assert!(write(&png));
        assert_ne!(crate::clipboard::sequence_number(), before);
        assert_eq!(crate::clipboard::read_text(), None);
        assert_eq!(read().as_deref(), Some(png.as_slice()));

        // An app that only leaves a bitmap, which is what Print Screen does.
        assert!(retry_open());
        unsafe {
            assert_ne!(EmptyClipboard(), 0);
            assert!(copy_in(u32::from(CF_DIB), &source));
            CloseClipboard();
        }
        let picture = read().unwrap();
        assert_eq!(
            pixel(&decode(&picture).unwrap(), 4, 3),
            [200, 180, 160, 255]
        );
    }
}
