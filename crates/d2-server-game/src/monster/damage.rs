//! Outgoing attack damage in 1/256 hit points. [`DamageHost`] supplies stats, equipment queries,
//! events and overlays.

use super::ai::{UnitId, UNIT_MONSTER, UNIT_PLAYER};
use super::hit::apply_percent;
use crate::seed::Seed;

pub(crate) type ItemId = u32;

/// Stat IDs used for damage rolls.
pub(crate) mod stat {
    pub(crate) const STRENGTH: u32 = 0;
    pub(crate) const DEXTERITY: u32 = 2;
    pub(crate) const ITEM_MAXDAMAGE_PERCENT: u32 = 17;
    pub(crate) const ITEM_MINDAMAGE_PERCENT: u32 = 18;
    pub(crate) const MINDAMAGE: u32 = 21;
    pub(crate) const MAXDAMAGE: u32 = 22;
    pub(crate) const SECONDARY_MINDAMAGE: u32 = 23;
    pub(crate) const SECONDARY_MAXDAMAGE: u32 = 24;
    pub(crate) const DAMAGEPERCENT: u32 = 25;
    pub(crate) const ARMORCLASS: u32 = 31;
    pub(crate) const FIREMINDAM: u32 = 48;
    pub(crate) const FIREMAXDAM: u32 = 49;
    pub(crate) const LIGHTMINDAM: u32 = 50;
    pub(crate) const LIGHTMAXDAM: u32 = 51;
    pub(crate) const MAGICMINDAM: u32 = 52;
    pub(crate) const MAGICMAXDAM: u32 = 53;
    pub(crate) const COLDMINDAM: u32 = 54;
    pub(crate) const COLDMAXDAM: u32 = 55;
    pub(crate) const COLDLENGTH: u32 = 56;
    pub(crate) const POISONMINDAM: u32 = 57;
    pub(crate) const POISONMAXDAM: u32 = 58;
    pub(crate) const POISONLENGTH: u32 = 59;
    pub(crate) const LIFEDRAINMINDAM: u32 = 60;
    pub(crate) const LIFEDRAINMAXDAM: u32 = 61;
    pub(crate) const MANADRAINMINDAM: u32 = 62;
    pub(crate) const MANADRAINMAXDAM: u32 = 63;
    pub(crate) const STAMDRAINMINDAM: u32 = 64;
    pub(crate) const STAMDRAINMAXDAM: u32 = 65;
    pub(crate) const STUNLENGTH: u32 = 66;
    pub(crate) const SKILL_POISON_OVERRIDE_LENGTH: u32 = 101;
    pub(crate) const SKILL_BYPASS_UNDEAD: u32 = 103;
    pub(crate) const SKILL_BYPASS_DEMONS: u32 = 104;
    pub(crate) const SKILL_BYPASS_BEASTS: u32 = 106;
    pub(crate) const ITEM_NORMALDAMAGE: u32 = 111;
    pub(crate) const ITEM_DAMAGETARGETAC: u32 = 120;
    pub(crate) const ITEM_DEMONDAMAGE_PERCENT: u32 = 121;
    pub(crate) const ITEM_UNDEADDAMAGE_PERCENT: u32 = 122;
    pub(crate) const ITEM_DEADLYSTRIKE: u32 = 141;
    /// Item bonuses by monster type (stat 0xB4).
    pub(crate) const ITEM_DAMAGE_VS_MONTYPE: u16 = 0xB4;
    pub(crate) const FIRELENGTH: u32 = 315;
    pub(crate) const POISON_COUNT: u32 = 326;
    pub(crate) const PASSIVE_FIRE_MASTERY: u32 = 329;
    pub(crate) const PASSIVE_LTNG_MASTERY: u32 = 330;
    pub(crate) const PASSIVE_COLD_MASTERY: u32 = 331;
    pub(crate) const PASSIVE_POIS_MASTERY: u32 = 332;
    pub(crate) const PASSIVE_CRITICAL_STRIKE: u32 = 337;
    pub(crate) const PASSIVE_MAG_MASTERY: u32 = 357;
}

/// Element IDs for physical damage conversion.
mod elemental {
    pub(super) const FIRE: u8 = 1;
    pub(super) const LIGHTNING: u8 = 2;
    pub(super) const MAGIC: u8 = 3;
    pub(super) const COLD: u8 = 4;
    pub(super) const POISON: u8 = 5;
    pub(super) const RANDOM: u8 = 10;
    pub(super) const BURNING: u8 = 11;
    pub(super) const FREEZE: u8 = 12;
}

