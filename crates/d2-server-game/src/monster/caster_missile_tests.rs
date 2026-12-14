//! Missile collision and movement, repeat-hit protection, Blaze, Hydra and casting tests.

use super::*;

use std::collections::BTreeMap;

use super::missile_fns::{self, fire_wall_cycle, randomized_path};
use super::skill_druid::DruidEvent;
use super::summon::SummonEvent;
use super::missile_druid;
use super::skill_sor::{self, SorcEvent};
use crate::monster::ai::UNIT_MONSTER;
use crate::monster::states::Expire;

#[path = "missile_phase_tests.rs"]
mod missile_phase;

// Path and missile timing calculations.

/// Check the randomized waypoints and seed progression for path type 10.
#[test]
fn randomized_path_vectors() {
    let mut seed = Seed::from_initial(100);
    let path = randomized_path((100, 100), (120, 100), 77, &mut seed);
    assert_eq!(path.len(), 39);
    assert_eq!(path[..6], [(100, 100), (102, 102), (104, 100), (106, 102), (108, 102), (110, 100)]);
    assert_eq!(*path.last().unwrap(), (176, 116));
    assert_eq!(seed.words(), (3406828722, 1738565460));

    let mut seed = Seed::from_initial(103);
    let path = randomized_path((100, 100), (90, 130), 12, &mut seed);
    assert_eq!(path.len(), 7);
    assert_eq!(path[..6], [(100, 100), (98, 102), (100, 104), (98, 106), (96, 108), (98, 110)]);
    assert_eq!(*path.last().unwrap(), (98, 112));
    assert_eq!(seed.words(), (812519879, 1527583717));
}

/// Fire Wall randomizes its loop position one frame before the sub-loop begins.
#[test]
fn fire_wall_cycle_vectors() {
    // Seed (5, 666): low 367056499, % 24 = 19.
    let (mut gfx, mut seed) = (11 << 8, Seed::from_words(5, 666));
    fire_wall_cycle(&mut gfx, &mut seed, 50, 12, 36);
    assert_eq!((gfx, seed.words()), (30 << 8, (367056499, 2)));
    for (gfx0, left, want) in [(0, 12, 9 << 8), (9 << 8, 11, 7 << 8), (1 << 8, 5, 0), (0, 50, 0)] {
        let (mut gfx, mut seed) = (gfx0, Seed::from_words(5, 666));
        fire_wall_cycle(&mut gfx, &mut seed, left, 12, 36);
        assert_eq!(gfx, want, "gfx {gfx0:#x} left {left}");
        assert_eq!(seed.words(), (5, 666), "no draw");
    }
}

// ---- area cases ----

fn caster_area(levels: &[(i32, i32)]) -> (Area, UnitId) {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.rules.states = installed_states().clone();
    area.st.rules.class.flags2 |= 1 << 9;
    area.st.combat.skill_levels.insert(0, levels.iter().copied().collect());
    area.st.units[0].set(cstat::MANA, 50_000);
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    area.st.units[0].room = area.st.units[z as usize].room;
    (area, z)
}

fn flights_of(area: &Area, missile: usize) -> Vec<u32> {
    area.st.combat.flights.iter().filter(|(_, f)| f.missile == missile).map(|(g, _)| *g).collect()
}

fn launches_of(area: &Area, missile: usize) -> usize {
    area.st.combat.events.iter().filter(|e| matches!(e, MissileEvent::Launch { missile: m, .. } if *m == missile)).count()
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn nova_item_effect_override_centers_the_ring_on_the_struck_target() {
    let check = |rules: &CombatRules, native: bool| {
        for skill in [44, 48] {
            let row = &rules.skills[skill as usize];
            assert_eq!((row.srvdofunc, row.item_effect), (22, 36));
            for from_target in [false, true] {
                let (mut area, target) = caster_area(&[]);
                area.st.rules.native_d2r = native;
                area.st.combat.rules = Some(rules.clone());
                let caster = area.st.units[0].pos;
                let struck = area.st.units[target as usize].pos;
                assert_ne!(caster, struck);
                let origin = if from_target { struck } else { caster };
                assert!(area.with_ctx(|ctx| ctx.cast_on_target_unit(0, skill, 1, target, i32::from(from_target))));
                let flights = &area.st.combat.flights;
                assert_eq!(flights.len(), 64, "skill {skill}, target origin {from_target}");
                assert!(flights.values().all(|f| f.owner == 0 && f.missile == row.srvmissile[1] as usize && cell(f.fixed) == origin));
            }
        }
    };
    check(&shared().rules, false);
    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
    for path in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (rules, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        check(&rules, true);
    }
}

/// Fire Wall and stationary clouds mark the missile footprint with 0x40 until removal.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missile_collision_marks_and_clears() {
    let rules = &shared().rules;
    // The do 5 / do 3 rows with velocity 0 that the installed tables carry.
    let rows: Vec<usize> = [67usize, 69, 159].into_iter().filter(|&m| matches!(rules.missiles[m].srv_do_func, 3 | 5)).collect();
    assert!(!rows.is_empty(), "installed do 3 / do 5 rows");
    for missile in rows {
        let (mut area, _) = caster_area(&[(51, 1), (59, 1)]);
        let at = (108, 104);
        let skill = if rules.missiles[missile].srv_do_func == 5 { 51 } else { 59 };
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &skill_sor::missile_args(missile as i32, skill, 1, Some(at), at))).expect("created");
        let row = area.with_ctx(|ctx| ctx.missile_row(missile)).unwrap();
        let room = area.st.map.room_at(at.0, at.1);
        let still = area.st.combat.flights[&guid].velocity == 0;
        area.with_ctx(|ctx| ctx.missile_do_before(guid, &row));
        let mask = area.st.map.cell(room, at.0, at.1).unwrap();
        if row.srv_do_func == 5 || still {
            assert_ne!(mask & COLLIDE_MISSILE, 0, "missile {missile}: 0x40 on the cell");
        }
        for _ in 0..2000 {
            if !area.st.combat.flights.contains_key(&guid) {
                break;
            }
            area.st.frame += 1;
            area.with_ctx(|ctx| ctx.missile_step(guid));
        }
        assert!(!area.st.combat.flights.contains_key(&guid), "missile {missile} retired");
        let mask = area.st.map.cell(room, at.0, at.1).unwrap();
        assert_eq!(mask & COLLIDE_MISSILE, 0, "missile {missile}: 0x40 cleared at the end");
    }
}

