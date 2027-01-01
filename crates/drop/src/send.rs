//! The sending side of one Drop.

use std::io::Read;

use oyna_core::{DeviceKind, PeerVerification, client_config, drop_server_name, verify_peer};
use oyna_protocol::files::sender::{FileSender, SendFile, SendLimits, SendPlanError, SenderEvent};
use oyna_protocol::files::{
    CancelReason, DEFAULT_CHUNK_BYTES, DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_FILES,
    DEFAULT_MAX_TRANSFER_BYTES, DoneStatus, ReplyStatus,
};
use oyna_protocol::{
    DROP_EARLY_PREVIEW, DROP_SHOWS_MOTION, DROP_SHOWS_PREVIEW, DropMotion, DropNear,
    TYPE_DROP_SHOW_REPLY, decode_drop_show_reply, drop_preview_packet, drop_show_packet,
};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::net::{TcpStream, ToSocketAddrs};
use tokio::sync::mpsc;
use tokio::time::{Duration, Instant};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::receive::ANSWER_TIME;
use crate::wire::{PacketReader, close, write};
use crate::{DropDevice, DropError, DropPeer, HANDSHAKE_TIMEOUT, IDLE_TIMEOUT, Key};

/// The other side's answer time, and a little for the network.
const ANSWER_WAIT: Duration = Duration::from_secs(ANSWER_TIME.as_secs() + 5);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Whom the person picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// This exact trusted device. Anyone else at that address is refused, so a
    /// device that copies another's rotating id gets nothing.
    Trusted(Key),
    /// A stranger who opened up to everyone nearby. Show the emblem of the key
    /// in [`SendEvent::Connected`].
    Nearby,
}

/// One file to send.
pub struct DropSource {
    pub name: String,
    pub size: u64,
    pub bytes: Box<dyn Read + Send>,
}

impl std::fmt::Debug for DropSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DropSource")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// What the person's hand is doing.
#[derive(Debug)]
pub enum SendCommand {
    Near(DropNear),
    Motion(DropMotion),
    /// A small JPEG. It is held back until the other person says yes, except
    /// between My Devices.
    Preview(Vec<u8>),
    /// The flick: offer these.
    Files(Vec<DropSource>),
    /// Ask to open this device's own screen there, served on this port. Only
    /// for a trusted device. The Drop then ends: a yes counts as 0 files.
    Show(u16),
    Cancel,
}

/// What the sending screen is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendEvent {
    Connected(DropPeer),
    /// They said yes, or it needed no asking.
    Accepted,
    Progress {
        sent: u64,
        total: u64,
    },
}

/// Why nothing, or not everything, was sent. Each has its own plain sentence.
#[derive(Debug, thiserror::Error)]
pub enum SendError {
    /// Not reachable, not receiving, too old for Drop, or lost on the way.
    #[error("connection: {0}")]
    Connection(#[from] DropError),
    #[error("the files cannot be sent: {0:?}")]
    Plan(SendPlanError),
    #[error("a file could not be read to its end")]
    Unreadable,
    #[error("cancelled here")]
    Cancelled,
    #[error("the other person said no")]
    Declined,
    #[error("the other device does not take files from this one")]
    NotAllowed,
    #[error("the other device is receiving something else")]
    Busy,
    #[error("the other device does not take files this large")]
    TooLarge,
    #[error("the other device has no space")]
    NoSpace,
    #[error("the other device cannot use one of the names")]
    BadName,
    #[error("the other device stopped it")]
    Stopped,
}

type Reader = PacketReader<ReadHalf<TlsStream<TcpStream>>>;
type Writer = WriteHalf<TlsStream<TcpStream>>;

/// Connects to `address` and sends one Drop, following `commands` until the
/// files are saved. Returns how many were.
///
/// Letting go of the future, or of the command channel, cancels it.
///
/// # Errors
///
/// A [`SendError`]; in every case the other device keeps no unfinished file.
pub async fn send(
    device: &DropDevice,
    address: impl ToSocketAddrs,
    target: DropTarget,
    mut commands: mpsc::Receiver<SendCommand>,
    mut on_event: impl FnMut(SendEvent),
) -> Result<u16, SendError> {
    let (nearby, wanted) = match target {
        DropTarget::Trusted(key) => (false, Some(key)),
        DropTarget::Nearby => (true, None),
    };
    let (mut reader, mut writer, peer, early_preview) =
        connect(device, address, nearby, wanted, 0).await?;
    let mut outgoing = Outgoing {
        nearby,
        early_preview,
        shows: peer.shows,
        preview: None,
    };
    on_event(SendEvent::Connected(peer));
    let result = outgoing
        .run(&mut reader, &mut writer, &mut commands, &mut on_event)
        .await;
    if !matches!(result, Err(SendError::Connection(_))) {
        close(&mut reader, &mut writer).await;
    }
    result
}

/// Finds out which trusted device answers at `address`, and swaps advertising
/// keys with it so its rotating id is recognised from now on.
///
/// For a device that was paired before Drop: call it once for a scanned id
/// nobody matches, and only while a trusted device still has no key.
///
/// # Errors
///
/// A [`DropError`] when it is a stranger, or not receiving.
pub async fn meet(device: &DropDevice, address: impl ToSocketAddrs) -> Result<DropPeer, DropError> {
    let (mut reader, mut writer, peer, _) = connect(device, address, false, None, 0).await?;
    close(&mut reader, &mut writer).await;
    Ok(peer)
}

/// Read one personal device's battery without opening a transfer or screen.
///
/// # Errors
/// Returns an error on timeout, unsupported peer, invalid data or changed trust.
pub async fn battery(
    device: &DropDevice,
    address: impl ToSocketAddrs,
    key: Key,
) -> Result<u16, DropError> {
    if device.standing(&key, false)?.kind != Some(DeviceKind::Personal) {
        return Err(DropError::NotReceiving);
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut reader, _writer, peer, _) =
            connect(device, address, false, Some(key), crate::BATTERY_REQUEST).await?;
        if peer.shows & crate::BATTERY_REQUEST == 0 {
            return Err(DropError::NotReceiving);
        }
        let (kind, bytes) = reader.next().await?;
        let reading = u16::from_be_bytes(
            bytes[..]
                .try_into()
                .map_err(|_| DropError::Violation("battery size"))?,
        );
        if kind != oyna_protocol::TYPE_BATTERY || !crate::valid_battery(reading) {
            return Err(DropError::Violation("battery"));
        }
        if device.standing(&key, false)?.kind != Some(DeviceKind::Personal) {
            return Err(DropError::NotReceiving);
        }
        Ok(reading)
    })
    .await
    .map_err(|_| DropError::Timeout)?
}

