//! Druid skills, transformed animation modes, summons and missile effects.

use super::*;

use std::collections::BTreeMap;

use super::skill_druid::{self, DruidEvent};
use super::skill_sor::{Other, SorcEvent};
use super::skill_pal::PalEvent;
use crate::monster::ai::UNIT_MONSTER;

/// Druid skill IDs run from Raven (221) to Hurricane (250).
const DRUID_SKILLS: std::ops::RangeInclusive<usize> = 221..=250;

/// Prints the installed Druid skill rows and their missiles.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_installed_druid_rows() {
    let rules = &shared().rules;
    let mut missiles = std::collections::BTreeSet::new();
    for id in DRUID_SKILLS.chain(296..=298) {
        let s = &rules.skills[id];
        println!("skill {id} sumskill {:?} sumskcalc {:?} aurafilter {} aurarange {} aurastat {:?} perdelay {}", s.sumskill, s.sumskcalc, s.aurafilter, s.aurarangecalc, s.aurastat, s.perdelay);
        println!(
            "skill {id} st {} do {} anim {} srvmissile {:?} aurastate {} auratargetstate {} summon {} pettype {} param {:?} flags {:#x} event {:?}/{:?}",
            s.srvstfunc, s.srvdofunc, s.anim, s.srvmissile, s.aurastate, s.auratargetstate, s.summon, s.pettype, s.param, s.flags, s.auraevent, s.auraeventfunc
        );
        missiles.extend(s.srvmissile.iter().filter(|&&m| m >= 0).map(|&m| m as usize));
    }
    let mut queue: Vec<usize> = missiles.iter().copied().collect();
    while let Some(m) = queue.pop() {
        let r = &rules.missiles[m];
        for n in r.sub_missile.iter().chain(&r.hit_sub_missile).filter(|&&n| n >= 0) {
            if missiles.insert(*n as usize) {
                queue.push(*n as usize);
            }
        }
    }
    for m in missiles {
        let r = &rules.missiles[m];
        println!("missile {m} do {} hit {} dmg {} param {:?} sub {:?} hitsub {:?} hitpar {} {} dparam {:?}", r.srv_do_func, r.srv_hit_func, r.srv_dmg_func, r.param, r.sub_missile, r.hit_sub_missile, r.hit_par1, r.hit_par2, r.d_param);
    }
}

// ---- CPU vectors ----

/// Map player modes to available monster animations. Missing run falls back to walk, skills to mode
/// 8, modes 5 and 7 to 4, block to 3 and remaining modes to idle.
#[test]
fn druid_validate_anim_mode_vectors() {
    let all = |_: usize| true;
    for (player, monster) in skill_druid::PLAYER_TO_MONSTER_MODE.iter().enumerate() {
        assert_eq!(skill_druid::validate_anim_mode(player, all), *monster);
    }
    // Cast (10 -> SC 7) without SC falls to A1 (4); Skill3 (15 -> S4 0xA) to S2 (8), then 1.
    assert_eq!(skill_druid::validate_anim_mode(10, |m| m == 4 || m == 1), 4);
    assert_eq!(skill_druid::validate_anim_mode(15, |m| m == 8), 8);
    assert_eq!(skill_druid::validate_anim_mode(15, |m| m == 1), 1);
    // Throw (11 -> 4): A1 missing goes to 1 (4 is not a fallback source).
    assert_eq!(skill_druid::validate_anim_mode(11, |m| m == 1), 1);
    // Kick (12 -> 0xB S3) -> 8 -> 1; Block (9 -> 6) -> 3.
    assert_eq!(skill_druid::validate_anim_mode(12, |m| m == 8), 8);
    assert_eq!(skill_druid::validate_anim_mode(9, |m| m == 3), 3);
    // Neutral (1) stays 1 even without the bit; RN (3 -> 0xF) -> WL 2.
    assert_eq!(skill_druid::validate_anim_mode(1, |_| false), 1);
    assert_eq!(skill_druid::validate_anim_mode(3, |m| m == 2), 2);
}

/// Cyclone Armor absorbs fire, cold and lightning in order. A pool of 120 leaves 30 cold and all
/// lightning. A pool of 500 leaves 320. Send an update whenever the remaining percentage changes
/// by at least five percentage points in either direction.
#[test]
fn druid_cyclone_absorb_vectors() {
    let mut d = Damage { fire: 100, cold: 50, ltng: 30, ..Damage::default() };
    assert_eq!(skill_druid::cyclone_absorb(&mut d, 120, 1000, 0), (0, None));
    assert_eq!((d.fire, d.cold, d.ltng), (0, 30, 30));
    let mut d = Damage { fire: 100, cold: 50, ltng: 30, ..Damage::default() };
    assert_eq!(skill_druid::cyclone_absorb(&mut d, 500, 1000, 40), (320, Some((32, true))));
    assert_eq!((d.fire, d.cold, d.ltng), (0, 0, 0));
    let mut d = Damage { fire: 100, cold: 50, ltng: 30, ..Damage::default() };
    assert_eq!(skill_druid::cyclone_absorb(&mut d, 500, 1000, 36), (320, Some((32, false))));
    let mut d = Damage { fire: 100, ..Damage::default() };
    assert_eq!(skill_druid::cyclone_absorb(&mut d, 500, 1000, 20), (400, Some((40, true))));
    // A negative field is skipped.
    let mut d = Damage { fire: -5, cold: 10, ..Damage::default() };
    assert_eq!(skill_druid::cyclone_absorb(&mut d, 30, 100, 0), (20, Some((20, true))));
    assert_eq!((d.fire, d.cold), (-5, 0));
}

/// Player knockback requires dParam1 at least one. At steps zero, one and two, small monsters take
/// multipliers 1/2/3, medium 0/1/2 and large 0/0/1.
#[test]
fn druid_knockback_chance_vectors() {
    use skill_druid::knockback_chance as k;
    assert_eq!([k(true, false, false, 0, 30), k(true, false, false, 1, 30)], [0, 30]);
    assert_eq!([k(false, true, false, 0, 30), k(false, false, false, 0, 30), k(false, false, true, 0, 30)], [30, 0, 0]);
    assert_eq!([k(false, true, false, 1, 30), k(false, false, false, 1, 30), k(false, false, true, 1, 30)], [60, 30, 0]);
    assert_eq!([k(false, true, false, 2, 30), k(false, false, false, 2, 30), k(false, false, true, 2, 30)], [90, 60, 30]);
}

