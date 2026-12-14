//! The damage of a dying monster and the end-of-death class change: the death area damage of a
//! plain `deathDmg` class, the Stygian Doll's corpse explosion, a Fetish Shaman rising as its
//! `minion1` class and the death update of a Sand Leaper.

use super::*;
use crate::monster::live::ai_view::collision_distance;
use crate::monster::live::combat::death_damage::{BASE_STYGIAN_DOLL, doll_explosion_range};
use crate::monster::live::combat::skill_sor::{SorcEvent, UnitEvent};
use crate::monster::tables::flag;

const WINDOW1: i32 = 392;
const BONE_FETISH1: i32 = 212;
const FETISH_SHAMAN1: i32 = 278;
const SAND_LEAPER1: i32 = 78;
const MONSTER_CORPSE_EXPLODE: usize = 117;

fn hp(area: &Area, unit: UnitId) -> i32 {
    area.st.units[unit as usize].stat(stat::HITPOINTS)
}

fn place_next_to_player(area: &mut Area, unit: UnitId, dx: i32) -> i32 {
    let (px, py) = area.st.units[PLAYER as usize].pos;
    area.with_ctx(|c| c.relocate_monster(unit, px + dx, py));
    let (m, p) = (&area.st.units[unit as usize], &area.st.units[PLAYER as usize]);
    collision_distance(m.pos, size_x(&area.st, m), p.pos, size_x(&area.st, p))
}

/// A dying Window (class 392: `deathDmg`, no special base) takes 1/32 of the life of a living
/// player within collision distance 2, a player farther away or Dead keeps it.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn death_area_damage_takes_a_32nd_of_a_near_players_life() {
    let rules = installed_rules(WINDOW1);
    assert!(rules.class.flag(flag::DEATH_DMG));
    assert!(![0x1B9, BASE_STYGIAN_DOLL].contains(&rules.class.base_id), "{}", rules.class.base_id);
    let mut seen = (false, false);
    for (dx, dead) in [(1, false), (2, false), (3, false), (8, false), (1, true)] {
        let (mut area, ids) = fx(&[WINDOW1], &[]);
        let window = ids[0];
        let distance = place_next_to_player(&mut area, window, dx);
        if dead {
            area.st.units[PLAYER as usize].mode = pmode::DEAD;
        }
        let before = hp(&area, PLAYER);
        assert!(before > 0);
        area.with_ctx(|c| c.kill_monster_by(window, Some(PLAYER), true));
        assert_eq!(area.st.units[window as usize].mode, mode::DEATH);
        let after = hp(&area, PLAYER);
        if distance <= 2 && !dead {
            seen.0 = true;
            assert_eq!(after, before - (before >> 5), "dx {dx} distance {distance}");
        } else {
            seen.1 |= !dead;
            assert_eq!(after, before, "dx {dx} distance {distance} dead {dead}");
        }
    }
    assert_eq!(seen, (true, true), "both a near and a far player");
}

/// A dying Stygian Doll creates the corpse explosion missile and hits the nearby player.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn stygian_doll_death_explodes_the_corpse() {
    let rules = installed_rules(BONE_FETISH1);
    assert!(rules.class.flag(flag::DEATH_DMG));
    assert_eq!(rules.class.base_id, BASE_STYGIAN_DOLL);

    // The death itself creates the explosion.
    let (mut area, ids) = fx(&[BONE_FETISH1], &[]);
    let doll = ids[0];
    place_next_to_player(&mut area, doll, 2);
    let before = hp(&area, PLAYER);
    area.with_ctx(|c| c.kill_monster_by(doll, Some(PLAYER), true));
    let made: Vec<_> = area.st.combat.flights.values().filter(|f| f.missile == MONSTER_CORPSE_EXPLODE).map(|f| f.owner).collect();
    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!(made[0], doll);
    assert!(hp(&area, PLAYER) < before, "the explosion hits the player");

    // Isolate the explosion from earlier draws during death.
    let (mut area, ids) = fx(&[BONE_FETISH1], &[]);
    let doll = ids[0];
    place_next_to_player(&mut area, doll, 2);
    check_doll_explosion(&mut area, doll, &[PLAYER]);
}

