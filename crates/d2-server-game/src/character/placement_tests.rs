use std::{
    cell::Cell,
    io::Write as _,
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use d2_save::{save_header::{MAGIC, VERSION, checksum}, save_sections::{STATS_OFFSET, encode_stats}};
use crate::{
    host,
    multi_peer::{self, ConnectionId, HostOptions, ReadyOwnerWalk},
    tick::FRAME_MILLIS,
    transport::Compression,
};
use d2_gs::{d2gs::{GameLogon, Position}, d2gs_compression::Inbound, d2gs_events::{GameEvent, PartyScreenEvent}, d2gs_messages::{FrameLen, c2s, s2c_frame_len}, movement::{MoveCommand, ServerMotion, UnitUpdate}, party_roster::{self, NO_PARTY, PartyAction, PartyRefusal, PartyRequests, PartyRoster}};

mod authored_quest_prompt_tests;
#[path = "../../../../tests/support/make_save_file_rules.rs"]
mod make_save_file_rules;
mod companion_chat_tests;
mod companion_table_tests;
mod companion_tests;
#[path = "encounter_tests.rs"]
mod encounter_tests;
mod idle_experience_tests;
mod initial_alignment_tests;
mod hosted_shrine_tests;
mod paired_egress_tests;
mod paired_ground_item_tests;
mod paired_join_announcement_tests;
mod paired_latch_close_tests;
mod paired_latch_combat_tests;
mod paired_latch_sound_tests;
mod paired_life_width_tests;
mod paired_room_entry_tests;
mod paired_watchdog_departure_tests;
mod prepared_equipped_root_tests;
mod recurring_owner_life_tests;
mod timed_door_tests;
mod town_movement_mode_tests;
mod town_movement_tcp_tests;

use super::*;
use crate::preset_resources::fixtures::{
    authored_character_archives, authored_character_archives_with_ds1,
};
use crate::tile_collision::authored_adjacent_room_archives;

const NAME: &str = "RoomWitness";
const PEER_NAME: &str = "RoomPeer";
const HASH: u32 = 1256;
const TOKEN: u16 = 23;
const TIMEOUT: Duration = Duration::from_secs(5);
/// The worker and test wait for each other across several round trips. Allow more than [`TIMEOUT`]
/// for scheduling delays under load.
const PAUSE_TIMEOUT: Duration = Duration::from_secs(60);
/// Release follows a durable save and atomic rename. Allow extra time for the flush on a busy
/// volume.
const DURABLE_SAVE_TIMEOUT: Duration = Duration::from_secs(30);
const FIRST_ROOM: AuthoredRoom = AuthoredRoom {
    tile: [17, 23],
    entry: [87, 118],
    single_room_neighborhood: false,
};
const PEER_ROOM: AuthoredRoom = AuthoredRoom {
    entry: [88, 119],
    ..FIRST_ROOM
};
const SECOND_ROOM: AuthoredRoom = AuthoredRoom {
    tile: [19, 29],
    entry: [99, 145],
    single_room_neighborhood: false,
};
const COMPLETE_ROOM: AuthoredRoom = AuthoredRoom {
    single_room_neighborhood: true,
    ..SECOND_ROOM
};
const BLOCKED_ROOM: AuthoredRoom = AuthoredRoom {
    tile: [17, 23],
    entry: [85, 115],
    single_room_neighborhood: false,
};
const WALK_ROOM: AuthoredRoom = AuthoredRoom {
    tile: [17, 23],
    entry: [86, 115],
    single_room_neighborhood: true,
};
const OUTSIDE_STEP: [u16; 2] = [86, 114];
const CLEAR_STEP: [u16; 2] = [87, 115];
const NEXT_STEP: [u16; 2] = [88, 115];
const WALK_TARGET: [u16; 2] = [89, 115];
const AUTHORED_ACT: PreparedActSpec = PreparedActSpec {
    map_seed: 0x8abc_def0,
    object_seed: 0x1643_5271,
    environment_cycle: 3,
    environment_ticks: 27,
    eclipse: true,
};

#[derive(Clone, Copy)]
struct AuthoredRoom {
    tile: [u16; 2],
    entry: [u16; 2],
    single_room_neighborhood: bool,
}

impl AuthoredRoom {
    fn spec(self, act: Option<PreparedActSpec>) -> PreparedRoomSpec {
        PreparedRoomSpec {
            variant: PreparedPresetVariant::Explicit(4),
            crop: [0..1, 0..1],
            tile_origin: self.tile.map(i32::from),
            entry: self.entry.map(i64::from),
            blocking_mask: 0x80,
            act,
            single_room_neighborhood: self.single_room_neighborhood,
            encounter: None,
        }
    }
}

#[test]
fn prepared_pair_validates_both_entries_before_admission() {
    let (_dir, blocked) = paired_fixture(BLOCKED_ROOM.entry, Some(AUTHORED_ACT), false);
    let error = blocked.err().expect("blocked secondary entry was accepted");
    assert_eq!(
        error.to_string(),
        "prepared peer entry: prepared entry is blocked"
    );

    let (_dir, same) = paired_fixture(FIRST_ROOM.entry, None, false);
    let error = same.err().expect("the pair was given one shared entry");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        "paired prepared characters require distinct entries"
    );

    let (_dir, missing_act) = paired_fixture(PEER_ROOM.entry, None, true);
    let error = missing_act
        .err()
        .expect("neighborhood was accepted without an act");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        "prepared neighborhood requires a prepared act"
    );
}

#[test]
fn prepared_pair_requires_declared_neighborhood_for_readiness() {
    let peer = Peer {
        identity: PRIMARY_CHARACTER,
        connection: ConnectionId(1),
    };
    for act in [None, Some(AUTHORED_ACT)] {
        let (_dir, opened) = paired_fixture(PEER_ROOM.entry, act, false);
        let (_, mut app) = opened.unwrap();
        assert!(matches!(
            app.load(peer).unwrap(),
            ApplicationLoad::ReadyGrouped(_)
        ));
        let placed = paired_positions(&app);
        assert_eq!(placed[0], Some((peer, 1, FIRST_ROOM.entry)));
        assert!(!app.owner_ready_for_load_complete(peer));
        app.advance_ready_owner(peer, 1, &[walk_to([87, 117])]);
        app.advance_ready_owner(peer, 2, &[]);
        assert_eq!(paired_positions(&app), placed);
    }
}

#[test]
fn prepared_pair_shares_geometry_and_retires_only_the_current_generation() {
    let (_dir, opened) = paired_fixture(PEER_ROOM.entry, Some(AUTHORED_ACT), true);
    let (_, mut app) = opened.unwrap();
    let [first, second] = app.owner_rooms.as_ref().unwrap();
    assert!(Arc::ptr_eq(&first.prepared, &second.prepared));
    assert_eq!(paired_positions(&app), [None, None]);

    let primary = Peer {
        identity: PRIMARY_CHARACTER,
        connection: ConnectionId(1),
    };
    let secondary = Peer {
        identity: SECONDARY_CHARACTER,
        connection: ConnectionId(2),
    };
    let replacement = Peer {
        connection: ConnectionId(3),
        ..primary
    };
    let destination = [87, 115];
    let walk = [walk_to(destination)];
    app.advance_ready_owner(primary, 1, &walk);
    assert_eq!(paired_positions(&app), [None, None]);
    for peer in [primary, secondary] {
        assert!(!app.owner_ready_for_load_complete(peer));
        let ApplicationLoad::ReadyGrouped(bootstrap) = app.load(peer).unwrap() else {
            panic!("prepared seat refused admission");
        };
        assert!(bootstrap.iter().all(|message| message.opcode() != 0x04));
        assert!(app.owner_ready_for_load_complete(peer));
    }
    let survivor = Some((secondary, 2, PEER_ROOM.entry));
    assert_eq!(
        paired_positions(&app),
        [Some((primary, 1, FIRST_ROOM.entry)), survivor]
    );
    let active_room = app.owner_rooms.as_mut().unwrap()[0].active_room.take();
    assert!(!app.owner_ready_for_load_complete(primary));
    assert!(app.owner_ready_for_load_complete(secondary));
    app.advance_ready_owner(primary, 2, &walk);
    app.owner_rooms.as_mut().unwrap()[0].active_room = active_room;
    assert!(app.owner_ready_for_load_complete(primary));

    let first = &mut app.owner_rooms.as_mut().unwrap()[0];
    let occupant = first.occupant.as_mut().unwrap();
    let unit_id = std::mem::replace(&mut occupant.unit_id, NonZeroU32::new(2).unwrap());
    assert!(!app.owner_ready_for_load_complete(primary));
    assert!(app.owner_ready_for_load_complete(secondary));
    app.advance_ready_owner(primary, 3, &walk);
    app.owner_rooms.as_mut().unwrap()[0]
        .occupant
        .as_mut()
        .unwrap()
        .unit_id = unit_id;

    assert!(
        app.advance(
            4,
            &[PeerInput::sent(primary, walk_to([88, 118]), true)]
        )
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        paired_positions(&app),
        [Some((primary, 1, FIRST_ROOM.entry)), survivor]
    );

    app.advance_ready_owner(primary, 5, &walk);
    assert_eq!(
        paired_positions(&app),
        [Some((primary, 1, [87, 117])), survivor]
    );
    assert_eq!(paired_owner(&app, 0).walk_destination, Some(destination));
    app.save(primary).unwrap();
    app.advance_ready_owner(primary, 6, &walk);
    assert_eq!(paired_positions(&app), [None, survivor]);
    assert!(!app.owner_ready_for_load_complete(primary));
    assert!(app.owner_ready_for_load_complete(secondary));
    assert!(matches!(
        app.load(replacement).unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    app.save(primary).unwrap();
    app.advance_ready_owner(primary, 7, &walk);
    let current = Some((replacement, 1, FIRST_ROOM.entry));
    assert_eq!(paired_positions(&app), [current, survivor]);
    assert_eq!(paired_owner(&app, 0).walk_destination, None);
    assert!(!app.owner_ready_for_load_complete(primary));
    assert!(app.owner_ready_for_load_complete(replacement));
    assert!(app.owner_ready_for_load_complete(secondary));
    app.save(secondary).unwrap();
    assert_eq!(paired_positions(&app), [current, None]);
    assert!(app.owner_ready_for_load_complete(replacement));
    assert!(!app.owner_ready_for_load_complete(secondary));
    app.save(replacement).unwrap();
    assert_eq!(paired_positions(&app), [None, None]);
    assert!(!app.owner_ready_for_load_complete(replacement));
}

#[test]
fn prepared_pair_hosts_distinct_owners_and_readmits_after_release() {
    let blocked_route: [u16; 2] = [89, 115];
    let outside: [u16; 2] = [87, 114];
    let first_destination = [87, 115];
    let second_destination = [85, 119];
    for (compression, single_room_neighborhood) in [
        (Compression::Raw, false),
        (Compression::Huffman, false),
        (Compression::Raw, true),
        (Compression::Huffman, true),
    ] {
        let (dir, opened) = paired_fixture(
            PEER_ROOM.entry,
            Some(AUTHORED_ACT),
            single_room_neighborhood,
        );
        let (authorized, mut app) = opened.unwrap();
        let [first, second] = app.owner_rooms.as_mut().unwrap();
        let prepared = &first.prepared;
        // A blocked intervening subtile with a free endpoint on the same row.
        let collision = authored_collision_with_blocker(dir.path(), prepared, 3);
        assert_eq!(collision.mask_at_world_subtile([88, 115]), Some(0x80));
        // The eastern diagonal's destination is clear but its horizontal flank is blocked.
        // The western two-step diagonal, including both flanks of each step, is clear.
        for point in [
            [88, 116],
            [87, 116],
            [86, 115],
            [86, 116],
            [86, 117],
            [85, 116],
            [85, 117],
        ] {
            assert_eq!(collision.mask_at_world_subtile(point), Some(0));
        }
        assert_eq!(
            collision.mask_at_world_subtile(blocked_route.map(i64::from)),
            Some(0)
        );
        assert_eq!(
            collision.mask_at_world_subtile(outside.map(i64::from)),
            None
        );
        let prepared = Arc::new(PreparedRoom {
            level_id: prepared.level_id,
            preset: prepared.preset,
            topology: PreparedRoomTopology::new(&collision, prepared.level_id, None).unwrap(),
            collision,
            blocking_mask: prepared.blocking_mask,
            act: prepared.act,
            single_room_neighborhood: prepared.single_room_neighborhood,
        });
        first.prepared = Arc::clone(&prepared);
        second.prepared = prepared;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let (releases, retired) = mpsc::channel();
        let (steps, observed) = mpsc::channel::<(Peer, u32, WalkObservation)>();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: None,
                    state_frames: None,
                    unlinks: None,
                };
                multi_peer::run_with_options(
                    listener,
                    compression,
                    &authorized,
                    &mut observer,
                    &stop,
                    HostOptions {
                        session_limit: NonZeroUsize::new(3),
                        advertise: None,
                    },
                )
            });
            let expect_step = |identity, unit_id, position, destination, quiet| {
                let (peer, frame, step) = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(peer.identity, identity);
                assert_eq!(
                    step,
                    WalkObservation {
                        unit_id,
                        room: RoomIdentity {
                            area: 1,
                            tile: FIRST_ROOM.tile
                        },
                        position,
                        destination,
                        quiet,
                    }
                );
                (peer, frame)
            };
            let admit = |name, unit_id, room| {
                begin_hosted_peer(
                    address,
                    compression,
                    name,
                    unit_id,
                    Some(AuthoredRoom {
                        single_room_neighborhood,
                        ..room
                    }),
                    Some(AUTHORED_ACT),
                    |_| {},
                )
                .0
            };
            let mut first = admit(NAME, 1, FIRST_ROOM);
            // For a declared room, the client sends this as soon as it reads its own LoadComplete.
            send(&mut first, walk_to(first_destination));

            let original = single_room_neighborhood.then(|| {
                let (original, mut previous_frame) = expect_step(
                    PRIMARY_CHARACTER,
                    1,
                    [87, 117],
                    Some(first_destination),
                    false,
                );
                for (position, destination, quiet) in [
                    ([87, 116], Some(first_destination), true),
                    (first_destination, None, true),
                ] {
                    let (peer, frame) =
                        expect_step(PRIMARY_CHARACTER, 1, position, destination, quiet);
                    assert_eq!(peer, original);
                    assert_ne!(frame, previous_frame);
                    previous_frame = frame;
                }
                original
            });
            let mut second = admit(PEER_NAME, 2, PEER_ROOM);
            if let Some(original) = original {
                expect_peer_assignment(&mut first, 2, PEER_NAME, PEER_ROOM.entry);
                expect_peer_assignment(&mut second, 1, NAME, first_destination);
                for rejected in [blocked_route, outside, [88, 116]] {
                    send(&mut first, walk_to(rejected));
                    assert_eq!(
                        expect_step(PRIMARY_CHARACTER, 1, first_destination, None, false).0,
                        original
                    );
                }
                let mut expect_motion = |[x, y]: [u16; 2]| {
                    assert_eq!(
                        receive(&mut second),
                        ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                            unit_type: 0,
                            unit_id: 1,
                            position: Position { x, y },
                        }]))
                    );
                };
                for destination in [[85, 117], first_destination] {
                    send(&mut first, walk_to(destination));
                    let (owner, start_frame) =
                        expect_step(PRIMARY_CHARACTER, 1, [86, 116], Some(destination), false);
                    assert_eq!(owner, original);
                    expect_motion([86, 116]);
                    let (owner, end_frame) =
                        expect_step(PRIMARY_CHARACTER, 1, destination, None, true);
                    assert_eq!(owner, original);
                    assert_ne!(start_frame, end_frame);
                    expect_motion(destination);
                }
                for position in [[86, 115], first_destination] {
                    send(&mut first, walk_to(position));
                    assert_eq!(
                        expect_step(PRIMARY_CHARACTER, 1, position, None, false).0,
                        original
                    );
                    expect_motion(position);
                }
            }
            expect_pong(&mut first);
            expect_pong(&mut second);
            leave_host(&mut first);
            let (former, position) = retired.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(former.identity, PRIMARY_CHARACTER);
            if let Some(original) = original {
                assert_eq!(former, original);
                assert_eq!(position, first_destination);
                expect_peer_removal(&mut second, 1);
            } else {
                assert_eq!(position, FIRST_ROOM.entry);
            }

            send(&mut second, walk_to(second_destination));
            let surviving = single_room_neighborhood.then(|| {
                let (surviving, _) = expect_step(
                    SECONDARY_CHARACTER,
                    2,
                    [87, 119],
                    Some(second_destination),
                    false,
                );
                for (position, destination) in [
                    ([86, 119], Some(second_destination)),
                    (second_destination, None),
                ] {
                    assert_eq!(
                        expect_step(SECONDARY_CHARACTER, 2, position, destination, true).0,
                        surviving
                    );
                }
                surviving
            });
            expect_pong(&mut second);
            let mut first = admit(NAME, 1, FIRST_ROOM);
            if single_room_neighborhood {
                expect_peer_assignment(&mut first, 2, PEER_NAME, second_destination);
                expect_peer_assignment(&mut second, 1, NAME, FIRST_ROOM.entry);
            }
            expect_pong(&mut first);
            expect_pong(&mut second);
            leave_host(&mut second);
            let (secondary, position) = retired.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(secondary.identity, SECONDARY_CHARACTER);
            if let Some(surviving) = surviving {
                assert_eq!(secondary, surviving);
                assert_eq!(position, second_destination);
                expect_peer_removal(&mut first, 2);
            } else {
                assert_eq!(position, PEER_ROOM.entry);
            }
            leave_host(&mut first);
            let (current, position) = retired.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(current.identity, PRIMARY_CHARACTER);
            assert_ne!(current.connection, former.connection);
            assert_eq!(position, FIRST_ROOM.entry);
            server.join().unwrap().unwrap();
            assert!(observed.try_recv().is_err());
        });
        assert_eq!(paired_positions(&app), [None, None]);
    }
}

#[test]
fn prepared_pair_overhead_expires_and_follows_the_current_generation() {
    const ONE_BYTE_EXPIRY: u32 = 132;
    const TWO_BYTE_EXPIRY: u32 = 140;
    const SPEAKER_ENTRY: [u16; 2] = [94, 117];
    const LISTENER_ENTRY: [u16; 2] = [89, 117];
    let dir = authored_partition_archives([4, 1]);
    let primary = dir.path().join("primary.d2s");
    let secondary = dir.path().join("secondary.d2s");
    let primary_bytes = save();
    let secondary_bytes = saved_character(PEER_NAME);
    fs::write(&primary, &primary_bytes).unwrap();
    fs::write(&secondary, &secondary_bytes).unwrap();
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let pong = ServerMessage::Motion(ServerMotion::Pong { module: 0 });
    let clear = |unit_id| {
        ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
            unit_type: 0,
            unit_id,
        })
    };
    let queue = |peer: &mut Inbound<TcpStream>, message| {
        send(peer, message);
        catalogue_fence(peer);
    };
    let overhead = |text: &[u8]| {
        ClientMessage::OverheadMessage(c2s::OverheadMessage {
            chat_type: 0,
            language: 0,
            message: text.to_vec(),
            target: Vec::new(),
            extra: Vec::new(),
        })
    };
    assert_eq!(overhead(b"a").encode(), [0x14, 0, 0, b'a', 0, 0, 0]);
    assert_eq!(clear(1).encode(), [0x76, 0, 1, 0, 0, 0]);
    assert_eq!(clear(2).encode(), [0x76, 0, 2, 0, 0, 0]);
    let expect_text = |peer: &mut Inbound<TcpStream>, unit_id: u32, text: &[u8]| {
        let mut expected = vec![0x26, 5, 0, 0];
        expected.extend_from_slice(&unit_id.to_le_bytes());
        expected.extend_from_slice(&[0, 0, 0]);
        expected.extend_from_slice(text);
        expected.push(0);
        let wire = receive_frame(peer);
        assert_eq!(wire, expected);
        assert_eq!(
            ServerMessage::decode(&wire).unwrap(),
            ServerMessage::Chat(s2c::Chat {
                chat_type: 5,
                language: 0,
                unit_type: 0,
                unit_id,
                message_color: 0,
                name_color: 0,
                name: Vec::new(),
                message: text.to_vec(),
            })
        );
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = SPEAKER_ENTRY.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
            [&primary, &secondary],
            HASH,
            TOKEN,
            &mut archives,
            room,
            LISTENER_ENTRY.map(i64::from),
            &partition,
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
                    unlinks: None,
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
                let actual = observed
                    .recv_timeout(TIMEOUT)
                    .expect("host did not accept the next frame");
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
            };
            let through = |target| {
                assert!(frame.get() <= target);
                while frame.get() < target {
                    step();
                }
            };
            let pong_both = |speaker: &mut Inbound<TcpStream>, sibling: &mut Inbound<TcpStream>| {
                for peer in [&mut *speaker, &mut *sibling] {
                    queue(
                        peer,
                        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                    );
                }
                let now = step();
                assert_eq!(receive(speaker), pong);
                assert_eq!(receive(sibling), pong);
                now
            };
            let admit = |name, unit, entry, rooms: &[u16]| {
                let (mut peer, _) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, unit, entry);
                // The socket has written its private bootstrap. Let the owner
                // anchor the active gate at the frozen clock before the first step.
                if frame.get() == 0 {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step();
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                // The socket worker acknowledges 04 before processing this request.
                catalogue_fence(&mut peer);
                step();
                peer
            };

            let mut speaker = admit(NAME, 1, SPEAKER_ENTRY, &[17, 18, 19]);
            let mut sibling = admit(PEER_NAME, 2, LISTENER_ENTRY, &[17, 18]);
            expect_peer_assignment(&mut speaker, 2, PEER_NAME, LISTENER_ENTRY);
            expect_peer_assignment(&mut sibling, 1, NAME, SPEAKER_ENTRY);

            queue(&mut speaker, overhead(b"a"));
            let first = step();
            expect_text(&mut speaker, 1, b"a");
            expect_text(&mut sibling, 1, b"a");
            through(first + ONE_BYTE_EXPIRY - 2);
            assert_eq!(
                pong_both(&mut speaker, &mut sibling),
                first + ONE_BYTE_EXPIRY - 1
            );
            queue(&mut speaker, overhead(b"b"));
            queue(&mut sibling, overhead(b"s"));
            let replacement = step();
            assert_eq!(replacement, first + ONE_BYTE_EXPIRY);
            expect_text(&mut speaker, 1, b"b");
            expect_text(&mut speaker, 2, b"s");
            expect_text(&mut sibling, 2, b"s");
            expect_text(&mut sibling, 1, b"b");

            let hidden_entry = [95, 117];
            queue(&mut speaker, walk_to(hidden_entry));
            let hidden_frame = step();
            expect_room_visibility(&mut speaker, [20, 23], true);
            expect_peer_removal(&mut speaker, 2);
            expect_room_visibility(&mut speaker, [17, 23], false);
            expect_peer_removal(&mut sibling, 1);
            let (original, observed_hidden, walk) = walked.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(
                (original.identity, observed_hidden, walk.position),
                (PRIMARY_CHARACTER, hidden_frame, hidden_entry)
            );

            // Both texts expire at re-entry. The resident and reciprocal 0A
            // messages discharged the old foreign displays, leaving only own clears.
            through(replacement + ONE_BYTE_EXPIRY - 1);
            queue(&mut speaker, walk_to(SPEAKER_ENTRY));
            let due = step();
            assert_eq!(due, replacement + ONE_BYTE_EXPIRY);
            expect_room_visibility(&mut speaker, [17, 23], true);
            expect_peer_assignment(&mut speaker, 2, PEER_NAME, LISTENER_ENTRY);
            expect_room_visibility(&mut speaker, [20, 23], false);
            assert_eq!(receive(&mut speaker), clear(1));
            expect_peer_assignment(&mut sibling, 1, NAME, SPEAKER_ENTRY);
            assert_eq!(receive(&mut sibling), clear(2));
            let (returned, observed_due, walk) = walked.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(
                (returned, observed_due, walk.position),
                (original, due, SPEAKER_ENTRY)
            );
            pong_both(&mut speaker, &mut sibling);

            queue(&mut speaker, overhead(b"c"));
            let retiring_expiry = step() + ONE_BYTE_EXPIRY;
            expect_text(&mut speaker, 1, b"c");
            expect_text(&mut sibling, 1, b"c");
            send(&mut speaker, ClientMessage::EndGame(c2s::EndGame {}));
            let retired_speaker = loop {
                if let Ok((peer, _)) = retired.try_recv() {
                    break peer;
                }
                assert!(
                    frame.get() < retiring_expiry - 1,
                    "speaker did not retire before expiry"
                );
                step();
            };
            assert_eq!(retired_speaker, original);
            expect_leave(&mut speaker);
            expect_peer_removal(&mut sibling, 1);

            let mut speaker = admit(NAME, 1, SPEAKER_ENTRY, &[17, 18, 19]);
            expect_peer_assignment(&mut speaker, 2, PEER_NAME, LISTENER_ENTRY);
            expect_peer_assignment(&mut sibling, 1, NAME, SPEAKER_ENTRY);
            queue(&mut speaker, overhead(b"zz"));
            let rebound = step();
            assert!(rebound < retiring_expiry);
            expect_text(&mut speaker, 1, b"zz");
            expect_text(&mut sibling, 1, b"zz");

            through(retiring_expiry);
            pong_both(&mut speaker, &mut sibling);
            through(rebound + TWO_BYTE_EXPIRY);
            assert_eq!(receive(&mut speaker), clear(1));
            assert_eq!(receive(&mut sibling), clear(1));
            pong_both(&mut speaker, &mut sibling);

            stop.request_stop();
            server.join().unwrap().unwrap();
            let current = retired
                .try_iter()
                .find(|(peer, _)| peer.identity == PRIMARY_CHARACTER)
                .unwrap()
                .0;
            assert_ne!(current.connection, original.connection);
        });
        assert_eq!(paired_positions(&app), [None, None]);
        assert_eq!(fs::read(&primary).unwrap(), primary_bytes);
        assert_eq!(fs::read(&secondary).unwrap(), secondary_bytes);
    }
}

