//! AV1 low-overhead bitstream helpers.
//!
//! NVENC emits one temporal unit per frame as a sequence of OBUs that each
//! carry a size field. A decoder can only start at a keyframe that also
//! carries the sequence header, so the host caches the header the way it caches
//! H.264/HEVC parameter sets and re-inserts it when an encoder omits it.

pub const OBU_SEQUENCE_HEADER: u8 = 1;
pub const OBU_TEMPORAL_DELIMITER: u8 = 2;

/// One OBU: its type and its byte range (header included) in the temporal unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Obu {
    pub kind: u8,
    pub start: usize,
    pub end: usize,
}

fn read_leb128(data: &[u8], mut offset: usize) -> Option<(usize, usize)> {
    let mut value = 0usize;
    for index in 0..8 {
        let byte = *data.get(offset)?;
        offset += 1;
        value |= usize::from(byte & 0x7F).checked_shl(index * 7)?;
        if byte & 0x80 == 0 {
            return Some((value, offset));
        }
    }
    None
}

/// Splits a temporal unit into OBUs. Returns `None` for a malformed stream
/// (forbidden bit set, missing size field mid-stream, or a size past the end),
/// so a caller never rewrites data it could not parse.
pub fn parse_obus(data: &[u8]) -> Option<Vec<Obu>> {
    let mut obus = Vec::new();
    let mut offset = 0;
    while offset < data.len() {
        let header = data[offset];
        if header & 0x80 != 0 {
            return None;
        }
        let kind = (header >> 3) & 0x0F;
        let has_extension = header & 0x04 != 0;
        let has_size = header & 0x02 != 0;
        let mut cursor = offset + 1 + usize::from(has_extension);
        let end = if has_size {
            let (size, next) = read_leb128(data, cursor)?;
            cursor = next;
            cursor.checked_add(size)?
        } else {
            data.len()
        };
        if end > data.len() || cursor > end {
            return None;
        }
        obus.push(Obu {
            kind,
            start: offset,
            end,
        });
        offset = end;
    }
    Some(obus)
}

/// The sequence header OBU of this temporal unit, if present.
pub fn find_sequence_header(data: &[u8]) -> Option<&[u8]> {
    parse_obus(data)?
        .into_iter()
        .find(|obu| obu.kind == OBU_SEQUENCE_HEADER)
        .map(|obu| &data[obu.start..obu.end])
}

/// Returns `data` with `header` inserted right after the temporal delimiter
/// (or at the front when there is none), the position the spec requires.
pub fn insert_sequence_header(data: &[u8], header: &[u8]) -> Option<Vec<u8>> {
    let obus = parse_obus(data)?;
    let at = obus
        .first()
        .filter(|obu| obu.kind == OBU_TEMPORAL_DELIMITER)
        .map_or(0, |obu| obu.end);
    let mut out = Vec::with_capacity(data.len() + header.len());
    out.extend_from_slice(&data[..at]);
    out.extend_from_slice(header);
    out.extend_from_slice(&data[at..]);
    Some(out)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    // Temporal delimiter, a 3-byte sequence header, and a 2-byte frame OBU.
    const TD: [u8; 2] = [0x12, 0x00];
    const SEQ: [u8; 5] = [0x0A, 0x03, 0xAA, 0xBB, 0xCC];
    const FRAME: [u8; 4] = [0x32, 0x02, 0x01, 0x02];

    #[test]
    fn parses_obu_types_and_ranges() {
        let tu = [TD.as_slice(), SEQ.as_slice(), FRAME.as_slice()].concat();
        let obus = parse_obus(&tu).expect("well-formed");
        let types: Vec<u8> = obus.iter().map(|obu| obu.kind).collect();
        assert_eq!(types, vec![2, 1, 6]);
        assert_eq!(find_sequence_header(&tu), Some(SEQ.as_slice()));
    }

    #[test]
    fn missing_sequence_header_is_reinserted_after_the_delimiter() {
        let tu = [TD.as_slice(), FRAME.as_slice()].concat();
        assert!(find_sequence_header(&tu).is_none());
        let fixed = insert_sequence_header(&tu, &SEQ).expect("parsed");
        assert_eq!(
            fixed,
            [TD.as_slice(), SEQ.as_slice(), FRAME.as_slice()].concat()
        );
        // Without a delimiter the header leads.
        let bare = insert_sequence_header(&FRAME, &SEQ).expect("parsed");
        assert!(bare.starts_with(&SEQ));
    }

    #[test]
    fn malformed_streams_are_rejected() {
        assert!(parse_obus(&[0x80, 0x00]).is_none(), "forbidden bit");
        assert!(parse_obus(&[0x32, 0x09, 0x01]).is_none(), "size past end");
        assert!(parse_obus(&[0x32]).is_none(), "truncated size field");
        assert_eq!(parse_obus(&[]), Some(Vec::new()));
    }

    #[test]
    fn extension_byte_and_multibyte_sizes_are_honoured() {
        // Frame OBU with extension byte and a two-byte leb128 size of 130.
        let mut obu = vec![0x36, 0x00, 0x82, 0x01];
        obu.extend(std::iter::repeat_n(0x55, 130));
        let obus = parse_obus(&obu).expect("parsed");
        assert_eq!(obus.len(), 1);
        assert_eq!(obus[0].end, obu.len());
    }
}
