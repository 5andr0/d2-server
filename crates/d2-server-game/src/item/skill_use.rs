//! Check weapon and quantity requirements for selected skills. Compare item stats before and after
//! each change to update granted skills and passives.
//!
//! Only codes 2 and 7 trigger weapon-related resets. Later mana, restriction and delay checks are
//! omitted because they do not affect that decision.

use super::generate::{Item, mode};
use super::pickup::Inventory;
use super::skill_select::{Hand, OWN, SKILL_ATTACK, SKILL_LEFT_HAND_SWING, SkillRule, skill_level};
use super::stack::current;
use super::stats::{can_dual_wield, equipped_weapon, usable};
use super::tables::{ItemTables, item_type};
use crate::monster::ai::UnitId;
use crate::monster::live::State;

/// Throw and off-hand throw.
pub(crate) const SKILL_THROW: i32 = 2;
pub(crate) const SKILL_LEFT_HAND_THROW: i32 = 4;
/// Melee and thrown weapon types.
const MELEE_WEAPON: i32 = 46;
const THROWN_WEAPON: i32 = 48;
/// Quantity, throwable and magic arrow stats.
const STAT_QUANTITY: u32 = 70;
const STAT_THROWABLE: u32 = 125;
const STAT_MAGICARROW: u32 = 157;
/// Right and left arm slots.
const RIGHT_ARM: u8 = 4;
const LEFT_ARM: u8 = 5;

/// Stats that trigger skill updates.
mod stat {
    pub(super) const ITEM_ADDCLASSSKILLS: u32 = 83;
    pub(super) const ITEM_NONCLASSSKILL: u32 = 97;
    pub(super) const ITEM_SINGLESKILL: u32 = 107;
    pub(super) const ITEM_ELEMSKILL: u32 = 126;
    pub(super) const ITEM_ALLSKILLS: u32 = 127;
    pub(super) const ITEM_AURA: u32 = 151;
    pub(super) const ITEM_ADDSKILL_TAB: u32 = 188;
}

/// The carried items a skill check reads.
pub(crate) struct Gear<'a> {
    pub(crate) tables: &'a ItemTables,
    pub(crate) items: &'a [Item],
    pub(crate) primary: Option<u32>,
    pub(crate) class_id: i32,
    /// Item skills and their remaining quantities.
    pub(crate) skills: &'a [(i32, i32)],
}

impl<'a> Gear<'a> {
    pub(crate) fn of(tables: &'a ItemTables, inventory: &'a Inventory, class_id: i32) -> Self {
        Self { tables, items: &inventory.items, primary: inventory.primary_weapon, class_id, skills: &inventory.skills }
    }