fn check_doll_explosion(area: &mut Area, doll: UnitId, targets: &[UnitId]) {
    let rules = area.st.class_rules(doll);
    let crit = rules.class.crit as u8;
    let combat = area.st.combat.rules.as_ref().unwrap();
    let percent = combat.monskill.umod.ce_damage_percent.expect("difficulty CE percent");
    let knockback = combat.missiles[MONSTER_CORPSE_EXPLODE].knockback;
    let level = area.st.units[doll as usize].stat(stat::LEVEL);
    let scaled = crate::monster::live::level_scaled(rules, rules.multiplayer, level, 1);
    let (max, min) = doll_explosion_range(scaled.max_hp, percent[usize::from(rules.difficulty.min(2))]);
    assert!(max > min && min > 0, "{max} {min}");

    // One game draw seeds the missile. The doll rolls base damage once, then rolls
    // a nonzero critical chance separately for each eligible target.
    let mut game = area.st.combat.game_seed.read().words();
    let mut missile = (roll(&mut game), 666);
    let mut owner = area.st.units[doll as usize].seed.words();
    let phys = ((roll(&mut owner) % (max - min) as u32) as i32 + min) << 7;
    let mut expected = Vec::new();
    let life = 0x7FFF << 8; // Avoid clipping critical damage or rolling hit recovery.
    let mut player_seeds = Vec::new();
    for &target in targets {
        let player = &mut area.st.units[target as usize];
        player_seeds.push((target, player.seed.words()));
        player.set(stat::MAXHP, life);
        player.set(stat::HITPOINTS, life);
        if knockback > 0 {
            roll(&mut missile);
        }
        let critical = crit != 0 && roll(&mut owner) % 100 < u32::from(crit);
        expected.push(if critical { 2 * phys } else { phys });
    }

    area.with_ctx(|c| c.doll_corpse_explosion(doll));
    assert_eq!(area.st.units[doll as usize].seed.words(), owner, "crit {crit}, targets {targets:?}");
    assert_eq!(area.st.combat.game_seed.read().words(), game);
    let flight = area.st.combat.flights.values().find(|f| f.missile == MONSTER_CORPSE_EXPLODE).unwrap();
    assert_eq!(flight.seed.words(), missile);
    for (target, seed) in player_seeds {
        assert_eq!(area.st.units[target as usize].seed.words(), seed);
    }
    // Check independent damage copies without assuming a room traversal order.
    let mut actual: Vec<_> = targets.iter().map(|&target| life - hp(area, target)).collect();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "crit {crit}, targets {targets:?}");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn stygian_doll_rolls_critical_only_for_eligible_targets() {
    // Starting at (0, 52) gives a base draw of 52, then percentage rolls 4 and 69.
    // Crit 4 misses on equality. At 5 only the first damage copy doubles.
    for (crit, count) in [(5, 0), (0, 1), (4, 1), (5, 2)] {
        let (mut area, ids) = fx(&[BONE_FETISH1], &[]);
        let doll = ids[0];
        area.st.classes.iter_mut().find(|r| r.class.id == BONE_FETISH1).unwrap().class.crit = crit;
        area.st.units[doll as usize].seed = Seed::from_words(0, 52);
        place_next_to_player(&mut area, doll, if count == 0 { 8 } else { 2 });
        let before = hp(&area, PLAYER);
        let mut targets = Vec::new();
        if count > 0 {
            targets.push(PLAYER);
        }
        if count == 2 {
            let mut second = area.st.units[PLAYER as usize].clone();
            second.id = area.st.units.len() as UnitId;
            second.guid += 0x100;
            second.client = None;
            second.seed = Seed::from_initial(23);
            targets.push(second.id);
            area.st.units.push(second);
        }
        check_doll_explosion(&mut area, doll, &targets);
        if count == 0 {
            assert_eq!(hp(&area, PLAYER), before);
        }
    }
}

/// A dead Fetish Shaman (class 278, `SplEndDeath` 1) rises at its death end as its `minion1`
/// class in Neutral and thinks two frames on; with `minion1` out of range it stays Dead.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fetish_shaman_rises_as_its_minion_class() {
    let shaman = installed_rules(FETISH_SHAMAN1);
    assert_eq!(shaman.class.spl_end_death, 1);
    let minion = i32::from(shaman.class.minion1);
    assert!(minion > 0 && minion != FETISH_SHAMAN1, "{minion}");
    for in_range in [true, false] {
        let (mut area, ids) = fx(&[FETISH_SHAMAN1], &[minion]);
        let unit = ids[0];
        if !in_range {
            for r in area.st.classes.iter_mut().filter(|r| r.class.id == FETISH_SHAMAN1) {
                r.class.minion1 = -1;
            }
        }
        area.with_ctx(|c| c.kill_monster_by(unit, Some(PLAYER), true));
        assert_eq!(area.st.units[unit as usize].mode, mode::DEATH);
        area.with_ctx(|c| c.handle_special_end_death(unit));
        let u = &area.st.units[unit as usize];
        let unported: Vec<_> = area.st.events.iter().filter(|e| matches!(e, Event::Unported { .. })).collect();
        assert!(unported.is_empty(), "{unported:?}");
        if in_range {
            assert_eq!(u.class_id, minion);
            assert_eq!(u.mode, mode::NEUTRAL);
            assert!(u.stat(stat::HITPOINTS) > 0);
            let think = area.timers.pending_frame(TimerFamily::Monster, &unit, crate::monster::live::EVENT_AI_THINK);
            assert_eq!(think, area.st.frame as i32 + 2);
        } else {
            assert_eq!(u.class_id, FETISH_SHAMAN1);
            assert_eq!(u.mode, mode::DEAD);
        }
    }
}

