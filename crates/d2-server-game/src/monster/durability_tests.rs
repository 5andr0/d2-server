//! Equipment wear on a landed melee hit and the break of worn-out items: the weighted armour
//! pick on the victim's seed, the wear rolls (10 for armour and expansion throwing weapons, 4
//! for other weapons), the 0x3E item stat updates, the quantity a worn-out throwing stack gives
//! up, the armour break and the break of zero-durability weapons at the end of an attack.

use super::inventory_moves::{equipped, loot_area, stored};
use super::*;
use crate::item::body::FLAG_BROKEN;
use crate::item::generate::{Item, stat as istat};
use crate::monster::live::CombatEntry;
use crate::monster::live::combat::durability::{ARMOR_WEAR_CHANCE, ARMOR_WEAR_WEIGHTS, WEAPON_WEAR_CHANCE};
use crate::monster::hit::apply_percent;

/// The event sound of a break.
const SOUND_BREAK: u16 = 9;

fn item(area: &Area, guid: u32) -> Item {
    let loot = area.st.loot.as_ref().unwrap();
    loot.inventories.iter().find(|i| i.client == 0).unwrap().items.iter().find(|i| i.guid == guid).unwrap().clone()
}

fn set_stat(area: &mut Area, guid: u32, id: u32, value: i32) {
    let loot = area.st.loot.as_mut().unwrap();
    loot.inventory(0).items.iter_mut().find(|i| i.guid == guid).unwrap().set(id, value);
    crate::monster::live::combat::item_bridge::sync_arms(&mut area.st, 0);
    if let Some(arms) = area.st.combat.arms.get_mut(&0) {
        for copy in [arms.weapon.as_mut(), arms.other.as_mut()].into_iter().flatten().filter(|e| e.guid == guid) {
            copy.stats.insert(id, value);
        }
    }
}

fn stat_update(guid: u32, id: u32, value: i32) -> (usize, Vec<u8>) {
    (0, update_item_stats(guid, true, id, value as u32, 0))
}

/// Choose a starting armor slot below seven, then walk the slots against a weighted roll before
/// rolling wear.
fn expected_pick(mut seed: Seed, worn: &[Option<u32>; 7]) -> (Option<u32>, bool, Seed) {
    let total: i32 = ARMOR_WEAR_WEIGHTS.iter().zip(worn).filter(|(_, g)| g.is_some()).map(|(w, _)| w.1).sum();
    let mut slot = seed.draw_below(7) as usize;
    let mut roll = seed.draw_below(total) as i32;
    loop {
        if let Some(guid) = worn[slot] {
            if roll < ARMOR_WEAR_WEIGHTS[slot].1 {
                let wears = ((seed.draw() % 100) as i32) < ARMOR_WEAR_CHANCE;
                return (Some(guid), wears, seed);
            }
            roll -= ARMOR_WEAR_WEIGHTS[slot].1;
        }
        slot = (slot + 1) % 7;
        if roll < 0 {
            return (None, false, seed);
        }
    }
}

