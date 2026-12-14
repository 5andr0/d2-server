use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use d2_server::{
    host::StopHandle,
    multi_peer::{
        self, AuthorizedPeer, ConnectionId, HostOptions, MultiPeerApplication, Peer, PeerIdentity,
        PeerInput, PeerReply, RealmClaim,
    },
    session::{ApplicationLoad, JoinTicket},
    transport::Compression,
};
use d2_gs::{d2gs::GameLogon, d2gs_compression::Codebook, d2gs_messages::{ClientMessage, ServerMessage, c2s, c2s::JoinGame, s2c}, movement::{MoveCommand, ServerMotion}};

const TIMEOUT: Duration = Duration::from_secs(3);
const GAME_HASH: u32 = 52_526;
const GAME_TOKEN: u16 = 1;
const ALPHA: PeerIdentity = PeerIdentity(17);
const BETA: PeerIdentity = PeerIdentity(23);
const EMPTY_WAIT: u32 = 20_000;
const GAME_NAME: &[u8] = b"SharedFrames";

type Commands = Vec<(Peer, Vec<u8>)>;

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Load(Peer),
    Frame(u32, Commands),
    Save(Peer),
}

struct Fixture {
    events: mpsc::Sender<Event>,
    allow_save: mpsc::Receiver<()>,
    fail_save: Option<PeerIdentity>,
    hold_frame: Arc<AtomicU32>,
    allow_frame: mpsc::Receiver<()>,
    report_frames: bool,
    load_permission: Option<mpsc::Receiver<ApplicationLoad>>,
    scheduled: Option<ScheduledFanout>,
}

struct ScheduledFanout {
    subscribers: BTreeSet<ConnectionId>,
    pending: Vec<ScheduledNotice>,
    delayed_frame: Arc<AtomicU32>,
}

struct ScheduledNotice {
    owner: ConnectionId,
    deadline: NoticeDeadline,
    text: &'static str,
}

#[derive(Clone, Copy)]
enum NoticeDeadline {
    Frame(u32),
    Delayed(u32),
}

impl ScheduledFanout {
    fn subscribe(&mut self, peer: Peer) {
        assert!(self.subscribers.insert(peer.connection));
        let notices: &[_] = match peer.identity {
            ALPHA => &[
                (NoticeDeadline::Frame(1), "scheduled for both"),
                (NoticeDeadline::Delayed(0), "cancelled with owner"),
            ],
            BETA => &[
                (NoticeDeadline::Delayed(0), "surviving schedule"),
                (NoticeDeadline::Delayed(1), "next surviving marker"),
                (NoticeDeadline::Delayed(2), "first catch-up marker"),
                (NoticeDeadline::Delayed(3), "second catch-up marker"),
                (NoticeDeadline::Delayed(4), "next eligible marker"),
            ],
            _ => panic!("unknown scheduled fan-out peer"),
        };
        self.pending
            .extend(notices.iter().map(|&(deadline, text)| ScheduledNotice {
                owner: peer.connection,
                deadline,
                text,
            }));
    }

    fn take_replies(&mut self, frame: u32) -> Vec<PeerReply> {
        let delayed = self.delayed_frame.load(Ordering::Acquire);
        let mut replies = Vec::new();
        for notice in self.pending.extract_if(.., |notice| {
            frame
                == match notice.deadline {
                    NoticeDeadline::Frame(deadline) => deadline,
                    NoticeDeadline::Delayed(offset) => delayed + offset,
                }
        }) {
            replies.extend(self.subscribers.iter().map(|&to| PeerReply {
                to,
                message: reply(frame, notice.text),
            }));
        }
        replies
    }

    fn cancel_owned(&mut self, owner: ConnectionId) {
        assert!(self.subscribers.remove(&owner));
        self.pending.retain(|notice| notice.owner != owner);
    }
}

impl MultiPeerApplication for Fixture {
    fn claim_realm(
        &mut self,
        _: ConnectionId,
        _: &JoinGame,
        _: &[PeerIdentity],
    ) -> io::Result<RealmClaim> {
        panic!("fixed tickets must not call the realm claim hook")
    }

    fn retire(&mut self, _: Peer) -> io::Result<()> {
        panic!("fixed tickets must not call the realm retire hook")
    }

    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        if let Some(scheduled) = &mut self.scheduled {
            scheduled.subscribe(peer);
        }
        self.events.send(Event::Load(peer)).unwrap();
        if let Some(permission) = &self.load_permission {
            return permission.recv_timeout(TIMEOUT).map_err(io::Error::other);
        }
        Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
            s2c::LoadComplete {},
        )]))
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        let commands: Vec<_> = inputs
            .iter()
            .map(|input| {
                let ClientMessage::Chat(chat) = &input.message else {
                    panic!("unexpected input: {:?}", input.message);
                };
                (input.peer, chat.message.clone())
            })
            .collect();
        let mut replies: Vec<_> = commands
            .iter()
            .map(|(peer, message)| PeerReply {
                to: peer.connection,
                message: reply(frame, &String::from_utf8_lossy(message)),
            })
            .collect();
        if let Some(scheduled) = &mut self.scheduled {
            assert!(
                commands.is_empty(),
                "scheduled fixture received application input"
            );
            replies.extend(scheduled.take_replies(frame));
        }
        if self.report_frames {
            self.events.send(Event::Frame(frame, commands)).unwrap();
        }
        if self.hold_frame.load(Ordering::Relaxed) == frame {
            self.allow_frame
                .recv_timeout(TIMEOUT)
                .map_err(io::Error::other)?;
        }
        Ok(replies)
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.events.send(Event::Save(peer)).unwrap();
        self.allow_save
            .recv_timeout(TIMEOUT)
            .map_err(io::Error::other)?;
        if self.fail_save == Some(peer.identity) {
            return Err(io::Error::other("fixture save failed"));
        }
        if let Some(scheduled) = &mut self.scheduled {
            scheduled.cancel_owned(peer.connection);
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RealmEvent {
    Deferred(ConnectionId),
    Claim(Peer),
    Load(Peer),
    Command(Peer, u32, Vec<u8>),
    Save(Peer),
    Retire(Peer),
}

struct RealmFixture {
    events: mpsc::Sender<RealmEvent>,
    grants: Arc<Mutex<Vec<AuthorizedPeer>>>,
    last_deferred: Option<ConnectionId>,
    current: BTreeMap<ConnectionId, PeerIdentity>,
    refuse_next_load: Arc<AtomicBool>,
    /// The game cannot run a JoinAct yet (a live world still being built).
    join_act_pending: Arc<AtomicBool>,
}

impl MultiPeerApplication for RealmFixture {
    fn claim_realm(
        &mut self,
        connection: ConnectionId,
        request: &JoinGame,
        available: &[PeerIdentity],
    ) -> io::Result<RealmClaim> {
        let mut grants = match self.grants.try_lock() {
            Ok(grants) => grants,
            Err(std::sync::TryLockError::WouldBlock) => {
                if self.last_deferred != Some(connection) {
                    self.last_deferred = Some(connection);
                    self.events.send(RealmEvent::Deferred(connection)).unwrap();
                }
                return Ok(RealmClaim::Deferred);
            }
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(io::Error::other("fixture grants poisoned"));
            }
        };
        let Some(index) = grants.iter().position(|grant| {
            available.contains(&grant.identity) && grant.ticket.matches_realm_logon(request)
        }) else {
            return Ok(RealmClaim::Rejected);
        };
        let grant = grants.remove(index);
        assert_eq!(self.current.insert(connection, grant.identity), None);
        self.events
            .send(RealmEvent::Claim(Peer {
                identity: grant.identity,
                connection,
            }))
            .unwrap();
        Ok(RealmClaim::Accepted(grant))
    }

    fn retire(&mut self, peer: Peer) -> io::Result<()> {
        assert_eq!(self.current.remove(&peer.connection), Some(peer.identity));
        self.events.send(RealmEvent::Retire(peer)).unwrap();
        Ok(())
    }

    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        assert_eq!(self.current.get(&peer.connection), Some(&peer.identity));
        self.events.send(RealmEvent::Load(peer)).unwrap();
        if self.refuse_next_load.swap(false, Ordering::AcqRel) {
            return Ok(ApplicationLoad::Refused(s2c::SystemError { error_code: 9 }));
        }
        Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
            s2c::LoadComplete {},
        )]))
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        let mut replies = Vec::new();
        for input in inputs {
            let ClientMessage::Chat(chat) = &input.message else {
                panic!("unexpected realm input: {input:?}", input = input.message);
            };
            assert_eq!(
                self.current.get(&input.peer.connection),
                Some(&input.peer.identity)
            );
            self.events
                .send(RealmEvent::Command(input.peer, frame, chat.message.clone()))
                .unwrap();
            replies.push(PeerReply {
                to: input.peer.connection,
                message: reply(frame, std::str::from_utf8(&chat.message).unwrap()),
            });
        }
        Ok(replies)
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        assert_eq!(self.current.get(&peer.connection), Some(&peer.identity));
        self.events.send(RealmEvent::Save(peer)).unwrap();
        Ok(())
    }

    fn join_act_pending(&mut self, _peer: Peer) -> io::Result<bool> {
        Ok(self.join_act_pending.load(Ordering::Acquire))
    }
}

