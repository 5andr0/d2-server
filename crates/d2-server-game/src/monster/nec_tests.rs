//! Necromancer summons, curses and corpse skills.
//!
//! Use installed skill rows and fixed seeds to check damage rolls and state transitions.

use std::collections::BTreeMap;

use super::skill_nec::{self, NecEvent};
use super::skill_sor::Other;
use super::summon::{self, SummonEvent};
use super::*;
use crate::monster::ai::UNIT_MONSTER;

const NECRO: UnitId = 0;

/// Prints the installed Necromancer skill rows (66..=95) and the Amazon summons (28, 32).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_installed_necromancer_rows() {
    let rules = &shared().rules;
    for id in [28usize, 32].into_iter().chain(66..=95) {
        println!("skill {id} {:?}", rules.skills[id]);
    }
    println!("summon {:?}", rules.summon);
    for (i, row) in rules.summon.pet_types.iter().enumerate() {
        println!("pettype {i} {row:?}");
    }
}

// ---- CPU vectors ----

/// Roll Corpse Explosion between percentages of corpse life, then scale down for a lower-level
/// caster before splitting elemental damage. At life 2048 the 60–100% range starts at 1228 with
/// width 820. The first draw adds 719 for 1947 damage, or 973 at half level. The second adds 103,
/// yielding two truncated halves of 665.
#[test]
fn nec_corpse_explosion_roll_vectors() {
    let mut seed = Seed::from_words(5, 666);
    assert_eq!(skill_nec::corpse_explosion_roll(&mut seed, 2048, [60, 100, 0], 10, 10, false), (1947, 0, 1947));
    assert_eq!(seed.words(), (367056499, 2));
    let mut seed = Seed::from_words(5, 666);
    assert_eq!(skill_nec::corpse_explosion_roll(&mut seed, 2048, [60, 100, 0], 5, 10, false), (973, 0, 973));
    let mut seed = Seed::from_words(9, 666);
    assert_eq!(skill_nec::corpse_explosion_roll(&mut seed, 2048, [60, 100, 50], 10, 10, true), (1331, 665, 665));
    assert_eq!(seed.words(), (3237681543, 3));
}

/// Dim Vision, Terror and Taunt select AI modes 10, 11 and 12 respectively. Other states use zero.
#[test]
fn nec_curse_tables_follow_the_source() {
    assert_eq!([23, 56, 27, 9].map(skill_nec::ai_special_from_state), [10, 11, 12, 0]);
    assert_eq!([23, 56, 27, 9, 55].map(skill_nec::registers_expire), [true, true, false, false, false]);
    for k in 0..12 {
        let d2 = skill_nec::BONE_PRISON_DX[k].pow(2) + skill_nec::BONE_PRISON_DY[k].pow(2);
        assert!(matches!(d2, 17 | 18), "point {k}: {d2}");
    }
}

// ---- area checks (installed rows, CPU) ----

/// Give the idle zombie fixture configurable life, installed state flags and AI switching support.
fn nec_rules(hp: i16) -> Rules {
    let mut rules = monster_rules(0, [hp; 3]);
    rules.states = super::sorc::installed_states().clone();
    rules.class.mdt[0] |= 4;
    rules.ai.mdt[0] |= 4;
    rules.class.flags[2] |= 1;
    rules.class.flags2 |= (1 << 7) | (1 << 8) | (1 << 9);
    rules
}

fn nec_levels() -> BTreeMap<i32, i32> {
    (66..=95).map(|s| (s, 1)).collect()
}

/// The Necromancer (class 2, unit 0) at (100, 100), every Necromancer skill at level 1, no
/// weapon (`NESCHTH`), and fixture zombies (guids 0x20..) at `zombies`.
fn nec_area(hp: i16, zombies: &[(i32, i32)]) -> (Area, Vec<UnitId>) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = 2;
    let game = crate::egress::frame::Game { clients: vec![client], ..Default::default() };
    let spawns: Vec<SpawnSpec> = zombies
        .iter()
        .enumerate()
        .map(|(k, &(x, y))| SpawnSpec { guid: ZOMBIE_GUID + k as u32, x, y, seed: (0x1357 + k as u32, 666), room: 1, class: None, creation_level: None })
        .collect();
    let mut area = Area::new(nec_rules(hp), &game, &[archer_spec()], &spawns);
    let i = shared();
    area.st.combat.rules = Some(i.rules.clone());
    area.st.units[NECRO as usize].class = 2;
    // The host places the player in room 1 (`HostClient::room`); `Area::new` takes it from the
    // client the TCP host fills.
    area.st.units[NECRO as usize].room = Some(1);
    area.st.combat.arms.insert(NECRO, ctables::arms(&i.anim, 2, None, None));
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
    area.st.combat.skill_levels.insert(NECRO, nec_levels());
    let ids = (0..zombies.len())
        .map(|k| area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID + k as u32).unwrap() as UnitId)
        .collect();
    (area, ids)
}

fn do_at(area: &mut Area, skill: i32, at: (i32, i32)) {
    area.st.units[NECRO as usize].target = None;
    area.st.combat.sorc.cursor.insert(NECRO, at);
    area.with_ctx(|ctx| ctx.nec_do(NECRO, skill, 1));
}

