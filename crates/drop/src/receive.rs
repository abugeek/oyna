//! The receiving side: who may send, what is shown, and what is saved.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use oyna_core::{
    Access, DROP_NEARBY_SERVER_NAME, DROP_SERVER_NAME, DeviceKind, Feature, FeatureContext,
    PeerVerification, Reach, access, server_config, verify_peer,
};
use oyna_protocol::files::codec::decode_cancel;
use oyna_protocol::files::{DATA_HEADER_LEN, FileSink, RiskKind, classify};
use oyna_protocol::{
    DROP_EARLY_PREVIEW, DROP_SHOWS_MOTION, DROP_SHOWS_PREVIEW, DropMotion, DropNear, FileOffer,
    FileReceiver, FileReply, OutPacket, PacketType, ReplyStatus, TYPE_DROP_MOTION, TYPE_DROP_NEAR,
    TYPE_DROP_PREVIEW, TYPE_DROP_SHOW, TYPE_FILE_CANCEL, TYPE_FILE_DATA, TYPE_FILE_OFFER,
    decode_drop_preview, decode_drop_show, drop_show_reply_packet,
};
use rustls::server::Acceptor;
use tokio::io::{AsyncWrite, ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_rustls::server::TlsStream;
use tokio_rustls::{LazyConfigAcceptor, StartHandshake};

use crate::wire::{PacketReader, close, write};
use crate::{DropDevice, DropError, DropPeer, HANDSHAKE_TIMEOUT, IDLE_TIMEOUT, Key};

/// How long "Everyone nearby" stays open.
pub const NEARBY_WINDOW: Duration = Duration::from_mins(10);
/// How long the person has to answer. No answer means no.
pub const ANSWER_TIME: Duration = Duration::from_mins(1);
/// Transfers at once, one for each sender.
pub const MAX_TRANSFERS: usize = 2;
/// Declines after which a nearby device is refused until the window closes.
pub const MAX_DECLINES: u8 = 5;

/// How long a sender may hold a connection without offering anything.
const GESTURE_TIME: Duration = Duration::from_mins(2);
/// Connections at once, most of which should be over in a moment.
const MAX_CONNECTIONS: usize = 32;
/// `dropMotion` messages passed on a second.
const MOTION_PER_SECOND: u32 = 120;
/// `dropNear` messages on one connection: far more than a finger can make.
const MAX_NEAR: u32 = 64;
/// Taps waiting for one Drop; a person makes one or two.
const CONTROLS: usize = 8;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Who this device takes files from: the "Receiving" row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receiving {
    Off,
    /// My Devices and Saved.
    Known,
    /// Also everyone nearby, for [`NEARBY_WINDOW`]; then back to `Known`.
    Everyone,
}

/// What the app must do for the receiver.
pub trait DropApp: Send + Sync {
    /// Somewhere to save one Drop. The sink must delete its partial file when
    /// it is let go of.
    ///
    /// # Errors
    ///
    /// A message when the place cannot be opened; the Drop is refused.
    fn open_sink(&self) -> Result<Box<dyn FileSink>, String>;

    /// Something happened to the Drop `id`. Must not block.
    fn on_event(&self, id: u64, event: ReceiveEvent);
}

/// One file in an offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferedItem {
    /// A checked file name, never a path.
    pub name: String,
    pub size: u64,
    /// Set when the file could run something; show the usual warning.
    pub risk: Option<RiskKind>,
}

/// What the receiving screen is told, in this order. Each Drop that showed
/// anything ends with exactly one [`Saved`](Self::Saved),
/// [`Open`](Self::Open) or [`Ended`](Self::Ended).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReceiveEvent {
    /// A one-shot request requiring local approval. Claim before executing.
    Action {
        peer: DropPeer,
        code: u8,
    },
    /// The sender started the gesture, or let go of it.
    Near {
        peer: DropPeer,
        near: DropNear,
    },
    /// Where the photo is. Only for drawing.
    Motion(DropMotion),
    /// A small JPEG of the first item.
    Preview(Vec<u8>),
    /// Files are offered. With `ask`, nothing is saved until
    /// [`DropService::answer`]; without it they are already on their way.
    Offer {
        peer: DropPeer,
        items: Vec<OfferedItem>,
        total_bytes: u64,
        ask: bool,
    },
    Progress {
        received: u64,
        total: u64,
    },
    /// Everything arrived, under these names.
    Saved(Vec<String>),
    /// The sender wants its own screen opened here. It always asks, whoever it
    /// is: a screen must never appear by itself.
    Show(DropPeer),
    /// The person said yes to [`Show`](Self::Show): open a normal session
    /// there. The host is where this connection came from, never what the
    /// sender claimed.
    Open {
        host: String,
        port: u16,
    },
    /// It is over and nothing more will come.
    Ended(ReceiveEnd),
}

