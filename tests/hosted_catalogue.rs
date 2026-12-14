use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

use d2_server::{
    session::{Application, ApplicationLoad, JoinTicket, SessionEnd, run_connection},
    transport::Compression,
};
use d2_gs::{d2gs::GameLogon, d2gs_compression::Codebook, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}, movement::MoveCommand};

const SOCKET_TIMEOUT: Duration = Duration::from_secs(6);

// Expected frames for arena1 at zero and one player, followed by the list terminator.
const UNOCCUPIED_FRAME: &[u8] = &[
    0x10, 0x05, 0x03, 0x20, 0xd6, 0x32, 0x8d, 0x03, 0x21, 0x33, 0xff, 0xff, 0xff, 0xff, 0xff, 0xde,
];
const OCCUPIED_FRAME: &[u8] = &[
    0x11, 0x05, 0x03, 0x20, 0xd6, 0x32, 0x8d, 0x03, 0x21, 0x33, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7b,
    0xc0,
];
const TERMINATOR_FRAME: &[u8] = &[
    0x0b, 0x05, 0x1f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfb, 0x6d, 0x80,
];

// Standalone Pong between logon and JoinAct.
const RAW_PONG: &[u8; 33] = &[
    0x8f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00,
];
const HUFFMAN_PONG: &[u8] = &[0x07, 0x1f, 0x7f, 0xff, 0xff, 0xff, 0xc0];

#[derive(Default)]
struct TestApplication {
    loads: usize,
    saves: usize,
}

impl Application for TestApplication {
    fn game_flags(&self) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.loads += 1;
        Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
            s2c::LoadComplete {},
        )]))
    }

    fn advance(&mut self, _: u32, commands: &[ClientMessage]) -> io::Result<Vec<ServerMessage>> {
        assert!(
            commands.is_empty(),
            "catalogue request reached the application"
        );
        Ok(Vec::new())
    }

    fn save(&mut self) -> io::Result<()> {
        self.saves += 1;
        Ok(())
    }
}

#[test]
fn named_catalogue_matches_golden_framing_through_admission_and_active_session() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let ticket = join_ticket().with_game_name(b"arena1").unwrap();

        let (end, app) = drive(&listener, &ticket, compression, |peer| {
            request_list(peer, compression, 0);
            request_list(peer, compression, 0);
            accepted_logon(peer, compression);
            request_list(peer, compression, 1);

            send(peer, ClientMessage::EndGame(c2s::EndGame {}));
            send(
                peer,
                ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
            );
            expect_wire(
                peer,
                match compression {
                    Compression::Raw => RAW_PONG,
                    Compression::Huffman => HUFFMAN_PONG,
                },
            );
            send(peer, ClientMessage::JoinAct(c2s::JoinAct {}));
            expect_packet(
                peer,
                compression,
                ServerMessage::LoadComplete(s2c::LoadComplete {}),
            );
            request_list(peer, compression, 1);

            leave(peer, compression);
        });
        assert!(matches!(end, SessionEnd::Left));
        assert_eq!((app.loads, app.saves), (1, 1));

        let (end, app) = drive(&listener, &ticket, compression, |peer| {
            request_list(peer, compression, 0);
            peer.write_all(&logon(2).encode().unwrap()).unwrap();
            assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        });
        assert!(matches!(end, SessionEnd::Rejected));
        assert_eq!((app.loads, app.saves), (0, 0));

        let (end, app) = drive(&listener, &ticket, compression, |peer| {
            request_list(peer, compression, 0);
        });
        assert!(matches!(end, SessionEnd::Disconnected));
        assert_eq!((app.loads, app.saves), (0, 0));
    }
}

