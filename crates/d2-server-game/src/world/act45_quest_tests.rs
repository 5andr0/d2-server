//! Act IV and V quest object initialization (48, 55, 56, 62..=79) and live quest events.

use std::collections::BTreeMap;

use crate::egress::frame::{Client, Game};
use crate::object_timers::slot;

use super::{
    act45_live,
    generated::{
        COMMITTED_MAP_SEED, HARROGATH, PANDEMONIUM_FORTRESS, World, WorldSource,
    },
    object_effects::{self, QuestWorldSeeds},
    object_ops::{OperateContext, operate},
    tests::{GAME, installed, start},
};
use crate::{
    item::{
        equip::body,
        generate::{Item, Named, flag, mode as item_mode},
        ground::{Loot, LootData},
    },
    monster::{
        ai::{UNIT_MONSTER, UNIT_PLAYER},
        live::{Area, PlayerSpec, stat},
    },
    preset_resources::{
        act1_town::moor_border::room_population::QuestObjectView,
        act45::{
            ARREAT_SUMMIT, BLOODY_FOOTHILLS, CHAOS_SANCTUARY, FRIGID_HIGHLANDS,
            NIHILATHAKS_TEMPLE, PLAINS_OF_DESPAIR, RIVER_OF_FLAME,
        },
    },
    quest::{Quests, Request, Seeds, Target, a4q1, a4q2, a4q3, a5q1, a5q2, a5q3, a5q4, a5q5, a5q6, code, get, hooks as qhooks, int, qs, real, unit as qunit},
    seed::Seed,
};

#[path = "colossal_tests.rs"]
mod colossal_tests;

#[path = "colossal_inactive_tests.rs"]
mod colossal_inactive_tests;

#[path = "departure_tests.rs"]
mod departure;

#[path = "gidbinn_population_tests.rs"]
mod gidbinn_population_tests;

#[path = "guardian_population_tests.rs"]
mod guardian_population_tests;

#[path = "jerhyn_departure_tests.rs"]
mod jerhyn_departure;
#[path = "npc_search_tests.rs"]
mod npc_search_tests;

#[path = "prisoner_tests.rs"]
mod prisoner_tests;

#[path = "siege_preset_tests.rs"]
mod siege_presets;

#[path = "summit_death_tests.rs"]
mod summit_death_tests;

#[path = "temple_portal_tests.rs"]
mod temple_portal_tests;
#[path = "thawed_anya_tests.rs"]
mod thawed_anya_tests;

struct TestNoSeeds;
impl Seeds for TestNoSeeds {
    fn player_seed(&mut self, _client: usize) -> Option<&mut Seed> {
        None
    }
}

fn make_test_item(guid: u32, class_id: i32, item_code: u32, mode: u8, page: u8, body_loc: u8) -> Item {
    Item {
        guid,
        class_id,
        code: item_code,
        item_type: 0,
        quality: 2,
        file_index: 0,
        item_level: 1,
        version: 0x65,
        flags: 0,
        mode,
        page,
        previous_page: 0,
        body_loc,
        pos: (0, 0),
        seed: Seed::from_words(1, 666),
        item_seed: Seed::from_words(1, 666),
        init_seed: 1,
        mod_seed: 1,
        stats: BTreeMap::new(),
        variant: 0,
        prefixes: [0; 3],
        suffixes: [0; 3],
        rare_prefix: 0,
        rare_suffix: 0,
        auto_magic: 0,
        mods: Vec::new(),
        action_stamp: 0,
        unported: Vec::new(),
        socketed: Vec::new(),
        native: None,
        named: Named::default(),
    }
}

fn equip_test_item(area: &mut Area, player: u32, guid: u32, item_code: u32, loc: u8) {
    let wearer = crate::monster::live::combat::item_bridge::wearer(&area.st, player);
    let loot = area.st.loot.as_mut().unwrap();
    let class = loot.data.tables.class_from_code(item_code).unwrap();
    let mut item = make_test_item(guid, class, item_code, item_mode::CONTAINER, 0, 0);
    item.item_type = loot.data.tables.item(class).unwrap().item_type();
    item.flags |= flag::IDENTIFIED;
    loot.inventory(0).items.push(item);
    assert!(loot.equip_stored_item(0, guid, loc, &wearer));
}

/// Build a live `Area` + `Game` + `Quests` attached to `world`, with one player (`client = 0`)
/// placed in `room` at `pos` at `char_level`.
fn live_harness(
    data: &mut crate::data_source::DataSource,
    world: &mut World<'_>,
    room: usize,
    pos: [i32; 2],
    char_level: i32,
    expansion: bool,
    difficulty: u8,
) -> (Area, Game) {
    let loot_data = std::sync::Arc::new(LootData::load(data).expect("LootData"));
    let (rules, classes) = world.roster_rules().expect("roster_rules");
    let map = world.map.take().expect("map");
    let player_guid = 100u32;
    let mut game = Game::default();
    let mut client = Client::default();
    client.guid = player_guid;
    client.class = 0;
    client.level = char_level as u16;
    client.connection_state = crate::egress::frame::STATE_IN_GAME;
    client.room = Some(room as u32);
    client.unit_room = Some(room as u32);
    client.basics.x = pos[0] as u16;
    client.basics.y = pos[1] as u16;
    client.unit = Some(crate::egress::vitals::PlayerVitals {
        position: (pos[0] as u32, pos[1] as u32),
        ..crate::egress::vitals::PlayerVitals::default()
    });
    game.clients.push(client);

    let spec = PlayerSpec {
        client: 0,
        strength: 30,
        dexterity: 25,
        armor_class: 10,
        tohit: 0,
        tohit_factor: 5,
        seed: (0x1234_5678, 666),
        vitality: 25,
        energy: 15,
        stats: &[],
    };
    let mut area = Area::with_map(rules, classes, &game, &[spec], &[], world.region(), map);
    area.st.loot = Some(Loot::new(loot_data, 5000));
    let mut quests = Quests::new(0x2468_ACE1, expansion, difficulty);
    for (r, entry) in world.rooms.iter().enumerate() {
        quests.room_levels.insert(r as u32, entry.level);
        quests
            .adjacent_rooms
            .insert(r as u32, world.near(r).iter().map(|&n| n as u32).collect());
    }
    let p_idx = quests.add_player(0, player_guid, 0, crate::egress::frame::NO_PARTY, [0u16; 48]);
    quests.players[p_idx].room = Some(room as u32);
    quests.players[p_idx].level = Some(world.rooms[room].level);
    quests.players[p_idx].x = pos[0];
    quests.players[p_idx].y = pos[1];
    quests.players[p_idx].char_level = char_level;
    quests.on_player_join(p_idx, 0, &mut TestNoSeeds);
    quests.drain();
    quests.requests.clear();
    area.set_quests(quests);

    let player_unit = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    area.st.units[player_unit as usize].set(stat::LEVEL, char_level);
    let exp_cur = area.st.rules.experience.line_level(0, (char_level - 1).max(0));
    area.st.units[player_unit as usize].set(stat::EXPERIENCE, exp_cur as i32);
    area.st.units[player_unit as usize].set(stat::HITPOINTS, 400 << 8);
    area.st.units[player_unit as usize].set(stat::MAXHP, 400 << 8);
    if let Some(vitals) = game.clients[0].unit.as_mut() {
        vitals.experience = exp_cur;
        vitals.hitpoints = 400 << 8;
        vitals.max_life = 400 << 8;
    }

    (area, game)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn ancients_partial_experience_keeps_the_last_threshold_gain() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 80, true, 0);
    let player = area.st.units.iter().position(|u| u.kind == UNIT_PLAYER).unwrap();
    let threshold = area.st.rules.experience.line_level(0, 80);
    let reward = 1_400_000;
    assert!(threshold - area.st.rules.experience.line_level(0, 79) > reward);
    assert!(area.st.rules.experience.line_level(0, 81) - threshold > reward);
    // A partial award leaves the previous gain intact. When a level is crossed,
    // only the experience needed to cross it replaces that gain.
    for (gap, expected_level, last) in [(reward + 1, 80, 37), (1_000, 81, 1_000)] {
        let start = threshold - gap;
        area.st.units[player].set(stat::EXPERIENCE, start as i32);
        area.st.units[player].set(stat::LASTEXP, 37);
        let request = Request::AncientsExperience { client: 0, amount: reward };
        let pending = game.clients[0].changed_stats.clone();
        assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &request).unwrap());
        assert_eq!(game.clients[0].changed_stats, pending);
        let unit = &area.st.units[player];
        assert_eq!(unit.stat(stat::LEVEL), expected_level);
        assert_eq!(unit.stat(stat::EXPERIENCE) as u32, start + reward);
        assert_eq!(unit.stat(stat::LASTEXP), last);
        assert_eq!(game.clients[0].unit.unwrap().experience, start + reward);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn highlands_red_portal_timer_holds_both_ends_of_the_abaddon_link() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    let room = world.rooms.iter().position(|r| r.level == FRIGID_HIGHLANDS).unwrap();
    world.init_room_ex(area.map_mut(), room).unwrap();
    let at = world.rooms[room].origin.map(|v| v * 5 + 2);
    let guid = world.create_object(area.map_mut(), super::portal::RED_PORTAL, at, room, 1).unwrap();
    assert!(world.object_events.iter().any(|e| e.guid == guid && e.kind == slot::RED_PORTAL && e.at == world.frame + 1));
    assert!(!world.portal_hold[room]);
    step_object_events(&mut world, &mut area, &mut game, 1);
    let back = world.object(world.object(guid).unwrap().pair.unwrap()).unwrap();
    assert_eq!(world.rooms[back.room].level, 125);
    assert_eq!(back.pair, Some(guid));
    assert!(world.portal_hold[room] && world.portal_hold[back.room]);
}

#[test]
fn preset_map_ai_waits_for_each_quest_npc_and_transfers_only_once() {
    use crate::quest::UnitRef;

    let mut quests = Quests::new(7, true, 0);
    let object = |class| Target { class, unit_type: qunit::OBJECT, ..Default::default() };
    let monster = |guid| UnitRef { unit_type: qunit::MONSTER, guid };
    let town = vec![(1, 21, 32), (2, 23, 34)];
    let placeholder = vec![(3, 41, 52)];
    let standard = vec![(1, 61, 72)];
    qhooks::preset_object_load(&mut quests, object(0x1cb), town.clone());
    qhooks::preset_object_load(&mut quests, object(0x1cb), Vec::new());
    qhooks::preset_object_load(&mut quests, object(0x1cd), placeholder.clone());
    qhooks::preset_object_load(&mut quests, object(0x21f), standard.clone());
    assert!(quests.requests.is_empty());

    let mut view = QuestObjectView::default().act45;
    act45_live::pull_act45_view(&mut view, &quests);
    view.a5q3_rescued_anya_alive = true;
    view.a5q3_rescued_anya_guid = 11;
    act45_live::push_act45_view(&mut view, &mut quests);
    assert_eq!(quests.requests, [Request::TransferMapAi { unit: monster(11), positions: placeholder }]);
    quests.requests.clear();
    view.a5q3_town_anya_spawned = true;
    view.a5q3_town_anya_guid = 12;
    act45_live::push_act45_view(&mut view, &mut quests);
    assert_eq!(quests.requests, [Request::TransferMapAi { unit: monster(12), positions: town }]);
    quests.requests.clear();
    let larzuk = Target { guid: 13, unit_type: qunit::MONSTER, class: 0x1ff, ..Default::default() };
    quests.units.insert(larzuk.unit(), larzuk);
    view.a5q1_larzuk_spawned = true;
    view.a5q1_larzuk_guid = larzuk.guid;
    act45_live::push_act45_view(&mut view, &mut quests);
    qhooks::preset_object_load(&mut quests, object(0x21f), vec![(1, 91, 92)]);
    assert_eq!(quests.requests, [Request::TransferMapAi { unit: larzuk.unit(), positions: standard }]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn lethal_hits_on_generated_highlands_doors_credit_the_prisoners_in_range() {
    use crate::monster::live::{Event, distance_between};
    use super::object_ops::collision_distance;

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    area.st.combat.rules = Some((*world.combat).clone());
    area.map_mut().room_acts = vec![4; world.rooms.len()];
    game.clients[0].act = Some(4);
    populate_level(&mut world, &mut area, &mut game, FRIGID_HIGHLANDS);
    world.push_rooms(&mut area);
    let killer = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    let doors: Vec<_> = area.st.units.iter()
        .filter(|u| u.kind == UNIT_MONSTER && u.class_id == 0x1B2 && u.room.is_some_and(|r| world.rooms[r as usize].level == FRIGID_HIGHLANDS))
        .map(|u| (u.id, u.guid, u.room.unwrap() as usize, u.pos))
        .collect();
    assert!(!doors.is_empty());
    let remaining = a5q2::remaining_prisoners(&area.quests().unwrap().quest(int::RESCUE).sp.a5q2);
    let mut expected = Vec::new();
    let mut missed_by_grid = false;
    for (victim, guid, room, (x, y)) in doors {
        let q = area.quests().unwrap();
        let door = q.unit(qunit::MONSTER, guid).unwrap();
        assert!(q.attached[&door.unit()].contains(&int::RESCUE));
        // Use the independent object interaction calculation on the original spawn positions.
        let width = i32::from(area.st.class_rules(victim).class.size_x);
        for u in &area.st.units {
            if u.kind != UNIT_MONSTER || u.class_id != a5q2::PRISONER || u.dead()
                || !u.room.is_some_and(|r| world.near(room).contains(&(r as usize)))
            {
                continue;
            }
            let size = i32::from(area.st.class_rules(u.id).class.size_x);
            if collision_distance([x, y], [width; 2], [u.pos.0, u.pos.1], [size; 2]) < 15 {
                assert!(a5q2::find_group(&q.quest(int::RESCUE).sp.a5q2, u.guid).is_some());
                expected.push(u.guid);
                missed_by_grid |= distance_between(((x, y), 2), (u.pos, 2)) >= 15;
            }
        }
        move_player(&mut area, &mut game, killer, room, [x + 2, y]);
        assert!(area.monster_hitpoints(victim) > 0);
        area.hit_quest_monster(killer, victim, 10_000 << 8);
        assert_eq!(area.monster_hitpoints(victim), 0);
        assert!(area.st.events.contains(&Event::Kill { frame: game.frame, victim, killer }));
        let hold = Request::RoomPortalFlag { room: room as u32, on: true };
        assert!(area.quests().unwrap().requests.contains(&hold));
        assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &hold).unwrap());
        assert!(world.portal_hold[room]);
        let rescue = &area.quests().unwrap().quest(int::RESCUE).sp.a5q2;
        assert_eq!(rescue.freed, expected.len() as i32);
        assert_eq!(a5q2::remaining_prisoners(rescue), remaining - expected.len() as u16);
        let mut actual = rescue.wussie_guids.clone();
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
    }
    assert!(missed_by_grid, "a generated prisoner must distinguish the two distance checks");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn prisoner_ai_opens_one_escape_portal_without_the_kill_list() {
    use crate::monster::ai::mode;

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let room = source.start.room;
    let pos = world.rooms[room].origin.map(|v| v * 5 + 18);
    let (mut area, mut game) = live_harness(&mut data, &mut world, room, pos, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, FRIGID_HIGHLANDS);
    let rescue = &area.quests().unwrap().quest(int::RESCUE).sp.a5q2;
    let guid = rescue.prisoner_guids.iter().flatten().copied().next().unwrap();
    let group = a5q2::find_group(rescue, guid).unwrap();
    let door = prisoner_tests::spawn_door(&mut world, &mut area, &mut game, group);
    // A dead door is visible to the AI even without a monster-killed callback.
    area.set_quest_monster_mode(door.guid, mode::DEAD);
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, door.room.unwrap() as usize, [door.x, door.y]);
    world.push_rooms(&mut area);
    act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |_, _| {});
    let before = world.objects.iter().filter(|o| o.class == 0xBD).count();
    for _ in 0..2 {
        prisoner_tests::think(&mut area, guid);
    }
    assert!(area.quests().unwrap().quest(int::RESCUE).sp.a5q2.wussie_guids.is_empty());
    act45_live::tick_barricade_prisoners(&mut world, &mut area, &mut game);
    let q = area.quests().unwrap();
    let portal = a5q2::find_barricade_portal(q, guid).unwrap();
    let object = world.object(portal.guid).unwrap();
    assert_eq!(object.position, [door.x + 2, door.y]);
    assert!(world.portal_hold[object.room]);
    assert_eq!(world.objects.iter().filter(|o| o.class == 0xBD).count(), before + 1);
    assert!(q.quest(int::RESCUE).sp.a5q2.group_complete[group]);
    assert!(q.qget(0, real::RESCUE, qs::STEP4));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn frozen_river_marker_creates_the_ice_used_by_both_anya_thaw_passes() {
    use crate::quest::TimerFn;
    use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, 114);
    let marker = world.objects.iter().find(|o| o.class == 460 && world.rooms[o.room].level == 114)
        .expect("Frozen River marker").clone();
    assert_eq!(marker.shape.init, 67);
    assert_eq!(area.quests().unwrap().quest(int::PRISON_OF_ICE).sp.a5q3.anya_start_object_guid, marker.guid);
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, marker.room, marker.position);
    let activations = |world: &World<'_>| world.object_events.iter()
        .filter(|e| e.guid == marker.guid && e.kind == slot::QUEST_ACTIVATION)
        .map(|e| e.at).collect::<Vec<_>>();
    assert_eq!(activations(&world), [world.frame + 25]);
    step_object_events(&mut world, &mut area, &mut game, 24);
    assert!(!world.objects.iter().any(|o| o.class == 558));
    let before: usize = game.clients[0].queue.chain().iter().map(Vec::len).sum();
    step_object_events(&mut world, &mut area, &mut game, 1);
    assert!(activations(&world).is_empty());
    let quest = area.quests().unwrap().quest(int::PRISON_OF_ICE);
    let ice = quest.sp.a5q3.frozen_object_guid;
    assert!(quest.sp.a5q3.frozen_object_spawning);
    assert_eq!(quest.sp.a5q3.frozen_preset_guid, ice);
    assert_eq!(quest.prev, 2);
    assert!(!world.population.quest_view.act45.a5q3_notify_prev2);
    let block = world.object(ice).unwrap();
    assert_eq!((block.class, block.shape.init, block.room, block.position), (558, 74, marker.room, marker.position));
    assert_eq!(world.objects.iter().filter(|o| o.class == 558).count(), 1);
    let update = game.object_updates.iter().find(|u| u.object_guid == Some(ice)).unwrap();
    assert_eq!(update.packets.len(), 1);
    assert!(matches!(ServerMessage::decode(&update.packets[0]),
        Ok(ServerMessage::WorldObject(assignment)) if assignment.unit_id == ice));
    let bytes = game.clients[0].queue.chain().concat();
    let mut rest = &bytes[before..];
    let mut updates = 0;
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("incomplete marker packet") };
        let (packet, tail) = rest.split_at(size);
        rest = tail;
        if let Ok(ServerMessage::QuestItemState(state)) = ServerMessage::decode(packet)
            && state.quest == int::PRISON_OF_ICE
        {
            assert_eq!((state.state, state.flags), (2, 0));
            updates += 1;
        }
    }
    assert_eq!(updates, 1);

    // The next room refresh must preserve the identity recorded by the live initializer.
    act45_live::pull_act45_view(&mut world.population.quest_view.act45, area.quests().unwrap());
    assert_eq!(world.population.quest_view.act45.a5q3_frozen_preset_guid, ice);
    act45_live::push_act45_view(&mut world.population.quest_view.act45, area.quests_mut().unwrap());
    let potion = code(b"ice ");
    let loot = area.st.loot.as_mut().unwrap();
    let class = loot.data.tables.class_from_code(potion).unwrap();
    loot.inventory(0).items.push(make_test_item(7010, class, potion, item_mode::CONTAINER, 0, 0));
    assert!(!world.portal_hold[marker.room]);
    operate_and_drain(&mut world, &mut area, &mut game, ice);
    assert!(world.portal_hold[marker.room]);
    assert!(!area.st.loot.as_mut().unwrap().inventory(0).items.iter().any(|i| i.guid == 7010));
    let timers = |area: &Area| area.quests().unwrap().timers.iter().filter(|t| {
        t.quest == int::PRISON_OF_ICE && t.callback == TimerFn::Quest(a5q3::TIMER_TRANSFORM)
    }).count();
    let thawed = |area: &Area| area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == 527)
        .map(|u| u.guid).collect::<Vec<_>>();
    let quest = area.quests().unwrap().quest(int::PRISON_OF_ICE);
    assert_eq!(quest.prev, 5);
    assert!(quest.sp.a5q3.transform_complete);
    assert_eq!(quest.sp.a5q3.transform_step, 0);
    assert_eq!(timers(&area), 1);
    for tick in 1..=2 {
        act45_live::process_quest_timers(&mut world, &mut area, &mut game, tick * 800);
    }
    assert_eq!(area.quests().unwrap().quest(int::PRISON_OF_ICE).sp.a5q3.transform_step, 1);
    assert_eq!(world.object(ice).unwrap().mode, 2);
    assert!(world.object(ice).unwrap().stamp.is_none());
    assert!(thawed(&area).is_empty());
    assert_eq!(timers(&area), 1);
    for tick in 3..=4 {
        act45_live::process_quest_timers(&mut world, &mut area, &mut game, tick * 800);
    }
    let data = &area.quests().unwrap().quest(int::PRISON_OF_ICE).sp.a5q3;
    assert_eq!(data.transform_step, 2);
    assert!(data.anya_transformed && !data.transform_complete);
    assert_eq!(thawed(&area), [data.thawed_anya_guid]);
    assert!(world.object(ice).is_none());
    assert!(world.portal_hold[marker.room]);
    assert_eq!(timers(&area), 0);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn anya_reward_retries_the_missing_hell_necromancer_item() {
    check_anya_reward(false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn frozen_river_marker_retry_preserves_later_quest_progress() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, 114);
    let q = area.quests_mut().unwrap();
    let index = q.find(int::PRISON_OF_ICE).unwrap();
    let marker = q.unit(qunit::OBJECT, q.list[index].sp.a5q3.anya_start_object_guid).unwrap();
    assert_eq!(marker.class, 460);

    // Simulate a first attempt without a usable room. The retry resolves the live marker.
    world.drop_object_events(marker.guid);
    act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
        qhooks::object_event(q, Target { room: None, ..marker }, Some(114), seeds);
    }).unwrap();
    let retries: Vec<_> = world.object_events.iter()
        .filter(|e| e.guid == marker.guid && e.kind == slot::QUEST_ACTIVATION)
        .map(|e| e.at).collect();
    assert_eq!(retries, [world.frame + 25]);
    assert!(!world.objects.iter().any(|o| o.class == 558));

    // Progress advanced after room population. The initializer must use the live guard.
    area.quests_mut().unwrap().list[index].prev = 4;
    step_object_events(&mut world, &mut area, &mut game, 25);
    let quest = &area.quests().unwrap().list[index];
    assert_eq!(quest.prev, 4);
    assert_eq!(quest.sp.a5q3.frozen_preset_guid, quest.sp.a5q3.frozen_object_guid);
    assert_eq!(world.objects.iter().filter(|o| o.class == 558).count(), 1);
    assert!(!world.population.quest_view.act45.a5q3_notify_prev2);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn anya_reward_counts_a_required_ground_drop() {
    check_anya_reward(true);
}