/// Why a Drop ended without saving everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveEnd {
    /// The sender pulled back or cancelled.
    SenderCancelled,
    /// The person here said no or cancelled.
    Declined,
    /// Nobody answered in time.
    NoAnswer,
    /// The offer could not be taken: too large, no space, busy or a bad name.
    Refused,
    /// The connection or the disk failed.
    Failed,
}

#[derive(Clone, Copy, Debug)]
enum Control {
    Answer(bool),
    Cancel,
}

struct State {
    name: String,
    receiving: bool,
    nearby_until: Option<Instant>,
    /// Declines by nearby key, for the current window.
    declines: HashMap<Key, u8>,
    /// Senders with an offer open or a transfer running.
    busy: HashSet<Key>,
    controls: HashMap<u64, mpsc::Sender<Control>>,
    action: Option<(u64, Key, u8, Instant)>,
}

/// Receives Drops on this device.
pub struct DropService {
    pub(crate) device: DropDevice,
    pub(crate) clipboard: crate::clipboard::Clipboard,
    app: Arc<dyn DropApp>,
    state: Mutex<State>,
    connections: AtomicUsize,
    battery: Mutex<Option<(Instant, u16)>>,
    pub(crate) share: Mutex<crate::share::Share>,
    next_id: AtomicU64,
}

impl std::fmt::Debug for DropService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropService")
            .field("receiving", &self.receiving())
            .finish_non_exhaustive()
    }
}

impl DropService {
    /// Update this device's reading. Never publish it in discovery.
    pub fn set_battery(&self, value: u16) {
        *self.battery.lock().unwrap_or_else(PoisonError::into_inner) =
            crate::valid_battery(value).then(|| (Instant::now(), value));
    }