#[test]
fn prepared_pair_overhead_requires_the_authors_written_load_complete() {
    const LISTENER: [u16; 2] = [89, 117];
    const SPEAKER: [u16; 2] = [94, 117];
    const LOAD_FRAME: u32 = 3;
    const EXPIRY_DELAY: u32 = 132;
    const BEFORE_READY: [u8; 7] = [0x14, 0, 0, b'P', 0, 0, 0];
    const AFTER_READY: [u8; 7] = [0x14, 0, 0, b'Q', 0, 0, 0];
    const DISPLAY: [u8; 13] = [0x26, 5, 0, 0, 2, 0, 0, 0, 0, 0, 0, b'Q', 0];
    const CLEAR: [u8; 6] = [0x76, 0, 2, 0, 0, 0];

    struct Observer<'a> {
        app: &'a mut PairedCharacterAdmission,
        paused: mpsc::Sender<u32>,
        resume: mpsc::Receiver<()>,
        output: mpsc::Sender<(u32, Vec<Vec<u8>>)>,
    }

    impl MultiPeerApplication for Observer<'_> {
        fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
            self.app.game_flags(peer)
        }

        fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
            self.app.load(peer)
        }

        fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
            self.app.owner_ready_for_load_complete(peer)
        }

        fn overhead_requires_load_complete(&self) -> bool {
            self.app.overhead_requires_load_complete()
        }

        fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
            self.app.frame_started(frame, peers);
        }

        fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
            if frame == LOAD_FRAME {
                // Ingress collection is finished, but the speaker's 04 is not queued yet.
                self.paused.send(frame).map_err(io::Error::other)?;
                self.resume
                    .recv_timeout(PAUSE_TIMEOUT)
                    .map_err(io::Error::other)?;
            }
            self.app.advance(frame, inputs)
        }

        fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
            self.app.advance_bound_ready_owner(peer, frame, walks);
        }

        fn observe_ready_peers(
            &mut self,
            frame: u32,
            peers: &mut dyn Iterator<Item = Peer>,
        ) -> Vec<PeerReply> {
            let replies = self.app.observe_ready_peers(frame, peers);
            let overhead = replies
                .iter()
                .filter(|reply| matches!(reply.message.opcode(), 0x26 | 0x76))
                .map(|reply| reply.message.encode())
                .collect();
            self.output.send((frame, overhead)).unwrap();
            replies
        }

        fn queue_active_pongs(&self, peer: Peer) -> bool {
            self.app.queue_active_pongs(peer)
        }

        fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
            self.app.fixed_peer_departed(peer, cause);
        }

        fn save(&mut self, peer: Peer) -> io::Result<()> {
            self.app.save(peer)
        }
    }

    let data = authored_partition_archives([4, 1]);
    let paths = [
        data.path().join("primary.d2s"),
        data.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = LISTENER.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SPEAKER.map(i64::from),
            &partition,
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (paused, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (output, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                multi_peer::run_with_clock(
                    listener,
                    compression,
                    &authorized,
                    &mut Observer {
                        app: &mut app,
                        paused,
                        resume,
                        output,
                    },
                    &stop,
                    || {
                        if thread::current().id() == owner {
                            clock_samples.fetch_add(1, Ordering::Release);
                        }
                        elapsed.load(Ordering::Acquire)
                    },
                )
            });
            let bootstrap = |name, unit, position, rooms: &[u16]| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                peer
            };
            let advance_clock = || {
                elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
            };
            let expect_frame = |frame, expected: &[&[u8]]| {
                let (actual, packets) = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame);
                assert_eq!(
                    packets.iter().map(Vec::as_slice).collect::<Vec<_>>(),
                    expected
                );
            };
            let step = |frame, expected: &[&[u8]]| {
                advance_clock();
                expect_frame(frame, expected);
            };

            let fence = |peer: &mut Inbound<TcpStream>| {
                send(peer, ClientMessage::JoinList(c2s::JoinList {}));
                let mut expected = [0; 53];
                expected[0] = 0xb2;
                expected[51..].copy_from_slice(&u16::MAX.to_le_bytes());
                assert_eq!(receive_frame(peer), expected);
            };

            let mut listener = bootstrap(NAME, 1, LISTENER, &[17, 18]);
            fence(&mut listener);
            let samples = clock_samples.load(Ordering::Acquire) + 3;
            let deadline = Instant::now() + TIMEOUT;
            while clock_samples.load(Ordering::Acquire) < samples {
                assert!(Instant::now() < deadline, "host did not sample its clock");
                thread::yield_now();
            }
            step(1, &[]);
            assert_eq!(receive_frame(&mut listener), [0x04]);
            fence(&mut listener);
            step(2, &[]);

            let mut speaker = bootstrap(PEER_NAME, 2, SPEAKER, &[17, 18, 19]);
            advance_clock();
            assert_eq!(waiting.recv_timeout(PAUSE_TIMEOUT).unwrap(), LOAD_FRAME);
            speaker.write_all(&BEFORE_READY).unwrap();
            // The catalogue is handled by the same socket worker after it decodes P.
            fence(&mut speaker);
            release.send(()).unwrap();

            expect_frame(LOAD_FRAME, &[]);
            assert_eq!(receive_frame(&mut speaker), [0x04]);
            fence(&mut speaker);
            step(LOAD_FRAME + 1, &[]);
            expect_peer_assignment(&mut listener, 2, PEER_NAME, SPEAKER);
            expect_peer_assignment(&mut speaker, 1, NAME, LISTENER);

            speaker.write_all(&AFTER_READY).unwrap();
            fence(&mut speaker);
            let shown = LOAD_FRAME + 2;
            step(shown, &[&DISPLAY, &DISPLAY]);
            for peer in [&mut listener, &mut speaker] {
                assert_eq!(receive_frame(peer), DISPLAY);
            }

            let expires = shown + EXPIRY_DELAY;
            for frame in shown + 1..expires {
                step(frame, &[]);
            }
            step(expires, &[&CLEAR, &CLEAR]);
            for peer in [&mut listener, &mut speaker] {
                assert_eq!(receive_frame(peer), CLEAR);
            }
            step(expires + 1, &[]);
            for peer in [&mut listener, &mut speaker] {
                send(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                fence(peer);
            }
            step(expires + 2, &[]);
            for peer in [&mut listener, &mut speaker] {
                assert_eq!(
                    receive(peer),
                    ServerMessage::Motion(ServerMotion::Pong { module: 0 })
                );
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

fn catalogue_fence(peer: &mut Inbound<TcpStream>) {
    send(peer, ClientMessage::JoinList(c2s::JoinList {}));
    let ServerMessage::GameListEntry(entry) = receive(peer) else {
        panic!("expected unadvertised catalogue terminator");
    };
    assert_eq!((entry.game_id, entry.client_count), (u16::MAX, 0));
}
#[test]
fn prepared_pair_roster_tracks_ready_members_across_room_visibility() {
    const PRIMARY_ENTRY: [u16; 2] = [89, 117];
    const SECONDARY_ENTRY: [u16; 2] = [95, 117];
    const NEAR_ENTRY: [u16; 2] = [94, 117];
    let dir = authored_partition_archives([4, 1]);
    add_authored_roster_stat_table(dir.path());
    let primary = dir.path().join("primary.d2s");
    let secondary = dir.path().join("secondary.d2s");
    let save_with_level = |name, header_level, gf: &[u8]| {
        let mut bytes = saved_character(name);
        bytes[43] = header_level;
        let empty = b"gf\xff\x01";
        assert_eq!(&bytes[STATS_OFFSET..STATS_OFFSET + empty.len()], empty);
        bytes.splice(STATS_OFFSET..STATS_OFFSET + empty.len(), gf.iter().copied());
        let len = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
        update_checksum(&mut bytes);
        bytes
    };
    // These are two ID 12 words. The live level is the last value (37/0),
    // independent of the nonzero header byte used to validate the save.
    let primary_bytes = save_with_level(NAME, 29, b"gf\x0c\x18\x0c\x4a\xff\x01");
    let secondary_bytes = save_with_level(PEER_NAME, 31, b"gf\x0c\x18\x0c\x00\xff\x01");
    fs::write(&primary, &primary_bytes).unwrap();
    fs::write(&secondary, &secondary_bytes).unwrap();
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);

    let expect_departure =
        |peer: &mut Inbound<TcpStream>, roster: &mut PartyRoster, requests: &mut PartyRequests| {
            let wire = receive_frame(peer);
            assert_eq!(wire, [0x5c, 2, 0, 0, 0]);
            assert_eq!(
                ServerMessage::decode(&wire).unwrap(),
                ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: 2 })
            );
            apply_party_roster_frame(roster, &wire);
            expect_leave_event(peer, PEER_NAME, b"");
            assert!(roster.member(2).is_none());
            assert_eq!(requests.pending(roster), None);
            assert_eq!(
                requests.request(roster, PartyAction::Invite, 2),
                Err(PartyRefusal::NotInRoster)
            );
        };
    let assign_party = |player_id| {
        ServerMessage::AssignParty(s2c::AssignParty {
            player_id,
            party_id: NO_PARTY,
        })
    };
    let neutral_state =
        |unit_id| ServerMessage::PlayerRelation(s2c::PlayerRelation { unit_id, party: 0 });
    let neutral_flags = |player_id, other_id| {
        ServerMessage::RelationUpdate(s2c::RelationUpdate {
            player_id,
            other_id,
            flags: 0,
        })
    };
    let expect_secondary_rosters =
        |first: &mut Inbound<TcpStream>,
         first_roster: &mut PartyRoster,
         first_requests: &mut PartyRequests,
         second: &mut Inbound<TcpStream>| {
            let mut second_roster = PartyRoster::new();
            second_roster.set_local(2);
            let mut second_requests = PartyRequests::new();

            expect_roster_join(second, &mut second_roster, 1, NAME, 37);
            expect_roster_join(second, &mut second_roster, 2, PEER_NAME, 0);
            expect_roster_join(first, first_roster, 2, PEER_NAME, 0);
            assert_eq!(
                first_requests.request(first_roster, PartyAction::Invite, 2),
                Err(PartyRefusal::State(None))
            );
            expect_party_seed(first, first_roster, neutral_state(2));
            expect_party_seed(second, &mut second_roster, assign_party(1));
            assert_eq!(
                second_requests.request(&second_roster, PartyAction::Invite, 1),
                Err(PartyRefusal::State(None))
            );
            for packet in [
                neutral_state(1),
                neutral_flags(1, 2),
                assign_party(2),
                neutral_flags(2, 1),
            ] {
                expect_party_seed(second, &mut second_roster, packet);
            }
            expect_roster_join_announcement(first, PEER_NAME, b"");
            expect_roster_join_announcement(second, PEER_NAME, b"");
            for roster in [&*first_roster, &second_roster] {
                let members: Vec<_> = roster
                    .members()
                    .into_iter()
                    .map(|member| (member.player, member.level, member.party))
                    .collect();
                assert_eq!(members, [(1, 37, NO_PARTY), (2, 0, NO_PARTY)]);
            }
            assert_eq!(second_roster.flags(1, 2), Some(0));
            assert_eq!(second_roster.flags(2, 1), Some(0));
            assert_eq!(first_roster.flags(1, 2), None);
            assert_eq!(first_roster.flags(2, 1), None);

            // Only exercise the client request gate. The host receives no invite.
            assert_eq!(
                first_requests
                    .request(first_roster, PartyAction::Invite, 2)
                    .unwrap()
                    .encode(),
                [0x5e, 6, 2, 0, 0, 0]
            );
            assert_eq!(
                second_requests
                    .request(&second_roster, PartyAction::Invite, 1)
                    .unwrap()
                    .encode(),
                [0x5e, 6, 1, 0, 0, 0]
            );
        };
    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = PRIMARY_ENTRY.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
            [&primary, &secondary],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECONDARY_ENTRY.map(i64::from),
            &partition,
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let (releases, retired) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (unlinks, unlinked) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: None,
                    state_frames: None,
                    unlinks: Some(unlinks),
                };
                multi_peer::run_with_options(
                    listener,
                    compression,
                    &authorized,
                    &mut observer,
                    &stop,
                    HostOptions {
                        session_limit: NonZeroUsize::new(4),
                        advertise: None,
                    },
                )
            });
            let admit = |name, unit, entry, rooms: &[u16]| {
                let (mut peer, _) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, unit, entry);
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                peer
            };
            let mut first = admit(NAME, 1, PRIMARY_ENTRY, &[17, 18]);
            let mut first_roster = PartyRoster::new();
            first_roster.set_local(1);
            let mut first_requests = PartyRequests::new();
            expect_roster_join(&mut first, &mut first_roster, 1, NAME, 37);
            expect_party_seed(&mut first, &mut first_roster, assign_party(1));
            expect_roster_join_announcement(&mut first, NAME, b"");

            let mut not_ready = begin_hosted_logon(address, compression, PEER_NAME).into_inner();
            expect_pong(&mut first);
            not_ready.shutdown(Shutdown::Write).unwrap();
            assert_eq!(not_ready.read(&mut [0]).unwrap(), 0);
            let never_ready = unlinked.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(never_ready.identity, SECONDARY_CHARACTER);
            assert_eq!(retired.try_recv(), Err(mpsc::TryRecvError::Empty));
            expect_pong(&mut first);
            assert_eq!(
                first_requests.request(&first_roster, PartyAction::Invite, 2),
                Err(PartyRefusal::NotInRoster)
            );

            let mut second = admit(PEER_NAME, 2, SECONDARY_ENTRY, &[18, 19, 20]);
            expect_secondary_rosters(
                &mut first,
                &mut first_roster,
                &mut first_requests,
                &mut second,
            );
            expect_pong(&mut first);
            expect_pong(&mut second);

            // The whole-game roster stays while the same player crosses
            // into and out of the first owner's room neighborhood.
            send(&mut second, walk_to(NEAR_ENTRY));
            expect_room_visibility(&mut second, [17, 23], true);
            expect_peer_assignment(&mut second, 1, NAME, PRIMARY_ENTRY);
            assert_eq!(
                receive(&mut second),
                ServerMessage::PartyInfo(s2c::PartyInfo {
                    unit_id: 1,
                    party_id: NO_PARTY,
                    level: 37,
                    ..Default::default()
                }),
            );
            expect_foreign_level(&mut second, 1, 37);
            expect_room_visibility(&mut second, [20, 23], false);
            expect_peer_assignment(&mut first, 2, PEER_NAME, NEAR_ENTRY);
            assert_eq!(
                receive(&mut first),
                ServerMessage::PartyInfo(s2c::PartyInfo {
                    unit_id: 2,
                    party_id: NO_PARTY,
                    level: 0,
                    ..Default::default()
                }),
            );
            expect_foreign_level(&mut first, 2, 0);
            let (original, _, step) = walked.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(original.identity, SECONDARY_CHARACTER);
            assert_ne!(original.connection, never_ready.connection);
            assert_eq!(step.position, NEAR_ENTRY);
            expect_pong(&mut first);
            expect_pong(&mut second);

            send(&mut second, walk_to(SECONDARY_ENTRY));
            expect_room_visibility(&mut second, [20, 23], true);
            expect_peer_removal(&mut second, 1);
            expect_room_visibility(&mut second, [17, 23], false);
            expect_peer_removal(&mut first, 2);
            let (returned, _, step) = walked.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(returned, original);
            assert_eq!(step.position, SECONDARY_ENTRY);
            expect_pong(&mut first);
            expect_pong(&mut second);
            assert!(first_requests.pending(&first_roster).is_some());

            leave_host(&mut second);
            assert_eq!(retired.recv_timeout(TIMEOUT).unwrap().0, original);
            assert_eq!(unlinked.recv_timeout(TIMEOUT).unwrap(), original);
            expect_departure(&mut first, &mut first_roster, &mut first_requests);
            let mut second = admit(PEER_NAME, 2, SECONDARY_ENTRY, &[18, 19, 20]);
            expect_secondary_rosters(
                &mut first,
                &mut first_roster,
                &mut first_requests,
                &mut second,
            );
            expect_pong(&mut first);
            expect_pong(&mut second);

            leave_host(&mut second);
            let current = unlinked.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(retired.recv_timeout(TIMEOUT).unwrap().0, current);
            assert_eq!(current.identity, original.identity);
            assert_ne!(current.connection, original.connection);
            expect_departure(&mut first, &mut first_roster, &mut first_requests);
            expect_pong(&mut first);
            leave_host(&mut first);
            server.join().unwrap().unwrap();
            assert_eq!(
                unlinked.recv_timeout(TIMEOUT).unwrap().identity,
                PRIMARY_CHARACTER
            );
            assert!(unlinked.try_recv().is_err());
        });
        assert_eq!(paired_positions(&app), [None, None]);
        assert_eq!(fs::read(&primary).unwrap(), primary_bytes);
        assert_eq!(fs::read(&secondary).unwrap(), secondary_bytes);
    }
}

#[test]
fn prepared_pair_party_commands_follow_roster_through_unlink() {
    use d2_gs::party_roster::{
        RelationCommand, RelationKind, RelationRefusal, RelationRequests,
    };

    struct Client {
        peer: Inbound<TcpStream>,
        roster: PartyRoster,
        requests: PartyRequests,
    }

    impl Client {
        fn expect_facts(&mut self, facts: impl IntoIterator<Item = ServerMessage>) {
            for fact in facts {
                expect_party_seed(&mut self.peer, &mut self.roster, fact);
            }
        }

        fn expect_event(&mut self, player: u32, kind: PartyScreenEvent, color: u8) {
            let mut expected = [0; 40];
            expected[..3].copy_from_slice(&[0x5a, 7, color]);
            expected[3..7].copy_from_slice(&player.to_le_bytes());
            expected[7] = kind.code();
            let wire = receive_frame(&mut self.peer);
            assert_eq!(wire, expected);
            let ServerMessage::GameEvent(event) = ServerMessage::decode(&wire).unwrap() else {
                panic!("expected party screen event {kind:?}");
            };
            assert_eq!(
                GameEvent::parse(&event).party_screen(),
                Some((player, kind))
            );
        }
    }

    const ONE_BYTE_EXPIRY: u32 = 132;
    const NEAR: [u16; 2] = [94, 117];
    const FIRST: [u16; 2] = [89, 117];
    const SECOND: [u16; 2] = [95, 117];
    const WALK_END: [u16; 2] = [97, 117];
    // The Rogue Encampment, levels.txt Id 1.
    const TOWN_AREA: u16 = 1;
    let dir = authored_partition_archives([4, 1]);
    add_authored_vital_roster_stat_table(dir.path());
    let paths = [
        dir.path().join("primary.d2s"),
        dir.path().join("secondary.d2s"),
    ];
    // The saved Q8 life values represent 30 of 40 (75%) and 50 of 50 (100%).
    const LIFE_PERCENT: [u16; 2] = [75, 100];
    let saved_life = [(30 << 8, 40 << 8), (50 << 8, 50 << 8)];
    let original_saves = [(NAME, 29, 37, saved_life[0]), (PEER_NAME, 31, 0, saved_life[1])].map(
        |(name, header, level, (life, max_life))| {
        let mut bytes = saved_character(name);
        bytes[43] = header;
        let old_end = STATS_OFFSET + b"gf\xff\x01".len();
        assert_eq!(&bytes[STATS_OFFSET..old_end], b"gf\xff\x01");
        let stat = |id, value| d2_save::save_sections::CharStat {
            id,
            param: 0,
            value,
        };
        let stats = [stat(6, life), stat(7, max_life), stat(12, level)];
        let gf = encode_stats(&stats, |id| match id {
            6 | 7 => Some((21, 0)),
            12 => Some((7, 0)),
            _ => None,
        })
        .unwrap();
        bytes.splice(STATS_OFFSET..old_end, gf);
        let len = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
        update_checksum(&mut bytes);
        bytes
    },
    );
    for (path, bytes) in paths.iter().zip(&original_saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let assign = |player_id, party_id| {
        ServerMessage::AssignParty(s2c::AssignParty {
            player_id,
            party_id,
        })
    };
    let state =
        |unit_id, party| ServerMessage::PlayerRelation(s2c::PlayerRelation { unit_id, party });
    let relation_flags = |player_id, other_id, flags| {
        ServerMessage::RelationUpdate(s2c::RelationUpdate {
            player_id,
            other_id,
            flags,
        })
    };
    let flags = |player_id, other_id| relation_flags(player_id, other_id, 0);
    let flagged_info = |unit_id, party_id, level, flags, party_flags| {
        ServerMessage::PartyInfo(s2c::PartyInfo {
            unit_id,
            party_id,
            level,
            flags,
            party_flags,
        })
    };
    let info = |unit_id, party_id, level, party_flags| {
        flagged_info(unit_id, party_id, level, 0, party_flags)
    };
    let overhead = |text| {
        ClientMessage::OverheadMessage(c2s::OverheadMessage {
            chat_type: 0,
            language: 0,
            message: vec![text],
            target: Vec::new(),
            extra: Vec::new(),
        })
    };
    let public = |language, text: &[u8]| {
        ClientMessage::Chat(c2s::Chat {
            chat_type: 1,
            language,
            message: text.to_vec(),
            target: Vec::new(),
            extra: Vec::new(),
        })
    };
    assert_eq!(
        public(7, b"copper coil").encode().as_slice(),
        b"\x15\x01\x07copper coil\0\0\0"
    );
    let expect_public = |client: &mut Client, name: &str, level, language, text: &[u8]| {
        let mut expected = vec![0x26, 1, language, 2, 0, 0, 0, 0, 0, level];
        expected.extend_from_slice(name.as_bytes());
        expected.push(0);
        expected.extend_from_slice(text);
        expected.push(0);
        let wire = receive_frame(&mut client.peer);
        assert_eq!(wire, expected);
        assert_eq!(
            ServerMessage::decode(&wire).unwrap(),
            ServerMessage::Chat(s2c::Chat {
                chat_type: 1,
                language,
                unit_type: 2,
                unit_id: 0,
                message_color: 0,
                name_color: level,
                name: name.as_bytes().to_vec(),
                message: text.to_vec(),
            })
        );
    };
    // Event 11 sends 0x7F with the ally's life percentage and level. The two
    // players stay within a collision distance of 50, so no 0x90 follows.
    let expect_ally = |client: &mut Client, unit_id: u32, area: u16| {
        let life_percent = LIFE_PERCENT[unit_id as usize - 1];
        let mut expected = [0; 10];
        expected[..2].copy_from_slice(&[0x7f, 1]);
        expected[2..4].copy_from_slice(&life_percent.to_le_bytes());
        expected[4..8].copy_from_slice(&unit_id.to_le_bytes());
        expected[8..10].copy_from_slice(&area.to_le_bytes());
        let wire = receive_frame(&mut client.peer);
        assert_eq!(wire, expected);
        assert_eq!(
            ServerMessage::decode(&wire).unwrap(),
            ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo {
                is_player: 1,
                life_percent,
                unit_id: unit_id as i32,
                area,
            })
        );
    };
    let expect_text = |client: &mut Client, unit_id, text| {
        assert_eq!(
            receive(&mut client.peer),
            ServerMessage::Chat(s2c::Chat {
                chat_type: 5,
                language: 0,
                unit_type: 0,
                unit_id,
                message_color: 0,
                name_color: 0,
                name: Vec::new(),
                message: vec![text],
            })
        );
    };
    let expect_clear = |client: &mut Client, unit_id| {
        assert_eq!(
            receive(&mut client.peer),
            ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
                unit_type: 0,
                unit_id
            })
        );
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = FIRST.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECOND.map(i64::from),
            &partition,
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        // End the run with `request_stop`. The host uses the test's elapsed counter, so a
        // wall-clock deadline could interrupt a slow run.
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (steps, walks) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        let (unlinks, unlinked) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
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
            // Placement arms event 11 on the first frame after each load.
            let armed = Cell::new([0u32; 2]);
            let step = || {
                elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                let actual = observed
                    .recv_timeout(TIMEOUT)
                    .expect("host did not accept the next frame");
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
            };
            let through = |target| {
                assert!(frame.get() <= target);
                while frame.get() < target {
                    step();
                }
            };
            let queue = |client: &mut Client, message| {
                send(&mut client.peer, message);
                catalogue_fence(&mut client.peer);
            };
            let expect_walk = |accepted, position, destination, quiet| {
                let (peer, at, motion) = walks.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(peer.identity, SECONDARY_CHARACTER);
                assert_eq!(
                    (
                        at,
                        motion.unit_id,
                        motion.position,
                        motion.destination,
                        motion.quiet
                    ),
                    (accepted, 2, position, destination, quiet)
                );
                peer
            };
            let begin_admission = |name, unit, position, rooms: &[u16]| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                if frame.get() == 0 {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                (peer, assigned)
            };
            let finish_admission = |mut peer, assigned| {
                step();
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                catalogue_fence(&mut peer);
                step();
                let mut roster = PartyRoster::new();
                roster.set_local(assigned);
                Client {
                    peer,
                    roster,
                    requests: PartyRequests::new(),
                }
            };
            let admit_second = |first: &mut Client, loading_text: &[u8]| {
                let (mut peer, assigned) = begin_admission(PEER_NAME, 2, SECOND, &[18, 19, 20]);
                armed.set([armed.get()[0], frame.get() + 1]);
                // Both inputs are parsed before this frame, but this socket
                // has yet to write 04. Only the already-ready sender can echo.
                queue(first, public(7, loading_text));
                send(&mut peer, public(0, b"uncured paper spool"));
                catalogue_fence(&mut peer);
                let mut second = finish_admission(peer, assigned);
                expect_public(first, NAME, 37, 7, loading_text);
                expect_roster_join(&mut second.peer, &mut second.roster, 1, NAME, 37);
                expect_roster_join(&mut second.peer, &mut second.roster, 2, PEER_NAME, 0);
                second.expect_facts([
                    assign(1, NO_PARTY),
                    state(1, 0),
                    flags(1, 2),
                    assign(2, NO_PARTY),
                    flags(2, 1),
                ]);
                expect_roster_join(&mut first.peer, &mut first.roster, 2, PEER_NAME, 0);
                first.expect_facts([state(2, 0)]);
                expect_roster_join_announcement(&mut first.peer, PEER_NAME, b"");
                expect_roster_join_announcement(&mut second.peer, PEER_NAME, b"");
                second
            };
            let submit = |client: &mut Client, action, player, wire: [u8; 6]| {
                let request = if action == PartyAction::Leave {
                    client.requests.request_leave(&client.roster)
                } else {
                    client.requests.request(&client.roster, action, player)
                }
                .unwrap();
                assert_eq!(request.encode(), wire);
                request.write(&mut client.peer).unwrap();
                catalogue_fence(&mut client.peer);
                step();
            };
            let invite = |first: &mut Client, second: &mut Client| {
                submit(first, PartyAction::Invite, 2, [0x5e, 6, 2, 0, 0, 0]);
                first.expect_facts([state(2, 4)]);
                second.expect_event(1, PartyScreenEvent::ReceivedInvite, 2);
                second.expect_facts([state(1, 2)]);
                assert_eq!(first.requests.pending(&first.roster), None);
            };
            let accept = |first: &mut Client, second: &mut Client, party, outgoing| {
                submit(second, PartyAction::Accept, 1, [0x5e, 8, 1, 0, 0, 0]);
                for client in [&mut *first, &mut *second] {
                    client.expect_facts([
                        assign(1, party),
                        assign(2, party),
                        relation_flags(2, 1, outgoing),
                        flags(1, 2),
                    ]);
                }
                first.expect_event(2, PartyScreenEvent::JoinedParty, 2);
                first.expect_facts([state(2, 1), assign(1, party), assign(2, party)]);
                second.expect_facts([state(1, 1)]);
                second.expect_event(1, PartyScreenEvent::NowAllied, 2);
                second.expect_facts([assign(1, party), state(1, 1), assign(2, party)]);
                for client in [&mut *first, &mut *second] {
                    assert_eq!(client.roster.member(1).unwrap().party(), Some(party));
                    assert_eq!(client.roster.member(2).unwrap().party(), Some(party));
                    assert_eq!(client.roster.flags(2, 1), Some(outgoing));
                    assert_eq!(client.roster.flags(1, 2), Some(0));
                    assert_eq!(client.requests.pending(&client.roster), None);
                }
            };
            let ping = || ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 });
            let expect_pong = |client: &mut Client| {
                assert_eq!(
                    receive(&mut client.peer),
                    ServerMessage::Motion(ServerMotion::Pong { module: 0 })
                );
            };
            let pong = |client: &mut Client| {
                queue(client, ping());
                step();
                expect_pong(client);
            };
            let pong_both = |first: &mut Client, second: &mut Client| {
                queue(first, ping());
                queue(second, ping());
                let now = step();
                expect_pong(first);
                expect_pong(second);
                now
            };
            let expect_toggle = |first: &mut Client, second: &mut Client, mask, broadcast| {
                if broadcast {
                    for client in [&mut *first, &mut *second] {
                        client.expect_facts([relation_flags(2, 1, mask)]);
                    }
                }
                first.expect_facts([info(2, 3, 0, 1)]);
                second.expect_facts([flagged_info(1, 3, 37, mask, 1)]);
                for client in [first, second] {
                    assert_eq!(client.roster.flags(2, 1), Some(mask));
                    assert_eq!(client.roster.flags(1, 2), Some(0));
                }
            };
            let send_relation = |second: &mut Client, command: RelationCommand, wire: [u8; 7]| {
                assert_eq!(command.encode(), wire);
                command.write(&mut second.peer).unwrap();
                catalogue_fence(&mut second.peer);
            };

            let end_game = |client: &mut Client| {
                send(&mut client.peer, ClientMessage::EndGame(c2s::EndGame {}));
                let unlinked_peer = loop {
                    if let Ok(peer) = unlinked.try_recv() {
                        break peer;
                    }
                    step();
                };
                expect_leave(&mut client.peer);
                assert_eq!(retired.recv_timeout(TIMEOUT).unwrap().0, unlinked_peer);
                step();
                unlinked_peer
            };

            let (peer, assigned) = begin_admission(NAME, 1, FIRST, &[17, 18]);
            armed.set([frame.get() + 1, 0]);
            let mut first = finish_admission(peer, assigned);
            expect_roster_join(&mut first.peer, &mut first.roster, 1, NAME, 37);
            first.expect_facts([assign(1, NO_PARTY)]);
            expect_roster_join_announcement(&mut first.peer, NAME, b"");
            let mut second = admit_second(&mut first, b"sealed ink packet");

            // These rooms are outside each other's view. Only the two public
            // messages belong in either recipient's FIFO.
            let directed = ClientMessage::Chat(c2s::Chat {
                chat_type: 1,
                language: 0,
                message: b"closed drawer".to_vec(),
                target: PEER_NAME.as_bytes().to_vec(),
                extra: Vec::new(),
            });
            let extended = ClientMessage::Chat(c2s::Chat {
                chat_type: 1,
                language: 0,
                message: b"spare shim".to_vec(),
                target: Vec::new(),
                extra: vec![9],
            });
            for message in [
                public(0, b"violet brass"),
                directed,
                extended,
                public(7, b"copper coil"),
            ] {
                send(&mut first.peer, message);
            }
            catalogue_fence(&mut first.peer);
            step();
            for client in [&mut first, &mut second] {
                expect_public(client, NAME, 37, 0, b"violet brass");
                expect_public(client, NAME, 37, 7, b"copper coil");
            }
            pong_both(&mut first, &mut second);
            invite(&mut first, &mut second);

            submit(&mut first, PartyAction::Cancel, 2, [0x5e, 7, 2, 0, 0, 0]);
            first.expect_facts([state(2, 0)]);
            second.expect_event(1, PartyScreenEvent::InvitationCancelled, 9);
            second.expect_facts([state(1, 0)]);
            assert_eq!(first.requests.pending(&first.roster), None);

            invite(&mut first, &mut second);
            accept(&mut first, &mut second, 3, 0);
            let allied_at = frame.get();

            queue(&mut second, walk_to(NEAR));
            let entered_at = step();
            let expect_entry = |first: &mut Client, second: &mut Client, second_flags| {
                expect_room_visibility(&mut second.peer, [17, 23], true);
                expect_peer_assignment(&mut second.peer, 1, NAME, FIRST);
                second.expect_facts([flagged_info(1, 3, 37, second_flags, 1)]);
                expect_foreign_level(&mut second.peer, 1, 37);
                expect_room_visibility(&mut second.peer, [20, 23], false);
                expect_peer_assignment(&mut first.peer, 2, PEER_NAME, NEAR);
                first.expect_facts([info(2, 3, 0, 1)]);
                expect_foreign_level(&mut first.peer, 2, 0);
            };
            expect_entry(&mut first, &mut second, 0);
            let mover = expect_walk(entered_at, NEAR, None, false);

            let mut relations = RelationRequests::new();
            let squelch = |requests: &mut RelationRequests, second: &Client, on| {
                requests.request(&second.roster, RelationKind::Squelch, 1, on, false)
            };
            let ignore = |on| RelationCommand {
                kind: RelationKind::Ignore,
                player: 1,
                on,
            };
            queue(&mut first, overhead(b'a'));
            let first_text = step();
            expect_text(&mut first, 1, b'a');
            expect_text(&mut second, 1, b'a');

            // The catalogue receipts fence socket ingress before this accepted frame.
            let mute = squelch(&mut relations, &second, true).unwrap();
            send_relation(&mut second, mute, [0x5d, 3, 1, 1, 0, 0, 0]);
            queue(&mut first, overhead(b'b'));
            queue(&mut first, public(7, b"folded vellum"));
            let blocked_text = step();
            assert_eq!(blocked_text, first_text + 1);
            expect_toggle(&mut first, &mut second, 4, true);
            expect_text(&mut first, 1, b'b');
            expect_public(&mut first, NAME, 37, 7, b"folded vellum");
            assert_eq!(relations.pending(&second.roster), None);
            assert_eq!(
                squelch(&mut relations, &second, true),
                Err(RelationRefusal::Unchanged)
            );

            send_relation(&mut second, mute, [0x5d, 3, 1, 1, 0, 0, 0]);
            queue(&mut second, public(0, b"brass needle"));
            step();
            expect_toggle(&mut first, &mut second, 4, true);
            // Squelching the primary does not prevent the viewer from speaking.
            expect_public(&mut first, PEER_NAME, 0, 0, b"brass needle");
            expect_public(&mut second, PEER_NAME, 0, 0, b"brass needle");

            send_relation(&mut second, ignore(true), [0x5d, 2, 1, 1, 0, 0, 0]);
            queue(&mut second, overhead(b'q'));
            queue(&mut second, public(0, b"granite latch"));
            let ignored_text = step();
            expect_toggle(&mut first, &mut second, 6, true);
            expect_text(&mut second, 2, b'q');
            expect_public(&mut second, PEER_NAME, 0, 0, b"granite latch");

            let unmute = squelch(&mut relations, &second, false).unwrap();
            send_relation(&mut second, unmute, [0x5d, 3, 0, 1, 0, 0, 0]);
            queue(&mut second, public(0, b"tinned ruler"));
            step();
            expect_toggle(&mut first, &mut second, 2, true);
            assert_eq!(relations.pending(&second.roster), None);
            // Ignore alone blocks the speaker's foreign copy, leaving its echo.
            expect_public(&mut second, PEER_NAME, 0, 0, b"tinned ruler");
            assert!(pong_both(&mut first, &mut second) < blocked_text + ONE_BYTE_EXPIRY);

            send_relation(&mut second, unmute, [0x5d, 3, 0, 1, 0, 0, 0]);
            queue(&mut first, public(7, b"glass bobbin"));
            step();
            expect_toggle(&mut first, &mut second, 2, false);
            expect_public(&mut first, NAME, 37, 7, b"glass bobbin");
            expect_public(&mut second, NAME, 37, 7, b"glass bobbin");
            send_relation(&mut second, ignore(false), [0x5d, 2, 0, 1, 0, 0, 0]);
            step();
            expect_toggle(&mut first, &mut second, 0, true);
            assert!(pong_both(&mut first, &mut second) < ignored_text + ONE_BYTE_EXPIRY);

            queue(&mut second, overhead(b'r'));
            let resumed_text = step();
            expect_text(&mut first, 2, b'r');
            expect_text(&mut second, 2, b'r');

            // B still displays 'a'. The blocked replacement 'b' owns the expiry.
            let blocked_expiry = blocked_text + ONE_BYTE_EXPIRY;
            through(blocked_expiry - 2);
            assert_eq!(pong_both(&mut first, &mut second), blocked_expiry - 1);
            assert_eq!(step(), blocked_expiry);
            expect_clear(&mut first, 1);
            expect_clear(&mut second, 1);
            assert!(pong_both(&mut first, &mut second) < resumed_text + ONE_BYTE_EXPIRY);
            through(resumed_text + ONE_BYTE_EXPIRY);
            expect_clear(&mut first, 2);
            expect_clear(&mut second, 2);

            let mute = squelch(&mut relations, &second, true).unwrap();
            send_relation(&mut second, mute, [0x5d, 3, 1, 1, 0, 0, 0]);
            let muted_at = step();
            expect_toggle(&mut first, &mut second, 4, true);
            assert_eq!(relations.pending(&second.roster), None);

            // Clearing the gate and submitting new text share one accepted frame.
            let unmute = squelch(&mut relations, &second, false).unwrap();
            send_relation(&mut second, unmute, [0x5d, 3, 0, 1, 0, 0, 0]);
            queue(&mut first, overhead(b'c'));
            let fresh_text = step();
            assert_eq!(fresh_text, muted_at + 1);
            expect_toggle(&mut first, &mut second, 0, true);
            assert_eq!(relations.pending(&second.roster), None);
            expect_text(&mut first, 1, b'c');
            expect_text(&mut second, 1, b'c');
            // Each placement's event 11 first runs 250 frames later. The first
            // allied run sends each recipient a new 0x7F record. The rearmed runs
            // 30 frames later find the same life and level and stay quiet.
            let [first_event, second_event] = armed.get().map(|placed| placed + 250);
            assert!(allied_at < first_event && first_event < second_event);
            assert!(fresh_text < first_event && second_event + 30 < fresh_text + ONE_BYTE_EXPIRY);
            through(first_event);
            expect_ally(&mut first, 2, TOWN_AREA);
            through(second_event);
            expect_ally(&mut second, 1, TOWN_AREA);
            through(fresh_text + ONE_BYTE_EXPIRY);
            expect_clear(&mut first, 1);
            expect_clear(&mut second, 1);

            let mute = squelch(&mut relations, &second, true).unwrap();
            send_relation(&mut second, mute, [0x5d, 3, 1, 1, 0, 0, 0]);
            step();
            expect_toggle(&mut first, &mut second, 4, true);
            assert_eq!(relations.pending(&second.roster), None);
            send_relation(&mut second, ignore(true), [0x5d, 2, 1, 1, 0, 0, 0]);
            step();
            expect_toggle(&mut first, &mut second, 6, true);

            let expect_exit = |first: &mut Client, second: &mut Client| {
                expect_room_visibility(&mut second.peer, [20, 23], true);
                expect_peer_removal(&mut second.peer, 1);
                expect_room_visibility(&mut second.peer, [17, 23], false);
                expect_peer_removal(&mut first.peer, 2);
            };
            queue(&mut second, walk_to(SECOND));
            let lost = step();
            expect_exit(&mut first, &mut second);
            assert_eq!(expect_walk(lost, SECOND, None, false), mover);
            pong_both(&mut first, &mut second);

            // The same GUID re-enters with B's committed squelch and ignore flags.
            queue(&mut second, walk_to(NEAR));
            let reentered = step();
            expect_entry(&mut first, &mut second, 6);
            assert_eq!(expect_walk(reentered, NEAR, None, false), mover);
            pong_both(&mut first, &mut second);

            queue(&mut second, walk_to(WALK_END));
            let disjoint_at = step();
            expect_exit(&mut first, &mut second);

            assert_eq!(
                expect_walk(disjoint_at, SECOND, Some(WALK_END), false),
                mover
            );
            // The mover's worker acknowledges the prior map write before it
            // answers this catalogue request. The next owner turns stay quiet.
            catalogue_fence(&mut second.peer);
            for (offset, position, destination) in
                [(1, [96, 117], Some(WALK_END)), (2, WALK_END, None)]
            {
                let at = step();
                assert_eq!(at, disjoint_at + offset);
                assert_eq!(expect_walk(at, position, destination, true), mover);
            }
            assert_eq!(step(), disjoint_at + 3);
            assert!(matches!(walks.try_recv(), Err(mpsc::TryRecvError::Empty)));
            // A later normal packet fences any record sent while walking.
            assert_eq!(pong_both(&mut first, &mut second), disjoint_at + 4);

            submit(&mut second, PartyAction::Leave, 2, [0x5e, 9, 2, 0, 0, 0]);
            first.expect_event(2, PartyScreenEvent::LeftParty, 9);
            first.expect_facts([
                info(2, NO_PARTY, 0, 0),
                info(1, NO_PARTY, 37, 1),
                info(2, NO_PARTY, 0, 0),
                assign(1, NO_PARTY),
            ]);
            second.expect_facts([
                flagged_info(1, 3, 37, 6, 1),
                info(2, NO_PARTY, 0, 1),
                assign(2, NO_PARTY),
                flagged_info(1, NO_PARTY, 37, 6, 0),
            ]);
            for client in [&mut first, &mut second] {
                assert_eq!(client.roster.member(1).unwrap().party(), None);
                assert_eq!(client.roster.member(2).unwrap().party(), None);
                assert_eq!(client.roster.flags(2, 1), Some(6));
                assert_eq!(client.roster.flags(1, 2), Some(0));
                assert_eq!(client.requests.pending(&client.roster), None);
            }

            invite(&mut first, &mut second);
            accept(&mut first, &mut second, 4, 6);
            // EndGame retires the peer while its party membership is live.
            let original = end_game(&mut second);
            assert_eq!(original.identity, SECONDARY_CHARACTER);
            assert_eq!(original, mover);
            first.expect_facts([
                ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: 2 }),
                info(1, NO_PARTY, 37, 1),
                assign(1, NO_PARTY),
            ]);
            expect_leave_event(&mut first.peer, PEER_NAME, b"");
            assert!(first.roster.member(2).is_none());
            assert_eq!(first.roster.member(1).unwrap().party(), None);
            assert_eq!(first.roster.flags(2, 1), None);
            pong(&mut first);

            let mut second = admit_second(&mut first, b"unopened tin case");
            assert_eq!(second.roster.flags(2, 1), Some(0));
            assert_eq!(second.roster.flags(1, 2), Some(0));
            assert_eq!(
                second
                    .requests
                    .request(&second.roster, PartyAction::Accept, 1),
                Err(PartyRefusal::State(Some(0)))
            );
            pong(&mut first);
            pong(&mut second);

            // A later ordinary public message fences the invisible listener's
            // stream. Unlike public text, this disjoint 14 stays with its owner.
            queue(&mut first, overhead(b'z'));
            step();
            expect_text(&mut first, 1, b'z');
            queue(&mut first, public(7, b"chamfered tile"));
            step();
            expect_public(&mut first, NAME, 37, 7, b"chamfered tile");
            expect_public(&mut second, NAME, 37, 7, b"chamfered tile");

            let replacement = end_game(&mut second);
            assert_eq!(replacement.identity, original.identity);
            assert_ne!(replacement.connection, original.connection);
            first.expect_facts([ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: 2 })]);
            expect_leave_event(&mut first.peer, PEER_NAME, b"");
            pong(&mut first);

            stop.request_stop();
            server.join().unwrap().unwrap();
        });
        assert_eq!(paired_positions(&app), [None, None]);
        for (path, bytes) in paths.iter().zip(&original_saves) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}