/// Skill range is `(lvl - 1) * Param[1] + Param[0]`, or zero at level zero.
#[test]
fn druid_skill_range_vectors() {
    let mut row = SkillRow::default();
    row.param[..2].copy_from_slice(&[5, 2]);
    assert_eq!([missile_druid::skill_range(&row, 1), missile_druid::skill_range(&row, 4), missile_druid::skill_range(&row, 0)], [5, 11, 0]);
}

/// Arctic Blast sequence 18 uses 15 rows for every weapon. Special1 repeats frame 9 and triggers
/// only on row 10.
#[test]
fn druid_arctic_blast_sequence_table() {
    for weapon in [0u32, 3, 6, 11] {
        let Some(index) = crate::monster::sequences::weapon_anim_index(weapon) else { continue };
        let table = crate::monster::sequences::player_table(18, weapon).unwrap_or_else(|| panic!("weapon {weapon} index {index}"));
        assert_eq!((table.rows.len(), table.counter1, table.counter2), (15, 15, 15));
        let frames: Vec<u8> = table.rows.iter().map(|r| r.frame).collect();
        assert_eq!(frames, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 9, 10, 11, 12, 13]);
        assert!(table.rows.iter().all(|r| r.mode == 13 && r.dir == 0));
        let events: Vec<usize> = (0..15).filter(|&i| table.rows[i].event != 0).collect();
        assert_eq!(events, [10]);
        assert_eq!(table.rows[10].event, 1);
    }
}

/// Armageddon draws a new seed parameter before trying up to five offset pairs. Seed 12345 first
/// yields (-2, 0). Check both early acceptance and exhaustion, plus Volcano offsets at radii three
/// and four.
#[test]
fn druid_seed_walk_vectors() {
    let (seed, next, at) = skill_druid::armageddon_offsets(12345, 4, |_| true);
    assert_eq!((next, at, seed.words()), (752887, Some((-2, 0)), (1617882871, 975072394)));
    let mut tried = Vec::new();
    let (seed, _, at) = skill_druid::armageddon_offsets(12345, 4, |o| {
        tried.push(o);
        false
    });
    assert_eq!((at, seed.words()), (None, (1341155594, 469121335)));
    assert_eq!(tried, vec![(-2, 0), (3, 0), (3, -2), (3, -2), (-2, -2)]);
    let mut n = 0;
    let (_, next, at) = skill_druid::armageddon_offsets(0x2A5F, 8, |_| {
        n += 1;
        n == 2
    });
    assert_eq!((next, at), (981557, Some((-4, -8))));
    let (seed, d) = skill_druid::volcano_offset(0x5A, 3);
    assert_eq!((d, seed.low()), ((3, 2), 3670813809));
    let (seed, d) = skill_druid::volcano_offset(200, 4);
    assert_eq!((d, seed.low()), ((0, 2), 4044361821));
}

// ---- installed tables and unit-level paths ----

#[path = "volcano_tests.rs"]
mod volcano;

/// states.txt: Werewolf 139 and Werebear 140 are transform states (flag bit 16) with
/// `gfxtype` 1, their monsters monstats 430 (`40`) and 431 (`TG`); Hurricane 144 and
/// Armageddon 145 carry `srvactivefunc` 145 and 146; the Druid's S3 records load.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_installed_tables() {
    let rules = &shared().rules;
    let druid = &rules.druid;
    println!("transforms {:?}", druid.transforms);
    for f in &druid.forms {
        let names: Vec<String> = f.modes.iter().map(|(m, r)| format!("{m}:{}", String::from_utf8_lossy(&r.name).trim_end_matches('\0'))).collect();
        println!("form state {} class {} token {} {names:?}", f.state, f.class, f.token);
    }
    assert!(druid.transforms.contains(&139) && druid.transforms.contains(&140));
    let wolf = druid.form(139).expect("werewolf form");
    let bear = druid.form(140).expect("werebear form");
    assert_eq!((wolf.class, wolf.token.as_str()), (430, "40"));
    assert_eq!((bear.class, bear.token.as_str()), (431, "TG"));
    // Attack1 (player 7) runs the monster's A1 (4) with its record.
    assert_eq!(wolf.modes[7].0, 4);
    assert!(wolf.modes[7].1.name.starts_with(b"40A1"));
    assert_eq!((druid.active_func[144], druid.active_func[145]), (145, 146));
    let s3 = &druid.player_s3[5 * 14];
    println!("DZS3HTH frames {} speed {}", s3.frames, s3.speed);
    // The rows the dispatch relies on (skills.txt).
    let s = |id: usize| &rules.skills[id];
    assert_eq!((s(223).srvdofunc, s(223).aurastate), (116, 139));
    assert_eq!((s(228).srvdofunc, s(228).aurastate), (116, 140));
    assert_eq!((s(249).srvdofunc, s(249).aurastate, s(249).param[3]), (124, 145, 8));
    assert_eq!(s(250).aurastate, 144);
    assert_eq!(s(238).auratargetstate, 112);
    assert_eq!((s(235).srvdofunc, s(235).aurastate), (18, 151));
}

fn druid_area(levels: &[(i32, i32)]) -> (Area, UnitId) {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.rules.states = installed_states().clone();
    area.st.combat.skill_levels.insert(0, levels.iter().copied().collect());
    area.st.units[0].set(cstat::MANA, 50_000);
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    // The Druid stands in the zombie's room (do 145/146 return without a room).
    area.st.units[0].room = area.st.units[z as usize].room;
    (area, z)
}

fn druid_log(area: &Area, pick: impl Fn(&DruidEvent) -> bool) -> usize {
    area.st.combat.druid.log.iter().filter(|e| pick(e)).count()
}

