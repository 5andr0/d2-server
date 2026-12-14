//! Check equipment requirements and paired slots during pickup. Slots 1 through 5 are head, neck,
//! torso and arms. Rings use 6 and 7, belt 8, feet 9, gloves 10 and swap arms 11 and 12.

use super::affix;
use super::drop::quality;
use super::generate::{Item, flag, mode};
use super::stack::current;
use super::tables::{ItemTables, i16_at, item_type};

/// Dexterity from socket fillers.
const STAT_DEXTERITY: u32 = 2;
/// Requirement modifiers, skill bonuses and throwable status.
const STAT_REQ_PERCENT: u32 = 91;
const STAT_LEVEL_REQ: u32 = 92;
const STAT_NONCLASS_SKILL: u32 = 97;
const STAT_SKILL_ON_ITEM: u32 = 107;
const STAT_THROWABLE: u32 = 125;
/// Broken item flag.
const FLAG_BROKEN: u32 = 0x100;
const CLASS_BARBARIAN: i32 = 4;
const CLASS_ASSASSIN: i32 = 6;
/// Crafted items cap at one level below the class maximum in experience.txt.
const EXPERIENCE_MAX_LEVEL: i32 = 99;
/// Required level offsets in unique (0x36) and set (0x32) rows.
const UNIQUE_LVLREQ: usize = 0x36;
const SET_LVLREQ: usize = 0x32;

pub(crate) mod body {
    pub(crate) const RIGHT_ARM: u8 = 4;
    pub(crate) const LEFT_ARM: u8 = 5;
    pub(crate) const RIGHT_RING: u8 = 6;
    pub(crate) const LEFT_RING: u8 = 7;
    pub(crate) const BELT: u8 = 8;
    pub(crate) const FEET: u8 = 9;
    pub(crate) const SWAP_RIGHT: u8 = 11;
    pub(crate) const SWAP_LEFT: u8 = 12;
}

/// The equipping player's inputs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Wearer {
    pub(crate) class_id: i32,
    pub(crate) level: i32,
    pub(crate) strength: i32,
    pub(crate) dexterity: i32,
    /// Signed passive bonus on the native weapon type, independent of the current hands.
    pub(crate) weapon_req_percent: i32,
    /// Treat flag 0x2000000 as expansion status for format-0 unique level requirements. Its exact
    /// meaning remains uncertain.
    pub(crate) expansion: bool,
}

/// Scale the requirement by a percentage.
fn apply_percent(value: i32, percent: i32) -> i32 {
    affix::apply_percent(value, percent, 100)
}

/// Include affix level requirements for magic, rare and crafted items.
fn affix_level_req(tables: &ItemTables, id: u16, wearer: &Wearer) -> Option<i32> {
    let line = tables.affix.magic_line(id)?;
    let class = line.class();
    let req = if class == 0xFF || i32::from(class) != wearer.class_id { line.level_req() } else { line.class_level_req() };
    Some(i32::from(req))
}

/// Legacy checks the first 64 distinct layers of each skill stat in the item's active,
/// key-ordered stats. Native items keep their full list of skill modifiers.
fn skill_layers(tables: &ItemTables, item: &Item, stat: u32) -> Vec<u32> {
    let native = tables.is_native();
    let mut layers: Vec<_> = item
        .mods
        .iter()
        .filter(|list| native || list.flags & super::statlist::lflag::INACTIVE == 0)
        .flat_map(|list| &list.stats)
        .filter(|(key, _)| key >> 16 == stat)
        .map(|(key, _)| key & 0xFFFF)
        .collect();
    if !native && layers.len() > 1 {
        layers.sort_unstable();
        layers.dedup();
        layers.truncate(64);
    }
    layers
}