/// A missile with `NextHit` sets the just-hit state to prevent immediate repeat hits.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn next_hit_sets_just_hit() {
    let rules = &shared().rules;
    let (mut area, z) = caster_area(&[]);
    let missile = (0..rules.missiles.len()).find(|&m| area.with_ctx(|ctx| ctx.missile_row(m)).is_some_and(|r| r.next_hit && r.next_delay > 0)).expect("a NextHit row");
    let row = area.with_ctx(|ctx| ctx.missile_row(missile)).unwrap();
    area.st.frame = 500;
    area.with_ctx(|ctx| ctx.apply_next_hit_state(&row, Some(z)));
    assert!(area.st.units[z as usize].states.get(STATE_JUSTHIT));
    let index = area.st.units[z as usize].states.by_state(STATE_JUSTHIT).unwrap();
    let list = &area.st.units[z as usize].states.lists[index];
    assert_eq!((list.expire, list.state), (Expire::ClearState, STATE_JUSTHIT));
    assert_eq!(list.timeout, 500 + row.next_delay, "now + NextDelay");
}

/// Blaze leaves a missile at the previous cell only on consecutive cell changes.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blaze_path_on_walk() {
    let (mut area, _) = caster_area(&[(46, 1)]);
    area.with_ctx(|ctx| ctx.sorc_do(0, 46, 1));
    assert!(area.st.units[0].states.get(13), "{:?}", area.st.combat.sorc.log);
    let missile = shared().rules.skills[46].srvmissile[1] as usize;
    area.st.frame = 300;
    area.with_ctx(|ctx| ctx.walk_callback(0, (100, 100), (101, 100), true));
    assert_eq!(launches_of(&area, missile), 0, "first moving frame");
    area.st.frame = 301;
    area.with_ctx(|ctx| ctx.walk_callback(0, (101, 100), (102, 100), true));
    assert_eq!(launches_of(&area, missile), 1, "second moving frame");
    area.st.frame = 302;
    area.with_ctx(|ctx| ctx.walk_callback(0, (102, 100), (102, 100), false));
    area.st.frame = 303;
    area.with_ctx(|ctx| ctx.walk_callback(0, (102, 100), (102, 100), false));
    assert_eq!(launches_of(&area, missile), 1, "standing");
}