/// A zombie hit on the archer wearing a cap, a quilted armour, a buckler and a short sword: the
/// sword (not armour) takes no part in the pick; per seed the picked piece follows the weights
/// (3 head, 5 torso, 4 left arm) and loses one point on a wear roll below 10, with the 0x3E
/// durability update to the owner; the zombie wears no weapon. Three draws of the archer's
/// seed per hit, none of the zombie's.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn armour_wear_follows_the_weighted_pick() {
    let (mut area, g) = loot_area(&[
        (b"cap ", |i| equipped(1)(i)),
        (b"qui ", |i| equipped(3)(i)),
        (b"buc ", |i| equipped(5)(i)),
        (b"ssd ", |i| equipped(4)(i)),
    ]);
    let (cap, quilted, buckler, _sword) = (g[0], g[1], g[2], g[3]);
    let worn = [Some(cap), Some(quilted), None, Some(buckler), None, None, None];
    let mut picked = std::collections::BTreeMap::new();
    let mut wore = 0;
    for s in 0..150_u32 {
        let start = Seed::from_words(0x00D0_0000 + s, 666);
        area.st.units[0].seed = start.clone();
        let zombie_seed = area.st.units[1].seed.clone();
        for &guid in &g {
            let max = item(&area, guid).stat(istat::MAXDURABILITY);
            set_stat(&mut area, guid, istat::DURABILITY, max);
        }
        let before: Vec<i32> = g.iter().map(|&guid| item(&area, guid).stat(istat::DURABILITY)).collect();
        area.st.combat.direct.clear();
        area.with_ctx(|ctx| ctx.reduce_equipment_durability(0, 1));
        let (target, wears, after_seed) = expected_pick(start, &worn);
        let target = target.expect("the weights cover every roll");
        *picked.entry(target).or_insert(0) += 1;
        assert_eq!(area.st.units[0].seed, after_seed, "seed {s}: three draws");
        assert_eq!(area.st.units[1].seed, zombie_seed, "seed {s}: no zombie draw");
        for (k, &guid) in g.iter().enumerate() {
            let now = item(&area, guid).stat(istat::DURABILITY);
            let expected = if wears && guid == target { before[k] - 1 } else { before[k] };
            assert_eq!(now, expected, "seed {s}: item {k}");
        }
        if wears {
            wore += 1;
            assert_eq!(area.st.combat.direct, vec![stat_update(target, istat::DURABILITY, before[g.iter().position(|&x| x == target).unwrap()] - 1)]);
        } else {
            assert!(area.st.combat.direct.is_empty(), "seed {s}");
        }
    }
    assert_eq!(picked.len(), 3, "every armour piece picked at least once: {picked:?}");
    assert!(wore > 0);
}

/// The archer's hit on the zombie wears the right-arm sword at a roll below 4 of the archer's
/// seed (one draw); a broken sword is no weapon for the wear (no draw).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_wear_rolls_four_percent() {
    let (mut area, g) = loot_area(&[(b"ssd ", |i| equipped(4)(i))]);
    let sword = g[0];
    let max = item(&area, sword).stat(istat::MAXDURABILITY);
    assert!(max > 1);
    let mut wore = 0;
    for s in 0..300_u32 {
        let start = Seed::from_words(0x00E0_0000 + s, 666);
        area.st.units[0].seed = start.clone();
        let mut expected = start.clone();
        let wears = ((expected.draw() % 100) as i32) < WEAPON_WEAR_CHANCE;
        set_stat(&mut area, sword, istat::DURABILITY, max);
        let before = max;
        area.st.combat.direct.clear();
        area.with_ctx(|ctx| ctx.reduce_equipment_durability(1, 0));
        assert_eq!(area.st.units[0].seed, expected, "seed {s}");
        if wears {
            wore += 1;
            assert_eq!(item(&area, sword).stat(istat::DURABILITY), before - 1);
            assert_eq!(area.st.combat.direct, vec![stat_update(sword, istat::DURABILITY, before - 1)]);
            assert_eq!(area.st.combat.arms[&0].weapon.as_ref().unwrap().stat(istat::DURABILITY), before - 1);
        } else {
            assert_eq!(item(&area, sword).stat(istat::DURABILITY), before);
        }
    }
    assert!(wore > 0 && wore < 300);
    // A broken weapon is skipped: no draw.
    let loot = area.st.loot.as_mut().unwrap();
    loot.inventory(0).items.iter_mut().find(|i| i.guid == sword).unwrap().flags |= FLAG_BROKEN;
    let seed = area.st.units[0].seed.clone();
    area.with_ctx(|ctx| ctx.reduce_equipment_durability(1, 0));
    assert_eq!(area.st.units[0].seed, seed);
}

/// The first seed at or after `from` whose next draw is a wear roll below `chance`.
fn wearing_seed(from: u32, chance: i32) -> Seed {
    (from..).map(|s| Seed::from_words(s, 666)).find(|seed| ((seed.clone().draw() % 100) as i32) < chance).unwrap()
}