fn check_anya_reward(full: bool) {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5_for_difficulty(&mut data, COMMITTED_MAP_SEED, 2).unwrap();
    let mut world = World::new(&source, stage, start(), crate::live_handoff::LiveGame { difficulty: 2, ..GAME }).unwrap();
    let room = source.start.room;
    let pos = world.rooms[room].origin.map(|v| v * 5 + 18);
    let (mut area, mut game) = live_harness(&mut data, &mut world, room, pos, 66, true, 2);
    game.clients[0].class = 2;
    area.st.units.iter_mut().find(|u| u.kind == UNIT_PLAYER).unwrap().class_id = 2;
    populate_level(&mut world, &mut area, &mut game, HARROGATH);
    let anya = act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
        q.spawn(crate::quest::Spawn::MonsterNear { class: 0x200, room: Some(room as u32), x: pos[0], y: pos[1], resurrect: true }, seeds)
    }).flatten().unwrap();
    let r = real::PRISON_OF_ICE;
    let q = area.quests_mut().unwrap();
    q.players[0].class = 2;
    q.qset(0, r, qs::REWARD_AWAITS);
    if full {
        q.qset(0, r, qs::STEP8);
    }
    let before = q.players[0].record;
    let mut expected = Seed::from_words(2, 666);
    q.seed = expected.clone();
    assert!(!q.single_player);
    assert_eq!(a5q3::class_rewards(2, 2)[1], b"nec ");
    let loot = area.st.loot.as_mut().unwrap();
    loot.inventory(0);
    let tables = &loot.data.tables;
    assert!(tables.class_from_code(code(b"nec ")).is_none());
    assert!(tables.class_from_code(code(b"neg ")).is_some());
    let reward = code(b"neb ");
    let sound = tables.item(tables.class_from_code(reward).unwrap()).unwrap().drop_sound();
    let carried = if full { 40 } else { 0 };
    for _ in 0..carried {
        assert!(area.reward_item_in_inventory(&game, Some(&world), 0, code(b"hp1 "), 1, 2, false).is_some());
    }
    let counts = |area: &Area| {
        let loot = area.st.loot.as_ref().unwrap();
        (loot.inventories[0].items.len(), loot.items.len())
    };
    game.clients[0].queue = Default::default();
    act45_live::npc_gossip_with_world(&mut world, &mut area, &mut game, 0, anya.guid, 0x4EA8);
    let q = area.quests().unwrap();
    assert_eq!(expected.draw_below(5), 1);
    assert_eq!(q.seed, expected);
    assert_eq!(q.players[0].record, before);
    assert!(a5q3::active(q, q.find(int::PRISON_OF_ICE).unwrap(), 0x200, 0));
    assert!(!q.requests.iter().any(|req| matches!(req, Request::RewardItem { .. })));
    assert!(game.clients[0].queue.chain().concat().is_empty());
    assert_eq!(counts(&area), (carried, 0));

    act45_live::npc_gossip_with_world(&mut world, &mut area, &mut game, 0, anya.guid, 0x4EA8);
    let q = area.quests().unwrap();
    assert_eq!(expected.draw_below(5), 0);
    assert_eq!(q.seed, expected);
    assert!(!a5q3::active(q, q.find(int::PRISON_OF_ICE).unwrap(), 0x200, 0));
    assert!(q.qget(0, r, qs::STEP9) && q.qget(0, r, qs::STEP10));
    assert_eq!(q.qget(0, r, qs::REWARD_AWAITS), !full);
    assert_eq!(q.qget(0, r, qs::COMPLETED), full);
    assert_eq!(game.clients[0].queue.chain().concat(), crate::quest::quest_state(int::PRISON_OF_ICE, 0x10, 0, sound));
    assert_eq!(counts(&area), if full { (carried, 1) } else { (1, 0) });
    let loot = area.st.loot.as_ref().unwrap();
    let item = if full { &loot.items[0].item } else { &loot.inventories[0].items[0] };
    assert_eq!((item.code, item.item_level, item.quality), (reward, 66, 6));
    assert_eq!(item.mode, if full { item_mode::GROUND } else { item_mode::CONTAINER });
    assert_ne!(item.flags & flag::IDENTIFIED, 0);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn anya_ai_commits_the_rescue_and_opens_each_portal_once() {
    use crate::monster::ai::mode;
    use crate::quest::Spawn;

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let room = source.start.room;
    let pos = world.rooms[room].origin.map(|v| v * 5 + 18);
    let (mut area, mut game) = live_harness(&mut data, &mut world, room, pos, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, HARROGATH);
    let ice = area.quests().unwrap().find(int::PRISON_OF_ICE).unwrap();
    area.quests_mut().unwrap().list[ice].sp.a5q3.anya_state = 1;
    let thawed = act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
        q.spawn(Spawn::MonsterNear { class: 0x20F, room: Some(room as u32), x: pos[0], y: pos[1], resurrect: true }, seeds)
    }).flatten().unwrap();
    let npc = |area: &Area, guid| area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap().id;
    let arrive = |area: &mut Area, unit| {
        area.st.units[unit as usize].mode = mode::WALK;
        area.with_ctx(|ctx| ctx.end_of_frame_ai_dispatch(unit));
    };
    let river = npc(&area, thawed.guid);
    assert_eq!(area.st.class_rules(river).ai.ai, 31);
    arrive(&mut area, river);
    let origin = (thawed.x, thawed.y);
    assert_eq!(area.quests().unwrap().list[ice].sp.a5q3.anya_position, origin);
    area.st.units[river as usize].pos = (thawed.x + 3, thawed.y + 3);
    arrive(&mut area, river);
    area.resolve_anya_actions(&mut world, &mut game);
    let data = &area.quests().unwrap().list[ice].sp.a5q3;
    assert!(data.anya_portal_created);
    assert_eq!(world.object(data.anya_portal_guid).unwrap().position, [origin.0, origin.1]);
    assert!(area.st.ai.commands(river).iter().any(|cmd| cmd[0] == 3 && cmd[3] == 2 && cmd[4] == 0));

    area.st.units[river as usize].pos = origin;
    arrive(&mut area, river);
    area.resolve_anya_actions(&mut world, &mut game);
    let data = &area.quests().unwrap().list[ice].sp.a5q3;
    assert_eq!(data.anya_state, 2);
    assert!(data.anya_reachable && data.town_anya_spawned && data.portal_spawned);
    let town = npc(&area, data.town_anya_guid);
    assert_eq!(area.st.class_rules(town).ai.ai, 32);
    let (x, y) = area.st.units[town as usize].pos;
    assert_eq!(world.object(data.portal_guid).unwrap().position, [x, y]);
    assert_eq!(world.objects.iter().filter(|o| o.class == 0xBD).count(), 2);

    // The timer is idle. Only the missing-waypoint flag asks the town NPC for a portal.
    let betrayal = area.quests().unwrap().find(int::BETRAYAL).unwrap();
    area.quests_mut().unwrap().list[betrayal].sp.a5q4.halls_of_pain_waypoint = true;
    for _ in 0..3 {
        arrive(&mut area, town);
        area.resolve_anya_actions(&mut world, &mut game);
    }
    let portals: Vec<_> = world.objects.iter().filter(|o| o.class == 0x3C && o.shrine == NIHILATHAKS_TEMPLE as u8).collect();
    assert_eq!(portals.len(), 1);
    assert_eq!(portals[0].position, [x + 10, y + 5]);
    assert!(portals[0].pair.is_some());
    let q = area.quests().unwrap();
    assert!(!q.list[betrayal].sp.a5q4.halls_of_pain_waypoint);
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(_))));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn harrogath_preset_path_reaches_the_live_quest_monster() {
    use crate::preset_resources::act1_town::rooms::PresetUnitKind;

    let mut data = installed();
    let (mut source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let plan = std::sync::Arc::get_mut(&mut source.town.plan).unwrap();
    let marker = plan.preset_units.as_mut().unwrap().iter_mut()
        .find(|u| u.kind == PresetUnitKind::Object && u.class_id == 0x1cd && u.flags & 1 == 0)
        .expect("Nihlathak town marker");
    let [x, y] = marker.position;
    let path = vec![(1, x + 1, y), (2, x, y + 3)];
    marker.map_ai = Some(path.clone());
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let room = source.start.room;
    let pos = world.rooms[room].origin.map(|v| v * 5 + 18);
    let (mut area, mut game) = live_harness(&mut data, &mut world, room, pos, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, HARROGATH);

    let quests = area.quests_mut().unwrap();
    act45_live::load_preset_map_ai(&mut world, quests);
    let guid = quests.list[quests.find(int::PRISON_OF_ICE).unwrap()].sp.a5q3.rescued_anya_guid;
    let requests = std::mem::take(&mut quests.requests);
    let id = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid && u.class_id == 0x202).unwrap().id;
    area.set_map_ai(id, vec![(1, x, y)]);
    let wrong_type = Request::TransferMapAi {
        unit: crate::quest::UnitRef { unit_type: qunit::OBJECT, guid },
        positions: path.clone(),
    };
    assert!(!object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &wrong_type).unwrap());
    for request in &requests {
        if matches!(request, Request::TransferMapAi { .. }) {
            assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, request).unwrap());
        }
    }
    assert_eq!(area.st.ai.map_ai_of(id), Some(&path));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_leader_death_drops_one_blade_and_pickup_unlocks_ormus() {
    use crate::character::live_world::live_quest_view;
    use crate::quest::{a3q3, ev};
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    area.st.combat.rules = Some((*world.combat).clone());
    area.quests_mut().unwrap().qset(0, real::ABLE_ACT3, qs::COMPLETED);
    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    populate_level(&mut world, &mut area, &mut game, 78);
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());
    let shrine = world.objects.iter().find(|o| o.shape.init == 25).expect("Gidbinn site");
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, shrine.room, shrine.position);
    let guid = shrine.guid;
    operate_and_drain(&mut world, &mut area, &mut game, guid);
    for tick in 1..=8 {
        act45_live::process_quest_timers(&mut world, &mut area, &mut game, tick * 800);
    }

    let leader = a3q3::serpent_guid(area.quests().unwrap()).expect("shrine spawned a leader");
    let level = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == leader).unwrap().stat(stat::LEVEL);
    assert!(area.kill_scripted(leader, 0));
    let q = area.quests_mut().unwrap();
    let index = q.find(int::BLADE).unwrap();
    assert!(q.list[index].sp.a3q3.serpent_item_dropped);
    assert!(!q.list[index].has(ev::MONSTER_KILLED));
    assert!(q.qget(0, real::BLADE, qs::STEP2) && q.qget(0, real::BLADE, qs::STEP4));
    assert!(!q.qget(0, real::BLADE, qs::STEP5));
    assert_eq!(a3q3::status(q, index, 0), Some(3));

    let blade = code(b"g33 ");
    let mut drops = area.st.loot.as_ref().unwrap().items.iter().filter(|g| g.item.code == blade);
    let ground = drops.next().expect("Gidbinn on the ground");
    assert!(drops.next().is_none());
    assert_eq!(ground.item.item_level, level.max(1));
    let (item, room, (x, y)) = (ground.item.guid, ground.room.unwrap(), ground.item.pos);
    move_player(&mut area, &mut game, player, room as usize, [x, y]);
    assert_eq!(area.interact(&mut game, 0, u32::from(qunit::ITEM), item, false), Some(crate::item::pickup::Status::Ok));
    let q = area.quests_mut().unwrap();
    assert!(q.has_item(0, blade));
    assert!(q.qget(0, real::BLADE, qs::STEP5) && q.qget(0, real::BLADE, qs::STEP9));
    assert!(!q.requests.contains(&Request::Sound { client: 0, sound: 0x41, only_self: true }));
    assert_eq!(a3q3::status(q, index, 0), Some(4));
    assert!(a3q3::active(q, index, 0xff, 0));

    // The quest replaces the ordinary pickup sound in this player update.
    let guid = game.clients[0].guid;
    let loot = area.st.loot.as_mut().unwrap();
    let sound = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 0, unit_id: guid, sound: 0x41 });
    assert_eq!(loot.player_update(0, guid).sound, [sound.encode()]);
    loot.end_frame();
    assert!(loot.player_update(0, guid).sound.is_empty());
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn seal_glow_retries_continue_the_room_seed_after_blocked_placement() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 30, true, 0);
    let room = world.rooms.iter().position(|r| r.level == CHAOS_SANCTUARY).unwrap();
    world.init_room_ex(area.map_mut(), room).unwrap();
    world.push_rooms(&mut area);
    let global = world.global_room(room) as u32;
    let bounds = world.rooms[room];
    let [x, y] = [0, 1].map(|i| bounds.origin[i] * 5 + bounds.size[i] * 5 / 2);
    let glow = world.create_object(area.map_mut(), a4q2::SEAL_GLOW, [x, y], room, 0).unwrap();
    let quests = area.quests_mut().unwrap();
    let index = quests.find(int::TERRORS_END).unwrap();
    quests.list[index].sp.a4q2.infector = (x, y);
    area.map_mut().rooms[room].cells.fill(u16::MAX);
    let start = world.frame;
    let mut expected = area.ai_ext().rooms[&global].seed.clone();
    let game_seed = world.population.game_seed.read();
    for frame in 1..=37 {
        game.frame = start + frame;
        super::host::object_timers(&mut world, &mut area, &mut game).unwrap();
        if matches!(frame, 27 | 37) {
            // Twenty candidate pairs, each followed by an axis and two sign rolls.
            for _ in 0..20 * 5 {
                expected.draw();
            }
            assert!(world.object_events.iter().any(|e| e.guid == glow && e.kind == slot::QUEST_ACTIVATION && e.at == game.frame + 10));
        }
        assert_eq!(world.population.active(room).unwrap().seed, expected);
        assert_eq!(area.ai_ext().rooms[&global].seed, expected);
        assert_eq!(world.population.game_seed.read(), game_seed);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn spider_forest_afterglow_tries_the_center_once_on_frame_27() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    let room = (0..world.rooms.len())
        .filter(|&r| world.rooms[r].level == 76)
        .max_by_key(|&r| world.rooms[r].size[0].min(world.rooms[r].size[1]))
        .unwrap();
    let forest = world.rooms[room];
    let [cx, y] = [0, 1].map(|i| forest.origin[i] * 5 + forest.size[i] * 5 / 2);
    world.init_room_ex(area.map_mut(), room).unwrap();
    world.push_rooms(&mut area);
    let global = world.global_room(room) as u32;
    let children = |area: &Area| area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == 301).count();

    for (x, blocked) in [(cx - 5, true), (cx + 5, false)] {
        let start = world.frame;
        let guid = world.create_object(area.map_mut(), 131, [x, y], room, 0).unwrap();
        let glow = world.object(guid).unwrap();
        assert_eq!((glow.shape.init, glow.mode), (59, 1));
        let due = |kind| {
            world.object_events.iter().filter(|e| e.guid == guid && e.kind == kind).map(|e| e.at).collect::<Vec<_>>()
        };
        assert_eq!(due(slot::QUEST_ACTIVATION), [start + 27]);
        assert_eq!(due(slot::OPEN), [start + (glow.shape.frame_cnt[1] >> 8) + 1]);
        let mut room_seed = area.ai_ext().rooms[&global].seed.clone();
        let mut game_seed = world.population.game_seed.read();
        let quest_seed = area.quests().unwrap().seed.clone();
        for frame in 1..=26 {
            game.frame = start + frame;
            super::host::object_timers(&mut world, &mut area, &mut game).unwrap();
        }
        assert_eq!(children(&area), 0);
        assert_eq!(area.ai_ext().rooms[&global].seed, room_seed);

        // Keep the entire first search ring open, even when the center is occupied.
        area.map_mut().remove_vector(Some(room), x, y, 9, 9, u16::MAX);
        assert_eq!(area.map().check_vector(Some(room), x, y, 9, 9, u16::MAX), 0);
        if blocked {
            area.map_mut().add_vector(Some(room), x, y, 1, 1, 1);
        }
        game.frame = start + 27;
        super::host::object_timers(&mut world, &mut area, &mut game).unwrap();
        assert_eq!(world.object(guid).unwrap().mode, 2);
        assert!(!world.object_events.iter().any(|e| e.guid == guid && e.kind == slot::QUEST_ACTIVATION));
        assert!(!area.quests().unwrap().requests.iter().any(|r| matches!(r, Request::Spawn(_))));
        assert_eq!(children(&area), usize::from(!blocked));
        if blocked {
            area.map_mut().remove_vector(Some(room), x, y, 1, 1, 1);
        } else {
            game_seed.draw();
            let child = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 301).unwrap();
            assert_eq!((child.pos, child.room, child.mode), ((x, y), Some(global), 1));
            assert_eq!(area.quests().unwrap().unit(qunit::MONSTER, child.guid).unwrap().class, 301);
        }
        // Radius zero still rolls the axis and both signs. The next frame must retain
        // those draws and must not retry a now-clear center.
        for _ in 0..3 {
            room_seed.draw();
        }
        assert_eq!(world.population.active(room).unwrap().seed, room_seed);
        game.frame += 1;
        super::host::object_timers(&mut world, &mut area, &mut game).unwrap();
        assert_eq!(children(&area), usize::from(!blocked));
        assert_eq!(area.ai_ext().rooms[&global].seed, room_seed);
        assert_eq!(world.population.active(room).unwrap().seed, room_seed);
        assert_eq!(world.population.game_seed.read(), game_seed);
        assert_eq!(area.quests().unwrap().seed, quest_seed);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act3_quest_requests_register_the_serpent_leader_and_launch_orb_mist() {
    use crate::monster::live::combat::MissileEvent;
    use crate::quest::{UnitRef, a3q3};

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    area.st.combat.rules = Some((*world.combat).clone());
    populate_level(&mut world, &mut area, &mut game, 78);
    let shrine = world.objects.iter().find(|o| o.shape.init == 25).expect("Gidbinn site");
    let (room, pos) = (shrine.room, shrine.position);
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, room, pos);
    act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
        let invalid = crate::quest::Spawn::UniquePack { class: 0x197, room: None };
        assert!(q.spawn(invalid, seeds).is_none());
        assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(crate::quest::Spawn::UniquePack { .. }))));
        let index = q.find(int::BLADE).unwrap();
        q.list[index].not_intro = true;
        let blade = &mut q.list[index].sp.a3q3;
        blade.serpent_arrived = true;
        blade.serpent_location_valid = true;
        (blade.gidbinn_x, blade.gidbinn_y) = (pos[0], pos[1]);
        assert!(a3q3::timer(q, index, 0, seeds));
        let guid = a3q3::serpent_guid(q).expect("the timer received the leader immediately");
        let leader = q.unit(qunit::MONSTER, guid).unwrap();
        assert_eq!(leader.class, 0x197);
        assert!(seeds.is_boss(leader.unit()));
        assert!(!q.list[index].sp.a3q3.serpent_arrived);
    }).unwrap();
    let quests = area.quests().unwrap();
    let leader = UnitRef { unit_type: qunit::MONSTER, guid: a3q3::serpent_guid(quests).unwrap() };
    assert!(quests.attached[&leader].contains(&int::BLADE));

    populate_level(&mut world, &mut area, &mut game, 83);
    let orb = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 0x16e).unwrap();
    let (owner, guid) = (orb.id, orb.guid);
    let target = world.objects.iter().find(|o| o.class == 0x182).expect("Orb Mist destination");
    let (destination, room, [x, y]) = (target.guid, target.room, target.position);
    world.portal_hold[room] = false;
    let missing = Request::LaunchOrb { unit: UnitRef { unit_type: qunit::MONSTER, guid: u32::MAX } };
    assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &missing).unwrap());
    assert!(!world.portal_hold[room]);
    let request = Request::LaunchOrb { unit: UnitRef { unit_type: qunit::MONSTER, guid } };
    assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &request).unwrap());
    assert!(world.portal_hold[room]);
    assert!(area.st.combat.events.iter().any(|event| matches!(event,
        MissileEvent::Launch { owner: from, missile: 368, aim, .. } if *from == owner && *aim == (x, y)
    )));

    world.free_object(area.map_mut(), destination);
    world.portal_hold[room] = false;
    let before = area.st.combat.events.len();
    assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &request).unwrap());
    assert!(!world.portal_hold[room]);
    assert!(!area.st.combat.events[before..].iter().any(|e| matches!(e, MissileEvent::Launch { missile: 368, .. })));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn compelling_orb_completes_on_second_strike_and_opens_destination_on_impact() {
    use crate::character::live_world::live_quest_view;
    use crate::monster::live::combat::MissileEvent;

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    area.st.combat.rules = Some((*world.combat).clone());
    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    populate_level(&mut world, &mut area, &mut game, 83);
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());
    let orb = world.objects.iter().find(|o| o.shape.operate == operate::COMPELLING_ORB).unwrap().clone();
    let target = world.objects.iter().find(|o| o.class == 0x182).unwrap().clone();
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, orb.room, orb.position);
    world.portal_hold[target.room] = false;
    const BARBARIAN: u8 = 4;
    area.st.units[player as usize].class_id = i32::from(BARBARIAN);
    area.st.units[player as usize].class = i32::from(BARBARIAN);
    game.clients[0].class = BARBARIAN;
    game.clients[0].party_id = 1;
    let q = area.quests_mut().unwrap();
    q.players[0].class = BARBARIAN;
    q.players[0].party = 1;
    q.qset(0, real::TEMPLE, qs::STEP4);
    let member = q.add_player(1, 101, 0, 1, [0; 48]);
    q.players[member].room = Some(orb.room as u32);
    q.players[member].level = Some(83);
    let temple = q.find(int::TEMPLE).unwrap();

    // The Will is first in inventory and in the right arm, but the axe is primary.
    let will = code(b"qf2 ");
    equip_test_item(&mut area, player, 7000, code(b"hax "), body::LEFT_ARM);
    equip_test_item(&mut area, player, 7001, will, body::RIGHT_ARM);
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    inv.items.reverse();
    assert_eq!(inv.items[0].code, will);
    assert_eq!(inv.primary_weapon, Some(7000));
    operate_and_drain(&mut world, &mut area, &mut game, orb.guid);
    let q = area.quests().unwrap();
    assert_eq!(q.players[0].weapon, code(b"hax "));
    assert_eq!(q.list[temple].sp.a3q5.compelling_orb_use_count, 0);
    assert_eq!(game.clients[0].event_sound, Some((super::portal::player_sound(game.clients[0].guid, 0x13), Some(0))));
    assert!(!q.qget(member, real::KHALIM, qs::COMPLETED));
    assert!(!world.portal_hold[target.room]);

    // Removing the axe promotes the Will. Put the shield first in inventory.
    let loot = area.st.loot.as_mut().unwrap();
    assert!(loot.take_item_from_body_loc(0, body::LEFT_ARM, true).0);
    equip_test_item(&mut area, player, 7002, code(b"buc "), body::LEFT_ARM);
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    inv.items.reverse();
    assert_eq!(inv.items[0].code, code(b"buc "));
    assert_eq!(inv.primary_weapon, Some(7001));

    operate_and_drain(&mut world, &mut area, &mut game, orb.guid);
    let q = area.quests().unwrap();
    assert_eq!(q.list[temple].sp.a3q5.compelling_orb_use_count, 1);
    assert!(!q.qget(member, real::KHALIM, qs::COMPLETED));
    assert_eq!(world.object(orb.guid).unwrap().mode, 0);
    assert!(!world.portal_hold[target.room]);
    assert!(!q.qget(0, real::KHALIM, qs::COMPLETED));
    assert!(!q.qget(0, real::TEMPLE, qs::COMPLETED));
    assert!(!world.object_events.iter().any(|e| e.guid == orb.guid && e.kind == slot::OPEN));
    assert!(!area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { missile: 368, .. })));

    operate_and_drain(&mut world, &mut area, &mut game, orb.guid);
    let q = area.quests().unwrap();
    assert!(q.qget(0, real::KHALIM, qs::COMPLETED));
    assert!(q.qget(0, real::KHALIM, qs::JUST_COMPLETED));
    assert!(q.qget(0, real::TEMPLE, qs::COMPLETED));
    assert!(q.qget(member, real::KHALIM, qs::COMPLETED));
    assert!(q.qget(member, real::KHALIM, qs::JUST_COMPLETED));
    assert!(!q.qget(member, real::TEMPLE, qs::COMPLETED));
    assert_eq!(q.event_id, 10);
    assert!(area.st.loot.as_mut().unwrap().inventory(0).items.iter().all(|i| i.code != will));
    assert_eq!(world.object(orb.guid).unwrap().mode, 1);
    let orb_open = world.frame + (orb.shape.frame_cnt[1] >> 8);
    assert!(world.object_events.iter().any(|e| e.guid == orb.guid && e.kind == slot::OPEN && e.at == orb_open));
    assert_eq!(world.object(target.guid).unwrap().mode, 0);
    assert!(world.portal_hold[target.room]);
    let mist = area.st.combat.events.iter()
        .find_map(|e| match e {
            MissileEvent::Launch { guid, missile: 368, .. } => Some(*guid),
            _ => None,
        })
        .expect("second strike launched Orb Mist");
    assert_eq!(area.st.combat.missile_target_xy(mist).unwrap().0 as u32, target.guid);

    while area.st.combat.missile_target_xy(mist).is_some() {
        assert!(game.frame < 2000, "Orb Mist did not retire");
        assert_eq!(world.object(target.guid).unwrap().mode, 0);
        assert!(world.portal_hold[target.room]);
        area.game_loop_with_objects(
            &mut game,
            &mut |_, _| Ok(()),
            &mut |_, _, _, _| {},
            &mut |area, game| super::host::object_timers(&mut world, area, game),
            &mut |_, _| Ok(()),
            &mut |_, _, _| Ok(()),
        )
        .unwrap();
    }
    assert!(!world.portal_hold[target.room]);
    assert_eq!(world.object(target.guid).unwrap().mode, 1);
    let delay = target.shape.frame_cnt[1] >> 8;
    assert!(world.object_events.iter().any(|e| e.guid == target.guid && e.kind == slot::OPEN && e.at == game.frame + delay));
    step_object_events(&mut world, &mut area, &mut game, delay - 1);
    assert_eq!(world.object(target.guid).unwrap().mode, 1);
    step_object_events(&mut world, &mut area, &mut game, 1);
    assert_eq!(world.object(target.guid).unwrap().mode, 2);
    let remaining = orb_open.saturating_sub(world.frame);
    step_object_events(&mut world, &mut area, &mut game, remaining);
    assert_eq!(world.object(orb.guid).unwrap().mode, 2);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn compelling_orb_credits_traders_and_removes_only_eligible_party_items() {
    use crate::character::live_world::live_quest_view;
    use crate::item::{
        generate::{PAGE_NONE, stat::QUESTITEMDIFFICULTY},
        pickup::PAGE_INVENTORY,
        trade::{PAGE_TRADE_OWN, PAGE_TRADE_PARTNER},
    };

    let mut data = installed();
    let mut rules = GAME;
    rules.difficulty = 1;
    let (source, stage) = WorldSource::generate_act3_for_difficulty(&mut data, 0, rules.difficulty).unwrap();
    let mut world = World::new(&source, stage, start(), rules).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 45, true, 1);
    area.st.combat.rules = Some((*world.combat).clone());
    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    populate_level(&mut world, &mut area, &mut game, 83);
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());
    let orb = world.objects.iter().find(|o| o.shape.operate == operate::COMPELLING_ORB).unwrap().clone();
    game.clients[0].party_id = 7;
    area.quests_mut().unwrap().players[0].party = 7;
    for client in 1..=4 {
        let guid = 100 + client as u32;
        game.clients.push(Client { guid, client_no: client as i32 + 1, ..game.clients[0].clone() });
        let spec = PlayerSpec {
            client, strength: 30, dexterity: 25, armor_class: 10, tohit: 0, tohit_factor: 5,
            seed: (guid, 666), vitality: 25, energy: 15, stats: &[],
        };
        area.add_player(&game, &spec, &[]);
        area.quests_mut().unwrap().add_player(client, guid, 0, 7, [0; 48]);
    }
    let actor = area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    move_player(&mut area, &mut game, actor, orb.room, orb.position);
    let q = area.quests_mut().unwrap();
    q.qset(1, real::TEMPLE, qs::STEP4);
    q.qset(2, real::KHALIM, qs::COMPLETED);

    let loot = area.st.loot.as_mut().unwrap();
    let mut give = |client, guid, item_code, mode, page, difficulty| {
        let class = loot.data.tables.class_from_code(item_code).unwrap();
        let loc = if mode == item_mode::EQUIPMENT { 4 } else { 0 };
        let mut item = make_test_item(guid, class, item_code, mode, page, loc);
        item.set(QUESTITEMDIFFICULTY, difficulty);
        loot.inventory(client).items.push(item);
    };
    let eye = code(b"qey ");
    // The smasher consumes one Will directly, then joins the already-completed party cleanup.
    give(0, 7000, code(b"qf2 "), item_mode::CONTAINER, PAGE_INVENTORY, 1);
    give(0, 7001, code(b"qf2 "), item_mode::EQUIPMENT, PAGE_NONE, 1);
    give(0, 7002, eye, item_mode::CONTAINER, PAGE_INVENTORY, 1);
    give(1, 7101, eye, item_mode::CONTAINER, PAGE_TRADE_OWN, 1);
    give(1, 7102, code(b"qhr "), item_mode::CONTAINER, PAGE_INVENTORY, 1);
    give(2, 7201, eye, item_mode::CONTAINER, PAGE_TRADE_PARTNER, 1);
    give(2, 7202, eye, item_mode::CONTAINER, PAGE_INVENTORY, 1);
    give(3, 7301, eye, item_mode::CURSOR, PAGE_NONE, 0);
    give(3, 7302, eye, item_mode::CONTAINER, PAGE_INVENTORY, 2);
    give(3, 7303, eye, item_mode::CONTAINER, PAGE_INVENTORY, 1);
    give(3, 7304, code(b"qbr "), item_mode::CONTAINER, PAGE_INVENTORY, 1);
    give(3, 7305, code(b"qf1 "), item_mode::CONTAINER, PAGE_INVENTORY, 1);
    give(4, 7401, eye, item_mode::CURSOR, PAGE_NONE, 0);
    give(4, 7402, code(b"qhr "), item_mode::CONTAINER, PAGE_INVENTORY, 1);

    loot.inventory(0).primary_weapon = Some(7001);

    // The trade partner changes between strikes. A stale interaction must not protect the old partner.
    loot.inventory(1).interact = Some((qunit::PLAYER, 103));
    loot.inventory(3).interact = Some((qunit::PLAYER, 101));
    operate_and_drain(&mut world, &mut area, &mut game, orb.guid);
    let q = area.quests().unwrap();
    let temple = q.find(int::TEMPLE).unwrap();
    assert_eq!(q.players[0].weapon, code(b"qf2 "));
    assert_eq!(q.list[temple].sp.a3q5.compelling_orb_use_count, 1);
    assert!(!q.qget(0, real::KHALIM, qs::COMPLETED));
    assert!(q.players[3].trading);
    let loot = area.st.loot.as_mut().unwrap();
    loot.inventory(1).interact = Some((qunit::PLAYER, 102));
    loot.inventory(2).interact = Some((qunit::PLAYER, 101));
    loot.inventory(3).interact = Some((qunit::PLAYER, 9999));
    operate_and_drain(&mut world, &mut area, &mut game, orb.guid);

    let q = area.quests().unwrap();
    assert_eq!(q.list[temple].sp.a3q5.compelling_orb_use_count, 2);
    assert!(q.players[1].trading && q.players[2].trading);
    assert!(!q.players[3].trading);
    for player in [0, 1, 3, 4] {
        assert!(q.qget(player, real::KHALIM, qs::COMPLETED));
        assert!(q.qget(player, real::KHALIM, qs::JUST_COMPLETED));
    }
    assert!(q.qget(1, real::TEMPLE, qs::COMPLETED));
    assert!(!q.qget(2, real::KHALIM, qs::JUST_COMPLETED));
    assert_eq!(q.players[3].items.iter().map(|item| item.guid).collect::<Vec<_>>(), [7303]);
    let loot = area.st.loot.as_mut().unwrap();
    let mut remaining = |client| loot.inventory(client).items.iter().map(|item| item.guid).collect::<Vec<_>>();
    assert!(remaining(0).is_empty());
    assert_eq!(remaining(1), [7101, 7102]);
    assert_eq!(remaining(2), [7201]);
    assert_eq!(remaining(3), [7301, 7303]);
    assert_eq!(remaining(4), [7401]);
}

