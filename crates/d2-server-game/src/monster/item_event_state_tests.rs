//! Item-event callbacks granted by the player's timed state lists.

use d2_tables::DataProfile;
use d2_tables::calc::{CalcKind, MapResolver, compile};

use super::*;
use crate::monster::live::combat::aura::AuraArg;
use crate::monster::live::combat::skill_demons::Species;
use crate::monster::live::combat::{cstat, pmode, skill_sor::UnitEvent};
use crate::monster::live::{Event, StateArgs};
use crate::monster::states::{Expire, StatSend};

const FRENZY: i32 = 65;
/// The same strike, paying for an on-hit heal with a life drain.
const DRAINING_FRENZY: i32 = 64;
/// A state whose passive stat grants the heal, and the same state refreshed with nothing to grant.
const PASSIVE: i32 = 63;
const LAPSED_PASSIVE: i32 = 62;
const CONSUMING: i32 = 61;
const STATE: u32 = 20;
const DEXTERITY: u32 = 2;
const HEAL_AFTER_KILL: u32 = 86;
const HEAL_ON_HIT: u32 = 386;
const CRUSHING_BLOW: u32 = 136;
const WEAPON_BLOCK: u32 = 348;
const MAX_LIFE: i32 = 1000 << 8;
/// Five percent of 1000 life.
const STATE_HEAL: i32 = 50 << 8;
const TOUGH: UnitId = 1;
const VICTIMS: [UnitId; 2] = [2, 3];

