//! OrchardStream OPV2 transport core.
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
pub mod fec;
pub mod fragment;
pub mod nack;
pub mod pacer;
pub mod packet;
pub mod reassembler;
pub mod retransmit;

pub use abr::{AbrConfig, AbrController, AbrDecision, AbrError, AbrReason, ReceiverReport};
pub use fec::{FecConfig, FecDecoder, FecEncoder, FecError};
pub use fragment::{FragmentError, Fragmenter, FrameRef};
pub use nack::{NackPolicy, NackPolicyError, NackRequest};
pub use pacer::{Pacer, PacerConfig, PacerError};
pub use packet::{PacketError, PacketFlags, PacketHeader, PacketType, HEADER_SIZE, MAGIC};
pub use reassembler::{CompletedFrame, FrameAssembler, Ingest, ReassemblyError};
pub use retransmit::{RetransmitCache, RetransmitError};