/// Both form skills can remove the active form. Only entry costs 15 mana, even when
/// Blood Mana would charge life for the second cast.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_shapeshift_removal_skips_cast_payment() {
    for (entry, exit, cursed) in [(223, 223, false), (228, 228, false), (223, 228, true), (228, 223, true)] {
        let (mut area, caster) = druid_area(&[(223, 1), (228, 1)]);
        area.st.units[0].set(cstat::MANA, 45 << 8);
        area.st.units[0].set(stat::MAXHP, 100 << 8);
        area.st.units[0].set(stat::HITPOINTS, 50 << 8);
        for (skill, entering) in [(entry, true), (exit, false)] {
            area.with_ctx(|ctx| {
                if cursed && !entering {
                    let curse = crate::monster::hit::StateArgs {
                        unit: caster,
                        target: 0,
                        skill: 310,
                        skill_level: 1,
                        duration_frames: 100,
                        stat: u32::MAX,
                        skill_calc: 0,
                        state: 114,
                    };
                    ctx.state_with_expiry(curse).expect("Blood Mana");
                }
                assert!(ctx.srv_start_skill(0, skill));
                assert_eq!(ctx.u(0).stat(cstat::MANA), if entering { 45 << 8 } else { 30 << 8 });
                ctx.spawn_missile_function(0, skill);
                let player = ctx.u(0);
                assert_eq!(player.state(139), entering && entry == 223);
                assert_eq!(player.state(140), entering && entry == 228);
                assert_eq!(player.stat(cstat::MANA), 30 << 8, "skill {skill}, entering {entering}");
                // Transforming preserves the half-full life globe. Blood Mana must
                // not take any of that life on exit.
                let maximum = match (entering, entry) {
                    (true, 223) => 125,
                    (true, 228) => 175,
                    _ => 100,
                };
                assert_eq!(player.stat(stat::MAXHP), maximum << 8);
                assert_eq!(player.stat(stat::HITPOINTS), maximum << 7);
                assert_eq!(player.state(114), cursed && !entering);
                assert!(player.state(STATE_SKILLDELAY));
            });
            for frame in 1..=25 {
                area.st.frame += 1;
                area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
                assert_eq!(area.st.units[0].state(STATE_SKILLDELAY), frame < 25);
            }
        }
    }
}

/// At Lycanthropy 5 the two forms add 65% and 115%. Start wounded and check the
/// fractional life lost on a round trip or after taking damage before timeout.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_shapeshift_rescales_life_and_sends_vitals() {
    for (skill, state, maximum, hp, remaining) in [(223, 139, 42_662, 28_300, 17_151), (228, 140, 55_590, 36_876, 16_556)] {
        let (mut area, _) = druid_area(&[(skill, 1), (224, 5)]);
        let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
        game.clients[0].basics.health = 67;
        area.st.units[0].set(stat::MAXHP, 101 << 8);
        area.st.units[0].set(stat::HITPOINTS, 67 << 8);
        area.with_ctx(|ctx| ctx.druid_do(0, skill, 1));

        let check = |area: &mut Area, game: &mut Game, max: i32, life: i32| {
            area.sync_players_out(game);
            let client = &mut game.clients[0];
            let vitals = client.unit.as_ref().unwrap();
            assert_eq!((vitals.max_life, vitals.hitpoints), (max, life));
            client.room_ticker = 1;
            crate::egress::vitals::send_player_vital_stats(
                &mut client.room_ticker, &mut client.basics, Some(vitals), game.frame as i32, &mut client.queue,
            );
            assert_eq!((client.room_ticker, client.basics.health), (0, (life >> 8) as u16));
            let node = client.queue.pop_dispatch().unwrap();
            assert_eq!(client.queue.node_bytes(node)[0], 0x95);
            client.queue.release(node);
            area.sync_players_in(game);
            assert_eq!(area.st.units[0].stat(stat::MAXHP), max);
            assert_eq!(area.st.units[0].base_stats()[&stat::MAXHP], 101 << 8);
        };
        check(&mut area, &mut game, maximum, hp);
        let player = &mut area.st.units[0];
        let index = player.states.by_state(state).unwrap();
        assert_eq!(player.states.lists[index].base(stat::MAXHP), 0);
        if skill == 223 {
            area.with_ctx(|ctx| ctx.druid_do(0, skill, 1));
        } else {
            player.set(stat::HITPOINTS, hp - (5 << 8));
            area.st.frame = player.states.lists[index].timeout as u32;
            area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
        }
        assert!(!area.st.units[0].state(state));
        check(&mut area, &mut game, 101 << 8, remaining);
    }
}

/// Werewolf preserves partial stamina. The owner sees a change only when the
/// remaining fixed-point value crosses a whole point.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_shapeshift_rescales_stamina_and_sends_vitals() {
    let (mut area, _) = druid_area(&[(223, 5)]);
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    area.st.units[0].set(cstat::MAXSTAMINA, 102 << 8);
    area.st.units[0].set(cstat::STAMINA, 66 << 8);
    area.with_ctx(|ctx| ctx.druid_do(0, 223, 5));

    let check = |area: &mut Area, game: &mut Game, maximum: i32, remaining: i32, packet: Option<u8>| {
        area.sync_players_out(game);
        let client = &mut game.clients[0];
        let vitals = client.unit.as_ref().unwrap();
        assert_eq!((vitals.max_stamina, vitals.stamina), (maximum, remaining));
        client.room_ticker = 20;
        crate::egress::vitals::send_player_vital_stats(
            &mut client.room_ticker, &mut client.basics, Some(vitals), game.frame as i32, &mut client.queue,
        );
        assert_eq!(client.basics.stamina, (remaining >> 8) as u16);
        let sent = client.queue.pop_dispatch().map(|node| {
            let opcode = client.queue.node_bytes(node)[0];
            client.queue.release(node);
            opcode
        });
        assert_eq!(sent, packet);
        area.sync_players_in(game);
        assert_eq!(area.st.units[0].base_stats()[&cstat::MAXSTAMINA], 102 << 8);
    };

    // A quarter more stamina gives a cap of 127.5 and 82.5 remaining.
    let cap = 255 << 7;
    let current = 165 << 7;
    check(&mut area, &mut game, cap, current, Some(0x95));
    for (spent, packet) in [(80, None), (160, Some(0x96))] {
        let mut stamina = area.st.units[0].stat(cstat::STAMINA);
        for _ in 0..2 {
            assert!(crate::item::walk::drain_stamina(&mut stamina, 20, None, 0));
        }
        area.st.units[0].set(cstat::STAMINA, stamina);
        check(&mut area, &mut game, cap, current - spent, packet);
    }

    let states = &area.st.units[0].states;
    area.st.frame = states.lists[states.by_state(139).unwrap()].timeout as u32;
    area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    check(&mut area, &mut game, 102 << 8, 131 << 7, Some(0x95));
}

/// Flat stamina contributes to Werewolf's bonus. Stamina from equipment
/// vitality stays outside it, and leaving the form restores the original cap.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_shapeshift_uses_direct_equipment_stamina() {
    let (mut area, _) = inventory_moves::loot_area(&[(b"cap ", |item| {
        inventory_moves::equipped(1)(item);
        item.set(cstat::MAXSTAMINA, 20 << 8);
        item.set(stat::VITALITY, 5);
    })]);
    area.st.rules.states = installed_states().clone();
    area.st.units[0].set(cstat::MAXSTAMINA, 100 << 8);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    let before = area.st.units[0].stat(cstat::MAXSTAMINA);
    assert!(before > (120 << 8));
    area.st.units[0].set(cstat::STAMINA, before);
    for (skill, entered, expected) in [(223, true, before + (30 << 8)), (223, false, before), (228, true, before)] {
        assert_eq!(area.with_ctx(|ctx| ctx.druid_do(0, skill, 1)), entered);
        let player = &area.st.units[0];
        assert_eq!(player.stat(cstat::MAXSTAMINA), expected);
        assert_eq!(player.stat(cstat::STAMINA), expected);
    }
}