    /// A receiver that is [`Receiving::Off`] until the app turns it on.
    #[must_use]
    pub fn new(device: DropDevice, app: Arc<dyn DropApp>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                name: device.name.clone(),
                receiving: false,
                nearby_until: None,
                declines: HashMap::new(),
                busy: HashSet::new(),
                controls: HashMap::new(),
                action: None,
            }),
            device,
            app,
            connections: AtomicUsize::new(0),
            battery: Mutex::new(None),
            share: Mutex::default(),
            clipboard: crate::clipboard::Clipboard::default(),
            next_id: AtomicU64::new(1),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Every change below is one step, so a poisoned state is still whole.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes who may send. Choosing `Everyone` again starts a new window.
    pub fn set_receiving(&self, receiving: Receiving) {
        let mut state = self.state();
        state.receiving = receiving != Receiving::Off;
        if !state.receiving {
            state.action = None;
            self.clear_share();
        }
        state.nearby_until =
            (receiving == Receiving::Everyone).then(|| Instant::now() + NEARBY_WINDOW);
        state.declines.clear();
        drop(state);
        if receiving == Receiving::Off {
            self.set_clipboard_active(false);
        }
        tracing::info!(?receiving, "Drop receiving changed");
    }

    #[must_use]
    pub fn receiving(&self) -> Receiving {
        let state = self.state();
        match state.nearby_until {
            _ if !state.receiving => Receiving::Off,
            Some(until) if Instant::now() < until => Receiving::Everyone,
            _ => Receiving::Known,
        }
    }

    /// The person renamed this device.
    pub fn set_name(&self, name: &str) {
        name.clone_into(&mut self.state().name);
    }

    /// The person's answer to an offer that asked. Late answers do nothing.
    pub fn answer(&self, id: u64, accept: bool) {
        self.control(id, Control::Answer(accept));
    }

    /// Stops a Drop at any point and deletes the unfinished file.
    pub fn cancel(&self, id: u64) {
        self.control(id, Control::Cancel);
    }

    fn control(&self, id: u64, control: Control) {
        let sent = self
            .state()
            .controls
            .get(&id)
            .is_some_and(|sender| sender.try_send(control).is_ok());
        if !sent {
            tracing::debug!(id, ?control, "that Drop is over or already has its answer");
        }
    }

    /// Serves a listener of its own, for a phone. Dropping the future stops
    /// everything it started.
    ///
    /// # Errors
    ///
    /// When the listener stops working, as it does after a phone suspends the
    /// app; the app then binds a new one.
    pub async fn listen(self: Arc<Self>, listener: TcpListener) -> std::io::Result<()> {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (stream, from) = accepted?;
                    let service = Arc::clone(&self);
                    connections.spawn(async move {
                        if let Err(error) = service.accept(stream, from).await {
                            tracing::info!(%error, "a Drop connection ended early");
                        }
                    });
                }
                Some(_) = connections.join_next() => {}
            }
        }
    }

    async fn accept(
        self: &Arc<Self>,
        stream: TcpStream,
        from: SocketAddr,
    ) -> Result<(), DropError> {
        let began = Instant::now();
        let clipboard = self.clipboard_session();
        stream.set_nodelay(true)?;
        let _place = self.take_place()?;
        let start = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            LazyConfigAcceptor::new(Acceptor::default(), stream),
        )
        .await
        .map_err(|_| DropError::Timeout)??;
        let nearby = match start.client_hello().server_name() {
            Some(crate::clipboard::NAME) => {
                self.check_open(false)?;
                return self.receive_clipboard(start, from, began, clipboard).await;
            }
            Some(DROP_SERVER_NAME) => false,
            Some(DROP_NEARBY_SERVER_NAME) => true,
            _ => return Err(DropError::Violation("not a Drop connection")),
        };
        self.run(start, nearby, from).await
    }

    /// Serves one connection a computer's own listener recognised as a Drop.
    /// `nearby` says which of the two names it asked for.
    ///
    /// # Errors
    ///
    /// Why the connection ended early. The app was already told what it needs.
    pub async fn serve(
        self: &Arc<Self>,
        start: StartHandshake<TcpStream>,
        nearby: bool,
        from: SocketAddr,
    ) -> Result<(), DropError> {
        let _place = self.take_place()?;
        self.run(start, nearby, from).await
    }

    // ponytail: one shared pool, so a device on the same network could fill it
    // for ten seconds at a time. Count by address if that is ever seen.
    fn take_place(&self) -> Result<impl Drop + '_, DropError> {
        struct Place<'a>(&'a AtomicUsize);
        impl Drop for Place<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
            }
        }
        let taken = self.connections.fetch_add(1, Ordering::AcqRel);
        let place = Place(&self.connections);
        if taken >= MAX_CONNECTIONS {
            return Err(DropError::NotReceiving);
        }
        Ok(place)
    }

    async fn run(
        self: &Arc<Self>,
        start: StartHandshake<TcpStream>,
        nearby: bool,
        from: SocketAddr,
    ) -> Result<(), DropError> {
        self.check_open(nearby)?;
        let peers = if nearby {
            PeerVerification::AnyKeyForPairing
        } else {
            PeerVerification::Trusted(self.device.trust.clone())
        };
        let config = server_config(&self.device.identity, peers.clone())?;
        let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, start.into_stream(config))
            .await
            .map_err(|_| DropError::Timeout)??;
        let key = verify_peer(tls.get_ref().1, &peers)?;
        // Before the hello, so a "Just this once" device is not even told that
        // this one receives.
        self.device.standing(&key, nearby)?;
        if nearby && self.is_blocked(&key) {
            return Err(DropError::NotReceiving);
        }

        let (reader, mut writer) = tokio::io::split(tls);
        let mut reader = PacketReader::new(reader);
        let peer = self.device.read_hello(&mut reader, key, nearby).await?;
        if peer.shows & crate::share::REQUEST != 0 {
            if nearby
                || peer.shows != crate::share::REQUEST
                || peer.kind != Some(DeviceKind::Personal)
            {
                return Err(DropError::NotReceiving);
            }
            return tokio::time::timeout(
                crate::IDLE_TIMEOUT,
                self.serve_share(key, &mut reader, &mut writer),
            )
            .await
            .map_err(|_| DropError::Timeout)?;
        }
        if peer.shows & crate::ACTION_REQUEST != 0 {
            if nearby
                || peer.shows != crate::ACTION_REQUEST
                || peer.kind != Some(DeviceKind::Personal)
            {
                return Err(DropError::NotReceiving);
            }
            return self.action(peer, &mut reader, &mut writer).await;
        }
        if peer.shows & crate::BATTERY_REQUEST != 0 {
            self.check_open(nearby)?;
            if nearby || self.device.standing(&key, false)?.kind != Some(DeviceKind::Personal) {
                return Err(DropError::NotReceiving);
            }
            let value = self
                .battery
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .filter(|(when, _)| when.elapsed() < Duration::from_secs(120))
                .map_or(255, |(_, value)| value);
            write(
                &mut writer,
                &self.device.hello(crate::BATTERY_REQUEST, false, "")?,
            )
            .await?;
            write(
                &mut writer,
                &oyna_protocol::packet(oyna_protocol::TYPE_BATTERY, 0, &value.to_be_bytes()),
            )
            .await?;
            return Ok(());
        }
        let early_preview = peer.kind == Some(DeviceKind::Personal) && !nearby;
        let shows = DROP_SHOWS_MOTION
            | DROP_SHOWS_PREVIEW
            | if early_preview { DROP_EARLY_PREVIEW } else { 0 };
        let name = self.state().name.clone();
        let hello = self.device.hello(shows, nearby, &name)?;
        write(&mut writer, &hello).await?;

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, controls) = mpsc::channel(CONTROLS);
        self.state().controls.insert(id, sender);
        let mut incoming = Incoming {
            service: self,
            id,
            peer,
            nearby,
            reach: reach_of(from.ip()),
            from,
            early_preview,
            shown: false,
            ended: false,
            holds_slot: false,
            previewed: false,
            near_count: 0,
            motion: Motion::new(),
            transfer: None,
            show: None,
        };
        incoming.serve(&mut reader, &mut writer, controls).await
    }

    /// Consume this exact live request once and recheck trust after the local prompt.
    #[must_use]
    pub fn claim_action(&self, id: u64) -> bool {
        let mut state = self.state();
        let Some((pending, key, code, when)) = state.action else {
            return false;
        };
        if pending != id {
            return false;
        }
        state.action = None;
        state.receiving
            && when.elapsed() < crate::ACTION_WINDOW
            && self.device.allows_action(&key, code)
    }

    async fn action<R: tokio::io::AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        &self,
        peer: DropPeer,
        reader: &mut PacketReader<R>,
        writer: &mut W,
    ) -> Result<(), DropError> {
        use oyna_protocol::{TYPE_DEVICE_ACTION, packet};
        write(
            writer,
            &self.device.hello(crate::ACTION_REQUEST, false, "")?,
        )
        .await?;
        let nonce = rand::random::<[u8; 8]>();
        write(writer, &packet(TYPE_DEVICE_ACTION, 0, &nonce)).await?;
        let (kind, data) = tokio::time::timeout(HANDSHAKE_TIMEOUT, reader.next())
            .await
            .map_err(|_| DropError::Timeout)??;
        if kind != TYPE_DEVICE_ACTION || data.len() != 9 || data[..8] != nonce {
            return Err(DropError::Violation("invalid action challenge"));
        }
        let code = data[8];
        if !self.device.allows_action(&peer.key, code) {
            return Err(DropError::NotReceiving);
        }
        let id = rand::random::<u64>() | (1 << 63);
        let (tx, mut rx) = mpsc::channel(1);
        {
            let mut state = self.state();
            if !state.receiving || state.action.is_some() {
                return Err(DropError::NotReceiving);
            }
            state.action = Some((id, peer.key, code, Instant::now()));
            state.controls.insert(id, tx);
        }
        self.app.on_event(id, ReceiveEvent::Action { peer, code });
        let yes = tokio::select! {
            biased;
            _=reader.next()=>false,
            ()=tokio::time::sleep(crate::ACTION_WINDOW)=>false,
            control=rx.recv()=>matches!(control,Some(Control::Answer(true))),
        };
        let claimed = {
            let mut state = self.state();
            state.controls.remove(&id);
            if state.action.is_some_and(|a| a.0 == id) {
                state.action = None;
                false
            } else {
                state.receiving
            }
        };
        let mut reply = nonce.to_vec();
        reply.push(u8::from(yes && claimed));
        write(writer, &packet(TYPE_DEVICE_ACTION, 0, &reply)).await
    }

    fn check_open(&self, nearby: bool) -> Result<(), DropError> {
        match self.receiving() {
            Receiving::Off => Err(DropError::NotReceiving),
            Receiving::Known if nearby => Err(DropError::NotReceiving),
            _ => Ok(()),
        }
    }

    #[cfg(test)]
    pub(crate) fn expire_window_for_test(&self) {
        self.state().nearby_until = Some(Instant::now());
    }

    fn is_blocked(&self, key: &Key) -> bool {
        self.state()
            .declines
            .get(key)
            .is_some_and(|count| *count >= MAX_DECLINES)
    }
}

