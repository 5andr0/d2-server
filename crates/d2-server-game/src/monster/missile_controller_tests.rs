//! Step the controller alone so that its children retain their launch positions and seeds.

use super::*;
use crate::path::CollisionMap;

const START: (i32, i32) = (114, 100);
const ORB: usize = 260;

fn field(rules: CombatRules) -> Area {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let monster = SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 112, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(90, 80, 110, 50, false));
    map.add_room(RoomGrid::new(240, 80, 40, 50, false));
    map.adjacent = vec![vec![0], vec![1]];
    let mut area = Area::with_map(monster_rules(1, [8; 3]), vec![], &game, &[archer_spec()], &[monster], Default::default(), map);
    area.st.combat.rules = Some(rules);
    area.st.combat.game_seed.set(Seed::from_initial(7));
    area
}

fn launch(area: &mut Area, owner: UnitId, id: usize, skill: i32) -> u32 {
    let args = skill_sor::missile_args(id as i32, skill, 1, Some(START), (180, 100));
    area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap()
}

fn check_retirement(area: &mut Area, guid: u32) {
    let at = cell(area.st.combat.flights[&guid].fixed);
    let seed = area.st.combat.game_seed.read();
    let counter = area.st.combat.missile_counter;
    area.st.combat.events.clear();
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert!(!area.st.combat.flights.contains_key(&guid));
    assert_eq!(area.st.combat.game_seed.read(), seed);
    assert_eq!(area.st.combat.missile_counter, counter);
    assert_eq!(area.st.combat.events, [MissileEvent::Retire { frame: area.st.frame, guid, cell: at, why: Retire::Expired }]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn frozen_orb_bursts_at_the_last_cell_only_with_a_registered_owner() {
    let row = &shared().rules.missiles[ORB];
    assert_eq!((row.srv_do_func, row.srv_hit_func, row.sub_missile[0], row.hit_sub_missile[0]), (15, 29, 261, 262));
    for departed in [false, true] {
        let mut area = field(shared().rules.clone());
        let guid = launch(&mut area, 0, ORB, 64);
        let mut game = area.st.combat.game_seed.read();
        let total = area.st.combat.flights[&guid].total;
        let mut next = guid + 1;
        for elapsed in 0..total {
            let at = cell(area.st.combat.flights[&guid].fixed);
            if elapsed == total - 1 {
                if departed {
                    area.remove_player(0);
                    check_retirement(&mut area, guid);
                    break;
                }
                area.st.units[0].mode = pmode::DEAD;
            }
            area.with_ctx(|ctx| ctx.missile_step(guid));
            if elapsed % row.param[0].max(1) == 0 {
                let shard = &area.st.combat.flights[&next];
                assert_eq!((shard.missile, shard.owner, shard.fixed), (261, 0, center(at)));
                assert_eq!(shard.seed, game.fork());
                next += 1;
            }
        }
        let combat = &area.st.combat;
        assert!(!combat.flights.contains_key(&guid));
        if !departed {
            let Some(MissileEvent::Retire { cell: at, why: Retire::Expired, .. }) = combat.events.last() else {
                panic!("expected normal orb expiry");
            };
            assert!(at.0 > START.0);
            for k in (0..64).step_by(row.hit_par1.max(1) as usize) {
                let nova = &combat.flights[&next];
                let offset = (missile_fns::SPREAD_X[k], missile_fns::SPREAD_Y[k]);
                assert_eq!((nova.missile, nova.owner, nova.skill, nova.level), (262, 0, 64, 1));
                assert_eq!((nova.fixed, nova.target_xy), (center(*at), offset));
                assert_eq!(nova.sp1, (at.0 + offset.0, at.1 + offset.1));
                assert_eq!(nova.seed, game.fork());
                next += 1;
            }
        }
        assert_eq!(combat.missile_counter, next - 1);
        assert_eq!(combat.game_seed.read(), game);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn teleport_blocks_orb_allocations_but_keeps_movement_spread_and_completion() {
    let mut area = field(shared().rules.clone());
    let guid = launch(&mut area, 0, ORB, 64);
    let row = &shared().rules.missiles[ORB];
    let game = area.st.combat.game_seed.read();
    let initial = area.st.combat.flights[&guid].clone();
    area.relocate_player_to_room(0, 250, 100, Some(1));
    area.with_ctx(|ctx| ctx.missile_step(guid));
    let orb = &area.st.combat.flights[&guid];
    assert!(orb.fixed.0 > initial.fixed.0);
    assert_eq!(orb.remaining, initial.total - 1);
    assert_eq!(orb.target_xy.0, row.param[1] % 64);
    assert_eq!(orb.seed, initial.seed);
    area.st.combat.flights.get_mut(&guid).unwrap().remaining = 0;
    assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, None)), Some(3));
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!(area.st.combat.game_seed.read(), game);
}

#[test]
fn orb_hit_checks_the_child_then_countdown_then_owner() {
    let row = MissileRow { srv_hit_func: 29, hit_sub_missile: [1, -1, -1, -1], hit_par1: 16, range: 10, ..Default::default() };
    let mut area = field(CombatRules { missiles: vec![row, MissileRow::default()], ..Default::default() });
    let guid = launch(&mut area, 0, 0, 0);
    let seed = area.st.combat.game_seed.read();
    // A nonnegative ID passes the handler's check even when creation cannot find the row.
    for (sub, left, expected) in [(-1, 1, 1), (-1, 0, 1), (2, 0, 3)] {
        area.st.combat.rules.as_mut().unwrap().missiles[0].hit_sub_missile[0] = sub;
        area.st.combat.flights.get_mut(&guid).unwrap().remaining = left;
        assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, None)), Some(expected));
    }
    area.remove_player(0);
    area.st.combat.rules.as_mut().unwrap().missiles[0].hit_sub_missile[0] = 1;
    for (left, expected) in [(1, 2), (-1, 2), (0, 1)] {
        area.st.combat.flights.get_mut(&guid).unwrap().remaining = left;
        assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, None)), Some(expected));
    }
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!(area.st.combat.game_seed.read(), seed);
}