/// Compute the effective required level.
pub(crate) fn required_level(tables: &ItemTables, item: &Item, children: &[Item], wearer: &Wearer) -> i32 {
    let mut max = 0i32;
    match item.quality {
        quality::MAGIC => {
            for id in [item.prefixes[0], item.suffixes[0], item.auto_magic] {
                if let Some(req) = affix_level_req(tables, id, wearer) {
                    max = max.max(req);
                }
            }
        }
        quality::RARE => {
            for k in 0..3 {
                for id in [item.prefixes[k], item.suffixes[k]] {
                    if let Some(req) = affix_level_req(tables, id, wearer) {
                        max = max.max(req);
                    }
                }
            }
            if let Some(auto) = affix_level_req(tables, item.auto_magic, wearer)
                && auto >= max
            {
                max = auto;
            }
        }
        quality::CRAFTED => {
            // Crafting adds ten levels plus three for each valid prefix or suffix.
            let mut bonus = 10;
            for k in 0..3 {
                for id in [item.prefixes[k], item.suffixes[k]] {
                    if let Some(req) = affix_level_req(tables, id, wearer) {
                        max = max.max(req);
                        bonus += 3;
                    }
                }
            }
            max += bonus;
            if max > EXPERIENCE_MAX_LEVEL - 1 {
                max = EXPERIENCE_MAX_LEVEL - 1;
            }
        }
        quality::UNIQUE if item.file_index >= 0 => {
            if let Some(row) = tables.uniques.get(item.file_index as usize)
                && (wearer.expansion || item.version >= 1)
            {
                let req = i32::from(i16_at(&row.row, UNIQUE_LVLREQ));
                if req >= 0 {
                    max = req;
                }
            }
        }
        quality::SET => {
            if let Some(row) = tables.sets.get(item.file_index.max(0) as usize).filter(|_| item.file_index >= 0) {
                let req = i32::from(i16_at(&row.row, SET_LVLREQ));
                if req >= 0 {
                    max = req;
                }
            }
        }
        _ => {}
    }
    if let Some(row) = tables.item(item.class_id) {
        max = max.max(i32::from(row.level_req()));
    }
    for child in children {
        max = max.max(required_level(tables, child, &[], wearer));
    }
    for skill in skill_layers(tables, item, STAT_SKILL_ON_ITEM) {
        if let Some(row) = tables.affix.skill(skill as i32) {
            max = max.max(i32::from(row.req_level));
        }
    }
    for skill in skill_layers(tables, item, STAT_NONCLASS_SKILL) {
        if let Some(row) = tables.affix.skill(skill as i32) {
            let own = (row.class as usize) < tables.affix.class_skills.len() && i32::from(row.class) == wearer.class_id;
            let req = if own { i32::from(row.req_level) } else { i32::from(row.req_level) + 6 };
            max = max.max(req);
        }
    }
    let total = max + current(item, STAT_LEVEL_REQ);
    total.max(0)
}

/// Check equipment requirements including strength and dexterity from socket fillers.
pub(crate) fn check_equip_requirements(tables: &ItemTables, item: &Item, children: &[Item], wearer: &Wearer, include_socketed: bool) -> bool {
    let Some(row) = tables.item(item.class_id) else { return false };
    let (req_str, req_dex) = (i32::from(row.req_str()), i32::from(row.req_dex()));
    let (mut str_adjust, mut dex_adjust) = (0, 0);
    let mut percent = current(item, STAT_REQ_PERCENT);
    // Combine percentages before truncating the adjustment for each attribute.
    if wearer.weapon_req_percent != 0 && tables.is_native()
        && tables.type_from_code(b"weap").is_some_and(|ty| ty > 0 && tables.is_a(item.class_id, ty))
    {
        percent = percent.wrapping_add(wearer.weapon_req_percent);
    }
    for child in children {
        percent = percent.wrapping_add(current(child, STAT_REQ_PERCENT));
    }
    if percent != 0 {
        str_adjust = apply_percent(req_str, percent);
        dex_adjust = apply_percent(req_dex, percent);
    }
    if item.flags & flag::ETHEREAL != 0 {
        str_adjust -= 10;
        dex_adjust -= 10;
    }
    let socketed = |stat: u32| children.iter().map(|c| current(c, stat)).sum::<i32>();
    let strength = wearer.strength;
    let str_ok = strength > 0 && strength >= req_str + str_adjust;
    // The strength sum requires an owner, which ground items lack.
    let dexterity = wearer.dexterity;
    let mut dex_ok = dexterity > 0 && dexterity >= req_dex + dex_adjust;
    if dex_ok && include_socketed {
        let rest = dexterity - socketed(STAT_DEXTERITY);
        dex_ok = rest > 0 && rest >= req_dex + dex_adjust;
    }
    let level_ok = wearer.level >= required_level(tables, item, children, wearer);
    if !(str_ok && dex_ok && level_ok && item.flags & flag::IDENTIFIED != 0) {
        return false;
    }
    if item.item_type == item_type::BOOK && current(item, super::generate::stat::QUANTITY) <= 0 {
        return false;
    }
    tables.restricted_class(item.item_type).is_none_or(|class| i32::from(class) == wearer.class_id)
}