fn move_player(area: &mut Area, game: &mut Game, p_id: u32, room: usize, pos: [i32; 2]) {
    area.st.units[p_id as usize].room = Some(room as u32);
    area.st.units[p_id as usize].pos = (pos[0], pos[1]);
    game.clients[0].room = Some(room as u32);
    game.clients[0].unit_room = Some(room as u32);
    if let Some(vitals) = game.clients[0].unit.as_mut() {
        vitals.position = (pos[0] as u32, pos[1] as u32);
        vitals.experience = area.st.units[p_id as usize].stat(stat::EXPERIENCE) as u32;
    }
}

fn populate_level(world: &mut World<'_>, area: &mut Area, game: &mut Game, level: i32) {
    let mut prev = None;
    for room in 0..world.rooms.len() {
        if world.rooms[room].level != level {
            continue;
        }
        world.swap_active(area.map_mut(), prev, Some(room)).expect("swap_active");
        if let Some(quests) = area.quests() {
            act45_live::pull_act45_view(&mut world.population.quest_view.act45, quests);
        }
        let spawns = world.init_new_rooms(area.map_mut()).expect("init_new_rooms");
        if let Some(quests) = area.quests_mut() {
            act45_live::push_act45_view(&mut world.population.quest_view.act45, quests);
        }
        act45_live::flush_population_quest_packets(area, game);
        for s in &spawns {
            if let Some(class) = s.class
                && let Ok(Some(rules)) = world.rules_for_new_class(class)
            {
                area.add_class(rules);
            }
        }
        area.add_spawns(game, &spawns, 1);
        let traits = std::mem::take(&mut world.spawn_traits);
        area.apply_monster_traits(&traits);
        prev = Some(room);
    }
    if let Some(mut quests) = area.st.quests.take() {
        act45_live::sync_live_quest_state(world, area, &mut quests);
        area.st.quests = Some(quests);
    }
}

