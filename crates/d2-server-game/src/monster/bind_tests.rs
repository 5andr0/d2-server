//! Bind uses the same unit throughout windup, channel and pet ownership.

use super::*;
use skill_bind::BIND;
use crate::monster::live::combat::summon::{montype, uflag};

fn fallen(ctx: &mut Ctx<'_>, x: i32) -> UnitId {
    let target = ctx.spawn_monster_at_room_pos(OWNER, 0, (x, 100), 20, mode::NEUTRAL, 0, 0).unwrap();
    ctx.um(target).set(stat::MAXHP, 100 << 8);
    ctx.um(target).set(stat::HITPOINTS, 50 << 8);
    target
}

// Independent formula and pet cases start a fresh channel and release at
// the first eligible counter. The timer-driven case below exercises playback.
fn prepare_release(ctx: &mut Ctx<'_>, target: UnitId) {
    if let Some(index) = ctx.u(OWNER).states.by_state(216) {
        ctx.remove_stat_list(OWNER, index);
    }
    ctx.um(OWNER).target = Some(target);
    for _ in 0..12 {
        assert!(ctx.srv_start_skill(OWNER, BIND));
    }
}

fn release(ctx: &mut Ctx<'_>, target: UnitId) {
    prepare_release(ctx, target);
    let level = skill_level(ctx.st, ctx.u(OWNER), BIND);
    assert!(ctx.dispatch_srvdofunc(OWNER, BIND, level, 158));
}

fn eligibility(mut area: Area) {
    area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 1);
        assert!(!cast(ctx, BIND, None));
        assert!(!cast(ctx, BIND, Some(OWNER)));
        assert!(!cast(ctx, BIND, Some(ENEMY)));
        let enemy = fallen(ctx, 105);
        ctx.um(OWNER).target = Some(enemy);
        ctx.um(OWNER).set(cstat::MANA, 8 << 8);
        assert!(!ctx.srv_start_skill(OWNER, BIND));
        ctx.um(OWNER).set(cstat::MANA, 500 << 8);
        for flag in [0x200, 0x400] {
            ctx.set_monster_data_flags(enemy, flag, true);
            assert!(!ctx.srv_start_skill(OWNER, BIND));
            ctx.set_monster_data_flags(enemy, flag, false);
        }
        ctx.um(OWNER).set(cstat::ITEM_ALLSKILLS, 5);
        for (flag, rank) in [(montype::CHAMPION, 10), (montype::UNIQUE, 15), (montype::MINION, 15)] {
            ctx.set_monster_data_flags(enemy, flag, true);
            ctx.st.combat.set_player_skill(OWNER, BIND, rank - 1);
            assert!(!ctx.srv_start_skill(OWNER, BIND));
            ctx.st.combat.set_player_skill(OWNER, BIND, rank);
            assert!(ctx.srv_start_skill(OWNER, BIND));
            ctx.set_monster_data_flags(enemy, flag, false);
        }
        ctx.um(OWNER).set(cstat::ITEM_ALLSKILLS, 0);
        ctx.st.combat.set_player_skill(OWNER, BIND, 20);
        ctx.set_monster_data_flags(enemy, montype::SUPERUNIQUE | montype::UNIQUE, true);
        assert!(!ctx.srv_start_skill(OWNER, BIND));
        // Class 20 is a Fallen. Superunique 20 is the Smith, a different species.
        ctx.st.combat.monskill.boss_no.insert(enemy, 20);
        assert!(!ctx.srv_start_skill(OWNER, BIND));
        ctx.st.combat.monskill.boss_no.insert(enemy, 3);
        ctx.st.combat.set_player_skill(OWNER, BIND, 19);
        assert!(!ctx.srv_start_skill(OWNER, BIND));
        ctx.st.combat.set_player_skill(OWNER, BIND, 20);
        ctx.um(OWNER).seed = Seed::from_words(0, 1);
        ctx.um(enemy).set(stat::HITPOINTS, 65 << 8);
        release(ctx, enemy);
        assert_eq!(ctx.ai_owner(enemy), None);
        assert_eq!(ctx.u(OWNER).seed.words(), (0, 1));
        ctx.um(enemy).set(stat::HITPOINTS, 64 << 8);
        release(ctx, enemy);
        assert_eq!(ctx.st.combat.monskill.boss_no[&enemy], 3);
        assert_eq!(ctx.ai_owner(enemy), Some(OWNER));
        for id in [5, 6, 27, 30] {
            assert!(ctx.st.combat.summon.umods[&enemy].contains(&id));
        }
        // Rakanishu overrides the ordinary Fallen's fire resistance.
        assert!(cast(ctx, 381, Some(enemy)));
        let states = &ctx.u(OWNER).states;
        let list = &states.lists[states.by_state(208).unwrap()];
        assert_eq!((list.base(39), list.base(41), list.base(42)), (0, 21, 2));
    });
}