/// The start function (when the row has one), then the do function on success.
fn do_on(area: &mut Area, skill: i32, target: UnitId) -> bool {
    area.st.units[NECRO as usize].target = Some(target);
    let has_start = shared().rules.skills[skill as usize].srvstfunc != 0;
    let ok = !has_start || area.with_ctx(|ctx| ctx.nec_start(NECRO, skill, 1));
    if ok {
        area.with_ctx(|ctx| ctx.nec_do(NECRO, skill, 1));
    }
    ok
}

/// Kill the target with the Necromancer and finish its death animation. The TCP encounter runs the
/// animation itself.
fn kill(area: &mut Area, unit: UnitId) {
    area.with_ctx(|ctx| ctx.kill_monster_by(unit, Some(NECRO), false));
    area.st.units[unit as usize].mode = mode::DEAD;
}

fn calc(area: &mut Area, skill: i32, offset: i32) -> i32 {
    area.with_ctx(|ctx| ctx.skill_calc_value(NECRO, offset, skill, 1))
}

fn spawns_of(area: &Area, class: i32) -> usize {
    area.st.combat.summon.log.iter().filter(|e| matches!(e, SummonEvent::Spawn { class: c, .. } if *c == class)).count()
}

fn launched_in(area: &Area, id: usize) -> usize {
    area.st.combat.events.iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == id)).count()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_curse_visits_the_target_rooms_and_links_players_newest_first() {
    check_curse_order(60, |ctx| ctx.nec_do(2, 87, 3));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn random_curse_visits_the_target_rooms_and_links_players_newest_first() {
    let skill = shared().rules.skills.iter().position(|row| row.srvdofunc == 112).unwrap() as i32;
    check_curse_order(19, |ctx| {
        // The second random curse is Weaken.
        ctx.um(2).seed = Seed::from_words(0, 1);
        assert!(ctx.mon_do(2, skill, 3));
    });
}

fn check_curse_order(state: u32, cast: impl Fn(&mut Ctx<'_>)) {
    use crate::path::CollisionMap;

    // The caster in room 0 aims into room 1. Only the target room neighbors room 2.
    for (observer_room, reenter, order) in [(1, false, [1, 0]), (1, true, [0, 1]), (2, true, [1, 0])] {
        let mut map = CollisionMap::default();
        for (x, width) in [(90, 8), (98, 4), (102, 8)] {
            map.add_room(RoomGrid::new(x, 90, width, 20, false));
        }
        map.adjacent = vec![vec![0, 1], vec![2, 1, 0], vec![1, 2]];
        let mut observer = observer_client(0xFFFF).client;
        observer.room = Some(observer_room);
        observer.unit.as_mut().unwrap().position = if observer_room == 1 { (100, 102) } else { (102, 100) };
        let mut game = Game { clients: vec![placed_archer(), observer], ..Default::default() };
        let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 95, y: 100, room: 0, class: None, creation_level: None, seed: (1, 2) };
        let players = [archer_spec(), observer_spec()];
        let mut area = Area::with_map(nec_rules(200), vec![], &game, &players, &[spawn], Default::default(), map);
        area.st.map_rooms = true;
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.units[2].target = Some(0);
        if reenter {
            area.st.units[0].sync_player_room(None);
            area.st.units[0].sync_player_room(Some(1));
        }
        area.clear_update_data();
        area.with_game_ctx(Some(&mut game), |ctx| cast(ctx));
        let [first, second] = order.map(|id: usize| &area.st.units[id]);
        assert!(first.state(state) && second.state(state));
        assert!(first.update_link != 0 && first.update_link < second.update_link);
    }
}

/// Cast level-one curses at the cursor and check affected zombies within the aura radius.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nec_curses_mark_the_zombies_in_range() {
    let rules = &shared().rules;
    let mut fails = Vec::new();
    for skill in [66, 71, 72, 76, 77, 82, 87, 91] {
        let (mut area, z) = nec_area(200, &[(104, 100), (105, 102), (107, 104), (130, 100)]);
        let fire = 39;
        area.st.units[z[0] as usize].set(fire, 100);
        let row = rules.skills[skill as usize].clone();
        let range = calc(&mut area, skill, row.aurarangecalc);
        let mut length = calc(&mut area, skill, row.auralencalc);
        if skill_nec::registers_expire(row.auratargetstate) {
            length /= rules.summon.curse_divisor[0].max(1);
        }
        // Include the zombie's walk speed modifier under the curse.
        let before = if row.aurastat[0] >= 0 { area.st.units[z[0] as usize].stat(row.aurastat[0] as u32) } else { 0 };
        do_at(&mut area, skill, (104, 100));
        let state = row.auratargetstate as u32;
        for (k, &unit) in z.iter().enumerate() {
            let pos = area.st.units[unit as usize].pos;
            let inside = (pos.0 - 104).pow(2) + (pos.1 - 100).pow(2) <= range * range;
            if area.st.units[unit as usize].states.get(state) != inside {
                fails.push(format!("skill {skill}: zombie {k} at {pos:?} range {range} state {state} inside {inside}"));
            }
        }
        let curses: Vec<i32> = area.st.combat.nec_log.iter().filter_map(|e| if let NecEvent::Curse { duration, .. } = e { Some(*duration) } else { None }).collect();
        if curses.is_empty() || curses.iter().any(|&d| d != length) {
            fails.push(format!("skill {skill}: durations {curses:?} want {length}"));
        }
        if row.aurastat[0] >= 0 {
            let id = row.aurastat[0] as u32;
            let value = calc(&mut area, skill, row.aurastatcalc[0]);
            let base = before;
            let want = if id == fire && value <= 0 { base + value / 5 } else { base + value };
            let got = area.st.units[z[0] as usize].stat(id);
            if got != want {
                fails.push(format!("skill {skill}: stat {id} {got} want {want} (calc {value})"));
            }
        }
        let events: Vec<(u8, i32)> = area.st.combat.sorc.unit_events.get(&z[0]).map(|l| l.iter().map(|e| (e.kind, e.func)).collect()).unwrap_or_default();
        match skill {
            76 => {
                if !events.contains(&(5, 4)) {
                    fails.push(format!("iron maiden events {events:?}"));
                }
                let before = area.st.events.len();
                let mut dealt = Damage { phys: 0x1000, ..Damage::default() };
                area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, z[0], Other::Unit(NECRO), Some(&mut dealt)));
                let back: Vec<(UnitId, i32)> =
                    area.st.events[before..].iter().filter_map(|e| if let Event::Hit { attacker: 0, victim, damage, .. } = e { Some((*victim, *damage)) } else { None }).collect();
                if back.first().map(|b| b.0) != Some(z[0]) {
                    fails.push(format!("iron maiden thorns {back:?}"));
                }
            }
            82 => {
                if !events.contains(&(1, 5)) || !events.contains(&(2, 5)) {
                    fails.push(format!("life tap events {events:?}"));
                }
                let pct = calc(&mut area, skill, row.calc[0]);
                area.st.units[NECRO as usize].set(stat::HITPOINTS, 0x100);
                let mut taken = Damage { phys: 0x1000, ..Damage::default() };
                area.st.combat.overlays.clear();
                area.with_ctx(|ctx| ctx.dispatch_sorc_events(1, z[0], Other::Unit(NECRO), Some(&mut taken)));
                let overlay = (row.prgoverlay > 0).then_some(row.prgoverlay as u16);
                assert_eq!(area.st.combat.overlays.get(&NECRO).copied(), overlay);
                assert!(!area.st.combat.overlays.contains_key(&z[0]));
                let hp = area.st.units[NECRO as usize].stat(stat::HITPOINTS);
                let max = area.st.units[NECRO as usize].stat(stat::MAXHP);
                let want = (0x100 + apply_percent(0x1000, pct, 100)).min(max);
                if hp != want {
                    fails.push(format!("life tap heal {hp} want {want} (pct {pct})"));
                }
            }
            71 => {
                let index = area.st.units[z[0] as usize].states.by_state(state);
                if let Some(index) = index {
                    area.with_ctx(|ctx| ctx.remove_stat_list(z[0], index));
                }
                if index.is_none() || area.st.units[z[0] as usize].states.get(state) {
                    fails.push(format!("dim vision expire {index:?}"));
                }
            }
            _ => {}
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

const CORPSE: UnitId = 2;

fn paired_corpse_area() -> Area {
    let mut game = Game { clients: vec![placed_archer(), observer_client(u16::MAX).client], ..Default::default() };
    for client in &mut game.clients {
        client.class = 2;
        client.room = Some(0);
        let vitals = client.unit.as_mut().unwrap();
        vitals.mana = 100 << 8;
        vitals.max_mana = vitals.mana;
    }
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 100, seed: (7, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(nec_rules(4), &game, &[archer_spec(), observer_spec()], &[spawn]);
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
    kill(&mut area, CORPSE);
    for player in [0, 1] {
        area.st.combat.arms.insert(player, ctables::arms(&shared().anim, 2, None, None));
    }
    area
}

/// Keep the casters fixed so only the insertion order of the two action timers changes.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nec_equal_frame_corpse_explosion_and_raise_skeleton_follow_cast_order() {
    let mana = |area: &Area| [0usize, 1].map(|client| area.st.units[client].stat(cstat::MANA));
    for order in [[1usize, 0], [0, 1]] {
        let mut area = paired_corpse_area();
        let mut paid = mana(&area);
        for client in order {
            let (skill, cost) = [(74, 34), (70, 25)][client];
            let player = client as UnitId;
            area.st.combat.skill_levels.insert(player, BTreeMap::from([(skill, 20)]));
            area.select_skill(client, skill, false);
            let walk = area.with_ctx(|ctx| ctx.player_attack_hand(client, 0x0E, UNIT_MONSTER, ZOMBIE_GUID));
            assert!(walk.is_none());
            assert_eq!(area.st.units[client].mode, pmode::CAST);
            assert_eq!(area.st.units[client].target, Some(CORPSE));
            paid[client] -= cost << 8;
            assert_eq!(mana(&area), paid, "start skill {skill}, order {order:?}");
        }
        let release = area.st.frame as i32 + 8;
        for player in [0, 1] {
            assert_eq!(area.timers.pending_frame(TimerFamily::Player, &player, EVENT_MODE_CHANGE), release);
        }
        assert!(!area.st.units[CORPSE as usize].state(104));
        assert!(!area.st.combat.summon.freed.contains(&CORPSE));
        assert_eq!(spawns_of(&area, 363), 0);

        // Dispatch only player timers to isolate release costs from mana regeneration.
        area.st.frame = release as u32;
        area.dispatch_timer_families(release, &[TimerFamily::Player]);
        for player in [0, 1] {
            assert_eq!(area.timers.pending_frame(TimerFamily::Player, &player, EVENT_MODE_CHANGE), 0);
        }
        assert_eq!(mana(&area), paid, "release order {order:?}");
        let raised = order[0] == 1;
        let summon = &area.st.combat.summon;
        assert_eq!(summon.freed.contains(&CORPSE), raised);
        assert_eq!(area.st.units[CORPSE as usize].state(104), !raised);
        assert_eq!(spawns_of(&area, 363), usize::from(raised));
        if raised {
            assert!(summon.log.iter().any(|e| matches!(e, SummonEvent::Spawn { owner: 1, class: 363, .. })));
        }
    }
}

/// Cast one frame apart so both players pay while the same corpse is eligible.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nec_corpse_casts_clear_only_removed_targets_at_the_action_frame() {
    const SKILLS: [i32; 5] = [70, 80, 74, 83, 95];
    for first in SKILLS {
        for second in SKILLS {
            let mut area = paired_corpse_area();
            for (client, skill) in [first, second].into_iter().enumerate() {
                let player = client as UnitId;
                area.st.frame = client as u32;
                area.st.combat.skill_levels.insert(player, BTreeMap::from([(skill, 1)]));
                area.select_skill(client, skill, false);
                let walk = area.with_ctx(|ctx| ctx.player_attack_hand(client, 0x0E, UNIT_MONSTER, ZOMBIE_GUID));
                assert!(walk.is_none());
                assert_eq!(area.st.units[client].mode, pmode::CAST, "skill {skill}");
                assert_eq!(area.st.units[client].target, Some(CORPSE));
                assert!(area.st.units[client].stat(cstat::MANA) < 100 << 8);
            }
            let mana = area.st.units[1].stat(cstat::MANA);
            let marker = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
            assert!(marker > 1);
            assert_eq!(area.timers.pending_frame(TimerFamily::Player, &1, EVENT_MODE_CHANGE), marker + 1);
            area.st.frame = marker as u32;
            area.dispatch_timer_families(marker, &[TimerFamily::Player]);
            let corpse = &area.st.units[CORPSE as usize];
            let removed = matches!(first, 70 | 80);
            assert_eq!(area.st.combat.summon.freed.contains(&CORPSE), removed);
            match first {
                70 | 80 => assert_eq!(spawns_of(&area, if first == 70 { 363 } else { 364 }), 1),
                74 => assert!(corpse.state(104)),
                83 => assert!(corpse.state(118)),
                95 => assert!(corpse.state(summon::STATE_REVIVE)),
                _ => unreachable!(),
            }
            assert_eq!(area.st.units[1].target, Some(CORPSE));
            let seed = corpse.seed.clone();
            let effects = |area: &Area| {
                let combat = &area.st.combat;
                (combat.nec_log.len(), combat.summon.log.len(), combat.flights.len())
            };
            let before = effects(&area);
            area.st.frame += 1;
            area.dispatch_timer_families(marker + 1, &[TimerFamily::Player]);
            assert_eq!(area.st.units[1].target, (!removed).then_some(CORPSE), "{first} then {second}");
            assert_eq!(area.st.units[1].stat(cstat::MANA), mana);
            assert_eq!(area.st.units[CORPSE as usize].seed, seed);
            assert_eq!(effects(&area), before, "{first} then {second}");
        }
    }
}

