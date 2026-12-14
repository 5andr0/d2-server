use super::*;
use crate::monster::ai::{AiParam, TargetKind, is_ported, run_think};
use crate::monster::ai_special::ai_function_from_table;
use crate::monster::defense::stat::MAGICRESIST;
use crate::monster::live::combat::{CombatRules, SkillRow, pmode};
use crate::monster::live_tests::fixture_rules;

const ACTOR: UnitId = 2;

fn fixture(row: i16, gap: i32) -> (Area, AiMonster) {
    let mut rules = fixture_rules();
    rules.native_d2r = true;
    let game = Game { clients: vec![client(0, (100 + gap, 100)), client(1, (100, 110))], ..Default::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (17, 666), room: ROOM, class: None, creation_level: None };
    let mut area = Area::new(rules, &game, &[player_spec(0), player_spec(1)], &[spawn]);
    area.st.frame = 100;
    area.st.colossal.living = vec![ACTOR, 3, 4];
    area.st.combat.rules = Some(CombatRules { skills: vec![SkillRow::default(); 9].into(), ..Default::default() });
    area.st.combat.monskill.order.insert(ACTOR, (1..=8).collect());
    let unit = &mut area.st.units[ACTOR as usize];
    unit.set(stat::MAXHP, 100 << 8);
    unit.set(stat::HITPOINTS, 100 << 8);
    let mut m = monster_ai(&mut area, ACTOR).clone();
    m.id = ai_id(ACTOR);
    m.mode = mode::NEUTRAL;
    m.stats.ai = row;
    m.class_id = 745 + i32::from(row - 149);
    m.stats.skills = [-1; 8];
    m.stats.sk_mode = [mode::CAST as u8; 8];
    m.stats.aip = [[0; 3]; 8];
    m.stats.aip[0][2] = 15;
    m.stats.aip[5] = [1, 4, 5];
    m.stats.aip[6] = [66, 33, 75];
    m.stats.aip[7] = [25, 50, 150];
    (area, m)
}

fn decide(area: &mut Area, m: &mut AiMonster) {
    let p = AiParam { target: Some(ai_id(1)), ..Default::default() };
    with_view(area, ACTOR, |h| {
        let row = ai_function_from_table(h, m, 0);
        assert!(run_think(h, m, &p, row.main));
    });
}

#[test]
fn six_rows_are_native_only_and_keep_special_overrides() {
    let (mut area, mut m) = fixture(149, 8);
    for (i, name) in [
        "ThinkColossalWhirlwind", "ThinkColossalThrow", "ThinkColossalLeap",
        "ThinkColBarbWhirl", "ThinkColBarbThrow", "ThinkColBarbFrenzy",
    ].into_iter().enumerate() {
        m.stats.ai = 149 + i as i16;
        with_view(&mut area, ACTOR, |h| {
            h.ctx.st.rules.native_d2r = false;
            assert_eq!(ai_function_from_table(h, &m, 0).main, "ThinkNone");
            h.ctx.st.rules.native_d2r = true;
            let row = ai_function_from_table(h, &m, 0);
            assert_eq!((row.kind, row.main, row.secondary), (TargetKind::Advanced, name, ""));
            assert!(is_ported(row.main));
            assert_eq!(ai_function_from_table(h, &m, 1).main, "ThinkIdle");
        });
    }
}

#[test]
fn escalation_survives_healing_and_defeats_follow_the_living_list() {
    let (mut area, mut m) = fixture(149, 8);
    for (hp, alive, escalation) in [(67, 3, 0), (66, 3, 1), (100, 2, 1), (33, 2, 2), (100, 1, 2)] {
        area.st.colossal.living.truncate(alive);
        area.st.units[ACTOR as usize].set(stat::HITPOINTS, hp << 8);
        decide(&mut area, &mut m);
        let unit = &area.st.units[ACTOR as usize];
        assert_eq!((unit.stat(210), unit.stat(211)), (escalation, 3 - alive as i32));
    }
}

