//! Short-lived, read-only snapshots. No path supplied by a peer reaches a filesystem.
use crate::{
    DropDevice, DropError, DropService, FeatureSwitches, Key, PacketReader, Receiving,
    send::connect, wire::write,
};
use bytes::Bytes;
use oyna_core::{Access, Feature, Permissions, Reach};
use oyna_protocol::{
    HEADER_SIZE, PacketHeader, PacketType, TYPE_SHARED_ITEM, encode_into, files::names, packet,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::ToSocketAddrs,
};

pub(crate) const REQUEST: u8 = 32;
const LIMIT: usize = 8 * 1024 * 1024;
const FRAME: usize = 640 * 360 * 4;
const CHUNK: usize = 32768;
const LIFE: Duration = Duration::from_mins(15);
const FRAME_LIFE: Duration = Duration::from_secs(3);
const DENIED: DropError = DropError::NotReceiving;

#[derive(Serialize, Deserialize, Clone)]
struct File {
    id: String,
    name: String,
    size: usize,
}
#[derive(Serialize, Deserialize, Default)]
struct Index {
    files: Vec<File>,
    window: bool,
    /// Older senders omit this. Their viewers must still fetch every frame.
    #[serde(rename = "frameId", skip_serializing_if = "Option::is_none")]
    frame_id: Option<String>,
    event: String,
    idle: bool,
}

struct WindowFrame {
    captured: Instant,
    revision: String,
    pixels: Bytes,
}

impl WindowFrame {
    fn publish(slot: &mut Option<Self>, pixels: Vec<u8>, now: Instant) {
        // A fresh capture extends visibility, even when the picture is still.
        // Never reuse an ID after a gap, a re-arm, or a return to earlier pixels.
        if let Some(previous) = slot
            && now.duration_since(previous.captured) < FRAME_LIFE
            && previous.pixels.as_ref() == pixels.as_slice()
        {
            previous.captured = now;
            return;
        }
        *slot = Some(Self {
            captured: now,
            revision: id(),
            pixels: pixels.into(),
        });
    }
}
#[derive(Default)]
pub(crate) struct Share {
    owner: Option<(Key, Instant)>,
    files: Vec<(File, Bytes)>,
    window: Option<WindowFrame>,
    active: bool,
    event_idle: bool,
    watch: Watch,
    event: String,
}

#[derive(Default)]
struct Watch {
    baseline: Vec<u8>,
    activity: bool,
    consecutive: u8,
    idle: bool,
}
impl Watch {
    fn sample(&mut self, pixels: Vec<u8>, idle: bool) -> bool {
        if self.baseline.is_empty() || self.idle != idle {
            *self = Self {
                baseline: pixels,
                idle,
                ..Self::default()
            };
            return false;
        }
        // Suppress isolated changes and single-frame flashes.
        let changed = self
            .baseline
            .iter()
            .zip(&pixels)
            .filter(|(a, b)| a.abs_diff(**b) > 24)
            .count()
            >= 32;
        if idle && changed {
            self.activity = true;
            self.baseline = pixels;
        }
        if if idle {
            self.activity && !changed
        } else {
            changed
        } {
            self.consecutive = self.consecutive.saturating_add(1);
        } else {
            self.consecutive = 0;
        }
        self.consecutive >= if idle { 6 } else { 3 }
    }
}