    /// Look up a worn item by slot.
    fn at(&self, loc: u8) -> Option<&'a Item> {
        self.items.iter().find(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc)
    }

    fn is_a(&self, item: &Item, item_type: i32) -> bool {
        self.tables.is_a(item.class_id, item_type)
    }

    fn equipped(&self) -> Option<&'a Item> {
        equipped_weapon(self.tables, self.items, self.primary)
    }

    /// Basic attacks alternate only while both arm slots hold usable weapons other than missile potions.
    pub(crate) fn can_dual_swing(&self) -> bool {
        can_dual_wield(self.class_id)
            && [RIGHT_ARM, LEFT_ARM].into_iter().all(|loc| {
                self.at(loc).is_some_and(|item| {
                    usable(item) && item.item_type != item_type::MISSILE_POTION && self.is_a(item, item_type::WEAPON)
                })
            })
    }

    /// Ammunition type used by the weapon.
    fn shoots(&self, item: &Item) -> i32 {
        self.tables.item(item.class_id).and_then(|r| self.tables.item_type_row(r.item_type())).map_or(0, |t| i32::from(t.shoots()))
    }

    /// Check the base type before the item's throwable stat.
    fn throwable(&self, item: &Item) -> bool {
        self.tables.item(item.class_id).and_then(|r| self.tables.item_type_row(r.item_type())).is_some_and(|t| t.throwable())
            || current(item, STAT_THROWABLE) != 0
    }

    /// Find a usable weapon, right arm first, and report its slot and primary status.
    pub(crate) fn weapon_info(&self) -> Option<(&'a Item, u8, bool)> {
        let equipped = self.equipped().map(|i| i.guid);
        [RIGHT_ARM, LEFT_ARM].into_iter().find_map(|loc| {
            let item = self.at(loc).filter(|i| usable(i) && self.is_a(i, item_type::WEAPON))?;
            Some((item, loc, Some(item.guid) == equipped))
        })
    }

    /// Find a usable shield, right arm first.
    pub(crate) fn equipped_shield(&self) -> Option<&'a Item> {
        [RIGHT_ARM, LEFT_ARM].into_iter().find_map(|loc| {
            self.at(loc).filter(|i| usable(i) && self.is_a(i, item_type::ANY_SHIELD))
        })
    }

    /// Scan body slots in order. Eligible one-handed weapons use component 5 for primary and 6 for
    /// secondary. Others use the base item component.
    pub(crate) fn find_worn_item_by_type(&self, kind: u8) -> Option<&'a Item> {
        let equipped = self.equipped().map(|i| i.guid);
        (0..11u8).filter_map(|loc| self.at(loc)).find(|item| {
            let Some(row) = self.tables.item(item.class_id) else { return false };
            let wclass = &row.0[0xC0..0xC4];
            let one_handed = [b"1hs", b"1ht", b"ht1"].iter().any(|code| wclass.starts_with(code.as_slice()));
            if one_handed {
                (kind == 6 && Some(item.guid) != equipped) || (kind == 5 && Some(item.guid) == equipped)
            } else {
                row.component() == kind
            }
        })
    }

    /// Honor the skill's weapon selection when usable. Fall back to the first equipped weapon for
    /// disabled or non-weapon choices.
    pub(crate) fn active_weapon_for_skill(&self, weapsel: Option<i32>, left_flag: bool, seq_data: i32) -> Option<&'a Item> {
        self.select_weapon(can_dual_wield(self.class_id), weapsel, left_flag, seq_data)
    }

    /// Player and monster classes have separate dual-wield rules.
    pub(crate) fn select_weapon(&self, dual: bool, weapsel: Option<i32>, left_flag: bool, seq_data: i32) -> Option<&'a Item> {
        let equipped = self.weapon_info().map(|(item, _, _)| item);
        if !dual {
            return equipped;
        }
        let Some(weapsel) = weapsel else { return equipped };
        let weapon = |item: Option<&'a Item>| item.filter(|i| self.is_a(i, item_type::WEAPON));
        let chosen = match weapsel {
            2 => {
                let right = self.find_worn_item_by_type(5);
                let left = self.find_worn_item_by_type(6);
                if weapon(right).is_none() || (weapon(left).is_some() && left_flag) { left } else { right }
            }
            3 => self.find_worn_item_by_type(if seq_data % 2 != 0 { 6 } else { 5 }),
            4 => return None,
            1 => self.find_worn_item_by_type(6),
            _ => weapon(self.find_worn_item_by_type(5)).or_else(|| self.find_worn_item_by_type(6)),
        };
        match weapon(chosen) {
            Some(item) if usable(item) => Some(item),
            _ => equipped,
        }
    }

    /// Item in the opposite arm.
    pub(crate) fn other_hand(&self, loc: u8) -> Option<&'a Item> {
        self.at(if loc == LEFT_ARM { RIGHT_ARM } else { LEFT_ARM })
    }

    /// The first usable arm may be secondary. Throw takes the primary arm and
    /// Left Hand Throw takes its complement, independent of body slot order.
    pub(crate) fn throw_weapon(&self, skill: i32) -> Option<&'a Item> {
        let (weapon, loc, primary) = self.weapon_info()?;
        if primary == (skill == SKILL_THROW) { Some(weapon) } else { self.other_hand(loc) }
    }

    /// Check weapon availability and remaining quantity.
    pub(crate) fn has_required_weapon_or_quantity(&self, row: &SkillRule, skill: i32) -> bool {
        if row.flags[4] & 0x10 != 0 {
            return self.skills.iter().find(|s| s.0 == skill).is_some_and(|s| s.1 > 0);
        }
        match skill {
            SKILL_THROW if !can_dual_wield(self.class_id) => {
                self.weapon_info().is_some_and(|(w, _, equipped)| equipped && self.throwable(w))
            }
            SKILL_THROW | SKILL_LEFT_HAND_THROW => self.throw_weapon(skill).is_some_and(|w| self.throwable(w)),
            SKILL_LEFT_HAND_SWING => {
                if !can_dual_wield(self.class_id) {
                    return false;
                }
                match self.weapon_info() {
                    Some((_, loc, true)) => self.other_hand(loc).is_some_and(|w| self.is_a(w, item_type::WEAPON)),
                    Some((w, _, false)) => self.is_a(w, item_type::WEAPON),
                    None => false,
                }
            }
            _ => true,
        }
    }

    /// Hand 0 uses `itypea` and `etypea`. Hand 1 uses `itypeb` and `etypeb`.
    fn item_type_requirement(&self, row: &SkillRule, skill: i32, item: Option<&Item>, other: Option<&Item>, hand: usize) -> bool {
        let itype = if hand == 0 { row.itypea } else { row.itypeb };
        let etype: [i16; 2] = if hand == 0 { row.etypea } else { row.etypeb };
        let Some(item) = item else {
            if etype[0] <= 0 && itype[0] <= 0 {
                return true;
            }
            // With no second requirement, an empty hand qualifies for weapon, melee or claw skills
            // if the opposite hand holds no weapon.
            let other_weapon = other.is_some_and(|o| self.is_a(o, item_type::WEAPON));
            let required = i32::from(row.itypea[0]);
            let unarmed = matches!(required, item_type::WEAPON | MELEE_WEAPON) || self.tables.hand_to_hand_type() == Some(required);
            return unarmed && row.itypeb[0] <= 0 && !other_weapon;
        };
        for &t in etype.iter().take_while(|&&t| t > 0) {
            if self.is_a(item, i32::from(t)) {
                return false;
            }
        }
        let listed = itype.iter().take_while(|&&t| t > 0).count();
        if listed == 0 {
            return true;
        }
        if !itype[..listed].iter().any(|&t| self.is_a(item, i32::from(t))) {
            return false;
        }
        if !usable(item) {
            return skill == SKILL_ATTACK;
        }
        let shoots = self.shoots(item);
        if shoots != 0 && row.flags[2] & 0x01 == 0 {
            if skill == SKILL_ATTACK && current(item, STAT_MAGICARROW) != 0 {
                return true;
            }
            let Some(ammo) = other else { return false };
            if !self.is_a(ammo, shoots) {
                return false;
            }
            if skill == SKILL_ATTACK && current(ammo, STAT_MAGICARROW) != 0 {
                return true;
            }
            if super::stack::max_stack(self.tables, ammo) != 0 && current(ammo, STAT_QUANTITY) <= 0 {
                return false;
            }
        }
        true
    }

    /// Check both hands against the skill's weapon restrictions.
    pub(crate) fn weapon_requirements(&self, row: &SkillRule, skill: i32) -> bool {
        if row.etypea[0] <= 0 && row.itypea[0] <= 0 {
            return true;
        }
        let mut right = self.at(RIGHT_ARM);
        let mut left = self.at(LEFT_ARM);
        if skill == SKILL_LEFT_HAND_THROW || skill == SKILL_LEFT_HAND_SWING {
            let equipped = self.equipped().map(|i| i.guid);
            if equipped.is_some() && right.map(|i| i.guid) == equipped {
                right = None;
            } else if equipped.is_some() && left.map(|i| i.guid) == equipped {
                left = None;
            }
        }
        let check = |item, other, hand| self.item_type_requirement(row, skill, item, other, hand);
        (check(right, left, 0) && check(left, right, 1)) || (check(right, left, 1) && check(left, right, 0))
    }
}

