use std::{
    fs, io,
    io::{Read as _, Write as _},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use d2_save::{save_header::{MAGIC, VERSION, checksum}, save_sections::{CharStat, STATS_OFFSET, encode_stats}};
use crate::{
    data_source::DataSource,
    host,
    multi_peer::{self, DepartureCause, MultiPeerApplication, Peer, PeerInput, PeerReply},
    session::ApplicationLoad,
    tick::FRAME_MILLIS,
    transport::Compression,
};
use d2_gs::{d2gs::GameLogon, d2gs_compression::Inbound, d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c, s2c_frame_len}, movement::MoveCommand};
use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

use super::super::{
    PRIMARY_CHARACTER, PairedCharacterAdmission, PreparedActSpec, PreparedPresetVariant,
    PreparedRoomSpec, SECONDARY_CHARACTER, SKILL_COUNT, hotkeys,
};
use crate::{
    character::placement_tests::{expect_foreign_level, expect_roster_join_announcement},
    preset_resources::fixtures::authored_character_archives,
};

const HASH: u32 = 1256;
const TOKEN: u16 = 23;
const TIMEOUT: Duration = Duration::from_secs(5);
const NAMES: [&str; 2] = ["QuietParty", "OtherParty"];
const LEVELS: [u16; 2] = [37, 31];
const ENTRIES: [[u16; 2]; 2] = [[87, 118], [88, 118]];
const NO_PARTY: u16 = u16::MAX;
const ACT: PreparedActSpec = PreparedActSpec {
    map_seed: 1,
    object_seed: 2,
    environment_cycle: 3,
    environment_ticks: 27,
    eclipse: true,
};

type Client = Inbound<TcpStream>;

fn saved_character(seat: usize) -> Vec<u8> {
    let name = NAMES[seat].as_bytes();
    let mut bytes = vec![0; STATS_OFFSET];
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
    bytes[20..20 + name.len()].copy_from_slice(name);
    bytes[43] = 1;
    bytes[0x2a] = SKILL_COUNT as u8;
    for record in bytes[hotkeys::HOTKEYS].chunks_exact_mut(4) {
        record[..2].copy_from_slice(&u16::MAX.to_le_bytes());
    }
    bytes[0x38..0x3c].copy_from_slice(&[0, 0x80, 0, 0]);
    bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
    bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
    for offset in [641, 665, 689] {
        bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
    }
    bytes[713..717].copy_from_slice(&[1, 0x77, 0x34, 0]);
    bytes.extend(
        encode_stats(
            &[CharStat {
                id: 12,
                param: 0,
                value: u32::from(LEVELS[seat]),
            }],
            |id| (id == 12).then_some((7, 0)),
        )
        .unwrap(),
    );
    bytes.extend_from_slice(b"if");
    bytes.extend([0; SKILL_COUNT]);
    bytes.extend_from_slice(b"JM\0\0JM\0\0");
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    bytes
}

fn add_level_table(path: &Path) {
    let mut archive = MpqArchive::create(path.join("d2exp.mpq"), CreateOptions::default()).unwrap();
    let stats = b"ID\tStat\tCSvBits\tCSvParam\tCSvSigned\tSave Bits\tfMin\top\top stat1\top stat2\top stat3\tSend Bits\tSend Param Bits\tSigned\n\
        12\tlevel\t7\t0\t0\t0\t0\t0\t\t\t\t8\t0\t0\n\
        172\talignment\t0\t0\t0\t0\t0\t0\t\t\t\t2\t0\t0\n";
    archive
        .add_file_from_bytes(
            r"data\global\excel\itemstatcost.txt",
            stats,
            AddFileOptions::default(),
        )
        .unwrap();
}

fn receive_frame(client: &mut Client) -> Vec<u8> {
    let mut frame = Vec::new();
    while frame.len() < 512 {
        let mut next = [0];
        client.read_exact(&mut next).unwrap();
        frame.push(next[0]);
        match s2c_frame_len(&frame) {
            FrameLen::Complete(size) if size == frame.len() => return frame,
            FrameLen::Unsupported => panic!("unsupported server frame {frame:02x?}"),
            FrameLen::Complete(_) | FrameLen::Incomplete => {}
        }
    }
    panic!("server frame exceeded the test buffer");
}

fn send(client: &mut Client, message: ClientMessage) {
    client.write_all(&message.encode()).unwrap();
}

fn expect(client: &mut Client, message: ServerMessage) {
    let wire = receive_frame(client);
    assert_eq!(wire, message.encode());
    assert_eq!(ServerMessage::decode(&wire).unwrap(), message);
}