/// The sword at durability 1 wears out: durability 0 (0x3E), quantity 0 (0x3E with the
/// quantity read before, 0), not yet broken. The end of the Attack1 mode breaks it: the broken
/// flag, durability 0 (0x3E), the 0x7D update and event sound 9; the arm copy is broken.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn worn_out_weapon_breaks_at_the_attack_end() {
    let (mut area, g) = loot_area(&[(b"ssd ", |i| equipped(4)(i))]);
    let sword = g[0];
    set_stat(&mut area, sword, istat::DURABILITY, 1);
    area.st.units[0].seed = wearing_seed(0x00F0_0000, WEAPON_WEAR_CHANCE);
    area.st.combat.direct.clear();
    area.with_ctx(|ctx| ctx.reduce_equipment_durability(1, 0));
    let worn = item(&area, sword);
    assert_eq!(worn.stat(istat::DURABILITY), 0);
    assert_eq!(worn.stat(istat::QUANTITY), 0);
    assert_eq!(worn.flags & FLAG_BROKEN, 0, "the wear itself breaks no weapon");
    assert_eq!(
        area.st.combat.direct,
        vec![stat_update(sword, istat::DURABILITY, 0), stat_update(sword, istat::QUANTITY, 0)]
    );
    area.st.loot.as_mut().unwrap().end_frame();
    area.st.combat.direct.clear();
    area.st.units[0].mode = pmode::ATTACK1;
    area.with_ctx(|ctx| ctx.player_combat_end_anim(0));
    let broken = item(&area, sword);
    assert_eq!(broken.flags & FLAG_BROKEN, FLAG_BROKEN);
    assert!(area.st.combat.arms[&0].weapon.as_ref().is_none_or(|w| w.broken), "the arm copy breaks");
    assert_eq!(area.st.combat.direct.last(), Some(&stat_update(sword, istat::DURABILITY, 0)));
    let loot = area.st.loot.as_mut().unwrap();
    assert_eq!(loot.inventory(0).sound, Some(SOUND_BREAK));
    let packets = loot.updated_item_packets(0, ARCHER_GUID);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0][0], 0x7D);
    // A second mode end finds no unbroken worn-out weapon.
    area.st.combat.direct.clear();
    area.st.units[0].mode = pmode::ATTACK1;
    area.with_ctx(|ctx| ctx.player_combat_end_anim(0));
    assert!(area.st.combat.direct.is_empty());
}

/// The cap at durability 1 breaks at its wear: the broken flag,
/// durability 0 (0x3E), the 0x7D update and event sound 9.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn worn_out_armour_breaks() {
    let (mut area, g) = loot_area(&[(b"cap ", |i| equipped(1)(i))]);
    let cap = g[0];
    set_stat(&mut area, cap, istat::DURABILITY, 1);
    area.st.loot.as_mut().unwrap().end_frame();
    let worn = [Some(cap), None, None, None, None, None, None];
    let seed = (0x0100_0000_u32..)
        .map(|s| Seed::from_words(s, 666))
        .find(|seed| expected_pick(seed.clone(), &worn).1)
        .unwrap();
    area.st.units[0].seed = seed;
    area.st.combat.direct.clear();
    area.with_ctx(|ctx| ctx.reduce_equipment_durability(0, 1));
    let broken = item(&area, cap);
    assert_eq!(broken.flags & FLAG_BROKEN, FLAG_BROKEN);
    assert_eq!(broken.stat(istat::DURABILITY), 0);
    assert_eq!(area.st.combat.direct, vec![stat_update(cap, istat::DURABILITY, 0)]);
    let loot = area.st.loot.as_mut().unwrap();
    assert_eq!(loot.inventory(0).sound, Some(SOUND_BREAK));
    let packets = loot.updated_item_packets(0, ARCHER_GUID);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0][0], 0x7D);
    // A broken armour piece at durability 0 takes the stack path: durability 0 and quantity 0
    // again, the quantity update with the value read before (0).
    area.st.combat.direct.clear();
    area.st.units[0].seed = (0x0100_0000_u32..)
        .map(|s| Seed::from_words(s, 666))
        .find(|seed| expected_pick(seed.clone(), &worn).1)
        .unwrap();
    area.with_ctx(|ctx| ctx.reduce_equipment_durability(0, 1));
    assert_eq!(area.st.combat.direct, vec![stat_update(cap, istat::DURABILITY, 0), stat_update(cap, istat::QUANTITY, 0)]);
}

