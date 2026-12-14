use super::*;
use crate::monster::live::{EVENT_AI_THINK, EVENT_END_ANIM, inactive::UNIT_FREED};
use crate::quest::{Quests, a5q6, int};
use crate::unit_timers::TimerFamily::Monster;

#[test]
fn town_cain_initialization_preserves_other_flags_and_returns_the_live_unit() {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = 265;
    let spawn = SpawnSpec { guid: 32, x: 100, y: 101, seed: (1, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
    let flags = |area: &mut Area| with_view(area, 0, |v| v.unit_flags(ai_id(0)));
    let before = flags(&mut area);
    assert!(area.initialize_town_cain(33).is_none());
    assert_eq!(flags(&mut area), before);
    let cain = area.initialize_town_cain(32).unwrap();
    assert_eq!((cain.guid, cain.class, cain.x, cain.y), (32, 265, 100, 101));
    assert_eq!(flags(&mut area), before | 0x0300_0000);
}

#[test]
fn cain_checks_the_town_cage_and_stops_for_dialogue_without_despawning() {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = 265;
    rules.ai.ai = AI_NPC;
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
    let coords = |area: &mut Area| with_view(area, 0, |v| v.quest_out(B::Quest04GetCainPortalCoordinates, &[]));
    assert_eq!(coords(&mut area), (0, [0, 0]));
    let mut q = Quests::new(1, false, 0);
    let index = q.find(int::CAIN).unwrap();
    q.list[index].not_intro = true;
    q.list[index].sp.a1q4.cage_spawned = true;
    area.set_quests(q);
    assert_eq!(coords(&mut area), (0, [0, 0]), "the Tristram cage is separate");
    let quest = &mut area.quests_mut().unwrap().list[index];
    quest.sp.a1q4.cage_made = true;
    quest.not_intro = false;
    assert_eq!(coords(&mut area), (0, [0, 0]));
    area.quests_mut().unwrap().list[index].not_intro = true;
    assert_eq!(coords(&mut area), (1, [0, 0]), "zero coordinates are still a successful lookup");

    think(&mut area, 0); // Save home.
    let data = &mut area.quests_mut().unwrap().list[index].sp.a1q4;
    data.portal_x = 102;
    data.portal_y = 100;
    monster_ai(&mut area, 0).ai.arg0 = 5;
    let path = area.st.units[0].path.dynamic.as_mut().unwrap();
    path.points = 3;
    path.flags |= 0x20;
    think(&mut area, 0);
    assert!(area.quests().unwrap().quest(int::CAIN).sp.a1q4.cain_at_portal);
    assert_eq!(coords(&mut area), (0, [0, 0]));
    assert_eq!(calls_of(&area, B::ZeroPathPointsSize), [vec![ai_id(0) as i32]]);
    let path = area.st.units[0].path.dynamic.as_ref().unwrap();
    assert_eq!((path.points, path.flags & 0x20), (0, 0));
    assert_eq!(area.timers.pending_frame(Monster, &0, EVENT_AI_THINK), 8);
    think(&mut area, 0);
    assert_eq!(calls_of(&area, B::Quest04SetTristramActiveFlag).len(), 1);
    assert_eq!(area.st.units[0].room, Some(0));
    assert!(calls_of(&area, B::FreeServerUnit).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn town_cain_walks_before_marking_arrival() {
    let data = installed();
    assert_eq!(data.table().ai(265).unwrap().ai, AI_NPC);
    assert_eq!(data.table().ai(146).unwrap().ai, 31);
    let mut area = data.area(Fixture { town: true, ..Fixture::new(CLASSIC, &[(265, (100, 100))], &[]) });
    let mut q = Quests::new(1, false, 0);
    let index = q.find(int::CAIN).unwrap();
    q.list[index].not_intro = true;
    let quest = &mut q.list[index].sp.a1q4;
    quest.cage_made = true;
    quest.portal_x = 103;
    quest.portal_y = 100;
    area.set_quests(q);
    think_from_neutral(&mut area, 0, 2);
    assert_eq!(thinks(&area, 0), ["ThinkNpc", "ThinkNpc"]);
    assert_eq!(area.st.units[0].path.last_target, (None, 103, 100));
    assert!(!area.quests().unwrap().quest(int::CAIN).sp.a1q4.cain_at_portal);
    assert!(calls_of(&area, B::Quest04SetTristramActiveFlag).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn baal_walks_at_the_threshold_and_leaves_through_the_room_delete_list() {
    use crate::item::ground::{Loot, LootData};
    use crate::monster::ai::UNIT_MONSTER;

    let data = installed();
    let row = data.table().ai(CLASS_BAAL).unwrap().clone();
    assert_eq!((row.ai, row.aip[0]), (138, [4; 3]));
    let mut area = data.area(Fixture::new(EXPANSION, &[(CLASS_BAAL, (100, 100))], &[(125, 100)]));
    let mut q = Quests::new(1, true, 0);
    let target = area.st.quest_target(1);
    q.units.insert(target.unit(), target);
    q.attach(target.guid, int::EVE);
    area.set_quests(q);
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    area.st.loot = Some(Loot::new(std::sync::Arc::new(LootData::load(&mut archives).unwrap()), 1));
    let footprint = crate::path::Footprint::Vector { sx: 1, sy: 1, flag: 0x400 };
    footprint.add(&mut area.st.map, Some(0), 104, 100);
    let portal = LiveObject {
        guid: 7, class: 563, size_x: 1, footprint: Some(footprint), pos: (104, 100),
        room: Some(ROOM), mode: 1, is_door: false, monster_ok: false,
    };
    area.add_object(portal);
    think(&mut area, 1);
    assert_eq!(thinks(&area, 1), ["ThinkBaalToStairs"]);
    let path = area.st.units[1].path.dynamic.as_ref().unwrap();
    assert_eq!(path.target_unit, Some(crate::path::TargetRef { kind: crate::path::UnitKind::Object, id: 7 }));
    assert_eq!(path.target, [104, 100]);
    assert_eq!(path.path_points[path.points as usize - 1], path.target);
    assert_eq!(area.st.map.check_vector(Some(0), 104, 100, 1, 1, 0x400), 0x400);
    assert!(a5q6::is_baal_alive(area.quests().unwrap()));
    assert!(area.st.loot.as_ref().unwrap().deleted.is_empty());

    footprint.remove(&mut area.st.map, Some(0), 104, 100);
    area.st.ai.objects[0].pos = (103, 100);
    footprint.add(&mut area.st.map, Some(0), 103, 100);
    area.st.units[1].mode = mode::NEUTRAL;
    area.st.units[1].revealed.push(0);
    area.st.units[0].target = Some(1);
    area.st.combat.summon.player_nodes.entry(0).or_default().push(1);
    area.st.ai.add_node(1, 8);
    area.set_map_ai(1, vec![(1, 100, 100)]);
    area.st.ai.new_cmd(1, [10, 100, 100, 0, 0]);
    area.with_ctx(|ctx| {
        ctx.set_event_kind(1, EVENT_AI_THINK, 1, 0, 0);
        ctx.set_event_kind(1, EVENT_END_ANIM, 20, 0, 0);
    });
    area.st.frame = 1;
    area.dispatch_timer_families(1, &[Monster]);
    let q = area.quests().unwrap();
    assert!(!a5q6::is_baal_alive(q));
    assert!(!q.units.contains_key(&target.unit()) && !q.attached.contains_key(&target.unit()));
    assert_eq!(area.st.loot.as_ref().unwrap().deleted, [(Some(ROOM), UNIT_MONSTER as u8, target.guid)]);
    assert_eq!(area.st.loot.as_ref().unwrap().remove_packets(&[ROOM]).len(), 1);
    assert!(area.st.loot.as_ref().unwrap().remove_packets(&[ROOM + 1]).is_empty());
    assert!(area.st.combat.direct.is_empty(), "no duplicate removal to revealed clients");
    assert_eq!(area.timers.pending_frame(Monster, &1, EVENT_AI_THINK), 0);
    assert_eq!(area.timers.pending_frame(Monster, &1, EVENT_END_ANIM), 0);
    assert_eq!(area.st.units[0].target, None);
    assert!(!area.st.ai.has_node(1) && !area.st.combat.summon.player_nodes[&0].contains(&1));
    let baal = &area.st.units[1];
    assert_eq!((baal.kind, baal.room), (UNIT_FREED, None));
    assert!(baal.ai.is_none() && baal.path.dynamic.is_none() && baal.revealed.is_empty());
    assert!(area.st.ai.commands(1).is_empty() && area.st.ai.map_ai_of(1).is_none());
    assert_eq!(with_view(&mut area, 0, |v| v.find_unit(UNIT_MONSTER, target.guid)), None);
}

#[test]
fn departure_unlinks_the_room_after_clearing_the_collision_rectangle() {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.size_y = 2;
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
    let flag = area.st.units[0].path.dynamic.as_ref().unwrap().collision_flag;
    area.st.map.add_vector(Some(0), 100, 100, 2, 2, flag);
    area.st.map.add_vector(Some(0), 101, 100, 1, 1, flag);
    with_view(&mut area, 0, |v| {
        let me = ai_id(0);
        v.call(B::RemoveCollisionVector, &[me as i32]);
        assert_eq!(v.room(me), Some(0));
        assert_eq!(v.ctx.st.map.check_vector(Some(0), 100, 100, 2, 2, flag), 0);
        assert_eq!(v.ctx.st.map.check_vector(Some(0), 101, 100, 1, 1, flag), flag);
        v.call(B::RemoveUnitFromRoom, &[me as i32]);
        assert_eq!(v.room(me), None);
        assert_eq!(v.ctx.u(0).path.dynamic.as_ref().unwrap().room, None);
        assert!(!v.room_units(0).contains(&me));
    });
}

#[test]
fn departing_prisoners_leave_presence_for_the_following_walkers() {
    use crate::path::COLLIDE_PET;

    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = crate::quest::a5q2::PRISONER;
    rules.class.flags[1] |= 1; // Noninteractive NPCs use the pet footprint.
    rules.class.size_y = 2;
    let first = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    let second = SpawnSpec { guid: 33, x: 99, y: 101, ..first };
    let third = SpawnSpec { guid: 34, x: 98, y: 102, ..first };
    let mut area = Area::new(rules, &Game::default(), &[], &[first, second, third]);
    // The second walk stops beside the first departure. The third tries to enter
    // the cell where the second prisoner stopped.
    for (id, destination) in [(0, [100, 101]), (1, [99, 101])] {
        with_view(&mut area, id, |v| {
            let me = ai_id(id) as i32;
            v.call(B::RemoveCollisionVector, &[me]);
            v.call(B::RemoveUnitFromRoom, &[me]);
            v.call(B::FreeServerUnit, &[me]);
        });
        assert_eq!(area.st.units[id as usize].kind, UNIT_FREED);
        let path = area.st.units[id as usize + 1].path.dynamic.as_ref().unwrap();
        let blocked = area.st.map.remove_get_type(
            path.room, path.subtile().map(i32::from), destination, path.collision_pattern, path.collision_flag, path.move_test_mask,
        );
        assert_eq!(blocked, COLLIDE_PET);
    }
}