const ITEMTYPE_BLUNT: u32 = 57;
/// Outgoing attack event type.
const UNIT_EVENT_DAMAGE_DEALT: u32 = 3;
const OVERLAY_CRITICAL: u32 = 0x36;
const ALIGNMENT_PET: i32 = 2;
/// Result bit for critical, deadly and weapon critical strikes.
pub(crate) const RESULT_CRITICAL_STRIKE: u16 = 0x2000;
const RESULT_NO_ATTACK_EVENT: u16 = 0x20;

/// Damage amounts, durations and hit flags for one attack.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Damage {
    pub(crate) hit_flags: i32,
    pub(crate) result_flags: u16,
    /// Native mirrored hits store their Crushing Blow divisor here. Zero uses the ordinary fraction.
    pub(crate) extra: u16,
    pub(crate) phys: i32,
    pub(crate) en_dmg_pct: i32,
    pub(crate) fire: i32,
    pub(crate) burn: i32,
    pub(crate) burn_len: i32,
    pub(crate) ltng: i32,
    pub(crate) mag: i32,
    pub(crate) cold: i32,
    pub(crate) pois: i32,
    pub(crate) pois_len: i32,
    pub(crate) cold_len: i32,
    pub(crate) frz_len: i32,
    pub(crate) life_leech: i32,
    pub(crate) mana_leech: i32,
    pub(crate) stam_leech: i32,
    pub(crate) stun_len: i32,
    pub(crate) abs_life: i32,
    pub(crate) dmg_total: i32,
    pub(crate) aura2: i32,
    pub(crate) pierce_pct: i32,
    pub(crate) damage_rate: i32,
    pub(crate) aura5: i32,
    pub(crate) hit_class: i32,
    pub(crate) conv: u8,
    pub(crate) conv_pct: i32,
    pub(crate) overlay: i32,
}

pub(crate) trait DamageHost {
    fn unit_type(&self, unit: UnitId) -> u32;
    fn seed_mut(&mut self, unit: UnitId) -> &mut Seed;
    /// Recalculate dual-wield weapon stats.
    fn recalc_dual_wield_weapon_stats(&mut self, unit: UnitId, reset: i32);
    /// Apply the equipped weapon's stats.
    fn apply_equipped_weapon_stats(&mut self, unit: UnitId, reset: i32);
    /// Unit alignment.
    fn alignment(&self, unit: UnitId) -> i32;
    fn current_stat(&self, unit: UnitId, stat: u32) -> i32;
    fn stat_unchecked(&self, unit: UnitId, stat: u32) -> i32;
    /// Set a stat at the specified layer.
    fn set_unit_stat(&mut self, unit: UnitId, stat: u32, value: i32, layer: u16);
    fn is_demon(&self, unit: UnitId) -> bool;
    fn is_undead(&self, unit: UnitId) -> bool;
    fn merc_type(&self, unit: UnitId) -> i32;
    /// Active weapon for this skill.
    fn active_weapon(&self, unit: UnitId) -> Option<ItemId>;
    /// Test item type membership.
    fn item_is_a(&mut self, unit: UnitId, item: ItemId, item_type: u32) -> bool;
    fn item_stat_bonus_values(&self, unit: UnitId, stat: u16) -> Vec<(i16, i32)>;
    /// Test monster type equivalence bits.
    fn mon_type_equiv(&self, mon_type_a: i32, mon_type_b: i32) -> bool;
    /// MonStats `MonType` of a monster unit with a MonStats row.
    fn monstats_mon_type(&self, unit: UnitId) -> Option<i32>;
    /// MonStats `Crit` of a monster unit with a MonStats row.
    fn monstats_crit(&self, unit: UnitId) -> Option<u8>;
    /// Determine weapon handedness.
    fn weapon_handedness(&self, unit: UnitId) -> i32;
    /// Strength and dexterity coefficients and the weapon's damage mastery bonus.
    fn weapon_damage_bonuses(&mut self, unit: UnitId, item: ItemId) -> (i32, i32, i32);
    /// Read the item's damage bonus for the requested kind.
    fn item_bonus_damage(&mut self, unit: UnitId, item: ItemId, kind: i32) -> i32;
    /// Dispatch a damage event to the combatants.
    fn dispatch_unit_events(&mut self, kind: u32, target: UnitId, unit: UnitId, damage: &mut Damage);
    /// Queue a unit overlay.
    fn set_overlay(&mut self, unit: UnitId, overlay: u32, arg: i32);
}

