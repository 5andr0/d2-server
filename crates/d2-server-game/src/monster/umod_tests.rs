//! Monster modifier initialization, event dispatch, seed consumption and packet tests.

use std::collections::BTreeMap;

use d2_gs::monsters;

use crate::monster::msg;
use crate::monster::live::combat::summon::montype;
use crate::monster::live::combat::umod::{self, UmodEnv, UmodPhase, UmodRules, UmodSideEffects, init_stats, ustat};

fn rules() -> UmodRules {
    UmodRules { constants: (0..0x40).map(|i| 100 + i).collect(), champion_damage_bonus: Some([50, 100, 150]), ce_damage_percent: None }
}

fn dm() -> Vec<[i32; 6]> {
    (0..6).map(|l| std::array::from_fn(|c| 10 * l + c as i32)).collect()
}

fn env<'a>(rules: &'a UmodRules, dm: &'a [[i32; 6]], difficulty: u8, champion: bool) -> UmodEnv<'a> {
    UmodEnv { difficulty, multiplayer: true, velocity: 6, base_id: 5, damage_regen: 0, monlvl_dm: dm, rules, champion }
}

fn stats(pairs: &[(u32, i32)]) -> BTreeMap<u32, i32> {
    pairs.iter().copied().collect()
}

/// Life bonuses divide the base first above 0x100000 or the multiplier first above 0x10000.
/// Otherwise multiply before dividing. Negative values truncate toward zero.
#[test]
fn increase_monster_hp_follows_the_three_branches() {
    let hp = |base: i32, constant: i32| {
        let mut s = stats(&[(ustat::MAXHP, base)]);
        umod::increase_monster_hp(&mut s, constant, 0);
        (s[&ustat::MAXHP], s[&ustat::HITPOINTS])
    };
    assert_eq!(hp(1000, 50), (1500, 1500));
    assert_eq!(hp(0x20_0000, 50), (0x20_0000 + 20971 * 50, 0x20_0000 + 20971 * 50));
    assert_eq!(hp(1000, 0x2_0000), (1000 + 1310 * 1000, 1000 + 1310 * 1000));
    assert_eq!(hp(1001, -75), (1001 - 750, 1001 - 750));
}