fn operate_and_dispatch(world: &mut World<'_>, area: &mut Area, game: &mut Game, guid: u32) {
    let mut no_key = || false;
    let mut no_well = |_| false;
    let mut ctx = OperateContext {
        client: 0,
        player_guid: game.clients[0].guid,
        player_class: game.clients[0].class,
        hand_item: false,
        trade_busy: false,
        in_town: false,
        tick: world.frame.wrapping_mul(40),
        has_gem: false,
        consume_key: &mut no_key,
        apply_well_healing: &mut no_well,
    };
    let _ = world.operate_object(area.map_mut(), guid, &mut ctx).expect("operate_object");
    object_effects::drain_object_requests(world, area, game).expect("drain_object_requests");
}

fn operate_and_drain(world: &mut World<'_>, area: &mut Area, game: &mut Game, guid: u32) {
    operate_and_dispatch(world, area, game, guid);
    let requests = area.quests_mut().map(crate::quest::session::take_requests).unwrap_or_default();
    for req in requests {
        let _ = object_effects::apply_quest_object_request(world, area, game, &req);
    }
}

fn step_object_events(world: &mut World<'_>, area: &mut Area, game: &mut Game, frames: u32) {
    for _ in 0..frames {
        world.frame = world.frame.wrapping_add(1);
        let frame = world.frame;
        let _ = world.dispatch_object_events(area.map_mut(), frame).expect("dispatch_object_events");
        object_effects::drain_object_requests(world, area, game).expect("drain_object_requests");
        let requests = area.quests_mut().map(crate::quest::session::take_requests).unwrap_or_default();
        for req in requests {
            let _ = object_effects::apply_quest_object_request(world, area, game, &req);
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn baal_death_releases_the_chamber_even_when_tyrael_cannot_spawn() {
    use crate::monster::live::combat::MissileEvent;
    use crate::quest::{Spawn, session::take_requests};

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let room = (0..world.rooms.len())
        .filter(|&r| world.rooms[r].level == a5q6::WORLDSTONE_CHAMBER)
        .max_by_key(|&r| world.rooms[r].size[0].min(world.rooms[r].size[1]))
        .unwrap();
    let chamber = world.rooms[room];
    let [x, y] = [0, 1].map(|i| chamber.origin[i] * 5 + chamber.size[i] * 5 / 2);
    let (mut area, mut game) = live_harness(&mut data, &mut world, room, [x + 4, y], 25, true, 0);
    area.st.combat.rules = Some((*world.combat).clone());
    world.init_room_ex(area.map_mut(), room).unwrap();
    let spawn = Spawn::MonsterAt { class: 0x220, room: Some(room as u32), x, y, mode: 1, radius: -1, flags: 0 };
    for blocked in [true, false] {
        // Isolate the location search from the generated scenery and previous corpse.
        area.map_mut().rooms[room].cells.fill(0);
        let baal = act45_live::spawn_world_unit(&mut world, &mut area, &mut game, &spawn, &mut Vec::new(), &mut Vec::new()).unwrap();
        let owner = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == baal.guid).unwrap().id;
        world.portal_hold[room] = false;
        let before = area.st.combat.events.len();
        assert!(area.kill_scripted(baal.guid, 0));
        let missile = area.st.combat.events[before..].iter().find_map(|e| match e {
            MissileEvent::Launch { guid, owner: from, missile: 625, aim, .. } if *from == owner && *aim == (x, y) => Some(*guid),
            _ => None,
        }).expect("Baal launched the death effect at his position");
        let requests = take_requests(area.quests_mut().unwrap());
        let hold = Request::RoomPortalFlag { room: room as u32, on: true };
        assert!(requests.contains(&hold));
        assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &hold).unwrap());
        assert!(world.portal_hold[room]);
        assert_eq!(area.st.combat.missile_target_xy(missile), Some((0, 0)));
        let mut arrivals = Vec::new();
        let row = world.combat.missiles[625];
        for _ in 0..=(row.range + row.lev_range) {
            area.game_loop(&mut game).unwrap();
            for req in take_requests(area.quests_mut().unwrap()) {
                if matches!(req, Request::SpawnTyrael { .. } | Request::RoomPortalFlag { .. }) {
                    if blocked && matches!(req, Request::SpawnTyrael { .. }) {
                        area.map_mut().rooms[room].cells.fill(0x400);
                    }
                    assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &req).unwrap());
                    arrivals.push(req);
                }
            }
            if area.st.combat.missile_target_xy(missile).is_none() {
                break;
            }
        }
        assert_eq!(area.st.combat.missile_target_xy(missile), None);
        assert!(matches!(arrivals.as_slice(), [
            Request::SpawnTyrael { at }, Request::RoomPortalFlag { room: released, on: false }
        ] if at.guid == missile && *released == room as u32));
        assert!(!world.portal_hold[room]);
        let mut tyraels = area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == 0x209);
        if !blocked {
            let npc = tyraels.next().expect("Tyrael in the chamber");
            assert_eq!(npc.room, baal.room);
            assert_eq!(area.quests().unwrap().unit(qunit::MONSTER, npc.guid).unwrap().mode, 1);
        }
        assert!(tyraels.next().is_none());
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn ancient_death_missile_carries_the_statue_guid_through_live_dispatch() {
    use crate::monster::live::combat::MissileEvent;
    use crate::quest::UnitRef;

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    area.st.combat.rules = Some((*world.combat).clone());
    populate_level(&mut world, &mut area, &mut game, ARREAT_SUMMIT);
    let altar = world.objects.iter().find(|o| o.shape.operate == operate::ANCIENTS_ALTAR).unwrap().clone();
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, altar.room, altar.position);
    operate_and_drain(&mut world, &mut area, &mut game, altar.guid);
    act45_live::npc_gossip_with_world(&mut world, &mut area, &mut game, 0, altar.guid, 0x4E22);
    step_object_events(&mut world, &mut area, &mut game, 25);

    let q = area.quests().unwrap();
    let statues = q.list[q.find(int::RITE).unwrap()].sp.a5q5.statue_guid;
    for (class, statue_guid) in [(0x21C, statues[2]), (0x21D, statues[0]), (0x21E, statues[1])] {
        let ancient = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == class).unwrap();
        let (owner, guid) = (ancient.id, ancient.guid);
        let [x, y] = world.object(statue_guid).unwrap().position;
        // A moving effect aimed at its own origin takes a one-cell diagonal step.
        // Its target field still carries the original statue's identity.
        let expected_aim = if ancient.pos == (x, y) { (x + 1, y + 1) } else { (x, y) };
        assert!(area.kill_scripted(guid, 0));
        let requests = crate::quest::session::take_requests(area.quests_mut().unwrap());
        let mut targets = requests.iter().filter(|r| matches!(r, Request::MissileTargetX { .. }));
        let target = targets.next().expect("Ancient's death missile");
        assert!(targets.next().is_none());
        let Request::MissileTargetX { unit: missile, value } = target else { unreachable!() };
        assert_eq!((missile.unit_type, *value), (qunit::MISSILE, statue_guid));
        assert!(area.st.combat.events.iter().any(|e| matches!(e,
            MissileEvent::Launch { owner: from, missile: 541, guid, aim, .. }
                if *from == owner && *guid == missile.guid && *aim == expected_aim
        )), "expected {owner} to launch {} at {expected_aim:?}, got {:?}", missile.guid, area.st.combat.events);
        assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, target).unwrap());
        let wrong_type = Request::MissileTargetX { unit: UnitRef { unit_type: qunit::OBJECT, guid: missile.guid }, value: 0 };
        object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &wrong_type).unwrap();
        assert_eq!(area.st.combat.missile_target_xy(missile.guid), Some((statue_guid as i32, 0)));
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn durance_bridge_opens_from_the_west_and_leads_to_the_act_four_gate() {
    use crate::character::live_world::live_quest_view;
    use crate::path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK};

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    populate_level(&mut world, &mut area, &mut game, 102);
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());

    let q = area.quests().unwrap();
    let guardian = &q.list[q.find(int::GUARDIAN).unwrap()].sp.a3q6;
    assert!(guardian.bridge_valid && guardian.bridge2_valid);
    let (gate, bridge) = (guardian.bridge_guid, guardian.bridge2_guid);
    let portal = world.object(gate).unwrap();
    assert_eq!((portal.class, portal.shape.operate, portal.mode), (342, operate::PORTAL_TO_ACT4, 0));
    let [gx, gy] = portal.position;
    let object = world.object(bridge).unwrap();
    assert_eq!((object.class, object.shape.size), (341, [11, 5]));
    let (room, [x, y]) = (object.room, object.position);
    // Leave one subtile for the player's footprint beyond the west edge of the deck.
    let west = [x - object.shape.size[0] / 2 - 2, y];
    let bridge_mask = object.shape.collision_type;
    let blocked = |area: &Area, x, y| area.map().block_player_type(Some(room), x, y, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK);
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    assert!(!blocked(&area, west[0], west[1]));
    move_player(&mut area, &mut game, player, room, west);

    // The first poll cannot start the bridge before Mephisto dies.
    step_object_events(&mut world, &mut area, &mut game, 20);
    assert_eq!(world.object(bridge).unwrap().mode, 0);
    assert_ne!(area.map().cell(Some(room), x, y).unwrap() & bridge_mask, 0);
    act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, _| {
        let boss = Target {
            guid: 0x7fff_ffff,
            class: 0xf2,
            unit_type: qunit::MONSTER,
            room: Some(room as u32),
            x: west[0],
            y,
            ..Target::default()
        };
        assert!(q.attach(boss.guid, int::GUARDIAN));
        q.on_monster_killed(boss, Some(0), None, &mut TestNoSeeds);
    }).unwrap();
    assert_eq!(world.object(gate).unwrap().mode, 1);
    step_object_events(&mut world, &mut area, &mut game, 24);
    assert_eq!(world.object(bridge).unwrap().mode, 1);
    assert_ne!(area.map().cell(Some(room), x, y).unwrap() & bridge_mask, 0);
    assert!(blocked(&area, x, y));
    step_object_events(&mut world, &mut area, &mut game, 24);
    assert_eq!(world.object(bridge).unwrap().mode, 2);
    assert_eq!(world.object(gate).unwrap().mode, 2);
    assert_eq!(area.map().cell(Some(room), x, y).unwrap() & bridge_mask, 0);

    // Cross along the deck. A direct approach from the north still runs into the moat.
    assert!(blocked(&area, gx + 2, gy - 7));
    let landing = [gx - 2, y];
    assert!(landing[0] > x);
    for step in west[0]..=landing[0] {
        assert!(!blocked(&area, step, y), "blocked bridge step at ({step}, {y})");
    }
    assert_eq!(world.interact_or_walk(area.map_mut(), gate, room, landing), Ok(true));
    move_player(&mut area, &mut game, player, room, landing);
    operate_and_dispatch(&mut world, &mut area, &mut game, gate);
    let q = area.quests().unwrap();
    assert!(q.qget(0, real::ABLE_ACT4, qs::COMPLETED));
    assert_eq!(q.requests, [
        Request::EnableWaypoint { client: 0, level: PANDEMONIUM_FORTRESS },
        Request::InitLevel { client: 0, level: PANDEMONIUM_FORTRESS },
    ]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn cleared_sanctuary_discards_living_inactive_monsters_except_diablo() {
    use crate::preset_resources::act1_town::moor_border::room_population::InactiveSpawn;

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let room = |level| world.rooms.iter().position(|r| r.level == level).unwrap();
    let (sanctuary, river) = (room(CHAOS_SANCTUARY), room(RIVER_OF_FLAME));
    let mut quests = Quests::new(7, true, 0);
    let pop = &mut world.population;
    let saved = |record, class, dead, deleted| InactiveSpawn {
        class, position: [0, 0], guid: 100 + record as i32, dead, type_flags: if dead { 4 } else { 0 },
        umods: [0; 9], name_seed: 0, boss_no: 0, deleted, record,
    };
    // Relocations expose which records survive the filter without a placement roll.
    act45_live::pull_act45_view(&mut pop.quest_view.act45, &quests);
    pop.inactive[sanctuary].push(saved(0, 306, false, true));
    pop.room_init(sanctuary).unwrap();
    assert_eq!(pop.relocated, [0]);

    let index = quests.find(int::TERRORS_END).unwrap();
    a4q2::activate_all_seals_kill_chaos(&mut quests, index);
    act45_live::pull_act45_view(&mut pop.quest_view.act45, &quests);
    pop.inactive[sanctuary].extend([
        saved(1, 306, false, false),
        saved(2, 306, false, true),
        saved(3, 306, true, true),
        saved(4, 0xf3, false, true),
    ]);
    pop.inactive[river].push(saved(5, 306, false, true));
    let seed = pop.game_seed.read().words();
    pop.room_init(sanctuary).unwrap();
    pop.room_init(river).unwrap();
    assert!(pop.inactive[sanctuary].is_empty());
    assert!(pop.restored.is_empty());
    assert_eq!(pop.relocated, [0, 3, 4, 5]);
    assert_eq!(pop.game_seed.read().words(), seed);
}

/// Across seeds 0..4, generated quest objects must update `Act45QuestObjectView` without
/// unsupported initializers.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act4_and_act5_populate_zero_unported_quest_inits_across_seeds_0_to_4() {
    let mut data = installed();

    for seed in 0u32..4 {
        // Act IV (0x67..=0x6c)
        let (source, stage) = WorldSource::generate_act4(&mut data, seed)
            .unwrap_or_else(|e| panic!("Act IV seed {seed}: {e}"));
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        for room in 0..world.rooms.len() {
            world.swap_active(&mut map, prev, Some(room)).unwrap();
            world.init_new_rooms(&mut map).unwrap();
            prev = Some(room);
        }
        assert!(
            world.population.unported.is_empty(),
            "Act IV seed {seed}: unexpected unported records: {:?}",
            world.population.unported
        );
        let v = &world.population.quest_view.act45;
        assert!(v.a4q2_waiting_seal_spawn, "Act IV seed {seed}: InitFn55 DiabloStartPoint did not run");
        assert!(v.a4q2_seal_object.is_some(), "Act IV seed {seed}: InitFn55 seal_object missing");
        assert!(v.a4q3_notify_prev2, "Act IV seed {seed}: InitFn48 HellForge did not trigger prev=2 notify");

        // Act V (0x6d..=0x70, 0x75, 0x78, 0x79)
        let (source5, stage5) = WorldSource::generate_act5(&mut data, seed)
            .unwrap_or_else(|e| panic!("Act V seed {seed}: {e}"));
        let mut world5 = World::new(&source5, stage5, start(), GAME).unwrap();
        let mut map5 = world5.map.take().unwrap();
        let mut prev5 = None;
        for room in 0..world5.rooms.len() {
            world5.swap_active(&mut map5, prev5, Some(room)).unwrap();
            world5.init_new_rooms(&mut map5).unwrap();
            prev5 = Some(room);
        }
        assert!(
            world5.population.unported.is_empty(),
            "Act V seed {seed}: unexpected unported records: {:?}",
            world5.population.unported
        );
        let v5 = &world5.population.quest_view.act45;
        assert!(v5.a5q1_larzuk_spawned && v5.a5q1_larzuk_guid != 0, "Act V seed {seed}: InitFn71 Larzuk not spawned");
        assert!(v5.a5q2_total_prisoners > 0 && v5.a5q2_group_spawned[0], "Act V seed {seed}: InitFn62 CagedWussie did not spawn prisoners");
        assert!(v5.a5q3_preset_loaded, "Act V seed {seed}: InitFn66 DrehyaStartInTown did not run");
        assert!(v5.a5q3_rescued_anya_alive && v5.a5q3_rescued_anya_guid != 0, "Act V seed {seed}: InitFn68 NihlathakStartInTown did not spawn 0x202");
        assert!(v5.a5q5_statue_guid.iter().all(|&g| g != 0), "Act V seed {seed}: InitFn63/64/65 AncientStatues missing: {:?}", v5.a5q5_statue_guid);
        assert!(v5.a5q5_altar_guid != 0, "Act V seed {seed}: InitFn72 AncientsAltar missing");
        assert!(v5.a5q5_summit_door_initialized && v5.a5q5_summit_door_mode == 2, "Act V seed {seed}: InitFn76 SummitDoor did not run");
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn neutral_hellforge_sends_state_on_fresh_population_only() {
    use crate::{egress::frame, preset_resources::act1_town::moor_border::room_population::OBJECT};
    use d2_gs::{d2gs_messages::{FrameLen, ServerMessage, s2c, s2c_frame_len}, skill_casts::CastPacket};

    fn object_packets(client: &Client, guid: u32) -> Vec<ServerMessage> {
        let bytes = client.queue.chain().concat();
        let mut rest = bytes.as_slice();
        let mut packets = Vec::new();
        while !rest.is_empty() {
            let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("incomplete room packet") };
            let (packet, tail) = rest.split_at(size);
            rest = tail;
            let message = ServerMessage::decode(packet).unwrap();
            let id = match &message {
                ServerMessage::WorldObject(o) => o.unit_id,
                ServerMessage::Cast(CastPacket::ObjectState { unit_id, .. }) => *unit_id,
                _ => continue,
            };
            if id == guid {
                packets.push(message);
            }
        }
        packets
    }

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    world.add_players(1);
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 30, true, 0);
    game.clients[0].room = None;
    game.clients[0].level_act = Some(3);

    // The seal's initializer leaves the neutral mode alone. Only the forge reapplies it.
    for (level, class, init) in [(RIVER_OF_FLAME, 0x178, 48), (CHAOS_SANCTUARY, 0x188, 56)] {
        let stage = &mut world.population.stage;
        let index = (0..stage.rooms.len())
            .find(|&i| {
                if stage.rooms[i].level != level {
                    return false;
                }
                stage.create_monster_presets(i).unwrap();
                stage.rooms[i].preset_units().iter().any(|&[kind, id, mode, _, _]| (kind, id, mode) == (OBJECT, class, 0))
            })
            .expect("neutral object preset");
        let room = world.town_count + index;
        super::transition::on_client_room_change(&mut world, Some(&mut area), &mut game, &[], 0, room).unwrap();
        assert_eq!(world.clients[room], 1);
        assert!(!world.populated[room]);
        game.clients[0].queue = Default::default();
        act45_live::pull_act45_view(&mut world.population.quest_view.act45, area.quests().unwrap());
        world.init_new_rooms(area.map_mut()).unwrap();
        super::host::link_population(&mut world, &mut area, &mut game, &[], &[]);
        frame::update_single_client(&mut game, 0).unwrap();

        let object = world.objects.iter().find(|o| o.room == room && o.class == class).unwrap();
        assert_eq!(object.shape.init, init);
        let guid = object.guid;
        let assign = ServerMessage::WorldObject(s2c::WorldObject {
            unit_type: 2,
            unit_id: guid,
            object: class as u16,
            x: object.position[0] as u16,
            y: object.position[1] as u16,
            object_param: 0,
            interact_type: 0,
        });
        let mut expected = vec![assign.clone()];
        if init == 48 {
            expected.push(ServerMessage::Cast(CastPacket::ObjectState {
                unit_type: 2, unit_id: guid, message: 3, targetable: true, anim_mode: 0,
            }));
        }
        assert_eq!(object_packets(&game.clients[0], guid), expected);

        frame::process_unit_update_flags(&mut game);
        super::transition::clear_client_room(&mut world, Some(&mut area), &mut game, &[], 0).unwrap();
        game.clients[0].queue = Default::default();
        super::transition::on_client_room_change(&mut world, Some(&mut area), &mut game, &[], 0, room).unwrap();
        assert_eq!(object_packets(&game.clients[0], guid), [assign]);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn neutral_summit_statues_altar_and_door_send_state_after_assignment() {
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    for (room, info) in world.rooms.iter().enumerate() {
        if info.level == ARREAT_SUMMIT {
            world.clients[room] = 1;
        }
    }
    populate_level(&mut world, &mut area, &mut game, ARREAT_SUMMIT);
    super::host::link_objects(&world, &mut game, &world.linked_objects);
    for init in [63, 64, 65, 72, 73] {
        let object = world.objects.iter().find(|o| o.shape.init == init).unwrap();
        let update = game.object_updates.iter().find(|u| u.object_guid == Some(object.guid)).unwrap();
        let packets: Vec<_> = update.packets.iter().map(|p| ServerMessage::decode(p).unwrap()).collect();
        assert!(matches!(packets.as_slice(), [
            ServerMessage::WorldObject(assignment),
            ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode: 0, targetable: true, .. }),
        ] if assignment.unit_id == object.guid && assignment.object_param == 0 && *unit_id == object.guid), "init {init}: {packets:?}");
    }
}