fn clamp_nonnegative(accum: u32) -> u32 {
    if (accum as i32) < 0 {
        0
    } else {
        accum
    }
}

/// Roll physical damage between the supplied bounds.
fn roll_physical_damage_range(
    host: &mut impl DamageHost,
    min_pct_bonus: i32,
    unit: UnitId,
    mut min: i32,
    mut range: i32,
    range_pct_bonus: i32,
    mut accum: u32,
) -> u32 {
    if range > 0 {
        min = min.wrapping_add(apply_percent(min, min_pct_bonus, 100));
        range = range.wrapping_add(apply_percent(range, range_pct_bonus, 100));
        accum = accum.wrapping_add(min as u32);
        if range > min {
            accum = accum.wrapping_add(host.seed_mut(unit).draw_below(range.wrapping_sub(min)));
        }
    }
    clamp_nonnegative(accum)
}

/// Roll elemental damage with an optional mastery bonus.
fn roll_elemental_damage(
    host: &mut impl DamageHost,
    min_stat: u32,
    mastery: Option<u32>,
    mut min_pct_bonus: i32,
    mut range_pct_bonus: i32,
    accum: u32,
    unit: UnitId,
    max_stat: u32,
) -> u32 {
    let max = host.current_stat(unit, max_stat) << 8;
    if max < 8 {
        return clamp_nonnegative(accum);
    }
    let min = host.current_stat(unit, min_stat) << 8;
    if let Some(mastery) = mastery {
        let bonus = host.current_stat(unit, mastery);
        min_pct_bonus = min_pct_bonus.wrapping_add(bonus);
        range_pct_bonus = range_pct_bonus.wrapping_add(bonus);
    }
    roll_physical_damage_range(host, min_pct_bonus, unit, min, max, range_pct_bonus, accum)
}

/// Compute physical damage from stats and weapon bonuses.
#[allow(clippy::too_many_arguments)]
pub(crate) fn calculate_physical_damage(
    host: &mut impl DamageHost,
    unit: UnitId,
    use_weapon_stats: bool,
    mut weapon: Option<ItemId>,
    mut min: i32,
    mut max: i32,
    bonus_percent: i32,
    mut flat: u32,
    scale: u8,
) -> u32 {
    if use_weapon_stats {
        if weapon.is_none() {
            weapon = host.active_weapon(unit);
        }
        if weapon.is_none() {
            min = host.current_stat(unit, stat::MINDAMAGE);
            if min <= 0 {
                min = 1;
            }
            max = host.current_stat(unit, stat::MAXDAMAGE);
            if max <= 1 {
                max = 2;
            }
        } else if host.weapon_handedness(unit) == 2 {
            min = host.current_stat(unit, stat::SECONDARY_MINDAMAGE);
            max = host.current_stat(unit, stat::SECONDARY_MAXDAMAGE);
        } else {
            min = host.current_stat(unit, stat::MINDAMAGE);
            max = host.current_stat(unit, stat::MAXDAMAGE);
        }
        min <<= 8;
        max <<= 8;
    }

    let normal = host.stat_unchecked(unit, stat::ITEM_NORMALDAMAGE).wrapping_mul(0x100);
    max = max.wrapping_add(normal);
    min = min.wrapping_add(normal);
    if min < 1 {
        min = 0x100;
    }
    if max <= min {
        max = min + 0x100;
    }

    let mut percent = bonus_percent.wrapping_add(host.current_stat(unit, stat::DAMAGEPERCENT));
    let min_percent = host.current_stat(unit, stat::ITEM_MINDAMAGE_PERCENT);
    let max_percent = host.current_stat(unit, stat::ITEM_MAXDAMAGE_PERCENT);
    let attribute = match weapon {
        Some(item) => {
            let (strength, dexterity, mastery) = host.weapon_damage_bonuses(unit, item);
            if strength != 0 {
                percent = percent.wrapping_add(host.current_stat(unit, stat::STRENGTH).wrapping_mul(strength) / 100);
            }
            if dexterity != 0 {
                percent = percent.wrapping_add(host.current_stat(unit, stat::DEXTERITY).wrapping_mul(dexterity) / 100);
            }
            Some(mastery)
        }
        None if use_weapon_stats => Some(host.current_stat(unit, stat::STRENGTH)),
        None => None,
    };
    if let Some(attribute) = attribute {
        percent = percent.wrapping_add(attribute);
    }

    if percent <= -90 {
        percent = -90;
    }
    if max > 0 {
        let boosted = apply_percent(min, min_percent.wrapping_add(percent), 100).wrapping_add(min);
        let max_bonus = apply_percent(max, max_percent.wrapping_add(percent), 100);
        flat = (boosted as u32).wrapping_add(flat);
        if max_bonus.wrapping_add(max) > boosted {
            let span = max_bonus.wrapping_add(max).wrapping_sub(boosted);
            flat = flat.wrapping_add(host.seed_mut(unit).draw_below(span));
        }
    }

    let mut result = clamp_nonnegative(flat);
    if scale != 0x80 {
        result = apply_percent(result as i32, i32::from(scale), 0x80) as u32;
    }
    result
}

