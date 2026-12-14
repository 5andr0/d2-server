//! Check a player's chosen skill in order of availability, level, aura or passive status,
//! equipment, mana, restrictions, start mana, charges and delay. Item skills use their unmodified
//! level and require remaining charges on the owning item. A point cast reports insufficient mana
//! while a unit cast fails silently.

use super::*;

/// Usable skill.
pub(crate) const CANUSE_OK: i32 = 0;
/// Not enough mana (or hit points under Blood Mana), or below `startmana`.
pub(crate) const CANUSE_MANA: i32 = 1;
/// The weapon or quantity requirement fails.
pub(crate) const CANUSE_WEAPON: i32 = 2;
/// No record or the `InGame` flag is clear.
pub(crate) const CANUSE_NOT_IN_GAME: i32 = 3;
/// A passive skill.
pub(crate) const CANUSE_PASSIVE: i32 = 5;
/// An aura.
pub(crate) const CANUSE_AURA: i32 = 6;
/// Skill level 0.
pub(crate) const CANUSE_NO_LEVEL: i32 = 7;
/// The skill delay state is on and the skill has a delay.
pub(crate) const CANUSE_DELAY: i32 = 8;

/// Inferno bypasses the start mana check.
const STATE_INFERNO: u32 = 12;
/// Blood Mana checks hit points instead of mana.
pub(super) const STATE_BLOOD_MANA: u32 = 114;
/// The `srvdofunc` (0x74) whose mana check passes while shapeshifted.
const SRVDOFUNC_FORM_FREE: i32 = 0x74;
/// Hit points stat.
const STAT_HITPOINTS: u32 = 6;

/// System message 0x5A of type 0x0E with color 1, zero argument and empty names (40 bytes).
pub(crate) fn not_enough_mana_message() -> Vec<u8> {
    let mut p = vec![0x5A, 0x0E, 1];
    p.extend_from_slice(&0u32.to_le_bytes());
    p.push(0);
    p.extend_from_slice(&[0u8; 32]);
    p
}

