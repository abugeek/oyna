//! One clipboard offer or fetch per trusted TLS connection.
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
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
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
    epoch: u64,
}

pub trait NoticeListener: Send + Sync {
    fn notices_changed(&self);
}

pub struct ClipboardNotice {
    pub key: Key,
    pub size: u32,
    pub age_ms: u64,
    pub left_ms: u64,
}

impl std::fmt::Debug for ClipboardNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClipboardNotice")
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Notice {
    key: Key,
    id: Id,
    len: usize,
    expires: Instant,
    epoch: u64,
}
#[derive(Default)]
struct State {
    listener: Option<Arc<dyn Listener>>,
    active: Option<watch::Sender<()>>,
    peers: HashMap<Key, SocketAddr>,
    unsupported: HashMap<Key, Instant>,
    mobile: Option<Arc<dyn NoticeListener>>,
    notices: VecDeque<Notice>,
    monitor: Option<tokio::task::AbortHandle>,
    granted: HashSet<Key>,
    runtime: Option<tokio::runtime::Handle>,
    item: Option<(Item, String)>,
    expiry: Option<tokio::task::AbortHandle>,
    pulls: HashSet<Key>,
    pending: HashMap<Key, (Grant, bool)>,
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
    fn insert_notice(&mut self, notice: Notice) -> bool {
        if self
            .notices
            .iter()
            .any(|n| n.key == notice.key && n.id == notice.id)
        {
            return false;
        }
        self.notices.retain(|n| n.key != notice.key);
        self.notices.push_front(notice);
        self.notices.truncate(20);
        true
    }

    fn forget(&mut self) {
        self.item = None;
        self.granted.clear();
        self.runtime = None;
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
        let mut s = self.clips();
        s.listener = Some(listener);
        s.mobile = None;
    }

    pub fn start_mobile_clipboard(
        &self,
        listener: Arc<dyn Listener>,
        notices: Arc<dyn NoticeListener>,
    ) {
        self.start_clipboard(listener);
        self.clips().mobile = Some(notices);
    }

    pub fn set_clipboard_active(&self, active: bool) {
        let mut s = self.clips();
        let active = active && self.receiving() != Receiving::Off;
        if active && s.listener.is_some() {
            s.active.get_or_insert_with(|| watch::channel(()).0);
        } else {
            s.active = None;
            s.forget();
            if let Some(task) = s.monitor.take() {
                task.abort();
            }
            if !s.notices.is_empty() {
                s.notices.clear();
                let callback = s.mobile.clone();
                drop(s);
                if let Some(callback) = callback {
                    callback.notices_changed();
                }
            }
        }
    }

    pub fn set_clipboard_peers(
        self: &Arc<Self>,
        peers: impl IntoIterator<Item = (Key, SocketAddr)>,
    ) {
        let peers: HashMap<_, _> = peers.into_iter().collect();
        let mut s = self.clips();
        let old = std::mem::replace(&mut s.peers, peers);
        let State {
            peers,
            unsupported,
            pending,
            notices,
            ..
        } = &mut *s;
        unsupported.retain(|key, _| peers.get(key) == old.get(key));
        pending.retain(|key, (g, _)| peers.get(key) == Some(&g.addr));
        let before = notices.len();
        notices.retain(|n| peers.contains_key(&n.key));
        let changed = before != notices.len();
        if s.item.is_some() {
            let changed_peers: Vec<_> = s
                .peers
                .iter()
                .filter_map(|(&key, &addr)| (old.get(&key) != Some(&addr)).then_some((key, addr)))
                .collect();
            for (key, addr) in changed_peers {
                self.queue(&mut s, key, addr, true);
            }
        }
        let callback = s.mobile.clone();
        drop(s);
        if changed && let Some(callback) = callback {
            callback.notices_changed();
        }
    }