/// Return 3 for missing or unavailable rows, 7 for missing or zero-level skills, 6 for auras, 5 for
/// passives and 2 for weapon or quantity failures. Zero passes these checks.
pub(crate) fn can_use_skill(st: &State, player: UnitId, hand: Hand) -> i32 {
    let Some(loot) = st.loot.as_ref() else { return 3 };
    let Some(row) = usize::try_from(hand.skill).ok().and_then(|s| loot.data.skill_rules.get(s)) else { return 3 };
    if row.flags[1] & 0x04 == 0 {
        return 3;
    }
    if skill_level(st, player, hand.skill, hand.owner).unwrap_or(0) == 0 {
        return 7;
    }
    if row.flags[0] & 0x20 != 0 {
        return 6;
    }
    if row.flags[0] & 0x10 != 0 {
        return 5;
    }
    let unit = &st.units[player as usize];
    let Some(inventory) = loot.inventories.iter().find(|i| Some(i.client) == unit.client) else { return 2 };
    let gear = Gear::of(&loot.data.tables, inventory, unit.class_id);
    if !(gear.has_required_weapon_or_quantity(row, hand.skill) && gear.weapon_requirements(row, hand.skill)) {
        return 2;
    }
    0
}

fn unusable(code: i32) -> bool {
    matches!(code, 2 | 7)
}