/// Make one request on a pinned connection. A positive reply means accepted,
/// not that a reboot finished or a photo arrived. Never retry automatically.
///
/// # Errors
/// Rejects unknown actions, unsupported receivers and expired connections.
pub async fn request_action(
    device: &DropDevice,
    address: impl ToSocketAddrs,
    key: Key,
    code: u8,
) -> Result<bool, DropError> {
    use oyna_protocol::{TYPE_DEVICE_ACTION, packet};
    if !(1..=12).contains(&code) || device.standing(&key, false)?.kind != Some(DeviceKind::Personal)
    {
        return Err(DropError::NotReceiving);
    }
    let (mut reader, mut writer, peer, _) = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        connect(device, address, false, Some(key), crate::ACTION_REQUEST),
    )
    .await
    .map_err(|_| DropError::Timeout)??;
    if peer.shows != crate::ACTION_REQUEST {
        return Err(DropError::NotReceiving);
    }
    let (kind, challenge) = tokio::time::timeout(HANDSHAKE_TIMEOUT, reader.next())
        .await
        .map_err(|_| DropError::Timeout)??;
    if kind != TYPE_DEVICE_ACTION
        || challenge.len() != 8
        || device.standing(&key, false)?.kind != Some(DeviceKind::Personal)
    {
        return Err(DropError::NotReceiving);
    }
    let mut message = challenge.to_vec();
    message.push(code);
    write(&mut writer, &packet(TYPE_DEVICE_ACTION, 0, &message)).await?;
    let (kind, answer) =
        tokio::time::timeout(crate::ACTION_WINDOW + Duration::from_secs(2), reader.next())
            .await
            .map_err(|_| DropError::Timeout)??;
    if kind != TYPE_DEVICE_ACTION
        || answer.len() != 9
        || answer[..8] != challenge[..]
        || answer[8] > 1
    {
        return Err(DropError::Violation("invalid action response"));
    }
    Ok(answer[8] == 1)
}

