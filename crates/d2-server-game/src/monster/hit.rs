//! Resolve melee hit, block and evasion rolls with wrapping 32-bit products and truncating
//! division. [`HitHost`] supplies stats, unit and equipment queries and healing prevention.

use super::ai::{UnitId, UNIT_MONSTER, UNIT_PLAYER};
use crate::seed::Seed;

/// Stat IDs for hit checks.
pub(crate) mod stat {
    pub(crate) const DEXTERITY: u32 = 2;
    pub(crate) const LEVEL: u32 = 12;
    pub(crate) const TOHIT: u32 = 19;
    pub(crate) const ARMORCLASS: u32 = 31;
    pub(crate) const ARMORCLASS_VS_MISSILE: u32 = 32;
    pub(crate) const ARMORCLASS_VS_HTH: u32 = 33;
    pub(crate) const ITEM_IGNORETARGETAC: u32 = 115;
    pub(crate) const ITEM_FRACTIONALTARGETAC: u32 = 116;
    pub(crate) const ITEM_PREVENTHEAL: u32 = 117;
    pub(crate) const ITEM_TOHIT_PERCENT: u32 = 119;
    pub(crate) const ITEM_DEMON_TOHIT: u32 = 123;
    pub(crate) const ITEM_UNDEAD_TOHIT: u32 = 124;
    /// Item bonuses by monster type (stat 0xB3).
    pub(crate) const ITEM_TOHIT_VS_MONTYPE: u16 = 0xB3;
    pub(crate) const PASSIVE_DODGE: u32 = 338;
    pub(crate) const PASSIVE_AVOID: u32 = 339;
    pub(crate) const PASSIVE_EVADE: u32 = 340;
}

/// Flags returned by the melee hit check.
pub(crate) mod hit_flag {
    pub(crate) const HIT: u16 = 0x0001;
    pub(crate) const GET_HIT: u16 = 0x0004;
    /// Shield block (result 1).
    pub(crate) const BLOCK: u16 = 0x0010;
    /// Dodge (result 4).
    pub(crate) const DODGE: u16 = 0x0080;
    /// Avoid (result 2, missiles only).
    pub(crate) const AVOID: u16 = 0x0100;
    /// Passive weapon block with weapon class 13 (result 0x10).
    pub(crate) const WEAPON_BLOCK: u16 = 0x8000;
}

pub(crate) const STATE_PREVENTHEAL: u32 = 52;
pub(crate) const STATE_UNINTERRUPTABLE: u32 = 54;
const SKILL_ATTACK: u32 = 0;
const PLAYER_WALK: u32 = 2;
const PLAYER_RUN: u32 = 3;
/// Monster evasion treats mode 15 as running and mode 2 as walking.
const PLAYER_SKILL3: u32 = 15;
const WEAPON_CLASS_BLOCKING: u32 = 0xD;
/// Legacy games exempt the six Uber classes by ID.
pub(super) const LEGACY_PREVENT_HEAL_EXEMPT: std::ops::RangeInclusive<i32> = 0x2C0..=0x2C5;

/// State parameters for preventing monster healing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StateArgs {
    pub(crate) unit: UnitId,
    pub(crate) target: UnitId,
    pub(crate) skill: u32,
    pub(crate) skill_level: i32,
    pub(crate) duration_frames: i32,
    pub(crate) stat: u32,
    pub(crate) skill_calc: i32,
    pub(crate) state: u32,
}