/// Flat life participates in the multiplier. An existing percentage stacks additively
/// and equipment vitality is outside the percentage calculation.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_shapeshift_uses_direct_equipment_life() {
    let (mut area, _) = inventory_moves::loot_area(&[(b"cap ", |item| {
        inventory_moves::equipped(1)(item);
        item.set(stat::MAXHP, 20 << 8);
        item.set(stat::ITEM_MAXHP_PERCENT, 10);
        item.set(stat::VITALITY, 5);
    })]);
    area.st.rules.states = installed_states().clone();
    area.st.units[0].set(stat::MAXHP, 100 << 8);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    let before = area.st.units[0].stat(stat::MAXHP);
    assert!(before > (132 << 8));
    area.with_ctx(|ctx| ctx.druid_do(0, 228, 1));
    assert_eq!(area.st.units[0].stat(stat::MAXHP), before + (90 << 8));
}

/// Werewolf applies state 139. Switching to Werebear first removes the active form and starts a
/// delay. A second cast applies state 140 and a third reverts. Expiry clears the form.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_shapeshift_toggles() {
    let (mut area, _) = druid_area(&[(223, 1), (228, 1), (224, 1)]);
    area.with_ctx(|ctx| ctx.druid_do(0, 223, 1));
    assert!(area.st.units[0].states.get(139));
    let index = area.st.units[0].states.by_state(139).unwrap();
    assert_eq!(area.st.units[0].states.lists[index].expire, crate::monster::states::Expire::Shapeshift);
    area.with_ctx(|ctx| ctx.druid_do(0, 228, 1));
    assert!(!area.st.units[0].states.get(139) && !area.st.units[0].states.get(140), "{:?}", area.st.combat.druid.log);
    area.with_ctx(|ctx| ctx.druid_do(0, 228, 1));
    assert!(area.st.units[0].states.get(140));
    area.with_ctx(|ctx| ctx.druid_do(0, 228, 1));
    assert!(!area.st.units[0].states.get(140));
    assert_eq!(druid_log(&area, |e| matches!(e, DruidEvent::Shapeshift { on: true, .. })), 2);
    assert!(druid_log(&area, |e| matches!(e, DruidEvent::Shapeshift { on: false, .. })) >= 1);
    // The transformed Attack1 record.
    area.with_ctx(|ctx| ctx.druid_do(0, 223, 1));
    let record = area.with_ctx(|ctx| ctx.skill_mode_record(0, 7, AnimRecord::default_record()));
    assert!(record.name.starts_with(b"40A1"), "{:?}", String::from_utf8_lossy(&record.name));
}

/// Entering either form spends the last 15 mana. The next cast can still remove the form
/// and starts a fresh delay, but another entry needs mana again.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_shapeshift_exit_at_zero_mana() {
    fn advance(area: &mut Area, frames: u32) {
        for _ in 0..frames {
            area.st.frame += 1;
            area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
        }
    }

    for (skill, state) in [(223, 139), (228, 140)] {
        let mut client = archer_client(0xFFFF, 0).client;
        client.class = 5;
        client.room = Some(1);
        let vitals = client.unit.as_mut().unwrap();
        vitals.mana = 15 << 8;
        vitals.max_mana = vitals.mana;
        let mut game = Game { clients: vec![client], ..Default::default() };
        let mut rules = monster_rules(1, [8, 8, 8]);
        rules.states = installed_states().clone();
        let mut area = Area::new(rules, &game, &[archer_spec()], &[]);
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.combat.arms.insert(0, ctables::arms(&shared().anim, 5, None, None));
        area.st.combat.skill_levels.entry(0).or_default().insert(skill, 1);
        area.select_skill(0, skill, true);

        for entering in [true, false] {
            area.player_skill_at(&game, 0, 100, 100);
            assert_eq!(area.st.units[0].mode, pmode::CAST, "skill {skill}, entering {entering}");
            let end = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM);
            while (area.st.frame as i32) < end && !area.st.units[0].states.get(STATE_SKILLDELAY) {
                advance(&mut area, 1);
            }
            let player = &area.st.units[0];
            assert_eq!(player.states.get(state), entering, "skill {skill}");
            assert_eq!(player.states.by_state(state).is_some(), entering, "skill {skill}");
            assert_eq!(player.stat(cstat::MANA), 0);
            area.write_back_command_costs(&mut game, 0);

            assert!(area.st.units[0].states.get(STATE_SKILLDELAY));
            advance(&mut area, 24);
            assert!(area.st.units[0].states.get(STATE_SKILLDELAY));
            advance(&mut area, 1);
            assert!(!area.st.units[0].states.get(STATE_SKILLDELAY));
        }

        assert!(area.st.combat.direct.is_empty());
        area.player_skill_at(&game, 0, 100, 100);
        assert_eq!(area.st.combat.direct, [(0, can_use::not_enough_mana_message())]);
        assert!(!area.st.combat.current_skill.contains_key(&0));
        assert!(!area.st.units[0].states.get(state));
        assert!(!area.st.units[0].states.get(STATE_SKILLDELAY));
    }
}