pub(crate) async fn connect(
    device: &DropDevice,
    address: impl ToSocketAddrs,
    nearby: bool,
    wanted: Option<Key>,
    request: u8,
) -> Result<(Reader, Writer, DropPeer, bool), DropError> {
    let peers = if nearby {
        PeerVerification::AnyKeyForPairing
    } else {
        PeerVerification::Trusted(device.trust.clone())
    };
    let config = client_config(&device.identity, peers.clone())?;
    let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let stream = TcpStream::connect(address).await?;
        stream.set_nodelay(true)?;
        TlsConnector::from(config)
            .connect(drop_server_name(nearby), stream)
            .await
    })
    .await
    .map_err(|_| DropError::Timeout)??;
    let key = verify_peer(tls.get_ref().1, &peers)?;
    if wanted.is_some_and(|wanted| wanted != key) {
        return Err(DropError::WrongDevice);
    }
    device.standing(&key, nearby)?;
    let address = tls.get_ref().0.peer_addr();
    let (reader, mut writer) = tokio::io::split(tls);
    let mut reader = PacketReader::new(reader);
    let shows = if request != 0 {
        request
    } else {
        DROP_SHOWS_MOTION | DROP_SHOWS_PREVIEW
    };
    write(&mut writer, &device.hello(shows, nearby, &device.name)?).await?;
    let (peer, standing) = device.read_hello(&mut reader, key, nearby).await?;
    let early_preview = peer.shows & DROP_EARLY_PREVIEW != 0
        && address.is_ok_and(|addr| {
            standing.access(
                oyna_core::Feature::Drop,
                crate::receive::reach_of(addr.ip()),
            ) == oyna_core::Access::Auto
        });
    Ok((reader, writer, peer, early_preview))
}

struct Outgoing {
    nearby: bool,
    early_preview: bool,
    shows: u8,
    /// Waiting for the other person's yes.
    preview: Option<Vec<u8>>,
}

impl Outgoing {
    async fn run(
        &mut self,
        reader: &mut Reader,
        writer: &mut Writer,
        commands: &mut mpsc::Receiver<SendCommand>,
        on_event: &mut impl FnMut(SendEvent),
    ) -> Result<u16, SendError> {
        let sources = loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(SendCommand::Files(sources)) => break sources,
                    Some(SendCommand::Show(_)) if self.nearby => return Err(SendError::NotAllowed),
                    Some(SendCommand::Show(port)) => {
                        return ask_to_show(port, reader, writer, commands).await;
                    }
                    Some(SendCommand::Cancel) | None => {
                        write(writer, &DropNear::Gone.packet().map_err(DropError::from)?).await?;
                        return Err(SendError::Cancelled);
                    }
                    Some(command) => self.draw(command, writer).await?,
                },
                // The receiver has nothing to say before an offer.
                packet = reader.next() => {
                    packet?;
                    return Err(DropError::Violation("a message out of turn").into());
                }
            }
        };
        self.transfer(sources, reader, writer, commands, on_event)
            .await
    }

    /// Sends what is only for the other screen.
    async fn draw(&mut self, command: SendCommand, writer: &mut Writer) -> Result<(), DropError> {
        let frame = match command {
            SendCommand::Near(DropNear::Here { kind, count, grid }) => DropNear::Here {
                kind,
                count,
                // A stranger sees a count, never a colour.
                grid: grid.filter(|_| !self.nearby),
            }
            .packet()?,
            SendCommand::Near(near) => near.packet()?,
            SendCommand::Motion(motion) if self.shows & DROP_SHOWS_MOTION != 0 => motion.packet(),
            SendCommand::Preview(jpeg) if self.shows & DROP_SHOWS_PREVIEW != 0 => {
                if !self.early_preview {
                    self.preview = Some(jpeg);
                    return Ok(());
                }
                drop_preview_packet(&jpeg)?
            }
            _ => return Ok(()),
        };
        write(writer, &frame).await
    }

    async fn transfer(
        &mut self,
        mut sources: Vec<DropSource>,
        reader: &mut Reader,
        writer: &mut Writer,
        commands: &mut mpsc::Receiver<SendCommand>,
        on_event: &mut impl FnMut(SendEvent),
    ) -> Result<u16, SendError> {
        let files: Vec<SendFile> = sources
            .iter()
            .map(|source| SendFile {
                name: source.name.clone(),
                size: source.size,
            })
            .collect();
        let limits = SendLimits {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_transfer_bytes: DEFAULT_MAX_TRANSFER_BYTES,
            max_files: DEFAULT_MAX_FILES,
            chunk: DEFAULT_CHUNK_BYTES,
        };
        let mut sender =
            FileSender::new(rand::random(), &files, limits).map_err(SendError::Plan)?;
        write(writer, &sender.offer_packet().map_err(DropError::from)?).await?;

        let total = sender.total_bytes();
        let mut reported = Instant::now();
        let mut deadline = Instant::now() + ANSWER_WAIT;
        loop {
            // Send while there is credit, looking up only for a cancel.
            if let Some(chunk) = sender.next_chunk() {
                if self.cancelled(commands, writer).await? {
                    write(writer, &sender.cancel_packet(CancelReason::User)).await?;
                    return Err(SendError::Cancelled);
                }
                let mut bytes = Vec::with_capacity(chunk.max_len as usize);
                let read = sources
                    .get_mut(usize::from(chunk.file_index))
                    .map(|source| {
                        (&mut source.bytes)
                            .take(u64::from(chunk.max_len))
                            .read_to_end(&mut bytes)
                    });
                let frame = match read {
                    Some(Ok(count)) if count == chunk.max_len as usize => {
                        sender.data_packet(chunk.file_index, chunk.offset, &bytes)
                    }
                    // The file shrank or went away under us.
                    _ => {
                        write(writer, &sender.cancel_packet(CancelReason::Error)).await?;
                        return Err(SendError::Unreadable);
                    }
                }
                .map_err(|_| SendError::Unreadable)?;
                write(writer, &frame).await?;
                if reported.elapsed() >= PROGRESS_INTERVAL {
                    reported = Instant::now();
                    on_event(SendEvent::Progress {
                        sent: sender.sent_bytes(),
                        total,
                    });
                }
                deadline = Instant::now() + IDLE_TIMEOUT;
                continue;
            }
            tokio::select! {
                packet = reader.next() => {
                    let (kind, payload) = packet?;
                    deadline = Instant::now() + IDLE_TIMEOUT;
                    match sender.on_packet(kind, &payload) {
                        SenderEvent::Accepted => {
                            on_event(SendEvent::Accepted);
                            if let Some(jpeg) = self.preview.take() {
                                let frame = drop_preview_packet(&jpeg).map_err(DropError::from)?;
                                write(writer, &frame).await?;
                            }
                        }
                        SenderEvent::Credit => {}
                        SenderEvent::Refused { status } => return Err(refusal(status)),
                        SenderEvent::Done { status, saved }
                            if status == DoneStatus::Ok.wire_id()
                                && usize::from(saved) == files.len() =>
                        {
                            return Ok(saved);
                        }
                        SenderEvent::HostCancelled { .. } | SenderEvent::Done { .. } => {
                            return Err(SendError::Stopped);
                        }
                        SenderEvent::Malformed | SenderEvent::Ignored => {
                            return Err(DropError::Violation("an answer out of turn").into());
                        }
                    }
                }
                command = commands.recv() => match command {
                    Some(SendCommand::Cancel) | None => {
                        write(writer, &sender.cancel_packet(CancelReason::User)).await?;
                        return Err(SendError::Cancelled);
                    }
                    // The photo keeps gliding after the flick.
                    Some(command @ SendCommand::Motion(_)) => self.draw(command, writer).await?,
                    Some(_) => {}
                },
                () = tokio::time::sleep_until(deadline) => {
                    return Err(DropError::Timeout.into());
                }
            }
        }
    }

    /// Handles commands that came during a burst of chunks; `true` to stop.
    async fn cancelled(
        &mut self,
        commands: &mut mpsc::Receiver<SendCommand>,
        writer: &mut Writer,
    ) -> Result<bool, DropError> {
        loop {
            match commands.try_recv() {
                Ok(SendCommand::Cancel) | Err(mpsc::error::TryRecvError::Disconnected) => {
                    return Ok(true);
                }
                Ok(command @ SendCommand::Motion(_)) => self.draw(command, writer).await?,
                Ok(_) => {}
                Err(mpsc::error::TryRecvError::Empty) => return Ok(false),
            }
        }
    }
}