pub(crate) trait HitHost {
    fn unit_type(&self, unit: UnitId) -> u32;
    fn unit_mode(&self, unit: UnitId) -> u32;
    fn prevent_heal_exempt(&self, unit: UnitId) -> bool;
    fn seed_mut(&mut self, unit: UnitId) -> &mut Seed;
    /// Whether the attacker can target the defender.
    fn can_attack(&self, attacker: UnitId, defender: UnitId) -> bool;
    /// Whether the unit is a monster.
    fn is_monster_unit(&self, unit: UnitId) -> bool;
    /// Melee reach of the unit.
    fn melee_range(&self, unit: UnitId) -> i32;
    /// Whether the target is within melee reach.
    fn in_melee_range(&mut self, attacker: UnitId, defender: UnitId, range: i32) -> bool;
    /// Current stat at layer zero.
    fn current_stat(&self, unit: UnitId, stat: u32) -> i32;
    /// Unchecked stat value at layer zero.
    fn stat_unchecked(&self, unit: UnitId, stat: u32) -> i32;
    /// Unit defense.
    fn defense(&mut self, unit: UnitId) -> i32;
    /// Player attack rating.
    fn attack_rate(&self, unit: UnitId) -> i32;
    /// Block rate under the selected expansion rules.
    fn block_rate(&mut self, unit: UnitId, expansion: i32) -> i32;
    /// Whether the unit is in a movement mode.
    fn in_moving_mode(&self, unit: UnitId) -> bool;
    /// Type-zero bonus from the active weapon, or None without a weapon.
    fn active_weapon_tohit_bonus(&self, unit: UnitId) -> Option<i32>;
    /// Up to 128 item bonuses as layer and value pairs.
    fn item_stat_bonus_values(&self, unit: UnitId, stat: u16) -> Vec<(i16, i32)>;
    /// Passive weapon block based on equipped item types.
    fn passive_weapon_block(&self, unit: UnitId) -> i32;
    /// Weapon class after applying the slot and transformation.
    fn weapon_class(&mut self, unit: UnitId, slot: i32, transform: i32) -> u32;
    fn unit_state(&self, unit: UnitId, state: u32) -> bool;
    /// Test monster type equivalence bits.
    fn mon_type_equiv(&self, mon_type_a: u32, mon_type_b: i32) -> bool;
    /// MonStats `MonType` of a monster unit, `None` for other units.
    fn monstats_mon_type(&self, unit: UnitId) -> Option<i32>;
    /// Test monster type membership.
    fn check_monster_type(&mut self, unit: UnitId, kind: u16) -> bool;
    fn unit_is_marked_boss(&self, unit: UnitId) -> bool;
    fn merc_type(&self, unit: UnitId) -> i32;
    fn is_demon(&self, unit: UnitId) -> bool;
    fn is_undead(&self, unit: UnitId) -> bool;
    /// Apply a timed state.
    fn set_state_with_expiry(&mut self, args: StateArgs);
}

/// Compute `value * percent / hundred` with overflow checks for 32-bit products.
pub(crate) fn apply_percent(value: i32, percent: i32, hundred: i32) -> i32 {
    if hundred == 0 {
        return 0;
    }
    if value > 0x10_0000 {
        if hundred <= value >> 4 {
            return value.wrapping_div(hundred).wrapping_mul(percent);
        }
    } else {
        if percent <= 0x1_0000 {
            return value.wrapping_mul(percent).wrapping_div(hundred);
        }
        if hundred <= percent >> 4 {
            return percent.wrapping_div(hundred).wrapping_mul(value);
        }
    }
    (i64::from(value) * i64::from(percent)).wrapping_div(i64::from(hundred)) as i32
}

/// Return the result flags for a melee attack under the selected expansion rules.
pub(crate) fn calculate_hit_check(
    host: &mut impl HitHost,
    attacker: UnitId,
    defender: UnitId,
    tohit_extra: i32,
    extra_range: i32,
    expansion: i32,
) -> u16 {
    melee_hit_check(host, attacker, defender, Some(tohit_extra), extra_range, expansion)
}

/// A guaranteed attack skips the rating roll but still needs a legal target
/// in reach and can be blocked or evaded.
pub(crate) fn melee_hit_check(
    host: &mut impl HitHost,
    attacker: UnitId,
    defender: UnitId,
    tohit_extra: Option<i32>,
    extra_range: i32,
    expansion: i32,
) -> u16 {
    melee_hit_result(host, attacker, defender, tohit_extra, extra_range, expansion, false)
}