#[test]
fn realm_admission_defers_without_stalling_frames_and_retires_each_claim() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let grants = Arc::new(Mutex::new(vec![
        realm_grant(ALPHA, "FrameAlpha"),
        realm_grant(BETA, "FrameBeta"),
    ]));
    let refuse = Arc::new(AtomicBool::new(false));
    let stop = StopHandle::until_owner_panics();
    let (events, reports) = mpsc::channel();
    let mut app = RealmFixture {
        events,
        grants: Arc::clone(&grants),
        last_deferred: None,
        current: BTreeMap::new(),
        refuse_next_load: Arc::clone(&refuse),
        join_act_pending: Arc::new(AtomicBool::new(false)),
    };
    thread::scope(|scope| {
        let server =
            scope.spawn(|| multi_peer::run_realm(listener, [ALPHA, BETA], &mut app, &stop));
        let mut rejected = connect(address, Compression::Raw);
        rejected.write_all(&logon("FrameAlpha")).unwrap();
        expect_eof(&mut rejected);
        assert_eq!(grants.lock().unwrap().len(), 2);

        let mut alpha = realm_ready(address, "FrameAlpha");
        let alpha_id = realm_claimed(&reports, ALPHA);
        complete_join(&mut alpha, Compression::Raw);
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Load(alpha_id)
        );
        let first_frame = realm_command(&mut alpha, &reports, alpha_id, "before");

        let control_ack = grants.lock().unwrap();
        let mut beta = connect(address, Compression::Raw);
        beta.write_all(&realm_logon("FrameBeta")).unwrap();
        let RealmEvent::Deferred(waiting_id) = reports.recv_timeout(TIMEOUT).unwrap() else {
            panic!("the realm claim did not defer during the held control lock");
        };
        let next_frame = realm_command(&mut alpha, &reports, alpha_id, "during");
        assert!(next_frame > first_frame);
        expect_quiet(&mut beta);
        drop(control_ack);
        expect_ready(&mut beta, Compression::Raw);
        let beta_id = realm_claimed(&reports, BETA);
        assert_eq!(beta_id.connection, waiting_id);
        beta.shutdown(Shutdown::Write).unwrap();
        expect_eof(&mut beta);
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Retire(beta_id)
        );

        grants.lock().unwrap().push(realm_grant(BETA, "FrameBeta"));
        refuse.store(true, Ordering::Release);
        let mut refused = realm_ready(address, "FrameBeta");
        let refused_id = realm_claimed(&reports, BETA);
        assert!(refused_id.connection > beta_id.connection);
        send(&mut refused, ClientMessage::JoinAct(c2s::JoinAct {}));
        expect_packet(
            &mut refused,
            Compression::Raw,
            ServerMessage::SystemError(s2c::SystemError { error_code: 9 }),
        );
        expect_eof(&mut refused);
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Load(refused_id)
        );
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Retire(refused_id)
        );

        grants.lock().unwrap().push(realm_grant(BETA, "FrameBeta"));
        let mut beta = realm_ready(address, "FrameBeta");
        let beta_id = realm_claimed(&reports, BETA);
        assert!(beta_id.connection > refused_id.connection);
        complete_join(&mut beta, Compression::Raw);
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Load(beta_id)
        );

        grants
            .lock()
            .unwrap()
            .push(realm_grant(ALPHA, "FrameAlpha"));
        let mut duplicate = connect(address, Compression::Raw);
        duplicate.write_all(&realm_logon("FrameAlpha")).unwrap();
        expect_eof(&mut duplicate);
        assert_eq!(grants.lock().unwrap().len(), 1);
        let after_frame = realm_command(&mut alpha, &reports, alpha_id, "after");
        assert!(after_frame > next_frame);
        assert!(realm_command(&mut beta, &reports, beta_id, "peer") >= after_frame);

        stop.request_stop();
        for peer in [&mut alpha, &mut beta] {
            expect_packet(peer, Compression::Raw, terminated());
            expect_stopped_exit(peer, Compression::Raw);
        }
        server.join().unwrap().unwrap();
        let last_events: Vec<_> = reports.try_iter().collect();
        assert_eq!(last_events.len(), 4);
        for peer in [alpha_id, beta_id] {
            let saved = last_events
                .iter()
                .position(|event| *event == RealmEvent::Save(peer))
                .unwrap();
            let retired = last_events
                .iter()
                .position(|event| *event == RealmEvent::Retire(peer))
                .unwrap();
            assert!(saved < retired);
        }
    });
    assert!(app.current.is_empty());
}