#[test]
fn survivor_retries_failed_nest_and_only_reserves_the_remaining_capacity() {
    let (mut area, mut m) = fixture(150, 8);
    area.st.colossal.living.truncate(1);
    area.st.colossal.survivor = true;
    area.st.colossal.summoned[1] = 2;
    area.st.colossal.pending[1] = 1;
    m.stats.skills[1] = 2;
    m.stats.sk_mode[1] = u8::MAX;
    decide(&mut area, &mut m);
    assert!(area.st.colossal.survivor);
    assert_eq!(area.st.colossal.pending, [0, 1, 0]);
    m.stats.sk_mode[1] = mode::SEQUENCE as u8;
    decide(&mut area, &mut m);
    assert!(!area.st.colossal.survivor);
    assert_eq!(area.st.colossal.pending, [0, 3, 0]);
    assert_eq!(area.st.colossal.summoned, [0, 2, 0]);
    assert_eq!(area.st.combat.current_skill[&ACTOR], 2);
}

#[test]
fn timed_nest_checks_the_hut_exit_and_does_not_spend_the_spawn_budget() {
    let (mut area, mut m) = fixture(149, 8);
    let mut hut = fixture_rules();
    hut.class.id = 528;
    hut.ai.base_id = 528;
    area.st.classes.push(hut);
    m.stats.skills[1] = 2;
    m.stats.sk_mode[1] = mode::SEQUENCE as u8;
    m.ai.arg0 = 100;
    *area.st.map.cell_at_mut(103, 104).unwrap() |= 1;
    decide(&mut area, &mut m);
    assert_eq!(m.ai.arg0, 0);
    assert_eq!(area.st.colossal.pending[0], 0);
    assert_eq!(calls_of(&area, B::CheckCollisionBlockAllWidth), [vec![ROOM as i32, 102, 104, 2, 0x3C01]]);
    *area.st.map.cell_at_mut(103, 104).unwrap() &= !1;
    m.ai.arg0 = 100;
    decide(&mut area, &mut m);
    assert_eq!(area.st.colossal.pending[0], 1);
    assert_eq!(area.st.colossal.summoned[0], 0);
    assert_eq!(area.st.combat.current_skill[&ACTOR], 2);
}

#[test]
fn capped_survivor_idles_without_a_draw_or_a_spawn() {
    let (mut area, mut m) = fixture(151, 2);
    area.st.colossal.living.truncate(1);
    area.st.colossal.survivor = true;
    area.st.colossal.summoned[2] = 5;
    m.stats.skills[1] = 2;
    let seed = m.seed.clone();
    decide(&mut area, &mut m);
    assert_eq!(m.seed, seed);
    assert_eq!(area.st.colossal.pending[2], 0);
    assert!(!area.st.colossal.survivor);
    assert_eq!(area.st.units[ACTOR as usize].stat(210), 2);
}

#[test]
fn talic_heals_before_pierce_then_enchants_the_tick_target() {
    let (mut area, mut m) = fixture(149, 8);
    area.st.colossal.living.truncate(2);
    m.stats.skills[3..6].copy_from_slice(&[4, 5, 6]);
    m.stats.sk_mode[4] = u8::MAX;
    decide(&mut area, &mut m);
    assert_eq!(area.st.colossal.heal, [0; 3]);
    area.st.ai.calls.clear();
    m.stats.sk_mode[4] = mode::CAST as u8;
    decide(&mut area, &mut m);
    assert_eq!(area.st.colossal.heal, [1, 0, 0]);
    assert_eq!(area.st.combat.current_skill[&ACTOR], 5);
    assert!(calls_of(&area, B::ServerSelectSkill).is_empty());
    decide(&mut area, &mut m);
    assert_eq!(area.st.combat.right_skill[&ACTOR], 6);
    assert_eq!(area.st.combat.current_skill[&ACTOR], 4);
    assert_eq!(area.st.units[ACTOR as usize].target, Some(1));
}

