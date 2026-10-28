//! OrchardStream — Ultra-Low-Latency Native Streaming & Broadcasting Engine.
//!
//! Features:
//! - Content-Adaptive Hybrid Streaming (Video + 120ms stationary Lossless Text Refinement)
//! - SIMD XOR Delta Tile Codec (Zstd level 1 + LZ4 ultra-low latency)
//! - LAN UDP Multicast Screen Broadcasting with XOR Forward Error Correction (FEC)
//! - Closed-loop real-time QoS feedback and dynamic quality mode presets

pub mod engine;
pub mod multicast;
pub mod protocol;
pub mod tile_codec;

pub use engine::{DEFAULT_TILE_SIZE, FrameProcessingOutput, StreamEngine, StreamingMetrics};
pub use multicast::{
    FecChunkHeader, FecDecoder, FecEncoder, MULTICAST_IPV4_ADDR, MULTICAST_PORT,
    MulticastBroadcaster, MulticastPacket, MulticastReceiver,
};
pub use protocol::{
    ControlMessage, HEADER_SIZE, LosslessTilePacket, PacketHeader, PacketType, STREAM_MAGIC,
    StreamingQualityMode, VideoCodec, VideoFramePacket,
};
pub use tile_codec::{TileCodecError, TileCompression, ZstdDeltaTileDecoder, ZstdDeltaTileEncoder};