fn area_with_frenzy() -> (Area, Game) {
    let mut client = placed_archer();
    client.class = 6;
    let vitals = client.unit.as_mut().unwrap();
    vitals.max_life = MAX_LIFE;
    vitals.hitpoints = 500 << 8;
    let mut game = Game { clients: vec![client], ..Game::default() };
    let spawns: Vec<_> = [(101, 100), (100, 101), (99, 100)]
        .into_iter()
        .zip(0..)
        .map(|((x, y), i)| SpawnSpec { guid: ZOMBIE_GUID + i, x, y, seed: (1 + i, 2), room: 1, class: None, creation_level: None })
        .collect();
    let spec = PlayerSpec { tohit: 100_000, stats: &[], ..archer_spec() };
    let mut fixture = crate::monster::live_tests::fixture_rules();
    fixture.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    fixture.experience = ExperienceTable::from_rows(vec![[99; 8], [0; 8], [1000; 8], [2000; 8]]);
    let mut area = Area::new(fixture, &game, &[spec], &spawns);
    crate::egress::frame::place_player(&mut game, 0, 1, vec![1]);

    area.st.rules.runtime_profile = crate::RuntimeProfile::d2r34_classic_113c();
    area.st.rules.states.profile = DataProfile::D2r34Extended;
    area.st.rules.states.flags.resize(256, 0);
    area.st.rules.states.stats.resize(400, StatSend { bits: 32, ..StatSend::default() });
    area.st.rules.states.stats[HEAL_AFTER_KILL as usize] = StatSend { bits: 7, signed: true, ..StatSend::default() };
    area.st.rules.states.stats[WEAPON_BLOCK as usize] = StatSend { bits: 9, param_bits: 8, signed: true, ..StatSend::default() };
    area.st.rules.states.stats[HEAL_ON_HIT as usize] = StatSend { bits: 7, signed: true, ..StatSend::default() };

    let resolver = MapResolver::default().stat("dexterity", DEXTERITY as i32).stat("maxhp", 7).stat("duration_mod", 399);
    let mut code = vec![0];
    let mut formula = |text: &str| {
        let start = code.len() as i32;
        code.extend(compile(text.as_bytes(), CalcKind::Skills, &resolver).unwrap());
        start
    };
    let mut rows = vec![SkillRow::default(); FRENZY as usize + 1];
    rows[FRENZY as usize] = SkillRow {
        native: true,
        flags: 1 << 19,
        srvdofunc: 9,
        anim: 18,
        seqnum: 16,
        weapsel: 3,
        src_dam: 128,
        aurastate: STATE as i32,
        aurastat: [WEAPON_BLOCK as i32, HEAL_AFTER_KILL as i32, -1, -1, -1, -1],
        aurastatcalc: [
            formula("min((stat('dexterity'.accr)/50),75)"),
            formula("((stat('maxhp'.accr))/20)/256"),
            -1, -1, -1, -1,
        ],
        auralencalc: formula("(125*(100+stat('duration_mod'.accr)))/100"),
        srvmissile: [-1; 4],
        calc: [-1; 10],
        delay: -1,
        global_delay: -1,
        ..SkillRow::default()
    };
    rows[DRAINING_FRENZY as usize] = SkillRow {
        aurastat: [stat::HPREGEN as i32, HEAL_ON_HIT as i32, -1, -1, -1, -1],
        aurastatcalc: [formula("(0-1)*(stat('maxhp'.accr)/800)"), formula("50"), -1, -1, -1, -1],
        ..rows[FRENZY as usize]
    };
    let timed = SkillRow {
        native: true,
        aurastate: STATE as i32 + 1,
        auralencalc: formula("30"),
        aurastat: [-1; 6],
        passivestat: [-1; 14],
        srvmissile: [-1; 4],
        ..SkillRow::default()
    };
    rows[PASSIVE as usize] = SkillRow {
        passivestat: std::array::from_fn(|k| [HEAL_AFTER_KILL as i32, -1, -1, -1, -1].get(k).copied().unwrap_or(-1)),
        passivecalc: std::array::from_fn(|k| [formula("3"), -1, -1, -1, -1].get(k).copied().unwrap_or(-1)),
        ..timed
    };
    rows[LAPSED_PASSIVE as usize] = SkillRow { passivecalc: std::array::from_fn(|k| [formula("0"), -1, -1, -1, -1].get(k).copied().unwrap_or(-1)), ..rows[PASSIVE as usize] };
    rows[CONSUMING as usize] = timed;
    let consumed = compile(b"6", CalcKind::Skills, &resolver).unwrap();
    let mut rules = CombatRules { skills: rows.into(), skill_code: code.into(), ..CombatRules::default() };
    rules.summon.stat_events.resize(400, [0; 4]);
    rules.summon.stat_events[HEAL_AFTER_KILL as usize] = [9, 0, 28, 0];
    rules.summon.stat_events[HEAL_ON_HIT as usize] = [5, 0, 28, 0];
    rules.summon.stat_events[CRUSHING_BLOW as usize] = [5, 6, 16, 16];
    let species = area.st.units[TOUGH as usize].class_id;
    rules.summon.consume.insert(Species::Monster(species), vec![(CRUSHING_BLOW, 0, consumed.clone())]);
    rules.summon.consume.insert(Species::Monster(species + 1), vec![(HEAL_AFTER_KILL, 0, consumed)]);
    area.st.combat.rules = Some(rules);
    area.st.combat.set_player_skill(0, FRENZY, 1);
    area.st.combat.set_player_skill(0, DRAINING_FRENZY, 1);

    let player = &mut area.st.units[0];
    player.class = 6;
    player.class_id = 6;
    player.set(DEXTERITY, 500);
    player.set(cstat::MINDAMAGE, 20);
    player.set(cstat::MAXDAMAGE, 20);
    for unit in [TOUGH, VICTIMS[0], VICTIMS[1]] {
        area.st.units[unit as usize].set(stat::HITPOINTS, 10_000 << 8);
    }
    (area, game)
}

/// Leave the next hit on this unit lethal.
fn doom(area: &mut Area, unit: UnitId) {
    area.st.units[unit as usize].set(stat::HITPOINTS, 1 << 8);
}

fn hit_points(game: &Game) -> i32 {
    game.clients[0].unit.unwrap().hitpoints
}