fn expect_roster_join(
    peer: &mut Inbound<TcpStream>,
    roster: &mut PartyRoster,
    unit_id: u32,
    name: &str,
    level: u16,
) {
    let mut padded_name = vec![0; 16];
    padded_name[..name.len()].copy_from_slice(name.as_bytes());
    let mut expected = vec![0x5b, 0x24, 0];
    expected.extend(unit_id.to_le_bytes());
    expected.push(0);
    expected.extend_from_slice(&padded_name);
    expected.extend(level.to_le_bytes());
    expected.extend([0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0]);
    let wire = receive_frame(peer);
    assert_eq!(wire, expected);
    assert_eq!(
        ServerMessage::decode(&wire).unwrap(),
        ServerMessage::PlayerJoined(s2c::PlayerJoined {
            unit_id,
            class_id: 0,
            name: padded_name,
            level,
            party_id: u16::MAX,
            zero_1c: 0,
            party_flags: 0,
            guild_flags: 0,
            guild_tag: vec![0, 0],
        })
    );
    apply_party_roster_frame(roster, &wire);
}

#[track_caller]
pub(super) fn expect_roster_join_announcement(
    peer: &mut Inbound<TcpStream>,
    name: &str,
    account: &[u8],
) {
    let mut expected = [0; 40];
    expected[..3].copy_from_slice(&[0x5a, 2, 4]);
    expected[8..8 + name.len()].copy_from_slice(name.as_bytes());
    expected[24..24 + account.len()].copy_from_slice(account);
    assert_eq!(receive_frame(peer), expected);
}

/// The type 3 event the remaining players get after a leave's cleanup.
pub(super) fn expect_leave_event(peer: &mut Inbound<TcpStream>, name: &str, account: &[u8]) {
    let mut expected = [0; 40];
    expected[..3].copy_from_slice(&[0x5a, 3, 4]);
    expected[8..8 + name.len()].copy_from_slice(name.as_bytes());
    expected[24..24 + account.len()].copy_from_slice(account);
    assert_eq!(receive_frame(peer), expected);
}

fn expect_party_seed(
    peer: &mut Inbound<TcpStream>,
    roster: &mut PartyRoster,
    expected: ServerMessage,
) {
    let wire = receive_frame(peer);
    assert_eq!(wire, expected.encode());
    assert_eq!(ServerMessage::decode(&wire).unwrap(), expected);
    apply_party_roster_frame(roster, &wire);
}

fn apply_party_roster_frame(roster: &mut PartyRoster, wire: &[u8]) {
    let party_roster::Decoded::Frame(Some(packet), consumed) = party_roster::decode(wire) else {
        panic!("expected client roster decoder to accept {wire:x?}");
    };
    assert_eq!(consumed, wire.len());
    roster.apply(&packet);
}
fn add_authored_roster_stat_table(directory: &Path) {
    write_authored_roster_stat_table(directory, false);
}

/// The roster table plus the six saved vital rows (21 save bits, shift 8).
fn add_authored_vital_roster_stat_table(directory: &Path) {
    write_authored_roster_stat_table(directory, true);
}

fn write_authored_roster_stat_table(directory: &Path, vitals: bool) {
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    let mut archive =
        MpqArchive::create(directory.join("d2exp.mpq"), CreateOptions::default()).unwrap();
    archive
        .add_file_from_bytes(
            r"data\global\excel\itemstatcost.txt",
            &authored_roster_stats(vitals),
            AddFileOptions::default(),
        )
        .unwrap();
}

fn authored_roster_stats(vitals: bool) -> Vec<u8> {
    let mut stats = b"ID\tStat\tCSvBits\tCSvParam\tCSvSigned\tSave Bits\tfMin\top\top stat1\top stat2\top stat3\tSend Bits\tSend Param Bits\tSigned\tValShift\n".to_vec();
    if vitals {
        for (id, name) in [
            (6, "hitpoints"),
            (7, "maxhp"),
            (8, "mana"),
            (9, "maxmana"),
            (10, "stamina"),
            (11, "maxstamina"),
        ] {
            stats.extend_from_slice(
                format!("{id}\t{name}\t21\t0\t0\t0\t0\t0\t\t\t\t0\t0\t0\t8\n").as_bytes(),
            );
        }
    }
    stats.extend_from_slice(
        b"12\tlevel\t7\t0\t0\t0\t0\t0\t\t\t\t8\t0\t0\t0\n\
        172\talignment\t0\t0\t0\t0\t0\t0\t\t\t\t2\t0\t0\t0\n",
    );
    stats
}

fn expect_peer_assignment(
    peer: &mut Inbound<TcpStream>,
    unit_id: u32,
    name: &str,
    [x, y]: [u16; 2],
) {
    let mut name_bytes = vec![0; 16];
    name_bytes[..name.len()].copy_from_slice(name.as_bytes());
    assert_eq!(
        receive(peer),
        ServerMessage::CreatePlayer(s2c::CreatePlayer {
            unit_id,
            class_id: 0,
            name: name_bytes,
            x,
            y,
        })
    );
}

#[track_caller]
pub(super) fn expect_foreign_level(peer: &mut Inbound<TcpStream>, unit_id: u32, level: u16) {
    assert_eq!(
        receive(peer),
        ServerMessage::UnitStat(s2c::UnitStat {
            unit_id,
            stat: 0x0c,
            value: i32::from(level),
        })
    );
}

fn expect_peer_removal(peer: &mut Inbound<TcpStream>, unit_id: u32) {
    assert_eq!(
        receive(peer),
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 0,
            unit_id,
        })
    );
}

fn paired_positions(app: &PairedCharacterAdmission) -> [Option<(Peer, u32, [u16; 2])>; 2] {
    let rooms = app.owner_rooms.as_ref().unwrap();
    std::array::from_fn(|index| {
        let owner = rooms[index].occupant.as_ref();
        assert_eq!(app.slots[index].player.is_some(), owner.is_some());
        assert_eq!(rooms[index].active_room.is_some(), owner.is_some());
        owner.map(|owner| {
            assert!(owner.belongs_to(app.slots[index].player.as_ref().unwrap()));
            (
                owner.peer.unwrap(),
                owner.unit_id.get(),
                owner.placement.position,
            )
        })
    })
}

type StateFrameReport = (u32, Vec<Vec<u8>>);
type EgressFrameReport = (u32, Vec<(ConnectionId, Vec<u8>)>);

struct BudgetedEgressReport {
    frames: mpsc::Sender<EgressFrameReport>,
    hold_exhaustion: bool,
    exhausted: Option<ConnectionId>,
}

enum PairFrameReport {
    State(mpsc::Sender<StateFrameReport>, bool),
    Egress(mpsc::Sender<EgressFrameReport>),
    EncounterLife(mpsc::Sender<(u16, EgressFrameReport)>),
    BudgetedEgress(BudgetedEgressReport),
}

struct PairReleaseObserver<'a> {
    app: &'a mut PairedCharacterAdmission,
    releases: mpsc::Sender<(Peer, [u16; 2])>,
    steps: mpsc::Sender<(Peer, u32, WalkObservation)>,
    frames: Option<mpsc::Sender<u32>>,
    state_frames: Option<PairFrameReport>,
    unlinks: Option<mpsc::Sender<Peer>>,
}

impl MultiPeerApplication for PairReleaseObserver<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.app.load(peer)
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }

    fn admit_ready_owner_command(
        &mut self,
        peer: Peer,
        frame: u32,
        command: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        self.app.admit_ready_owner_command(peer, frame, command)
    }

    fn bind_ready_walk_target(
        &self,
        peer: Peer,
        frame: u32,
        unit_type: u32,
        unit_id: u32,
    ) -> Option<u64> {
        self.app
            .bind_ready_walk_target(peer, frame, unit_type, unit_id)
    }

    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        let index = character_slot_index(peer.identity).unwrap();
        let had_route = paired_owner(self.app, index).walk_destination.is_some();
        self.app.advance_bound_ready_owner(peer, frame, walks);
        if had_route || !walks.is_empty() {
            let owner = paired_owner(self.app, index);
            assert_eq!(owner.peer, Some(peer));
            self.steps
                .send((
                    peer,
                    frame,
                    WalkObservation {
                        unit_id: owner.unit_id.get(),
                        room: owner.placement.room,
                        position: owner.placement.position,
                        destination: owner.walk_destination,
                        quiet: walks.is_empty(),
                    },
                ))
                .unwrap();
        }
    }

    fn observe_ready_peers(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
    ) -> Vec<PeerReply> {
        let replies = self.app.observe_ready_peers(frame, peers);
        self.report_observation(frame, &replies);
        replies
    }

    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let Some(PairFrameReport::BudgetedEgress(report)) = &mut self.state_frames else {
            return self.observe_ready_peers(frame, peers);
        };
        let peers: Vec<_> = peers.collect();
        // The retirement case holds only the connection that actually ran out of slots.
        if report.hold_exhaustion && report.exhausted.is_none() {
            report.exhausted = peers
                .iter()
                .map(|peer| peer.connection)
                .find(|&connection| remaining(connection) == 0);
        }
        let exhausted = report.exhausted;
        let replies = self.app.observe_ready_peers_with_budget(
            frame,
            &mut peers.into_iter(),
            &|connection| {
                if Some(connection) == exhausted {
                    0
                } else {
                    remaining(connection)
                }
            },
        );
        self.report_observation(frame, &replies);
        replies
    }

    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.app.frame_started(frame, peers);
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.app.advance(frame, inputs)
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.app.queue_active_pongs(peer)
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.app.leave_precedes_pending_hotkeys()
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
        if let Some(unlinks) = &self.unlinks {
            unlinks.send(peer).unwrap();
        }
    }

    fn fixed_peer_unlinked(&mut self, peer: Peer) {
        self.app.fixed_peer_unlinked(peer);
        if let Some(unlinks) = &self.unlinks {
            unlinks.send(peer).unwrap();
        }
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        let index = character_slot_index(peer.identity)?;
        let owner = paired_owner(self.app, index);
        assert_eq!(owner.peer, Some(peer));
        let position = owner.placement.position;
        self.app.save(peer)?;
        self.releases.send((peer, position)).unwrap();
        Ok(())
    }
}

impl PairReleaseObserver<'_> {
    fn report_observation(&self, frame: u32, replies: &[PeerReply]) {
        if let Some(frames) = &self.frames {
            frames.send(frame).unwrap();
        }
        if let Some(PairFrameReport::State(state_frames, include_removals)) = &self.state_frames {
            let state_packets = replies
                .iter()
                .filter(|reply| {
                    let opcode = reply.message.opcode();
                    matches!(opcode, 0x53 | 0x8a | 0xa7..=0xaa)
                        || *include_removals && matches!(opcode, 0x08 | 0x0a)
                })
                .map(|reply| reply.message.encode())
                .collect();
            state_frames.send((frame, state_packets)).unwrap();
        } else if let Some(
            PairFrameReport::Egress(egress_frames)
            | PairFrameReport::BudgetedEgress(BudgetedEgressReport {
                frames: egress_frames, ..
            }),
        ) = &self.state_frames
        {
            let packets = replies
                .iter()
                .map(|reply| (reply.to, reply.message.encode()))
                .collect();
            egress_frames.send((frame, packets)).unwrap();
        } else if let Some(PairFrameReport::EncounterLife(frames)) = &self.state_frames {
            let Some(PairedEncounter::OwnerBound(encounter)) = &self.app.shared_encounter else {
                panic!("expected the prepared paired encounter");
            };
            let packets = replies
                .iter()
                .map(|reply| (reply.to, reply.message.encode()))
                .collect();
            frames
                .send((encounter.committed_life_q8_for_test(), (frame, packets)))
                .unwrap();
        }
    }
}

fn paired_owner(app: &PairedCharacterAdmission, index: usize) -> &PlacedOwner {
    app.owner_rooms.as_ref().unwrap()[index]
        .occupant
        .as_ref()
        .unwrap()
}

#[test]
fn prepared_owner_walk_checks_control_and_accepts_one_cardinal_step_per_frame() {
    let (_dir, opened) = fixture(Some(WALK_ROOM), Some(AUTHORED_ACT), false);
    let (_, mut app) = opened.unwrap();
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    let room = app.owner_room.as_ref().unwrap();
    let prepared = &room.prepared;
    assert_eq!(
        prepared.collision.mask_at_world_subtile([85, 115]),
        Some(0x80)
    );
    assert_eq!(prepared.collision.mask_at_world_subtile([86, 114]), None);
    assert_eq!(prepared.collision.mask_at_world_subtile([87, 115]), Some(0));
    let owner = room.occupant.as_ref().unwrap();
    let room = owner.placement.room;
    let unit_id = owner.unit_id.get();
    let attempt = [walk_to(CLEAR_STEP)];

    // The existing application frame path also runs before readiness and on terminal frames.
    assert!(app.advance(1, &attempt).unwrap().is_empty());
    assert_eq!(owner_position(&app), (unit_id, WALK_ROOM.entry));

    let controller = app.slot.player.take();
    assert!(app.advance_ready_owner(2, &attempt).unwrap().is_empty());
    assert_eq!(owner_position(&app), (unit_id, WALK_ROOM.entry));
    app.slot.player = controller;

    assert!(
        app.advance_ready_owner(
            3,
            &[
                walk_to(BLOCKED_ROOM.entry),
                walk_to(OUTSIDE_STEP),
                walk_to([87, 117]), // unsupported unequal-axis slope
                ClientMessage::Move(MoveCommand::Run(Position { x: 86, y: 116 })),
                walk_to(CLEAR_STEP),
                walk_to([86, 116]),
                walk_to(NEXT_STEP),
            ],
        )
        .unwrap()
        .is_empty()
    );
    assert_eq!(owner_position(&app), (unit_id, CLEAR_STEP));
    assert!(
        app.advance_ready_owner(4, &[walk_to(NEXT_STEP)])
            .unwrap()
            .is_empty()
    );
    assert_eq!(owner_position(&app), (unit_id, NEXT_STEP));
    let owner = app.owner_room.as_ref().unwrap().occupant.as_ref().unwrap();
    assert!(owner.placement.room == room);
    app.save().unwrap();
    assert_released(&app);
}

#[test]
fn prepared_level_entry_retains_earned_reward_after_target_withdrawal() {
    let (_directory, opened) = fixture(Some(WALK_ROOM), Some(AUTHORED_ACT), false);
    let (_, mut app) = opened.unwrap();
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    app.target_reward = Some(TargetReward::Earned(PreparedEncounterRewardSpec {
        stat_id: 0,
        packed_value: 77,
    }));
    let owner = app.owner_room.as_mut().unwrap().occupant.as_mut().unwrap();
    owner.encounter = Some(OwnerEncounter {
        room: owner.placement.room,
        target: Some(PreparedEncounterTarget {
            spec: PreparedEncounterTargetSpec {
                unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                class_id: 0x1234,
                strike_damage: NonZeroU32::new(4).unwrap(),
                strike_radius: 1,
                strike_recovery: NonZeroU64::new(3).unwrap(),
            },
            position: owner.placement.position,
        }),
        loot: None,
        target_life_q8: 1024,
        state: OwnerEncounterState::Defeated,
    });
    let encounter = owner.encounter.as_mut().unwrap();
    assert_eq!(
        encounter.finish_on_room_exit(17).unwrap().unwrap().encode(),
        [0x0a, 1, 0x44, 0x33, 0x22, 0x11]
    );
    assert!(encounter.finish_on_room_exit(18).unwrap().is_none());
    let reward = app.earned_target_reward().unwrap();
    assert_eq!((reward.stat_id, reward.packed_value), (0, 77));
    app.save().unwrap();
    assert!(app.earned_target_reward().is_none());
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(app.earned_target_reward().is_none());
}

#[test]
fn prepared_owner_retains_only_a_clear_corridor_and_retargets_before_stepping() {
    let (dir, opened) = fixture(Some(WALK_ROOM), Some(AUTHORED_ACT), false);
    let (_, mut app) = opened.unwrap();
    let room = app.owner_room.as_mut().unwrap();
    let prepared = Arc::get_mut(&mut room.prepared).expect("the scalar fixture owns its room");
    // Place a blocking bit one subtile before the free east endpoint.
    prepared.collision = authored_collision_with_blocker(dir.path(), prepared, 3);
    assert_eq!(
        prepared.collision.mask_at_world_subtile([88, 115]),
        Some(0x80)
    );
    assert_eq!(prepared.collision.mask_at_world_subtile([89, 115]), Some(0));
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));

    let owner = placed_owner(&app);
    let unit_id = owner.unit_id;
    let room = owner.placement.room;
    let south = [86, 119];
    let east = [89, 117];
    for (frame, command, expected_position, expected_destination) in [
        (1, Some(WALK_TARGET), WALK_ROOM.entry, None),
        (2, Some(south), [86, 116], Some(south)),
        (3, Some([86, 120]), [86, 117], Some(south)),
        (4, Some(east), [87, 117], Some(east)),
        (5, None, [88, 117], Some(east)),
        (6, None, east, None),
        (7, None, east, None),
        (8, Some([85, 117]), [88, 117], Some([85, 117])),
        (9, None, [87, 117], Some([85, 117])),
        // (89,115) has a clear opening step but a blocked second flank at (88,115).
        // Reject the whole retarget and continue the previously accepted westward route.
        (10, Some([89, 115]), [86, 117], Some([85, 117])),
        (11, None, [85, 117], None),
    ] {
        let commands = command.map(walk_to);
        assert!(
            app.advance_ready_owner(frame, commands.as_slice())
                .unwrap()
                .is_empty()
        );
        let owner = placed_owner(&app);
        assert_eq!(owner.unit_id, unit_id);
        assert!(owner.placement.room == room);
        assert_eq!(owner.placement.position, expected_position);
        assert_eq!(owner.walk_destination, expected_destination);
    }
    app.save().unwrap();
    assert_released(&app);
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert_eq!(placed_owner(&app).placement.position, WALK_ROOM.entry);
    assert_eq!(placed_owner(&app).walk_destination, None);
    app.save().unwrap();
}

fn authored_collision_with_blocker(
    directory: &Path,
    room: &PreparedRoom,
    mask_index: usize,
) -> PresetCollisionGrid {
    let mut archives = DataSource::open_legacy(directory, true).unwrap();
    let mut inputs =
        load_level_collision_inputs(&mut archives, false, room.preset, 4, [0..1, 0..1]).unwrap();
    let floor = inputs
        .dt1
        .iter_mut()
        .flat_map(|(_, records)| records)
        .find(|row| (row.orientation, row.main, row.sub) == (0, 5, 0))
        .expect("authored floor descriptor");
    floor.collision[mask_index] = 0x80;
    compose_preset_collision(
        &inputs.grid,
        room.collision.tile_origin(),
        inputs.dt1.into_iter().flat_map(|(_, records)| records),
    )
    .unwrap()
}

#[test]
fn prepared_owner_walk_updates_the_hosted_owner_without_wire_output() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let (_dir, opened) = fixture(Some(WALK_ROOM), Some(AUTHORED_ACT), false);
        let (ticket, mut app) = opened.unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let (steps, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let mut observer = WalkObserver {
                    app: &mut app,
                    steps,
                };
                host::serve_with_stop(
                    listener,
                    compression,
                    &ticket,
                    &mut observer,
                    NonZeroUsize::new(1),
                    &stop,
                )
            });
            let (mut peer, unit_id) =
                begin_hosted_owner(address, compression, Some(WALK_ROOM), Some(AUTHORED_ACT));
            let expect_step = |position, destination, quiet| {
                assert_eq!(
                    observed.recv_timeout(TIMEOUT).unwrap(),
                    WalkObservation {
                        unit_id,
                        room: RoomIdentity {
                            area: 1,
                            tile: WALK_ROOM.tile
                        },
                        position,
                        destination,
                        quiet
                    },
                );
            };
            for (target, expected) in [
                (BLOCKED_ROOM.entry, WALK_ROOM.entry),
                (OUTSIDE_STEP, WALK_ROOM.entry),
                (CLEAR_STEP, CLEAR_STEP),
                (WALK_ROOM.entry, WALK_ROOM.entry),
            ] {
                send(&mut peer, walk_to(target));
                expect_pong(&mut peer);
                expect_step(expected, None, false);
            }
            send(&mut peer, walk_to(WALK_TARGET));
            expect_pong(&mut peer);
            expect_step(CLEAR_STEP, Some(WALK_TARGET), false);
            expect_step(NEXT_STEP, Some(WALK_TARGET), true);
            expect_step(WALK_TARGET, None, true);
            leave_host(&mut peer);
            server.join().unwrap().unwrap();
        });
        assert_released(&app);
    }
}

#[test]
fn prepared_owner_reveals_only_committed_room_changes_through_host() {
    let partition = [[0..6, 0..1], [6..12, 0..1], [12..18, 0..1], [18..24, 0..1]];
    let entry: [u16; 2] = [143, 115];
    let blocked: [u16; 2] = [146, 115];
    let inside = [143, 117];
    let across = [145, 117];
    let [a, b, c, d] = [[17, 23], [23, 23], [29, 23], [35, 23]];
    for compression in [Compression::Raw, Compression::Huffman] {
        let directory = authored_adjacent_room_archives();
        let path = directory.path().join("character.d2s");
        fs::write(&path, save()).unwrap();
        let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
        let layout = PreparedRoomLayout {
            spec: PreparedRoomSpec {
                crop: [0..24, 0..1],
                entry: entry.map(i64::from),
                ..FIRST_ROOM.spec(Some(AUTHORED_ACT))
            },
            partition: Some(&partition),
        };
        let (ticket, mut app) =
            CharacterAdmission::open_local(&path, None, HASH, TOKEN, &mut archives, Some(layout))
                .unwrap();
        let collision = &app.owner_room.as_ref().unwrap().prepared.collision;
        assert_eq!(collision.mask_at_world_subtile([145, 115]), Some(0x80));
        for point in [
            [144, 117],
            [143, 118],
            [144, 118],
            [145, 118],
            [144, 119],
            [145, 119],
        ] {
            assert_eq!(collision.mask_at_world_subtile(point), Some(0));
        }
        assert_eq!(
            collision.mask_at_world_subtile(blocked.map(i64::from)),
            Some(0)
        );
        assert_released(&app);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let (steps, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let mut observer = WalkObserver {
                    app: &mut app,
                    steps,
                };
                host::serve_with_stop(
                    listener,
                    compression,
                    &ticket,
                    &mut observer,
                    NonZeroUsize::new(1),
                    &stop,
                )
            });
            let (mut peer, unit_id) =
                begin_hosted_assignment(address, compression, NAME, 1, Some(AUTHORED_ACT), |_| {});
            for room in [a, b, c] {
                expect_room_visibility(&mut peer, room, true);
            }
            expect_reassign(&mut peer, unit_id, entry);
            assert_eq!(
                receive(&mut peer),
                ServerMessage::LoadComplete(s2c::LoadComplete {})
            );

            let expect_step = |tile, position, destination, quiet| {
                assert_eq!(
                    observed.recv_timeout(TIMEOUT).unwrap(),
                    WalkObservation {
                        unit_id,
                        room: RoomIdentity { area: 1, tile },
                        position,
                        destination,
                        quiet,
                    },
                );
            };
            send(&mut peer, walk_to(blocked));
            expect_step(b, entry, None, false);
            expect_pong(&mut peer);

            send(&mut peer, walk_to(inside));
            expect_step(b, [143, 116], Some(inside), false);
            expect_step(b, inside, None, true);
            expect_pong(&mut peer);

            // The first step fits B, but the diagonal's endpoint is in C.
            send(&mut peer, walk_to([145, 119]));
            expect_step(b, inside, None, false);
            expect_pong(&mut peer);

            send(&mut peer, walk_to(across));
            expect_step(b, [144, 117], Some(across), false);
            expect_step(c, across, None, true);
            expect_room_visibility(&mut peer, d, true);
            expect_room_visibility(&mut peer, a, false);
            expect_pong(&mut peer);

            let mut leave = ClientMessage::EndGame(c2s::EndGame {}).encode();
            leave.extend(walk_to([144, 117]).encode());
            peer.write_all(&leave).unwrap();
            expect_leave(&mut peer);
            server.join().unwrap().unwrap();
            assert!(observed.try_recv().is_err());
        });
        assert_released(&app);
    }
}

#[test]
fn prepared_partition_sizes_the_visible_rooms_instead_of_all_rooms() {
    let directory = authored_partition_archives([86, 1]);
    let path = directory.path().join("character.d2s");
    fs::write(&path, save()).unwrap();
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    let partition: Vec<_> = (0..86).map(|x| [x..x + 1, 0..1]).collect();
    let room = PreparedRoomSpec {
        crop: [0..86, 0..1],
        entry: [94, 117],
        ..FIRST_ROOM.spec(Some(AUTHORED_ACT))
    };
    let (_, mut app) = CharacterAdmission::open_with_prepared_partition(
        &path,
        None,
        HASH,
        TOKEN,
        &mut archives,
        room,
        &partition,
    )
    .unwrap();
    let ApplicationLoad::ReadyGrouped(bootstrap) = app.load().unwrap() else {
        panic!("the prepared character should load");
    };
    let visible: Vec<_> = bootstrap
        .iter()
        .filter_map(|message| match message {
            ServerMessage::RoomAdd(room) => Some((room.x, room.y, room.area)),
            _ => None,
        })
        .collect();
    assert_eq!(visible, [(17, 23, 1), (18, 23, 1), (19, 23, 1)]);
    assert!(app.owner_ready_for_load_complete());
    assert_eq!(
        app.advance_ready_owner(1, &[walk_to([95, 117])]).unwrap(),
        [
            ServerMessage::RoomAdd(s2c::RoomAdd {
                x: 20,
                y: 23,
                area: 1
            }),
            ServerMessage::RoomRemove(s2c::RoomRemove {
                x: 17,
                y: 23,
                area: 1
            }),
        ]
    );
    assert_eq!(placed_owner(&app).placement.room.tile, [19, 23]);
    app.save().unwrap();
    assert_released(&app);
}

#[test]
fn prepared_partition_checks_exact_bootstrap_size_after_normal_refusals() {
    let directory = authored_partition_archives([2, 66]);
    let path = directory.path().join("character.d2s");
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    let mut open = |bytes: &[u8], partition: &[[Range<usize>; 2]]| {
        fs::write(&path, bytes).unwrap();
        let room = PreparedRoomSpec {
            crop: [0..2, 0..66],
            entry: [87, 117],
            ..FIRST_ROOM.spec(Some(AUTHORED_ACT))
        };
        CharacterAdmission::open_with_prepared_partition(
            &path,
            None,
            HASH,
            TOKEN,
            &mut archives,
            room,
            partition,
        )
    };
    let valid_save = {
        let mut bytes = save();
        let rank = STATS_OFFSET + encode_stats(&[], |_| None).unwrap().len() + b"if".len();
        bytes[rank] = 1;
        bytes[0x3c..0x40].copy_from_slice(&[1, 0, 0, 0]);
        update_checksum(&mut bytes);
        bytes
    };

    // The full-height left room sees all of the right-hand rooms.
    let mut boundary = vec![[0..1, 0..66], [1..2, 0..2]];
    boundary.extend((2..66).map(|y| [1..2, y..y + 1]));
    let (_, mut app) = open(&valid_save, &boundary).unwrap();
    let ApplicationLoad::ReadyGrouped(bootstrap) = app.load().unwrap() else {
        panic!("the exact-fit bootstrap should load");
    };
    assert_eq!(
        bootstrap
            .iter()
            .filter(|message| message.opcode() == 0x07)
            .count(),
        66
    );
    assert_eq!(
        bootstrap
            .iter()
            .map(|message| message.encode().len())
            .sum::<usize>(),
        ApplicationLoad::GROUPED_MAX_BYTES
    );
    app.save().unwrap();

    // Splitting the first right-hand room adds one six-byte reveal to the same bootstrap.
    boundary[1] = [1..2, 0..1];
    boundary.insert(2, [1..2, 1..2]);
    let error = open(&valid_save, &boundary)
        .err()
        .expect("oversized group was accepted");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        "initial prepared room bootstrap is 518 decoded bytes and exceeds one 512-byte group"
    );

    let inventory_marker = valid_save.len() - b"JM\0\0JM\0\0".len();
    for (offset, value, code) in [
        (36, HARDCORE_STATUS | DEAD_STATUS, 0x15),
        (335, 0, 2),
        (inventory_marker, 0, 7),
    ] {
        let mut invalid_save = valid_save.clone();
        invalid_save[offset] = value;
        update_checksum(&mut invalid_save);
        let (_, mut refused) = open(&invalid_save, &boundary).unwrap();
        let ApplicationLoad::Refused(error) = refused.load().unwrap() else {
            panic!("the character should be refused during JoinAct");
        };
        assert_eq!(error.error_code, code);
        assert_released(&refused);
    }

    let mut dead_save = valid_save;
    dead_save[36] = HARDCORE_STATUS | DEAD_STATUS;
    update_checksum(&mut dead_save);
    boundary[0][0] = 0..2;
    let error = open(&dead_save, &boundary)
        .err()
        .expect("overlap was accepted");
    assert_eq!(
        error.to_string(),
        "prepared room rectangles 0 and 1 overlap"
    );
}

fn authored_partition_archives(dimensions: [usize; 2]) -> tempfile::TempDir {
    authored_character_archives_with_ds1(&authored_partition_ds1(dimensions))
}

fn authored_partition_ds1([width, height]: [usize; 2]) -> Vec<u8> {
    let cells = width * height;
    let mut ds1 = vec![0; 12 + 5 * cells * 4];
    ds1[4..8].copy_from_slice(&((width - 1) as u32).to_le_bytes());
    ds1[8..12].copy_from_slice(&((height - 1) as u32).to_le_bytes());
    for cell in ds1[12 + cells * 4..12 + 2 * cells * 4].chunks_exact_mut(4) {
        cell.copy_from_slice(&0x0050_0002_u32.to_le_bytes());
    }
    ds1
}

fn update_checksum(bytes: &mut [u8]) {
    let sum = checksum(bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
}

struct WalkObserver<'a> {
    app: &'a mut CharacterAdmission,
    steps: mpsc::Sender<WalkObservation>,
}

#[derive(Debug, PartialEq, Eq)]
struct WalkObservation {
    unit_id: u32,
    room: RoomIdentity,
    position: [u16; 2],
    destination: Option<[u16; 2]>,
    quiet: bool,
}

impl Application for WalkObserver<'_> {
    fn game_flags(&self) -> s2c::GameFlags {
        self.app.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.app.load()
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        self.app.advance(frame, commands)
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        self.app.owner_ready_for_load_complete()
    }

    fn advance_ready_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        let had_route = placed_owner(self.app).walk_destination.is_some();
        let packets = self.app.advance_ready_owner(frame, commands)?;
        if had_route
            || commands
                .iter()
                .any(|command| matches!(command, ClientMessage::Move(MoveCommand::Walk(_))))
        {
            let owner = placed_owner(self.app);
            assert!(self.app.owner_ready_for_load_complete());
            self.steps
                .send(WalkObservation {
                    unit_id: owner.unit_id.get(),
                    room: owner.placement.room,
                    position: owner.placement.position,
                    destination: owner.walk_destination,
                    quiet: commands.is_empty(),
                })
                .unwrap();
        }
        Ok(packets)
    }

    fn queue_active_pongs(&self) -> bool {
        self.app.queue_active_pongs()
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.app.leave_precedes_pending_hotkeys()
    }

    fn save(&mut self) -> io::Result<()> {
        self.app.save()
    }
}

fn walk_to([x, y]: [u16; 2]) -> ClientMessage {
    ClientMessage::Move(MoveCommand::Walk(Position { x, y }))
}

fn owner_position(app: &CharacterAdmission) -> (u32, [u16; 2]) {
    let owner = placed_owner(app);
    (owner.unit_id.get(), owner.placement.position)
}

fn placed_owner(app: &CharacterAdmission) -> &PlacedOwner {
    app.owner_room.as_ref().unwrap().occupant.as_ref().unwrap()
}