/// A forced hit keeps the rating roll and its natural-hit effects, then
/// overrides a miss and skips the defender's block and evasion checks.
pub(crate) fn melee_hit_result(
    host: &mut impl HitHost,
    attacker: UnitId,
    defender: UnitId,
    tohit_extra: Option<i32>,
    extra_range: i32,
    expansion: i32,
    always_hit: bool,
) -> u16 {
    let attacker_type = host.unit_type(attacker);
    let defender_type = host.unit_type(defender);
    let combatant = |t| t == UNIT_PLAYER || t == UNIT_MONSTER;
    if !combatant(attacker_type) || !combatant(defender_type) {
        return 0;
    }
    if !host.can_attack(attacker, defender) {
        return 0;
    }

    let mut flags = 0u16;
    if defender_type == UNIT_PLAYER {
        if host.unit_mode(defender) == PLAYER_RUN {
            flags = hit_flag::HIT;
        }
    } else if !host.is_monster_unit(defender) {
        return 0;
    }

    let mut range = if attacker_type == UNIT_MONSTER { 3 } else { 1 };
    if extra_range != 0 {
        range -= host.melee_range(attacker).wrapping_add(extra_range);
    }
    if !host.in_melee_range(attacker, defender, range) {
        return 0;
    }

    let landed = flags & hit_flag::HIT != 0 || match tohit_extra {
        Some(bonus) => roll_attack_hit(host, attacker, defender, bonus, false),
        None => {
            check_prevent_heal_and_set_state(host, defender, attacker);
            true
        }
    };
    if always_hit {
        flags |= hit_flag::HIT;
    } else if landed {
        flags |= hit_flag::HIT;
        let result = check_block_and_evasion(host, attacker, defender, false, true, expansion);
        if result & 2 != 0 {
            flags |= hit_flag::AVOID;
        }
        if result & 4 != 0 {
            flags |= hit_flag::DODGE;
        }
        if result & 0x10 != 0 {
            flags |= hit_flag::WEAPON_BLOCK;
        }
        if result & 1 != 0 {
            flags |= hit_flag::BLOCK;
        }
        // Evade (8) sets no flag of its own but still clears the hit.
        if result != 0 {
            flags &= !hit_flag::HIT;
        }
    }

    if flags & hit_flag::BLOCK != 0 {
        flags &= !hit_flag::HIT;
    }
    if flags & hit_flag::HIT != 0 && !host.unit_state(defender, STATE_UNINTERRUPTABLE) {
        flags |= hit_flag::GET_HIT;
    }
    flags
}

/// Draw once from the attacker seed against the level-adjusted rating ratio clamped to 5..=95
/// percent.
pub(crate) fn roll_attack_hit(
    host: &mut impl HitHost,
    attacker: UnitId,
    defender: UnitId,
    tohit_extra: i32,
    ranged: bool,
) -> bool {
    let defender_level = host.current_stat(defender, stat::LEVEL);
    let mut armor = host.defense(defender);
    let vs = if ranged {
        stat::ARMORCLASS_VS_MISSILE
    } else {
        stat::ARMORCLASS_VS_HTH
    };
    armor = armor.wrapping_add(host.current_stat(defender, vs));
    let attacker_level = host.current_stat(attacker, stat::LEVEL);

    let mut rating;
    let mut bonus = 0i32;
    if host.unit_type(attacker) == UNIT_PLAYER {
        rating = host.attack_rate(attacker);
        apply_ignore_and_fractional_ac(host, &mut rating, &mut armor, attacker, defender);
        if !ranged {
            if let Some(weapon_bonus) = host.active_weapon_tohit_bonus(attacker) {
                bonus = weapon_bonus;
            }
        }
        bonus = bonus
            .wrapping_add(tohit_extra)
            .wrapping_add(host.stat_unchecked(attacker, stat::ITEM_TOHIT_PERCENT));
        if let Some(mon_type) = host.monstats_mon_type(defender).filter(|&t| t > 0) {
            for (sub, value) in host.item_stat_bonus_values(attacker, stat::ITEM_TOHIT_VS_MONTYPE) {
                if host.mon_type_equiv(u32::from(sub as u16), mon_type) {
                    bonus = bonus.wrapping_add(value);
                }
            }
        }
    } else {
        rating = host.current_stat(attacker, stat::TOHIT);
        rating = rating
            .wrapping_add(tohit_extra)
            .wrapping_add(host.current_stat(attacker, stat::DEXTERITY).wrapping_mul(5));
        bonus = host.stat_unchecked(attacker, stat::ITEM_TOHIT_PERCENT);
    }

    rating = rating.wrapping_add(apply_percent(rating, bonus, 100));
    if armor < 0 {
        rating = rating.wrapping_sub(armor);
        armor = 0;
    }
    if rating < 0 {
        armor = armor.wrapping_sub(rating);
        rating = 0;
    }
    if armor < 0 {
        armor = 0;
    }

    let divisor = rating.wrapping_add(armor);
    let factor = if divisor != 0 {
        rating.wrapping_mul(100).wrapping_div(divisor)
    } else {
        100
    };
    // The level sum must be nonzero for this division.
    let chance = (2 * attacker_level)
        .wrapping_mul(factor)
        .wrapping_div(defender_level.wrapping_add(attacker_level))
        .clamp(5, 95);
    let roll = (host.seed_mut(attacker).draw() % 100) as i32;
    if roll < chance {
        check_prevent_heal_and_set_state(host, defender, attacker);
        return true;
    }
    false
}