#[test]
fn realm_admission_deferral_keeps_the_original_accepted_deadline() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let grants = Arc::new(Mutex::new(vec![realm_grant(ALPHA, "FrameAlpha")]));
    let stop = StopHandle::until_owner_panics();
    let (events, reports) = mpsc::channel();
    let mut app = RealmFixture {
        events,
        grants: Arc::clone(&grants),
        last_deferred: None,
        current: BTreeMap::new(),
        refuse_next_load: Arc::new(AtomicBool::new(false)),
        join_act_pending: Arc::new(AtomicBool::new(false)),
    };
    thread::scope(|scope| {
        let server =
            scope.spawn(|| multi_peer::run_realm(listener, [ALPHA, BETA], &mut app, &stop));
        let held_ack = grants.lock().unwrap();
        let mut peer = connect(address, Compression::Raw);
        thread::sleep(Duration::from_secs(3));
        peer.write_all(&realm_logon("FrameAlpha")).unwrap();
        assert!(matches!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Deferred(_)
        ));
        // The socket closes within the remaining two seconds even though a new
        // five-second deadline from the decoded logon would still be open.
        expect_eof(&mut peer);
        assert_eq!(held_ack.len(), 1);
        drop(held_ack);
        let mut next = realm_ready(address, "FrameAlpha");
        let claimed = realm_claimed(&reports, ALPHA);
        stop.request_stop();
        expect_wire(&mut next, &[0xb0, 0x06, 0xb0]);
        expect_eof(&mut next);
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Retire(claimed)
        );
        server.join().unwrap().unwrap();
    });
    assert!(app.current.is_empty());
}

/// While the world builds, a pending JoinAct suspends the join deadline and
/// holds later input until after the load. Other clients still receive logon
/// replies and setup Pongs as frames advance.
#[test]
fn parked_join_act_keeps_the_frame_loop_serving_other_peers() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let grants = Arc::new(Mutex::new(vec![
        realm_grant(ALPHA, "FrameAlpha"),
        realm_grant(BETA, "FrameBeta"),
    ]));
    let pending = Arc::new(AtomicBool::new(true));
    let stop = StopHandle::until_owner_panics();
    let (events, reports) = mpsc::channel();
    let mut app = RealmFixture {
        events,
        grants: Arc::clone(&grants),
        last_deferred: None,
        current: BTreeMap::new(),
        refuse_next_load: Arc::new(AtomicBool::new(false)),
        join_act_pending: Arc::clone(&pending),
    };
    let ping = || ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 });
    let pong = || ServerMessage::Motion(ServerMotion::Pong { module: 0 });
    thread::scope(|scope| {
        let server =
            scope.spawn(|| multi_peer::run_realm(listener, [ALPHA, BETA], &mut app, &stop));

        // The first JoinAct parks while the world builds; its Ping stays unread.
        let mut alpha = realm_ready(address, "FrameAlpha");
        let alpha_id = realm_claimed(&reports, ALPHA);
        send(&mut alpha, ClientMessage::JoinAct(c2s::JoinAct {}));
        send(&mut alpha, ping());
        // Another client is admitted and its setup Pongs flow on the joining frames.
        let mut beta = realm_ready(address, "FrameBeta");
        let beta_admitted = Instant::now();
        let beta_id = realm_claimed(&reports, BETA);
        for _ in 0..3 {
            ping_barrier(&mut beta, Compression::Raw);
        }
        expect_quiet(&mut alpha);
        assert!(reports.try_recv().is_err(), "a parked JoinAct must not load");

        // The world is ready: the load first, then the Pong of the Ping sent while parked.
        pending.store(false, Ordering::Release);
        expect_packet(
            &mut alpha,
            Compression::Raw,
            ServerMessage::LoadComplete(s2c::LoadComplete {}),
        );
        expect_packet(&mut alpha, Compression::Raw, pong());
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Load(alpha_id)
        );
        let mut last_frame = realm_command(&mut alpha, &reports, alpha_id, "loaded");

        // A JoinAct parked past the five-second join deadline is neither closed nor
        // loaded, while the active client keeps advancing on new frames.
        pending.store(true, Ordering::Release);
        send(&mut beta, ClientMessage::JoinAct(c2s::JoinAct {}));
        send(&mut beta, ping());
        while beta_admitted.elapsed() < Duration::from_millis(5_500) {
            let frame = realm_command(&mut alpha, &reports, alpha_id, "during");
            assert!(frame > last_frame);
            last_frame = frame;
            thread::sleep(Duration::from_millis(250));
        }
        expect_quiet(&mut beta);
        assert!(reports.try_recv().is_err(), "a parked JoinAct must not load");

        pending.store(false, Ordering::Release);
        expect_packet(
            &mut beta,
            Compression::Raw,
            ServerMessage::LoadComplete(s2c::LoadComplete {}),
        );
        expect_packet(&mut beta, Compression::Raw, pong());
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Load(beta_id)
        );
        assert!(realm_command(&mut beta, &reports, beta_id, "joined") > last_frame);

        stop.request_stop();
        for peer in [&mut alpha, &mut beta] {
            expect_packet(peer, Compression::Raw, terminated());
            expect_stopped_exit(peer, Compression::Raw);
        }
        server.join().unwrap().unwrap();
    });
    assert!(app.current.is_empty());
}

/// Stopping during a pending JoinAct retires the claim without loading or saving.
#[test]
fn stop_during_a_parked_join_act_ends_before_the_load() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let grants = Arc::new(Mutex::new(vec![realm_grant(ALPHA, "FrameAlpha")]));
    let stop = StopHandle::until_owner_panics();
    let (events, reports) = mpsc::channel();
    let mut app = RealmFixture {
        events,
        grants: Arc::clone(&grants),
        last_deferred: None,
        current: BTreeMap::new(),
        refuse_next_load: Arc::new(AtomicBool::new(false)),
        join_act_pending: Arc::new(AtomicBool::new(true)),
    };
    thread::scope(|scope| {
        let server =
            scope.spawn(|| multi_peer::run_realm(listener, [ALPHA, BETA], &mut app, &stop));
        let mut alpha = realm_ready(address, "FrameAlpha");
        let alpha_id = realm_claimed(&reports, ALPHA);
        send(&mut alpha, ClientMessage::JoinAct(c2s::JoinAct {}));
        // A Ping barrier would stay unread behind the parked JoinAct; wait a few frames.
        thread::sleep(Duration::from_millis(300));
        expect_quiet(&mut alpha);
        stop.request_stop();
        expect_wire(&mut alpha, &[0xb0, 0x06, 0xb0]);
        expect_eof(&mut alpha);
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Retire(alpha_id)
        );
        server.join().unwrap().unwrap();
    });
    assert!(app.current.is_empty());
}