fn consume_bound(mut area: Area) {
    area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 1);
        let target = fallen(ctx, 103);
        assert!(!cast(ctx, 381, Some(target)));
        ctx.um(OWNER).seed = Seed::from_words(0, 1);
        release(ctx, target);
        ctx.um(OWNER).target = Some(target);
        assert!(ctx.srv_start_skill(OWNER, 381));
        ctx.assign_minion_owner(target, None, false, false);
        assert!(!ctx.dispatch_srvdofunc(OWNER, 381, 1, 159));
        assert!(!ctx.srv_start_skill(OWNER, 381));
        assert!(!ctx.u(OWNER).state(208));
        assert!(!ctx.mode_zero_death(target));
        ctx.assign_minion_owner(target, Some(OWNER), false, false);
        assert!(cast(ctx, 381, Some(target)));
        assert!(ctx.mode_zero_death(target));
        let ty = ctx.skill_row(BIND).pettype as usize;
        assert!(ctx.st.combat.summon.pets[&OWNER][ty].pets.is_empty());
        let states = &ctx.u(OWNER).states;
        assert_eq!(states.lists[states.by_state(208).unwrap()].base(39), 6);
        assert!(!cast(ctx, 381, Some(target)));
    });
}

fn replacement(mut area: Area) {
    area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 1);
        let first = fallen(ctx, 103);
        let second = fallen(ctx, 106);
        let ty = ctx.skill_row(BIND).pettype as usize;
        ctx.um(OWNER).seed = Seed::from_words(0, 1);
        ctx.um(first).set(stat::MONSTER_PLAYERCOUNT, 3);
        ctx.um(first).set(stat::MAXHP, 30000 << 8);
        ctx.um(first).target = Some(OWNER);
        let guid = ctx.u(first).guid;
        release(ctx, first);
        assert_eq!(ctx.u(first).stat(stat::MAXHP), 13200 << 8);
        assert_eq!(ctx.u(first).stat(stat::HITPOINTS), 13200 << 8);
        assert_eq!(ctx.u(first).target, None);
        assert_eq!(ctx.ai_owner(first), Some(OWNER));
        assert_eq!(ctx.st.combat.summon.stored_owner[&first], OWNER);
        assert!(ctx.u(first).state(207));
        assert!(!ctx.can_attack_target(OWNER, first));
        assert!(ctx.can_attack_target(first, second));
        for flag in [uflag::NOXP, uflag::NOTC, uflag::ISREVIVE] {
            assert!(ctx.st.combat.summon.has_flag(first, flag));
        }
        assert!(!cast(ctx, BIND, Some(first)));
        ctx.um(OWNER).seed = Seed::from_words(0, 99);
        release(ctx, second);
        assert_eq!(ctx.ai_owner(second), None);
        assert_eq!(ctx.st.combat.summon.pets[&OWNER][ty].pets, [guid]);
        assert!(!ctx.mode_zero_death(first));
        ctx.um(OWNER).seed = Seed::from_words(0, 1);
        release(ctx, second);
        assert!(ctx.mode_zero_death(first));
        ctx.recalc_pet_limits(OWNER);
        assert_eq!(ctx.st.combat.summon.pets[&OWNER][ty].pets, [ctx.u(second).guid]);
    });
}

fn release_threshold(mut area: Area) {
    area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 1);
        let enemy = fallen(ctx, 105);
        ctx.um(OWNER).target = Some(enemy);
        // Rank one contributes 19, Death Mark adds one and 2% missing life adds zero.
        for roll in [21, 20] {
            ctx.um(OWNER).seed = Seed::from_words(0, roll);
            ctx.um(enemy).set(stat::HITPOINTS, 99 << 8);
            prepare_release(ctx, enemy);
            assert_eq!(ctx.u(OWNER).seed.words(), (0, roll));
            ctx.um(enemy).set(stat::HITPOINTS, 98 << 8);
            assert!(ctx.dispatch_srvdofunc(OWNER, BIND, 1, 158));
            assert!(ctx.st.combat.do_done.contains(&OWNER));
            assert_eq!(ctx.ai_owner(enemy), (roll == 20).then_some(OWNER));
            if roll == 21 {
                assert_eq!(ctx.u(OWNER).seed.words(), (21, 0));
            }
        }
    });
}