/// Feral Rage gains one stack per landed hit up to calc[1]. A missing hit marker leaves the count
/// unchanged.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_feral_rage_stacks() {
    let (mut area, z) = druid_area(&[(223, 1), (232, 1)]);
    let row = shared().rules.skills[232];
    area.st.combat.current_skill.insert(0, 232);
    area.st.units[0].target = Some(z);
    area.with_ctx(|ctx| ctx.druid_do(0, 232, 1));
    assert_eq!(druid_log(&area, |e| matches!(e, DruidEvent::Frenzy { .. })), 0);
    let cap = area.with_ctx(|ctx| ctx.skill_calc_value(0, row.calc[1], 232, 1));
    let mut stacks = Vec::new();
    for _ in 0..cap + 2 {
        area.with_ctx(|ctx| ctx.set_param(0, 232, 0, 1));
        area.with_ctx(|ctx| ctx.druid_do(0, 232, 1));
        let index = area.st.units[0].states.by_state(row.aurastate as u32).unwrap();
        stacks.push(area.st.units[0].states.lists[index].stats.iter().find(|(k, _)| *k == skill_druid::STAT_SKILL_FRENZY << 16).map_or(0, |(_, v)| *v));
    }
    let want: Vec<i32> = (1..=cap + 2).map(|n| n.min(cap)).collect();
    assert_eq!(stacks, want, "cap {cap}");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn maul_resends_stacks_to_owner_and_observer_on_every_hit() {
    use crate::monster::states::send_width;
    use d2_gs::unit_states::{StateMessage, decode_state_message};

    let (mut area, target) = druid_area(&[(228, 1), (233, 1)]);
    let mut observer = observer_client(0xFFFF);
    observer.client.room = Some(observer.room);
    let game = Game { clients: vec![placed_archer(), observer.client], ..Default::default() };
    area.st.combat.current_skill.insert(0, 233);
    area.st.units[0].target = Some(target);

    // Level one caps at three. A miss leaves the active aura alone.
    for stacks in [1, 2, 0, 3, 3] {
        area.with_ctx(|ctx| {
            ctx.st.frame += 1;
            ctx.um(0).states.clear_changes();
            ctx.set_param(0, 233, 0, i32::from(stacks != 0));
            assert!(ctx.druid_do(0, 233, 1));
        });
        let player = &area.st.units[0];
        let packets = player_parts(&area.st, &game, 0, player).states;
        assert_eq!(packets, player_parts(&area.st, &game, 1, player).states);
        if stacks == 0 {
            assert!(packets.is_empty());
            continue;
        }
        assert_eq!(packets.len(), 1);
        let (message, _) = decode_state_message(&packets[0], |id| send_width(&area.st.rules.states, id)).unwrap();
        assert!(matches!(message, StateMessage::Set { unit_type: 0, unit_id, state: 117, stats }
            if unit_id == player.guid
                && stats.iter().any(|s| u32::from(s.stat) == skill_druid::STAT_SKILL_FRENZY && s.value == stacks)
                && stats.iter().any(|s| u32::from(s.stat) == cstat::DAMAGEPERCENT && s.value == 20 * stacks)));
    }
}

/// Cyclone Armor applies state 151 and consumes its pool on fire damage. An empty pool ends the
/// state.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_cyclone_armor_absorbs() {
    let (mut area, z) = druid_area(&[(235, 1)]);
    area.with_ctx(|ctx| ctx.sorc_do(0, 235, 1));
    assert!(area.st.units[0].states.get(151));
    let events: Vec<(u8, i32)> = area.st.combat.sorc.unit_events.get(&0).map(|l| l.iter().map(|e| (e.kind, e.func)).collect()).unwrap_or_default();
    assert!(events.contains(&(11, 25)), "{events:?}");
    let mut hit = Damage { fire: 4, ..Damage::default() };
    assert_eq!(area.with_ctx(|ctx| ctx.dispatch_sorc_events(11, 0, Other::Unit(z), Some(&mut hit))), 1);
    assert_eq!(hit.fire, 0);
    assert!(area.st.units[0].states.get(151));
    let mut hit = Damage { fire: 1 << 20, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(11, 0, Other::Unit(z), Some(&mut hit)));
    assert!(hit.fire > 0 && !area.st.units[0].states.get(151), "{hit:?} {:?}", area.st.combat.druid.log);
    assert!(druid_log(&area, |e| matches!(e, DruidEvent::Absorb { pct: None, .. })) == 1);
}

/// Hurricane and Armageddon arm periodic events that damage nearby units or drop missiles at random
/// offsets.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_active_state_ticks() {
    let (mut area, _) = druid_area(&[(249, 1), (250, 1)]);
    for (skill, state, func) in [(250, 144u32, 145), (249, 145, 146)] {
        area.st.combat.current_skill.insert(0, skill);
        area.with_ctx(|ctx| ctx.druid_do(0, skill, 1));
        assert!(area.st.units[0].states.get(state), "state {state}");
        for _ in 0..4 {
            area.with_ctx(|ctx| ctx.state_active_callback(0, skill, 1));
        }
        let ticks = druid_log(&area, |e| matches!(e, DruidEvent::Tick { func: f, at: Some(_), .. } if *f == func));
        assert!(ticks > 0, "skill {skill}: {:?}", area.st.combat.druid.log);
    }
    let missile = shared().rules.skills[249].srvmissile[1];
    assert!(launches_of(&area, missile as usize) > 0);
}

