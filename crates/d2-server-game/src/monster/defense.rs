//! Reduce incoming damage in 1/256 hit points using 32-bit arithmetic.

use super::ai::UnitId;
use super::live::combat::SkillRow;
use super::damage::Damage;
use super::hit::apply_percent;
use super::states::{StateRules, UnitStates, flag};

/// Stat IDs used in damage reduction.
pub(crate) mod stat {
    pub(crate) const NORMAL_DAMAGE_REDUCTION: u32 = 34;
    pub(crate) const MAGIC_DAMAGE_REDUCTION: u32 = 35;
    pub(crate) const DAMAGERESIST: u32 = 36;
    pub(crate) const MAGICRESIST: u32 = 37;
    pub(crate) const MAXMAGICRESIST: u32 = 38;
    pub(crate) const FIRERESIST: u32 = 39;
    pub(crate) const MAXFIRERESIST: u32 = 40;
    pub(crate) const LIGHTRESIST: u32 = 41;
    pub(crate) const MAXLIGHTRESIST: u32 = 42;
    pub(crate) const COLDRESIST: u32 = 43;
    pub(crate) const MAXCOLDRESIST: u32 = 44;
    pub(crate) const POISONRESIST: u32 = 45;
    pub(crate) const MAXPOISONRESIST: u32 = 46;
    pub(crate) const POISONLENGTHRESIST: u32 = 110;
    pub(crate) const HALFFREEZEDURATION: u32 = 118;
    pub(crate) const CANNOTBEFROZEN: u32 = 153;
}

pub(crate) const STATE_SANCTUARY: u32 = 47;
const STAT_UNDEADDAMAGE_PERCENT: i32 = 122;
pub(crate) const STATE_SHRINE_RESIST_FIRE: u32 = 131;
pub(crate) const STATE_SHRINE_RESIST_POISON: u32 = 133;
/// Event dispatched before reducing damage.
pub(crate) const UNIT_EVENT_DAMAGED: u32 = 0xB;
pub(crate) const UNIT_EVENT_ABSORB_RESISTED_DAMAGE: u32 = 16;

/// Damage fields adjusted by each reduction row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Field {
    Phys,
    Fire,
    Ltng,
    Cold,
    Mag,
    ColdLen,
    FrzLen,
    PoisLen,
    Pois,
    Life,
    Mana,
    Stam,
}

impl Field {
    fn get(self, d: &Damage) -> i32 {
        match self {
            Self::Phys => d.phys,
            Self::Fire => d.fire,
            Self::Ltng => d.ltng,
            Self::Cold => d.cold,
            Self::Mag => d.mag,
            Self::ColdLen => d.cold_len,
            Self::FrzLen => d.frz_len,
            Self::PoisLen => d.pois_len,
            Self::Pois => d.pois,
            Self::Life => d.life_leech,
            Self::Mana => d.mana_leech,
            Self::Stam => d.stam_leech,
        }
    }

    fn set(self, d: &mut Damage, value: i32) {
        match self {
            Self::Phys => d.phys = value,
            Self::Fire => d.fire = value,
            Self::Ltng => d.ltng = value,
            Self::Cold => d.cold = value,
            Self::Mag => d.mag = value,
            Self::ColdLen => d.cold_len = value,
            Self::FrzLen => d.frz_len = value,
            Self::PoisLen => d.pois_len = value,
            Self::Pois => d.pois = value,
            Self::Life => d.life_leech = value,
            Self::Mana => d.mana_leech = value,
            Self::Stam => d.stam_leech = value,
        }
    }
}

/// One row of the reduction table: field, resist stat, max resist stat, pierce stat,
/// absorb percent stat, flat absorb stat, damage-reduction slot, the stop-before flag for
/// non-monster attackers, and the enabled flag of the experience scaling.
struct Row {
    field: Field,
    resist: Option<u32>,
    max: Option<u32>,
    pierce: Option<u32>,
    absorb_pct: Option<u32>,
    absorb_flat: Option<u32>,
    reduction: usize,
    monster_only: bool,
    scaled: bool,
}

const fn row(
    field: Field,
    resist: i32,
    max: i32,
    pierce: i32,
    absorb_pct: i32,
    absorb_flat: i32,
    reduction: usize,
    monster_only: bool,
    scaled: bool,
) -> Row {
    const fn opt(value: i32) -> Option<u32> {
        if value < 0 { None } else { Some(value as u32) }
    }
    Row {
        field,
        resist: opt(resist),
        max: opt(max),
        pierce: opt(pierce),
        absorb_pct: opt(absorb_pct),
        absorb_flat: opt(absorb_flat),
        reduction,
        monster_only,
        scaled,
    }
}

