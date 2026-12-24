//! Live join and frame updates, including games prepared on another thread from shared tables.

use std::{collections::BTreeMap, thread};

use super::{LiveData, LivePlayer, LiveWorld};
use crate::{
    data_source::DataRoot,
    egress::{
        frame::{Client, STATE_IN_GAME},
        vitals::PlayerVitals,
    },
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    seed::Seed,
};
use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};

#[path = "live_world_environment_tests.rs"]
mod environment_tests;
#[path = "live_world_send_failure_tests.rs"]
mod send_failure_tests;

const SEED: u32 = 0x1234_5678;
const FRAMES: u32 = 75;

fn data() -> std::path::PathBuf {
    std::env::var_os("D2_SERVER_TEST_DATA").map(std::path::PathBuf::from).expect("set D2_SERVER_TEST_DATA")
}

fn player(guid: u32, name: &[u8], class: u8) -> (Client, LivePlayer) {
    let client = Client {
        guid,
        class,
        char_name: name.to_vec(),
        level: 30,
        unit: Some(PlayerVitals {
            hitpoints: 400 << 8,
            max_life: 400 << 8,
            mana: 100 << 8,
            max_mana: 100 << 8,
            stamina: 90 << 8,
            max_stamina: 90 << 8,
            ..PlayerVitals::default()
        }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    let player = LivePlayer {
        native_items: None,
        client: client.clone(),
        strength: 40,
        dexterity: 25,
        vitality: 25,
        energy: 25,
        armor_class: 5,
        stat_points: 0,
        new_skills: 0,
        gold_bank: 0,
        saved_stats: Vec::new(),
        spoken: 0,
        intro2: 0,
        items: None,
        gold: 0,
        expansion: true,
        difficulty: 0,
        ladder: false,
        quest_record: [0; 48],
        hireling: None,
        act: 0,
        skills: Vec::new(),
        golem: None,
        hands: None,
        hotkeys: None,
        hireling_items: Vec::new(),
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    (client, player)
}

fn frames(nodes: Vec<Vec<u8>>, out: &mut Vec<Vec<u8>>) {
    for node in nodes {
        let mut rest = node.as_slice();
        while !rest.is_empty() {
            match s2c_frame_len(rest) {
                FrameLen::Complete(n) => {
                    out.push(rest[..n].to_vec());
                    rest = &rest[n..];
                }
                other => panic!("unexpected S2C frame {other:?} in {rest:02x?}"),
            }
        }
    }
}

/// What two players see of `world` over its first frames, and its game stream after them.
fn played(mut world: LiveWorld) -> (Vec<Vec<u8>>, Vec<Vec<u8>>, Seed, u32) {
    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    for (n, peer) in peers.into_iter().enumerate() {
        let (client, player) = player(n as u32 + 1, if n == 0 { b"First" } else { b"Second" }, n as u8 * 3);
        world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    }
    for client in &mut world.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    let (mut first, mut second) = (Vec::new(), Vec::new());
    for frame in 1..=FRAMES {
        world.frame(frame, BTreeMap::new()).unwrap();
        frames(world.flush(peers[0], false), &mut first);
        frames(world.flush(peers[1], false), &mut second);
    }
    (first, second, world.rng.game(), world.rng.map_seed())
}

fn create(data: &LiveData, root: &DataRoot, seed: u32) -> LiveWorld {
    LiveWorld::create_game(Some(data.clone()), root, true, 0, false, seed).unwrap()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn restored_town_cain_enters_before_his_marker_in_the_first_room_update() {
    use super::itemtail_tests::messages;
    use crate::{quest::{a1q4, int, qs, real}, world::generated::COMMITTED_MAP_SEED};
    use ServerMessage::{AddState, AssignNpc, NpcStop, WorldObject};

    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let (client, mut hero) = player(1, b"Guide", 1);
    hero.quest_record[usize::from(real::CAIN)] = 1 << qs::COMPLETED;
    let mut world = LiveWorld::create(&DataRoot::legacy(&data()), &hero, COMMITTED_MAP_SEED).unwrap();
    world.admit(peer, client, &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    let mut stream = world.rng.game();
    world.frame(1, BTreeMap::new()).unwrap();

    let quest = &world.area.quests().unwrap().quest(int::CAIN).sp.a1q4;
    assert!(quest.cain_saved && !quest.pending_cain && !quest.cage_made);
    let marker = quest.cain_spawn_object.unwrap();
    let units = &world.act_slot(0).world.population.units;
    let index = units.iter().position(|u| u.object.is_some() && u.guid as u32 == marker.guid).unwrap();
    let cain = &units[index + 1];
    assert_eq!((cain.class, cain.guid as u32), (a1q4::CAIN_TOWN, quest.cain_guid));
    assert!(cain.resurrect && cain.placed < units[index].placed);
    assert!(units[..index].iter().all(|u| u.monster.is_none()));
    assert_eq!(units.iter().filter(|u| u.monster.is_some() && u.class == a1q4::CAIN_TOWN).count(), 1);
    // Each preset takes one draw here, including the marker before its nested spawn.
    for unit in &units[..=index + 2] {
        assert_eq!(unit.initial_seed, stream.fork());
    }

    // The room walks its newest links first, reversing the placement order.
    let packets = messages(&mut world, peer);
    let start = packets.iter().position(|m| matches!(m, WorldObject(o) if o.unit_id == marker.guid)).unwrap();
    assert!(matches!(&packets[start..],
        [WorldObject(_), AssignNpc(npc), AddState(state), NpcStop(stop), ..]
        if i32::from(npc.class_id) == a1q4::CAIN_TOWN && [npc.unit_id, state.unit_id, stop.unit_id] == [1; 3]
    ));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_world_limits_only_open_host_flushes_with_or_without_status() {
    use crate::egress::flush::GameType;

    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let (client, player) = player(1, b"Mira", 1);
    let mut world = LiveWorld::create(&DataRoot::legacy(&data()), &player, SEED).unwrap();
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    world.flush(peer, false);

    for status in [true, false] {
        for open in [true, false] {
            // Leave room for vitals on the last node.
            for tag in 1..=7 {
                world.game.clients[0].queue_packet(&[tag; 300]);
            }
            let mut tags = Vec::new();
            let mut send = |bytes: &[u8]| {
                tags.push(bytes[0]);
                bytes.len()
            };
            let counts: &[usize] = if open { &[3, 3, 1] } else { &[7] };
            for &count in counts {
                let outcome = if open {
                    world.flush_with_game_type(peer, GameType::OpenHost, status, &mut send)
                } else {
                    world.flush_with(peer, status, &mut send)
                };
                assert_eq!(outcome.sent, count);
                assert_eq!(outcome.status_updates, status);
                assert_eq!(outcome.save_file, open);
            }
            assert_eq!(tags, [1, 2, 3, 4, 5, 6, 7]);
            assert!(!world.game.clients[0].queue.has_dispatch_head());
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_admission_refills_saved_stamina_with_set_and_socket_bonuses() {
    use std::num::NonZeroU32;

    use super::{STAT_EXPERIENCE, STAT_HITPOINTS, STAT_LEVEL, STAT_MAXHP, STAT_MAXSTAMINA, live_world_cmds::STAT_STAMINA};
    use crate::{
        character::CharacterAdmission,
        item::{
            affix::apply_affix_stats,
            drop::quality,
            generate::{PAGE_NONE, flag, mode, stat},
            ground::Loot,
            item_save_replenish_tests::{installed, make_item},
        },
        save_transfer::UploadGameSpec,
        session::{ApplicationLoad, queue_load_into},
    };

    let root = DataRoot::legacy(&data());
    let (data, tables) = installed();
    let piece = |name: &[u8], slot: u8| {
        let (index, row) = data.tables.sets.iter().enumerate().find(|(_, row)| row.name == name).expect("installed set piece");
        let mut item = make_item(&data.tables, u32::from(slot), &row.code.to_le_bytes(), mode::EQUIPMENT, PAGE_NONE, slot);
        item.quality = quality::SET;
        item.file_index = index as i32;
        apply_affix_stats(&data.tables, &mut item, 4, None);
        item
    };
    let mut helm = piece(b"Cow King's Horns", 1);
    helm.flags |= flag::SOCKETED;
    helm.set(stat::ITEM_NUMSOCKETS, 1);
    helm.socketed.push(make_item(&data.tables, 10, b"r16 ", mode::SOCKETED, PAGE_NONE, 0));
    let mut loot = Loot::new(data.clone(), 1);
    loot.inventory(0).items.extend([helm, piece(b"Cow King's Hide", 3), piece(b"Cow King's Hoofs", 9)]);

    let spec = UploadGameSpec { char_name: "Endurance", expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let empty = tables.empty_save(spec.char_name, 0, true).unwrap();
    let base = 183 << 8;
    let stats = [
        (0, 80), (1, 15), (2, 100), (3, 80), (STAT_HITPOINTS, 308 << 8), (STAT_MAXHP, 308 << 8),
        (STAT_STAMINA, 7 << 8), (STAT_MAXSTAMINA, base), (STAT_LEVEL, 40), (STAT_EXPERIENCE, 19_235_252),
    ];
    let saved = tables.write_with_carried_and_stats(&empty, true, &loot.carried_item_list(0), &stats).unwrap();
    let mut admission = CharacterAdmission::from_network_save(&saved, &spec, &tables).unwrap().unwrap();
    let unit_id = NonZeroU32::new(1).unwrap();
    let bootstrap = match admission.load_for_peer(unit_id).unwrap() {
        ApplicationLoad::Ready(messages) | ApplicationLoad::ReadyGrouped(messages) | ApplicationLoad::ReadyQueued(messages) => messages,
        ApplicationLoad::Refused(error) => panic!("load refused: {error:?}"),
    };
    let player = admission.live_player(unit_id).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut world = LiveWorld::create(&root, &player, 1).unwrap();
    world.admit(peer, player.client.clone(), &player, &bootstrap, admission.load_priming_at(), &queue_load_into).unwrap();

    // The full set adds 100 stamina. The socketed Io adds 10 vitality, worth 10 stamina for an Amazon.
    let expected = base + ((100 + 10) << 8);
    let unit = world.area.st.units.iter().find(|unit| unit.client == Some(0)).unwrap();
    assert_eq!(unit.base_stats()[&STAT_MAXSTAMINA], base);
    assert_eq!((unit.stat(STAT_STAMINA), unit.stat(STAT_MAXSTAMINA)), (expected, expected));
    let vitals = world.game.clients[0].unit.unwrap();
    assert_eq!((vitals.stamina, vitals.max_stamina), (expected, expected));

    let mut packets = Vec::new();
    frames(world.game.clients[0].queue.chain(), &mut packets);
    let initial = packets.iter().find(|p| matches!(p[0], 0x95 | 0x18)).expect("initial vitals");
    let ServerMessage::Vitals(update) = ServerMessage::decode(initial).unwrap() else {
        panic!("expected unplaced vitals without potion predictions");
    };
    assert_eq!((update.x, update.y, update.stamina), (0, 0, (expected >> 8) as u16));
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn day_night_objects_use_the_act_one_period_on_the_due_frame() {
    use crate::{act_environment::{ActEnvironment, ORDINARY}, object_timers::slot};

    let mut live = LiveWorld::create_game(None, &DataRoot::legacy(&data()), true, 0, false, 1).unwrap();
    live.ensure_act(0).unwrap();
    live.ensure_act(1).unwrap();
    // The installed table has no initializer 10. Schedule its event on fires
    // with all three modes so both acts exercise the live timer dispatch.
    const FIRE: i32 = 39;
    let create_in_town = |live: &mut LiveWorld, act: u8| {
        let world = &mut live.acts[usize::from(act)].as_mut().unwrap().world;
        let at = world.rooms[0].origin.map(|tile| tile * 5 + 2);
        let guid = live.area.map_mut().with_act_slice(world.room_base, world.rooms.len(), act, |map| {
            world.create_object(map, FIRE, at, 0, 0).unwrap()
        });
        world.set_object_event(guid, slot::DAY_NIGHT, 60);
        guid
    };
    let town = create_in_town(&mut live, 0);
    let other = create_in_town(&mut live, 1);
    let timers = |live: &LiveWorld, act: u8, guid: u32| {
        live.act_slot(act).world.object_events.iter()
            .filter(|e| e.guid == guid)
            .map(|e| (e.kind, e.at))
            .collect::<Vec<_>>()
    };
    assert_eq!(timers(&live, 0, town), [(slot::DAY_NIGHT, 60)]);
    assert_eq!(timers(&live, 1, other), [(slot::DAY_NIGHT, 60)]);
    let control = live.act_slot(0).world.population.control.read();

    // The threshold itself is still period zero. The next tick enters period one.
    let env = &mut live.act_slot_mut(0).env;
    env.ticks = ORDINARY[3].length * env.time_rate - 1;
    live.frame(59, BTreeMap::new()).unwrap();
    assert_eq!(live.act_slot(0).world.object(town).unwrap().mode, 0);
    live.frame(60, BTreeMap::new()).unwrap();
    assert_eq!((live.act_slot(0).env.period, live.act_slot(1).env.period), (1, 0));
    for (act, guid) in [(0, town), (1, other)] {
        let object = live.act_slot(act).world.object(guid).unwrap();
        assert_eq!(object.mode, 1);
        let open = 60 + (object.shape.frame_cnt[1] >> 8) + 1;
        assert_eq!(timers(&live, act, guid), [(slot::OPEN, open), (slot::DAY_NIGHT, 1060)]);
    }

    live.act_slot_mut(0).env = ActEnvironment::new();
    live.frame(1060, BTreeMap::new()).unwrap();
    for (act, guid) in [(0, town), (1, other)] {
        assert_eq!(live.act_slot(act).world.object(guid).unwrap().mode, 0);
        assert_eq!(timers(&live, act, guid), [(slot::DAY_NIGHT, 2060)]);
    }
    assert_eq!(live.act_slot(0).world.population.control.read(), control);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn town_join_regenerates_mana_and_reports_each_whole_point() {
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let (_, mut sorceress) = player(1, b"Mira", 1);
    let unit = sorceress.client.unit.as_mut().unwrap();
    unit.hitpoints = 5 << 8;
    unit.max_life = 40 << 8;
    unit.mana = 10 << 8;
    unit.max_mana = 90 << 8;
    let mut world = LiveWorld::create(&DataRoot::legacy(&data()), &sorceress, 3).unwrap();
    world.admit(peer, sorceress.client.clone(), &sorceress, &[], None, &crate::session::queue_load_into).unwrap();

    // Allow one idle status interval after the tenth whole point, before the next point.
    const RECOVERY: u32 = (90 << 8) / (120 * 25);
    let last_frame = (10_u32 << 8).div_ceil(RECOVERY) + 20;
    let mut packets = Vec::new();
    for frame in 1..=last_frame {
        world.frame(frame, BTreeMap::new()).unwrap();
        let unit = world.game.clients[0].unit.as_ref().unwrap();
        assert_eq!(unit.mana, (10 << 8) + (RECOVERY * frame) as i32, "frame {frame}");
        frames(world.flush(peer, true), &mut packets);
    }
    let mut mana = Vec::new();
    for packet in packets.iter().filter(|p| matches!(p[0], 0x95 | 0x18)) {
        let ServerMessage::Vitals(v) = ServerMessage::decode(packet).unwrap() else {
            panic!("natural recovery should not change potion predictions");
        };
        assert_eq!((v.life, v.stamina), (5, 90));
        assert_eq!((v.x, v.y) == (0, 0), mana.is_empty(), "only the join primes before placement");
        mana.push(v.mana);
    }
    assert_eq!(mana, (10..=20).collect::<Vec<_>>());
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn player_room_order_changes_only_on_entry_even_within_one_frame() {
    let root = DataRoot::legacy(&data());
    let mut world = create(&LiveData::load(&root, true, 0).unwrap(), &root, SEED);
    for (n, name) in [(1, b"First".as_slice()), (2, b"Second".as_slice())] {
        let peer = Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) };
        let (client, player) = player(u32::from(n), name, 0);
        world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    }
    let snapshot = |world: &LiveWorld| super::players(&world.slots, &world.game, &world.area, &world.act_slot(0).world);
    let before = snapshot(&world);
    assert!(before[0].room_link < before[1].room_link);
    let room = before[0].room.unwrap();
    let act = &world.acts[0].as_ref().unwrap().world;
    let other = *act.adjacent(room).iter().find(|&&id| id != room).unwrap();
    let positions = [room, other].map(|id| act.rooms[id].origin.map(|tile| (5 * tile + 1) as u32));
    let mut move_to = |[x, y]: [u32; 2], destination: usize| {
        world.game.clients[0].unit.as_mut().unwrap().position = (x, y);
        world.with_frame_state(|state, area, game| super::sync_walker_position(state, area, game, 0)).unwrap();
        let after = snapshot(&world);
        assert_eq!(after[0].room, Some(destination));
        assert_eq!(after[1].room_link, before[1].room_link);
        after[0].room_link
    };
    assert_eq!(move_to(positions[0], room), before[0].room_link);
    let crossing = move_to(positions[1], other);
    assert!(crossing > before[1].room_link);
    assert!(move_to(positions[0], room) > crossing);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn the_act_two_clock_changes_after_the_ordinary_report_and_resumes_at_the_altar() {
    use crate::{
        quest::{TimerFn, int, qs, real, set},
        world::object_ops::operate,
    };
    use d2_gs::d2gs_messages::s2c;

    fn reports(world: &mut LiveWorld, peer: Peer) -> Vec<ServerMessage> {
        let mut packets = Vec::new();
        frames(world.flush(peer, false), &mut packets);
        packets.iter()
            .filter_map(|packet| match ServerMessage::decode(packet) {
                Ok(message @ ServerMessage::ActTimer(_)) => Some(message),
                Ok(ServerMessage::QuestItemState(state)) if state.quest == int::TAINTED_SUN => Some(ServerMessage::QuestItemState(state)),
                _ => None,
            })
            .collect()
    }

    let timer = |index, ticks, eclipse| ServerMessage::ActTimer(s2c::ActTimer { index, ticks, eclipse });
    let status = |flags, state| ServerMessage::QuestItemState(s2c::QuestItemState { quest: int::TAINTED_SUN, flags, state, value: 0 });
    let [actor, veteran, observer] = [1, 2, 3].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    let mut world = LiveWorld::create_game(None, &DataRoot::legacy(&data()), true, 0, false, 1).unwrap();
    for (peer, guid, name, act) in [(actor, 1, b"First", 1), (veteran, 2, b"Elder", 1), (observer, 3, b"Third", 0)] {
        let (client, mut hero) = player(guid, name, 0);
        hero.act = act;
        if peer == veteran {
            set(&mut hero.quest_record, real::TAINTED_SUN, qs::COMPLETED);
        }
        world.admit(peer, client, &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    }
    for client in &mut world.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    world.frame(19, BTreeMap::new()).unwrap();
    for peer in [actor, veteran, observer] {
        world.flush(peer, false);
    }

    // Put the ordinary drift report and the late darkness check on the same frame.
    world.act_slot_mut(1).env.ticks = 17 * 128 - 1;
    world.area.quests_mut().unwrap().add_timer(int::TAINTED_SUN, TimerFn::CheckDarkness, 0);
    world.frame(20, BTreeMap::new()).unwrap();
    assert_eq!(reports(&mut world, actor), [timer(2, 17 * 128, 0), status(0, 1), timer(5, 0, 1), status(0x10, 0)]);
    // Completion suppresses the general status update only.
    assert_eq!(reports(&mut world, veteran), [timer(2, 17 * 128, 0), timer(5, 0, 1), status(0x10, 0)]);
    assert!(reports(&mut world, observer).is_empty());
    let env = world.act_slot(1).env;
    assert_eq!((env.eclipse, env.time_index, env.ticks, env.time_rate, env.last_base_time), (true, 0, 1200, 4, 17));
    world.frame(21, BTreeMap::new()).unwrap();
    assert_eq!(reports(&mut world, actor), [timer(1, 0, 1)]);
    assert_eq!(reports(&mut world, veteran), [timer(1, 0, 1)]);
    assert!(reports(&mut world, observer).is_empty());

    // Populate Claw Viper Temple Level 2 and dispatch its altar after the approach check.
    let map = &mut world.acts[1].as_mut().unwrap().world;
    world.area.map_mut().with_act_slice(map.room_base, map.rooms.len(), 1, |collision| {
        for room in 0..map.rooms.len() {
            if map.rooms[room].level == 0x3d {
                map.init_room_ex(collision, room).unwrap();
            }
        }
    });
    world.frame(22, BTreeMap::new()).unwrap();
    let map = &world.act_slot(1).world;
    let altar = map.objects.iter().find(|o| o.shape.operate == operate::TAINTED_SUN_ALTAR).expect("temple altar").guid;
    assert_eq!(world.area.quests().unwrap().quest(int::TAINTED_SUN).sp.sun.viper_guid, Some(altar));
    assert!(!world.game.object_updates.iter().any(|update| update.object_guid == Some(altar)),
        "committing the eclipse must not queue a second altar update after population");
    assert_eq!(reports(&mut world, actor), [status(0, 1), timer(5, 0, 1), status(0x10, 0)]);
    assert_eq!(reports(&mut world, veteran), [timer(5, 0, 1), status(0x10, 0)]);
    assert!(reports(&mut world, observer).is_empty());
    world.with_frame_state(|state, area, game| super::operate_world_object(state, area, game, 0, altar)).unwrap().unwrap();
    let env = world.act_slot(1).env;
    assert_eq!((env.eclipse, env.time_index, env.ticks, env.time_rate), (false, 2, 0, 128));
    assert_eq!(world.act_slot(1).world.object(altar).unwrap().mode, 1);
    let quests = world.area.quests().unwrap();
    assert_eq!(quests.quest(int::TAINTED_SUN).state, 4);
    assert!(quests.qget(0, real::TAINTED_SUN, qs::REWARD_AWAITS));
    assert_eq!(reports(&mut world, actor), [timer(2, 0, 0)]);
    assert_eq!(reports(&mut world, veteran), [timer(2, 0, 0)]);
    // A player outside Act II may receive a quest lockout, never its daylight report.
    assert!(!reports(&mut world, observer).iter().any(|m| matches!(m, ServerMessage::ActTimer(_))));
    world.frame(23, BTreeMap::new()).unwrap();
    assert_eq!(world.act_slot(1).env.ticks, 1);
    assert!(!world.act_slot(0).env.eclipse);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn a_world_built_ahead_is_the_world_its_game_builds() {
    // A root of its own (the legacy layout ignores the build flag) reads everything itself.
    let own = DataRoot::legacy(&data()).with_unverified_build(true);
    let alone = played(create(&LiveData::load(&own, true, 0).unwrap(), &own, SEED));

    let root = DataRoot::legacy(&data());
    root.share_reads();
    let live = LiveData::load(&root, true, 0).unwrap();

    // Another game runs on the shared tables and stores while the next one is built ahead on
    // its own thread, then handed to the thread that runs it.
    let other = create(&live, &root, SEED ^ 0x5555);
    let ahead = thread::scope(|scope| scope.spawn(|| create(&live, &root, SEED)).join().unwrap());
    let ahead = played(ahead);
    assert!(!alone.0.is_empty() && !alone.1.is_empty());
    assert_eq!(alone.0, ahead.0, "the first player's packets");
    assert_eq!(alone.1, ahead.1, "the second player's packets");
    assert_eq!((alone.2, alone.3), (ahead.2, ahead.3), "the game stream and the map word");
    drop(other);
}