/// A javelin stack at durability 1: the classic game rolls no wear for throwing weapons (no
/// draw); the expansion rolls 10, and a stack above one gives up one javelin and returns to
/// full durability (0x3E quantity, then 0x3E durability).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn throwing_stack_gives_up_one_at_wear_out() {
    let (mut area, g) = loot_area(&[(b"jav ", |i| equipped(4)(i)), (b"cap ", |i| stored(0, 0, None)(i))]);
    let javelin = g[0];
    set_stat(&mut area, javelin, istat::QUANTITY, 5);
    let max = item(&area, javelin).stat(istat::MAXDURABILITY);
    assert!(max > 1, "javelins have durability");
    set_stat(&mut area, javelin, istat::DURABILITY, 1);
    let seed = wearing_seed(0x0110_0000, WEAPON_WEAR_CHANCE);
    area.st.rules.expansion = false;
    area.st.units[0].seed = seed.clone();
    area.st.combat.direct.clear();
    area.with_ctx(|ctx| ctx.reduce_equipment_durability(1, 0));
    assert_eq!(area.st.units[0].seed, seed, "no wear roll for a classic throwing weapon");
    assert!(area.st.combat.direct.is_empty());
    area.st.rules.expansion = true;
    area.with_ctx(|ctx| ctx.reduce_equipment_durability(1, 0));
    let javelins = item(&area, javelin);
    assert_eq!(javelins.stat(istat::QUANTITY), 4);
    assert_eq!(javelins.stat(istat::DURABILITY), max);
    assert_eq!(area.st.combat.direct, vec![stat_update(javelin, istat::QUANTITY, 4), stat_update(javelin, istat::DURABILITY, max)]);
    let arm = area.st.combat.arms[&0].weapon.clone().unwrap();
    assert_eq!((arm.stat(istat::QUANTITY), arm.stat(istat::DURABILITY)), (4, max));
}

/// The combat queue: a landed zombie hit wears the archer's cap; a missed one
/// (result flags without 1) wears nothing. Over the seeds the cap at durability 1 breaks.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn landed_queue_hit_wears_the_victim() {
    let mut broke = false;
    for s in 0..200_u32 {
        let (mut area, g) = loot_area(&[(b"cap ", |i| equipped(1)(i))]);
        let cap = g[0];
        set_stat(&mut area, cap, istat::DURABILITY, 1);
        area.st.units[0].set(stat::HITPOINTS, 1000 << 8);
        area.st.units[0].pos = (101, 100);
        area.st.units[0].seed = Seed::from_words(0x0120_0000 + s, 666);
        let miss = Damage { result_flags: 0, phys: 0x100, ..Damage::default() };
        area.st.units[1].combat_queue.push(CombatEntry { target: 0, damage: miss });
        area.with_ctx(|ctx| ctx.process_combat_queue_entry(1, 0));
        assert_eq!(item(&area, cap).stat(istat::DURABILITY), 1, "a miss wears nothing");
        let hit = Damage { result_flags: 1, phys: 0x100, ..Damage::default() };
        area.st.units[1].combat_queue.push(CombatEntry { target: 0, damage: hit });
        area.with_ctx(|ctx| ctx.process_combat_queue_entry(1, 0));
        if item(&area, cap).flags & FLAG_BROKEN != 0 {
            broke = true;
            assert!(area.st.combat.direct.contains(&stat_update(cap, istat::DURABILITY, 0)));
            break;
        }
    }
    assert!(broke, "no landed hit broke the cap within 200 seeds");
}