/// Exercise all 21 initializers with classes selected by `InitFn` from `objects.bin`.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn all_21_act45_object_init_fns_match_expected_behavior() {
    let mut data = installed();
    let objects_bytes = data.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let obj_count = u32::from_le_bytes(objects_bytes[..4].try_into().unwrap()) as usize;
    let mut class_by_init = BTreeMap::<u8, i32>::new();
    for class in 0..obj_count {
        let init_fn = objects_bytes[4 + class * 0x1c0 + 0x1b1];
        class_by_init.entry(init_fn).or_insert(class as i32);
    }

    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let room = source.start.room;
    let pos = [world.rooms[room].origin[0] * 5 + 18, world.rooms[room].origin[1] * 5 + 23];
    world.swap_active(&mut map, None, Some(room)).unwrap();
    world.init_new_rooms(&mut map).unwrap();
    // Use a clear Frigid Highlands cell for initializers 62 and 69. Town rooms block monster
    // spawns with collision mask 0x0800.
    let mut wild_room = 0usize;
    let mut wild_pos = [0i32; 2];
    let mut prev_r = Some(room);
    'find_wild: for r in 0..world.rooms.len() {
        if world.rooms[r].level != FRIGID_HIGHLANDS {
            continue;
        }
        world.swap_active(&mut map, prev_r, Some(r)).unwrap();
        world.init_new_rooms(&mut map).unwrap();
        prev_r = Some(r);
        let mut pt = [world.rooms[r].origin[0] * 5 + 20, world.rooms[r].origin[1] * 5 + 20];
        if let Some(found_r) = crate::world::free_coords::with_neighbour_rooms(&mut map, Some(r), &mut pt, 2, 0x3c01, true)
            && world.rooms[found_r].level == FRIGID_HIGHLANDS
        {
            wild_room = found_r;
            wild_pos = pt;
            break 'find_wild;
        }
    }
    assert_ne!(wild_pos, [0, 0], "found open subtile in Frigid Highlands");

    // Helper: create a live object for `init_fn` with fresh view customization.
    let spawn_with_init_in = |world: &mut World<'_>, map: &mut crate::path::CollisionMap, init_fn: u8, in_room: usize, at: [i32; 2]| -> u32 {
        let class = *class_by_init
            .get(&init_fn)
            .unwrap_or_else(|| panic!("objects.bin has no class for InitFn {init_fn}"));
        world.create_object(map, class, at, in_room, 0).unwrap()
    };
    let spawn_with_init = |world: &mut World<'_>, map: &mut crate::path::CollisionMap, init_fn: u8, at: [i32; 2]| -> u32 {
        spawn_with_init_in(world, map, init_fn, room, at)
    };

    // Initializer 48 places the Hellforge.
    world.population.quest_view = QuestObjectView::default();
    world.population.quest_view.act45.a4q3_not_intro = false;
    let g48_intro = spawn_with_init(&mut world, &mut map, 48, pos);
    assert_eq!(world.object(g48_intro).unwrap().mode, 3, "InitFn 48 !not_intro -> mode 3");

    world.population.quest_view.act45.a4q3_not_intro = true;
    world.population.quest_view.act45.a4q3_forge_stage = 2;
    world.population.quest_view.act45.a4q3_prev = 0;
    world.population.quest_view.act45.a4q3_notify_prev2 = false;
    let g48_active = spawn_with_init(&mut world, &mut map, 48, pos);
    assert_eq!(world.object(g48_active).unwrap().mode, 2, "InitFn 48 active -> forge_stage");
    assert!(world.population.quest_view.act45.a4q3_notify_prev2, "InitFn 48 prev=0 -> notify prev=2");

    // Initializer 55 marks Diablo's starting point.
    world.population.quest_view = QuestObjectView::default();
    world.population.quest_view.act45.a4q2_seals = [true; 5];
    world.population.quest_view.act45.a4q2_seal_kills = 3;
    let g55 = spawn_with_init(&mut world, &mut map, 55, pos);
    assert_eq!(world.population.quest_view.act45.a4q2_seal_object, Some(g55));
    assert!(world.population.quest_view.act45.a4q2_waiting_seal_spawn);
    assert!(world.population.quest_view.act45.a4q2_trigger_diablo_spawn, "InitFn 55 all 5 seals + 3 kills -> trigger Diablo spawn");

    // Initializer 56 leaves the seal unchanged.
    let g56 = spawn_with_init(&mut world, &mut map, 56, pos);
    assert_eq!(world.object(g56).unwrap().mode, 0);

    // Initializer 62 places prisoners in the Frigid Highlands.
    world.population.quest_view = QuestObjectView::default();
    let _g62 = spawn_with_init_in(&mut world, &mut map, 62, wild_room, wild_pos);
    assert_eq!(world.population.quest_view.act45.a5q2_state, 2);
    assert!(world.population.quest_view.act45.a5q2_notify_prev1);
    assert!(world.population.quest_view.act45.a5q2_group_spawned[0]);
    assert!(world.population.quest_view.act45.a5q2_total_prisoners > 0);
    let total_after_first = world.population.quest_view.act45.a5q2_total_prisoners;
    // Reusing a position must not spawn a second group.
    let _g62_dup = spawn_with_init_in(&mut world, &mut map, 62, wild_room, wild_pos);
    assert_eq!(world.population.quest_view.act45.a5q2_total_prisoners, total_after_first);
    assert!(!world.population.quest_view.act45.a5q2_group_spawned[1]);

    // Initializers 63, 64 and 65 select Ancient statues 3, 1 and 2 respectively.
    world.population.quest_view = QuestObjectView::default();
    world.population.quest_view.act45.a5q5_statue_mode = [3, 4, 2];
    let g63 = spawn_with_init(&mut world, &mut map, 63, pos);
    let g64 = spawn_with_init(&mut world, &mut map, 64, pos);
    let g65 = spawn_with_init(&mut world, &mut map, 65, pos);
    assert_eq!(world.population.quest_view.act45.a5q5_statue_guid, [g65, g63, g64]);

    // Initializer 66 places Anya in town. Use a clear cell to avoid stacking test objects.
    let mut town_pt = [pos[0] + 5, pos[1] + 5];
    let town_r = crate::world::free_coords::with_neighbour_rooms(&mut map, Some(room), &mut town_pt, 2, 0x3c01, true).unwrap_or(room);
    world.population.quest_view = QuestObjectView::default();
    world.population.quest_view.act45.a5q3_anya_state = 2;
    world.population.quest_view.act45.a5q4_notified_completion = true;
    let g66 = spawn_with_init_in(&mut world, &mut map, 66, town_r, town_pt);
    assert!(world.population.quest_view.act45.a5q3_preset_loaded);
    assert_eq!(world.population.quest_view.act45.a5q3_preset_guid, g66);
    assert!(world.population.quest_view.act45.a5q3_run_seq_filter);
    assert!(world.population.quest_view.act45.a5q3_town_anya_spawned);
    assert!(world.object_events.iter().any(|e| e.guid == g66 && e.kind == slot::QUEST_ACTIVATION));

    // Initializer 67 marks Anya's position outside town.
    world.population.quest_view = QuestObjectView::default();
    let g67 = spawn_with_init(&mut world, &mut map, 67, pos);
    assert_eq!(world.population.quest_view.act45.a5q3_anya_start_object_guid, g67);
    assert!(world.object_events.iter().any(|e| e.guid == g67 && e.kind == slot::QUEST_ACTIVATION));

    // Initializer 68 places Nihlathak in town.
    world.population.quest_view = QuestObjectView::default();
    let g68 = spawn_with_init(&mut world, &mut map, 68, pos);
    assert_eq!(world.population.quest_view.act45.a5q3_nihlathak_object_guid, g68);
    assert!(world.population.quest_view.act45.a5q3_rescued_anya_alive);

    // Initializer 69 places Nihlathak outside town.
    world.population.quest_view = QuestObjectView::default();
    world.population.quest_view.act45.a5q3_anya_state_extra = 1;
    let _g69 = spawn_with_init_in(&mut world, &mut map, 69, wild_room, wild_pos);
    assert!(world.population.quest_view.act45.a5q3_nihlathak_spawned);
    assert_ne!(world.population.quest_view.act45.a5q3_nihlathak_guid, 0);

    // Initializer 70 leaves the object unchanged.
    if class_by_init.contains_key(&70) {
        let _g70 = spawn_with_init(&mut world, &mut map, 70, pos);
    }

    // Initializer 71 handles Larzuk's standard.
    world.population.quest_view = QuestObjectView::default();
    let _g71 = spawn_with_init(&mut world, &mut map, 71, pos);
    assert!(world.population.quest_view.act45.a5q1_larzuk_spawned);
    assert_ne!(world.population.quest_view.act45.a5q1_larzuk_guid, 0);

    // Initializer 72 handles the Ancients' altar.
    world.population.quest_view = QuestObjectView::default();
    world.population.quest_view.act45.a5q5_altar_mode = 2;
    let g72 = spawn_with_init(&mut world, &mut map, 72, pos);
    assert_eq!(world.population.quest_view.act45.a5q5_altar_guid, g72);
    assert_eq!(world.object(g72).unwrap().mode, 2);

    // Initializer 73 handles the Ancients' door.
    world.population.quest_view = QuestObjectView::default();
    world.population.quest_view.act45.a5q5_quest_completed = false;
    let g73_closed = spawn_with_init(&mut world, &mut map, 73, pos);
    assert_eq!(world.object(g73_closed).unwrap().mode, 0);
    world.population.quest_view.act45.a5q5_quest_completed = true;
    let g73_open = spawn_with_init(&mut world, &mut map, 73, pos);
    assert_eq!(world.object(g73_open).unwrap().mode, 2);

    // Initializer 74 handles frozen Anya.
    world.population.quest_view = QuestObjectView::default();
    let g74 = spawn_with_init(&mut world, &mut map, 74, pos);
    assert_eq!(world.population.quest_view.act45.a5q3_frozen_preset_guid, g74);
    assert!(world.population.quest_view.act45.a5q3_notify_prev2);

    // Baal's portal (75) moves from mode 1 to mode 2.
    world.population.quest_view = QuestObjectView::default();
    let g75_a = spawn_with_init(&mut world, &mut map, 75, pos);
    let g75_b = spawn_with_init(&mut world, &mut map, 75, pos);
    assert_eq!(world.object(g75_a).unwrap().mode, 1);
    assert_eq!(world.object(g75_b).unwrap().mode, 2);

    // The summit door (76) starts in mode 1 while the Ancients are undefeated, then uses mode 2.
    world.population.quest_view = QuestObjectView::default();
    let g76_a = spawn_with_init(&mut world, &mut map, 76, pos);
    let g76_b = spawn_with_init(&mut world, &mut map, 76, pos);
    assert_eq!(world.object(g76_a).unwrap().mode, 1);
    assert_eq!(world.object(g76_b).unwrap().mode, 2);

    // Portal 77 moves from mode 1 to mode 2.
    world.population.quest_view = QuestObjectView::default();
    let g77_a = spawn_with_init(&mut world, &mut map, 77, pos);
    let g77_b = spawn_with_init(&mut world, &mut map, 77, pos);
    assert_eq!(world.object(g77_a).unwrap().mode, 1);
    assert_eq!(world.object(g77_b).unwrap().mode, 2);

    // Portal 78 moves from mode 1 to mode 2.
    world.population.quest_view = QuestObjectView::default();
    let g78_a = spawn_with_init(&mut world, &mut map, 78, pos);
    let g78_b = spawn_with_init(&mut world, &mut map, 78, pos);
    assert_eq!(world.object(g78_a).unwrap().mode, 1);
    assert_eq!(world.object(g78_b).unwrap().mode, 2);

    // Check the zoo roll (79) with seed (0x2468ACE1, 666).
    world.population.quest_view = QuestObjectView::default();
    world.population.quest_view.act45.a5q6_quest_seed = Seed::from_words(0x2468_ACE1, 666);
    let mut expected_seed = Seed::from_words(0x2468_ACE1, 666);
    let monstats_len = world.population.monstats_len() as i32;
    let mut expected_zoo = 0;
    for _ in 0..10 {
        let r = expected_seed.roll_range(1, monstats_len);
        if world.population.monstats_is_zoo(r) {
            expected_zoo = r;
            break;
        }
    }
    if class_by_init.contains_key(&79) {
        let _g79 = spawn_with_init(&mut world, &mut map, 79, pos);
        assert!(world.population.quest_view.act45.a5q6_zoo_rolled);
        assert!(world.population.quest_view.act45.a5q6_broadcast_zoo);
        assert_eq!(world.population.quest_view.act45.a5q6_quest_flags, expected_zoo);
    }

    assert!(
        world.population.unported.is_empty(),
        "Zero unported records expected after all 21 InitFns: {:?}",
        world.population.unported
    );
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn infector_seal_needs_an_allocated_offset_room_and_a_clear_glow_site() {
    let mut data = installed();
    use crate::path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK};

    // Seed 7 places the seal seven subtiles north of the walkable southern approach.
    // The seal is visible from there, but the glow search starts one more room north.
    let (source, stage) = WorldSource::generate_act4(&mut data, 7).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let at = [7893, 5320];
    let approach = world.room_at(at).unwrap();
    let mut map = world.map.take().unwrap();
    world.swap_active(&mut map, None, Some(approach)).unwrap();
    world.init_new_rooms(&mut map).unwrap();
    let seal = world.objects.iter().find(|o| o.shape.operate == operate::DIABLO_SEAL_GLOW_1).unwrap().clone();
    let [x, y] = seal.position;
    assert_eq!([x, y], [7893, 5313]);
    // Check the floor before the harness installs the player's own blocking center.
    assert!(!map.block_player_type(Some(approach), at[0], at[1], PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK));
    world.map = Some(map);
    let (mut area, mut game) = live_harness(&mut data, &mut world, approach, at, 30, true, 0);
    assert!((x - at[0]).pow(2) + (y - at[1]).pow(2) <= 25 * 25, "within Telekinesis range");
    let offset = [x - 12, y - 52];
    let room = world.room_at(offset).unwrap();
    assert!(world.adjacent(approach).contains(&seal.room));
    assert!(world.near(seal.room).contains(&room));
    assert!(!world.adjacent(seal.room).contains(&room));
    let holds = world.portal_hold.clone();
    let index = area.quests().unwrap().find(int::TERRORS_END).unwrap();

    for blocked in [false, true] {
        if blocked {
            world.swap_active(area.map_mut(), Some(approach), Some(seal.room)).unwrap();
            let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
            move_player(&mut area, &mut game, player, seal.room, [x, y - 4]);
            assert!(world.adjacent(seal.room).contains(&room));
            for grid in &mut area.map_mut().rooms {
                grid.cells.fill(1);
            }
        }
        operate_and_dispatch(&mut world, &mut area, &mut game, seal.guid);
        let q = area.quests().unwrap();
        assert_eq!(q.list[index].sp.a4q2.infector, (offset[0], offset[1]));
        assert!(!q.list[index].sp.seals[0]);
        assert_eq!(world.object(seal.guid).unwrap().mode, 0);
        assert!(!world.object_events.iter().any(|e| e.guid == seal.guid));
        assert!(!world.objects.iter().any(|o| o.class == 0x83));
        assert_eq!(world.portal_hold, holds);
        assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(_))));
    }

    area.map_mut().rooms[room].cells.fill(0);
    operate_and_dispatch(&mut world, &mut area, &mut game, seal.guid);
    assert!(area.quests().unwrap().list[index].sp.seals[0]);
    assert_eq!(world.object(seal.guid).unwrap().mode, 1);
    assert_eq!(world.objects.iter().filter(|o| o.class == 0x83).map(|o| o.room).collect::<Vec<_>>(), [room]);
    assert!(world.portal_hold[room]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn hephasto_drops_one_hammer_at_his_current_level() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 30, true, 0);
    populate_level(&mut world, &mut area, &mut game, RIVER_OF_FLAME);

    // Let population attach the quest. Distinguish the live stat from the
    // original spawn level, the area's level and the killer's level.
    let boss = area.st.units.iter_mut().find(|u| u.kind == UNIT_MONSTER && u.class_id == 409).expect("Hephasto");
    let guid = boss.guid;
    boss.set(stat::LEVEL, 53);
    assert!(area.kill_scripted(guid, 0));
    let q = area.quests().unwrap();
    assert_eq!(q.list[q.find(int::FORGE).unwrap()].sp.a4q3.hammer_drops, 1);
    let drops = &area.st.loot.as_ref().unwrap().items;
    let levels: Vec<_> = drops.iter().filter(|drop| drop.item.code == code(b"hfh ")).map(|drop| drop.item.item_level).collect();
    assert_eq!(levels, [53]);
}