/// Whether `from` is on the same network. The policy keeps Saved devices and
/// strangers to it.
// ponytail: a network that hands out public addresses reads as "far away",
// which only refuses more. Compare with the interface's own subnet if needed.
pub(crate) fn reach_of(from: IpAddr) -> Reach {
    let near = match from.to_canonical() {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local() || v6.is_loopback(),
    };
    if near { Reach::Lan } else { Reach::Relay }
}

/// Lets at most [`MOTION_PER_SECOND`] messages through, and forgets the rest.
struct Motion {
    since: Instant,
    count: u32,
}

impl Motion {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            count: 0,
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        if now.duration_since(self.since) >= Duration::from_secs(1) {
            *self = Self {
                since: now,
                count: 0,
            };
        }
        self.count += 1;
        self.count <= MOTION_PER_SECOND
    }
}

/// An offer that passed every check, and then the transfer it became.
struct Transfer {
    receiver: FileReceiver,
    sink: Box<dyn FileSink>,
    id: u32,
    /// The raw offer, until it is accepted.
    offer: Option<bytes::Bytes>,
    received: u64,
    total: u64,
    reported: Instant,
}

/// One connection after the hello. Letting go of it, for any reason, deletes a
/// partial file, frees the sender's slot and tells the app it is over.
#[allow(clippy::struct_excessive_bools)] // Independent facts, not one state.
struct Incoming<'a> {
    service: &'a Arc<DropService>,
    id: u64,
    peer: DropPeer,
    nearby: bool,
    reach: Reach,
    from: SocketAddr,
    early_preview: bool,
    /// The app was told about this Drop, so it must be told the end.
    shown: bool,
    ended: bool,
    holds_slot: bool,
    previewed: bool,
    near_count: u32,
    motion: Motion,
    transfer: Option<Transfer>,
    /// The port of a screen the person is being asked about.
    show: Option<u16>,
}

