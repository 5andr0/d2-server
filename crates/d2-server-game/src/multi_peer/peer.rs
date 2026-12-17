use std::{
    cell::Cell,
    io,
    net::TcpStream,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError},
    },
    thread::{self, Scope, ScopedJoinHandle},
    time::{Duration, Instant},
};

use d2_gs::stash::{self, Request, Snapshot, Upload};
use d2_gs::{
    d2gs_messages::{ClientMessage, ServerMessage, s2c},
    movement::{MoveCommand, ServerMotion},
    open_game::{D2R_UPLOAD_LIMIT, PART_MAX, UploadAssembler},
};

use crate::{
    host::StopHandle,
    session::{ApplicationLoad, SOCKET_POLL, fits_queue_group, pong},
    transport::{
        Connection, MAX_WRITE_FRAMES, QUEUED_PACKET_BYTES, PeerReceive, Receive, SOCKET_WRITE_TIMEOUT,
        TimedWrite, pack_queued_messages, pack_queued_messages_with_head_tail,
    },
};

use super::{Catalogue, ReadyOutput, ResidentClearPosition};

pub(super) const FRAME_INPUTS: usize = 128;
/// Maximum ordinary jobs held by the writer. Egress flushes use the byte limit
/// [`SOCKET_SEND_BUFFER_BYTES`].
const WRITER_JOBS: usize = 8;
/// Treat an unwritten backlog of 64 KiB as a failed send. This approximates a full nonblocking
/// socket using the Windows default `SO_SNDBUF`. The actual limit also depends on the
/// receiver's window.
pub(super) const SOCKET_SEND_BUFFER_BYTES: usize = 64 * 1024;
/// How long the writer waits for the bootstrap before it checks the socket for its end.
const BOOTSTRAP_SOCKET_CHECK: Duration = Duration::from_millis(50);
const PACKET_BYTES: usize = 8_192;

pub(super) fn pack_observations(
    messages: Vec<ServerMessage>,
    position: Option<&ResidentClearPosition>,
) -> io::Result<Vec<Vec<u8>>> {
    let Some(position) = position else {
        return pack_queued_messages(messages);
    };
    if messages.iter().any(|message| {
        matches!(message, ServerMessage::Motion(ServerMotion::UnitUpdates(units))
            if units.iter().any(|unit| unit.unit_type == position.position.unit_type
                && unit.unit_id == position.position.unit_id))
    }) {
        return pack_queued_messages(messages);
    }
    let clear = ServerMessage::EndState(position.clear.clone());
    let update = ServerMessage::Motion(ServerMotion::UnitUpdates(vec![position.position]));
    pack_queued_messages_with_head_tail(messages, Some((&clear, &update)))
}

pub(super) enum Frame {
    Packet(ServerMessage),
    Group(Box<[ServerMessage]>),
    QueuedGroup(Vec<u8>),
    /// One validated negotiated save, sent as separate direct packets.
    D2rSave(Vec<s2c::SavePart>),
    /// A result and/or a paired checkpoint, kept together across socket writes.
    Stash(Vec<Vec<u8>>),
    /// Outbound `0xEC` mod-channel frames (may exceed 512 bytes and are chunked cleanly over
    /// consecutive Huffman frames without interleaving).
    ModMessage(Vec<Vec<u8>>),
    /// Outbound D2GS packets injected by mods via `send_packet` (encoded via `d2-gs`, bypassing
    /// S2C interception to prevent self-recursion).
    InjectedPackets(Vec<Vec<u8>>),
}

impl Frame {
    fn bounded(&self) -> bool {
        match self {
            Self::Packet(packet) => packet.encode().len() <= PACKET_BYTES,
            Self::Group(packets) => fits_queue_group(packets),
            Self::QueuedGroup(bytes) => (1..=QUEUED_PACKET_BYTES).contains(&bytes.len()),
            // One native character, seven u16-sized sections and framing overhead.
            Self::Stash(batch) => {
                !batch.is_empty() && batch.len() <= 8192
                    && batch.iter().all(|bytes| {
                        matches!(stash::frame_len(bytes), Ok(Some(n)) if n == bytes.len())
                    })
            }
            Self::ModMessage(batch) => {
                !batch.is_empty()
                    && batch.len() <= 256
                    && batch.iter().all(|bytes| {
                        bytes.first() == Some(&d2_gs::d2r::MOD_MESSAGE)
                            && matches!(d2_gs::d2r::frame_len(bytes), Ok(Some(n)) if n == bytes.len())
                    })
            }
            Self::InjectedPackets(batch) => {
                !batch.is_empty()
                    && batch.len() <= 256
                    && batch.iter().all(|bytes| !bytes.is_empty() && bytes.len() <= PACKET_BYTES)
            }
            Self::D2rSave(parts) => {
                let Some(first) = parts.first() else {
                    return false;
                };
                let size = first.save_size as usize;
                (1..D2R_UPLOAD_LIMIT).contains(&first.save_size)
                    && parts.len() == size.div_ceil(PART_MAX)
                    && parts.iter().enumerate().all(|(index, part)| {
                        part.first_part == u8::from(index == 0)
                            && part.save_size == first.save_size
                            && part.data.len() == PART_MAX.min(size - index * PART_MAX)
                    })
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WriterQueueError {
    Full,
    Disconnected,
    Invalid,
}

struct Job {
    frames: Vec<Frame>,
    completion: Completion,
    /// An egress flush: not counted against [`WRITER_JOBS`]; its bytes are the backlog.
    flushed: bool,
}

enum Completion {
    Ordinary,
    OrdinaryWritten {
        notify: Sender<()>,
        load_complete: bool,
        observation_written: Option<Sender<()>>,
    },
    Readiness,
    SetupPongs(Instant),
    Bootstrap {
        queue_active_pongs: bool,
        notifies: Vec<Sender<()>>,
        /// The egress flush carrying the load also carried the state 3 -> 4 `0x04`.
        load_complete: bool,
    },
    /// Nodes in send order for one egress flush.
    Flushed {
        notifies: Vec<Sender<()>>,
        load_complete: bool,
    },
    Terminal {
        written: Sender<()>,
        after_readiness: bool,
        notifies: Vec<Sender<()>>,
    },
}

enum JoinStage {
    AwaitingJoin,
    WritingBootstrap,
    Active,
}

#[derive(Default)]
struct WriterState {
    closed: AtomicBool,
    /// The open host is ending with a save. No more messages can follow its exit byte.
    drain_after_save: AtomicBool,
    queued: AtomicUsize,
    /// Bytes of queued egress flushes not yet written.
    backlog: AtomicUsize,
    input_finished: AtomicBool,
    /// The socket reached EOF while its pipelined input stayed unread (a parked JoinAct).
    socket_ended: AtomicBool,
    readiness_written: AtomicBool,
    writer_finished: AtomicBool,
    /// The writer ended because the socket took no bytes before a write's deadline.
    send_timed_out: AtomicBool,
    /// The socket refuses the egress flush the writer holds: its send buffer is full.
    refused: AtomicBool,
    /// Once the owner queues a terminal job it stops counting refused flushes.
    /// All earlier jobs share this deadline, including the one already in flight.
    flush_deadline: OnceLock<Instant>,
    /// 0x6D packets queued as input.
    pings_read: AtomicU64,
}

struct WriterFinished<'a>(&'a WriterState);

impl Drop for WriterFinished<'_> {
    fn drop(&mut self) {
        self.0.writer_finished.store(true, Ordering::Release);
    }
}

pub(super) struct PeerIo<'scope> {
    pub(super) native_d2r: bool,
    pub(super) shared_stash: bool,
    pub(super) mod_protocol: bool,
    pub(super) pending_stash: Option<Request>,
    pub(super) pending_difficulty_scaling: Option<Option<u8>>,
    pub(super) pending_mod_messages: Vec<(u16, Vec<u8>)>,
    inputs: Receiver<Input>,
    writer: Option<Sender<Job>>,
    state: Arc<WriterState>,
    /// 0x6D packets taken from `inputs`.
    pings_taken: Cell<u64>,
    /// Consecutive egress flushes that found the socket refusing the writer's bytes.
    refused_flushes: Cell<u32>,
    pub handler: ScopedJoinHandle<'scope, PeerExit>,
}

pub(super) struct Packet {
    pub message: ClientMessage,
    /// The received bytes of `message`.
    pub frame: Vec<u8>,
    pub received_at: u64,
    pub load_complete_written: bool,
}

#[derive(Default)]
pub(super) struct SetupTurn {
    pub force_disconnect: bool,
    pub pings: Option<(u64, usize)>,
    pub pongs: usize,
    pub join_act: bool,
    /// A native JoinAct occupies one FIFO entry together with the complete save.
    pub stash_upload: Option<Snapshot>,
    pub d2r_upload: Option<UploadAssembler>,
}

impl SetupTurn {
    fn is_empty(&self) -> bool {
        !self.force_disconnect && self.pings.is_none() && !self.join_act
    }
}

pub(super) enum Input {
    Packet(Packet),
    Stash(u64, Request),
    DifficultyScaling(u64, Option<u8>),
    ModMessage(u64, u16, Vec<u8>),
    /// A sized in-game frame rejected by the typed codec. Preserve its ID so the client and
    /// game activity stamps still advance for a status-only handler.
    Stamp(u64, u8),
    SetupTurn(SetupTurn),
    Pending,
    Closed,
}

pub(super) struct PeerExit {
    pub connection: Connection<TcpStream>,
    pub live: bool,
}

pub(super) fn spawn<'scope, 'env: 'scope>(
    scope: &'scope Scope<'scope, 'env>,
    mut connection: Connection<TcpStream>,
    stop: &'env StopHandle,
    ready: Option<Frame>,
    elapsed_millis: &'env (dyn Fn() -> u64 + Sync),
    catalogue: &'env Catalogue<'env>,
    join_deadline: Instant,
) -> io::Result<PeerIo<'scope>> {
    // WriterState bounds the ordinary jobs and measures the flush backlog.
    let (write, writes) = mpsc::channel();
    let (input, inputs) = mpsc::sync_channel(FRAME_INPUTS);
    let state = Arc::new(WriterState::default());
    let io_state = Arc::clone(&state);
    let completion = if ready.is_some() {
        Completion::Readiness
    } else {
        Completion::Ordinary
    };
    let ready = Job {
        frames: ready.into_iter().collect(),
        completion,
        flushed: false,
    };
    if !ready.bounded() || !state.enqueue(&write, ready) {
        return Err(io::Error::other("could not queue peer admission frames"));
    }
    let shared_stash = connection.shared_stash;
    let mod_protocol = connection.mod_protocol;
    let handler = thread::Builder::new()
        .name("d2r-multi-peer".into())
        .spawn_scoped(scope, move || {
            // Return the socket even on a transport failure. The owner finalizes
            // any loaded state before disposing of the last socket handle.
            let result = run_io::<{ cfg!(windows) }>(
                &mut connection,
                writes,
                input,
                stop,
                &io_state,
                elapsed_millis,
                catalogue,
                join_deadline,
            );
            match &result {
                Err(PeerError::Read(error)) => eprintln!("peer reader ended: {error}"),
                Err(PeerError::Write(error)) => {
                    eprintln!("peer writer ended: {error}");
                    if error.kind() == io::ErrorKind::TimedOut {
                        io_state.send_timed_out.store(true, Ordering::Release);
                    }
                }
                Ok(()) if io_state.drain_after_save.load(Ordering::Acquire) => {
                    // Each peer drains on its own thread, after the last write was acknowledged.
                    if let Err(error) = connection.finish_saved_game(Instant::now() + SOCKET_WRITE_TIMEOUT) {
                        eprintln!("peer save shutdown ended: {error}");
                    }
                }
                Ok(()) => {}
            }
            let live = result.is_ok();
            PeerExit { connection, live }
        })?;
    let native_open = catalogue
        .open_d2r_profile
        .is_some_and(|profile| !profile.is_extended_114d_proof());
    Ok(PeerIo {
        native_d2r: native_open,
        shared_stash,
        mod_protocol,
        pending_stash: None,
        pending_difficulty_scaling: None,
        pending_mod_messages: Vec::new(),
        inputs,
        writer: Some(write),
        state,
        pings_taken: Cell::new(0),
        refused_flushes: Cell::new(0),
        handler,
    })
}