/// Disconnecting during a pending JoinAct releases the seat immediately.
/// A replacement can claim it before the world is ready. The first client
/// never loads or saves.
#[test]
fn closed_socket_during_a_parked_join_act_retires_before_the_load() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let grants = Arc::new(Mutex::new(vec![realm_grant(ALPHA, "FrameAlpha")]));
    let pending = Arc::new(AtomicBool::new(true));
    let stop = StopHandle::until_owner_panics();
    let (events, reports) = mpsc::channel();
    let mut app = RealmFixture {
        events,
        grants: Arc::clone(&grants),
        last_deferred: None,
        current: BTreeMap::new(),
        refuse_next_load: Arc::new(AtomicBool::new(false)),
        join_act_pending: Arc::clone(&pending),
    };
    thread::scope(|scope| {
        let server =
            scope.spawn(|| multi_peer::run_realm(listener, [ALPHA, BETA], &mut app, &stop));
        let mut alpha = realm_ready(address, "FrameAlpha");
        let alpha_id = realm_claimed(&reports, ALPHA);
        send(&mut alpha, ClientMessage::JoinAct(c2s::JoinAct {}));
        send(
            &mut alpha,
            ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
        );
        thread::sleep(Duration::from_millis(300));
        expect_quiet(&mut alpha);
        let closed = Instant::now();
        drop(alpha);
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Retire(alpha_id)
        );
        let noticed = closed.elapsed();
        assert!(
            noticed < Duration::from_secs(2),
            "the parked close was noticed after {noticed:?}"
        );
        assert!(
            reports.try_recv().is_err(),
            "a closed parked JoinAct neither loads nor saves"
        );

        // The seat is free: a new connection claims it and loads once the world is ready.
        grants
            .lock()
            .unwrap()
            .push(realm_grant(ALPHA, "FrameAlpha"));
        let mut again = realm_ready(address, "FrameAlpha");
        let again_id = realm_claimed(&reports, ALPHA);
        pending.store(false, Ordering::Release);
        send(&mut again, ClientMessage::JoinAct(c2s::JoinAct {}));
        expect_packet(
            &mut again,
            Compression::Raw,
            ServerMessage::LoadComplete(s2c::LoadComplete {}),
        );
        assert_eq!(
            reports.recv_timeout(TIMEOUT).unwrap(),
            RealmEvent::Load(again_id)
        );
        stop.request_stop();
        expect_packet(&mut again, Compression::Raw, terminated());
        expect_stopped_exit(&mut again, Compression::Raw);
        server.join().unwrap().unwrap();
    });
    assert!(app.current.is_empty());
}

fn realm_grant(identity: PeerIdentity, name: &str) -> AuthorizedPeer {
    AuthorizedPeer {
        identity,
        ticket: JoinTicket::for_character(0, GAME_TOKEN, name, 0).unwrap(),
    }
}

fn realm_logon(name: &str) -> [u8; 37] {
    GameLogon {
        game_hash: 0,
        game_token: GAME_TOKEN,
        character_class: 0,
        locale: 0,
        character_name: name,
    }
    .encode()
    .unwrap()
}

fn realm_ready(address: SocketAddr, name: &str) -> TcpStream {
    let mut peer = connect(address, Compression::Raw);
    peer.write_all(&realm_logon(name)).unwrap();
    expect_ready(&mut peer, Compression::Raw);
    peer
}

fn realm_claimed(events: &mpsc::Receiver<RealmEvent>, identity: PeerIdentity) -> Peer {
    let RealmEvent::Claim(peer) = events.recv_timeout(TIMEOUT).unwrap() else {
        panic!("expected realm claim for {identity:?}");
    };
    assert_eq!(peer.identity, identity);
    peer
}

fn realm_command(
    socket: &mut TcpStream,
    events: &mpsc::Receiver<RealmEvent>,
    peer: Peer,
    command: &str,
) -> u32 {
    send_chat(socket, command);
    let RealmEvent::Command(sender, frame, payload) = events.recv_timeout(TIMEOUT).unwrap() else {
        panic!("expected realm input on the shared frame clock");
    };
    assert_eq!(sender, peer);
    assert_eq!(payload.as_slice(), command.as_bytes());
    expect_packet(socket, Compression::Raw, reply(frame, command));
    frame
}

#[test]
fn two_peers_share_frames_and_the_remaining_peer_keeps_advancing() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let mut host = Host::start(compression, None);
        let address = host.address;
        let reports = &host.reports;

        let mut alpha = join(address, compression, "FrameAlpha");
        let alpha_id = expect_load(reports, ALPHA);
        let mut beta = join(address, compression, "FrameBeta");
        let beta_id = expect_load(reports, BETA);
        assert!(alpha_id.connection < beta_id.connection);

        let mut duplicate = connect(address, compression);
        duplicate.write_all(&logon("FrameAlpha")).unwrap();
        expect_eof(&mut duplicate);

        // The pongs prove all preceding packets reached each typed input queue.
        // Beta submits first to distinguish connection order from arrival order.
        send_chat(&mut beta, "beta-first");
        ping_barrier(&mut beta, compression);
        send_chat(&mut alpha, "alpha-first");
        send_chat(&mut alpha, "alpha-second");
        ping_barrier(&mut alpha, compression);
        assert!(matches!(reports.try_recv(), Err(mpsc::TryRecvError::Empty)));
        host.step();

        assert_eq!(
            recv(reports),
            Event::Frame(
                1,
                vec![
                    (alpha_id, b"alpha-first".to_vec()),
                    (alpha_id, b"alpha-second".to_vec()),
                    (beta_id, b"beta-first".to_vec()),
                ]
            )
        );
        for message in ["alpha-first", "alpha-second"] {
            expect_packet(&mut alpha, compression, reply(1, message));
        }
        expect_packet(&mut beta, compression, reply(1, "beta-first"));

        send_chat(&mut alpha, "alpha-last");
        send(&mut alpha, ClientMessage::EndGame(c2s::EndGame {}));
        alpha.shutdown(Shutdown::Write).unwrap();
        let (frames, pending_frame) = host.step_to_save(alpha_id, 1);
        let chat_frame = frames
            .iter()
            .find(|(_, inputs)| !inputs.is_empty())
            .unwrap()
            .0;
        assert_eq!(
            frames
                .iter()
                .flat_map(|(_, input)| input)
                .collect::<Vec<_>>(),
            [&(alpha_id, b"alpha-last".to_vec())]
        );
        let last_frame = frames.last().unwrap().0;
        let chat_wire = packet_wire(compression, reply(chat_frame, "alpha-last"));
        let terminated_wire = packet_wire(compression, terminated());
        let mut prefix = vec![0; chat_wire.len() + terminated_wire.len()];
        alpha.read_exact(&mut prefix).unwrap();
        assert!(
            prefix == [chat_wire.as_slice(), &terminated_wire].concat()
                || prefix == [terminated_wire.as_slice(), &chat_wire].concat()
        );
        expect_graceful_exit(&mut alpha, compression);
        expect_quiet(&mut alpha);
        host.release_save();
        expect_eof(&mut alpha);

        // A tick scheduled while the terminal writer was acknowledging Alpha
        // may still be due. Observe it before driving Beta's next command.
        if let Some(frame) = pending_frame {
            assert_eq!(recv(reports), Event::Frame(frame, Vec::new()));
        }
        send_chat(&mut beta, "beta-continues");
        ping_barrier(&mut beta, compression);
        host.step();
        let continuing = pending_frame.unwrap_or(last_frame) + 1;
        assert_eq!(
            recv(reports),
            Event::Frame(continuing, vec![(beta_id, b"beta-continues".to_vec())])
        );
        expect_packet(&mut beta, compression, reply(continuing, "beta-continues"));

        let mut successor = join(address, compression, "FrameAlpha");
        let successor_id = expect_load(reports, ALPHA);
        assert!(successor_id.connection > beta_id.connection);
        host.hold_frame.store(continuing + 1, Ordering::Relaxed);
        host.step();
        assert_eq!(recv(reports), Event::Frame(continuing + 1, Vec::new()));
        host.step();
        send(
            &mut successor,
            ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}),
        );
        // A repeated request stays pending. This ping records activity at the
        // sampled frame time, so the disconnect cannot be emitted on that frame.
        send(
            &mut successor,
            ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}),
        );
        send_chat(&mut successor, "activity");
        ping_barrier(&mut successor, compression);
        host.allow_frame.send(()).unwrap();
        assert_eq!(
            recv(reports),
            Event::Frame(continuing + 2, vec![(successor_id, b"activity".to_vec())])
        );
        expect_packet(
            &mut successor,
            compression,
            reply(continuing + 2, "activity"),
        );
        // With no new eligible activity, the next frame sees positive idle time.
        host.step();
        assert_eq!(recv(reports), Event::Frame(continuing + 3, Vec::new()));
        assert_eq!(recv(reports), Event::Save(successor_id));
        expect_quiet(&mut successor);
        host.release_save();
        expect_packet(&mut successor, compression, terminated());
        expect_eof(&mut successor);

        host.stop.request_stop();
        expect_packet(&mut beta, compression, terminated());
        assert_eq!(recv(reports), Event::Save(beta_id));
        expect_quiet(&mut beta);
        host.release_save();
        expect_stopped_exit(&mut beta, compression);
        host.finish().unwrap();
    }
}