#[test]
fn prepared_scalar_confirms_and_restores_owner_left_skill_through_host() {
    const LEFT: usize = 0x78;
    const SAVE_TIME: std::ops::Range<usize> = 0x30..0x34;
    const SAVED_SELECTIONS: [u8; 16] = [
        6, 0, 0, 0, 0, 0, 0, 0, 0x34, 0xa2, 0xfe, 0x01, 0xff, 0xff, 0x22, 0x11,
    ];

    let directory = authored_character_archives();
    add_authored_selection_tables(directory.path(), None);
    let source = directory.path().join("character.d2s");
    let snapshot = directory.path().join("snapshot.d2s");
    let mut baseline = save();
    baseline[LEFT..LEFT + SAVED_SELECTIONS.len()].copy_from_slice(&SAVED_SELECTIONS);
    let sections =
        d2_save::save_sections::CountedCharacterSections::parse(&baseline, |_| None).unwrap();
    let ranks_start = sections.items_offset - sections.skill_ranks.len();
    baseline[ranks_start..ranks_start + 2].copy_from_slice(&[3, 2]);
    update_checksum(&mut baseline);
    fs::write(&source, &baseline).unwrap();

    let select = |skill, hand, source| {
        ClientMessage::SelectSkill(c2s::SelectSkill {
            skill,
            hand,
            source,
        })
    };
    let accepted = select(7, 0x8000, u32::MAX);
    assert_eq!(
        accepted.encode(),
        [0x3c, 7, 0, 0, 0x80, 0xff, 0xff, 0xff, 0xff]
    );
    let seconds = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    for (input, output, compression, left) in [
        (
            source.as_path(),
            Some(snapshot.as_path()),
            Compression::Raw,
            6,
        ),
        (snapshot.as_path(), None, Compression::Huffman, 7),
    ] {
        let input_bytes = fs::read(input).unwrap();
        let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
        let (ticket, mut app) = CharacterAdmission::open_with_prepared_room(
            input,
            output,
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let before_leave = thread::scope(|scope| {
            let server = scope.spawn(|| {
                host::serve_with_stop(
                    listener,
                    compression,
                    &ticket,
                    &mut app,
                    NonZeroUsize::new(1),
                    &stop,
                )
            });
            let (mut peer, unit) = begin_hosted_assignment_with_selection(
                address,
                compression,
                NAME,
                1,
                Some(AUTHORED_ACT),
                Some(left),
                |_| {},
            );
            let in_bootstrap = peer.frames();
            expect_room_visibility(&mut peer, COMPLETE_ROOM.tile, true);
            expect_reassign(&mut peer, unit, COMPLETE_ROOM.entry);
            assert_eq!(peer.frames(), in_bootstrap);
            assert_eq!(
                receive(&mut peer),
                ServerMessage::LoadComplete(s2c::LoadComplete {})
            );
            assert_eq!(
                peer.frames() - in_bootstrap,
                usize::from(compression == Compression::Huffman)
            );

            for _ in 0..2 {
                send(&mut peer, accepted.clone());
                expect_selected_skill(&mut peer, unit, 1, 7);
            }
            if let Some(output) = output {
                for refused in [
                    select(8, 0, u32::MAX),      // Unranked right-hand skill.
                    select(6, 0x8001, u32::MAX), // Other hand bits.
                    select(6, 0x8000, 1),        // Item-sourced request.
                    select(8, 0x8000, u32::MAX), // Class skill with no rank.
                    select(5, 0x8000, u32::MAX), // Granted special skill.
                ] {
                    send(&mut peer, refused);
                    // The second reply follows the owner work for the first.
                    expect_pong(&mut peer);
                    expect_pong(&mut peer);
                }
                assert!(!output.exists());
            }
            let before = seconds();
            leave_host(&mut peer);
            server.join().unwrap().unwrap();
            before
        });
        if let Some(output) = output {
            let written = fs::read(output).unwrap();
            let stamp = u32::from_le_bytes(written[SAVE_TIME].try_into().unwrap());
            assert!((before_leave..=seconds()).contains(&u64::from(stamp)));
            let mut expected = input_bytes.clone();
            expected[LEFT..LEFT + 4].copy_from_slice(&[7, 0, 0, 0]);
            expected[SAVE_TIME].copy_from_slice(&stamp.to_le_bytes());
            // The saved stat list has no level entry.
            make_save_file_rules::apply_make_save_file_rules(
                &mut expected,
                make_save_file_rules::LiveHeader::normal(0),
            );
            update_checksum(&mut expected);
            assert_eq!(written, expected);
        }
        assert_eq!(fs::read(input).unwrap(), input_bytes);
    }
    assert_eq!(fs::read(source).unwrap(), baseline);
}

fn add_authored_selection_tables(directory: &Path, stat_cost: Option<&[u8]>) {
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    const CLASS_COUNT: usize = 7;
    const GLOBAL_SKILLS: usize = 6;
    const SKILL_BYTES: usize = 0x23c;
    const CHARSTAT_BYTES: usize = 0xc4;
    let count = GLOBAL_SKILLS + CLASS_COUNT * SKILL_COUNT;
    let mut skills = vec![0; 4 + count * SKILL_BYTES];
    skills[..4].copy_from_slice(&(count as u32).to_le_bytes());
    for (id, row) in skills[4..].chunks_exact_mut(SKILL_BYTES).enumerate() {
        row[..2].copy_from_slice(&(id as u16).to_le_bytes());
        row[0x0c] = id
            .checked_sub(GLOBAL_SKILLS)
            .map_or(0xff, |rank| (rank / SKILL_COUNT) as u8);
    }

    let mut classes = vec![0; 4 + CLASS_COUNT * CHARSTAT_BYTES];
    classes[..4].copy_from_slice(&(CLASS_COUNT as u32).to_le_bytes());
    for row in classes[4..].chunks_exact_mut(CHARSTAT_BYTES) {
        row[0xae..0xc2].fill(0xff);
    }
    if stat_cost.is_none() {
        classes[4 + 0xae..4 + 0xb0].copy_from_slice(&5_u16.to_le_bytes());
    }

    let mut archive =
        MpqArchive::create(directory.join("d2exp.mpq"), CreateOptions::default()).unwrap();
    for (name, bytes) in [
        (r"data\global\excel\skills.bin", skills),
        (r"data\global\excel\charstats.bin", classes),
    ] {
        archive
            .add_file_from_bytes(name, &bytes, AddFileOptions::default())
            .unwrap();
    }
    if let Some(stat_cost) = stat_cost {
        archive
            .add_file_from_bytes(
                r"data\global\excel\itemstatcost.txt",
                stat_cost,
                AddFileOptions::default(),
            )
            .unwrap();
    }
}

#[test]
fn saved_weapon_set_toggles_the_owner_once_before_control() {
    let directory = authored_character_archives();
    add_authored_item_tables(directory.path());
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let load = |flags| {
        let mut bytes = saved_inventory_fixture();
        bytes[0x10] = flags;
        update_checksum(&mut bytes);
        let (_, save) = CharacterSave::parse(bytes, HASH, TOKEN).unwrap();
        let mut app =
            CharacterAdmission::from_tables(save, &tables, NORMAL_DIFFICULTY, None).unwrap();
        let ApplicationLoad::ReadyGrouped(packets) = app.load().unwrap() else {
            panic!("expected grouped owner bootstrap");
        };
        packets
    };

    let mut expected = load(0);
    assert!(
        !expected
            .iter()
            .any(|m| matches!(m, ServerMessage::WeaponSwitch(_)))
    );
    assert_eq!(load(2), expected);
    let control = expected
        .iter()
        .position(|m| matches!(m, ServerMessage::GameHandshake(_)))
        .unwrap();
    expected.insert(control, ServerMessage::WeaponSwitch(s2c::WeaponSwitch {}));
    assert_eq!(load(1), expected);
    assert_eq!(load(3), expected);
}

#[test]
fn prepared_scalar_retains_saved_inventory_on_each_hosted_admission() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let directory = authored_character_archives();
        add_authored_item_tables(directory.path());
        let baseline = saved_inventory_fixture();
        let path = directory.path().join("character.d2s");
        fs::write(&path, &baseline).unwrap();
        let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
        let (ticket, mut app) = CharacterAdmission::open_with_prepared_room(
            &path,
            None,
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        assert_released(&app);
        assert!(app.ready_saved_items().is_none());

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let mut observer = SavedInventoryObserver {
                    app: &mut app,
                    baseline: &baseline,
                    loads: 0,
                    releases: 0,
                };
                host::serve_with_stop(
                    listener,
                    compression,
                    &ticket,
                    &mut observer,
                    NonZeroUsize::new(2),
                    &stop,
                )?;
                Ok::<_, io::Error>((observer.loads, observer.releases))
            });
            for _ in 0..2 {
                let (mut peer, _) = begin_hosted_owner(
                    address,
                    compression,
                    Some(COMPLETE_ROOM),
                    Some(AUTHORED_ACT),
                );
                expect_pong(&mut peer);
                leave_host(&mut peer);
            }
            assert_eq!(server.join().unwrap().unwrap(), (2, 2));
        });
        assert_released(&app);
        assert!(app.ready_saved_items().is_none());
        assert_eq!(fs::read(path).unwrap(), baseline);
    }
}

struct SavedInventoryObserver<'a> {
    app: &'a mut CharacterAdmission,
    baseline: &'a [u8],
    loads: usize,
    releases: usize,
}

impl Application for SavedInventoryObserver<'_> {
    fn game_flags(&self) -> s2c::GameFlags {
        self.app.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        assert_eq!(self.loads, self.releases);
        assert_released(self.app);
        assert!(self.app.ready_saved_items().is_none());
        let load = self.app.load()?;
        assert!(matches!(&load, ApplicationLoad::ReadyGrouped(_)));
        let (saved, bytes) = self.app.ready_saved_items().expect("ready saved inventory");
        assert_eq!(bytes, self.baseline);
        assert!(std::ptr::eq(bytes, self.app.slot.save.bytes.as_slice()));
        assert_eq!(saved.inventory, 802..876);
        assert_eq!(saved.corpse, 876..918);
        assert_eq!(&bytes[saved.inventory.start..806], b"JM\x02\0");
        assert_eq!(&bytes[880..892], b"JMraw corpse");
        assert_eq!(&bytes[saved.corpse.end..], b"jfkf\0\xa5");
        let [primary, child, swapped] = saved.records.as_slice() else {
            panic!("expected two saved roots and one socket child");
        };
        assert_eq!(
            [primary.parent, child.parent, swapped.parent],
            [None, Some(0), None]
        );
        assert_eq!(primary.bytes, 806..828);
        assert_eq!(child.bytes, 828..854);
        assert_eq!(swapped.bytes, 854..876);
        assert_eq!(bytes[child.bytes.end - 1], 0xe1);
        assert_eq!(primary.item.code, *b"swd ");
        assert_eq!(swapped.item.code, primary.item.code);
        assert_eq!((primary.item.body_loc, swapped.item.body_loc), (4, 0x0b));
        let ext = primary.item.ext.as_ref().unwrap();
        assert_eq!(
            (ext.seed, ext.n_socketed, ext.sockets),
            (0x78563412, 1, Some(2))
        );
        assert_eq!(swapped.item.ext.as_ref().unwrap().seed, ext.seed);
        assert_eq!(child.item.code, *b"tok ");
        assert_eq!(
            child.item.realm,
            Some([0x0302_0100, 0x0706_0504, 0x0b0a_0908])
        );
        self.loads += 1;
        Ok(load)
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        self.app.owner_ready_for_load_complete()
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        self.app.advance(frame, commands)
    }

    fn advance_ready_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        self.app.advance_ready_owner(frame, commands)
    }

    fn queue_active_pongs(&self) -> bool {
        self.app.queue_active_pongs()
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.app.leave_precedes_pending_hotkeys()
    }

    fn save(&mut self) -> io::Result<()> {
        assert!(self.app.ready_saved_items().is_some());
        self.app.save()?;
        assert_released(self.app);
        assert!(self.app.ready_saved_items().is_none());
        self.releases += 1;
        Ok(())
    }
}

fn add_authored_item_tables(directory: &Path) {
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    let mut archive =
        MpqArchive::create(directory.join("d2exp.mpq"), CreateOptions::default()).unwrap();
    // Index widths by stat ID. Maximum durability uses row 73 and socket count uses row 194.
    let stats = b"ID\tStat\tSave Bits\tSave Add\tCSvBits\tSend Bits\tSend Param Bits\tSigned\n\
        73\tmaxdurability\t5\t1\t0\t0\t0\t0\n\
        194\titem_numsockets\t3\t0\t0\t0\t0\t0\n\
        172\talignment\t0\t0\t0\t2\t0\t0\n";
    for (name, bytes) in [
        (r"data\global\excel\itemstatcost.txt", &stats[..]),
        (
            r"data\global\excel\weapons.txt",
            &b"code\ttype\nswd\tweap\n"[..],
        ),
        (
            r"data\global\excel\misc.txt",
            &b"code\ttype\ntok\tmisc\n"[..],
        ),
    ] {
        archive
            .add_file_from_bytes(name, bytes, AddFileOptions::default())
            .unwrap();
    }
}

fn saved_inventory_fixture() -> Vec<u8> {
    // Pack the source records independently of the production decoder.
    let primary = b"JM\x10\x08\0\0\xc2\x86\x24\x31\x77\x47\x06\x12\x09\x1a\x2b\xbc\x87\x20\xe8\x3f";
    let child = b"JM\x10\0\x20\0\xc2\x1a\0\x40\xf7\xb6\x06\x12\x20\x40\x60\x80\xa0\xc0\xe0\0\x21\x41\x61\xe1";
    let swapped = b"JM\x10\0\0\0\xc2\x66\x01\x30\x77\x47\x06\x02\x09\x1a\x2b\xbc\x87\x20\xfc\x07";
    let mut bytes = save();
    bytes[36] = EXPANSION_STATUS;
    bytes[d2_save::save_sections::SAVED_SKILL_COUNT_OFFSET] = (SKILL_COUNT + 1) as u8;
    bytes.truncate(bytes.len() - b"JM\0\0JM\0\0".len());
    bytes.push(0xfa);
    bytes.extend_from_slice(b"JM\x02\0");
    bytes.extend_from_slice(primary);
    bytes.extend_from_slice(child);
    bytes.extend_from_slice(swapped);
    bytes.extend_from_slice(b"JM\x01\0JMraw corpseJM\x01\0");
    bytes.extend_from_slice(swapped);
    bytes.extend_from_slice(b"jfkf\0\xa5");
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    update_checksum(&mut bytes);
    bytes
}

#[test]
fn prepared_owner_handoff_through_host() {
    for compression in [Compression::Raw, Compression::Huffman] {
        for (authored, act) in [
            (None, None),
            (Some(FIRST_ROOM), None),
            (Some(SECOND_ROOM), None),
            (Some(SECOND_ROOM), Some(AUTHORED_ACT)),
            (Some(COMPLETE_ROOM), Some(AUTHORED_ACT)),
        ] {
            let (_dir, opened) = fixture(authored, act, false);
            let (ticket, mut app) = opened.unwrap();
            assert_released(&app);
            if let Some(authored) = authored {
                // Observe committed state through the same load/save callbacks the host uses.
                let ApplicationLoad::ReadyGrouped(bootstrap) = app.load().unwrap() else {
                    panic!("expected a committed owner bootstrap");
                };
                assert!(bootstrap.iter().all(|message| message.opcode() != 0x04));
                let owner = app.owner_room.as_ref().unwrap().occupant.as_ref().unwrap();
                assert_eq!(owner.unit_id, app.slot.player.as_ref().unwrap().unit_id);
                assert_eq!(owner.placement.room.tile, authored.tile);
                assert_eq!(owner.placement.position, authored.entry);
                assert_eq!(
                    app.owner_ready_for_load_complete(),
                    authored.single_room_neighborhood,
                );
                app.save().unwrap();
                assert_released(&app);
            }

            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let attempts = if act.is_some() { 2 } else { 1 };
            thread::scope(|scope| {
                let server = scope.spawn(|| {
                    host::serve_with_stop(
                        listener,
                        compression,
                        &ticket,
                        &mut app,
                        NonZeroUsize::new(attempts),
                        &stop,
                    )
                });
                for _ in 0..attempts {
                    exercise_host(address, compression, authored, act);
                }
                server.join().unwrap().unwrap();
            });
            assert_released(&app);
        }
    }
}

#[test]
fn prepared_neighborhood_requires_the_active_room_and_controlled_owner() {
    let (invalid_dir, invalid) = fixture(Some(COMPLETE_ROOM), None, true);
    let error = invalid
        .err()
        .expect("declared coverage requires a prepared act");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert!(!invalid_dir.path().join("snapshot.d2s.lock").exists());

    let (_dir, opened) = fixture(Some(COMPLETE_ROOM), Some(AUTHORED_ACT), false);
    let (_, mut app) = opened.unwrap();
    assert!(app.owner_room.as_ref().unwrap().complete_neighborhood);
    assert!(!app.owner_ready_for_load_complete());
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(app.owner_ready_for_load_complete());

    let active = app.owner_room.as_mut().unwrap().active_room.take();
    assert!(!app.owner_ready_for_load_complete());
    app.owner_room.as_mut().unwrap().active_room = active;

    let player = app.slot.player.take();
    assert!(!app.owner_ready_for_load_complete());
    app.slot.player = player;

    let (_other_dir, other) = fixture(Some(FIRST_ROOM), Some(AUTHORED_ACT), false);
    let (_, mut other) = other.unwrap();
    assert!(matches!(
        other.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    let wrong_room = other.owner_room.as_mut().unwrap().occupant.take().unwrap();
    let released = app
        .owner_room
        .as_mut()
        .unwrap()
        .occupant
        .replace(wrong_room)
        .unwrap();
    assert!(!app.owner_ready_for_load_complete());
    app.save().unwrap();
    assert_released(&app);

    // Both occupants come from real loads. The prior owner has the same room and a different ID.
    let current_id = NonZeroU32::new(released.unit_id.get() + 1).unwrap();
    assert!(matches!(
        app.load_for_peer(current_id).unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(app.owner_ready_for_load_complete());
    let current = app.owner_room.as_mut().unwrap().occupant.replace(released);
    assert!(!app.owner_ready_for_load_complete());
    app.owner_room.as_mut().unwrap().occupant = current;
    assert!(app.owner_ready_for_load_complete());
    app.save().unwrap();
    assert_released(&app);
}

#[test]
fn explicit_prepared_room_keeps_strict_weighted_floor_ambiguity() {
    let directory = crate::preset_resources::fixtures::authored_weighted_floor_archives(0);
    let source = directory.path().join("character.d2s");
    let output = directory.path().join("snapshot.d2s");
    let original = save();
    fs::write(&source, &original).unwrap();
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    let layout = PreparedRoomLayout {
        spec: PreparedRoomSpec {
            variant: PreparedPresetVariant::Explicit(0),
            crop: [0..5, 0..3],
            entry: [89, 120],
            ..WALK_ROOM.spec(Some(AUTHORED_ACT))
        },
        partition: None,
    };
    let error = CharacterAdmission::open_local(
        &source,
        Some(&output),
        HASH,
        TOKEN,
        &mut archives,
        Some(layout),
    )
    .err()
    .expect("explicit preset accepted an ambiguous floor descriptor");
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        error.to_string(),
        "ambiguous DT1 collision descriptors for tile (1,1) with orientation=0, main=5, sub=0"
    );
    assert!(!output.exists());
    assert!(!output.with_added_extension("lock").exists());
    assert_eq!(fs::read(&source).unwrap(), original);
}

#[test]
fn prepared_room_precedes_snapshot_reservation() {
    let (dir, opened) = fixture(Some(BLOCKED_ROOM), None, true);
    let error = opened.err().expect("blocked room was accepted at startup");
    assert_eq!(error.to_string(), "prepared entry is blocked");
    let output = dir.path().join("snapshot.d2s");
    assert!(!output.exists());
    assert!(!output.with_added_extension("lock").exists());
    assert_eq!(fs::read(dir.path().join("character.d2s")).unwrap(), save());

    let (dir, opened) = fixture(Some(FIRST_ROOM), Some(AUTHORED_ACT), true);
    let (_, mut app) = opened.unwrap();
    assert_released(&app);
    let output = dir.path().join("snapshot.d2s");
    assert!(!output.exists());
    assert!(output.with_added_extension("lock").is_file());
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    app.save().unwrap();
    assert_released(&app);
    let terminal = fs::read(output).unwrap();
    SaveHeader::parse(&terminal).unwrap();
    let source = fs::read(dir.path().join("character.d2s")).unwrap();
    assert_eq!(source, save());
    assert_eq!(&terminal[STATS_OFFSET..], &source[STATS_OFFSET..]);
}

#[test]
fn prepared_act_rejects_bad_environment_before_snapshot_reservation() {
    for (cycle, ticks) in [(-1, 0), (6, 0), (3, -1)] {
        let act = PreparedActSpec {
            environment_cycle: cycle,
            environment_ticks: ticks,
            ..AUTHORED_ACT
        };
        let (dir, opened) = fixture(Some(FIRST_ROOM), Some(act), true);
        let error = opened.err().expect("invalid act was accepted at startup");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            "prepared act requires a cycle from 0 to 5 and nonnegative ticks"
        );
        let output = dir.path().join("snapshot.d2s");
        assert!(!output.exists());
        assert!(!output.with_added_extension("lock").exists());
    }
}

#[test]
fn prepared_encounter_rejects_impossible_timing_before_snapshot_reservation() {
    let directory = authored_character_archives();
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    let source = directory.path().join("character.d2s");
    fs::write(&source, save()).unwrap();
    let output = directory.path().join("snapshot.d2s");
    let lock = output.with_added_extension("lock");
    let snapshot_sentinel: &[u8] = b"existing snapshot";
    let lock_sentinel: &[u8] = b"existing lock";

    for occupied in [false, true] {
        if occupied {
            fs::write(&output, snapshot_sentinel).unwrap();
            fs::write(&lock, lock_sentinel).unwrap();
        }
        for (delay, period) in [(u64::MAX, 1), (1, u64::MAX)] {
            let room = PreparedRoomSpec {
                encounter: Some(PreparedEncounterSpec {
                    actor_position: [98, 145],
                    actor_health: NonZeroU32::new(4).unwrap(),
                    initial_target_life_q8: NonZeroU16::new(0x0100).unwrap(),
                    first_action_delay: NonZeroU64::new(delay).unwrap(),
                    action_period: NonZeroU64::new(period).unwrap(),
                    action_radius: 1,
                    seed: 0,
                }),
                ..COMPLETE_ROOM.spec(Some(AUTHORED_ACT))
            };
            let error = CharacterAdmission::open_with_prepared_room(
                &source,
                Some(&output),
                HASH,
                TOKEN,
                &mut archives,
                room,
            )
            .err()
            .expect("an impossible encounter schedule was accepted");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                error.to_string(),
                "authored encounter first action and rearm exceed the frame range"
            );
            if occupied {
                assert_eq!(fs::read(&output).unwrap().as_slice(), snapshot_sentinel);
                assert_eq!(fs::read(&lock).unwrap().as_slice(), lock_sentinel);
            } else {
                assert!(!output.exists());
                assert!(!lock.exists());
            }
        }
    }
}

fn assert_released(app: &CharacterAdmission) {
    assert!(app.slot.player.is_none());
    assert!(
        app.owner_room
            .as_ref()
            .and_then(|room| room.occupant.as_ref())
            .is_none()
    );
    assert!(
        app.owner_room
            .as_ref()
            .and_then(|room| room.active_room)
            .is_none()
    );
    assert!(!app.owner_ready_for_load_complete());
}

fn exercise_host(
    address: SocketAddr,
    compression: Compression,
    authored: Option<AuthoredRoom>,
    act: Option<PreparedActSpec>,
) {
    let (mut peer, _) = begin_hosted_owner(address, compression, authored, act);
    if authored.is_none() && act.is_none() {
        let ServerMessage::LoadAct(load) = receive(&mut peer) else {
            panic!("expected ordinary Act I LoadAct");
        };
        assert_eq!((load.act, load.town_area), (0, 1));
        assert_eq!(receive_frame(&mut peer), [0x53, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
    send(&mut peer, ClientMessage::JoinAct(c2s::JoinAct {}));
    expect_pong(&mut peer);
    leave_host(&mut peer);
}

fn begin_hosted_owner(
    address: SocketAddr,
    compression: Compression,
    authored: Option<AuthoredRoom>,
    act: Option<PreparedActSpec>,
) -> (Inbound<TcpStream>, u32) {
    begin_hosted_peer(address, compression, NAME, 1, authored, act, |_| {})
}

fn begin_hosted_peer(
    address: SocketAddr,
    compression: Compression,
    name: &str,
    expected_unit_id: u32,
    authored: Option<AuthoredRoom>,
    act: Option<PreparedActSpec>,
    after_portal: impl FnOnce(&mut Inbound<TcpStream>),
) -> (Inbound<TcpStream>, u32) {
    let (mut peer, unit_id) = begin_hosted_assignment(
        address,
        compression,
        name,
        expected_unit_id,
        act,
        after_portal,
    );
    if let Some(authored) = authored {
        expect_room_visibility(&mut peer, authored.tile, true);
        expect_reassign(&mut peer, unit_id, authored.entry);
        if authored.single_room_neighborhood {
            assert_eq!(
                receive(&mut peer),
                ServerMessage::LoadComplete(s2c::LoadComplete {})
            );
        }
    }

    (peer, unit_id)
}

fn begin_hosted_assignment(
    address: SocketAddr,
    compression: Compression,
    name: &str,
    expected_unit_id: u32,
    act: Option<PreparedActSpec>,
    after_portal: impl FnOnce(&mut Inbound<TcpStream>),
) -> (Inbound<TcpStream>, u32) {
    begin_hosted_assignment_with_selection(
        address,
        compression,
        name,
        expected_unit_id,
        act,
        None,
        after_portal,
    )
}

fn begin_hosted_assignment_with_selection(
    address: SocketAddr,
    compression: Compression,
    name: &str,
    expected_unit_id: u32,
    act: Option<PreparedActSpec>,
    left: Option<u16>,
    after_portal: impl FnOnce(&mut Inbound<TcpStream>),
) -> (Inbound<TcpStream>, u32) {
    let mut peer = begin_hosted_logon(address, compression, name);
    let before_bootstrap = peer.frames();
    send(&mut peer, ClientMessage::JoinAct(c2s::JoinAct {}));
    let ServerMessage::CreatePlayer(owner) = receive(&mut peer) else {
        panic!("expected unplaced player assignment");
    };
    assert_eq!((owner.unit_id, owner.x, owner.y), (expected_unit_id, 0, 0));
    let mut assignment_name = [0; 16];
    assignment_name[..name.len()].copy_from_slice(name.as_bytes());
    assert_eq!(owner.name, assignment_name);
    for opcode in [0xaa, 0x76] {
        assert_eq!(receive(&mut peer).opcode(), opcode);
    }
    if let Some(left) = left {
        assert_eq!(
            receive(&mut peer),
            ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
                unit_id: owner.unit_id,
                skills: [(0, 1), (5, 1), (6, 3), (7, 2)]
                    .into_iter()
                    .map(|(skill, level)| s2c::SkillLevel { skill, level })
                    .collect(),
            })
        );
        expect_selected_skill(&mut peer, owner.unit_id, 1, left);
    } else {
        assert_eq!(receive(&mut peer).opcode(), 0x94);
    }
    assert_eq!(
        receive(&mut peer),
        ServerMessage::GameHandshake(s2c::GameHandshake {
            unit_type: 0,
            unit_id: owner.unit_id,
        }),
    );
    assert_eq!(receive(&mut peer).opcode(), 0x5f);
    after_portal(&mut peer);
    assert_eq!(receive(&mut peer).opcode(), 0x7b);
    if let Some(left) = left {
        expect_selected_skill(&mut peer, owner.unit_id, 1, left);
        expect_selected_skill(&mut peer, owner.unit_id, 0, 0);
    }
    if let Some(act) = act {
        expect_act_setup(&mut peer, act);
    }
    if left.is_some() {
        assert_eq!(
            peer.frames() - before_bootstrap,
            usize::from(compression == Compression::Huffman)
        );
    }
    (peer, owner.unit_id)
}

fn begin_hosted_logon(
    address: SocketAddr,
    compression: Compression,
    name: &str,
) -> Inbound<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    let mut peer = Inbound::new(stream);
    let mut greeting = [0; 2];
    peer.read_exact(&mut greeting).unwrap();
    assert_eq!(
        greeting,
        [0xaf, u8::from(compression == Compression::Huffman)]
    );
    peer.apply_compression_info(&greeting, &mut Vec::new());

    let logon = GameLogon {
        game_hash: HASH,
        game_token: TOKEN,
        character_class: 0,
        locale: 0,
        character_name: name,
    };
    peer.write_all(&logon.encode().unwrap()).unwrap();
    for opcode in [0x01, 0x00, 0x02] {
        assert_eq!(receive(&mut peer).opcode(), opcode);
    }
    peer
}

fn expect_selected_skill(peer: &mut Inbound<TcpStream>, unit_id: u32, hand: u8, skill: u16) {
    let mut expected = vec![0x23, 0];
    expected.extend(unit_id.to_le_bytes());
    expected.push(hand);
    expected.extend(skill.to_le_bytes());
    expected.extend(u32::MAX.to_le_bytes());
    let wire = receive_frame(peer);
    assert_eq!(wire, expected);
    assert_eq!(
        ServerMessage::decode(&wire).unwrap(),
        ServerMessage::SetSkill(s2c::SetSkill {
            unit_type: 0,
            unit_id,
            hand,
            skill,
            owner_id: u32::MAX,
        })
    );
}

fn expect_room_visibility(peer: &mut Inbound<TcpStream>, [x, y]: [u16; 2], visible: bool) {
    let (opcode, message) = if visible {
        (0x07, ServerMessage::RoomAdd(s2c::RoomAdd { x, y, area: 1 }))
    } else {
        (
            0x08,
            ServerMessage::RoomRemove(s2c::RoomRemove { x, y, area: 1 }),
        )
    };
    let mut expected = vec![opcode];
    expected.extend(x.to_le_bytes());
    expected.extend(y.to_le_bytes());
    expected.push(1);
    let wire = receive_frame(peer);
    assert_eq!(wire, expected);
    assert_eq!(ServerMessage::decode(&wire).unwrap(), message);
}

fn expect_reassign(peer: &mut Inbound<TcpStream>, unit_id: u32, [x, y]: [u16; 2]) {
    let mut expected = vec![0x15, 0];
    expected.extend(unit_id.to_le_bytes());
    expected.extend(x.to_le_bytes());
    expected.extend(y.to_le_bytes());
    expected.push(1);
    let wire = receive_frame(peer);
    assert_eq!(wire, expected);
    assert_eq!(
        ServerMessage::decode(&wire).unwrap(),
        ServerMessage::Reassign(s2c::Reassign {
            unit_type: 0,
            unit_id,
            x,
            y,
            reassign: 1,
        })
    );
}

fn expect_pong(peer: &mut Inbound<TcpStream>) {
    send(
        peer,
        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
    );
    assert_eq!(
        receive(peer),
        ServerMessage::Motion(ServerMotion::Pong { module: 0 })
    );
}

fn leave_host(peer: &mut Inbound<TcpStream>) {
    send(peer, ClientMessage::EndGame(c2s::EndGame {}));
    expect_leave(peer);
}

fn expect_leave(peer: &mut Inbound<TcpStream>) {
    assert_eq!(
        receive(peer),
        ServerMessage::Motion(ServerMotion::Terminated)
    );
    for opcode in [0x05, 0x06] {
        assert_eq!(receive(peer).opcode(), opcode);
    }
    // EOF follows save and release, so a second admission cannot race active teardown.
    peer.get_ref()
        .set_read_timeout(Some(DURABLE_SAVE_TIMEOUT))
        .unwrap();
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    peer.get_ref().set_read_timeout(Some(TIMEOUT)).unwrap();
}

fn expect_act_setup(peer: &mut Inbound<TcpStream>, act: PreparedActSpec) {
    let bytes = receive_frame(peer);
    let mut expected = [0; 12];
    expected[0] = 0x03;
    expected[2..6].copy_from_slice(&act.map_seed.to_le_bytes());
    expected[6] = 1;
    expected[8..].copy_from_slice(&act.object_seed.to_le_bytes());
    assert_eq!(bytes, expected);
    assert_eq!(
        ServerMessage::decode(&bytes).unwrap(),
        ServerMessage::LoadAct(s2c::LoadAct {
            act: 0,
            game_seed: act.map_seed,
            town_area: 1,
            object_seed: act.object_seed,
        }),
    );

    let bytes = receive_frame(peer);
    let mut expected = [0; 10];
    expected[0] = 0x53;
    expected[1..5].copy_from_slice(&act.environment_cycle.to_le_bytes());
    expected[5..9].copy_from_slice(&act.environment_ticks.to_le_bytes());
    expected[9] = u8::from(act.eclipse);
    assert_eq!(bytes, expected);
    assert_eq!(
        ServerMessage::decode(&bytes).unwrap(),
        ServerMessage::ActTimer(s2c::ActTimer {
            index: act.environment_cycle,
            ticks: act.environment_ticks,
            eclipse: u8::from(act.eclipse),
        }),
    );
}

fn send(peer: &mut Inbound<TcpStream>, message: ClientMessage) {
    peer.write_all(&message.encode()).unwrap();
}

fn receive(peer: &mut Inbound<TcpStream>) -> ServerMessage {
    ServerMessage::decode(&receive_frame(peer)).unwrap()
}

fn receive_frame(peer: &mut Inbound<TcpStream>) -> Vec<u8> {
    let mut bytes = Vec::new();
    while bytes.len() < 512 {
        let mut next = [0];
        peer.read_exact(&mut next).unwrap();
        bytes.push(next[0]);
        match s2c_frame_len(&bytes) {
            FrameLen::Complete(size) if size == bytes.len() => return bytes,
            FrameLen::Unsupported => panic!("unknown response {bytes:x?}"),
            FrameLen::Incomplete | FrameLen::Complete(_) => {}
        }
    }
    panic!("response exceeds the host group limit");
}

fn fixture(
    authored: Option<AuthoredRoom>,
    act: Option<PreparedActSpec>,
    snapshot: bool,
) -> (
    tempfile::TempDir,
    io::Result<(JoinTicket, CharacterAdmission)>,
) {
    let dir = authored_character_archives();
    let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
    let path = dir.path().join("character.d2s");
    fs::write(&path, save()).unwrap();
    let output = dir.path().join("snapshot.d2s");
    let snapshot = snapshot.then_some(output.as_path());
    let opened = match (authored, snapshot) {
        (Some(authored), snapshot) => CharacterAdmission::open_with_prepared_room(
            &path,
            snapshot,
            HASH,
            TOKEN,
            &mut archives,
            authored.spec(act),
        ),
        (None, Some(output)) => {
            CharacterAdmission::open_with_snapshot(&path, output, HASH, TOKEN, &mut archives)
        }
        (None, None) => CharacterAdmission::open(&path, HASH, TOKEN, &mut archives),
    };
    (dir, opened)
}

fn paired_fixture(
    peer_entry: [u16; 2],
    act: Option<PreparedActSpec>,
    single_room_neighborhood: bool,
) -> (
    tempfile::TempDir,
    io::Result<([AuthorizedPeer; 2], PairedCharacterAdmission)>,
) {
    let dir = authored_character_archives();
    let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
    let primary = dir.path().join("primary.d2s");
    let secondary = dir.path().join("secondary.d2s");
    fs::write(&primary, save()).unwrap();
    fs::write(&secondary, saved_character(PEER_NAME)).unwrap();
    let opened = PairedCharacterAdmission::open_with_prepared_room(
        [&primary, &secondary],
        HASH,
        TOKEN,
        &mut archives,
        AuthoredRoom {
            single_room_neighborhood,
            ..FIRST_ROOM
        }
        .spec(act),
        peer_entry.map(i64::from),
    );
    (dir, opened)
}

fn save() -> Vec<u8> {
    saved_character(NAME)
}

fn saved_character(name: &str) -> Vec<u8> {
    let mut bytes = vec![0; STATS_OFFSET];
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
    bytes[20..20 + name.len()].copy_from_slice(name.as_bytes());
    bytes[0x2a] = SKILL_COUNT as u8;
    bytes[43] = 1;
    for record in bytes[hotkeys::HOTKEYS].chunks_exact_mut(4) {
        record[..2].copy_from_slice(&u16::MAX.to_le_bytes());
    }
    bytes[0x38..0x3c].copy_from_slice(&[0x00, 0x80, 0, 0]);
    bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
    bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
    for offset in [641, 665, 689] {
        bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
    }
    bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
    bytes.extend(encode_stats(&[], |_| None).unwrap());
    bytes.extend_from_slice(b"if");
    bytes.extend([0; SKILL_COUNT]);
    bytes.extend_from_slice(b"JM\0\0JM\0\0");
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    bytes
}

#[test]
fn prepared_pair_room_resident_cancels_and_expires_at_accepted_frames() {
    const LIFETIME: u32 = 64;
    const RESIDENT_ID: u32 = 0x1122_3344;
    const RESIDENT_CLASS: u16 = 0x1234;
    const FIRST: [u16; 2] = [94, 117];
    const FIRST_HIDDEN: [u16; 2] = [95, 117];
    const SECOND: [u16; 2] = [94, 118];
    const SECOND_HIDDEN: [u16; 2] = [95, 118];
    const WITHDRAW: [u8; 6] = [0x0a, 1, 0x44, 0x33, 0x22, 0x11];

    let dir = authored_partition_archives([4, 1]);
    let paths = [
        dir.path().join("primary.d2s"),
        dir.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let assign = ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: RESIDENT_ID,
        class_id: RESIDENT_CLASS,
        x: 88,
        y: 117,
        life: 128,
        bits: vec![1],
    });
    let expect_visibility_withdrawal = |peer: &mut Inbound<TcpStream>| {
        expect_room_visibility(peer, [20, 23], true);
        assert_eq!(receive_frame(peer), WITHDRAW);
        expect_room_visibility(peer, [17, 23], false);
    };
    let expect_motion = |peer: &mut Inbound<TcpStream>, unit_id, [x, y]: [u16; 2]| {
        assert_eq!(
            receive(peer),
            ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                unit_type: 0,
                unit_id,
                position: Position { x, y },
            }]))
        );
    };
    let queue = |peer: &mut Inbound<TcpStream>, message| {
        send(peer, message);
        catalogue_fence(peer);
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = FIRST.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_resident(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECOND.map(i64::from),
            Some(&partition),
            PreparedResidentSpec {
                position: [88, 117],
                unit_id: NonZeroU32::new(RESIDENT_ID).unwrap(),
                class_id: RESIDENT_CLASS,
                lifetime: NonZeroU64::new(u64::from(LIFETIME)).unwrap(),
                timed_state: None,
                state_stat: None,
                prompt: None,
            },
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        let (unlinks, unlinked) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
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
                let actual = observed
                    .recv_timeout(TIMEOUT)
                    .expect("host did not accept the next frame");
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
            };
            let through = |target| {
                assert!(frame.get() <= target);
                while frame.get() < target {
                    step();
                }
            };
            let admit = |name, unit, position| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for x in [17, 18, 19] {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                if frame.get() == 0 {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step();
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                // The socket acknowledges 04 before processing this request.
                catalogue_fence(&mut peer);
                let visible_at = step();
                (peer, visible_at)
            };
            let walk = |peer: &mut Inbound<TcpStream>, unit_id, position| {
                queue(peer, walk_to(position));
                let at = step();
                let (mover, observed, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(
                    (
                        observed,
                        motion.unit_id,
                        motion.position,
                        motion.destination
                    ),
                    (at, unit_id, position, None)
                );
                (mover, at)
            };
            let pong = |peer: &mut Inbound<TcpStream>| {
                queue(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                let at = step();
                assert_eq!(
                    receive(peer),
                    ServerMessage::Motion(ServerMotion::Pong { module: 0 })
                );
                at
            };

            let (mut primary, armed_at) = admit(NAME, 1, FIRST);
            let original_due = armed_at + LIFETIME;
            assert_eq!(receive(&mut primary), assign);
            let (mut secondary, _) = admit(PEER_NAME, 2, SECOND);
            expect_peer_assignment(&mut primary, 2, PEER_NAME, SECOND);
            expect_peer_assignment(&mut secondary, 1, NAME, FIRST);
            assert_eq!(receive(&mut secondary), assign);

            let (original, at) = walk(&mut primary, 1, FIRST_HIDDEN);
            assert_eq!(original.identity, PRIMARY_CHARACTER);
            assert!(at < original_due);
            expect_visibility_withdrawal(&mut primary);
            expect_motion(&mut secondary, 1, FIRST_HIDDEN);

            assert_eq!(walk(&mut primary, 1, FIRST).0, original);
            expect_room_visibility(&mut primary, [17, 23], true);
            assert_eq!(receive(&mut primary), assign);
            expect_room_visibility(&mut primary, [20, 23], false);
            expect_motion(&mut secondary, 1, FIRST);

            let (outside, hidden_at) = walk(&mut secondary, 2, SECOND_HIDDEN);
            assert_eq!(outside.identity, SECONDARY_CHARACTER);
            assert!(hidden_at < original_due);
            expect_visibility_withdrawal(&mut secondary);
            expect_motion(&mut primary, 2, SECOND_HIDDEN);

            // The final viewer leaves the real socket while the other owner
            // remains active outside. Accepted frames cross the canceled due.
            send(&mut primary, ClientMessage::EndGame(c2s::EndGame {}));
            loop {
                if let Ok(peer) = unlinked.try_recv() {
                    assert_eq!(peer, original);
                    break;
                }
                assert!(
                    frame.get() < original_due - 1,
                    "viewer did not leave before due"
                );
                step();
            }
            expect_leave(&mut primary);
            assert_eq!(retired.recv_timeout(TIMEOUT).unwrap(), (original, FIRST));
            step();
            expect_peer_removal(&mut secondary, 1);
            through(original_due);
            assert_eq!(pong(&mut secondary), original_due + 1);

            let (mut primary, rearmed_at) = admit(NAME, 1, FIRST);
            expect_peer_assignment(&mut primary, 2, PEER_NAME, SECOND_HIDDEN);
            assert_eq!(receive(&mut primary), assign);
            expect_peer_assignment(&mut secondary, 1, NAME, FIRST);
            let new_due = rearmed_at + LIFETIME;
            through(new_due - 2);
            assert_eq!(pong(&mut secondary), new_due - 1);

            // The timer withdraws the resident once before either room delta.
            let (replacement, expired_at) = walk(&mut primary, 1, FIRST_HIDDEN);
            assert_eq!(expired_at, new_due);
            assert_eq!(replacement.identity, original.identity);
            assert_ne!(replacement.connection, original.connection);
            assert_eq!(receive_frame(&mut primary), WITHDRAW);
            expect_room_visibility(&mut primary, [20, 23], true);
            expect_room_visibility(&mut primary, [17, 23], false);
            expect_motion(&mut secondary, 1, FIRST_HIDDEN);

            assert_eq!(walk(&mut primary, 1, FIRST).0, replacement);
            expect_room_visibility(&mut primary, [17, 23], true);
            expect_room_visibility(&mut primary, [20, 23], false);
            expect_motion(&mut secondary, 1, FIRST);
            pong(&mut primary);
            pong(&mut secondary);

            stop.request_stop();
            server.join().unwrap().unwrap();
        });
        assert_eq!(paired_positions(&app), [None, None]);
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}

#[test]
fn prepared_pair_coordinate_admission_uses_the_accepted_frame_and_owner_writer() {
    use std::sync::{Mutex, atomic::AtomicBool};

    const NORTH: [u16; 2] = [87, 115];
    const SOUTH: [u16; 2] = [87, 117];
    const SECOND_NORTH: [u16; 2] = [88, 117];

    let point = |opcode, [x, y]: [u16; 2]| {
        let [xl, xh] = x.to_le_bytes();
        let [yl, yh] = y.to_le_bytes();
        [opcode, xl, xh, yl, yh]
    };
    let correction = |unit, [x, y]: [u16; 2]| {
        let [xl, xh] = x.to_le_bytes();
        let [yl, yh] = y.to_le_bytes();
        [0x15, 0, unit, 0, 0, 0, xl, xh, yl, yh, 1]
    };
    let bad_points = [0x01, 0x03, 0x05, 0x08, 0x0c, 0x0f].map(|opcode| point(opcode, [138, 118]));
    let raw_command = |peer: &mut Inbound<TcpStream>, commands: &[[u8; 5]]| {
        for command in commands {
            peer.write_all(command).unwrap();
        }
        catalogue_fence(peer);
    };
    let expect_motion = |peer: &mut Inbound<TcpStream>, unit_id, [x, y]: [u16; 2]| {
        assert_eq!(
            receive(peer),
            ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                unit_type: 0,
                unit_id,
                position: Position { x, y },
            }]))
        );
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        let (_dir, opened) = paired_fixture(PEER_ROOM.entry, Some(AUTHORED_ACT), true);
        let (authorized, mut app) = opened.unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let pause_next = AtomicBool::new(false);
        let (paused, waiting) = mpsc::channel();
        let (resume, permit) = mpsc::channel();
        let permit = Mutex::new(permit);
        let (frames, observed) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (releases, retired) = mpsc::channel();
        let (unlinks, unlinked) = mpsc::channel();

        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
                    unlinks: Some(unlinks),
                };
                multi_peer::run_with_clock(
                    listener,
                    compression,
                    &authorized,
                    &mut observer,
                    &stop,
                    || {
                        if thread::current().id() == owner {
                            clock_samples.fetch_add(1, Ordering::Release);
                        } else if pause_next.swap(false, Ordering::AcqRel) {
                            paused.send(()).unwrap();
                            permit.lock().unwrap().recv_timeout(PAUSE_TIMEOUT).unwrap();
                        }
                        elapsed.load(Ordering::Acquire)
                    },
                )
            });
            let frame = Cell::new(0);
            let step = || {
                elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                let actual = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
            };
            let through = |target| {
                while frame.get() < target {
                    step();
                }
            };
            let admit = |name, unit, entry| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                expect_room_visibility(&mut peer, FIRST_ROOM.tile, true);
                expect_reassign(&mut peer, assigned, entry);
                let first_admission = frame.get() == 0;
                if first_admission {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline);
                        thread::yield_now();
                    }
                    // Pause after the writer reads Run and before it publishes the input.
                    // Frame 1 drains no Run and schedules 04 with this writer still paused.
                    pause_next.store(true, Ordering::Release);
                    peer.write_all(&point(0x03, entry)).unwrap();
                    waiting.recv_timeout(PAUSE_TIMEOUT).unwrap();
                }
                step();
                if first_admission {
                    resume.send(()).unwrap();
                }
                assert_eq!(receive_frame(&mut peer), [0x04]);
                // Frame 2 sees the Run read before 04 and that writer's completed 04 receipt.
                catalogue_fence(&mut peer);
                step();
                peer
            };
            let expect_walk = |seat, at, position, destination, quiet| {
                let (peer, actual, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(peer.identity, seat);
                assert_eq!(actual, at);
                assert_eq!(motion.room.tile, FIRST_ROOM.tile);
                assert_eq!(motion.position, position);
                assert_eq!(motion.destination, destination);
                assert_eq!(motion.quiet, quiet);
                peer
            };

            let stall_writer = |peer: &mut Inbound<TcpStream>| {
                send(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                catalogue_fence(peer);
                pause_next.store(true, Ordering::Release);
                send(
                    peer,
                    ClientMessage::Move(MoveCommand::WalkToUnit {
                        unit_type: 1,
                        unit_id: 7,
                    }),
                );
                waiting.recv_timeout(PAUSE_TIMEOUT).unwrap();
            };
            let resume_writer = |peer: &mut Inbound<TcpStream>| {
                resume.send(()).unwrap();
                assert_eq!(
                    receive(peer),
                    ServerMessage::Motion(ServerMotion::Pong { module: 0 })
                );
            };

            let mut first = admit(NAME, 1, FIRST_ROOM.entry);
            let mut second = admit(PEER_NAME, 2, PEER_ROOM.entry);
            expect_peer_assignment(&mut first, 2, PEER_NAME, PEER_ROOM.entry);
            expect_peer_assignment(&mut second, 1, NAME, FIRST_ROOM.entry);
            through(24);
            raw_command(&mut first, &bad_points[..1]);
            raw_command(&mut second, &[point(0x03, [138, 119])]);
            assert_eq!(step(), 25);
            catalogue_fence(&mut first);
            catalogue_fence(&mut second);

            // The first rejection sees stamp zero. The valid Walk updates it
            // before the later rejected requests, then takes the first route step.
            let mut mixed = vec![bad_points[0], point(0x01, NORTH)];
            mixed.extend(bad_points);
            raw_command(&mut first, &mixed);
            raw_command(&mut second, &[point(0x01, [139, 119])]);
            assert_eq!(step(), 26);
            let old = expect_walk(PRIMARY_CHARACTER, 26, [87, 117], Some(NORTH), false);
            assert_eq!(receive_frame(&mut first), correction(1, FIRST_ROOM.entry));
            expect_motion(&mut second, 1, [87, 117]);
            catalogue_fence(&mut first);
            catalogue_fence(&mut second);

            // An early rejection still takes the second retained step.
            raw_command(&mut first, &bad_points[..1]);
            assert_eq!(step(), 27);
            expect_walk(PRIMARY_CHARACTER, 27, [87, 116], Some(NORTH), true);
            expect_motion(&mut second, 1, [87, 116]);
            catalogue_fence(&mut first);
            catalogue_fence(&mut second);
            // Keep the last retained step pending while the stamp ages. Quiet
            // frames during an ordinary write do not catch up when it finishes.
            stall_writer(&mut first);
            through(51);
            assert!(walked.try_recv().is_err());
            resume_writer(&mut first);
            catalogue_fence(&mut first);
            raw_command(&mut first, &bad_points);
            // The point cast at the inclusive boundary renews the sibling's
            // stamp before its out-of-range Walk. Neither command moves it.
            raw_command(
                &mut second,
                &[point(0x0f, [138, 119]), point(0x01, [139, 119])],
            );
            assert_eq!(step(), 52);
            expect_walk(PRIMARY_CHARACTER, 52, NORTH, None, true);
            for _ in bad_points {
                assert_eq!(receive_frame(&mut first), correction(1, [87, 116]));
            }
            expect_motion(&mut second, 1, NORTH);
            catalogue_fence(&mut first);
            catalogue_fence(&mut second);

            let full_batch: [[u8; 5]; 128] =
                std::array::from_fn(|i| bad_points[i % bad_points.len()]);
            raw_command(&mut first, &full_batch);
            assert_eq!(step(), 53);
            let groups = first.frames();
            for _ in full_batch {
                assert_eq!(receive_frame(&mut first), correction(1, NORTH));
            }
            assert_eq!(
                first.frames() - groups,
                if compression == Compression::Huffman {
                    3
                } else {
                    0
                }
            );
            catalogue_fence(&mut first);
            catalogue_fence(&mut second);

            // Stall the first peer's pump after publishing the whole batch and
            // Ping. The normal Pong write blocks stepping but does not re-date input.
            raw_command(
                &mut first,
                &[bad_points[0], point(0x01, SOUTH), bad_points[1]],
            );
            stall_writer(&mut first);
            assert_eq!(step(), 54);
            assert_eq!(step(), 55);
            assert!(walked.try_recv().is_err());
            catalogue_fence(&mut second);
            resume_writer(&mut first);
            assert_eq!(receive_frame(&mut first), correction(1, NORTH));
            catalogue_fence(&mut first);

            raw_command(&mut second, &[point(0x01, SECOND_NORTH)]);
            assert_eq!(step(), 56);
            expect_walk(PRIMARY_CHARACTER, 56, [87, 116], Some(SOUTH), false);
            expect_walk(
                SECONDARY_CHARACTER,
                56,
                [88, 118],
                Some(SECOND_NORTH),
                false,
            );
            expect_motion(&mut first, 2, [88, 118]);
            expect_motion(&mut second, 1, [87, 116]);
            catalogue_fence(&mut first);
            catalogue_fence(&mut second);

            raw_command(&mut first, &bad_points[..1]);
            assert_eq!(step(), 57);
            expect_walk(PRIMARY_CHARACTER, 57, SOUTH, None, true);
            expect_walk(SECONDARY_CHARACTER, 57, SECOND_NORTH, None, true);
            expect_motion(&mut first, 2, [88, 117]);
            expect_motion(&mut second, 1, [87, 117]);
            catalogue_fence(&mut first);
            catalogue_fence(&mut second);

            // The deferred Walk stamped frame 54 at admission and moved on 56.
            // A restamp on release would suppress the correction on frame 80.
            through(78);
            raw_command(&mut first, &bad_points[..1]);
            assert_eq!(step(), 79);
            catalogue_fence(&mut first);
            send(
                &mut first,
                ClientMessage::Move(MoveCommand::Ping { tick: 2, delay: 0 }),
            );
            raw_command(&mut first, &bad_points[..1]);
            assert_eq!(step(), 80);
            assert_eq!(
                receive(&mut first),
                ServerMessage::Motion(ServerMotion::Pong { module: 0 })
            );
            assert_eq!(receive_frame(&mut first), correction(1, SOUTH));
            catalogue_fence(&mut first);
            catalogue_fence(&mut second);

            // Leave a fresh stamp in the retiring generation before reconnecting.
            raw_command(&mut first, &[point(0x03, SOUTH)]);
            assert_eq!(step(), 81);
            catalogue_fence(&mut first);
            first.get_mut().shutdown(Shutdown::Write).unwrap();
            let deadline = Instant::now() + TIMEOUT;
            let (closed, final_position) = loop {
                if let Ok(saved) = retired.try_recv() {
                    break saved;
                }
                assert!(Instant::now() < deadline);
                step();
            };
            assert_eq!((closed, final_position), (old, SOUTH));
            assert_eq!(first.read(&mut [0]).unwrap(), 0);
            assert_eq!(unlinked.recv_timeout(TIMEOUT).unwrap(), old);
            expect_peer_removal(&mut second, 1);

            let mut replacement = admit(NAME, 1, FIRST_ROOM.entry);
            expect_peer_assignment(&mut replacement, 2, PEER_NAME, SECOND_NORTH);
            expect_peer_assignment(&mut second, 1, NAME, FIRST_ROOM.entry);
            raw_command(&mut replacement, &bad_points[..1]);
            assert!(step() < 81 + 26);
            assert_eq!(
                receive_frame(&mut replacement),
                correction(1, FIRST_ROOM.entry)
            );
            catalogue_fence(&mut replacement);
            catalogue_fence(&mut second);

            stop.request_stop();
            server.join().unwrap().unwrap();
        });
        assert_eq!(paired_positions(&app), [None, None]);
    }
}

