//! Shared big-endian wire readers for `oyna-protocol`.
//!
//! All helpers return `Option` and perform checked slice indexing so no
//! decoder can panic on truncated or untrusted input.

#[must_use]
pub(crate) fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let pair: [u8; 2] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u16::from_be_bytes(pair))
}

#[must_use]
pub(crate) fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let quad: [u8; 4] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u32::from_be_bytes(quad))
}

#[must_use]
pub(crate) fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    let oct: [u8; 8] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u64::from_be_bytes(oct))
}

#[must_use]
pub(crate) fn read_i16(bytes: &[u8], offset: usize) -> Option<i16> {
    let end = offset.checked_add(2)?;
    let pair: [u8; 2] = bytes.get(offset..end)?.try_into().ok()?;
    Some(i16::from_be_bytes(pair))
}

#[must_use]
pub(crate) fn read_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    let end = offset.checked_add(4)?;
    let quad: [u8; 4] = bytes.get(offset..end)?.try_into().ok()?;
    Some(i32::from_be_bytes(quad))
}