/// A unit-target start can reload ammunition, but only a new command may fire the spare.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unit_ranged_start_reloads_without_firing_the_spare() {
    for (skill_id, left) in [(skill::ATTACK, true), (skill::THROW, false)] {
        let (mut area, ids) = if skill_id == skill::ATTACK {
            loot_area(&[
                (b"sbw ", |i| equipped(4)(i)),
                (b"aqv ", |i| equipped(5)(i)),
                (b"aqv ", |i| stored(0, 0, Some(10))(i)),
            ])
        } else {
            loot_area(&[(b"jav ", |i| equipped(4)(i)), (b"jav ", |i| stored(0, 0, Some(10))(i))])
        };
        let empty = ids[ids.len() - 2];
        let spare = *ids.last().unwrap();
        set_stat(&mut area, empty, istat::QUANTITY, 0);
        assert!(area.with_ctx(|ctx| ctx.bow_attack_with_hand(0, 1, left, skill_id)));
        assert_eq!(area.st.combat.reloads[0].removed, empty);
        assert_eq!(area.st.combat.reloads[0].equipped, Some(spare));
        assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
        assert_eq!(area.st.units[0].target, None);
        assert!(!area.st.combat.current_skill.contains_key(&0));
        assert!(!area.with_ctx(|ctx| ctx.bow_marker(0, 1, 0)));
        assert_eq!(item(&area, spare).stat(istat::QUANTITY), 10);
        assert!(area.with_ctx(|ctx| ctx.bow_attack_with_hand(0, 1, left, skill_id)));
        assert_eq!(area.st.combat.current_skill.get(&0), Some(&skill_id));
        assert_eq!(area.st.units[0].target, Some(1));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unit_ranged_start_breaks_empty_magic_javelins_but_allows_magic_arrows() {
    let (mut area, ids) = loot_area(&[(b"jav ", |i| {
        equipped(4)(i);
        i.quality = 4;
        i.set(istat::QUANTITY, 0);
    })]);
    assert!(area.with_ctx(|ctx| ctx.bow_attack_with(0, 1, skill::THROW)));
    assert_ne!(item(&area, ids[0]).flags & FLAG_BROKEN, 0);
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);

    let (mut area, ids) = loot_area(&[(b"sbw ", |i| equipped(4)(i))]);
    set_stat(&mut area, ids[0], cstat::ITEM_MAGICARROW, 1);
    assert!(area.with_ctx(|ctx| ctx.bow_attack_with(0, 1, skill::ATTACK)));
    assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
}

/// A Throw start without ammunition (a sword at durability 0 is the only arm item) fails and
/// breaks the worn-out sword: the broken flag, 0x3E durability 0, the 0x7D update and sound 9,
/// with no unported step left.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn failed_throw_start_breaks_the_worn_out_weapon() {
    let (mut area, g) = loot_area(&[(b"ssd ", |i| equipped(4)(i))]);
    let sword = g[0];
    set_stat(&mut area, sword, istat::DURABILITY, 0);
    area.st.loot.as_mut().unwrap().end_frame();
    area.st.combat.direct.clear();
    area.st.events.clear();
    area.st.combat.current_skill.insert(0, skill::LEFT_HAND_THROW);
    assert!(!area.with_ctx(|ctx| ctx.throw_start(0)), "no ammunition");
    let broken = item(&area, sword);
    assert_eq!(broken.flags & FLAG_BROKEN, FLAG_BROKEN);
    assert!(area.st.combat.arms[&0].weapon.as_ref().is_none_or(|w| w.broken), "the arm copy breaks");
    assert_eq!(area.st.combat.direct.last(), Some(&stat_update(sword, istat::DURABILITY, 0)));
    let unported: Vec<_> = area.st.events.iter().filter(|e| matches!(e, Event::Unported { .. })).collect();
    assert!(unported.is_empty(), "{unported:?}");
    let loot = area.st.loot.as_mut().unwrap();
    assert_eq!(loot.inventory(0).sound, Some(SOUND_BREAK));
    let packets = loot.updated_item_packets(0, ARCHER_GUID);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0][0], 0x7D);
}

