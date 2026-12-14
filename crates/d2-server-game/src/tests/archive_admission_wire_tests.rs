//! Fixed-host, command-free admission from one authored archive world.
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

use crate::archive_admission;
use crate::preset_resources::{
    archive_runtime::{ArchiveRoomRuntime, ArchiveRoomTopology, InstalledRoomSlab},
    room_graph::{LogicalRoom, OpenBorderVis, RoomId, VisSlotResult},
};
use crate::{
    admission_readiness::ControlledPlayer,
    host::StopHandle,
    multi_peer::{
        self, AuthorizedPeer, ConnectionId, MultiPeerApplication, Peer, PeerIdentity, PeerInput,
        PeerReply,
    },
    room_population::{ActiveRoom, LoadedAct, populate_dirty_acts},
    session::{ApplicationLoad, JoinTicket},
    transport::Compression,
};
use d2_gs::{d2gs::GameLogon, d2gs_compression::{CLIENT_INFLATE_LIMIT, Codebook}, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}};

const TIMEOUT: Duration = Duration::from_secs(5);
const OWNER: Peer = Peer {
    identity: PeerIdentity(17),
    connection: ConnectionId(1),
};
const WITNESS: Peer = Peer {
    identity: PeerIdentity(23),
    connection: ConnectionId(2),
};

fn room(index: usize, x: i32) -> LogicalRoom {
    LogicalRoom {
        id: RoomId {
            level: 914,
            room: index,
        },
        origin: [x, 0],
        size: [1, 1],
        flags: 0,
    }
}

fn links(ids: &[RoomId]) -> OpenBorderVis {
    OpenBorderVis {
        near_rooms: ids.to_vec(),
        slots: std::array::from_fn(|_| VisSlotResult::Inactive),
    }
}

fn slab(room: LogicalRoom, cells: &'static [u16; 25]) -> InstalledRoomSlab<'static> {
    InstalledRoomSlab {
        id: room.id,
        origin: room.origin.map(|tile| tile * 5),
        size: [5, 5],
        cells,
    }
}

fn row(room: LogicalRoom) -> ActiveRoom<RoomId> {
    ActiveRoom {
        id: room.id,
        initialized: false,
        inactive_restore_processed: false,
    }
}

fn marker(amount: u8) -> ServerMessage {
    ServerMessage::GoldSmall(s2c::GoldSmall { amount })
}

struct Report {
    millis: u32,
    checks: Vec<(Peer, bool, bool)>, // (recipient, control resolver called, gate passed)
    observers: Vec<Peer>,
}

struct Application<'a> {
    graph: [ArchiveRoomTopology<'a>; 3],
    runtime: ArchiveRoomRuntime<'a>,
    population: LoadedAct<(), RoomId>,
    current: Option<RoomId>,
    assigned: Option<ControlledPlayer>,
    resolved: Option<ControlledPlayer>,
    loaded: Vec<Peer>,
    checks: RefCell<Vec<(Peer, bool, bool)>>,
    observers: Vec<Peer>,
    reports: mpsc::Sender<Report>,
}

impl Application<'_> {
    fn install(&mut self, room: LogicalRoom) -> io::Result<()> {
        self.runtime.install(&self.graph, slab(room, &[0; 25]))?;
        self.population.rooms.insert(0, row(room));
        self.population.dirty = true;
        Ok(())
    }
}

impl MultiPeerApplication for Application<'_> {
    fn clock_announced_games(&self) -> bool {
        true
    }

    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        if peer.identity == OWNER.identity {
            let unit = ControlledPlayer {
                owner: peer,
                unit_id: NonZeroU32::new(503).unwrap(),
            };
            self.assigned = Some(unit);
            self.resolved = Some(unit);
        }
        self.loaded.push(peer);
        Ok(ApplicationLoad::Ready(vec![marker(0)]))
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        assert!(inputs.is_empty());
        assert_eq!(self.loaded, [OWNER, WITNESS]);
        let a = self.graph[0].room;
        let b = self.graph[1].room;
        let c = self.graph[2].room;
        let assigned = self.assigned.unwrap();

        // B is installed before the population pass. On frame 2 every realized
        // room is initialized, while the placement room still lacks neighbor C.
        if frame == 2 {
            self.install(b)?;
        }
        // Production commits the population flags. The rooms have no authored occupants.
        populate_dirty_acts(std::slice::from_mut(&mut self.population), |_, _, _| {});
        match frame {
            1 => {
                let err = self.runtime.place(a.id, a.origin).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::NotFound);
                assert!(self.current.is_none());
            }
            2 => {
                let placed = self.runtime.place(a.id, a.origin)?;
                assert_eq!((placed.room, placed.subtile), (b.id, [6, 3]));
                self.current = Some(placed.room);
                assert!(self.population.rooms.iter().all(|r| r.initialized));
                assert_eq!(
                    self.runtime.neighbors(b.id),
                    Some((&[a.id, b.id, c.id][..], &[a.id, b.id][..]))
                );
            }
            3 => {
                self.install(c)?;
                let all = [a.id, b.id, c.id];
                assert_eq!(self.runtime.neighbors(b.id), Some((&all[..], &all[..])));
                assert_eq!(
                    self.population
                        .rooms
                        .iter()
                        .map(|r| (r.id, r.initialized))
                        .collect::<Vec<_>>(),
                    [(c.id, false), (b.id, true), (a.id, true)]
                );
            }
            4 => {
                assert!(self.population.rooms.iter().all(|r| r.initialized));
                // Same unit and stable identity, different connection lifetime.
                self.resolved = Some(ControlledPlayer {
                    owner: Peer {
                        connection: ConnectionId(91),
                        ..assigned.owner
                    },
                    ..assigned
                });
            }
            5 => self.resolved = Some(assigned),
            6 | 7 => {}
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
        let mut looked_up = false;
        let ready = archive_admission::owner_ready_for_load_complete(
            peer,
            self.assigned.unwrap(),
            self.current,
            &self.runtime,
            &self.population,
            || {
                looked_up = true;
                self.resolved
            },
        );
        self.checks.borrow_mut().push((peer, looked_up, ready));
        ready
    }

    fn observe_ready_peers(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
    ) -> Vec<PeerReply> {
        self.observers = peers.collect();
        if frame == 7 {
            self.observers
                .iter()
                .map(|peer| PeerReply {
                    to: peer.connection,
                    message: marker(0xee),
                })
                .collect()
        } else {
            Vec::new()
        }
    }

    fn finish_announced_frame(&mut self, millis: u32) {
        self.reports
            .send(Report {
                millis,
                checks: self.checks.take(),
                observers: std::mem::take(&mut self.observers),
            })
            .unwrap();
    }

    fn save(&mut self, _: Peer) -> io::Result<()> {
        Ok(())
    }
}

