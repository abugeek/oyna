//! Wire and session limits shared by the RFB host and viewer.
//!
//! Every length that comes off the wire is compared against one of these
//! constants before it is used to allocate or read, so a peer cannot make the
//! process reserve an unbounded amount of memory.

use std::time::Duration;

/// Largest clipboard text accepted from a peer (bytes).
pub const MAX_CUT_TEXT_LEN: u32 = 1 << 20; // 1 MiB
/// Largest single file-transfer chunk (bytes).
pub const MAX_FILE_CHUNK_LEN: u32 = 4 << 20; // 4 MiB
/// Largest OrchardWireControl (msg 252) payload.
pub const MAX_WIRE_CONTROL_LEN: u32 = 64 << 10; // 64 KiB
/// Largest server reason / desktop-name string.
pub const MAX_REASON_LEN: u32 = 4096;
/// Largest desktop name in `ServerInit`.
pub const MAX_DESKTOP_NAME_LEN: u32 = 1024;
/// Handshake and idle-read deadlines.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Default server-side idle deadline between two client messages.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_match_the_documented_sizes() {
        assert_eq!(MAX_CUT_TEXT_LEN, 1_048_576);
        assert_eq!(MAX_FILE_CHUNK_LEN, 4_194_304);
        assert_eq!(MAX_WIRE_CONTROL_LEN, 65_536);
        assert_eq!(MAX_REASON_LEN, 4096);
        assert_eq!(MAX_DESKTOP_NAME_LEN, 1024);
        assert_eq!(HANDSHAKE_TIMEOUT, Duration::from_secs(10));
        assert_eq!(DEFAULT_IDLE_TIMEOUT, Duration::from_secs(60));
    }
}
