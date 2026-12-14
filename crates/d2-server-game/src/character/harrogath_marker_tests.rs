//! Harrogath's town markers use the quest state at object creation.

use std::path::PathBuf;

use d2_gs::d2gs_messages::{ClientMessage, c2s};

use super::super::{LiveSave, STAT_HITPOINTS, STAT_LEVEL, STAT_MAXHP, prepare, relocate};
use super::{LiveWorld, Peer, admit_pair, quest_timer_tests::populate, shenk_larzuk_tests::load, step};
use crate::{
    character::PreparedCharacterTables,
    data_source::DataSource,
    monster::ai::UNIT_MONSTER,
    preset_resources::act45::BLOODY_FOOTHILLS,
    quest::{Request, Spawn, a5q4::HALLS_OF_PAIN, hooks::{ACT_I, ACT_V}, int, qs, real},
    world::{
        generated::{COMMITTED_MAP_SEED, HARROGATH, TOWN_LEVEL},
        object_ops::{check_waypoint, enable_waypoint, new_waypoints, operate},
    },
};

const ANYA: i32 = 0x200;
const LARZUK: i32 = 0x1ff;
const PAIN_WAYPOINT: u8 = 35;

fn town(owner_completed: bool) -> (LiveWorld, Peer) {
    let data = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let saved = |name, guid, completed: bool| {
        let empty = tables.empty_save(name, 0, true).unwrap();
        let stats = [(STAT_LEVEL, 32), (STAT_HITPOINTS, 1000 << 8), (STAT_MAXHP, 1000 << 8)];
        let bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
        let (mut admission, _) = load(&tables, name, guid, &bytes, 0);
        let mut record = [0; 48];
        record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
        let mut words = new_waypoints();
        enable_waypoint(&mut words, 30);
        if completed {
            record[usize::from(real::PRISON_OF_ICE)] = 1 << qs::COMPLETED;
            enable_waypoint(&mut words, PAIN_WAYPOINT);
        }
        admission.set_live_save(LiveSave {
            act: Some(ACT_V), quests: Some((0, record)), waypoints: Some((0, words)), ..LiveSave::default()
        });
        let (_, player) = load(&tables, name, guid, &admission.network_save().unwrap().unwrap(), 0);
        assert_eq!(player.act, ACT_V);
        assert_eq!(check_waypoint(&player.waypoints, PAIN_WAYPOINT), completed);
        player
    };
    let owner = saved("Owner", 1, owner_completed);
    let guest = saved("Guest", 2, !owner_completed);
    let (mut world, [_, guest]) = admit_pair(owner, guest, COMMITTED_MAP_SEED);
    populate(&mut world, ACT_V, HARROGATH);
    let map = &world.act_slot(ACT_V).world;
    let marker = map.objects.iter().find(|o| o.shape.init == 66).expect("Anya's town marker");
    let q = world.area.quests().unwrap();
    let data = &q.quest(int::PRISON_OF_ICE).sp.a5q3;
    assert!(data.preset_loaded);
    assert_eq!((data.preset_guid, data.preset_xy), (marker.guid, (marker.position[0], marker.position[1])));
    assert_eq!(data.anya_state, if owner_completed { 2 } else { 0 });
    (world, guest)
}

fn check_npc(world: &LiveWorld, class: i32, guid: u32) {
    let map = &world.act_slot(ACT_V).world;
    let mut presets = map.population.units.iter().filter(|u| u.monster.is_some() && u.class == class);
    let npc = presets.next().expect("town NPC created by room population");
    assert!(npc.resurrect && presets.next().is_none());
    assert_eq!(npc.guid as u32, guid);
    let mut units = world.area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == class);
    let live = units.next().expect("town NPC in the live area");
    assert!(live.resurrect && units.next().is_none());
    assert_eq!(live.guid, guid);
    assert_eq!(world.room_level(live.room.unwrap() as usize), Some(HARROGATH));
}

// Leave the room pending until the next population pass.
fn allocate(world: &mut LiveWorld, act: u8, level: i32) -> usize {
    let map = &mut world.acts[usize::from(act)].as_mut().unwrap().world;
    let room = (0..map.rooms.len()).find(|&r| map.rooms[r].level == level && !map.populated[r]).unwrap();
    world.area.map_mut().with_act_slice(map.room_base, map.rooms.len(), act, |collision| {
        map.init_room_ex(collision, room).unwrap();
    });
    room
}

