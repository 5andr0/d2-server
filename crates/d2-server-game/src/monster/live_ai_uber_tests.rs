//! Exercise Uber Tristram bosses through the live area.
//!
//! Predict random choices with `low * 0x6AC690C5 + high`. Check minion limits independently of spawn
//! timing.

use std::collections::BTreeSet;

use super::*;
use crate::monster::ai_uber::{
    BUCKET_BAAL_MINION, BUCKET_DEMON_HOLE, BUCKET_OTHER, BUCKET_PIT_LORD, CLASS_DEMON_HOLE, STATE_UBERMINION, UBER_BAAL_ALONE,
    UBER_BAAL_MINIONS, UBER_DIABLO_ALONE, UBER_DIABLO_NEAR, UBER_MEPHISTO_CAPS, UBER_MEPHISTO_MINIONS, baal_spawn_minion, census,
    census_around, find_random_target_player, uber_boss_spawn_minion,
};
use crate::monster::live::combat::summon::uflag;

const CLASS_UBER_MEPHISTO: i32 = 0x2C0;
const CLASS_UBER_DIABLO: i32 = 0x2C1;
const CLASS_UBER_BAAL: i32 = 0x2C5;
const CLASS_PIT_LORD: i32 = 0x2C8;
const MEPHISTO_MINIONS: [i32; 6] = [0x2D5, 0x2D6, 0x2D7, 0x2D8, 0x2D9, 0x2DA];
const BAAL_MINIONS: [i32; 3] = [0x2DB, 0x2DC, 0x2DD];
const BOSS: UnitId = 1;
const AT: (i32, i32) = (100, 100);

/// Advance the low and high seed words.
fn roll(seed: &mut (u32, u32)) -> u32 {
    let z = u64::from(seed.0) * 0x6AC6_90C5 + u64::from(seed.1);
    *seed = (z as u32, (z >> 32) as u32);
    seed.0
}

/// The live monsters of `classes` (not freed).
fn of_classes(area: &Area, classes: &[i32]) -> Vec<UnitId> {
    area.st
        .units
        .iter()
        .filter(|u| u.kind == crate::monster::ai::UNIT_MONSTER && classes.contains(&u.class_id) && !area.st.combat.summon.freed.contains(&u.id))
        .map(|u| u.id)
        .collect()
}

/// Summoned minions grant no experience and carry the Uber minion state.
fn check_minions(area: &Area, who: &str, minions: &[UnitId], fails: &mut Vec<String>) {
    for &u in minions {
        if !area.st.combat.summon.has_flag(u, uflag::NOXP) {
            fails.push(format!("{who}: minion {u} (class {:#x}) gives experience", area.st.units[u as usize].class_id));
        }
        if !area.st.units[u as usize].state(STATE_UBERMINION as u32) {
            fails.push(format!("{who}: minion {u} lacks the uber minion state"));
        }
    }
}

/// Thinks the boss `count` times from Neutral, one frame apart. The fixture's collision map
/// numbers its one room 0 and the AI room 1; spawned units join the AI room like the rest.
fn think_boss(area: &mut Area, count: usize) {
    for _ in 0..count {
        area.st.frame += 1;
        area.st.units[BOSS as usize].mode = mode::NEUTRAL;
        think(area, BOSS);
        for u in area.st.units.iter_mut() {
            u.room = Some(ROOM);
        }
    }
}

/// The fixture with the installed combat tables, so the bosses' skills resolve.
fn boss_area(data: &Installed, class: i32, player: (i32, i32), extra: &[i32]) -> Area {
    boss_area_with(data, class, &[], player, extra)
}

/// [`boss_area`] with further monsters beside the boss (which stay without a think).
fn boss_area_with(data: &Installed, class: i32, others: &[(i32, (i32, i32))], player: (i32, i32), extra: &[i32]) -> Area {
    let monsters: Vec<(i32, (i32, i32))> = std::iter::once((class, AT)).chain(others.iter().copied()).collect();
    let mut area = data.area(Fixture { extra, ..Fixture::new(EXPANSION, &monsters, &[player]) });
    area.st.combat.rules = Some(crate::monster::live::combat::tests::installed_combat_rules());
    area
}

