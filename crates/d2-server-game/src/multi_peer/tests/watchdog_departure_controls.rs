use std::{
    net::Shutdown,
    sync::atomic::{AtomicU64, Ordering},
};

use super::*;
use crate::tick::FRAME_MILLIS;

const ACTIVITY: u64 = 400_000;
const LIMIT: u64 = ACTIVITY + 45_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scenario {
    EarlyFin,
    CoDueFin,
    IndependentWriteFailure,
    SelectedWatchdogWriteFailure,
}

#[derive(Debug, Eq, PartialEq)]
enum Lifecycle {
    Save(Peer),
    Departed(Peer, DepartureCause),
}

struct Recorder<'a> {
    events: Vec<Lifecycle>,
    fail_terminal_write: Option<&'a TcpStream>,
}

impl MultiPeerApplication for Recorder<'_> {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        unreachable!()
    }

    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
        unreachable!()
    }

    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        Ok(Vec::new())
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.events.push(Lifecycle::Save(peer));
        if let Some(socket) = self.fail_terminal_write.take() {
            // The local send half fails its next write. The target's input
            // remains open and no client FIN has been sent to the host.
            socket.shutdown(Shutdown::Write)?;
        }
        Ok(())
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: DepartureCause) {
        self.events.push(Lifecycle::Departed(peer, cause));
    }
}

fn ready_target<'scope, 'env: 'scope>(
    scope: &'scope thread::Scope<'scope, 'env>,
    compression: Compression,
    stop: &'env StopHandle,
    clock: &'env (dyn Fn() -> u64 + Sync),
    catalogue: &'env Catalogue<'env>,
) -> (Session<'scope>, TcpStream, TcpStream) {
    // Match the existing active-peer fixture and retain the local write-half
    // handle so write failure is deterministic on both native platforms.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    client.set_read_timeout(Some(TIMEOUT)).unwrap();
    let (socket, _) = listener.accept().unwrap();
    let server_handle = socket.try_clone().unwrap();
    let connection = greet_connection(socket, compression, None).unwrap();
    let mut greeting = [0; 2];
    client.read_exact(&mut greeting).unwrap();
    assert_eq!(
        greeting,
        [0xaf, u8::from(compression == Compression::Huffman)]
    );
    let io = peer::spawn(
        scope,
        connection,
        stop,
        None,
        clock,
        catalogue,
        Instant::now() + ADMISSION_TIMEOUT,
    )
    .unwrap();
    assert!(io.bootstrap(ApplicationLoad::Ready(Vec::new()), false));
    let (written, receipt) = mpsc::channel();
    assert!(io.send(
        Vec::new(),
        vec![ServerMessage::LoadComplete(s2c::LoadComplete {})],
        Some(written),
    ));
    let ready = leave_test_wire(compression, &[vec![0x04]]);
    let mut wire = vec![0; ready.len()];
    client.read_exact(&mut wire).unwrap();
    assert_eq!(wire, ready);
    receipt.recv_timeout(TIMEOUT).unwrap();

    let mut idle = IdleWatchdog::new(clock(), false);
    idle.refresh(ACTIVITY);
    let session = Session {
        registration: 0,
        peer: Peer {
            identity: PeerIdentity(2),
            connection: ConnectionId(23),
        },
        io,
        phase: Phase::Active,
        idle,
        setup_pongs: 0,
        active_pongs: 0,
        loaded: true,
        queue_active_pongs: false,
        load_complete: OwnerLoadComplete::Written,
        movement: OwnerMovement::default(),
        held: Vec::new(),
        deferred_inputs: VecDeque::new(),
        leave_requested: false,
        egress: None,
    };
    assert!(session.ready_observer());
    (session, client, server_handle)
}