/// The inventory of `player`'s client.
fn inventory_mut(st: &mut State, player: UnitId) -> Option<&mut Inventory> {
    let client = st.units.get(player as usize)?.client?;
    st.loot.as_mut()?.inventories.iter_mut().find(|i| i.client == client)
}

/// Change the selected skill for one hand.
fn select(st: &mut State, player: UnitId, left: bool, skill: i32, owner: u32, packets: &mut Vec<Vec<u8>>) {
    let guid = st.units[player as usize].guid;
    let Some(loot) = st.loot.as_mut() else { return };
    let data = std::sync::Arc::clone(&loot.data);
    let client = st.units[player as usize].client;
    let Some(inventory) = loot.inventories.iter_mut().find(|i| Some(i.client) == client) else { return };
    let mut unported = Vec::new();
    inventory.server_select_skill(&data.skill_rules, guid, left, skill, owner, packets, &mut unported);
    loot.unported.extend(unported);
}

fn hand(st: &State, player: UnitId, left: bool) -> Option<Hand> {
    let client = st.units.get(player as usize)?.client?;
    let inventory = st.loot.as_ref()?.inventories.iter().find(|i| i.client == client)?;
    Some(if left { inventory.hands.left } else { inventory.hands.right })
}

/// Reapplying equipment temporarily removes its charged skills. Detachment silently selects
/// Attack, then each usable selection is restored with the original item as its owner.
/// Player-owned class skills were already cleared before the equipment pass.
pub(crate) fn restore_respec_charges(st: &mut State, player: UnitId, packets: &mut Vec<Vec<u8>>) -> bool {
    let mut detached = false;
    for left in [true, false] {
        let Some(saved) = hand(st, player, left) else { break };
        if saved.owner == OWN || saved.skill == SKILL_ATTACK || skill_level(st, player, saved.skill, saved.owner).is_none() {
            continue;
        }
        let Some(inventory) = inventory_mut(st, player) else { break };
        detached = true;
        if left {
            inventory.hands.left = Hand::default();
        } else {
            inventory.hands.right = Hand::default();
        }
        if !unusable(can_use_skill(st, player, saved)) {
            select(st, player, left, saved.skill, saved.owner, packets);
        }
    }
    detached
}

/// Restore a different owned fallback skill unless its weapon or level check fails (2 or 7).
pub(crate) fn reset_skill_to_default(st: &mut State, player: UnitId, left: bool, packets: &mut Vec<Vec<u8>>) {
    let Some(inventory) = inventory_mut(st, player) else { return };
    let (current, data) =
        if left { (inventory.hands.left, inventory.hands.left_data) } else { (inventory.hands.right, inventory.hands.right_data) };
    if data == current || skill_level(st, player, data.skill, data.owner).is_none() {
        return;
    }
    if !unusable(can_use_skill(st, player, data)) {
        select(st, player, left, data.skill, data.owner, packets);
    }
}