impl Drop for Incoming<'_> {
    fn drop(&mut self) {
        if let Some(mut transfer) = self.transfer.take() {
            transfer.receiver.abort(&mut *transfer.sink);
        }
        {
            let mut state = self.service.state();
            state.controls.remove(&self.id);
            if self.holds_slot {
                state.busy.remove(&self.peer.key);
            }
        }
        self.end(ReceiveEvent::Ended(ReceiveEnd::Failed));
    }
}

/// Whether the connection goes on after a packet.
#[derive(PartialEq, Eq)]
enum Next {
    Continue,
    Finish,
}

impl Incoming<'_> {
    async fn serve(
        &mut self,
        reader: &mut PacketReader<ReadHalf<TlsStream<TcpStream>>>,
        writer: &mut WriteHalf<TlsStream<TcpStream>>,
        mut controls: mpsc::Receiver<Control>,
    ) -> Result<(), DropError> {
        let mut deadline = Instant::now() + GESTURE_TIME;
        loop {
            let waiting = self.is_waiting();
            let next = tokio::select! {
                packet = reader.next() => {
                    if matches!(packet, Err(DropError::Closed)) && self.transfer.is_none() {
                        // A proper goodbye before any offer: they pulled back.
                        self.stop(ReceiveEnd::SenderCancelled);
                        return Ok(());
                    }
                    let (kind, payload) = packet?;
                    let next = self.on_packet(kind, payload, writer).await?;
                    if self.is_receiving() {
                        deadline = Instant::now() + IDLE_TIMEOUT;
                    } else if self.is_waiting() && !waiting {
                        deadline = Instant::now() + ANSWER_TIME;
                    }
                    next
                }
                Some(control) = controls.recv() => {
                    let next = self.on_control(control, writer).await?;
                    if self.is_receiving() {
                        deadline = Instant::now() + IDLE_TIMEOUT;
                    }
                    next
                }
                () = tokio::time::sleep_until(deadline) => {
                    if !waiting {
                        return Err(DropError::Timeout);
                    }
                    self.decline(ReceiveEnd::NoAnswer, writer).await?
                }
            };
            if next == Next::Finish {
                close(reader, writer).await;
                return Ok(());
            }
        }
    }

    /// A question is on the screen and nobody has answered.
    fn is_waiting(&self) -> bool {
        self.show.is_some() || self.transfer.as_ref().is_some_and(|t| t.offer.is_some())
    }

    fn is_receiving(&self) -> bool {
        self.transfer.as_ref().is_some_and(|t| t.offer.is_none())
    }

    fn tell(&mut self, event: ReceiveEvent) {
        self.shown = true;
        self.service.app.on_event(self.id, event);
    }

    fn end(&mut self, event: ReceiveEvent) {
        if self.shown && !self.ended {
            self.ended = true;
            self.service.app.on_event(self.id, event);
        }
    }

    /// What this device allows the sender, asked again each time it matters.
    fn access(&self) -> Access {
        let Ok(standing) = self.service.device.standing(&self.peer.key, self.nearby) else {
            return Access::Never;
        };
        // Blocked too, or a connection opened earlier could go on asking.
        if self.service.check_open(self.nearby).is_err()
            || (self.nearby && self.service.is_blocked(&self.peer.key))
        {
            return Access::Never;
        }
        let allowed = access(
            standing.kind,
            Feature::Drop,
            &FeatureContext {
                reach: self.reach,
                // The gesture itself is made on an unlocked screen, and the
                // policy lets a locked device take a Drop.
                sender_unlocked: true,
                target_locked: false,
            },
            &standing.switches,
        );
        // Nothing arrives through the nearby name without a yes.
        if self.nearby && allowed == Access::Auto {
            return Access::Ask;
        }
        allowed
    }

    async fn on_packet<W: AsyncWrite + Unpin>(
        &mut self,
        kind: u8,
        payload: bytes::Bytes,
        writer: &mut W,
    ) -> Result<Next, DropError> {
        if self.show.is_some() {
            return Err(DropError::Violation("a message after dropShow"));
        }
        match kind {
            TYPE_DROP_NEAR if self.transfer.is_none() => {
                let near = DropNear::decode(&payload)?;
                self.near_count += 1;
                if self.near_count > MAX_NEAR {
                    return Err(DropError::Violation("too many dropNear messages"));
                }
                if self.nearby && matches!(near, DropNear::Here { grid: Some(_), .. }) {
                    return Err(DropError::Violation("a picture from a stranger"));
                }
                let gone = near == DropNear::Gone;
                // A device that may not send must not light up the screen. Its
                // offer still gets a plain answer.
                if self.shown || (!gone && self.access() != Access::Never) {
                    let peer = self.peer.clone();
                    self.tell(ReceiveEvent::Near { peer, near });
                }
            }
            TYPE_DROP_MOTION => {
                let motion = DropMotion::decode(&payload)?;
                if self.motion.allow(Instant::now()) && self.shown {
                    self.tell(ReceiveEvent::Motion(motion));
                }
            }
            TYPE_DROP_PREVIEW => {
                if self.previewed || !(self.early_preview || self.is_receiving()) {
                    return Err(DropError::Violation("a preview before its time"));
                }
                self.previewed = true;
                let jpeg = decode_drop_preview(&payload)?;
                if self.shown {
                    self.tell(ReceiveEvent::Preview(jpeg.to_vec()));
                }
            }
            TYPE_FILE_OFFER if self.transfer.is_none() => {
                return self.on_offer(payload, writer).await;
            }
            // Never from a stranger, whoever this device is open to.
            TYPE_DROP_SHOW if self.transfer.is_none() && !self.nearby => {
                self.show = Some(decode_drop_show(&payload)?);
                if self.access() == Access::Never {
                    return self.refuse(0, ReplyStatus::NoPermission, writer).await;
                }
                if !self.take_slot() {
                    return self.refuse(0, ReplyStatus::Busy, writer).await;
                }
                self.tell(ReceiveEvent::Show(self.peer.clone()));
            }
            TYPE_FILE_DATA if self.is_receiving() => return self.on_data(&payload, writer).await,
            TYPE_FILE_CANCEL => {
                let (id, _reason) = decode_cancel(&payload)?;
                if self.transfer.as_ref().is_some_and(|t| t.id == id) {
                    return Ok(self.stop(ReceiveEnd::SenderCancelled));
                }
            }
            _ => return Err(DropError::Violation("a message out of turn")),
        }
        Ok(Next::Continue)
    }

    async fn on_control<W: AsyncWrite + Unpin>(
        &mut self,
        control: Control,
        writer: &mut W,
    ) -> Result<Next, DropError> {
        match control {
            // A device removed, or a window closed, while the sheet was up.
            Control::Answer(true) if self.is_waiting() && self.access() == Access::Never => {
                self.decline(ReceiveEnd::Refused, writer).await
            }
            Control::Answer(true) if self.is_waiting() => self.start(writer).await,
            Control::Answer(false) | Control::Cancel if self.is_waiting() => {
                self.decline(ReceiveEnd::Declined, writer).await
            }
            Control::Answer(_) => Ok(Next::Continue),
            Control::Cancel => {
                if let Some(transfer) = &self.transfer {
                    let packet = OutPacket {
                        kind: PacketType::FileCancel,
                        payload: oyna_protocol::files::codec::cancel_payload(
                            transfer.id,
                            oyna_protocol::CancelReason::User,
                        ),
                    };
                    write(writer, &packet.frame()).await?;
                }
                Ok(self.stop(ReceiveEnd::Declined))
            }
        }
    }

    async fn on_offer<W: AsyncWrite + Unpin>(
        &mut self,
        payload: bytes::Bytes,
        writer: &mut W,
    ) -> Result<Next, DropError> {
        let id = oyna_protocol::files::codec::peek_transfer_id(&payload).unwrap_or(0);
        let allowed = self.access();
        if allowed == Access::Never {
            return self.refuse(id, ReplyStatus::NoPermission, writer).await;
        }
        if !self.take_slot() {
            return self.refuse(id, ReplyStatus::Busy, writer).await;
        }
        let sink = match self.service.app.open_sink() {
            Ok(sink) => sink,
            Err(error) => {
                tracing::warn!(%error, "nowhere to save a Drop");
                return self.refuse(id, ReplyStatus::Declined, writer).await;
            }
        };
        let receiver = FileReceiver::with_defaults();
        let offer = match receiver.check_offer(&payload, &*sink) {
            Ok(offer) => offer,
            Err(refusal) => {
                write(writer, &refusal.frame()).await?;
                return Ok(self.stop(ReceiveEnd::Refused));
            }
        };
        let items = items_of(&offer);
        self.transfer = Some(Transfer {
            receiver,
            sink,
            id: offer.transfer_id,
            offer: Some(payload),
            received: 0,
            total: offer.total_bytes,
            reported: Instant::now(),
        });
        let ask = allowed == Access::Ask;
        tracing::info!(
            transfer = offer.transfer_id,
            files = offer.file_count,
            bytes = offer.total_bytes,
            ask,
            "a Drop was offered"
        );
        self.tell(ReceiveEvent::Offer {
            peer: self.peer.clone(),
            items,
            total_bytes: offer.total_bytes,
            ask,
        });
        if ask {
            return Ok(Next::Continue);
        }
        self.start(writer).await
    }

    /// Accepts the offer, or the screen, that is waiting.
    async fn start<W: AsyncWrite + Unpin>(&mut self, writer: &mut W) -> Result<Next, DropError> {
        if let Some(port) = self.show.take() {
            write(writer, &drop_show_reply_packet(ReplyStatus::Accepted)).await?;
            let host = host_of(self.from);
            self.end(ReceiveEvent::Open { host, port });
            return Ok(Next::Finish);
        }
        let Some(offer) = self.transfer.as_mut().and_then(|t| t.offer.take()) else {
            return Ok(Next::Continue);
        };
        self.feed(TYPE_FILE_OFFER, &offer, writer).await
    }

    async fn on_data<W: AsyncWrite + Unpin>(
        &mut self,
        payload: &[u8],
        writer: &mut W,
    ) -> Result<Next, DropError> {
        let next = self.feed(TYPE_FILE_DATA, payload, writer).await?;
        if let (Next::Continue, Some(transfer)) = (&next, &mut self.transfer) {
            transfer.received += payload.len().saturating_sub(DATA_HEADER_LEN) as u64;
            if transfer.reported.elapsed() >= PROGRESS_INTERVAL {
                transfer.reported = Instant::now();
                let event = ReceiveEvent::Progress {
                    received: transfer.received,
                    total: transfer.total,
                };
                self.tell(event);
            }
        }
        Ok(next)
    }

    /// Runs one packet through the file rules and sends what they answer.
    async fn feed<W: AsyncWrite + Unpin>(
        &mut self,
        kind: u8,
        payload: &[u8],
        writer: &mut W,
    ) -> Result<Next, DropError> {
        let Some(transfer) = &mut self.transfer else {
            return Ok(Next::Continue);
        };
        let answers = transfer
            .receiver
            .on_packet(kind, payload, &mut *transfer.sink);
        // The files are on disk now, whatever happens to the answer.
        if answers.iter().any(|a| a.kind == PacketType::FileDone) {
            let names = transfer.receiver.saved_names().to_vec();
            self.end(ReceiveEvent::Saved(names));
        }
        for answer in &answers {
            write(writer, &answer.frame()).await?;
        }
        if self.ended {
            return Ok(Next::Finish);
        }
        // A cancel here is the receiver's own: a broken rule or a full disk.
        // Any reply but "accepted" means the offer no longer fits.
        let running = self
            .transfer
            .as_ref()
            .is_some_and(|t| t.receiver.is_receiving());
        if !running {
            return Ok(self.stop(ReceiveEnd::Failed));
        }
        Ok(Next::Continue)
    }

    async fn decline<W: AsyncWrite + Unpin>(
        &mut self,
        why: ReceiveEnd,
        writer: &mut W,
    ) -> Result<Next, DropError> {
        if self.nearby {
            let mut state = self.service.state();
            let count = state.declines.entry(self.peer.key).or_insert(0);
            *count = count.saturating_add(1);
        }
        let id = self.transfer.as_ref().map_or(0, |t| t.id);
        self.stop(why);
        self.refuse(id, ReplyStatus::Declined, writer).await
    }

    async fn refuse<W: AsyncWrite + Unpin>(
        &mut self,
        transfer_id: u32,
        status: ReplyStatus,
        writer: &mut W,
    ) -> Result<Next, DropError> {
        tracing::info!(transfer = transfer_id, ?status, "a Drop was refused");
        let next = self.stop(ReceiveEnd::Refused);
        if self.show.take().is_some() {
            write(writer, &drop_show_reply_packet(status)).await?;
            return Ok(next);
        }
        let reply = OutPacket {
            kind: PacketType::FileReply,
            payload: FileReply {
                transfer_id,
                status: status.wire_id(),
                credit: 0,
            }
            .encode(),
        };
        write(writer, &reply.frame()).await?;
        Ok(next)
    }

    /// Ends the Drop on this screen and deletes the unfinished file at once.
    fn stop(&mut self, why: ReceiveEnd) -> Next {
        if let Some(mut transfer) = self.transfer.take() {
            transfer.receiver.abort(&mut *transfer.sink);
        }
        self.end(ReceiveEvent::Ended(why));
        Next::Finish
    }

    fn take_slot(&mut self) -> bool {
        let mut state = self.service.state();
        if state.busy.len() >= MAX_TRANSFERS || !state.busy.insert(self.peer.key) {
            return false;
        }
        self.holds_slot = true;
        true
    }
}

/// The address to connect back to, with the network it is on when that matters.
fn host_of(from: SocketAddr) -> String {
    match from {
        SocketAddr::V6(v6) if v6.scope_id() != 0 && v6.ip().to_ipv4_mapped().is_none() => {
            format!("{}%{}", v6.ip(), v6.scope_id())
        }
        _ => from.ip().to_canonical().to_string(),
    }
}

fn items_of(offer: &FileOffer) -> Vec<OfferedItem> {
    offer
        .files
        .iter()
        .map(|file| OfferedItem {
            name: file.name.clone(),
            size: file.size,
            risk: classify(&file.name),
        })
        .collect()
}