/// Live Act IV quests cover Izual, Hellforge drops, seal bosses, Diablo's death and the 75-second
/// save timer with 0x52 and 0x5D updates.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act4_live_quest_hooks_izual_hellforge_and_chaos_sanctuary_diablo() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let start_room = source.start.room;
    let start_pos = source.start.subtile;
    let (mut area, mut game) = live_harness(&mut data, &mut world, start_room, start_pos, 30, true, 0);

    // --- A4Q1: Izual kill -> Izual spirit (0x196) spawn + Tyrael reward flag ---
    populate_level(&mut world, &mut area, &mut game, PLAINS_OF_DESPAIR);
    let plains_room = world.rooms.iter().position(|r| r.level == PLAINS_OF_DESPAIR).unwrap();
    let plains_pt = [world.rooms[plains_room].origin[0] * 5 + 15, world.rooms[plains_room].origin[1] * 5 + 15];
    let izual_target = {
        let mut linked = Vec::new();
        let mut pending = Vec::new();
        act45_live::spawn_world_unit(
            &mut world,
            &mut area,
            &mut game,
            &crate::quest::Spawn::MonsterAt {
                class: 0x100, // Izual
                room: Some(plains_room as u32),
                x: plains_pt[0],
                y: plains_pt[1],
                mode: 1,
                radius: 5,
                flags: 0,
            },
            &mut linked,
            &mut pending,
        )
        .expect("spawn Izual")
    };
    // Place player in Plains of Despair room with Izual.
    let p_id = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    area.st.units[p_id as usize].room = izual_target.room;
    area.st.units[p_id as usize].pos = (izual_target.x, izual_target.y);
    if let Some(mut q) = area.st.quests.take() {
        act45_live::sync_live_quest_state(&world, &area, &mut q);
        area.st.quests = Some(q);
    }
    assert!(area.kill_scripted(izual_target.guid, 0), "kill Izual");
    {
        let q = area.quests().unwrap();
        assert!(get(&q.players[0].record, real::FALLEN_ANGEL, qs::JUST_COMPLETED));
        assert!(get(&q.players[0].record, real::FALLEN_ANGEL, qs::REWARD_AWAITS));
        let idx = q.find(int::FALLEN_ANGEL).unwrap();
        assert_eq!((q.list[idx].sp.a4q1.izual_x, q.list[idx].sp.a4q1.izual_y), (izual_target.x, izual_target.y));
    }
    // Four quest ticks pass the strict deadline of tick + 3 and spawn spirit 0x196 at Izual's death
    // spot.
    for t in 1..=4 {
        act45_live::process_quest_timers(&mut world, &mut area, &mut game, t * 800);
    }
    let spirit = area
        .st
        .units
        .iter()
        .find(|u| u.kind == UNIT_MONSTER && u.class_id == 0x196)
        .expect("Izual spirit (0x196) spawned after 3 quest ticks");
    assert_eq!(spirit.room, izual_target.room);

    // --- A4Q3: Hellforge smash -> Soulstone crush + 4 gems + 1 Normal rune ---
    populate_level(&mut world, &mut area, &mut game, RIVER_OF_FLAME);
    let forge = world
        .objects
        .iter()
        .find(|o| o.shape.operate == operate::HELLFORGE)
        .cloned()
        .expect("Hellforge object in River of Flame");
    area.st.units[p_id as usize].room = Some(forge.room as u32);
    area.st.units[p_id as usize].pos = (forge.position[0], forge.position[1]);
    // Give player Mephisto's Soulstone ('mss ') and equipped Hellforge Hammer ('hfh ').
    {
        let loot = area.st.loot.as_mut().unwrap();
        let mss_class = loot.data.tables.class_from_code(code(b"mss ")).expect("mss ");
        let mss = make_test_item(7001, mss_class, code(b"mss "), item_mode::CONTAINER, 0, 0);
        loot.inventory(0).items.push(mss);
    }
    equip_test_item(&mut area, p_id, 7002, code(b"hfh "), body::RIGHT_ARM);
    // Operate 1 (mode 0): places Soulstone on forge -> mode 1 -> opens to mode 2.
    operate_and_drain(&mut world, &mut area, &mut game, forge.guid);
    assert_eq!(world.object(forge.guid).unwrap().mode, 1);
    let delay1 = forge.shape.frame_cnt[1] >> 8;
    step_object_events(&mut world, &mut area, &mut game, delay1 + 2);
    assert_eq!(world.object(forge.guid).unwrap().mode, 2);
    // No primary GUID means no strike, even with the hammer in an arm slot.
    let primary = area.st.loot.as_mut().unwrap().inventory(0).primary_weapon.take();
    assert_eq!(primary, Some(7002));
    operate_and_drain(&mut world, &mut area, &mut game, forge.guid);
    let q = area.quests().unwrap();
    assert_eq!(q.players[0].weapon, 0);
    assert_eq!(q.list[q.find(int::FORGE).unwrap()].sp.a4q3.hammer_strikes, 0);
    area.st.loot.as_mut().unwrap().inventory(0).primary_weapon = primary;
    // Operate 3 times in mode 2 with equipped Hellforge Hammer -> 3rd strike smashes forge!
    let ground_before = area.st.loot.as_ref().unwrap().items.len();
    operate_and_drain(&mut world, &mut area, &mut game, forge.guid);
    operate_and_drain(&mut world, &mut area, &mut game, forge.guid);
    assert_eq!(world.object(forge.guid).unwrap().mode, 2);
    // Start the last strike with an empty room update list. The forge links before
    // the hammer leaves the player's hand, so the inventory update is newer.
    super::host::flush_object_updates(&mut world, &mut game);
    crate::egress::frame::process_unit_update_flags(&mut game);
    operate_and_drain(&mut world, &mut area, &mut game, forge.guid);
    assert_eq!(world.object(forge.guid).unwrap().mode, 3, "3rd hammer strike sets forge mode 3");
    super::host::flush_object_updates(&mut world, &mut game);
    let update = game.object_updates.iter().find(|update| update.object_guid == Some(forge.guid)).unwrap();
    assert_eq!(update.after, 0);
    assert_eq!(game.update_list, [0]);
    {
        let q = area.quests().unwrap();
        assert!(get(&q.players[0].record, real::FORGE, qs::JUST_COMPLETED));
        assert!(get(&q.players[0].record, real::FORGE, qs::REWARD_AWAITS));
    }
    // Step event 7 across all 4 gem stages (initial FrameCnt[3]>>8 + 3 * 0x14 frames).
    let delay3 = forge.shape.frame_cnt[3] >> 8;
    step_object_events(&mut world, &mut area, &mut game, delay3 + 0x14 * 4 + 10);
    let ground_after = area.st.loot.as_ref().unwrap().items.len();
    assert_eq!(ground_after - ground_before, 5, "Hellforge drops 4 gems + 1 rune in expansion");

    // --- A4Q2: Chaos Sanctuary 5 Diablo seals -> 3 seal bosses -> Diablo spawn -> Diablo kill ---
    populate_level(&mut world, &mut area, &mut game, CHAOS_SANCTUARY);
    let seals: Vec<_> = world
        .objects
        .iter()
        .filter(|o| {
            matches!(
                o.shape.operate,
                operate::DIABLO_SEAL_KILL_CHAOS
                    | operate::DIABLO_SEAL_GLOW_1
                    | operate::DIABLO_SEAL_GLOW_2
                    | operate::DIABLO_SEAL_GLOW_3
            )
        })
        .cloned()
        .collect();
    assert_eq!(seals.len(), 5, "Chaos Sanctuary has 5 Diablo seals");
    for seal in &seals {
        area.st.units[p_id as usize].room = Some(seal.room as u32);
        area.st.units[p_id as usize].pos = (seal.position[0], seal.position[1]);
        operate_and_drain(&mut world, &mut area, &mut game, seal.guid);
    }
    {
        let q = area.quests().unwrap();
        let idx = q.find(int::TERRORS_END).unwrap();
        assert!(q.list[idx].sp.seals.iter().all(|&s| s), "all 5 seals activated");
    }
    let glows: Vec<_> = world.objects.iter().filter(|o| o.class == 0x83 && world.rooms[o.room].level == CHAOS_SANCTUARY).collect();
    assert_eq!(glows.len(), 3);
    for glow in glows {
        assert!(world.portal_hold[glow.room], "seal glow {} must keep its spawn room active", glow.guid);
    }
    // Allow 30 frames for the three Seal Glow timers (event 7). Occupied cells delay a boss spawn
    // by ten frames per retry.
    let seal_bosses_of = |area: &Area| -> Vec<(u32, i16)> {
        area.st
            .units
            .iter()
            .filter(|u| u.kind == UNIT_MONSTER)
            .filter_map(|u| {
                let hc = *area.st.combat.monskill.boss_no.get(&u.id)?;
                matches!(hc, 0x24 | 0x25 | 0x26).then_some((u.guid, hc))
            })
            .collect()
    };
    step_object_events(&mut world, &mut area, &mut game, 30);
    for _ in 0..10 {
        if seal_bosses_of(&area).len() == 3 {
            break;
        }
        step_object_events(&mut world, &mut area, &mut game, 10);
    }
    let seal_bosses = seal_bosses_of(&area);
    assert_eq!(
        seal_bosses.len(),
        3,
        "All 3 Chaos Sanctuary seal bosses (Infector 0x24, De Seis 0x25, Vizier 0x26) spawned: {seal_bosses:?}"
    );
    // Killing all three seal bosses clears the sanctuary and starts Diablo's spawn timer.
    for &(boss_guid, _) in &seal_bosses {
        assert!(area.kill_scripted(boss_guid, 0), "kill seal boss {boss_guid}");
    }
    let requests = area.quests_mut().map(crate::quest::session::take_requests).unwrap_or_default();
    for req in requests {
        let _ = object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &req);
    }
    {
        let q = area.quests().unwrap();
        assert!(a4q2::all_seals_activated(q), "all 5 seals + 3 bosses cleared -> all_seals_activated");
    }
    // Allow 22 quest ticks for ten timer firings. The strict deadline makes timeout 1 fire every
    // other tick.
    for t in 1..=22 {
        act45_live::process_quest_timers(&mut world, &mut area, &mut game, 10_000 + t * 800);
    }
    let diablo = area
        .st
        .units
        .iter()
        .find(|u| u.kind == UNIT_MONSTER && u.class_id == 0xf3)
        .expect("Diablo (0xf3) spawned at DiabloStartPoint");
    assert!(diablo.resurrect, "the live unit is eligible for inactive storage");
    assert!(world.population.units.iter().any(|u| u.kind == i32::from(qunit::MONSTER) && u.guid as u32 == diablo.guid && u.resurrect));
    let diablo = (diablo.guid, diablo.room, diablo.pos);
    let absent = Request::InitFlags { unit: crate::quest::UnitRef { unit_type: qunit::MONSTER, guid: u32::MAX } };
    assert!(!object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &absent).unwrap());
    // Move the player into Diablo's room for the kill.
    area.st.units[p_id as usize].room = diablo.1;
    area.st.units[p_id as usize].pos = diablo.2;
    if let Some(mut q) = area.st.quests.take() {
        act45_live::sync_live_quest_state(&world, &area, &mut q);
        q.tick_ms = 49_200;
        area.st.quests = Some(q);
    }
    area.st.ai.history_tick_ms = Some(50_000);
    assert!(area.kill_scripted(diablo.0, 0), "kill Diablo");
    {
        let q = area.quests().unwrap();
        assert_eq!(q.list[q.find(int::TERRORS_END).unwrap()].sp.kill_tick, 50_000);
        assert!(get(&q.players[0].record, real::TERRORS_END, qs::COMPLETED));
        assert!(get(&q.players[0].record, real::TERRORS_END, qs::JUST_COMPLETED));
    }
    // Pass the 75-second delay after the kill at 50,000 ms. Two ticks let the save timer fire.
    for t in 0..2 {
        act45_live::process_quest_timers(&mut world, &mut area, &mut game, 125_001 + t * 800);
    }
    {
        let q = area.quests().unwrap();
        let idx = q.find(int::TERRORS_END).unwrap();
        assert!(q.list[idx].sp.save_sent, "QuitGameAfterDia fired 75000ms save timer");
        assert!(
            q.requests.iter().any(|r| matches!(r, Request::SaveFile)),
            "Request::SaveFile queued after 75000ms"
        );
    }
    // Refreshing quest data (0x40) returns the quest log (0x52).
    let before_bytes: usize = game.clients[0].queue.chain().iter().map(Vec::len).sum();
    act45_live::refresh_quest_data(&mut world, &mut area, &mut game, 0);
    let after_bytes: usize = game.clients[0].queue.chain().iter().map(Vec::len).sum();
    assert!(after_bytes > before_bytes, "refresh_quest_data queued 0x28/0x52");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn prison_of_ice_refresh_and_operate_search_the_cursor_before_eligible_carried_copies() {
    use crate::item::{
        generate::{PAGE_NONE, stat::QUESTITEMDIFFICULTY},
        item_save_replenish_tests::make_item,
        pickup::PAGE_INVENTORY,
        trade::{PAGE_TRADE_OWN, PAGE_TRADE_PARTNER},
    };

    let mut data = installed();
    let mut rules = GAME;
    rules.difficulty = 1;
    let (source, stage) = WorldSource::generate_act5_for_difficulty(&mut data, COMMITTED_MAP_SEED, 1).unwrap();
    let mut world = World::new(&source, stage, start(), rules).unwrap();
    let room = source.start.room;
    let pos = source.start.subtile;
    let (mut area, mut game) = live_harness(&mut data, &mut world, room, pos, 45, true, 1);
    let frozen = world.create_object(area.map_mut(), 0x22e, pos, room, 0).unwrap();
    let loot = area.st.loot.as_mut().unwrap();
    for (guid, name, page, difficulty) in [
        (7000, b"ice ", PAGE_INVENTORY, 0),
        (7001, b"ice ", PAGE_TRADE_PARTNER, 2),
        (7002, b"tr2 ", PAGE_INVENTORY, 0),
        (7003, b"tr2 ", PAGE_TRADE_PARTNER, 1),
        (7004, b"tr2 ", PAGE_NONE, 2),
    ] {
        let mode = if page == PAGE_NONE { item_mode::CURSOR } else { item_mode::CONTAINER };
        let mut item = make_item(&loot.data.tables, guid, name, mode, page, 0);
        item.set(QUESTITEMDIFFICULTY, difficulty);
        loot.inventory(0).items.push(item);
    }
    let visible = |area: &Area| area.quests().unwrap().players[0].items.iter().map(|i| i.guid).collect::<Vec<_>>();
    act45_live::refresh_quest_data(&mut world, &mut area, &mut game, 0);
    assert_eq!(visible(&area), [7004]);
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    inv.items[4].set(QUESTITEMDIFFICULTY, 0);
    inv.items[3].page = PAGE_TRADE_OWN;
    act45_live::refresh_quest_data(&mut world, &mut area, &mut game, 0);
    assert_eq!(visible(&area), [7003]);
    area.st.loot.as_mut().unwrap().inventory(0).items.pop();

    // Neither the lower-difficulty potion nor the partner's offer can thaw Anya.
    game.clients[0].queue = Default::default();
    operate_and_drain(&mut world, &mut area, &mut game, frozen);
    let missing = crate::quest::npc_info(qunit::OBJECT, frozen, &[(0, 0x4EA3)]);
    assert!(game.clients[0].queue.chain().concat().starts_with(&missing));
    let q = area.quests().unwrap();
    let index = q.find(int::PRISON_OF_ICE).unwrap();
    assert_eq!((q.list[index].sp.a5q3.potions, q.list[index].sp.a5q3.anya_state), (0, 0));
    assert!(!q.qget(0, real::PRISON_OF_ICE, qs::REWARD_AWAITS));
    let loot = area.st.loot.as_mut().unwrap();
    assert_eq!(loot.inventory(0).items.len(), 4);
    for (guid, mode, page, difficulty) in [(7005, item_mode::CONTAINER, PAGE_INVENTORY, 1), (7006, item_mode::CURSOR, PAGE_NONE, 2)] {
        let mut potion = make_item(&loot.data.tables, guid, b"ice ", mode, page, 0);
        potion.set(QUESTITEMDIFFICULTY, difficulty);
        loot.inventory(0).items.push(potion);
    }
    area.quests_mut().unwrap().list[index].sp.a5q3.potions = 1;
    // Test the callback directly. The ordinary object interaction gate requires an empty cursor.
    object_effects::dispatch_quest_operate(&mut world, &mut area, &mut game, frozen, 0, operate::RESCUE_ANYA).unwrap();
    let q = area.quests().unwrap();
    assert_eq!((q.list[index].sp.a5q3.potions, q.list[index].sp.a5q3.anya_state), (0, 1));
    assert!(q.qget(0, real::PRISON_OF_ICE, qs::REWARD_AWAITS));
    assert!(q.qget(0, real::PRISON_OF_ICE, qs::JUST_COMPLETED));
    assert_eq!(visible(&area), [7003, 7005]);
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!(inv.items.iter().map(|i| i.guid).collect::<Vec<_>>(), [7000, 7001, 7002, 7003, 7005]);

    // Malah checks for a replacement scroll on the message itself, between frames.
    let q = area.quests_mut().unwrap();
    q.qset(0, real::PRISON_OF_ICE, qs::COMPLETED);
    q.qset(0, real::PRISON_OF_ICE, qs::STEP8);
    q.qunset(0, real::PRISON_OF_ICE, qs::REWARD_AWAITS);
    let malah = Target { class: 0x201, unit_type: qunit::MONSTER, guid: 8000, ..Default::default() };
    for (page, replacement) in [(PAGE_TRADE_OWN, false), (PAGE_TRADE_PARTNER, true)] {
        area.st.loot.as_mut().unwrap().inventory(0).items[3].page = page;
        act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
            q.on_npc_gossip(0, Some(malah), 0x4EA4, seeds);
            assert_eq!(q.has_item(0, code(b"tr2 ")), !replacement);
            assert_eq!(q.list[index].sp.a5q3.scroll_given, replacement);
            assert!(!q.requests.iter().any(|r| matches!(r, Request::RewardItem { .. })));
        }).unwrap();
        let inv = area.st.loot.as_mut().unwrap().inventory(0);
        assert_eq!(inv.items.iter().filter(|i| i.code == code(b"tr2 ")).count(), 2 + usize::from(replacement));
    }
}