fn id() -> String {
    format!("{:032x}", rand::random::<u128>())
}
fn valid_id(x: &str) -> bool {
    x.len() == 32 && x.bytes().all(|b| b.is_ascii_hexdigit())
}
fn valid_item(x: &str) -> bool {
    matches!(x, "index" | "frame") || valid_id(x)
}
fn allowed(device: &DropDevice, key: &Key, mode: u8) -> bool {
    let Ok(store) = device.lock_trust() else {
        return false;
    };
    !store.is_revoked(key)
        && !store.is_once(key)
        && store.device(key).is_some_and(|d| {
            let standing = crate::Standing {
                kind: Some(d.kind),
                switches: d.feature_switches,
            };
            // Publishing can precede a connection. Require automatic access
            // on both possible TCP paths instead of assuming a local peer.
            let automatic = |feature| {
                [Reach::Lan, Reach::Relay]
                    .into_iter()
                    .all(|reach| standing.access(feature, reach) == Access::Auto)
            };
            // Snapshots also require the Drop switch on My Devices.
            automatic(Feature::Drop)
                && d.feature_switches.contains(FeatureSwitches::DROP)
                && match mode {
                    1 => {
                        d.permissions.contains(Permissions::FILES)
                            && d.permissions.contains(Permissions::CONTROL)
                    }
                    2 => d.permissions.contains(Permissions::VIEW),
                    3 | 4 => {
                        automatic(Feature::Notifications)
                            && d.permissions.contains(Permissions::VIEW)
                    }
                    _ => true,
                }
        })
}
fn lock(share: &Mutex<Share>) -> std::sync::MutexGuard<'_, Share> {
    let mut s = share
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if s.owner.is_some_and(|(_, start)| start.elapsed() >= LIFE) {
        *s = Share::default();
    }
    s
}
impl DropService {
    pub(crate) fn clear_share(&self) {
        *lock(&self.share) = Share::default();
    }
    /// Local calls only. 0 stops all, 1 adds a snapshot, 2 publishes BGRA,
    /// 3/4 compare local luminance for change/idle, 5 stops capture, 6 arms a new capture, 7 closes the panel but keeps a fired alert.
    /// A return of 2 means a rule fired and capture must end.
    pub fn publish_shared(
        &self,
        key: Key,
        mode: u8,
        name: &str,
        data: Vec<u8>,
    ) -> Result<u8, DropError> {
        if matches!(mode, 0 | 5 | 7) {
            let mut s = lock(&self.share);
            if s.owner.is_some_and(|(owner, _)| owner == key) {
                if mode == 0 || (mode == 7 && s.event.is_empty()) {
                    *s = Share::default();
                    return Ok(1);
                }
                if mode == 7 {
                    s.files.clear();
                }
                s.active = false;
                s.window = None;
                s.watch = Watch::default();
            }
            return Ok(1);
        }
        if self.receiving() == Receiving::Off || !allowed(&self.device, &key, mode) {
            return Err(DENIED);
        }
        let mut s = lock(&self.share);
        if s.owner.is_some_and(|(owner, _)| owner != key) {
            return Err(DENIED);
        }
        if matches!(mode, 2..=4) && !s.active {
            return Err(DENIED);
        }
        match mode {
            6 => {
                s.active = true;
                s.window = None;
                s.watch = Watch::default();
                s.event.clear();
            }
            1 if data.len() <= LIMIT
                && s.files.len() < 32
                && data.len() + s.files.iter().map(|(f, _)| f.size).sum::<usize>() <= 2 * LIMIT =>
            {
                let name = names::validate(name).map_err(|_| DENIED)?;
                let file = File {
                    id: id(),
                    name,
                    size: data.len(),
                };
                s.files.push((file, data.into()));
            }
            2 if data.len() == FRAME => {
                WindowFrame::publish(&mut s.window, data, Instant::now());
            }
            3 | 4 if data.len() == 1024 => {
                s.window = None;
                if s.watch.sample(data, mode == 4) {
                    s.event = id();
                    s.active = false;
                    s.event_idle = mode == 4;
                    s.watch.baseline.clear();
                    return Ok(2);
                }
            }
            _ => return Err(DENIED),
        }
        s.owner.get_or_insert((key, Instant::now()));
        Ok(1)
    }
    fn shared_data(&self, key: &Key, item: &str) -> Result<Bytes, DropError> {
        if self.receiving() == Receiving::Off || !allowed(&self.device, key, 0) {
            return Err(DENIED);
        }
        let s = lock(&self.share);
        let mine = s.owner.is_some_and(|(owner, _)| owner == *key);
        let window = s.window.as_ref().filter(|frame| {
            mine && frame.captured.elapsed() < FRAME_LIFE && allowed(&self.device, key, 2)
        });
        match item {
            "index" => {
                let mut index = Index {
                    window: window.is_some(),
                    frame_id: window.map(|frame| frame.revision.clone()),
                    ..Index::default()
                };
                if mine && allowed(&self.device, key, 1) {
                    index.files = s.files.iter().map(|(f, _)| f.clone()).collect();
                }
                if mine && allowed(&self.device, key, 3) {
                    index.event.clone_from(&s.event);
                    index.idle = s.event_idle;
                }
                serde_json::to_vec(&index)
                    .map(Bytes::from)
                    .map_err(|_| DENIED)
            }
            "frame" => window.map(|frame| frame.pixels.clone()).ok_or(DENIED),
            _ if mine && allowed(&self.device, key, 1) => s
                .files
                .iter()
                .find(|(f, _)| f.id == item)
                .map(|(_, bytes)| bytes.clone())
                .ok_or(DENIED),
            _ => Err(DENIED),
        }
    }
    pub(crate) async fn serve_share<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        &self,
        key: Key,
        reader: &mut PacketReader<R>,
        writer: &mut W,
    ) -> Result<(), DropError> {
        if !allowed(&self.device, &key, 0) {
            return Err(DENIED);
        }
        write(writer, &self.device.hello(REQUEST, false, "")?).await?;
        let (kind, request) = reader.next().await?;
        let item = std::str::from_utf8(&request).map_err(|_| DENIED)?;
        if kind != TYPE_SHARED_ITEM || !valid_item(item) {
            return Err(DENIED);
        }
        let bytes = self.shared_data(&key, item)?;
        // Reuse one packet for the whole reply, including the end marker.
        let mut wire = vec![0; HEADER_SIZE + bytes.len().min(CHUNK)];
        for chunk in bytes.chunks(CHUNK) {
            if item != "index" {
                self.shared_data(&key, item)?;
            }
            let len = u32::try_from(chunk.len()).map_err(|_| DENIED)?;
            let header = PacketHeader::new(PacketType::SharedItem, 0, 0, 0, len);
            let n = encode_into(&mut wire, header, chunk)?;
            write(writer, &wire[..n]).await?;
        }
        let end = PacketHeader::new(PacketType::SharedItem, 0, 0, 0, 0);
        let n = encode_into(&mut wire, end, &[])?;
        write(writer, &wire[..n]).await
    }
}

