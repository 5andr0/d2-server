//! Native demon skills exercise the same compiled rows and pet lists as live casts.

use super::*;
use crate::live_handoff::LiveGame;

#[path = "bind_tests.rs"]
mod bind_tests;
#[path = "blood_oath_tests.rs"]
mod blood_oath_tests;

const OWNER: UnitId = 0;
const ENEMY: UnitId = 1;

fn fixture(combat: &CombatRules) -> Area {
    let game = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
    let rules = combat.summon.classes.as_ref().unwrap().rules(5, game).unwrap();
    assert!(rules.native_d2r);
    let mut client = placed_archer();
    client.class = 7;
    client.level = 40;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let zombie = SpawnSpec { guid: ZOMBIE_GUID, x: 109, y: 100, seed: (17, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &game, &[archer_spec()], &[zombie]);
    area.st.combat.rules = Some(combat.clone());
    area.st.units[0].set(cstat::MANA, 500 << 8);
    area.st.units[0].set(cstat::MAXMANA, 500 << 8);
    // Acquire commands first to exercise full pet-limit recalculation.
    for skill in [375, 378, 379, 380, 381, 373, 376, 377, 374] {
        area.st.combat.set_player_skill(OWNER, skill, 1);
    }
    skill_cast::apply_passive_skills(&mut area.st, OWNER);
    area
}

fn cast(ctx: &mut Ctx<'_>, skill: i32, target: Option<UnitId>) -> bool {
    ctx.um(OWNER).target = target;
    let row = ctx.skill_row(skill);
    let level = skill_level(ctx.st, ctx.u(OWNER), skill);
    ctx.srv_start_skill(OWNER, skill) && ctx.dispatch_srvdofunc(OWNER, skill, level, row.srvdofunc)
}

fn summon(ctx: &mut Ctx<'_>, skill: i32, x: i32) -> UnitId {
    ctx.st.combat.sorc.cursor.insert(OWNER, (x, 100));
    assert!(cast(ctx, skill, None), "skill {skill}");
    let pet = ctx.st.units.last().unwrap().id;
    assert_eq!(ctx.ai_owner(pet), Some(OWNER));
    pet
}

fn generic_pet_attacks(combat: &CombatRules) {
    for (skill, level, action) in [(373, 1, None), (373, 2, Some(416)), (377, 1, None)] {
        fixture(combat).with_ctx(|ctx| {
            ctx.st.combat.set_player_skill(OWNER, skill, level);
            let pet = summon(ctx, skill, 107);
            let ai = ctx.u(pet).ai.as_ref().unwrap();
            assert_eq!(ai.stats.ai, 148);
            assert_eq!(ai.ai.function, Some("ThinkGenericPet"));
            ctx.execute_ai(pet);
            assert_eq!((ctx.u(pet).mode, ctx.u(pet).target), (mode::ATTACK1, Some(ENEMY)));
            assert_eq!(ctx.st.combat.current_skill.get(&pet).copied(), action);
        });
    }
    fixture(combat).with_ctx(|ctx| {
        let pet = summon(ctx, 376, 103);
        assert_eq!(ctx.st.combat.right_skill[&pet], 420);
        assert_eq!(ctx.u(pet).ai.as_ref().unwrap().ai.function, Some("ThinkGenericPet"));
        ctx.execute_ai(pet);
        assert_eq!((ctx.u(pet).mode, ctx.u(pet).target), (mode::ATTACK2, Some(ENEMY)));
        assert_eq!(ctx.st.combat.current_skill[&pet], 422);
        assert!(ctx.st.combat.flights.is_empty());
        ctx.mon_process_skill_cast(pet);
        assert_eq!(ctx.st.combat.flights.len(), 1);
        let shot = ctx.st.combat.flights.values().next().unwrap();
        assert_eq!((shot.owner, shot.skill, shot.level, shot.missile), (pet, 422, 1, 734));
        assert_eq!(ctx.st.combat.right_skill[&pet], 420);
    });
}

fn generic_pet_orders(combat: &CombatRules) {
    fixture(combat).with_ctx(|ctx| {
        let pet = summon(ctx, 373, 103);
        ctx.execute_ai(pet);
        assert_eq!((ctx.u(pet).mode, ctx.u(pet).target), (mode::WALK, Some(ENEMY)));
    });
    fixture(combat).with_ctx(|ctx| {
        let pet = summon(ctx, 376, 103);
        ctx.st.map.rooms[0].town = true;
        ctx.execute_ai(pet);
        assert_ne!(ctx.u(pet).target, Some(ENEMY));
        ctx.st.map.rooms[0].town = false;
        ctx.st.combat.pal.unselectable.insert(ENEMY);
        ctx.execute_ai(pet);
        assert_ne!(ctx.u(pet).target, Some(ENEMY));
        ctx.st.combat.pal.unselectable.remove(&ENEMY);
        ctx.um(ENEMY).mode = mode::DEAD;
        ctx.execute_ai(pet);
        assert_ne!(ctx.u(pet).target, Some(ENEMY));
        ctx.um(ENEMY).mode = mode::NEUTRAL;
        ctx.um(OWNER).mode = pmode::DEATH;
        ctx.execute_ai(pet);
        assert_eq!(ctx.u(pet).mode, mode::NEUTRAL);
        ctx.um(OWNER).mode = pmode::NEUTRAL;
        ctx.assign_minion_owner(pet, None, false, false);
        ctx.execute_ai(pet);
        assert_eq!(ctx.u(pet).mode, mode::NEUTRAL);
        ctx.assign_minion_owner(pet, Some(OWNER), false, false);
        ctx.st.combat.summon.pets.remove(&OWNER);
        ctx.execute_ai(pet);
        assert_eq!(ctx.u(pet).mode, mode::NEUTRAL);
        assert!(!ctx.st.combat.current_skill.contains_key(&pet));
    });
    fixture(combat).with_ctx(|ctx| {
        ctx.um(ENEMY).mode = mode::DEAD;
        let pet = summon(ctx, 373, 85);
        ctx.execute_ai(pet);
        assert_eq!((ctx.u(pet).mode, ctx.u(pet).target), (mode::WALK, Some(OWNER)));
    });
    fixture(combat).with_ctx(|ctx| {
        let pet = summon(ctx, 373, 60);
        ctx.execute_ai(pet);
        assert!(ctx.st.teleported.contains(&pet));
        assert!(skill_sor::distance_to_xy(ctx.u(pet).pos, ctx.u(OWNER).pos) < 10);
        // Reattach against the classic table, which still ends at ordinal 147.
        ctx.st.rules.native_d2r = false;
        ctx.attach_ai(pet, 0);
        assert_eq!(ctx.u(pet).ai.as_ref().unwrap().ai.function, Some("ThinkNone"));
    });
}

fn extra_enemy(area: &mut Area, x: i32, y: i32) -> UnitId {
    let id = area.st.units.len() as UnitId;
    let spawn = SpawnSpec { guid: ZOMBIE_GUID + id, x, y, seed: (29, 666), room: 0, class: None, creation_level: None };
    area.add_spawns(&Game::default(), &[spawn], 1);
    id
}

/// Isolate one choice without changing the skill, mode, sequence or inherited rank.
fn goat_attack(ctx: &mut Ctx<'_>, skill: i32, rank: i32) -> UnitId {
    ctx.st.combat.set_player_skill(OWNER, 373, rank);
    let pet = summon(ctx, 373, 107);
    for id in &mut ctx.um(pet).ai.as_mut().unwrap().stats.skills {
        if i32::from(*id) != skill {
            *id = -1;
        }
    }
    ctx.execute_ai(pet);
    assert_eq!(ctx.st.combat.current_skill[&pet], skill);
    assert_eq!(ctx.u(pet).target, Some(ENEMY));
    pet
}

fn goatman_attacks(combat: &CombatRules) {
    fixture(combat).with_ctx(|ctx| {
        let pet = goat_attack(ctx, 417, 4);
        assert_eq!(ctx.u(pet).mode, mode::ATTACK1);
        assert!(!mon_skill::has_skill(ctx.st, pet, 419));
        assert!(!ctx.u(pet).state(103));
        ctx.um(ENEMY).set(stat::HITPOINTS, 10000 << 8);
        let mut hits = 0;
        for _ in 0..16 {
            let before = ctx.st.events.len();
            ctx.mon_process_skill_cast(pet);
            let mut strikes = ctx.st.events[before..].iter().filter_map(|e| match e {
                Event::Hit { attacker, victim: ENEMY, result, .. } if *attacker == pet => Some(*result),
                _ => None,
            });
            hits += i32::from(strikes.next().unwrap() & 1 != 0);
            assert_eq!(strikes.next(), None);
            let states = &ctx.u(pet).states;
            let list = states.by_state(103).map(|i| &states.lists[i]);
            assert_eq!(list.map_or(0, |l| l.base(169)), hits.min(4));
            if let Some(list) = list {
                assert_eq!(list.timeout, ctx.now() as i32 + 275);
                assert_eq!(list.base(stat::ATTACKRATE), skills::diminishing(hits.min(4), 30, 110));
            }
            if hits > 4 {
                break;
            }
        }
        assert!(hits > 4);
        assert!(ctx.st.combat.barb.skills[&(pet, 417)].params[1] > 0);
        assert!(ctx.srv_start_skill(pet, 417));
        assert_eq!(&ctx.st.combat.barb.skills[&(pet, 417)].params[..2], &[0, 0]);
        assert_eq!(ctx.u(pet).stat(169), 4);
        ctx.assign_minion_owner(pet, None, false, false);
        assert!(!ctx.dispatch_srvdofunc(pet, 417, 4, 9));
    });

    let mut area = fixture(combat);
    let pet = area.with_ctx(|ctx| goat_attack(ctx, 419, 5));
    let front = extra_enemy(&mut area, 109, 102);
    let rear = extra_enemy(&mut area, 105, 100);
    let far = extra_enemy(&mut area, 116, 100);
    area.with_ctx(|ctx| {
        assert_eq!(ctx.u(pet).mode, mode::SEQUENCE);
        let seq = ctx.u(pet).anim.seq.as_ref().unwrap();
        assert_eq!((seq.rows.len(), seq.rows[11].event), (20, 1));
        let speed = seq.speed;
        let rate = ctx.u(pet).stat(stat::ATTACKRATE);
        let list = ctx.u(pet).states.lists.iter().find(|l| l.skill == 419).unwrap();
        assert_eq!(list.base(stat::ATTACKRATE), 20);
        assert!(ctx.srv_start_skill(pet, 419));
        assert_eq!(ctx.u(pet).stat(stat::ATTACKRATE), rate);
        assert_eq!(ctx.u(pet).anim.seq.as_ref().unwrap().speed, speed);
        let before = ctx.st.events.len();
        for _ in 0..40 {
            if anim::is_at_end_of_frame_cycle(&ctx.u(pet).anim) {
                break;
            }
            ctx.mon_update_skill_cast_animation(pet);
        }
        let strikes = |target| ctx.st.events[before..].iter().filter(|e| {
            matches!(e, Event::Hit { attacker, victim, .. } if *attacker == pet && *victim == target)
        }).count();
        assert_eq!([ENEMY, front, rear, far, OWNER].map(strikes), [1, 1, 0, 0, 0]);
        ctx.change_anim_mode(pet, mode::NEUTRAL);
        assert_eq!(ctx.u(pet).stat(stat::ATTACKRATE), rate - 20);
    });
}

fn defiler_windup(mut area: Area) {
    let second = extra_enemy(&mut area, 111, 100);
    area.with_ctx(|ctx| {
        let pet = summon(ctx, 377, 103);
        assert!(ctx.pet_attack_ready(pet, ENEMY, 405));
        assert!(!ctx.u(pet).state(213));
        ctx.execute_ai(pet);
        assert!(ctx.u(pet).state(213));
        ctx.assign_minion_owner(pet, None, false, false);
        assert!(!ctx.srv_start_skill(pet, 405));
        assert!(!ctx.dispatch_srvdofunc(pet, 405, 1, 162));
        ctx.assign_minion_owner(pet, Some(OWNER), false, false);
        ctx.st.combat.summon.freed.insert(ENEMY);
        assert!(!ctx.srv_start_skill(pet, 405));
        assert!(!ctx.dispatch_srvdofunc(pet, 405, 1, 162));
        assert!(!ctx.u(second).state(210));
        ctx.st.combat.summon.freed.remove(&ENEMY);
        ctx.st.combat.summon.freed.insert(second);
        assert!(ctx.dispatch_srvdofunc(pet, 405, 1, 162));
        assert!(ctx.u(ENEMY).state(210));
        assert!(!ctx.u(second).state(210));
        let index = ctx.u(pet).states.by_state(213).unwrap();
        ctx.remove_stat_list(pet, index);
        assert!(!ctx.u(ENEMY).state(210));
        assert!(!ctx.st.combat.sorc.unit_events[&ENEMY].iter().any(|e| e.func == 38));
    });
}

fn defiler_links(mut area: Area) {
    // The newest monster is within 25 tiles of the primary but outside
    // the Defiler's radius. It precedes the closer monster in the room.
    let third = extra_enemy(&mut area, 111, 100);
    let second = extra_enemy(&mut area, 130, 100);
    area.st.units[second as usize].room_link = crate::unit_guids::next_room_link();
    area.with_ctx(|ctx| {
        let pet = summon(ctx, 377, 103);
        ctx.execute_ai(pet);
        assert_eq!((ctx.u(pet).mode, ctx.st.combat.current_skill[&pet]), (mode::SKILL1, 405));
        assert!(ctx.u(pet).state(213));
        assert!(!ctx.u(ENEMY).state(210));
        ctx.st.rules.native_d2r = false;
        assert!(!ctx.srv_start_skill(pet, 405));
        assert!(!ctx.dispatch_srvdofunc(pet, 405, 1, 162));
        ctx.st.rules.native_d2r = true;
        ctx.mon_process_skill_cast(pet);
        assert!(ctx.u(pet).state(213));
        assert_eq!([ENEMY, second, third, OWNER].map(|id| ctx.u(id).state(210)), [true, true, false, false]);
        assert!(!ctx.pet_attack_ready(pet, ENEMY, 405));
        let states = &ctx.u(second).states;
        let list = &states.lists[states.by_state(210).unwrap()];
        assert_eq!((list.owner_guid, list.timeout), (ctx.u(pet).guid, ctx.now() as i32 + 500));

        let before = [ENEMY, second, third].map(|id| ctx.u(id).stat(stat::HITPOINTS));
        let mut hit = Damage { result_flags: 1, phys: 1000, fire: 500, ..Default::default() };
        ctx.apply_damage_to_unit(OWNER, ENEMY, &mut hit, true);
        let after = [ENEMY, second, third].map(|id| ctx.u(id).stat(stat::HITPOINTS));
        assert_eq!(after, [before[0] - 1500, before[1] - 390, before[2]]);
        let index = ctx.u(second).states.by_state(210).unwrap();
        ctx.remove_stat_list(second, index);
        assert!(!ctx.st.combat.sorc.unit_events[&second].iter().any(|e| e.func == 38));
        assert!(ctx.pet_attack_ready(pet, ENEMY, 405));
        ctx.mon_process_skill_cast(pet);
        assert!(ctx.u(second).state(210));
        ctx.assign_minion_owner(pet, None, false, false);
        ctx.apply_damage_to_unit(OWNER, ENEMY, &mut hit, true);
        assert_eq!(ctx.u(second).stat(stat::HITPOINTS), after[1]);
        ctx.st.frame += 500;
        for id in [ENEMY, second, pet] {
            ctx.remove_stat_lists_after_timeout(id);
            assert!(!ctx.u(id).state(210) && !ctx.u(id).state(213));
        }
    });
}

fn generic_pet_mark(mut area: Area) {
    let other = SpawnSpec { guid: ZOMBIE_GUID + 1, x: 103, y: 104, seed: (29, 666), room: 0, class: None, creation_level: None };
    area.add_spawns(&Game::default(), &[other], 1);
    area.with_ctx(|ctx| {
        let pet = summon(ctx, 376, 103);
        assert!(cast(ctx, 375, Some(ENEMY)));
        // Move back to a position where the unmarked monster is closer.
        ctx.teleport_pet_to_room(pet, (103, 100), 0);
        ctx.execute_ai(pet);
        assert_eq!((ctx.u(pet).mode, ctx.u(pet).target), (mode::ATTACK2, Some(ENEMY)));
        ctx.st.combat.pal.unselectable.insert(ENEMY);
        ctx.execute_ai(pet);
        assert_eq!((ctx.u(pet).mode, ctx.u(pet).target), (mode::ATTACK2, Some(2)));
    });
}

fn mastery_and_replacement(mut area: Area) {
    let remaining = area.with_ctx(|ctx| {
        assert!(!cast(ctx, 374, None));
        assert!(!cast(ctx, 378, None));
        assert!(ctx.u(OWNER).stat(349) > 0);
        let row = ctx.skill_row(373);
        let ty = row.pettype as usize;
        ctx.um(OWNER).set(cstat::ITEM_ALLSKILLS, 3);
        for (points, expected) in [(0, 1), (4, 1), (5, 2), (9, 2), (10, 3)] {
            ctx.st.combat.set_player_skill(OWNER, 374, points);
            for skill in [373, 376, 377] {
                assert_eq!(ctx.skill_calc_value(OWNER, ctx.skill_row(skill).petmax, skill, 1), expected);
            }
        }
        ctx.um(OWNER).set(cstat::ITEM_ALLSKILLS, 0);
        let goat = summon(ctx, 373, 102);
        assert_eq!(ctx.u(goat).class_id, 742);
        assert!(!mon_skill::has_skill(ctx.st, goat, row.sumskill[0]));
        assert_eq!(ctx.u(goat).stat(136), 6);
        let tainted = summon(ctx, 376, 104);
        let defiler = summon(ctx, 377, 106);
        assert_eq!((ctx.u(tainted).class_id, ctx.u(defiler).class_id), (743, 744));
        ctx.recalc_pet_limits(OWNER);
        assert_eq!(ctx.st.combat.summon.pets[&OWNER][ty].pets.len(), 3);
        ctx.st.combat.set_player_skill(OWNER, 373, 5);
        let new_goat = summon(ctx, 373, 108);
        assert!(ctx.mode_zero_death(goat));
        for attack in &row.sumskill[..4] {
            assert_eq!(skill_level(ctx.st, ctx.u(new_goat), *attack), 5);
        }
        ctx.st.combat.set_player_skill(OWNER, 374, 4);
        ctx.recalc_pet_limits(OWNER);
        assert_eq!(ctx.st.combat.summon.pets[&OWNER][ty].pets, [ctx.u(new_goat).guid]);
        ctx.u(new_goat).guid
    });
    let mut client = placed_archer();
    client.class = 7;
    client.connection_state = crate::egress::frame::STATE_IN_GAME;
    let mut game = Game { clients: vec![client], ..Default::default() };
    area.sync_warlock_states(&mut game, &[crate::egress::frame::STATE_JOINING]).unwrap();
    let event = d2_gs::d2r::Event::decode(&game.clients[0].queue.chain().concat()).unwrap();
    assert_eq!(event, d2_gs::d2r::Event::WarlockState(d2_gs::d2r::WarlockState {
        owner_id: ARCHER_GUID,
        minions: vec![d2_gs::d2r::WarlockMinion { unit_id: remaining, class_id: 742, skill_id: 373, skill_level: 5, bound: false }],
    }));
}

fn check_successes(area: &mut Area, expected_events: &[(u16, u32)]) {
    let mut client = placed_archer();
    client.connection_state = crate::egress::frame::STATE_IN_GAME;
    let owner_id = client.guid;
    let mut game = Game { clients: vec![client], ..Default::default() };
    area.st.combat.warlock.flush_successes(&mut game);
    let expected: Vec<u8> = expected_events.iter().enumerate().flat_map(|(index, &(skill_id, target_id))| {
        d2_gs::d2r::Event::WarlockSkillSuccess { owner_id, skill_id, serial: index as u32 + 1, target_id }.encode().unwrap()
    }).collect();
    assert_eq!(game.clients[0].queue.chain().concat(), expected);
}

fn commands(mut area: Area) {
    let goat_guid = area.with_ctx(|ctx| {
        let mana = ctx.u(OWNER).stat(cstat::MANA);
        assert!(!cast(ctx, 380, None));
        assert!(!cast(ctx, 381, Some(ENEMY)));
        assert_eq!(ctx.u(OWNER).stat(cstat::MANA), mana);
        let goat = summon(ctx, 373, 103);
        let goat_guid = ctx.u(goat).guid;
        assert!(!cast(ctx, 381, Some(ENEMY)));
        assert!(!cast(ctx, 379, Some(ENEMY)));
        assert!(!cast(ctx, 375, Some(goat)));
        for state in [STATE_STUNNED, skill_sor::STATE_FREEZE, 11] {
            ctx.set_state(goat, state, true);
        }
        assert!(cast(ctx, 375, Some(ENEMY)));
        assert!(ctx.u(ENEMY).state(212));
        assert!(ctx.st.teleported.contains(&goat));
        assert!(![STATE_STUNNED, skill_sor::STATE_FREEZE, 11].into_iter().any(|s| ctx.u(goat).state(s)));
        ctx.um(ENEMY).set(stat::HITPOINTS, 500 << 8);
        let max = ctx.u(goat).stat(stat::MAXHP);
        assert!(cast(ctx, 380, None));
        assert_eq!(ctx.u(goat).stat(stat::HITPOINTS), max - apply_percent(max, 15, 100));
        assert!(ctx.u(ENEMY).stat(stat::HITPOINTS) < 500 << 8);
        // Below the life-cost threshold, Blood Boil neither detonates nor emits a success event.
        ctx.um(goat).set(stat::HITPOINTS, 256);
        assert!(!cast(ctx, 380, None));
        assert_eq!(ctx.u(goat).stat(stat::HITPOINTS), 256);
        ctx.um(goat).set(stat::HITPOINTS, max - apply_percent(max, 15, 100));
        ctx.kill_monster_by(ENEMY, Some(OWNER), false);
        ctx.um(ENEMY).mode = mode::DEAD;
        assert!(cast(ctx, 379, Some(ENEMY)));
        assert!(ctx.u(goat).state(211));
        assert_eq!(ctx.u(goat).stat(stat::HITPOINTS), max);
        assert!(!cast(ctx, 379, Some(ENEMY)));
        goat_guid
    });
    check_successes(&mut area, &[(380, goat_guid), (379, ZOMBIE_GUID)]);
}

fn consume_refresh(mut area: Area) {
    let mut targets = Vec::new();
    area.with_ctx(|ctx| {
        let base = ctx.u(OWNER).stat(stat::MAXHP);
        let mut previous = None;
        for (skill, expected) in [(373, [(25, 21), (136, 6)]), (376, [(329, 10), (333, 5)]), (377, [(357, 10), (358, 5)])] {
            let pet = summon(ctx, skill, 103);
            ctx.st.rules.native_d2r = false;
            ctx.um(OWNER).target = Some(pet);
            assert!(!ctx.dispatch_srvdofunc(OWNER, 381, 1, 159));
            ctx.st.rules.native_d2r = true;
            targets.push(ctx.u(pet).guid);
            assert!(cast(ctx, 381, Some(pet)));
            assert!(ctx.mode_zero_death(pet));
            assert!(!cast(ctx, 381, Some(pet)));
            let states = &ctx.u(OWNER).states;
            let list = &states.lists[states.by_state(208).unwrap()];
            assert_eq!(ctx.u(OWNER).stat(stat::MAXHP), base + apply_percent(base, 5, 100));
            assert_eq!(list.timeout, ctx.now() as i32 + 1000);
            let crushing = ctx.st.combat.sorc.unit_events.get(&OWNER)
                .is_some_and(|events| events.iter().any(|e| e.func == 16 && e.skill == 136 << 16));
            assert_eq!(crushing, skill == 373);
            if let Some(stat) = previous {
                assert_eq!(list.base(stat), 0);
            }
            for (id, value) in expected {
                assert_eq!(list.base(id), value, "summon skill {skill}, stat {id}");
            }
            previous = Some(expected[0].0);
        }
        let boosted = ctx.u(OWNER).stat(stat::MAXHP);
        ctx.um(OWNER).set(stat::HITPOINTS, boosted);
        let index = ctx.u(OWNER).states.by_state(208).unwrap();
        ctx.remove_stat_list(OWNER, index);
        assert_eq!(ctx.u(OWNER).stat(stat::HITPOINTS), base);
        assert_eq!(ctx.u(OWNER).stat(stat::MAXHP), base);

        let pet = summon(ctx, 373, 105);
        ctx.um(OWNER).target = Some(pet);
        assert!(ctx.srv_start_skill(OWNER, 381));
        ctx.remove_pet_by_guid(OWNER, ctx.u(pet).guid, true);
        assert!(!ctx.dispatch_srvdofunc(OWNER, 381, 1, 159));
        assert!(!ctx.u(OWNER).state(208));
    });
    let expected: Vec<_> = targets.into_iter().map(|guid| (381, guid)).collect();
    check_successes(&mut area, &expected);
}

#[test]
#[ignore = "requires a native installation via D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_warlock_demons() {
    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
    for root in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&root).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        generic_pet_attacks(&combat);
        goatman_attacks(&combat);
        defiler_windup(fixture(&combat));
        defiler_links(fixture(&combat));
        generic_pet_orders(&combat);
        generic_pet_mark(fixture(&combat));
        mastery_and_replacement(fixture(&combat));
        blood_oath_tests::installed_transfer(fixture(&combat));
        commands(fixture(&combat));
        consume_refresh(fixture(&combat));
    }
}
