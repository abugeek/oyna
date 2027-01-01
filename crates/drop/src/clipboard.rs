//! One immediate clipboard offer per trusted TLS connection.
use crate::{
    DeviceKind, DropDevice, DropError, DropService, FeatureSwitches, Key, Receiving,
    receive::reach_of, wire::write,
};
use DropError::{NotReceiving, Violation};
use oyna_core::{
    Access, Feature, FeatureContext, PeerVerification, Reach, access, client_config, server_config,
    verify_peer,
};
use oyna_protocol::universal_clipboard::{self as wire, Expected, Id};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};
use tokio_rustls::{StartHandshake, TlsConnector};

pub(crate) const NAME: &str = "oyna-clipboard-v1";
const TIME: Duration = Duration::from_secs(3);
const LIFE: Duration = Duration::from_secs(120);
// A dropped connection looks like an old listener, so ask again later.
const UNSUPPORTED: Duration = Duration::from_secs(60);
const INVALID: DropError = Violation("invalid clipboard frame");

// Never format foreign error payloads, protocol values or peer identities.
fn failure(result: &Result<bool, DropError>) -> Option<String> {
    let reason = match result {
        Ok(true) => return None,
        Ok(false) => "unavailable",
        Err(DropError::Io(e)) => return Some(format!("{:?}", e.kind())),
        Err(DropError::Session(_)) => "session",
        Err(DropError::Protocol(_) | Violation(_)) => "invalid frame",
        Err(NotReceiving) => "declined",
        Err(DropError::WrongDevice) => "wrong device",
        Err(DropError::Closed) => "closed",
        Err(DropError::Timeout) => "timeout",
    };
    Some(reason.to_owned())
}

fn report(operation: &str, stage: &str, result: &Result<bool, DropError>) {
    if let Some(error) = failure(result) {
        tracing::info!(operation, stage, error, "clipboard stopped");
    } else {
        tracing::debug!(operation, stage, "clipboard completed");
    }
}

pub trait Listener: Send + Sync {
    fn local(&self) -> (u64, Option<u64>);
    fn write(&self, text: String, expected_token: u64, source_key: Key) -> bool;
}

#[derive(Debug)]
struct Pinned {
    key: Key,
    trust: Arc<Mutex<oyna_core::TrustStore>>,
}

impl oyna_core::PeerPolicy for Pinned {
    fn is_trusted(&self, key: &Key) -> bool {
        self.key == *key && self.trust.is_trusted(key)
    }
}

// Workers hold metadata only. Replacing the snapshot drops the old text.
#[derive(Clone, Copy)]
struct Item {
    id: Id,
    token: u64,
    len: usize,
    copied: Instant,
}
#[derive(Default)]
struct State {
    listener: Option<Arc<dyn Listener>>,
    active: Option<watch::Sender<()>>,
    peers: HashMap<Key, SocketAddr>,
    unsupported: HashMap<Key, Instant>,
    item: Option<(Item, String)>,
    expiry: Option<tokio::task::AbortHandle>,
    pulls: HashSet<Key>,
    pending: HashMap<Key, Grant>,
    running: HashSet<Key>,
    sent: HashMap<Key, VecDeque<Instant>>,
    received: HashMap<Key, VecDeque<Instant>>,
}

#[derive(Default)]
pub(crate) struct Clipboard {
    state: Mutex<State>,
    busy: tokio::sync::Mutex<()>,
}

struct Grant {
    key: Key,
    addr: SocketAddr,
    epoch: u64,
    cancelled: watch::Receiver<()>,
    listener: Arc<dyn Listener>,
    deadline: Instant,
}

impl DropDevice {
    pub fn universal_clipboard(&self, key: &Key) -> Result<bool, DropError> {
        let standing = self.standing(key, false)?;
        Ok(standing.kind == Some(DeviceKind::Personal)
            && standing
                .switches
                .contains(FeatureSwitches::UNIVERSAL_CLIPBOARD))
    }