/// Hydra spawns three heads with consecutive monster classes.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hydra_spawns_three_heads() {
    let row = shared().rules.skills[62];
    let (mut area, _) = caster_area(&[(62, 1)]);
    area.st.frame = 200;
    area.st.combat.sorc.cursor.insert(0, (106, 102));
    area.with_ctx(|ctx| ctx.sorc_do(0, 62, 1));
    let spawns: Vec<(UnitId, i32, (i32, i32))> = area
        .st
        .combat
        .summon
        .log
        .iter()
        .filter_map(|e| if let SummonEvent::Spawn { owner: 0, unit, class, at, .. } = e { Some((*unit, *class, *at)) } else { None })
        .collect();
    let want: Vec<(i32, (i32, i32))> = (0..3).map(|i| (row.summon + i, (106 + [-1, 0, 1][i as usize], 102 + [-1, 0, -1][i as usize]))).collect();
    assert_eq!(spawns.iter().map(|s| (s.1, s.2)).collect::<Vec<_>>(), want);
    let expire = 200 + missile_druid::skill_range(&row, 1);
    for (pet, class, _) in spawns {
        let u = &area.st.units[pet as usize];
        assert_eq!((u.kind, u.class_id), (UNIT_MONSTER, class));
        assert_eq!(u.ai.as_ref().map(|a| a.ai.arg0), Some(expire), "head {class}: dwArg0");
        assert_eq!(area.st.combat.skill_levels.get(&pet).and_then(|m| m.get(&62)).copied(), Some(1), "head {class}: SetSkill");
        assert_eq!(area.st.combat.skill_levels[&pet].get(&337), Some(&1));
        assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &pet, crate::monster::live::EVENT_AI_THINK), 225);
        assert_eq!(area.with_ctx(|ctx| ctx.ai_owner(pet)), Some(0));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hydra_point_start_requires_a_local_room_outside_town() {
    use crate::path::{CollisionMap, COLLIDE_MISSILE_BARRIER};

    const MANA: i32 = 120 << 8;
    let mut client = placed_archer();
    client.class = 1;
    client.room = Some(0);
    let vitals = client.unit.as_mut().unwrap();
    vitals.mana = MANA;
    vitals.max_mana = MANA;
    let game = Game { clients: vec![client], ..Default::default() };

    // The caster is at (100, 100), the last column of the first room.
    for (case, aim) in [
        ("adjacent", (116, 100)),
        ("blocked", (116, 100)),
        ("town", (116, 100)),
        ("nonadjacent", (141, 100)),
        ("unlinked", (141, 100)),
        ("missing", (100, 120)),
    ] {
        let mut map = CollisionMap::default();
        for x in [61, 101, 141] {
            map.add_room(RoomGrid::new(x, 80, 40, 40, case == "town" && x == 101));
        }
        map.adjacent = vec![vec![0, 1], vec![0, 1, 2], vec![1, 2]];
        if case == "unlinked" {
            // Sight can search the whole act without a neighbor list. Hydra cannot.
            map.adjacent[0].clear();
        }
        if case == "blocked" {
            map.add_width(Some(1), 108, 100, 1, COLLIDE_MISSILE_BARRIER);
        }
        let mut area = Area::with_map(monster_rules(1, [8, 8, 8]), vec![], &game, &[archer_spec()], &[], Default::default(), map);
        area.st.rules.states = installed_states().clone();
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.combat.level_id = 2;
        area.st.combat.arms.insert(0, ctables::arms(&shared().anim, 1, None, None));
        area.st.combat.set_player_skill(0, 62, 1);
        area.select_skill(0, 62, false);
        area.player_right_skill_at(&game, 0, aim.0, aim.1);
        let success = case == "adjacent";
        assert_eq!(area.st.combat.sorc.cursor.get(&0), Some(&aim), "{case}");
        assert_eq!(area.st.units[0].mode == pmode::CAST, success, "{case}");
        assert_eq!(area.st.units[0].stat(cstat::MANA), if success { MANA - (20 << 8) } else { MANA }, "{case}");
        if case == "unlinked" {
            assert!(area.st.combat.sorc.log.iter().any(|e| matches!(e, SorcEvent::Skill { skill: 62, func: 14, ok: false, .. })));
        }
        if matches!(case, "nonadjacent" | "missing") {
            // A failed sight check can short-circuit the start handler.
            assert!(!area.with_ctx(|ctx| ctx.sorc_start(0, 62, 1)), "{case}");
        }
        for frame in 1..=25 {
            area.st.frame = frame;
            area.dispatch_timer_families(frame as i32, &[TimerFamily::Player]);
        }
        let heads = area.st.combat.summon.log.iter().filter(|e| matches!(e, SummonEvent::Spawn { owner: 0, .. })).count();
        assert_eq!(heads, if success { 3 } else { 0 }, "{case}");
        assert_eq!(area.st.units[0].states.by_state(STATE_SKILLDELAY).is_some(), success, "{case}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hydra_delay_requires_at_least_one_placed_head() {
    use crate::monster::live::ai_view::LiveRoom;
    use crate::path::COLLIDE_WALL;

    for opening in [false, true] {
        let (mut area, _) = caster_area(&[(62, 1)]);
        area.st.frame = 200;
        area.set_rooms([(1, LiveRoom {
            rect: [96, 96, 26, 16], near: vec![1], seed: Seed::from_initial(7),
            town: false, los_draw: false, level: 2, populated: true,
        })]);
        // A wall blocks placement but leaves the cast's sight mask clear.
        // Only the first head's radius-three search can reach the opening.
        for y in 96..112 {
            for x in 103..122 {
                if !opening || (x, y) != (118, 101) {
                    area.st.map.add_width(Some(0), x, y, 1, COLLIDE_WALL);
                }
            }
        }
        area.st.combat.sorc.cursor.insert(0, (116, 102));
        area.with_ctx(|ctx| {
            let mana = ctx.u(0).stat(cstat::MANA);
            assert!(ctx.srv_start_skill(0, 62));
            assert_eq!(ctx.u(0).stat(cstat::MANA), mana - (20 << 8));
            ctx.spawn_missile_function(0, 62);
            assert_eq!(ctx.u(0).stat(cstat::MANA), mana - (20 << 8));
        });
        let heads: Vec<_> = area.st.combat.summon.log.iter().filter_map(|e| match e {
            SummonEvent::Spawn { class, at, .. } => Some((*class, *at)),
            _ => None,
        }).collect();
        let states = &area.st.units[0].states;
        let delay = states.by_state(STATE_SKILLDELAY).map(|i| states.lists[i].timeout);
        assert_eq!(heads, if opening { vec![(shared().rules.skills[62].summon, (118, 101))] } else { vec![] });
        assert_eq!(delay, opening.then_some(240));
    }
}

#[test]
fn ranged_target_ties_follow_teleport_arrival_order() {
    use crate::monster::ai_scan::find_target_and_distance;
    use crate::monster::live::ai_view::{AiView, ai_id};
    use crate::monster::live_tests::fixture_rules;

    for (first, last) in [(0, 1), (1, 0)] {
        let mut clients = vec![placed_archer(), observer_client(0xFFFF).client];
        for client in &mut clients {
            client.room = Some(0);
        }
        let game = Game { clients, ..Default::default() };
        let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 110, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
        let mut area = Area::new(fixture_rules(), &game, &[archer_spec(), observer_spec()], &[spawn]);
        split_rooms(&mut area, 102);
        area.st.map_rooms = true;
        area.st.combat.rules = Some(CombatRules::default());
        area.with_ctx(|ctx| {
            assert!(ctx.teleport_to(first, (110, 95)));
            assert!(ctx.teleport_to(last, (105, 100)));
            let mut caster = ctx.u(2).ai.clone().unwrap();
            caster.id = ai_id(2);
            let mut view = AiView { ctx, unit: 2 };
            assert_eq!(find_target_and_distance(&mut view, &mut caster, false).0, Some(ai_id(last)));
            // Moving within this room leaves the original link in place.
            assert!(view.ctx.teleport_to(first, (110, 105)));
            assert_eq!(find_target_and_distance(&mut view, &mut caster, false).0, Some(ai_id(last)));
        });
    }
}

#[test]
fn nearest_target_ties_keep_room_entry_order_across_local_teleports() {
    use crate::monster::{ai_scan::find_target_and_distance, live::ai_view::{AiView, ai_id}, live_tests::fixture_rules};

    for [first, last] in [[0, 1], [1, 0]] {
        let mut clients = vec![placed_archer(), observer_client(0xFFFF).client];
        for client in &mut clients {
            client.room = Some(0);
        }
        let game = Game { clients, ..Default::default() };
        let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 112, y: 100, seed: (1, 666), room: 1, class: None, creation_level: None };
        let mut area = Area::new(fixture_rules(), &game, &[archer_spec(), observer_spec()], &[spawn]);
        split_rooms(&mut area, 103);
        area.st.map_rooms = true;
        area.st.combat.rules = Some(CombatRules::default());
        area.with_ctx(|ctx| {
            let mut monster = ctx.u(2).ai.clone().unwrap();
            monster.id = ai_id(2);
            // Both enter, then move inside the destination room in reverse order.
            for (order, y) in [([first, last], 106), ([last, first], 100)] {
                for id in order {
                    let at = ([108, 116][id as usize], y);
                    assert!(ctx.teleport_to(id, at));
                    assert_eq!(ctx.u(id).pos, at);
                }
                let mut view = AiView { ctx, unit: 2 };
                let (target, _, _) = find_target_and_distance(&mut view, &mut monster, false);
                assert_eq!(target, Some(ai_id(last)));
            }
        });
    }
}

#[test]
fn teleport_reveals_the_landing_before_a_second_caster_enters_view() {
    use crate::monster::live_tests::fixture_rules;
    use d2_gs::d2gs_messages::ServerMessage;

    let mut first = placed_archer();
    first.room = Some(1);
    first.adjacent_rooms = vec![1];
    let mut second = observer_client(0xFFFF).client;
    second.room = Some(0);
    second.adjacent_rooms = vec![0];
    let mut game = Game { clients: vec![first, second], ..Default::default() };
    let mut area = Area::new(fixture_rules(), &game, &[archer_spec(), observer_spec()], &[]);
    split_rooms(&mut area, 98);
    area.st.map_rooms = true;
    area.st.combat.rules = Some(CombatRules::default());
    area.with_game_ctx(Some(&mut game), |ctx| {
        assert!(ctx.teleport_to(0, (110, 96)));
        assert!(ctx.teleport_to(1, (104, 100)));
    });
    area.sync_players_out(&mut game);
    flush_direct(&mut area.st, &mut game);
    let frames = crate::live_quest_tests::queued_frames(&game.clients[0]);
    assert!(matches!(ServerMessage::decode(&frames[0]), Ok(ServerMessage::RoomAdd(_))));
    assert!(matches!(ServerMessage::decode(&frames[1]), Ok(ServerMessage::CreatePlayer(p)) if p.unit_id == OBSERVER_GUID));
    assert_eq!(crate::live_quest_tests::queued_frames(&game.clients[1]).len(), 1);
}

#[test]
fn teleport_notifies_peers_before_their_own_landing_reveal() {
    use crate::monster::live_tests::fixture_rules;
    use d2_gs::d2gs_messages::ServerMessage;
    use d2_gs::skill_casts::CastPacket;

    for entering in [true, false] {
        let mut owner = placed_archer();
        owner.room = Some(if entering { 1 } else { 0 });
        owner.adjacent_rooms = vec![owner.room.unwrap()];
        let mut observer = observer_client(0xFFFF).client;
        observer.room = Some(0);
        observer.adjacent_rooms = vec![0];
        let mut game = Game { clients: vec![owner, observer], ..Default::default() };
        let mut area = Area::new(fixture_rules(), &game, &[archer_spec(), observer_spec()], &[]);
        split_rooms(&mut area, if entering { 98 } else { 104 });
        area.st.map_rooms = true;
        area.st.combat.rules = Some(CombatRules::default());
        let observer_aim = if entering { (104, 100) } else { (94, 98) };
        for (id, aim) in [(0, (110, 96)), (1, observer_aim)] {
            area.st.units[id as usize].mode = pmode::CAST;
            area.st.combat.current_skill.insert(id, 54);
            area.st.combat.skill_levels.entry(id).or_default().insert(54, 1);
            // Both point commands publish SP1 before either Teleport action frame.
            area.st.combat.sorc.cursor.insert(id, aim);
            area.st.combat.sorc.cast_sp1.insert(id);
            area.write_back_command_costs(&mut game, id as usize);
        }
        area.with_game_ctx(Some(&mut game), |ctx| {
            let order = if entering { [1, 0] } else { [0, 1] };
            for id in order {
                assert!(ctx.teleport(id, 54, 1));
            }
        });
        area.sync_players_out(&mut game);
        flush_direct(&mut area.st, &mut game);
        let recipient = if entering { 0 } else { 1 };
        let frames = crate::live_quest_tests::queued_frames(&game.clients[recipient]);
        let first = ServerMessage::decode(&frames[0]).unwrap();
        if entering {
            assert!(matches!(first, ServerMessage::CreatePlayer(p) if (p.unit_id, p.x, p.y) == (OBSERVER_GUID, 104, 100)));
            let states = frames.iter().position(|p| p[0] == 0xAA).unwrap();
            assert!(matches!(ServerMessage::decode(&frames[states + 1]), Ok(ServerMessage::Cast(CastPacket::AtPoint {
                unit_id: OBSERVER_GUID, skill: 54, level: 1, x: 104, y: 100, ..
            }))));
            assert_eq!(frames[states + 2][0], 0x76);
            assert_eq!(frames.len(), states + 4);
        } else {
            assert!(matches!(first, ServerMessage::RemoveUnit(p) if p.unit_type == 0 && p.unit_id == ARCHER_GUID));
            assert_eq!(frames.len(), 2);
        }
        assert!(matches!(ServerMessage::decode(frames.last().unwrap()), Ok(ServerMessage::RoomAdd(_))));
        assert_eq!(frames.iter().filter(|packet| packet[0] == 0x07).count(), 1);
    }
}

#[test]
fn teleport_prepends_a_player_only_when_entering_another_room() {
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(0);
    let game = Game { clients: vec![placed_archer(), observer], ..Default::default() };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 90, y: 100, room: 0, seed: (1, 2), class: None, creation_level: None };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec(), observer_spec()], &[spawn]);
    split_rooms(&mut area, 98);
    area.st.map.adjacent = vec![vec![0, 1], vec![1, 0]];
    area.st.map_rooms = true;
    area.with_ctx(|ctx| {
        assert!(ctx.teleport_to(0, (94, 98)));
        assert!(ctx.teleport_to(1, (94, 102)));
        assert_eq!((ctx.u(0).room, ctx.u(1).room), (Some(0), Some(0)));

        // A subsequent curse sees the new arrival before the resident who moved in place.
        ctx.um(2).target = Some(0);
        let mut targets = Vec::new();
        ctx.apply_area_effect_from(aura::AreaSource::TargetOrCursor(2), 8, 1, false, |_, id| {
            targets.push(id);
            true
        });
        assert_eq!(targets, [0, 1]);
    });
}