/// The hit points lost by `victim` when `attacker`'s queued landed hit of `phys` resolves, and
/// the hit points `attacker` loses to the reflection.
fn reflected(attacker: UnitId, victim: UnitId, thorns: i32, phys: i32) -> (i32, i32) {
    reflected_by_class(attacker, victim, thorns, phys, None)
}

/// [`reflected`] with the zombie (unit 1) of monster class `class` when given.
fn reflected_by_class(attacker: UnitId, victim: UnitId, thorns: i32, phys: i32, class: Option<i32>) -> (i32, i32) {
    let (mut area, _) = loot_area(&[]);
    if let Some(class) = class {
        area.st.units[1].class_id = class;
    }
    for unit in [0, 1] {
        area.st.units[unit].set(stat::HITPOINTS, 1000 << 8);
    }
    area.st.units[0].pos = (101, 100);
    area.st.units[0].room = area.st.units[1].room;
    area.st.units[victim as usize].set(stat::THORNS_PERCENT, thorns);
    let hit = Damage { result_flags: 1, phys, dmg_total: phys, ..Damage::default() };
    area.st.units[attacker as usize].combat_queue.push(CombatEntry { target: victim, damage: hit });
    area.with_ctx(|ctx| ctx.process_combat_queue_entry(attacker, victim));
    assert!(area.st.units[attacker as usize].combat_queue.is_empty(), "the entry leaves the queue");
    let lost = |unit: UnitId| (1000 << 8) - area.st.units[unit as usize].stat(stat::HITPOINTS);
    (lost(victim), lost(attacker))
}

/// The thorns of a landed queue hit: the victim's thorns percent of the hit's physical damage
/// goes back to a monster attacker; against a player attacker an eighth of it, rounded
/// (`(thorns + 4) / 8`), so 3 % reflects nothing and 4 % reflects 1 %. No thorns, no
/// reflection.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn landed_queue_hit_reflects_the_victims_thorns() {
    let (taken, back) = reflected(1, 0, 80, 0x800);
    assert!(taken > 0);
    assert_eq!(back, apply_percent(taken, 80, 100), "zombie on a thorned archer");
    let (taken, back) = reflected(0, 1, 80, 0x800);
    assert!(taken > 0);
    assert_eq!(back, apply_percent(taken, 10, 100), "archer on a thorned zombie");
    let (_, back) = reflected(0, 1, 3, 0x800);
    assert_eq!(back, 0, "3 % against a player");
    let (taken, back) = reflected(0, 1, 4, 0x800);
    assert_eq!(back, apply_percent(taken, 1, 100), "4 % against a player");
    let (_, back) = reflected(1, 0, 0, 0x800);
    assert_eq!(back, 0, "no thorns");
}

/// The player takes the whole melee hit either way. At 250% the zombie loses
/// two and a half times that amount, dropping only the final half raw HP unit.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn landed_queue_hit_reflects_full_thorns_to_a_zombie() {
    for (phys, expected_back) in [(512, 1280), (513, 1282)] {
        let (player_loss, zombie_loss) = reflected_by_class(1, 0, 0, phys, Some(5));
        assert_eq!((player_loss, zombie_loss), (phys, 0), "Thorns off, hit {phys}");

        let (player_loss, zombie_loss) = reflected_by_class(1, 0, 250, phys, Some(5));
        assert_eq!((player_loss, zombie_loss), (phys, expected_back), "Thorns on, hit {phys}");
    }
}

/// A hireling attacker takes the player share of the thorns, `(thorns + 4) / 8` percent: 80 %
/// reflects 10 %, 3 % nothing. The hireling classes of every act count.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn landed_queue_hit_reflects_the_player_share_to_a_hireling() {
    for class in [271, 338, 359, 560, 561] {
        let (taken, back) = reflected_by_class(1, 0, 80, 0x800, Some(class));
        assert!(taken > 0);
        assert_eq!(back, apply_percent(taken, 10, 100), "class {class}");
        let (_, back) = reflected_by_class(1, 0, 3, 0x800, Some(class));
        assert_eq!(back, 0, "class {class}");
    }
}

