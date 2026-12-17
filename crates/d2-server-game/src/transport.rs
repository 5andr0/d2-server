use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use crate::{
    egress::{
        control::{self, CLIENT_RECEIVE_BUFFER, Classified},
        direct::{self, Mode},
        queue::{NODE_BYTES, PacketQueue},
    },
    in_game_dispatch::FIRST_SETUP_ID,
};
use d2_gs::{d2gs_compression::Codebook, d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c::CompressionInfo}};
pub(crate) const SOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(1);
pub(crate) const QUEUED_PACKET_BYTES: usize = NODE_BYTES;
pub(crate) const MAX_WRITE_FRAMES: usize = 130;
/// How long a write the socket refused waits before it offers the bytes again.
const REFUSED_WRITE_RETRY: Duration = Duration::from_millis(5);

pub(crate) trait TimedWrite: Write {
    fn set_write_timeout(&mut self, timeout: Duration) -> io::Result<()>;

    /// In non-blocking mode a socket with a full send buffer refuses a write with
    /// `WouldBlock` instead of waiting for room.
    fn set_nonblocking(&mut self, nonblocking: bool) -> io::Result<()> {
        let _ = nonblocking;
        Ok(())
    }
}

impl TimedWrite for TcpStream {
    fn set_write_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        TcpStream::set_write_timeout(self, Some(timeout))
    }

    fn set_nonblocking(&mut self, nonblocking: bool) -> io::Result<()> {
        TcpStream::set_nonblocking(self, nonblocking)
    }
}

/// Capacity of the scalar writer's current queued batch.
#[derive(Clone, Copy, Default)]
pub struct QueuedMessageBudget {
    sealed_groups: usize,
    open_group_bytes: usize,
}

impl QueuedMessageBudget {
    /// Reserve whole typed messages atomically, in their original order.
    pub fn try_append<'a>(
        &mut self,
        messages: impl IntoIterator<Item = &'a ServerMessage>,
    ) -> io::Result<()> {
        let mut draft = *self;
        for message in messages {
            draft.append_packet(message.encode().len())?;
        }
        *self = draft;
        Ok(())
    }

    /// Return whether this packet starts a new group.
    fn append_packet(&mut self, packet_bytes: usize) -> io::Result<bool> {
        if packet_bytes > QUEUED_PACKET_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "queued command exceeds 512 decoded bytes",
            ));
        }
        let starts_group = self.open_group_bytes + packet_bytes > QUEUED_PACKET_BYTES;
        if starts_group {
            if self.sealed_groups + 1 == MAX_WRITE_FRAMES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "batch exceeds the queued writer frame limit",
                ));
            }
            self.sealed_groups += 1;
            self.open_group_bytes = 0;
        }
        self.open_group_bytes += packet_bytes;
        Ok(starts_group)
    }
}

/// Encode the entire batch before any group can be sent. The writer frame cap
/// bounds both the retained decoded bytes and the number of whole commands.
pub(crate) fn pack_queued_messages(messages: Vec<ServerMessage>) -> io::Result<Vec<Vec<u8>>> {
    pack_queued_messages_with_head_tail(messages, None)
}