/// 4. Act V live-world quest hooks (`A5Q1` Shenk, `A5Q2` Barbarian prison doors, `A5Q3` Frozen Anya
/// + Malah thaw, `A5Q4` Anya red portal `0x3c -> 0x79` + Nihlathak kill, `A5Q5` Arreat Summit
/// Ancients Altar -> Korlic/Madawc/Talic -> Worldstone gate & XP reward, `A5Q6` Baal kill).
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act5_live_quest_hooks_shenk_prisoners_anya_nihlathak_ancients_baal() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let start_room = source.start.room;
    let start_pos = [world.rooms[start_room].origin[0] * 5 + 18, world.rooms[start_room].origin[1] * 5 + 23];
    let (mut area, mut game) = live_harness(&mut data, &mut world, start_room, start_pos, 25, true, 0);
    let p_id = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;

    // Populate Harrogath (`0x6d`) -> Larzuk (`0x1ff`) and Nihlathak (`0x202`) spawn via InitFn 71 & 68.
    populate_level(&mut world, &mut area, &mut game, HARROGATH);
    assert!(area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && u.class_id == 0x1ff), "Larzuk spawned in Harrogath");

    // --- A5Q1: Shenk the Overseer kill -> Larzuk reward activation ---
    populate_level(&mut world, &mut area, &mut game, BLOODY_FOOTHILLS);
    let (shenk_guid, shenk_room, shenk_pos) = area
        .st
        .units
        .iter()
        .find(|u| u.kind == UNIT_MONSTER && area.st.combat.monskill.boss_no.get(&u.id) == Some(&0x2a))
        .map(|u| (u.guid, u.room.expect("Shenk room"), u.pos))
        .unwrap_or_else(|| {
            let bf_room = world.rooms.iter().position(|r| r.level == BLOODY_FOOTHILLS).unwrap();
            let mut pt = [world.rooms[bf_room].origin[0] * 5 + 20, world.rooms[bf_room].origin[1] * 5 + 20];
            let found_r = crate::world::free_coords::with_neighbour_rooms(area.map_mut(), Some(bf_room), &mut pt, 2, 0x3c01, true).unwrap_or(bf_room);
            let mut linked = Vec::new();
            let mut pending = Vec::new();
            let t = act45_live::spawn_world_unit(
                &mut world,
                &mut area,
                &mut game,
                &crate::quest::Spawn::SuperUnique {
                    super_unique: 0x2a, // Shenk the Overseer
                    room: Some(found_r as u32),
                    x: pt[0],
                    y: pt[1],
                },
                &mut linked,
                &mut pending,
            )
            .expect("spawn Shenk");
            (t.guid, t.room.unwrap(), (t.x, t.y))
        });
    let bf_room = shenk_room as usize;
    let bf_pos = [shenk_pos.0, shenk_pos.1];
    area.st.units[p_id as usize].room = Some(shenk_room);
    area.st.units[p_id as usize].pos = shenk_pos;
    if let Some(mut q) = area.st.quests.take() {
        act45_live::sync_live_quest_state(&world, &area, &mut q);
        area.st.quests = Some(q);
    }
    assert!(area.kill_scripted(shenk_guid, 0), "kill Shenk");
    {
        let q = area.quests().unwrap();
        assert!(get(&q.players[0].record, real::SIEGE, qs::JUST_COMPLETED));
        assert!(get(&q.players[0].record, real::SIEGE, qs::REWARD_AWAITS));
    }

    // --- A5Q2: Frigid Highlands Barbarian prison doors -> freed barbarians + Qual-Kehk reward ---
    populate_level(&mut world, &mut area, &mut game, FRIGID_HIGHLANDS);
    let group_count = {
        let q = area.quests().unwrap();
        let idx = q.find(int::RESCUE).unwrap();
        let d = &q.list[idx].sp.a5q2;
        d.group_spawned.iter().filter(|&&s| s).count()
    };
    assert!(group_count >= 1, "Frigid Highlands spawned CagedWussie groups");
    // Ensure all 3 groups are spawned (if a seed places fewer than 3 in Frigid Highlands, top up for the unit check).
    if group_count < 3 {
        let idx = area.quests().unwrap().find(int::RESCUE).unwrap();
        let q = area.quests_mut().unwrap();
        for g in group_count..3 {
            q.list[idx].sp.a5q2.group_spawned[g] = true;
            q.list[idx].sp.a5q2.group_complete[g] = true;
        }
    }
    // Spawn & kill a prison barricade door (0x1b2) beside each spawned prisoner group.
    world.push_rooms(&mut area);
    for g in 0..group_count {
        let barricade = prisoner_tests::spawn_door(&mut world, &mut area, &mut game, g);
        area.st.units[p_id as usize].room = barricade.room;
        area.st.units[p_id as usize].pos = (barricade.x, barricade.y);
        if let Some(mut q) = area.st.quests.take() {
            act45_live::sync_live_quest_state(&world, &area, &mut q);
            area.st.quests = Some(q);
        }
        assert!(area.kill_scripted(barricade.guid, 0), "kill barricade {g}");
        // Advance the barricade from dying (0) to dead (12) so the quest can find it.
        area.set_quest_monster_mode(barricade.guid, 12);
        let guid = area.quests().unwrap().quest(int::RESCUE).sp.a5q2.prisoner_guids[g * 5].unwrap();
        prisoner_tests::think(&mut area, guid);
        act45_live::tick_barricade_prisoners(&mut world, &mut area, &mut game);
    }
    {
        let q = area.quests().unwrap();
        let idx = q.find(int::RESCUE).unwrap();
        assert!(q.list[idx].sp.a5q2.freed >= 12, "freed at least 12 barbarians: {}", q.list[idx].sp.a5q2.freed);
        assert!(get(&q.players[0].record, real::RESCUE, qs::JUST_COMPLETED));
        assert!(get(&q.players[0].record, real::RESCUE, qs::REWARD_AWAITS));
    }

    // --- A5Q3 Frozen Anya thaw + A5Q4 Anya red portal (0x3c -> 0x79) + Nihlathak kill ---
    area.st.units[p_id as usize].room = Some(start_room as u32);
    area.st.units[p_id as usize].pos = (start_pos[0], start_pos[1]);
    let frozen_anya_guid = world
        .create_object(area.map_mut(), 0x22e, start_pos, start_room, 0)
        .expect("create Frozen Anya 0x22e");
    if let Some(quests) = area.quests_mut() {
        act45_live::push_act45_view(&mut world.population.quest_view.act45, quests);
    }
    // Give player Malah's Potion of Thawing ('ice ').
    {
        let loot = area.st.loot.as_mut().unwrap();
        let ice_class = loot.data.tables.class_from_code(code(b"ice ")).expect("ice ");
        let ice = make_test_item(7010, ice_class, code(b"ice "), item_mode::CONTAINER, 0, 0);
        loot.inventory(0).items.push(ice);
    }
    operate_and_drain(&mut world, &mut area, &mut game, frozen_anya_guid);
    {
        let q = area.quests().unwrap();
        assert!(get(&q.players[0].record, real::PRISON_OF_ICE, qs::JUST_COMPLETED));
        assert!(get(&q.players[0].record, real::PRISON_OF_ICE, qs::REWARD_AWAITS));
    }
    // 4 quest timer ticks (timeout 1 fires every 2 ticks; step 0 opens ice, step 1 spawns 0x20f).
    for t in 0..4 {
        act45_live::process_quest_timers(&mut world, &mut area, &mut game, 60_000 + t * 800);
    }
    assert!(area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && u.class_id == 0x20f), "Thawed Anya (0x20f) spawned");
    assert!(world.object(frozen_anya_guid).is_none(), "Frozen Anya ice block removed after thaw");

    // Spawn town Anya (0x200), send 0x4EA9 + close dialog -> Anya red portal (0x3c -> 0x79) spawns!
    let anya_town = {
        let mut linked = Vec::new();
        let mut pending = Vec::new();
        act45_live::spawn_world_unit(
            &mut world,
            &mut area,
            &mut game,
            &crate::quest::Spawn::MonsterNear {
                class: 0x200,
                room: Some(start_room as u32),
                x: start_pos[0],
                y: start_pos[1],
                resurrect: true,
            },
            &mut linked,
            &mut pending,
        )
        .expect("spawn Town Anya 0x200")
    };
    let portal_at = [anya_town.x + 10, anya_town.y + 5];
    let portal_room = area.map_mut().find_better_nearby_room(anya_town.room.map(|r| r as usize), portal_at[0], portal_at[1]).unwrap();
    area.map_mut().add_vector(Some(portal_room), portal_at[0], portal_at[1], 1, 1, 0x400);
    act45_live::npc_gossip_with_world(&mut world, &mut area, &mut game, 0, anya_town.guid, 0x4EA9);
    act45_live::npc_cancel_with_world(&mut world, &mut area, &mut game, 0, anya_town.guid);
    let anya_portal = world
        .objects
        .iter()
        .find(|o| o.class == 0x3c && o.shrine == NIHILATHAKS_TEMPLE as u8)
        .expect("Anya red portal (0x3c -> Nihlathak's Temple 0x79) spawned");
    assert_eq!((anya_portal.room, anya_portal.position), (portal_room, portal_at));
    assert!(anya_portal.pair.is_some(), "Anya red portal paired with return portal in 0x79");

    // A5Q4 Nihlathak kill -> Anya personalize reward activation (spawn in wild Bloody Foothills room).
    let nihlathak = {
        let mut linked = Vec::new();
        let mut pending = Vec::new();
        act45_live::spawn_world_unit(
            &mut world,
            &mut area,
            &mut game,
            &crate::quest::Spawn::SuperUnique {
                super_unique: 0x3c,
                room: Some(bf_room as u32),
                x: bf_pos[0],
                y: bf_pos[1],
            },
            &mut linked,
            &mut pending,
        )
        .expect("spawn Nihlathak")
    };
    area.st.units[p_id as usize].room = nihlathak.room;
    area.st.units[p_id as usize].pos = (nihlathak.x, nihlathak.y);
    if let Some(mut q) = area.st.quests.take() {
        act45_live::sync_live_quest_state(&world, &area, &mut q);
        area.st.quests = Some(q);
    }
    assert!(area.kill_scripted(nihlathak.guid, 0), "kill Nihlathak");
    {
        let q = area.quests().unwrap();
        assert!(get(&q.players[0].record, real::BETRAYAL, qs::JUST_COMPLETED));
        assert!(get(&q.players[0].record, real::BETRAYAL, qs::REWARD_AWAITS));
    }

    // --- A5Q5: Arreat Summit Ancients Altar -> awaken Korlic/Madawc/Talic -> kill -> Gate + XP ---
    populate_level(&mut world, &mut area, &mut game, ARREAT_SUMMIT);
    // The Summit presets become objects. No statue monster runs an AI turn to spawn the fighters.
    assert!(!area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && (0x219..=0x21B).contains(&u.class_id)));
    let altar = world
        .objects
        .iter()
        .find(|o| o.shape.operate == operate::ANCIENTS_ALTAR)
        .cloned()
        .expect("Ancients Altar on Arreat Summit");
    let gate = world
        .objects
        .iter()
        .find(|o| o.shape.operate == operate::WORLDSTONE_PORTAL)
        .cloned()
        .expect("AncientsDoor / Worldstone gate on Arreat Summit");
    move_player(&mut area, &mut game, p_id, altar.room, altar.position);
    let level_before = area.st.units[p_id as usize].stat(stat::LEVEL);
    // Operate altar (mode 0 -> 1, sends 0x27 with 0x4E22), then respond 0x31 with 0x4E22!
    operate_and_drain(&mut world, &mut area, &mut game, altar.guid);
    assert_eq!(world.object(altar.guid).unwrap().mode, 1);
    act45_live::npc_gossip_with_world(&mut world, &mut area, &mut game, 0, altar.guid, 0x4E22);
    assert!(area.quests().unwrap().quest(int::RITE).sp.a5q5.fight_started);
    for &guid in &area.quests().unwrap().quest(int::RITE).sp.a5q5.statue_guid {
        let statue = world.object(guid).expect("registered Summit statue");
        assert!(world.portal_hold[statue.room]);
    }
    // Advance 25 frames so all 3 statue event-7 timers fire -> spawn Korlic, Madawc, Talic!
    step_object_events(&mut world, &mut area, &mut game, 25);
    let ancients: Vec<(u32, i16)> = area
        .st
        .units
        .iter()
        .filter(|u| u.kind == UNIT_MONSTER)
        .filter_map(|u| {
            let hc = *area.st.combat.monskill.boss_no.get(&u.id)?;
            matches!(hc, 0x2b | 0x2c | 0x2d).then_some((u.guid, hc))
        })
        .collect();
    assert_eq!(ancients.len(), 3, "All 3 Ancients (Talic 0x2b, Madawc 0x2c, Korlic 0x2d) spawned: {ancients:?}");
    for &(ancient_guid, _) in &ancients {
        assert!(area.kill_scripted(ancient_guid, 0), "kill Ancient {ancient_guid}");
    }
    let requests = area.quests_mut().map(crate::quest::session::take_requests).unwrap_or_default();
    for req in requests {
        let _ = object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &req);
    }
    {
        let q = area.quests().unwrap();
        assert!(get(&q.players[0].record, real::RITE, qs::COMPLETED));
        assert!(get(&q.players[0].record, real::RITE, qs::JUST_COMPLETED));
    }
    let level_after = area.st.units[p_id as usize].stat(stat::LEVEL);
    assert!(level_after > level_before, "Ancients XP reward leveled player up: {level_before} -> {level_after}");
    // Worldstone gate now opens when operated!
    operate_and_drain(&mut world, &mut area, &mut game, gate.guid);
    assert_eq!(world.object(gate.guid).unwrap().mode, 1, "Worldstone gate opened after Ancients defeated");

    // --- A5Q6: Baal Throne stairs open + Baal kill quest completion ---
    {
        let q = area.quests_mut().unwrap();
        assert_eq!(qhooks::special_level_condition(q, None, 0x83, a5q6::WORLDSTONE_CHAMBER), 1);
        a5q6::set_flag_to_opened_stairs(q);
        assert_eq!(qhooks::special_level_condition(q, None, 0x83, a5q6::WORLDSTONE_CHAMBER), 0);
    }
    // Place Baal (0x220) in a wild room tagged as Worldstone Chamber (0x84) and kill him.
    let baal = {
        let mut linked = Vec::new();
        let mut pending = Vec::new();
        act45_live::spawn_world_unit(
            &mut world,
            &mut area,
            &mut game,
            &crate::quest::Spawn::MonsterAt {
                class: 0x220, // Baal in the Worldstone Chamber
                room: Some(bf_room as u32),
                x: bf_pos[0],
                y: bf_pos[1],
                mode: 1,
                radius: 5,
                flags: 0,
            },
            &mut linked,
            &mut pending,
        )
        .expect("spawn Baal 0x220")
    };
    area.st.units[p_id as usize].room = baal.room;
    area.st.units[p_id as usize].pos = (baal.x, baal.y);
    if let Some(q) = area.quests_mut() {
        q.room_levels.insert(bf_room as u32, a5q6::WORLDSTONE_CHAMBER);
        q.players[0].room = baal.room;
        q.players[0].level = Some(a5q6::WORLDSTONE_CHAMBER);
    }
    let reward = area.quests().unwrap().seed.clone().roll_range(1500, 3000);
    assert!(area.kill_scripted(baal.guid, 0), "kill Baal");
    {
        let q = area.quests().unwrap();
        assert!(get(&q.players[0].record, real::EVE, qs::COMPLETED));
        assert!(get(&q.players[0].record, real::EVE, qs::JUST_COMPLETED));
        let pile = &area.st.loot.as_ref().unwrap().items.last().expect("Baal quest gold").item;
        assert_eq!((pile.code, pile.stat(crate::item::generate::stat::GOLD)), (code(b"gld "), reward));
        assert!(!q.requests.iter().any(|r| matches!(r, Request::DropGold { .. })), "no second drop");
        assert!(q.requests.iter().any(|r| matches!(r, Request::SaveFile)), "Baal kill requests save");
    }
    let _ = (PANDEMONIUM_FORTRESS, a4q1::notify_izual_killed, a4q3::init_hell_forge, a5q1::claim_reward, a5q2::remaining_prisoners, a5q3::init_frozen_anya, a5q4::claim_reward, a5q5::init_altar);
    let _ = (Target::default(), QuestWorldSeeds::new(&mut world, &mut area, &mut game), qunit::OBJECT);
}