/// Check hireling attributes, generic skill and affix levels, identification, book quantity and
/// class restrictions. Act V barbarians also accept Barbarian items.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_monster_equip_requirements(
    tables: &ItemTables,
    item: &Item,
    children: &[Item],
    monster_class: i32,
    level: i32,
    strength: i32,
    dexterity: i32,
    expansion: bool,
) -> bool {
    let Some(row) = tables.item(item.class_id) else { return false };
    let (req_str, req_dex) = (i32::from(row.req_str()), i32::from(row.req_dex()));
    let (mut str_adjust, mut dex_adjust) = (0, 0);
    let percent = current(item, STAT_REQ_PERCENT);
    if percent != 0 {
        str_adjust = apply_percent(req_str, percent);
        dex_adjust = apply_percent(req_dex, percent);
    }
    if item.flags & flag::ETHEREAL != 0 {
        str_adjust -= 10;
        dex_adjust -= 10;
    }
    let str_ok = strength > 0 && strength >= req_str + str_adjust;
    let dex_ok = dexterity > 0 && dexterity >= req_dex + dex_adjust;
    // Monsters use generic level requirements even for class skills.
    let monster_wearer = Wearer { class_id: -1, level, strength, dexterity, weapon_req_percent: 0, expansion };
    let level_ok = level >= required_level(tables, item, children, &monster_wearer);
    if !(str_ok && dex_ok && level_ok && item.flags & flag::IDENTIFIED != 0) {
        return false;
    }
    if item.item_type == item_type::BOOK && current(item, super::generate::stat::QUANTITY) <= 0 {
        return false;
    }
    tables.restricted_class(item.item_type).is_none_or(|class| {
        i32::from(class) == CLASS_BARBARIAN && matches!(monster_class, 0x230 | 0x231)
    })
}

/// Derive equipment compatibility flags for this player.
fn type_flags(tables: &ItemTables, item: &Item, wearer: &Wearer) -> [bool; 10] {
    let class = item.class_id;
    let is = |t: i32| tables.is_a(class, t);
    let row = tables.item(class);
    [
        is(item_type::BOW),
        is(item_type::CROSSBOW),
        is(item_type::BOW_QUIVER),
        is(item_type::CROSSBOW_QUIVER),
        is(item_type::ANY_SHIELD),
        is(item_type::WEAPON),
        row.is_some_and(|r| r.two_handed()),
        wearer.class_id == CLASS_BARBARIAN || (wearer.class_id == CLASS_ASSASSIN && tables.is_hand_to_hand(class)),
        tables.item_type_row(item.item_type).is_some_and(|t| t.throwable()) || current(item, STAT_THROWABLE) != 0,
        is(item_type::RING),
    ]
}

/// Return true for a compatible item pair.
fn items_compatible(tables: &ItemTables, new: &Item, existing: &Item, wearer: &Wearer) -> bool {
    let n = type_flags(tables, new, wearer);
    let e = type_flags(tables, existing, wearer);
    (n[0] && e[2])
        || (n[2] && e[0])
        || (n[1] && e[3])
        || (n[3] && e[1])
        || (n[5] && !n[6] && e[4])
        || (e[5] && !e[6] && n[4])
        || (n[5] && !n[6] && e[5] && !e[6] && n[7] && e[7])
        || (n[9] && e[9])
}

fn equipped(items: &[Item], loc: u8) -> Option<&Item> {
    items.iter().find(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc)
}

