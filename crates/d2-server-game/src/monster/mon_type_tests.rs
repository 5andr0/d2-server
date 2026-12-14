//! Item and missile stats against a monster type on the live area: the player's to-hit and
//! damage percent pairs per type, the type equivalence they are matched with and a missile's
//! damage percent against its target's type.

use super::*;
use crate::monster::damage::DamageHost;
use crate::monster::hit::HitHost;
use crate::monster::live::combat::cstat;

const SKELETON1: i32 = 0;
const ITEM_TOHIT_VS_MONTYPE: u16 = 0xB3;
const ITEM_DAMAGE_VS_MONTYPE: u16 = 0xB4;

/// The installed properties have no stock affix. Supply their parameters on a cap and
/// restore its saved modifier list before attaching the equipment to the player.
fn equip_type_bonuses(area: &mut Area, ty: i32, parent: i32, other: i32) {
    use crate::item::{affix, ground::Loot, stats, tables::Property};

    let data = inventory_moves::loot_data();
    let mut writer = Loot::new(data.clone(), inventory_moves::LOOT_SEED);
    inventory_moves::carry(&mut writer, b"cap ", |item| {
        inventory_moves::equipped(1)(item);
        // att-mon% and dmg-mon% use the monster type as the stat layer.
        for (code, param, value) in [(256, ty, 25), (257, parent, 40), (257, other, 7)] {
            let prop = Property { code, param, min: value, max: value };
            affix::apply_property(&data.tables, item, 0, prop, 0, 0x40);
        }
    });
    let list = writer.carried_item_list(0);
    let records = d2_save::item_save::read_item_list(&list, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
    let mut loot = Loot::new(data, inventory_moves::LOOT_SEED);
    assert_eq!(loot.restore_carried(0, &records, 0).len(), 1);
    area.st.loot = Some(loot);
    stats::sync_player(&mut area.st, PLAYER, 0);
}

/// Check bonuses in type order. A skeleton matches itself and its parent. Only matching types
/// increase missile damage.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_type_stats_follow_the_type_equivalence() {
    let (mut area, ids) = fx(&[SKELETON1], &[]);
    let skeleton = ids[0];
    let ty = area.with_ctx(|c| c.monster_mon_type(skeleton)).expect("a monster type");
    assert_eq!(ty, i32::from(installed_rules(SKELETON1).class.mon_type));
    assert!(ty > 0);
    assert_eq!(area.with_ctx(|c| c.monster_mon_type(PLAYER)), None);
    let types = area.st.combat.rules.as_ref().unwrap().summon.mon_types.clone();
    let parent = (1..types.len()).find(|&of| of != ty && types.counts_as(of, ty)).expect("a parent type");
    let other = (1..types.len()).find(|&of| !types.counts_as(of, ty)).expect("an unrelated type");

    equip_type_bonuses(&mut area, ty, parent, other);
    let mut expected = vec![(parent as i16, 40), (other as i16, 7)];
    expected.sort();
    let (damage, tohit, matched, own) = area.with_ctx(|c| {
        let damage = DamageHost::item_stat_bonus_values(c, PLAYER, ITEM_DAMAGE_VS_MONTYPE);
        let tohit = HitHost::item_stat_bonus_values(c, PLAYER, ITEM_TOHIT_VS_MONTYPE);
        let matched: i32 = damage.iter().filter(|&&(k, _)| DamageHost::mon_type_equiv(c, i32::from(k as u16), ty)).map(|&(_, v)| v).sum();
        (damage, tohit, matched, HitHost::mon_type_equiv(c, ty as u32, ty))
    });
    assert_eq!(damage, expected);
    assert_eq!(tohit, vec![(ty as i16, 25)]);
    assert_eq!(matched, 40, "only the parent type matches");
    assert!(own);

    // At equal levels, 100 attack rating with the 25% bonus against 100 defense
    // gives a 55% chance. The damage bonus only counts the matching parent.
    let player = &mut area.st.units[PLAYER as usize];
    player.set(stat::LEVEL, 10);
    player.set(stat::TOHIT, 5);
    let target = &mut area.st.units[skeleton as usize];
    target.set(stat::LEVEL, 10);
    target.set(stat::DEXTERITY, 0);
    target.set(stat::ARMORCLASS, 100);
    for (roll, hits) in [(54, true), (55, false)] {
        area.st.units[PLAYER as usize].seed = Seed::from_words(0, roll);
        assert_eq!(area.with_ctx(|c| hit::roll_attack_hit(c, PLAYER, skeleton, 0, false)), hits);
    }
    let mut melee = Damage::default();
    area.with_ctx(|c| damage::calculate_offensive_damage(c, PLAYER, skeleton, &mut melee, 0, 0x80));
    assert_eq!(melee.en_dmg_pct, 40);

    equip_mobile_player(&mut area, &[b"sbw ", b"aqv "]);
    let at = area.st.units[skeleton as usize].pos;
    area.st.events.clear();
    let args = skill_sor::missile_args(missile::ARROW as i32, skill::ATTACK, 1, None, at);
    let guid = area.with_ctx(|c| c.creating_missile(PLAYER, &args)).expect("an arrow");
    let mut flight = area.st.combat.flights[&guid].clone();
    assert_eq!(flight.stat(layer(parent, cstat::DAMAGE_VS_MONTYPE)), 40);
    assert_eq!(flight.stat(layer(other, cstat::DAMAGE_VS_MONTYPE)), 7);
    // Roll two points with the short bow. Dexterity adds 25%, the parent type another 40%.
    flight.seed = Seed::from_words(0, 1 << 8);
    let plain = area.with_ctx(|c| c.missile_set_damage(&mut flight.clone(), None)).phys;
    let raised = area.with_ctx(|c| c.missile_set_damage(&mut flight, Some(skeleton))).phys;
    assert_eq!((plain, raised), (640, 844));
    let unported: Vec<_> = area.st.events.iter().filter(|e| matches!(e, Event::Unported { .. })).collect();
    assert!(unported.is_empty(), "{unported:?}");
}

