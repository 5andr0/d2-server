use super::*;

use OwnerMovementMode::{Neutral, Run, Walk};
use crate::session::{self, SessionEnd};

const ROOM: AuthoredRoom = AuthoredRoom {
    entry: [85, 116],
    ..WALK_ROOM
};
const RUN_EAST: &[u8] = &[0x03, 89, 0, 116, 0];
const ARRIVAL: &[u8] = &[0x96, 29, 0x80, 0x2c, 0, 0x3a, 0, 0, 0];

#[derive(Debug, PartialEq, Eq)]
struct Report {
    frame: u64,
    opcodes: Vec<u8>,
    mode: OwnerMovementMode,
    position: [u16; 2],
    destination: Option<[u16; 2]>,
    stamina_q8: Option<u32>,
    output: Vec<u8>,
}

#[derive(Debug)]
enum Event {
    Loaded,
    BeforeFirstWrite(Report),
    ReadinessApproved,
    Ready(Report),
}

struct FrameProbe<'a> {
    app: &'a mut CharacterAdmission,
    events: mpsc::Sender<Event>,
    resume: mpsc::Receiver<()>,
    require_first_frame_exit: bool,
}

impl FrameProbe<'_> {
    fn pause(&self, event: Event) -> io::Result<()> {
        self.events.send(event).map_err(io::Error::other)?;
        self.resume.recv_timeout(PAUSE_TIMEOUT).map_err(io::Error::other)
    }

    fn report(&self, frame: u64, commands: &[ClientMessage], replies: &[ServerMessage]) -> Report {
        let owner = self.app.ready_owner().expect("loaded scalar owner");
        Report {
            frame,
            opcodes: commands.iter().map(ClientMessage::opcode).collect(),
            mode: owner.movement_mode,
            position: owner.placement.position,
            destination: owner.walk_destination,
            stamina_q8: owner.town_stamina_q8,
            output: replies.iter().flat_map(ServerMessage::encode).collect(),
        }
    }
}

impl Application for FrameProbe<'_> {
    fn game_flags(&self) -> s2c::GameFlags {
        self.app.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        let bootstrap = self.app.load()?;
        self.pause(Event::Loaded)?;
        Ok(bootstrap)
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        let ready = self.app.owner_ready_for_load_complete();
        if self.require_first_frame_exit && ready {
            let _ = self.events.send(Event::ReadinessApproved);
        }
        ready
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        if self.require_first_frame_exit && frame != 1 {
            return Err(io::Error::other(format!(
                "failed readiness write reached generic frame {frame}"
            )));
        }
        let replies = self.app.advance(frame, commands)?;
        if frame == 1 {
            self.pause(Event::BeforeFirstWrite(self.report(
                u64::from(frame),
                commands,
                &replies,
            )))?;
        }
        Ok(replies)
    }

    fn advance_ready_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        let replies = self.app.advance_ready_owner(frame, commands)?;
        self.pause(Event::Ready(self.report(frame, commands, &replies)))?;
        Ok(replies)
    }

    fn queue_active_pongs(&self) -> bool {
        self.app.queue_active_pongs()
    }
    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.app.leave_precedes_pending_hotkeys()
    }
    fn queue_graceful_leave_replies(&self) -> bool {
        self.app.queue_graceful_leave_replies()
    }
    fn save_periodic(&mut self) -> io::Result<()> {
        self.app.save_periodic()
    }
    fn save(&mut self) -> io::Result<()> {
        self.app.save()
    }
}

#[track_caller]
fn expect_report(
    report: Report,
    frame: u64,
    opcodes: &[u8],
    mode: OwnerMovementMode,
    x: u16,
    goal: Option<u16>,
    output: &[u8],
) {
    assert_eq!(
        report,
        Report {
            frame,
            opcodes: opcodes.to_vec(),
            mode,
            position: [x, 116],
            destination: goal.map(|x| [x, 116]),
            stamina_q8: Some(29 << 8),
            output: output.to_vec(),
        }
    );
}

// While the only reader is paused, prove that all literal bytes reached its
// receive queue. Peeking does not consume any part of the production input.
fn queue_literal(peer: &mut Inbound<TcpStream>, inspection: &TcpStream, bytes: &[u8]) {
    peer.write_all(bytes).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let mut pending = vec![0; bytes.len()];
    loop {
        match inspection.peek(&mut pending) {
            Ok(0) => panic!("host input closed before reading {bytes:x?}"),
            Ok(n) if n == bytes.len() => {
                assert_eq!(pending, bytes);
                return;
            }
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => panic!("host input inspection failed: {error}"),
        }
        assert!(
            Instant::now() < deadline,
            "host input did not arrive: {bytes:x?}"
        );
        thread::yield_now();
    }
}

fn expect_quiet(peer: &mut Inbound<TcpStream>) {
    peer.get_ref().set_nonblocking(true).unwrap();
    let next = peer.read(&mut [0]);
    peer.get_ref().set_nonblocking(false).unwrap();
    assert_eq!(
        next.expect_err("unexpected wire data or EOF").kind(),
        io::ErrorKind::WouldBlock
    );
}

enum ReadinessWrite {
    Deliver,
    Fail,
}