fn fence(client: &mut Client) {
    send(client, ClientMessage::JoinList(c2s::JoinList {}));
    let ServerMessage::GameListEntry(entry) =
        ServerMessage::decode(&receive_frame(client)).unwrap()
    else {
        panic!("expected an unadvertised catalogue terminator");
    };
    assert_eq!((entry.game_id, entry.client_count), (u16::MAX, 0));
}

fn bootstrap(address: SocketAddr, compression: Compression, seat: usize) -> Client {
    let stream = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    let mut client = Inbound::new(stream);
    let mut greeting = [0; 2];
    client.read_exact(&mut greeting).unwrap();
    assert_eq!(
        greeting,
        [0xaf, u8::from(compression == Compression::Huffman)]
    );
    client.apply_compression_info(&greeting, &mut Vec::new());
    client
        .write_all(
            &GameLogon {
                game_hash: HASH,
                game_token: TOKEN,
                character_class: 0,
                locale: 0,
                character_name: NAMES[seat],
            }
            .encode()
            .unwrap(),
        )
        .unwrap();
    for opcode in [0x01, 0x00, 0x02] {
        assert_eq!(receive_frame(&mut client)[0], opcode);
    }

    send(&mut client, ClientMessage::JoinAct(c2s::JoinAct {}));
    for opcode in [0x59, 0xaa, 0x76, 0x94, 0x0b, 0x5f, 0x7b, 0x03, 0x53] {
        assert_eq!(receive_frame(&mut client)[0], opcode);
    }
    assert_eq!(receive_frame(&mut client), [0x07, 17, 0, 23, 0, 1]);
    let [x, y] = ENTRIES[seat];
    expect(
        &mut client,
        ServerMessage::Reassign(s2c::Reassign {
            unit_type: 0,
            unit_id: seat as u32 + 1,
            x,
            y,
            reassign: 1,
        }),
    );
    client
}

fn expect_player(client: &mut Client, seat: usize) {
    let mut name = vec![0; 16];
    name[..NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    let [x, y] = ENTRIES[seat];
    expect(
        client,
        ServerMessage::CreatePlayer(s2c::CreatePlayer {
            unit_id: seat as u32 + 1,
            class_id: 0,
            name,
            x,
            y,
        }),
    );
    expect(
        client,
        ServerMessage::PartyInfo(s2c::PartyInfo {
            unit_id: seat as u32 + 1,
            party_id: NO_PARTY,
            level: LEVELS[seat],
            ..Default::default()
        }),
    );
    expect_foreign_level(client, seat as u32 + 1, LEVELS[seat]);
}

fn expect_join(client: &mut Client, seat: usize) {
    let mut name = vec![0; 16];
    name[..NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    expect(
        client,
        ServerMessage::PlayerJoined(s2c::PlayerJoined {
            unit_id: seat as u32 + 1,
            class_id: 0,
            name,
            level: LEVELS[seat],
            party_id: NO_PARTY,
            zero_1c: 0,
            party_flags: 0,
            guild_flags: 0,
            guild_tag: vec![0; 2],
        }),
    );
}

fn assign(client: &mut Client, player_id: u32, party_id: u16) {
    expect(
        client,
        ServerMessage::AssignParty(s2c::AssignParty {
            player_id,
            party_id,
        }),
    );
}

fn state(client: &mut Client, unit_id: u32, party: u8) {
    expect(
        client,
        ServerMessage::PlayerRelation(s2c::PlayerRelation { unit_id, party }),
    );
}

fn expect_event(client: &mut Client, color: u8, author: u8, action: u8) {
    let mut event = [0; 40];
    event[..8].copy_from_slice(&[0x5a, 7, color, author, 0, 0, 0, action]);
    assert_eq!(receive_frame(client), event);
}

fn hostile(player_id: u32, on: bool) -> ClientMessage {
    ClientMessage::SquelchHostile(c2s::SquelchHostile {
        relation: 4,
        toggle: u8::from(on),
        player_id,
    })
}

fn party(action: u8, player_id: u32) -> ClientMessage {
    ClientMessage::Party(c2s::Party { action, player_id })
}

fn relation(client: &mut Client, author: u8, target: u8, flags: u8) {
    assert_eq!(
        receive_frame(client),
        [0x8c, author, 0, 0, 0, target, 0, 0, 0, flags, 0]
    );
}

fn expect_pair_join(first: &mut Client, second: &mut Client) {
    expect_player(first, 1);
    expect_player(second, 0);
    expect_join(first, 1);
    state(first, 2, 0);
    expect_join(second, 0);
    expect_join(second, 1);
    assign(second, 1, NO_PARTY);
    state(second, 1, 0);
    relation(second, 1, 2, 0);
    assign(second, 2, NO_PARTY);
    relation(second, 2, 1, 0);
    expect_roster_join_announcement(first, NAMES[1], b"");
    expect_roster_join_announcement(second, NAMES[1], b"");
}

struct ObservedPair<'a> {
    application: &'a mut PairedCharacterAdmission,
    frames: mpsc::Sender<(u32, Vec<Peer>)>,
    unlinks: mpsc::Sender<Peer>,
}

impl MultiPeerApplication for ObservedPair<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.application.game_flags(peer)
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.application.load(peer)
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.application.owner_ready_for_load_complete(peer)
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.application.queue_active_pongs(peer)
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.application.advance(frame, inputs)
    }

    fn observe_ready_peers(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
    ) -> Vec<PeerReply> {
        let ready: Vec<_> = peers.collect();
        let replies = self
            .application
            .observe_ready_peers(frame, &mut ready.iter().copied());
        self.frames.send((frame, ready)).unwrap();
        replies
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: DepartureCause) {
        self.application.fixed_peer_departed(peer, cause);
        self.unlinks.send(peer).unwrap();
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.application.save(peer)
    }
}