#[test]
fn scheduled_output_fans_out_without_input_and_cancels_on_owner_leave() {
    for compression in [Compression::Raw, Compression::Huffman] {
        // Park the delayed deadlines until the test observes the completed leave.
        let delayed_frame = Arc::new(AtomicU32::new(u32::MAX - 4));
        let mut host = Host::spawn(
            compression,
            None,
            None,
            shared_tickets(),
            false,
            Some(Arc::clone(&delayed_frame)),
        );
        let mut alpha = join(host.address, compression, "FrameAlpha");
        let alpha_id = expect_load(&host.reports, ALPHA);
        let mut beta = join(host.address, compression, "FrameBeta");
        let beta_id = expect_load(&host.reports, BETA);

        host.expect_no_frame_at_current_clock();
        host.step();
        assert_eq!(recv(&host.reports), Event::Frame(1, Vec::new()));
        for peer in [&mut alpha, &mut beta] {
            expect_packet(peer, compression, reply(1, "scheduled for both"));
        }

        send(&mut alpha, ClientMessage::EndGame(c2s::EndGame {}));
        let (frames, pending_frame) = host.step_to_save(alpha_id, 1);
        assert!(frames.iter().all(|(_, inputs)| inputs.is_empty()));
        expect_packet(&mut alpha, compression, terminated());
        expect_graceful_exit(&mut alpha, compression);
        expect_quiet(&mut alpha);
        host.release_save();
        expect_eof(&mut alpha);

        let mut frame = frames.last().map_or(1, |&(frame, _)| frame);
        if let Some(pending_frame) = pending_frame {
            assert_eq!(pending_frame, frame + 1);
            assert_eq!(recv(&host.reports), Event::Frame(pending_frame, Vec::new()));
            frame = pending_frame;
        }
        delayed_frame.store(frame + 1, Ordering::Release);
        for text in ["surviving schedule", "next surviving marker"] {
            frame += 1;
            host.step();
            assert_eq!(recv(&host.reports), Event::Frame(frame, Vec::new()));
            expect_packet(&mut beta, compression, reply(frame, text));
        }

        host.clock.fetch_add(400, Ordering::Release);
        for text in ["first catch-up marker", "second catch-up marker"] {
            frame += 1;
            assert_eq!(recv(&host.reports), Event::Frame(frame, Vec::new()));
            expect_packet(&mut beta, compression, reply(frame, text));
        }
        host.expect_no_frame_at_current_clock();
        host.clock.fetch_add(39, Ordering::Release);
        host.expect_no_frame_at_current_clock();

        host.clock.fetch_add(1, Ordering::Release);
        frame += 1;
        assert_eq!(recv(&host.reports), Event::Frame(frame, Vec::new()));
        expect_packet(&mut beta, compression, reply(frame, "next eligible marker"));
        host.expect_no_frame_at_current_clock();

        host.stop.request_stop();
        expect_packet(&mut beta, compression, terminated());
        assert_eq!(recv(&host.reports), Event::Save(beta_id));
        host.release_save();
        expect_stopped_exit(&mut beta, compression);
        host.finish().unwrap();
    }
}

#[test]
fn stopping_two_ready_peers_frames_shutdown_without_loading_or_saving() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let mut host = Host::start(compression, None);
        let mut alpha = ready(host.address, compression, "FrameAlpha");
        let mut beta = ready(host.address, compression, "FrameBeta");
        let mut waiting = connect(host.address, compression);

        host.stop.request_stop();
        let framed_and_raw: &[u8] = match compression {
            Compression::Raw => &[0xb0, 0x06, 0xb0],
            Compression::Huffman => &[0x03, 0x20, 0x80, 0x02, 0x42, 0xb0],
        };
        for peer in [&mut alpha, &mut beta] {
            expect_wire(peer, framed_and_raw);
            expect_eof(peer);
        }
        expect_wire(&mut waiting, &[0xb0]);
        expect_eof(&mut waiting);
        // finish also checks that no application callback produced a report.
        host.finish().unwrap();
    }
}

#[test]
fn stopping_two_loaded_peers_drains_other_sockets_after_a_save_failure() {
    for compression in [Compression::Raw, Compression::Huffman] {
        for fail_save in [None, Some(ALPHA)] {
            let mut host = Host::start(compression, fail_save);
            let mut alpha = join(host.address, compression, "FrameAlpha");
            let alpha_id = expect_load(&host.reports, ALPHA);
            let mut beta = join(host.address, compression, "FrameBeta");
            let beta_id = expect_load(&host.reports, BETA);
            let mut waiting = connect(host.address, compression);
            host.stop.request_stop();
            expect_packet(&mut alpha, compression, terminated());
            expect_packet(&mut beta, compression, terminated());

            let mut saved = Vec::new();
            for _ in 0..2 {
                let Event::Save(peer) = recv(&host.reports) else {
                    panic!("expected a final save");
                };
                assert!([alpha_id, beta_id].contains(&peer));
                assert!(!saved.contains(&peer));
                saved.push(peer);
                let socket = if peer == alpha_id {
                    &mut alpha
                } else {
                    &mut beta
                };
                expect_quiet(socket);
                expect_quiet(&mut waiting);
                host.release_save();
            }

            if fail_save.is_some() {
                expect_eof(&mut alpha);
            } else {
                expect_stopped_exit(&mut alpha, compression);
            }
            expect_stopped_exit(&mut beta, compression);
            expect_wire(&mut waiting, &[0xb0]);
            expect_eof(&mut waiting);
            match fail_save {
                Some(_) => assert_eq!(
                    host.finish().unwrap_err().to_string(),
                    "fixture save failed"
                ),
                None => host.finish().unwrap(),
            }
        }
    }
}