/// Fetch a validated index, a fixed-size frame or one bounded immutable selection.
pub async fn read_shared(
    device: &DropDevice,
    address: impl ToSocketAddrs,
    key: Key,
    item: &str,
) -> Result<Vec<u8>, DropError> {
    let mode = match item {
        "index" => 0,
        "frame" => 2,
        _ => 1,
    };
    if !valid_item(item) || !allowed(device, &key, mode) {
        return Err(DENIED);
    }
    tokio::time::timeout(crate::IDLE_TIMEOUT, async {
        let (mut reader, mut writer, peer, _) =
            connect(device, address, false, Some(key), REQUEST).await?;
        if peer.shows != REQUEST {
            return Err(DENIED);
        }
        write(&mut writer, &packet(TYPE_SHARED_ITEM, 0, item.as_bytes())).await?;
        let mut bytes = Vec::new();
        let max = match mode {
            0 => CHUNK,
            2 => FRAME,
            _ => LIMIT,
        };
        loop {
            let (kind, chunk) = reader.next().await?;
            if kind != TYPE_SHARED_ITEM
                || bytes.len() + chunk.len() > max
                || !allowed(device, &key, mode)
            {
                return Err(DENIED);
            }
            if chunk.is_empty() {
                break;
            }
            if mode == 2 && bytes.is_empty() {
                // Local fixed size, only after the first authorized chunk.
                bytes.reserve_exact(FRAME);
            }
            bytes.extend_from_slice(&chunk);
        }
        if mode == 2 && bytes.len() != FRAME {
            return Err(DENIED);
        }
        if mode == 0 {
            let mut index: Index = serde_json::from_slice(&bytes).map_err(|_| DENIED)?;
            if index.files.len() > 32 || (!index.event.is_empty() && !valid_id(&index.event)) {
                return Err(DENIED);
            }
            for f in &mut index.files {
                if f.size > LIMIT || !valid_id(&f.id) {
                    return Err(DENIED);
                }
                f.name = names::validate(&f.name).map_err(|_| DENIED)?;
            }
            if !allowed(device, &key, 3) {
                index.event.clear();
            }
            if !allowed(device, &key, 1) {
                index.files.clear();
            }
            index.window &= allowed(device, &key, 2);
            if !index.window || index.frame_id.as_deref().is_some_and(|id| !valid_id(id)) {
                index.frame_id = None;
            }
            return serde_json::to_vec(&index).map_err(|_| DENIED);
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| DropError::Timeout)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_captures_renew_freshness_but_a_gap_changes_the_revision() {
        let mut current = None;
        let start = Instant::now();
        WindowFrame::publish(&mut current, vec![42], start);
        let original = current.as_ref().unwrap().revision.clone();
        for seconds in [2, 4, 6] {
            let now = start + Duration::from_secs(seconds);
            WindowFrame::publish(&mut current, vec![42], now);
            let frame = current.as_ref().unwrap();
            assert_eq!(frame.revision, original);
            assert_eq!(frame.captured, now);
        }
        WindowFrame::publish(&mut current, vec![42], start + Duration::from_secs(9));
        assert_ne!(current.unwrap().revision, original);
    }

    #[test]
    fn older_indexes_do_not_enable_preview_caching() {
        let legacy = br#"{"window":true,"files":[],"event":"","idle":false}"#;
        let index: Index = serde_json::from_slice(legacy).unwrap();
        assert!(index.window);
        assert!(index.frame_id.is_none());
    }
}