fn channel_link(mut area: Area) {
    area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 1);
        let enemy = fallen(ctx, 105);
        ctx.um(OWNER).target = Some(enemy);
        assert!(ctx.srv_start_skill(OWNER, BIND));
        let maker = ctx.st.combat.missile_counter;
        let flight = &ctx.st.combat.flights[&maker];
        assert_eq!((flight.missile, flight.remaining, flight.target), (723, 1, Some(enemy)));
        assert_eq!(cell(flight.fixed), (105, 100));
        assert!(missile_assignment(ctx.st, flight).is_none());

        ctx.um(OWNER).target = Some(ENEMY);
        ctx.missile_step(maker);
        assert!(!ctx.st.combat.flights.contains_key(&maker));
        let link = ctx.st.combat.missile_counter;
        let flight = &ctx.st.combat.flights[&link];
        assert_eq!((flight.missile, flight.remaining, flight.target), (724, 100, Some(enemy)));
        assert_eq!((flight.owner, flight.skill, flight.level, flight.target_xy.0), (OWNER, BIND, 1, 40));
        assert!(missile_assignment(ctx.st, flight).is_none());
        ctx.um(enemy).pos = (106, 100);
        ctx.missile_step(link);
        assert_eq!(cell(ctx.st.combat.flights[&link].fixed), (106, 100));
        assert_eq!(ctx.u(enemy).stat(stat::HITPOINTS), 50 << 8);
        assert_eq!(ctx.ai_owner(enemy), None);
        ctx.um(enemy).set(stat::HITPOINTS, 0);
        ctx.missile_step(link);
        assert_eq!(ctx.st.combat.flights[&link].remaining, 98);
        for _ in 0..98 {
            ctx.missile_step(link);
        }
        assert!(!ctx.st.combat.flights.contains_key(&link));
    });
}

fn advance_to(area: &mut Area, frame: i32) {
    assert!(frame > area.st.frame as i32);
    while (area.st.frame as i32) < frame {
        area.st.frame += 1;
        area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    }
}

fn channel(mut area: Area) {
    let (enemy, mana, cost) = area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 1);
        let enemy = fallen(ctx, 105);
        ctx.um(OWNER).seed = Seed::from_words(0, 1);
        (enemy, ctx.u(OWNER).stat(cstat::MANA), skills::mana_cost(&ctx.skill_row(BIND), 1))
    });
    for tick in 1..=12 {
        area.with_ctx(|ctx| {
            assert_eq!(ctx.ai_owner(enemy), None);
            assert_eq!(ctx.u(OWNER).seed.words(), (0, 1));
            ctx.start_skill_hand(OWNER, Some(enemy), false, BIND, &Arms::default());
            let states = &ctx.u(OWNER).states;
            let list = &states.lists[states.by_state(216).unwrap()];
            assert_eq!(list.base(363), tick);
            assert_eq!(list.timeout, ctx.now() as i32 + if tick == 1 { 20 } else { 7 });
            assert_eq!(ctx.u(OWNER).stat(cstat::MANA), mana - tick * cost);
        });
        let marker = area.timers.pending_frame(TimerFamily::Player, &OWNER, EVENT_MODE_CHANGE);
        advance_to(&mut area, marker);
        assert_eq!(area.st.units[0].stat(cstat::MANA), mana - tick * cost);
        assert!(area.st.combat.do_done.contains(&OWNER));
        assert!(!area.st.combat.skill_params.contains_key(&OWNER));
    }
    area.with_ctx(|ctx| assert_eq!(ctx.ai_owner(enemy), Some(OWNER)));
}

fn release_without_renewal(mut area: Area) {
    let enemy = area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 1);
        let enemy = fallen(ctx, 105);
        ctx.um(OWNER).seed = Seed::from_words(0, 1);
        ctx.start_skill_hand(OWNER, Some(enemy), false, BIND, &Arms::default());
        enemy
    });
    let mana = area.st.units[0].stat(cstat::MANA);
    let end = area.st.frame as i32 + 20;
    advance_to(&mut area, end);
    area.with_ctx(|ctx| {
        assert_eq!(ctx.ai_owner(enemy), None);
        assert_eq!(ctx.u(OWNER).seed.words(), (0, 1));
        assert_eq!(ctx.u(OWNER).stat(cstat::MANA), mana);
        assert!(!ctx.u(OWNER).state(216));
        assert!(ctx.u(OWNER).states.by_state(216).is_none());
    });
}