/// A stun on a hireling lasts at most 13 frames; shorter stuns keep their length. Any other
/// monster keeps up to 250 frames.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_hireling_stun_lasts_at_most_thirteen_frames() {
    for (class, frames, lasts) in [(None, 40, 40), (None, 400, 250), (Some(271), 40, 13), (Some(560), 13, 13), (Some(338), 12, 12)] {
        let (mut area, _) = loot_area(&[]);
        if let Some(class) = class {
            area.st.units[1].class_id = class;
        }
        let now = area.with_ctx(|ctx| {
            ctx.apply_stun(0, frames, 1);
            ctx.now() as i32
        });
        let states = &area.st.units[1].states;
        let index = states.by_state(crate::monster::ai::STATE_STUNNED).expect("stunned");
        assert_eq!(states.lists[index].timeout, now + lasts, "{class:?} {frames}");
    }
}

/// A freeze on a hireling chills it instead; a monster that freezes (negative cold effect) is
/// frozen.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_frozen_hireling_is_chilled_instead() {
    use crate::monster::live::{STATE_COLD, STATE_FREEZE};
    for (class, frozen) in [(None, true), (Some(359), false)] {
        let (mut area, _) = loot_area(&[]);
        area.st.rules.class.cold_effect = [-50; 3];
        if let Some(class) = class {
            area.st.units[1].class_id = class;
        }
        area.with_ctx(|ctx| ctx.apply_freeze(0, 50, 1));
        assert_eq!(area.st.units[1].state(STATE_FREEZE), frozen, "{class:?}");
        if !frozen {
            assert!(area.st.units[1].state(STATE_COLD), "{class:?}");
        }
    }
}

/// A new hireling reads the first difficulty column of its class whatever the game difficulty;
/// any other class reads the game's.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_new_hireling_reads_the_first_difficulty_column() {
    let (area, _) = loot_area(&[]);
    let mut rules = area.st.rules.clone();
    rules.difficulty = 2;
    assert_eq!(crate::monster::live::init_difficulty(&rules), 2);
    for class in [271, 338, 359, 560, 561] {
        rules.class.id = class;
        assert_eq!(crate::monster::live::init_difficulty(&rules), 0, "class {class}");
    }
}

/// A monster is a hireling by its class alone; a player never is.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_hireling_is_a_hireling_by_class() {
    let (mut area, _) = loot_area(&[]);
    assert!(!area.with_ctx(|ctx| ctx.is_hireling(1)));
    assert!(!area.with_ctx(|ctx| ctx.is_hireling(0)), "a player");
    area.st.units[1].class_id = 561;
    assert!(area.with_ctx(|ctx| ctx.is_hireling(1)));
    assert_eq!(area.with_ctx(|ctx| ctx.merc_type_of(1)), 4);
}