#[test]
fn monster_life_bonus_scales_the_equipped_maximum_before_refilling_life() {
    use crate::monster::live::{Area, SpawnSpec};
    use crate::monster::live_tests::fixture_rules;

    let spawn = SpawnSpec { guid: 1, x: 100, y: 100, seed: (17, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(fixture_rules(), &Default::default(), &[], &[spawn]);
    let unit = &mut area.st.units[0];
    unit.set(ustat::MAXHP, 100 << 8);
    unit.set(ustat::HITPOINTS, 40 << 8);
    unit.item_stats.insert(ustat::MAXHP << 16, 20 << 8);
    umod::increase_monster_hp(unit, 50, 4);
    assert_eq!(unit.stat(ustat::HITPOINTS), 180 << 8);
    assert_eq!(unit.stat(ustat::MAXHP), 200 << 8);
    assert_eq!(unit.stat(ustat::HPREGEN), 50);
}

/// Modifier 2 selects different difficulty constants for minions, champions and uniques.
#[test]
fn hp_bonus_picks_the_constant_by_type() {
    let (r, d) = (rules(), dm());
    let run = |champion: bool, apply: bool| {
        let mut s = stats(&[(ustat::MAXHP, 200), (ustat::HPREGEN, 7)]);
        init_stats(&env(&r, &d, 1, champion), &mut s, 2, apply);
        (s[&ustat::MAXHP], s[&ustat::HPREGEN])
    };
    assert_eq!(run(false, false), (200 + 200 * 102 / 100, 7));
    assert_eq!(run(true, true), (200 + 200 * 105 / 100, 0));
    assert_eq!(run(false, true), (200 + 200 * 108 / 100, 0));
}

#[test]
fn life_modifiers_recalculate_regeneration_before_leader_suppression() {
    let (mut r, d) = (rules(), dm());
    r.constants[1] = 100;
    r.constants[7] = 200;
    let mut e = env(&r, &d, 0, false);
    e.damage_regen = 2;
    let run = |apply, hp, rate| {
        let mut s = stats(&[(ustat::MAXHP, 4 << 8), (ustat::HITPOINTS, hp), (ustat::HPREGEN, rate)]);
        init_stats(&e, &mut s, 2, apply);
        (s[&ustat::HITPOINTS], s[&ustat::HPREGEN])
    };
    assert_eq!(run(false, 4 << 8, 0), (8 << 8, 1));
    assert_eq!(run(true, 4 << 8, 5), (12 << 8, 0));
    assert_eq!(run(false, 0, 5), (8 << 8, 5));

    // Fractional life is discarded before multiplying by the class rate.
    let mut s = stats(&[(ustat::MAXHP, 5 << 8), (ustat::HITPOINTS, 5 << 8)]);
    umod::increase_monster_hp(&mut s, 50, 15);
    assert_eq!(s[&ustat::HPREGEN], 6);
}

/// Modifier 4 always adds three levels and multiplies experience by five. Champion stats then
/// remove one level and two fifths of experience and scale damage, accuracy and speed.
#[test]
fn champion_level_and_stats() {
    let (r, d) = (rules(), dm());
    let mut s = stats(&[(ustat::LEVEL, 4), (ustat::EXPERIENCE, 103)]);
    init_stats(&env(&r, &d, 0, true), &mut s, 4, false);
    assert_eq!((s[&ustat::LEVEL], s[&ustat::EXPERIENCE]), (7, 515));
    let mut s = stats(&[(ustat::LEVEL, 4), (ustat::EXPERIENCE, 103), (ustat::DAMAGEPERCENT, 10)]);
    init_stats(&env(&r, &d, 2, true), &mut s, 16, true);
    assert_eq!((s[&ustat::LEVEL], s[&ustat::EXPERIENCE]), (3, 103 - 20 * 2));
    assert_eq!(s[&ustat::DAMAGEPERCENT], 10 + 150 * 111 / 100);
    assert_eq!(s[&ustat::ITEM_TOHIT_PERCENT], 150 * 110 / 100);
    assert_eq!(s[&ustat::VELOCITYPERCENT], 0x14);
    let mut halved = env(&r, &d, 2, true);
    halved.base_id = 0x76;
    let mut s = stats(&[(ustat::LEVEL, 4)]);
    init_stats(&halved, &mut s, 16, true);
    assert_eq!(s[&ustat::DAMAGEPERCENT], 150 * 111 / 100 / 2);
    // Without the leader bonus, stats stay unchanged.
    let mut s = stats(&[(ustat::LEVEL, 4)]);
    init_stats(&env(&r, &d, 2, true), &mut s, 16, false);
    assert_eq!(s, stats(&[(ustat::LEVEL, 4)]));
}

/// Extra Strong scales separate leader and minion constants by difficulty. Base class 0x76
/// receives half the damage bonus.
#[test]
fn extra_strong_and_extra_fast() {
    let (r, d) = (rules(), dm());
    let mut s = stats(&[]);
    init_stats(&env(&r, &d, 1, false), &mut s, 5, true);
    assert_eq!((s[&ustat::DAMAGEPERCENT], s[&ustat::ITEM_TOHIT_PERCENT]), (115, 113));
    let mut s = stats(&[]);
    init_stats(&env(&r, &d, 0, false), &mut s, 5, false);
    assert_eq!((s[&ustat::DAMAGEPERCENT], s[&ustat::ITEM_TOHIT_PERCENT]), (50 * 114 / 100, 50 * 112 / 100));
    for (velocity, want) in [(6, 100), (12, 42), (15, 10), (10, 76)] {
        let mut e = env(&r, &d, 0, false);
        e.velocity = velocity;
        let mut s = stats(&[]);
        init_stats(&e, &mut s, 6, false);
        assert_eq!(s.get(&ustat::VELOCITYPERCENT).copied(), Some(want), "velocity {velocity}");
    }
}

/// Check cold, fire and lightning resistance in order and stop after two immunities. Modifier
/// 0x1C doubles armor and adds physical resistance.
#[test]
fn magic_resist_vectors() {
    let (r, d) = (rules(), dm());
    let e = env(&r, &d, 0, false);
    let run = |umod: u8, apply: bool, start: &[(u32, i32)]| {
        let mut s = stats(start);
        init_stats(&e, &mut s, umod, apply);
        s
    };
    let s = run(8, true, &[(ustat::FIRERESIST, 95), (ustat::COLDRESIST, 20)]);
    assert_eq!((s[&ustat::COLDRESIST], s[&ustat::FIRERESIST], s[&ustat::LIGHTRESIST]), (60, 135, 40));
    // Cold 70 -> 110 and fire 95 -> 135 reach 100 with one capped already: lightning stays.
    let s = run(8, true, &[(ustat::FIRERESIST, 95), (ustat::COLDRESIST, 70), (ustat::POISONRESIST, 100)]);
    assert_eq!((s[&ustat::COLDRESIST], s.get(&ustat::FIRERESIST).copied(), s.get(&ustat::LIGHTRESIST).copied()), (110, Some(95), None));
    let capped = &[(ustat::FIRERESIST, 100), (ustat::MAGICRESIST, 100)];
    assert_eq!(run(8, true, capped), stats(capped));
    assert_eq!(run(8, false, &[]), stats(&[]));
    let s = run(28, true, &[(ustat::ARMORCLASS, 33)]);
    assert_eq!((s[&ustat::ARMORCLASS], s[&ustat::DAMAGERESIST]), (66, 50));
    let s = run(27, true, &[(ustat::COLDRESIST, 74), (ustat::FIRERESIST, 75)]);
    assert_eq!((s[&ustat::COLDRESIST], s[&ustat::FIRERESIST], s[&ustat::LIGHTRESIST]), (94, 75, 20));
}

/// Elemental damage scales by level and difficulty using separate leader and minion bounds. Cold
/// lasts `5 * level + 100` frames, poison twice `5 * level + 150`. Mana burn uses fixed point.
#[test]
fn elemental_enchantments() {
    let (r, d) = (rules(), dm());
    let e = env(&r, &d, 1, false);
    let run = |umod: u8, apply: bool, level: i32| {
        let mut s = stats(&[(ustat::LEVEL, level)]);
        init_stats(&e, &mut s, umod, apply);
        s
    };
    // Level 3, multiplayer Nightmare: DM[4] = 34.
    let s = run(9, true, 3);
    assert_eq!((s[&ustat::FIREMINDAM], s[&ustat::FIREMAXDAM], s[&ustat::FIRERESIST]), (129 * 34 / 100, 132 * 34 / 100, 75));
    let s = run(9, false, 3);
    assert_eq!((s[&ustat::FIREMINDAM], s[&ustat::FIREMAXDAM], s.get(&ustat::FIRERESIST).copied()), (117 * 34 / 100, 120 * 34 / 100, None));
    // Level 9 clamps to 5: DM[4] = 54.
    let s = run(18, true, 9);
    assert_eq!((s[&ustat::COLDMINDAM], s[&ustat::COLDMAXDAM], s[&ustat::COLDLENGTH], s[&ustat::COLDRESIST]), (129 * 54 / 100, 132 * 54 / 100, 5 * 5 + 100, 75));
    // Level 0 clamps to 1: DM[4] = 14.
    let s = run(23, true, 0);
    assert_eq!((s[&ustat::POISONMINDAM], s[&ustat::POISONLENGTH], s[&ustat::POISONRESIST]), (129 * 14 / 100, (5 + 150) * 2, 75));
    let s = run(25, true, 2);
    assert_eq!((s[&ustat::MANADRAINMINDAM], s[&ustat::MANADRAINMAXDAM]), (129 * 24 / 100 * 256, 132 * 24 / 100 * 256));
}

/// Ghostly grants 80 physical resistance and applies champion stats before scaling cold damage.
#[test]
fn champion_types_and_side_effects() {
    let (r, d) = (rules(), dm());
    let e = env(&r, &d, 0, true);
    let mut s = stats(&[(ustat::LEVEL, 4), (ustat::EXPERIENCE, 10)]);
    let fx = init_stats(&e, &mut s, 36, true);
    assert_eq!(fx.monster_type, umod::MONTYPE_GHOSTLY);
    assert_eq!(s[&ustat::DAMAGERESIST], 80);
    assert_eq!(s[&ustat::LEVEL], 3);
    // Level 3, multiplayer Normal: DM[3] = 33.
    assert_eq!((s[&ustat::COLDMINDAM], s[&ustat::COLDMAXDAM], s[&ustat::COLDLENGTH]), (122 * 33 / 100, 125 * 33 / 100, 150));
    let mut s = stats(&[(ustat::LEVEL, 4)]);
    init_stats(&e, &mut s, 37, true);
    // The fast modifier reaches the 100 percent cap at velocity six.
    assert_eq!((s[&ustat::ITEM_ARMOR_PERCENT], s[&ustat::LEVEL], s[&ustat::VELOCITYPERCENT]), (-70, 3, 100));
    let mut s = stats(&[(ustat::LEVEL, 4), (ustat::MAXHP, 300)]);
    let fx = init_stats(&e, &mut s, 38, true);
    assert_eq!((fx.monster_type, s[&ustat::MAXHP], s[&ustat::HITPOINTS]), (umod::MONTYPE_POSSESSED, 600, 600));
    let mut s = stats(&[(ustat::MAXHP, 400)]);
    init_stats(&e, &mut s, 39, true);
    assert_eq!((s[&ustat::MAXHP], s[&ustat::DAMAGEPERCENT], s[&ustat::ITEM_TOHIT_PERCENT]), (100, 150, 150));
    let fx = |umod: u8, apply: bool| init_stats(&e, &mut stats(&[]), umod, apply);
    assert_eq!(fx(1, true), UmodSideEffects { roll_name_seed: true, ..Default::default() });
    assert_eq!(fx(1, false), UmodSideEffects::default());
    assert_eq!(fx(30, true), UmodSideEffects { aura_enchanted: true, ..Default::default() });
    assert_eq!(fx(30, false), UmodSideEffects::default());
    assert_eq!(fx(26, true), UmodSideEffects { teleheal: true, ..Default::default() });
    assert_eq!(fx(41, false), UmodSideEffects { event_timer: true, ..Default::default() });
    // Modifier 3 has no light radius initializer.
    assert!(!umod::has_init(3) && umod::has_init(30) && umod::has_init(41) && !umod::has_init(7));
}

/// Check all 36 populated handler slots across six phases for modifiers 0 through 42.
#[test]
fn umod_handler_table_entries() {
    use UmodPhase::*;
    let mut table: BTreeMap<u8, Vec<UmodPhase>> = BTreeMap::new();
    for umod in 0..=42u8 {
        for phase in [ModeStart, ModeChange, Event, AttackHit, Damaged, Missile] {
            if umod::handler(umod, phase).is_some() {
                table.entry(umod).or_default().push(phase);
            }
        }
    }
    let want: BTreeMap<u8, Vec<UmodPhase>> = [
        (7, vec![AttackHit]),
        (9, vec![ModeChange, Event]),
        (10, vec![ModeChange, Event]),
        (14, vec![ModeStart]),
        (15, vec![ModeChange]),
        (17, vec![ModeChange, Event, Damaged]),
        (18, vec![ModeChange, Event]),
        (19, vec![ModeStart, Missile]),
        (20, vec![ModeChange, Event]),
        (21, vec![Event]),
        (22, vec![ModeChange]),
        (23, vec![ModeStart]),
        (24, vec![AttackHit]),
        (27, vec![ModeStart, Missile]),
        (29, vec![Missile]),
        (31, vec![ModeChange, Event]),
        (32, vec![ModeChange, Event]),
        (33, vec![ModeChange, Event]),
        (34, vec![ModeChange, Event]),
        (35, vec![ModeChange]),
        (40, vec![ModeChange]),
        (41, vec![Event]),
        (42, vec![ModeChange, Event]),
    ]
    .into_iter()
    .collect();
    assert_eq!(table, want);
    assert_eq!(table.values().map(Vec::len).sum::<usize>(), 36);
}

/// Decode 0xAC independently and check type bits, boss number, modifiers and name seed. A zero
/// first slot omits unique information.
#[test]
fn add_monster_umod_block_decodes_independently() {
    let decode = |block: Option<&msg::UmodBlock>| {
        let packet = msg::add_monster_with_umods(0x40, 5, 100, 100, 0x80, 1, &[0; 16], &[0; 16], block);
        assert_eq!(usize::from(packet[12]), packet.len());
        monsters::decode_assign_bits(monsters::MonsterClassId(5), &packet[13..], None)
    };
    let champion = msg::UmodBlock { monster_type: montype::CHAMPION | montype::UNIQUE | 1, boss_no: -1, umods: vec![0x10, 0, 0], name_seed: 0xBEEF, ..Default::default() };
    let u = decode(Some(&champion)).unique.expect("unique info");
    assert_eq!((u.champion, u.unique, u.superunique, u.minion, u.ghostly), (true, true, false, false, false));
    assert_eq!((u.umods, u.name_seed, u.superunique_id, u.hireling_owner), (vec![0x10], 0xBEEF, None, None));
    let boss = msg::UmodBlock { monster_type: montype::UNIQUE | montype::SUPERUNIQUE | 0x40, boss_no: 7, umods: vec![30, 5, 0x16], name_seed: 0x0102, ..Default::default() };
    let u = decode(Some(&boss)).unique.expect("unique info");
    assert_eq!((u.champion, u.unique, u.superunique, u.minion, u.ghostly), (false, true, true, false, true));
    assert_eq!((u.superunique_id, u.umods, u.name_seed), (Some(monsters::SuperUniqueId(7)), vec![30, 5, 0x16], 0x0102));
    let minion = msg::UmodBlock { monster_type: montype::MINION, boss_no: -1, umods: vec![5], name_seed: 0, ..Default::default() };
    let u = decode(Some(&minion)).unique.expect("unique info");
    assert!(u.minion && !u.unique && u.umods == vec![5]);
    let empty = msg::UmodBlock { monster_type: montype::UNIQUE, umods: vec![0, 5], ..Default::default() };
    assert!(decode(Some(&empty)).unique.is_none());
    assert!(decode(None).unique.is_none());
}

/// Hireling assignment includes modifier 0x13, name seed zero and the player owner's GUID.
/// Components 8 and 9 are set with one bit per slot.
#[test]
fn hireling_add_monster_matches_the_expected_packet() {
    let mut components = [0u8; 16];
    components[8] = 1;
    components[9] = 1;
    let block = msg::UmodBlock { umods: vec![0x13], merc: true, hireling_owner: Some(1), ..Default::default() };
    let packet = msg::add_monster_full(1, 0x10F, 0x1179, 0x1214, 0x80, 1, &components, &[2; 16], Some(&block), None, None);
    let reference = [
        0xAC, 0x01, 0x00, 0x00, 0x00, 0x0F, 0x01, 0x79, 0x11, 0x14, 0x12, 0x80, 0x19, 0x11, 0x60, 0x20, 0x98, 0x00, 0x00,
        0x00, 0x18, 0x00, 0x00, 0x00, 0x00,
    ];
    assert_eq!(packet, reference);
    // Without the merc flag and umods the block is absent (a world monster).
    let world = msg::UmodBlock { umods: vec![0], ..Default::default() };
    let plain = msg::add_monster_full(1, 0x10F, 0x1179, 0x1214, 0x80, 1, &[0; 16], &[2; 16], Some(&world), None, None);
    assert_eq!(plain[0x0C..], [0x0E, 0x01]);
}

// ---- TCP: world-populated champions and uniques against a Necromancer ----

use std::collections::BTreeSet;
use std::sync::{Mutex, OnceLock};

use super::summon_tests::{IDLE_GUID, Step, session_with};
use super::{Area, UnitId};
use crate::monster::live::{Event, MonsterTraits};
use super::skill_nec::NecEvent;
use crate::world::spawn_tests::{Populated, populate_seed, populated};

/// The world population's traits moved onto the fixture zombies of the session, and the
/// guids whose life the setup lowers so one tooth kills them.
static TRAITS: OnceLock<(Vec<MonsterTraits>, Vec<u32>)> = OnceLock::new();
/// What the setup saw after the traits: guid -> (unit, right skill).
static SETUP: Mutex<BTreeMap<u32, (UnitId, Option<i32>)>> = Mutex::new(BTreeMap::new());

fn apply_picked(area: &mut Area) {
    let (traits, low) = TRAITS.get().expect("picked traits");
    area.apply_monster_traits(traits);
    let mut setup = SETUP.lock().unwrap();
    for t in traits {
        let Some(unit) = area.st.units.iter().position(|u| u.kind == crate::monster::ai::UNIT_MONSTER && u.guid == t.guid) else { continue };
        if low.contains(&t.guid) {
            area.st.units[unit].set(ustat::HITPOINTS, 1 << 8);
        }
        setup.insert(t.guid, (unit as UnitId, area.st.combat.right_skill.get(&(unit as UnitId)).copied()));
    }
}

/// A champion pack (up to three champions of one level within ten cells), and a unique (not a
/// champion) with Aura Enchanted (umod 30) and its listed minions, from the first map seed
/// whose Act I population holds both.
fn pick() -> (Vec<Populated>, Populated, Vec<Populated>) {
    for seed in [3u32, 0, 1, 2, 4, 5, 6, 7, 8, 9] {
        let all = if seed == 3 { populated().to_vec() } else { populate_seed(seed) };
        let is = |p: &Populated, bits: u16| p.traits.monster_type & bits == bits;
        let unique = all.iter().find(|p| {
            is(p, montype::UNIQUE) && !is(p, montype::CHAMPION) && p.traits.umods.contains(&30) && all.iter().filter(|m| m.traits.listed_by == Some(p.traits.guid)).count() >= 2
        });
        let champion = all.iter().find(|p| is(p, montype::CHAMPION));
        let (Some(unique), Some(champion)) = (unique, champion) else {
            eprintln!("map seed {seed}: no aura-enchanted unique with minions or no champion");
            continue;
        };
        let pack: Vec<Populated> = all
            .iter()
            .filter(|p| is(p, montype::CHAMPION) && p.level == champion.level && (p.at[0] - champion.at[0]).abs().max((p.at[1] - champion.at[1]).abs()) <= 10)
            .take(3)
            .cloned()
            .collect();
        let minions: Vec<Populated> = all.iter().filter(|m| m.traits.listed_by == Some(unique.traits.guid)).take(3).cloned().collect();
        eprintln!("map seed {seed}: pack {:#?}\nunique {unique:#?}\nminions {minions:#?}", pack.iter().map(|p| &p.traits).collect::<Vec<_>>());
        return (pack, unique.clone(), minions);
    }
    panic!("no map seed with an aura-enchanted unique and a champion");
}

/// Over TCP, verify assignment and aura updates for champions, a unique and its minions. Only the
/// minion can be revived, but Corpse Explosion still accepts the unique's corpse.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn world_bosses_reach_the_wire_and_refuse_revive_over_tcp() {
    use Step::*;
    let (pack, unique, minions) = pick();
    let mut guids: BTreeMap<u32, u32> = BTreeMap::new();
    for (k, p) in pack.iter().chain([&unique]).chain(&minions).enumerate() {
        guids.insert(p.traits.guid, 0x20 + k as u32);
    }
    let remap = |p: &Populated| {
        let mut t = p.traits.clone();
        let m = |g: u32| guids.get(&g).copied();
        t.guid = guids[&t.guid];
        t.owner = t.owner.and_then(|(g, param, xfer)| m(g).map(|g| (g, param, xfer)));
        t.listed_by = t.listed_by.and_then(m);
        t.ai_owner = t.ai_owner.and_then(m);
        t.map_ai = None;
        t
    };
    let traits: Vec<MonsterTraits> = pack.iter().chain([&unique]).chain(&minions).map(remap).collect();
    let champion = traits[0].guid;
    let boss = traits[pack.len()].guid;
    let minion = traits[pack.len() + 1].guid;
    // The champion east, the unique south and a minion west of the caster in the teeth's way;
    // the rest off the axes.
    let mut places = vec![(champion, 108, 100), (boss, 100, 108), (minion, 92, 100)];
    let mut spare = [(112, 112), (115, 112), (88, 112), (85, 112), (88, 88), (112, 88)].into_iter();
    for t in &traits {
        if !places.iter().any(|p| p.0 == t.guid) {
            let (x, y) = spare.next().unwrap();
            places.push((t.guid, x, y));
        }
    }
    TRAITS.set((traits.clone(), vec![champion, boss, minion])).unwrap();
    let steps = [At(67, 108, 100), At(67, 100, 108), At(67, 92, 100), Unit(95, champion), Unit(95, boss), Unit(95, minion), Unit(74, boss)];
    let run = session_with(2, b"Necro", &steps, &places, 20, Vec::new(), apply_picked, Vec::new());
    let setup = SETUP.lock().unwrap().clone();
    let unit = |guid: u32| setup[&guid].0;
    let mut fails = Vec::new();

    for t in &traits {
        let list: Vec<u8> = t.umods.iter().copied().take_while(|&u| u != 0).collect();
        for (stream, who) in [(&run.observer, "observer"), (&run.idle, "idle")] {
            let Some(assign) = stream.iter().find_map(|p| match monsters::decode(p).ok().flatten()?.0 {
                monsters::MonsterPacket::Assign(a) if a.id.0 == t.guid => Some(a),
                _ => None,
            }) else {
                fails.push(format!("{who}: no 0xAC for {:#x}", t.guid));
                continue;
            };
            let got = assign.decode_bits(None).unique;
            let want_bits = |u: &monsters::UniqueInfo| {
                (u.champion, u.unique, u.superunique, u.minion, u.ghostly, u.umods.clone(), u.name_seed)
                    == (t.monster_type & 4 != 0, t.monster_type & 8 != 0, t.monster_type & 2 != 0, t.monster_type & 0x10 != 0, t.monster_type & 0x40 != 0, list.clone(), t.name_seed)
            };
            let ok = match &got {
                None => list.is_empty(),
                Some(u) => want_bits(u),
            };
            if !ok {
                fails.push(format!("{who}: {:#x} unique info {got:?}, traits type {:#x} umods {list:?} name seed {:#x}", t.guid, t.monster_type, t.name_seed));
            }
        }
    }

    // Aura Enchanted: an aura right skill whose state reaches the observer.
    let rules = &super::shared().rules;
    match setup[&boss].1 {
        Some(skill) if rules.skills[skill as usize].aurastate > 0 => {
            let state = rules.skills[skill as usize].aurastate as u8;
            let seen = run.observer.iter().any(|p| p.len() >= 7 && p[1] == 1 && p[2..6] == boss.to_le_bytes() && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state) || (p[0] == 0xAA && p.len() > 7)));
            if !seen {
                fails.push(format!("aura {skill} state {state} of the unique never reached the observer"));
            }
        }
        other => fails.push(format!("the Aura Enchanted unique has right skill {other:?}")),
    }

    let killed: BTreeSet<UnitId> = run.report.events.iter().filter_map(|e| if let Event::Kill { victim, .. } = e { Some(*victim) } else { None }).collect();
    for (name, guid) in [("champion", champion), ("unique", boss), ("minion", minion)] {
        if !killed.contains(&unit(guid)) {
            fails.push(format!("the {name} {guid:#x} (unit {}) did not die: kills {killed:?}", unit(guid)));
        }
    }
    // Steps 3..6 are cast at frames 90 + 25 k + 1.
    let window = |k: u32| 90 + 25 * k..90 + 25 * (k + 1);
    let revives: Vec<u32> = run.report.nec.iter().filter_map(|e| if let NecEvent::Revive { frame, .. } = e { Some(*frame) } else { None }).collect();
    if revives.len() != 1 || !window(5).contains(&revives[0]) {
        fails.push(format!("revives at {revives:?}, want one in {:?} (the minion's)", window(5)));
    }
    let explosions: Vec<(u32, UnitId)> = run.report.nec.iter().filter_map(|e| if let NecEvent::CorpseExplosion { frame, corpse, .. } = e { Some((*frame, *corpse)) } else { None }).collect();
    if !explosions.iter().any(|&(f, c)| c == unit(boss) && window(6).contains(&f)) {
        fails.push(format!("corpse explosions {explosions:?}, want the unique's (unit {}) in {:?}", unit(boss), window(6)));
    }
    let _ = IDLE_GUID;
    let unported: BTreeMap<&str, usize> = super::unported(&run.report).into_iter().fold(BTreeMap::new(), |mut m, w| {
        *m.entry(w).or_default() += 1;
        m
    });
    eprintln!("unported {unported:#?}\nsetup {setup:?}\nkills {killed:?}");
    assert!(fails.is_empty(), "{}\n{}", fails.join("\n"), super::summon_tests::diag(&run));
}