const ANDARIEL: i32 = 156;

/// Andariel's boss flag applies to both hit and AI checks. Ordinary monsters and players fail both
/// checks.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_marked_boss_follows_the_monstats_boss_flag() {
    use crate::monster::ai::AiHost;
    use crate::monster::tables::flag;
    assert!(installed_rules(ANDARIEL).class.flag(flag::BOSS), "Andariel carries the boss flag");
    assert!(!installed_rules(SKELETON1).class.flag(flag::BOSS));
    let (mut area, ids) = fx(&[SKELETON1, ANDARIEL], &[]);
    let (skeleton, andariel) = (ids[0], ids[1]);
    let marks = area.with_ctx(|c| {
        [skeleton, andariel, PLAYER].map(|unit| (HitHost::unit_is_marked_boss(c, unit), AiHost::unit_is_marked_boss(c, unit)))
    });
    assert_eq!(marks, [(false, false), (true, true), (false, false)]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gidbinn_drop_uses_the_marked_boss_level_without_unique_flags() {
    use crate::monster::live::stat;
    use crate::quest::{Seeds, UnitRef, unit};

    let (mut area, ids) = fx(&[SKELETON1, ANDARIEL], &[]);
    let [ordinary, boss] = [ids[0], ids[1]].map(|id| {
        area.st.combat.summon.mon_type.remove(&id);
        let monster = &mut area.st.units[id as usize];
        monster.set(stat::LEVEL, 33);
        UnitRef { unit_type: unit::MONSTER, guid: monster.guid }
    });
    assert_eq!(area.st.boss_drop_level(ordinary), None);
    assert_eq!(area.st.boss_drop_level(boss), Some(33));
}