#[test]
fn hosted_catalogue_tracks_reserved_peers_and_an_accept_limit_drains_normally() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let mut host = Host::start_limited(compression, 4, Some(BETA));
        let mut visitor = connect(host.address, compression);
        send(&mut visitor, ClientMessage::EndGame(c2s::EndGame {}));
        send(&mut visitor, ClientMessage::JoinAct(c2s::JoinAct {}));
        send(&mut visitor, ClientMessage::Disconnect(c2s::Disconnect {}));
        request_catalogue(&mut visitor, compression, Some(0));

        let mut rejected = connect(host.address, compression);
        rejected.write_all(&logon("WrongProfile")).unwrap();
        expect_eof(&mut rejected);

        let mut alpha = ready(host.address, compression, "FrameAlpha");
        request_catalogue(&mut alpha, compression, Some(1));
        request_catalogue(&mut visitor, compression, Some(1));
        complete_join(&mut alpha, compression);
        let alpha_id = expect_load(&host.reports, ALPHA);

        let mut beta = ready(host.address, compression, "FrameBeta");
        send(&mut beta, ClientMessage::EndGame(c2s::EndGame {}));
        ping_barrier(&mut beta, compression);
        request_catalogue(&mut beta, compression, Some(2));
        request_catalogue(&mut alpha, compression, Some(2));
        complete_join(&mut beta, compression);
        let beta_id = expect_load(&host.reports, BETA);
        request_catalogue(&mut visitor, compression, Some(2));
        // TCP can queue another connection in the listener backlog. It must
        // receive no greeting when the host has used all its accepts.
        let mut excess = TcpStream::connect_timeout(&host.address, TIMEOUT).unwrap();
        excess.set_nodelay(true).unwrap();
        excess.set_read_timeout(Some(TIMEOUT)).unwrap();

        for (peer, id) in [(&mut alpha, alpha_id), (&mut beta, beta_id)] {
            send(peer, ClientMessage::EndGame(c2s::EndGame {}));
            expect_packet(peer, compression, terminated());
            expect_graceful_exit(peer, compression);
            assert_eq!(recv(&host.reports), Event::Save(id));
            host.release_save();
            expect_eof(peer);
            let still_reserved = u16::from(id == alpha_id);
            request_catalogue(&mut visitor, compression, Some(still_reserved));
        }
        visitor.shutdown(Shutdown::Write).unwrap();
        expect_eof(&mut visitor);
        host.finish().unwrap();
        expect_closed_without_data(&mut excess);
    }
}

#[test]
fn admitted_paired_peer_ignores_duplicate_logon_through_setup_and_active_session() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let mut host = Host::start_limited(compression, 2, Some(BETA));
        let exact = logon("FrameAlpha");
        let ClientMessage::JoinGame(mut different_token) = ClientMessage::decode(&exact).unwrap()
        else {
            panic!("expected JoinGame");
        };
        different_token.game_id = GAME_TOKEN + 1;
        let different_token = ClientMessage::JoinGame(different_token).encode();
        let repeats = [exact.as_slice(), different_token.as_slice()].concat();

        let mut alpha = ready(host.address, compression, "FrameAlpha");
        let mut setup = repeats.clone();
        setup.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
        alpha.write_all(&setup).unwrap();
        expect_packet(
            &mut alpha,
            compression,
            ServerMessage::LoadComplete(s2c::LoadComplete {}),
        );
        let alpha_id = expect_load(&host.reports, ALPHA);
        request_catalogue(&mut alpha, compression, Some(1));

        let mut beta = join(host.address, compression, "FrameBeta");
        let beta_id = expect_load(&host.reports, BETA);
        alpha.write_all(&repeats).unwrap();
        request_catalogue(&mut alpha, compression, Some(2));
        ping_barrier(&mut alpha, compression);
        ping_barrier(&mut alpha, compression);
        request_catalogue(&mut beta, compression, Some(2));
        ping_barrier(&mut beta, compression);

        for (peer, id) in [(&mut alpha, alpha_id), (&mut beta, beta_id)] {
            send(peer, ClientMessage::EndGame(c2s::EndGame {}));
            expect_packet(peer, compression, terminated());
            expect_graceful_exit(peer, compression);
            assert_eq!(recv(&host.reports), Event::Save(id));
            host.release_save();
            expect_eof(peer);
        }
        host.finish().unwrap();
    }
}

#[test]
fn catalogue_queries_do_not_extend_the_pre_logon_or_join_act_timeout() {
    thread::scope(|scope| {
        for compression in [Compression::Raw, Compression::Huffman] {
            scope.spawn(move || {
                let mut host = Host::start_limited(compression, 2, None);
                let mut visitor = connect(host.address, compression);
                let mut reserved = ready(host.address, compression, "FrameAlpha");
                for peer in [&mut visitor, &mut reserved] {
                    request_catalogue(peer, compression, None);
                }
                thread::sleep(Duration::from_secs(3));
                for peer in [&mut visitor, &mut reserved] {
                    request_catalogue(peer, compression, None);
                }
                // These timeouts cover the original deadlines, but expire before
                // a five-second deadline restarted by the second request.
                thread::scope(|reads| {
                    reads.spawn(|| expect_eof(&mut visitor));
                    reads.spawn(|| expect_eof(&mut reserved));
                });
                host.finish().unwrap();
            });
        }
    });
}

#[test]
fn explicit_stop_still_broadcasts_after_the_accept_limit_is_reached() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let other_name = b"OtherFrames";
        let other_token = GAME_TOKEN + 1;
        let other = AuthorizedPeer {
            identity: BETA,
            ticket: JoinTicket::new(GAME_HASH, other_token, "FrameBeta")
                .unwrap()
                .with_game_name(other_name)
                .unwrap(),
        };
        let options = HostOptions {
            session_limit: NonZeroUsize::new(2),
            advertise: Some(BETA),
        };
        let mut host = Host::spawn(
            compression,
            None,
            Some(options),
            [authorized(ALPHA, "FrameAlpha"), other],
            false,
            None,
        );
        let mut alpha = join(host.address, compression, "FrameAlpha");
        let alpha_id = expect_load(&host.reports, ALPHA);
        let mut visitor = connect(host.address, compression);
        request_catalogue_for(&mut visitor, compression, Some(1), other_name, other_token);

        host.stop.request_stop();
        expect_packet(&mut alpha, compression, terminated());
        assert_eq!(recv(&host.reports), Event::Save(alpha_id));
        expect_quiet(&mut visitor);
        host.release_save();
        expect_stopped_exit(&mut alpha, compression);
        expect_wire(&mut visitor, &[0xb0]);
        expect_eof(&mut visitor);
        host.finish().unwrap();
    }
}