/// Run one full frame: only logged monster hits may take player life.
fn run_frame(area: &mut Area, game: &mut Game) {
    let (before, seen) = (hit_points(game), area.st.events.len());
    area.game_loop(game).unwrap();
    let taken: i32 = area.st.events[seen..]
        .iter()
        .filter_map(|e| match e {
            Event::Hit { victim: 0, damage, .. } => Some(*damage),
            _ => None,
        })
        .sum();
    assert!(hit_points(game) >= before - taken, "unexplained life loss at frame {}", game.frame);
    assert_eq!(area.st.units[0].stat(stat::HPREGEN), 0);
}

/// Player life with the monsters' own hits added back.
fn unhurt_life(area: &Area, game: &Game) -> i32 {
    let taken: i32 = area.st.events.iter().filter_map(|e| match e {
        Event::Hit { victim: 0, damage, .. } => Some(*damage),
        _ => None,
    }).sum();
    hit_points(game) + taken
}

fn start(area: &mut Area, skill: i32, target: UnitId, weapon_anim_class: u32) {
    let arms = Arms { weapon_anim_class, sequence: AnimRecord::default_record(), ..Arms::default() };
    area.with_ctx(|ctx| ctx.start_skill_hand(0, Some(target), false, skill, &arms));
    assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { .. })), "{:?}", area.st.events);
    assert_eq!(area.st.units[0].mode, pmode::SEQUENCE);
}

/// Run frames until `done` holds, so the next assertion sees the state exactly as it changed.
fn run_until(area: &mut Area, game: &mut Game, done: impl Fn(&Area) -> bool) {
    for _ in 0..200 {
        if done(area) {
            return;
        }
        run_frame(area, game);
    }
    panic!("never happened");
}

fn finish_sequence(area: &mut Area, game: &mut Game) {
    run_until(area, game, |a| a.st.units[0].mode != pmode::SEQUENCE);
}

fn cast(area: &mut Area, game: &mut Game, target: UnitId, weapon_anim_class: u32) {
    start(area, FRENZY, target, weapon_anim_class);
    finish_sequence(area, game);
}

/// Hit through the ordinary damage path, outside any skill.
fn strike(area: &mut Area, game: &mut Game, victim: UnitId) {
    area.sync_players_in(game);
    area.with_ctx(|ctx| {
        let mut damage = Damage { result_flags: 9, hit_flags: 2, phys: 100 << 8, ..Damage::default() };
        ctx.calculate_and_apply_damage(0, victim, &mut damage, 0x80);
        ctx.process_combat_queue_entry(0, victim);
    });
    area.sync_players_out(game);
}

fn strike_down(area: &mut Area, game: &mut Game, victim: UnitId) {
    doom(area, victim);
    strike(area, game, victim);
    assert!(area.st.units[victim as usize].dead());
}

fn expire_state(area: &mut Area, game: &mut Game, state: u32) {
    run_until(area, game, |a| !a.st.units[0].state(state));
    assert!(area.st.units[0].states.by_state(state).is_none());
}

fn heal_callbacks(area: &Area, stat: u32) -> Vec<UnitEvent> {
    let key = (stat << 16) as i32;
    let events = area.st.combat.sorc.unit_events.get(&0);
    events.into_iter().flatten().filter(|e| e.queue == 2 && e.owner == key).copied().collect()
}

