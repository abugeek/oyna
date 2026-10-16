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

pub use engine::{FrameProcessingOutput, StreamEngine, StreamingMetrics, DEFAULT_TILE_SIZE};
pub use multicast::{
    FecChunkHeader, FecDecoder, FecEncoder, MulticastBroadcaster, MulticastPacket,
    MulticastReceiver, MULTICAST_IPV4_ADDR, MULTICAST_PORT,
};
pub use protocol::{
    ControlMessage, LosslessTilePacket, PacketHeader, PacketType, StreamingQualityMode, VideoCodec,
    VideoFramePacket, HEADER_SIZE, STREAM_MAGIC,
};
pub use tile_codec::{TileCodecError, TileCompression, ZstdDeltaTileDecoder, ZstdDeltaTileEncoder};