#[test]
fn teleport_reassign_follows_the_landing_room_update_order_for_each_viewer() {
    use crate::egress::frame;
    use crate::monster::live_tests::fixture_rules;
    use d2_gs::d2gs_messages::ServerMessage;

    for (crossing, already_linked) in [(false, false), (false, true), (true, true)] {
        let mut owner = placed_archer();
        owner.room = Some(if crossing { 0 } else { 1 });
        owner.adjacent_rooms = vec![1, 0];
        let mut observer = observer_client(0xFFFF).client;
        observer.room = Some(0);
        observer.adjacent_rooms = if crossing { vec![0] } else { vec![0, 1] };
        let mut game = Game { clients: vec![owner, observer], ..Default::default() };
        let spawns = [(10, 112, 1), (11, 116, 1), (12, 90, 0)].map(|(guid, x, room)| SpawnSpec {
            guid, x, y: 100, room, seed: (1, 2), class: None, creation_level: None,
        });
        let mut area = Area::new(fixture_rules(), &game, &[archer_spec(), observer_spec()], &spawns);
        split_rooms(&mut area, if crossing { 104 } else { 98 });
        area.st.map_rooms = true;
        area.st.combat.rules = Some(CombatRules::default());
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();
        if already_linked {
            frame::link_unit(&mut game, 0);
        }
        area.with_game_ctx(Some(&mut game), |ctx| {
            ctx.um(2).request_mode_update();
            assert!(ctx.teleport_to(0, (110, 96)));
            ctx.um(3).request_mode_update();
            ctx.um(4).request_mode_update();
        });
        area.sync_players_out(&mut game);
        flush_direct(&mut area.st, &mut game);
        let mark = frame::link_mark(&game);
        area.link_dirty_units(&mut game);
        for index in 0..2 {
            area.send_unit_updates(&mut game, index, mark, &mut |_, _, _, _| Vec::new());
        }
        let room = &area.st.map.rooms[1];
        let reveal = ServerMessage::RoomAdd(s2c::RoomAdd {
            x: (room.x0 / 5) as u16, y: (room.y0 / 5) as u16, area: area.st.combat.level_id as u8,
        }).encode();
        let warp = ServerMessage::Reassign(s2c::Reassign {
            unit_type: 0, unit_id: ARCHER_GUID, x: 110, y: 96, reassign: 1,
        }).encode();
        let [early, late, other] = [2usize, 3, 4].map(|id| {
            let unit = &area.st.units[id];
            crate::monster::msg::neutral(unit.guid, unit.pos.0 as u16, unit.pos.1 as u16, unit.hp128())
        });
        let owner = crate::live_quest_tests::queued_frames(&game.clients[0]);
        let observer = crate::live_quest_tests::queued_frames(&game.clients[1]);
        // A previous link holds its place only if the player stayed in the room.
        let landing = if already_linked && !crossing { [late, early, warp] } else { [late, warp, early] };
        assert_eq!(owner, [vec![reveal], landing.to_vec(), vec![other.clone()]].concat());
        let mut expected = Vec::new();
        if crossing {
            expected.push(ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 0, unit_id: ARCHER_GUID }).encode());
        }
        expected.push(other);
        if !crossing {
            expected.extend(landing);
        }
        assert_eq!(observer, expected);
    }
}