#[test]
fn korlic_arms_blizzard_before_nest_and_bashes_from_nightmare_column() {
    let (mut area, mut m) = fixture(151, 2);
    area.st.units[ACTOR as usize].set(210, 2);
    m.stats.skills[1] = 2;
    m.stats.skills[3] = 4;
    m.stats.skills[7] = 8;
    m.stats.sk_mode[7] = mode::ATTACK2 as u8;
    m.stats.aip[1] = [0, 100, 0];
    m.stats.aip[3] = [1, 2, 125];
    m.stats.aip[4] = [2, 3, 175];
    let mut seed = m.seed.clone();
    let blizzard = 225 + seed.draw_below(50) as i32;
    let nest = 175 + seed.draw_below(75) as i32;
    decide(&mut area, &mut m);
    assert_eq!((m.ai.arg0, m.ai.arg1), (nest, blizzard));
    assert_eq!(area.st.combat.current_skill[&ACTOR], 8);
    assert_eq!(area.st.units[ACTOR as usize].target, Some(0));
    area.st.frame = blizzard as u32;
    decide(&mut area, &mut m);
    assert_eq!((m.ai.arg0, m.ai.arg1), (nest, 0));
    assert_eq!(area.st.combat.current_skill[&ACTOR], 4);
}

#[test]
fn throwers_score_instead_of_using_tick_target_and_choose_their_missile_mode() {
    for (row, escalation, expected) in [(150, 0, mode::ATTACK2), (150, 1, mode::ATTACK1), (153, 0, mode::ATTACK1)] {
        let (mut area, mut m) = fixture(row, 8);
        area.st.units[ACTOR as usize].set(210, escalation);
        m.stats.aip[1][2] = 100;
        decide(&mut area, &mut m);
        let actor = &area.st.units[ACTOR as usize];
        assert_eq!((actor.mode, actor.target), (expected, Some(0)));
        if row == 153 {
            assert!(calls_of(&area, B::StatListSetUnitStat).is_empty());
        }
    }
}

#[test]
fn escalated_whirl_draws_for_volcano_even_at_zero_chance_and_full_spawn_cap() {
    for level in [0, 1] {
        let (mut area, mut m) = fixture(149, 8);
        area.st.units[ACTOR as usize].set(210, level);
        area.st.colossal.summoned[0] = 5;
        m.stats.skills[..2].copy_from_slice(&[1, 2]);
        m.stats.sk_mode[0] = mode::SEQUENCE as u8;
        m.stats.aip[1][2] = 100;
        m.stats.aip[3][2] = 8;
        let mut seed = m.seed.clone();
        seed.draw();
        if level > 0 {
            seed.draw();
        }
        decide(&mut area, &mut m);
        assert_eq!(m.seed, seed);
        assert_eq!(m.ai.arg0, 0);
        assert_eq!(calls_of(&area, B::D2GetSkillCalc).len(), level as usize);
    }
}

#[test]
fn whirlwind_spirit_uses_the_tick_target_and_passes_it_without_touching_summit_progress() {
    let (mut area, mut m) = fixture(152, 8);
    area.st.colossal.survivor = true;
    m.stats.skills[0] = 1;
    m.stats.sk_mode[0] = mode::SEQUENCE as u8;
    m.stats.aip[1][2] = 100;
    m.stats.aip[3][2] = 8;
    decide(&mut area, &mut m);
    let actor = &area.st.units[ACTOR as usize];
    assert_eq!(actor.path.dynamic.as_ref().unwrap().target, [100, 118]);
    assert!(area.st.colossal.survivor);
    assert!(calls_of(&area, B::StatListSetUnitStat).is_empty());
}