#[test]
fn prepared_pair_hostility_follows_exact_ready_and_party_boundaries() {
    let directory = authored_character_archives();
    add_level_table(directory.path());
    let paths = NAMES.map(|name| directory.path().join(format!("{name}.d2s")));
    let originals = [0, 1].map(saved_character);
    for (path, bytes) in paths.iter().zip(&originals) {
        fs::write(path, bytes).unwrap();
    }
    assert_eq!(hostile(2, true).encode(), [0x5d, 4, 1, 2, 0, 0, 0]);
    assert_eq!(hostile(2, false).encode(), [0x5d, 4, 0, 2, 0, 0, 0]);

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
        let (authorized, mut application) = PairedCharacterAdmission::open_with_prepared_room(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            PreparedRoomSpec {
                variant: PreparedPresetVariant::Explicit(4),
                crop: [0..1, 0..1],
                tile_origin: [17, 23],
                entry: ENTRIES[0].map(i64::from),
                blocking_mask: 0x80,
                act: Some(ACT),
                single_room_neighborhood: true,
                encounter: None,
            },
            ENTRIES[1].map(i64::from),
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let samples = AtomicU64::new(0);
        let (frames, observed) = mpsc::channel();
        let (unlinks, unlinked) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut app = ObservedPair {
                    application: &mut application,
                    frames,
                    unlinks,
                };
                multi_peer::run_with_clock(
                    listener,
                    compression,
                    &authorized,
                    &mut app,
                    &stop,
                    || {
                        if thread::current().id() == owner {
                            samples.fetch_add(1, Ordering::Release);
                        }
                        elapsed.load(Ordering::Acquire)
                    },
                )
            });

            let frame = std::cell::Cell::new(0);
            let step = || {
                elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                let (accepted, ready) = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(accepted, frame.replace(accepted) + 1);
                ready
            };
            let queue = |client: &mut Client, command| {
                send(client, command);
                fence(client);
            };
            let quiet = |first: &mut Client, second: &mut Client| {
                for client in [&mut *first, &mut *second] {
                    queue(
                        client,
                        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                    );
                }
                step();
                let mut pong = [0; 33];
                pong[0] = 0x8f;
                for client in [first, second] {
                    assert_eq!(receive_frame(client), pong);
                }
            };
            let enabled = |first: &mut Client, second: &mut Client| {
                queue(first, hostile(2, true));
                step();
                for client in [&mut *first, &mut *second] {
                    relation(client, 1, 2, 8);
                    relation(client, 2, 1, 8);
                }
                expect_event(second, 8, 1, 3);
            };

            let mut first = bootstrap(address, compression, 0);
            fence(&mut first);
            let anchor = samples.load(Ordering::Acquire) + 3;
            let deadline = Instant::now() + TIMEOUT;
            while samples.load(Ordering::Acquire) < anchor {
                assert!(Instant::now() < deadline, "host did not anchor the clock");
                thread::yield_now();
            }
            assert!(step().is_empty());
            assert_eq!(receive_frame(&mut first), [0x04]);
            fence(&mut first);
            let ready = step();
            let [primary] = ready.as_slice() else {
                panic!("expected only primary ready")
            };
            let primary = *primary;
            assert_eq!(primary.identity, PRIMARY_CHARACTER);
            expect_join(&mut first, 0);
            assign(&mut first, 1, NO_PARTY);
            expect_roster_join_announcement(&mut first, NAMES[0], b"");

            let admit_second = |first: &mut Client| {
                let mut second = bootstrap(address, compression, 1);
                // Both commands are authenticated and on the wire before the
                // new seat's 04 is written and peer rows are published.
                queue(first, hostile(2, true));
                queue(&mut second, hostile(1, true));
                assert_eq!(step(), [primary]);
                assert_eq!(receive_frame(&mut second), [0x04]);
                fence(&mut second);
                let ready = step();
                let [seen_primary, secondary] = ready.as_slice() else {
                    panic!("expected ready pair")
                };
                assert_eq!(*seen_primary, primary);
                assert_eq!(secondary.identity, SECONDARY_CHARACTER);
                expect_pair_join(first, &mut second);
                (second, *secondary)
            };
            let (mut second, old_secondary) = admit_second(&mut first);
            quiet(&mut first, &mut second);

            queue(&mut first, hostile(3, true));
            step();
            quiet(&mut first, &mut second);
            enabled(&mut first, &mut second);
            queue(&mut first, hostile(2, true));
            step();
            quiet(&mut first, &mut second);

            // Hostility leaves the authored invite and accept policy intact.
            queue(&mut first, party(6, 2));
            step();
            state(&mut first, 2, 4);
            expect_event(&mut second, 2, 1, 5);
            state(&mut second, 1, 2);
            queue(&mut second, party(8, 1));
            step();
            for client in [&mut first, &mut second] {
                assign(client, 1, 3);
                assign(client, 2, 3);
                relation(client, 2, 1, 8);
                relation(client, 1, 2, 8);
            }
            expect_event(&mut first, 2, 2, 7);
            state(&mut first, 2, 1);
            assign(&mut first, 1, 3);
            assign(&mut first, 2, 3);
            state(&mut second, 1, 1);
            expect_event(&mut second, 2, 1, 8);
            assign(&mut second, 1, 3);
            state(&mut second, 1, 1);
            assign(&mut second, 2, 3);

            // Clear only the author's outgoing edge while the pair is allied.
            queue(&mut first, hostile(2, false));
            step();
            for client in [&mut first, &mut second] {
                relation(client, 1, 2, 0);
            }
            expect_event(&mut second, 0, 1, 4);
            for on in [false, true] {
                queue(&mut first, hostile(2, on));
                step();
                quiet(&mut first, &mut second);
            }

            // The reverse hostile edge is still live on the old generation.
            // A 0x15 whose signed trailing length (0x80) wraps the frame end above 0x204 bans.
            second.write_all(&[0x15, 1, 0, b'a', 0, 0, 0x80]).unwrap();
            assert_eq!(unlinked.recv_timeout(TIMEOUT).unwrap(), old_secondary);
            match second.read(&mut [0]) {
                Ok(0) => {}
                Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
                outcome => panic!("unexpected retired transport output: {outcome:?}"),
            }
            assert_eq!(step(), [primary]);
            // The lost connection's type 0 event, with the name and no account, leads the cleanup.
            let mut event = [0; 40];
            event[..3].copy_from_slice(&[0x5a, 0, 4]);
            event[8..18].copy_from_slice(b"OtherParty");
            assert_eq!(receive_frame(&mut first), event);
            assert_eq!(receive_frame(&mut first), [0x0a, 0, 2, 0, 0, 0]);
            assert_eq!(receive_frame(&mut first), [0x5c, 2, 0, 0, 0]);
            expect(
                &mut first,
                ServerMessage::PartyInfo(s2c::PartyInfo {
                    unit_id: 1,
                    party_id: NO_PARTY,
                    level: LEVELS[0],
                    flags: 0,
                    party_flags: 1,
                }),
            );
            assign(&mut first, 1, NO_PARTY);

            let (mut replacement, new_secondary) = admit_second(&mut first);
            assert_ne!(new_secondary.connection, old_secondary.connection);
            quiet(&mut first, &mut replacement);
            enabled(&mut first, &mut replacement);
            quiet(&mut first, &mut replacement);

            stop.request_stop();
            server.join().unwrap().unwrap();
        });
        for (path, bytes) in paths.iter().zip(&originals) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}
