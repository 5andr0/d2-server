//! Basic player skills, weapon selection, trapped chest kicks and scroll or book use.

use super::item_bridge::carried_client;
use super::*;
use crate::item::generate::mode as item_mode;
use crate::item::skill_use::Gear;

/// `PetType.txt` flag `unsummon` (flag byte bit 3).
const PETTYPE_UNSUMMON: u8 = 8;
/// Right and left arm equipment slots.
const RIGHT_ARM: u8 = 4;
const LEFT_ARM: u8 = 5;
/// Skill node flag 0x2000 (the Whirlwind hit toggle), which `weapsel` 2 reads as the left arm.
const SKILL_FLAG_LEFT_ARM: u32 = 0x2000;

/// A static target is identified at the animation marker. Its lifetime and
/// current item mode are checked when the action reaches the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TelekinesisCast {
    pub player: UnitId,
    pub skill: i32,
    pub level: i32,
    pub kind: u8,
    pub guid: u32,
}

/// World operations in player action order. A native Town Portal can open without an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorldSkillUse {
    Telekinesis(TelekinesisCast),
    OperateObject(u32),
    Pickup(u32),
    Belt(u32),
    Stored(u32),
    TownPortal,
}

impl Ctx<'_> {
    /// The carried items of `player` as a [`Gear`], with its client.
    pub(super) fn gear_of(&self, player: UnitId) -> Option<Gear<'_>> {
        let client = carried_client(self.st, player)?;
        let loot = self.st.loot.as_ref()?;
        let inventory = loot.inventories.iter().find(|i| i.client == client)?;
        Some(Gear::of(&loot.data.tables, inventory, self.u(player).class_id))
    }

    /// The combat copy of the arm item at body location `loc` (4 right, 5 left).
    fn arm_at(&self, player: UnitId, loc: u8) -> Option<Equipped> {
        let arms = self.st.combat.arms.get(&player)?;
        match loc {
            RIGHT_ARM => arms.weapon.clone(),
            LEFT_ARM => arms.other.clone(),
            _ => None,
        }
    }

    /// The combat copy of arm item `guid`.
    fn arm_item(&self, player: UnitId, guid: u32) -> Option<Equipped> {
        let arms = self.st.combat.arms.get(&player)?;
        [arms.weapon.as_ref(), arms.other.as_ref()].into_iter().flatten().find(|e| e.guid == guid).cloned()
    }

    /// Prefer the right usable weapon, then the left. Return its slot and equipped status.
    /// Without inventory data, treat the first usable combat arm as equipped.
    pub(crate) fn equipped_weapon_info(&self, player: UnitId) -> Option<(u32, u8, bool)> {
        if let Some(gear) = self.gear_of(player) {
            return gear.weapon_info().map(|(item, loc, equipped)| (item.guid, loc, equipped));
        }
        let arms = self.st.combat.arms.get(&player)?;
        [(arms.weapon.as_ref(), RIGHT_ARM), (arms.other.as_ref(), LEFT_ARM)]
            .into_iter()
            .find_map(|(item, loc)| item.filter(|i| !i.broken && i.profile.is_a(ITYPE_WEAPON)).map(|i| (i.guid, loc, true)))
    }

    /// Select the current skill's weapon by item GUID. Without inventory data a drawn
    /// bow still takes precedence over its quiver.
    pub(crate) fn active_weapon_guid(&self, player: UnitId) -> Option<u32> {
        let skill = self.st.combat.current_skill.get(&player).copied();
        let seq_data = self.st.combat.seq_data.get(&player).copied().unwrap_or(0);
        self.weapon_guid_for_skill(player, skill, seq_data)
    }

    /// Animation startup selects the incoming skill at frame zero, before committing the cast.
    pub(super) fn weapon_guid_for_skill(&self, player: UnitId, skill: Option<i32>, seq_data: i32) -> Option<u32> {
        let Some(gear) = self.gear_of(player) else {
            let arms = self.st.combat.arms.get(&player)?;
            return arms.drawn_bow().or(arms.weapon.as_ref()).map(|w| w.guid);
        };
        self.skill_weapon_in_gear(player, &gear, skill, seq_data)
    }

    fn skill_weapon_in_gear(&self, player: UnitId, gear: &Gear<'_>, skill: Option<i32>, seq_data: i32) -> Option<u32> {
        let weapsel = skill.and_then(|s| self.combat_rules()?.skills.get(s as usize)).map(|row| row.weapsel);
        let left_flag = skill.is_some_and(|s| {
            self.st.combat.barb.skills.get(&(player, s)).is_some_and(|node| node.flags & SKILL_FLAG_LEFT_ARM != 0)
        });
        gear.active_weapon_for_skill(weapsel, left_flag, seq_data).map(|item| item.guid)
    }

    /// Hit class uses the secondary hand on every nonzero sequence frame for weapsel 3.
    /// Animation and ammunition selection alternate by frame parity instead.
    pub(crate) fn weapon_hit_class(&self, player: UnitId) -> Option<u8> {
        let arms = self.st.combat.arms.get(&player)?;
        let mut hands = arms.weapon.iter().chain(&arms.other);
        let weapon = if let Some(gear) = self.gear_of(player) {
            let skill = self.st.combat.current_skill.get(&player).copied();
            let later = self.st.combat.seq_data.get(&player).is_some_and(|&frame| frame != 0);
            let guid = self.skill_weapon_in_gear(player, &gear, skill, i32::from(later))?;
            hands.find(|item| item.guid == guid)?
        } else {
            hands.find(|item| !item.broken && item.profile.is_a(ITYPE_WEAPON))?
        };
        Some(weapon.profile.hit_class)
    }

    /// Kick requires a target. Queue fixed physical damage for units without weapon damage.
    /// Object targets such as trapped chests have no combat entry.
    pub(super) fn kick_start(&mut self, player: UnitId, skill_id: i32) -> bool {
        let Some(target) = self.u(player).target else {
            return self.st.combat.summon.object_target.contains_key(&player);
        };
        let row = self.skill_row(skill_id);
        let mut damage = Damage {
            result_flags: 9,
            hit_flags: 2,
            phys: row.min_dam.wrapping_shl(row.hit_shift as u32 & 31),
            hit_class: 1,
            ..Damage::default()
        };
        self.calculate_and_apply_damage(player, target, &mut damage, 0x80);
        true
    }

    /// Unsummon stores the target GUID in parameter one only for an eligible pet owned by the
    /// caster.
    pub(super) fn unsummon_start(&mut self, player: UnitId) -> bool {
        let Some(target) = self.u(player).target else { return false };
        if self.u(target).kind != UNIT_MONSTER || self.u(player).kind != UNIT_PLAYER {
            return false;
        }
        if self.ai_owner(target) != Some(player) {
            return false;
        }
        let guid = self.u(target).guid;
        let pet_type = self.st.combat.summon.owners_pet_type(player, guid);
        let Some(row) = self.summon_rules().and_then(|r| usize::try_from(pet_type).ok().and_then(|t| r.pet_types.get(t))).copied() else {
            return false;
        };
        if row.flags & PETTYPE_UNSUMMON == 0 || !self.st.combat.current_skill.contains_key(&player) {
            return false;
        }
        self.st.combat.skill_params.entry(player).or_default()[0] = guid as i32;
        true
    }

    /// Remove the stored pet and notify its owner.
    pub(super) fn remove_pet_by_skill_param(&mut self, player: UnitId) -> bool {
        if !self.st.combat.current_skill.contains_key(&player) {
            return false;
        }
        let guid = self.st.combat.skill_params.get(&player).map_or(0, |p| p[0]);
        self.remove_pet_by_guid(player, guid as u32, true);
        true
    }

    /// Throw requires ammunition for the active weapon. Run weapon upkeep on failure.
    pub(super) fn throw_start(&mut self, player: UnitId) -> bool {
        self.check_throwable_ammo(player)
    }

    /// Select the other arm for Left Hand Throw and require a throwable item. Consume ammunition,
    /// launch its missile and apply the skill's accuracy and damage.
    pub(super) fn left_hand_throw(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let Some((guid, loc, equipped)) = self.equipped_weapon_info(player) else { return false };
        let weapon = if equipped {
            self.arm_at(player, if loc == LEFT_ARM { RIGHT_ARM } else { LEFT_ARM })
        } else {
            self.arm_item(player, guid)
        };
        let Some(weapon) = weapon.filter(|w| w.profile.throwable || w.stat(cstat::ITEM_THROWABLE) != 0) else { return false };
        self.st.combat.do_done.insert(player);
        let id = weapon.profile.missile_type as usize;
        let launched = if weapon.profile.is_a(ITYPE_MISSILE_POTION) {
            self.create_missile_from_unit(player, id, skill_id, level, true)
        } else {
            self.creating_a_missile(player, id, skill_id, level, true)
        };
        if let Some(missile) = launched {
            let tohit = self.item_bonus(player, &weapon.profile, 0);
            let damage = self.item_bonus(player, &weapon.profile, 1);
            if let Some(flight) = self.st.combat.flights.get_mut(&missile) {
                flight.tohit += tohit;
                *flight.stats.entry(cstat::DAMAGEPERCENT).or_default() += damage;
            }
        }
        true
    }

    pub(super) fn town_portal_skill(&mut self, player: UnitId) -> bool {
        let Some(client) = self.u(player).client else { return false };
        if self.u(player).kind != UNIT_PLAYER || self.unit_in_town(player) {
            return false;
        }
        self.st.combat.do_done.insert(player);
        self.st.combat.world_skill_uses.push((client, WorldSkillUse::TownPortal));
        true
    }

    /// Search carried items in order, excluding the cursor. Stop at the first matching scroll or
    /// nonempty book, even in an unusable grid. Forward belt and storage uses through
    /// [`WorldSkillUse`] so the host can open a portal.
    pub(super) fn use_scroll_or_book(&mut self, player: UnitId, skill_id: i32) -> bool {
        let Some(client) = carried_client(self.st, player) else { return false };
        let Some(loot) = self.st.loot.as_ref() else { return false };
        let tables = &loot.data.tables;
        let Some(inventory) = loot.inventories.iter().find(|i| i.client == client) else { return false };
        let found = inventory.items.iter().filter(|item| item.mode != item_mode::CURSOR).find(|item| {
            let book = tables.is_a(item.class_id, crate::item::tables::item_type::BOOK);
            let scroll = tables.is_a(item.class_id, crate::item::tables::item_type::SCROLL);
            (book || scroll)
                && crate::item::stack::item_skill_id(tables, item) == skill_id
                && (!book || crate::item::stack::current(item, crate::item::generate::stat::QUANTITY) > 0)
        });
        let Some(item) = found else { return false };
        let request = match item.mode {
            item_mode::BELT => WorldSkillUse::Belt(item.guid),
            item_mode::CONTAINER => WorldSkillUse::Stored(item.guid),
            _ => return false,
        };
        self.st.combat.world_skill_uses.push((client, request));
        true
    }

    /// Target the trapped chest and start Kick when the current player mode permits interruption.
    pub(crate) fn kick_object(&mut self, client: usize, guid: u32, pos: (i32, i32)) {
        let Some(player) = self.st.units.iter().position(|u| u.client == Some(client)) else { return };
        let player = player as UnitId;
        if self.combat_rules().is_none() || skill_level(self.st, self.u(player), skill::KICK) == 0 {
            return;
        }
        let Some(arms) = self.st.combat.arms.get(&player).cloned() else { return };
        // The object becomes the target even when the current skill refuses to yield.
        let unit = self.um(player);
        unit.target = None;
        if let Some(path) = unit.path.dynamic.as_mut() {
            path.set_target(Some(TargetRef { kind: UnitKind::Object, id: guid }));
        }
        self.st.combat.summon.item_target.remove(&player);
        self.st.combat.summon.set_skill_object(guid, pos, true);
        self.st.combat.summon.object_target.insert(player, guid);
        self.st.combat.sorc.cursor.insert(player, pos);
        let mode = self.skill_row(skill::KICK).anim as u32;
        if !self.try_interrupt_mode(player, mode) {
            return;
        }
        self.cancel_interaction(player);
        self.start_skill_hand(player, None, true, skill::KICK, &arms);
    }
}