impl Job {
    fn packets(packets: Vec<ServerMessage>, completion: Completion) -> Self {
        Self {
            frames: packets.into_iter().map(Frame::Packet).collect(),
            completion,
            flushed: false,
        }
    }

    fn flushed_bytes(&self) -> usize {
        if !self.flushed {
            return 0;
        }
        self.frames
            .iter()
            .map(|frame| match frame {
                Frame::QueuedGroup(bytes) => bytes.len(),
                Frame::Packet(packet) => packet.encode().len(),
                Frame::D2rSave(parts) => parts
                    .iter()
                    .map(|part| ServerMessage::SavePart(part.clone()).encode().len())
                    .sum(),
                Frame::Stash(batch) => batch.iter().map(Vec::len).sum(),
                Frame::ModMessage(batch) => batch.iter().map(Vec::len).sum(),
                Frame::InjectedPackets(batch) => batch.iter().map(Vec::len).sum(),
                Frame::Group(_) => 0,
            })
            .sum()
    }

    fn bounded(&self) -> bool {
        self.frames.len() <= MAX_WRITE_FRAMES && self.frames.iter().all(Frame::bounded)
    }
}

impl WriterState {
    fn enqueue(&self, writer: &Sender<Job>, job: Job) -> bool {
        self.try_enqueue(writer, job).is_ok()
    }

    fn try_enqueue(&self, writer: &Sender<Job>, job: Job) -> Result<(), WriterQueueError> {
        let terminal = matches!(job.completion, Completion::Terminal { .. });
        let counted = !job.flushed && !terminal;
        let bytes = job.flushed_bytes();
        let full = counted && self.queued.load(Ordering::Relaxed) >= WRITER_JOBS;
        if self.writer_finished.load(Ordering::Acquire) {
            return Err(WriterQueueError::Disconnected);
        }
        if full {
            return Err(WriterQueueError::Full);
        }
        if counted {
            self.queued.fetch_add(1, Ordering::Relaxed);
        }
        self.backlog.fetch_add(bytes, Ordering::Relaxed);
        if writer.send(job).is_ok() {
            if terminal {
                self.flush_deadline
                    .get_or_init(|| Instant::now() + SOCKET_WRITE_TIMEOUT);
            }
            return Ok(());
        }
        if counted {
            self.queued.fetch_sub(1, Ordering::Relaxed);
        }
        self.backlog.fetch_sub(bytes, Ordering::Relaxed);
        Err(WriterQueueError::Disconnected)
    }

    fn give_up_flush(&self, stop: &StopHandle, now: Instant) -> io::Result<bool> {
        if self.closed.load(Ordering::Relaxed) {
            return Ok(true);
        }
        // A stop can reach the writer before the owner queues terminal output.
        if stop.is_requested() {
            self.flush_deadline.get_or_init(|| now + SOCKET_WRITE_TIMEOUT);
        }
        if self.flush_deadline.get().is_some_and(|&until| now >= until) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the socket refused an egress flush during shutdown",
            ));
        }
        Ok(false)
    }
}

