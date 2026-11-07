//! Development-only random loss on the host's outgoing media datagrams.
//!
//! Setting `OYNA_DEV_UDP_LOSS_PERCENT` to `1`-`100` in the host's environment
//! drops that share of media datagrams just before they reach the socket, so
//! a rig without a working packet-loss tool (clumsy/WinDivert, a lossy
//! router) can still exercise FEC, NACK, retransmission, audio redundancy and
//! the jitter buffers with independent, uniformly random loss. Unset, empty,
//! `0` or unparsable means no loss and costs one relaxed load per datagram.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

static PERCENT: OnceLock<u8> = OnceLock::new();
static STATE: AtomicU64 = AtomicU64::new(0);

/// Parses the variable's value. Anything but an integer in `1..=100` is zero.
fn parse_percent(value: Option<&str>) -> u8 {
    value
        .and_then(|text| text.trim().parse::<u8>().ok())
        .filter(|percent| *percent <= 100)
        .unwrap_or(0)
}

fn configured_percent() -> u8 {
    *PERCENT.get_or_init(|| {
        let percent = parse_percent(std::env::var("OYNA_DEV_UDP_LOSS_PERCENT").ok().as_deref());
        if percent > 0 {
            tracing::warn!(
                percent,
                "OYNA_DEV_UDP_LOSS_PERCENT is set: dropping outgoing media datagrams on purpose"
            );
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0x9E37_79B9_7F4A_7C15, |elapsed| {
                    u64::try_from(elapsed.as_nanos()).unwrap_or(1)
                });
            STATE.store(seed | 1, Ordering::Relaxed);
        }
        percent
    })
}

/// xorshift64*: enough randomness for a loss pattern, no dependency.
fn next_random() -> u64 {
    let mut current = STATE.load(Ordering::Relaxed);
    loop {
        let mut value = current;
        value ^= value >> 12;
        value ^= value << 25;
        value ^= value >> 27;
        match STATE.compare_exchange_weak(current, value, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return value.wrapping_mul(0x2545_F491_4F6C_DD1D),
            Err(actual) => current = actual,
        }
    }
}

/// Whether this outgoing datagram should be dropped.
pub(super) fn should_drop() -> bool {
    let percent = configured_percent();
    percent != 0 && (next_random() >> 33) % 100 < u64::from(percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_percentages_up_to_one_hundred_count() {
        assert_eq!(parse_percent(None), 0);
        assert_eq!(parse_percent(Some("")), 0);
        assert_eq!(parse_percent(Some("abc")), 0);
        assert_eq!(parse_percent(Some("-3")), 0);
        assert_eq!(parse_percent(Some("101")), 0);
        assert_eq!(parse_percent(Some(" 3 ")), 3);
        assert_eq!(parse_percent(Some("100")), 100);
    }

    #[test]
    fn the_generator_hits_the_requested_share() {
        STATE.store(0x1234_5678_9ABC_DEF1, Ordering::Relaxed);
        let dropped = (0..100_000)
            .filter(|_| (next_random() >> 33) % 100 < 3)
            .count();
        assert!((2_500..=3_500).contains(&dropped), "{dropped} of 100000");
    }
}