/// Start each level-one corpse or summon skill in a fresh area. Check corpse consumption, pet
/// ownership and replacement.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nec_corpse_and_summon_skills_on_the_area() {
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();

    for (skill, class) in [(70, 363), (80, 364)] {
        let (mut area, z) = nec_area(4, &[(104, 100), (106, 100)]);
        if do_on(&mut area, skill, z[1]) {
            fails.push(format!("skill {skill}: started on a live zombie"));
        }
        kill(&mut area, z[0]);
        let hp = area.st.units[NECRO as usize].stat(stat::HITPOINTS);
        if !do_on(&mut area, skill, z[0]) || !area.st.combat.summon.freed.contains(&z[0]) || spawns_of(&area, class) != 1 {
            fails.push(format!("skill {skill}: raise {:?} {:?}", area.st.combat.summon.log, unported_area(&area)));
        }
        if area.st.units[NECRO as usize].stat(stat::HITPOINTS) != hp {
            fails.push(format!("skill {skill}: the Necromancer paid a blood cost"));
        }
        if do_on(&mut area, skill, z[0]) {
            fails.push(format!("skill {skill}: a freed corpse was raised twice"));
        }
        let at = area.st.combat.summon.log.iter().find_map(|e| if let SummonEvent::Spawn { at, .. } = e { Some(*at) } else { None });
        if at != Some((104, 100)) {
            fails.push(format!("skill {skill}: spawned at {at:?}"));
        }
    }

    let (mut area, z) = nec_area(4, &[(104, 100)]);
    area.st.units[NECRO as usize].class = 3;
    kill(&mut area, z[0]);
    let max = area.st.units[NECRO as usize].stat(stat::MAXHP);
    let hp = area.st.units[NECRO as usize].stat(stat::HITPOINTS);
    do_on(&mut area, 70, z[0]);
    let cost: Vec<i32> = area.st.combat.nec_log.iter().filter_map(|e| if let NecEvent::BloodCost { damage, .. } = e { Some(*damage) } else { None }).collect();
    if cost != vec![max / 8] || area.st.units[NECRO as usize].stat(stat::HITPOINTS) >= hp {
        fails.push(format!("blood cost {cost:?} hp {hp} -> {}", area.st.units[NECRO as usize].stat(stat::HITPOINTS)));
    }

    let (mut area, z) = nec_area(4, &[(104, 100)]);
    kill(&mut area, z[0]);
    let mut seed = area.st.units[z[0] as usize].seed.clone();
    if !do_on(&mut area, 95, z[0]) {
        fails.push(format!("revive refused {:?}", unported_area(&area)));
    }
    let u = &area.st.units[z[0] as usize];
    let scaled = crate::monster::live::level_scaled(&area.st.rules, area.st.rules.multiplayer, u.stat(stat::LEVEL), 1);
    let want = ((seed.draw_below(scaled.max_hp - scaled.min_hp + 1) as i32) + scaled.min_hp) << 8;
    let revived = area.st.combat.nec_log.iter().find_map(|e| if let NecEvent::Revive { hp, .. } = e { Some(*hp) } else { None });
    let alignment = area.st.combat.summon.alignment.get(&z[0]).copied();
    if revived != Some(want) || u.mode != mode::NEUTRAL || !u.states.get(summon::STATE_REVIVE) || alignment != Some(1) {
        fails.push(format!("revive hp {revived:?} want {want} mode {} align {alignment:?} {:?}", u.mode, area.st.combat.summon.log));
    }
    // Revive sends friendly alignment in 0xA8 with state 105 and stat 172 set to 2.
    if !u.states.get(105) || u.stat(172) != 2 {
        fails.push(format!("revive alignment list: state {} stat {}", u.states.get(105), u.stat(172)));
    }

    let (mut area, z) = nec_area(200, &[(104, 100), (105, 100), (140, 100)]);
    kill(&mut area, z[0]);
    let row = rules.skills[74].clone();
    let calc3 = [0, 1, 2].map(|k| calc(&mut area, 74, row.calc[k]));
    let life = {
        let u = &area.st.units[z[0] as usize];
        let s = crate::monster::live::level_scaled(&area.st.rules, area.st.rules.multiplayer, u.stat(stat::LEVEL), 1);
        (s.min_hp + s.max_hp) << 7
    };
    let mut seed = area.st.units[z[0] as usize].seed.clone();
    let clvl = area.st.units[NECRO as usize].stat(stat::LEVEL);
    let tlvl = area.st.units[z[0] as usize].stat(stat::LEVEL);
    let (total, _, phys) = skill_nec::corpse_explosion_roll(&mut seed, life, calc3, clvl, tlvl, row.etype != 0);
    let before = area.st.events.len();
    if !do_on(&mut area, 74, z[0]) {
        fails.push("corpse explosion refused".into());
    }
    let logged = area.st.combat.nec_log.iter().find_map(|e| if let NecEvent::CorpseExplosion { damage, phys, .. } = e { Some((*damage, *phys)) } else { None });
    let victims: Vec<UnitId> = area.st.events[before..].iter().filter_map(|e| if let Event::Hit { attacker: 0, victim, .. } = e { Some(*victim) } else { None }).collect();
    if logged != Some((total, phys)) || !victims.contains(&z[1]) || victims.contains(&z[2]) || !area.st.units[z[0] as usize].states.get(104) {
        fails.push(format!("corpse explosion {logged:?} want {:?} victims {victims:?}", (total, phys)));
    }

    let (mut area, _) = nec_area(200, &[(130, 100)]);
    for (skill, class) in [(75, 289), (85, 290), (94, 292)] {
        do_at(&mut area, skill, (97, 100));
        if spawns_of(&area, class) != 1 {
            fails.push(format!("golem {skill}: {:?} {:?}", area.st.combat.summon.log, unported_area(&area)));
        }
    }
    let pets: Vec<(u8, u8)> = area.st.combat.summon.log.iter().filter_map(|e| if let SummonEvent::Pet { action, pet_type, .. } = e { Some((*action, *pet_type)) } else { None }).collect();
    // Replacing a golem sends two GUID-only 0x7A removals, one for the pet list and one for the
    // owner link, before adding the new type-3 pet.
    if pets != vec![(1, 3), (0, 0), (0, 0), (1, 3), (0, 0), (0, 0), (1, 3)] {
        fails.push(format!("golem pets {pets:?}"));
    }

    let (mut area, z) = nec_area(200, &[(110, 100)]);
    do_at(&mut area, 78, (100, 106));
    let maker = rules.skills[78].srvmissile[1] as usize;
    if spawns_of(&area, 344) != 1 || launched_in(&area, maker) != 2 {
        fails.push(format!("bone wall {:?} makers {}", area.st.combat.summon.log, launched_in(&area, maker)));
    }
    if !do_on(&mut area, 88, z[0]) || spawns_of(&area, 344) != 13 {
        fails.push(format!("bone prison {} pieces", spawns_of(&area, 344)));
    }

    let (mut area, z) = nec_area(4, &[(104, 100)]);
    kill(&mut area, z[0]);
    let id = rules.skills[83].srvmissile[1] as usize;
    if !do_on(&mut area, 83, z[0]) || !area.st.units[z[0] as usize].states.get(118) || launched_in(&area, id) == 0 {
        fails.push(format!("poison explosion launches {}", launched_in(&area, id)));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

fn unported_area(area: &Area) -> Vec<&'static str> {
    area.st.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect()
}