#[test]
fn owner_and_child_checks_precede_movement_and_orb_intervals() {
    for function in [6, 12, 15, 31] {
        for missing_owner in [false, true] {
            let row = MissileRow {
                srv_do_func: function, sub_missile: [if missing_owner { 1 } else { -1 }, -1, -1],
                param: [3, 5, 0, 0, 0], range: 8, vel: 24, size: 1, always_explode: true, srv_hit_func: 33,
                ..Default::default()
            };
            let mut area = field(CombatRules { missiles: vec![row, MissileRow::default()], ..Default::default() });
            let guid = launch(&mut area, 0, 0, 0);
            if missing_owner {
                area.remove_player(0);
            }
            // One frame elapsed, between shard emissions. A forced hit would also clear
            // the overlapping marker and run the room effect.
            area.st.combat.flights.get_mut(&guid).unwrap().remaining -= 1;
            area.st.combat.extra.portal_rooms.insert(0);
            *area.st.map.cell_at_mut(START.0, START.1).unwrap() |= COLLIDE_MISSILE;
            check_retirement(&mut area, guid);
            assert_ne!(area.st.map.cell_at(START.0, START.1).unwrap() & COLLIDE_MISSILE, 0);
            assert_eq!(!area.st.combat.extra.portal_rooms.contains(&0), function == 31 && missing_owner);
            area.timers.dispatch_families(1, &[TimerFamily::Missile], |_, _| panic!("retired controller timer")).unwrap();
        }
    }
}

