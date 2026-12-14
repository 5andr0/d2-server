use super::*;
use crate::path::CollisionMap;

const AIM: (i32, i32) = (110, 100);
const MANA: i32 = 120 << 8;

fn check_release(skill: i32, valid: bool) {
    let class = if skill >= 234 { 5 } else { 1 };
    let mut client = placed_archer();
    client.class = class as u8;
    client.room = Some(0);
    let vitals = client.unit.as_mut().unwrap();
    vitals.mana = MANA;
    vitals.max_mana = MANA;
    let game = Game { clients: vec![client], ..Default::default() };

    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(90, 90, 16, 40, false));
    map.add_room(RoomGrid::new(106, 90, 24, 40, skill == 51 && !valid));
    map.adjacent = vec![vec![0, 1], vec![1, 0]];
    if skill != 51 && !valid {
        // Bit 0 blocks placement (5) but leaves the command's sight mask (0x804) clear.
        map.add_width(Some(1), AIM.0, AIM.1, 1, 1);
    }
    let mut rules = monster_rules(1, [8; 3]);
    rules.states = sorc::installed_states().clone();
    let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &[], Default::default(), map);
    let installed = shared();
    area.st.combat.rules = Some(installed.rules.clone());
    area.st.combat.level_id = 2;
    area.st.combat.arms.insert(0, ctables::arms(&installed.anim, class, None, None));
    area.st.combat.set_player_skill(0, skill, 1);
    area.select_skill(0, skill, false);
    area.player_right_skill_at(&game, 0, AIM.0, AIM.1);
    assert_eq!(area.st.units[0].mode, pmode::CAST, "skill {skill}, valid {valid}");
    assert_eq!(area.st.combat.current_skill[&0], skill);
    assert_eq!(area.st.combat.sorc.cursor[&0], AIM);
    assert_eq!(area.st.units[0].stat(cstat::MANA), MANA);
    assert!(area.st.units[0].states.by_state(STATE_SKILLDELAY).is_none());
    assert!(area.st.combat.flights.is_empty());

    let row = &installed.rules.skills[skill as usize];
    assert!(row.srvmissile[0] < 0 && row.srvmissile[1] >= 0);
    let cost = skills::mana_cost(row, 1).max(i32::from(row.minmana) << 8);
    let delay = area.with_ctx(|ctx| ctx.skill_calc_value(0, row.delay, skill, 1));
    assert!(cost > 0 && delay > 0, "skill {skill}");
    area.st.frame = 7;
    area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));

    let caster = &area.st.units[0];
    let timeout = caster.states.by_state(STATE_SKILLDELAY).map(|i| caster.states.lists[i].timeout);
    assert_eq!(caster.stat(cstat::MANA), if valid { MANA - cost } else { MANA }, "skill {skill}, valid {valid}");
    assert_eq!(timeout, valid.then_some(7 + delay), "skill {skill}, valid {valid}");
    assert_eq!(caster.state(STATE_SKILLDELAY), valid, "skill {skill}");
    if valid {
        let controllers = area.st.combat.flights.values()
            .filter(|f| f.missile == row.srvmissile[1] as usize && cell(f.fixed) == AIM)
            .count();
        assert_eq!(controllers, if skill == 51 { 2 } else { 1 }, "skill {skill}");
    } else {
        assert!(area.st.combat.flights.is_empty(), "skill {skill}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fire_wall_release_checks_town_across_a_visible_border() {
    check_release(51, true);
    check_release(51, false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn meteor_blizzard_and_fissure_release_check_placement_after_sight() {
    for skill in [56, 59, 234] {
        check_release(skill, true);
        check_release(skill, false);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn volcano_release_checks_placement_after_sight() {
    check_release(244, true);
    check_release(244, false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missile_potion_throw_resolves_departed_target_to_sp1_and_rejects_zero_axis() {
    for (remove, point, aim) in [
        (false, [108, 103], Some((102, 100))),
        (true, [108, 103], Some((108, 103))),
        (true, [0, 103], None),
        (true, [108, 0], None),
    ] {
        let mut area = area_with_zombie();
        area.st.rules.states = sorc::installed_states().clone();
        let i = shared();
        let potion = item(i, b"opl", WEAPON_GUID, &[(cstat::QUANTITY, 10)]);
        assert!(potion.profile.is_a(38) && potion.profile.throwable);
        let missile_id = potion.profile.missile_type as usize;
        equip(&mut area, potion, None);
        split_rooms(&mut area, 103);
        area.st.map.adjacent = vec![vec![0, 1], vec![1, 0]];
        area.st.combat.sorc.cursor.insert(0, (95, 98));
        area.st.units[0].path.walk_target = point;
        area.select_skill(0, skill::THROW, false);
        area.with_ctx(|ctx| {
            assert!(ctx.player_attack_hand(0, 0x0E, UNIT_MONSTER, ZOMBIE_GUID).is_none());
            assert_eq!(ctx.u(0).mode, pmode::THROW);
            assert_eq!(ctx.u(0).target, Some(1));
            if remove {
                ctx.free_unit(1);
            }
            ctx.player_mode_event(0, 2, 0);
            assert_eq!(ctx.u(0).target, (!remove).then_some(1), "point {point:?}");
            assert_eq!(ctx.u(0).path.walk_target, point);
            assert_eq!(ctx.st.combat.sorc.cursor[&0], (95, 98));
            let qty = ctx.st.combat.arms[&0].weapon.as_ref().unwrap().stat(cstat::QUANTITY);
            assert_eq!(qty, if aim.is_some() { 9 } else { 10 }, "point {point:?}");
            assert_eq!(ctx.st.combat.flights.len(), usize::from(aim.is_some()), "point {point:?}");
            assert_eq!(
                ctx.st.combat.flights.values().next().map(|f| (f.missile, f.sp1)),
                aim.map(|at| (missile_id, at)),
                "point {point:?}",
            );
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unit_targeted_hydra_and_fire_wall_fall_back_to_sp1_on_departed_target() {
    use crate::monster::live::combat::summon::SummonEvent;

    for skill in [62, 51] {
        for (remove, point, aim) in [
            (false, [108, 103], Some((106, 100))),
            (true, [108, 103], Some((108, 103))),
            (true, [0, 103], None),
        ] {
            let mut client = placed_archer();
            client.class = 1;
            client.room = Some(0);
            let vitals = client.unit.as_mut().unwrap();
            vitals.mana = MANA;
            vitals.max_mana = MANA;
            let game = Game { clients: vec![client], ..Default::default() };
            let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 106, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
            let mut map = CollisionMap::default();
            map.add_room(RoomGrid::new(80, 80, 60, 60, false));
            map.adjacent = vec![vec![0]];
            let mut rules = monster_rules(1, [8; 3]);
            rules.states = sorc::installed_states().clone();
            let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &[spawn], Default::default(), map);
            let installed = shared();
            area.st.combat.rules = Some(installed.rules.clone());
            area.st.combat.level_id = 2;
            area.st.combat.arms.insert(0, ctables::arms(&installed.anim, 1, None, None));
            area.st.combat.set_player_skill(0, skill, 1);
            area.st.combat.sorc.cursor.insert(0, (95, 98));
            area.st.units[0].path.walk_target = point;
            area.select_skill(0, skill, false);
            area.with_ctx(|ctx| {
                assert!(ctx.player_attack_hand(0, 0x0E, UNIT_MONSTER, ZOMBIE_GUID).is_none());
                assert_eq!(ctx.u(0).mode, pmode::CAST, "skill {skill}");
                assert_eq!(ctx.u(0).target, Some(1), "skill {skill}");
                if remove {
                    ctx.free_unit(1);
                }
                ctx.player_mode_event(0, 1, 0);
                assert_eq!(ctx.u(0).target, (!remove).then_some(1), "skill {skill}, point {point:?}");
                assert_eq!(ctx.u(0).path.walk_target, point);
                assert_eq!(ctx.st.combat.sorc.cursor[&0], (95, 98));
                if skill == 62 {
                    let heads: Vec<_> = ctx.st.combat.summon.log.iter().filter_map(|e| match e {
                        SummonEvent::Spawn { owner: 0, at, .. } => Some(*at),
                        _ => None,
                    }).collect();
                    let expected = aim.map_or_else(Vec::new, |(x, y)| vec![(x - 1, y - 1), (x, y), (x + 1, y - 1)]);
                    assert_eq!(heads, expected, "hydra point {point:?}");
                } else {
                    let row = &installed.rules.skills[skill as usize];
                    let controllers: Vec<_> = ctx.st.combat.flights.values()
                        .filter(|f| f.missile == row.srvmissile[1] as usize)
                        .map(|f| cell(f.fixed))
                        .collect();
                    let expected = aim.map_or_else(Vec::new, |at| vec![at, at]);
                    assert_eq!(controllers, expected, "fire wall point {point:?}");
                }
            });
        }
    }

    // Hydra start validates a departing target against SP1 rather than stale unit coordinates.
    for (sp1, want_ok) in [([114, 100], false), ([104, 100], true), ([0, 104], false)] {
        let mut client = placed_archer();
        client.class = 1;
        client.room = Some(0);
        let game = Game { clients: vec![client], ..Default::default() };
        let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
        let mut map = CollisionMap::default();
        map.add_room(RoomGrid::new(90, 90, 20, 30, false));
        map.add_room(RoomGrid::new(110, 90, 20, 30, true));
        map.adjacent = vec![vec![0, 1], vec![1, 0]];
        let mut area = Area::with_map(monster_rules(1, [8; 3]), vec![], &game, &[archer_spec()], &[spawn], Default::default(), map);
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.combat.sorc.cursor.insert(0, (95, 98));
        area.st.units[0].path.walk_target = sp1;
        area.st.units[0].target = Some(1);
        area.with_ctx(|ctx| {
            ctx.free_unit(1);
            assert_eq!(ctx.sorc_start(0, 62, 1), want_ok, "sp1 {sp1:?}");
            assert_eq!(ctx.u(0).target, None, "sp1 {sp1:?}");
            assert_eq!(ctx.st.combat.sorc.cursor[&0], (95, 98));
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn multi_act_overlapping_rooms_resolve_hydra_fire_wall_and_ring_place_in_caster_act() {
    use crate::monster::live::ai_view::{self, LiveRoom};
    use crate::monster::live::combat::summon::SummonEvent;
    use crate::path::COLLIDE_WALL;

    // Act 1 room 0 overlaps Act 2 rooms 1 and 2 with opposite town flags.
    for (act1_town, act2_target_town) in [(true, false), (false, true)] {
        for skill in [62, 51] {
            let mut client = placed_archer();
            client.class = 1;
            client.room = Some(1);
            let vitals = client.unit.as_mut().unwrap();
            vitals.mana = MANA;
            vitals.max_mana = MANA;
            let game = Game { clients: vec![client], ..Default::default() };

            let mut map = CollisionMap::default();
            map.add_room(RoomGrid::new(80, 80, 60, 60, act1_town));
            map.add_room(RoomGrid::new(90, 90, 16, 40, false));
            map.add_room(RoomGrid::new(106, 90, 24, 40, act2_target_town));
            map.adjacent = vec![vec![0], vec![1, 2], vec![1, 2]];

            let mut rules = monster_rules(1, [8; 3]);
            rules.states = sorc::installed_states().clone();
            let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &[], Default::default(), map);
            area.st.map_rooms = true;
            let installed = shared();
            area.st.combat.rules = Some(installed.rules.clone());
            area.st.combat.level_id = 41;
            area.st.combat.arms.insert(0, ctables::arms(&installed.anim, 1, None, None));
            area.st.combat.set_player_skill(0, skill, 1);
            area.st.combat.sorc.cursor.insert(0, AIM);

            let want_ok = !act2_target_town;
            area.with_ctx(|ctx| {
                let func = i32::from(installed.rules.skills[skill as usize].srvdofunc);
                assert_eq!(ctx.sorc_do_func(0, skill, 1, func), want_ok, "skill {skill}, act1_town {act1_town}");
                if skill == 62 {
                    let heads = ctx.st.combat.summon.log.iter()
                        .filter(|e| matches!(e, SummonEvent::Spawn { owner: 0, .. }))
                        .count();
                    assert_eq!(heads, if want_ok { 3 } else { 0 }, "hydra act1_town {act1_town}");
                } else {
                    let row = &installed.rules.skills[skill as usize];
                    let controllers = ctx.st.combat.flights.values()
                        .filter(|f| f.missile == row.srvmissile[1] as usize && cell(f.fixed) == AIM)
                        .count();
                    assert_eq!(controllers, if want_ok { 2 } else { 0 }, "fire wall act1_town {act1_town}");
                }
            });

            // A detached caster or an unlinked target room must fail Hydra even when coordinates exist.
            if skill == 62 && !act2_target_town {
                area.st.units[0].room = None;
                assert!(!area.with_ctx(|ctx| ctx.sorc_do_func(0, 62, 1, 144)));
                area.st.units[0].room = Some(1);
                area.st.map.adjacent[1].clear();
                assert!(!area.with_ctx(|ctx| ctx.sorc_do_func(0, 62, 1, 144)));
            }
        }
    }

    // Monster ring placement checks the target room's grid, not an earlier overlapping act room.
    for act1_blocked in [true, false] {
        let mut client = placed_archer();
        client.room = Some(1);
        let game = Game { clients: vec![client], ..Default::default() };
        let mut map = CollisionMap::default();
        map.add_room(RoomGrid::new(90, 90, 40, 40, false));
        map.add_room(RoomGrid::new(90, 90, 40, 40, false));
        map.adjacent = vec![vec![0], vec![1]];
        let blocked_room = usize::from(!act1_blocked);
        for y in 90..130 {
            for x in 90..130 {
                map.add_width(Some(blocked_room), x, y, 1, COLLIDE_WALL);
            }
        }
        let mut rules = monster_rules(1, [8; 3]);
        rules.class.spawn_col = Some(2);
        let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &[], Default::default(), map);
        area.st.map_rooms = true;
        area.st.combat.rules = Some(shared().rules.clone());
        area.set_rooms([
            (0, LiveRoom { rect: [90, 90, 40, 40], near: vec![0], seed: Seed::from_initial(7), town: false, los_draw: false, level: 2, populated: true }),
            (1, LiveRoom { rect: [90, 90, 40, 40], near: vec![1], seed: Seed::from_initial(7), town: false, los_draw: false, level: 41, populated: true }),
        ]);
        let placed = area.with_ctx(|ctx| ai_view::place_monster(ctx, 0, 1, (108, 108), 5, -1, 0x42));
        assert_eq!(placed, act1_blocked.then_some((108, 108)), "probe act1_blocked {act1_blocked}");
        let ring = area.with_ctx(|ctx| ai_view::place_monster(ctx, 0, 1, (108, 108), 5, 1, 0x42));
        assert_eq!(ring.is_some(), act1_blocked, "ring act1_blocked {act1_blocked}: {ring:?}");
    }
}