#[test]
fn frenzy_spirit_stops_bashing_at_its_lifetime_limit() {
    let (mut area, mut m) = fixture(154, 2);
    m.stats.skills[0..2].copy_from_slice(&[1, 2]);
    m.stats.sk_mode[..2].fill(mode::ATTACK2 as u8);
    m.stats.aip[2][2] = 100;
    m.stats.aip[3][2] = 2;
    decide(&mut area, &mut m);
    decide(&mut area, &mut m);
    assert_eq!(m.ai.arg0, 2);
    assert_eq!(area.st.combat.current_skill[&ACTOR], 2);
    area.st.ai.calls.clear();
    decide(&mut area, &mut m);
    assert_eq!(m.ai.arg0, 2);
    assert!(calls_of(&area, B::GetSkillByIdAndOwner).is_empty());
    m.stats.aip[1][2] = 100;
    decide(&mut area, &mut m);
    assert_eq!(area.st.combat.current_skill[&ACTOR], 1);
}

#[test]
fn blocked_throw_spirit_keeps_the_first_eligible_player_at_the_score_floor() {
    let (mut area, mut m) = fixture(153, 8);
    m.stats.aip[1][2] = 100;
    // Both lines are blocked. The first player's magic resistance penalty takes
    // the raw score below zero, while the second starts at zero.
    area.st.units[0].item_stats.insert(MAGICRESIST << 16, -65);
    *area.map_mut().cell_at_mut(104, 100).unwrap() |= 4;
    *area.map_mut().cell_at_mut(100, 105).unwrap() |= 4;
    with_view(&mut area, ACTOR, |h| {
        assert!(h.collision_blocks(m.id, ai_id(0), 4));
        assert!(h.collision_blocks(m.id, ai_id(1), 4));
    });
    decide(&mut area, &mut m);
    assert_eq!(area.st.units[ACTOR as usize].target, Some(0));
}

#[test]
fn score_floor_excludes_dead_players_and_low_threat_summons() {
    let (mut area, mut m) = fixture(153, 8);
    area.st.rules.ai.threat = 1;
    let pet = SpawnSpec { guid: 33, x: 108, y: 104, seed: ROOM_SEED, room: ROOM, class: None, creation_level: None };
    area.add_spawns(&Game::default(), &[pet], 2);
    area.st.combat.summon.player_nodes.entry(0).or_default().push(3);
    area.st.units[0].mode = pmode::DEATH;
    area.st.units[1].mode = pmode::DEAD;
    m.stats.aip[1][2] = 100;
    decide(&mut area, &mut m);
    assert!(calls_of(&area, B::GetCollisionDistance).is_empty());
    assert_eq!(area.st.units[ACTOR as usize].target, None);
}

fn placed_ancients(combat: &CombatRules, center: i32) -> Area {
    let hell = LiveGame { difficulty: 2, ..EXPANSION };
    let classes = combat.summon.classes.as_ref().unwrap();
    let mut clients = vec![client(0, (112, 100)), client(1, (100, 108))];
    for player in &mut clients {
        player.level = 90;
        player.room = Some(0);
        player.act = Some(4);
    }
    let game = Game { clients, ..Default::default() };
    let mut area = Area::new(classes.rules(745, hell).unwrap(), &game, &[player_spec(0), player_spec(1)], &[]);
    area.st.combat.rules = Some(combat.clone());
    area.map_mut().room_acts = vec![4];
    area.set_rooms([(0, LiveRoom {
        rect: RECT, near: vec![0], seed: Seed::initial_default(), town: false, los_draw: false, level: 137, populated: true,
    })]);
    let (table, rows) = classes.spawn_tables().unwrap();
    area.set_monstats(table, rows);
    let spawns = [745, 746, 747].map(|class| {
        assert!(area.with_ctx(|ctx| ctx.ensure_class(class)));
        let (x, y) = if class == center { (100, 100) } else { (88, 88 + (class - 745) * 12) };
        SpawnSpec { guid: class as u32, x, y, seed: ROOM_SEED, room: 0, class: Some(class), creation_level: None }
    });
    area.add_spawns(&game, &spawns, 2);
    assert_eq!(area.st.colossal.living, [2, 3, 4]);
    // Let the ordinary close-player alert run before the first class decision.
    area.st.frame = 100;
    let actor = (center - 745) as UnitId + 2;
    think(&mut area, actor);
    assert!(thinks(&area, actor).is_empty());
    assert!(monster_ai(&mut area, actor).ai.has(0x10));
    area.st.frame += 20;
    area
}