/// Waits for the person's answer. They open the screen themselves, over a
/// session of its own.
async fn ask_to_show(
    port: u16,
    reader: &mut Reader,
    writer: &mut Writer,
    commands: &mut mpsc::Receiver<SendCommand>,
) -> Result<u16, SendError> {
    write(writer, &drop_show_packet(port)).await?;
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        tokio::select! {
            packet = reader.next() => {
                let (TYPE_DROP_SHOW_REPLY, payload) = packet? else {
                    return Err(DropError::Violation("an answer out of turn").into());
                };
                return match decode_drop_show_reply(&payload).map_err(DropError::from)? {
                    ReplyStatus::Accepted => Ok(0),
                    status => Err(refusal(status.wire_id())),
                };
            }
            command = commands.recv() => {
                if matches!(command, Some(SendCommand::Cancel) | None) {
                    return Err(SendError::Cancelled);
                }
            }
            () = tokio::time::sleep_until(deadline) => return Err(DropError::Timeout.into()),
        }
    }
}

fn refusal(status: u8) -> SendError {
    match ReplyStatus::from_wire(status) {
        Some(ReplyStatus::NoPermission) => SendError::NotAllowed,
        Some(ReplyStatus::Busy) => SendError::Busy,
        Some(ReplyStatus::TooLarge) => SendError::TooLarge,
        Some(ReplyStatus::NoSpace) => SendError::NoSpace,
        Some(ReplyStatus::BadName) => SendError::BadName,
        _ => SendError::Declined,
    }
}
