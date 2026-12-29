//! Version 1 is a one-way, authenticated TCP audio stream. Closing stops it.
use super::{
    AudioConfig, AudioMode, AudioOutput, Backends, DEFAULT_AUDIO_BITRATE_BPS, EngineConfig,
    TRUST_CHECK_INTERVAL, TrustSync,
};
use crate::backend::AudioHandle;
use oyna_core::Permissions;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

struct Capture {
    stop: Arc<AtomicBool>,
    handle: Option<Box<dyn AudioHandle>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.stop();
        }
    }
}

fn allowed(trust: &TrustSync) -> bool {
    let key = &trust.peer_key;
    trust.is_mine
        && trust.runtime.trust().lock().is_ok_and(|store| {
            !store.is_once(key)
                && !store.is_revoked(key)
                && store.device(key).is_some_and(|peer| {
                    peer.is_mine()
                        && peer.permissions.contains(Permissions::VIEW)
                        && peer.permissions.contains(Permissions::CONTROL)
                })
        })
}

pub(super) async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    config: &EngineConfig,
    backends: &Backends,
    trust: &TrustSync,
) -> Result<(), String> {
    if !allowed(trust) {
        return Err("listening denied".into());
    }
    let source = backends
        .audio
        .as_ref()
        .filter(|source| source.opus_available())
        .ok_or("audio unavailable")?;
    let _power = backends
        .power
        .as_ref()
        .map(crate::power::SessionPower::hold_audio);
    let (packet_tx, mut packets) = tokio::sync::mpsc::channel(8);
    let stop = Arc::new(AtomicBool::new(false));
    let handle = source.start_listener(AudioConfig {
        output: AudioOutput {
            packet_tx,
            sender: None,
        },
        mode: Arc::new(AtomicU8::new(AudioMode::Opus as u8)),
        game: Arc::new(AtomicBool::new(false)),
        stop: Arc::clone(&stop),
        epoch_us: Arc::new(AtomicU64::new(backends.clock.now_us())),
        bitrate_bps: i32::try_from(config.audio_bitrate_kbps.saturating_mul(1000))
            .unwrap_or(DEFAULT_AUDIO_BITRATE_BPS),
        redundancy: 0,
    })?;
    let _capture = Capture {
        stop,
        handle: Some(handle),
    };
    let mut check = tokio::time::interval(TRUST_CHECK_INTERVAL);
    let mut incoming = [0u8; 1];
    let mut packet = oyna_protocol::packet(oyna_protocol::TYPE_LISTEN, 0, &[1]);
    loop {
        tokio::time::timeout(Duration::from_secs(2), stream.write_all(&packet))
            .await
            .map_err(|_| "listener stalled")?
            .map_err(|e| e.to_string())?;
        packet = loop {
            tokio::select! {
                biased;
                read = stream.read(&mut incoming) => return match read {
                    Ok(0) => Ok(()),
                    _ => Err("unexpected listener input".into()),
                },
                _ = check.tick() => if !allowed(trust) { return Err("listening revoked".into()); },
                next = packets.recv() => break next.ok_or("audio stopped")?,
            }
        };
    }
}