#[test]
fn prepared_pair_quiet_cross_apart_withdraws_players_before_room_hides() {
    const START: [[u16; 2]; 2] = [[91, 117], [98, 117]];
    const APPROACH: [[u16; 2]; 2] = [[90, 117], [99, 117]];
    const DESTINATION: [[u16; 2]; 2] = [[89, 117], [100, 117]];
    const IDENTITIES: [PeerIdentity; 2] = [PRIMARY_CHARACTER, SECONDARY_CHARACTER];

    let dir = authored_partition_archives([4, 1]);
    let paths = [
        dir.path().join("primary.d2s"),
        dir.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);

    let motion_wire = |unit_id, [x, y]: [u16; 2]| {
        let mut wire = [0; 22];
        wire[..9].copy_from_slice(&[0x16, 22, 0, 1, 0, unit_id, 0, 0, 0]);
        wire[9..11].copy_from_slice(&x.to_le_bytes());
        wire[11..13].copy_from_slice(&y.to_le_bytes());
        wire
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = START[0].map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            START[1].map(i64::from),
            &partition,
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
                    unlinks: None,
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
                let actual = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
            };
            let admit = |name, unit, position, rooms: [u16; 3]| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                if frame.get() == 0 {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step();
                assert_eq!(receive_frame(&mut peer), [0x04]);
                catalogue_fence(&mut peer);
                step();
                peer
            };
            let expect_walks = |at, positions: [[u16; 2]; 2], quiet: bool| {
                let mut accepted = [0, 1].map(|_| walked.recv_timeout(TIMEOUT).unwrap());
                accepted.sort_by_key(|(peer, _, _)| peer.identity.0);
                for (seat, (peer, observed, motion)) in accepted.iter().enumerate() {
                    let position = positions[seat];
                    assert_eq!(peer.identity, IDENTITIES[seat]);
                    assert_eq!(*observed, at);
                    assert_eq!(motion.unit_id, seat as u32 + 1);
                    assert_eq!(motion.position, position);
                    assert_eq!(
                        motion.room,
                        RoomIdentity {
                            area: 1,
                            tile: [position[0] / 5, 23]
                        }
                    );
                    assert_eq!(motion.destination, (!quiet).then_some(DESTINATION[seat]));
                    assert_eq!(motion.quiet, quiet);
                }
                [accepted[0].0, accepted[1].0]
            };

            let mut first = admit(NAME, 1, START[0], [17, 18, 19]);
            let mut second = admit(PEER_NAME, 2, START[1], [18, 19, 20]);
            expect_peer_assignment(&mut first, 2, PEER_NAME, START[1]);
            expect_peer_assignment(&mut second, 1, NAME, START[0]);

            for (peer, destination) in [&mut first, &mut second].into_iter().zip(DESTINATION) {
                send(peer, walk_to(destination));
                catalogue_fence(peer);
            }
            let started = step();
            let players = expect_walks(started, APPROACH, false);
            assert_eq!(receive_frame(&mut first), motion_wire(2, APPROACH[1]));
            assert_eq!(receive_frame(&mut second), motion_wire(1, APPROACH[0]));

            // Each worker finishes its normal position write before answering
            // this catalogue request. No owner command advances either route.
            for peer in [&mut first, &mut second] {
                catalogue_fence(peer);
            }
            let crossed = step();
            assert_eq!(crossed, started + 1);
            assert_eq!(expect_walks(crossed, DESTINATION, true), players);
            assert_eq!(receive_frame(&mut first), [0x0a, 0, 2, 0, 0, 0]);
            assert_eq!(receive_frame(&mut first), [0x08, 19, 0, 23, 0, 1]);
            assert_eq!(receive_frame(&mut second), [0x0a, 0, 1, 0, 0, 0]);
            assert_eq!(receive_frame(&mut second), [0x08, 18, 0, 23, 0, 1]);

            assert_eq!(step(), crossed + 1);
            assert!(matches!(walked.try_recv(), Err(mpsc::TryRecvError::Empty)));
            for peer in [&mut first, &mut second] {
                send(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                catalogue_fence(peer);
            }
            assert_eq!(step(), crossed + 2);
            let mut pong = [0; 33];
            pong[0] = 0x8f;
            for peer in [&mut first, &mut second] {
                assert_eq!(receive_frame(peer), pong);
            }

            stop.request_stop();
            server.join().unwrap().unwrap();
            let mut releases: Vec<_> = retired.try_iter().collect();
            releases.sort_by_key(|(peer, _)| peer.identity.0);
            assert_eq!(
                releases,
                [(players[0], DESTINATION[0]), (players[1], DESTINATION[1])]
            );
        });
        assert_eq!(paired_positions(&app), [None, None]);
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}

#[test]
fn prepared_pair_walk_to_resident_stops_at_accepted_expiry_frame() {
    const LIFETIME: u32 = 8;
    const RESIDENT_ID: u32 = 0x1122_3344;
    const RESIDENT_CLASS: u16 = 0x1234;
    const FIRST: [u16; 2] = [94, 117];
    const SECOND: [u16; 2] = [94, 118];
    const APPROACH: [u16; 2] = [89, 117];
    const CLICK: [u8; 9] = [0x02, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11];
    const WRONG_GUID: [u8; 9] = [0x02, 1, 0, 0, 0, 0x45, 0x33, 0x22, 0x11];
    const WITHDRAW: [u8; 6] = [0x0a, 1, 0x44, 0x33, 0x22, 0x11];
    const FIRST_TARGET_STEP: [u8; 16] = [
        0x10, 0, 1, 0, 0, 0, 0, 1, 0x44, 0x33, 0x22, 0x11, 0x5d, 0, 0x75, 0,
    ];

    let dir = authored_partition_archives([4, 1]);
    let paths = [
        dir.path().join("primary.d2s"),
        dir.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let assign = ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: RESIDENT_ID,
        class_id: RESIDENT_CLASS,
        x: 88,
        y: 117,
        life: 128,
        bits: vec![1],
    });

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = FIRST.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_resident(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECOND.map(i64::from),
            Some(&partition),
            PreparedResidentSpec {
                position: [88, 117],
                unit_id: NonZeroU32::new(RESIDENT_ID).unwrap(),
                class_id: RESIDENT_CLASS,
                lifetime: NonZeroU64::new(u64::from(LIFETIME)).unwrap(),
                timed_state: None,
                state_stat: None,
                prompt: None,
            },
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
                    unlinks: None,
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
                let actual = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
            };
            let admit = |name, unit, position| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for x in [17, 18, 19] {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                if frame.get() == 0 {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step();
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                catalogue_fence(&mut peer);
                let visible_at = step();
                (peer, visible_at)
            };

            let (mut primary, armed_at) = admit(NAME, 1, FIRST);
            assert_eq!(receive(&mut primary), assign);
            let (mut secondary, _) = admit(PEER_NAME, 2, SECOND);
            expect_peer_assignment(&mut primary, 2, PEER_NAME, SECOND);
            expect_peer_assignment(&mut secondary, 1, NAME, FIRST);
            assert_eq!(receive(&mut secondary), assign);

            let due = armed_at + LIFETIME;
            while frame.get() < due - 4 {
                step();
            }
            let mut primary_peer = None;
            let mut active_room = None;
            for (at, click, position, destination) in [
                (due - 3, Some(CLICK), [93, 117], Some(APPROACH)),
                (due - 2, None, [92, 117], Some(APPROACH)),
                (due - 1, Some(WRONG_GUID), [91, 117], Some(APPROACH)),
                (due, None, [91, 117], None),
            ] {
                if let Some(click) = click {
                    primary.write_all(&click).unwrap();
                    catalogue_fence(&mut primary);
                }
                assert_eq!(step(), at);
                let (peer, observed, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(peer.identity, PRIMARY_CHARACTER);
                assert_eq!(peer, *primary_peer.get_or_insert(peer));
                assert_eq!(motion.room, *active_room.get_or_insert(motion.room));
                assert_eq!(observed, at);
                assert_eq!(motion.unit_id, 1);
                assert_eq!(motion.position, position);
                assert_eq!(motion.destination, destination);
                if click.is_none() {
                    assert!(motion.quiet);
                }

                if at < due {
                    if at == due - 3 {
                        assert_eq!(receive_frame(&mut secondary), FIRST_TARGET_STEP);
                    }
                    // One player record followed by the unused record included in size.
                    let mut expected = [0; 22];
                    expected[..9].copy_from_slice(&[0x16, 22, 0, 1, 0, 1, 0, 0, 0]);
                    expected[9..11].copy_from_slice(&position[0].to_le_bytes());
                    expected[11..13].copy_from_slice(&position[1].to_le_bytes());
                    assert_eq!(receive_frame(&mut secondary), expected);
                } else {
                    assert_eq!(receive_frame(&mut primary), WITHDRAW);
                    assert_eq!(receive_frame(&mut secondary), WITHDRAW);
                }
            }

            // The input fence also confirms the primary writer finished its withdrawal.
            primary.write_all(&CLICK).unwrap();
            catalogue_fence(&mut primary);
            assert_eq!(step(), due + 1);
            assert!(walked.try_recv().is_err());

            // Use each ordered writer to catch a duplicate withdrawal or a stray move.
            for peer in [&mut primary, &mut secondary] {
                send(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                catalogue_fence(peer);
            }
            assert_eq!(step(), due + 2);
            for peer in [&mut primary, &mut secondary] {
                let mut pong = [0; 33];
                pong[0] = 0x8f;
                assert_eq!(receive_frame(peer), pong);
            }

            stop.request_stop();
            server.join().unwrap().unwrap();
            let mut releases: Vec<_> = retired.try_iter().collect();
            releases.sort_by_key(|(peer, _)| peer.identity.0);
            assert_eq!(releases.len(), 2);
            assert_eq!(releases[0], (primary_peer.unwrap(), [91, 117]));
            assert_eq!(releases[1].0.identity, SECONDARY_CHARACTER);
            assert_eq!(releases[1].1, SECOND);
        });
        assert_eq!(paired_positions(&app), [None, None]);
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}

#[test]
fn prepared_pair_actor_moves_once_at_accepted_due_frame() {
    check_prepared_pair_actor_schedule(PreparedActorScenario::Move);
}

#[test]
fn prepared_pair_actor_queues_cast_per_recipient_at_accepted_due_frame() {
    check_prepared_pair_actor_schedule(PreparedActorScenario::QueuedCue);
}

#[test]
fn prepared_pair_cue_marker_expires_on_the_quiet_viewport_exit() {
    check_prepared_pair_actor_schedule(PreparedActorScenario::CueViewportExit);
}

#[test]
fn prepared_pair_primary_fin_retires_the_live_actor_before_its_attack_deadline() {
    check_prepared_pair_actor_schedule(PreparedActorScenario::PrimaryFin);
}

#[test]
fn prepared_pair_actor_emits_private_positive_life_byte_then_withdraws_on_exhaustion() {
    check_prepared_pair_actor_schedule(PreparedActorScenario::PositiveLife);
}

enum PreparedActorScenario {
    Move,
    QueuedCue,
    CueViewportExit,
    PrimaryFin,
    PositiveLife,
}