fn launches_of(area: &Area, missile: usize) -> usize {
    area.st.combat.events.iter().filter(|e| matches!(e, MissileEvent::Launch { missile: m, .. } if *m == missile)).count()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_summons_charge_mana_only_after_placement() {
    use crate::monster::live::ai_view::LiveRoom;

    for (skill, mana) in [(221, 6), (231, 10), (237, 20)] {
        for leaves in [false, true] {
            let (mut area, ids) = super::summon_tests::class_area(5, &[(skill, 1)], 500, &[(106, 100)]);
            if leaves {
                // The target moves beyond the rooms available to the caster during windup.
                area.set_rooms([(1, LiveRoom {
                    rect: [90, 90, 20, 20], near: vec![1], seed: Seed::initial_default(), town: false, los_draw: false, level: 2, populated: true,
                })]);
            }
            area.select_skill(0, skill, false);
            area.with_ctx(|ctx| {
                let before = ctx.u(0).stat(cstat::MANA);
                assert!(ctx.player_attack_hand(0, 0x0E, UNIT_MONSTER, ZOMBIE_GUID).is_none());
                assert_eq!(ctx.st.combat.current_skill[&0], skill);
                assert_eq!(ctx.u(0).stat(cstat::MANA), before);
                if leaves {
                    ctx.relocate_monster(ids[0], 112, 100);
                }
                ctx.player_mode_event(0, 1, 0);
                assert!(ctx.st.combat.do_done.contains(&0));
                assert_eq!(ctx.st.combat.summon.log.iter().any(|e| matches!(e, summon::SummonEvent::Spawn { .. })), !leaves);
                assert_eq!(ctx.u(0).stat(cstat::MANA), if leaves { before } else { before - (mana << 8) }, "skill {skill}");
            });
        }
    }
}

/// Each summon handler queues the configured class, pet type and limit. Creepers use mode 8.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_summon_requests() {
    let summons = [221, 222, 226, 227, 231, 236, 237, 241, 246, 247];
    let (mut area, z) = druid_area(&summons.map(|s| (s, 1)));
    area.st.units[0].target = Some(z);
    for s in summons {
        area.with_ctx(|ctx| ctx.druid_do(0, s, 1));
    }
    let rules = &shared().rules;
    let got: Vec<(i32, i32, i32, Option<i32>)> = area.st.combat.druid.summons.iter().map(|r| (r.skill, r.class, r.pettype, r.mode)).collect();
    let want: Vec<(i32, i32, i32, Option<i32>)> =
        summons.iter().map(|&s| (s, rules.skills[s as usize].summon, rules.skills[s as usize].pettype, (rules.skills[s as usize].srvdofunc == 115).then_some(8))).collect();
    assert_eq!(got, want);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn targeted_druid_summons_resolve_the_unit_or_retained_point_at_release() {
    for (skill, class) in [(221, 419), (231, 426), (237, 421)] {
        for (remove, point) in [(false, [104, 100]), (true, [104, 100]), (true, [0, 0])] {
            let (mut area, ids) = super::summon_tests::class_area(5, &[(skill, 1)], 500, &[(106, 100)]);
            area.st.combat.sorc.cursor.insert(0, (95, 98));
            area.st.units[0].path.walk_target = point;
            area.select_skill(0, skill, false);
            area.with_ctx(|ctx| {
                assert!(ctx.player_attack_hand(0, 0x0E, UNIT_MONSTER, ZOMBIE_GUID).is_none());
                assert_eq!(ctx.st.combat.current_skill[&0], skill);
                assert_eq!(ctx.u(0).target, Some(ids[0]));
                if remove {
                    ctx.free_unit(ids[0]);
                } else {
                    ctx.relocate_monster(ids[0], 109, 100);
                }
                ctx.player_mode_event(0, 1, 0);
                assert_eq!(ctx.u(0).target, (!remove).then_some(ids[0]));
                assert_eq!(ctx.u(0).path.walk_target, point);
                assert_eq!(ctx.st.combat.sorc.cursor[&0], (95, 98));
                let spawned = ctx.st.combat.summon.log.iter().find_map(|event| match event {
                    summon::SummonEvent::Spawn { class: id, at, .. } if *id == class => Some(*at),
                    _ => None,
                });
                let expected = if remove { (point != [0, 0]).then_some((104, 100)) } else { Some((109, 100)) };
                assert_eq!(spawned, expected, "skill {skill}");
            });
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn targeted_summon_replaces_the_knockback_attacker() {
    let (mut area, ids) = super::summon_tests::class_area(5, &[(237, 1)], 500, &[(102, 100), (106, 102)]);
    area.select_skill(0, 237, false);
    let mut walk = crate::path::DynamicPath::new_player(100, 100, area.map().room_at(100, 100), 2);
    walk.set_velocities(0x600);
    area.mirror_player_path(0, &walk);
    area.with_ctx(|ctx| {
        ctx.player_get_hit(ids[0], 0, &Damage { result_flags: 8, ..Damage::default() });
        assert_eq!(ctx.u(0).mode, pmode::KNOCKBACK);
        let point = ctx.u(0).path.dynamic.as_ref().unwrap().target;
        let guid = ctx.u(ids[1]).guid;
        assert!(ctx.player_attack_hand(0, 0x0E, UNIT_MONSTER, guid).is_none());
        assert_eq!(ctx.u(0).mode, pmode::CAST);
        let path = ctx.u(0).path.dynamic.as_ref().unwrap();
        assert_eq!(path.target_unit.map(|t| t.id), Some(ids[1]));
        assert_eq!(path.target, point);
        ctx.player_mode_event(0, 1, 0);
        assert_eq!(ctx.st.combat.druid.summons[0].at, Some((106, 102)));
    });
}

/// The fixture zombie represents a spirit. Its right-hand aura uses the calculated summon level and
/// timer argument -1. A pulse affects the nearby owner as an ally and rearms the timer.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_spirit_auras() {
    let rules = &shared().rules;
    for spirit in [226usize, 236, 246] {
        let (mut area, z) = druid_area(&[(spirit as i32, 1)]);
        area.st.units[0].pos = area.st.units[z as usize].pos;
        let row = rules.skills[spirit];
        area.with_ctx(|ctx| ctx.summon_skills(0, z, spirit as i32, 1, &row));
        let auras: Vec<i32> = row.sumskill.iter().copied().filter(|&k| k > 0 && rules.skills[k as usize].aura()).collect();
        assert_eq!(auras.len(), 1, "spirit {spirit} sumskill {:?}", row.sumskill);
        let aura = auras[0];
        let arow = rules.skills[aura as usize];
        assert_eq!(area.st.combat.right_skill.get(&z), Some(&aura), "spirit {spirit}");
        assert!(area.st.combat.skill_levels[&z][&aura] > 0, "spirit {spirit} aura level");
        assert_eq!(area.st.combat.druid.pets.get(&z), Some(&0));
        if !arow.immediate() {
            assert!(area.st.units[z as usize].states.get(arow.aurastate as u32), "spirit {spirit} aura state {}", arow.aurastate);
        }
        let armed = |area: &Area| area.st.combat.sorc.log.iter().filter(|e| matches!(e, SorcEvent::Periodic { unit, skill: -1, .. } if *unit == z)).count();
        assert_eq!(armed(&area), 1, "spirit {spirit} periodic timer");
        area.with_ctx(|ctx| ctx.periodic_skills_callback(z, -1, 0));
        assert_eq!(armed(&area), 2, "spirit {spirit} re-armed");
        if arow.auratargetstate >= 0 {
            assert!(area.st.units[0].states.get(arow.auratargetstate as u32), "spirit {spirit} target state {} on the owner", arow.auratargetstate);
        }
    }
}

/// Four subtiles put the idle zombie just beyond unarmed reach. A normal click
/// must queue the resolved skill, including Attack when the wolf cannot Maul.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_melee_approach_keeps_the_resolved_form_skill() {
    use crate::item::walk::WalkAction;

    for (form, selected, resolved) in [
        (223, 232, 232),
        (223, 238, 238),
        (223, 239, 239),
        (223, 248, 248),
        (223, 233, skill::ATTACK),
        (228, 233, 233),
        (228, 242, 242),
        (228, 239, 239),
    ] {
        let (mut area, _) = super::summon_tests::class_area(5, &[(form, 1), (selected, 1)], 2000, &[(104, 100)]);
        assert!(area.with_ctx(|ctx| ctx.druid_do(0, form, 1)));
        area.select_skill(0, selected, true);
        let order = area.with_ctx(|ctx| ctx.player_attack_hand(0, 0x06, UNIT_MONSTER, ZOMBIE_GUID));
        assert_eq!(order.map(|r| r.action), Some(WalkAction::Skill { id: resolved, left: true }), "form {form}, skill {selected}");
        assert!(!area.st.combat.current_skill.contains_key(&0));
        assert!(area.st.units[0].combat_queue.is_empty());
    }
}

// ---- TCP: a scripted Druid against the zombie, an idle observer ----

#[derive(Clone, Copy, Debug)]
enum Step {
    Select(u16),
    Zombie,
    At(i32, i32),
}

struct DruidRun {
    observer: Vec<Vec<u8>>,
    druid: Vec<Vec<u8>>,
    report: EncounterReport,
}

/// One Druid encounter: class 5 at (100, 100) with mana 400, no weapon (`DZ..HTH`), the
/// skills at level 1 (plus `extra`); each `Select` sends a 0x3C (left hand) 3 frames later,
/// each cast 25 frames apart (0x06 on the zombie or 0x05 at a point); the zombie (life 2000
/// fixture) at the requested x; the installed states.txt send flags; 400 frames; the observer is idle.
fn druid_run(zombie_x: i32, steps: &[Step], extra: &[i32]) -> DruidRun {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 2000, None);
    config.rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    config.rules.states = installed_states().clone();
    config.frames = 400;
    config.spawns[0].x = zombie_x;
    let client = &mut config.clients[0].client;
    client.class = 5;
    client.char_name = b"Druid".to_vec();
    let unit = client.unit.as_mut().unwrap();
    unit.mana = 400 << 8;
    unit.max_mana = 400 << 8;
    let mut script = logon(5, b"Druid");
    config.commands = Vec::new();
    let mut frame = 90;
    let mut levels: BTreeMap<i32, i32> = extra.iter().map(|&s| (s, 1)).collect();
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
    let (druid, observer, report) = serve_script(config, script, move |area| {
        let i = shared();
        area.st.combat.rules = Some(i.rules.clone());
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, 5, None, None));
        area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
        area.st.combat.skill_levels.insert(0, levels);
        area.st.combat.level_id = 2;
    });
    DruidRun { observer: packets(&observer), druid: packets(&druid), report }
}