/// Confuse changes nearby zombies to neutral until expiry. Attract redirects hostile zombies to the
/// neutral target. Bone Armor absorbs physical damage until depleted. Clay Golem slows a hit monster
/// for 750 frames with a 90% cap.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nec_switch_ai_armor_and_slow() {
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();
    let (mut area, z) = nec_area(200, &[(104, 100), (105, 100), (130, 100)]);
    do_at(&mut area, 81, (104, 100));
    let switch = area.st.combat.summon.switch_ai.clone();
    if switch.get(&z[0]) != Some(&(3, 0)) || switch.contains_key(&z[2]) || area.st.combat.summon.alignment.get(&z[0]) != Some(&2) {
        fails.push(format!("confuse {switch:?} {:?}", area.st.combat.summon.alignment));
    }
    match area.st.units[z[0] as usize].states.by_state(59) {
        Some(index) => area.with_ctx(|ctx| ctx.remove_stat_list(z[0], index)),
        None => fails.push("confuse state".into()),
    }
    area.with_ctx(|ctx| ctx.clear_switch_ai(z[0]));
    if area.st.combat.summon.alignment.get(&z[0]) != Some(&0) || area.st.combat.summon.switch_ai.contains_key(&z[0]) {
        fails.push("confuse expire".into());
    }

    let (mut area, z) = nec_area(200, &[(104, 100), (105, 100), (130, 100)]);
    do_on(&mut area, 86, z[0]);
    let guid = area.st.units[z[0] as usize].guid;
    let switch = area.st.combat.summon.switch_ai.clone();
    if area.st.combat.summon.alignment.get(&z[0]) != Some(&2) || !area.st.units[z[0] as usize].states.get(57) {
        fails.push(format!("attract target {:?}", area.st.combat.summon.alignment));
    }
    let range = calc(&mut area, 86, rules.skills[86].aurarangecalc);
    if range >= 1 && switch.get(&z[1]) != Some(&(2, guid as u32)) {
        fails.push(format!("attract switch {switch:?} range {range}"));
    }

    let (mut area, z) = nec_area(200, &[(104, 100)]);
    area.with_ctx(|ctx| ctx.sorc_do(NECRO, 68, 1));
    let pool = calc(&mut area, 68, rules.skills[68].aurastatcalc[0]);
    if !area.st.units[NECRO as usize].states.get(14) || pool <= 0 {
        fails.push(format!("bone armor state, pool {pool}"));
    }
    let mut hit = Damage { phys: pool / 2, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(11, NECRO, Other::Unit(z[0]), Some(&mut hit)));
    let mut rest = Damage { phys: pool, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(11, NECRO, Other::Unit(z[0]), Some(&mut rest)));
    let log: Vec<(i32, i32)> = area.st.combat.nec_log.iter().filter_map(|e| if let NecEvent::BoneArmor { absorbed, left, .. } = e { Some((*absorbed, *left)) } else { None }).collect();
    let first = pool / 2;
    if hit.phys != 0 || rest.phys != first || log != vec![(first, pool - first), (pool - first, 0)] || area.st.units[NECRO as usize].states.get(14) {
        fails.push(format!("bone armor {log:?} phys {} {} pool {pool}", hit.phys, rest.phys));
    }

    let (mut area, z) = nec_area(200, &[(104, 100)]);
    do_at(&mut area, 75, (98, 100));
    let golem = area.st.combat.summon.log.iter().find_map(|e| if let SummonEvent::Spawn { unit, .. } = e { Some(*unit) } else { None });
    match golem {
        Some(golem) => {
            let slow = area.st.units[golem as usize].stat(150);
            // Include the zombie's walk speed modifier under the slow.
            let velocity = area.st.units[z[0] as usize].stat(67);
            let mut dealt = Damage { phys: 0x100, ..Damage::default() };
            area.with_ctx(|ctx| ctx.dispatch_sorc_events(1, golem, Other::Unit(z[0]), Some(&mut dealt)));
            let events: Vec<(u8, i32)> = area.st.combat.sorc.unit_events.get(&golem).map(|l| l.iter().map(|e| (e.kind, e.func)).collect()).unwrap_or_default();
            let zombie = &area.st.units[z[0] as usize];
            if slow <= 0 || !zombie.states.get(24) || zombie.stat(67) != velocity - slow.min(90) {
                fails.push(format!("clay golem slow {slow} events {events:?} state {} velocity {}", zombie.states.get(24), zombie.stat(67)));
            }
        }
        None => fails.push("no clay golem".into()),
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

// ---- TCP: a scripted Necromancer against live zombies ----

#[derive(Clone, Copy)]
enum Step {
    /// 0x06 on a monster guid.
    Unit(u16, u32),
    /// 0x05 at a point.
    At(u16, i32, i32),
}

impl Step {
    fn skill(self) -> u16 {
        match self {
            Step::Unit(s, _) | Step::At(s, _, _) => s,
        }
    }
}

/// One scripted session: the Necromancer (class 2, mana 1000, every skill at level 1) selects
/// each step's skill (0x3C) and casts it one frame later, steps 25 frames apart from frame 90;
/// the idle observer reads the whole stream. Fixture zombies of [`nec_rules`] with life `hp`.
fn nec_session(steps: &[Step], zombies: &[(u32, i32, i32)], hp: i16) -> (Vec<Vec<u8>>, Vec<Vec<u8>>, EncounterReport) {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, hp, None);
    config.rules = nec_rules(hp);
    config.frames = 100 + 25 * steps.len() as u32 + 60;
    config.spawns = zombies.iter().map(|&(guid, x, y)| SpawnSpec { guid, x, y, seed: (guid ^ 0x1357_9BDF, 666), room: 1, class: None, creation_level: None }).collect();
    let client = &mut config.clients[0].client;
    client.class = 2;
    client.char_name = b"Necro".to_vec();
    let unit = client.unit.as_mut().unwrap();
    unit.mana = 1000 << 8;
    unit.max_mana = 1000 << 8;
    let mut script = logon(2, b"Necro");
    config.commands.clear();
    for (k, step) in steps.iter().enumerate() {
        let frame = 90 + 25 * k as u32;
        config.commands.push((frame, Command::SelectSkill { client: 0 }));
        script.push(0x3C);
        script.extend(step.skill().to_le_bytes());
        script.extend(0x8000u16.to_le_bytes());
        script.extend(u32::MAX.to_le_bytes());
        match *step {
            Step::Unit(_, guid) => {
                config.commands.push((frame + 1, Command::LeftSkillOnUnit { client: 0 }));
                script.push(0x06);
                script.extend(1u32.to_le_bytes());
                script.extend(guid.to_le_bytes());
            }
            Step::At(_, x, y) => {
                config.commands.push((frame + 1, Command::LeftSkillOnLocation { client: 0 }));
                script.push(0x05);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
            }
        }
    }
    let (necro, observer, report) = serve_script(config, script, move |area| {
        let i = shared();
        area.st.combat.rules = Some(i.rules.clone());
        area.st.units[NECRO as usize].class = 2;
        area.st.combat.arms.insert(NECRO, ctables::arms(&i.anim, 2, None, None));
        area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
        area.st.combat.skill_levels.insert(NECRO, nec_levels());
    });
    (packets(&necro), packets(&observer), report)
}

