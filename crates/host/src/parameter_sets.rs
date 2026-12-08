//! Parameter-set and AV1 sequence-header repair.
//!
//! NVENC sometimes emits a keyframe with only a subset of the parameter sets,
//! and AV1 encoders sometimes omit the sequence header on a later keyframe. A
//! decoder cannot start without them, so the host remembers the last ones it
//! saw and prepends the missing bytes instead of forwarding an unusable
//! keyframe.

use std::collections::HashMap;
use std::sync::Mutex;

use oyna_transport::codec;

use crate::av1;

/// Last parameter set seen for each `(codec, nal/obu type)` of one session.
///
/// Per session on purpose: concurrent viewers can run at different sizes, so
/// their SPS/PPS/VPS and sequence headers must never be shared.
pub(crate) type ParameterSetCache = HashMap<(u8, u8), Vec<u8>>;

/// Prepends parameter sets an encoder left out of a keyframe.
///
/// Returns `None` when the data can be forwarded untouched: a delta frame, a
/// keyframe that already carries every required set, or a stream that does not
/// parse.
pub(crate) fn ensure_parameter_sets(
    cache: &Mutex<ParameterSetCache>,
    data: &[u8],
    keyframe: bool,
    codec_id: u8,
) -> Option<Vec<u8>> {
    if codec_id == codec::WIRE_AV1 {
        return ensure_av1_sequence_header(cache, data, keyframe);
    }
    let units = parameter_set_ranges(data, codec_id);
    if !keyframe && units.is_empty() {
        return None;
    }
    let mut cache = cache.lock().ok()?;
    let required: &[u8] = if codec_id == codec::WIRE_HEVC {
        &[32, 33, 34]
    } else {
        &[7, 8]
    };
    let mut present = [false; 3];
    for (nal_type, start, end) in units {
        cache.insert((codec_id, nal_type), data[start..end].to_vec());
        if let Some(index) = required.iter().position(|type_id| *type_id == nal_type) {
            present[index] = true;
        }
    }
    if !keyframe {
        return None;
    }
    // An encoder may emit a keyframe with only a subset of the parameter sets.
    // The client needs all of them before it can build a decoder; prepend the
    // missing cached sets instead of sending an unusable keyframe.
    let mut augmented = Vec::new();
    for (index, type_id) in required.iter().enumerate() {
        if !present[index]
            && let Some(set) = cache.get(&(codec_id, *type_id))
        {
            augmented.extend_from_slice(set);
        }
    }
    if augmented.is_empty() {
        return None;
    }
    augmented.extend_from_slice(data);
    Some(augmented)
}

/// AV1 counterpart of [`ensure_parameter_sets`]: remembers the sequence header
/// and re-inserts it into a keyframe that lacks one. A temporal unit that does
/// not parse is forwarded untouched.
fn ensure_av1_sequence_header(
    cache: &Mutex<ParameterSetCache>,
    data: &[u8],
    keyframe: bool,
) -> Option<Vec<u8>> {
    let key = (codec::WIRE_AV1, av1::OBU_SEQUENCE_HEADER);
    if let Some(header) = av1::find_sequence_header(data) {
        if let Ok(mut cache) = cache.lock() {
            cache.insert(key, header.to_vec());
        }
        return None;
    }
    if !keyframe {
        return None;
    }
    let cache = cache.lock().ok()?;
    let header = cache.get(&key)?;
    av1::insert_sequence_header(data, header)
}

/// Byte ranges of the parameter sets this codec uses, with their NAL type.
fn parameter_set_ranges(data: &[u8], codec_id: u8) -> Vec<(u8, usize, usize)> {
    let mut output = Vec::new();
    for (start, header, end) in nal_ranges(data) {
        let unit = data[header];
        let nal_type = if codec_id == codec::WIRE_HEVC {
            (unit >> 1) & 0x3F
        } else {
            unit & 0x1F
        };
        let wanted = if codec_id == codec::WIRE_HEVC {
            matches!(nal_type, 32..=34)
        } else {
            matches!(nal_type, 7 | 8)
        };
        if wanted {
            output.push((nal_type, start, end));
        }
    }
    output
}

/// `(start code offset, first header byte, end)` for every NAL unit.
fn nal_ranges(data: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut starts = Vec::new();
    let mut index = 0;
    while index + 3 < data.len() {
        if data[index] == 0 && data[index + 1] == 0 {
            if data[index + 2] == 1 {
                starts.push((index, index + 3));
                index += 3;
                continue;
            }
            if index + 3 < data.len() && data[index + 2] == 0 && data[index + 3] == 1 {
                starts.push((index, index + 4));
                index += 4;
                continue;
            }
        }
        index += 1;
    }
    let mut ranges = Vec::with_capacity(starts.len());
    for (position, (start, header)) in starts.iter().enumerate() {
        let end = starts
            .get(position + 1)
            .map_or(data.len(), |(next, _)| *next);
        if *header < end {
            ranges.push((*start, *header, end));
        }
    }
    ranges
}
