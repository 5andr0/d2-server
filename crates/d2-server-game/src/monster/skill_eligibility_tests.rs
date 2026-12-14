//! Skill eligibility, cast refusals, combat formulas, passive bonuses and Bone Spirit steering.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use super::super::can_use::{self, CANUSE_AURA, CANUSE_DELAY, CANUSE_MANA, CANUSE_NO_LEVEL, CANUSE_NOT_IN_GAME, CANUSE_OK, CANUSE_PASSIVE};
use super::super::skill_druid::DruidEvent;
use super::super::summon::SummonEvent;
use super::*;
use crate::monster::damage::{Damage, DamageHost, calculate_offensive_damage, calculate_physical_damage};
use crate::monster::hit::HitHost;

/// Player Attack1 mode.
const PLAYER_ATTACK1: u32 = 7;
const STATE_INFERNO: u32 = 12;
const STATE_BLOOD_MANA: u32 = 114;
const STAT_HITPOINTS: u32 = 6;
/// Skill armor and override percentages.
const STAT_SKILL_ARMOR_PERCENT: u32 = 171;
const STAT_ARMOR_OVERRIDE_PERCENT: u32 = 182;
/// Melee mastery accuracy, damage and critical chance.
const STAT_MASTERY_TH: u32 = 342;
const STAT_MASTERY_DMG: u32 = 343;
const STAT_MASTERY_CRIT: u32 = 344;
/// Item types: axe 28, sword 30 (ItemTypes.txt rows).
const ITYPE_AXE: i32 = 28;

fn eligibility_area(class: i32, levels: &[(i32, i32)]) -> (Area, UnitId) {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.rules.class.flags2 |= 1 << 9;
    area.st.combat.skill_levels.insert(0, levels.iter().copied().collect());
    area.st.units[0].class = class;
    area.st.units[0].set(cstat::MANA, 50_000);
    let i = shared();
    area.st.combat.arms.insert(0, ctables::arms(&i.anim, class, None, None));
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    area.st.units[0].room = area.st.units[z as usize].room;
    (area, z)
}

fn set_state(area: &mut Area, unit: UnitId, state: u32, on: bool) {
    let st = &mut area.st;
    st.units[unit as usize].states.set(&st.rules.states, state, on);
}