// Check modifier rolls and seed progression.

/// Source unit for an area damage call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AoeSource {
    FromMissile,
    FromUnit,
}

/// Expected call in a modifier test case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UmodCall {
    Missile { id: i32, skill: i32, level: i32 },
    Scaled { level: i32, flags: i32 },
    Aoe { source: AoeSource, x: i32, y: i32, radius: i32, phys: i32, fire: i32, cold: i32, cold_len: i32, result_flags: u16, flags: u32 },
    InRange { kind: i32, level: i32, range: i32 },
    RemoveTimers { kind: i32 },
    Event { kind: i32, frame: i32 },
    Target,
}

/// One handler run: the unit seed, the scenario's table and host answers, the seed afterwards
/// and the expected calls.
pub(super) struct UmodVector {
    pub(super) name: &'static str,
    pub(super) handler: &'static str,
    pub(super) seed: (u32, u32),
    pub(super) difficulty: u8,
    pub(super) level: i32,
    pub(super) max_hp: i32,
    pub(super) ce_percent: i32,
    pub(super) range: i32,
    pub(super) chance: i32,
    pub(super) delay: i32,
    pub(super) alignment: i32,
    pub(super) a1: (i32, i32),
    pub(super) kind: i32,
    pub(super) radius: i32,
    pub(super) el1: (i32, i32),
    pub(super) aip2: i32,
    pub(super) frame: i32,
    pub(super) seed_after: (u32, u32),
    pub(super) calls: &'static [UmodCall],
}