/// Check membership in an item type.
fn shot_by(tables: &ItemTables, item: &Item, items: &[Item], loc: u8) -> bool {
    equipped(items, loc).is_some_and(|weapon| {
        let shoots = tables.item_type_row(weapon.item_type).map_or(0, |t| t.shoots());
        shoots > 0 && tables.is_a(item.class_id, i32::from(shoots))
    })
}

/// Choose the best body slot or return zero.
pub(crate) fn find_best_body_loc(tables: &ItemTables, item: &Item, items: &[Item], wearer: &Wearer) -> u8 {
    if !check_equip_requirements(tables, item, &item.socketed, wearer, false) || !super::socket::can_wear(tables, item, items, &[]) {
        return 0;
    }
    let Some(type_row) = tables.item_type_row(item.item_type) else { return 0 };
    let (body_type, loc1, loc2) = type_row.body();
    // Two zero locations indicate no wearable slot.
    if (loc1 == 0 && loc2 == 0) || body_type == 0 {
        return 0;
    }
    if item.flags & flag::IDENTIFIED == 0 || item.flags & (FLAG_BROKEN | flag::DISABLED) != 0 || item.item_type == item_type::MISSILE_POTION {
        return 0;
    }
    if type_row.quiver() != 0 && !shot_by(tables, item, items, body::RIGHT_ARM) && !shot_by(tables, item, items, body::LEFT_ARM) {
        return 0;
    }
    let first = equipped(items, loc1);
    let second = equipped(items, loc2);
    if loc1 == loc2 {
        return if first.is_none() { loc1 } else { 0 };
    }
    match (first, second) {
        (Some(existing), None) if items_compatible(tables, item, existing, wearer) => loc2,
        (None, None) => loc1,
        (None, Some(existing)) if items_compatible(tables, item, existing, wearer) => loc1,
        _ => 0,
    }
}

/// Check whether the player may wield this pair.
fn can_dual_wield(tables: &ItemTables, paired: Option<&Item>, new: &Item, wearer: &Wearer) -> bool {
    let Some(paired) = paired else { return true };
    let shoots = |a: &Item, b: &Item| {
        let s = tables.item_type_row(a.item_type).map_or(0, |t| t.shoots());
        s > 0 && tables.is_a(b.class_id, i32::from(s))
    };
    if shoots(paired, new) || shoots(new, paired) {
        return true;
    }
    let quiver = |i: &Item| tables.item_type_row(i.item_type).is_some_and(|t| t.quiver() != 0);
    if quiver(paired) || quiver(new) {
        return false;
    }
    for i in [paired, new] {
        let row = tables.item(i.class_id);
        let two = row.is_some_and(|r| r.two_handed());
        let either = row.is_some_and(|r| r.one_or_two_handed());
        if two && !(wearer.class_id == CLASS_BARBARIAN && either) {
            return false;
        }
    }
    let weapon = |i: &Item| tables.is_a(i.class_id, item_type::WEAPON);
    if weapon(paired) && weapon(new) {
        if wearer.class_id == CLASS_BARBARIAN {
            return true;
        }
        return wearer.class_id == CLASS_ASSASSIN
            && tables.is_hand_to_hand(paired.class_id)
            && tables.is_hand_to_hand(new.class_id);
    }
    weapon(paired) || weapon(new)
}

/// Action 1 equips into a free slot.
pub(crate) fn equip_action(tables: &ItemTables, loc: u8, item: &Item, items: &[Item], wearer: &Wearer) -> u8 {
    if !body_location_fit(tables, loc, item) || !check_equip_requirements(tables, item, &item.socketed, wearer, true) {
        return 0;
    }
    swap_action(tables, loc, item, items, &|paired, new| can_dual_wield(tables, paired, new, wearer))
}

/// Restore checks slot fit and pairing only. Deferring requirements allows equipment bonuses to
/// take effect regardless of save order.
pub(crate) fn equip_action_skip_requirements(tables: &ItemTables, loc: u8, item: &Item, items: &[Item], class_id: i32) -> u8 {
    if !body_location_fit(tables, loc, item) {
        return 0;
    }
    let wearer = Wearer { class_id, level: 0, strength: 0, dexterity: 0, weapon_req_percent: 0, expansion: true };
    swap_action(tables, loc, item, items, &|paired, new| can_dual_wield(tables, paired, new, &wearer))
}