/// Apply the damage bonus against undead.
fn apply_undead_bonus_damage(host: &mut impl DamageHost, damage: &mut Damage, unit: UnitId, target: UnitId) {
    if !host.is_undead(target) {
        return;
    }
    let mut bonus = 0;
    if let Some(weapon) = host.active_weapon(unit) {
        if host.item_is_a(unit, weapon, ITEMTYPE_BLUNT) {
            bonus = 50;
        }
    }
    bonus += host.stat_unchecked(unit, stat::ITEM_UNDEADDAMAGE_PERCENT);
    if bonus > 0 {
        damage.en_dmg_pct = damage.en_dmg_pct.wrapping_add(bonus);
    }
}

/// Apply bonuses for matching monster types.
fn apply_monster_type_bonus_damage(host: &mut impl DamageHost, unit: UnitId, damage: &mut Damage, target: UnitId) {
    if host.unit_type(target) != UNIT_MONSTER {
        return;
    }
    let Some(mon_type) = host.monstats_mon_type(target).filter(|&t| t > 0) else {
        return;
    };
    for (sub, value) in host.item_stat_bonus_values(unit, stat::ITEM_DAMAGE_VS_MONTYPE) {
        if host.mon_type_equiv(i32::from(sub as u16), mon_type) {
            damage.en_dmg_pct = damage.en_dmg_pct.wrapping_add(value);
        }
    }
}

fn scaled(value: i32, scale: u8) -> i32 {
    value.wrapping_mul(i32::from(scale)) / 128
}