impl PeerIo<'_> {
    #[cfg(test)]
    pub(super) fn swap_writer_ended_for_test(&self, ended: bool) -> bool {
        self.state.writer_finished.swap(ended, Ordering::AcqRel)
    }

    #[cfg(test)]
    pub(super) fn set_flush_pressure_for_test(&self, unwritten: usize, refused: bool) {
        self.state.backlog.store(unwritten, Ordering::Relaxed);
        self.state.refused.store(refused, Ordering::Release);
    }

    pub(super) fn send_stash(&self, batch: Vec<Vec<u8>>) -> bool {
        self.shared_stash && (batch.is_empty() || self.queue(Job {
            frames: vec![Frame::Stash(batch)],
            completion: Completion::Ordinary,
            flushed: false,
        }))
    }

    pub(super) fn send_mod_messages(&self, batch: Vec<Vec<u8>>) -> bool {
        self.mod_protocol && (batch.is_empty() || self.queue(Job {
            frames: vec![Frame::ModMessage(batch)],
            completion: Completion::Ordinary,
            flushed: false,
        }))
    }

    pub(super) fn send_injected_packets(&self, batch: Vec<Vec<u8>>) -> bool {
        batch.is_empty()
            || self.queue(Job {
                frames: vec![Frame::InjectedPackets(batch)],
                completion: Completion::Ordinary,
                flushed: false,
            })
    }

    pub fn readiness_written(&self) -> bool {
        self.state.readiness_written.load(Ordering::Acquire)
    }

    pub fn try_input(&self) -> Input {
        let next = self.inputs.try_recv();
        let next = if matches!(next, Err(TryRecvError::Empty))
            && self.state.input_finished.load(Ordering::Acquire)
        {
            // The producer publishes its read cutoff after the final packet. Check again
            // before reporting it even if the first receive raced that packet.
            return self.inputs.try_recv().unwrap_or(Input::Closed);
        } else {
            next
        };
        let input = match next {
            Ok(input) => input,
            Err(TryRecvError::Empty) => Input::Pending,
            Err(TryRecvError::Disconnected) => Input::Closed,
        };
        if let Input::Packet(Packet {
            message: ClientMessage::Move(MoveCommand::Ping { .. }),
            ..
        }) = &input
        {
            self.pings_taken.set(self.pings_taken.get() + 1);
        }
        input
    }

    /// A 0x6D was read from the socket and not yet taken as input.
    pub fn ping_waiting(&self) -> bool {
        self.state.pings_read.load(Ordering::Acquire) > self.pings_taken.get()
    }

    pub fn input_has_ended(&self) -> bool {
        self.state.input_finished.load(Ordering::Acquire)
    }

    /// The peer closed its socket while the writer held its pipelined input unread
    /// (`JoinStage::WritingBootstrap`). The buffered input still decodes after the bootstrap.
    pub fn socket_ended(&self) -> bool {
        self.state.socket_ended.load(Ordering::Acquire)
    }

    pub fn writer_has_ended(&self) -> bool {
        self.state.writer_finished.load(Ordering::Acquire)
    }

    /// The writer gave up on a socket that took no bytes before a write's deadline: the
    /// client stopped reading.
    pub fn send_timed_out(&self) -> bool {
        self.state.send_timed_out.load(Ordering::Acquire)
    }

    /// Records one egress flush: the number of consecutive flushes, this one included, that
    /// found the socket refusing the flushed bytes the writer still holds (0 when it takes them).
    pub fn count_refused_flush(&self) -> u32 {
        let count = if self.state.refused.load(Ordering::Acquire) {
            self.refused_flushes.get() + 1
        } else {
            0
        };
        self.refused_flushes.set(count);
        count
    }

    /// Egress flush bytes queued for the writer and not yet written.
    pub fn backlog(&self) -> usize {
        self.state.backlog.load(Ordering::Relaxed)
    }

    pub fn send(
        &self,
        packets: Vec<ServerMessage>,
        queued: Vec<ServerMessage>,
        written: Option<Sender<()>>,
    ) -> bool {
        self.send_normal(packets, queued.into(), written, None)
            .is_ok()
    }

    pub(super) fn send_observations(
        &self,
        output: impl Into<ReadyOutput>,
        written: Sender<()>,
        observation_written: Option<Sender<()>>,
    ) -> Result<(), WriterQueueError> {
        self.send_normal(
            Vec::new(),
            output.into(),
            Some(written),
            observation_written,
        )
    }

    fn send_normal(
        &self,
        packets: Vec<ServerMessage>,
        queued: ReadyOutput,
        written: Option<Sender<()>>,
        observation_written: Option<Sender<()>>,
    ) -> Result<(), WriterQueueError> {
        // The typed marker is only visible before the queue is packed into wire groups.
        let completion =
            written.map_or(Completion::Ordinary, |notify| Completion::OrdinaryWritten {
                notify,
                load_complete: queued
                    .messages
                    .iter()
                    .any(|message| matches!(message, ServerMessage::LoadComplete(_))),
                observation_written,
            });
        let Ok(groups) = pack_observations(queued.messages, queued.position.as_ref()) else {
            return Err(WriterQueueError::Invalid);
        };
        let mut frames: Vec<_> = groups.into_iter().map(Frame::QueuedGroup).collect();
        frames.extend(packets.into_iter().map(Frame::Packet));
        self.try_queue(Job {
            frames,
            completion,
            flushed: false,
        })
    }

    pub fn send_setup_pongs(&self, count: usize, deadline: Instant) -> bool {
        let Ok(groups) = pack_queued_messages(vec![pong(); count]) else {
            return false;
        };
        self.queue(Job {
            frames: groups.into_iter().map(Frame::QueuedGroup).collect(),
            completion: Completion::SetupPongs(deadline),
            flushed: false,
        })
    }

    pub fn bootstrap(&self, load: ApplicationLoad, queue_active_pongs: bool) -> bool {
        let load_complete = self.shared_stash && match &load {
            ApplicationLoad::Ready(packets)
            | ApplicationLoad::ReadyGrouped(packets)
            | ApplicationLoad::ReadyQueued(packets) => packets.iter()
                .any(|message| matches!(message, ServerMessage::LoadComplete(_))),
            ApplicationLoad::Refused(_) => false,
        };
        let completion = Completion::Bootstrap {
            queue_active_pongs,
            load_complete,
            notifies: Vec::new(),
        };
        let job = match load {
            ApplicationLoad::Ready(packets) => Job::packets(packets, completion),
            ApplicationLoad::ReadyGrouped(packets) => Job {
                frames: vec![Frame::Group(packets.into_boxed_slice())],
                completion,
                flushed: false,
            },
            ApplicationLoad::ReadyQueued(packets) => {
                let Ok(groups) = pack_queued_messages(packets) else {
                    return false;
                };
                Job {
                    frames: groups.into_iter().map(Frame::QueuedGroup).collect(),
                    completion,
                    flushed: false,
                }
            }
            ApplicationLoad::Refused(_) => return false,
        };
        self.queue(job)
    }

    /// The first egress flush after JoinAct completes the bootstrap. Nodes beyond one job's
    /// frame limit go ahead in plain jobs; the last job carries the completion.
    pub(super) fn bootstrap_flushed(
        &self,
        nodes: Vec<Vec<u8>>,
        queue_active_pongs: bool,
        load_complete: bool,
        notifies: Vec<Sender<()>>,
    ) -> bool {
        let completion = Completion::Bootstrap {
            queue_active_pongs,
            load_complete,
            notifies,
        };
        self.queue_nodes(nodes, completion).is_ok()
    }

    /// One egress flush. Each receipt fires once every node has been written.
    pub(super) fn send_flushed(
        &self,
        nodes: Vec<Vec<u8>>,
        notifies: Vec<Sender<()>>,
        load_complete: bool,
    ) -> Result<(), WriterQueueError> {
        self.queue_nodes(
            nodes,
            Completion::Flushed {
                notifies,
                load_complete,
            },
        )
    }

    /// Direct packets bypass the queue but count toward unwritten socket bytes like a flush.
    pub(super) fn send_direct(&self, mut packets: Vec<ServerMessage>) -> Result<(), WriterQueueError> {
        while !packets.is_empty() {
            let rest = packets.split_off(packets.len().min(MAX_WRITE_FRAMES));
            let head = std::mem::replace(&mut packets, rest);
            self.try_queue(Job {
                frames: head.into_iter().map(Frame::Packet).collect(),
                completion: Completion::Ordinary,
                flushed: true,
            })?;
        }
        Ok(())
    }

    /// Validate and enqueue a complete native quest return before exposing its first part.
    pub(super) fn send_quest_save(&self, parts: Vec<s2c::SavePart>) -> Result<(), WriterQueueError> {
        if !self.native_d2r {
            return self.send_direct(parts.into_iter().map(ServerMessage::SavePart).collect());
        }
        self.try_queue(Job {
            frames: vec![Frame::D2rSave(parts)],
            completion: Completion::Ordinary,
            flushed: true,
        })
    }

    fn queue_nodes(
        &self,
        mut nodes: Vec<Vec<u8>>,
        completion: Completion,
    ) -> Result<(), WriterQueueError> {
        while nodes.len() > MAX_WRITE_FRAMES {
            let rest = nodes.split_off(MAX_WRITE_FRAMES);
            let head = std::mem::replace(&mut nodes, rest);
            self.try_queue(Job {
                frames: head.into_iter().map(Frame::QueuedGroup).collect(),
                completion: Completion::Ordinary,
                flushed: true,
            })?;
        }
        self.try_queue(Job {
            frames: nodes.into_iter().map(Frame::QueuedGroup).collect(),
            completion,
            flushed: true,
        })
    }

    /// The save and control frames must fit one terminal job so a stop cannot interrupt
    /// the save. Only a negotiated peer can use the separate native save budget.
    pub(super) fn terminal_save(
        &self,
        parts: Vec<s2c::SavePart>,
        controls: usize,
    ) -> Option<Vec<Frame>> {
        if self.native_d2r && !parts.is_empty() {
            let save = Frame::D2rSave(parts);
            return (controls < MAX_WRITE_FRAMES && save.bounded()).then(|| vec![save]);
        }
        (parts.len() + controls <= MAX_WRITE_FRAMES).then(|| {
            parts
                .into_iter()
                .map(|part| Frame::Packet(ServerMessage::SavePart(part)))
                .collect()
        })
    }

    pub fn terminal(
        &self,
        frames: Vec<Frame>,
        after_readiness: bool,
        notifies: Vec<Sender<()>>,
    ) -> Option<Receiver<()>> {
        let (done, ack) = mpsc::channel();
        self.queue(Job {
            frames,
            completion: Completion::Terminal {
                written: done,
                after_readiness,
                notifies,
            },
            flushed: false,
        })
        .then_some(ack)
    }

    fn queue(&self, job: Job) -> bool {
        self.try_queue(job).is_ok()
    }

    fn try_queue(&self, job: Job) -> Result<(), WriterQueueError> {
        if !job.bounded() {
            return Err(WriterQueueError::Invalid);
        }
        let writer = self.writer.as_ref().ok_or(WriterQueueError::Disconnected)?;
        self.state.try_enqueue(writer, job)
    }

    /// Arm before queueing the terminal job containing a departure or shutdown save.
    pub fn drain_after_save(&self) {
        self.state.drain_after_save.store(true, Ordering::Release);
    }

    pub fn save_drain_armed(&self) -> bool {
        self.state.drain_after_save.load(Ordering::Acquire)
    }

    pub fn close(&mut self) {
        self.state.closed.store(true, Ordering::Relaxed);
        self.writer = None;
    }
}

#[derive(Debug)]
enum PeerError {
    Read(io::Error),
    Write(io::Error),
}

impl From<io::Error> for PeerError {
    fn from(error: io::Error) -> Self {
        Self::Write(error)
    }
}

fn invalid_stash(message: &'static str) -> PeerError {
    PeerError::Read(io::Error::new(io::ErrorKind::InvalidData, message))
}

fn next_request(frame: &[u8], last_nonce: &mut u32) -> io::Result<Request> {
    let request = Request::decode(frame)?;
    if request.nonce <= *last_nonce {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "stale stash nonce"));
    }
    *last_nonce = request.nonce;
    Ok(request)
}