/// Check damage, curse level, range, delays and final seeds. Also verify the missile IDs, scaling
/// flags and area parameters surrounding each roll.
#[test]
fn umod_seed_rolls_match_the_recorded_vectors() {
    use super::umod_vectors::UMOD_VECTORS;
    use UmodCall::*;
    let mut fails = Vec::new();
    for v in UMOD_VECTORS {
        let mut seed = crate::seed::Seed::from_words(v.seed.0, v.seed.1);
        let at = |radius, damage: &crate::monster::damage::Damage, source, flags| Aoe {
            source,
            x: 100,
            y: 200,
            radius,
            phys: damage.phys,
            fire: damage.fire,
            cold: damage.cold,
            cold_len: damage.cold_len,
            result_flags: damage.result_flags,
            flags,
        };
        let calls: Vec<UmodCall> = match v.handler {
            "MonsterCorpseExplode" => {
                let value = umod::corpse_explode_damage(&mut seed, v.max_hp, v.ce_percent, v.difficulty);
                let damage = crate::monster::damage::Damage { phys: value, fire: value, ..Default::default() };
                vec![Missile { id: 117, skill: 0, level: 1 }, Scaled { level: v.level, flags: 1 }, at(i32::from(v.difficulty) + 4, &damage, AoeSource::FromMissile, 0x581)]
            }
            "MonsterCastAmplifyDamageOnHit" => match umod::amplify_on_hit_level(&mut seed, v.level) {
                Some(level) => vec![InRange { kind: 3, level, range: umod::amplify_range(v.range) }],
                None => vec![],
            },
            "MonsterOnDeathTryScheduleRevive" => {
                if v.alignment != 0 {
                    vec![]
                } else {
                    let mut c = vec![RemoveTimers { kind: 7 }];
                    if let Some(after) = umod::revive_delay(&mut seed, v.chance, v.delay) {
                        c.push(Event { kind: 7, frame: v.frame + after });
                    }
                    c
                }
            }
            "MonsterSuicideExplosion" => {
                let (id, damage) = umod::suicide_damage(&mut seed, v.a1, v.kind);
                vec![Scaled { level: v.level, flags: 8 }, Missile { id: id as i32, skill: 0, level: 1 }, at(v.radius, &damage, AoeSource::FromMissile, 0x581)]
            }
            "MonsterStealPotionFromBelt" => {
                if umod::steal_potion_roll(&mut seed) {
                    vec![Target]
                } else {
                    vec![]
                }
            }
            "MonsterAoEPhysicalDamage" => {
                // The monster source has no stored owner. The roll advances the seed without
                // damaging nearby units.
                let fire = umod::aoe_physical_damage_roll(&mut seed, v.el1);
                let damage = crate::monster::damage::Damage { fire, ..Default::default() };
                vec![at(v.level * v.aip2, &damage, AoeSource::FromUnit, 0)]
            }
            other => panic!("unknown handler {other}"),
        };
        if calls != v.calls || seed.words() != v.seed_after {
            fails.push(format!("{}: calls {calls:?} seed {:x?}, want {:?} seed {:x?}", v.name, seed.words(), v.calls, v.seed_after));
        }
    }
    assert!(UMOD_VECTORS.len() >= 50, "{} vectors", UMOD_VECTORS.len());
    assert!(fails.is_empty(), "{}", fails.join("
"));
}

/// Expected call from a boss death effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BossKillCall {
    Find { x: i32, y: i32, radius: i32 },
    Event { unit: usize, kind: i32, frame: i32 },
    Umod { unit: usize, umod: i32, arg: i32 },
}

/// Boss seed, target filters, nearby units, final seed and expected death events.
pub(super) struct BossKillVector {
    pub(super) name: &'static str,
    pub(super) seed: (u32, u32),
    pub(super) radius: i32,
    pub(super) min: i32,
    pub(super) max: i32,
    pub(super) undead_only: bool,
    pub(super) victims: &'static [(u32, i32, i32, bool)],
    pub(super) frame: i32,
    pub(super) seed_after: (u32, u32),
    pub(super) calls: &'static [BossKillCall],
}

/// Check [`umod::boss_kill_delays`] for target eligibility, delay order and seed progression.
#[test]
fn boss_kill_matches_recorded_vectors() {
    use super::boss_kill_vectors::BOSS_KILL_VECTORS;
    let mut fails = Vec::new();
    for v in BOSS_KILL_VECTORS {
        let mut seed = crate::seed::Seed::from_words(v.seed.0, v.seed.1);
        let found: Vec<umod::BossKillFound> =
            v.victims.iter().map(|&(kind, class, alignment, undead)| umod::BossKillFound { kind, class, alignment, undead }).collect();
        let mut calls = vec![BossKillCall::Find { x: 100, y: 200, radius: v.radius }];
        for (unit, delay) in umod::boss_kill_delays(&mut seed, v.min, v.max, v.undead_only, &found) {
            calls.push(BossKillCall::Event { unit, kind: 7, frame: v.frame + delay });
            calls.push(BossKillCall::Umod { unit, umod: 0x15, arg: 0 });
        }
        if calls != v.calls || seed.words() != v.seed_after {
            fails.push(format!("{}: calls {calls:?} seed {:x?}, want {:?} seed {:x?}", v.name, seed.words(), v.calls, v.seed_after));
        }
    }
    assert_eq!(crate::monster::live::combat::summon::EVENT_UMOD, 7);
    assert!(BOSS_KILL_VECTORS.len() >= 16, "{} vectors", BOSS_KILL_VECTORS.len());
    assert!(fails.is_empty(), "{}", fails.join("
"));
}

#[test]
fn andariel_death_delays_follow_room_links_and_skip_unrelated_rooms() {
    use crate::egress::frame::Game;
    use crate::monster::ai::mode;
    use crate::monster::live::{SpawnSpec, ai_view::LiveRoom};
    use crate::monster::live::combat::summon::EVENT_UMOD;
    use crate::seed::Seed;
    use crate::unit_timers::TimerFamily;

    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    let spawns = [(0, 100), (0, 105), (1, 135), (1, 120), (1, 136), (2, 110)]
        .into_iter().enumerate().map(|(i, (room, x))| SpawnSpec {
            guid: i as u32 + 1, x, y: 100, room, seed: (1, 666), class: None, creation_level: None,
        }).collect::<Vec<_>>();
    let mut area = Area::new(rules, &Game::default(), &[], &spawns);
    let room = LiveRoom {
        rect: [80, 80, 30, 40], near: vec![1, 0], seed: Seed::initial_default(),
        town: false, los_draw: false, level: 37, populated: true,
    };
    area.set_rooms([(1, LiveRoom { rect: [110, 80, 30, 40], ..room.clone() }), (0, room)]);
    // The monster on the radius has re-entered the neighboring room most recently.
    area.st.units[2].room_link = crate::unit_guids::next_room_link();
    area.st.units[0].class_id = 156;
    area.st.units[0].mode = mode::DEATH;
    area.st.combat.summon.umods.insert(0, vec![22]);
    let mut seed = area.st.units[0].seed.clone();
    area.with_ctx(|ctx| ctx.umod_dispatch(0, UmodPhase::ModeChange));

    let deadline = |id| area.timers.pending_frame(TimerFamily::Monster, &id, EVENT_UMOD);
    for id in [2, 3, 1] {
        assert_eq!(deadline(id), area.st.frame as i32 + 1 + seed.draw_below(50) as i32);
        assert_eq!(area.st.combat.summon.umods[&id], [21]);
    }
    assert_eq!(area.st.units[0].seed, seed);
    for id in [0, 4, 5] {
        assert_eq!(deadline(id), 0);
    }
}

// ---- TCP: the death and hit umods of a pack and an Amplify Damage boss ----

/// The pack's traits and the guids the setup lowers to one tooth.
static PACK: OnceLock<(Vec<MonsterTraits>, Vec<u32>)> = OnceLock::new();
/// guid -> unit after the setup.
static PACK_UNITS: Mutex<BTreeMap<u32, UnitId>> = Mutex::new(BTreeMap::new());
/// Use the installed Pinhead class for a boss that approaches and attacks the player.
const BOSS: u32 = 0x30;
const BOSS_CLASS: i32 = 186;

fn apply_pack(area: &mut Area) {
    let (traits, low) = PACK.get().expect("pack traits");
    area.apply_monster_traits(traits);
    let mut units = PACK_UNITS.lock().unwrap();
    for t in traits {
        let Some(unit) = area.st.units.iter().position(|u| u.kind == crate::monster::ai::UNIT_MONSTER && u.guid == t.guid) else { continue };
        if low.contains(&t.guid) {
            area.st.units[unit].set(ustat::HITPOINTS, 1 << 8);
        }
        if t.guid == BOSS {
            area.st.units[unit].set(ustat::MAXHP, 30_000 << 8);
            area.st.units[unit].set(ustat::HITPOINTS, 30_000 << 8);
        }
        units.insert(t.guid, unit as UnitId);
    }
}

/// Check death missiles, shattering, worm spawning and pack deaths after Teeth kills unique
/// zombies. The nearby boss tests Amplify Damage, potion theft and lightning. Both other clients
/// receive the pack's modifier lists.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn death_and_hit_umods_over_tcp() {
    use super::MissileEvent;
    use crate::monster::ai::mode;
    use Step::*;
    const LEADER: u32 = 0x29;
    let unique = montype::UNIQUE;
    // (guid, umods, position, killed by a tooth)
    // The pack east of the caster (each target's line clear once the earlier targets died);
    // the boss starts west of the caster, away from the pack's initial volleys.
    let pack: [(u32, &[u8], (i32, i32), bool); 11] = [
        (0x20, &[9], (108, 100), true),
        (0x21, &[10], (108, 106), true),
        (0x22, &[18], (108, 94), true),
        (0x23, &[20], (104, 108), true),
        (0x24, &[31], (104, 92), true),
        (0x25, &[33], (112, 104), true),
        (0x26, &[42], (112, 96), true),
        (0x27, &[35, 40], (114, 100), true),
        (0x28, &[15], (112, 110), true),
        (LEADER, &[], (116, 114), false),
        (0x2A, &[], (119, 112), false),
    ];
    let mut traits: Vec<MonsterTraits> = pack
        .iter()
        .map(|&(guid, umods, _, _)| MonsterTraits { guid, monster_type: unique, umods: umods.to_vec(), ..Default::default() })
        .collect();
    // Both minions follow the unique leader.
    for t in &mut traits {
        match t.guid {
            0x28 | 0x2A => {
                t.monster_type = montype::MINION;
                t.owner = Some((LEADER, false, false));
                t.listed_by = Some(LEADER);
                t.ai_owner = Some(LEADER);
            }
            _ => {}
        }
    }
    traits.push(MonsterTraits { guid: BOSS, monster_type: unique, umods: vec![7, 24, 17], ..Default::default() });
    let low: Vec<u32> = pack.iter().filter(|p| p.3).map(|p| p.0).collect();
    PACK.set((traits.clone(), low.clone())).unwrap();
    let places: Vec<(u32, i32, i32)> = pack.iter().map(|&(guid, _, at, _)| (guid, at.0, at.1)).collect();
    let mut steps: Vec<Step> = low.iter().map(|&guid| Unit(67, guid)).collect();
    // The boss can interrupt a cast before its action frame. Keep attacking
    // for the remaining exchanges so the test exercises the damage callback.
    steps.extend((0..4).map(|_| Unit(67, BOSS)));
    let end = 100 + 25 * steps.len() as u32 + 200;
    let run = session_with(2, b"Necro", &steps, &places, 400, Vec::new(), apply_pack, vec![(BOSS, 86, 94, super::mon_skill_tests::installed_rules(BOSS_CLASS))]);
    let units = PACK_UNITS.lock().unwrap().clone();
    let unit = |guid: u32| units[&guid];
    let rules = &super::shared().rules;
    let mut fails = Vec::new();

    let died = |guid: u32| run.report.events.iter().find_map(|e| if let Event::Mode { frame, unit: u, mode: 0 } = e { (*u == unit(guid)).then_some(*frame) } else { None });
    let launched = |guid: u32, missile: usize| -> Vec<u32> {
        run.report.missiles.iter().filter_map(|e| if let MissileEvent::Launch { frame, owner, missile: m, .. } = e { (*owner == unit(guid) && *m == missile).then_some(*frame) } else { None }).collect()
    };
    let wire_death = |stream: &[Vec<u8>], guid: u32| {
        stream.iter().any(|p| matches!(monsters::decode(p).ok().flatten().map(|d| d.0), Some(monsters::MonsterPacket::Action { id, action: 8, .. }) if id.0 == guid))
    };
    for &(guid, umods, _, _) in &pack {
        let Some(death) = died(guid) else {
            fails.push(format!("{guid:#x} {umods:?} never entered Death"));
            continue;
        };
        if !wire_death(&run.observer, guid) {
            fails.push(format!("{guid:#x}: no 0x69 Death on the observer"));
        }
        let want: &[(usize, usize)] = match umods {
            [9] | [31] => &[(117, 1)],
            [10] => &[(155, 1)],
            [18] => &[(194, 64)],
            [20] => &[(225, 8)],
            [42] => &[(90, 64)],
            _ => &[],
        };
        for &(missile, count) in want {
            let frames = launched(guid, missile);
            if frames.len() != count || frames.iter().any(|&f| f < death) {
                fails.push(format!("{guid:#x} {umods:?}: missile {missile} launched at {frames:?}, want {count} from Death at {death}"));
            }
        }
        if umods == [33] {
            // Each transition into Death appends an explosion event four frames later. The final
            // change to Dead bypasses modifier dispatch.
            let entries = run.report.events.iter().filter(|e| matches!(e, Event::Mode { frame, unit: u, mode: mode::DEATH } if *u == unit(guid) && frame + 4 < end)).count();
            let suicide: Vec<(usize, u32)> = (426..=428).flat_map(|m| launched(guid, m).into_iter().map(move |f| (m, f))).collect();
            if suicide.is_empty() || suicide.len() != entries {
                fails.push(format!("{guid:#x} [33]: suicide explosions {suicide:?}, want one per Death entry ({entries})"));
            }
        }
        if umods == [35, 40] {
            for state in [107u8, 104] {
                let seen = run.observer.iter().any(|p| p.len() >= 7 && p[1] == 1 && p[2..6] == guid.to_le_bytes() && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state)));
                if !seen {
                    fails.push(format!("{guid:#x}: state {state} never reached the observer"));
                }
            }
        }
        for (stream, who) in [(&run.observer, "observer"), (&run.idle, "idle")] {
            let got = stream.iter().find_map(|p| match monsters::decode(p).ok().flatten()?.0 {
                monsters::MonsterPacket::Assign(a) if a.id.0 == guid => Some(a.decode_bits(None).unique.map(|u| u.umods).unwrap_or_default()),
                _ => None,
            });
            if got.as_deref() != Some(umods) {
                fails.push(format!("{who}: {guid:#x} 0xAC umods {got:?}, want {umods:?}"));
            }
        }
    }
    // Umod 15: the leader and its other minion die without a tooth, after the minion.
    match (died(0x28), died(LEADER), died(0x2A)) {
        (Some(minion), Some(leader), Some(other)) if leader >= minion && other >= minion => {}
        got => fails.push(format!("umod 15: Death frames (minion, leader, other minion) {got:?}")),
    }

    // The boss: Amplify Damage on the caster, Lightunique after the tooth.
    let state = rules.skills[66].auratargetstate as u8;
    let boss_hits = run.report.events.iter().filter(|e| matches!(e, Event::Hit { attacker, .. } if *attacker == unit(BOSS))).count();
    // Amplify Damage searches around the boss's path target and curses a player in the session.
    let cursed: Vec<u32> = [1u32, 2, IDLE_GUID]
        .into_iter()
        .filter(|g| run.observer.iter().any(|p| p.len() > 7 && p[0] == 0xA8 && p[1] == 0 && p[2..6] == g.to_le_bytes() && p[7] == state))
        .collect();
    if cursed.is_empty() {
        fails.push(format!("Amplify Damage state {state} on no player reached the observer ({boss_hits} boss hits)"));
    }
    let struck = run.report.events.iter().find_map(|e| match e {
        Event::Hit { frame, attacker: 0, victim, damage, .. } if *victim == unit(BOSS) && *damage > 0 => Some(*frame),
        _ => None,
    });
    let bolts = launched(BOSS, 195);
    match struck {
        None => fails.push("the caster never damaged the Lightning Enchanted boss".into()),
        Some(hit) if bolts.iter().any(|&frame| frame < hit) => {
            fails.push(format!("Lightning Enchanted bolts {bolts:?} preceded the first hit at {hit}"));
        }
        Some(_) => {}
    }
    if bolts.is_empty() || bolts.len() % 8 != 0 {
        fails.push(format!("Lightning Enchanted bolts {bolts:?}, want a multiple of 8"));
    }
    let unported: BTreeMap<&str, usize> = super::unported(&run.report).into_iter().fold(BTreeMap::new(), |mut m, w| {
        *m.entry(w).or_default() += 1;
        m
    });
    let worm = run.observer.iter().any(|p| matches!(monsters::decode(p).ok().flatten().map(|d| d.0), Some(monsters::MonsterPacket::Assign(a)) if a.class.0 == 0x227));
    if !worm {
        fails.push("the spawned worm (0x227) never reached the observer".into());
    }
    eprintln!("unported {unported:#?}\nunits {units:?}\nboss hits {boss_hits}, bolts {bolts:?}");
    assert!(fails.is_empty(), "{}\n{}", fails.join("\n"), super::summon_tests::diag(&run));
}
