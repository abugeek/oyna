//! Per-session video codec negotiation.
//!
//! The hello carries one "desired codec" byte that every host version
//! understands (`1` = H.264, `2` = HEVC). AV1 adds wire id `3` and an optional
//! trailing capability mask listing every codec the client can hardware-decode.
//! A host intersects that mask with what it can hardware-encode and picks the
//! best common codec. Everything here is pure so each platform can share the
//! same rule and the same tests.

/// Video codecs a session can carry, with their wire ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

pub const WIRE_H264: u8 = 1;
pub const WIRE_HEVC: u8 = 2;
pub const WIRE_AV1: u8 = 3;

pub const MASK_H264: u8 = 1 << 0;
pub const MASK_HEVC: u8 = 1 << 1;
pub const MASK_AV1: u8 = 1 << 2;

/// Best-first preference when the user has not pinned a codec.
pub const PREFERENCE: [Codec; 3] = [Codec::Av1, Codec::Hevc, Codec::H264];

impl Codec {
    pub fn wire_id(self) -> u8 {
        match self {
            Self::H264 => WIRE_H264,
            Self::Hevc => WIRE_HEVC,
            Self::Av1 => WIRE_AV1,
        }
    }

    pub fn from_wire(id: u8) -> Option<Self> {
        match id {
            WIRE_H264 => Some(Self::H264),
            WIRE_HEVC => Some(Self::Hevc),
            WIRE_AV1 => Some(Self::Av1),
            _ => None,
        }
    }

    pub fn mask_bit(self) -> u8 {
        match self {
            Self::H264 => MASK_H264,
            Self::Hevc => MASK_HEVC,
            Self::Av1 => MASK_AV1,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        }
    }
}

/// A set of codecs, stored as the wire capability mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodecSet(u8);

impl CodecSet {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self(MASK_H264 | MASK_HEVC | MASK_AV1);

    /// Unknown bits from a newer peer are dropped.
    pub fn from_mask(mask: u8) -> Self {
        Self(mask & Self::ALL.0)
    }

    pub fn mask(self) -> u8 {
        self.0
    }

    pub fn contains(self, codec: Codec) -> bool {
        self.0 & codec.mask_bit() != 0
    }

    #[must_use]
    pub fn with(self, codec: Codec) -> Self {
        Self(self.0 | codec.mask_bit())
    }

