//! AVCC to Annex-B conversion and parameter-set bookkeeping.
//!
//! VideoToolbox hands the host length-prefixed ("AVCC") samples: every NAL unit
//! is preceded by a 1-4 byte big-endian length. The wire carries Annex-B, so
//! each access unit becomes
//!
//! ```text
//! 00 00 00 01 <SPS> 00 00 00 01 <PPS> 00 00 00 01 <slice>
//! ```
//!
//! with the parameter sets copied in front of a keyframe, exactly as the Swift
//! host's `VideoEncoder.handleEncodedFrame` does. Everything here is pure so
//! the layout is unit-tested without a display, a capture grant or a GPU.

use oyna_transport::codec::{WIRE_H264, WIRE_HEVC};

/// The 4-byte start code the host writes in front of every NAL unit.
///
/// The packetizer in `oyna-transport` scans for `00 00 01` and the Swift host
/// also writes the long form, so this keeps byte parity.
pub const START_CODE: [u8; 4] = [0x00, 0x00, 0x00, 0x01];

/// Wire codecs this backend can encode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireCodec {
    /// H.264 / AVC, wire id 1.
    H264,
    /// HEVC / H.265, wire id 2.
    Hevc,
}

impl WireCodec {
    /// The wire id [`oyna_host_engine::CaptureConfig::codec`] carries.
    #[must_use]
    pub fn wire_id(self) -> u8 {
        match self {
            Self::H264 => WIRE_H264,
            Self::Hevc => WIRE_HEVC,
        }
    }

    /// Maps a wire codec id from [`oyna_host_engine::CaptureConfig::codec`].
    #[must_use]
    pub fn from_wire(id: u8) -> Option<Self> {
        match id {
            WIRE_H264 => Some(Self::H264),
            WIRE_HEVC => Some(Self::Hevc),
            _ => None,
        }
    }

    /// NAL unit types that must precede a keyframe, in the order they are
    /// written: SPS/PPS for H.264; VPS/SPS/PPS for HEVC.
    #[must_use]
    pub fn required_parameter_sets(self) -> &'static [u8] {
        match self {
            Self::H264 => &[7, 8],
            Self::Hevc => &[32, 33, 34],
        }
    }

    /// The NAL unit type of `unit`, or `None` when it is too short to have a
    /// header or is not a parameter set.
    #[must_use]
    pub fn parameter_set_type(self, unit: &[u8]) -> Option<u8> {
        let first = *unit.first()?;
        let unit_type = match self {
            Self::H264 => first & 0x1F,
            // HEVC: forbidden_zero_bit (1) + nal_unit_type (6) + nuh_layer_id (6)
            // + nuh_temporal_id_plus1 (3).
            Self::Hevc => (first >> 1) & 0x3F,
        };
        self.required_parameter_sets()
            .contains(&unit_type)
            .then_some(unit_type)
    }

    /// Human-readable label for logs and CLI output.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
        }
    }

    /// File extension the self-test and encode-test write.
    #[must_use]
    pub fn file_extension(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "h265",
        }
    }
}

/// One NAL unit inside a length-prefixed sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NalRange {
    /// Offset of the NAL unit's first byte inside the sample payload.
    pub offset: usize,
    /// NAL unit length in bytes, without the length prefix.
    pub length: usize,
}

/// Splits an AVCC sample into NAL unit ranges.
///
/// Mirrors the Swift loop: a length of zero or a length that runs past the end
/// of the payload stops the scan rather than failing, so a truncated sample
/// still produces the complete NAL units before the damage.
#[must_use]
pub fn avcc_nal_ranges(payload: &[u8], length_size: usize) -> Vec<NalRange> {
    let length_size = length_size.clamp(1, 4);
    let mut ranges = Vec::new();
    let mut offset = 0;
    while offset + length_size <= payload.len() {
        let mut length = 0usize;
        for byte in &payload[offset..offset + length_size] {
            length = (length << 8) | usize::from(*byte);
        }
        offset += length_size;
        if length == 0 || offset + length > payload.len() {
            break;
        }
        ranges.push(NalRange { offset, length });
        offset += length;
    }
    ranges
}