fn renew_before_marker(mut area: Area) {
    area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 1);
        let enemy = fallen(ctx, 105);
        let mana = ctx.u(OWNER).stat(cstat::MANA);
        let cost = skills::mana_cost(&ctx.skill_row(BIND), 1);
        ctx.start_skill_hand(OWNER, Some(enemy), false, BIND, &Arms::default());
        let maker = ctx.st.combat.missile_counter;
        ctx.start_skill_hand(OWNER, Some(enemy), false, BIND, &Arms::default());
        assert_eq!(ctx.st.combat.missile_counter, maker);
        assert_eq!(ctx.u(OWNER).stat(cstat::MANA), mana - 2 * cost);
        assert_eq!(ctx.st.combat.skill_params[&OWNER][1], 2);
    });
    let marker = area.timers.pending_frame(TimerFamily::Player, &OWNER, EVENT_MODE_CHANGE);
    let expiry = area.st.frame as i32 + 7;
    assert!(marker < expiry);
    advance_to(&mut area, marker);
    assert!(area.st.combat.do_done.contains(&OWNER));
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &OWNER, EVENT_MODE_CHANGE), 0);
    advance_to(&mut area, expiry);
    assert!(area.st.units[0].states.by_state(216).is_none());
}

fn interrupted(mut area: Area) {
    area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 1);
        let first = fallen(ctx, 103);
        let other = fallen(ctx, 106);
        ctx.um(OWNER).target = Some(first);
        ctx.um(OWNER).seed = Seed::from_words(0, 1);
        assert!(ctx.srv_start_skill(OWNER, BIND));
        assert!(!ctx.dispatch_srvdofunc(OWNER, BIND, 1, 109));
        assert!(ctx.st.combat.skill_params.contains_key(&OWNER));
        ctx.um(OWNER).target = None;
        assert!(!ctx.dispatch_srvdofunc(OWNER, BIND, 1, 158));
        assert!(ctx.st.combat.do_done.contains(&OWNER));
        assert!(!ctx.st.combat.skill_params.contains_key(&OWNER));
        ctx.um(OWNER).target = Some(first);
        assert!(ctx.srv_start_skill(OWNER, BIND));
        ctx.um(OWNER).target = Some(other);
        assert!(!ctx.dispatch_srvdofunc(OWNER, BIND, 1, 158));
        let mana = ctx.u(OWNER).stat(cstat::MANA);
        assert!(!ctx.srv_start_skill(OWNER, BIND));
        assert_eq!(ctx.u(OWNER).stat(cstat::MANA), mana);
        assert!(!ctx.u(OWNER).state(216));
        let index = ctx.u(OWNER).states.by_state(216).unwrap();
        ctx.remove_stat_list(OWNER, index);
        assert!(ctx.srv_start_skill(OWNER, BIND));
        ctx.st.rules.native_d2r = false;
        assert!(!ctx.dispatch_srvdofunc(OWNER, BIND, 1, 158));
        ctx.st.rules.native_d2r = true;
        ctx.um(other).set(stat::HITPOINTS, 0);
        assert!(ctx.dispatch_srvdofunc(OWNER, BIND, 1, 158));
        assert!(ctx.st.combat.do_done.contains(&OWNER));
        assert!(!ctx.st.combat.skill_params.contains_key(&OWNER));
        assert_eq!(ctx.u(OWNER).seed.words(), (0, 1));
        assert_eq!(ctx.ai_owner(first), None);
        assert_eq!(ctx.ai_owner(other), None);
    });
}