/// Append an optional packet to the first existing group if it contains its anchor
/// and still has room after ordinary grouping. Later groups keep their original bytes.
///
/// Each group is a [`PacketQueue`] node. Check frame and packet size limits before appending to
/// the dispatch head with `write_into_head`.
pub(crate) fn pack_queued_messages_with_head_tail(
    messages: Vec<ServerMessage>,
    head_tail: Option<(&ServerMessage, &ServerMessage)>,
) -> io::Result<Vec<Vec<u8>>> {
    let mut budget = QueuedMessageBudget::default();
    let mut queue = PacketQueue::new();
    let mut groups = 0;
    let mut head_has_anchor = false;
    for message in messages {
        let packet = message.encode();
        if budget.append_packet(packet.len())? || groups == 0 {
            groups += 1;
        }
        if groups == 1 && head_tail.is_some_and(|(anchor, _)| anchor == &message) {
            head_has_anchor = true;
        }
        queue.queue(&packet);
    }
    if head_has_anchor
        && let Some((_, tail)) = head_tail
        && let Some(head) = queue.head_size()
    {
        let packet = tail.encode();
        if packet.len() <= QUEUED_PACKET_BYTES - head {
            queue.write_into_head(&packet, packet.len());
        }
    }
    Ok(queue.chain())
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Compression {
    #[default]
    Raw,
    Huffman,
}

pub(crate) enum PeerReceive {
    Game(Receive),
    Stash,
    DifficultyScaling,
    ModMessage,
}

pub enum Receive {
    Pending,
    Message(ClientMessage),
    /// A sized in-game frame below 0x67 consumed even though typed decoding failed. The queue
    /// accepts raw bytes. Handler-specific validation is omitted here.
    Undecoded(u8),
    Closed,
}

/// Server end of one D2GS byte stream. The caller owns session state and handles decoded messages.
pub struct Connection<S> {
    stream: S,
    // Follows the negotiated socket through a realm router handoff.
    pub(crate) shared_stash: bool,
    pub(crate) difficulty_scaling: bool,
    pub(crate) mod_protocol: bool,
    pub(crate) verified_login: Option<crate::realm_proof::VerifiedLogin>,
    pub(crate) _session_guard: Option<crate::realm_proof::ActiveSessionGuard>,
    // Prefix received before the writer completed the load, including partial frames.
    before_load: usize,
    input: Vec<u8>,
    codebook: Option<Codebook>,
    /// The frame of the last message `poll_receive` returned.
    frame: Vec<u8>,
}

impl<S: Read + Write> Connection<S> {
    pub fn greet(mut stream: S, compression: Compression) -> io::Result<Self> {
        stream.write_all(&greeting_frame(compression)?)?;
        stream.flush()?;
        Ok(Self::after_greeting(stream, compression))
    }

    fn after_greeting(stream: S, compression: Compression) -> Self {
        Self {
            stream,
            shared_stash: false,
            difficulty_scaling: false,
            mod_protocol: false,
            verified_login: None,
            _session_guard: None,
            before_load: 0,
            input: Vec::new(),
            codebook: (compression == Compression::Huffman).then(Codebook::default),
            frame: Vec::new(),
        }
    }

    /// The verified `bnet-crypt-vm` login attached when `CAP_REALM_PROOF` authenticated this stream.
    pub fn verified_login(&self) -> Option<&crate::realm_proof::VerifiedLogin> {
        self.verified_login.as_ref()
    }

    /// Receive the next packet. EOF between packets returns None.
    /// A framing or decode error ends the session because the next boundary may be unknown.
    pub fn receive(&mut self) -> io::Result<Option<ClientMessage>> {
        loop {
            match self.poll_receive()? {
                Receive::Pending => {}
                Receive::Message(message) => return Ok(Some(message)),
                Receive::Undecoded(_) => {}
                Receive::Closed => return Ok(None),
            }
        }
    }

    /// Decode a buffered packet or make at most one read. A socket timeout is passed
    /// through so the caller can run scheduled work even during a fragmented packet.
    pub fn poll_receive(&mut self) -> io::Result<Receive> {
        match self.poll_peer()? {
            PeerReceive::Game(received) => Ok(received),
            PeerReceive::Stash => Err(io::Error::new(io::ErrorKind::InvalidData, "stash before admission")),
            PeerReceive::DifficultyScaling => {
                Err(io::Error::new(io::ErrorKind::InvalidData, "difficulty scaling before admission"))
            }
            PeerReceive::ModMessage => {
                Err(io::Error::new(io::ErrorKind::InvalidData, "mod message before admission"))
            }
        }
    }

    pub(crate) fn mark_load_complete(&mut self) {
        if self.shared_stash {
            self.before_load = self.input.len();
        }
    }

    pub(crate) fn poll_peer(&mut self) -> io::Result<PeerReceive> {
        if let Some(received) = self.decode_buffered()? {
            return Ok(received);
        }
        let max_receive = if self.mod_protocol
            && self.input.first() == Some(&d2_gs::d2r::MOD_MESSAGE)
        {
            5 + d2_gs::d2r::MAX_MOD_MESSAGE_PAYLOAD
        } else {
            CLIENT_RECEIVE_BUFFER
        };
        let mut chunk = [0; 4096];
        let capacity = chunk.len().min(max_receive.saturating_sub(self.input.len()));
        if capacity == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unframed D2GS input filled the receive buffer",
            ));
        }
        match self.stream.read(&mut chunk[..capacity]) {
            Ok(0) if self.input.is_empty() => return Ok(PeerReceive::Game(Receive::Closed)),
            Ok(0) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed within a D2GS frame",
            )),
            Ok(read) => {
                self.input.extend_from_slice(&chunk[..read]);
                Ok(self.decode_buffered()?.unwrap_or(PeerReceive::Game(Receive::Pending)))
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(PeerReceive::Game(Receive::Pending)),
            Err(error) => Err(error),
        }
    }

    /// A blocking receive timeout on Windows can leave the connection unusable.
    /// Poll with a nonblocking read there, restoring blocking mode before any
    /// deadline-bound write or handoff. A failed mode change is never an idle poll.
    pub(crate) fn poll_read<T>(
        &mut self,
        nonblocking: bool,
        read: impl FnOnce(&mut Self) -> io::Result<T>,
    ) -> io::Result<T>
    where
        S: TimedWrite,
    {
        if !nonblocking {
            return read(self);
        }
        self.stream.set_nonblocking(true).map_err(io::Error::other)?;
        let result = read(self);
        self.stream.set_nonblocking(false).map_err(io::Error::other)?;
        result
    }

    /// Make at most one read into the receive buffer without decoding it, keeping pipelined
    /// input for a later `poll_receive`. True at EOF. A full buffer reads nothing; a socket
    /// timeout reads nothing.
    pub(crate) fn buffer_pending_input(&mut self) -> io::Result<bool> {
        let mut chunk = [0; 1024];
        let capacity = chunk.len().min(CLIENT_RECEIVE_BUFFER.saturating_sub(self.input.len()));
        if capacity == 0 {
            return Ok(false);
        }
        match self.stream.read(&mut chunk[..capacity]) {
            Ok(0) => Ok(true),
            Ok(read) => {
                self.input.extend_from_slice(&chunk[..read]);
                Ok(false)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn has_buffered_packet(&self) -> bool {
        matches!(control::client_packet_size(&self.input), FrameLen::Complete(size) if self.input.len() >= size)
    }

    // Only admitted clients can consume a repeated JoinGame or a save part
    // without ending the buffered setup turn. JoinAct still ends the turn.
    pub(crate) fn has_buffered_setup_control(&self, admitted: bool) -> bool {
        (matches!(self.input.first(), Some(0x69 | 0x6a | 0x6d | 0x6e | 0x70))
            || (admitted && matches!(self.input.first(), Some(0x68 | 0x6c))))
            && self.has_buffered_packet()
    }

    pub(crate) fn has_buffered_join_act(&self) -> bool {
        matches!(self.input.first(), Some(0x6b)) && self.has_buffered_packet()
    }

    #[cfg(test)]
    pub(crate) fn with_buffered_input(mut self, input: Vec<u8>) -> Self {
        assert!(self.input.is_empty());
        self.input = input;
        self
    }

    /// Classify buffered bytes with `control::classify`. A standalone host has no game token
    /// filter, so a complete 0xFF frame also yields result 4.
    fn decode_buffered(&mut self) -> io::Result<Option<PeerReceive>> {
        use d2_gs::stash::{CHUNK, CONTROL, frame_len};
        match self.input.first().copied() {
            Some(CONTROL) if self.before_load != 0 => return Err(io::Error::new(
                io::ErrorKind::InvalidData, "stash request buffered before load",
            )),
            Some(CHUNK | CONTROL) if self.shared_stash => {
                let Some(size) = frame_len(&self.input)? else { return Ok(None) };
                self.frame.clear();
                self.frame.extend(self.input.drain(..size));
                return Ok(Some(PeerReceive::Stash));
            }
            Some(CHUNK | CONTROL) => return Err(io::Error::new(
                io::ErrorKind::InvalidData, "unnegotiated shared stash",
            )),
            Some(0x6c | 0xb2) if self.shared_stash => return Err(io::Error::new(
                io::ErrorKind::InvalidData, "ordinary upload in shared session",
            )),
            Some(d2_gs::d2r::DIFFICULTY_SCALING) if self.difficulty_scaling => {
                let Some(size) = d2_gs::d2r::frame_len(&self.input)? else { return Ok(None) };
                self.frame.clear();
                self.frame.extend(self.input.drain(..size));
                return Ok(Some(PeerReceive::DifficultyScaling));
            }
            Some(d2_gs::d2r::DIFFICULTY_SCALING) => return Err(io::Error::new(
                io::ErrorKind::InvalidData, "unnegotiated difficulty scaling",
            )),
            Some(d2_gs::d2r::MOD_MESSAGE) if self.mod_protocol => {
                let Some(size) = d2_gs::d2r::frame_len(&self.input)? else { return Ok(None) };
                self.frame.clear();
                self.frame.extend(self.input.drain(..size));
                return Ok(Some(PeerReceive::ModMessage));
            }
            Some(d2_gs::d2r::MOD_MESSAGE) => return Err(io::Error::new(
                io::ErrorKind::InvalidData, "unnegotiated mod message",
            )),
            _ => {}
        }
        match control::classify(&self.input, false) {
            Classified::Ban => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "D2GS frame exceeds the 0x204-byte classifier limit",
            )),
            Classified::Frame { size, .. } => {
                let received = match ClientMessage::decode(&self.input[..size]) {
                    Ok(message) => Receive::Message(message),
                    Err(_) if let Some(message) = truncated_overhead(&self.input[..size]) => {
                        Receive::Message(message)
                    }
                    Err(_) if self.input[0] < FIRST_SETUP_ID => Receive::Undecoded(self.input[0]),
                    Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
                };
                if matches!(received, Receive::Message(_)) {
                    self.frame.clear();
                    self.frame.extend_from_slice(&self.input[..size]);
                }
                self.before_load = self.before_load.saturating_sub(size);
                self.input.drain(..size);
                Ok(Some(PeerReceive::Game(received)))
            }
            // Result 3 includes IDs without a known width. Keep the stream buffered until the
            // receive buffer fills.
            Classified::NeedMore => Ok(None),
        }
    }

    /// The received frame of the last message `poll_receive` returned: the client's bytes,
    /// which the game's command handlers read.
    pub(crate) fn received_frame(&self) -> &[u8] {
        &self.frame
    }

    pub fn send(&mut self, message: &ServerMessage) -> io::Result<()> {
        let frame = self.encode_frame(message)?;
        self.stream.write_all(&frame)?;
        self.stream.flush()
    }

    fn encode_frame(&self, message: &ServerMessage) -> io::Result<Vec<u8>> {
        self.encode_packets(message.encode())
    }

    /// Frame queued nodes in mode 1 and direct replies in mode 0. Use negotiated Huffman
    /// compression except for the raw 0xAF greeting.
    fn encode_packets(&self, packets: Vec<u8>) -> io::Result<Vec<u8>> {
        direct::frame_direct(Mode::InGame, &packets, self.codebook.as_ref())
            .map_err(|halt| io::Error::new(io::ErrorKind::InvalidInput, halt))
    }

    pub(crate) fn send_group(&mut self, messages: &[ServerMessage]) -> io::Result<()> {
        self.send_encoded_group(messages.iter().flat_map(ServerMessage::encode).collect())
    }

    pub(crate) fn send_encoded_group(&mut self, group: Vec<u8>) -> io::Result<()> {
        let frame = self.encode_packets(group)?;
        self.stream.write_all(&frame)?;
        self.stream.flush()
    }

    pub(crate) fn send_before(
        &mut self,
        message: &ServerMessage,
        deadline: Instant,
    ) -> io::Result<()>
    where
        S: TimedWrite,
    {
        let frame = self.encode_frame(message)?;
        write_before(&mut self.stream, &frame, deadline)
    }

    pub(crate) fn send_group_before(
        &mut self,
        messages: &[ServerMessage],
        deadline: Instant,
    ) -> io::Result<()>
    where
        S: TimedWrite,
    {
        self.send_queued_group(
            messages.iter().flat_map(ServerMessage::encode).collect(),
            deadline,
        )
    }

    pub(crate) fn send_queued_group(&mut self, group: Vec<u8>, deadline: Instant) -> io::Result<()>
    where
        S: TimedWrite,
    {
        let frame = self.encode_packets(group)?;
        write_before(&mut self.stream, &frame, deadline)
    }

    /// Writes `message` without a deadline; see [`Self::send_queued_group_when_accepted`].
    pub(crate) fn send_when_accepted(
        &mut self,
        message: &ServerMessage,
        refused: &AtomicBool,
        give_up: &mut dyn FnMut() -> io::Result<bool>,
    ) -> io::Result<bool>
    where
        S: TimedWrite,
    {
        let frame = self.encode_frame(message)?;
        self.write_when_accepted(&frame, refused, give_up)
    }

    /// Writes `messages` as one group without a deadline; see
    /// [`Self::send_queued_group_when_accepted`].
    pub(crate) fn send_group_when_accepted(
        &mut self,
        messages: &[ServerMessage],
        refused: &AtomicBool,
        give_up: &mut dyn FnMut() -> io::Result<bool>,
    ) -> io::Result<bool>
    where
        S: TimedWrite,
    {
        let group = messages.iter().flat_map(ServerMessage::encode).collect();
        self.send_queued_group_when_accepted(group, refused, give_up)
    }

    /// Writes a queued group on the non-blocking socket, without a deadline. While the socket
    /// refuses the bytes `refused` is set, and the write offers them again after a short wait
    /// until `give_up` ends it: `Ok(true)` leaves the frame unfinished and returns `Ok(false)`,
    /// an error fails the write. `refused` is clear again once the call returns.
    pub(crate) fn send_queued_group_when_accepted(
        &mut self,
        group: Vec<u8>,
        refused: &AtomicBool,
        give_up: &mut dyn FnMut() -> io::Result<bool>,
    ) -> io::Result<bool>
    where
        S: TimedWrite,
    {
        let frame = self.encode_packets(group)?;
        self.write_when_accepted(&frame, refused, give_up)
    }

    fn write_when_accepted(
        &mut self,
        frame: &[u8],
        refused: &AtomicBool,
        give_up: &mut dyn FnMut() -> io::Result<bool>,
    ) -> io::Result<bool>
    where
        S: TimedWrite,
    {
        self.stream.set_nonblocking(true)?;
        let written = write_when_accepted(&mut self.stream, frame, refused, give_up);
        refused.store(false, Ordering::Release);
        let blocking = self.stream.set_nonblocking(false);
        let written = written?;
        blocking?;
        Ok(written)
    }

    /// Send one queued node in mode 1. Return `Ok(false)` when the deadline expires before any
    /// bytes are accepted so the caller can retain the node for retry. A partial write followed
    /// by an error ends the connection.
    pub(crate) fn try_send_queued_group(
        &mut self,
        group: Vec<u8>,
        deadline: Instant,
    ) -> io::Result<bool>
    where
        S: TimedWrite,
    {
        let frame = self.encode_packets(group)?;
        write_whole_or_nothing_before(&mut self.stream, &frame, deadline)
    }
}