/// Bytes [`write_access_unit`] will produce for these units.
#[must_use]
pub fn access_unit_length(param_sets: &[&[u8]], units: &[NalRange]) -> usize {
    param_sets
        .iter()
        .map(|set| START_CODE.len() + set.len())
        .chain(units.iter().map(|unit| START_CODE.len() + unit.length))
        .sum()
}

/// Appends the Annex-B access unit (parameter sets, then NAL units) to `out`.
///
/// `out` is a caller-owned reusable buffer so a session allocates no per-frame
/// memory in steady state. Its previous contents are not cleared; the caller
/// clears or slices the appended range.
pub fn write_access_unit(
    out: &mut Vec<u8>,
    param_sets: &[&[u8]],
    units: &[NalRange],
    payload: &[u8],
) {
    out.reserve(access_unit_length(param_sets, units));
    for set in param_sets {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(set);
    }
    for unit in units {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(&payload[unit.offset..unit.offset + unit.length]);
    }
}

/// NAL unit types in an Annex-B access unit, in byte order.
///
/// Used by the unit tests to check the layout and by the encoder for a
/// one-time format log line.
#[must_use]
pub fn annexb_nal_types(codec: WireCodec, data: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    for (offset, length) in annexb_nal_ranges(data) {
        let unit = &data[offset..offset + length];
        let Some(first) = unit.first() else {
            continue;
        };
        types.push(match codec {
            WireCodec::H264 => first & 0x1F,
            WireCodec::Hevc => (first >> 1) & 0x3F,
        });
    }
    types
}

/// `(offset, length)` of every NAL unit in an Annex-B buffer, both start-code
/// widths recognised.
fn annexb_nal_ranges(data: &[u8]) -> Vec<(usize, usize)> {
    let mut starts = Vec::new();
    let mut index = 0;
    while index + 3 <= data.len() {
        if data[index] == 0 && data[index + 1] == 0 && data[index + 2] == 1 {
            starts.push((index, 3));
            index += 3;
            continue;
        }
        index += 1;
    }
    let mut ranges = Vec::with_capacity(starts.len());
    for (position, (start, width)) in starts.iter().enumerate() {
        let header = start + width;
        let end = starts
            .get(position + 1)
            .map_or(data.len(), |(next, _)| *next);
        if header < end {
            ranges.push((header, end - header));
        }
    }
    ranges
}

/// The last parameter sets seen in one session, by NAL unit type.
///
/// VideoToolbox normally repeats every parameter set in the format description
/// of a keyframe, but a session that was just created (or restarted for an ABR
/// change) can report a keyframe before the decoder configuration is complete.
/// Remembering the last sets lets the backend repair that keyframe instead of
/// forwarding one the client cannot decode.
#[derive(Debug, Default)]
pub struct ParameterSetCache {
    /// Codec the cached sets belong to.
    codec: Option<WireCodec>,
    sets: Vec<(u8, Vec<u8>)>,
}

impl ParameterSetCache {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the parameter sets present in one access unit.
    pub fn observe(&mut self, codec: WireCodec, param_sets: &[&[u8]]) {
        if self.codec != Some(codec) {
            self.codec = Some(codec);
            self.sets.clear();
        }
        for set in param_sets {
            let Some(unit_type) = codec.parameter_set_type(set) else {
                continue;
            };
            if let Some(slot) = self.sets.iter_mut().find(|(kind, _)| *kind == unit_type) {
                slot.1.clear();
                slot.1.extend_from_slice(set);
            } else {
                self.sets.push((unit_type, set.to_vec()));
            }
        }
    }

    /// Parameter sets a keyframe is missing, in the order they must be
    /// prepended (VPS before SPS before PPS). Empty when nothing is missing or
    /// the cache has never seen the codec.
    #[must_use]
    pub fn repair(&self, codec: WireCodec, param_sets: &[&[u8]]) -> Vec<Vec<u8>> {
        if self.codec != Some(codec) {
            return Vec::new();
        }
        let present: Vec<u8> = param_sets
            .iter()
            .filter_map(|set| codec.parameter_set_type(set))
            .collect();
        codec
            .required_parameter_sets()
            .iter()
            .filter(|kind| !present.contains(kind))
            .filter_map(|kind| {
                self.sets
                    .iter()
                    .find(|(cached, _)| cached == kind)
                    .map(|(_, set)| set.clone())
            })
            .collect()
    }