/// The installed states.txt / itemstatcost.txt state rules (the fixture's are all zero).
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

/// Check the observer's 0x4C and 0x4D casts for Druid GUID 1 and decode 0xA3 parameters, target
/// GUID and values.
fn progressive(stream: &[Vec<u8>], skill_id: u16) -> Vec<(u8, u32, u32, u32)> {
    let u32_at = |p: &[u8], i: usize| u32::from_le_bytes(p[i..i + 4].try_into().unwrap());
    stream
        .iter()
        .filter(|p| p[0] == 0xA3 && p.len() == 0x18 && u16::from_le_bytes([p[2], p[3]]) == skill_id)
        .map(|p| (p[1], u32_at(p, 0x0C), u32_at(p, 0x10), u32_at(p, 0x14)))
        .collect()
}

fn casts(stream: &[Vec<u8>], skill_id: u16) -> usize {
    stream.iter().filter(|p| matches!(p[0], 0x4C | 0x4D) && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill_id.to_le_bytes()).count()
}

fn launched(run: &DruidRun, missile: i32) -> usize {
    launches(&run.report).iter().filter(|l| l.1 as i32 == missile).count()
}

/// A 0xA7 / 0xA8 state set of the unit on a stream.
fn state_sent(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: u8) -> bool {
    stream.iter().any(|p| {
        p.len() >= 7 && p[1] == unit_type && p[2..6] == guid.to_le_bytes() && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state))
    })
}

fn druid_events(run: &DruidRun, pick: impl Fn(&DruidEvent) -> bool) -> usize {
    run.report.druid.iter().filter(|e| pick(e)).count()
}

