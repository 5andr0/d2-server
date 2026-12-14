//! Fixed two-peer loopback with caller-authored room membership and empty population effects.
use std::{
    cell::RefCell,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    num::NonZeroU32,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use d2_server::{
    admission_readiness::{self, ControlledPlayer, RealizedNeighbor, RoomSnapshot, Waiting},
    host::StopHandle,
    multi_peer::{
        self, AuthorizedPeer, ConnectionId, MultiPeerApplication, Peer, PeerIdentity, PeerInput,
        PeerReply,
    },
    room_population::{self, ActiveRoom, LoadedAct},
    session::{ApplicationLoad, JoinTicket},
    transport::Compression,
};
use d2_gs::{d2gs::GameLogon, d2gs_compression::{CLIENT_INFLATE_LIMIT, Codebook}, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}};

const TIMEOUT: Duration = Duration::from_secs(5);
const OWNER: PeerIdentity = PeerIdentity(17);
const WITNESS: PeerIdentity = PeerIdentity(23);
const LOGICAL_NEAR: [u8; 2] = [31, 47];

fn room(id: u8) -> ActiveRoom<u8> {
    ActiveRoom {
        id,
        initialized: false,
        inactive_restore_processed: false,
    }
}

fn control(owner: Peer, id: u32) -> ControlledPlayer {
    ControlledPlayer {
        owner,
        unit_id: NonZeroU32::new(id).unwrap(),
    }
}

// Server-originated test markers delimit FIFO jobs. Their payload is never an admission input.
fn marker(amount: u8) -> ServerMessage {
    ServerMessage::GoldSmall(s2c::GoldSmall { amount })
}

struct Report {
    frame: u32,
    checks: Vec<(Peer, Result<(), Waiting>)>,
    observers: Vec<Peer>,
}

struct Application {
    act: LoadedAct<(), u8>,
    loaded: Vec<Peer>,
    resolved_owner: Option<ControlledPlayer>,
    checks: RefCell<Vec<(Peer, Result<(), Waiting>)>>,
    reports: mpsc::Sender<Report>,
}

impl MultiPeerApplication for Application {
    fn clock_announced_games(&self) -> bool {
        true
    }

    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        if peer.identity == OWNER {
            self.resolved_owner = Some(control(peer, 81));
        }
        self.loaded.push(peer);
        Ok(ApplicationLoad::Ready(vec![marker(0)]))
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        assert!(inputs.is_empty());
        let [owner, witness] = self.loaded[..] else {
            panic!("both clients must finish JoinAct")
        };
        assert_eq!([owner.identity, witness.identity], [OWNER, WITNESS]);

        // No entrants or objects are authored. Production commits the two room flags.
        room_population::populate_dirty_acts(std::slice::from_mut(&mut self.act), |_, _, _| {});
        match frame {
            1 => {}
            2 => {
                // Add the second realized room during the client update, after the act pass.
                self.act.rooms.push(room(LOGICAL_NEAR[1]));
                self.act.dirty = true;
            }
            3 => self.resolved_owner = Some(control(owner, 82)),
            4 => self.resolved_owner = Some(control(owner, 81)),
            5 | 6 => {}
            _ => panic!("unexpected accepted frame {frame}"),
        }
        Ok(self
            .loaded
            .iter()
            .map(|peer| PeerReply {
                to: peer.connection,
                message: marker(u8::try_from(frame).unwrap()),
            })
            .collect())
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        let realized: Vec<_> = LOGICAL_NEAR
            .iter()
            .filter_map(|id| {
                self.act
                    .rooms
                    .iter()
                    .find(|room| room.id == *id)
                    .map(|room| RealizedNeighbor {
                        room: room.id,
                        initialized: room.initialized,
                    })
            })
            .collect();
        // The second connection has no controlled unit in this fixture.
        let result = admission_readiness::evaluate(
            RoomSnapshot {
                expected_count: LOGICAL_NEAR.len() as u32,
                realized: &realized,
            },
            control(peer, 81),
            || self.resolved_owner.filter(|unit| unit.owner == peer),
        );
        self.checks.borrow_mut().push((peer, result));
        result.is_ok()
    }

    fn observe_ready_peers(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
    ) -> Vec<PeerReply> {
        let observers: Vec<_> = peers.collect();
        let replies = if frame == 6 {
            observers
                .iter()
                .map(|peer| PeerReply {
                    to: peer.connection,
                    message: marker(0xee),
                })
                .collect()
        } else {
            Vec::new()
        };
        self.reports
            .send(Report {
                frame,
                checks: self.checks.take(),
                observers,
            })
            .unwrap();
        replies
    }

    fn save(&mut self, _: Peer) -> io::Result<()> {
        Ok(())
    }
}

struct Client {
    socket: TcpStream,
    book: Option<Codebook>,
}