    /// Whether any parameter set is cached for `codec`.
    #[must_use]
    pub fn has_sets(&self, codec: WireCodec) -> bool {
        self.codec == Some(codec) && !self.sets.is_empty()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// `[u32 length][bytes]` for every unit, i.e. what VideoToolbox emits.
    fn avcc(units: &[&[u8]]) -> Vec<u8> {
        let mut payload = Vec::new();
        for unit in units {
            payload.extend_from_slice(&u32::try_from(unit.len()).unwrap().to_be_bytes());
            payload.extend_from_slice(unit);
        }
        payload
    }

    const SPS: [u8; 4] = [0x67, 0x64, 0x00, 0x28];
    const PPS: [u8; 3] = [0x68, 0xEE, 0x3C];
    const IDR: [u8; 5] = [0x65, 0x88, 0x84, 0x00, 0x21];
    const DELTA: [u8; 3] = [0x41, 0x9A, 0x02];

    const HEVC_VPS: [u8; 3] = [0x40, 0x01, 0x0C];
    const HEVC_SPS: [u8; 3] = [0x42, 0x01, 0x01];
    const HEVC_PPS: [u8; 3] = [0x44, 0x01, 0xC0];
    const HEVC_IDR: [u8; 3] = [0x26, 0x01, 0xAF];

    #[test]
    fn avcc_ranges_split_every_nal_unit() {
        let payload = avcc(&[&SPS, &PPS, &IDR]);
        let ranges = avcc_nal_ranges(&payload, 4);
        assert_eq!(ranges.len(), 3);
        assert_eq!(
            &payload[ranges[0].offset..ranges[0].offset + ranges[0].length],
            SPS
        );
        assert_eq!(
            &payload[ranges[2].offset..ranges[2].offset + ranges[2].length],
            IDR
        );
    }

    #[test]
    fn avcc_ranges_stop_at_a_zero_length_unit() {
        let mut payload = avcc(&[&DELTA]);
        payload.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(avcc_nal_ranges(&payload, 4).len(), 1);
    }

    #[test]
    fn avcc_ranges_stop_at_a_truncated_unit() {
        let mut payload = avcc(&[&DELTA]);
        payload.extend_from_slice(&[0, 0, 1, 0, 0x01]);
        let ranges = avcc_nal_ranges(&payload, 4);
        assert_eq!(
            ranges.len(),
            1,
            "the truncated unit is dropped, the complete one kept"
        );
        assert_eq!(ranges[0].length, DELTA.len());
    }

    #[test]
    fn avcc_ranges_support_one_and_two_byte_lengths() {
        let two_byte = [0x00, 0x03, 0x41, 0x9A, 0x02];
        let ranges = avcc_nal_ranges(&two_byte, 2);
        assert_eq!(
            ranges,
            vec![NalRange {
                offset: 2,
                length: 3
            }]
        );

        let one_byte = [0x03, 0x41, 0x9A, 0x02];
        let ranges = avcc_nal_ranges(&one_byte, 1);
        assert_eq!(
            ranges,
            vec![NalRange {
                offset: 1,
                length: 3
            }]
        );
    }

    #[test]
    fn avcc_length_size_is_clamped_to_one_through_four() {
        // A zero length size would read an empty prefix and stop immediately,
        // so the Swift host clamps to 1..=4 and so do we.
        let one_byte = [0x03, 0x41, 0x9A, 0x02];
        assert_eq!(avcc_nal_ranges(&one_byte, 0).len(), 1);

        let payload = avcc(&[&DELTA]);
        assert_eq!(avcc_nal_ranges(&payload, 9).len(), 1);
        assert_eq!(avcc_nal_ranges(&payload, 9)[0].length, DELTA.len());
    }

    #[test]
    fn access_unit_is_parameter_sets_then_nal_units() {
        let payload = avcc(&[&IDR]);
        let units = avcc_nal_ranges(&payload, 4);
        let mut out = Vec::new();
        write_access_unit(&mut out, &[&SPS, &PPS], &units, &payload);

        let expected = [
            &START_CODE[..],
            &SPS[..],
            &START_CODE[..],
            &PPS[..],
            &START_CODE[..],
            &IDR[..],
        ]
        .concat();
        assert_eq!(out, expected);
        assert_eq!(out.len(), access_unit_length(&[&SPS, &PPS], &units));
        assert_eq!(annexb_nal_types(WireCodec::H264, &out), vec![7, 8, 5]);
    }

    #[test]
    fn delta_frame_carries_no_parameter_sets() {
        let payload = avcc(&[&DELTA]);
        let units = avcc_nal_ranges(&payload, 4);
        let mut out = Vec::new();
        write_access_unit(&mut out, &[], &units, &payload);
        assert_eq!(out, [&START_CODE[..], &DELTA[..]].concat());
        assert_eq!(annexb_nal_types(WireCodec::H264, &out), vec![1]);
    }

    #[test]
    fn hevc_nal_types_are_shifted_six_bits() {
        let payload = avcc(&[&HEVC_IDR]);
        let units = avcc_nal_ranges(&payload, 4);
        let mut out = Vec::new();
        write_access_unit(
            &mut out,
            &[&HEVC_VPS, &HEVC_SPS, &HEVC_PPS],
            &units,
            &payload,
        );
        assert_eq!(
            annexb_nal_types(WireCodec::Hevc, &out),
            vec![32, 33, 34, 19]
        );
    }

    #[test]
    fn every_parameter_set_type_is_recognised() {
        assert_eq!(WireCodec::H264.parameter_set_type(&SPS), Some(7));
        assert_eq!(WireCodec::H264.parameter_set_type(&PPS), Some(8));
        assert_eq!(WireCodec::H264.parameter_set_type(&IDR), None);
        assert_eq!(WireCodec::Hevc.parameter_set_type(&HEVC_VPS), Some(32));
        assert_eq!(WireCodec::Hevc.parameter_set_type(&HEVC_SPS), Some(33));
        assert_eq!(WireCodec::Hevc.parameter_set_type(&HEVC_PPS), Some(34));
        assert_eq!(WireCodec::Hevc.parameter_set_type(&HEVC_IDR), None);
        assert_eq!(WireCodec::H264.parameter_set_type(&[]), None);
    }

    #[test]
    fn cache_repairs_a_keyframe_without_parameter_sets() {
        let mut cache = ParameterSetCache::new();
        cache.observe(WireCodec::H264, &[&SPS, &PPS]);

        let repaired = cache.repair(WireCodec::H264, &[]);
        assert_eq!(repaired, vec![SPS.to_vec(), PPS.to_vec()]);
    }

    #[test]
    fn cache_leaves_a_complete_keyframe_alone() {
        let mut cache = ParameterSetCache::new();
        cache.observe(WireCodec::H264, &[&SPS, &PPS]);
        assert_eq!(cache.repair(WireCodec::H264, &[&SPS, &PPS]).len(), 0);
    }

    #[test]
    fn cache_fills_only_the_missing_sets() {
        let mut cache = ParameterSetCache::new();
        cache.observe(WireCodec::Hevc, &[&HEVC_VPS, &HEVC_SPS, &HEVC_PPS]);
        let repaired = cache.repair(WireCodec::Hevc, &[&HEVC_SPS]);
        assert_eq!(repaired, vec![HEVC_VPS.to_vec(), HEVC_PPS.to_vec()]);
    }

    #[test]
    fn cache_is_per_codec() {
        let mut cache = ParameterSetCache::new();
        cache.observe(WireCodec::H264, &[&SPS, &PPS]);
        assert_eq!(cache.repair(WireCodec::Hevc, &[]).len(), 0);
        assert!(cache.has_sets(WireCodec::H264));
        assert!(!cache.has_sets(WireCodec::Hevc));
    }

    #[test]
    fn cache_without_sets_repairs_nothing() {
        let cache = ParameterSetCache::new();
        assert_eq!(cache.repair(WireCodec::H264, &[]).len(), 0);
    }

    #[test]
    fn cache_keeps_the_latest_set_of_each_type() {
        let mut cache = ParameterSetCache::new();
        let new_sps = [0x67, 0x64, 0x00, 0x29];
        cache.observe(WireCodec::H264, &[&SPS, &PPS]);
        cache.observe(WireCodec::H264, &[&new_sps]);
        assert_eq!(
            cache.repair(WireCodec::H264, &[]),
            vec![new_sps.to_vec(), PPS.to_vec()]
        );
    }
}