/// Check Druid skills over TCP by group. Verify dispatch, missiles, transformed modes, summon
/// requests, periodic effects and Cyclone Armor. The Druid stays on one cell throughout.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_skills_cast_on_a_live_zombie() {
    use Step::{At, Select, Zombie};
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();
    let mut check = |skill: u16, ok: bool, what: &str, run: &DruidRun| {
        if !ok {
            let unported: Vec<&str> = run.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
            let modes: Vec<(u32, u32)> = run.report.events.iter().filter_map(|e| if let Event::Mode { frame, unit: 0, mode } = e { Some((*frame, *mode)) } else { None }).collect();
            fails.push(format!(
                "skill {skill}: {what}\n  launches {:?}\n  druid {:?}\n  unported {unported:?}\n  modes {modes:?}\n  mana {:?}",
                launches(&run.report).iter().map(|l| (l.0, l.1)).take(30).collect::<Vec<_>>(),
                run.report.druid.iter().take(40).collect::<Vec<_>>(),
                run.report.final_mana,
            ));
        }
    };
    // No drift or teleport: no 0x15 for the Druid and one position in the server track.
    let still = |run: &DruidRun| -> (bool, String) {
        let moved = run.observer.iter().chain(&run.druid).any(|p| p[0] == 0x15 && p.len() >= 6 && p[2..6] == ARCHER_GUID.to_le_bytes());
        let track: Vec<(u32, u32)> = run.report.tracks.iter().filter(|t| t.1 == 0).map(|t| t.2).collect();
        let ok = !moved && track.windows(2).all(|w| w[0] == w[1]);
        (ok, format!("the Druid stays: 0x15 {moved}, track {track:?}"))
    };
    let ran = |run: &DruidRun, skill: u16, func: i32| druid_events(run, |e| matches!(e, DruidEvent::Skill { skill: s, func: f, ok: true, .. } if *s == i32::from(skill) && *f == func));
    let row = |s: u16| rules.skills[s as usize];

    // Elemental missiles at the zombie.
    for skill in [225u16, 229, 234, 240, 244, 245, 230] {
        let r = row(skill);
        let aims: Vec<Step> = if matches!(skill, 234 | 244) { vec![Select(skill), At(104, 100), At(104, 100), At(104, 100)] } else { vec![Select(skill), Zombie, Zombie, Zombie] };
        let run = druid_run(104, &aims, &[]);
        // These casts lack flag 4 and go to observers only. Arctic Blast outlasts the 25-frame
        // input spacing. Delayed skills reject early repeats with code 8.
        let (allowed, delay_only) = delay_gated(&run.report, i32::from(skill));
        let want = if skill == 230 { 1 } else { allowed };
        let seen = casts(&run.observer, skill);
        check(skill, (if skill == 230 { seen >= 1 } else { allowed > 0 && delay_only && seen == allowed }) && casts(&run.druid, skill) == 0, &format!("{want} casts on the observer, none to the owner ({seen}, {})", casts(&run.druid, skill)), &run);
        let missile = if r.srvmissile[0] >= 0 { r.srvmissile[0] } else { r.srvmissile[1] };
        if skill == 230 {
            // The first Inferno tick initializes Param1. Firing requires another tick inside the
            // channel window, which this command spacing misses.
            let sorc = |func: i32| run.report.sorc.iter().filter(|e| matches!(e, SorcEvent::Skill { skill: 230, func: f, ok: true, .. } if *f == func)).count();
            check(skill, sorc(11) >= 1 && sorc(19) >= 1, &format!("the Inferno start and tick (st 11 {}, do 19 {})", sorc(11), sorc(19)), &run);
        } else {
            check(skill, launched(&run, missile) >= want, &format!("launches of {missile}"), &run);
        }
        if matches!(r.srvdofunc, 117 | 118 | 123) {
            check(skill, ran(&run, skill, r.srvdofunc) == allowed, &format!("do {}", r.srvdofunc), &run);
        }
        if r.srvdofunc == 123 {
            // Each watching client receives the Volcano position and random value.
            let want: Vec<(u8, u32, u32, u32)> = run
                .report
                .druid
                .iter()
                .filter_map(|e| if let DruidEvent::UnitMessage { skill: s, at, param, .. } = e { (*s == i32::from(skill)).then_some((*param, u32::MAX, at.0 as u32, at.1 as u32)) } else { None })
                .collect();
            let (seen, own) = (progressive(&run.observer, skill), progressive(&run.druid, skill));
            check(skill, want.len() == allowed && seen == want && own == want, &format!("0xA3 {want:?} on both streams: {seen:?} / {own:?}"), &run);
        }
        if skill != 230 {
            check(skill, !hits(&run.report).is_empty(), "a hit on the zombie", &run);
        }
        let (ok, what) = still(&run);
        check(skill, ok, &what, &run);
    }
    // Hurricane, Armageddon, Cyclone Armor: the state on both streams; the ticks.
    for (skill, state) in [(250u16, 144u8), (249, 145), (235, 151)] {
        let run = druid_run(104, &[Select(skill), At(100, 100)], &[]);
        check(skill, casts(&run.observer, skill) == 1, "1 cast", &run);
        check(skill, state_sent(&run.observer, 0, ARCHER_GUID, state) && state_sent(&run.druid, 0, ARCHER_GUID, state), &format!("state {state} on both streams"), &run);
        if skill != 235 {
            let func = if skill == 250 { 145 } else { 146 };
            check(skill, druid_events(&run, |e| matches!(e, DruidEvent::Tick { func: f, .. } if *f == func)) > 3, "active-state ticks", &run);
        }
        if skill == 249 {
            // Armageddon sends 0xA3 with parameter zero for each fireball point.
            let want: Vec<(u8, u32, u32, u32)> = run
                .report
                .druid
                .iter()
                .filter_map(|e| if let DruidEvent::UnitMessage { skill: 249, at, param, .. } = e { Some((*param, u32::MAX, at.0 as u32, at.1 as u32)) } else { None })
                .collect();
            let (seen, own) = (progressive(&run.observer, skill), progressive(&run.druid, skill));
            check(skill, !want.is_empty() && seen == want && own == want, &format!("0xA3 x{} on both streams ({} / {})", want.len(), seen.len(), own.len()), &run);
        }
        if skill == 250 {
            check(skill, !hits(&run.report).is_empty(), "a Hurricane hit on the zombie", &run);
        }
        let (ok, what) = still(&run);
        check(skill, ok, &what, &run);
    }
    // Both forms use unarmed player reach. Start melee in range and keep
    // Shock Wave outside it so a normal click must still cast without walking.
    for (form, state, token, skills) in [
        (223u16, 139u8, b"40", [(232u16, 103), (238, 103), (239, 103), (248, 103)]),
        (228, 140, b"TG", [(233, 103), (242, 103), (243, 104), (239, 103)]),
    ] {
        for (skill, zombie_x) in skills {
            let run = druid_run(zombie_x, &[Select(form), At(100, 100), Select(skill), Zombie, Zombie, Zombie], &[224]);
            check(skill, state_sent(&run.observer, 0, ARCHER_GUID, state) && state_sent(&run.druid, 0, ARCHER_GUID, state), &format!("form {form} state {state} on both streams"), &run);
            check(skill, ran(&run, form, 116) == 1, "do 116", &run);
            check(skill, casts(&run.observer, skill) >= 1, "a cast on the observer", &run);
            let r = row(skill);
            // The Druid functions log; Fire Claws' do 2 and Shock Wave's do 8 are shared.
            let func = if r.srvstfunc != 0 { r.srvstfunc } else { r.srvdofunc };
            let druid = matches!(func, 56..=58 | 114..=124);
            check(skill, !druid || ran(&run, skill, func) >= 1, &format!("function {func}"), &run);
            // Fury shares the multi-strike start handler (37).
            let fury = run.report.pal.iter().filter(|e| matches!(e, PalEvent::Skill { skill: 248, func: 37, ok: true, .. })).count();
            check(skill, skill != 248 || fury >= 1, "start 37 MultiStrike", &run);
            let formed = druid_events(&run, |e| matches!(e, DruidEvent::Anim { record, .. } if record.starts_with(token)));
            check(skill, formed >= 1, "the form's monster record", &run);
            check(skill, !hits(&run.report).is_empty() || skill == 243, "a hit on the zombie", &run);
            if skill == 243 {
                let m = if r.srvmissile[0] >= 0 { r.srvmissile[0] } else { r.srvmissile[1] };
                check(skill, launched(&run, m) >= 1, &format!("Shock Wave missile {m}"), &run);
            }
            let (ok, what) = still(&run);
            check(skill, ok, &what, &run);
        }
    }
    // Summons: one request each with the summon class.
    for skill in [221u16, 222, 226, 227, 231, 236, 237, 241, 246, 247] {
        let run = druid_run(104, &[Select(skill), At(102, 102)], &[]);
        check(skill, casts(&run.observer, skill) == 1, "1 cast", &run);
        let class = row(skill).summon;
        check(skill, run.report.summons.iter().any(|r| r.skill == i32::from(skill) && r.class == class), &format!("a summon request of class {class}"), &run);
        let (ok, what) = still(&run);
        check(skill, ok, &what, &run);
    }
    assert!(fails.is_empty(), "{} failing verdicts\n{}", fails.len(), fails.join("\n"));
}
