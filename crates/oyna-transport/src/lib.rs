//! OynaStream OYN2 transport core.
//!
//! This crate owns packet framing, per-frame Reed-Solomon FEC, fragmentation,
//! and reassembly. It deliberately does not own capture, encode, decode, or
//! rendering; those stay in the platform hosts and the Tauri client.
//!
//! The wire format is intentionally self-describing. Every video or parity
//! packet carries the frame size, fragment bounds, and its FEC group's `K` and
//! `M`, so a receiver can recover a partial final group without waiting for a
//! missing tail packet.

pub mod abr;
#[cfg(all(target_os = "android", feature = "android-jni"))]
mod android_aaudio;
#[cfg(feature = "android-jni")]
mod android_jni;
#[cfg(feature = "android-jni")]
mod android_sender_jni;
pub mod audio;
pub mod codec;
pub mod control;
pub mod crypto;
pub mod fec;
pub mod ffi;
pub mod fragment;
pub mod latency;
pub mod motion;
pub mod nack;
pub mod pacer;
pub mod packet;
pub mod policy_ffi;
#[cfg(feature = "android-jni")]
mod policy_jni;
pub mod qos_windows;
pub mod reassembler;
pub mod receiver;
pub mod receiver_ffi;
pub mod retransmit;
pub mod sender;
pub mod uplink;
pub mod wifi_windows;

pub use abr::{
    AbrConfig, AbrController, AbrDecision, AbrError, AbrReason, AbrTrigger, ReceiverReport,
};
pub use audio::{
    AUDIO_ENCODING_OPUS, AUDIO_ENCODING_PCM, AUDIO_NACK_GROUP, AudioDatagram, AudioError,
    AudioFormat, AudioFrame, AudioJitter, AudioJitterConfig, AudioJitterStats, AudioSendState,
    ReleasedAudio,
};
pub use control::{
    ControlError, MAX_NACK_INDICES, decode_feedback, decode_nack, encode_feedback, encode_nack,
};
pub use crypto::{
    AUTH_OVERHEAD, AUTHENTICATED_FLAG, CryptoError, MediaCipher, ReplayWindow, SESSION_NONCE_LEN,
    derive_media_key, derive_session_media_key, derive_session_uplink_key, derive_uplink_key,
    new_session_nonce,
};
pub use fec::{FecConfig, FecDecoder, FecEncoder, FecError};
pub use fragment::{FragmentError, Fragmenter, FrameRef};
pub use motion::{
    MAX_MOTION_REGIONS, MOTION_HINT_PREFIX, MOTION_HINT_VERSION, MotionError, MotionHint,
    MotionRegion,
};
pub use nack::{NackPolicy, NackPolicyError, NackRequest, WHOLE_FRAME_GROUP, WHOLE_FRAME_INDEX};
pub use pacer::{Pacer, PacerConfig, PacerError};
pub use packet::{
    HEADER_SIZE, MAGIC, MAX_DATAGRAM_SIZE, PacketError, PacketFlags, PacketHeader, PacketType,
};
pub use qos_windows::HighResTimerGuard;
pub use reassembler::{CompletedFrame, FrameAssembler, Ingest, ReassemblyError};
pub use receiver::{FrameReorderer, Receiver, ReorderOutput};
pub use retransmit::{RetransmitCache, RetransmitError};
pub use sender::{SenderConfig, SenderError, SenderStatsSnapshot, ThreadedSender};
pub use uplink::{
    HELLO_ACK_UPLINK_OFFSET, HELLO_SESSION_KEYS, SESSION_KEYS, UPLINK_NACK, UplinkError,
    UplinkOpener, UplinkSealer,
};