#[test]
fn restricted_teleport_checks_the_line_between_footprints() {
    use crate::path::{COLLIDE_DOOR, COLLIDE_MISSILE_BARRIER};

    let game = Game { clients: vec![placed_archer()], ..Default::default() };
    // From (100, 100) to (110, 100) the line covers x = 102 through 108.
    // A missile barrier at the cursor itself permits a landing.
    for (rule, x, flag, allowed) in [
        (2, 102, COLLIDE_DOOR, false),
        (2, 108, COLLIDE_MISSILE_BARRIER, false),
        (2, 110, COLLIDE_MISSILE_BARRIER, true),
        (1, 102, COLLIDE_DOOR, true),
    ] {
        let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[]);
        let mut rules = CombatRules::default();
        rules.sorc.level_teleport = vec![rule];
        area.st.combat.rules = Some(rules);
        area.st.map.add_width(Some(0), x, 100, 1, flag);
        area.st.combat.sorc.cursor.insert(0, (110, 100));
        assert_eq!(area.with_ctx(|ctx| ctx.teleport(0, 54, 1)), allowed, "rule {rule}, x {x}");
        assert_eq!(area.st.units[0].pos, if allowed { (110, 100) } else { (100, 100) });
        if !allowed {
            assert!(area.st.combat.direct.is_empty());
            assert!(!area.st.combat.sorc.teleported.contains(&0));
        }
    }
}

#[test]
fn restricted_teleport_charges_mana_only_on_landing() {
    use crate::path::COLLIDE_DOOR;

    const TELEPORT: usize = 54;
    let game = Game { clients: vec![placed_archer()], ..Default::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[]);
    let mut rules = CombatRules::default();
    rules.sorc.level_teleport = vec![2];
    let mut skills = vec![SkillRow::default(); TELEPORT + 1];
    skills[TELEPORT] = SkillRow {
        srvdofunc: 27, srvmissile: [-1; 4], mana: 24, manashift: 8, delay: -1, ..Default::default()
    };
    rules.skills = skills.into();
    area.st.combat.rules = Some(rules);
    area.st.units[0].set(cstat::MANA, 50 << 8);
    area.st.map.add_width(Some(0), 105, 100, 1, COLLIDE_DOOR);

    for (aim, position, mana) in [((110, 100), (100, 100), 50), ((100, 110), (100, 110), 26)] {
        area.st.combat.sorc.cursor.insert(0, aim);
        area.with_ctx(|ctx| ctx.spawn_missile_function_at(0, TELEPORT as i32, 1));
        assert_eq!(area.st.units[0].pos, position);
        assert_eq!(area.st.units[0].stat(cstat::MANA), mana << 8);
    }
}

#[test]
fn teleport_checks_the_casters_center_before_moving_the_footprint() {
    use crate::path::{COLLIDE_PLAYER, COLLIDE_UNIT_RELATED};

    let game = Game { clients: vec![placed_archer()], ..Default::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[]);
    let center = COLLIDE_PLAYER | COLLIDE_UNIT_RELATED;
    assert_eq!(area.st.map.cell_at(100, 100), Some(center));

    // The requested cross touches the caster. The left neighbor wins the
    // tie between the nearest clear crosses on the first ring.
    area.st.combat.sorc.cursor.insert(0, (100, 99));
    assert!(area.with_ctx(|ctx| ctx.teleport(0, 54, 1)));
    assert_eq!(area.st.units[0].pos, (99, 99));
    assert_eq!(area.st.map.cell_at(100, 100), Some(0));
    assert_eq!(area.st.map.cell_at(99, 99), Some(center));
    assert_eq!(area.st.map.cell_at(100, 99), Some(COLLIDE_PLAYER));
    assert_eq!(area.st.ai.player_reveals.get(&0), Some(&(99, 99)));
}