#[test]
fn missing_wave_owner_respects_collide_kill_without_forcing_an_explosion() {
    for collide_kill in [false, true] {
        let row = MissileRow {
            srv_do_func: 31, sub_missile: [1, -1, -1], range: 8, size: 1, collide_kill, srv_hit_func: 33,
            ..Default::default()
        };
        let mut area = field(CombatRules { missiles: vec![row, MissileRow::default()], ..Default::default() });
        let guid = launch(&mut area, 1, 0, 0);
        area.st.combat.summon.freed.insert(1);
        area.st.combat.extra.portal_rooms.insert(0);
        *area.st.map.cell_at_mut(START.0, START.1).unwrap() |= COLLIDE_MISSILE;
        check_retirement(&mut area, guid);
        assert!(area.st.combat.extra.portal_rooms.contains(&0));
        assert_eq!(area.st.map.cell_at(START.0, START.1).unwrap() & COLLIDE_MISSILE == 0, collide_kill);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn wall_segments_and_twin_waves_use_the_previous_cell_and_original_owner() {
    let rules = &shared().rules;
    for (function, owner, skill) in [(6, 0, 51), (12, 1, 0), (31, 1, 262)] {
        let id = rules.missiles.iter().position(|r| r.srv_do_func == function && r.sub_missile[0] >= 0).unwrap();
        let mut area = field(rules.clone());
        if function == 31 {
            area.st.units[1].class_id = rules.skills[262].summon;
            area.with_ctx(|ctx| ctx.assign_minion_owner(1, Some(0), false, false));
        }
        let guid = launch(&mut area, owner, id, skill);
        let mut game = area.st.combat.game_seed.read();
        // No child until the path has actually changed cells.
        for _ in 0..area.st.combat.flights[&guid].total {
            area.with_ctx(|ctx| ctx.missile_step(guid));
            if area.st.combat.flights[&guid].moved {
                break;
            }
        }
        assert_eq!(area.st.combat.missile_counter, guid);
        let maker = area.st.combat.flights.get_mut(&guid).unwrap();
        let at = cell(maker.fixed);
        assert_ne!(at, START);
        maker.target_xy = (0, 4);
        if owner == 0 {
            area.st.units[0].mode = pmode::DEAD;
        } else {
            area.st.units[1].mode = mode::DEAD;
        }
        if function == 31 {
            // A sentry is the registered owner even after its summoner leaves.
            area.remove_player(0);
        }
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let offsets: &[i32] = if function == 31 { &[4, -4] } else { &[0] };
        assert_eq!(area.st.combat.missile_counter, guid + offsets.len() as u32);
        for (i, &dy) in offsets.iter().enumerate() {
            let child = &area.st.combat.flights[&(guid + 1 + i as u32)];
            assert_eq!(child.missile, rules.missiles[id].sub_missile[0] as usize);
            assert_eq!((child.owner, child.skill, child.level), (owner, skill, 1));
            // Moving children aimed at their own cell receive the usual path nudge.
            let aim = if dy == 0 && child.velocity != 0 { (at.0 + 1, at.1 + 1) } else { (at.0, at.1 + dy) };
            assert_eq!((child.fixed, child.sp1), (center(at), aim));
            assert_eq!(child.unit_flags & 2, 0);
            assert_eq!(child.seed, game.fork());
        }
        assert_eq!(area.st.combat.game_seed.read(), game);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn freed_sentry_cannot_transfer_its_wave_to_the_summoner() {
    let rules = &shared().rules;
    let id = rules.missiles.iter().position(|r| r.srv_do_func == 31 && r.sub_missile[0] >= 0).unwrap();
    let mut area = field(rules.clone());
    area.st.units[1].class_id = rules.skills[262].summon;
    area.with_ctx(|ctx| ctx.assign_minion_owner(1, Some(0), false, false));
    let guid = launch(&mut area, 1, id, 262);
    area.st.combat.flights.get_mut(&guid).unwrap().moved = true;
    area.free_server_unit(1);
    check_retirement(&mut area, guid);
}