    fn queue(self: &Arc<Self>, s: &mut State, key: Key, addr: SocketAddr, late: bool) {
        let (Some((item, _)), Some(active), Some(listener), Some(rt)) =
            (&s.item, &s.active, &s.listener, &s.runtime)
        else {
            return;
        };
        if s.unsupported.contains_key(&key) {
            tracing::info!("clipboard offer skipped: unsupported listener cooldown");
            return;
        }
        if reach_of(addr.ip()) != Reach::Lan
            || !self.device.universal_clipboard(&key).unwrap_or(false)
        {
            tracing::info!("clipboard offer skipped: reach or policy");
            return;
        }
        let start = if late { Instant::now() } else { item.copied };
        s.pending.insert(
            key,
            (
                Grant {
                    key,
                    addr,
                    epoch: item.epoch,
                    cancelled: active.subscribe(),
                    listener: listener.clone(),
                    deadline: (start + TIME).min(item.copied + LIFE),
                },
                late,
            ),
        );
        if s.running.insert(key) {
            let service = self.clone();
            rt.spawn(async move { service.send_pending(key).await });
        }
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
        let Some(text) = text.filter(|t| wire::valid(t) && s.active.is_some()) else {
            return;
        };
        // Native discovery callbacks can run on threads outside Tokio.
        s.runtime = Some(tokio::runtime::Handle::current());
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
                epoch,
            },
            text,
        ));
        s.unsupported
            .retain(|_, since| since.elapsed() < UNSUPPORTED);
        if s.peers.is_empty() {
            tracing::info!("clipboard offer skipped: no peers");
        }
        for (key, addr) in s.peers.clone() {
            self.queue(&mut s, key, addr, false);
        }
        let weak = Arc::downgrade(self);
        s.expiry = Some(
            tokio::spawn(async move {
                tokio::time::sleep_until(copied + LIFE).await;
                if let Some(service) = weak.upgrade() {
                    let mut s = service.clips();
                    if s.item.as_ref().is_some_and(|(item, _)| item.id == id) {
                        s.forget();
                    }
                }
            })
            .abort_handle(),
        );
    }

    async fn send_pending(&self, key: Key) {
        loop {
            let ((g, late), item) = {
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
                result = timeout_at(g.deadline, self.offer(&g, &item, late, &mut stage)) =>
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

    async fn connect_clipboard(
        &self,
        g: &Grant,
        stage: &mut &'static str,
    ) -> Result<(tokio_rustls::client::TlsStream<TcpStream>, u8), DropError> {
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
        Ok((tls, mode[0]))
    }

    async fn offer(
        &self,
        g: &Grant,
        item: &Item,
        late: bool,
        stage: &mut &'static str,
    ) -> Result<bool, DropError> {
        self.check(g)?;
        if late && !self.current(item, g) {
            return Err(NotReceiving);
        }
        let (tls, mode) = self.connect_clipboard(g, stage).await?;
        self.announce(tls, mode, g, item, late, stage).await
    }

    async fn announce(
        &self,
        mut tls: impl AsyncRead + AsyncWrite + Unpin,
        mode: u8,
        g: &Grant,
        item: &Item,
        late: bool,
        stage: &mut &'static str,
    ) -> Result<bool, DropError> {
        *stage = "mode or stale copy";
        if (late && mode != 0) || !self.current(item, g) {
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
        if mode == 0 {
            self.check(g)?;
            let mut s = self.clips();
            if s.item.as_ref().is_some_and(|(i, _)| i.id == item.id) {
                s.granted.insert(g.key);
            }
            return Ok(true);
        }
        *stage = "await pull";
        read(&mut tls, Expected::Pull(item.id)).await?;
        *stage = "pull slot";
        let _slot = self.pull_slot(g.key)?;
        *stage = "policy";
        self.check(g)?;
        *stage = "validate copy";
        let current = self.current(item, g);
        let reply = self.reply(item.id, current)?;
        *stage = "policy";
        self.check(g)?;
        *stage = "reply";
        write(&mut tls, &reply).await?;
        Ok(current)
    }

    fn reply(&self, id: Id, current: bool) -> Result<Vec<u8>, DropError> {
        let s = self.clips();
        let text = s
            .item
            .as_ref()
            .filter(|(i, _)| current && i.id == id && i.copied.elapsed() < LIFE)
            .map(|(_, t)| t.as_str());
        wire::reply(id, text).ok_or(INVALID)
    }

    fn remember(
        self: &Arc<Self>,
        notice: Notice,
        g: &Grant,
        callback: &dyn NoticeListener,
    ) -> Result<(), DropError> {
        self.check(g)?;
        let mut s = self.clips();
        if g.cancelled.has_changed().is_err() {
            return Err(NotReceiving);
        }
        if !s.insert_notice(notice) {
            return Ok(());
        }
        if let Some(task) = s.monitor.take() {
            task.abort();
        }
        let weak = Arc::downgrade(self);
        // Trust changes can originate outside Drop. Check while notices are visible.
        s.monitor = Some(
            tokio::spawn(async move {
                loop {
                    let wake = {
                        let Some(service) = weak.upgrade() else {
                            return;
                        };
                        service.prune(None);
                        let s = service.clips();
                        let Some(next) = s.notices.iter().map(|n| n.expires).min() else {
                            return;
                        };
                        next.min(Instant::now() + Duration::from_secs(1))
                    };
                    tokio::time::sleep_until(wake).await;
                }
            })
            .abort_handle(),
        );
        drop(s);
        callback.notices_changed();
        Ok(())
    }

    fn prune(&self, gone: Option<Notice>) {
        let mut s = self.clips();
        let before = s.notices.len();
        if before == 0 {
            return;
        }
        let epoch = self.device.lock_trust().ok().map(|t| t.clipboard_epoch());
        s.notices.retain(|n| {
            Some(*n) != gone
                && Instant::now() < n.expires
                && Some(n.epoch) == epoch
                && self.device.universal_clipboard(&n.key).unwrap_or(false)
        });
        if before != s.notices.len() {
            let callback = s.mobile.clone();
            drop(s);
            if let Some(callback) = callback {
                callback.notices_changed();
            }
        }
    }

    pub fn clipboard_notices(&self) -> Vec<ClipboardNotice> {
        self.prune(None);
        let s = self.clips();
        let now = Instant::now();
        s.notices
            .iter()
            .filter_map(|n| {
                let left = n.expires.checked_duration_since(now)?;
                Some(ClipboardNotice {
                    key: n.key,
                    size: n.len as u32,
                    age_ms: LIFE.saturating_sub(left).as_millis() as u64,
                    left_ms: left.as_millis() as u64,
                })
            })
            .collect()
    }

    pub async fn paste_clipboard(&self, key: Key) -> bool {
        let deadline = Instant::now() + TIME;
        let Ok(_slot) = self.pull_slot(key) else {
            return false;
        };
        self.prune(None);
        let Some((notice, g)) = self.paste_request(key, deadline) else {
            return false;
        };
        let mut stop = g.cancelled.clone();
        let fetch = async {
            self.check(&g)?;
            let token = g.listener.local().0;
            let mut stage = "paste";
            let (tls, _) = self.connect_clipboard(&g, &mut stage).await?;
            self.fetch(tls, &g, notice, token).await
        };
        tokio::select! {
            _ = stop.changed()=>false,
            result = timeout_at(g.deadline,fetch)=>matches!(result,Ok(Ok(true))),
        }
    }

    fn paste_request(&self, key: Key, deadline: Instant) -> Option<(Notice, Grant)> {
        let s = self.clips();
        let notice = *s.notices.iter().find(|n| n.key == key)?;
        Some((
            notice,
            Grant {
                key,
                addr: *s.peers.get(&key)?,
                epoch: notice.epoch,
                cancelled: s.active.as_ref()?.subscribe(),
                listener: s.listener.clone()?,
                deadline: deadline.min(notice.expires),
            },
        ))
    }

    async fn fetch(
        &self,
        mut tls: impl AsyncRead + AsyncWrite + Unpin,
        g: &Grant,
        notice: Notice,
        token: u64,
    ) -> Result<bool, DropError> {
        self.check(g)?;
        if !self.clips().notices.contains(&notice) {
            return Err(NotReceiving);
        }
        write(&mut tls, &wire::pull(notice.id).ok_or(INVALID)?).await?;
        let (_, Some(text)) = read(&mut tls, Expected::Reply(notice.id, notice.len)).await? else {
            self.prune(Some(notice));
            return Ok(false);
        };
        if g.listener.local().0 != token || !self.clips().notices.contains(&notice) {
            return Err(NotReceiving);
        }
        self.check(g)?;
        Ok(g.listener.write(text, token, g.key))
    }

    pub(crate) async fn receive_clipboard(
        self: &Arc<Self>,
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
        self: &Arc<Self>,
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
        let tls = timeout_at(deadline, start.into_stream(config))
            .await
            .map_err(|_| DropError::Timeout)??;
        *stage = "verify";
        let key = verify_peer(tls.get_ref().1, &peers)?;
        *stage = "inactive";
        let mut stop = session.ok_or(NotReceiving)?;
        let cancelled = stop.clone();
        let listener = self.clips().listener.clone().ok_or(NotReceiving)?;
        let g = Grant {
            key,
            addr,
            epoch,
            cancelled,
            listener,
            deadline,
        };
        let receive = self.exchange(tls, g, stage);
        tokio::select! {
            _ = stop.changed() => {
                *stage = "cancelled";
                Err(NotReceiving)
            },
            result=timeout_at(deadline,receive)=>result.map_err(|_|DropError::Timeout)?,
        }
    }

    async fn exchange(
        self: &Arc<Self>,
        mut tls: impl AsyncRead + AsyncWrite + Unpin,
        g: Grant,
        stage: &mut &'static str,
    ) -> Result<bool, DropError> {
        let key = g.key;
        let epoch = g.epoch;
        *stage = "policy";
        self.check(&g)?;
        let mobile = self.clips().mobile.clone();
        let mode = u8::from(mobile.is_none());
        let local = mobile.is_none().then(|| g.listener.local());
        self.check(&g)?;
        *stage = "ready";
        write(&mut tls, &wire::ready(mode)).await?;
        *stage = "await announcement or pull";
        let (prefix, n, _) = read_prefix(&mut tls, Expected::AnnounceOrPull).await?;
        self.check(&g)?;
        rate(&mut self.clips().received, key)?;
        if n == 16 {
            let id = prefix[..n].try_into().map_err(|_| INVALID)?;
            let _slot = self.pull_slot(key)?;
            let item = {
                let s = self.clips();
                s.item
                    .as_ref()
                    .map(|(i, _)| *i)
                    .filter(|i| i.id == id && i.epoch == epoch && s.granted.contains(&key))
            };
            let current = item.is_some_and(|i| self.current(&i, &g));
            let reply = self.reply(id, current)?;
            self.check(&g)?;
            write(&mut tls, &reply).await?;
            return Ok(current);
        }
        let (id, n, life) = wire::announcement(&prefix).ok_or(INVALID)?;
        let expires = Instant::now() + Duration::from_secs(life.into());
        if let Some(callback) = mobile {
            self.remember(
                Notice {
                    key,
                    id,
                    len: n,
                    expires,
                    epoch,
                },
                &g,
                callback.as_ref(),
            )?;
            return Ok(true);
        }
        *stage = "busy";
        let _busy = self.clipboard.busy.try_lock().map_err(|_| NotReceiving)?;
        let (token, age) = local.ok_or(NotReceiving)?;
        let unchanged = || matches!(g.listener.local(),(now,Some(ms)) if now==token && ms>=3000);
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
    }
}

async fn read_prefix(
    reader: &mut (impl AsyncRead + Unpin),
    state: Expected,
) -> Result<([u8; 22], usize, usize), DropError> {
    let mut header = [0; 16];
    reader.read_exact(&mut header).await?;
    let (n, t) = state.layout(&header).ok_or(INVALID)?;
    let mut prefix = [0; 22];
    reader.read_exact(&mut prefix[..n]).await?;
    if !state.accepts(&prefix[..n]) {
        return Err(INVALID);
    }
    Ok((prefix, n, t))
}

async fn read(
    reader: &mut (impl AsyncRead + Unpin),
    state: Expected,
) -> Result<([u8; 22], Option<String>), DropError> {
    let (prefix, _, t) = read_prefix(reader, state).await?;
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
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    use tokio::io::duplex;

    #[derive(Default)]
    struct Board {
        token: AtomicU64,
        changes: AtomicU64,
        writes: AtomicU64,
    }
    impl Listener for Board {
        fn local(&self) -> (u64, Option<u64>) {
            (self.token.load(SeqCst), Some(0))
        }
        fn write(&self, _: String, _: u64, _: Key) -> bool {
            self.writes.fetch_add(1, SeqCst);
            true
        }
    }
    impl NoticeListener for Board {
        fn notices_changed(&self) {
            self.changes.fetch_add(1, SeqCst);
        }
    }
    fn grant(service: &DropService, key: Key) -> Grant {
        Grant {
            key,
            addr: "127.0.0.1:1234".parse().unwrap(),
            epoch: service.device.lock_trust().unwrap().clipboard_epoch(),
            cancelled: service.clipboard_session().unwrap(),
            listener: service.clips().listener.clone().unwrap(),
            deadline: Instant::now() + TIME,
        }
    }

    #[test]
    fn bounded_notices() {
        let mut s = State::default();
        let expires = Instant::now() + LIFE;
        for i in 1..=21 {
            let notice = Notice {
                key: [i; 32],
                id: [i; 16],
                len: 1,
                expires,
                epoch: 0,
            };
            assert!(s.insert_notice(notice));
            assert!(!s.insert_notice(Notice {
                expires: expires + TIME,
                ..notice
            }));
        }
        assert_eq!(s.notices.len(), 20);
        assert!(s.notices[0].key == [21; 32] && s.notices[19].key == [2; 32]);
        assert_eq!(s.notices[0].expires, expires);
        assert!(s.insert_notice(Notice {
            id: [42; 16],
            ..s.notices[19]
        }));
        assert_eq!(s.notices.iter().filter(|n| n.key == [2; 32]).count(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn mobile_notice_and_fetch() {
        let (s, _dir, key, _) = crate::tests::clipboard_fixture();
        let board = Arc::new(Board::default());
        s.start_mobile_clipboard(board.clone(), board.clone());
        s.set_clipboard_active(true);
        let g = grant(&s, key);
        s.set_clipboard_peers([(key, g.addr)]);
        let id = [1; 16];
        let (mut client, server) = duplex(128);
        write(&mut client, &wire::announce(id, 1, 2).unwrap())
            .await
            .unwrap();
        let mut stage = "";
        assert!(s.exchange(server, g, &mut stage).await.unwrap());
        assert_eq!(read(&mut client, Expected::Ready).await.unwrap().0[0], 0);
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(board.writes.load(SeqCst), 0);
        assert_eq!(s.clipboard_notices().len(), 1);
        let (notice, g) = s.paste_request(key, Instant::now() + TIME).unwrap();
        for changed in [true, false] {
            let (client, mut server) = duplex(128);
            let token = board.local().0;
            let (result, ()) = tokio::join!(s.fetch(client, &g, notice, token), async {
                read(&mut server, Expected::Pull(id)).await.unwrap();
                if changed {
                    board.token.fetch_add(1, SeqCst);
                }
                write(&mut server, &wire::reply(id, Some("a")).unwrap())
                    .await
                    .unwrap();
            });
            assert_eq!(result.is_ok_and(|v| v), !changed);
        }
        assert_eq!(board.writes.load(SeqCst), 1);
        tokio::time::advance(TIME).await;
        tokio::task::yield_now().await;
        assert_eq!(board.changes.load(SeqCst), 2);
        assert!(s.clipboard_notices().is_empty());
        assert!(s.fetch(duplex(128).0, &g, notice, 1).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn mobile_cancellation_and_policy() {
        let (s, _dir, key, _) = crate::tests::clipboard_fixture();
        let board = Arc::new(Board::default());
        s.start_mobile_clipboard(board.clone(), board.clone());
        for case in ["gone", "loss", "switch", "lock", "off"] {
            s.set_clipboard_active(true);
            let g = grant(&s, key);
            let n = Notice {
                key,
                id: [1; 16],
                len: 1,
                expires: Instant::now() + LIFE,
                epoch: g.epoch,
            };
            s.set_clipboard_peers([(key, g.addr)]);
            s.remember(n, &g, board.as_ref()).unwrap();
            assert_eq!(s.clipboard_notices().len(), 1);
            let slot = s.pull_slot(key).unwrap();
            assert!(!s.paste_clipboard(key).await);
            drop(slot);
            let (client, mut server) = duplex(128);
            let (result, ()) = tokio::join!(s.fetch(client, &g, n, 0), async {
                read(&mut server, Expected::Pull(n.id)).await.unwrap();
                match case {
                    "loss" => s.set_clipboard_peers([]),
                    "switch" => {
                        for on in [false, true] {
                            s.device.set_universal_clipboard(&key, on).unwrap();
                        }
                        assert!(s.check(&g).is_err());
                    }
                    "lock" => s.set_clipboard_active(false),
                    "off" => s.set_receiving(Receiving::Off),
                    _ => (),
                }
                write(
                    &mut server,
                    &wire::reply(n.id, (case != "gone").then_some("a")).unwrap(),
                )
                .await
                .unwrap();
            });
            assert!(!result.is_ok_and(|b| b));
            assert!(s.clipboard_notices().is_empty(), "{case}");
        }
        assert_eq!(board.changes.load(SeqCst), 10);
        assert_eq!(board.writes.load(SeqCst), 0);
    }

    #[tokio::test]
    async fn notice_rechecks_device_removal() {
        let (s, _dir, key, _) = crate::tests::clipboard_fixture();
        let board = Arc::new(Board::default());
        s.start_mobile_clipboard(board.clone(), board.clone());
        s.set_clipboard_active(true);
        let g = grant(&s, key);
        let n = Notice {
            key,
            id: [1; 16],
            len: 1,
            expires: Instant::now() + LIFE,
            epoch: g.epoch,
        };
        s.remember(n, &g, board.as_ref()).unwrap();
        s.device
            .lock_trust()
            .unwrap()
            .revoke(&key, &s.device.identity, 3)
            .unwrap();
        assert!(s.clipboard_notices().is_empty());
        assert_eq!(board.changes.load(SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn late_discovery_is_only_queued_on_change() {
        let (s, _dir, key, _) = crate::tests::clipboard_fixture();
        s.start_clipboard(Arc::new(Board::default()));
        s.set_clipboard_active(true);
        s.clipboard_copied(Some("a".into()), 0);
        let addr = grant(&s, key).addr;
        let peers = [(key, addr)];
        let service = s.clone();
        std::thread::spawn(move || service.set_clipboard_peers(peers))
            .join()
            .unwrap();
        s.set_clipboard_peers([]);
        tokio::time::advance(TIME + TIME).await;
        s.set_clipboard_peers(peers);
        let (g, late) = s.clips().pending.remove(&key).unwrap();
        assert!(late && g.deadline > Instant::now());
        s.set_clipboard_peers(peers);
        assert!(s.clips().pending.is_empty());
        s.set_clipboard_peers([]);
        s.set_clipboard_peers(peers);
        assert!(s.clips().pending.remove(&key).is_some());
        s.set_clipboard_peers([(key, "127.0.0.1:9999".parse().unwrap())]);
        assert!(s.clips().pending.remove(&key).is_some());
        s.set_clipboard_active(false);
        assert!(s.clips().item.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn mobile_grants() {
        let (s, _dir, key, other) = crate::tests::clipboard_fixture();
        let board = Arc::new(Board::default());
        s.start_clipboard(board.clone());
        s.set_clipboard_active(true);
        s.clipboard_copied(Some("a".into()), 0);
        let item = s.clips().item.as_ref().unwrap().0;
        let id = item.id;
        let pull = |key, id| {
            let service = &s;
            async move {
                let (mut client, server) = duplex(128);
                write(&mut client, &wire::pull(id).unwrap()).await.unwrap();
                let mut stage = "";
                service
                    .exchange(server, grant(service, key), &mut stage)
                    .await
                    .unwrap();
                assert_eq!(read(&mut client, Expected::Ready).await.unwrap().0[0], 1);
                read(&mut client, Expected::Reply(id, 1))
                    .await
                    .unwrap()
                    .1
                    .is_some()
            }
        };
        assert!(!pull(key, id).await);
        tokio::time::advance(TIME + TIME).await;
        for mode in [1, 0] {
            let (mut client, server) = duplex(128);
            let mut stage = "";
            tokio::io::AsyncWriteExt::shutdown(&mut client)
                .await
                .unwrap();
            let result = s
                .announce(server, mode, &grant(&s, key), &item, true, &mut stage)
                .await;
            if mode == 1 {
                assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
            } else {
                assert!(result.unwrap());
                let (data, _) = read(&mut client, Expected::Announce).await.unwrap();
                assert_eq!(wire::announcement(&data).unwrap().2, 114);
                assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
            }
        }
        assert!(pull(key, id).await);
        assert!(!pull(other, id).await);
        assert!(!pull(key, [9; 16]).await);
        board.token.store(1, SeqCst);
        assert!(!pull(key, id).await);
        board.token.store(0, SeqCst);
        for on in [false, true] {
            s.device.set_universal_clipboard(&key, on).unwrap();
        }
        assert!(!pull(key, id).await);
        s.clipboard_copied(Some("b".into()), 0);
        assert!(s.clips().granted.is_empty());
        assert!(!pull(key, id).await);
        let next = s.clips().item.as_ref().unwrap().0;
        s.clips().granted.insert(key);
        tokio::time::advance(LIFE).await;
        assert!(!pull(key, next.id).await);
        tokio::task::yield_now().await;
        assert!(s.clips().item.is_none());
    }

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
            Expected::AnnounceOrPull,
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