impl Ctx<'_> {
    /// Check the player's own skill.
    pub(crate) fn can_use_skill(&mut self, unit: UnitId, skill_id: i32) -> i32 {
        self.can_use_skill_owned(unit, skill_id, crate::item::skill_select::OWN)
    }

    /// Check a skill by owner. Use -1 for a native skill or the item GUID for charges.
    pub(crate) fn can_use_skill_owned(&mut self, unit: UnitId, skill_id: i32, owner: u32) -> i32 {
        let node = item_charges::charged_node(self.st, unit, skill_id, owner);
        let count = self.combat_rules().map_or(0, |r| r.skills.len());
        if skill_id < 0 || skill_id as usize >= count {
            return CANUSE_NOT_IN_GAME;
        }
        let row = self.skill_row(skill_id);
        // InGame: record byte 5 bit 2.
        if row.flags & 0x400 == 0 {
            return CANUSE_NOT_IN_GAME;
        }
        let level = match (&node, owner == crate::item::skill_select::OWN) {
            (_, true) => own_skill_level(self.st, self.u(unit), skill_id).unwrap_or(0),
            (Some(_), false) => item_charges::charged_level(self.st, unit, skill_id, owner).unwrap_or(0),
            // No skill node matches this owner.
            (None, false) => 0,
        };
        if level == 0 {
            return CANUSE_NO_LEVEL;
        }
        if row.flags & 0x20 != 0 {
            return CANUSE_AURA;
        }
        if row.flags & 0x10 != 0 {
            return CANUSE_PASSIVE;
        }
        if self.weapon_check(unit, skill_id) == Some(false)
            || self.st.rules.native_d2r && skill_warlock_weapon::handles(skill_id, row.srvdofunc)
                && !self.has_warlock_weapon(unit, skill_id, &row)
        {
            return CANUSE_WEAPON;
        }
        let enough = match &node {
            Some(node) => node.charges > 0,
            None => self.has_enough_mana_for_skill(unit, &row, level),
        };
        if !enough {
            return CANUSE_MANA;
        }
        if !self.check_restriction(unit, &row) {
            return shapeshift::CANUSE_RESTRICTED;
        }
        if !self.check_start_mana(unit, &row) {
            return CANUSE_MANA;
        }
        // Native skills need no item charges.
        if let Some(node) = &node
            && !item_charges::charges_remaining(self.st, unit, node)
        {
            return CANUSE_WEAPON;
        }
        if !self.skill_delay_expired(unit, skill_id, &row, level) {
            return CANUSE_DELAY;
        }
        CANUSE_OK
    }

    /// Check weapon and quantity against inventory items. Combat fixtures without inventory store
    /// weapons in `Arms` and skip this check.
    fn weapon_check(&self, unit: UnitId, skill_id: i32) -> Option<bool> {
        let loot = self.st.loot.as_ref()?;
        let rule = loot.data.skill_rules.get(skill_id as usize)?;
        let gear = self.gear_of(unit)?;
        Some(gear.has_required_weapon_or_quantity(rule, skill_id) && gear.weapon_requirements(rule, skill_id))
    }

    /// Blood Mana checks life before the ordinary cast mana requirement.
    fn has_enough_mana_for_skill(&self, unit: UnitId, row: &SkillRow, level: i32) -> bool {
        let steps = (level - 1).max(0);
        let cost = (i32::from(row.lvlmana).wrapping_mul(steps).wrapping_add(i32::from(row.mana)) as u32)
            .wrapping_shl(row.manashift as u32 & 31) as i32;
        let u = self.u(unit);
        if u.state(STATE_BLOOD_MANA) {
            return u.stat(STAT_HITPOINTS) >= cost;
        }
        self.meets_cast_mana_requirement(unit, row, cost)
    }

    /// Usability and cast mana checks allow leaving an active form with too little mana.
    pub(super) fn meets_cast_mana_requirement(&self, unit: UnitId, row: &SkillRow, cost: i32) -> bool {
        let u = self.u(unit);
        u.stat(cstat::MANA) >= cost
            || (row.srvdofunc == SRVDOFUNC_FORM_FREE && self.combat_rules().is_some_and(|r| r.druid.active_form(u).is_some()))
    }

    /// Require `startmana << 8` mana unless Inferno is active.
    fn check_start_mana(&self, unit: UnitId, row: &SkillRow) -> bool {
        let u = self.u(unit);
        if u.kind != UNIT_PLAYER || row.startmana <= 0 {
            return true;
        }
        u.stat(cstat::MANA) >= i32::from(row.startmana) * 0x100 || u.state(STATE_INFERNO)
    }

    /// A positive delay calculation prevents casting while the skill delay state is active.
    fn skill_delay_expired(&mut self, unit: UnitId, skill_id: i32, row: &SkillRow, level: i32) -> bool {
        if self.u(unit).kind != UNIT_PLAYER {
            return true;
        }
        if row.native && self.u(unit).stat(layer(skill_id, STAT_SKILL_COOLDOWN)) > 0 {
            return false;
        }
        let offset = if row.native { row.global_delay } else { row.delay };
        !self.u(unit).state(STATE_SKILLDELAY) || offset == -1 || self.skill_calc_value(unit, offset, skill_id, level) <= 0
    }

    /// Check the selected left-hand skill before casting.
    pub(crate) fn cast_usability(&mut self, player: UnitId, skill_id: i32) -> Result<i32, i32> {
        self.cast_usability_hand(player, true, skill_id)
    }

    /// Check the specified hand. For refusals 1, 2 or 4, the AttackNoMana flag (byte 3, bit 4)
    /// allows a retry with Attack. Return the chosen skill or final refusal.
    pub(crate) fn cast_usability_hand(&mut self, player: UnitId, left: bool, skill_id: i32) -> Result<i32, i32> {
        if self.combat_rules().is_none() {
            return Ok(skill_id);
        }
        let mut skill_id = skill_id;
        // Charge skills identify the item that owns the selected skill.
        let mut owner = item_charges::hand_owner(self.st, player, left, skill_id);
        if owner != crate::item::skill_select::OWN && item_charges::charged_node(self.st, player, skill_id, owner).is_none() {
            // Removing, swapping or emptying the item already reset the selected skill to Attack
            // with owner -1, without sending a packet.
            self.remove_item_skill(player, skill_id, owner);
            skill_id = skill::ATTACK;
            owner = crate::item::skill_select::OWN;
        }
        // Attack's fourth parameter persists across casts on either hand. Advance it before
        // checking usability, but never for the fallback Attack below.
        if skill_id == skill::ATTACK && self.gear_of(player).is_some_and(|gear| gear.can_dual_swing()) {
            let param4 = &mut self.st.combat.barb.skills.entry((player, skill::ATTACK)).or_default().params[3];
            if *param4 == 0 {
                *param4 = skill::LEFT_HAND_SWING;
                skill_id = skill::LEFT_HAND_SWING;
                owner = crate::item::skill_select::OWN;
            } else {
                *param4 = 0;
            }
        }
        let row = self.skill_row(skill_id);
        let mut skill = skill_id;
        let mut code = self.can_use_skill_owned(player, skill, owner);
        if matches!(code, 1 | 2 | 4) && (row.flags >> 24) & 0x10 != 0 {
            skill = skill::ATTACK;
            code = self.can_use_skill(player, skill);
        }
        let frame = self.now();
        self.druid_log(skill_druid::DruidEvent::CanUse { frame, unit: player, skill: skill_id, code, used: skill });
        if code == CANUSE_OK { Ok(skill) } else { Err(code) }
    }

    /// Notify the player's client of insufficient mana.
    pub(crate) fn send_not_enough_mana(&mut self, player: UnitId) {
        if let Some(client) = self.u(player).client {
            self.st.combat.direct.push((client, not_enough_mana_message()));
        }
    }
}