/// The weapon wear of a skill hit reaches the carried weapon: a spear at durability 20 loses
/// `loss` on the carried item and its arm copy at a roll below the chance (one draw of the
/// player's seed), with the 0x3E durability update; no change at chance 0; a loss reaching
/// zero breaks it. A javelin stack gives up one of its quantity instead.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn skill_wear_reaches_the_carried_weapon() {
    let (mut area, g) = loot_area(&[(b"spr ", |i| equipped(4)(i))]);
    let spear = g[0];
    set_stat(&mut area, spear, istat::DURABILITY, 20);
    let mut seed = area.st.units[0].seed.clone();
    seed.draw();
    area.with_ctx(|ctx| ctx.use_quantity_and_durability(0, spear, 100, 3));
    assert_eq!(area.st.units[0].seed, seed, "one draw");
    assert_eq!(item(&area, spear).stat(istat::DURABILITY), 17);
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().unwrap().stat(istat::DURABILITY), 17);
    assert_eq!(area.st.combat.direct.last(), Some(&stat_update(spear, istat::DURABILITY, 17)));
    let sent = area.st.combat.direct.len();
    area.with_ctx(|ctx| ctx.use_quantity_and_durability(0, spear, 0, 3));
    assert_eq!(item(&area, spear).stat(istat::DURABILITY), 17);
    assert_eq!(area.st.combat.direct.len(), sent);
    set_stat(&mut area, spear, istat::DURABILITY, 2);
    area.with_ctx(|ctx| ctx.use_quantity_and_durability(0, spear, 100, 3));
    assert_eq!(item(&area, spear).flags & FLAG_BROKEN, FLAG_BROKEN);
    assert!(area.st.combat.direct.contains(&stat_update(spear, istat::DURABILITY, 0)));

    let (mut area, g) = loot_area(&[(b"jav ", |i| equipped(4)(i))]);
    let javelins = g[0];
    set_stat(&mut area, javelins, istat::QUANTITY, 10);
    area.with_ctx(|ctx| ctx.use_quantity_and_durability(0, javelins, 100, 3));
    assert_eq!(item(&area, javelins).stat(istat::QUANTITY), 9);
    assert!(area.st.combat.direct.contains(&stat_update(javelins, istat::QUANTITY, 9)));
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_impale_rolls_spear_wear_at_start_only_in_reach() {
    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
    for path in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (rules, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        let row = rules.skills[19];
        for near in [false, true] {
            let (mut area, g) = loot_area(&[(b"spr ", |i| equipped(4)(i))]);
            let spear = g[0];
            set_stat(&mut area, spear, istat::DURABILITY, 20);
            area.st.rules.native_d2r = true;
            area.st.combat.rules = Some(rules.clone());
            area.st.combat.current_skill.insert(0, 19);
            area.st.units[0].pos = if near { (101, 100) } else { (80, 100) };
            area.st.units[0].target = Some(1);
            // Zero draws put the wear roll below any positive chance.
            area.st.units[0].seed = Seed::from_words(0, 0);
            let loss = area.with_ctx(|ctx| ctx.skill_calc_value(0, row.calc[2], 19, 1));
            assert!(loss > 0);
            assert!(area.with_ctx(|ctx| ctx.impale(0, 19, 1)));
            assert_eq!(area.st.units[0].combat_queue[0].damage.result_flags & 1 != 0, near);
            assert_eq!(item(&area, spear).stat(istat::DURABILITY), if near { 20 - loss } else { 20 });
        }
    }
}

/// An Impale hit wears the archer's spear through the carried item: per seed, when the
/// durability changes, the carried item, the arm copy and the 0x3E update agree, and the loss
/// is the skill's `calc[2]`.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn impale_wears_the_carried_spear() {
    let impale = shared().rules.skills.iter().position(|r| r.srvstfunc == 7).unwrap() as i32;
    let mut worn = 0;
    for s in 0..300_u32 {
        let (mut area, g) = loot_area(&[(b"spr ", |i| equipped(4)(i))]);
        let spear = g[0];
        area.st.combat.rules = Some(shared().rules.clone());
        set_stat(&mut area, spear, istat::DURABILITY, 20);
        area.st.units[0].pos = (101, 100);
        area.st.units[0].target = Some(1);
        area.st.units[0].seed = Seed::from_words(0x0150_0000 + s, 666);
        area.st.combat.current_skill.insert(0, impale);
        let row = shared().rules.skills[impale as usize].clone();
        let loss = area.with_ctx(|ctx| ctx.skill_calc_value(0, row.calc[2], impale, 1));
        area.st.combat.direct.clear();
        assert!(area.with_ctx(|ctx| ctx.impale(0, impale, 1)));
        let carried = item(&area, spear).stat(istat::DURABILITY);
        if carried == 20 {
            continue;
        }
        worn += 1;
        assert_eq!(carried, 20 - loss, "seed {s}");
        assert_eq!(area.st.combat.arms[&0].weapon.as_ref().unwrap().stat(istat::DURABILITY), carried);
        assert!(area.st.combat.direct.contains(&stat_update(spear, istat::DURABILITY, carried)), "seed {s}");
    }
    assert!(worn > 0, "no Impale hit wore the spear in 300 seeds");
}
