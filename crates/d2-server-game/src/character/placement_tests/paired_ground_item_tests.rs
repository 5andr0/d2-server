use super::*;

use crate::preset_resources::fixtures::{
    authored_character_archives_with_loot_and_ds1, write_archive,
};

const PRIMARY: ConnectionId = ConnectionId(1);
const SECONDARY: ConnectionId = ConnectionId(2);
const REJOINED: ConnectionId = ConnectionId(3);
const FIRST: [u16; 2] = [89, 117];
const VISIBLE: [u16; 2] = [94, 118];
const HIDDEN: [u16; 2] = [95, 118];
const GROUND: [u8; 22] = [
    0x9c, 0x00, 0x16, 0x10, 0, 0, 0, 0, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x0c, 0x0b, 0xa0, 0x0e, 0x00,
    0x2f, 0x4e, 0x0f, 0x04,
];
const STORED: [u8; 20] = [
    0x9c, 0x04, 0x14, 0x10, 0, 0, 0, 0, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x00, 0x24, 0x82, 0x17, 0xa7,
    0x07, 0x02,
];
const REPLAY: [u8; 20] = [
    0x9c, 0x04, 0x14, 0x10, 0, 0, 0, 0, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x00, 0x00, 0x82, 0x17, 0xa7,
    0x07, 0x02,
];
const REPLAY_WIDE: [u8; 20] = [
    0x9c, 0x04, 0x14, 0x10, 0, 0, 0, 0, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x00, 0x14, 0x82, 0x17, 0xa7,
    0x07, 0x02,
];
const REMOVE: [u8; 6] = [0x0a, 4, 0, 0, 0, 0];
const STRIKE: &[u8] = &[0x06, 1, 0, 0, 0, 37, 0, 0, 0];
const PICKUP: [u8; 13] = [0x16, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const SAVED_BAG: [u8; 14] = [
    b'J', b'M', 0x10, 0x00, 0x20, 0x00, 0x65, 0x00, 0x00, 0x82, 0x17, 0xa7, 0x07, 0x02,
];
const SAVED_BAG_WIDE: [u8; 14] = [
    b'J', b'M', 0x10, 0x00, 0x20, 0x00, 0x65, 0x00, 0x14, 0x82, 0x17, 0xa7, 0x07, 0x02,
];
const SAVED_CURSOR: [u8; 14] = [
    b'J', b'M', 0x10, 0x00, 0x20, 0x00, 0x65, 0x10, 0x00, 0x80, 0x17, 0xa7, 0x07, 0x02,
];

type Egress = Vec<(ConnectionId, Vec<u8>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    BothExpire,
    HiddenExpires,
    ClaimOnDeadline,
    LeavesBeforeExpiry,
    OpaqueCursor,
    NarrowGrid,
    UnknownGrid,
    WideGridDisjoint,
    WideGridOverlap,
}

fn item_id<const N: usize>(mut wire: [u8; N], offset: usize, id: u32) -> [u8; N] {
    wire[offset..offset + 4].copy_from_slice(&id.to_le_bytes());
    wire
}

fn save_with_roots(name: &str, bag: [u8; 14], occupied_cursor: bool) -> Vec<u8> {
    let mut bytes = saved_character(name);
    let at = bytes.len() - 8;
    assert_eq!(&bytes[at..], b"JM\0\0JM\0\0");
    let roots = [bag, SAVED_CURSOR];
    let count = if occupied_cursor { 2_u16 } else { 1 };
    bytes[at + 2..at + 4].copy_from_slice(&count.to_le_bytes());
    bytes.splice(
        at + 4..at + 4,
        roots[..usize::from(count)].iter().flatten().copied(),
    );
    let length = u32::try_from(bytes.len()).unwrap();
    bytes[8..12].copy_from_slice(&length.to_le_bytes());
    update_checksum(&mut bytes);
    bytes
}

fn archives_with_grid(scenario: Scenario) -> tempfile::TempDir {
    let data = authored_character_archives_with_loot_and_ds1(&authored_partition_ds1([4, 1]));
    let mut grid = vec![0; 4 + 32 * 0xf0];
    grid[..4].copy_from_slice(&32_u32.to_le_bytes());
    let dimensions = match scenario {
        Scenario::NarrowGrid => [3, 3],
        Scenario::WideGridDisjoint | Scenario::WideGridOverlap => [12, 4],
        _ => [4, 3],
    };
    grid[0x14..0x16].copy_from_slice(&dimensions); // class 0
    let mut members = vec![(
        r"data\global\excel\misc.txt",
        b"code\ttype\ttype2\tcompactsave\tstackable\tquest\tquestdiffcheck\tinvwidth\tinvheight\tcomponent\n\
          xqz\txqt\t\t1\t0\t0\t0\t2\t1\t16\n".as_slice(),
    )];
    if scenario != Scenario::UnknownGrid {
        members.push((r"data\global\excel\inventory.bin", &grid));
    }
    let expansion = data.path().join("d2exp.mpq");
    fs::remove_file(&expansion).unwrap();
    write_archive(expansion, &members);
    data
}

fn expect_items(packets: &Egress, expected: &[(ConnectionId, &[u8])]) {
    let items = packets
        .iter()
        .filter(|(_, bytes)| bytes[0] == 0x9c || bytes.starts_with(&[0x0a, 4]))
        .map(|(connection, bytes)| (*connection, bytes.as_slice()))
        .collect::<Vec<_>>();
    assert_eq!(items, expected);
}

fn read_egress(peer: &mut Inbound<TcpStream>, connection: ConnectionId, packets: &Egress) {
    for (_, packet) in packets.iter().filter(|(to, _)| *to == connection) {
        assert_eq!(receive_frame(peer), *packet);
    }
}

fn send_fenced(peer: &mut Inbound<TcpStream>, bytes: &[u8]) {
    peer.write_all(bytes).unwrap();
    catalogue_fence(peer);
}

#[test]
fn prepared_pair_ground_item_expires_for_prior_viewers_unless_claimed_on_deadline() {
    const LIFETIME: u32 = 4;
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);

    for compression in [Compression::Raw, Compression::Huffman] {
        for scenario in [
            Scenario::BothExpire,
            Scenario::HiddenExpires,
            Scenario::ClaimOnDeadline,
            Scenario::LeavesBeforeExpiry,
            Scenario::OpaqueCursor,
            Scenario::NarrowGrid,
            Scenario::UnknownGrid,
            Scenario::WideGridDisjoint,
            Scenario::WideGridOverlap,
        ] {
            let (reserved, replay) = match scenario {
                Scenario::HiddenExpires => (1, [Some(2), Some(3)]),
                Scenario::LeavesBeforeExpiry => (2, [Some(1), Some(3)]),
                Scenario::UnknownGrid => (3, [None, None]),
                _ => (3, [Some(1), Some(2)]),
            };
            let (bag, replay_wire) = match scenario {
                Scenario::WideGridDisjoint | Scenario::WideGridOverlap => {
                    (SAVED_BAG_WIDE, REPLAY_WIDE)
                }
                _ => (SAVED_BAG, REPLAY),
            };
            let bag_at = if scenario == Scenario::WideGridOverlap {
                [10, 0] // Matches the replayed width-two root on both seats.
            } else {
                [2, 1]
            };
            let ground = item_id(GROUND, 4, reserved);
            let stored = item_id(STORED, 4, reserved);
            let remove = item_id(REMOVE, 2, reserved);
            let pickup = item_id(PICKUP, 5, reserved);
            let mut cursor_pickup = pickup;
            cursor_pickup[9] = 1;

            let data = archives_with_grid(scenario);
            let paths = [
                data.path().join("primary.d2s"),
                data.path().join("secondary.d2s"),
            ];
            let saves = [
                save_with_roots(NAME, bag, scenario == Scenario::OpaqueCursor),
                save_with_roots(PEER_NAME, bag, false),
            ];
            for (path, bytes) in paths.iter().zip(&saves) {
                fs::write(path, bytes).unwrap();
            }
            let secondary_entry = if scenario == Scenario::HiddenExpires {
                HIDDEN
            } else {
                VISIBLE
            };
            let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
            let room = PreparedRoomSpec {
                crop: [0..4, 0..1],
                entry: FIRST.map(i64::from),
                encounter: Some(PreparedEncounterSpec {
                    actor_position: [88, 117],
                    actor_health: NonZeroU32::MIN,
                    initial_target_life_q8: NonZeroU16::new(0x0200).unwrap(),
                    first_action_delay: NonZeroU64::new(64).unwrap(),
                    action_period: NonZeroU64::new(64).unwrap(),
                    action_radius: 1,
                    seed: 0,
                }),
                ..FIRST_ROOM.spec(Some(AUTHORED_ACT))
            };
            let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_target(
                [&paths[0], &paths[1]],
                HASH,
                TOKEN,
                &mut archives,
                room,
                secondary_entry.map(i64::from),
                Some(&partition),
                PreparedEncounterTargetSpec {
                    unit_id: NonZeroU32::new(37).unwrap(),
                    class_id: 2,
                    strike_damage: NonZeroU32::MIN,
                    strike_radius: 1,
                    strike_recovery: NonZeroU64::MIN,
                },
                None,
                None,
            )
            .unwrap();
            app.configure_ground_item(PreparedEncounterLootSpec {
                item_id: NonZeroU32::new(reserved).unwrap(),
                code: *b"xqz ",
                format: 101,
                component: 16,
                reach: 10,
                bag_at,
                lifetime: NonZeroU64::new(u64::from(LIFETIME)),
            })
            .unwrap();
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let elapsed = AtomicU64::new(0);
            let clock_samples = AtomicU64::new(0);
            let (releases, retired) = mpsc::channel();
            let (steps, walked) = mpsc::channel();
            let (egress, observed) = mpsc::channel();
            let (unlinks, unlinked) = mpsc::channel();
            thread::scope(|scope| {
                let server = scope.spawn(|| {
                    let owner = thread::current().id();
                    let mut observer = PairReleaseObserver {
                        app: &mut app,
                        releases,
                        steps,
                        frames: None,
                        state_frames: Some(PairFrameReport::Egress(egress)),
                        unlinks: Some(unlinks),
                    };
                    multi_peer::run_with_clock(
                        listener,
                        compression,
                        &authorized,
                        &mut observer,
                        &stop,
                        || {
                            let now = elapsed.load(Ordering::Acquire);
                            if thread::current().id() == owner {
                                clock_samples.fetch_add(1, Ordering::Release);
                            }
                            now
                        },
                    )
                });

                let frame = Cell::new(0);
                let step = || {
                    elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                    let (actual, packets) = observed.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(actual, frame.replace(actual) + 1);
                    packets
                };
                let bootstrap = |name, unit, position, rooms: &[u16], replay_id| {
                    let (mut peer, assigned) = begin_hosted_assignment(
                        address,
                        compression,
                        name,
                        unit,
                        Some(AUTHORED_ACT),
                        |peer| {
                            if let Some(id) = replay_id {
                                assert_eq!(receive_frame(peer), item_id(replay_wire, 4, id));
                            }
                        },
                    );
                    for &x in rooms {
                        expect_room_visibility(&mut peer, [x, 23], true);
                    }
                    expect_reassign(&mut peer, assigned, position);
                    peer
                };
                let ready = |peer: &mut Inbound<TcpStream>, connection| {
                    let mut packets = step();
                    expect_items(&packets, &[]);
                    assert_eq!(receive_frame(peer), [0x04]);
                    catalogue_fence(peer);
                    packets.extend(step());
                    expect_items(&packets, &[]);
                    read_egress(peer, connection, &packets);
                    packets
                };
                let pong = |primary: &mut Inbound<TcpStream>,
                            secondary: &mut Inbound<TcpStream>,
                            connection| {
                    let command =
                        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }).encode();
                    send_fenced(primary, &command);
                    send_fenced(secondary, &command);
                    let packets = step();
                    expect_items(&packets, &[]);
                    for peer in [&mut *primary, &mut *secondary] {
                        assert_eq!(
                            receive(peer),
                            ServerMessage::Motion(ServerMotion::Pong { module: 0 })
                        );
                    }
                    read_egress(primary, PRIMARY, &packets);
                    read_egress(secondary, connection, &packets);
                };

                let mut primary = bootstrap(NAME, 1, FIRST, &[17, 18], replay[0]);
                catalogue_fence(&mut primary);
                let samples = clock_samples.load(Ordering::Acquire) + 3;
                let deadline = Instant::now() + TIMEOUT;
                while clock_samples.load(Ordering::Acquire) < samples {
                    assert!(Instant::now() < deadline, "host did not sample its clock");
                    thread::yield_now();
                }
                ready(&mut primary, PRIMARY);
                let rooms = if secondary_entry == HIDDEN {
                    &[18, 19, 20]
                } else {
                    &[17, 18, 19]
                };
                let mut secondary = bootstrap(PEER_NAME, 2, secondary_entry, rooms, replay[1]);
                read_egress(&mut primary, PRIMARY, &ready(&mut secondary, SECONDARY));

                send_fenced(&mut primary, STRIKE);
                let packets = step();
                let both_ground = [(PRIMARY, ground.as_slice()), (SECONDARY, ground.as_slice())];
                let only_primary = [(PRIMARY, ground.as_slice())];
                expect_items(
                    &packets,
                    if secondary_entry == HIDDEN {
                        &only_primary
                    } else {
                        &both_ground
                    },
                );
                read_egress(&mut primary, PRIMARY, &packets);
                read_egress(&mut secondary, SECONDARY, &packets);
                let due = frame.get() + LIFETIME;

                if scenario == Scenario::HiddenExpires {
                    // In pickup reach, but never advertised to this connection.
                    send_fenced(&mut secondary, &pickup);
                } else if scenario == Scenario::OpaqueCursor {
                    send_fenced(&mut primary, &cursor_pickup);
                } else if scenario == Scenario::LeavesBeforeExpiry {
                    send_fenced(&mut secondary, &walk_to(HIDDEN).encode());
                }
                let packets = step();
                if scenario == Scenario::LeavesBeforeExpiry {
                    expect_items(&packets, &[(SECONDARY, &remove)]);
                    let position_of = |bytes: &[u8]| {
                        packets
                            .iter()
                            .position(|(to, packet)| *to == SECONDARY && packet.as_slice() == bytes)
                            .unwrap()
                    };
                    assert!(position_of(&remove) < position_of(&[0x08, 17, 0, 23, 0, 1]));
                    let (_, at, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!((at, motion.position), (frame.get(), HIDDEN));
                } else {
                    expect_items(&packets, &[]);
                }
                read_egress(&mut primary, PRIMARY, &packets);
                read_egress(&mut secondary, SECONDARY, &packets);
                while frame.get() < due - 1 {
                    let packets = step();
                    expect_items(&packets, &[]);
                    read_egress(&mut primary, PRIMARY, &packets);
                    read_egress(&mut secondary, SECONDARY, &packets);
                }

                match scenario {
                    Scenario::ClaimOnDeadline | Scenario::WideGridDisjoint => {
                        send_fenced(&mut primary, &pickup);
                    }
                    Scenario::OpaqueCursor
                    | Scenario::NarrowGrid
                    | Scenario::UnknownGrid
                    | Scenario::WideGridOverlap => {
                        send_fenced(&mut primary, &pickup);
                        send_fenced(&mut secondary, &pickup);
                    }
                    _ => {}
                }
                let packets = step();
                assert_eq!(frame.get(), due);
                match scenario {
                    Scenario::ClaimOnDeadline | Scenario::WideGridDisjoint => {
                        expect_items(&packets, &[(PRIMARY, &stored), (SECONDARY, &remove)]);
                    }
                    Scenario::OpaqueCursor => {
                        expect_items(&packets, &[(PRIMARY, &remove), (SECONDARY, &stored)]);
                    }
                    _ => expect_items(&packets, &[]),
                }
                read_egress(&mut primary, PRIMARY, &packets);
                read_egress(&mut secondary, SECONDARY, &packets);

                if scenario == Scenario::LeavesBeforeExpiry {
                    send_fenced(&mut primary, &pickup);
                    send_fenced(&mut secondary, &walk_to(VISIBLE).encode());
                }
                let packets = step();
                assert_eq!(frame.get(), due + 1);
                if scenario == Scenario::LeavesBeforeExpiry {
                    let (_, at, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!((at, motion.position), (frame.get(), VISIBLE));
                }
                match scenario {
                    Scenario::BothExpire
                    | Scenario::NarrowGrid
                    | Scenario::UnknownGrid
                    | Scenario::WideGridOverlap => {
                        expect_items(&packets, &[(PRIMARY, &remove), (SECONDARY, &remove)]);
                    }
                    Scenario::HiddenExpires | Scenario::LeavesBeforeExpiry => {
                        expect_items(&packets, &[(PRIMARY, &remove)]);
                    }
                    Scenario::ClaimOnDeadline
                    | Scenario::OpaqueCursor
                    | Scenario::WideGridDisjoint => expect_items(&packets, &[]),
                }
                read_egress(&mut primary, PRIMARY, &packets);
                read_egress(&mut secondary, SECONDARY, &packets);
                send_fenced(&mut primary, &pickup);
                pong(&mut primary, &mut secondary, SECONDARY);

                if scenario == Scenario::HiddenExpires {
                    send_fenced(&mut secondary, &walk_to(VISIBLE).encode());
                    let packets = step();
                    let (_, at, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!((at, motion.position), (frame.get(), VISIBLE));
                    expect_items(&packets, &[]);
                    read_egress(&mut primary, PRIMARY, &packets);
                    read_egress(&mut secondary, SECONDARY, &packets);
                    pong(&mut primary, &mut secondary, SECONDARY);
                }
                if matches!(scenario, Scenario::BothExpire | Scenario::ClaimOnDeadline) {
                    send(&mut secondary, ClientMessage::EndGame(c2s::EndGame {}));
                    let deadline = Instant::now() + TIMEOUT;
                    let departing = loop {
                        if let Ok(peer) = unlinked.try_recv() {
                            break peer;
                        }
                        assert!(Instant::now() < deadline, "secondary did not unlink");
                        let packets = step();
                        expect_items(&packets, &[]);
                        read_egress(&mut primary, PRIMARY, &packets);
                    };
                    assert_eq!(departing.connection, SECONDARY);
                    expect_leave(&mut secondary);
                    assert_eq!(retired.recv_timeout(TIMEOUT).unwrap(), (departing, VISIBLE));
                    // Both initial replays used 1 and 2. A replacement must skip
                    // the item's 3 even after claim or expiry.
                    let mut replacement = bootstrap(PEER_NAME, 2, VISIBLE, &[17, 18, 19], Some(4));
                    read_egress(&mut primary, PRIMARY, &ready(&mut replacement, REJOINED));
                    pong(&mut primary, &mut replacement, REJOINED);
                }

                stop.request_stop();
                server.join().unwrap().unwrap();
            });
            assert_eq!(paired_positions(&app), [None, None]);
            for (path, bytes) in paths.iter().zip(&saves) {
                assert_eq!(&fs::read(path).unwrap(), bytes);
            }
        }
    }
}