/// Allow a thrown weapon skill with range 2 unless its weapon or level check fails.
fn can_use_skill_with_weapon(st: &State, player: UnitId, hand: Hand) -> bool {
    let Some(loot) = st.loot.as_ref() else { return false };
    let Some(row) = usize::try_from(hand.skill).ok().and_then(|s| loot.data.skill_rules.get(s)) else { return false };
    row.itypea[0] > 0
        && loot.data.tables.equivalent(i32::from(row.itypea[0]), THROWN_WEAPON)
        && row.range == 2
        && !unusable(can_use_skill(st, player, hand))
}

/// Queue 0x23 for each changed hand. The caller mirrors selections into combat.
pub(crate) fn validate_weapon_skills(st: &mut State, player: UnitId, packets: &mut Vec<Vec<u8>>) {
    let Some(unit) = st.units.get(player as usize) else { return };
    if unit.kind != 0 {
        return;
    }
    let class_id = unit.class_id;
    // Visit the primary weapon before any weapon in the opposite arm.
    let thrown_only = {
        let Some(loot) = st.loot.as_ref() else { return };
        let Some(inventory) = loot.inventories.iter().find(|i| Some(i.client) == unit.client) else { return };
        let gear = Gear::of(&loot.data.tables, inventory, class_id);
        let Some(first) = gear.equipped() else { return };
        let right_arm = gear.at(RIGHT_ARM);
        let second = if right_arm.map(|i| i.guid) == Some(first.guid) { gear.at(LEFT_ARM) } else { right_arm };
        let second = second.filter(|i| gear.is_a(i, item_type::WEAPON));
        let only = |i: &Item| gear.is_a(i, THROWN_WEAPON) && !gear.is_a(i, MELEE_WEAPON);
        [Some(only(first)), second.map(only)]
    };
    for (left, only, throw) in [(true, thrown_only[0], SKILL_THROW), (false, thrown_only[1], SKILL_LEFT_HAND_THROW)] {
        let Some(mut current) = hand(st, player, left) else { return };
        if only == Some(true) && !can_use_skill_with_weapon(st, player, current) {
            // Remember the previous selection before switching to Throw.
            if let Some(inventory) = inventory_mut(st, player) {
                if left {
                    inventory.hands.left_data = inventory.hands.left;
                } else {
                    inventory.hands.right_data = inventory.hands.right;
                }
            }
            select(st, player, left, throw, OWN, packets);
            current = hand(st, player, left).unwrap_or(current);
        }
        if unusable(can_use_skill(st, player, current)) {
            reset_skill_to_default(st, player, left, packets);
        }
    }
}

/// Base level of a player-owned skill, if present.
fn base_level(st: &State, player: UnitId, skill: i32) -> Option<i32> {
    super::skill_select::base_level(st, player, skill)
}

/// Follow-up work for [`item_stat_callback`]. Broad bonuses refresh passives in place
/// and leave existing pet limits alone.
#[derive(Default)]
pub(crate) struct StatCallbackEffects {
    pub(crate) unported: Vec<&'static str>,
    pub(crate) pet_max: Vec<i32>,
}