/// Process physical, fire, lightning, cold and magic damage before durations, poison damage and
/// life, mana and stamina drains.
const ROWS: [Row; 12] = [
    row(Field::Phys, 36, -1, -1, -1, -1, 1, false, true),
    row(Field::Fire, 39, 40, 333, 142, 143, 2, false, true),
    row(Field::Ltng, 41, 42, 334, 144, 145, 2, false, true),
    row(Field::Cold, 43, 44, 335, 148, 149, 2, false, true),
    row(Field::Mag, 37, 38, -1, 146, 147, 2, false, true),
    row(Field::ColdLen, 43, 44, 335, -1, -1, 0, false, false),
    row(Field::FrzLen, 43, 44, 335, -1, -1, 0, false, false),
    row(Field::PoisLen, 110, -1, 336, -1, -1, 0, false, false),
    row(Field::Pois, 45, 46, 336, -1, -1, 0, false, true),
    // Players and hirelings scale steal percentages but skip resistance on all three drains.
    row(Field::Life, -1, -1, -1, -1, -1, 0, true, true),
    row(Field::Mana, -1, -1, -1, -1, -1, 0, true, true),
    row(Field::Stam, -1, -1, -1, -1, -1, 0, true, true),
];

/// The `aurastate` of the offensive aura (do 66) with undead damage; state 47 without a skill table.
pub(crate) fn sanctuary_state_from_skills(skills: &[SkillRow]) -> Option<u32> {
    if skills.is_empty() {
        return Some(STATE_SANCTUARY);
    }
    skills.iter()
        .find(|row| row.srvdofunc == 66 && row.aurastate > 0 && row.passivestat.contains(&STAT_UNDEADDAMAGE_PERCENT))
        .map(|row| row.aurastate as u32)
}

pub(crate) trait DefenseHost {
    /// Object counterattacks have no offensive stat lists.
    fn native_states(&self, _unit: UnitId) -> Option<(&StateRules, &UnitStates)> {
        None
    }
    /// Current stat value at layer zero.
    fn current_stat(&self, unit: UnitId, stat: u32) -> i32;
    /// Unchecked stat value at layer zero.
    fn stat_unchecked(&self, unit: UnitId, stat: u32) -> i32;
    fn unit_state(&self, unit: UnitId, state: u32) -> bool;
    /// The state of the Sanctuary aura, if the skill table has one.
    fn sanctuary_state(&self) -> Option<u32> {
        Some(STATE_SANCTUARY)
    }
    /// Whether the monster is a non-hireling.
    fn is_plain_monster(&self, unit: UnitId) -> bool;
    /// Whether the unit is a monster, including hirelings.
    fn is_monster(&self, unit: UnitId) -> bool;
    fn is_undead(&self, unit: UnitId) -> bool;
    fn is_demon(&self, unit: UnitId) -> bool;
    /// Whether expansion rules apply.
    fn expansion(&self) -> bool;
    fn difficulty(&self) -> u8;
    /// DifficultyLevels.txt `ResistPenalty` of the game difficulty.
    fn resist_penalty(&self) -> i32;
    /// Damage multiplier for this attacker and defender.
    fn experience_multiplier(&self, attacker: UnitId, defender: UnitId) -> i32;
    /// Dispatch a damage event before or after reduction.
    fn dispatch_unit_events(&mut self, kind: u32, defender: UnitId, attacker: UnitId, damage: &mut Damage);
}

/// Unit properties used to scale damage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MultiplierUnit {
    /// Player unit.
    pub(crate) player: bool,
    /// Hireling with a nonzero type.
    pub(crate) merc: bool,
    /// Revived unit.
    pub(crate) revive: bool,
    /// Marked boss.
    pub(crate) boss: bool,
    /// MonStats flag byte 0, bit 7.
    pub(crate) flag_bit7: bool,
}

/// Scale damage rows by a percentage based on the combatants. None represents a missing unit or
/// difficulty record. `same_unit` indicates self-damage.
pub(crate) fn experience_multiplier_for(
    attacker: Option<MultiplierUnit>,
    defender: Option<MultiplierUnit>,
    same_unit: bool,
    hireable_boss_percent: Option<i32>,
) -> i32 {
    let (Some(attacker), Some(defender)) = (attacker, defender) else { return 100 };
    if same_unit {
        return 100;
    }
    if defender.player {
        // A player attacker, a hireling or a revived monster: 0x11.
        return if attacker.player || attacker.merc || attacker.revive { 0x11 } else { 100 };
    }
    if defender.merc && attacker.merc {
        return 0x19;
    }
    if attacker.merc && defender.boss {
        return hireable_boss_percent.unwrap_or(100);
    }
    if attacker.flag_bit7 && defender.revive {
        return if defender.merc { 0xc8 } else { 400 };
    }
    100
}