fn guest_trip(other_act: bool) {
    let (mut world, guest) = town(false);
    let q = world.area.quests().unwrap();
    let siege = &q.quest(int::SIEGE).sp.a5q1;
    assert!(siege.larzuk_spawned);
    let larzuk = siege.larzuk_guid;
    let data = &q.quest(int::PRISON_OF_ICE).sp.a5q3;
    let marker = data.preset_guid;
    assert!(!data.town_anya_spawned);
    let map = &world.act_slot(ACT_V).world;
    assert_eq!(map.waypoint_id(HALLS_OF_PAIN), Some(PAIN_WAYPOINT));
    let wp = map.objects.iter().find(|o| o.shape.operate == operate::WAYPOINT && map.rooms[o.room].level == HARROGATH).unwrap();
    let (waypoint_id, room, at) = (wp.guid, map.global_room(wp.room), wp.position);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room, at)).unwrap().unwrap();
    step(&mut world);
    world.apply(guest, &ClientMessage::Waypoint(c2s::Waypoint { waypoint_id, area: HALLS_OF_PAIN as u32 }).encode());
    step(&mut world);
    let q = world.area.quests().unwrap();
    assert_eq!([q.players[0].level, q.players[1].level], [Some(HARROGATH), Some(HALLS_OF_PAIN)]);
    assert!(q.qget(0, real::PRISON_OF_ICE, qs::CANNOT_COMPLETE));
    assert!(q.qget(1, real::PRISON_OF_ICE, qs::COMPLETED));
    assert!(!q.qget(1, real::PRISON_OF_ICE, qs::CANNOT_COMPLETE));
    let quest = q.quest(int::PRISON_OF_ICE);
    assert_eq!((quest.state, quest.sp.a5q3.anya_state, quest.sp.a5q3.anya_state_extra), (6, 2, 1));

    let field = allocate(&mut world, ACT_V, BLOODY_FOOTHILLS);
    if other_act {
        let town = allocate(&mut world, ACT_I, TOWN_LEVEL);
        step(&mut world);
        assert!(world.act_slot(ACT_I).world.populated[town]);
    } else {
        // Inspect requests before the live frame can consume a deferred creation.
        world.with_frame_state(prepare).unwrap().unwrap();
        let q = world.area.quests().unwrap();
        assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(Spawn::MonsterNear { class: ANYA, .. }))));
    }
    assert!(world.act_slot(ACT_V).world.populated[field]);
    step(&mut world);
    let q = world.area.quests().unwrap();
    let data = &q.quest(int::PRISON_OF_ICE).sp.a5q3;
    assert_eq!(data.preset_guid, marker);
    assert!(data.preset_loaded && !data.town_anya_spawned && !data.portal_spawned);
    assert!(!world.area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && u.class_id == ANYA));
    assert_eq!(q.quest(int::SIEGE).sp.a5q1.larzuk_guid, larzuk);
    check_npc(&world, LARZUK, larzuk);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn halls_of_pain_guest_does_not_replay_the_loaded_town_marker() {
    guest_trip(false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn halls_of_pain_guest_keeps_anya_absent_during_same_frame_act_one_population() {
    guest_trip(true);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn completed_creator_gets_one_anya_and_larzuk_from_town_population() {
    let (mut world, _) = town(true);
    let q = world.area.quests().unwrap();
    let data = &q.quest(int::PRISON_OF_ICE).sp.a5q3;
    assert!(data.town_anya_spawned);
    let anya = data.town_anya_guid;
    let larzuk = q.quest(int::SIEGE).sp.a5q1.larzuk_guid;
    allocate(&mut world, ACT_V, BLOODY_FOOTHILLS);
    step(&mut world);
    let q = world.area.quests().unwrap();
    assert_eq!(q.quest(int::PRISON_OF_ICE).sp.a5q3.town_anya_guid, anya);
    assert_eq!(q.quest(int::SIEGE).sp.a5q1.larzuk_guid, larzuk);
    check_npc(&world, ANYA, anya);
    check_npc(&world, LARZUK, larzuk);
}