/// Compare changed item stats by key. Individual skill bonuses update passives and pet limits,
/// allocate newly granted skills at base level zero (0x21) and reset unavailable selections to
/// Attack. Class, tab, elemental and all-skill changes trigger a single full passive refresh.
pub(crate) fn item_stat_callback(
    ctx: &mut crate::monster::live::Ctx<'_>,
    player: UnitId,
    before: &std::collections::BTreeMap<u32, i32>,
    packets: &mut Vec<Vec<u8>>,
) -> StatCallbackEffects {
    let mut out = StatCallbackEffects::default();
    let st = &mut *ctx.st;
    let mut apply_all_passives = false;
    let Some(after) = inventory_mut(st, player).map(|i| i.item_stats.clone()) else { return out };
    let class_id = st.units[player as usize].class_id;
    let unit_kind = st.units[player as usize].kind;
    let unit_guid = st.units[player as usize].guid;
    // A hireling applies its passive states for any class or tab bonus.
    let merc = unit_kind == 1 && crate::monster::monstats::merc_type(class_id) != 0;
    let mut keys: Vec<u32> = before.keys().chain(after.keys()).copied().collect();
    keys.sort_unstable();
    keys.dedup();
    let mut sent_0x21 = Vec::new();
    for key in keys {
        let st = &mut *ctx.st;
        let (old, new) = (before.get(&key).copied().unwrap_or(0), after.get(&key).copied().unwrap_or(0));
        if old == new {
            continue;
        }
        let (id, layer) = (key >> 16, key & 0xFFFF);
        match id {
            stat::ITEM_NONCLASSSKILL | stat::ITEM_SINGLESKILL => {
                let skill = layer as i32;
                let own_class = st
                    .loot
                    .as_ref()
                    .and_then(|l| l.data.skill_rules.get(skill as usize))
                    .is_some_and(|r| i32::from(r.charclass) == class_id);
                if skill == SKILL_ATTACK || (id == stat::ITEM_SINGLESKILL && !own_class) {
                    continue;
                }
                let had_before = before.get(&((stat::ITEM_NONCLASSSKILL << 16) | layer)).copied().unwrap_or(0) != 0
                    || (own_class && before.get(&((stat::ITEM_SINGLESKILL << 16) | layer)).copied().unwrap_or(0) != 0);
                if !had_before
                    && old == 0
                    && new > 0
                    && base_level(st, player, skill) == Some(0)
                    && unit_kind == 0
                    && !sent_0x21.contains(&skill)
                {
                    let bonus = super::skill_select::allocation_bonus(st, player, key, before, &after);
                    packets.push(super::stack::set_skill_level(0, unit_guid, skill as u16, 0, bonus as u8, 0));
                    sent_0x21.push(skill);
                }
                crate::monster::live::combat::skill_cast::update_passive_skill_stats(st, player, skill, &mut out.unported);
                out.pet_max.push(skill);
                if new <= 0 {
                    let base = base_level(st, player, skill).unwrap_or(0);
                    if base != 0 && skill_level(st, player, skill, OWN).unwrap_or(0) != 0 {
                        continue;
                    }
                    let own = Hand { skill, owner: OWN };
                    if hand(st, player, true) == Some(own) {
                        select(st, player, true, SKILL_ATTACK, OWN, packets);
                    }
                    if hand(st, player, false) == Some(own) {
                        select(st, player, false, SKILL_ATTACK, OWN, packets);
                    }
                    // Removing the player's zero-base skill leaves a same-ID item cast intact.
                    if base == 0
                        && st.combat.current_skill.get(&player) == Some(&skill)
                        && crate::monster::live::combat::item_charges::current_item_owner(st, player, skill).is_none()
                    {
                        // The used entry survives until both equipment layers are gone.
                        if st.rules.native_d2r && [stat::ITEM_NONCLASSSKILL, stat::ITEM_SINGLESKILL].into_iter()
                            .any(|stat| after.get(&((stat << 16) | layer)).is_some_and(|&value| value != 0))
                        {
                            continue;
                        }
                        ctx.stop_granted_skill(player, skill);
                        ctx.st.combat.current_skill.remove(&player);
                    }
                }
            }
            stat::ITEM_ADDCLASSSKILLS => apply_all_passives |= layer as i32 == class_id || merc,
            stat::ITEM_ADDSKILL_TAB => apply_all_passives |= (layer >> 3) as i32 == class_id || merc,
            stat::ITEM_ELEMSKILL | stat::ITEM_ALLSKILLS => apply_all_passives = true,
            stat::ITEM_AURA => {
                let skill = layer as i32;
                if new > 0 {
                    ctx.process_periodic_aura_tick(player, skill, skill, new);
                } else {
                    ctx.deactivate_aura(player, skill, skill);
                }
            }
            _ => {}
        }
    }
    if apply_all_passives {
        out.unported.extend(crate::monster::live::combat::skill_cast::apply_passive_skills(ctx.st, player));
    }
    out
}

#[cfg(test)]
#[path = "skill_use_tests.rs"]
mod tests;