impl Client {
    fn join(address: SocketAddr, compression: Compression, name: &str) -> Self {
        let socket = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(TIMEOUT)).unwrap();
        let mut client = Self {
            socket,
            book: (compression == Compression::Huffman).then(Codebook::default),
        };
        let mut greeting = [0; 2];
        client.socket.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [0xaf, u8::from(client.book.is_some())]);
        let logon = GameLogon {
            game_hash: 52_526,
            game_token: 1,
            character_class: 0,
            locale: 0,
            character_name: name,
        };
        client.socket.write_all(&logon.encode().unwrap()).unwrap();
        client.expect_group(&[0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0x02]);
        client
            .socket
            .write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
            .unwrap();
        client.expect_group(&[0x19, 0]);
        client
    }

    #[track_caller]
    fn expect_group(&mut self, expected: &[u8]) {
        let decoded = if let Some(book) = &self.book {
            // Every expected group is short. Read precisely one length-prefixed frame.
            let mut size = [0];
            self.socket.read_exact(&mut size).unwrap();
            assert!((2..=0xef).contains(&size[0]));
            let mut payload = vec![0; usize::from(size[0]) - 1];
            self.socket.read_exact(&mut payload).unwrap();
            book.inflate(&payload, CLIENT_INFLATE_LIMIT).unwrap()
        } else {
            let mut bytes = vec![0; expected.len()];
            self.socket.read_exact(&mut bytes).unwrap();
            bytes
        };
        assert_eq!(decoded, expected);
    }

    fn expect_shutdown(&mut self) {
        self.expect_group(&[0xb0]);
        self.expect_group(&[0x06]);
        let mut tail = Vec::new();
        self.socket.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, [0xb0]); // Unframed broadcast, followed by TCP EOF.
    }
}

struct StopOnDrop<'a>(&'a StopHandle);
impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.request_stop();
    }
}

fn exercise(compression: Compression) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let authorized =
        [(OWNER, "ProbeOwner"), (WITNESS, "ProbeWitness")].map(|(identity, name)| AuthorizedPeer {
            identity,
            ticket: JoinTicket::new(52_526, 1, name).unwrap(),
        });
    let clock = AtomicU64::new(0);
    let stop = StopHandle::default();
    let (reports, received) = mpsc::channel();

    thread::scope(|scope| {
        let host = scope.spawn(|| {
            let mut app = Application {
                act: LoadedAct {
                    id: (),
                    dirty: true,
                    rooms: vec![room(LOGICAL_NEAR[0])],
                },
                loaded: Vec::new(),
                resolved_owner: None,
                checks: RefCell::default(),
                reports,
            };
            multi_peer::run_with_clock(listener, compression, &authorized, &mut app, &stop, || {
                clock.load(Ordering::Acquire)
            })
            .unwrap();
        });
        let _cleanup = StopOnDrop(&stop);
        let mut owner_socket = Client::join(address, compression, "ProbeOwner");
        let mut witness_socket = Client::join(address, compression, "ProbeWitness");
        // The announced gate has sampled zero since before the first admission. Each
        // increment admits exactly one frame. Neither client writes again.
        // Fixed listener allocates IDs from one; the first JoinAct finishes before
        // the witness even connects. Expected routing is independent of callback data.
        let owner = Peer {
            identity: OWNER,
            connection: ConnectionId(1),
        };
        let witness = Peer {
            identity: WITNESS,
            connection: ConnectionId(2),
        };
        for frame in 1..=6u8 {
            clock.store(u64::from(frame) * 40, Ordering::Release);
            let report = received.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(report.frame, u32::from(frame));
            let unresolved = Err(Waiting::ControlledPlayerUnresolved);
            let expected = match frame {
                1 => Err(Waiting::CountMismatch {
                    expected: 2,
                    realized: 1,
                }),
                2 => Err(Waiting::UninitializedNeighbor { index: 1 }),
                3 => unresolved,
                _ => Ok(()),
            };
            if frame <= 4 {
                let witness_result = if frame <= 2 { expected } else { unresolved };
                assert_eq!(
                    report.checks,
                    [(owner, expected), (witness, witness_result)]
                );
                assert!(
                    report.observers.is_empty(),
                    "premature observer on frame {frame}"
                );
            } else {
                assert_eq!(report.checks, [(witness, unresolved)]);
                if frame == 5 {
                    // This collection may race the writer's receipt following its frame-4 marker.
                    assert!(report.observers.is_empty() || report.observers == [owner]);
                } else {
                    // Reading frame 5's separate FIFO job below precedes releasing frame 6.
                    // The writer had to complete and acknowledge the frame-4 job first.
                    assert_eq!(report.observers, [owner]);
                }
            }

            if frame == 4 {
                owner_socket.expect_group(&[0x04]);
            }
            owner_socket.expect_group(&[0x19, frame]);
            witness_socket.expect_group(&[0x19, frame]);
            if frame == 6 {
                owner_socket.expect_group(&[0x19, 0xee]);
            }
        }
        stop.request_stop();
        owner_socket.expect_shutdown();
        witness_socket.expect_shutdown();
        host.join().unwrap();
    });
}

#[test]
fn idle_admission_over_raw() {
    exercise(Compression::Raw);
}

#[test]
fn idle_admission_over_huffman() {
    exercise(Compression::Huffman);
}