fn madawc_throw(combat: &CombatRules, blocked: bool) {
    let mut area = placed_ancients(combat, 746);
    let madawc = 3;
    area.with_ctx(|ctx| {
        ctx.set_state(madawc, 222, true);
        ctx.set_state(madawc, 26, true);
    });
    if blocked {
        area.st.units[1].mode = pmode::DEAD;
        area.st.units[0].item_stats.insert(MAGICRESIST << 16, -65);
        for y in 96..=104 {
            *area.map_mut().cell_at_mut(106, y).unwrap() |= 4;
        }
    } else {
        // The farther player wins the score over the nearer tick target.
        area.st.units[0].set(stat::HITPOINTS, 100 << 8);
    }
    assert_eq!(with_view(&mut area, madawc, |v| v.can_hit_target(ai_id(madawc), ai_id(0))), !blocked);
    // The timer draws 4 and the throw rolls 44 against the installed chance of 50.
    area.st.units[madawc as usize].seed = Seed::from_words(0, 4);
    think(&mut area, madawc);
    assert_eq!(thinks(&area, madawc), ["ThinkColossalThrow"]);
    assert_eq!(monster_ai(&mut area, madawc).ai.arg0, 120 + 75 + 4);
    let actor = &area.st.units[madawc as usize];
    if blocked {
        assert_eq!((actor.mode, actor.target), (mode::WALK, None));
    } else {
        assert_eq!((actor.mode, actor.target), (mode::ATTACK2, Some(0)));
    }
}

fn korlic_survives(combat: &CombatRules) {
    let mut area = placed_ancients(combat, 747);
    let korlic = 4;
    area.st.colossal.summoned = [5; 3];
    area.with_ctx(|ctx| {
        ctx.kill_monster_by(2, None, false);
        ctx.kill_monster_by(3, None, false);
        ctx.set_state(korlic, 223, true);
    });
    assert_eq!(area.st.colossal.living, [korlic]);
    assert!(area.st.colossal.survivor);
    let mut seed = area.st.units[korlic as usize].seed.clone();
    think(&mut area, korlic);
    let survivor = &area.st.units[korlic as usize];
    assert_eq!((survivor.stat(210), survivor.stat(211)), (2, 2));
    assert_eq!(survivor.seed, seed);
    assert!(!area.st.colossal.survivor);
    assert_eq!(monster_ai(&mut area, korlic).ai.arg1, 0);

    area.st.frame += 25;
    let blizzard = area.st.frame + 125 + seed.draw_below(50);
    think(&mut area, korlic);
    assert_eq!(area.st.combat.current_skill[&korlic], 415);
    assert_eq!(area.st.colossal.heal[2], 1);
    let timers = &monster_ai(&mut area, korlic).ai;
    assert_eq!((timers.arg0, timers.arg1), (0, blizzard as i32));
    area.st.frame = blizzard;
    think_from_neutral(&mut area, korlic, 1);
    assert_eq!(area.st.combat.current_skill[&korlic], 59);
    assert_eq!(area.st.colossal.heal[2], 1);
    assert_eq!(monster_ai(&mut area, korlic).ai.arg1, 0);
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn installed_colossal_targeting_detour_and_survivor_timer() {
    let mut checked = false;
    for paths in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"].into_iter().filter_map(env::var_os) {
        for path in env::split_paths(&paths).filter(|path| !path.as_os_str().is_empty()) {
            let mut data = DataSource::open_native_d2r(&path).unwrap();
            let (combat, _) = crate::world::generated::installed_combat_rules(&mut data, 2).unwrap();
            madawc_throw(&combat, false);
            madawc_throw(&combat, true);
            korlic_survives(&combat);
            checked = true;
        }
    }
    assert!(checked, "set a native D2R data path");
}