impl Connection<TcpStream> {
    pub(crate) fn greet_before(
        mut stream: TcpStream,
        compression: Compression,
        deadline: Instant,
    ) -> io::Result<Self> {
        write_before(&mut stream, &greeting_frame(compression)?, deadline)?;
        Ok(Self::after_greeting(stream, compression))
    }

    pub(crate) fn poll_socket(
        &mut self,
        deadline: Option<Instant>,
        poll: Duration,
    ) -> io::Result<Receive> {
        let wait = deadline.map(time_left).transpose()?.unwrap_or(poll).min(poll);
        if !cfg!(windows) && deadline.is_some() {
            self.stream.set_read_timeout(Some(wait))?;
        }
        match self.poll_read(cfg!(windows), Self::poll_receive) {
            Err(error) if cfg!(windows) && error.kind() == io::ErrorKind::WouldBlock => {
                // Admission and single-client sessions have no outgoing job queue to wait on.
                thread::sleep(wait);
                Ok(Receive::Pending)
            }
            result => result,
        }
    }

    pub(crate) fn restore_session_timeouts(&self, read: Duration) -> io::Result<()> {
        self.stream.set_read_timeout(Some(read))?;
        self.stream.set_write_timeout(Some(SOCKET_WRITE_TIMEOUT))
    }