/// Sunder applies to damage resistances. Cold and freeze duration share cold
/// resistance, while poison duration uses a separate stat.
fn sunder_stat(resist: u32) -> Option<u32> {
    Some(match resist {
        stat::DAMAGERESIST => 192,
        stat::MAGICRESIST => 193,
        stat::FIRERESIST => 189,
        stat::LIGHTRESIST => 190,
        stat::COLDRESIST => 187,
        stat::POISONRESIST => 191,
        _ => return None,
    })
}

/// Return the resistance for this hit and whether the monster was immune before
/// penalties. The target's own stats stay intact for other attackers.
fn sunder_resistance(rules: &StateRules, states: &UnitStates, resist: u32, current: i32, amount: i32) -> (i32, bool) {
    let base = states.resistance_before_penalties(resist, current);
    let immune = base >= 100;
    if base <= 95 || amount <= 0 {
        return (current, immune);
    }
    let mut total = base.wrapping_sub(amount).max(95).wrapping_add(current.wrapping_sub(base));
    if immune {
        // These lists already carry one fifth of the original curse.
        for list in &states.lists {
            if rules.flag(list.state, flag::SUNDER_FULL) {
                total = total.wrapping_add(list.base(resist).min(0).wrapping_mul(4));
            }
        }
    }
    (total, immune)
}

/// Calculate resistance after penalties and piercing.
pub(crate) fn calculate_resistance(
    host: &impl DefenseHost,
    attacker: UnitId,
    defender: UnitId,
    defender_monster: bool,
    resist: Option<u32>,
    max: Option<u32>,
    pierce: Option<u32>,
) -> i32 {
    let mut total = resist.map_or(0, |stat| host.current_stat(defender, stat));
    let mut pierce = pierce;
    let mut immune = false;
    if let Some(id) = resist && let Some((rules, states)) = host.native_states(defender) {
        pierce = match id {
            stat::DAMAGERESIST => Some(366),
            stat::MAGICRESIST => Some(358),
            _ => pierce,
        };
        if defender_monster && let Some(sunder) = sunder_stat(id) {
            (total, immune) = sunder_resistance(rules, states, id, total, host.current_stat(attacker, sunder));
        }
    }
    if let Some(pierce) = pierce
        && (total < 100 || !defender_monster)
    {
        let mut amount = host.current_stat(attacker, pierce);
        if immune && let Some((rules, states)) = host.native_states(attacker) {
            // Only the mastery contribution is reduced. Equipment shares its stat ID.
            for list in &states.lists {
                if rules.flag(list.state, flag::SUNDER_RES_REDUCE) {
                    let value = list.base(pierce);
                    amount = amount.wrapping_sub(value).wrapping_add(value / 5);
                }
            }
        }
        total = total.wrapping_sub(amount);
    }
    let physical_or_magic = matches!(resist, Some(stat::DAMAGERESIST) | Some(stat::MAGICRESIST));
    if !defender_monster && !physical_or_magic {
        if host.expansion() {
            total = total.wrapping_add(host.resist_penalty());
        } else {
            match host.difficulty() {
                1 => total -= 20,
                2 => total -= 50,
                _ => {}
            }
        }
    }
    if total <= 0 {
        return if total <= -100 { -100 } else { total };
    }
    let mut capped = total;
    if !defender_monster {
        let limit = if resist == Some(stat::DAMAGERESIST) {
            0x32
        } else {
            let bonus = max.map_or(0, |stat| host.current_stat(defender, stat));
            (bonus + 0x4B).min(0x5F)
        };
        capped = if total.max(-100) < limit { total.max(-100) } else { limit };
    }
    if resist == Some(stat::DAMAGERESIST)
        && host.sanctuary_state().is_some_and(|state| host.unit_state(attacker, state))
        && host.is_undead(defender)
    {
        return 0;
    }
    capped
}

/// Read the six damage rows without dispatching a hit or applying hit-specific bypass flags.
pub(super) fn monster_immunities(host: &impl DefenseHost, observer: UnitId, monster: UnitId) -> u8 {
    let plain = host.is_plain_monster(monster);
    let mut mask = 0;
    for row in &ROWS {
        let bit = match row.field {
            Field::Phys => 0,
            Field::Mag => 1,
            Field::Fire => 2,
            Field::Ltng => 3,
            Field::Cold => 4,
            Field::Pois => 5,
            _ => continue,
        };
        if calculate_resistance(host, observer, monster, plain, row.resist, row.max, row.pierce) >= 100 {
            mask |= 1 << bit;
        }
    }
    mask
}