#[test]
fn pipelined_catalogue_waits_for_bootstrap_or_refusal_while_other_peers_can_query() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let bootstrap = ServerMessage::LoadComplete(s2c::LoadComplete {});
        let refusal = s2c::SystemError { error_code: 4 };
        for (load_result, first) in [
            (
                ApplicationLoad::Ready(vec![bootstrap.clone()]),
                Some(bootstrap),
            ),
            (ApplicationLoad::Ready(Vec::new()), None),
            (
                ApplicationLoad::Refused(refusal.clone()),
                Some(ServerMessage::SystemError(refusal)),
            ),
        ] {
            let refused = matches!(load_result, ApplicationLoad::Refused(_));
            let options = HostOptions {
                session_limit: NonZeroUsize::new(2),
                advertise: Some(ALPHA),
            };
            let mut host = Host::spawn(
                compression,
                None,
                Some(options),
                shared_tickets(),
                true,
                None,
            );
            let mut visitor = connect(host.address, compression);
            request_catalogue(&mut visitor, compression, Some(0));
            let mut alpha = ready(host.address, compression, "FrameAlpha");
            let query = ClientMessage::JoinList(c2s::JoinList {}).encode();
            let mut pipelined = ClientMessage::JoinAct(c2s::JoinAct {}).encode();
            pipelined.extend(query);
            alpha.write_all(&pipelined).unwrap();
            let alpha_id = expect_load(&host.reports, ALPHA);
            request_catalogue(&mut visitor, compression, Some(1));
            expect_quiet(&mut alpha);
            host.allow_load.send(load_result).unwrap();

            if let Some(packet) = first {
                expect_packet(&mut alpha, compression, packet);
            }
            if refused {
                expect_closed_without_data(&mut alpha);
            } else {
                expect_catalogue(&mut alpha, compression, Some(1), GAME_NAME, GAME_TOKEN);
                send(&mut alpha, ClientMessage::EndGame(c2s::EndGame {}));
                expect_packet(&mut alpha, compression, terminated());
                expect_graceful_exit(&mut alpha, compression);
                assert_eq!(recv(&host.reports), Event::Save(alpha_id));
                host.release_save();
                expect_eof(&mut alpha);
            }
            request_catalogue(&mut visitor, compression, Some(0));
            visitor.shutdown(Shutdown::Write).unwrap();
            expect_eof(&mut visitor);
            host.finish().unwrap();
        }
    }
}

struct Host {
    address: SocketAddr,
    clock: Arc<AtomicU32>,
    owner_clock_samples: Arc<AtomicU32>,
    stop: StopHandle,
    reports: mpsc::Receiver<Event>,
    allow_save: mpsc::Sender<()>,
    hold_frame: Arc<AtomicU32>,
    allow_frame: mpsc::Sender<()>,
    allow_load: mpsc::Sender<ApplicationLoad>,
    finished: mpsc::Receiver<io::Result<()>>,
    server: Option<thread::JoinHandle<()>>,
}

impl Host {
    fn start(compression: Compression, fail_save: Option<PeerIdentity>) -> Self {
        Self::spawn(compression, fail_save, None, shared_tickets(), false, None)
    }

    fn start_limited(
        compression: Compression,
        attempts: usize,
        advertise: Option<PeerIdentity>,
    ) -> Self {
        Self::spawn(
            compression,
            None,
            Some(HostOptions {
                session_limit: NonZeroUsize::new(attempts),
                advertise,
            }),
            shared_tickets(),
            false,
            None,
        )
    }

    fn spawn(
        compression: Compression,
        fail_save: Option<PeerIdentity>,
        options: Option<HostOptions>,
        authorized: [AuthorizedPeer; 2],
        hold_load: bool,
        delayed_frame: Option<Arc<AtomicU32>>,
    ) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let (events, reports) = mpsc::channel();
        let (allow_save, save_permission) = mpsc::channel();
        let (allow_frame, frame_permission) = mpsc::channel();
        let (allow_load, load_permission) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let clock = Arc::new(AtomicU32::new(EMPTY_WAIT));
        let run_clock = Arc::clone(&clock);
        let owner_clock_samples = Arc::new(AtomicU32::new(0));
        let run_owner_clock_samples = Arc::clone(&owner_clock_samples);
        let hold_frame = Arc::new(AtomicU32::new(0));
        let run_hold = Arc::clone(&hold_frame);
        let stop = StopHandle::default();
        let run_stop = stop.clone();
        let server = thread::spawn(move || {
            let owner = thread::current().id();
            let mut application = Fixture {
                events,
                allow_save: save_permission,
                fail_save,
                hold_frame: run_hold,
                allow_frame: frame_permission,
                report_frames: options.is_none(),
                load_permission: hold_load.then_some(load_permission),
                scheduled: delayed_frame.map(|delayed_frame| ScheduledFanout {
                    subscribers: BTreeSet::new(),
                    pending: Vec::new(),
                    delayed_frame,
                }),
            };
            let result = match options {
                Some(options) => multi_peer::run_with_options(
                    listener,
                    compression,
                    &authorized,
                    &mut application,
                    &run_stop,
                    options,
                ),
                None => multi_peer::run_with_clock(
                    listener,
                    compression,
                    &authorized,
                    &mut application,
                    &run_stop,
                    || {
                        let now = run_clock.load(Ordering::Acquire);
                        if thread::current().id() == owner {
                            run_owner_clock_samples.fetch_add(1, Ordering::Release);
                        }
                        u64::from(now)
                    },
                ),
            };
            let _ = done.send(result);
        });
        Self {
            address,
            clock,
            owner_clock_samples,
            stop,
            reports,
            allow_save,
            hold_frame,
            allow_frame,
            allow_load,
            finished,
            server: Some(server),
        }
    }

    fn step(&self) {
        self.clock.fetch_add(40, Ordering::Release);
    }

    #[track_caller]
    fn expect_no_frame_at_current_clock(&self) {
        // Allow for one sample already in flight, then wait past a gate evaluation.
        // A frame report precedes the owner's next clock read for frame maintenance.
        let target = self.owner_clock_samples.load(Ordering::Acquire) + 3;
        let deadline = Instant::now() + TIMEOUT;
        while self.owner_clock_samples.load(Ordering::Acquire) < target {
            assert!(Instant::now() < deadline, "host did not sample the clock");
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(self.reports.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    fn release_save(&self) {
        self.allow_save.send(()).unwrap();
    }

    fn finish(&mut self) -> io::Result<()> {
        let result = self.finished.recv_timeout(TIMEOUT).unwrap();
        self.server.take().unwrap().join().unwrap();
        assert_eq!(
            self.reports.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        );
        result
    }

    fn step_to_save(&self, peer: Peer, mut frame: u32) -> (Vec<(u32, Commands)>, Option<u32>) {
        let deadline = Instant::now() + TIMEOUT;
        let mut frames = Vec::new();
        self.step();
        let mut step_pending = true;
        loop {
            assert!(
                Instant::now() < deadline,
                "peer did not finalize on a due frame"
            );
            match self.reports.recv_timeout(Duration::from_millis(20)) {
                Ok(Event::Frame(next, inputs)) => {
                    assert!(step_pending, "host advanced without a scheduled tick");
                    step_pending = false;
                    assert_eq!(next, frame + 1);
                    frame = next;
                    frames.push((frame, inputs));
                }
                Ok(Event::Save(saved)) => {
                    assert_eq!(saved, peer);
                    return (frames, step_pending.then_some(frame + 1));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !step_pending {
                        self.step();
                        step_pending = true;
                    }
                }
                event => panic!("unexpected event while waiting for save: {event:?}"),
            }
        }
    }
}

fn shared_tickets() -> [AuthorizedPeer; 2] {
    [
        authorized(ALPHA, "FrameAlpha"),
        authorized(BETA, "FrameBeta"),
    ]
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.request_stop();
    }
}

fn authorized(identity: PeerIdentity, name: &str) -> AuthorizedPeer {
    AuthorizedPeer {
        identity,
        ticket: JoinTicket::new(GAME_HASH, GAME_TOKEN, name)
            .unwrap()
            .with_game_name(GAME_NAME)
            .unwrap(),
    }
}

fn logon(name: &str) -> Vec<u8> {
    GameLogon {
        game_hash: GAME_HASH,
        game_token: GAME_TOKEN,
        character_class: 0,
        locale: 0,
        character_name: name,
    }
    .encode()
    .unwrap()
    .to_vec()
}

fn connect(address: SocketAddr, compression: Compression) -> TcpStream {
    let mut peer = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
    peer.set_nodelay(true).unwrap();
    peer.set_read_timeout(Some(TIMEOUT)).unwrap();
    peer.set_write_timeout(Some(TIMEOUT)).unwrap();
    expect_wire(
        &mut peer,
        &[0xaf, u8::from(compression == Compression::Huffman)],
    );
    peer
}

fn join(address: SocketAddr, compression: Compression, name: &str) -> TcpStream {
    let mut peer = connect(address, compression);
    // Both packets can reach the admission worker in one TCP read.
    let mut packets = logon(name);
    packets.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
    peer.write_all(&packets).unwrap();
    expect_ready(&mut peer, compression);
    expect_packet(
        &mut peer,
        compression,
        ServerMessage::LoadComplete(s2c::LoadComplete {}),
    );
    peer
}

fn ready(address: SocketAddr, compression: Compression, name: &str) -> TcpStream {
    let mut peer = connect(address, compression);
    peer.write_all(&logon(name)).unwrap();
    expect_ready(&mut peer, compression);
    peer
}

fn expect_ready(peer: &mut TcpStream, compression: Compression) {
    // GameFlags with zeroed fields, GameLoading, and LoadSuccessful share one frame.
    let expected: &[u8] = match compression {
        Compression::Raw => &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02],
        Compression::Huffman => &[0x04, 0x7f, 0xf5, 0xc0],
    };
    expect_wire(peer, expected);
}