/// Teleport finds a neighboring free cell when the requested cell is blocked.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn teleport_free_cell_and_reveal() {
    let (mut area, _) = caster_area(&[(54, 1)]);
    area.st.combat.level_id = 2;
    area.st.combat.sorc.cursor.insert(0, (0, 0));
    assert!(!area.with_ctx(|ctx| ctx.teleport(0, 54, 1)));
    assert!(!area.st.ai.player_reveals.contains_key(&0));
    let aim = (110, 96);
    let room = area.st.map.room_at(aim.0, aim.1);
    area.st.map.add_width(room, aim.0, aim.1, 1, 0x0001);
    area.st.combat.sorc.cursor.insert(0, aim);
    area.with_ctx(|ctx| ctx.sorc_do(0, 54, 1));
    let to = area.st.units[0].pos;
    assert_ne!(to, aim, "not on the wall");
    assert_eq!(area.st.ai.player_reveals.get(&0), Some(&to), "pets follow the resolved landing point");
    assert!((to.0 - aim.0).abs() <= 3 && (to.1 - aim.1).abs() <= 3, "{to:?}");
    let direct: Vec<&Vec<u8>> = area.st.combat.direct.iter().map(|(_, p)| p).collect();
    let reveal = direct.iter().position(|p| p[0] == 0x07).expect("0x07");
    assert!(!direct.iter().any(|p| p[0] == 0x15));
    let r = &area.st.map.rooms[area.st.map.room_at(to.0, to.1).unwrap()];
    assert_eq!(direct[reveal][1..], [(r.x0 / 5) as u8, ((r.x0 / 5) >> 8) as u8, (r.y0 / 5) as u8, ((r.y0 / 5) >> 8) as u8, 2]);
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    area.sync_players_out(&mut game);
    assert_eq!(game.clients[0].teleported, Some(crate::world::portal::reassign(ARCHER_GUID, [to.0 as u16, to.1 as u16])));
}

/// Enchant falls back to the caster for an ineligible ally.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn enchant_falls_back_to_the_caster() {
    let (mut area, z) = caster_area(&[(52, 1)]);
    area.st.units[0].target = Some(z);
    area.with_ctx(|ctx| ctx.sorc_do(0, 52, 1));
    assert!(area.st.units[0].states.get(16), "enchant on the caster");
    assert!(!area.st.units[z as usize].states.get(16), "not on the hostile zombie");
}

/// Random physical damage uses the minimum plus a draw below the difference between bounds.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn add_random_skill_damage() {
    let count = shared().rules.skills.len() as i32;
    let (mut area, _) = caster_area(&[(43, 1)]);
    let range = |area: &mut Area, skill: i32| area.with_ctx(|ctx| ctx.skill_calc(0, |c| (c.calc_min_damage(skill, 1), c.calc_max_damage(skill, 1))));
    assert_eq!(range(&mut area, 43), (0, 0));
    let seed = area.st.units[0].seed.clone();
    let mut damage = Damage { phys: 7, ..Damage::default() };
    area.with_ctx(|ctx| ctx.add_random_skill_damage(0, &mut damage, 43, 1));
    assert_eq!((damage.phys, &area.st.units[0].seed), (7, &seed));

    let skill = (0..count).find(|&s| { let (lo, hi) = range(&mut area, s); hi > lo }).expect("a skill with a physical range");
    let (min, max) = range(&mut area, skill);
    let mut seed = area.st.units[0].seed.clone();
    let want = 7 + seed.draw_below(max - min) as i32 + min;
    let mut damage = Damage { phys: 7, ..Damage::default() };
    area.with_ctx(|ctx| ctx.add_random_skill_damage(0, &mut damage, skill, 1));
    assert_eq!(damage.phys, want, "skill {skill} {min}..{max}");
    assert_eq!(area.st.units[0].seed, seed, "one draw");
}

/// Charged Bolt, Twister and Tornado use wandering paths.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn path_type10_flights() {
    let rules = &shared().rules;
    let (mut area, _) = caster_area(&[(38, 1), (240, 1), (245, 1)]);
    area.st.combat.sorc.cursor.insert(0, (112, 100));
    area.with_ctx(|ctx| ctx.sorc_do(0, 38, 1));
    area.with_ctx(|ctx| ctx.druid_do(0, 240, 1));
    area.with_ctx(|ctx| ctx.druid_do(0, 245, 1));
    for (skill, missile) in [(38usize, 56usize), (240, 477), (245, 478)] {
        let guids = flights_of(&area, missile);
        assert!(!guids.is_empty(), "skill {skill}: flights of {missile}");
        for (i, guid) in guids.iter().enumerate() {
            let f = &area.st.combat.flights[guid];
            let (path, _) = f.path.as_ref().unwrap_or_else(|| panic!("skill {skill}: missile {missile} has no path"));
            assert!(path.len() >= 2 && f.total <= 0x4D, "skill {skill} bolt {i}: {} points, {} frames", path.len(), f.total);
        }
        let _ = rules;
    }
}