    pub fn set_universal_clipboard(&self, key: &Key, on: bool) -> Result<(), DropError> {
        let mut store = self.lock_trust()?;
        let mut switches = store
            .device(key)
            .filter(|d| d.is_mine() && !store.is_once(key) && !store.is_revoked(key))
            .ok_or(NotReceiving)?
            .feature_switches;
        switches.set(FeatureSwitches::UNIVERSAL_CLIPBOARD, on);
        store
            .set_feature_switches(key, switches)
            .map_err(|_| NotReceiving)
    }
}

fn rate(map: &mut HashMap<Key, VecDeque<Instant>>, key: Key) -> Result<(), DropError> {
    let now = Instant::now();
    map.retain(|_, times| {
        times.retain(|t| now.duration_since(*t) < Duration::from_secs(1));
        !times.is_empty()
    });
    let times = map.entry(key).or_default();
    if times.len() >= 5 {
        return Err(NotReceiving);
    }
    times.push_back(now);
    Ok(())
}

impl State {
    fn forget(&mut self) {
        self.item = None;
        self.pending.clear();
        if let Some(task) = self.expiry.take() {
            task.abort();
        }
    }
}

impl DropService {
    fn pull_slot(&self, key: Key) -> Result<impl Drop + '_, DropError> {
        struct Slot<'a>(&'a DropService, Key);
        impl Drop for Slot<'_> {
            fn drop(&mut self) {
                self.0.clips().pulls.remove(&self.1);
            }
        }
        let mut state = self.clips();
        if state.pulls.len() >= 4 || !state.pulls.insert(key) {
            return Err(NotReceiving);
        }
        Ok(Slot(self, key))
    }

    pub(crate) fn clipboard_session(&self) -> Option<watch::Receiver<()>> {
        self.clips().active.as_ref().map(watch::Sender::subscribe)
    }

    fn clips(&self) -> MutexGuard<'_, State> {
        self.clipboard
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn start_clipboard(&self, listener: Arc<dyn Listener>) {
        self.set_clipboard_active(false);
        self.clips().listener = Some(listener);
    }

    pub fn set_clipboard_active(&self, active: bool) {
        let active = active && self.receiving() != Receiving::Off;
        let mut s = self.clips();
        if active && s.listener.is_some() {
            s.active.get_or_insert_with(|| watch::channel(()).0);
        } else {
            s.active = None;
            s.forget();
        }
    }

    pub fn set_clipboard_peers(&self, peers: impl IntoIterator<Item = (Key, SocketAddr)>) {
        let mut s = self.clips();
        let peers: HashMap<_, _> = peers.into_iter().collect();
        let State {
            peers: old,
            unsupported,
            pending,
            ..
        } = &mut *s;
        unsupported.retain(|key, _| peers.get(key) == old.get(key));
        pending.retain(|key, g| peers.get(key) == Some(&g.addr));
        *old = peers;
    }

    fn check(&self, g: &Grant) -> Result<(), DropError> {
        let reach = reach_of(g.addr.ip());
        let standing = self.device.standing(&g.key, false)?;
        let active = g.cancelled.has_changed().is_ok() && self.receiving() != Receiving::Off;
        let ctx = FeatureContext {
            reach,
            sender_unlocked: active,
            target_locked: !active,
        };
        if !active
            || reach != Reach::Lan
            || access(
                standing.kind,
                Feature::UniversalClipboard,
                &ctx,
                &standing.switches,
            ) != Access::Auto
            || self.device.lock_trust()?.clipboard_epoch() != g.epoch
            || Instant::now() >= g.deadline
        {
            return Err(NotReceiving);
        }
        Ok(())
    }

    pub fn clipboard_copied(self: &Arc<Self>, text: Option<String>, token: u64) {
        let copied = Instant::now();
        let mut s = self.clips();
        s.forget();
        let (Some(text), Some(listener), Some(active)) = (
            text.filter(|t| wire::valid(t)),
            s.listener.clone(),
            s.active.as_ref(),
        ) else {
            return;
        };
        let cancelled = active.subscribe();
        let Ok(epoch) = self
            .device
            .lock_trust()
            .map(|store| store.clipboard_epoch())
        else {
            return;
        };
        let id = rand::random();
        if id == [0; 16] {
            return;
        }
        s.item = Some((
            Item {
                id,
                token,
                len: text.len(),
                copied,
            },
            text,
        ));
        s.unsupported
            .retain(|_, since| since.elapsed() < UNSUPPORTED);
        if s.peers.is_empty() {
            tracing::info!("clipboard offer skipped: no peers");
        }
        for (key, addr) in s.peers.clone() {
            if s.unsupported.contains_key(&key) {
                tracing::info!("clipboard offer skipped: unsupported listener cooldown");
                continue;
            }
            if reach_of(addr.ip()) != Reach::Lan
                || !self.device.universal_clipboard(&key).unwrap_or(false)
            {
                tracing::info!("clipboard offer skipped: reach or policy");
                continue;
            }
            s.pending.insert(
                key,
                Grant {
                    key,
                    addr,
                    epoch,
                    cancelled: cancelled.clone(),
                    listener: listener.clone(),
                    deadline: copied + TIME,
                },
            );
            if s.running.insert(key) {
                let service = self.clone();
                tokio::spawn(async move { service.send_pending(key).await });
            }
        }
        let weak = Arc::downgrade(self);
        s.expiry = Some(
            tokio::spawn(async move {
                tokio::time::sleep_until(copied + LIFE).await;
                if let Some(service) = weak.upgrade() {
                    let mut s = service.clips();
                    if s.item.as_ref().is_some_and(|(item, _)| item.id == id) {
                        s.item = None;
                    }
                }
            })
            .abort_handle(),
        );
    }

    async fn send_pending(&self, key: Key) {
        loop {
            let (g, item) = {
                let mut s = self.clips();
                let (Some(g), Some(item)) = (
                    s.pending.remove(&key),
                    s.item.as_ref().map(|(item, _)| *item),
                ) else {
                    s.running.remove(&key);
                    return;
                };
                (g, item)
            };
            let mut stop = g.cancelled.clone();
            let mut stage = "policy";
            let result = tokio::select! {
                _ = stop.changed() => {
                    tracing::info!(stage, "clipboard offer cancelled");
                    continue;
                }
                result = timeout_at(g.deadline, self.offer(&g, &item, &mut stage)) =>
                    result.unwrap_or(Err(DropError::Timeout)),
            };
            report("offer", stage, &result);
        }
    }

    fn current(&self, item: &Item, g: &Grant) -> bool {
        matches!(g.listener.local(), (token, Some(_)) if token == item.token)
            && item.copied.elapsed() < LIFE
            && self
                .clips()
                .item
                .as_ref()
                .is_some_and(|(i, _)| i.id == item.id)
    }

    async fn offer(
        &self,
        g: &Grant,
        item: &Item,
        stage: &mut &'static str,
    ) -> Result<bool, DropError> {
        *stage = "policy";
        self.check(g)?;
        let peers = PeerVerification::Trusted(Arc::new(Pinned {
            key: g.key,
            trust: self.device.trust.clone(),
        }));
        *stage = "TLS config";
        let config = client_config(&self.device.identity, peers.clone())?;
        *stage = "connect";
        let tcp = TcpStream::connect(g.addr).await?;
        tcp.set_nodelay(true)?;
        if tcp.peer_addr()? != g.addr {
            return Err(NotReceiving);
        }
        let name = NAME.try_into().map_err(|_| INVALID)?;
        *stage = "TLS handshake";
        let mut tls = match TlsConnector::from(config).connect(name, tcp).await {
            Ok(tls) => tls,
            Err(e) => {
                // Old listeners close on the unknown server name.
                if e.kind() == std::io::ErrorKind::UnexpectedEof {
                    let mut s = self.clips();
                    if s.peers.get(&g.key) == Some(&g.addr) {
                        s.unsupported.insert(g.key, Instant::now());
                        s.pending.remove(&g.key);
                    }
                }
                return Err(e.into());
            }
        };
        *stage = "verify";
        if verify_peer(tls.get_ref().1, &peers)? != g.key {
            return Err(DropError::WrongDevice);
        }
        *stage = "policy";
        self.check(g)?;
        *stage = "ready";
        let (mode, _) = read(&mut tls, Expected::Ready).await?;
        *stage = "mode or stale copy";
        if mode[0] != 1 || !self.current(item, g) {
            return Err(NotReceiving);
        }
        *stage = "policy";
        self.check(g)?;
        *stage = "rate limit";
        rate(&mut self.clips().sent, g.key)?;
        let life = LIFE.saturating_sub(item.copied.elapsed()).as_secs().max(1) as u8;
        *stage = "announce";
        write(
            &mut tls,
            &wire::announce(item.id, item.len, life).ok_or(INVALID)?,
        )
        .await?;
        *stage = "await pull";
        read(&mut tls, Expected::Pull(item.id)).await?;
        *stage = "pull slot";
        let _slot = self.pull_slot(g.key)?;
        *stage = "policy";
        self.check(g)?;
        *stage = "validate copy";
        let current = self.current(item, g);
        let (reply, available) = {
            let s = self.clips();
            let text = s
                .item
                .as_ref()
                .filter(|(i, _)| current && i.id == item.id)
                .map(|(_, t)| t.as_str());
            (wire::reply(item.id, text).ok_or(INVALID)?, text.is_some())
        };
        *stage = "policy";
        self.check(g)?;
        *stage = "reply";
        write(&mut tls, &reply).await?;
        Ok(available)
    }

    pub(crate) async fn receive_clipboard(
        &self,
        start: StartHandshake<TcpStream>,
        addr: SocketAddr,
        began: Instant,
        session: Option<watch::Receiver<()>>,
    ) -> Result<(), DropError> {
        let mut stage = "reach";
        let result = self
            .receive_item(start, addr, began, session, &mut stage)
            .await;
        report("receive", stage, &result);
        result.map(|_| ())
    }

    async fn receive_item(
        &self,
        start: StartHandshake<TcpStream>,
        addr: SocketAddr,
        began: Instant,
        session: Option<watch::Receiver<()>>,
        stage: &mut &'static str,
    ) -> Result<bool, DropError> {
        if reach_of(addr.ip()) != Reach::Lan {
            return Err(NotReceiving);
        }
        *stage = "trust";
        let epoch = self.device.lock_trust()?.clipboard_epoch();
        let deadline = began + TIME;
        // Finish trusted TLS even while locked. A close before TLS completes
        // is how an old listener signals that it does not know this name.
        let peers = PeerVerification::Trusted(self.device.trust.clone());
        *stage = "TLS config";
        let config = server_config(&self.device.identity, peers.clone())?;
        *stage = "TLS handshake";
        let mut tls = timeout_at(deadline, start.into_stream(config))
            .await
            .map_err(|_| DropError::Timeout)??;
        *stage = "verify";
        let key = verify_peer(tls.get_ref().1, &peers)?;
        *stage = "inactive";
        let mut stop = session.ok_or(NotReceiving)?;
        let cancelled = stop.clone();
        let listener = self.clips().listener.clone().ok_or(NotReceiving)?;
        let receive = async {
            let g = Grant {
                key,
                addr,
                epoch,
                cancelled,
                listener,
                deadline,
            };
            *stage = "policy";
            self.check(&g)?;
            *stage = "busy";
            let _busy = self.clipboard.busy.try_lock().map_err(|_| NotReceiving)?;
            let (token, age) = g.listener.local();
            *stage = "policy";
            self.check(&g)?;
            *stage = "ready";
            write(&mut tls, &wire::ready()).await?;
            *stage = "await announcement";
            let (prefix, _) = read(&mut tls, Expected::Announce).await?;
            *stage = "policy";
            self.check(&g)?;
            *stage = "rate limit";
            rate(&mut self.clips().received, key)?;
            *stage = "announcement";
            let (id, n, life) = wire::announcement(&prefix).ok_or(INVALID)?;
            let expires = Instant::now() + Duration::from_secs(life.into());
            let unchanged =
                || matches!(g.listener.local(),(now,Some(ms)) if now==token && ms>=3000);
            *stage = if age.is_none() {
                "unknown local state"
            } else {
                "recent local copy"
            };
            if age.is_none_or(|ms| ms < 3000) {
                return Err(NotReceiving);
            }
            *stage = "local change before pull";
            if !unchanged() {
                return Err(NotReceiving);
            }
            *stage = "policy";
            self.check(&g)?;
            *stage = "pull slot";
            let _slot = self.pull_slot(key)?;
            *stage = "pull";
            write(&mut tls, &wire::pull(id).ok_or(INVALID)?).await?;
            *stage = "await reply";
            let (_, Some(text)) = read(&mut tls, Expected::Reply(id, n)).await? else {
                return Ok(false);
            };
            *stage = "local change or expiry";
            if !unchanged() || Instant::now() >= expires {
                return Err(NotReceiving);
            }
            *stage = "policy";
            self.check(&g)?;
            *stage = "local write";
            Ok(g.listener.write(text, token, key))
        };
        tokio::select! {
            _ = stop.changed() => {
                *stage = "cancelled";
                Err(NotReceiving)
            },
            result=timeout_at(deadline,receive)=>result.map_err(|_|DropError::Timeout)?,
        }
    }
}