/// The observer's 0x4C / 0x4D casts of the Necromancer (guid 1) with the skill.
fn nec_casts(observer: &[Vec<u8>], skill_id: u16) -> usize {
    observer.iter().filter(|p| matches!(p[0], 0x4C | 0x4D) && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill_id.to_le_bytes()).count()
}

fn state_on_wire(observer: &[Vec<u8>], unit_type: u8, guid: u32, state: u8) -> bool {
    observer.iter().any(|p| {
        p.len() >= 7 && p[1] == unit_type && p[2..6] == guid.to_le_bytes() && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state))
    })
}

/// A scripted Necromancer over TCP in one session (one launch): it curses the live fixture
/// zombies (Amplify Damage, Weaken, Decrepify, Lower Resist, Iron Maiden, Life Tap, Dim Vision,
/// Terror, Confuse, Attract), imprisons one (Bone Prison), kills four with Teeth and Bone
/// Spear, raises a skeleton and a skeletal mage from two corpses, revives the third, explodes
/// the fourth, summons the three golems, a Bone Wall, Bone Armor, Poison Nova, Bone Spirit and
/// Poison Dagger, and casts Poison Explosion on the Bone Spirit's kill. The idle observer
/// receives every cast (0x4C on a unit, 0x4D at a point), the curse states (0xA7/0xA8), the
/// 0x7A pet packets of the raised, revived and golem pets, and the summons' units and AI
/// output. Verdicts are collected before the assertion.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn necromancer_raises_curses_and_casts_over_tcp() {
    use Step::{At, Unit};
    const A: u32 = 0x20;
    const B: u32 = 0x21;
    const C: u32 = 0x22;
    const D: u32 = 0x23;
    const E: u32 = 0x24;
    const F: u32 = 0x25;
    // G, H and I stand clear of the area damage; with life 1 every zombie dies at its first
    // hit, so the unit-target attacks (Poison Dagger next to the Necromancer, Bone Spirit)
    // run before the damage steps.
    const G: u32 = 0x26;
    const H: u32 = 0x27;
    const I: u32 = 0x28;
    let zombies = [(A, 104, 100), (B, 104, 102), (C, 106, 100), (D, 106, 102), (E, 120, 100), (F, 112, 108), (G, 101, 99), (H, 110, 92), (I, 116, 92)];
    let steps = [
        At(66, 105, 101),
        At(72, 105, 101),
        At(87, 105, 101),
        At(91, 105, 101),
        Unit(76, A),
        Unit(82, A),
        Unit(73, G),
        Unit(93, H),
        Unit(93, I),
        At(71, 112, 108),
        At(77, 112, 108),
        Unit(81, F),
        Unit(86, D),
        Unit(88, E),
        At(67, 105, 101),
        At(67, 105, 101),
        At(84, 106, 101),
        At(67, 105, 101),
        At(84, 105, 100),
        Unit(70, A),
        Unit(80, B),
        Unit(95, C),
        Unit(74, D),
        At(75, 97, 100),
        At(85, 97, 100),
        At(94, 97, 100),
        At(78, 100, 106),
        At(68, 100, 100),
        At(92, 100, 100),
        // E lies dead long before this step; F can still stand in the Poison Nova (frame 824).
        Unit(83, E),
    ];
    let (_necro, observer, report) = nec_session(&steps, &zombies, 1);
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            fails.push(what);
        }
    };
    let mut want: BTreeMap<u16, usize> = BTreeMap::new();
    for step in steps {
        *want.entry(step.skill()).or_default() += 1;
    }
    for (&skill, &n) in &want {
        let got = nec_casts(&observer, skill);
        check(got == n, format!("skill {skill}: {got} casts on the observer, want {n}"));
    }
    for (skill, guid) in [(66usize, A), (72, A), (87, A), (91, A), (76, A), (82, A), (71, F), (77, F), (81, F), (86, D)] {
        let state = rules.skills[skill].auratargetstate as u8;
        check(state_on_wire(&observer, 1, guid, state), format!("skill {skill}: state {state} of {guid:#x} on the wire"));
    }
    let summons: Vec<(i32, u32)> = report.summon_log.iter().filter_map(|e| if let SummonEvent::Spawn { class, guid, .. } = e { Some((*class, *guid)) } else { None }).collect();
    for class in [363, 364, 289, 290, 292] {
        let got = summons.iter().filter(|s| s.0 == class).count();
        check(got == 1, format!("class {class}: {got} spawns, want 1"));
    }
    // Count 12 prison pieces, one wall segment and half the calculated piece count from each wall
    // maker.
    let (mut calc_area, _) = nec_area(1, &[]);
    let length = calc(&mut calc_area, 78, rules.skills[78].calc[1]) / 2;
    let bone = summons.iter().filter(|s| s.0 == 344).count() as i32;
    check(bone == 13 + 2 * length, format!("bone wall + prison pieces {bone}, want {}", 13 + 2 * length));
    check(report.nec.iter().any(|e| matches!(e, NecEvent::Revive { .. })), "revive".into());
    check(report.nec.iter().any(|e| matches!(e, NecEvent::CorpseExplosion { .. })), "corpse explosion".into());
    let pets: Vec<(u8, u8)> = observer.iter().filter(|p| p[0] == 0x7A).map(|p| (p[1], p[2])).collect();
    for pet_type in [3, 4, 5, 6] {
        check(pets.contains(&(1, pet_type)), format!("0x7A add of pet type {pet_type}: {pets:?}"));
    }
    for &(class, guid) in summons.iter().filter(|s| matches!(s.0, 363 | 364 | 292)) {
        let seen = observer.iter().filter(|p| p.len() > 6 && p[1..].windows(4).any(|w| w == guid.to_le_bytes()) && p[0] != 0x7A).count();
        check(seen > 0, format!("summon {class} guid {guid:#x}: no unit packets"));
    }
    let launched = |id: usize| launches(&report).iter().filter(|l| l.1 == id).count();
    for (skill, slot) in [(67usize, 1usize), (84, 0), (93, 1), (92, 1), (83, 1), (78, 1)] {
        let id = rules.skills[skill].srvmissile[slot];
        check(id >= 0 && launched(id as usize) > 0, format!("skill {skill}: missile {id} not launched"));
    }
    check(state_on_wire(&observer, 0, ARCHER_GUID, 14), "bone armor state on the wire".into());
    let unported: BTreeMap<&str, usize> = unported(&report).into_iter().fold(BTreeMap::new(), |mut m, w| {
        *m.entry(w).or_default() += 1;
        m
    });
    let timeline: Vec<String> = report
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Kill { frame, victim, killer } => Some(format!("{frame}: kill {victim} by {killer}")),
            Event::Mode { frame, unit: 0, mode } if *frame >= 600 => Some(format!("{frame}: necro mode {mode}")),
            _ => None,
        })
        .collect();
    assert!(
        fails.is_empty(),
        "{}\ntimeline {timeline:?}\nmonsters {:?}\nsummons {:?}\nnec {:#?}\nunported {unported:#?}",
        fails.join("\n"),
        report.monsters,
        report.summon_log,
        report.nec
    );
}

#[path = "nec_release_tests.rs"]
mod release;