/// Apply ignored defense and fractional armor reduction.
fn apply_ignore_and_fractional_ac(
    host: &mut impl HitHost,
    rating: &mut i32,
    armor: &mut i32,
    attacker: UnitId,
    defender: UnitId,
) {
    let defender_type = host.unit_type(defender);
    if host.stat_unchecked(attacker, stat::ITEM_IGNORETARGETAC) != 0
        && defender_type == UNIT_MONSTER
        && !host.check_monster_type(defender, 10)
        && !host.unit_is_marked_boss(defender)
        && host.merc_type(defender) == 0
    {
        *armor = 0;
    }

    let mut fraction = host.stat_unchecked(attacker, stat::ITEM_FRACTIONALTARGETAC);
    if fraction > 0 {
        let halve = match defender_type {
            UNIT_PLAYER => true,
            UNIT_MONSTER => {
                host.unit_is_marked_boss(defender)
                    || host.check_monster_type(defender, 2)
                    || host.merc_type(defender) != 0
            }
            _ => false,
        };
        if halve {
            fraction /= 2;
        }
        let reduction = fraction.clamp(0, 100);
        let value = *armor;
        *armor = value.wrapping_sub(apply_percent(value, reduction, 100));
    }

    let demon = host.stat_unchecked(attacker, stat::ITEM_DEMON_TOHIT);
    if demon != 0 && host.is_demon(defender) {
        *rating = rating.wrapping_add(demon);
    }
    let undead = host.stat_unchecked(attacker, stat::ITEM_UNDEAD_TOHIT);
    if undead != 0 && host.is_undead(defender) {
        *rating = rating.wrapping_add(undead);
    }
}

/// Apply healing prevention to an eligible target.
fn check_prevent_heal_and_set_state(host: &mut impl HitHost, defender: UnitId, attacker: UnitId) {
    if host.unit_type(attacker) != UNIT_PLAYER || host.unit_type(defender) != UNIT_MONSTER {
        return;
    }
    if host.stat_unchecked(attacker, stat::ITEM_PREVENTHEAL) == 0 || host.prevent_heal_exempt(defender) {
        return;
    }
    host.set_state_with_expiry(StateArgs {
        unit: attacker,
        target: defender,
        skill: SKILL_ATTACK,
        skill_level: 1,
        duration_frames: 120_000,
        stat: stat::ARMORCLASS,
        skill_calc: 0,
        state: STATE_PREVENTHEAL,
    });
}

/// Return 1 for shield block, 0x10 for weapon block, 8 for evade, 4 for dodge, 2 for avoid or zero
/// for no defense.
pub(crate) fn check_block_and_evasion(
    host: &mut impl HitHost,
    _attacker: UnitId, // Block and evasion depend only on the defender.
    defender: UnitId,
    missile: bool,
    roll_block: bool,
    expansion: i32,
) -> u32 {
    if !roll_block {
        return check_defense_evasion(host, missile, defender);
    }
    let mut rate = host.block_rate(defender, expansion);
    if rate <= 0 {
        return check_defense_evasion(host, missile, defender);
    }
    if host.unit_type(defender) == UNIT_PLAYER
        && host.in_moving_mode(defender)
        && host.unit_mode(defender) != PLAYER_WALK
    {
        rate /= 3;
    }
    let roll = (host.seed_mut(defender).draw() % 100) as i32;
    if roll >= rate {
        return check_defense_evasion(host, missile, defender);
    }
    1
}

/// Roll evasion on the defender's seed.
fn check_defense_evasion(host: &mut impl HitHost, missile: bool, unit: UnitId) -> u32 {
    let mode = host.unit_mode(unit);
    let evading = if host.unit_type(unit) == UNIT_PLAYER {
        mode == PLAYER_RUN || mode == PLAYER_WALK
    } else {
        mode == PLAYER_SKILL3 || mode == PLAYER_WALK
    };
    if evading {
        let chance = host.current_stat(unit, stat::PASSIVE_EVADE);
        if chance <= 0 {
            return 0;
        }
        let roll = (host.seed_mut(unit).draw() % 100) as i32;
        return if roll >= chance { 0 } else { 8 };
    }

    let block = host.passive_weapon_block(unit);
    if block > 0 && host.weapon_class(unit, -1, 1) == WEAPON_CLASS_BLOCKING {
        let roll = host.seed_mut(unit).draw_below(100) as i32;
        if roll < block {
            return 0x10;
        }
    }

    let (chance_stat, code) = if missile {
        (stat::PASSIVE_AVOID, 2)
    } else {
        (stat::PASSIVE_DODGE, 4)
    };
    let chance = host.current_stat(unit, chance_stat);
    if chance > 0 {
        let roll = host.seed_mut(unit).draw_below(100) as i32;
        if roll < chance {
            return code;
        }
    }
    0
}