// The test client reads the greeting before sending its logon.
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
        [(OWNER, "ProbeOwner"), (WITNESS, "ProbeWitness")].map(|(peer, name)| AuthorizedPeer {
            identity: peer.identity,
            ticket: JoinTicket::new(52_526, 1, name).unwrap(),
        });
    let clock = AtomicU64::new(0);
    let stop = StopHandle::default();
    let (reports, received) = mpsc::channel();

    thread::scope(|scope| {
        let host = scope.spawn(|| {
            let a = room(7, 0);
            let b = room(2, 1);
            let c = room(9, 2);
            let a_near = links(&[a.id, b.id]);
            let b_near = links(&[a.id, b.id, c.id]);
            let c_near = links(&[b.id, c.id]);
            let graph = [(a, &a_near), (b, &b_near), (c, &c_near)].map(|(room, near)| {
                ArchiveRoomTopology {
                    room,
                    near: Some(near),
                }
            });
            let runtime = ArchiveRoomRuntime::project(&graph, &[slab(a, &[1; 25])]).unwrap();
            let mut app = Application {
                graph,
                runtime,
                population: LoadedAct {
                    id: (),
                    dirty: true,
                    rooms: vec![row(a)],
                },
                current: None,
                assigned: None,
                resolved: None,
                loaded: Vec::new(),
                checks: RefCell::default(),
                observers: Vec::new(),
                reports,
            };
            multi_peer::run_with_clock(listener, compression, &authorized, &mut app, &stop, || {
                clock.load(Ordering::Acquire)
            })
            .unwrap();
        });
        let _cleanup = StopOnDrop(&stop);
        let mut owner = Client::join(address, compression, "ProbeOwner");
        let mut witness = Client::join(address, compression, "ProbeWitness");

        // JoinAct bootstrap bytes establish both sessions while the clock is zero.
        // Release one due frame only after dispatch and both streams' previous markers.
        for frame in 1..=7u8 {
            let millis = u32::from(frame) * 40;
            clock.store(u64::from(millis), Ordering::Release);
            let report = received
                .recv_timeout(TIMEOUT)
                .expect("announced frame did not finish");
            assert_eq!(report.millis, millis);
            let denied_witness = (WITNESS, false, false);
            if frame <= 5 {
                assert_eq!(
                    report.checks,
                    [(OWNER, frame >= 4, frame == 5), denied_witness]
                );
                assert!(report.observers.is_empty());
            } else {
                assert_eq!(report.checks, [denied_witness]);
                if frame == 6 {
                    // Bytes of the frame-5 job can reach us before its completion signal.
                    assert!(report.observers.is_empty() || report.observers == [OWNER]);
                } else {
                    // The writer acknowledged frame 5 before starting the frame-6
                    // marker we already read. The host samples that receipt on input collection.
                    assert_eq!(report.observers, [OWNER]);
                }
            }
            if frame == 5 {
                owner.expect_group(&[0x04]);
            }
            owner.expect_group(&[0x19, frame]);
            witness.expect_group(&[0x19, frame]);
            if frame == 7 {
                owner.expect_group(&[0x19, 0xee]);
            }
        }

        stop.request_stop();
        owner.expect_shutdown();
        witness.expect_shutdown();
        host.join().unwrap();
    });
}

#[test]
fn archive_admission_over_raw() {
    exercise(Compression::Raw);
}

#[test]
fn archive_admission_over_huffman() {
    exercise(Compression::Huffman);
}