fn with_boss<R>(area: &mut Area, f: impl FnOnce(&mut AiView<'_, '_>, &mut crate::monster::ai::AiMonster) -> R) -> R {
    let mut m = area.st.units[BOSS as usize].ai.clone().expect("boss AI");
    m.seed = area.st.units[BOSS as usize].seed.clone();
    m.id = ai_id(BOSS);
    let r = with_view(area, BOSS, |v| f(v, &mut m));
    area.st.units[BOSS as usize].seed = m.seed;
    r
}

/// The player unit of the fixture.
fn player_unit(area: &Area) -> UnitId {
    area.st.units.iter().find(|u| u.kind == crate::monster::ai::UNIT_PLAYER).expect("a player").id
}

/// Whether `unit` stands within the radius-4 ring of `at`.
fn near(area: &Area, unit: UnitId, at: (i32, i32)) -> bool {
    let pos = area.st.units[unit as usize].pos;
    (pos.0 - at.0).abs() <= 12 && (pos.1 - at.1).abs() <= 12
}

/// Check seeded minion selection, target selection, nearby minion limits, demon holes and tentacle
/// placement. The low three bits after one draw select the minion class.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn uber_bosses_spawn_their_minions() {
    let data = installed();
    let mut fails: Vec<String> = Vec::new();

    // Spawn minions with fixed boss seeds.
    let mut indexes = BTreeSet::new();
    for start in 0..24u32 {
        let mut area = boss_area(&data, CLASS_UBER_MEPHISTO, (106, 100), &MEPHISTO_MINIONS);
        let mut expect = (0x5EED_0000 + start, 666);
        let index = (roll(&mut expect) & 7) as usize;
        indexes.insert(index);
        area.st.units[BOSS as usize].seed = Seed::from_words(0x5EED_0000 + start, 666);
        let spawned = with_boss(&mut area, |v, m| uber_boss_spawn_minion(v, m, None));
        let Some(id) = spawned else {
            fails.push(format!("SpawnMinion seed {start}: nothing spawned"));
            continue;
        };
        let minion = (id - 1) as UnitId;
        let unit = &area.st.units[minion as usize];
        if unit.class_id != UBER_MEPHISTO_MINIONS[index] {
            fails.push(format!("SpawnMinion seed {start}: class {:#x}, want {:#x}", unit.class_id, UBER_MEPHISTO_MINIONS[index]));
        }
        if area.st.units[BOSS as usize].seed.words() != expect {
            fails.push(format!("SpawnMinion seed {start}: the boss seed takes one step"));
        }
        if !near(&area, minion, AT) {
            fails.push(format!("SpawnMinion seed {start}: placed at {:?}, outside the radius-4 ring", area.st.units[minion as usize].pos));
        }
        if !modes(&area, minion).contains(&mode::SKILL1) {
            fails.push(format!("SpawnMinion seed {start}: no Skill1 start {:?}", modes(&area, minion)));
        }
        check_minions(&area, "SpawnMinion", &[minion], &mut fails);
    }
    if indexes.len() != 8 {
        fails.push(format!("SpawnMinion: the seeds cover indexes {indexes:?}"));
    }

    // Choose a random target player.
    let mut area = boss_area(&data, CLASS_UBER_MEPHISTO, (106, 100), &MEPHISTO_MINIONS);
    let player = player_unit(&area);
    let mut expect = (0x5EED_0000, 666);
    roll(&mut expect);
    area.st.units[BOSS as usize].seed = Seed::from_words(0x5EED_0000, 666);
    let spot = with_boss(&mut area, |v, m| find_random_target_player(v, m));
    if spot.map(|id| (id - 1) as UnitId) != Some(player) || area.st.units[BOSS as usize].seed.words() != expect {
        fails.push(format!("FindRandomTargetPlayer: {spot:?}, seed {:?}", area.st.units[BOSS as usize].seed.words()));
    }
    area.st.units[player as usize].mode = 0;
    let spot = with_boss(&mut area, |v, m| find_random_target_player(v, m));
    if spot.is_some() || area.st.units[BOSS as usize].seed.words() != expect {
        fails.push(format!("FindRandomTargetPlayer with a dead player: {spot:?}"));
    }

    // Exercise Uber Mephisto alone and beside Uber Baal.
    for (who, others, cap) in [("alone", &[][..], UBER_MEPHISTO_CAPS[0]), ("with Uber Baal", &[(CLASS_UBER_BAAL, (90, 100))][..], UBER_MEPHISTO_CAPS[1])] {
        let player = (106, 100);
        let mut area = boss_area_with(&data, CLASS_UBER_MEPHISTO, others, player, &MEPHISTO_MINIONS);
        think_boss(&mut area, 300);
        let minions = of_classes(&area, &MEPHISTO_MINIONS);
        let all: Vec<UnitId> = area
            .st
            .units
            .iter()
            .filter(|u| u.kind == crate::monster::ai::UNIT_MONSTER && !matches!(u.class_id, CLASS_UBER_MEPHISTO | CLASS_UBER_BAAL))
            .map(|u| u.id)
            .collect();
        if minions.len() != all.len() {
            fails.push(format!("Uber Mephisto {who}: other classes spawned {:?}", all.iter().map(|&u| area.st.units[u as usize].class_id).collect::<Vec<_>>()));
        }
        if minions.len() != cap as usize {
            fails.push(format!("Uber Mephisto {who}: {} minions after 300 thinks, cap {cap}", minions.len()));
        }
        if let Some(&first) = minions.first()
            && !near(&area, first, player)
        {
            fails.push(format!("Uber Mephisto {who}: the first minion at {:?}, not at the player", area.st.units[first as usize].pos));
        }
        check_minions(&area, "Uber Mephisto", &minions, &mut fails);
        if thinks(&area, BOSS).is_empty() || !thinks(&area, BOSS).iter().all(|&f| f == "ThinkUberMephisto") {
            fails.push(format!("Uber Mephisto {who} thinks {:?}", thinks(&area, BOSS).iter().collect::<BTreeSet<_>>()));
        }
        if !modes(&area, BOSS).iter().any(|&m| m != mode::NEUTRAL) {
            fails.push(format!("Uber Mephisto {who}: Mephisto's think never acts"));
        }
        let w = with_boss(&mut area, |v, m| census_around(v, m, ai_id(BOSS)));
        if w[BUCKET_OTHER] != cap || w[0] != 1 {
            fails.push(format!("Uber Mephisto {who} census {w:?}"));
        }
    }

    // Exercise Uber Diablo alone and beside Uber Mephisto.
    let player = (106, 100);
    for (who, others, cap) in [("alone", &[][..], UBER_DIABLO_ALONE.1), ("with Uber Mephisto", &[(CLASS_UBER_MEPHISTO, (90, 100))][..], UBER_DIABLO_NEAR.1)] {
        let mut area = boss_area_with(&data, CLASS_UBER_DIABLO, others, player, &[CLASS_DEMON_HOLE, CLASS_PIT_LORD]);
        think_boss(&mut area, 300);
        let holes = of_classes(&area, &[CLASS_DEMON_HOLE]);
        if holes.len() != cap as usize {
            fails.push(format!("Uber Diablo {who}: {} demon holes after 300 thinks, cap {cap}", holes.len()));
        }
        if thinks(&area, BOSS).is_empty() || !thinks(&area, BOSS).iter().all(|&f| f == "ThinkUberDiablo") {
            fails.push(format!("Uber Diablo {who} thinks {:?}", thinks(&area, BOSS).iter().collect::<BTreeSet<_>>()));
        }
        for &hole in &holes {
            if !near(&area, hole, player) {
                fails.push(format!("Uber Diablo {who}: demon hole at {:?}, not at the player {player:?}", area.st.units[hole as usize].pos));
            }
        }
        if !others.is_empty() {
            continue;
        }
        let Some(&hole) = holes.first() else { continue };
        // The demon hole advances from Neutral through Skill3 and Skill4, then spawns Pit Lords at
        // the configured interval and duration.
        area.st.units[hole as usize].pos = (player.0 + 2, player.1);
        for _ in 0..200 {
            area.st.frame += 1;
            think(&mut area, hole);
        }
        let pit_lords = of_classes(&area, &[CLASS_PIT_LORD]);
        if pit_lords.is_empty() {
            fails.push(format!("the demon hole spawned no Pit Lord: modes {:?} unported {:?}", modes(&area, hole), unported(&area)));
        }
        check_minions(&area, "Pit Lord", &pit_lords, &mut fails);
        for &u in &pit_lords {
            if !area.st.combat.summon.has_flag(u, uflag::NOTC) {
                fails.push(format!("Pit Lord {u} drops treasure"));
            }
        }
        // The census skips a hole that has run out and died.
        let alive = |units: &[UnitId]| units.iter().filter(|&&u| area.st.units[u as usize].mode != 0).count() as i32;
        let (live_holes, live_pit_lords) = (alive(&holes), alive(&pit_lords));
        let w = with_boss(&mut area, |v, m| census_around(v, m, ai_id(BOSS)));
        if w[BUCKET_PIT_LORD] != live_pit_lords || w[BUCKET_DEMON_HOLE] != live_holes {
            fails.push(format!("Pit Lord census {w:?} for {live_pit_lords} Pit Lords and {live_holes} holes alive, modes {:?}", holes.iter().map(|&u| area.st.units[u as usize].mode).collect::<Vec<_>>()));
        }
    }

    // Check fixed-seed tentacle placement before running Uber Baal.
    let mut bits = BTreeSet::new();
    for start in 0..8u32 {
        let mut area = boss_area(&data, CLASS_UBER_BAAL, (106, 100), &BAAL_MINIONS);
        let mut expect = (0x0BAA_0000 + start, 666);
        let bit = (roll(&mut expect) & 1) as usize;
        bits.insert(bit);
        area.st.units[BOSS as usize].seed = Seed::from_words(0x0BAA_0000 + start, 666);
        let Some(id) = with_boss(&mut area, |v, m| baal_spawn_minion(v, m)) else {
            fails.push(format!("SpawnTentacle seed {start}: nothing spawned"));
            continue;
        };
        let minion = (id - 1) as UnitId;
        let (class, spawn_mode) = UBER_BAAL_MINIONS[bit];
        if area.st.units[minion as usize].class_id != class {
            fails.push(format!("SpawnTentacle seed {start}: class {:#x}, want {class:#x}", area.st.units[minion as usize].class_id));
        }
        if spawn_mode != mode::NEUTRAL && !modes(&area, minion).contains(&spawn_mode) {
            fails.push(format!("SpawnTentacle seed {start}: no mode {spawn_mode} start {:?}", modes(&area, minion)));
        }
        if area.st.units[BOSS as usize].seed.words() != expect {
            fails.push(format!("SpawnTentacle seed {start}: the boss seed takes one step"));
        }
        check_minions(&area, "SpawnTentacle", &[minion], &mut fails);
    }
    if bits.len() != 2 {
        fails.push(format!("SpawnTentacle: the seeds cover bits {bits:?}"));
    }

    let mut area = boss_area(&data, CLASS_UBER_BAAL, (106, 100), &BAAL_MINIONS);
    // Uber Baal first reacts to a player within 20 subtiles with sound 0x10.
    let boss_flag = area.st.class_rules(BOSS).class.flag(crate::monster::tables::flag::BOSS);
    think_boss(&mut area, 1);
    let alerted = area.st.units[BOSS as usize].ai.as_ref().unwrap().ai.has(0x10);
    if !boss_flag || !alerted || area.st.ai.sounds.get(&BOSS) != Some(&(0x10, None)) || !thinks(&area, BOSS).is_empty() || !modes(&area, BOSS).is_empty() {
        fails.push(format!(
            "Uber Baal: first think alerts (boss flag {boss_flag}): AI flag 0x10 {alerted}, sound {:?}, thinks {:?}, modes {:?}",
            area.st.ai.sounds.get(&BOSS),
            thinks(&area, BOSS),
            modes(&area, BOSS)
        ));
    }
    // With no Chilling Armor aura active, the next decision casts skill slot 8 in attack mode.
    let armor = i32::from(area.st.units[BOSS as usize].ai.as_ref().unwrap().stats.skills[7]);
    let aura = with_view(&mut area, BOSS, |v| v.skill_aura(armor));
    think_boss(&mut area, 1);
    let cast = calls_of(&area, B::GetSkillByIdAndOwner).iter().any(|a| a.contains(&armor));
    if armor < 0 || aura.is_none_or(|a| a.0 < 0) || modes(&area, BOSS) != [mode::ATTACK1] || !cast {
        fails.push(format!("Uber Baal: second think casts slot 8 ({armor}, aura {aura:?}): modes {:?}, skill lookups {:?}", modes(&area, BOSS), calls_of(&area, B::GetSkillByIdAndOwner)));
    }
    think_boss(&mut area, 298);
    let minions = of_classes(&area, &BAAL_MINIONS);
    if minions.len() != UBER_BAAL_ALONE.1 as usize {
        fails.push(format!("Uber Baal: {} minions after 300 thinks, cap {}", minions.len(), UBER_BAAL_ALONE.1));
    }
    if minions.iter().any(|&u| area.st.units[u as usize].class_id == 0x2DD) {
        fails.push("Uber Baal: a Burning Soul spawned".into());
    }
    check_minions(&area, "Uber Baal", &minions, &mut fails);
    if thinks(&area, BOSS).is_empty() || !thinks(&area, BOSS).iter().all(|&f| f == "ThinkUberBaal") {
        fails.push(format!("Uber Baal thinks {:?}", thinks(&area, BOSS).iter().collect::<BTreeSet<_>>()));
    }
    let w = with_boss(&mut area, |v, m| census_around(v, m, ai_id(BOSS)));
    // Uber Baal counts himself in bucket 2.
    if w[BUCKET_BAAL_MINION] != UBER_BAAL_ALONE.1 || w[2] != 1 {
        fails.push(format!("Uber Baal census {w:?}"));
    }

    // Check each minion count bucket and exclude dead units.
    let monsters = [
        (CLASS_UBER_BAAL, AT),
        (CLASS_UBER_MEPHISTO, (102, 100)),
        (CLASS_UBER_DIABLO, (104, 100)),
        (CLASS_DEMON_HOLE, (100, 104)),
        (CLASS_PIT_LORD, (100, 106)),
        (0x2DB, (98, 100)),
        (0x2DC, (96, 100)),
        (0x2DD, (94, 100)),
        (0x2D5, (100, 96)),
        (0x2D5, (100, 94)),
        (0x2D6, (125, 125)),
    ];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(106, 100)]));
    let dead = area.st.units.iter().position(|u| u.guid == 0x20 + 9).unwrap();
    area.st.units[dead].mode = 0;
    let w = with_boss(&mut area, |v, m| census_around(v, m, ai_id(BOSS)));
    let want = [1, 1, 1, i32::MAX, 2, 1, 3, 1, 0, 0];
    if w != want {
        fails.push(format!("census {w:?}, want {want:?}"));
    }
    let (w, other_boss) = with_boss(&mut area, |v, m| census(v, m, None));
    if w != want || !other_boss {
        fails.push(format!("census with the other bosses: {w:?}, near {other_boss}"));
    }

    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn uber_diablo_uses_authentic_combat_action_weights() {
    use crate::monster::ai_act4::diablo_decide;
    use crate::path::RoomGrid;

    let data = installed();
    // Because `diablo_decide` scans action indices 0..17 in ascending order and `Seed::from_words(0, k)`
    // draws `k`, `d(k)` is non-decreasing on `0..total` and wraps back to `d(0) < d(total - 1)` at `k == total`.
    let measure_weights = |area: &mut Area, target: UnitId, home: (i32, i32), uber: bool| -> [i32; 17] {
        let mut counts = [0i32; 17];
        let mut prev = -1;
        for roll in 0..512u32 {
            area.st.units[BOSS as usize].seed = Seed::from_words(0, roll);
            let decision = with_boss(area, |v, m| diablo_decide(v, m, Some(ai_id(target)), 0, 2, Some(home), uber));
            if roll > 0 && decision < prev {
                return counts;
            }
            counts[decision as usize] += 1;
            prev = decision;
        }
        panic!("diablo_decide weight table did not wrap within 512 rolls (uber={uber})");
    };

    // 1. Melee range: Lightning Hose (action 5) has weight 75 for Uber Diablo vs 40 for regular Diablo.
    let mut area = boss_area(&data, CLASS_UBER_DIABLO, (102, 100), &[]);
    let target = player_unit(&area);
    let uber_melee = measure_weights(&mut area, target, AT, true);
    let diablo_melee = measure_weights(&mut area, target, AT, false);
    assert_eq!(uber_melee[5], 75);
    assert_eq!(diablo_melee[5], 40);
    assert_eq!(uber_melee.iter().sum::<i32>(), 264);
    assert_eq!(diablo_melee.iter().sum::<i32>(), 229);

    // 2. Open ranged (distance <= 25): Lightning Hose (action 5) has weight 5 for Uber Diablo vs 25 for regular Diablo.
    let mut area = boss_area(&data, CLASS_UBER_DIABLO, (112, 100), &[]);
    let target = player_unit(&area);
    let uber_open = measure_weights(&mut area, target, AT, true);
    let diablo_open = measure_weights(&mut area, target, AT, false);
    assert_eq!(uber_open[5], 5);
    assert_eq!(diablo_open[5], 25);

    // 3. Far range (0x55 < dist <= 0x69): Uber Diablo measures distance from itself and chases (w[1]=50, w[12]=20),
    //    whereas regular Diablo measures weighted distance from home and suppresses chase (w[1]=0, w[12]=10).
    let mut area = boss_area(&data, CLASS_UBER_DIABLO, (190, 100), &[]);
    area.st.map.rooms[0] = RoomGrid::new(0, 0, 260, 200, false);
    let target = player_unit(&area);
    // Home is near the player (weighted distance ~10 <= 0x55), while boss-to-player distance is 90 (> 0x55, <= 0x69).
    let uber_far_from_self = measure_weights(&mut area, target, (180, 100), true);
    assert_eq!(uber_far_from_self[1], 50);
    assert_eq!(uber_far_from_self[12], 20);
    assert_eq!(uber_far_from_self[14], 0);
    // With home at boss position (distance 90 > 0x55), regular Diablo enters far branch with w[1]=0, w[12]=10.
    let diablo_far = measure_weights(&mut area, target, AT, false);
    assert_eq!(diablo_far[1], 0);
    assert_eq!(diablo_far[12], 10);
    assert_eq!(diablo_far[14], 0);

    // 4. Very far range (dist > 0x69): Uber Diablo chases (w[1]=60) and never leashes home (w[14]=0),
    //    whereas regular Diablo leashes home (w[14]=60) and never chases (w[1]=0).
    let mut area = boss_area(&data, CLASS_UBER_DIABLO, (215, 100), &[]);
    area.st.map.rooms[0] = RoomGrid::new(0, 0, 260, 200, false);
    let target = player_unit(&area);
    let uber_very_far = measure_weights(&mut area, target, AT, true);
    let diablo_very_far = measure_weights(&mut area, target, AT, false);
    assert_eq!(uber_very_far[1], 60);
    assert_eq!(uber_very_far[14], 0);
    assert_eq!(diablo_very_far[1], 0);
    assert_eq!(diablo_very_far[14], 60);

    // 5. Blocked line-of-sight at very far range: Uber Diablo chases (w[1]=60, w[14]=0) vs regular Diablo leashing (w[14]=60).
    // Place a wall cell between boss (100, 100) and player (215, 100).
    let wall = (100 * 260 + 150) as usize;
    area.st.map.rooms[0].cells[wall] = 0x0004;
    let uber_blocked_very_far = measure_weights(&mut area, target, AT, true);
    let diablo_blocked_very_far = measure_weights(&mut area, target, AT, false);
    assert_eq!(uber_blocked_very_far[1], 60);
    assert_eq!(uber_blocked_very_far[14], 0);
    assert_eq!(diablo_blocked_very_far[1], 0);
    assert_eq!(diablo_blocked_very_far[14], 60);
}