/// A dying Sand Leaper (class 78, base 0x4E) stays in Death through its frame cycle and turns
/// Dead at its end; another monster turns Dead at its first death update.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dying_sand_leaper_turns_dead_at_the_end_of_its_cycle() {
    assert_eq!(installed_rules(SAND_LEAPER1).class.base_id, 0x4E);
    let (mut area, ids) = fx(&[SAND_LEAPER1, WINDOW1], &[]);
    let (leaper, other) = (ids[0], ids[1]);
    for unit in [leaper, other] {
        area.with_ctx(|c| c.kill_monster_by(unit, Some(PLAYER), true));
        assert_eq!(area.st.units[unit as usize].mode, mode::DEATH);
    }
    area.with_ctx(|c| c.mode_update(other));
    assert_eq!(area.st.units[other as usize].mode, mode::DEAD);

    let mut cycle = area.st.units[leaper as usize].anim.clone();
    let mut frames = 0;
    loop {
        anim::advance_anim_frame(&mut cycle, 0);
        frames += 1;
        if anim::is_at_end_of_frame_cycle(&cycle) {
            break;
        }
        assert!(frames < 1000);
    }
    assert!(frames > 1, "{frames}");
    for k in 1..=frames {
        area.with_ctx(|c| c.mode_update(leaper));
        let expect = if k == frames { mode::DEAD } else { mode::DEATH };
        assert_eq!(area.st.units[leaper as usize].mode, expect, "update {k} of {frames}");
    }
}

/// The death update of a dying monster other than a Sand Leaper only turns it Dead; the unit
/// event 0xD runs at the end of the death (`handle_special_end_death`), once.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn death_update_leaves_the_death_event_to_the_end_of_death() {
    let (mut area, ids) = fx(&[WINDOW1], &[]);
    let window = ids[0];
    area.with_ctx(|c| c.kill_monster_by(window, Some(PLAYER), true));
    assert_eq!(area.st.units[window as usize].mode, mode::DEATH);
    let event = UnitEvent { kind: 0xD, skill: 0, level: 1, func: 13, queue: 1, owner: 0 };
    area.st.combat.sorc.add_event(window, event);
    let fired = |area: &Area| {
        area.st.combat.sorc.log.iter().filter(|e| matches!(e, SorcEvent::UnitEvent { kind: 0xD, unit, .. } if *unit == window)).count()
    };
    area.with_ctx(|c| c.mode_update(window));
    assert_eq!(area.st.units[window as usize].mode, mode::DEAD);
    assert_eq!(fired(&area), 0, "the death update dispatches no unit event");
    area.st.units[window as usize].mode = mode::DEATH;
    area.with_ctx(|c| c.handle_special_end_death(window));
    assert_eq!(area.st.units[window as usize].mode, mode::DEAD);
    assert_eq!(fired(&area), 1, "the end of the death dispatches 0xD");
}

/// The death area damage visits the players of the dying monster's room newest link first (a
/// unit entering a room heads its list); a player in another room is not visited. Both near
/// players take their 1/32.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn death_area_damage_visits_the_room_list_newest_first() {
    let (mut area, ids) = fx(&[WINDOW1], &[]);
    let window = ids[0];
    place_next_to_player(&mut area, window, 1);
    let mut second = area.st.units[PLAYER as usize].clone();
    second.id = area.st.units.len() as UnitId;
    second.guid += 0x100;
    second.client = None;
    let second_id = second.id;
    let mut away = second.clone();
    away.id = second_id + 1;
    away.guid += 0x100;
    away.room = Some(7);
    area.st.units.push(second);
    area.st.units.push(away);
    let room = area.st.units[window as usize].room.unwrap();
    for (first, last) in [(PLAYER, second_id), (second_id, PLAYER)] {
        area.st.units[last as usize].room_link = 5;
        area.st.units[first as usize].room_link = 9;
        let order = area.with_ctx(|c| c.room_players(room));
        assert_eq!(order, vec![first, last]);
    }
    let before = [hp(&area, PLAYER), hp(&area, second_id), hp(&area, second_id + 1)];
    area.with_ctx(|c| c.kill_monster_by(window, Some(PLAYER), true));
    assert_eq!(hp(&area, PLAYER), before[0] - (before[0] >> 5));
    assert_eq!(hp(&area, second_id), before[1] - (before[1] >> 5));
    assert_eq!(hp(&area, second_id + 1), before[2], "another room");
}