fn complete_join(peer: &mut TcpStream, compression: Compression) {
    send(peer, ClientMessage::JoinAct(c2s::JoinAct {}));
    expect_packet(
        peer,
        compression,
        ServerMessage::LoadComplete(s2c::LoadComplete {}),
    );
}

#[track_caller]
fn request_catalogue(peer: &mut TcpStream, compression: Compression, active_count: Option<u16>) {
    request_catalogue_for(peer, compression, active_count, GAME_NAME, GAME_TOKEN);
}

#[track_caller]
fn request_catalogue_for(
    peer: &mut TcpStream,
    compression: Compression,
    active_count: Option<u16>,
    game_name: &[u8],
    game_token: u16,
) {
    send(peer, ClientMessage::JoinList(c2s::JoinList {}));
    expect_catalogue(peer, compression, active_count, game_name, game_token);
}

#[track_caller]
fn expect_catalogue(
    peer: &mut TcpStream,
    compression: Compression,
    active_count: Option<u16>,
    name: &[u8],
    game_token: u16,
) {
    if let Some(client_count) = active_count {
        let mut game_name = vec![0; 48];
        game_name[..name.len()].copy_from_slice(name);
        expect_packet(
            peer,
            compression,
            ServerMessage::GameListEntry(s2c::GameListEntry {
                game_name,
                client_count,
                game_id: game_token,
            }),
        );
    }
    expect_packet(
        peer,
        compression,
        ServerMessage::GameListEntry(s2c::GameListEntry {
            game_name: vec![0; 48],
            client_count: 0,
            game_id: u16::MAX,
        }),
    );
}

fn send_chat(peer: &mut TcpStream, message: &str) {
    send(
        peer,
        ClientMessage::Chat(c2s::Chat {
            message: message.as_bytes().to_vec(),
            ..Default::default()
        }),
    );
}

fn reply(frame: u32, text: &str) -> ServerMessage {
    ServerMessage::Chat(s2c::Chat {
        message: format!("{frame}:{text}").into_bytes(),
        ..Default::default()
    })
}

fn terminated() -> ServerMessage {
    ServerMessage::Motion(ServerMotion::Terminated)
}

fn send(peer: &mut TcpStream, packet: ClientMessage) {
    peer.write_all(&packet.encode()).unwrap();
}

#[track_caller]
fn ping_barrier(peer: &mut TcpStream, compression: Compression) {
    send(
        peer,
        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
    );
    expect_packet(
        peer,
        compression,
        ServerMessage::Motion(ServerMotion::Pong { module: 0 }),
    );
}

#[track_caller]
fn expect_load(events: &mpsc::Receiver<Event>, identity: PeerIdentity) -> Peer {
    let Event::Load(peer) = recv(events) else {
        panic!("expected a load event for {identity:?}");
    };
    assert_eq!(peer.identity, identity);
    assert_ne!(peer.connection, ConnectionId(0));
    peer
}

#[track_caller]
fn recv(events: &mpsc::Receiver<Event>) -> Event {
    events.recv_timeout(TIMEOUT).unwrap()
}

fn packet_wire(compression: Compression, packet: ServerMessage) -> Vec<u8> {
    let payload = packet.encode();
    match compression {
        Compression::Raw => payload,
        Compression::Huffman => Codebook::default().deflate_frame(&payload).unwrap(),
    }
}

#[track_caller]
fn expect_packet(peer: &mut TcpStream, compression: Compression, packet: ServerMessage) {
    expect_wire(peer, &packet_wire(compression, packet));
}

#[track_caller]
fn expect_wire(peer: &mut TcpStream, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    peer.read_exact(&mut actual).unwrap();
    assert_eq!(actual, expected);
}

#[track_caller]
fn expect_graceful_exit(peer: &mut TcpStream, compression: Compression) {
    let expected: &[u8] = match compression {
        Compression::Raw => &[0x05, 0x06],
        Compression::Huffman => &[0x03, 0x61, 0x08],
    };
    expect_wire(peer, expected);
}

#[track_caller]
fn expect_stopped_exit(peer: &mut TcpStream, compression: Compression) {
    let expected: &[u8] = match compression {
        Compression::Raw => &[0x06, 0xb0],
        Compression::Huffman => &[0x02, 0x42, 0xb0],
    };
    expect_wire(peer, expected);
    expect_eof(peer);
}

#[track_caller]
fn expect_eof(peer: &mut TcpStream) {
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
}

#[track_caller]
fn expect_closed_without_data(peer: &mut TcpStream) {
    // A listener backlog or an unread pipelined request can cause a TCP reset.
    let read = peer.read(&mut [0]);
    assert!(
        matches!(&read, Ok(0))
            || matches!(&read, Err(error) if matches!(
                error.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            )),
        "socket remained open or sent unexpected data: {read:?}"
    );
}

#[track_caller]
fn expect_quiet(peer: &mut TcpStream) {
    peer.set_nonblocking(true).unwrap();
    let read = peer.read(&mut [0]);
    peer.set_nonblocking(false).unwrap();
    assert!(
        matches!(read, Err(ref error) if error.kind() == io::ErrorKind::WouldBlock),
        "unexpected input during save: {read:?}"
    );
}