/// Apply percentage absorption capped at 40, then flat absorption. Credit both to `abs_life`.
fn absorb(host: &impl DefenseHost, defender: UnitId, damage: &mut Damage, value: i32, pct: Option<u32>, flat: Option<u32>) -> i32 {
    let mut value = value;
    if let Some(pct) = pct {
        let percent = host.current_stat(defender, pct).min(0x28);
        if percent > 0 {
            let absorbed = apply_percent(value, percent, 100);
            damage.abs_life = damage.abs_life.wrapping_add(absorbed);
            value = value.wrapping_sub(absorbed);
        }
    }
    if let Some(flat) = flat {
        let mut absorbed = host.current_stat(defender, flat) << 8;
        if absorbed > 0 {
            absorbed = absorbed.min(value);
            damage.abs_life = damage.abs_life.wrapping_add(absorbed);
            value = value.wrapping_sub(absorbed);
        }
    }
    value
}

/// Handle freeze and poison immunity.
fn freeze_and_poison_immunity(host: &impl DefenseHost, defender: UnitId, damage: &mut Damage) {
    if damage.cold_len > 0 || damage.frz_len > 0 {
        if host.stat_unchecked(defender, stat::CANNOTBEFROZEN) != 0 {
            damage.cold_len = 0;
            damage.frz_len = 0;
        } else if host.stat_unchecked(defender, stat::HALFFREEZEDURATION) != 0 {
            damage.cold_len /= 2;
            damage.frz_len /= 2;
        }
    }
    if damage.pois_len > 0 && host.unit_state(defender, STATE_SHRINE_RESIST_POISON) {
        damage.pois_len = 0;
    }
    if damage.burn_len > 0 && host.unit_state(defender, STATE_SHRINE_RESIST_FIRE) {
        damage.burn_len = 0;
    }
}

/// Reduce incoming damage in table order.
pub(crate) fn apply_defensive_reduction(host: &mut impl DefenseHost, attacker: UnitId, defender: UnitId, damage: &mut Damage) {
    let attacker_monster = host.is_plain_monster(attacker);
    let defender_monster = host.is_plain_monster(defender);
    let mut reduction = [
        0,
        host.current_stat(defender, stat::NORMAL_DAMAGE_REDUCTION) << 8,
        host.current_stat(defender, stat::MAGIC_DAMAGE_REDUCTION) << 8,
    ];
    if damage.pierce_pct > 0 {
        for value in reduction.iter_mut().skip(1) {
            if *value > 0 {
                *value = apply_percent(*value, damage.pierce_pct, 0x400);
            }
        }
    }
    let multiplier = host.experience_multiplier(attacker, defender);
    if multiplier != 100 {
        for row in ROWS.iter().filter(|row| row.scaled) {
            let value = row.field.get(damage);
            if value > 0 {
                row.field.set(damage, apply_percent(value, multiplier, 100));
            }
        }
    }
    host.dispatch_unit_events(UNIT_EVENT_DAMAGED, defender, attacker, damage);
    freeze_and_poison_immunity(host, defender, damage);
    // Use the defender's unit type here so hirelings count as monsters.
    let bypass = if host.is_monster(defender) {
        let undead = host.is_undead(defender);
        let demon = host.is_demon(defender);
        (undead && damage.hit_flags & 0x100 != 0)
            || (demon && damage.hit_flags & 0x200 != 0)
            || (!undead && !demon && damage.hit_flags & 0x400 != 0)
    } else {
        damage.hit_flags & 0x400 != 0
    };
    for row in &ROWS {
        if row.monster_only && !attacker_monster {
            break;
        }
        let incoming = row.field.get(damage);
        if incoming <= 0 {
            row.field.set(damage, 0);
            continue;
        }
        let resist = calculate_resistance(&*host, attacker, defender, defender_monster, row.resist, row.max, row.pierce);
        let mut reduced = if bypass { incoming } else { incoming.wrapping_sub(reduction[row.reduction]) };
        let resist = if bypass && resist > 0 { 0 } else { resist };
        if reduced > 0 && resist != 0 {
            let resist = if resist > 99 { 100 } else { resist };
            reduced = apply_percent(reduced, 100 - resist, 100);
        }
        if !bypass {
            reduced = absorb(&*host, defender, damage, reduced, row.absorb_pct, row.absorb_flat);
        }
        row.field.set(damage, reduced);
    }
    let mut total = damage
        .phys
        .wrapping_add(damage.pois)
        .wrapping_add(damage.cold)
        .wrapping_add(damage.mag)
        .wrapping_add(damage.ltng)
        .wrapping_add(damage.fire);
    if attacker_monster {
        total = total.wrapping_add(damage.life_leech);
    }
    damage.dmg_total = total;
    host.dispatch_unit_events(UNIT_EVENT_ABSORB_RESISTED_DAMAGE, defender, attacker, damage);
}