    #[must_use]
    pub fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Comma-separated names for mDNS TXT records, best codec first.
    pub fn txt_list(self) -> String {
        PREFERENCE
            .iter()
            .filter(|codec| self.contains(**codec))
            .map(|codec| codec.name())
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// What the client asked for in its hello.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientRequest {
    /// The hello's desired-codec byte.
    pub desired_wire: u8,
    /// The optional capability mask. `None` means a client that predates AV1
    /// negotiation, which wants exactly `desired_wire`.
    pub mask: Option<u8>,
}

/// Picks the session codec, or `None` when no acceptable codec exists (the
/// host then answers `unsupported`).
///
/// * Legacy request (no mask): exactly the desired codec, if the host can
///   encode it. A legacy client never receives AV1 because it cannot ask for
///   it.
/// * Masked request: the best codec in `client ∩ host`, by [`PREFERENCE`].
///   The mask is the client's complete list, so a pinned codec is a mask with
///   one bit and is never replaced by another.
pub fn select(request: ClientRequest, host: CodecSet) -> Option<Codec> {
    match request.mask {
        None => Codec::from_wire(request.desired_wire).filter(|codec| host.contains(*codec)),
        Some(mask) => {
            let common = CodecSet::from_mask(mask).intersect(host);
            PREFERENCE.into_iter().find(|codec| common.contains(*codec))
        }
    }
}

/// Client side: the codec ids and mask to put in the hello.
///
/// `pinned` is the user's explicit choice; `decodable` is what the client
/// probed as hardware-decodable. H.264 is always available, so a pinned codec
/// the client cannot decode falls back to the unpinned set rather than
/// producing an empty request.
pub fn hello_codecs(decodable: CodecSet, pinned: Option<Codec>) -> (u8, u8) {
    let available = decodable.with(Codec::H264);
    let offered = match pinned {
        Some(codec) if available.contains(codec) => CodecSet::EMPTY.with(codec),
        _ => available,
    };
    let desired = PREFERENCE
        .into_iter()
        .find(|codec| offered.contains(*codec))
        .unwrap_or(Codec::H264);
    (desired.wire_id(), offered.mask())
}

/// After a host rejects `rejected_wire`, the `(desired, mask)` for the next
/// hello: the offered set minus the rejected codec, with H.264 as the floor.
/// `None` once H.264 itself was rejected, so a retry loop always ends.
pub fn fallback_after_reject(offered_mask: u8, rejected_wire: u8) -> Option<(u8, u8)> {
    if rejected_wire == WIRE_H264 {
        return None;
    }
    let mut remaining = CodecSet::from_mask(offered_mask);
    if let Some(rejected) = Codec::from_wire(rejected_wire) {
        remaining = CodecSet(remaining.0 & !rejected.mask_bit());
    }
    let remaining = remaining.with(Codec::H264);
    let desired = PREFERENCE
        .into_iter()
        .find(|codec| remaining.contains(*codec))
        .unwrap_or(Codec::H264);
    Some((desired.wire_id(), remaining.mask()))
}

/// The capability mask in a hello payload, if present. It is the final byte:
/// offset 15 without the OPV2 fields, 21 with them.
pub fn mask_from_hello(payload: &[u8], udp: bool) -> Option<u8> {
    payload.get(if udp { 21 } else { 15 }).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(codecs: &[Codec]) -> CodecSet {
        codecs
            .iter()
            .fold(CodecSet::EMPTY, |set, codec| set.with(*codec))
    }

    fn masked(desired: Codec, offered: CodecSet) -> ClientRequest {
        ClientRequest {
            desired_wire: desired.wire_id(),
            mask: Some(offered.mask()),
        }
    }

    #[test]
    fn prefers_av1_then_hevc_then_h264() {
        let all = CodecSet::ALL;
        assert_eq!(select(masked(Codec::Av1, all), all), Some(Codec::Av1));
        let no_av1 = set(&[Codec::Hevc, Codec::H264]);
        assert_eq!(select(masked(Codec::Av1, all), no_av1), Some(Codec::Hevc));
        let h264_only = set(&[Codec::H264]);
        assert_eq!(
            select(masked(Codec::Av1, all), h264_only),
            Some(Codec::H264)
        );
    }

    #[test]
    fn never_selects_a_codec_the_client_did_not_offer() {
        let client = set(&[Codec::H264, Codec::Hevc]);
        assert_eq!(
            select(masked(Codec::Hevc, client), CodecSet::ALL),
            Some(Codec::Hevc)
        );
        let client = set(&[Codec::H264]);
        assert_eq!(
            select(masked(Codec::H264, client), CodecSet::ALL),
            Some(Codec::H264)
        );
    }

    #[test]
    fn pinned_codec_is_not_replaced() {
        let (desired, mask) = hello_codecs(CodecSet::ALL, Some(Codec::Hevc));
        let request = ClientRequest {
            desired_wire: desired,
            mask: Some(mask),
        };
        assert_eq!(select(request, CodecSet::ALL), Some(Codec::Hevc));
        // Host lacks the pinned codec: refuse rather than substitute.
        assert_eq!(select(request, set(&[Codec::H264])), None);
    }

    #[test]
    fn legacy_client_gets_exactly_what_it_asked_for() {
        let request = ClientRequest {
            desired_wire: WIRE_HEVC,
            mask: None,
        };
        assert_eq!(select(request, CodecSet::ALL), Some(Codec::Hevc));
        assert_eq!(select(request, set(&[Codec::H264])), None);
        let request = ClientRequest {
            desired_wire: WIRE_H264,
            mask: None,
        };
        assert_eq!(select(request, CodecSet::ALL), Some(Codec::H264));
    }

    #[test]
    fn unknown_wire_ids_and_mask_bits_are_ignored() {
        let request = ClientRequest {
            desired_wire: 9,
            mask: None,
        };
        assert_eq!(select(request, CodecSet::ALL), None);
        let request = ClientRequest {
            desired_wire: 1,
            mask: Some(0b1111_1000 | MASK_H264),
        };
        assert_eq!(select(request, CodecSet::ALL), Some(Codec::H264));
        let request = ClientRequest {
            desired_wire: 1,
            mask: Some(0),
        };
        assert_eq!(select(request, CodecSet::ALL), None);
    }

    #[test]
    fn h264_is_always_offered() {
        let (desired, mask) = hello_codecs(CodecSet::EMPTY, None);
        assert_eq!((desired, mask), (WIRE_H264, MASK_H264));
        // Pinning something undecodable falls back to the full available set.
        let (desired, mask) = hello_codecs(CodecSet::EMPTY, Some(Codec::Av1));
        assert_eq!((desired, mask), (WIRE_H264, MASK_H264));
    }

    #[test]
    fn hello_prefers_best_decodable() {
        let (desired, mask) = hello_codecs(CodecSet::ALL, None);
        assert_eq!(desired, WIRE_AV1);
        assert_eq!(mask, MASK_H264 | MASK_HEVC | MASK_AV1);
    }

    #[test]
    fn mask_offset_follows_opv2_fields() {
        let mut payload = vec![0u8; 15];
        assert_eq!(mask_from_hello(&payload, false), None);
        payload.push(0b101);
        assert_eq!(mask_from_hello(&payload, false), Some(0b101));
        let mut udp = vec![0u8; 21];
        assert_eq!(mask_from_hello(&udp, true), None);
        udp.push(0b110);
        assert_eq!(mask_from_hello(&udp, true), Some(0b110));
    }

    #[test]
    fn rejection_walks_down_to_h264_then_stops() {
        let all = CodecSet::ALL.mask();
        let (desired, mask) = fallback_after_reject(all, WIRE_AV1).unwrap();
        assert_eq!((desired, mask), (WIRE_HEVC, MASK_H264 | MASK_HEVC));
        let (desired, mask) = fallback_after_reject(mask, WIRE_HEVC).unwrap();
        assert_eq!((desired, mask), (WIRE_H264, MASK_H264));
        assert_eq!(fallback_after_reject(mask, WIRE_H264), None);
        // A pinned codec falls back to H.264 rather than failing outright.
        let (desired, mask) = fallback_after_reject(MASK_HEVC, WIRE_HEVC).unwrap();
        assert_eq!((desired, mask), (WIRE_H264, MASK_H264));
    }

    #[test]
    fn txt_list_is_best_first() {
        assert_eq!(CodecSet::ALL.txt_list(), "av1,hevc,h264");
        assert_eq!(set(&[Codec::H264]).txt_list(), "h264");
    }
}