    /// Finish an open game's save stream with a FIN. Dropping a socket with unread
    /// input can reset it while the client is still receiving the save. Discard
    /// late bytes without decoding them or sending anything after the exit packet.
    pub(crate) fn finish_saved_game(&mut self, deadline: Instant) -> io::Result<()> {
        self.stream.shutdown(Shutdown::Write)?;
        self.stream.set_nonblocking(true)?;
        let mut buf = [0; 4096];
        while Instant::now() < deadline {
            match self.stream.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    thread::sleep(
                        crate::tick::scaled_poll_sleep(crate::session::SOCKET_POLL, crate::tick::time_scale())
                            .min(remaining),
                    );
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub(crate) fn shutdown_broadcast(mut self, deadline: Instant) -> io::Result<()> {
        // Send the raw shutdown byte without the negotiated packet encoding.
        write_before(&mut self.stream, &direct::SHUTDOWN_BROADCAST, deadline)?;
        self.stream.shutdown(Shutdown::Write)
    }
}

/// A signed trailing length can cut a 0x14 frame short. Within sizes 4..=0x113 the handler
/// needs only the language and terminated message, so a truncated sender is harmless. Leave the
/// frame undecoded if the message terminator is missing. A truncated 0x15 either lacks a
/// complete message or requires target bytes outside the frame, so leave it undecoded too.
fn truncated_overhead(frame: &[u8]) -> Option<ClientMessage> {
    let &[0x14, chat_type, language, ref text @ ..] = frame else {
        return None;
    };
    if !(4..=0x113).contains(&frame.len()) {
        return None;
    }
    let end = text.iter().position(|&byte| byte == 0)?;
    Some(ClientMessage::OverheadMessage(c2s::OverheadMessage {
        chat_type,
        language,
        message: text[..end].to_vec(),
        target: Vec::new(),
        extra: Vec::new(),
    }))
}

fn greeting_packet(compression: Compression) -> Vec<u8> {
    ServerMessage::CompressionInfo(CompressionInfo {
        mode: u8::from(compression == Compression::Huffman),
        data: Vec::new(),
    })
    .encode()
}

/// Send the mode-0 greeting (0xAF) raw regardless of negotiated compression.
fn greeting_frame(compression: Compression) -> io::Result<Vec<u8>> {
    let codebook = (compression == Compression::Huffman).then(Codebook::default);
    direct::frame_direct(Mode::Setup, &greeting_packet(compression), codebook.as_ref())
        .map_err(|halt| io::Error::new(io::ErrorKind::InvalidInput, halt))
}

fn time_left(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "socket deadline elapsed",
        ))
    } else {
        Ok(remaining)
    }
}

fn write_before(
    stream: &mut impl TimedWrite,
    mut bytes: &[u8],
    deadline: Instant,
) -> io::Result<()> {
    while !bytes.is_empty() {
        stream.set_write_timeout(time_left(deadline)?.min(SOCKET_WRITE_TIMEOUT))?;
        match stream.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    stream.flush()
}

fn write_when_accepted(
    stream: &mut impl TimedWrite,
    mut bytes: &[u8],
    refused: &AtomicBool,
    give_up: &mut dyn FnMut() -> io::Result<bool>,
) -> io::Result<bool> {
    while !bytes.is_empty() {
        match stream.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => {
                refused.store(false, Ordering::Release);
                bytes = &bytes[written..];
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                refused.store(true, Ordering::Release);
                if give_up()? {
                    return Ok(false);
                }
                thread::sleep(REFUSED_WRITE_RETRY);
            }
            Err(error) => return Err(error),
        }
    }
    stream.flush()?;
    Ok(true)
}