/// Fill `damage` with outgoing damage scaled in units of 1/128. Zero selects full scale (0x80).
pub(crate) fn calculate_offensive_damage(
    host: &mut impl DamageHost,
    unit: UnitId,
    target: UnitId,
    damage: &mut Damage,
    reset_weapon_stats: i32,
    mut scale: u8,
) {
    if scale == 0 {
        scale = 0x80;
    }
    host.recalc_dual_wield_weapon_stats(unit, reset_weapon_stats);
    let attacker_type = host.unit_type(unit);
    let target_type = host.unit_type(target);
    damage.hit_flags |= 0x20;
    if (attacker_type == UNIT_PLAYER || host.alignment(unit) == ALIGNMENT_PET) && target_type == UNIT_MONSTER {
        let reduction = host.stat_unchecked(unit, stat::ITEM_DAMAGETARGETAC);
        if reduction != 0 {
            let armor = host.current_stat(target, stat::ARMORCLASS).wrapping_add(reduction).max(0);
            host.set_unit_stat(target, stat::ARMORCLASS, armor, 0);
        }
        if host.is_demon(target) {
            let demon = host.stat_unchecked(unit, stat::ITEM_DEMONDAMAGE_PERCENT);
            if demon > 0 {
                damage.en_dmg_pct = damage.en_dmg_pct.wrapping_add(demon);
            }
        }
        apply_undead_bonus_damage(host, damage, unit, target);
        apply_monster_type_bonus_damage(host, unit, damage, target);
    }

    if damage.hit_flags & 1 == 0 {
        damage.phys = calculate_physical_damage(
            host,
            unit,
            true,
            None,
            0,
            0,
            damage.en_dmg_pct,
            damage.phys as u32,
            scale,
        ) as i32;
        if critical_strike(host, unit, reset_weapon_stats) {
            damage.phys = damage.phys.wrapping_mul(2);
            damage.result_flags |= RESULT_CRITICAL_STRIKE;
        }
    }

    let elements = [
        (stat::FIREMINDAM, stat::PASSIVE_FIRE_MASTERY, stat::FIREMAXDAM),
        (stat::LIGHTMINDAM, stat::PASSIVE_LTNG_MASTERY, stat::LIGHTMAXDAM),
        (stat::COLDMINDAM, stat::PASSIVE_COLD_MASTERY, stat::COLDMAXDAM),
        (stat::MAGICMINDAM, stat::PASSIVE_MAG_MASTERY, stat::MAGICMAXDAM),
    ];
    for (index, (min_stat, mastery, max_stat)) in elements.into_iter().enumerate() {
        let field = match index {
            0 => &mut damage.fire,
            1 => &mut damage.ltng,
            2 => &mut damage.cold,
            _ => &mut damage.mag,
        };
        let rolled = roll_elemental_damage(host, min_stat, Some(mastery), 0, 0, *field as u32, unit, max_stat) as i32;
        *field = if scale != 0x80 { scaled(rolled, scale) } else { rolled };
    }

    let merc = host.merc_type(unit);
    if attacker_type == UNIT_MONSTER && merc == 0 {
        let drains = [
            (4, stat::LIFEDRAINMINDAM, stat::LIFEDRAINMAXDAM),
            (8, stat::MANADRAINMINDAM, stat::MANADRAINMAXDAM),
            (0x10, stat::STAMDRAINMINDAM, stat::STAMDRAINMAXDAM),
        ];
        for (mask, min_stat, max_stat) in drains {
            if damage.hit_flags & mask != 0 {
                continue;
            }
            let field = match mask {
                4 => &mut damage.life_leech,
                8 => &mut damage.mana_leech,
                _ => &mut damage.stam_leech,
            };
            let rolled = roll_elemental_damage(host, min_stat, None, 0, 0, *field as u32, unit, max_stat) as i32;
            *field = field.wrapping_add(scaled(rolled, scale));
        }
    } else if attacker_type == UNIT_PLAYER || merc != 0 {
        if damage.hit_flags & 4 == 0 {
            damage.life_leech = damage.life_leech.wrapping_add(host.current_stat(unit, stat::LIFEDRAINMINDAM));
        }
        if damage.hit_flags & 8 == 0 {
            damage.mana_leech = damage.mana_leech.wrapping_add(host.current_stat(unit, stat::MANADRAINMINDAM));
        }
        if host.current_stat(unit, stat::SKILL_BYPASS_UNDEAD) != 0 {
            damage.hit_flags |= 0x100;
        }
        if host.current_stat(unit, stat::SKILL_BYPASS_DEMONS) != 0 {
            damage.hit_flags |= 0x200;
        }
        if host.current_stat(unit, stat::SKILL_BYPASS_BEASTS) != 0 {
            damage.hit_flags |= 0x400;
        }
    }

    let poison_min = host.current_stat(unit, stat::POISONMINDAM);
    let poison_max = host.current_stat(unit, stat::POISONMAXDAM);
    let poison_mastery = if poison_max > 0 {
        host.current_stat(unit, stat::PASSIVE_POIS_MASTERY)
    } else {
        0
    };
    let poison = roll_physical_damage_range(
        host,
        poison_mastery,
        unit,
        poison_min,
        poison_max,
        poison_mastery,
        damage.pois as u32,
    ) as i32;
    damage.pois = scaled(poison, scale);
    if damage.pois != 0 {
        let override_length = host.current_stat(unit, stat::SKILL_POISON_OVERRIDE_LENGTH);
        if override_length > 0 {
            damage.pois_len = damage.pois_len.wrapping_add(override_length);
        } else {
            damage.pois_len = damage.pois_len.wrapping_add(host.current_stat(unit, stat::POISONLENGTH));
            let count = host.current_stat(unit, stat::POISON_COUNT);
            if count > 1 {
                damage.pois_len /= count;
            }
        }
    }
    if damage.cold > 0 {
        damage.cold_len = damage.cold_len.wrapping_add(scaled(host.current_stat(unit, stat::COLDLENGTH), scale));
    }
    if damage.stun_len == 0 {
        damage.stun_len = damage.stun_len.wrapping_add(scaled(host.current_stat(unit, stat::STUNLENGTH), scale));
    }

    // Consume one draw even for the zero selector and add 0x13C for rounding.
    let mut burn = damage.burn.wrapping_mul(i32::from(scale)).wrapping_add(0x13C);
    burn = burn.wrapping_add(host.seed_mut(unit).draw_below(1) as i32);
    damage.burn = damage.burn.wrapping_add(burn.max(0) / 128);
    if damage.burn_len != 0 {
        damage.burn_len = damage.burn_len.wrapping_add(scaled(host.current_stat(unit, stat::FIRELENGTH), scale));
    }
    if (attacker_type == UNIT_PLAYER || merc != 0) && damage.result_flags & RESULT_NO_ATTACK_EVENT == 0 {
        host.dispatch_unit_events(UNIT_EVENT_DAMAGE_DEALT, target, unit, damage);
    }

    if damage.conv > 0 {
        apply_conversion(host, unit, damage);
    }

    apply_damage_critical(host, unit, target, damage);
    host.apply_equipped_weapon_stats(unit, reset_weapon_stats);
}