#[test]
fn scalar_realm_catalogue_reads_one_public_snapshot_in_each_session_phase() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use d2_server::{
        host::StopHandle,
        session::{
            RealmFrameWindow, RealmSessionClaim, run_realm_once_with_game_clock_and_catalogue,
        },
    };

    struct PublishedWindow;

    impl RealmFrameWindow for PublishedWindow {
        fn is_published(&self) -> bool {
            true
        }

        fn finish_vacancy_frame(&mut self, _: u32, _: u32) {}
    }

    struct SharedApplication(Arc<Mutex<TestApplication>>);

    impl Application for SharedApplication {
        fn game_flags(&self) -> s2c::GameFlags {
            self.0.lock().unwrap().game_flags()
        }

        fn load(&mut self) -> io::Result<ApplicationLoad> {
            self.0.lock().unwrap().load()
        }

        fn advance(
            &mut self,
            frame: u32,
            commands: &[ClientMessage],
        ) -> io::Result<Vec<ServerMessage>> {
            self.0.lock().unwrap().advance(frame, commands)
        }

        fn save(&mut self) -> io::Result<()> {
            self.0.lock().unwrap().save()
        }
    }

    type Row = (&'static [u8], u16, u16);
    const SNAPSHOTS: [Option<[Row; 2]>; 6] = [
        Some([(b"before-z", 0, 0x4822), (b"before-a", 3, 0x3010)]),
        None,
        Some([(b"admitted-z", 2, 0x4823), (b"admitted-a", 0, 0x3011)]),
        None,
        Some([(b"active-z", 4, 0x4824), (b"active-a", 1, 0x3012)]),
        None,
    ];

    for compression in [Compression::Raw, Compression::Huffman] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = StopHandle::until_owner_panics();
        let lookup_reads = Arc::new(AtomicUsize::new(0));
        let claims = AtomicUsize::new(0);
        let application = Arc::new(Mutex::new(TestApplication::default()));
        let mut login = logon(1);
        login.game_hash = 0;
        let mut private = Some(
            JoinTicket::for_character(
                login.game_hash,
                login.game_token,
                login.character_name,
                login.character_class,
            )
            .unwrap()
            .with_game_name(b"private-only")
            .unwrap(),
        );
        let catalogue = {
            let lookup_reads = Arc::clone(&lookup_reads);
            move || {
                let read = lookup_reads.fetch_add(1, Ordering::SeqCst);
                SNAPSHOTS[read].map_or([None, None], |rows| {
                    rows.map(|(name, client_count, game_id)| {
                        let mut game_name = vec![0; 48];
                        game_name[..name.len()].copy_from_slice(name);
                        Some(s2c::GameListEntry {
                            game_name,
                            client_count,
                            game_id,
                        })
                    })
                })
            }
        };
        let activity = || {
            let app = application.lock().unwrap();
            (claims.load(Ordering::SeqCst), app.loads, app.saves)
        };

        thread::scope(|scope| {
            let server = scope.spawn(|| {
                run_realm_once_with_game_clock_and_catalogue(
                    &listener,
                    compression,
                    &stop,
                    |request, _| {
                        claims.fetch_add(1, Ordering::SeqCst);
                        let ticket = private.take().expect("only one real claim is expected");
                        assert!(ticket.matches_realm_logon(request));
                        RealmSessionClaim::Accepted(
                            ticket,
                            Box::new(SharedApplication(Arc::clone(&application))),
                        )
                    },
                    &mut PublishedWindow,
                    Some(&catalogue),
                )
            });
            let mut peer = TcpStream::connect_timeout(&address, SOCKET_TIMEOUT).unwrap();
            peer.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
            peer.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
            expect_wire(
                &mut peer,
                &[0xaf, u8::from(compression == Compression::Huffman)],
            );
            assert_eq!(lookup_reads.load(Ordering::SeqCst), 0);
            let codebook = Codebook::default();
            let expect_entry = |peer: &mut TcpStream, name: &[u8], count: u16, game_id: u16| {
                let mut payload = [0; 53];
                payload[0] = 0xb2;
                payload[1..1 + name.len()].copy_from_slice(name);
                payload[49..51].copy_from_slice(&count.to_le_bytes());
                payload[51..53].copy_from_slice(&game_id.to_le_bytes());
                match compression {
                    Compression::Raw => expect_wire(peer, &payload),
                    Compression::Huffman => {
                        expect_wire(peer, &codebook.deflate_frame(&payload).unwrap());
                    }
                }
            };
            let query = |peer: &mut TcpStream, index: usize, expected_activity| {
                send(peer, ClientMessage::JoinList(c2s::JoinList {}));
                if let Some(rows) = SNAPSHOTS[index] {
                    for (name, count, game_id) in rows {
                        expect_entry(peer, name, count, game_id);
                    }
                }
                expect_entry(peer, b"", 0, u16::MAX);
                assert_eq!(lookup_reads.load(Ordering::SeqCst), index + 1);
                assert_eq!(activity(), expected_activity);
            };

            query(&mut peer, 0, (0, 0, 0));
            query(&mut peer, 1, (0, 0, 0));
            peer.write_all(&login.encode().unwrap()).unwrap();
            expect_logon_accepted(&mut peer, compression);
            query(&mut peer, 2, (1, 0, 0));
            query(&mut peer, 3, (1, 0, 0));
            send(&mut peer, ClientMessage::JoinAct(c2s::JoinAct {}));
            expect_packet(
                &mut peer,
                compression,
                ServerMessage::LoadComplete(s2c::LoadComplete {}),
            );
            query(&mut peer, 4, (1, 1, 0));
            query(&mut peer, 5, (1, 1, 0));
            leave(&mut peer, compression);
            server.join().unwrap().unwrap();
        });

        assert_eq!(lookup_reads.load(Ordering::SeqCst), SNAPSHOTS.len());
        assert_eq!(activity(), (1, 1, 1));
    }
}