fn run_io<const NONBLOCKING_READS: bool>(
    connection: &mut Connection<impl io::Read + TimedWrite>,
    writes: Receiver<Job>,
    inputs: SyncSender<Input>,
    stop: &StopHandle,
    state: &WriterState,
    elapsed_millis: &(dyn Fn() -> u64 + Sync),
    catalogue: &Catalogue<'_>,
    join_deadline: Instant,
) -> Result<(), PeerError> {
    // Publish the receiver's exit before the receiver parameter is dropped.
    let _writer_finished = WriterFinished(state);
    let mut read_done = false;
    let mut readiness_written = false;
    let mut load_complete_written = false;
    let mut join = JoinStage::AwaitingJoin;
    // A native upload may span thousands of parts. Keep the bounded input queue for
    // commands and move one assembled save to the owner when JoinAct arrives.
    let native_open = catalogue
        .open_d2r_profile
        .is_some_and(|profile| !profile.is_extended_114d_proof());
    let shared_open = connection.shared_stash && native_open;
    let mut stash_upload = shared_open.then(Upload::default);
    let mut snapshot = None;
    let mut last_nonce = 0;
    let mut native_upload = catalogue
        .open_d2r_profile
        .filter(|profile| !profile.is_extended_114d_proof() && !profile.shared_stash())
        .map(|_| UploadAssembler::new_d2r());
    let mut queue_active_pongs = false;
    let mut pending_setup_pongs = 0;
    // The owner applies the watchdog. From this point the socket only hands off Pong work.
    let mut setup_disconnect_requested = false;
    let mut setup_turn = SetupTurn::default();
    let mut socket_ended = false;
    let mut idle = false;
    loop {
        if state.closed.load(Ordering::Relaxed) {
            return Ok(());
        }
        let job = if read_done || stop.is_requested() {
            match writes.recv() {
                Ok(job) => Some(job),
                Err(_) => return Ok(()),
            }
        } else if matches!(join, JoinStage::WritingBootstrap) {
            // The bootstrap may wait for the owner (a parked JoinAct). Meanwhile watch the
            // socket for its end, keeping the pipelined bytes undecoded.
            match writes.recv_timeout(BOOTSTRAP_SOCKET_CHECK) {
                Ok(job) => Some(job),
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => {
                    if !socket_ended && connection
                        .poll_read(NONBLOCKING_READS, Connection::buffer_pending_input)
                        .map_err(PeerError::Read)?
                    {
                        socket_ended = true;
                        state.socket_ended.store(true, Ordering::Release);
                    }
                    continue;
                }
            }
        } else if std::mem::take(&mut idle) {
            // An empty nonblocking read did not wait for the next poll. Leave
            // the writer responsive to queued frames and shutdown in the meantime.
            match writes.recv_timeout(crate::tick::scaled_poll_sleep(SOCKET_POLL, crate::tick::time_scale())) {
                Ok(job) => Some(job),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        } else {
            match writes.try_recv() {
                Ok(job) => Some(job),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        };
        if let Some(job) = job {
            let terminal = matches!(job.completion, Completion::Terminal { .. });
            if !terminal && !job.flushed {
                state.queued.fetch_sub(1, Ordering::Relaxed);
            }
            // Released once the frames are written (or the writer gives up on the socket).
            let flushed_bytes = job.flushed_bytes();
            let deadline = Instant::now() + SOCKET_WRITE_TIMEOUT;
            let deadline = match job.completion {
                Completion::SetupPongs(until) if Instant::now() >= until => continue,
                Completion::SetupPongs(until) => deadline.min(until),
                _ => deadline,
            };
            let may_send = readiness_written
                || !matches!(
                    job.completion,
                    Completion::Terminal {
                        after_readiness: true,
                        ..
                    }
                );
            let mut completed = true;
            // During play the owner counts refused flushes and closes on the third.
            let flushed = job.flushed;
            let mut give_up = || state.give_up_flush(stop, Instant::now());
            for frame in job.frames {
                if state.closed.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if !may_send || (!terminal && stop.is_requested()) {
                    completed = false;
                    break;
                }
                let s2c_hooks = crate::mods::has_any_s2c_packet_hooks();
                let written = match frame {
                    Frame::Packet(packet) if s2c_hooks && crate::mods::has_s2c_packet_hook(packet.opcode()) => {
                        let filtered = crate::mods::filter_s2c_packet_group(0, packet.encode());
                        if filtered.is_empty() {
                            true
                        } else if flushed {
                            let mut ok = true;
                            for chunk in filtered.chunks(QUEUED_PACKET_BYTES) {
                                if !connection.send_queued_group_when_accepted(chunk.to_vec(), &state.refused, &mut give_up)? {
                                    ok = false;
                                    break;
                                }
                            }
                            ok
                        } else {
                            for chunk in filtered.chunks(QUEUED_PACKET_BYTES) {
                                connection.send_queued_group(chunk.to_vec(), deadline)?;
                            }
                            true
                        }
                    }
                    Frame::Group(packets) if s2c_hooks => {
                        let raw: Vec<u8> = packets.iter().flat_map(ServerMessage::encode).collect();
                        let filtered = crate::mods::filter_s2c_packet_group(0, raw);
                        if filtered.is_empty() {
                            true
                        } else if flushed {
                            let mut ok = true;
                            for chunk in filtered.chunks(QUEUED_PACKET_BYTES) {
                                if !connection.send_queued_group_when_accepted(chunk.to_vec(), &state.refused, &mut give_up)? {
                                    ok = false;
                                    break;
                                }
                            }
                            ok
                        } else {
                            for chunk in filtered.chunks(QUEUED_PACKET_BYTES) {
                                connection.send_queued_group(chunk.to_vec(), deadline)?;
                            }
                            true
                        }
                    }
                    Frame::QueuedGroup(bytes) if s2c_hooks => {
                        let filtered = crate::mods::filter_s2c_packet_group(0, bytes);
                        if filtered.is_empty() {
                            true
                        } else if flushed {
                            let mut ok = true;
                            for chunk in filtered.chunks(QUEUED_PACKET_BYTES) {
                                if !connection.send_queued_group_when_accepted(chunk.to_vec(), &state.refused, &mut give_up)? {
                                    ok = false;
                                    break;
                                }
                            }
                            ok
                        } else {
                            for chunk in filtered.chunks(QUEUED_PACKET_BYTES) {
                                connection.send_queued_group(chunk.to_vec(), deadline)?;
                            }
                            true
                        }
                    }
                    Frame::Packet(packet) if flushed => {
                        connection.send_when_accepted(&packet, &state.refused, &mut give_up)?
                    }
                    Frame::Group(packets) if flushed => connection.send_group_when_accepted(
                        &packets,
                        &state.refused,
                        &mut give_up,
                    )?,
                    Frame::QueuedGroup(bytes) if flushed => connection
                        .send_queued_group_when_accepted(bytes, &state.refused, &mut give_up)?,
                    Frame::Packet(packet) => {
                        connection.send_before(&packet, deadline)?;
                        true
                    }
                    Frame::Group(packets) => {
                        connection.send_group_before(&packets, deadline)?;
                        true
                    }
                    Frame::QueuedGroup(bytes) => {
                        connection.send_queued_group(bytes, deadline)?;
                        true
                    }
                    Frame::Stash(batch) => {
                        for bytes in batch {
                            if state.closed.load(Ordering::Relaxed) {
                                return Ok(());
                            }
                            connection.send_queued_group(bytes, deadline)?;
                        }
                        true
                    }
                    Frame::ModMessage(batch) | Frame::InjectedPackets(batch) => {
                        for bytes in batch {
                            for chunk in bytes.chunks(QUEUED_PACKET_BYTES) {
                                if state.closed.load(Ordering::Relaxed) {
                                    return Ok(());
                                }
                                connection.send_queued_group(chunk.to_vec(), deadline)?;
                            }
                        }
                        true
                    }
                    Frame::D2rSave(parts) => {
                        for part in parts {
                            if state.closed.load(Ordering::Relaxed) {
                                return Ok(());
                            }
                            let packet = ServerMessage::SavePart(part);
                            if flushed {
                                if !connection.send_when_accepted(&packet, &state.refused, &mut give_up)? {
                                    return Ok(());
                                }
                            } else {
                                connection.send_before(&packet, deadline)?;
                            }
                        }
                        true
                    }
                };
                if !written {
                    return Ok(());
                }
            }
            state.backlog.fetch_sub(flushed_bytes, Ordering::Relaxed);
            let acknowledge = |notifies: Vec<Sender<()>>| {
                if completed {
                    for notify in notifies {
                        let _ = notify.send(());
                    }
                }
            };
            let was_loaded = load_complete_written;
            match job.completion {
                Completion::OrdinaryWritten {
                    notify,
                    load_complete,
                    observation_written,
                } => {
                    if completed {
                        load_complete_written |= load_complete;
                        let _ = notify.send(());
                        if let Some(written) = observation_written {
                            let _ = written.send(());
                        }
                    }
                }
                Completion::Ordinary | Completion::SetupPongs(_) => {}
                // Keep this decision in the writer so a stop cannot race a frame
                // in progress and leave the session owner guessing what was sent.
                Completion::Readiness => {
                    readiness_written = completed;
                    state.readiness_written.store(completed, Ordering::Release);
                }
                Completion::Bootstrap {
                    queue_active_pongs: queue_pongs,
                    load_complete,
                    notifies,
                } if completed => {
                    join = JoinStage::Active;
                    queue_active_pongs = queue_pongs;
                    load_complete_written |= load_complete;
                    acknowledge(notifies);
                }
                Completion::Flushed {
                    notifies,
                    load_complete,
                } if completed => {
                    load_complete_written |= load_complete;
                    acknowledge(notifies);
                }
                Completion::Bootstrap { .. } | Completion::Flushed { .. } => {}
                Completion::Terminal { written, notifies, .. } => {
                    read_done = true;
                    acknowledge(notifies);
                    let _ = written.send(());
                }
            }
            if load_complete_written && !was_loaded {
                connection.mark_load_complete();
            }
            continue;
        }

        let incoming = match connection.poll_read(NONBLOCKING_READS, Connection::poll_peer) {
            Ok(PeerReceive::Game(message)) => Ok(message),
            Ok(PeerReceive::Stash) => {
                let frame = connection.received_frame();
                match frame[0] {
                    stash::CHUNK if matches!(join, JoinStage::AwaitingJoin) && readiness_written => {
                        let upload = stash_upload.as_mut().ok_or_else(|| {
                            invalid_stash("realm cannot upload shared saves")
                        })?;
                        snapshot = upload.push(frame).map_err(PeerError::Read)?;
                    }
                    stash::CONTROL if matches!(join, JoinStage::Active) && load_complete_written => {
                        let request = next_request(frame, &mut last_nonce).map_err(PeerError::Read)?;
                        inputs.try_send(Input::Stash(elapsed_millis(), request))
                            .map_err(|error| PeerError::Read(io::Error::other(error)))?;
                    }
                    _ => return Err(invalid_stash("stash frame out of phase")),
                }
                Ok(Receive::Pending)
            }
            Ok(PeerReceive::DifficultyScaling) => {
                let frame = connection.received_frame();
                if !matches!(join, JoinStage::Active) {
                    return Err(PeerError::Read(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "difficulty scaling request before active phase",
                    )));
                }
                let custom = d2_gs::d2r::decode_difficulty_scaling_request(frame)
                    .map_err(PeerError::Read)?;
                inputs
                    .try_send(Input::DifficultyScaling(elapsed_millis(), custom))
                    .map_err(|error| PeerError::Read(io::Error::other(error)))?;
                Ok(Receive::Pending)
            }
            Ok(PeerReceive::ModMessage) => {
                let frame = connection.received_frame();
                if !matches!(join, JoinStage::Active) {
                    return Err(PeerError::Read(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "mod message before active phase",
                    )));
                }
                let (channel_id, payload) =
                    d2_gs::d2r::decode_mod_message(frame).map_err(PeerError::Read)?;
                inputs
                    .try_send(Input::ModMessage(elapsed_millis(), channel_id, payload))
                    .map_err(|error| PeerError::Read(io::Error::other(error)))?;
                Ok(Receive::Pending)
            }
            Err(error) => Err(error),
        };
        match incoming {
            Ok(Receive::Message(ClientMessage::JoinList(_))) => {
                let deadline = if matches!(join, JoinStage::Active) {
                    Instant::now() + SOCKET_WRITE_TIMEOUT
                } else {
                    join_deadline
                };
                catalogue.send(connection, stop, deadline)?;
            }
            // This transport is registered as soon as its readiness group is written.
            Ok(Receive::Message(ClientMessage::JoinGame(_)))
                if readiness_written
                    && matches!(join, JoinStage::AwaitingJoin | JoinStage::Active) => {}
            // JoinAct is a setup request. The first one has completed bootstrap here.
            Ok(Receive::Message(ClientMessage::Disconnect(_) | ClientMessage::JoinAct(_)))
                if matches!(join, JoinStage::Active) => {}
            // Reject leave requests during this stage of loading.
            Ok(Receive::Message(ClientMessage::EndGame(_)))
                if readiness_written && matches!(join, JoinStage::AwaitingJoin) => {}
            Ok(Receive::Message(ClientMessage::SaveUpload(part))) if native_open => {
                let Some(upload) = native_upload.as_mut() else {
                    return Err(PeerError::Read(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "native save after JoinAct",
                    )));
                };
                upload.push(&part).map_err(|error| {
                    PeerError::Read(io::Error::new(io::ErrorKind::InvalidData, error))
                })?;
            }
            Ok(Receive::Message(message)) => {
                let frame = connection.received_frame().to_vec();
                let ping = matches!(message, ClientMessage::Move(MoveCommand::Ping { .. }));
                let leaving = matches!(message, ClientMessage::EndGame(_));
                let admitted = readiness_written && matches!(join, JoinStage::AwaitingJoin);
                if admitted && matches!(message, ClientMessage::RequestDisconnect(_)) {
                    setup_disconnect_requested = true;
                }
                if matches!(join, JoinStage::AwaitingJoin)
                    && matches!(message, ClientMessage::JoinAct(_))
                {
                    if shared_open {
                        setup_turn.stash_upload = Some(snapshot.take().ok_or_else(|| {
                            invalid_stash("JoinAct before complete shared upload")
                        })?);
                    }
                    if let Some(upload) = native_upload.take() {
                        if !upload.is_complete() {
                            return Err(PeerError::Read(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "JoinAct before complete native save",
                            )));
                        }
                        setup_turn.d2r_upload = Some(upload);
                    }
                    // Keep pipelined bytes in the connection until the owner has supplied
                    // the load result and this writer has finished its bootstrap.
                    join = JoinStage::WritingBootstrap;
                }
                let received_at = elapsed_millis();
                let armed_setup = admitted && setup_disconnect_requested;
                match message {
                    ClientMessage::RequestDisconnect(_) if armed_setup => {
                        setup_turn.force_disconnect = true;
                    }
                    ClientMessage::Move(MoveCommand::Ping { .. }) if armed_setup => {
                        let count = setup_turn.pings.map_or(1, |(_, count)| count + 1);
                        setup_turn.pings = Some((received_at, count));
                    }
                    ClientMessage::Disconnect(_) if armed_setup => {}
                    ClientMessage::JoinAct(_) if armed_setup || shared_open || setup_turn.d2r_upload.is_some() => {
                        setup_turn.join_act = true;
                    }
                    message => {
                        inputs
                            .try_send(Input::Packet(Packet {
                                message,
                                frame,
                                received_at,
                                load_complete_written,
                            }))
                            .map_err(|error| PeerError::Read(io::Error::other(error)))?;
                        if ping {
                            state.pings_read.fetch_add(1, Ordering::Release);
                        }
                    }
                }
                if leaving {
                    state.input_finished.store(true, Ordering::Release);
                    read_done = true;
                }
                if ping && !queue_active_pongs && !stop.is_requested() {
                    if admitted {
                        pending_setup_pongs += 1;
                    } else {
                        connection.send_before(&pong(), Instant::now() + SOCKET_WRITE_TIMEOUT)?;
                    }
                }
            }
            Ok(Receive::Undecoded(id)) => inputs
                .try_send(Input::Stamp(elapsed_millis(), id))
                .map_err(|error| PeerError::Read(io::Error::other(error)))?,
            Ok(Receive::Pending) => {}
            Ok(Receive::Closed) => {
                state.input_finished.store(true, Ordering::Release);
                read_done = true;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => idle = NONBLOCKING_READS,
            Err(error) if !NONBLOCKING_READS && error.kind() == io::ErrorKind::TimedOut => {}
            Err(error) => return Err(PeerError::Read(error)),
        }
        if matches!(join, JoinStage::AwaitingJoin)
            && connection.has_buffered_setup_control(readiness_written)
        {
            continue;
        }
        if !setup_turn.is_empty() {
            // Publish the setup turn as one FIFO entry, including an already-read JoinAct.
            if matches!(join, JoinStage::AwaitingJoin) && connection.has_buffered_join_act() {
                continue;
            }
            setup_turn.pongs = std::mem::take(&mut pending_setup_pongs);
            inputs
                .try_send(Input::SetupTurn(std::mem::take(&mut setup_turn)))
                .map_err(|error| PeerError::Read(io::Error::other(error)))?;
        } else if pending_setup_pongs != 0 {
            let groups =
                pack_queued_messages(vec![pong(); std::mem::take(&mut pending_setup_pongs)])?;
            for group in groups {
                let now = Instant::now();
                if stop.is_requested()
                    || state.closed.load(Ordering::Relaxed)
                    || now >= join_deadline
                {
                    break;
                }
                connection
                    .send_queued_group(group, join_deadline.min(now + SOCKET_WRITE_TIMEOUT))?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::{Shutdown, TcpListener},
        thread,
        time::Duration,
    };

    use d2_gs::{d2gs::GameLogon, d2gs_messages::{c2s, s2c}};

    use crate::{
        session::{
            ADMISSION_TIMEOUT, JoinTicket, greet_connection,
            tests::{leave_test_wire, setup_pong_wire_cases},
        },
        transport::Compression,
    };

    use super::*;

    #[test]
    fn shared_stash_nonces_and_writer_batches_are_bounded() {
        let request = |nonce| Request { generation: 1, nonce, action: stash::Action::DepositAll };
        let mut last = 0;
        for nonce in [1, 4, u32::MAX] {
            let bytes = request(nonce).encode().unwrap();
            assert_eq!(next_request(&bytes, &mut last).unwrap(), request(nonce));
            assert!(next_request(&bytes, &mut last).is_err());
            assert!(next_request(&request(1).encode().unwrap(), &mut last).is_err());
        }
        let result = request(1).result(1, false).unwrap();
        assert!(next_request(&result, &mut last).is_err());
        assert!(!Frame::Stash(Vec::new()).bounded());
        assert!(!Frame::Stash(vec![vec![stash::CONTROL]]).bounded());
        assert!(Frame::Stash(vec![result.clone()]).bounded());
        assert!(!Frame::Stash(vec![result; 8193]).bounded());
    }

    fn receive_packet(io: &PeerIo<'_>, timeout: Duration) -> Packet {
        let Input::Packet(packet) = io.inputs.recv_timeout(timeout).unwrap() else {
            panic!("expected an individual packet");
        };
        packet
    }

    #[test]
    fn nonblocking_peer_preserves_fragments_and_never_resubmits_uncertain_io() {
        struct Socket<'a> {
            nonblocking: &'a Cell<bool>,
            next: std::collections::VecDeque<io::Result<Vec<u8>>>,
            sent: &'a mut Vec<Vec<u8>>,
            fail_pong: bool,
        }

        impl Read for Socket<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                assert!(self.nonblocking.get());
                let part = self.next.pop_front().expect("unexpected read after failure")?;
                buf[..part.len()].copy_from_slice(&part);
                Ok(part.len())
            }
        }

        impl Write for Socket<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                assert!(!self.nonblocking.get(), "ordinary write inherited the read mode");
                self.sent.push(buf.to_vec());
                if self.fail_pong && buf == pong().encode() {
                    return Err(io::Error::from_raw_os_error(997));
                }
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        impl TimedWrite for Socket<'_> {
            fn set_nonblocking(&mut self, enabled: bool) -> io::Result<()> {
                assert_ne!(self.nonblocking.replace(enabled), enabled);
                Ok(())
            }
            fn set_write_timeout(&mut self, _: Duration) -> io::Result<()> {
                assert!(!self.nonblocking.get());
                Ok(())
            }
        }

        let ping = ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }).encode();
        let ready = ServerMessage::LoadComplete(s2c::LoadComplete {});
        for fail_pong in [false, true] {
            let mode = Cell::new(false);
            let mut sent = Vec::new();
            let socket = Socket {
                nonblocking: &mode,
                next: [
                    Err(io::ErrorKind::WouldBlock.into()),
                    Ok(ping[..2].to_vec()),
                    Err(io::ErrorKind::WouldBlock.into()),
                    Ok(ping[2..].to_vec()),
                    Err(io::Error::from_raw_os_error(997)),
                ].into(),
                sent: &mut sent,
                fail_pong,
            };
            let mut connection = Connection::greet(socket, Compression::Raw).unwrap();
            let (writer, writes) = mpsc::channel();
            let (input, inputs) = mpsc::sync_channel(FRAME_INPUTS);
            let state = WriterState::default();
            let bootstrap = Completion::Bootstrap {
                queue_active_pongs: false,
                load_complete: true,
                notifies: Vec::new(),
            };
            assert!(state.enqueue(&writer, Job::packets(vec![ready.clone()], bootstrap)));
            let error = run_io::<true>(
                &mut connection, writes, input, &StopHandle::default(), &state,
                &|| 0, &Catalogue::default(), Instant::now() + ADMISSION_TIMEOUT,
            ).unwrap_err();
            let cause = match error {
                PeerError::Write(err) if fail_pong => err,
                PeerError::Read(err) if !fail_pong => err,
                other => panic!("wrong direction: {other:?}"),
            };
            assert_eq!(cause.raw_os_error(), Some(997));
            assert!(!mode.get());
            assert_eq!(sent, [vec![0xaf, 0], ready.encode(), pong().encode()]);
            let Input::Packet(packet) = inputs.try_recv().unwrap() else { panic!("missing ping") };
            assert!(packet.load_complete_written);
            assert_eq!(packet.frame, ping);
            assert!(matches!(inputs.try_recv(), Err(TryRecvError::Disconnected)));
        }
    }

    #[test]
    fn nonblocking_bootstrap_read_keeps_pipelined_input_until_the_writer_is_ready() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let mut connection = Connection::greet(socket, Compression::Raw).unwrap();
        assert!(!connection.poll_read(true, Connection::buffer_pending_input).unwrap());
        let chat = ClientMessage::Chat(c2s::Chat {
            message: b"buffered".to_vec(),
            ..Default::default()
        }).encode();
        peer.write_all(&chat).unwrap();
        peer.shutdown(Shutdown::Write).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !connection.poll_read(true, Connection::buffer_pending_input).unwrap() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(connection.has_buffered_packet());
        let Receive::Message(message) = connection.poll_read(true, Connection::poll_receive).unwrap()
        else { panic!("lost buffered chat") };
        assert_eq!(message.encode(), chat);
        assert!(matches!(connection.poll_read(true, Connection::poll_receive), Ok(Receive::Closed)));
    }

    #[test]
    fn load_complete_write_error_drops_the_receipt() {
        let timeout = Duration::from_secs(3);
        for compression in [Compression::Raw, Compression::Huffman] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let write_side = socket.try_clone().unwrap();
            let connection = greet_connection(socket, compression, None).unwrap();
            write_side.shutdown(Shutdown::Write).unwrap();
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let io = spawn(
                    scope,
                    connection,
                    &stop,
                    None,
                    &|| 0,
                    &catalogue,
                    Instant::now() + ADMISSION_TIMEOUT,
                )
                .unwrap();
                let (written, receipt) = mpsc::channel();
                let queued = vec![ServerMessage::LoadComplete(s2c::LoadComplete {})];
                assert!(io.send(Vec::new(), queued, Some(written)));
                assert_eq!(
                    receipt.recv_timeout(timeout),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                );
                assert!(!io.handler.join().unwrap().live);
            });
        }
    }

    #[test]
    fn short_write_timeout_drops_ordinary_and_terminal_receipts() {
        use std::cell::RefCell;

        const PREFIX_LEN: usize = 2;
        const TIMEOUT_MESSAGE: &str = "scripted timeout after accepting a frame prefix";

        #[derive(Debug)]
        enum WriteCall {
            Timeout(Duration),
            Write(Vec<u8>),
        }

        #[derive(Default)]
        struct WriteProbe {
            calls: Vec<WriteCall>,
            accepted: Vec<u8>,
            flushes: usize,
        }

        struct ScriptedWriter<'a>(&'a RefCell<Option<WriteProbe>>);

        impl Read for ScriptedWriter<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                panic!("unexpected read during writer probe");
            }
        }

        impl Write for ScriptedWriter<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let mut probe = self.0.borrow_mut();
                let Some(probe) = probe.as_mut() else {
                    return Ok(bytes.len());
                };
                probe.calls.push(WriteCall::Write(bytes.to_vec()));
                if probe.accepted.is_empty() {
                    assert!(bytes.len() > PREFIX_LEN);
                    probe.accepted.extend_from_slice(&bytes[..PREFIX_LEN]);
                    Ok(PREFIX_LEN)
                } else {
                    Err(io::Error::new(io::ErrorKind::TimedOut, TIMEOUT_MESSAGE))
                }
            }

            fn flush(&mut self) -> io::Result<()> {
                if let Some(probe) = self.0.borrow_mut().as_mut() {
                    probe.flushes += 1;
                }
                Ok(())
            }
        }

        impl TimedWrite for ScriptedWriter<'_> {
            fn set_write_timeout(&mut self, timeout: Duration) -> io::Result<()> {
                if let Some(probe) = self.0.borrow_mut().as_mut() {
                    probe.calls.push(WriteCall::Timeout(timeout));
                }
                Ok(())
            }
        }

        for compression in [Compression::Raw, Compression::Huffman] {
            let probe = RefCell::new(None);
            let mut connection = Connection::greet(ScriptedWriter(&probe), compression).unwrap();
            *probe.borrow_mut() = Some(WriteProbe::default());

            let ordinary = ServerMessage::RoomAdd(s2c::RoomAdd {
                x: 0x1234,
                y: 0x5678,
                area: 2,
            });
            let expected = leave_test_wire(compression, &[vec![0x07, 0x34, 0x12, 0x78, 0x56, 2]]);
            let (prefix, suffix) = expected.split_at(PREFIX_LEN);
            assert!(!suffix.is_empty(), "{compression:?}");

            let state = WriterState::default();
            let (writer, writes) = mpsc::channel();
            let (input, _inputs) = mpsc::sync_channel(FRAME_INPUTS);
            let (notify, ordinary_ack) = mpsc::channel();
            let (observation_written, observation_ack) = mpsc::channel();
            let (written, terminal_ack) = mpsc::channel();
            let (batch, batch_ack) = mpsc::channel();
            assert!(state.enqueue(
                &writer,
                Job {
                    frames: vec![Frame::Packet(ordinary)],
                    completion: Completion::OrdinaryWritten {
                        notify,
                        load_complete: false,
                        observation_written: Some(observation_written),
                    },
                    flushed: false,
                },
            ));
            assert!(state.enqueue(
                &writer,
                Job {
                    frames: vec![Frame::Packet(ServerMessage::GameExitSuccessful(
                        s2c::GameExitSuccessful {},
                    ))],
                    completion: Completion::Terminal {
                        written,
                        after_readiness: false,
                        notifies: vec![batch],
                    },
                    flushed: false,
                },
            ));
            assert_eq!(ordinary_ack.try_recv(), Err(TryRecvError::Empty));
            assert_eq!(observation_ack.try_recv(), Err(TryRecvError::Empty));
            assert_eq!(terminal_ack.try_recv(), Err(TryRecvError::Empty));

            let error = run_io::<{ cfg!(windows) }>(
                &mut connection,
                writes,
                input,
                &StopHandle::default(),
                &state,
                &|| 0,
                &Catalogue::default(),
                Instant::now() + ADMISSION_TIMEOUT,
            )
            .unwrap_err();
            let PeerError::Write(error) = error else { panic!("expected a send timeout") };
            assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{compression:?}");
            assert_eq!(error.to_string(), TIMEOUT_MESSAGE, "{compression:?}");

            let probe = probe.borrow();
            let probe = probe.as_ref().unwrap();
            let [
                WriteCall::Timeout(first_timeout),
                WriteCall::Write(first_write),
                WriteCall::Timeout(second_timeout),
                WriteCall::Write(second_write),
            ] = probe.calls.as_slice()
            else {
                panic!("{compression:?}: unexpected writer calls {:?}", probe.calls);
            };
            for timeout in [*first_timeout, *second_timeout] {
                assert!(
                    !timeout.is_zero() && timeout <= SOCKET_WRITE_TIMEOUT,
                    "{compression:?}: unexpected write timeout {timeout:?}"
                );
            }
            assert_eq!(
                first_write.as_slice(),
                expected.as_slice(),
                "{compression:?}"
            );
            assert_eq!(second_write.as_slice(), suffix, "{compression:?}");
            assert_eq!(probe.accepted.as_slice(), prefix, "{compression:?}");
            assert_eq!(probe.flushes, 0, "{compression:?}");
            assert_eq!(ordinary_ack.try_recv(), Err(TryRecvError::Disconnected));
            assert_eq!(observation_ack.try_recv(), Err(TryRecvError::Disconnected));
            assert_eq!(terminal_ack.try_recv(), Err(TryRecvError::Disconnected));
            assert_eq!(batch_ack.try_recv(), Err(TryRecvError::Disconnected));
            drop(writer);
        }
    }

    #[test]
    fn paired_writer_prioritizes_buffered_setup_catalogue_and_flushes_standalone_pong() {
        const TIMEOUT: Duration = Duration::from_secs(3);
        #[derive(Clone, Copy)]
        enum DuplicateLogon {
            Complete,
            Fragmented,
        }

        let armed_cases = setup_pong_wire_cases()
            .filter(|(_, _, ping_count, _)| *ping_count == 16)
            .map(|case| (true, None, case));
        let cases = setup_pong_wire_cases().map(|case| (false, None, case));
        let duplicate_cases = setup_pong_wire_cases()
            .filter(|(_, intervening, ping_count, _)| intervening.is_none() && *ping_count == 1)
            .flat_map(|case| {
                [DuplicateLogon::Complete, DuplicateLogon::Fragmented]
                    .into_iter()
                    .map(move |duplicate| (false, Some(duplicate), case.clone()))
            });
        let logon = GameLogon {
            game_hash: 0,
            game_token: 1,
            character_class: 1,
            locale: 0,
            character_name: "TestReadiness",
        }
        .encode()
        .unwrap();
        assert_eq!((logon[0], logon.len()), (0x68, 37));
        let (logon_tail, logon_prefix) = logon.split_last().unwrap();
        let mut join_and_leave = ClientMessage::JoinAct(c2s::JoinAct {}).encode();
        join_and_leave.extend(ClientMessage::EndGame(c2s::EndGame {}).encode());

        for (armed, duplicate, (compression, intervening, ping_count, pong_groups)) in
            cases.chain(armed_cases).chain(duplicate_cases)
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.set_read_timeout(Some(TIMEOUT)).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let ping = MoveCommand::Ping {
                tick: 234,
                delay: 0,
            }
            .encode();
            let mut input = if armed { vec![0x70] } else { Vec::new() };
            input.extend(ping.repeat(ping_count));
            if let Some(message) = &intervening {
                input.extend(message.encode());
            }
            match duplicate {
                None => input.push(0x6a),
                Some(DuplicateLogon::Complete) => {
                    input.extend_from_slice(&logon);
                    input.push(0x6a);
                    input.extend_from_slice(&join_and_leave);
                }
                Some(DuplicateLogon::Fragmented) => input.extend_from_slice(logon_prefix),
            }
            let connection = greet_connection(socket, compression, None)
                .unwrap()
                .with_buffered_input(input);
            let ticket = JoinTicket::new(0, 1, "TestReadiness")
                .unwrap()
                .with_game_name(b"arena1")
                .unwrap();
            let mut catalogue = Catalogue {
                ticket: Some(&ticket),
                ..Default::default()
            };
            let (catalogue_name, count_and_id) = if duplicate.is_some() {
                catalogue.realm_catalogue = Some(Arc::new(|| {
                    [
                        Some(s2c::GameListEntry {
                            game_name: b"public".to_vec(),
                            client_count: 3,
                            game_id: 2,
                        }),
                        None,
                    ]
                }));
                (b"public", [3, 0, 2, 0])
            } else {
                (b"arena1", [1, 0, 1, 0])
            };
            catalogue.publish(1);
            let ready = ticket.readiness(s2c::GameFlags::default());
            let ready_bytes: Vec<_> = ready.iter().flat_map(ServerMessage::encode).collect();
            assert_eq!(ready_bytes.len(), 10);
            let mut catalogue_row = vec![0; 53];
            catalogue_row[0] = 0xb2;
            catalogue_row[1..7].copy_from_slice(catalogue_name);
            catalogue_row[49..].copy_from_slice(&count_and_id);
            let mut sentinel = vec![0; 53];
            sentinel[0] = 0xb2;
            sentinel[51..].copy_from_slice(&[0xff, 0xff]);
            let catalogue_groups = [catalogue_row, sentinel];
            let mut groups = vec![ready_bytes];
            if !matches!(duplicate, Some(DuplicateLogon::Fragmented)) {
                groups.extend(catalogue_groups.iter().cloned());
            }
            groups.extend(pong_groups);
            let stop = StopHandle::default();
            let clock = || 234;
            thread::scope(|scope| {
                let join_deadline = Instant::now() + ADMISSION_TIMEOUT;
                let mut io = spawn(
                    scope,
                    connection,
                    &stop,
                    Some(Frame::Group(Box::new(ready))),
                    &clock,
                    &catalogue,
                    join_deadline,
                )
                .unwrap();
                if armed {
                    let Input::SetupTurn(turn) = io.inputs.recv_timeout(TIMEOUT).unwrap() else {
                        panic!("expected one armed setup turn");
                    };
                    assert!(turn.force_disconnect);
                    assert!(!turn.join_act);
                    assert_eq!(turn.pings, Some((234, ping_count)));
                    assert_eq!(turn.pongs, ping_count);
                    // Drive one owner release. The frame/watchdog tests cover when it is due.
                    assert!(io.send_setup_pongs(turn.pongs, join_deadline));
                }
                let mut expected = vec![0xaf, u8::from(compression == Compression::Huffman)];
                expected.extend(leave_test_wire(compression, &groups));
                let mut actual = vec![0; expected.len()];
                client.read_exact(&mut actual).unwrap();
                assert_eq!(actual, expected);
                if armed {
                    assert!(matches!(io.try_input(), Input::Pending));
                    io.close();
                    assert!(io.handler.join().unwrap().live);
                    return;
                }

                let mut expected_inputs = vec![0x6d; ping_count];
                match duplicate {
                    Some(DuplicateLogon::Complete) => {}
                    Some(DuplicateLogon::Fragmented) => {
                        // Only the Pong above can arrive before we complete the duplicate.
                        let mut tail = vec![*logon_tail, 0x6a];
                        tail.extend_from_slice(&join_and_leave);
                        client.write_all(&tail).unwrap();
                        let expected = leave_test_wire(compression, &catalogue_groups);
                        let mut actual = vec![0; expected.len()];
                        client.read_exact(&mut actual).unwrap();
                        assert_eq!(actual, expected);
                    }
                    None => {
                        client.write_all(&ping).unwrap();
                        let expected = leave_test_wire(compression, &[pong().encode()]);
                        let mut actual = vec![0; expected.len()];
                        client.read_exact(&mut actual).unwrap();
                        assert_eq!(actual, expected);
                        client.write_all(&[0x6a]).unwrap();
                        let expected = leave_test_wire(compression, &catalogue_groups);
                        let mut actual = vec![0; expected.len()];
                        client.read_exact(&mut actual).unwrap();
                        assert_eq!(actual, expected);
                        match &intervening {
                            Some(ClientMessage::Disconnect(_)) => expected_inputs.push(0x6e),
                            Some(ClientMessage::SaveUpload(_)) => expected_inputs.push(0x6c),
                            _ => {}
                        }
                        expected_inputs.push(0x6d);
                    }
                }
                for opcode in expected_inputs {
                    let Input::Packet(packet) = io.try_input() else {
                        panic!("expected an admitted setup packet");
                    };
                    assert_eq!(packet.message.opcode(), opcode);
                    if opcode == 0x6c {
                        assert_eq!(packet.frame, intervening.as_ref().unwrap().encode());
                    }
                    assert_eq!(packet.received_at, 234);
                }
                assert!(!io.input_has_ended());
                if duplicate.is_none() {
                    assert!(matches!(io.try_input(), Input::Pending));
                    client.write_all(&join_and_leave).unwrap();
                }
                let join = receive_packet(&io, TIMEOUT);
                assert!(matches!(join.message, ClientMessage::JoinAct(_)));
                assert!(matches!(io.try_input(), Input::Pending));

                let marker = ServerMessage::LoadComplete(s2c::LoadComplete {});
                let expected = leave_test_wire(compression, &[marker.encode()]);
                assert!(io.bootstrap(ApplicationLoad::Ready(vec![marker]), false));
                let mut actual = vec![0; expected.len()];
                client.read_exact(&mut actual).unwrap();
                assert_eq!(actual, expected);
                let leave = receive_packet(&io, TIMEOUT);
                assert!(matches!(leave.message, ClientMessage::EndGame(_)));
                io.close();
                assert!(io.handler.join().unwrap().live);
            });
        }
    }

    #[test]
    fn shared_stash_rejects_missing_open_upload_realm_upload_and_early_request() {
        use d2_gs::d2r::{Profile, STASH_CAPABILITIES};
        let join = ClientMessage::JoinAct(c2s::JoinAct {}).encode();
        let request = Request { generation: 1, nonce: 1, action: stash::Action::DepositAll };
        for (open, bytes) in [
            (true, join),
            (false, vec![stash::CHUNK, 0, 0]),
            (false, request.encode().unwrap()),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.shutdown(Shutdown::Write).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let mut connection = greet_connection(socket, Compression::Raw, None)
                .unwrap().with_buffered_input(bytes);
            connection.shared_stash = true;
            let catalogue = Catalogue {
                open_d2r_profile: open.then_some(Profile::new(95032, STASH_CAPABILITIES)),
                ..Default::default()
            };
            let stop = StopHandle::default();
            let clock = || 0;
            let ready = JoinTicket::new(0, 1, "Shared").unwrap().readiness(s2c::GameFlags::default());
            thread::scope(|scope| {
                let io = spawn(
                    scope, connection, &stop, Some(Frame::Group(Box::new(ready))),
                    &clock, &catalogue, Instant::now() + ADMISSION_TIMEOUT,
                ).unwrap();
                assert!(matches!(
                    io.inputs.recv_timeout(Duration::from_secs(3)),
                    Err(RecvTimeoutError::Disconnected)
                ));
                assert!(!io.handler.join().unwrap().live);
            });
        }
    }

    #[test]
    fn shared_stash_realm_peer_delivers_one_request_and_rejects_replay() {
        let timeout = Duration::from_secs(3);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(timeout)).unwrap();
        let (socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(SOCKET_POLL)).unwrap();
        let mut connection = greet_connection(socket, Compression::Raw, None).unwrap()
            .with_buffered_input(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
        connection.shared_stash = true;
        let ready = JoinTicket::new(0, 1, "Shared").unwrap().readiness(s2c::GameFlags::default());
        let mut expected = vec![0xaf, 0];
        expected.extend(ready.iter().flat_map(ServerMessage::encode));
        expected.push(4);
        let catalogue = Catalogue::default();
        let stop = StopHandle::default();
        let clock = || 17;
        thread::scope(|scope| {
            let io = spawn(
                scope, connection, &stop, Some(Frame::Group(Box::new(ready))),
                &clock, &catalogue, Instant::now() + ADMISSION_TIMEOUT,
            ).unwrap();
            let join = receive_packet(&io, timeout);
            assert!(matches!(join.message, ClientMessage::JoinAct(_)));
            let marker = ServerMessage::LoadComplete(s2c::LoadComplete {});
            assert!(io.bootstrap(ApplicationLoad::Ready(vec![marker]), false));
            let mut wire = vec![0; expected.len()];
            client.read_exact(&mut wire).unwrap();
            assert_eq!(wire, expected);

            let request = Request { generation: 1, nonce: 2, action: stash::Action::DepositAll };
            let encoded = request.encode().unwrap();
            client.write_all(&encoded).unwrap();
            assert!(matches!(io.inputs.recv_timeout(timeout), Ok(Input::Stash(17, r)) if r == request));
            let result = request.result(1, false).unwrap();
            assert!(io.send_stash(vec![result.clone()]));
            let mut wire = vec![0; result.len()];
            client.read_exact(&mut wire).unwrap();
            assert_eq!(wire, result);
            client.write_all(&encoded).unwrap();
            assert!(matches!(io.inputs.recv_timeout(timeout), Err(RecvTimeoutError::Disconnected)));
            assert!(!io.handler.join().unwrap().live);
        });
    }

    #[test]
    fn paired_writer_drops_buffered_repeat_join_act_and_forwards_active_commands() {
        const TIMEOUT: Duration = Duration::from_secs(3);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let join_act = ClientMessage::JoinAct(c2s::JoinAct {}).encode();
        let connection = greet_connection(socket, Compression::Raw, None)
            .unwrap()
            .with_buffered_input(join_act.repeat(2));
        let ticket = JoinTicket::new(0, 1, "TestReadiness").unwrap();
        let ready = ticket.readiness(s2c::GameFlags::default());
        let mut expected = vec![0xaf, 0x00];
        expected.extend(ready.iter().flat_map(ServerMessage::encode));
        let stop = StopHandle::default();
        let catalogue = Catalogue::default();
        let clock = || 234;
        thread::scope(|scope| {
            let mut io = spawn(
                scope,
                connection,
                &stop,
                Some(Frame::Group(Box::new(ready))),
                &clock,
                &catalogue,
                Instant::now() + ADMISSION_TIMEOUT,
            )
            .unwrap();
            let mut wire = vec![0; expected.len()];
            client.read_exact(&mut wire).unwrap();
            assert_eq!(wire, expected);

            let request = receive_packet(&io, TIMEOUT);
            assert_eq!(request.message.encode(), join_act);
            assert!(matches!(io.try_input(), Input::Pending));
            let marker = ServerMessage::LoadComplete(s2c::LoadComplete {});
            assert!(io.bootstrap(ApplicationLoad::Ready(vec![marker]), false));
            let mut wire = [0];
            client.read_exact(&mut wire).unwrap();
            assert_eq!(wire, [0x04]);

            let chat = ClientMessage::Chat(c2s::Chat {
                message: b"persist".to_vec(),
                ..Default::default()
            })
            .encode();
            let mut buffered = ClientMessage::Disconnect(c2s::Disconnect {}).encode();
            buffered.extend_from_slice(&chat);
            client.write_all(&buffered).unwrap();
            let input = receive_packet(&io, TIMEOUT);
            assert_eq!(input.message.encode(), chat);
            assert_eq!(input.received_at, 234);
            assert!(matches!(io.try_input(), Input::Pending));
            assert!(!io.input_has_ended());
            client.shutdown(Shutdown::Write).unwrap();
            let deadline = Instant::now() + TIMEOUT;
            while !io.input_has_ended() {
                assert!(Instant::now() < deadline, "peer did not observe socket EOF");
                thread::yield_now();
            }
            assert!(matches!(io.try_input(), Input::Closed));
            io.close();
            assert!(io.handler.join().unwrap().live);
        });
    }

    mod terminal_flush_tests;
    mod writer_failure_controls;

    #[test]
    fn egress_flushes_bypass_the_job_cap_and_count_as_backlog() {
        let state = WriterState::default();
        let (writer, writes) = mpsc::channel();
        let ordinary = || Job {
            frames: Vec::new(),
            completion: Completion::Ordinary,
            flushed: false,
        };
        for _ in 0..WRITER_JOBS {
            assert!(state.enqueue(&writer, ordinary()));
        }
        assert_eq!(state.try_enqueue(&writer, ordinary()), Err(WriterQueueError::Full));
        // Socket capacity limits flushes independently of the job count.
        for _ in 0..3 * WRITER_JOBS {
            assert!(state.enqueue(
                &writer,
                Job {
                    frames: vec![Frame::QueuedGroup(vec![0; 300]), Frame::QueuedGroup(vec![0; 212])],
                    completion: Completion::Ordinary,
                    flushed: true,
                },
            ));
        }
        assert_eq!(state.queued.load(Ordering::Relaxed), WRITER_JOBS);
        assert_eq!(state.backlog.load(Ordering::Relaxed), 3 * WRITER_JOBS * 512);
        drop(writes);
        assert_eq!(
            state.try_enqueue(
                &writer,
                Job {
                    frames: vec![Frame::QueuedGroup(vec![0; 9])],
                    completion: Completion::Ordinary,
                    flushed: true,
                },
            ),
            Err(WriterQueueError::Disconnected)
        );
        assert_eq!(state.backlog.load(Ordering::Relaxed), 3 * WRITER_JOBS * 512);
    }
}