#[test]
fn state_granted_heal_after_kill_lasts_exactly_as_long_as_the_state() {
    // Dual claws, a single claw and bare hands.
    for weapon_anim_class in [13, 12, 0] {
        let (mut area, mut game) = area_with_frenzy();

        start(&mut area, FRENZY, TOUGH, weapon_anim_class);
        run_until(&mut area, &mut game, |a| a.st.units[0].state(STATE));
        assert_eq!(heal_callbacks(&area, HEAL_AFTER_KILL).len(), 1, "class {weapon_anim_class}: registered with the state");
        finish_sequence(&mut area, &mut game);
        assert_eq!(area.st.units[0].stat(WEAPON_BLOCK), 10);
        assert_eq!(area.st.units[0].stat(HEAL_AFTER_KILL), 50);
        assert!(area.st.units[TOUGH as usize].stat(stat::HITPOINTS) < 10_000 << 8);
        assert_eq!(unhurt_life(&area, &game), 500 << 8);

        // A second cast starts cleanly and its kill heals once.
        doom(&mut area, VICTIMS[0]);
        cast(&mut area, &mut game, VICTIMS[0], weapon_anim_class);
        assert!(area.st.units[VICTIMS[0] as usize].dead());
        assert_eq!(unhurt_life(&area, &game), (500 << 8) + STATE_HEAL, "class {weapon_anim_class}");
        assert_eq!(area.st.units[0].states.lists.iter().filter(|l| l.state == STATE).count(), 1);
        assert_eq!(area.st.units[0].stat(HEAL_AFTER_KILL), 50);
        assert_eq!(heal_callbacks(&area, HEAL_AFTER_KILL).len(), 1);

        expire_state(&mut area, &mut game, STATE);
        assert!(heal_callbacks(&area, HEAL_AFTER_KILL).is_empty(), "class {weapon_anim_class}: dropped with the state");
        assert_eq!(area.st.units[0].stat(HEAL_AFTER_KILL), 0);
        let life = unhurt_life(&area, &game);
        strike_down(&mut area, &mut game, VICTIMS[1]);
        assert_eq!(unhurt_life(&area, &game), life);
        assert!(heal_callbacks(&area, HEAL_AFTER_KILL).is_empty());
    }
}

#[test]
fn state_granted_heal_on_hit_offsets_the_drain_and_ends_with_it() {
    let (mut area, mut game) = area_with_frenzy();
    start(&mut area, DRAINING_FRENZY, TOUGH, 13);
    for _ in 0..60 {
        if area.st.units[0].mode != pmode::SEQUENCE {
            break;
        }
        area.game_loop(&mut game).unwrap();
    }
    assert_eq!(area.st.units[0].stat(stat::HPREGEN), -(MAX_LIFE / 800));

    let life = hit_points(&game);
    strike(&mut area, &mut game, TOUGH);
    assert_eq!(hit_points(&game), life + (50 << 8));

    for _ in 0..200 {
        if !area.st.units[0].state(STATE) {
            break;
        }
        area.game_loop(&mut game).unwrap();
    }
    assert!(heal_callbacks(&area, HEAL_ON_HIT).is_empty());
    assert!(!area.st.units[0].state(STATE));
    assert_eq!(area.st.units[0].stat(stat::HPREGEN), 0);
    let life = hit_points(&game);
    strike(&mut area, &mut game, TOUGH);
    assert_eq!(hit_points(&game), life);
    assert!(heal_callbacks(&area, HEAL_ON_HIT).is_empty());
}

#[test]
fn equipped_heal_after_kill_stacks_with_the_state_and_survives_its_expiry() {
    let (mut area, mut game) = area_with_frenzy();
    area.st.units[0].item_stats.insert(HEAL_AFTER_KILL << 16, 7);
    item_events::sync_player_item_events(&mut area.st, 0);

    cast(&mut area, &mut game, TOUGH, 13);
    doom(&mut area, VICTIMS[0]);
    cast(&mut area, &mut game, VICTIMS[0], 13);
    assert_eq!(unhurt_life(&area, &game), (500 << 8) + STATE_HEAL + (7 << 8));

    expire_state(&mut area, &mut game, STATE);
    assert_eq!(heal_callbacks(&area, HEAL_AFTER_KILL).len(), 1);
    let life = unhurt_life(&area, &game);
    strike_down(&mut area, &mut game, VICTIMS[1]);
    assert_eq!(unhurt_life(&area, &game), life + (7 << 8));
    assert_eq!(heal_callbacks(&area, HEAL_AFTER_KILL).len(), 1);
}