#[test]
fn admitted_scalar_ignores_duplicate_logon_through_setup_and_active_session() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let ticket = join_ticket().with_game_name(b"arena1").unwrap();
        let exact = logon(1).encode().unwrap();
        let different_token = logon(2).encode().unwrap();
        let repeats = [exact.as_slice(), different_token.as_slice()].concat();

        let (end, app) = drive(&listener, &ticket, compression, |peer| {
            accepted_logon(peer, compression);
            let mut setup = repeats.clone();
            setup.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
            peer.write_all(&setup).unwrap();
            expect_packet(
                peer,
                compression,
                ServerMessage::LoadComplete(s2c::LoadComplete {}),
            );

            peer.write_all(&repeats).unwrap();
            request_list(peer, compression, 1);
            let pong = match compression {
                Compression::Raw => RAW_PONG.as_slice(),
                Compression::Huffman => HUFFMAN_PONG,
            };
            for tick in [1, 2] {
                send(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick, delay: 0 }),
                );
                expect_wire(peer, pong);
            }
            leave(peer, compression);
        });
        assert!(matches!(end, SessionEnd::Left));
        assert_eq!((app.loads, app.saves), (1, 1));
    }
}

#[test]
fn pre_logon_controls_preserve_catalogue_access_and_fin_stays_silent() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (end, app) = drive(&listener, &join_ticket(), Compression::Huffman, |peer| {
        send(peer, ClientMessage::EndGame(c2s::EndGame {}));
        send(peer, ClientMessage::JoinAct(c2s::JoinAct {}));
        send(peer, ClientMessage::Disconnect(c2s::Disconnect {}));
        send(peer, ClientMessage::JoinList(c2s::JoinList {}));
        expect_wire(peer, TERMINATOR_FRAME);
        peer.shutdown(Shutdown::Write).unwrap();
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    });
    assert!(matches!(end, SessionEnd::Disconnected));
    assert_eq!((app.loads, app.saves), (0, 0));

    let (end, app) = drive(&listener, &join_ticket(), Compression::Huffman, |peer| {
        accepted_logon(peer, Compression::Huffman);
        peer.shutdown(Shutdown::Write).unwrap();
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    });
    assert!(matches!(end, SessionEnd::Disconnected));
    assert_eq!((app.loads, app.saves), (0, 0));
}

#[test]
fn an_unnamed_host_returns_only_the_terminator_without_extending_admission() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (end, app) = drive(&listener, &join_ticket(), Compression::Huffman, |peer| {
        // The admission deadline started before the greeting this closure follows, so the
        // schedule counts from here rather than from the first reply: a slow first exchange
        // must not push the second request past the original five seconds.
        let greeted = Instant::now();
        send(peer, ClientMessage::JoinList(c2s::JoinList {}));
        expect_wire(peer, TERMINATOR_FRAME);
        let second_request = greeted + Duration::from_millis(2_500);
        thread::sleep(second_request.saturating_duration_since(Instant::now()));
        send(peer, ClientMessage::JoinList(c2s::JoinList {}));
        expect_wire(peer, TERMINATOR_FRAME);

        // Allow the original five-second deadline to lapse, with no writes racing the close.
        // It falls at most 2.5 s after the second request; a deadline renewed by that request
        // would take five.
        peer.set_read_timeout(Some(Duration::from_millis(4_500))).unwrap();
        let received = peer
            .read(&mut [0])
            .expect("admission did not close normally after repeated catalogue requests");
        assert_eq!(received, 0, "unexpected data after game list terminator");
    });
    assert!(matches!(end, SessionEnd::Rejected));
    assert_eq!((app.loads, app.saves), (0, 0));
}