/// An eight-missile request crosses zero within the first star row. The negative counter still
/// emits the remaining star points. Paths use half the distance capped at 0x4D frames. Following
/// the owner clears the waypoints.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missile_star_and_owner_path() {
    const WANT: [(i32, i32); 16] = [
        (14, -14),
        (-18, -8),
        (-8, -18),
        (18, -8),
        (8, -18),
        (18, 8),
        (8, 18),
        (-18, 8),
        (-8, 18),
        (20, 0),
        (-20, 0),
        (0, 20),
        (0, -20),
        (14, 14),
        (-14, 14),
        (-14, -14),
    ];
    let rules = &shared().rules;
    let (mut area, _) = caster_area(&[(38, 1)]);
    let origin = (106, 100);
    area.with_ctx(|ctx| ctx.create_missile_star(0, 8, 56, 38, 1, origin, true));
    let launches: Vec<(u32, (i32, i32))> = area
        .st
        .combat
        .events
        .iter()
        .filter_map(|e| if let MissileEvent::Launch { guid, missile: 56, aim, .. } = e { Some((*guid, (aim.0 - origin.0, aim.1 - origin.1))) } else { None })
        .collect();
    assert_eq!(launches.iter().map(|l| l.1).collect::<Vec<_>>(), WANT);
    for (guid, _) in &launches {
        let Some(f) = area.st.combat.flights.get(guid) else { continue };
        let (path, _) = f.path.as_ref().expect("path type 10");
        let dist = f.total.min(0xFF).min(0x4D);
        assert_eq!((path.len() as i32, path[0]), ((dist >> 1) + 1, origin), "missile {guid}");
    }
    // One missile: the first only.
    let before = launches.len();
    area.with_ctx(|ctx| ctx.create_missile_star(0, 1, 56, 38, 1, origin, false));
    let after = area.st.combat.events.iter().filter(|e| matches!(e, MissileEvent::Launch { missile: 56, .. })).count();
    assert_eq!(after - before, 1);

    // The installed hit 38 / 45 rows spawn their HitSubMissile1 star.
    let star_rows: Vec<usize> = (0..rules.missiles.len()).filter(|&m| matches!(rules.missiles[m].srv_hit_func, 38 | 45) && rules.missiles[m].hit_sub_missile[0] >= 0).collect();
    for &m in &star_rows {
        let sub = rules.missiles[m].hit_sub_missile[0] as usize;
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &skill_sor::missile_args(m as i32, 38, 1, Some(origin), (112, 100))));
        let Some(guid) = guid else { continue };
        let before = launches_of(&area, sub);
        area.with_ctx(|ctx| ctx.sorc_hit_function(guid, None));
        assert!(launches_of(&area, sub) > before, "missile {m}: hit {} star of {sub}", rules.missiles[m].srv_hit_func);
    }
    assert!(!star_rows.is_empty(), "installed hit 38 / 45 rows");

    // Following the owner resets the missile path.
    let guid = launches[3].0;
    let owner = area.st.units[0].pos;
    assert!(area.st.combat.flights.contains_key(&guid));
    area.with_ctx(|ctx| ctx.update_path_to_owner(guid));
    let f = &area.st.combat.flights[&guid];
    assert_eq!((cell(f.fixed), f.path.is_none()), (owner, true));
}

// ---- TCP: one batched run of scripted casters on live monsters ----

#[derive(Clone, Copy, Debug)]
enum Step {
    Select(u16),
    Zombie,
    At(i32, i32),
}

struct Run {
    own: Vec<Vec<u8>>,
    observer: Vec<Vec<u8>>,
    report: EncounterReport,
}

/// Run a 400-frame encounter with an unarmed caster and idle observer. Select level-one skills
/// and cast at a point or zombie every 25 frames.
fn run_caster_encounter(class: u8, name: &[u8], steps: &[Step], zombie_x: i32, attack: bool) -> Run {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 2000, None);
    if attack {
        config.rules = attacker_rules();
        config.rules.class.min_hp = [2000; 3];
        config.rules.class.max_hp = [2000; 3];
    }
    config.rules.states = installed_states().clone();
    // Set the fixture's attackable bit so aura filter 0x80 accepts the zombie.
    config.rules.class.flags2 |= 1 << 9;
    config.rules.class.cold_effect = [-50; 3];
    config.frames = 400;
    config.spawns[0].x = zombie_x;
    let client = &mut config.clients[0].client;
    client.class = class;
    client.char_name = name.to_vec();
    let unit = client.unit.as_mut().unwrap();
    unit.mana = 500 << 8;
    unit.max_mana = 500 << 8;
    unit.hitpoints = 500 << 8;
    unit.max_life = 500 << 8;
    let mut script = logon(class, name);
    config.commands = Vec::new();
    let mut frame = 90;
    let mut levels: BTreeMap<i32, i32> = BTreeMap::new();
    for step in steps {
        match *step {
            Step::Select(skill_id) => {
                levels.insert(i32::from(skill_id), 1);
                config.commands.push((frame, Command::SelectSkill { client: 0 }));
                script.push(0x3C);
                script.extend(skill_id.to_le_bytes());
                script.extend(0x8000u16.to_le_bytes());
                script.extend(u32::MAX.to_le_bytes());
                frame += 3;
            }
            Step::Zombie => {
                config.commands.push((frame, Command::LeftSkillOnUnit { client: 0 }));
                script.push(0x06);
                script.extend(1u32.to_le_bytes());
                script.extend(ZOMBIE_GUID.to_le_bytes());
                frame += 25;
            }
            Step::At(x, y) => {
                config.commands.push((frame, Command::LeftSkillOnLocation { client: 0 }));
                script.push(0x05);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
                frame += 25;
            }
        }
    }
    let (own, observer, report) = serve_script(config, script, move |area| {
        let i = shared();
        area.st.combat.rules = Some(i.rules.clone());
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, i32::from(class), None, None));
        area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
        area.st.combat.skill_levels.insert(0, levels);
        area.st.combat.level_id = 2;
    });
    Run { own: packets(&own), observer: packets(&observer), report }
}

fn installed_states() -> &'static StateRules {
    static STATES: std::sync::OnceLock<StateRules> = std::sync::OnceLock::new();
    STATES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let mut read = |member: &str| archives.read(member).unwrap().unwrap().bytes;
        let (states, cost) = (read(crate::monster::states::STATES_MEMBER), read(crate::monster::states::ITEMSTATCOST_MEMBER));
        StateRules::parse(&states, &cost).unwrap()
    })
}

fn casts(stream: &[Vec<u8>], skill_id: u16) -> usize {
    stream.iter().filter(|p| matches!(p[0], 0x4C | 0x4D) && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill_id.to_le_bytes()).count()
}

fn launched(run: &Run, missile: usize) -> usize {
    launches(&run.report).iter().filter(|l| l.1 == missile).count()
}

fn sorc_events(run: &Run, pick: impl Fn(&SorcEvent) -> bool) -> usize {
    run.report.sorc.iter().filter(|e| pick(e)).count()
}