fn check_prepared_pair_actor_schedule(scenario: PreparedActorScenario) {
    const PRIMARY_ENTRY: [u16; 2] = [89, 118];
    const SECONDARY_ENTRY: [u16; 2] = [94, 118];
    const OUT_OF_VIEW: [u16; 2] = [95, 118];
    const ACTION_DELAY: u32 = 6;
    const MARKER_HOLD_AFTER_CUE: u32 = 3;
    const RETIREMENT_ATTACK_DELAY: u32 = 256;
    const INITIAL_ASSIGN: [u8; 14] = [0xac, 37, 0, 0, 0, 2, 0, 88, 0, 117, 0, 128, 14, 1];
    const WOUNDED_ASSIGN: [u8; 14] = [0xac, 37, 0, 0, 0, 2, 0, 89, 0, 117, 0, 64, 14, 1];
    const LIVE_HIT: [u8; 9] = [0x0c, 1, 37, 0, 0, 0, 0x13, 0, 0x3f];
    const STRIKE: [u8; 9] = [0x06, 1, 0, 0, 0, 37, 0, 0, 0];
    const NPC_MOVE: [u8; 16] = [0x67, 37, 0, 0, 0, 1, 89, 0, 117, 0, 1, 0, 7, 75, 0, 5];
    const WITHDRAW: [u8; 6] = [0x0a, 1, 37, 0, 0, 0];
    const MARKER_ASSIGN: [u8; 14] = [
        0xac, 0x44, 0x33, 0x22, 0x11, 3, 0, 95, 0, 118, 0, 128, 14, 1,
    ];
    const MARKER_WITHDRAW: [u8; 6] = [0x0a, 1, 0x44, 0x33, 0x22, 0x11];
    const CUE_AT_POINT: [u8; 17] = [
        0x9a, 1, 37, 0, 0, 0, 0x34, 0x12, 0, 0, 7, 95, 0, 118, 0, 0, 0,
    ];
    const CUE_ON_UNIT: [u8; 16] = [
        0x99, 1, 37, 0, 0, 0, 0x34, 0x12, 7, 1, 0x44, 0x33, 0x22, 0x11, 0, 0,
    ];

    let queued_cue = matches!(
        scenario,
        PreparedActorScenario::QueuedCue | PreparedActorScenario::CueViewportExit
    );
    let exits_at_expiry = matches!(scenario, PreparedActorScenario::CueViewportExit);
    let retires_primary = matches!(scenario, PreparedActorScenario::PrimaryFin);
    let positive_life = matches!(scenario, PreparedActorScenario::PositiveLife);
    let primary_entry = if retires_primary || positive_life {
        [89, 117]
    } else {
        PRIMARY_ENTRY
    };
    let secondary_entry = match scenario {
        PreparedActorScenario::CueViewportExit => [92, 119],
        PreparedActorScenario::PrimaryFin | PreparedActorScenario::PositiveLife => [94, 117],
        _ => SECONDARY_ENTRY,
    };
    let dir = authored_partition_archives([4, 1]);
    let paths = [
        dir.path().join("primary.d2s"),
        dir.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let queue = |peer: &mut Inbound<TcpStream>, message| {
        send(peer, message);
        catalogue_fence(peer);
    };
    let frame_marker = |byte| [0x26, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0, byte, 0];

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = primary_entry.map(i64::from);
        room.encounter = Some(PreparedEncounterSpec {
            actor_position: [88, 117],
            actor_health: NonZeroU32::new(4).unwrap(),
            initial_target_life_q8: NonZeroU16::new(if positive_life { 0x0280 } else { 0x0200 })
                .unwrap(),
            first_action_delay: NonZeroU64::new(if retires_primary {
                u64::from(RETIREMENT_ATTACK_DELAY)
            } else if positive_life {
                u64::from(ACTION_DELAY)
            } else {
                64
            })
            .unwrap(),
            action_period: NonZeroU64::new(if positive_life { 3 } else { 64 }).unwrap(),
            action_radius: 1,
            seed: 0,
        });
        let frame = NonZeroU64::new(u64::from(ACTION_DELAY)).unwrap();
        let (actor_step, actor_cue) = match scenario {
            PreparedActorScenario::Move => (
                Some(PreparedActorStepSpec {
                    frame,
                    destination: [89, 117],
                }),
                None,
            ),
            PreparedActorScenario::QueuedCue | PreparedActorScenario::CueViewportExit => (
                None,
                Some(PreparedActorCueSpec {
                    frame,
                    marker_hold_after_cue: NonZeroU64::new(u64::from(MARKER_HOLD_AFTER_CUE)),
                    skill: 0x1234,
                    level: 7,
                    marker_position: [95, 118],
                    marker_unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                    marker_class_id: 3,
                }),
            ),
            PreparedActorScenario::PrimaryFin | PreparedActorScenario::PositiveLife => (None, None),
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
                strike_damage: NonZeroU32::new(if queued_cue { 4 } else { 2 }).unwrap(),
                strike_radius: 1,
                strike_recovery: NonZeroU64::MIN,
            },
            actor_step,
            actor_cue,
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        let (egress_frames, observed_egress) = mpsc::channel();
        let (unlinks, unlinked) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: positive_life.then_some(PairFrameReport::Egress(egress_frames)),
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
                let actual = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
            };
            let admit = |name, unit, position, rooms: &[u16]| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                if frame.get() == 0 {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step();
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                catalogue_fence(&mut peer);
                let visible_at = step();
                (peer, visible_at)
            };
            let pong_both = |primary: &mut Inbound<TcpStream>,
                             secondary: &mut Inbound<TcpStream>| {
                for peer in [&mut *primary, &mut *secondary] {
                    queue(
                        peer,
                        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                    );
                }
                let at = step();
                let mut pong = [0; 33];
                pong[0] = 0x8f;
                for peer in [primary, secondary] {
                    assert_eq!(receive_frame(peer), pong);
                }
                at
            };
            let send_frame_marker = |primary: &mut Inbound<TcpStream>, byte| {
                queue(
                    primary,
                    ClientMessage::OverheadMessage(c2s::OverheadMessage {
                        chat_type: 0,
                        language: 0,
                        message: vec![byte],
                        target: Vec::new(),
                        extra: Vec::new(),
                    }),
                );
            };
            let mark_frame =
                |primary: &mut Inbound<TcpStream>, secondary: &mut Inbound<TcpStream>, byte| {
                    send_frame_marker(primary, byte);
                    let at = step();
                    // Overhead follows room and actor replies in this frame.
                    for peer in [primary, secondary] {
                        assert_eq!(receive_frame(peer), frame_marker(byte));
                    }
                    at
                };
            let walk = |peer: &mut Inbound<TcpStream>, position| {
                queue(peer, walk_to(position));
                let at = step();
                let (mover, observed, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(mover.identity, SECONDARY_CHARACTER);
                assert_eq!(
                    (
                        observed,
                        motion.unit_id,
                        motion.position,
                        motion.destination
                    ),
                    (at, 2, position, None)
                );
                at
            };

            let (mut primary, armed_at) = admit(NAME, 1, primary_entry, &[17, 18]);
            assert_eq!(receive_frame(&mut primary), INITIAL_ASSIGN);
            if positive_life {
                assert_eq!(receive_frame(&mut primary), [0x1e, 6, 0x80, 2]);
            } else {
                assert_eq!(
                    receive(&mut primary),
                    ServerMessage::StatWord(s2c::StatWord {
                        stat: OWNER_LIFE_STAT,
                        value: 0x0200,
                    })
                );
            }
            let (mut secondary, _) = admit(PEER_NAME, 2, secondary_entry, &[17, 18, 19]);
            expect_peer_assignment(&mut primary, 2, PEER_NAME, secondary_entry);
            expect_peer_assignment(&mut secondary, 1, NAME, primary_entry);
            assert_eq!(receive_frame(&mut secondary), INITIAL_ASSIGN);
            if queued_cue {
                assert_eq!(receive_frame(&mut secondary), MARKER_ASSIGN);
            }

            if positive_life {
                const PRIMARY_CONNECTION: ConnectionId = ConnectionId(1);
                const SECONDARY_CONNECTION: ConnectionId = ConnectionId(2);
                // Both peers know the actor before the first due frame.
                assert_eq!(frame.get(), armed_at + 2);
                for setup_frame in 1..=frame.get() {
                    let (at, _) = observed_egress.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(at, setup_frame);
                }
                // The observer checks exact accepted-frame placement, including quiet
                // frames. The sockets independently check the actual writer order.
                for age in 3..=14 {
                    let accepted = step();
                    assert_eq!(accepted, armed_at + age);
                    let expected = match age {
                        6 => vec![(PRIMARY_CONNECTION, vec![0x1e, 6, 0x80, 1])],
                        9 => vec![(PRIMARY_CONNECTION, vec![0x1d, 6, 0x80])],
                        12 => vec![
                            (PRIMARY_CONNECTION, vec![0x1d, 6, 0]),
                            (PRIMARY_CONNECTION, WITHDRAW.to_vec()),
                            (SECONDARY_CONNECTION, WITHDRAW.to_vec()),
                        ],
                        _ => Vec::new(),
                    };
                    assert_eq!(
                        observed_egress.recv_timeout(TIMEOUT).unwrap(),
                        (accepted, expected.clone())
                    );
                    for (to, bytes) in expected {
                        let socket = if to == PRIMARY_CONNECTION {
                            &mut primary
                        } else {
                            &mut secondary
                        };
                        assert_eq!(receive_frame(socket), bytes);
                    }
                }
                assert_eq!(pong_both(&mut primary, &mut secondary), armed_at + 15);
                stop.request_stop();
                server.join().unwrap().unwrap();
                return;
            }

            if retires_primary {
                // Both writer jobs are complete before the primary half-closes.
                catalogue_fence(&mut primary);
                catalogue_fence(&mut secondary);
                primary.get_mut().shutdown(Shutdown::Write).unwrap();

                // The worker has no public FIN receipt. Drive bounded accepted
                // frames and check the actual save/unlink before the scheduled attack.
                let attack_due = armed_at + RETIREMENT_ATTACK_DELAY;
                let deadline = Instant::now() + TIMEOUT;
                let (original, position) = loop {
                    if let Ok(saved) = retired.try_recv() {
                        break saved;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "primary did not retire after FIN"
                    );
                    assert!(
                        frame.get() + 1 < attack_due,
                        "FIN reached the attack deadline"
                    );
                    step();
                };
                assert_eq!(
                    (original.identity, position),
                    (PRIMARY_CHARACTER, primary_entry)
                );
                assert_eq!(unlinked.recv_timeout(TIMEOUT).unwrap(), original);
                assert!(frame.get() < attack_due);
                assert_eq!(primary.read(&mut [0]).unwrap(), 0);

                // The ready secondary knew both units. World visibility is
                // reconciled before the authored actor's withdrawal.
                assert_eq!(receive_frame(&mut secondary), [0x0a, 0, 1, 0, 0, 0]);
                assert_eq!(receive_frame(&mut secondary), WITHDRAW);

                while frame.get() <= attack_due {
                    step();
                }
                queue(
                    &mut secondary,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                assert_eq!(step(), attack_due + 2);
                assert_eq!(
                    receive(&mut secondary),
                    ServerMessage::Motion(ServerMotion::Pong { module: 0 })
                );

                let (mut replacement, ready_at) = admit(NAME, 1, primary_entry, &[17, 18]);
                expect_peer_assignment(&mut secondary, 1, NAME, primary_entry);
                expect_peer_assignment(&mut replacement, 2, PEER_NAME, secondary_entry);
                assert_eq!(pong_both(&mut replacement, &mut secondary), ready_at + 1);
                stop.request_stop();
                server.join().unwrap().unwrap();
                let (replacement, stored_at) = retired
                    .try_iter()
                    .find(|(peer, _)| peer.identity == PRIMARY_CHARACTER)
                    .expect("replacement owner was not saved");
                assert_ne!(replacement.connection, original.connection);
                assert_eq!(stored_at, primary_entry);
                return;
            }

            let due = armed_at + ACTION_DELAY;
            while frame.get() < due - 2 {
                step();
            }
            assert_eq!(mark_frame(&mut primary, &mut secondary, b'f'), due - 1);

            // The authored action runs on a frame with no client input.
            assert_eq!(step(), due);
            if queued_cue {
                assert_eq!(receive_frame(&mut primary), CUE_AT_POINT);
                assert_eq!(receive_frame(&mut secondary), CUE_ON_UNIT);
            } else {
                assert_eq!(receive_frame(&mut primary), NPC_MOVE);
                assert_eq!(receive_frame(&mut secondary), NPC_MOVE);
            }
            if !exits_at_expiry {
                assert_eq!(pong_both(&mut primary, &mut secondary), due + 1);
            }

            if exits_at_expiry {
                const END: [u16; 2] = [89, 119];
                const REENTRY: [u16; 2] = [90, 119];
                let walk_frame = |primary: &mut Inbound<TcpStream>,
                                  position: [u16; 2],
                                  destination,
                                  quiet,
                                  room_x| {
                    let at = step();
                    let (mover, observed, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!((mover.identity, observed), (SECONDARY_CHARACTER, at));
                    assert_eq!(
                        motion,
                        WalkObservation {
                            unit_id: 2,
                            room: RoomIdentity {
                                area: 1,
                                tile: [room_x, 23]
                            },
                            position,
                            destination,
                            quiet,
                        }
                    );
                    let [x, y] = position;
                    let mut expected = [0; 22];
                    expected[..9].copy_from_slice(&[0x16, 22, 0, 1, 0, 2, 0, 0, 0]);
                    expected[9..11].copy_from_slice(&x.to_le_bytes());
                    expected[11..13].copy_from_slice(&y.to_le_bytes());
                    assert_eq!(receive_frame(primary), expected);
                    at
                };

                queue(&mut secondary, walk_to(END));
                assert_eq!(
                    walk_frame(&mut primary, [91, 119], Some(END), false, 18),
                    due + 1
                );
                // The ordinary footer follows actor output and fences any early removal.
                send_frame_marker(&mut primary, b'g');
                assert_eq!(
                    walk_frame(&mut primary, REENTRY, Some(END), true, 18),
                    due + 2
                );
                for peer in [&mut primary, &mut secondary] {
                    assert_eq!(receive_frame(peer), frame_marker(b'g'));
                }

                // Wait for the worker's write receipt while the frame is parked.
                catalogue_fence(&mut secondary);

                // Both sockets stay idle as the retained route exits the marker's
                // viewport on its authored expiry frame.
                let marker_due = due + MARKER_HOLD_AFTER_CUE;
                assert_eq!(walk_frame(&mut primary, END, None, true, 17), marker_due);
                assert_eq!(receive_frame(&mut secondary), MARKER_WITHDRAW);
                expect_room_visibility(&mut secondary, [19, 23], false);
                assert_eq!(step(), marker_due + 1);
                assert_eq!(
                    mark_frame(&mut primary, &mut secondary, b'h'),
                    marker_due + 2
                );

                // Reveal the marker's room again with the same ready viewer.
                queue(&mut secondary, walk_to(REENTRY));
                assert_eq!(
                    walk_frame(&mut primary, REENTRY, None, false, 18),
                    marker_due + 3
                );
                expect_room_visibility(&mut secondary, [19, 23], true);
                assert_eq!(
                    mark_frame(&mut primary, &mut secondary, b'i'),
                    marker_due + 4
                );
            } else if queued_cue {
                // Pong precedes actor output on its frame. Fence that frame's egress too.
                assert_eq!(mark_frame(&mut primary, &mut secondary, b'g'), due + 2);

                // Neither client sends anything on the retirement or following frame.
                let marker_due = due + MARKER_HOLD_AFTER_CUE;
                assert_eq!(step(), marker_due);
                assert_eq!(receive_frame(&mut secondary), MARKER_WITHDRAW);
                assert_eq!(step(), marker_due + 1);
                // A later ordinary output rules out an earlier removal for the
                // unknown viewer or a duplicate for the known viewer.
                assert_eq!(
                    mark_frame(&mut primary, &mut secondary, b'h'),
                    marker_due + 2
                );

                // Break the old viewer's stream while the clock is parked.
                // A 0x15 whose signed trailing length (0x80) wraps the frame end above 0x204 bans.
                secondary.write_all(&[0x15, 1, 0, b'a', 0, 0, 0x80]).unwrap();
                let (old_viewer, position) = retired.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(
                    (old_viewer.identity, position),
                    (SECONDARY_CHARACTER, SECONDARY_ENTRY)
                );
                assert_eq!(unlinked.recv_timeout(TIMEOUT).unwrap(), old_viewer);
                assert!(observed.try_recv().is_err());
                match secondary.read(&mut [0]) {
                    Ok(0) => {}
                    Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
                    outcome => panic!("unexpected decoder-error terminal output: {outcome:?}"),
                }

                // The replacement can see both configured rooms. Its first ready
                // stream has the live caster and retained text, with no marker.
                let (mut replacement, ready_at) =
                    admit(PEER_NAME, 2, SECONDARY_ENTRY, &[17, 18, 19]);
                assert_eq!(ready_at, marker_due + 4);
                expect_peer_removal(&mut primary, 2);
                expect_peer_assignment(&mut primary, 2, PEER_NAME, SECONDARY_ENTRY);
                expect_peer_assignment(&mut replacement, 1, NAME, PRIMARY_ENTRY);
                assert_eq!(receive_frame(&mut replacement), INITIAL_ASSIGN);
                assert_eq!(receive_frame(&mut replacement), frame_marker(b'h'));
                assert_eq!(pong_both(&mut primary, &mut replacement), ready_at + 1);
                secondary = replacement;
            } else {
                assert_eq!(walk(&mut secondary, OUT_OF_VIEW), due + 2);
                expect_peer_removal(&mut primary, 2);
                expect_room_visibility(&mut secondary, [20, 23], true);
                expect_peer_removal(&mut secondary, 1);
                assert_eq!(receive_frame(&mut secondary), WITHDRAW);
                expect_room_visibility(&mut secondary, [17, 23], false);

                // Primary lands a nonlethal strike before the returning viewer's
                // assignment on this same accepted frame. Half of full life is 64.
                primary.write_all(&STRIKE).unwrap();
                catalogue_fence(&mut primary);
                assert_eq!(walk(&mut secondary, SECONDARY_ENTRY), due + 3);
                expect_peer_assignment(&mut primary, 2, PEER_NAME, SECONDARY_ENTRY);
                assert_eq!(receive_frame(&mut primary), LIVE_HIT);
                expect_room_visibility(&mut secondary, [17, 23], true);
                expect_peer_assignment(&mut secondary, 1, NAME, PRIMARY_ENTRY);
                assert_eq!(receive_frame(&mut secondary), WOUNDED_ASSIGN);
                expect_room_visibility(&mut secondary, [20, 23], false);
                assert_eq!(receive_frame(&mut secondary), frame_marker(b'f'));
                assert_eq!(pong_both(&mut primary, &mut secondary), due + 4);

                // Defeat the actor at its committed position and leave the visual in view.
                primary.write_all(&STRIKE).unwrap();
                catalogue_fence(&mut primary);
                assert_eq!(step(), due + 5);
                let defeat = [0x69, 37, 0, 0, 0, 9, 89, 0, 117, 0, 40, 0];
                assert_eq!(receive_frame(&mut primary), defeat);
                assert_eq!(receive_frame(&mut secondary), defeat);
                assert_eq!(mark_frame(&mut primary, &mut secondary, b'd'), due + 6);

                // On a later frame, viewport loss withdraws the retained actor before the hide.
                assert_eq!(walk(&mut secondary, OUT_OF_VIEW), due + 7);
                assert_eq!(receive_frame(&mut primary), [0x0a, 0, 2, 0, 0, 0]);
                expect_room_visibility(&mut secondary, [20, 23], true);
                assert_eq!(receive_frame(&mut secondary), [0x0a, 0, 1, 0, 0, 0]);
                assert_eq!(receive_frame(&mut secondary), WITHDRAW);
                expect_room_visibility(&mut secondary, [17, 23], false);

                assert_eq!(walk(&mut secondary, SECONDARY_ENTRY), due + 8);
                expect_peer_assignment(&mut primary, 2, PEER_NAME, SECONDARY_ENTRY);
                expect_room_visibility(&mut secondary, [17, 23], true);
                expect_peer_assignment(&mut secondary, 1, NAME, PRIMARY_ENTRY);
                expect_room_visibility(&mut secondary, [20, 23], false);
                assert_eq!(receive_frame(&mut secondary), frame_marker(b'd'));
                // The observer receives no new corpse assignment, defeat or withdrawal.
                assert_eq!(mark_frame(&mut primary, &mut secondary, b'e'), due + 9);
            }

            stop.request_stop();
            server.join().unwrap().unwrap();
            drop(secondary);
        });
        assert_eq!(paired_positions(&app), [None, None]);
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}

#[test]
fn prepared_pair_latch_opens_for_movement_and_completes_quietly() {
    const PRIMARY_ENTRY: [u16; 2] = [87, 117];
    const SECONDARY_ENTRY: [u16; 2] = [94, 118];
    const SECONDARY_HIDDEN: [u16; 2] = [95, 118];
    const LATCH_POSITION: [u16; 2] = [88, 117];
    const OPEN_AFTER: u32 = 6;
    const ANIMATION_FRAMES: u32 = 2;
    const NEUTRAL: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 0, 0,
    ];
    const OPERATING: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 1, 0, 0, 0];
    const OPENED: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 2, 0,
    ];
    const WITHDRAW: [u8; 6] = [0x0a, 2, 0x44, 0x33, 0x22, 0x11];
    const FRAME_MARKER: [u8; 13] = [0x26, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0, b'f', 0];
    const PLAYER_STEP: [u8; 22] = [
        0x16, 22, 0, 1, 0, 1, 0, 0, 0, 88, 0, 117, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    let dir = authored_partition_archives([4, 1]);
    let paths = [
        dir.path().join("primary.d2s"),
        dir.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let walk_to_latch = walk_to(LATCH_POSITION);
    assert_eq!(walk_to_latch.encode(), [0x01, 88, 0, 117, 0]);
    let queue = |peer: &mut Inbound<TcpStream>, message| {
        send(peer, message);
        catalogue_fence(peer);
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = PRIMARY_ENTRY.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_prepared(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECONDARY_ENTRY.map(i64::from),
            Some(&partition),
            None,
            Some(PreparedRoomLatchSpec {
                position: LATCH_POSITION,
                unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                class_id: 0x1234,
                open_after: NonZeroU64::new(u64::from(OPEN_AFTER)).unwrap(),
                animation_frames: u64::from(ANIMATION_FRAMES),
            }),
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, _retired) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
                    unlinks: None,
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
                let actual = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
            };
            let admit = |name, unit, position, rooms: &[u16]| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                if frame.get() == 0 {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step();
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                catalogue_fence(&mut peer);
                (peer, step())
            };
            let expect_walk = |at, identity: PeerIdentity, position, tile_x| {
                let (mover, observed, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                assert_eq!((observed, mover.identity), (at, identity));
                assert_eq!(
                    motion,
                    WalkObservation {
                        unit_id: u32::from(identity.0),
                        room: RoomIdentity {
                            area: 1,
                            tile: [tile_x, 23]
                        },
                        position,
                        destination: None,
                        quiet: false,
                    }
                );
                mover
            };

            let (mut primary, armed_at) = admit(NAME, 1, PRIMARY_ENTRY, &[17, 18]);
            assert_eq!(receive_frame(&mut primary), NEUTRAL);
            let (mut secondary, _) = admit(PEER_NAME, 2, SECONDARY_ENTRY, &[17, 18, 19]);
            expect_peer_assignment(&mut primary, 2, PEER_NAME, SECONDARY_ENTRY);
            expect_peer_assignment(&mut secondary, 1, NAME, PRIMARY_ENTRY);
            assert_eq!(receive_frame(&mut secondary), NEUTRAL);

            let opening = armed_at + OPEN_AFTER;
            while frame.get() < opening - 2 {
                step();
            }
            send(&mut primary, walk_to_latch.clone());
            queue(
                &mut primary,
                ClientMessage::OverheadMessage(c2s::OverheadMessage {
                    chat_type: 0,
                    language: 0,
                    message: vec![b'f'],
                    target: Vec::new(),
                    extra: Vec::new(),
                }),
            );
            assert_eq!(step(), opening - 1);
            let owner = expect_walk(opening - 1, PRIMARY_CHARACTER, PRIMARY_ENTRY, 17);
            // These writer replies follow any movement or latch output on this frame.
            assert_eq!(receive_frame(&mut primary), FRAME_MARKER);
            assert_eq!(receive_frame(&mut secondary), FRAME_MARKER);

            queue(&mut primary, walk_to_latch.clone());
            assert_eq!(step(), opening);
            assert_eq!(
                expect_walk(opening, PRIMARY_CHARACTER, LATCH_POSITION, 17),
                owner
            );
            assert_eq!(receive_frame(&mut primary), OPERATING);
            assert_eq!(receive_frame(&mut secondary), PLAYER_STEP);
            assert_eq!(receive_frame(&mut secondary), OPERATING);

            queue(&mut secondary, walk_to(SECONDARY_HIDDEN));
            assert_eq!(step(), opening + 1);
            let observer = expect_walk(opening + 1, SECONDARY_CHARACTER, SECONDARY_HIDDEN, 19);
            expect_peer_removal(&mut primary, 2);
            expect_room_visibility(&mut secondary, [20, 23], true);
            expect_peer_removal(&mut secondary, 1);
            assert_eq!(receive_frame(&mut secondary), WITHDRAW);
            expect_room_visibility(&mut secondary, [17, 23], false);

            let completed = opening + 1 + ANIMATION_FRAMES;
            assert_eq!(step(), completed - 1);
            assert_eq!(step(), completed);
            queue(&mut secondary, walk_to(SECONDARY_ENTRY));
            let returned = completed + 1;
            assert_eq!(step(), returned);
            assert_eq!(
                expect_walk(returned, SECONDARY_CHARACTER, SECONDARY_ENTRY, 18),
                observer
            );
            // The primary's next ordered observation also fences the quiet completion.
            expect_peer_assignment(&mut primary, 2, PEER_NAME, SECONDARY_ENTRY);
            expect_room_visibility(&mut secondary, [17, 23], true);
            expect_peer_assignment(&mut secondary, 1, NAME, LATCH_POSITION);
            assert_eq!(receive_frame(&mut secondary), OPENED);
            expect_room_visibility(&mut secondary, [20, 23], false);
            assert_eq!(receive_frame(&mut secondary), FRAME_MARKER);

            for peer in [&mut primary, &mut secondary] {
                queue(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
            }
            assert_eq!(step(), returned + 1);
            let mut pong = [0; 33];
            pong[0] = 0x8f;
            for peer in [&mut primary, &mut secondary] {
                assert_eq!(receive_frame(peer), pong);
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

#[test]
fn prepared_pair_latch_blocks_or_allows_one_due_actor_step() {
    const PRIMARY: Peer = Peer {
        identity: PRIMARY_CHARACTER,
        connection: ConnectionId(41),
    };
    const SECONDARY: Peer = Peer {
        identity: SECONDARY_CHARACTER,
        connection: ConnectionId(42),
    };
    const ORIGIN: u32 = 10;
    const LATCH_POSITION: [u16; 2] = [89, 117];
    const ACTOR_INITIAL: [u8; 14] = [0xac, 37, 0, 0, 0, 2, 0, 88, 0, 117, 0, 128, 14, 1];
    const ACTOR_MOVED: [u8; 14] = [0xac, 37, 0, 0, 0, 2, 0, 89, 0, 117, 0, 128, 14, 1];
    const NPC_MOVE: [u8; 16] = [0x67, 37, 0, 0, 0, 1, 89, 0, 117, 0, 1, 0, 7, 75, 0, 5];
    const NEUTRAL: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 89, 0, 117, 0, 0, 0,
    ];
    const OPERATING: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 1, 0, 0, 0];
    const OPERATING_ASSIGN: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 89, 0, 117, 0, 1, 0,
    ];

    let dir = authored_partition_archives([4, 1]);
    let primary_path = dir.path().join("primary.d2s");
    let secondary_path = dir.path().join("secondary.d2s");
    fs::write(&primary_path, save()).unwrap();
    fs::write(&secondary_path, saved_character(PEER_NAME)).unwrap();
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let advance = |app: &mut PairedCharacterAdmission, frame, ready: &[Peer]| {
        app.frame_started(frame, &mut ready.iter().copied());
        assert!(app.advance(frame, &[]).unwrap().is_empty());
        for &peer in ready {
            assert!(app.owner_ready_for_load_complete(peer));
            app.advance_bound_ready_owner(peer, frame, &[]);
        }
        app.observe_ready_peers(frame, &mut ready.iter().copied())
            .into_iter()
            .map(|reply| (reply.to, reply.message.encode()))
            .collect::<Vec<_>>()
    };

    for (open_after, opens_on_actor_step) in [(2, false), (1, true)] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = [87, 117];
        room.encounter = Some(PreparedEncounterSpec {
            actor_position: [88, 117],
            actor_health: NonZeroU32::new(4).unwrap(),
            initial_target_life_q8: NonZeroU16::new(0x0200).unwrap(),
            first_action_delay: NonZeroU64::new(64).unwrap(),
            action_period: NonZeroU64::new(64).unwrap(),
            action_radius: 1,
            seed: 0,
        });
        let (_, mut app) = PairedCharacterAdmission::open_prepared(
            [&primary_path, &secondary_path],
            HASH,
            TOKEN,
            &mut archives,
            room,
            [94, 118],
            Some(&partition),
            Some(PreparedPairedEncounter::OwnerBound {
                target: PreparedEncounterTargetSpec {
                    unit_id: NonZeroU32::new(37).unwrap(),
                    class_id: 2,
                    strike_damage: NonZeroU32::new(4).unwrap(),
                    strike_radius: 1,
                    strike_recovery: NonZeroU64::MIN,
                },
                actor_step: Some(PreparedActorStepSpec {
                    frame: NonZeroU64::MIN,
                    destination: LATCH_POSITION.map(i32::from),
                }),
                actor_cue: None,
            }),
            Some(PreparedRoomLatchSpec {
                position: LATCH_POSITION,
                unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                class_id: 0x1234,
                open_after: NonZeroU64::new(open_after).unwrap(),
                animation_frames: 2,
            }),
        )
        .unwrap();
        assert!(matches!(
            app.load(PRIMARY).unwrap(),
            ApplicationLoad::ReadyGrouped(_)
        ));
        assert_eq!(
            advance(&mut app, ORIGIN, &[PRIMARY]),
            [
                (PRIMARY.connection, ACTOR_INITIAL.to_vec()),
                (PRIMARY.connection, vec![0x1e, 6, 0, 2]),
                (PRIMARY.connection, NEUTRAL.to_vec()),
            ]
        );
        let actor_due = advance(&mut app, ORIGIN + 1, &[PRIMARY]);
        let next = advance(&mut app, ORIGIN + 2, &[PRIMARY]);
        let expected_position = if opens_on_actor_step {
            assert_eq!(
                actor_due,
                [
                    (PRIMARY.connection, NPC_MOVE.to_vec()),
                    (PRIMARY.connection, OPERATING.to_vec())
                ]
            );
            assert!(next.is_empty());
            ACTOR_MOVED
        } else {
            assert!(actor_due.is_empty());
            assert_eq!(next, [(PRIMARY.connection, OPERATING.to_vec())]);
            ACTOR_INITIAL
        };

        // A newly ready viewer obtains the committed actor position in its assignment.
        assert!(matches!(
            app.load(SECONDARY).unwrap(),
            ApplicationLoad::ReadyGrouped(_)
        ));
        let ready = [PRIMARY, SECONDARY];
        let replies = advance(&mut app, ORIGIN + 3, &ready);
        assert_eq!(
            replies
                .iter()
                .map(|(to, wire)| (*to, wire[0]))
                .collect::<Vec<_>>(),
            [
                (PRIMARY.connection, 0x59),
                (SECONDARY.connection, 0x59),
                (SECONDARY.connection, 0xac),
                (SECONDARY.connection, 0x51),
            ]
        );
        assert_eq!(replies[2].1, expected_position);
        assert_eq!(replies[3].1, OPERATING_ASSIGN);
        assert!(advance(&mut app, ORIGIN + 4, &ready).is_empty());
    }
}

#[test]
fn prepared_pair_patrol_waits_for_the_latch_on_idle_raw_and_huffman_sockets() {
    const PRIMARY_ENTRY: [u16; 2] = [87, 117];
    const SECONDARY_ENTRY: [u16; 2] = [94, 118];
    const ASSIGN: [u8; 14] = [0xac, 37, 0, 0, 0, 2, 0, 88, 0, 117, 0, 128, 14, 1];
    const MOVE: [u8; 16] = [0x67, 37, 0, 0, 0, 1, 89, 0, 117, 0, 1, 0, 7, 75, 0, 5];
    const NEUTRAL: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 89, 0, 117, 0, 0, 0,
    ];
    const OPERATING: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 1, 0, 0, 0];
    const PRIMARY: ConnectionId = ConnectionId(1);
    const SECONDARY: ConnectionId = ConnectionId(2);

    let data = authored_partition_archives([4, 1]);
    let paths = [
        data.path().join("primary.d2s"),
        data.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);

    for (compression, with_latch) in [
        (Compression::Raw, true),
        (Compression::Raw, false),
        (Compression::Huffman, true),
        (Compression::Huffman, false),
    ] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = PRIMARY_ENTRY.map(i64::from);
        room.encounter = Some(PreparedEncounterSpec {
            actor_position: [88, 117],
            actor_health: NonZeroU32::new(4).unwrap(),
            initial_target_life_q8: NonZeroU16::new(512).unwrap(),
            first_action_delay: NonZeroU64::new(64).unwrap(),
            action_period: NonZeroU64::new(64).unwrap(),
            action_radius: 1,
            seed: 0,
        });
        let (authorized, mut app) = PairedCharacterAdmission::open_prepared(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECONDARY_ENTRY.map(i64::from),
            Some(&partition),
            Some(PreparedPairedEncounter::OwnerBoundPatrol {
                target: PreparedEncounterTargetSpec {
                    unit_id: NonZeroU32::new(37).unwrap(),
                    class_id: 2,
                    strike_damage: NonZeroU32::new(4).unwrap(),
                    strike_radius: 1,
                    strike_recovery: NonZeroU64::MIN,
                },
                patrol: PreparedActorPatrolSpec {
                    first_delay: NonZeroU64::MIN,
                    period: NonZeroU64::MIN,
                    seed: 12_884_901_889,
                },
                actor_cue: None,
            }),
            with_latch.then_some(PreparedRoomLatchSpec {
                position: [89, 117],
                unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                class_id: 0x1234,
                open_after: NonZeroU64::new(2).unwrap(),
                animation_frames: 2,
            }),
        )
        .unwrap();

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, _retired) = mpsc::channel();
        let (steps, _walks) = mpsc::channel();
        let (egress, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: None,
                    state_frames: Some(PairFrameReport::Egress(egress)),
                    unlinks: None,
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

            let stage_peer = |name, unit, position, rooms: &[u16]| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                catalogue_fence(&mut peer);
                peer
            };
            let mut primary = stage_peer(NAME, 1, PRIMARY_ENTRY, &[17, 18]);
            let mut secondary = stage_peer(PEER_NAME, 2, SECONDARY_ENTRY, &[17, 18, 19]);
            let samples = clock_samples.load(Ordering::Acquire) + 3;
            let deadline = Instant::now() + TIMEOUT;
            while clock_samples.load(Ordering::Acquire) < samples {
                assert!(Instant::now() < deadline, "host did not sample its clock");
                thread::yield_now();
            }

            let step = |label| {
                elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                let (frame, replies) = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(frame, label, "{compression:?}, latch={with_latch}");
                replies
            };
            assert!(step(1).is_empty());
            for peer in [&mut primary, &mut secondary] {
                assert_eq!(receive_frame(peer), [0x04]);
                catalogue_fence(peer);
            }
            // Both writer receipts are fenced before the first ready observation.
            // Label 2 is the real host origin for both the actor and the latch.
            step(2);
            expect_peer_assignment(&mut primary, 2, PEER_NAME, SECONDARY_ENTRY);
            assert_eq!(receive_frame(&mut primary), ASSIGN);
            assert_eq!(receive_frame(&mut primary), [0x1e, 6, 0, 2]);
            expect_peer_assignment(&mut secondary, 1, NAME, PRIMARY_ENTRY);
            assert_eq!(receive_frame(&mut secondary), ASSIGN);
            if with_latch {
                for peer in [&mut primary, &mut secondary] {
                    assert_eq!(receive_frame(peer), NEUTRAL);
                }
            }

            // No client sends anything on either due frame. The first two Seed
            // draws both select +X. Without the latch, the second crosses the
            // authored room boundary at x=90 and is blocked there.
            let expected_move = [(PRIMARY, MOVE.to_vec()), (SECONDARY, MOVE.to_vec())];
            let first = step(3);
            if with_latch {
                assert!(first.is_empty());
                assert_eq!(
                    step(4),
                    [
                        (PRIMARY, MOVE.to_vec()),
                        (PRIMARY, OPERATING.to_vec()),
                        (SECONDARY, MOVE.to_vec()),
                        (SECONDARY, OPERATING.to_vec()),
                    ]
                );
            } else {
                assert_eq!(first, expected_move);
                assert!(step(4).is_empty());
            }
            for peer in [&mut primary, &mut secondary] {
                assert_eq!(receive_frame(peer), MOVE);
                if with_latch {
                    assert_eq!(receive_frame(peer), OPERATING);
                }
                // The next response also detects extra socket records from the due frames.
                catalogue_fence(peer);
                assert_eq!(peer.dropped_frames(), 0);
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

struct PausedOwnerStatusObserver<'a> {
    application: &'a mut CharacterAdmission,
    observed: mpsc::Sender<(u64, usize, Vec<u8>)>,
    resume: mpsc::Receiver<()>,
    first_ready: Option<u64>,
    pause_through: u64,
}

impl Application for PausedOwnerStatusObserver<'_> {
    fn game_flags(&self) -> s2c::GameFlags {
        self.application.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.first_ready = None;
        self.application.load()
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        self.application.owner_ready_for_load_complete()
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        self.application.advance(frame, commands)
    }

    fn advance_ready_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        let output = self.application.advance_ready_owner(frame, commands)?;
        let first = *self.first_ready.get_or_insert(frame);
        if frame - first <= self.pause_through {
            let bytes = output.iter().flat_map(ServerMessage::encode).collect();
            self.observed
                .send((frame, commands.len(), bytes))
                .map_err(io::Error::other)?;
            self.resume
                .recv_timeout(PAUSE_TIMEOUT)
                .map_err(io::Error::other)?;
        }
        Ok(output)
    }

    fn queue_active_pongs(&self) -> bool {
        self.application.queue_active_pongs()
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.application.leave_precedes_pending_hotkeys()
    }

    fn save(&mut self) -> io::Result<()> {
        self.application.save()
    }
}