#[test]
fn advertised_names_fit_the_legacy_field() {
    assert!(join_ticket().with_game_name(b"123456789012345").is_ok());
    for name in [b"".as_slice(), b"x\0y", b"1234567890123456"] {
        assert!(join_ticket().with_game_name(name).is_err());
    }
    let reserved = JoinTicket::new(logon(1).game_hash, u16::MAX, logon(1).character_name).unwrap();
    assert!(reserved.with_game_name(b"arena1").is_err());
}

fn logon(game_token: u16) -> GameLogon<'static> {
    GameLogon {
        game_hash: 52_526,
        game_token,
        character_class: 0,
        locale: 0,
        character_name: "TestCatalogue",
    }
}

fn join_ticket() -> JoinTicket {
    let request = logon(1);
    JoinTicket::new(
        request.game_hash,
        request.game_token,
        request.character_name,
    )
    .unwrap()
}

fn accepted_logon(peer: &mut TcpStream, compression: Compression) {
    peer.write_all(&logon(1).encode().unwrap()).unwrap();
    expect_logon_accepted(peer, compression);
}

fn expect_logon_accepted(peer: &mut TcpStream, compression: Compression) {
    // GameFlags with zeroed fields, GameLoading, and LoadSuccessful share one frame.
    let expected: &[u8] = match compression {
        Compression::Raw => &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02],
        Compression::Huffman => &[0x04, 0x7f, 0xf5, 0xc0],
    };
    expect_wire(peer, expected);
}

fn drive(
    listener: &TcpListener,
    ticket: &JoinTicket,
    compression: Compression,
    exercise: impl FnOnce(&mut TcpStream),
) -> (SessionEnd, TestApplication) {
    // The session runs in this process without a host entry point; take the hosts'
    // above-normal priority so its admission deadline is measured against a running client.
    d2_server::frame_pacing::raise_priority();
    thread::scope(|scope| {
        let mut peer =
            TcpStream::connect_timeout(&listener.local_addr().unwrap(), SOCKET_TIMEOUT).unwrap();
        peer.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        peer.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        let server = scope.spawn(|| {
            let (socket, _) = listener.accept().unwrap();
            let mut app = TestApplication::default();
            let end = run_connection(socket, compression, ticket, &mut app).unwrap();
            (end, app)
        });
        expect_wire(
            &mut peer,
            &[0xaf, u8::from(compression == Compression::Huffman)],
        );
        exercise(&mut peer);
        drop(peer);
        server.join().unwrap()
    })
}

fn send(peer: &mut TcpStream, message: ClientMessage) {
    peer.write_all(&message.encode()).unwrap();
}

fn leave(peer: &mut TcpStream, compression: Compression) {
    send(peer, ClientMessage::EndGame(c2s::EndGame {}));
    expect_wire(
        peer,
        match compression {
            Compression::Raw => &[0xb0, 0x05, 0x06],
            Compression::Huffman => &[0x03, 0x20, 0x80, 0x03, 0x61, 0x08],
        },
    );
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
}

fn request_list(peer: &mut TcpStream, compression: Compression, count: u8) {
    send(peer, ClientMessage::JoinList(c2s::JoinList {}));
    let mut payload = [0; 53];
    payload[0] = 0xb2;
    payload[1..7].copy_from_slice(b"arena1");
    payload[0x31] = count;
    payload[0x33] = 1;
    let frame = if count == 0 {
        UNOCCUPIED_FRAME
    } else {
        OCCUPIED_FRAME
    };
    expect_wire(
        peer,
        if compression == Compression::Huffman {
            frame
        } else {
            &payload
        },
    );
    let mut terminator = [0; 53];
    terminator[0] = 0xb2;
    terminator[0x33..].fill(0xff);
    expect_wire(
        peer,
        if compression == Compression::Huffman {
            TERMINATOR_FRAME
        } else {
            &terminator
        },
    );
}

fn expect_packet(peer: &mut TcpStream, compression: Compression, message: ServerMessage) {
    let expected = message.encode();
    match compression {
        Compression::Raw => expect_wire(peer, &expected),
        Compression::Huffman => {
            expect_wire(peer, &Codebook::default().deflate_frame(&expected).unwrap());
        }
    }
}

#[track_caller]
fn expect_wire(peer: &mut TcpStream, expected: &[u8]) {
    let mut received = vec![0; expected.len()];
    peer.read_exact(&mut received).unwrap();
    assert_eq!(received.as_slice(), expected);
}