/// Check refusal precedence for invalid skills, level, aura, passive, resource costs and delay.
/// Skills with `AttackNoMana` retry Attack for results 1, 2 and 4.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn can_use_codes() {
    let rules = &shared().rules;
    let mut fails = Vec::new();
    let mut check = |what: &str, got: i32, want: i32| {
        if got != want {
            fails.push(format!("{what}: {got} want {want}"));
        }
    };
    let count = rules.skills.len() as i32;
    // 3: outside the table, or a record with InGame clear.
    let (mut area, _) = eligibility_area(1, &[(36, 1)]);
    check("skill -1", area.with_ctx(|ctx| ctx.can_use_skill(0, -1)), CANUSE_NOT_IN_GAME);
    check("skill count", area.with_ctx(|ctx| ctx.can_use_skill(0, count)), CANUSE_NOT_IN_GAME);
    if let Some(off) = (0..count).find(|&s| rules.skills[s as usize].flags & 0x400 == 0) {
        area.st.combat.skill_levels.get_mut(&0).unwrap().insert(off, 1);
        check(&format!("skill {off} InGame clear"), area.with_ctx(|ctx| ctx.can_use_skill(0, off)), CANUSE_NOT_IN_GAME);
    }
    // 7: Ice Bolt without a level.
    check("Ice Bolt level 0", area.with_ctx(|ctx| ctx.can_use_skill(0, 39)), CANUSE_NO_LEVEL);
    // 6: Might (98) is an aura; 5: Fire Mastery (61) is a passive.
    area.st.combat.skill_levels.get_mut(&0).unwrap().extend([(98, 1), (61, 1)]);
    check("Might", area.with_ctx(|ctx| ctx.can_use_skill(0, 98)), CANUSE_AURA);
    check("Fire Mastery", area.with_ctx(|ctx| ctx.can_use_skill(0, 61)), CANUSE_PASSIVE);
    // 0 with mana, 1 without.
    check("Fire Bolt with mana", area.with_ctx(|ctx| ctx.can_use_skill(0, 36)), CANUSE_OK);
    area.st.units[0].set(cstat::MANA, 0);
    check("Fire Bolt without mana", area.with_ctx(|ctx| ctx.can_use_skill(0, 36)), CANUSE_MANA);
    // Blood Mana: the cost against hit points (Fire Bolt's cost at level 1 is mana << manashift).
    let row = rules.skills[36];
    let cost = (i32::from(row.mana) as u32).wrapping_shl(row.manashift as u32 & 31) as i32;
    area.st.units[0].set(cstat::MANA, 50_000);
    set_state(&mut area, 0, STATE_BLOOD_MANA, true);
    area.st.units[0].set(STAT_HITPOINTS, cost - 1);
    check(&format!("Blood Mana, hit points {} < cost {cost}", cost - 1), area.with_ctx(|ctx| ctx.can_use_skill(0, 36)), CANUSE_MANA);
    area.st.units[0].set(STAT_HITPOINTS, cost);
    check("Blood Mana, hit points = cost", area.with_ctx(|ctx| ctx.can_use_skill(0, 36)), CANUSE_OK);
    set_state(&mut area, 0, STATE_BLOOD_MANA, false);
    // startmana: the first own skill with startmana whose level-1 cost fits below it.
    let start = (0..count).find(|&s| {
        let r = &rules.skills[s as usize];
        let cost = (i32::from(r.mana) as u32).wrapping_shl(r.manashift as u32 & 31) as i32;
        r.startmana > 0 && r.flags & 0x430 == 0x400 && cost < i32::from(r.startmana) * 0x100 - 1
    });
    match start {
        Some(s) => {
            let need = i32::from(rules.skills[s as usize].startmana) * 0x100;
            area.st.combat.skill_levels.get_mut(&0).unwrap().insert(s, 1);
            area.st.units[0].set(cstat::MANA, need - 1);
            check(&format!("skill {s} below startmana"), area.with_ctx(|ctx| ctx.can_use_skill(0, s)), CANUSE_MANA);
            set_state(&mut area, 0, STATE_INFERNO, true);
            check(&format!("skill {s} below startmana under Inferno"), area.with_ctx(|ctx| ctx.can_use_skill(0, s)), CANUSE_OK);
            set_state(&mut area, 0, STATE_INFERNO, false);
            area.st.units[0].set(cstat::MANA, need);
            check(&format!("skill {s} at startmana"), area.with_ctx(|ctx| ctx.can_use_skill(0, s)), CANUSE_OK);
        }
        None => check("an installed skill with startmana", 0, 1),
    }
    // 8: Frozen Orb (delay calc) under the skill delay state.
    area.st.units[0].set(cstat::MANA, 50_000);
    area.st.combat.skill_levels.get_mut(&0).unwrap().insert(64, 1);
    check("Frozen Orb", area.with_ctx(|ctx| ctx.can_use_skill(0, 64)), CANUSE_OK);
    set_state(&mut area, 0, STATE_SKILLDELAY, true);
    check("Frozen Orb under the delay", area.with_ctx(|ctx| ctx.can_use_skill(0, 64)), CANUSE_DELAY);
    check("Fire Bolt (no delay) under the delay", area.with_ctx(|ctx| ctx.can_use_skill(0, 36)), CANUSE_OK);
    set_state(&mut area, 0, STATE_SKILLDELAY, false);

    // The fallback: Bash without mana starts Attack, Fire Bolt without mana is refused with 1.
    let (mut area, _) = eligibility_area(4, &[(126, 1)]);
    area.st.units[0].set(cstat::MANA, 0);
    let bash = area.with_ctx(|ctx| ctx.cast_usability(0, 126));
    if bash != Ok(0) {
        fails.push(format!("Bash without mana: {bash:?} want Ok(0)"));
    }
    let (mut area, _) = eligibility_area(1, &[(36, 1)]);
    area.st.units[0].set(cstat::MANA, 0);
    let bolt = area.with_ctx(|ctx| ctx.cast_usability(0, 36));
    if bolt != Err(CANUSE_MANA) {
        fails.push(format!("Fire Bolt without mana: {bolt:?} want Err(1)"));
    }
    let logged: Vec<(i32, i32, i32)> =
        area.st.combat.druid.log.iter().filter_map(|e| if let DruidEvent::CanUse { skill, code, used, .. } = *e { Some((skill, code, used)) } else { None }).collect();
    if logged != [(36, CANUSE_MANA, 36)] {
        fails.push(format!("CanUse log {logged:?}"));
    }
    // The refusal message uses type 0x0E, color 1, argument zero and two empty names.
    let msg = can_use::not_enough_mana_message();
    if msg.len() != 40 || msg[..3] != [0x5A, 0x0E, 1] || msg[3..].iter().any(|&b| b != 0) {
        fails.push(format!("0x5A message {msg:02x?}"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Exercise magic synergies, elemental mastery and immunity, unarmed Bash and Whirlwind, Axe
/// Mastery critical rolls and Iron Skin defense. Bash adds fixed damage after queuing the hit.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hand_damage_vectors() {
    use crate::monster::defense::apply_defensive_reduction;
    let rules = &shared().rules;
    let mut fails = Vec::new();

    #[allow(clippy::type_complexity)]
    let nec: [(i32, i32, &[(i32, i32)], [i32; 4]); 4] = [
        (67, 1, &[], [512, 1024, 989, 741]),
        (67, 12, &[(84, 5), (93, 3)], [7321, 9574, 8258, 6193]),
        (84, 1, &[], [4096, 6144, 5479, 4109]),
        (84, 15, &[(67, 10), (93, 4)], [68428, 72483, 71505, 53628]),
    ];
    for (k, (skill, level, syn, want)) in nec.into_iter().enumerate() {
        let mut levels = vec![(skill, level)];
        levels.extend_from_slice(syn);
        let (mut area, z) = eligibility_area(2, &levels);
        area.st.units[z as usize].set(37, 25);
        let (lo, hi) = area.with_ctx(|ctx| ctx.skill_calc(0, |c| (c.server_min_damage(skill, level, true), c.server_max_damage(skill, level, true))));
        let mut seed = Seed::from_words(0x2468ACE + k as u32, 0x1357);
        let roll = super::super::roll_elemental_mastery(&mut seed, lo, hi, 0);
        let mut d = Damage { mag: roll, ..Damage::default() };
        area.with_ctx(|ctx| apply_defensive_reduction(ctx, 0, z, &mut d));
        let got = [lo, hi, roll, d.mag];
        if got != want {
            fails.push(format!("nec {skill} at {level} {syn:?}: {got:?} want {want:?}"));
        }
    }

    // (skill, level, mastery, mastery level, mastery stat, its value, min, max, roll, resist, after)
    #[allow(clippy::type_complexity)]
    let elem: [(i32, i32, i32, i32, u32, i32, i32, i32, i32, i32, i32); 5] = [
        (36, 5, 61, 5, 329, 58, 2304, 3072, 3721, 30, 2604),
        (36, 12, 61, 10, 329, 93, 5504, 7296, 12746, 30, 8922),
        (39, 5, 65, 5, 335, 40, 1792, 2816, 1794, 50, 1614),
        (39, 12, 65, 10, 335, 65, 4608, 6528, 5063, 50, 5822),
        (39, 5, 65, 5, 335, 40, 1792, 2816, 2188, 120, 0),
    ];
    for (k, (skill, level, mastery, mlevel, stat_id, value, lo_w, hi_w, roll_w, resist, after_w)) in elem.into_iter().enumerate() {
        let (mut area, z) = eligibility_area(1, &[(skill, level), (mastery, mlevel)]);
        let _ = skill_cast::apply_passive_skills(&mut area.st, 0);
        let got_value = area.st.units[0].stat(stat_id);
        let fire = rules.skills[skill as usize].etype == 1;
        let (lo, hi) = area.with_ctx(|ctx| ctx.skill_calc(0, |c| (c.server_min_damage(skill, level, false), c.server_max_damage(skill, level, false))));
        let roll_mastery = area.st.units[0].stat(if fire { cstat::PASSIVE_FIRE_MASTERY } else { cstat::PASSIVE_COLD_MASTERY });
        let mut seed = Seed::from_words(0x0BAD_F00D + k as u32, 0x77);
        let roll = super::super::roll_elemental_mastery(&mut seed, lo, hi, roll_mastery);
        area.st.units[z as usize].set(if fire { 39 } else { 43 }, resist);
        let mut d = if fire { Damage { fire: roll, ..Damage::default() } } else { Damage { cold: roll, ..Damage::default() } };
        area.with_ctx(|ctx| apply_defensive_reduction(ctx, 0, z, &mut d));
        let after = if fire { d.fire } else { d.cold };
        let got = (got_value, lo, hi, roll, after);
        let want = (value, lo_w, hi_w, roll_w, after_w);
        if got != want {
            fails.push(format!("elem {skill} at {level} + {mastery} at {mlevel}, resist {resist}: {got:?} want {want:?}"));
        }
    }

    // Skill, level, damage bonus percentage, physical damage, extra damage and total.
    for (k, (skill, level, en_w, phys_w, extra_w, total_w)) in
        [(126, 1, 50, 599, 256, 855), (126, 10, 95, 868, 2560, 3428), (151, 1, -50, 363, 0, 363), (151, 10, 22, 609, 0, 609)].into_iter().enumerate()
    {
        let row = rules.skills[skill as usize];
        let (mut area, _) = eligibility_area(4, &[(skill, level)]);
        let u = &mut area.st.units[0];
        u.set(stat::STRENGTH, 30);
        u.set(stat::MINDAMAGE, 1);
        u.set(stat::MAXDAMAGE, 2);
        u.seed = Seed::from_words(0xFACE + k as u32, 0x99);
        let en = area.with_ctx(|ctx| ctx.skill_calc_value(0, row.calc[0], skill, level));
        // Only Bash contributes the additional physical event damage roll here.
        let flat = if skill == 126 {
            let (lo, hi) = area.with_ctx(|ctx| ctx.skill_calc(0, |c| (c.server_min_damage(skill, level, true), c.server_max_damage(skill, level, true))));
            area.st.units[0].seed.draw_below(hi.wrapping_sub(lo)) as i32 + lo
        } else {
            0
        };
        let phys = area.with_ctx(|ctx| calculate_physical_damage(ctx, 0, true, None, 0, 0, en, flat as u32, 0x80)) as i32;
        let extra = if skill == 126 { area.with_ctx(|ctx| ctx.skill_calc_value(0, row.calc[1], skill, level)) << 8 } else { 0 };
        let got = (en, phys, extra, phys + extra);
        if got != (en_w, phys_w, extra_w, total_w) {
            fails.push(format!("melee {skill} at {level}: {got:?} want {:?}", (en_w, phys_w, extra_w, total_w)));
        }
    }

    // Axe Mastery: (level, th, dmg, crit, total after the crit roll)
    for (k, (mlevel, th_w, dmg_w, crit_w, total_w)) in [(1, 28, 28, 5, 1989), (8, 84, 63, 21, 5626)].into_iter().enumerate() {
        let (mut area, z) = eligibility_area(4, &[(128, mlevel)]);
        let i = shared();
        let axe = item(i, b"hax", WEAPON_GUID, &[]);
        for (id, value) in weapon_damage_stats(&axe.profile) {
            area.st.units[0].set(id, value);
        }
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, 4, Some(axe), None));
        let _ = skill_cast::apply_passive_skills(&mut area.st, 0);
        let layered = [STAT_MASTERY_TH, STAT_MASTERY_DMG, STAT_MASTERY_CRIT].map(|s| area.st.units[0].stat(layer(ITYPE_AXE, s)));
        area.st.units[0].set(stat::STRENGTH, 40);
        area.st.units[0].seed = Seed::from_words(0xA11CE + k as u32, 5);
        let mut d = Damage::default();
        area.with_ctx(|ctx| calculate_offensive_damage(ctx, 0, z, &mut d, 0, 0x80));
        let got = (layered, d.phys);
        if got != ([th_w, dmg_w, crit_w], total_w) {
            fails.push(format!("axe mastery {mlevel}: {got:?} want {:?}", ([th_w, dmg_w, crit_w], total_w)));
        }
    }

    // Iron Skin: (level, percent, [(armor, dex, override, defense)])
    for (mlevel, pct_w, cases) in [(1, 30, [(100, 30, 0, 139), (-20, 0, 0, -14), (100, 30, 50, 208)]), (10, 120, [(100, 30, 0, 235), (-20, 0, 0, 4), (100, 30, 50, 352)])] {
        let (mut area, _) = eligibility_area(4, &[(145, mlevel)]);
        let _ = skill_cast::apply_passive_skills(&mut area.st, 0);
        let pct = area.st.units[0].stat(STAT_SKILL_ARMOR_PERCENT);
        if pct != pct_w {
            fails.push(format!("iron skin {mlevel}: percent {pct} want {pct_w}"));
        }
        for (armor, dex, over, want) in cases {
            let u = &mut area.st.units[0];
            u.set(stat::ARMORCLASS, armor);
            u.set(stat::DEXTERITY, dex);
            u.set(STAT_ARMOR_OVERRIDE_PERCENT, over);
            let got = area.with_ctx(|ctx| HitHost::defense(ctx, 0));
            if got != want {
                fails.push(format!("iron skin {mlevel}: armor {armor} dex {dex} override {over}: defense {got} want {want}"));
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Weapon swaps leave passive mastery bonuses layered by item type.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_swap_switches_the_mastery() {
    use super::inventory_moves::{equipped, loot_area, run};
    let (mut area, g) = loot_area(&[(b"ssd ", |i| equipped(4)(i)), (b"hax ", |i| equipped(11)(i))]);
    let (sword, axe) = (g[0], g[1]);
    let u = &mut area.st.units[0];
    u.class = 4;
    u.set(stat::STRENGTH, 100);
    u.set(stat::DEXTERITY, 100);
    u.set(stat::LEVEL, 30);
    area.st.combat.skill_levels.insert(0, [(127, 3), (128, 8)].into());
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    let _ = skill_cast::apply_passive_skills(&mut area.st, 0);
    let sword_dmg = area.st.units[0].stat(layer(30, STAT_MASTERY_DMG));
    let axe_dmg = area.st.units[0].stat(layer(ITYPE_AXE, STAT_MASTERY_DMG));
    let bonus = |area: &mut Area| {
        area.with_ctx(|ctx| {
            let weapon = DamageHost::active_weapon(ctx, 0)?;
            Some((weapon, DamageHost::item_bonus_damage(ctx, 0, weapon, 1)))
        })
    };
    let mut fails = Vec::new();
    if sword_dmg <= 0 || axe_dmg <= 0 || sword_dmg == axe_dmg {
        fails.push(format!("mastery layers sword {sword_dmg} axe {axe_dmg}"));
    }
    let before = bonus(&mut area);
    if before != Some((sword, sword_dmg)) {
        fails.push(format!("before the swap {before:?} want {:?}", (sword, sword_dmg)));
    }
    if run(&mut area, vec![0x60]) != crate::item::pickup::Status::Ok {
        fails.push("0x60 refused".into());
    }
    let swapped = bonus(&mut area);
    if swapped != Some((axe, axe_dmg)) {
        fails.push(format!("after the swap {swapped:?} want {:?}", (axe, axe_dmg)));
    }
    area.st.loot.as_mut().unwrap().end_frame();
    let _ = run(&mut area, vec![0x60]);
    let back = bonus(&mut area);
    if back != Some((sword, sword_dmg)) {
        fails.push(format!("after the swap back {back:?} want {:?}", (sword, sword_dmg)));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

mod bone_spirit_path_vectors {
    include!("bone_spirit_path_vectors.rs");
}

/// Check Bone Spirit's new target, direction and fixed-point movement at velocity 0x900, three
/// quarters of its base speed.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn bone_spirit_reaim_matches_recorded_paths() {
    use bone_spirit_path_vectors::{BONE_SPIRIT_PATHS, OLD_DIRECTION, VELOCITY};
    const BONE_SPIRIT: i32 = 93;
    let missile = shared().rules.skills[BONE_SPIRIT as usize].srvmissile.iter().copied().find(|&m| m > 0).expect("Bone Spirit srvmissile");
    let (mut area, z) = super::summon_tests::class_area(2, &[(BONE_SPIRIT, 1)], 20, &[(110, 100)]);
    extend_path_grid(&mut area);
    let z = z[0];
    let mut fails = Vec::new();
    for &(fixed, target, ret, sp1, direction, (vx, vy, velocity)) in BONE_SPIRIT_PATHS {
        let name = format!("fixed ({:#x}, {:#x}) target {target:?}", fixed.0, fixed.1);
        let at = cell(fixed);
        let args = super::super::skill_sor::missile_args(missile, BONE_SPIRIT, 1, Some(at), (at.0 + 1, at.1));
        let Some(guid) = area.with_ctx(|ctx| ctx.creating_missile(0, &args)) else {
            fails.push(format!("{name}: no missile"));
            continue;
        };
        {
            let f = area.st.combat.flights.get_mut(&guid).unwrap();
            if f.velocity != VELOCITY {
                fails.push(format!("{name}: created velocity {:#x} want {VELOCITY:#x}", f.velocity));
            }
            f.fixed = fixed;
            f.direction = OLD_DIRECTION;
            f.velocity = VELOCITY;
        }
        area.st.units[z as usize].pos = target;
        area.with_ctx(|ctx| ctx.guided_steer(guid, z, 4));
        let f = &area.st.combat.flights[&guid];
        let step = |d: i32| d.wrapping_mul(f.velocity.wrapping_mul(1024) >> 6) >> 12;
        let got = ((f.sp1.0 as u16, f.sp1.1 as u16), f.direction, (step(f.direction.0), step(f.direction.1)), f.velocity);
        let want = if ret == 0 { (sp1, OLD_DIRECTION, (step(OLD_DIRECTION.0), step(OLD_DIRECTION.1)), VELOCITY) } else { (sp1, direction, (vx, vy), velocity) };
        if got != want {
            fails.push(format!("{name}: {got:?} want {want:?}"));
        }
        area.st.combat.flights.remove(&guid);
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

// ---- TCP: one batched run ----

#[derive(Clone, Copy, Debug)]
enum Step {
    /// 0x3C: the skill on the left hand (3 frames).
    Select(u16),
    /// 0x06 on the zombie, then `gap` frames.
    Unit(u32),
    /// 0x05 at a point, then `gap` frames.
    At(i32, i32, u32),
}

struct Run {
    own: Vec<Vec<u8>>,
    observer: Vec<Vec<u8>>,
    report: EncounterReport,
}

#[derive(Clone)]
struct Case {
    class: u8,
    mana: i32,
    levels: Vec<(i32, i32)>,
    steps: Vec<Step>,
    frames: u32,
    zombie: (i32, i32),
    hp: i16,
    /// `(hireling id, guid, unit)`: a loaded hireling placed next to the zombie.
    hireling: Option<(u16, u32, Arc<AtomicU32>)>,
    /// Installed monster classes the area runs (with every skill's `summon` class and the
    /// installed MonStats AI rows); none keeps the fixture server.
    classes: Vec<i32>,
}

/// The installed rules of one monster class (`ClassTables::rules`, expansion multiplayer
/// Normal), so a Hydra head or a hireling runs its own MonStats row and think.
fn class_rules(class: i32) -> Rules {
    use crate::live_handoff::{ClassTables, LiveGame};
    static TABLES: std::sync::OnceLock<ClassTables> = std::sync::OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        ClassTables::read(&mut archives).unwrap()
    });
    tables.rules(class, LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap()
}

/// [`serve_script`] on `serve_level_encounter` with further monster `classes`.
fn serve_classes(config: EncounterHost, script: Vec<u8>, classes: Vec<Rules>, setup: impl FnOnce(&mut Area) + Send + 'static) -> (Vec<u8>, Vec<u8>, EncounterReport) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || crate::monster::encounter::serve_level_encounter(&listener, &config, classes, Default::default(), setup));
    let read = |script: Vec<u8>| {
        let mut wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
        wire.write_all(&script).unwrap();
        thread::spawn(move || {
            let mut received = Vec::new();
            wire.read_to_end(&mut received).unwrap();
            received
        })
    };
    let own = read(script);
    let observer = read(logon(4, b"Observer"));
    let report = server.join().unwrap().unwrap();
    (own.join().unwrap(), observer.join().unwrap(), report)
}

fn hireling_tables() -> Arc<crate::monster::live::combat::merc_load::HirelingTables> {
    static TABLES: std::sync::OnceLock<Arc<crate::monster::live::combat::merc_load::HirelingTables>> = std::sync::OnceLock::new();
    TABLES
        .get_or_init(|| {
            let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
            let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
            let strings = archives.load_strings().unwrap();
            let tables = crate::monster::live::combat::merc_load::HirelingTables::load(&mut archives, &strings).unwrap();
            Arc::new(tables)
        })
        .clone()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn guard_equipment_registers_hit_effects_on_load_and_cursor_changes() {
    use super::inventory_moves::{LOOT_SEED, loot_data};
    use crate::item::{drop::quality, generate::{drop_context, flag}, ground::Loot, hireling::HirelingInventory, pickup::Status};
    use crate::monster::live::{STATE_COLD, STATE_FREEZE};

    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 100, seed: (1, 666), room: 1, class: None, creation_level: None };
    let mut area = Area::new(class_rules(5), &game, &[archer_spec()], &[spawn]);
    area.st.combat.rules = Some(shared().rules.clone());
    let tables = hireling_tables();
    let experience = merc_load::base_experience(50, tables.text(true, 6, 50).unwrap().exp_per_lvl);
    area.set_hireling_tables(tables);
    let saved = d2_save::save_header::SavedHireling {
        seed: 1, name_index: 0, hireling_id: 6, experience: experience as u32, dead: false,
    };
    let plan = area.plan_hireling(&saved, 0).unwrap();
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let mut gear = HirelingInventory { guid: 0x500, owner_client: 0, inventory: Default::default() };
    // Iceblink freezes on hit. Stealskull supplies five percent life steal.
    for (base, slot) in [(b"spl", 3), (b"xlm", 1)] {
        let class = loot.data.tables.class_from_code(code(base)).unwrap();
        let index = loot.data.tables.uniques.iter().position(|row| row.code == code(base)).unwrap();
        let drop = drop_context(class, quality::UNIQUE, index as i32 + 1, 0, -1, 85, (100, 100), true, 0);
        let mut item = loot.generate_ground_item(&drop).unwrap();
        assert_eq!(item.file_index, index as i32);
        item.flags |= flag::IDENTIFIED;
        item.place_on_body(slot);
        gear.inventory.items.push(item);
    }
    loot.hirelings.push(gear);
    area.st.loot = Some(loot);
    let guard = area.place_loaded_hireling(0, &plan, 0x500, (2, 666), (102, 100), 1).unwrap();
    let zombie = 1;
    let freeze_events = |area: &Area| {
        let mut kinds: Vec<_> = area.st.combat.sorc.unit_events.get(&guard).into_iter().flatten()
            .filter(|e| e.queue == 2 && e.skill == 134 << 16 && e.func == 14)
            .map(|e| e.kind).collect();
        kinds.sort_unstable();
        kinds
    };
    assert_eq!(freeze_events(&area), [5, 6]);
    let command = |body_loc| ClientMessage::DropPickupMercItem(c2s::DropPickupMercItem { body_loc }).encode();
    assert_eq!(area.merc_equip(&mut game, 0, &command(3)), Some(Status::Ok));
    assert!(freeze_events(&area).is_empty());
    assert_eq!(area.merc_equip(&mut game, 0, &command(0)), Some(Status::Ok));
    assert_eq!(freeze_events(&area), [5, 6]);
    area.with_ctx(|ctx| ctx.recalc_hireling_inventory(guard).unwrap());
    assert_eq!(freeze_events(&area), [5, 6]);

    // At this level the Guard always freezes a Normal zombie on a melee hit.
    area.with_ctx(|ctx| {
        assert_eq!(ctx.merc_type_of(guard), 2);
        ctx.um(zombie).set(stat::HITPOINTS, 100 << 8);
        ctx.um(guard).set(stat::HITPOINTS, 50 << 8);
        let life_leech = ctx.u(guard).stat(cstat::LIFEDRAINMINDAM);
        assert_eq!(life_leech, 5);
        let mut hit = Damage { result_flags: 1, phys: 20 << 8, dmg_total: 20 << 8, life_leech, ..Damage::default() };
        ctx.apply_damage_to_unit(guard, zombie, &mut hit, false);
        assert!(ctx.u(zombie).state(STATE_FREEZE));
        assert_eq!(ctx.u(guard).stat(stat::HITPOINTS), 51 << 8);

        // The attacking Guard takes the player share of thorns. On the receiving
        // end it is chilled instead of frozen and its stun is capped.
        ctx.um(zombie).set(stat::THORNS_PERCENT, 80);
        ctx.apply_reflected_damage(guard, zombie, &hit);
        assert_eq!(ctx.u(guard).stat(stat::HITPOINTS), 49 << 8);
        ctx.apply_freeze(zombie, 50, guard);
        assert!(ctx.u(guard).state(STATE_COLD));
        assert!(!ctx.u(guard).state(STATE_FREEZE));
        ctx.apply_stun(zombie, 50, guard);
        let states = &ctx.u(guard).states;
        let stun = states.by_state(STATE_STUNNED).unwrap();
        assert_eq!(states.lists[stun].timeout, ctx.now() as i32 + 13);
    });
}

fn newly_hired_guard() -> (Game, Area, UnitId) {
    use super::inventory_moves::{LOOT_SEED, loot_data};
    use crate::item::ground::Loot;
    use crate::monster::live::combat::{merc_load::PETTYPE_HIREABLE, npc_merc::Hire, summon::PetList};

    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    game.clients[0].level = 31;
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 100, seed: (1, 666), room: 1, class: None, creation_level: None };
    let owner = PlayerSpec { stats: &[], ..archer_spec() };
    let mut area = Area::new(class_rules(68), &game, &[owner], &[spawn]);
    assert_eq!(area.st.rules.class.drain[0], 100);
    assert_eq!(area.st.rules.class.cold_effect[0], -50);
    area.st.classes.push(class_rules(338));
    area.st.combat.rules = Some(shared().rules.clone());
    let mut lists = vec![PetList::default(); PETTYPE_HIREABLE + 1];
    lists[PETTYPE_HIREABLE].max = 1;
    area.st.combat.summon.pets.insert(0, lists);
    let tables = hireling_tables();
    let level = 30;
    let row = (0..256).filter_map(|id| tables.text(true, id, level))
        .find(|r| r.class_id == 338 && r.skills.contains(&104)).expect("Defiance Guard");
    let hire = Hire {
        class_id: row.class_id, hireling_id: row.id, name_id: row.name_first, seed: 1, level,
        experience: merc_load::base_experience(level, row.exp_per_lvl), skills_count: shared().rules.skills.len() as i32,
    };
    area.set_hireling_tables(tables);
    area.st.loot = Some(Loot::new(loot_data(), LOOT_SEED));
    area.finish_merc_hire(0, &hire, 0x500, (2, 666), ((102, 100), 1)).unwrap();
    let guard = area.with_ctx(|ctx| ctx.hireling_of(0, false)).unwrap();
    (game, area, guard)
}

fn guard_armor_on_cursor(area: &mut Area, base: &[u8; 3]) -> i32 {
    use crate::item::{drop::quality, generate::{drop_context, flag}};

    let loot = area.st.loot.as_mut().unwrap();
    let class = loot.data.tables.class_from_code(code(base)).unwrap();
    let index = loot.data.tables.uniques.iter().position(|row| row.code == code(base)).unwrap();
    let drop = drop_context(class, quality::UNIQUE, index as i32 + 1, 0, -1, 85, (100, 100), true, 0);
    let mut armor = loot.generate_ground_item(&drop).unwrap();
    assert_eq!(armor.file_index, index as i32);
    armor.flags |= flag::IDENTIFIED;
    super::inventory_moves::on_cursor(None)(&mut armor);
    loot.inventory(0).items.push(armor);
    class
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn newly_hired_guard_iceblink_slows_existing_walk() {
    use crate::item::pickup::Status;
    use crate::monster::ai::ModeChange;

    let equip = ClientMessage::DropPickupMercItem(c2s::DropPickupMercItem { body_loc: 0 }).encode();
    // Greyform and Iceblink both occupy the torso. Only the splint mail slows the Guard.
    for base in [b"qui", b"spl"] {
        let (mut game, mut area, guard) = newly_hired_guard();
        let armor = guard_armor_on_cursor(&mut area, base);
        let penalty = area.st.loot.as_ref().unwrap().data.tables.item(armor).unwrap().speed();
        if base == b"spl" {
            assert!(penalty > 0);
        } else {
            assert_eq!(penalty, 0);
        }
        let change = ModeChange { mode: mode::WALK, target: None, x: 98, y: 104, path_type: None };
        assert_eq!(area.with_ctx(|ctx| ctx.lifecycle_transition(guard, change, true)), 1);
        let (percent, speed, fixed, direction, route, frame) = area.with_ctx(|ctx| {
            assert_eq!(ctx.mon_process_unit_movement(guard), 1);
            ctx.mon_advance(guard);
            // Consume the initial walk announcement before the equipment update.
            let unit = ctx.um(guard);
            assert!(unit.do_update);
            unit.do_update = false;
            let path = unit.path.dynamic.as_ref().unwrap();
            let percent = unit.stat(stat::VELOCITYPERCENT);
            let route = (path.target, path.points, path.point_index);
            (percent, path.velocity, path.fixed, path.dir_vector, route, unit.anim.gfx_frame)
        });
        assert_eq!(area.merc_equip(&mut game, 0, &equip), Some(Status::Ok));
        let worn = area.st.loot.as_ref().unwrap().hireling_items(0x500);
        assert_eq!(worn.len(), 1);
        assert_eq!(worn[0].class_id, armor);
        area.with_ctx(|ctx| {
            let unit = ctx.u(guard);
            assert_eq!(unit.mode, mode::WALK);
            assert!(unit.path.walk_timer);
            assert!(!unit.do_update, "equipment queued another walk");
            assert_eq!(unit.anim.gfx_frame, frame);
            let path = unit.path.dynamic.as_ref().unwrap();
            assert_eq!((path.target, path.points, path.point_index), route);
            assert_eq!(path.fixed, fixed);
            assert_eq!(unit.stat(stat::VELOCITYPERCENT), percent - penalty);
            let class = &ctx.st.class_rules(guard).class;
            let rate = (percent - penalty).max(25);
            let velocity = (i32::from(class.velocity) << 8) * rate / 100;
            assert_eq!(speed, (i32::from(class.velocity) << 8) * percent / 100);
            assert_eq!(velocity < speed, base == b"spl");
            assert_eq!((path.velocity, path.max_velocity), (velocity, velocity));
            assert_eq!(unit.anim.speed, class.walk_anim_speed * rate / 100);
            assert_eq!(ctx.mon_process_unit_movement(guard), 1);
            let next = ctx.u(guard).path.dynamic.as_ref().unwrap().fixed;
            for axis in 0..2 {
                let step = direction[axis] * velocity >> 8;
                assert_ne!(step, 0);
                assert_eq!(next[axis].wrapping_sub(fixed[axis]) as i32, step);
            }
        });
    }
}

fn hired_guard_hit(jab: bool, bonuses: bool) {
    use super::inventory_moves::{carry, on_cursor, stored};
    use crate::item::{generate::{flag, stat as item_stat}, pickup::Status};
    use crate::monster::live::{STATE_FREEZE, combat::mon_skill::MODE_SEQUENCE};

    let (mut game, mut area, guard) = newly_hired_guard();
    let equip = ClientMessage::DropPickupMercItem(c2s::DropPickupMercItem { body_loc: 0 }).encode();
    let loot = area.st.loot.as_mut().unwrap();
    let spear = carry(loot, b"spr ", |item| {
        stored(0, 0, None)(item);
        item.flags |= flag::SOCKETED | flag::IDENTIFIED;
        item.set(item_stat::ITEM_NUMSOCKETS, 1);
    });
    if bonuses {
        let amn = carry(loot, b"r11 ", on_cursor(None));
        let insert = ClientMessage::InsertSocket(c2s::InsertSocket { cursor_item_id: amn, item_id: spear }).encode();
        assert_eq!(loot.socket_item(0, &insert, false), Status::Ok);
    }
    loot.take_item_to_cursor(0, spear, false, false, false).unwrap();
    assert_eq!(area.merc_equip(&mut game, 0, &equip), Some(Status::Ok));
    if bonuses {
        guard_armor_on_cursor(&mut area, b"spl");
        assert_eq!(area.merc_equip(&mut game, 0, &equip), Some(Status::Ok));
    }
    assert_eq!(area.st.loot.as_ref().unwrap().hireling_items(0x500).len(), if bonuses { 2 } else { 1 });
    if jab {
        assert!(area.st.combat.skill_levels[&guard][&10] > 0);
        area.st.combat.current_skill.insert(guard, 10);
    }
    let target = 1;
    super::mon_skill_tests::set_monster_target(&mut area, guard, Some(target));
    area.with_ctx(|ctx| {
        assert_eq!(ctx.u(target).stat(stat::LEVEL), 16);
        assert_eq!(ctx.u(target).stat(crate::monster::defense::stat::COLDRESIST), 0);
        assert_eq!(ctx.merc_type_of(guard), 2);
        let leech = ctx.u(guard).stat(cstat::LIFEDRAINMINDAM);
        assert_eq!((leech, ctx.u(guard).stat(134)), if bonuses { (7, 1) } else { (0, 0) });
        let life = ctx.u(guard).stat(stat::MAXHP) / 2;
        let hp = 1000 << 8;
        ctx.um(target).set(stat::MAXHP, hp);
        ctx.um(target).set(stat::HITPOINTS, hp);
        ctx.um(guard).set(stat::HITPOINTS, life);
        // Advance only attack callbacks, leaving regeneration timers idle. Stop on the
        // first landed strike, even when the first thrust of a sequence misses.
        for _ in 0..8 {
            ctx.set_anim_mode(guard, if jab { MODE_SEQUENCE } else { mode::ATTACK1 });
            if !jab {
                ctx.recalculate_combat_stats(guard, mode::ATTACK1);
            }
            for _ in 0..if jab { 10 } else { 1 } {
                if jab {
                    ctx.mon_update_skill_cast_animation(guard);
                } else {
                    ctx.mon_process_skill_cast(guard);
                }
                let remaining = ctx.u(target).stat(stat::HITPOINTS);
                let gain = ctx.u(guard).stat(stat::HITPOINTS) - life;
                if remaining == hp {
                    assert_eq!(gain, 0);
                    assert!(!ctx.u(target).state(STATE_FREEZE));
                    continue;
                }
                // Only physical damage, with full drain effectiveness on a Normal Sand Maggot.
                assert!(remaining > 0 && remaining < hp);
                let expected = (hp - remaining) * leech / 100;
                assert_eq!(expected > 0, bonuses);
                assert!(life + expected < ctx.u(guard).stat(stat::MAXHP));
                assert_eq!(gain, expected);
                assert_eq!(ctx.u(target).state(STATE_FREEZE), bonuses);
                return;
            }
        }
        panic!("Guard never landed a hit (jab={jab}, bonuses={bonuses})");
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn newly_hired_guard_melee_freezes_and_steals_life() {
    for bonuses in [false, true] {
        hired_guard_hit(false, bonuses);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn newly_hired_guard_jab_freezes_and_steals_life() {
    for bonuses in [false, true] {
        hired_guard_hit(true, bonuses);
    }
}

/// A caster (`class`) at (100, 100) with mana and max mana `mana`, life 500; the steps from
/// frame 90; the zombie at `zombie` with life `hp`; the partied idle observer; installed
/// states; the Blood Moor.
fn run_eligibility_case(case: Case) -> Run {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, case.hp, None);
    config.rules.states = super::sorc::installed_states().clone();
    config.rules.class.flags2 |= 1 << 9;
    config.rules.class.cold_effect = [-50; 3];
    config.frames = case.frames;
    config.spawns[0].x = case.zombie.0;
    config.spawns[0].y = case.zombie.1;
    let client = &mut config.clients[0].client;
    client.class = case.class;
    client.char_name = b"Caster".to_vec();
    let unit = client.unit.as_mut().unwrap();
    unit.mana = case.mana << 8;
    unit.max_mana = case.mana << 8;
    unit.hitpoints = 500 << 8;
    unit.max_life = 500 << 8;
    let mut script = logon(case.class, b"Caster");
    config.commands = Vec::new();
    let mut frame = 90;
    for step in &case.steps {
        match *step {
            Step::Select(skill_id) => {
                config.commands.push((frame, Command::SelectSkill { client: 0 }));
                script.push(0x3C);
                script.extend(skill_id.to_le_bytes());
                script.extend(0x8000u16.to_le_bytes());
                script.extend(u32::MAX.to_le_bytes());
                frame += 3;
            }
            Step::Unit(gap) => {
                config.commands.push((frame, Command::LeftSkillOnUnit { client: 0 }));
                script.push(0x06);
                script.extend(1u32.to_le_bytes());
                script.extend(ZOMBIE_GUID.to_le_bytes());
                frame += gap;
            }
            Step::At(x, y, gap) => {
                config.commands.push((frame, Command::LeftSkillOnLocation { client: 0 }));
                script.push(0x05);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
                frame += gap;
            }
        }
    }
    let levels: BTreeMap<i32, i32> = case.levels.iter().copied().collect();
    let class = i32::from(case.class);
    let hireling = case.hireling.clone();
    let near = (case.zombie.0 - 4, case.zombie.1);
    let installed = !case.classes.is_empty();
    let setup = move |area: &mut Area| {
        if installed {
            super::summon_tests::install_monstats(area);
        }
        let i = shared();
        area.st.combat.rules = Some(i.rules.clone());
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, class, None, None));
        area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
        area.st.combat.skill_levels.insert(0, levels);
        area.st.combat.level_id = 2;
        if let Some((id, guid, slot)) = hireling {
            area.set_hireling_tables(hireling_tables());
            let saved = d2_save::save_header::SavedHireling { seed: 0x1234, name_index: 0, hireling_id: id, experience: 50_000, dead: false };
            let room = area.st.units[0].room.unwrap_or(1);
            if let Some(plan) = area.plan_hireling(&saved, 0)
                && let Some(merc) = area.place_loaded_hireling(0, &plan, guid, (0x2468, 666), near, room)
            {
                slot.store(merc, Ordering::Relaxed);
            }
        }
        if installed {
            crate::monster::live::combat::mon_skill::init_spawned_skills(&mut area.st);
        }
    };
    let (own, observer, report) = if installed {
        let mut classes = super::summon_tests::summon_classes().rules.clone();
        let have: BTreeSet<i32> = classes.iter().map(|r| r.class.id).collect();
        classes.extend(case.classes.iter().filter(|c| !have.contains(c)).map(|&c| class_rules(c)));
        serve_classes(config, script, classes, setup)
    } else {
        serve_script(config, script, setup)
    };
    Run { own: packets(&own), observer: packets(&observer), report }
}

fn casts(stream: &[Vec<u8>], skill_id: u16) -> usize {
    stream.iter().filter(|p| matches!(p[0], 0x4C | 0x4D) && p.len() >= 8 && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill_id.to_le_bytes()).count()
}

fn can_use_log(run: &Run, skill_id: i32) -> Vec<(u32, i32, i32)> {
    run.report.druid.iter().filter_map(|e| if let DruidEvent::CanUse { frame, skill, code, used, .. } = *e { (skill == skill_id).then_some((frame, code, used)) } else { None }).collect()
}

fn mana_messages(run: &Run) -> usize {
    let want = can_use::not_enough_mana_message();
    run.own.iter().filter(|p| **p == want).count()
}

/// A loaded hireling that learns a Sorceress missile skill (the Act 3 casters), found by
/// placing each saved id in an area.
fn caster_hireling() -> Option<(u16, i32, Vec<i32>)> {
    let casters = [36, 38, 39, 44, 45, 47, 49, 55];
    for id in 1..=60u16 {
        let (mut area, _) = super::summon_tests::class_area(4, &[], 20, &[]);
        area.set_hireling_tables(hireling_tables());
        let saved = d2_save::save_header::SavedHireling { seed: 0x1234, name_index: 0, hireling_id: id, experience: 50_000, dead: false };
        let Some(plan) = area.plan_hireling(&saved, 0) else { continue };
        let Some(merc) = area.place_loaded_hireling(0, &plan, 0x500, (1, 666), (110, 100), 1) else { continue };
        let learned: Vec<i32> = area.st.combat.skill_levels.get(&merc).map(|l| l.keys().copied().collect()).unwrap_or_default();
        if learned.iter().any(|s| casters.contains(s)) {
            return Some((id, area.st.units[merc as usize].class, learned));
        }
    }
    None
}

/// Batch TCP checks for cast refusals, skill effects and observer packets.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn eligibility_tcp_cases() {
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();
    let mut check = |what: &str, ok: bool, run: &Run| {
        if !ok {
            let unported: Vec<&str> = run.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
            fails.push(format!(
                "{what}\n  launches {:?}\n  druid {:?}\n  summon {:?}\n  unported {unported:?}",
                run.report.missiles.iter().take(30).collect::<Vec<_>>(),
                run.report.druid.iter().take(30).collect::<Vec<_>>(),
                run.report.summon_log.iter().take(20).collect::<Vec<_>>(),
            ));
        }
    };
    let base = Case { class: 1, mana: 0, levels: vec![], steps: vec![], frames: 220, zombie: (106, 100), hp: 2000, hireling: None, classes: vec![] };

    // Fire Bolt without mana.
    let run = run_eligibility_case(Case { levels: vec![(36, 1)], steps: vec![Step::Select(36), Step::At(106, 100, 25)], ..base.clone() });
    let log = can_use_log(&run, 36);
    check(&format!("Fire Bolt without mana: CanUse {log:?}"), log.len() == 1 && log[0].1 == CANUSE_MANA && log[0].2 == 36, &run);
    check(&format!("Fire Bolt without mana: one 0x5A 0x0E ({})", mana_messages(&run)), mana_messages(&run) == 1, &run);
    check("Fire Bolt without mana: no 0x5A on the observer", !run.observer.iter().any(|p| p[0] == 0x5A && p.get(1) == Some(&0x0E)), &run);
    check("Fire Bolt without mana: no cast", casts(&run.observer, 36) == 0 && launches(&run.report).is_empty(), &run);

    // Bash without mana: Attack.
    let run = run_eligibility_case(Case { class: 4, levels: vec![(126, 1)], steps: vec![Step::Select(126), Step::Unit(40)], zombie: (102, 100), ..base.clone() });
    let log = can_use_log(&run, 126);
    check(&format!("Bash without mana: CanUse {log:?}"), !log.is_empty() && log.iter().all(|e| e.1 == CANUSE_OK && e.2 == 0), &run);
    // The fallback runs the Attack skill: `Attack1` with the hand-to-hand record and its hit
    // roll (`melee_attack1`); Bash's cast never shows.
    let attack1 = run.report.events.iter().filter(|e| matches!(e, Event::Mode { unit: 0, mode: PLAYER_ATTACK1, .. })).count();
    let swings = run.report.events.iter().filter(|e| matches!(e, Event::Hit { attacker: 0, .. })).count();
    check(&format!("Bash without mana: Attack1 {attack1} hits {swings} Bash casts {}", casts(&run.observer, 126)), attack1 >= 1 && swings >= 1 && casts(&run.observer, 126) == 0, &run);
    check("Bash without mana: no 0x5A", mana_messages(&run) == 0, &run);

    // Frozen Orb under its delay.
    let run = run_eligibility_case(Case { mana: 500, levels: vec![(64, 1)], steps: vec![Step::Select(64), Step::At(106, 100, 20), Step::At(106, 100, 60), Step::At(106, 100, 25)], ..base.clone() });
    let log = can_use_log(&run, 64);
    let codes: Vec<i32> = log.iter().map(|e| e.1).collect();
    check(&format!("Frozen Orb: CanUse codes {codes:?}"), codes == [CANUSE_OK, CANUSE_DELAY, CANUSE_OK], &run);
    check(&format!("Frozen Orb: {} casts", casts(&run.observer, 64)), casts(&run.observer, 64) == 2, &run);
    check("Frozen Orb: no 0x5A", mana_messages(&run) == 0, &run);

    // Hydra heads until the expiry.
    let range = super::super::missile_druid::skill_range(&rules.skills[62], 1);
    let head = rules.skills[62].summon;
    let run = run_eligibility_case(Case { mana: 500, levels: vec![(62, 1)], steps: vec![Step::Select(62), Step::At(104, 102, 25)], frames: 93 + range as u32 + 160, zombie: (108, 100), hp: 30000, classes: vec![head, head + 1, head + 2], ..base.clone() });
    let spawns: Vec<(u32, UnitId)> = run.report.summon_log.iter().filter_map(|e| if let SummonEvent::Spawn { frame, unit, .. } = *e { Some((frame, unit)) } else { None }).collect();
    check(&format!("Hydra: 3 heads {spawns:?}"), spawns.len() == 3, &run);
    if let Some(&(spawned, _)) = spawns.first() {
        let expire = spawned + range as u32;
        let heads: BTreeSet<UnitId> = spawns.iter().map(|s| s.1).collect();
        let head_launches: Vec<u32> =
            run.report.missiles.iter().filter_map(|e| if let MissileEvent::Launch { frame, owner, .. } = *e { heads.contains(&owner).then_some(frame) } else { None }).collect();
        let head_hits = run.report.events.iter().filter(|e| matches!(e, Event::Hit { attacker, .. } if heads.contains(attacker))).count();
        check(&format!("Hydra: head launches {} before {expire}, hits {head_hits}", head_launches.len()), !head_launches.is_empty() && head_hits > 0, &run);
        // The last cast can start on the expiry frame; its missile leaves within the cast.
        let late: Vec<u32> = head_launches.iter().copied().filter(|&f| f > expire + 25).collect();
        check(&format!("Hydra: no head launch after {expire} + 25: {late:?}"), late.is_empty(), &run);
        for &head in &heads {
            let death = run.report.events.iter().find_map(|e| if let Event::Mode { unit, mode: 0, frame, .. } = *e { (unit == head).then_some(frame) } else { None });
            check(&format!("Hydra: head {head} death mode at {death:?} (expiry {expire})"), death.is_some_and(|f| f >= expire && f <= expire + 30), &run);
        }
    }

    // A hireling caster.
    match caster_hireling() {
        Some((id, merc_class, learned)) => {
            let slot = Arc::new(AtomicU32::new(u32::MAX));
            let run = run_eligibility_case(Case { class: 4, frames: 400, zombie: (110, 100), hp: 30000, hireling: Some((id, 0x500, slot.clone())), classes: vec![merc_class], ..base.clone() });
            let merc = slot.load(Ordering::Relaxed);
            let merc_launches = run.report.missiles.iter().filter(|e| matches!(e, MissileEvent::Launch { owner, .. } if *owner == merc)).count();
            let merc_hits = run.report.events.iter().filter(|e| matches!(e, Event::Hit { attacker, .. } if *attacker == merc)).count();
            check(
                &format!("hireling {id} (skills {learned:?}, unit {merc}): {merc_launches} launches, {merc_hits} hits"),
                merc != u32::MAX && merc_launches > 0 && merc_hits > 0,
                &run,
            );
        }
        None => fails.push("no installed hireling learns a Sorceress missile skill".into()),
    }
    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}