async fn read(
    reader: &mut (impl AsyncRead + Unpin),
    state: Expected,
) -> Result<([u8; 22], Option<String>), DropError> {
    let mut header = [0; 16];
    reader.read_exact(&mut header).await?;
    let (n, t) = state.layout(&header).ok_or(INVALID)?;
    let mut prefix = [0; 22];
    reader.read_exact(&mut prefix[..n]).await?;
    if !state.accepts(&prefix[..n]) {
        return Err(INVALID);
    }
    if t == 0 {
        return Ok((prefix, None));
    }
    let mut bytes = vec![0; t];
    reader.read_exact(&mut bytes).await?;
    let text = String::from_utf8(bytes).map_err(|_| INVALID)?;
    if !wire::valid(&text) {
        return Err(INVALID);
    }
    Ok((prefix, Some(text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_omit_error_payloads_and_distinguish_a_failed_write() {
        let error = std::io::Error::other("private detail");
        assert_eq!(failure(&Err(error.into())).as_deref(), Some("Other"));
        assert_eq!(
            failure(&Err(Violation("private detail"))).as_deref(),
            Some("invalid frame")
        );
        assert_eq!(failure(&Ok(false)).as_deref(), Some("unavailable"));
        assert_eq!(failure(&Ok(true)), None);
    }

    #[tokio::test(start_paused = true)]
    async fn notice_window_is_per_peer() {
        let mut times = HashMap::new();
        for _ in 0..5 {
            assert!(rate(&mut times, [1; 32]).is_ok());
        }
        assert!(rate(&mut times, [1; 32]).is_err());
        assert!(rate(&mut times, [2; 32]).is_ok());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(rate(&mut times, [1; 32]).is_ok());
    }

    #[tokio::test]
    async fn reject_truncated_or_unrequested_text() {
        let id = [1; 16];
        let Some(frame) = wire::reply(id, Some("abc")) else {
            unreachable!()
        };
        for n in 0..frame.len() {
            assert!(
                read(&mut &frame[..n], Expected::Reply(id, 3))
                    .await
                    .is_err()
            );
        }
        for state in [
            Expected::Ready,
            Expected::Pull(id),
            Expected::Announce,
            Expected::Reply(id, 2),
            Expected::Reply([2; 16], 3),
        ] {
            assert!(read(&mut frame.as_slice(), state).await.is_err());
        }
        assert!(
            matches!(read(&mut frame.as_slice(),Expected::Reply(id,3)).await,Ok((_,Some(t))) if t=="abc")
        );
    }
}