/// Try weapon critical, passive critical and deadly strike in order. Each positive chance consumes
/// one percentage roll. Stop on success.
fn critical_strike(host: &mut impl DamageHost, unit: UnitId, reset_weapon_stats: i32) -> bool {
    if reset_weapon_stats == 0 {
        if let Some(weapon) = host.active_weapon(unit) {
            let chance = host.item_bonus_damage(unit, weapon, 2);
            if chance > 0 && (host.seed_mut(unit).draw_below(100) as i32) < chance {
                return true;
            }
        }
    }
    let chance = host.current_stat(unit, stat::PASSIVE_CRITICAL_STRIKE);
    if chance > 0 && (host.seed_mut(unit).draw_below(100) as i32) < chance {
        return true;
    }
    let chance = host.stat_unchecked(unit, stat::ITEM_DEADLYSTRIKE);
    chance > 0 && (host.seed_mut(unit).draw_below(100) as i32) < chance
}

/// Convert a percentage of physical damage to the selected element. Random conversion draws once to
/// choose from fire through poison.
fn apply_conversion(host: &mut impl DamageHost, unit: UnitId, damage: &mut Damage) {
    let converted = apply_percent(damage.phys, damage.conv_pct, 100);
    damage.phys = damage.phys.wrapping_sub(converted).max(0);
    let mut kind = damage.conv;
    if kind == elemental::RANDOM {
        kind = (host.seed_mut(unit).draw_below(5) as u8).wrapping_add(elemental::FIRE);
    }
    match kind {
        elemental::FIRE => damage.fire = damage.fire.wrapping_add(converted),
        elemental::LIGHTNING => damage.ltng = damage.ltng.wrapping_add(converted),
        elemental::MAGIC => damage.mag = damage.mag.wrapping_add(converted),
        elemental::COLD => {
            damage.cold = damage.cold.wrapping_add(converted);
            damage.cold_len = damage.cold_len.max(50);
        }
        elemental::POISON => {
            damage.pois = damage.pois.wrapping_add(converted / 8);
            damage.pois_len = damage.pois_len.max(50);
        }
        elemental::BURNING => {
            damage.fire = damage.fire.wrapping_add(converted);
            damage.burn_len = damage.burn_len.max(50);
        }
        elemental::FREEZE => {
            damage.cold = damage.cold.wrapping_add(converted);
            damage.frz_len = damage.frz_len.max(50);
        }
        _ => {}
    }
}

/// Double every damage type when a percentage roll falls below the monster's MonStats Crit value.
pub(crate) fn apply_damage_critical(host: &mut impl DamageHost, attacker: UnitId, target: UnitId, damage: &mut Damage) {
    if host.unit_type(attacker) != UNIT_MONSTER {
        return;
    }
    let Some(crit) = host.monstats_crit(attacker).filter(|&c| c != 0) else {
        return;
    };
    let roll = (host.seed_mut(attacker).draw() % 100) as u8;
    if roll >= crit {
        return;
    }
    for field in [
        &mut damage.phys,
        &mut damage.fire,
        &mut damage.ltng,
        &mut damage.mag,
        &mut damage.cold,
        &mut damage.pois,
    ] {
        *field = field.wrapping_mul(2);
    }
    if !set_damage_hit_class(damage, 0x10) {
        host.set_overlay(target, OVERLAY_CRITICAL, 0);
    }
}

/// Set the hit class only when the high nibble is clear.
pub(crate) fn set_damage_hit_class(damage: &mut Damage, hit_class: i32) -> bool {
    if damage.hit_class & 0xF0 != 0 {
        return false;
    }
    damage.hit_class |= hit_class;
    true
}