/// Restore monster equipment with monster pairing rules and deferred requirements.
pub(crate) fn monster_equip_action(tables: &ItemTables, loc: u8, item: &Item, items: &[Item], monster_class: i32) -> u8 {
    if !body_location_fit(tables, loc, item) {
        return 0;
    }
    swap_action(tables, loc, item, items, &|paired, new| monster_can_dual_wield(tables, paired, new, monster_class))
}

/// Check whether the item fits this body slot.
fn body_location_fit(tables: &ItemTables, loc: u8, item: &Item) -> bool {
    let Some((_, loc1, loc2)) = tables.item_type_row(item.item_type).map(|t| t.body()) else { return false };
    let arm = |l: u8| l == body::RIGHT_ARM || l == body::LEFT_ARM;
    loc == loc1
        || loc == loc2
        || (loc == body::SWAP_RIGHT && arm(loc1))
        || (loc == body::SWAP_LEFT && arm(loc2))
        || (loc == body::SWAP_LEFT && arm(loc1))
        || (loc == body::SWAP_RIGHT && arm(loc2))
}

/// Monsters can pair ammunition but cannot use the Barbarian two-handed exception. Shadow Warrior
/// and Master can pair claws. Classes 0x21C through 0x21E can pair weapons freely.
pub(crate) fn monster_can_dual_wield(tables: &ItemTables, paired: Option<&Item>, new: &Item, monster_class: i32) -> bool {
    let Some(paired) = paired else { return true };
    let shoots = |a: &Item, b: &Item| {
        let s = tables.item_type_row(a.item_type).map_or(0, |t| t.shoots());
        s > 0 && tables.is_a(b.class_id, i32::from(s))
    };
    if shoots(new, paired) || shoots(paired, new) {
        return true;
    }
    let quiver = |i: &Item| tables.item_type_row(i.item_type).is_some_and(|t| t.quiver() != 0);
    if quiver(new) || quiver(paired) {
        return false;
    }
    if [new, paired].into_iter().any(|i| tables.item(i.class_id).is_some_and(|r| r.two_handed())) {
        return false;
    }
    let weapon = |i: &Item| tables.is_a(i.class_id, item_type::WEAPON);
    if weapon(new) && weapon(paired) {
        return match monster_class {
            0x1A1 | 0x1A2 => tables.is_hand_to_hand(new.class_id) && tables.is_hand_to_hand(paired.class_id),
            0x21C..=0x21E => true,
            _ => false,
        };
    }
    weapon(new) || weapon(paired)
}