#[test]
fn a_timed_state_stat_is_registered_on_apply_and_dropped_on_expiry() {
    let (mut area, mut game) = area_with_frenzy();
    area.with_ctx(|ctx| {
        let args = StateArgs {
            unit: 0, target: 0, skill: 0, skill_level: 1, duration_frames: 30,
            stat: HEAL_AFTER_KILL, skill_calc: 3, state: STATE + 1,
        };
        ctx.set_state_with_expiry_list(args, Expire::Default).unwrap();
    });
    assert_eq!(heal_callbacks(&area, HEAL_AFTER_KILL).len(), 1);
    strike_down(&mut area, &mut game, VICTIMS[0]);
    assert_eq!(unhurt_life(&area, &game), (500 << 8) + (3 << 8));
    expire_state(&mut area, &mut game, STATE + 1);
    assert!(heal_callbacks(&area, HEAL_AFTER_KILL).is_empty());
}

#[test]
fn a_passive_stat_is_registered_until_a_refresh_zeroes_it() {
    let (mut area, _) = area_with_frenzy();
    let apply = |area: &mut Area, skill: i32| {
        area.with_ctx(|ctx| {
            let row = ctx.skill_row(skill);
            let index = ctx.skill_state(0, 0, PASSIVE, 1, &row).unwrap();
            ctx.set_passive_stats(0, index, PASSIVE, 1, &row);
        });
    };
    apply(&mut area, PASSIVE);
    assert_eq!(heal_callbacks(&area, HEAL_AFTER_KILL).len(), 1);
    apply(&mut area, LAPSED_PASSIVE);
    assert!(area.st.units[0].state(STATE + 1));
    assert!(heal_callbacks(&area, HEAL_AFTER_KILL).is_empty());
}

#[test]
fn an_aura_stat_is_registered_until_the_aura_lapses() {
    let (mut area, mut game) = area_with_frenzy();
    area.with_ctx(|ctx| {
        let mut arg = AuraArg {
            skill: PASSIVE, level: 1, delay: 30, state: STATE as i32 + 1,
            stats: [HEAL_AFTER_KILL as i32, -1, -1, -1, -1, -1], calcs: [3, 0, 0, 0, 0, 0],
            flag: -1, applied: 0, list: None, expire: None, damage: None,
        };
        assert!(ctx.apply_aura_state_to_target(0, 0, &mut arg));
    });
    assert_eq!(heal_callbacks(&area, HEAL_AFTER_KILL).len(), 1);
    expire_state(&mut area, &mut game, STATE + 1);
    assert!(heal_callbacks(&area, HEAL_AFTER_KILL).is_empty());
}

#[test]
fn consumed_bonus_callbacks_follow_the_species_and_expire() {
    let (mut area, mut game) = area_with_frenzy();
    let consume = |area: &mut Area, pet: UnitId| {
        area.with_ctx(|ctx| {
            let row = ctx.skill_row(CONSUMING);
            assert!(ctx.consume_demon(0, pet, 1, &row));
        });
    };
    let registered = |area: &Area| {
        (heal_callbacks(area, CRUSHING_BLOW).len(), heal_callbacks(area, HEAL_AFTER_KILL).len())
    };
    consume(&mut area, VICTIMS[0]);
    // Crushing Blow has one callback for melee and one for missiles.
    assert_eq!(registered(&area), (2, 0));
    area.st.units[VICTIMS[1] as usize].class_id += 1;
    consume(&mut area, VICTIMS[1]);
    assert_eq!(registered(&area), (0, 1));
    expire_state(&mut area, &mut game, STATE + 1);
    assert_eq!(registered(&area), (0, 0));
}

#[test]
fn state_heal_after_kill_stays_positive_across_the_life_range() {
    for life in [95, 1000, 10_000, 100_000, (1 << 23) - 1] {
        let (mut area, _) = area_with_frenzy();
        area.st.units[0].set(stat::MAXHP, life << 8);
        area.with_ctx(|ctx| {
            let row = ctx.skill_row(FRENZY);
            let value = ctx.skill_calc_value(0, row.aurastatcalc[1], FRENZY, 1);
            assert_eq!(value, life / 20);
            assert!(value >= 0 && value.wrapping_shl(8) >= 0 && value.wrapping_shl(8) <= life << 8);
        });
    }
}