fn prepared_idle_status_data_and_save() -> (tempfile::TempDir, Vec<u8>) {
    use d2_save::save_sections::CharStat;

    const NEUTRAL_STATS: &[u8] = b"ID\tStat\tSave Bits\tCSvBits\tCSvParam\tCSvSigned\tValShift\tSend Bits\tSend Param Bits\tSigned\top\tfMin\tfCallback\n\
        6\thitpoints\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        7\tmaxhp\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        8\tmana\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        9\tmaxmana\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        10\tstamina\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        11\tmaxstamina\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        172\talignment\t0\t0\t0\t0\t0\t2\t0\t0\t0\t0\t0\n";

    let data = authored_character_archives();
    add_authored_selection_tables(data.path(), Some(NEUTRAL_STATS));
    let mut baseline = save();
    // Load each maximum before its current stat. Saved stamina 2 differs from effective 29.
    let stats = [(7, 8), (9, 20), (11, 29), (6, 7), (8, 17), (10, 2)].map(|(id, whole)| CharStat {
        id,
        param: 0,
        value: whole << 8,
    });
    let encoded = encode_stats(&stats, |id| (6..=11).contains(&id).then_some((21, 0))).unwrap();
    let empty_stats_end = STATS_OFFSET + 4;
    assert_eq!(&baseline[STATS_OFFSET..empty_stats_end], b"gf\xff\x01");
    baseline.splice(STATS_OFFSET..empty_stats_end, encoded);
    let len = u32::try_from(baseline.len()).unwrap();
    baseline[8..12].copy_from_slice(&len.to_le_bytes());
    update_checksum(&mut baseline);
    (data, baseline)
}

#[test]
fn prepared_owner_idle_status_fires_once_at_the_quiet_accepted_deadline() {
    const DELAY: u64 = 3;
    const STATUS: [u8; 9] = [0x96, 29, 0x80, 0x31, 0x80, 0x48, 0, 0, 0];

    let (data, baseline) = prepared_idle_status_data_and_save();
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("character.d2s");
    fs::write(&source, &baseline).unwrap();

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let (ticket, mut app) = CharacterAdmission::open_with_prepared_idle_status(
            &source,
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
            NonZeroU64::new(DELAY).unwrap(),
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let (reports, observed) = mpsc::channel();
        let (step, resume) = mpsc::channel();
        thread::scope(|scope| {
            let application = &mut app;
            let stop = &stop;
            let server = scope.spawn(move || {
                host::serve_with_stop(
                    listener,
                    compression,
                    &ticket,
                    &mut PausedOwnerStatusObserver {
                        application,
                        observed: reports,
                        resume,
                        first_ready: None,
                        pause_through: DELAY + 2,
                    },
                    NonZeroUsize::new(2),
                    stop,
                )
            });

            for _ in 0..2 {
                let (mut peer, _) = begin_hosted_owner(
                    address,
                    compression,
                    Some(COMPLETE_ROOM),
                    Some(AUTHORED_ACT),
                );
                // This callback follows the written LoadComplete and gates the next frame.
                let (first, commands, output) = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(commands, 0);
                assert!(output.is_empty());
                let expect_frame = |frame, bytes: &[u8]| {
                    let (actual, commands, output) = observed.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!((actual, commands), (frame, 0));
                    assert_eq!(output, bytes);
                };
                let due = first + DELAY;
                for frame in first + 1..due {
                    step.send(()).unwrap();
                    expect_frame(frame, &[]);
                }
                step.send(()).unwrap();
                expect_frame(due, &STATUS);
                step.send(()).unwrap();
                let before_status = peer.frames();
                assert_eq!(receive_frame(&mut peer), STATUS);
                assert_eq!(
                    peer.frames() - before_status,
                    usize::from(compression == Compression::Huffman)
                );
                expect_frame(due + 1, &[]);
                step.send(()).unwrap();
                expect_frame(due + 2, &[]);

                send(
                    &mut peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                step.send(()).unwrap();
                let mut pong = [0; 33];
                pong[0] = 0x8f;
                assert_eq!(receive_frame(&mut peer), pong);
                leave_host(&mut peer);
                assert_eq!(fs::read(&source).unwrap(), baseline);
            }
            server.join().unwrap().unwrap();
            assert!(observed.try_recv().is_err());
        });
        assert_released(&app);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

#[test]
fn prepared_scalar_owner_overhead_clears_on_its_quiet_accepted_deadline() {
    check_prepared_scalar_overhead(ScalarOverheadScenario::LifetimeAndReplacement);
}

#[test]
fn prepared_scalar_idle_status_precedes_overhead_clear_on_the_same_quiet_frame() {
    check_prepared_scalar_overhead(ScalarOverheadScenario::IdleStatus);
}

enum ScalarOverheadScenario {
    LifetimeAndReplacement,
    IdleStatus,
}

fn check_prepared_scalar_overhead(scenario: ScalarOverheadScenario) {
    use crate::session::{self, SessionEnd};

    const LIFETIME_FROM_SHOW: u64 = 132;
    const OVERHEAD: [u8; 7] = [0x14, 0, 7, b'Q', 0, 0, 0];
    const SHOW: [u8; 13] = [0x26, 5, 7, 0, 1, 0, 0, 0, 0, 0, 0, b'Q', 0];
    const CLEAR: [u8; 6] = [0x76, 0, 1, 0, 0, 0];
    const STATUS: [u8; 9] = [0x96, 29, 0x80, 0x31, 0x80, 0x48, 0, 0, 0];

    let with_status = matches!(scenario, ScalarOverheadScenario::IdleStatus);
    let (data, baseline) = if with_status {
        prepared_idle_status_data_and_save()
    } else {
        (authored_character_archives(), save())
    };
    let source = data.path().join("character.d2s");
    let admissions: &[bool] = if with_status {
        &[false]
    } else {
        &[false, true, false]
    };
    let expiry_packets: &[&[u8]] = if with_status {
        &[&STATUS, &CLEAR]
    } else {
        &[&CLEAR]
    };
    let expiry_wire = expiry_packets.concat();
    fs::write(&source, &baseline).unwrap();

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let room = COMPLETE_ROOM.spec(Some(AUTHORED_ACT));
        let (ticket, mut app) = if with_status {
            // The status timer starts one accepted frame before the caption.
            CharacterAdmission::open_with_prepared_idle_status(
                &source,
                HASH,
                TOKEN,
                &mut archives,
                room,
                NonZeroU64::new(LIFETIME_FROM_SHOW + 1).unwrap(),
            )
        } else {
            CharacterAdmission::open_with_prepared_room(
                &source,
                None,
                HASH,
                TOKEN,
                &mut archives,
                room,
            )
        }
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (inspections, inspection) = mpsc::channel();
        let (reports, observed) = mpsc::channel();
        let (step, resume) = mpsc::channel();

        thread::scope(|scope| {
            let application = &mut app;
            let server = scope.spawn(move || {
                let mut observer = PausedOwnerStatusObserver {
                    application,
                    observed: reports,
                    resume,
                    first_ready: None,
                    pause_through: u64::MAX,
                };
                for &half_closed in admissions {
                    let deadline = Instant::now() + TIMEOUT;
                    let socket = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                            Err(error) => panic!("overhead test admission failed: {error}"),
                        }
                        assert!(Instant::now() < deadline, "overhead client did not connect");
                        thread::yield_now();
                    };
                    socket.set_nonblocking(false).unwrap();
                    inspections.send(socket.try_clone().unwrap()).unwrap();
                    let end = session::run_connection(socket, compression, &ticket, &mut observer)
                        .unwrap();
                    if half_closed {
                        assert!(matches!(end, SessionEnd::Disconnected), "{end:?}");
                    } else {
                        assert!(matches!(end, SessionEnd::Left), "{end:?}");
                    }
                }
            });
            let admit = || {
                let (peer, _) = begin_hosted_owner(
                    address,
                    compression,
                    Some(COMPLETE_ROOM),
                    Some(AUTHORED_ACT),
                );
                let socket = inspection.recv_timeout(TIMEOUT).unwrap();
                // The bootstrap read the written 04 before this ready-owner callback.
                let (first, commands, output) = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(commands, 0);
                assert!(output.is_empty());
                (peer, socket, first)
            };
            let wait_pending = |socket: &TcpStream, expected: &[u8]| {
                // Peek while the observer holds the host between accepted frames.
                let mut bytes = vec![0; expected.len().max(1)];
                let deadline = Instant::now() + TIMEOUT;
                loop {
                    match socket.peek(&mut bytes) {
                        Ok(len) if len == expected.len() => {
                            assert_eq!(&bytes[..len], expected);
                            break;
                        }
                        Ok(0) => panic!("session closed before reading the client input"),
                        Ok(_) if expected.is_empty() => {
                            panic!("unexpected client input before FIN")
                        }
                        Ok(_) => {}
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock
                                    | io::ErrorKind::TimedOut
                                    | io::ErrorKind::Interrupted
                            ) => {}
                        Err(error) => panic!("failed to inspect paused session input: {error}"),
                    }
                    assert!(
                        Instant::now() < deadline,
                        "client input did not reach the host"
                    );
                    thread::yield_now();
                }
            };
            let expect_frame = |frame, commands, output: &[u8]| {
                let (actual, count, packets) = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!((actual, count), (frame, commands));
                assert_eq!(packets, output);
            };
            let expect_wire = |peer: &mut Inbound<TcpStream>, packets: &[&[u8]]| {
                let before = peer.frames();
                for &packet in packets {
                    assert_eq!(receive_frame(peer), packet);
                }
                assert_eq!(
                    peer.frames() - before,
                    usize::from(compression == Compression::Huffman)
                );
            };
            let next = || step.send(()).unwrap();
            let show = |peer: &mut Inbound<TcpStream>, socket: &TcpStream, shown| {
                peer.write_all(&OVERHEAD).unwrap();
                wait_pending(socket, &OVERHEAD);
                next();
                expect_frame(shown, 1, &SHOW);
                next();
                expect_wire(peer, &[&SHOW]);
            };
            let leave_after_catalogue =
                |peer: &mut Inbound<TcpStream>, socket: TcpStream, frame| {
                    let request = ClientMessage::JoinList(c2s::JoinList {}).encode();
                    peer.write_all(&request).unwrap();
                    wait_pending(&socket, &request);
                    next();
                    // The catalogue is serviced directly at ingress, before
                    // the next accepted frame may pause the owner again.
                    assert_eq!(
                        receive(peer),
                        ServerMessage::GameListEntry(s2c::GameListEntry {
                            game_name: vec![0; 48],
                            client_count: 0,
                            game_id: u16::MAX,
                        })
                    );
                    expect_frame(frame, 0, &[]);
                    let leave = ClientMessage::EndGame(c2s::EndGame {}).encode();
                    peer.write_all(&leave).unwrap();
                    wait_pending(&socket, &leave);
                    drop(socket);
                    next();
                    expect_leave(peer);
                };

            let (mut peer, socket, first) = admit();
            let shown = first + 1;
            show(&mut peer, &socket, shown);
            let due = shown + LIFETIME_FROM_SHOW;
            // No client input through the autonomous clear and the next observation.
            for frame in shown + 1..due {
                expect_frame(frame, 0, &[]);
                next();
            }
            expect_frame(due, 0, &expiry_wire);
            next();
            expect_wire(&mut peer, expiry_packets);
            expect_frame(due + 1, 0, &[]);
            leave_after_catalogue(&mut peer, socket, due + 2);

            if !with_status {
                let (mut peer, socket, first) = admit();
                // Arm the second caption away from the admission boundary, then
                // leave it active when the client half-closes.
                for frame in first + 1..=first + 3 {
                    next();
                    expect_frame(frame, 0, &[]);
                }
                let shown = first + 4;
                show(&mut peer, &socket, shown);
                expect_frame(shown + 1, 0, &[]);
                peer.get_mut().shutdown(Shutdown::Write).unwrap();
                wait_pending(&socket, &[]);
                drop(socket);
                next();
                assert_eq!(peer.read(&mut [0]).unwrap(), 0);

                let (mut peer, socket, first) = admit();
                // Cross the abandoned deadline even if frame labels restart at
                // admission, and leave the replacement quiet for a full lifetime.
                let abandoned_due = shown + LIFETIME_FROM_SHOW;
                let quiet_through = abandoned_due.max(first + LIFETIME_FROM_SHOW) + 1;
                for frame in first + 1..=quiet_through {
                    next();
                    expect_frame(frame, 0, &[]);
                }
                leave_after_catalogue(&mut peer, socket, quiet_through + 1);
            }

            server.join().unwrap();
            assert!(observed.try_recv().is_err());
        });
        assert_released(&app);
        assert_eq!(fs::read(&source).unwrap(), baseline);
    }
}

#[test]
fn prepared_scalar_waypoint_reopens_after_a_quiet_step_leaves_reach() {
    use crate::session::{self, SessionEnd};
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    type FrameReport = (u64, Vec<u8>, [u16; 2], Option<[u16; 2]>, Vec<u8>);

    struct Observer<'a> {
        app: &'a mut CharacterAdmission,
        reports: mpsc::Sender<FrameReport>,
        resume: mpsc::Receiver<()>,
    }

    impl Application for Observer<'_> {
        fn game_flags(&self) -> s2c::GameFlags {
            self.app.game_flags()
        }

        fn load(&mut self) -> io::Result<ApplicationLoad> {
            self.app.load()
        }

        fn owner_ready_for_load_complete(&self) -> bool {
            self.app.owner_ready_for_load_complete()
        }

        fn advance(
            &mut self,
            frame: u32,
            commands: &[ClientMessage],
        ) -> io::Result<Vec<ServerMessage>> {
            self.app.advance(frame, commands)
        }

        fn advance_ready_owner(
            &mut self,
            frame: u64,
            commands: &[ClientMessage],
        ) -> io::Result<Vec<ServerMessage>> {
            let packets = self.app.advance_ready_owner(frame, commands)?;
            let owner = placed_owner(self.app);
            self.reports
                .send((
                    frame,
                    commands.iter().map(ClientMessage::opcode).collect(),
                    owner.placement.position,
                    owner.walk_destination,
                    packets.iter().flat_map(ServerMessage::encode).collect(),
                ))
                .map_err(io::Error::other)?;
            self.resume
                .recv_timeout(PAUSE_TIMEOUT)
                .map_err(io::Error::other)?;
            Ok(packets)
        }

        fn queue_active_pongs(&self) -> bool {
            self.app.queue_active_pongs()
        }

        fn leave_precedes_pending_hotkeys(&self) -> bool {
            self.app.leave_precedes_pending_hotkeys()
        }

        fn save(&mut self) -> io::Result<()> {
            self.app.save()
        }
    }

    const HERE: [u16; 2] = [99, 145];
    const EDGE: [u16; 2] = [98, 145];
    const OUTSIDE: [u16; 2] = [97, 145];
    const BLOCKED: [u16; 2] = [95, 145];
    const WAYPOINT_ID: u32 = 0x1122_3344;
    const ASSIGN: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 99, 0, 145, 0, 2, 0,
    ];
    const MENU: [u8; 21] = [
        0x63, 0x44, 0x33, 0x22, 0x11, 2, 1, 0x21, 0, 0x80, 0, 0x12, 0xa5, 0x56, 0x34, 0x9a, 0x78,
        0xde, 0xbc, 0x12, 0xf0,
    ];

    let data = authored_character_archives();
    {
        let mut levels = vec![0; 4 + 2 * 0x220];
        levels[..4].copy_from_slice(&2_u32.to_le_bytes());
        let town = 4 + 0x220;
        levels[town..town + 2].copy_from_slice(&1_u16.to_le_bytes());
        levels[town + 0xe4] = 5;
        let mut archive =
            MpqArchive::create(data.path().join("d2exp.mpq"), CreateOptions::default()).unwrap();
        archive
            .add_file_from_bytes(
                r"data\global\excel\levels.bin",
                &levels,
                AddFileOptions::default(),
            )
            .unwrap();
    }
    let source = data.path().join("original.d2s");
    let mut baseline = save();
    let history = [
        0x0102_u16, 1, 0x0080, 0xa512, 0x3456, 0x789a, 0xbcde, 0xf012,
    ];
    for (bytes, word) in baseline[641..657].chunks_exact_mut(2).zip(history) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    baseline[657..665].copy_from_slice(b"keepTail");
    baseline[667] = 0xa4;
    baseline[691] = 0x5c;
    update_checksum(&mut baseline);
    fs::write(&source, &baseline).unwrap();

    let interact = || {
        ClientMessage::Interact(c2s::Interact {
            unit_type: 2,
            unit_id: WAYPOINT_ID,
        })
    };
    for compression in [Compression::Raw, Compression::Huffman] {
        let output = tempfile::tempdir().unwrap();
        let snapshot = output.path().join("waypoint.d2s");
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let (ticket, mut app) = CharacterAdmission::open_with_prepared_room(
            &source,
            Some(&snapshot),
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        app.configure_prepared_waypoint(PreparedWaypointSpec {
            position: HERE.map(i32::from),
            unit_id: NonZeroU32::new(WAYPOINT_ID).unwrap(),
            class_id: 0x1234,
            reach: NonZeroU32::new(1).unwrap(),
        })
        .unwrap();
        let prepared = &app.owner_room.as_ref().unwrap().prepared;
        assert!(!prepared.is_clear_subtile(BLOCKED, None));
        for point in [HERE, EDGE, OUTSIDE] {
            assert!(prepared.is_clear_subtile(point, None), "{point:?}");
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (inspection, inspect) = mpsc::channel();
        let (reports, observed) = mpsc::channel();
        let (step, resume) = mpsc::channel();

        thread::scope(|scope| {
            let application = &mut app;
            let server = scope.spawn(move || {
                let deadline = Instant::now() + TIMEOUT;
                let socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                        Err(error) => panic!("waypoint test admission failed: {error}"),
                    }
                    assert!(Instant::now() < deadline, "waypoint client did not connect");
                    thread::yield_now();
                };
                socket.set_nonblocking(false).unwrap();
                inspection.send(socket.try_clone().unwrap()).unwrap();
                let end = session::run_connection(
                    socket,
                    compression,
                    &ticket,
                    &mut Observer {
                        app: application,
                        reports,
                        resume,
                    },
                )
                .unwrap();
                assert!(matches!(end, SessionEnd::Left), "{end:?}");
            });

            let (mut peer, unit) =
                begin_hosted_assignment(address, compression, NAME, 1, Some(AUTHORED_ACT), |_| {});
            expect_room_visibility(&mut peer, COMPLETE_ROOM.tile, true);
            assert_eq!(receive_frame(&mut peer), ASSIGN);
            expect_reassign(&mut peer, unit, HERE);
            assert_eq!(receive_frame(&mut peer), [0x04]);
            let socket = inspect.recv_timeout(TIMEOUT).unwrap();

            let queue = |peer: &mut Inbound<TcpStream>, message: ClientMessage| {
                let bytes = message.encode();
                peer.write_all(&bytes).unwrap();
                let mut pending = vec![0; bytes.len()];
                let deadline = Instant::now() + TIMEOUT;
                // The ready-owner observer pauses before the next accepted frame polls input.
                loop {
                    match socket.peek(&mut pending) {
                        Ok(len) if len == pending.len() => {
                            assert_eq!(pending, bytes);
                            break;
                        }
                        Ok(0) => panic!("session closed before reading the waypoint command"),
                        Ok(_) => {}
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock
                                    | io::ErrorKind::TimedOut
                                    | io::ErrorKind::Interrupted
                            ) => {}
                        Err(error) => panic!("could not inspect paused waypoint input: {error}"),
                    }
                    assert!(
                        Instant::now() < deadline,
                        "waypoint input did not reach the host"
                    );
                    thread::yield_now();
                }
            };
            let last = Cell::new(None);
            let observe = |opcode: Option<u8>,
                           position: [u16; 2],
                           destination: Option<[u16; 2]>,
                           expected: &[u8]| {
                let (frame, commands, actual, route, packets) =
                    observed.recv_timeout(TIMEOUT).unwrap();
                if let Some(last) = last.replace(Some(frame)) {
                    assert_eq!(frame, last + 1);
                }
                assert_eq!(commands.as_slice(), opcode.as_slice());
                assert_eq!((actual, route), (position, destination));
                assert_eq!(packets, expected);
            };
            let accept = |peer: &mut Inbound<TcpStream>,
                          command: Option<ClientMessage>,
                          position,
                          destination,
                          expected: &[u8]| {
                let opcode = command.as_ref().map(ClientMessage::opcode);
                if let Some(command) = command {
                    queue(peer, command);
                }
                step.send(()).unwrap();
                observe(opcode, position, destination, expected);
            };
            let fence = |peer: &mut Inbound<TcpStream>, position| {
                queue(peer, ClientMessage::JoinList(c2s::JoinList {}));
                step.send(()).unwrap();
                // This reply is serviced directly at ingress, before the next ready-owner pause.
                assert_eq!(
                    receive(peer),
                    ServerMessage::GameListEntry(s2c::GameListEntry {
                        game_name: vec![0; 48],
                        client_count: 0,
                        game_id: u16::MAX,
                    })
                );
                observe(None, position, None, &[]);
            };
            let expect_menu = |peer: &mut Inbound<TcpStream>| {
                let before = peer.frames();
                assert_eq!(receive_frame(peer), MENU);
                assert_eq!(
                    peer.frames() - before,
                    usize::from(compression == Compression::Huffman)
                );
            };

            observe(None, HERE, None, &[]);
            assert!(!snapshot.exists());
            accept(&mut peer, Some(interact()), HERE, None, &MENU);
            accept(&mut peer, Some(walk_to(BLOCKED)), HERE, None, &[]);
            expect_menu(&mut peer);
            accept(&mut peer, Some(interact()), HERE, None, &[]);
            accept(&mut peer, Some(walk_to(EDGE)), EDGE, None, &[]);
            accept(&mut peer, Some(interact()), EDGE, None, &[]);
            accept(&mut peer, Some(walk_to(HERE)), HERE, None, &[]);

            // The first step remains in reach. No input arrives on the frame
            // that commits the last step and clears the held interaction.
            accept(&mut peer, Some(walk_to(OUTSIDE)), EDGE, Some(OUTSIDE), &[]);
            accept(&mut peer, None, OUTSIDE, None, &[]);
            fence(&mut peer, OUTSIDE);

            accept(&mut peer, Some(walk_to(HERE)), EDGE, Some(HERE), &[]);
            accept(&mut peer, None, HERE, None, &[]);
            // No 0x49 was sent. The same object presents the same history again.
            accept(&mut peer, Some(interact()), HERE, None, &MENU);
            accept(&mut peer, None, HERE, None, &[]);
            expect_menu(&mut peer);
            fence(&mut peer, HERE);

            queue(&mut peer, ClientMessage::EndGame(c2s::EndGame {}));
            drop(socket);
            step.send(()).unwrap();
            expect_leave(&mut peer);
            server.join().unwrap();
            assert!(observed.try_recv().is_err());
        });
        assert_released(&app);
        let saved = fs::read(&snapshot).unwrap();
        let mut expected = baseline.clone();
        expected[643] |= 1 << 5;
        // Loading and saving normalizes all three waypoint records.
        make_save_file_rules::apply_make_save_file_rules(
            &mut expected,
            make_save_file_rules::LiveHeader::normal(0),
        );
        assert_eq!(&saved[633..713], &expected[633..713]);
        assert_eq!(&saved[12..16], &checksum(&saved).to_le_bytes());
        assert_eq!(fs::read(&source).unwrap(), baseline);
    }
}

#[test]
fn prepared_owner_idle_status_reports_the_committed_final_walk_position() {
    const STATUS: [u8; 9] = [0x96, 0x1d, 0x80, 0x30, 0x80, 0x48, 0, 0, 0];

    let (data, baseline) = prepared_idle_status_data_and_save();
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("character.d2s");
    fs::write(&source, &baseline).unwrap();

    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    let (_, mut app) = CharacterAdmission::open_with_prepared_idle_status(
        &source,
        HASH,
        TOKEN,
        &mut archives,
        COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        NonZeroU64::MIN,
    )
    .unwrap();
    assert!(!app.owner_ready_for_load_complete());
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(app.owner_ready_for_load_complete());

    let walk = ClientMessage::decode(&[0x01, 0x61, 0, 0x91, 0]).unwrap();
    for (frame, position, destination, expected) in [
        (10, [99, 145], None, &[][..]),
        (11, [98, 145], Some([97, 145]), &[][..]),
        (12, [97, 145], None, &STATUS[..]),
        (13, [97, 145], None, &[][..]),
    ] {
        let commands = if frame == 11 {
            std::slice::from_ref(&walk)
        } else {
            &[]
        };
        assert!(app.advance(frame, commands).unwrap().is_empty());
        let packets = app.advance_ready_owner(u64::from(frame), commands).unwrap();
        let owner = placed_owner(&app);
        assert_eq!(owner.placement.room.tile, [19, 29], "frame {frame}");
        assert_eq!(owner.placement.position, position, "frame {frame}");
        assert_eq!(owner.walk_destination, destination, "frame {frame}");
        assert_eq!(
            packets.len(),
            usize::from(!expected.is_empty()),
            "frame {frame}"
        );
        let bytes: Vec<_> = packets.iter().flat_map(ServerMessage::encode).collect();
        assert_eq!(bytes, expected, "frame {frame}");
    }

    app.save().unwrap();
    assert_released(&app);
    assert_eq!(fs::read(&source).unwrap(), baseline);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn prepared_pair_reports_a_graceful_departure_to_its_out_of_view_survivor() {
    use d2_save::save_sections::CharStat;

    const PRIMARY_ENTRY: [u16; 2] = [89, 117];
    const SECONDARY_ENTRY: [u16; 2] = [100, 118];
    const PRIMARY_LEVEL: u16 = 37;
    const SECONDARY_LEVEL: u16 = 43;
    const PRIMARY_ACCOUNT: &[u8] = b"DemoA";
    const SECONDARY_ACCOUNT: &[u8] = b"DemoB";

    let data = authored_partition_archives([4, 1]);
    add_authored_roster_stat_table(data.path());
    let paths = [
        data.path().join("primary.d2s"),
        data.path().join("secondary.d2s"),
    ];
    let saved_with_level = |name, level| {
        let mut bytes = saved_character(name);
        let stats = [CharStat {
            id: 12,
            param: 0,
            value: u32::from(level),
        }];
        let encoded = encode_stats(&stats, |id| (id == 12).then_some((7, 0))).unwrap();
        let empty_stats_end = STATS_OFFSET + 4;
        bytes.splice(STATS_OFFSET..empty_stats_end, encoded);
        let len = u32::try_from(bytes.len()).unwrap();
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
        update_checksum(&mut bytes);
        bytes
    };
    let saves = [
        saved_with_level(NAME, PRIMARY_LEVEL),
        saved_with_level(PEER_NAME, SECONDARY_LEVEL),
    ];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }

    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let assign_party = |player_id| {
        ServerMessage::AssignParty(s2c::AssignParty {
            player_id,
            party_id: NO_PARTY,
        })
    };
    let neutral_state =
        |unit_id| ServerMessage::PlayerRelation(s2c::PlayerRelation { unit_id, party: 0 });
    let neutral_flags = |player_id, other_id| {
        ServerMessage::RelationUpdate(s2c::RelationUpdate {
            player_id,
            other_id,
            flags: 0,
        })
    };
    let expect_left = |peer: &mut Inbound<TcpStream>, roster: &mut PartyRoster| {
        let wire = receive_frame(peer);
        assert_eq!(wire, [0x5c, 2, 0, 0, 0]);
        apply_party_roster_frame(roster, &wire);
        assert!(roster.member(2).is_none());
    };
    let mut event = [0; 40];
    event[..3].copy_from_slice(&[0x5a, 3, 4]);
    event[8..8 + PEER_NAME.len()].copy_from_slice(PEER_NAME.as_bytes());
    event[24..24 + SECONDARY_ACCOUNT.len()].copy_from_slice(SECONDARY_ACCOUNT);

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = PRIMARY_ENTRY.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECONDARY_ENTRY.map(i64::from),
            &partition,
        )
        .unwrap();
        app.configure_event_accounts([PRIMARY_ACCOUNT, SECONDARY_ACCOUNT])
            .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                multi_peer::run_with_options(
                    listener,
                    compression,
                    &authorized,
                    &mut app,
                    &stop,
                    HostOptions {
                        session_limit: NonZeroUsize::new(3),
                        advertise: None,
                    },
                )
            });
            let admit = |name, unit, position, rooms: &[u16]| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                peer
            };
            let admit_secondary =
                |first: &mut Inbound<TcpStream>, first_roster: &mut PartyRoster| {
                    let mut second = admit(PEER_NAME, 2, SECONDARY_ENTRY, &[19, 20]);
                    let mut roster = PartyRoster::new();
                    roster.set_local(2);
                    expect_roster_join(&mut second, &mut roster, 1, NAME, PRIMARY_LEVEL);
                    expect_roster_join(&mut second, &mut roster, 2, PEER_NAME, SECONDARY_LEVEL);
                    expect_roster_join(first, first_roster, 2, PEER_NAME, SECONDARY_LEVEL);
                    expect_party_seed(first, first_roster, neutral_state(2));
                    for packet in [
                        assign_party(1),
                        neutral_state(1),
                        neutral_flags(1, 2),
                        assign_party(2),
                        neutral_flags(2, 1),
                    ] {
                        expect_party_seed(&mut second, &mut roster, packet);
                    }
                    expect_roster_join_announcement(first, PEER_NAME, SECONDARY_ACCOUNT);
                    expect_roster_join_announcement(&mut second, PEER_NAME, SECONDARY_ACCOUNT);
                    expect_pong(first);
                    expect_pong(&mut second);
                    second
                };

            let mut first = admit(NAME, 1, PRIMARY_ENTRY, &[17, 18]);
            let mut roster = PartyRoster::new();
            roster.set_local(1);
            expect_roster_join(&mut first, &mut roster, 1, NAME, PRIMARY_LEVEL);
            expect_party_seed(&mut first, &mut roster, assign_party(1));
            expect_roster_join_announcement(&mut first, NAME, PRIMARY_ACCOUNT);
            let mut second = admit_secondary(&mut first, &mut roster);

            // The clients have no common room, but both completed the game roster.
            leave_host(&mut second);
            expect_left(&mut first, &mut roster);
            let wire = receive_frame(&mut first);
            assert_eq!(wire, event);
            let ServerMessage::GameEvent(decoded) = ServerMessage::decode(&wire).unwrap() else {
                panic!("expected a typed departure event");
            };
            assert_eq!(
                GameEvent::parse(&decoded),
                GameEvent::Text {
                    event_type: 3,
                    color: 4,
                    param: 0,
                    param_byte: 0,
                    text: event[8..].try_into().unwrap(),
                }
            );
            expect_pong(&mut first);
            expect_pong(&mut first);

            let mut replacement = admit_secondary(&mut first, &mut roster);
            replacement.get_mut().shutdown(Shutdown::Write).unwrap();
            assert_eq!(replacement.read(&mut [0]).unwrap(), 0);
            // The lost connection's type 0 event names no account and leads the 0x5C.
            let mut dropped = [0; 40];
            dropped[..3].copy_from_slice(&[0x5a, 0, 4]);
            dropped[8..8 + PEER_NAME.len()].copy_from_slice(PEER_NAME.as_bytes());
            assert_eq!(receive_frame(&mut first), dropped);
            expect_left(&mut first, &mut roster);
            expect_pong(&mut first);
            expect_pong(&mut first);

            leave_host(&mut first);
            server.join().unwrap().unwrap();
        });
        assert_eq!(paired_positions(&app), [None, None]);
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}

#[path = "placement_tests/resident_interaction_tests.rs"]
mod resident_interaction_tests;

#[test]
fn prepared_pair_resident_sends_timed_state_and_active_reentry_snapshot() {
    check_prepared_pair_resident_timeline(ResidentTimeline::State {
        state_stat: None,
        activation_wire: &[0xa7, 1, 0x44, 0x33, 0x22, 0x11, 0x2a],
        snapshot_wire: &[0xaa, 1, 0x44, 0x33, 0x22, 0x11, 10, 0x2a, 0xfe, 1],
    });
}

// The authored ItemStatCost row gives stat 172 two unsigned send bits.
const RESIDENT_STATE_STAT: PreparedResidentStateStatSpec = PreparedResidentStateStatSpec {
    stat: 172,
    param: 0,
    value: 2,
};
const RESIDENT_STATE_WITH_STAT: [u8; 11] =
    [0xa8, 1, 0x44, 0x33, 0x22, 0x11, 11, 0x2a, 0xac, 0xfc, 0x0f];

#[test]
fn prepared_pair_resident_sends_one_timed_stat_and_active_reentry_snapshot() {
    check_prepared_pair_resident_timeline(ResidentTimeline::State {
        state_stat: Some(RESIDENT_STATE_STAT),
        activation_wire: &RESIDENT_STATE_WITH_STAT,
        snapshot_wire: &[
            0xaa, 1, 0x44, 0x33, 0x22, 0x11, 12, 0x2a, 0x59, 0xf9, 0xff, 0x1f,
        ],
    });
}

#[test]
fn prepared_pair_resident_prompts_only_the_known_in_range_owner_once() {
    check_prepared_pair_resident_timeline(ResidentTimeline::Prompt);
}

#[test]
fn prepared_pair_resident_orders_co_due_state_before_the_owner_prompt() {
    check_prepared_pair_resident_timeline(ResidentTimeline::StateAndPrompt);
}

#[test]
fn prepared_pair_resident_lease_expiry_suppresses_the_timed_stat_clear() {
    check_prepared_pair_resident_timeline(ResidentTimeline::StatLeaseExpiry);
}

#[derive(Clone, Copy)]
enum ResidentTimeline<'a> {
    State {
        state_stat: Option<PreparedResidentStateStatSpec>,
        activation_wire: &'a [u8],
        snapshot_wire: &'a [u8],
    },
    Prompt,
    StateAndPrompt,
    StatLeaseExpiry,
}