/// Arm swaps need pairing checks. Other slots use action 1 or 5.
fn swap_action(tables: &ItemTables, loc: u8, item: &Item, items: &[Item], dual: &dyn Fn(Option<&Item>, &Item) -> bool) -> u8 {
    let current_item = equipped(items, loc);
    let paired_loc = match loc {
        body::RIGHT_ARM => Some(body::LEFT_ARM),
        body::LEFT_ARM => Some(body::RIGHT_ARM),
        body::SWAP_RIGHT => Some(body::SWAP_LEFT),
        body::SWAP_LEFT => Some(body::SWAP_RIGHT),
        _ => None,
    };
    let Some(paired_loc) = paired_loc else {
        if !super::socket::can_wear(tables, item, items, &[loc]) {
            return 0;
        }
        return if current_item.is_none() { 1 } else { 5 };
    };
    let paired = equipped(items, paired_loc);
    let action = match (current_item, paired) {
        (Some(existing), _) => {
            if super::stack::stackables_equal(tables, existing, item) {
                6
            } else if dual(paired, item) {
                5
            } else {
                // This swap requires inventory room for the paired item. Pickup accepts only action
                // 1.
                7
            }
        }
        (None, Some(_)) => {
            if dual(paired, item) {
                1
            } else {
                2
            }
        }
        (None, None) => 1,
    };
    let removed = [loc, paired_loc];
    let count = if matches!(action, 2 | 7) { 2 } else { 1 };
    if super::socket::can_wear(tables, item, items, &removed[..count]) { action } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires installed Legacy data via D2_SERVER_TEST_DATA"]
    fn saved_skill_requirements_limit_each_active_stat_separately() {
        use crate::item::ground::Loot;
        use crate::item::item_save_replenish_tests::{installed, make_item};
        use crate::item::serialize;

        let (data, _) = installed();
        let tables = &data.tables;
        let wearer = Wearer { class_id: 1, level: 18, strength: 30, dexterity: 30, weapon_req_percent: 0, expansion: true };
        for (stat, other, last_req) in [(STAT_SKILL_ON_ITEM, STAT_NONCLASS_SKILL, 30), (STAT_NONCLASS_SKILL, STAT_SKILL_ON_ITEM, 36)] {
            let mut item = make_item(tables, 1, b"amu ", mode::CONTAINER, 0, 0);
            item.quality = quality::SET;
            item.file_index = 1;
            // A saved list can hold more skill layers than the equipment check reads.
            let mut active = affix::ModList { flags: 0x40, ..Default::default() };
            for skill in 156..220 {
                active.set(stat, skill, 1);
            }
            active.set(stat, 250, 1);
            active.set(other, 54, 1); // Teleport still counts toward the other stat's limit.
            let mut partial = affix::ModList { state: affix::SET_STATES[0], flags: 0x2040, ..Default::default() };
            partial.set(other, 31, 1);
            item.mods = vec![active, partial];

            let mut source = Loot::new(data.clone(), 1);
            source.inventory(0).items.push(item);
            let bytes = source.carried_item_list(0);
            let records = d2_save::item_save::read_item_list(&bytes, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
            let mut loot = Loot::new(data.clone(), 2);
            loot.inventory(0).class_id = Some(1);
            let mut placed = loot.restore_loaded(0, &records, 0, 1);
            assert!(loot.prepare_restored_player(0, &mut placed, &records, &bytes, false, Some(&wearer)));
            let restored = &mut loot.inventory(0).items[0];
            assert!(!serialize::item_message_oversized(tables, restored));
            assert_eq!(required_level(tables, restored, &[], &wearer), 18);
            assert!(check_equip_requirements(tables, restored, &[], &wearer, false));

            // Removing one earlier layer admits the level-30 skill, with the oskill penalty.
            restored.mods[0].set(stat, 156, 0);
            assert_eq!(required_level(tables, restored, &[], &wearer), last_req);
            assert!(!check_equip_requirements(tables, restored, &[], &wearer, false));
        }
    }

    #[test]
    #[ignore = "requires installed Legacy data via D2_SERVER_TEST_DATA"]
    fn crafted_requirements_count_valid_affixes_and_cap_the_level() {
        use crate::item::item_save_replenish_tests::{installed, make_item};

        let (data, _) = installed();
        let tables = &data.tables;
        let mut item = make_item(tables, 1, b"amu ", mode::CONTAINER, 0, 0);
        let mut wearer = Wearer { class_id: 0, level: 28, strength: 30, dexterity: 30, weapon_req_percent: 0, expansion: true };
        // Rugged (10) and of Protection (13). An invalid ID contributes nothing.
        item.prefixes = [(tables.affix.prefix_start + 26) as u16, u16::MAX, 0];
        item.suffixes[0] = 2;
        item.quality = quality::RARE;
        assert_eq!(required_level(tables, &item, &[], &wearer), 13);
        item.quality = quality::CRAFTED;
        assert_eq!(required_level(tables, &item, &[], &wearer), 29);
        assert!(!check_equip_requirements(tables, &item, &[], &wearer, true));
        wearer.level = 29;
        assert!(check_equip_requirements(tables, &item, &[], &wearer, true));

        // A lower-level third affix still contributes three.
        item.suffixes[1] = 22;
        assert_eq!(required_level(tables, &item, &[], &wearer), 32);

        // Exercise the cap with a synthetic high-level suffix, independent of crafting rolls.
        item.suffixes[1] = 340;
        assert_eq!(affix_level_req(tables, item.suffixes[1], &wearer), Some(97));
        assert_eq!(required_level(tables, &item, &[], &wearer), 98);
    }

    #[test]
    fn apply_percent_matches_d2_apply_percent_signs() {
        assert_eq!(apply_percent(100, -20), -20);
        assert_eq!(apply_percent(0, 50), 0);
    }
}