fn exercise(readiness_write: ReadinessWrite) {
    let (data, original) = prepared_idle_status_data_and_save();
    let path = data.path().join("movement.d2s");
    fs::write(&path, &original).unwrap();
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    let (ticket, mut app) = CharacterAdmission::open_with_prepared_idle_status(
        &path,
        HASH,
        TOKEN,
        &mut archives,
        ROOM.spec(Some(AUTHORED_ACT)),
        NonZeroU64::new(4).unwrap(),
    )
    .unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();

    thread::scope(|scope| {
        let (inspected, inspection) = mpsc::channel();
        let (events, observed) = mpsc::channel();
        let (permit, resume) = mpsc::channel();
        let (completed, completion) = mpsc::channel();
        let require_first_frame_exit = matches!(readiness_write, ReadinessWrite::Fail);
        let application = &mut app;
        let server = scope.spawn(move || -> io::Result<SessionEnd> {
            let deadline = Instant::now() + TIMEOUT;
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::yield_now()
                    }
                    Err(error) => return Err(error),
                }
            };
            socket.set_nonblocking(false)?;
            inspected
                .send(socket.try_clone()?)
                .map_err(io::Error::other)?;
            let result = session::run_connection(
                socket,
                Compression::Raw,
                &ticket,
                &mut FrameProbe {
                    app: application,
                    events,
                    resume,
                    require_first_frame_exit,
                },
            );
            if require_first_frame_exit {
                let _ = completed.send(Instant::now());
            }
            result
        });

        let mut peer = begin_hosted_logon(address, Compression::Raw, NAME);
        let socket = inspection.recv_timeout(TIMEOUT).unwrap();
        peer.write_all(&[0x6b]).unwrap(); // JoinAct
        let event = || observed.recv_timeout(TIMEOUT).unwrap();
        assert!(matches!(event(), Event::Loaded));
        queue_literal(&mut peer, &socket, RUN_EAST);
        permit.send(()).unwrap();

        // The shared logon helper consumed the greeting and admission trio.
        // Consume the production JoinAct bootstrap through its final reassignment.
        for opcode in [0x59, 0xaa, 0x76, 0x94, 0x0b, 0x5f, 0x7b] {
            assert_eq!(receive_frame(&mut peer)[0], opcode);
        }
        expect_act_setup(&mut peer, AUTHORED_ACT);
        expect_room_visibility(&mut peer, ROOM.tile, true);
        expect_reassign(&mut peer, 1, ROOM.entry);
        let Event::BeforeFirstWrite(first) = event() else {
            panic!("missing pre-writer frame");
        };
        expect_report(first, 1, &[0x03], Neutral, 85, None, &[]);
        expect_quiet(&mut peer);

        match readiness_write {
            ReadinessWrite::Fail => {
                // Both handles refer to the same endpoint. Its next real write is 04.
                socket.shutdown(Shutdown::Write).unwrap();
                drop(socket);
                let deadline = Instant::now() + TIMEOUT;
                permit.send(()).unwrap();
                drop(permit);
                let ended =
                    completion.recv_timeout(deadline.saturating_duration_since(Instant::now()));
                if !matches!(ended, Ok(at) if at <= deadline) {
                    // Closing the peer also wakes a session parked in a socket read.
                    // Scope joins only after the client and the callback permit are gone.
                    let _ = peer.get_ref().shutdown(Shutdown::Both);
                    drop(peer);
                    panic!("session did not finish the failed readiness frame in time: {ended:?}");
                }
                let wire_end = peer.read(&mut [0]);
                drop(peer);
                let end = server.join().unwrap().unwrap();
                assert!(matches!(end, SessionEnd::Transport(_)), "{end:?}");
                assert!(matches!(observed.try_recv(), Ok(Event::ReadinessApproved)));
                assert!(matches!(
                    observed.try_recv(),
                    Err(mpsc::TryRecvError::Disconnected)
                ));
                assert_eq!(wire_end.unwrap(), 0, "data after failed readiness write");
            }
            ReadinessWrite::Deliver => {
                permit.send(()).unwrap();
                assert_eq!(receive_frame(&mut peer), [0x04]);
                let ready = |frame, opcodes: &[u8], mode, x, goal, output: &[u8]| {
                    let Event::Ready(report) = event() else {
                        panic!("expected ready-owner frame {frame}");
                    };
                    expect_report(report, frame, opcodes, mode, x, goal, output);
                };
                ready(2, &[], Neutral, 85, None, &[]);
                expect_quiet(&mut peer);
                for (frame, input, mode, x) in [
                    (3, RUN_EAST, Run, 86),
                    (4, &[0x54][..], Walk, 87),
                    (5, &[0x53][..], Run, 88),
                ] {
                    queue_literal(&mut peer, &socket, input);
                    permit.send(()).unwrap();
                    ready(frame, &input[..1], mode, x, Some(89), &[]);
                    expect_quiet(&mut peer);
                }
                permit.send(()).unwrap();
                ready(6, &[], Neutral, 89, None, ARRIVAL);
                permit.send(()).unwrap();
                assert_eq!(receive_frame(&mut peer), ARRIVAL);
                ready(7, &[], Neutral, 89, None, &[]);
                expect_quiet(&mut peer);
                queue_literal(&mut peer, &socket, &[0x69]); // EndGame
                drop(socket); // Let the owning connection close the final handle.
                permit.send(()).unwrap();
                expect_leave(&mut peer);
                let end = server.join().unwrap().unwrap();
                assert!(matches!(end, SessionEnd::Left), "{end:?}");
                assert!(matches!(
                    observed.try_recv(),
                    Err(mpsc::TryRecvError::Disconnected)
                ));
            }
        }
    });
    assert_released(&app);
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn raw_tcp_ingress_routes_run_stop_start_only_after_the_readiness_write() {
    exercise(ReadinessWrite::Deliver);
}

#[test]
fn raw_tcp_failed_readiness_write_releases_the_owner_before_any_movement_callback() {
    exercise(ReadinessWrite::Fail);
}