fn check_prepared_pair_resident_timeline(timeline: ResidentTimeline<'_>) {
    const OUT_OF_VIEW: [u16; 2] = [95, 118];
    const ACTIVATE_AFTER: u32 = 6;
    const DURATION: u32 = 5;
    const LEASE_EXPIRY: u32 = 11;
    const ASSIGN: [u8; 14] = [
        0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 128, 14, 1,
    ];
    const WITHDRAW: [u8; 6] = [0x0a, 1, 0x44, 0x33, 0x22, 0x11];
    const STATE_OFF: [u8; 7] = [0xa9, 1, 0x44, 0x33, 0x22, 0x11, 0x2a];
    const PROMPT: [u8; 6] = [0x8a, 1, 0x44, 0x33, 0x22, 0x11];

    let state = PreparedResidentStateSpec {
        state: 0x2a,
        activate_after: NonZeroU64::new(u64::from(ACTIVATE_AFTER)).unwrap(),
        duration: NonZeroU64::new(u64::from(DURATION)).unwrap(),
    };
    let interaction_prompt = PreparedResidentPromptSpec {
        after: NonZeroU64::new(u64::from(ACTIVATE_AFTER)).unwrap(),
        radius: 1,
    };
    let (primary_entry, secondary_entry, lifetime, timed_state, state_stat, prompt) = match timeline
    {
        ResidentTimeline::State { state_stat, .. } => {
            ([89, 118], [94, 118], 64, Some(state), state_stat, None)
        }
        ResidentTimeline::Prompt => (
            [89, 117],
            [94, 117],
            u64::from(u32::MAX),
            None,
            None,
            Some(interaction_prompt),
        ),
        ResidentTimeline::StateAndPrompt => (
            [89, 117],
            [94, 117],
            64,
            Some(state),
            Some(RESIDENT_STATE_STAT),
            Some(interaction_prompt),
        ),
        ResidentTimeline::StatLeaseExpiry => (
            [89, 118],
            [94, 118],
            u64::from(LEASE_EXPIRY),
            Some(state),
            Some(RESIDENT_STATE_STAT),
            None,
        ),
    };

    let data = authored_partition_archives([4, 1]);
    let paths = [
        data.path().join("primary.d2s"),
        data.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let queue = |peer: &mut Inbound<TcpStream>, message| {
        send(peer, message);
        catalogue_fence(peer);
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = primary_entry.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_resident(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            secondary_entry.map(i64::from),
            Some(&partition),
            PreparedResidentSpec {
                position: [88, 117],
                unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                class_id: 0x1234,
                lifetime: NonZeroU64::new(lifetime).unwrap(),
                timed_state,
                state_stat,
                prompt,
            },
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (unlinks, unlinked) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (state_frames, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: None,
                    state_frames: Some(PairFrameReport::State(
                        state_frames,
                        matches!(timeline, ResidentTimeline::StatLeaseExpiry),
                    )),
                    unlinks: prompt.is_some().then_some(unlinks),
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
            let step = |expected: &[&[u8]]| {
                elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                let (actual, packets) = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame.replace(actual) + 1);
                assert_eq!(
                    packets.iter().map(Vec::as_slice).collect::<Vec<_>>(),
                    expected
                );
                actual
            };
            let admit = |name, unit, position, rooms: &[u16]| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                if frame.get() == 0 {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step(&[]);
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                catalogue_fence(&mut peer);
                (peer, step(&[]))
            };
            let walk = |peer: &mut Inbound<TcpStream>, destination, expected_state: &[&[u8]]| {
                queue(peer, walk_to(destination));
                let at = step(expected_state);
                let (mover, observed, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(mover.identity, SECONDARY_CHARACTER);
                assert_eq!(
                    (
                        observed,
                        motion.unit_id,
                        motion.position,
                        motion.destination
                    ),
                    (at, 2, destination, None)
                );
                at
            };

            let (mut primary, armed_at) = admit(NAME, 1, primary_entry, &[17, 18]);
            assert_eq!(receive_frame(&mut primary), ASSIGN);
            let (mut secondary, _) = admit(PEER_NAME, 2, secondary_entry, &[17, 18, 19]);
            expect_peer_assignment(&mut primary, 2, PEER_NAME, secondary_entry);
            expect_peer_assignment(&mut secondary, 1, NAME, primary_entry);
            assert_eq!(receive_frame(&mut secondary), ASSIGN);

            let activation = armed_at + ACTIVATE_AFTER;
            while frame.get() < activation - 1 {
                step(&[]);
            }
            let pong_both = |primary: &mut Inbound<TcpStream>,
                             secondary: &mut Inbound<TcpStream>| {
                for peer in [&mut *primary, &mut *secondary] {
                    queue(
                        peer,
                        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                    );
                }
                let at = step(&[]);
                let mut pong = [0; 33];
                pong[0] = 0x8f;
                for peer in [primary, secondary] {
                    assert_eq!(receive_frame(peer), pong);
                }
                at
            };
            match timeline {
                ResidentTimeline::State {
                    activation_wire,
                    snapshot_wire,
                    ..
                } => {
                    assert_eq!(step(&[activation_wire, activation_wire]), activation);
                    for peer in [&mut primary, &mut secondary] {
                        assert_eq!(receive_frame(peer), activation_wire);
                    }

                    assert_eq!(walk(&mut secondary, OUT_OF_VIEW, &[]), activation + 1);
                    expect_peer_removal(&mut primary, 2);
                    expect_room_visibility(&mut secondary, [20, 23], true);
                    expect_peer_removal(&mut secondary, 1);
                    assert_eq!(receive_frame(&mut secondary), WITHDRAW);
                    expect_room_visibility(&mut secondary, [17, 23], false);

                    assert_eq!(
                        walk(&mut secondary, secondary_entry, &[snapshot_wire]),
                        activation + 2
                    );
                    expect_peer_assignment(&mut primary, 2, PEER_NAME, secondary_entry);
                    expect_room_visibility(&mut secondary, [17, 23], true);
                    expect_peer_assignment(&mut secondary, 1, NAME, primary_entry);
                    assert_eq!(receive_frame(&mut secondary), ASSIGN);
                    assert_eq!(receive_frame(&mut secondary), snapshot_wire);
                    expect_room_visibility(&mut secondary, [20, 23], false);

                    let expiry = activation + DURATION;
                    while frame.get() < expiry - 1 {
                        step(&[]);
                    }
                    assert_eq!(step(&[&STATE_OFF, &STATE_OFF]), expiry);
                    for peer in [&mut primary, &mut secondary] {
                        assert_eq!(receive_frame(peer), STATE_OFF);
                    }
                    assert_eq!(step(&[]), expiry + 1);

                    assert_eq!(pong_both(&mut primary, &mut secondary), expiry + 2);
                }
                ResidentTimeline::Prompt => {
                    // Both ready sockets already know the resident and stay idle through due.
                    // Only the primary is at the inclusive one-subtile distance.
                    assert_eq!(step(&[&PROMPT]), activation);
                    assert_eq!(receive_frame(&mut primary), PROMPT);
                    assert_eq!(step(&[]), activation + 1);
                    assert_eq!(pong_both(&mut primary, &mut secondary), activation + 2);

                    // Keep the resident published to the other owner while this seat retires.
                    send(&mut primary, ClientMessage::EndGame(c2s::EndGame {}));
                    let deadline = Instant::now() + TIMEOUT;
                    let original = loop {
                        if let Ok(peer) = unlinked.try_recv() {
                            break peer;
                        }
                        assert!(Instant::now() < deadline, "primary did not retire");
                        step(&[]);
                    };
                    assert_eq!(original.identity, PRIMARY_CHARACTER);
                    expect_leave(&mut primary);
                    assert_eq!(
                        retired.recv_timeout(TIMEOUT).unwrap(),
                        (original, primary_entry)
                    );
                    step(&[]);
                    expect_peer_removal(&mut secondary, 1);

                    let (replacement, readmitted_at) = admit(NAME, 1, primary_entry, &[17, 18]);
                    primary = replacement;
                    expect_peer_assignment(&mut primary, 2, PEER_NAME, secondary_entry);
                    assert_eq!(receive_frame(&mut primary), ASSIGN);
                    expect_peer_assignment(&mut secondary, 1, NAME, primary_entry);
                    while frame.get() < readmitted_at + ACTIVATE_AFTER {
                        step(&[]);
                    }
                    pong_both(&mut primary, &mut secondary);
                }
                ResidentTimeline::StateAndPrompt => {
                    // Both viewers are already assigned and idle. Of the two,
                    // only the primary is at the prompt's radius boundary.
                    assert_eq!(
                        step(&[
                            &RESIDENT_STATE_WITH_STAT,
                            &PROMPT,
                            &RESIDENT_STATE_WITH_STAT
                        ]),
                        activation
                    );
                    assert_eq!(receive_frame(&mut primary), RESIDENT_STATE_WITH_STAT);
                    assert_eq!(receive_frame(&mut primary), PROMPT);
                    assert_eq!(receive_frame(&mut secondary), RESIDENT_STATE_WITH_STAT);

                    let expiry = activation + DURATION;
                    while frame.get() < expiry - 1 {
                        step(&[]);
                    }
                    assert_eq!(step(&[&STATE_OFF, &STATE_OFF]), expiry);
                    for peer in [&mut primary, &mut secondary] {
                        assert_eq!(receive_frame(peer), STATE_OFF);
                    }
                    assert_eq!(step(&[]), expiry + 1);
                    assert_eq!(pong_both(&mut primary, &mut secondary), expiry + 2);
                }
                ResidentTimeline::StatLeaseExpiry => {
                    assert_eq!(
                        step(&[&RESIDENT_STATE_WITH_STAT, &RESIDENT_STATE_WITH_STAT]),
                        activation
                    );
                    for peer in [&mut primary, &mut secondary] {
                        assert_eq!(receive_frame(peer), RESIDENT_STATE_WITH_STAT);
                    }

                    // The independently configured lease ends with the active state.
                    let expiry = armed_at + LEASE_EXPIRY;
                    assert_eq!(expiry, activation + DURATION);
                    while frame.get() < expiry - 1 {
                        step(&[]);
                    }
                    assert_eq!(step(&[&WITHDRAW, &WITHDRAW]), expiry);
                    for peer in [&mut primary, &mut secondary] {
                        assert_eq!(receive_frame(peer), WITHDRAW);
                    }
                    assert_eq!(step(&[]), expiry + 1);
                    assert_eq!(pong_both(&mut primary, &mut secondary), expiry + 2);
                }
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

#[test]
fn fresh_template_host_publishes_once_only_after_a_loaded_departure() {
    use d2_save::save_sections::CharStat;
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    // Stat 13 has a cleared 32-bit value, followed by stat 0 with value 77
    // in 10 bits and then the 9-bit 0x1ff terminator.
    const INITIALIZED_STATS: &[u8] = b"gf\x0d\0\0\0\0\0\x34\xf1\x1f";
    const ITEMSTATCOST: &[u8] =
        b"ID\tStat\tSave Bits\tCSvBits\tCSvParam\tCSvSigned\tSend Bits\tSend Param Bits\tSigned\n\
        0\tstrength\t0\t10\t0\t0\t0\t0\t0\n\
        13\texperience\t0\t32\t0\t0\t0\t0\t0\n\
        172\talignment\t0\t0\t0\t0\t2\t0\t0\n";

    let data = authored_character_archives();
    {
        let mut archive =
            MpqArchive::create(data.path().join("d2exp.mpq"), CreateOptions::default()).unwrap();
        archive
            .add_file_from_bytes(
                r"data\global\excel\itemstatcost.txt",
                ITEMSTATCOST,
                AddFileOptions::default(),
            )
            .unwrap();
    }
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("fresh.d2s");
    let malformed = directory.path().join("trailing-fresh.d2s");
    let template = directory.path().join("template.d2s");
    let seal = |bytes: &mut Vec<u8>| {
        let len = u32::try_from(bytes.len()).unwrap();
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
        update_checksum(bytes);
    };

    let mut fresh = save()[..HEADER_LEN].to_vec();
    fresh[36] = 1;
    fresh[37] = 0xa3;
    fresh[0x10] = 1;
    fresh[0x30..0x34].copy_from_slice(&946_684_800_u32.to_le_bytes());
    fresh[0x34..0x38].copy_from_slice(&0x1122_3344_u32.to_le_bytes());
    fresh[0x78..0x7c].copy_from_slice(&5_u32.to_le_bytes());
    fresh[0xaf..0xcf].fill(0xa5);
    seal(&mut fresh);
    fs::write(&source, &fresh).unwrap();
    let mut invalid = fresh.clone();
    invalid.push(0);
    seal(&mut invalid);
    fs::write(&malformed, &invalid).unwrap();

    let mut profile = saved_character("FreshProfile");
    profile[37] = 3;
    profile[0x34..0x38].copy_from_slice(&0x5566_7788_u32.to_le_bytes());
    profile[345] = 1;
    profile[643] = 0x40;
    profile[717] = 0x20;
    let mut ranks = [0; SKILL_COUNT];
    ranks[4] = 3;
    let empty_stats_end = STATS_OFFSET + 4;
    let rank_start = empty_stats_end + 2;
    profile[rank_start..rank_start + SKILL_COUNT].copy_from_slice(&ranks);
    let stat = |id, value| CharStat {
        id,
        param: 0,
        value,
    };
    let template_stats = encode_stats(&[stat(13, 1_234), stat(0, 77)], |id| match id {
        0 => Some((10, 0)),
        13 => Some((32, 0)),
        _ => None,
    })
    .unwrap();
    profile.splice(STATS_OFFSET..empty_stats_end, template_stats);
    seal(&mut profile);
    fs::write(&template, &profile).unwrap();

    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    let room = || COMPLETE_ROOM.spec(Some(AUTHORED_ACT));
    let rejected = directory.path().join("rejected.d2s");
    let (_, mut created) = CharacterAdmission::open_with_prepared_room(
        &source,
        None,
        HASH,
        TOKEN,
        &mut archives,
        room(),
    )
    .unwrap();
    // A fresh header requires `charstats.bin` during character creation. These test archives omit
    // that table.
    let error = created
        .load()
        .err()
        .expect("creation needs installed starter tables");
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    drop(created);
    let (_, mut default) = CharacterAdmission::open_with_prepared_room(
        &malformed,
        None,
        HASH,
        TOKEN,
        &mut archives,
        room(),
    )
    .unwrap();
    let ApplicationLoad::Refused(refused) = default.load().unwrap() else {
        panic!("default path must refuse a fresh-marked body");
    };
    assert_eq!(refused.error_code, 9);
    assert!(
        CharacterAdmission::open_with_fresh_template(
            &malformed,
            &template,
            Some(&rejected),
            HASH,
            TOKEN,
            &mut archives,
            Some(room())
        )
        .is_err()
    );
    assert!(!rejected.exists());
    assert!(!rejected.with_added_extension("lock").exists());
    let alias_output = directory.path().join("template-alias.d2s");
    let alias_template = alias_output.with_added_extension("lock");
    fs::write(&alias_template, &profile).unwrap();
    let error = CharacterAdmission::open_with_fresh_template(
        &source,
        &alias_template,
        Some(&alias_output),
        HASH,
        TOKEN,
        &mut archives,
        Some(room()),
    )
    .err()
    .expect("snapshot lock must not open the template for writing");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        "character snapshot lock aliases the fresh character template"
    );
    assert!(!alias_output.exists());
    assert_eq!(fs::read(&alias_template).unwrap(), profile);

    let mut initialized = fresh.clone();
    initialized[0x10] = 0;
    initialized[36] = 0;
    initialized[37] = 0xa0;
    for row in initialized[0x38..0x88].chunks_exact_mut(4) {
        row.copy_from_slice(&[0xff, 0xff, 0, 0]);
    }
    initialized[0xa8..0xab].copy_from_slice(&[0x80, 0, 0]);
    initialized[0xaf..0xcf].fill(0);
    initialized.resize(STATS_OFFSET, 0);
    initialized[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
    initialized[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
    for offset in [641, 665, 689] {
        initialized[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
    }
    initialized[713..717].copy_from_slice(&[1, 0x77, 0x34, 0]);
    initialized.extend_from_slice(INITIALIZED_STATS);
    initialized.extend_from_slice(b"if");
    initialized.extend_from_slice(&ranks);
    initialized.extend_from_slice(b"JM\0\0JM\0\0");

    // Saving the initialized character drops cleared experience and takes header values from the
    // live unit. The template has no level stat.
    let departed = |stamp: &[u8]| {
        let mut expected = initialized.clone();
        expected[0x30..0x34].copy_from_slice(stamp);
        let stats = make_save_file_rules::make_save_file_stats(INITIALIZED_STATS, |id| match id {
            0 => Some((10, 0)),
            13 => Some((32, 0)),
            _ => None,
        });
        expected.splice(
            STATS_OFFSET..STATS_OFFSET + INITIALIZED_STATS.len(),
            stats.iter().copied(),
        );
        make_save_file_rules::apply_make_save_file_rules(
            &mut expected,
            make_save_file_rules::LiveHeader::normal(0),
        );
        seal(&mut expected);
        expected
    };

    for (compression, output_name) in [
        (Compression::Raw, "initialized-raw.d2s"),
        (Compression::Huffman, "initialized-huffman.d2s"),
    ] {
        let output = directory.path().join(output_name);
        let (ticket, mut app) = CharacterAdmission::open_with_fresh_template(
            &source,
            &template,
            Some(&output),
            HASH,
            TOKEN,
            &mut archives,
            Some(room()),
        )
        .unwrap();
        assert!(!output.exists());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                host::serve_with_stop(
                    listener,
                    compression,
                    &ticket,
                    &mut app,
                    NonZeroUsize::new(1),
                    &stop,
                )
            });
            let mut peer = begin_hosted_logon(address, compression, NAME).into_inner();
            stop.request_stop();
            let expected: &[u8] = match compression {
                Compression::Raw => &[0xb0, 0x06, 0xb0],
                Compression::Huffman => &[0x03, 0x20, 0x80, 0x02, 0x42, 0xb0],
            };
            let mut wire = vec![0; expected.len()];
            peer.read_exact(&mut wire).unwrap();
            assert_eq!(wire, expected);
            assert_eq!(peer.read(&mut [0]).unwrap(), 0);
            server.join().unwrap().unwrap();
        });
        assert_released(&app);
        assert!(!output.exists());

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                host::serve_with_stop(
                    listener,
                    compression,
                    &ticket,
                    &mut app,
                    NonZeroUsize::new(3),
                    &stop,
                )
            });
            let mut waiting = begin_hosted_logon(address, compression, NAME);
            waiting.get_mut().shutdown(Shutdown::Write).unwrap();
            assert_eq!(waiting.read(&mut [0]).unwrap(), 0);
            assert!(!output.exists());

            let admit = || {
                let mut peer = begin_hosted_logon(address, compression, NAME);
                send(&mut peer, ClientMessage::JoinAct(c2s::JoinAct {}));
                expect_peer_assignment(&mut peer, 1, NAME, [0, 0]);
                for opcode in [0xaa, 0x76] {
                    assert_eq!(receive(&mut peer).opcode(), opcode);
                }
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
                        unit_id: 1,
                        skills: vec![
                            s2c::SkillLevel { skill: 0, level: 1 },
                            s2c::SkillLevel { skill: 5, level: 3 },
                        ],
                    })
                );
                for opcode in [0x0b, 0x5f] {
                    assert_eq!(receive(&mut peer).opcode(), opcode);
                }
                expect_act_setup(&mut peer, AUTHORED_ACT);
                expect_room_visibility(&mut peer, COMPLETE_ROOM.tile, true);
                expect_reassign(&mut peer, 1, COMPLETE_ROOM.entry);
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                expect_pong(&mut peer);
                peer
            };
            let mut first = admit();
            assert!(!output.exists());
            let unix_now = || {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
            };
            let before = unix_now();
            leave_host(&mut first);
            let after = unix_now();
            let written = fs::read(&output).unwrap();
            SaveHeader::parse(&written).unwrap();
            let stamp = u32::from_le_bytes(written[0x30..0x34].try_into().unwrap());
            assert!((before..=after).contains(&u64::from(stamp)));
            assert_eq!(written, departed(&stamp.to_le_bytes()));
            let publication = same_file::Handle::from_path(&output).unwrap();

            let mut second = admit();
            leave_host(&mut second);
            assert_eq!(same_file::Handle::from_path(&output).unwrap(), publication);
            assert_eq!(fs::read(&output).unwrap(), written);
            server.join().unwrap().unwrap();
        });
        assert_released(&app);
        assert_eq!(fs::read(&source).unwrap(), fresh);
        assert_eq!(fs::read(&template).unwrap(), profile);
        assert_eq!(fs::read(&malformed).unwrap(), invalid);
    }

    // With `--persist`, the first save replaces the header-only file in place. The next admission
    // loads that save normally.
    let in_place = directory.path().join("fresh-in-place.d2s");
    fs::write(&in_place, &fresh).unwrap();
    let (_, mut app) = CharacterAdmission::open_with_fresh_template(
        &in_place,
        &template,
        None,
        HASH,
        TOKEN,
        &mut archives,
        Some(room()),
    )
    .unwrap();
    assert!(!matches!(app.load().unwrap(), ApplicationLoad::Refused(_)));
    assert_eq!(fs::read(&in_place).unwrap(), fresh);
    app.save().unwrap();
    let written = fs::read(&in_place).unwrap();
    assert_eq!(written, departed(&written[0x30..0x34]));
    drop(app);
    let (_, mut reopened) = CharacterAdmission::open_with_prepared_room(
        &in_place,
        None,
        HASH,
        TOKEN,
        &mut archives,
        room(),
    )
    .unwrap();
    assert!(!matches!(
        reopened.load().unwrap(),
        ApplicationLoad::Refused(_)
    ));
    assert_eq!(fs::read(&source).unwrap(), fresh);
}

#[test]
fn prepared_pair_resident_rearms_after_between_frame_transport_retirement() {
    const PRIMARY_ENTRY: [u16; 2] = [89, 118];
    const SECONDARY_ENTRY: [u16; 2] = [100, 118];
    const LIFETIME: u32 = 12;
    const ASSIGN: [u8; 14] = [
        0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 128, 14, 1,
    ];
    const WITHDRAW: [u8; 6] = [0x0a, 1, 0x44, 0x33, 0x22, 0x11];
    // The signed length byte 0x80 means -128. The frame end wraps above 0x204, triggering a
    // disconnect.
    const BANNED: [u8; 7] = [0x15, 1, 0, b'a', 0, 0, 0x80];
    const FRAME_MARKER: [u8; 13] = [0x26, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0, b'f', 0];

    let data = authored_partition_archives([4, 1]);
    let paths = [
        data.path().join("primary.d2s"),
        data.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let queue = |peer: &mut Inbound<TcpStream>, message| {
        send(peer, message);
        catalogue_fence(peer);
    };
    let ping = || ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 });
    let mut pong = [0; 33];
    pong[0] = 0x8f;

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = PRIMARY_ENTRY.map(i64::from);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_resident(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECONDARY_ENTRY.map(i64::from),
            Some(&partition),
            PreparedResidentSpec {
                position: [88, 117],
                unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                class_id: 0x1234,
                lifetime: NonZeroU64::new(u64::from(LIFETIME)).unwrap(),
                timed_state: None,
                state_stat: None,
                prompt: None,
            },
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (steps, _walked) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        let (unlinks, unlinked) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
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
                let actual = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
            };
            let admit = |name, unit, position, rooms: &[u16]| {
                let (mut peer, assigned) = begin_hosted_assignment(
                    address,
                    compression,
                    name,
                    unit,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                for &x in rooms {
                    expect_room_visibility(&mut peer, [x, 23], true);
                }
                expect_reassign(&mut peer, assigned, position);
                if frame.get() == 0 {
                    catalogue_fence(&mut peer);
                    let samples = clock_samples.load(Ordering::Acquire) + 3;
                    let deadline = Instant::now() + TIMEOUT;
                    while clock_samples.load(Ordering::Acquire) < samples {
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step();
                assert_eq!(
                    receive(&mut peer),
                    ServerMessage::LoadComplete(s2c::LoadComplete {})
                );
                catalogue_fence(&mut peer);
                (peer, step())
            };

            let (mut primary, armed_at) = admit(NAME, 1, PRIMARY_ENTRY, &[17, 18]);
            assert_eq!(receive_frame(&mut primary), ASSIGN);
            let (mut secondary, _) = admit(PEER_NAME, 2, SECONDARY_ENTRY, &[19, 20]);
            queue(&mut secondary, ping());
            step();
            assert_eq!(receive_frame(&mut secondary), pong);

            let old_due = armed_at + LIFETIME;
            while frame.get() < old_due - 1 {
                step();
            }
            primary.write_all(&BANNED).unwrap();
            let (old, position) = retired.recv_timeout(TIMEOUT).unwrap();
            assert_eq!((old.identity, position), (PRIMARY_CHARACTER, PRIMARY_ENTRY));
            assert_eq!(unlinked.recv_timeout(TIMEOUT).unwrap(), old);
            assert!(observed.try_recv().is_err());
            match primary.read(&mut [0]) {
                Ok(0) => {}
                Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
                outcome => panic!("unexpected decoder-error terminal output: {outcome:?}"),
            }

            // The replacement's 04 is written on the old due frame. Its
            // first observed readiness is one frame later and can arm again.
            let (mut replacement, rearmed_at) = admit(NAME, 1, PRIMARY_ENTRY, &[17, 18]);
            assert_eq!(rearmed_at, old_due + 1);
            assert_eq!(receive_frame(&mut replacement), ASSIGN);
            let new_due = rearmed_at + LIFETIME;
            while frame.get() < new_due - 2 {
                step();
            }

            queue(
                &mut replacement,
                ClientMessage::OverheadMessage(c2s::OverheadMessage {
                    chat_type: 0,
                    language: 0,
                    message: vec![b'f'],
                    target: Vec::new(),
                    extra: Vec::new(),
                }),
            );
            assert_eq!(step(), new_due - 1);
            // This marker is ordered after any resident output on this frame.
            assert_eq!(receive_frame(&mut replacement), FRAME_MARKER);
            assert_eq!(step(), new_due);
            assert_eq!(receive_frame(&mut replacement), WITHDRAW);
            for offset in 1..=2 {
                for peer in [&mut replacement, &mut secondary] {
                    queue(peer, ping());
                }
                assert_eq!(step(), new_due + offset);
                for peer in [&mut replacement, &mut secondary] {
                    assert_eq!(receive_frame(peer), pong);
                }
            }

            stop.request_stop();
            server.join().unwrap().unwrap();
            let mut releases: Vec<_> = retired.try_iter().collect();
            releases.sort_by_key(|(peer, _)| peer.identity.0);
            let [(new, new_position), (survivor, survivor_position)] = releases.as_slice() else {
                panic!("expected both remaining peers to retire: {releases:?}");
            };
            assert_eq!(
                (new.identity, *new_position),
                (PRIMARY_CHARACTER, PRIMARY_ENTRY)
            );
            assert_ne!(new.connection, old.connection);
            assert_eq!(
                (survivor.identity, *survivor_position),
                (SECONDARY_CHARACTER, SECONDARY_ENTRY)
            );
        });
        assert_eq!(paired_positions(&app), [None, None]);
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}

#[test]
fn prepared_pair_act_timer_distinguishes_ready_late_and_rejoining_peers() {
    enum Scenario {
        Idle,
        LateReady,
        Equal,
    }

    const DUE: u32 = 6;
    const PRIMARY_ENTRY: [u16; 2] = [100, 118];
    const SECONDARY_ENTRY: [u16; 2] = [89, 117];
    const MOVED: [u16; 2] = [99, 118];
    const NEXT_ACT: PreparedActSpec = PreparedActSpec {
        environment_cycle: 4,
        environment_ticks: 258,
        eclipse: false,
        ..AUTHORED_ACT
    };
    const NEXT_TIMER: [u8; 10] = [0x53, 4, 0, 0, 0, 2, 1, 0, 0, 0];

    let data = authored_partition_archives([5, 1]);
    let paths = [
        data.path().join("primary.d2s"),
        data.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3, 4].map(|x| [x..x + 1, 0..1]);
    let queue = |peer: &mut Inbound<TcpStream>, message| {
        send(peer, message);
        catalogue_fence(peer);
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        for scenario in [Scenario::Idle, Scenario::LateReady, Scenario::Equal] {
            let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
            let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
            room.crop = [0..5, 0..1];
            room.entry = PRIMARY_ENTRY.map(i64::from);
            let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
                [&paths[0], &paths[1]],
                HASH,
                TOKEN,
                &mut archives,
                room,
                SECONDARY_ENTRY.map(i64::from),
                &partition,
            )
            .unwrap();
            let next_act = if matches!(scenario, Scenario::Equal) {
                AUTHORED_ACT
            } else {
                NEXT_ACT
            };
            app.configure_act_transition(PreparedActTransitionSpec {
                frame: NonZeroU64::new(u64::from(DUE)).unwrap(),
                cycle: next_act.environment_cycle,
                ticks: next_act.environment_ticks,
                eclipse: next_act.eclipse,
            })
            .unwrap();
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let elapsed = AtomicU64::new(0);
            let clock_samples = AtomicU64::new(0);
            let (releases, retired) = mpsc::channel();
            let (steps, walked) = mpsc::channel();
            let (state_frames, observed) = mpsc::channel();
            let (unlinks, unlinked) = mpsc::channel();
            thread::scope(|scope| {
                let server = scope.spawn(|| {
                    let owner = thread::current().id();
                    let mut observer = PairReleaseObserver {
                        app: &mut app,
                        releases,
                        steps,
                        frames: None,
                        state_frames: Some(PairFrameReport::State(state_frames, false)),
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
                let step = |expected: &[&[u8]]| {
                    elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                    let (actual, packets) = observed.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(actual, frame.replace(actual) + 1);
                    assert_eq!(
                        packets.iter().map(Vec::as_slice).collect::<Vec<_>>(),
                        expected,
                        "staged observations on frame {actual}"
                    );
                    actual
                };
                let through = |target| {
                    assert!(frame.get() <= target);
                    while frame.get() < target {
                        step(&[]);
                    }
                };
                let bootstrap = |name, unit, position, rooms: &[u16], act| {
                    let (mut peer, assigned) = begin_hosted_assignment(
                        address,
                        compression,
                        name,
                        unit,
                        Some(act),
                        |_| {},
                    );
                    for &x in rooms {
                        expect_room_visibility(&mut peer, [x, 23], true);
                    }
                    expect_reassign(&mut peer, assigned, position);
                    peer
                };
                let read_ready = |peer: &mut Inbound<TcpStream>| {
                    assert_eq!(receive_frame(peer), [0x04]);
                    // This reply follows the socket worker's 04 write receipt.
                    catalogue_fence(peer);
                };
                let finish_ready = |peer: &mut Inbound<TcpStream>| {
                    step(&[]);
                    read_ready(peer);
                    step(&[]);
                };
                let pong_both =
                    |primary: &mut Inbound<TcpStream>, secondary: &mut Inbound<TcpStream>| {
                        for peer in [&mut *primary, &mut *secondary] {
                            queue(
                                peer,
                                ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                            );
                        }
                        step(&[]);
                        let mut pong = [0; 33];
                        pong[0] = 0x8f;
                        for peer in [primary, secondary] {
                            assert_eq!(receive_frame(peer), pong);
                        }
                    };

                let mut primary = bootstrap(NAME, 1, PRIMARY_ENTRY, &[19, 20, 21], AUTHORED_ACT);
                catalogue_fence(&mut primary);
                let samples = clock_samples.load(Ordering::Acquire) + 3;
                let deadline = Instant::now() + TIMEOUT;
                while clock_samples.load(Ordering::Acquire) < samples {
                    assert!(Instant::now() < deadline, "host did not sample its clock");
                    thread::yield_now();
                }
                finish_ready(&mut primary);

                if matches!(scenario, Scenario::LateReady) {
                    through(DUE - 1);
                    let mut secondary =
                        bootstrap(PEER_NAME, 2, SECONDARY_ENTRY, &[17, 18], AUTHORED_ACT);
                    queue(&mut primary, walk_to(MOVED));
                    assert_eq!(step(&[&NEXT_TIMER]), DUE);
                    let (mover, moved_at, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(mover.identity, PRIMARY_CHARACTER);
                    assert_eq!(
                        (moved_at, motion.position, motion.destination),
                        (DUE, MOVED, None)
                    );
                    assert_eq!(receive_frame(&mut primary), NEXT_TIMER);
                    expect_room_visibility(&mut primary, [18, 23], true);
                    expect_room_visibility(&mut primary, [21, 23], false);
                    read_ready(&mut secondary);
                    assert_eq!(step(&[&NEXT_TIMER]), DUE + 1);
                    assert_eq!(receive_frame(&mut secondary), NEXT_TIMER);
                    pong_both(&mut primary, &mut secondary);
                    pong_both(&mut primary, &mut secondary);
                } else {
                    let mut secondary =
                        bootstrap(PEER_NAME, 2, SECONDARY_ENTRY, &[17, 18], AUTHORED_ACT);
                    finish_ready(&mut secondary);
                    through(DUE - 1);
                    // Neither client sends anything after its readiness fence through DUE.
                    if matches!(scenario, Scenario::Idle) {
                        assert_eq!(step(&[&NEXT_TIMER, &NEXT_TIMER]), DUE);
                        for peer in [&mut primary, &mut secondary] {
                            assert_eq!(receive_frame(peer), NEXT_TIMER);
                        }
                    } else {
                        assert_eq!(step(&[]), DUE);
                    }
                    pong_both(&mut primary, &mut secondary);
                    pong_both(&mut primary, &mut secondary);

                    if matches!(scenario, Scenario::Idle) {
                        send(&mut secondary, ClientMessage::EndGame(c2s::EndGame {}));
                        let deadline = Instant::now() + TIMEOUT;
                        let leaving = loop {
                            if let Ok(peer) = unlinked.try_recv() {
                                break peer;
                            }
                            assert!(Instant::now() < deadline, "secondary did not retire");
                            step(&[]);
                        };
                        assert_eq!(leaving.identity, SECONDARY_CHARACTER);
                        expect_leave(&mut secondary);
                        assert_eq!(
                            retired.recv_timeout(TIMEOUT).unwrap(),
                            (leaving, SECONDARY_ENTRY)
                        );
                        let mut replacement =
                            bootstrap(PEER_NAME, 2, SECONDARY_ENTRY, &[17, 18], NEXT_ACT);
                        finish_ready(&mut replacement);
                        pong_both(&mut primary, &mut replacement);
                        pong_both(&mut primary, &mut replacement);
                    }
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

#[path = "placement_tests/resident_deferral_tests.rs"]
mod resident_deferral_tests;

#[path = "placement_tests/resident_deferred_expiry_tests.rs"]
mod resident_deferred_expiry_tests;

mod paired_target_run_tests;

mod strength_allocation_tests;

mod player_emote_tests;