#[test]
fn written_ready_watchdog_cause_distinguishes_fin_and_writer_failure() {
    for compression in [Compression::Raw, Compression::Huffman] {
        for scenario in [
            Scenario::EarlyFin,
            Scenario::CoDueFin,
            Scenario::IndependentWriteFailure,
            Scenario::SelectedWatchdogWriteFailure,
        ] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let elapsed = AtomicU64::new(LIMIT - u64::from(FRAME_MILLIS));
            let clock = || elapsed.load(Ordering::Acquire);
            thread::scope(|scope| {
                let (session, mut target, server_handle) =
                    ready_target(scope, compression, &stop, &clock, &catalogue);
                let peer = session.peer;
                let mut sessions = BTreeMap::from([(peer.connection, session)]);
                let mut app = Recorder {
                    events: Vec::new(),
                    fail_terminal_write: (scenario == Scenario::SelectedWatchdogWriteFailure)
                        .then_some(&server_handle),
                };
                let mut gates = HostFrameGates::default();
                let mut dispatch = NormalDispatchGate::default();
                assert!(!gates.poll_active(clock()));
                elapsed.store(LIMIT, Ordering::Release);
                assert!(gates.poll_active(clock()));
                advance_frame(&mut sessions, &mut app, 1, &clock, &stop, &mut dispatch).unwrap();
                assert!(app.events.is_empty());
                assert!(sessions[&peer.connection].ready_observer());

                let owner = &sessions[&peer.connection];
                match scenario {
                    Scenario::EarlyFin | Scenario::CoDueFin => {
                        target.shutdown(Shutdown::Write).unwrap();
                        wait_until(|| owner.io.input_has_ended());
                    }
                    Scenario::IndependentWriteFailure => {
                        server_handle.shutdown(Shutdown::Write).unwrap();
                        let (written, receipt) = mpsc::channel();
                        owner
                            .io
                            .send_observations(vec![exit_successful()], written, None)
                            .unwrap();
                        wait_until(|| owner.io.handler.is_finished());
                        assert_eq!(receipt.try_recv(), Err(TryRecvError::Disconnected));
                        assert!(!owner.io.input_has_ended());
                    }
                    Scenario::SelectedWatchdogWriteFailure => {
                        assert!(owner.ready_observer());
                    }
                }

                let mut drain = Drain::default();
                if scenario == Scenario::IndependentWriteFailure {
                    // The live host retires finished writers before polling a frame.
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        false,
                    );
                    assert!(sessions.is_empty());
                    assert_eq!(
                        app.events,
                        [
                            Lifecycle::Save(peer),
                            Lifecycle::Departed(peer, DepartureCause::Other)
                        ]
                    );
                } else {
                    // Early FIN is collected before expiry. Move its activity stamp
                    // forward while preserving the same next scheduled frame.
                    if scenario == Scenario::EarlyFin {
                        sessions
                            .get_mut(&peer.connection)
                            .unwrap()
                            .idle
                            .refresh(LIMIT);
                    }
                    elapsed.store(LIMIT + u64::from(FRAME_MILLIS), Ordering::Release);
                    assert!(gates.poll_active(clock()));
                    advance_frame(&mut sessions, &mut app, 2, &clock, &stop, &mut dispatch)
                        .unwrap();

                    if scenario == Scenario::SelectedWatchdogWriteFailure {
                        let session = &sessions[&peer.connection];
                        let Phase::Writing {
                            step: Terminal::Disconnect(DepartureCause::Watchdog),
                            ack,
                        } = &session.phase
                        else {
                            panic!("selected watchdog did not enqueue a terminal write");
                        };
                        wait_until(|| session.io.handler.is_finished());
                        assert_eq!(ack.try_recv(), Err(TryRecvError::Disconnected));
                        assert_eq!(app.events, [Lifecycle::Save(peer)]);
                    }
                }

                wait_until(|| {
                    if let Some(session) = sessions.get_mut(&peer.connection) {
                        session.service(&mut app, &stop).unwrap();
                    }
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        false,
                    );
                    sessions.is_empty()
                });
                retire_finished(
                    &mut sessions,
                    &mut app,
                    &mut drain,
                    &stop,
                    &catalogue,
                    false,
                );
                let cause = if scenario == Scenario::SelectedWatchdogWriteFailure {
                    DepartureCause::Watchdog
                } else {
                    DepartureCause::Other
                };
                assert_eq!(
                    app.events,
                    [Lifecycle::Save(peer), Lifecycle::Departed(peer, cause)],
                    "{scenario:?} {compression:?}",
                );
                assert!(drain.error.is_none());
                drop(server_handle);
                let mut wire = Vec::new();
                target.read_to_end(&mut wire).unwrap();
                let expected: &[u8] = match (scenario, compression) {
                    (Scenario::CoDueFin, Compression::Raw) => &[0xb0],
                    (Scenario::CoDueFin, Compression::Huffman) => &[0x03, 0x20, 0x80],
                    _ => &[],
                };
                assert_eq!(wire, expected, "{scenario:?} {compression:?}");
            });
        }
    }
}