/// [`write_before`], except that a timeout before the first byte leaves the frame unsent.
fn write_whole_or_nothing_before(
    stream: &mut impl TimedWrite,
    bytes: &[u8],
    deadline: Instant,
) -> io::Result<bool> {
    loop {
        stream.set_write_timeout(time_left(deadline)?.min(SOCKET_WRITE_TIMEOUT))?;
        match stream.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => {
                write_before(stream, &bytes[written..], deadline)?;
                return Ok(true);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::Cursor,
        net::{TcpListener, TcpStream},
        thread,
        time::Duration,
    };

    use d2_gs::{d2gs_compression::inflate_server_stream, d2gs_events::GameEvent, d2gs_messages::{c2s, s2c, s2c_frame_len}, movement::{MoveCommand, ServerMotion}};

    use super::*;

    /// A non-blocking writer: `Some(n)` takes up to n bytes, `None` refuses the write.
    struct RefusingWriter {
        script: Vec<Option<usize>>,
        written: Vec<u8>,
        nonblocking: Vec<bool>,
    }

    impl Read for RefusingWriter {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for RefusingWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            assert_eq!(self.nonblocking.last(), Some(&true));
            match self.script.remove(0) {
                Some(take) => {
                    let take = take.min(bytes.len());
                    self.written.extend_from_slice(&bytes[..take]);
                    Ok(take)
                }
                None => Err(std::io::ErrorKind::WouldBlock.into()),
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl TimedWrite for RefusingWriter {
        fn set_write_timeout(&mut self, _: Duration) -> std::io::Result<()> {
            panic!("a write without a deadline sets no timeout");
        }

        fn set_nonblocking(&mut self, nonblocking: bool) -> std::io::Result<()> {
            self.nonblocking.push(nonblocking);
            Ok(())
        }
    }

    #[test]
    fn a_refused_write_waits_without_a_deadline_and_reports_the_refusal() {
        let bytes: Vec<u8> = (0..40).collect();
        let refused = AtomicBool::new(false);
        let mut writer = RefusingWriter {
            script: vec![Some(10), None, None, Some(100)],
            written: Vec::new(),
            nonblocking: vec![true],
        };
        let mut seen = Vec::new();
        let written = write_when_accepted(&mut writer, &bytes, &refused, &mut || {
            seen.push(refused.load(Ordering::Acquire));
            Ok(false)
        })
        .unwrap();
        assert!(written);
        assert_eq!(seen, [true, true]);
        assert!(!refused.load(Ordering::Acquire));
        assert_eq!(writer.written, bytes);

        // Giving up leaves the frame unfinished; the connection restores blocking mode and
        // clears the refusal.
        let mut connection = Connection::after_greeting(
            RefusingWriter {
                script: vec![Some(3), None],
                written: Vec::new(),
                nonblocking: Vec::new(),
            },
            Compression::Raw,
        );
        let written = connection
            .send_queued_group_when_accepted(vec![0x07, 1, 2, 3, 4, 5], &refused, &mut || Ok(true))
            .unwrap();
        assert!(!written);
        assert!(!refused.load(Ordering::Acquire));
        assert_eq!(connection.stream.nonblocking, [true, false]);
        assert_eq!(connection.stream.written.len(), 3);
    }

    /// A writer that takes `accept[n]` bytes on its n-th write and times out afterwards.
    struct StallingWriter {
        accept: Vec<usize>,
        written: Vec<u8>,
    }

    impl Write for StallingWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.accept.is_empty() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            let take = self.accept.remove(0).min(bytes.len());
            self.written.extend_from_slice(&bytes[..take]);
            Ok(take)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl TimedWrite for StallingWriter {
        fn set_write_timeout(&mut self, _timeout: Duration) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn queued_node_send_is_whole_or_nothing_before_the_first_byte() {
        let deadline = Instant::now() + Duration::from_secs(5);
        // No bytes accepted, so the failed node stays queued.
        let mut stalled = StallingWriter { accept: Vec::new(), written: Vec::new() };
        assert!(!write_whole_or_nothing_before(&mut stalled, b"abc", deadline).unwrap());
        assert!(stalled.written.is_empty());
        // Written in pieces: sent.
        let mut slow = StallingWriter { accept: vec![1, 1, 1], written: Vec::new() };
        assert!(write_whole_or_nothing_before(&mut slow, b"abc", deadline).unwrap());
        assert_eq!(slow.written, b"abc");
        // A timeout after part of the frame is final.
        let mut torn = StallingWriter { accept: vec![2], written: Vec::new() };
        let error = write_whole_or_nothing_before(&mut torn, b"abc", deadline).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn queued_message_budget_keeps_exchange_atomic_at_group_limits() {
        use d2_gs::d2gs_messages::s2c::ItemWorld;

        let packet = |item_id| {
            ServerMessage::ItemWorld(ItemWorld {
                action: 0x0d,
                component: 16,
                item_id,
                bits: vec![0; 12],
            })
        };
        let single = packet(1);
        let pair = [packet(2), packet(3)];
        let width = single.encode().len();
        assert_eq!(width, 20);
        let group_capacity = QUEUED_PACKET_BYTES / width;

        let mut budget = QueuedMessageBudget::default();
        budget
            .try_append(std::iter::repeat_n(&single, group_capacity - 1))
            .unwrap();
        budget.try_append(&pair).unwrap();
        let groups = pack_queued_messages(
            std::iter::repeat_n(single.clone(), group_capacity - 1)
                .chain(pair.iter().cloned())
                .collect(),
        )
        .unwrap();
        assert_eq!(
            groups.iter().map(Vec::len).collect::<Vec<_>>(),
            [group_capacity * width, width]
        );
        assert!(groups[0].ends_with(&pair[0].encode()));
        assert_eq!(groups[1], pair[1].encode());

        // A partition can occupy all but one item-sized record in the final group.
        let room = ServerMessage::RoomAdd(s2c::RoomAdd {
            x: 1,
            y: 1,
            area: 1,
        });
        let room_width = room.encode().len();
        assert_eq!(room_width, 6);
        let room_prefix = (MAX_WRITE_FRAMES - 1) * (QUEUED_PACKET_BYTES / room_width)
            + (QUEUED_PACKET_BYTES - width) / room_width;
        let mut budget = QueuedMessageBudget::default();
        budget
            .try_append(std::iter::repeat_n(&room, room_prefix))
            .unwrap();
        let error = budget.try_append(&pair).unwrap_err();
        assert_eq!(
            error.to_string(),
            "batch exceeds the queued writer frame limit"
        );
        budget.try_append(&pair[..1]).unwrap();
        assert!(budget.try_append(&pair[1..]).is_err());

        let oversized = ServerMessage::Chat(s2c::Chat {
            message: vec![b'a'; QUEUED_PACKET_BYTES],
            ..Default::default()
        });
        let actual = pack_queued_messages(vec![oversized.clone()]).unwrap_err();
        let reserved = QueuedMessageBudget::default()
            .try_append([&oversized])
            .unwrap_err();
        assert_eq!(actual.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            actual.to_string(),
            "queued command exceeds 512 decoded bytes"
        );
        assert_eq!(reserved.kind(), actual.kind());
        assert_eq!(reserved.to_string(), actual.to_string());
    }

    #[test]
    fn queued_messages_enforce_the_writer_frame_limit_after_packing() {
        let packet = ServerMessage::Warden(s2c::Warden {
            data: vec![0; QUEUED_PACKET_BYTES - 3],
        });
        let groups = pack_queued_messages(vec![packet.clone(); MAX_WRITE_FRAMES]).unwrap();
        assert_eq!(groups.len(), MAX_WRITE_FRAMES);
        assert!(
            groups
                .iter()
                .all(|group| group.len() == QUEUED_PACKET_BYTES)
        );
        let error = pack_queued_messages(vec![packet; MAX_WRITE_FRAMES + 1]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        let packet = ServerMessage::GameLoading(s2c::GameLoading {});
        let groups = pack_queued_messages(vec![packet; QUEUED_PACKET_BYTES + 1]).unwrap();
        assert_eq!(
            groups.iter().map(Vec::len).collect::<Vec<_>>(),
            [QUEUED_PACKET_BYTES, 1]
        );
    }

    #[test]
    fn queued_survivor_departure_records_match_the_source_layout_and_order() {
        let mut names = [0; 32];
        names[..5].copy_from_slice(b"Scout");
        names[16..23].copy_from_slice(b"Account");
        let event = |event_type| {
            ServerMessage::GameEvent(
                GameEvent::Text {
                    event_type,
                    color: 4,
                    param: 0,
                    param_byte: 0,
                    text: names,
                }
                .to_message(),
            )
        };
        let removal = ServerMessage::PlayerLeft(s2c::PlayerLeft {
            unit_id: 0x1234_5678,
        });

        // These two events queue the records in opposite orders.
        // The event's character and account names start at bytes 8 and 24.
        let forced_event: [u8; 40] = [
            0x5a, 0x00, 0x04, 0, 0, 0, 0, 0, b'S', b'c', b'o', b'u', b't', 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, b'A', b'c', b'c', b'o', b'u', b'n', b't', 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let mut graceful_event = forced_event;
        graceful_event[1] = 0x03;
        let removal_bytes = [0x5c, 0x78, 0x56, 0x34, 0x12];

        for (messages, records) in [
            (
                [event(0), removal.clone()],
                [forced_event.as_slice(), removal_bytes.as_slice()],
            ),
            (
                [removal, event(3)],
                [removal_bytes.as_slice(), graceful_event.as_slice()],
            ),
        ] {
            let expected = records.concat();
            let groups = pack_queued_messages(messages.to_vec()).unwrap();
            assert_eq!(groups, [expected.clone()]);

            for compression in [Compression::Raw, Compression::Huffman] {
                let connection = Connection::after_greeting(Cursor::new(Vec::new()), compression);
                let wire = connection.encode_packets(groups[0].clone()).unwrap();
                let inflated;
                let payload = if compression == Compression::Huffman {
                    let stream = [&[0xaf, 0x01][..], &wire].concat();
                    inflated = inflate_server_stream(&stream).unwrap().unwrap();
                    assert_eq!(
                        (inflated.frames, inflated.dropped, inflated.rest),
                        (1, 0, 0)
                    );
                    &inflated.bytes[2..]
                } else {
                    wire.as_slice()
                };
                assert_eq!(payload, expected.as_slice());

                let mut remaining = payload;
                for (message, record) in messages.iter().zip(records) {
                    assert_eq!(s2c_frame_len(remaining), FrameLen::Complete(record.len()));
                    let (packet, rest) = remaining.split_at(record.len());
                    assert_eq!(&ServerMessage::decode(packet).unwrap(), message);
                    remaining = rest;
                }
                assert!(remaining.is_empty());
            }
        }
    }

    #[test]
    fn a_pending_deadline_stops_wire_output_without_changing_admitted_framing() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let expired = Instant::now();
        let mut peer = TcpStream::connect(address).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let error = Connection::greet_before(socket, Compression::Huffman, expired)
            .err()
            .expect("expired greeting succeeded");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);

        let mut peer = TcpStream::connect(address).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut connection =
            Connection::greet_before(socket, Compression::Huffman, deadline).unwrap();
        let packet = ServerMessage::GameListEntry(s2c::GameListEntry {
            game_name: vec![0; 48],
            client_count: 0,
            game_id: u16::MAX,
        });
        assert_eq!(
            connection.send_before(&packet, expired).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        connection
            .restore_session_timeouts(Duration::from_millis(4))
            .unwrap();
        connection.send(&packet).unwrap();
        drop(connection);

        let mut wire = Vec::new();
        peer.read_to_end(&mut wire).unwrap();
        let mut expected = vec![0xaf, 0x01];
        expected.extend(Codebook::default().deflate_frame(&packet.encode()).unwrap());
        assert_eq!(wire, expected);
    }

    struct InMemoryStream {
        incoming: Cursor<Vec<u8>>,
        written: Vec<u8>,
        read_limit: usize,
    }

    impl Read for InMemoryStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let size = buffer.len().min(self.read_limit);
            self.incoming.read(&mut buffer[..size])
        }
    }

    impl Write for InMemoryStream {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.written.write(buffer)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn connect(incoming: Vec<u8>, limit: usize) -> Connection<InMemoryStream> {
        Connection::greet(
            InMemoryStream {
                incoming: Cursor::new(incoming),
                written: Vec::new(),
                read_limit: limit,
            },
            Compression::Raw,
        )
        .unwrap()
    }

    #[test]
    fn shared_stash_framing_is_negotiated_and_preserves_packet_boundaries() {
        use d2_gs::stash::{Action, Request, CHUNK, CONTROL};
        for id in [CHUNK, CONTROL, 0x6c, 0xb2] {
            let mut connection = connect(vec![id], 1);
            connection.shared_stash = matches!(id, 0x6c | 0xb2);
            assert!(matches!(connection.poll_peer(), Err(e) if e.kind() == io::ErrorKind::InvalidData));
        }
        let request = Request { generation: 1, nonce: 3, action: Action::DepositAll };
        let encoded = request.encode().unwrap();
        let ping = ClientMessage::Move(MoveCommand::Ping { tick: 5, delay: 0 }).encode();
        for limit in [1, 8, usize::MAX] {
            let mut connection = connect([encoded.clone(), ping.clone()].concat(), limit);
            connection.shared_stash = true;
            while matches!(connection.poll_peer().unwrap(), PeerReceive::Game(Receive::Pending)) {}
            assert_eq!(Request::decode(connection.received_frame()).unwrap(), request);
            assert!(matches!(connection.receive().unwrap(), Some(ClientMessage::Move(_))));
        }
        let mut connection = connect(encoded[1..].to_vec(), usize::MAX)
            .with_buffered_input([ping, vec![CONTROL]].concat());
        connection.shared_stash = true;
        connection.mark_load_complete();
        assert!(matches!(connection.receive().unwrap(), Some(ClientMessage::Move(_))));
        assert!(connection.poll_peer().is_err());
    }

    #[test]
    fn receives_fragmented_and_coalesced_packets() {
        let ping = |tick| ClientMessage::Move(MoveCommand::Ping { tick, delay: 0 });
        let first = ping(1).encode();
        let second = ping(2).encode();
        for read_limit in [1, 8, usize::MAX] {
            let mut connection = connect([first.clone(), second.clone()].concat(), read_limit);
            assert_eq!(connection.stream.written, [0xaf, 0]);
            for tick in [1, 2] {
                assert!(matches!(
                    connection.receive().unwrap(),
                    Some(ClientMessage::Move(MoveCommand::Ping { tick: actual, .. }))
                        if actual == tick
                ));
            }
            assert!(connection.receive().unwrap().is_none());
        }
    }

    #[test]
    fn setup_drain_looks_only_at_complete_buffered_controls() {
        let ping = MoveCommand::Ping {
            tick: 234,
            delay: 0,
        }
        .encode();
        let duplicate = ClientMessage::JoinGame(c2s::JoinGame::default()).encode();
        assert_eq!(duplicate.len(), 37);
        let duplicate_and_catalogue = [duplicate.as_slice(), &[0x6a]].concat();
        let upload = ClientMessage::SaveUpload(c2s::SaveUpload {
            save_size: 512,
            data: vec![0x6a; 255],
            pad_trailer: 0,
        })
        .encode();
        for (next, is_setup_control) in [
            (&[0x6a][..], true),
            (&[0x69, 0x6a][..], true),
            (&[0x6e, 0x6a][..], true),
            (ping.as_slice(), true),
            (&ping[..ping.len() - 1], false),
            (&[0x6b, 0x6a][..], false),
            (&[0x70, 0x6a][..], true),
            (duplicate_and_catalogue.as_slice(), true),
            (&duplicate[..duplicate.len() - 1], false),
            (&duplicate[..1], false),
            (upload.as_slice(), true),
            (&upload[..upload.len() - 1], false),
            (&upload[..1], false),
            (&[0x00, 0x6a][..], false),
            (&[][..], false),
        ] {
            let mut connection = connect([ping.as_slice(), next].concat(), usize::MAX);
            assert!(matches!(
                connection.poll_receive().unwrap(),
                Receive::Message(ClientMessage::Move(MoveCommand::Ping { .. }))
            ));
            assert_eq!(
                connection.has_buffered_setup_control(true),
                is_setup_control
            );
            assert_eq!(
                connection.has_buffered_setup_control(false),
                is_setup_control && !matches!(next.first(), Some(0x68 | 0x6c))
            );
            assert_eq!(
                connection.has_buffered_join_act(),
                next.first() == Some(&0x6b)
            );
            if next == duplicate_and_catalogue.as_slice() {
                assert!(matches!(
                    connection.poll_receive().unwrap(),
                    Receive::Message(ClientMessage::JoinGame(_))
                ));
                assert!(connection.has_buffered_setup_control(true));
                assert!(matches!(
                    connection.poll_receive().unwrap(),
                    Receive::Message(ClientMessage::JoinList(_))
                ));
            }
        }

        let mut connection = connect([ping.as_slice(), &[0x6a]].concat(), ping.len());
        assert!(matches!(
            connection.poll_receive().unwrap(),
            Receive::Message(ClientMessage::Move(MoveCommand::Ping { .. }))
        ));
        assert!(!connection.has_buffered_setup_control(true));
        assert!(matches!(
            connection.poll_receive().unwrap(),
            Receive::Message(ClientMessage::JoinList(_))
        ));
    }

    #[test]
    fn counts_eof_and_invalid_frames_separately() {
        assert_eq!(
            connect(vec![0x6d, 0], 2).receive().unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        let mut unterminated = vec![0x61; CLIENT_RECEIVE_BUFFER];
        unterminated[0] = 0x14;
        assert_eq!(
            connect(unterminated, 1024).receive().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    /// Zero-width IDs and unsupported IDs from 0x71 onward yield result 3. Their bytes stay
    /// buffered.
    const UNSIZED_IDS: [u8; 15] = [
        0x00, 0x2b, 0x2c, 0x4a, 0x4e, 0x55, 0x56, 0x57, 0x5a, 0x5b, 0x5c, 0x64, 0x65, 0x71, 0xfe,
    ];

    #[test]
    fn unsized_ids_wedge_the_stream_until_the_receive_buffer_is_full() {
        let ping = ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }).encode();
        for id in UNSIZED_IDS {
            // A later complete frame is never reached, and EOF arrives within a frame.
            let mut connection = connect([&[id][..], &ping].concat(), usize::MAX);
            assert!(matches!(connection.poll_receive().unwrap(), Receive::Pending), "{id:#04x}");
            assert!(!connection.has_buffered_packet(), "{id:#04x}");
            assert_eq!(
                connection.receive().unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof,
                "{id:#04x}"
            );
            // Close once the unframeable stream fills the 0x5B4-byte buffer.
            let mut filled = vec![0; CLIENT_RECEIVE_BUFFER + 1];
            filled[0] = id;
            let mut connection = connect(filled, 1024);
            let error = connection.receive().unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{id:#04x}");
            assert_eq!(connection.input.len(), CLIENT_RECEIVE_BUFFER, "{id:#04x}");
        }
    }

    #[test]
    fn sized_in_game_frames_the_codec_refuses_are_consumed_not_fatal() {
        // Warden lengths above 0x1FD count as zero, leaving a three-byte frame with a
        // status-only handler. The typed codec expects the declared payload.
        let warden = [0x66, 0xfe, 0x01];
        assert!(ClientMessage::decode(&warden).is_err());
        let ping = ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }).encode();
        let mut connection = connect([&warden[..], &ping].concat(), usize::MAX);
        assert!(matches!(connection.poll_receive().unwrap(), Receive::Undecoded(0x66)));
        assert!(matches!(
            connection.poll_receive().unwrap(),
            Receive::Message(ClientMessage::Move(MoveCommand::Ping { tick: 1, .. }))
        ));
        assert!(connection.receive().unwrap().is_none());
    }

    #[test]
    fn truncated_overhead_frame_keeps_its_message_and_truncated_chat_is_consumed() {
        // A trailing length of -3 ends the queued frame inside the sender string. Its remaining
        // bytes form the next frame, here 66 00 FD, a Warden no-op with length above 0x1FD.
        let overhead = [0x14, 0, 3, b'h', b'i', 0, b'b', b'o', 0x66, 0, 0xfd];
        assert_eq!(control::client_packet_size(&overhead), FrameLen::Complete(8));
        let ping = ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }).encode();
        let mut connection = connect([&overhead[..], &ping].concat(), usize::MAX);
        let Receive::Message(ClientMessage::OverheadMessage(message)) =
            connection.poll_receive().unwrap()
        else {
            panic!("the truncated overhead frame is a queued request");
        };
        assert_eq!((message.language, message.message.as_slice()), (3, &b"hi"[..]));
        assert!(matches!(connection.poll_receive().unwrap(), Receive::Undecoded(0x66)));
        assert!(matches!(
            connection.poll_receive().unwrap(),
            Receive::Message(ClientMessage::Move(MoveCommand::Ping { .. }))
        ));
        // Cut inside the message: the handler would read past the queued bytes.
        assert!(truncated_overhead(&[0x14, 0, 3, b'h', b'e']).is_none());
        // Size 3 and sizes above 0x113 fail validation before reading the message.
        assert!(truncated_overhead(&[0x14, 0, 3]).is_none());
        let long = [&[0x14, 0, 3, b'a', 0][..], &[b'b'; 0x10f]].concat();
        assert_eq!(long.len(), 0x114);
        assert!(truncated_overhead(&long).is_none());
        assert!(truncated_overhead(&long[..0x113]).is_some());
        // A 0x15 message reaching the frame end fails validation. Otherwise its target extends
        // past the frame.
        assert!(truncated_overhead(&[0x15, 1, 0, b'h', b'i', 0, b'b']).is_none());
    }

    #[test]
    fn chat_sizer_reads_the_trailing_length_as_signed_and_bans_above_0x204() {
        let chat = |id: u8, message: usize, extra: u8| {
            let mut frame = vec![id, 1, 0];
            frame.extend(std::iter::repeat_n(b'a', message));
            frame.extend([0, 0, extra]);
            frame
        };
        // 3 header bytes, two terminated strings, the length byte and its payload.
        let small = [chat(0x15, 1, 2), vec![7, 9]].concat();
        assert_eq!(control::client_packet_size(&small), FrameLen::Complete(9));
        assert_eq!(control::client_packet_size(&small[..8]), FrameLen::Incomplete);
        // 0x80 is -128: the end wraps to a 16-bit value above the limit and bans.
        let negative = chat(0x14, 1, 0x80);
        assert_eq!(control::client_packet_size(&negative), FrameLen::Complete(usize::from((7 - 128_i32) as u16)));
        assert_eq!(
            connect(negative, usize::MAX).receive().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        // An end of exactly 0 is the sizer's "not sized" answer: the stream wedges.
        let zero = chat(0x15, 122, 0x80);
        assert_eq!(control::client_packet_size(&zero), FrameLen::Unsupported);
        // A complete frame of 0x205 bytes bans; 0x204 bytes is accepted by the classifier.
        let message = |end: usize| end - 3 - 2 - 1 - 0x7f;
        for (end, banned) in [(0x204, false), (0x205, true)] {
            let frame = [chat(0x15, message(end), 0x7f), vec![0; 0x7f]].concat();
            assert_eq!(frame.len(), end);
            assert_eq!(control::client_packet_size(&frame), FrameLen::Complete(end));
            let error = connect(frame, usize::MAX).receive();
            if banned {
                let error = error.unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidData);
                assert!(error.to_string().contains("0x204"), "{error}");
            } else if let Err(error) = error {
                assert!(!error.to_string().contains("0x204"), "{error}");
            }
        }
    }

    #[test]
    fn exchanges_typed_packets_over_loopback_in_both_modes() {
        let timeout = Some(Duration::from_secs(5));
        for compression in [Compression::Raw, Compression::Huffman] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            thread::scope(|threads| {
                threads.spawn(move || {
                    let (server, _) = listener.accept().unwrap();
                    server.set_read_timeout(timeout).unwrap();
                    server.set_write_timeout(timeout).unwrap();
                    let mut connection = Connection::greet(server, compression).unwrap();
                    for (request, reply) in [
                        (
                            ClientMessage::Move(MoveCommand::Ping {
                                tick: 1_234,
                                delay: 20,
                            }),
                            ServerMessage::Motion(ServerMotion::Pong { module: 0 }),
                        ),
                        (
                            ClientMessage::JoinAct(c2s::JoinAct {}),
                            ServerMessage::LoadComplete(s2c::LoadComplete {}),
                        ),
                        (
                            ClientMessage::EndGame(c2s::EndGame {}),
                            ServerMessage::GameExitSuccessful(s2c::GameExitSuccessful {}),
                        ),
                    ] {
                        assert_eq!(connection.receive().unwrap(), Some(request));
                        connection.send(&reply).unwrap();
                    }
                });

                let mut client = TcpStream::connect(address).unwrap();
                client.set_read_timeout(timeout).unwrap();
                client.set_write_timeout(timeout).unwrap();
                let mut greeting = [0; 2];
                client.read_exact(&mut greeting).unwrap();
                let mode = u8::from(compression == Compression::Huffman);
                assert_eq!(greeting, [0xaf, mode]);
                let ping = MoveCommand::Ping { tick: 1_234, delay: 20 }.encode();
                // Split the ping across writes and append JoinAct and EndGame to the second write.
                client.write_all(&ping[..6]).unwrap();
                client
                    .write_all(&[&ping[6..], &[0x6b, 0x69]].concat())
                    .unwrap();
                let mut stream = greeting.to_vec();
                client.read_to_end(&mut stream).unwrap();
                let decoded;
                let payload = if compression == Compression::Huffman {
                    decoded = inflate_server_stream(&stream).unwrap().unwrap();
                    assert_eq!(decoded.frames, 3);
                    assert_eq!(decoded.dropped, 0);
                    assert_eq!(decoded.rest, 0);
                    &decoded.bytes[2..]
                } else {
                    &stream[2..]
                };
                // The 33-byte Pong is followed by LoadComplete and GameExitSuccessful.
                let mut expected = [0; 35];
                expected[0] = 0x8f;
                expected[33..].copy_from_slice(&[0x04, 0x06]);
                assert_eq!(payload, &expected);
            });
        }
    }
}