/// Check missile movement, spells and their observer updates in one TCP batch.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn casters_on_live_monsters() {
    use Step::{At, Select, Zombie};
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();
    let mut check = |what: &str, ok: bool, run: &Run| {
        if !ok {
            let unported: Vec<&str> = run.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
            fails.push(format!(
                "{what}\n  launches {:?}\n  sorc {:?}\n  druid {:?}\n  unported {unported:?}\n  mana {:?}",
                launches(&run.report).iter().map(|l| (l.0, l.1)).take(40).collect::<Vec<_>>(),
                run.report.sorc.iter().take(40).collect::<Vec<_>>(),
                run.report.druid.iter().take(40).collect::<Vec<_>>(),
                run.report.final_mana,
            ));
        }
    };
    let still = |run: &Run| -> bool {
        let moved = run.observer.iter().chain(&run.own).any(|p| p[0] == 0x15 && p.len() >= 6 && p[2..6] == ARCHER_GUID.to_le_bytes());
        let track: Vec<(u32, u32)> = run.report.tracks.iter().filter(|t| t.1 == 0).map(|t| t.2).collect();
        !moved && track.windows(2).all(|w| w[0] == w[1])
    };

    // Blizzard (do 28 -> shards 159, do 3) and Fire Wall (do 24 -> pieces, do 5) on the zombie.
    for (skill, sub) in [(59u16, 159usize), (51, 69)] {
        let run = run_caster_encounter(1, b"Sorc", &[Select(skill), At(106, 100), At(106, 100), At(106, 100)], 106, false);
        // Skill delay rejects another cast with code 8.
        let (n, delay_only) = delay_gated(&run.report, i32::from(skill));
        check(&format!("skill {skill}: {n} casts"), n > 0 && delay_only && casts(&run.observer, skill) == n, &run);
        check(&format!("skill {skill}: sub-missiles {sub}"), launched(&run, sub) > 0, &run);
        // Blizzard shards use ordinary missile movement. Check flight here.
        if skill == 51 {
            check(&format!("skill {skill}: a hit on the zombie"), !hits(&run.report).is_empty(), &run);
        }
        check(&format!("skill {skill}: no drift"), still(&run), &run);
    }
    // Inferno: the later ticks launch beyond one missile per cast.
    let inferno = rules.skills[41].srvmissile[1] as usize;
    let run = run_caster_encounter(1, b"Sorc", &[Select(41), Zombie, Zombie, Zombie], 106, false);
    let starts = sorc_events(&run, |e| matches!(e, SorcEvent::Skill { func: 11, ok: true, .. }));
    check(&format!("Inferno: {starts} starts, more launches of {inferno}"), starts > 0 && launched(&run, inferno) > starts, &run);
    check("Inferno: no drift", still(&run), &run);
    // Charged Bolt: bolts per cast.
    let run = run_caster_encounter(1, b"Sorc", &[Select(38), Zombie, Zombie, Zombie], 106, false);
    check("Charged Bolt: bolts", launched(&run, 56) >= 3, &run);
    check("Charged Bolt: no drift", still(&run), &run);
    // Hydra: three heads per cast, each added on the observer's stream.
    let run = run_caster_encounter(1, b"Sorc", &[Select(62), At(104, 102)], 108, false);
    let heads: Vec<u32> = run.report.summon_log.iter().filter_map(|e| if let SummonEvent::Spawn { guid, .. } = e { Some(*guid) } else { None }).collect();
    let seen = heads.iter().filter(|g| run.observer.iter().any(|p| p[0] == 0xAC && p[1..5] == g.to_le_bytes())).count();
    check(&format!("Hydra: 3 heads ({}), all added on the observer ({seen})", heads.len()), heads.len() == 3 && seen == 3, &run);
    // Teleport reveals the destination before room updates, which can include
    // the zombie's movement before the player's reassignment.
    let run = run_caster_encounter(1, b"Sorc", &[Select(54), At(110, 96), At(104, 108)], 106, false);
    let warps: Vec<usize> = run.own.iter().enumerate().filter(|(_, p)| p[0] == 0x15 && p[2..6] == ARCHER_GUID.to_le_bytes()).map(|(i, _)| i).collect();
    check(&format!("Teleport: 2 warps {warps:?}"), warps.len() == 2, &run);
    for &w in &warps {
        let before = run.own[..w].iter().rev().find(|p| !matches!(p[0], 0x67..=0x6D));
        check(&format!("Teleport: 0x07 before the warp at {w} ({before:02x?})"),
            before.is_some_and(|p| p[0] == 0x07 && p.len() == 6 && p[5] == 2), &run);
    }
    check("Teleport: no 0x07 on the observer from the warps", run.observer.iter().filter(|p| p[0] == 0x07).count() <= run.own.iter().filter(|p| p[0] == 0x07).count() - warps.len(), &run);
    // Armor procs on an attacking zombie: Frozen Armor event 1 / func 2 freezes it, Shiver
    // Armor event 3 / func 3 hits it back.
    for (skill, kind, func) in [(40u16, 1u8, 2i32), (50, 3, 3)] {
        let run = run_caster_encounter(1, b"Sorc", &[Select(skill), At(100, 100)], 102, true);
        let procs = sorc_events(&run, |e| matches!(e, SorcEvent::UnitEvent { kind: k, func: f, .. } if *k == kind && *f == func));
        check(&format!("skill {skill}: event {kind} / func {func} procs ({procs})"), procs > 0, &run);
        if skill == 40 {
            check("Frozen Armor: the zombie freezes", sorc_events(&run, |e| matches!(e, SorcEvent::Freeze { .. })) > 0, &run);
        }
        check(&format!("skill {skill}: no drift"), still(&run), &run);
    }
    // Check wandering Twister and Tornado paths and the Arctic Blast channel.
    for (skill, missile, zombie_x) in [(240u16, 477usize, 104), (245, 478, 106)] {
        let run = run_caster_encounter(5, b"Druid", &[Select(skill), Zombie, Zombie, Zombie], zombie_x, false);
        check(&format!("skill {skill}: 3 casts"), casts(&run.observer, skill) == 3, &run);
        check(&format!("skill {skill}: launches of {missile}"), launched(&run, missile) >= 3, &run);
        check(&format!("skill {skill}: a hit on the zombie"), !hits(&run.report).is_empty(), &run);
        check(&format!("skill {skill}: no drift"), still(&run), &run);
    }
    let arctic = rules.skills[230].srvmissile[1] as usize;
    let run = run_caster_encounter(5, b"Druid", &[Select(230), Zombie, Zombie], 106, false);
    let ticks = run.report.druid.iter().filter(|e| matches!(e, DruidEvent::Skill { skill: 230, ok: true, .. })).count();
    check(&format!("Arctic Blast: ticks {ticks}, launches of {arctic}"), launched(&run, arctic) > 0, &run);
    check("Arctic Blast: no drift", still(&run), &run);
    let _ = missile_fns::SPREAD_X;

    assert!(fails.is_empty(), "{} failing verdicts\n{}", fails.len(), fails.join("\n"));
}