/// 5. Verify open walk routes on `COMMITTED_MAP_SEED` for the batched Act IV/V quest TCP test:
/// River of Flame WP -> Hellforge & Chaos Sanctuary bridge, Chaos Sanctuary entrance -> Diablo
/// Seals, Harrogath start -> Larzuk / Bloody Foothills gate, and Frigid Highlands WP -> Barbarian
/// prison pen.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act45_quest_tcp_routes_are_open() {
    use std::collections::{HashMap, VecDeque};
    let mut data = installed();

    let bfs_reachable = |map: &crate::path::CollisionMap, start_pt: [i32; 2], goal_pt: [i32; 2], size: i32, tol: i32| -> bool {
        let open = |x: i32, y: i32| {
            let r = map.room_at(x, y);
            r.is_some() && !map.block_player_type(r, x, y, size, 0x1c09)
        };
        let mut seen: HashMap<[i32; 2], ()> = HashMap::from([(start_pt, ())]);
        let mut q = VecDeque::from([start_pt]);
        while let Some(at) = q.pop_front() {
            if (at[0] - goal_pt[0]).abs().max((at[1] - goal_pt[1]).abs()) <= tol {
                return true;
            }
            for [dx, dy] in [[1, 0], [-1, 0], [0, 1], [0, -1], [1, 1], [1, -1], [-1, 1], [-1, -1]] {
                let next = [at[0] + dx, at[1] + dy];
                if !seen.contains_key(&next) && open(next[0], next[1]) {
                    seen.insert(next, ());
                    q.push_back(next);
                }
            }
        }
        false
    };

    // Act IV: River of Flame WP -> Hellforge, RoF bridge, and Chaos Sanctuary entrance -> Seals
    let (source4, stage4) = WorldSource::generate_act4(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world4 = World::new(&source4, stage4, start(), GAME).unwrap();
    let mut map4 = world4.map.take().unwrap();
    let mut prev = None;
    for r in 0..world4.rooms.len() {
        if matches!(world4.rooms[r].level, RIVER_OF_FLAME | CHAOS_SANCTUARY) {
            world4.swap_active(&mut map4, prev, Some(r)).unwrap();
            world4.init_new_rooms(&mut map4).unwrap();
            prev = Some(r);
        }
    }
    let (_, rof_wp) = world4.init_level(&mut map4, RIVER_OF_FLAME, 0xd, 2).unwrap().unwrap();
    let hf = world4
        .objects
        .iter()
        .find(|o| o.shape.operate == operate::HELLFORGE)
        .expect("Hellforge in River of Flame");
    assert!(bfs_reachable(&map4, rof_wp, hf.position, 2, 5), "RoF WP -> Hellforge open");
    assert!(bfs_reachable(&map4, rof_wp, [7795, 5605], 1, 5), "RoF WP -> CS bridge open");
    let rof_bridge_room = world4.room_at([7792, 5607]).expect("RoF bridge room");
    let cs_near: Vec<_> = world4
        .near(rof_bridge_room)
        .iter()
        .filter(|&&r| world4.rooms[r].level == CHAOS_SANCTUARY)
        .map(|&r| (r, world4.rooms[r].origin, world4.rooms[r].size))
        .collect();
    let cs_target_room = world4.room_at([7795, 5585]);
    assert!(
        !cs_near.is_empty(),
        "RoF bridge room {rof_bridge_room} ({:?}) has no Chaos Sanctuary in near={:?}; cs_target_room={cs_target_room:?}",
        world4.rooms[rof_bridge_room],
        world4.near(rof_bridge_room).iter().map(|&r| (r, world4.rooms[r].level, world4.rooms[r].origin, world4.rooms[r].size)).collect::<Vec<_>>()
    );
    assert!(
        !map4.block_player_type(cs_target_room, 7795, 5585, 2, 0x1c09),
        "[7795, 5585] blocked for size 2! open y in 5570..5599: {:?}",
        (5570..5599).filter(|&y| !map4.block_player_type(world4.room_at([7795, y]), 7795, y, 2, 0x1c09)).collect::<Vec<_>>()
    );
    let seal0 = world4
        .objects
        .iter()
        .find(|o| o.class == 0x188)
        .expect("Chaos Sanctuary Seal 0 (0x188)");
    assert!(bfs_reachable(&map4, [7795, 5585], seal0.position, 1, 5), "CS entrance -> Seal 0 open");

    // Check the paths to Larzuk and the Bloody Foothills gate, then from the Frigid Highlands
    // waypoint to the prison pen.
    let (source5, stage5) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world5 = World::new(&source5, stage5, start(), GAME).unwrap();
    let mut map5 = world5.map.take().unwrap();
    let mut prev = None;
    for r in 0..world5.rooms.len() {
        if matches!(world5.rooms[r].level, HARROGATH | BLOODY_FOOTHILLS | FRIGID_HIGHLANDS) {
            world5.swap_active(&mut map5, prev, Some(r)).unwrap();
            world5.init_new_rooms(&mut map5).unwrap();
            prev = Some(r);
        }
    }
    let (_, har_start) = world5.init_level(&mut map5, HARROGATH, 0x0, 2).unwrap().unwrap();
    let (_, har_wp) = world5.init_level(&mut map5, HARROGATH, 0xd, 2).unwrap().unwrap();
    let (_, fh_wp) = world5.init_level(&mut map5, FRIGID_HIGHLANDS, 0xd, 2).unwrap().unwrap();
    let larzuk = world5.population.units.iter().find(|u| u.class == 0x1ff).expect("Larzuk").position;
    let gate = world5.objects.iter().find(|o| world5.rooms[o.room].level == HARROGATH && o.class == 0x1c1).expect("Harrogath gate").position;
    let cage0 = world5.objects.iter().find(|o| o.shape.init == 62).expect("CagedWussie").position;
    assert!(bfs_reachable(&map5, har_start, larzuk, 2, 4), "Harrogath start -> Larzuk open");
    assert!(bfs_reachable(&map5, har_wp, gate, 2, 5), "Harrogath WP -> Bloody Foothills gate open");
    assert!(bfs_reachable(&map5, fh_wp, cage0, 2, 6), "Frigid Highlands WP -> CagedWussie pen open");
}

/// In a clear 40×40 room the first candidate (18, 20) returns (19, 21). Blocking that cell
/// invalidates every 7×7 square through radius 4. At radius 5 the first clear square starts at (14,
/// 24) and returns (15, 25).
#[test]
fn find_spawnable_location_walks_the_rings_in_order() {
    use crate::path::{CollisionMap, RoomGrid};
    let mut map = CollisionMap::default();
    let room = map.add_room(RoomGrid::new(0, 0, 40, 40, true));
    assert_eq!(act45_live::find_spawnable_location(&map, room, [20, 20], 3, 0x400, 100), Some((room, [19, 21])));
    map.add_vector(Some(room), 18, 20, 1, 1, 0x400);
    assert_eq!(act45_live::find_spawnable_location(&map, room, [20, 20], 3, 0x400, 100), Some((room, [15, 25])));
    // Another mask ignores the blocked cell.
    assert_eq!(act45_live::find_spawnable_location(&map, room, [20, 20], 3, 0x100, 100), Some((room, [19, 21])));
    // No ring fits: nothing found.
    assert_eq!(act45_live::find_spawnable_location(&map, room, [20, 20], 3, 0x400, 2), None);
}