fn bound_demon_save_and_respawn_round_trip(combat: &CombatRules, superuniques: &[u8]) {
    use crate::monster::live::combat::bound_demon::{DEMON_TYPE_STANDARD, DEMON_TYPE_SUPER_UNIQUE};

    let mut area = fixture(combat);
    area.set_super_uniques(superuniques);
    let (pet, max_hp, partial_hp) = area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 16);
        let enemy = fallen(ctx, 105);
        ctx.set_monster_data_flags(enemy, montype::UNIQUE, true);
        ctx.st.combat.monskill.name_seed.insert(enemy, 0x4242);
        ctx.um(OWNER).seed = Seed::from_words(0, 1);
        release(ctx, enemy);
        assert_eq!(ctx.ai_owner(enemy), Some(OWNER));
        let max = ctx.u(enemy).stat(stat::MAXHP);
        let partial = (max / 2).max(256);
        ctx.um(enemy).set(stat::HITPOINTS, partial);
        (enemy, max, partial)
    });
    let saved = area.bound_demon_save_data(0).expect("standard bound demon captured");
    assert_eq!((saved.demon_type, saved.class_id, saved.name_seed), (DEMON_TYPE_STANDARD, 20, 0x4242));
    assert_eq!(saved.mon_flags & montype::UNIQUE, montype::UNIQUE);
    assert_eq!(saved.stat(stat::HITPOINTS as u16), Some(partial_hp));
    assert_eq!(saved.stat(stat::MAXHP as u16), Some(max_hp));
    assert_eq!(saved.stat(aura::MODIFIERLIST_LEVEL as u16), None);

    let mut rejoined = fixture(combat);
    rejoined.st.combat.set_player_skill(OWNER, BIND, 16);
    rejoined.set_super_uniques(superuniques);
    let restored = rejoined.respawn_bound_demon(0, &saved, 9001, (7, 8), (103, 100), 0).expect("standard demon respawned");
    assert_eq!(rejoined.st.units[restored as usize].class_id, 20);
    assert_eq!(rejoined.st.units[restored as usize].stat(stat::MAXHP), max_hp);
    assert_eq!(rejoined.st.units[restored as usize].stat(stat::HITPOINTS), max_hp);
    assert_eq!(rejoined.st.combat.monskill.name_seed.get(&restored).copied(), Some(0x4242));
    assert_eq!(rejoined.st.combat.warlock.minion_level(9001), Some(16));
    let mut healed = saved;
    healed.stats.iter_mut().find(|r| r.0 == stat::HITPOINTS as u16).unwrap().2 = max_hp as u32;
    assert_eq!(rejoined.bound_demon_save_data(0), Some(healed));

    // Consuming clears the saved bound demon cleanly.
    rejoined.with_ctx(|ctx| assert!(cast(ctx, 381, Some(restored))));
    assert_eq!(rejoined.bound_demon_save_data(0), None);
    let _ = pet;

    // SuperUnique Rakanishu (boss_no = 3) also round-trips cleanly.
    let mut su_area = fixture(combat);
    su_area.set_super_uniques(superuniques);
    su_area.with_ctx(|ctx| {
        ctx.st.combat.set_player_skill(OWNER, BIND, 20);
        let boss = fallen(ctx, 105);
        ctx.set_monster_data_flags(boss, montype::SUPERUNIQUE | montype::UNIQUE, true);
        ctx.st.combat.monskill.boss_no.insert(boss, 3);
        ctx.st.combat.monskill.name_seed.insert(boss, 0xD089);
        ctx.um(OWNER).seed = Seed::from_words(0, 1);
        ctx.um(boss).set(stat::HITPOINTS, 60 << 8);
        release(ctx, boss);
        assert_eq!(ctx.ai_owner(boss), Some(OWNER));
    });
    let su_saved = su_area.bound_demon_save_data(0).expect("superunique bound demon captured");
    assert_eq!((su_saved.demon_type, su_saved.class_id), (DEMON_TYPE_SUPER_UNIQUE, 3));
    let mut su_rejoined = fixture(combat);
    su_rejoined.st.combat.set_player_skill(OWNER, BIND, 20);
    su_rejoined.set_super_uniques(superuniques);
    let su_restored = su_rejoined.respawn_bound_demon(0, &su_saved, 9002, (9, 10), (103, 100), 0).expect("superunique respawned");
    assert_eq!(su_rejoined.st.combat.monskill.boss_no.get(&su_restored).copied(), Some(3));
    assert_eq!(su_rejoined.st.units[su_restored as usize].class_id, 20);
    assert_eq!(su_rejoined.bound_demon_save_data(0), Some(su_saved));
}

#[test]
#[ignore = "requires a native installation via D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_warlock_bind() {
    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
    for root in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&root).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        let superuniques = crate::preset_resources::read_table(&mut source, r"data\global\excel\superuniques.bin").unwrap().bytes;
        eligibility(fixture(&combat));
        release_threshold(fixture(&combat));
        channel_link(fixture(&combat));
        channel(fixture(&combat));
        release_without_renewal(fixture(&combat));
        renew_before_marker(fixture(&combat));
        interrupted(fixture(&combat));
        replacement(fixture(&combat));
        consume_bound(fixture(&combat));
        bound_demon_save_and_respawn_round_trip(&combat, &superuniques);
    }
}
