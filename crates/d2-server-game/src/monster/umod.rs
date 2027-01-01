//! Monster unique modifiers, stat initialization, combat triggers, missiles and special death
//! effects.

use std::io;

use super::*;
use crate::monster::live::StateArgs;

/// Modifier and difficulty record sizes.
const MONUMOD_STRIDE: usize = 0x20;
const DIFFICULTY_STRIDE: usize = 0x58;
/// Champion damage bonus offset.
const CHAMPION_DAMAGE_BONUS: usize = 0x34;
/// Monster corpse explosion damage percentage offset.
const CE_DAMAGE_PERCENT: usize = 0x3C;
/// Modifier constant offset.
const UMOD_CONSTANTS: usize = 0x1C;
/// The MonStats base class whose champion and berserk damage bonus is halved.
const HALVED_DAMAGE_BASE: i32 = 0x76;
/// Monster teleport skill used for healing.
const SKILL_MON_TELEPORT: i32 = 184;
pub(crate) use crate::umod_init::{MONTYPE_GHOSTLY, MONTYPE_POSSESSED, UmodInit, has_init};
/// Schedule modifier event 7 after 75 frames.
const UMOD_EVENT_DELAY: u32 = 0x4B;

/// Stat IDs updated by modifier initialization.
pub(crate) mod ustat {
    pub(crate) const ITEM_ARMOR_PERCENT: u32 = 16;
    pub(crate) const DAMAGEPERCENT: u32 = 25;
    pub(crate) const HITPOINTS: u32 = 6;
    pub(crate) const MAXHP: u32 = 7;
    pub(crate) const LEVEL: u32 = 12;
    pub(crate) const EXPERIENCE: u32 = 13;
    pub(crate) const TOHIT: u32 = 19;
    pub(crate) const MINDAMAGE: u32 = 21;
    pub(crate) const MAXDAMAGE: u32 = 22;
    pub(crate) const SECONDARY_MINDAMAGE: u32 = 23;
    pub(crate) const SECONDARY_MAXDAMAGE: u32 = 24;
    pub(crate) const ARMORCLASS: u32 = 31;
    pub(crate) const DAMAGERESIST: u32 = 36;
    pub(crate) const MAGICRESIST: u32 = 37;
    pub(crate) const FIRERESIST: u32 = 39;
    pub(crate) const LIGHTRESIST: u32 = 41;
    pub(crate) const COLDRESIST: u32 = 43;
    pub(crate) const POISONRESIST: u32 = 45;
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
    pub(crate) const MANADRAINMINDAM: u32 = 62;
    pub(crate) const MANADRAINMAXDAM: u32 = 63;
    pub(crate) const VELOCITYPERCENT: u32 = 67;
    pub(crate) const HPREGEN: u32 = 74;
    pub(crate) const ITEM_TOHIT_PERCENT: u32 = 119;
}

/// The MonUMod `constants` column and the DifficultyLevels `ChampionDamageBonus` per difficulty.
#[derive(Clone, Debug, Default)]
pub(crate) struct UmodRules {
    /// Modifier constants default to zero beyond the table.
    pub(crate) constants: Vec<i32>,
    /// Champion damage bonus by difficulty, absent without a table.
    pub(crate) champion_damage_bonus: Option<[i32; 3]>,
    /// Monster corpse explosion percentage by difficulty, absent without a table.
    pub(crate) ce_damage_percent: Option<[i32; 3]>,
}

/// Highest unique-modifier ID supported by monster init and dispatch tables.
pub(crate) const MAX_UMOD_ID: u8 = 42;

impl UmodRules {
    /// Look up a modifier constant by index.
    pub(crate) fn constant(&self, id: i32) -> i32 {
        usize::try_from(id).ok().and_then(|i| self.constants.get(i)).copied().unwrap_or(0)
    }

    pub(crate) fn is_valid(&self, id: u8) -> bool {
        id >= 1 && id <= MAX_UMOD_ID && (self.constants.is_empty() || usize::from(id) < self.constants.len())
    }
}

/// The installed monumod.bin and difficultylevels.bin columns.
pub(crate) fn load_tables(rules: &mut UmodRules, monumod: &[u8], difficultylevels: &[u8]) -> io::Result<()> {
    let (_, rows) = crate::preset_resources::table_records(monumod, "monumod.bin", MONUMOD_STRIDE)?;
    rules.constants = rows.chunks_exact(MONUMOD_STRIDE).map(|r| i32::from_le_bytes(r[UMOD_CONSTANTS..UMOD_CONSTANTS + 4].try_into().unwrap())).collect();
    let (_, rows) = crate::preset_resources::table_records(difficultylevels, "difficultylevels.bin", DIFFICULTY_STRIDE)?;
    let (mut bonus, mut ce) = ([0; 3], [0; 3]);
    for (d, row) in rows.chunks_exact(DIFFICULTY_STRIDE).take(3).enumerate() {
        bonus[d] = i32::from_le_bytes(row[CHAMPION_DAMAGE_BONUS..CHAMPION_DAMAGE_BONUS + 4].try_into().unwrap());
        ce[d] = i32::from_le_bytes(row[CE_DAMAGE_PERCENT..CE_DAMAGE_PERCENT + 4].try_into().unwrap());
    }
    rules.champion_damage_bonus = Some(bonus);
    rules.ce_damage_percent = Some(ce);
    Ok(())
}

/// Base and current stat values exposed to modifier initialization.
pub(crate) trait UmodStats {
    fn current(&self, id: u32) -> i32;
    fn base(&self, id: u32) -> i32;
    fn put(&mut self, id: u32, value: i32);
    /// Add to the base stat value.
    fn add(&mut self, id: u32, value: i32) {
        let base = self.base(id);
        self.put(id, base.wrapping_add(value));
    }
}

impl UmodStats for std::collections::BTreeMap<u32, i32> {
    fn current(&self, id: u32) -> i32 {
        self.get(&id).copied().unwrap_or(0)
    }
    fn base(&self, id: u32) -> i32 {
        self.get(&id).copied().unwrap_or(0)
    }
    fn put(&mut self, id: u32, value: i32) {
        self.insert(id, value);
    }
}

impl UmodStats for Unit {
    fn current(&self, id: u32) -> i32 {
        self.stat(id)
    }
    fn base(&self, id: u32) -> i32 {
        self.base_stats().get(&id).copied().unwrap_or(0)
    }
    fn put(&mut self, id: u32, value: i32) {
        self.set(id, value);
    }
}

/// What the stat part of an init function reads besides the unit: the game's difficulty and
/// type, the monster's MonStats row, the MonLvl `DM` columns and the tables of [`UmodRules`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct UmodEnv<'a> {
    pub(crate) difficulty: u8,
    /// Whether to use multiplayer scaling.
    pub(crate) multiplayer: bool,
    /// MonStats `Velocity` and `BaseId` of the class.
    pub(crate) velocity: i16,
    pub(crate) base_id: i32,
    pub(crate) damage_regen: i32,
    /// MonLvl `DM[6]` per level from level 0.
    pub(crate) monlvl_dm: &'a [[i32; 6]],
    pub(crate) rules: &'a UmodRules,
    /// Champion status at initialization.
    pub(crate) champion: bool,
}

/// The parts of an init function outside the stat list: the type bits it sets, and the skill,
/// AI and event calls the caller makes on the live unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UmodSideEffects {
    pub(crate) monster_type: u16,
    /// Consume one unit draw for the name seed.
    pub(crate) roll_name_seed: bool,
    /// Apply an enchanted aura.
    pub(crate) aura_enchanted: bool,
    /// Grant level-one teleport, select mode 4 and set AI flag 0x20.
    pub(crate) teleheal: bool,
    /// Schedule modifier event 7 in 75 frames.
    pub(crate) event_timer: bool,
}

/// Scale the full maximum, including equipment. Write the result to base maximum and current
/// life, leaving the equipped bonus attached to the new maximum.
pub(crate) fn increase_monster_hp(stats: &mut impl UmodStats, constant: i32, damage_regen: i32) {
    let base = stats.current(ustat::MAXHP);
    let bonus = if base > 0x10_0000 {
        if base >> 4 < 100 { (i64::from(base) * i64::from(constant) / 100) as i32 } else { (base / 100).wrapping_mul(constant) }
    } else if constant > 0x1_0000 {
        if constant >> 4 < 100 { (i64::from(base) * i64::from(constant) / 100) as i32 } else { (constant / 100).wrapping_mul(base) }
    } else {
        base.wrapping_mul(constant) / 100
    };
    stats.put(ustat::MAXHP, base.wrapping_add(bonus));
    // The max-life callback scales regeneration from whole life before the
    // modifier refills the monster. A leader's bonus then clears regeneration.
    let new = stats.current(ustat::MAXHP);
    if damage_regen != 0 && base > 0 && base != new && stats.current(ustat::HITPOINTS) > 0 {
        stats.put(ustat::HPREGEN, (new >> 8).wrapping_mul(damage_regen) >> 4);
    }
    stats.put(ustat::HITPOINTS, base.wrapping_add(bonus));
}

/// Choose the difficulty-adjusted life multiplier for minions, champions or uniques. Clear
/// regeneration when applying the leader bonus.
fn apply_hp_bonus(env: &UmodEnv, stats: &mut impl UmodStats, apply: bool) {
    let d = i32::from(env.difficulty);
    if d >= 3 {
        return;
    }
    if !apply {
        increase_monster_hp(stats, env.rules.constant(d + 1), env.damage_regen);
        return;
    }
    let index = if env.champion { d + 4 } else { d + 7 };
    increase_monster_hp(stats, env.rules.constant(index), env.damage_regen);
    stats.put(ustat::HPREGEN, 0);
}

/// Add three levels and multiply experience by five regardless of leader status.
fn apply_champion_level_bonus(stats: &mut impl UmodStats) {
    let level = stats.current(ustat::LEVEL);
    stats.put(ustat::LEVEL, level.wrapping_add(3));
    let exp = stats.base(ustat::EXPERIENCE);
    stats.put(ustat::EXPERIENCE, exp.wrapping_mul(5));
}

/// Scale damage and accuracy by the difficulty bonus. Base class 0x76 receives half damage bonus.
fn champion_scaled(env: &UmodEnv, damage: i32, tohit: i32) -> (i32, i32) {
    let Some(bonus) = env.rules.champion_damage_bonus else { return (damage, tohit) };
    let b = bonus[usize::from(env.difficulty.min(2))];
    let mut damage = b.wrapping_mul(damage) / 100;
    let tohit = b.wrapping_mul(tohit) / 100;
    if env.base_id == HALVED_DAMAGE_BASE {
        damage /= 2;
    }
    (damage, tohit)
}

/// Reduce level by one and experience by two fifths before scaling damage and accuracy. Moving
/// champions normally gain 20 percent speed. Modifier 0x24 skips the bonus and 0x25 uses the fast
/// formula.
fn apply_champion_stats(env: &UmodEnv, stats: &mut impl UmodStats, index: u8, apply: bool) {
    if !apply {
        return;
    }
    let level = stats.current(ustat::LEVEL);
    stats.put(ustat::LEVEL, level.wrapping_sub(1));
    let exp = stats.base(ustat::EXPERIENCE) as u32;
    stats.put(ustat::EXPERIENCE, exp.wrapping_add((exp / 5).wrapping_mul(0xFFFF_FFFE)) as i32);
    let (damage, tohit) = champion_scaled(env, env.rules.constant(0xB), env.rules.constant(0xA));
    stats.add(ustat::DAMAGEPERCENT, damage);
    stats.add(ustat::ITEM_TOHIT_PERCENT, tohit);
    let velocity = i32::from(env.velocity);
    if !(velocity > 0 && index != 0x24) {
        return;
    }
    if index == 0x25 {
        stats.add(ustat::VELOCITYPERCENT, (0x800 / velocity - 0x80).clamp(10, 100));
    } else {
        stats.add(ustat::VELOCITYPERCENT, 0x14);
    }
}

/// Extra Strong uses separate damage and accuracy constants for leaders and minions, scaled by
/// the champion bonus.
fn extra_strong(env: &UmodEnv, stats: &mut impl UmodStats, apply: bool) {
    let (damage, tohit) = if apply { (0xF, 0xD) } else { (0xE, 0xC) };
    let (damage, tohit) = champion_scaled(env, env.rules.constant(damage), env.rules.constant(tohit));
    stats.add(ustat::DAMAGEPERCENT, damage);
    stats.add(ustat::ITEM_TOHIT_PERCENT, tohit);
}

/// Clamp the velocity bonus to 10 through 100 percent for leaders and minions alike.
fn extra_fast(env: &UmodEnv, stats: &mut impl UmodStats) {
    let velocity = i32::from(env.velocity);
    if velocity <= 0 {
        return;
    }
    stats.add(ustat::VELOCITYPERCENT, (0x800 / velocity - 0x80).clamp(10, 100));
}

/// Modifier 0x1C doubles armor before checking immunity. Stop adding resistance once two values
/// reach 100. Multi-element bonuses check cold, fire and lightning in order.
fn magic_resist(stats: &mut impl UmodStats, index: u8, apply: bool) {
    if !apply {
        return;
    }
    if index == 0x1C {
        let ac = stats.current(ustat::ARMORCLASS);
        stats.put(ustat::ARMORCLASS, ac.wrapping_mul(2));
    }
    let fire = stats.current(ustat::FIRERESIST);
    let light = stats.current(ustat::LIGHTRESIST);
    let cold = stats.current(ustat::COLDRESIST);
    let poison = stats.current(ustat::POISONRESIST);
    let damage = stats.current(ustat::DAMAGERESIST);
    let magic = stats.current(ustat::MAGICRESIST);
    let mut capped = [fire, light, cold, poison, damage].iter().filter(|&&r| r > 99).count() as i32 + i32::from(magic >= 100);
    if capped >= 2 {
        return;
    }
    match index {
        // Stone Skin (8) and 0x1B: cold, fire, lightning below the limit while fewer than two
        // resists are capped.
        8 | 0x1B => {
            let (add, below) = if index == 8 { (0x28, 100) } else { (0x14, 0x4B) };
            for (id, value) in [(ustat::COLDRESIST, cold), (ustat::FIRERESIST, fire), (ustat::LIGHTRESIST, light)] {
                if capped >= 2 {
                    return;
                }
                if value < below {
                    stats.put(id, value + add);
                    if value + add >= 100 {
                        capped += 1;
                    }
                }
            }
        }
        9 => stats.put(ustat::FIRERESIST, fire + 0x4B),
        0x12 => stats.put(ustat::COLDRESIST, cold + 0x4B),
        0x11 => stats.put(ustat::LIGHTRESIST, light + 0x4B),
        0x17 => stats.put(ustat::POISONRESIST, poison + 0x4B),
        0x19 => stats.put(ustat::MAGICRESIST, magic + 0x14),
        0x1C => stats.put(ustat::DAMAGERESIST, damage + 0x32),
        _ => {}
    }
}

/// The MonLvl `DM[mp * 3 + diff]` of the unit's level clamped to `1..len - 1`, with that level.
fn level_damage(env: &UmodEnv, stats: &impl UmodStats) -> Option<(i32, i32)> {
    let len = env.monlvl_dm.len() as i32;
    let level = stats.current(ustat::LEVEL).max(1).min(len - 1);
    let row = env.monlvl_dm.get(usize::try_from(level).ok()?)?;
    let column = usize::from(env.multiplayer) * 3 + usize::from(env.difficulty.min(2));
    Some((row[column], level))
}

/// Scale level damage by the difficulty-specific elemental bounds. Leader and minion constants
/// use different rows.
fn enchanted_damage(env: &UmodEnv, base: i32, apply: bool) -> (i32, i32) {
    let d = i32::from(env.difficulty.min(2));
    let (min, max) = if apply { (0x1C, 0x1F) } else { (0x10, 0x13) };
    (env.rules.constant(d + min).wrapping_mul(base) / 100, env.rules.constant(d + max).wrapping_mul(base) / 100)
}

/// Apply elemental bounds and cold or poison duration before resistances. Mana burn uses
/// fixed-point units.
fn elemental(env: &UmodEnv, stats: &mut impl UmodStats, index: u8, apply: bool) {
    let Some((base, level)) = level_damage(env, stats) else { return };
    let (min, max) = enchanted_damage(env, base, apply);
    match index {
        9 => {
            stats.add(ustat::FIREMINDAM, min);
            stats.add(ustat::FIREMAXDAM, max);
        }
        17 => {
            stats.add(ustat::LIGHTMINDAM, min);
            stats.add(ustat::LIGHTMAXDAM, max);
        }
        18 => {
            stats.add(ustat::COLDMINDAM, min);
            stats.add(ustat::COLDMAXDAM, max);
            stats.add(ustat::COLDLENGTH, level * 5 + 100);
        }
        23 => {
            stats.add(ustat::POISONMINDAM, min);
            stats.add(ustat::POISONMAXDAM, max);
            stats.add(ustat::POISONLENGTH, (level * 5 + 0x96) * 2);
        }
        25 => {
            stats.add(ustat::MANADRAINMINDAM, min.wrapping_mul(0x100));
            stats.add(ustat::MANADRAINMAXDAM, max.wrapping_mul(0x100));
        }
        _ => return,
    }
    magic_resist(stats, index, apply);
}

/// Ghostly sets physical resistance to 80 and applies champion stats before calculating cold
/// damage at the adjusted level. Cold lasts 150 frames.
fn ghostly(env: &UmodEnv, stats: &mut impl UmodStats, index: u8, apply: bool, effects: &mut UmodSideEffects) {
    if !apply {
        return;
    }
    effects.monster_type |= MONTYPE_GHOSTLY;
    stats.put(ustat::DAMAGERESIST, 0x50);
    apply_champion_stats(env, stats, index, apply);
    let Some((base, _)) = level_damage(env, stats) else { return };
    let d = i32::from(env.difficulty.min(2));
    let max = env.rules.constant(d + 0x19).wrapping_mul(base) / 100;
    stats.add(ustat::COLDMINDAM, env.rules.constant(d + 0x16).wrapping_mul(base) / 100);
    stats.add(ustat::COLDMAXDAM, max);
    stats.add(ustat::COLDLENGTH, 0x96);
}

/// Apply stat changes and return remaining actions in [`UmodSideEffects`].
pub(crate) fn init_stats(env: &UmodEnv, stats: &mut impl UmodStats, umod: u8, apply: bool) -> UmodSideEffects {
    let mut effects = UmodSideEffects::default();
    match umod {
        1 => effects.roll_name_seed = apply,
        2 => apply_hp_bonus(env, stats, apply),
        4 => apply_champion_level_bonus(stats),
        5 => extra_strong(env, stats, apply),
        6 => extra_fast(env, stats),
        8 | 27 | 28 => magic_resist(stats, umod, apply),
        9 | 17 | 18 | 23 | 25 => elemental(env, stats, umod, apply),
        16 => apply_champion_stats(env, stats, umod, apply),
        26 => effects.teleheal = apply,
        30 => effects.aura_enchanted = apply,
        36 => ghostly(env, stats, umod, apply, &mut effects),
        37 => {
            if apply {
                stats.put(ustat::ITEM_ARMOR_PERCENT, -0x46);
                apply_champion_stats(env, stats, umod, apply);
            }
        }
        38 => {
            if apply {
                effects.monster_type |= MONTYPE_POSSESSED;
                increase_monster_hp(stats, 100, env.damage_regen);
                apply_champion_stats(env, stats, umod, apply);
            }
        }
        39 => {
            if apply {
                increase_monster_hp(stats, -75, env.damage_regen);
                let (mut damage, mut tohit) = (300, 300);
                if let Some(bonus) = env.rules.champion_damage_bonus {
                    damage = bonus[usize::from(env.difficulty.min(2))].wrapping_mul(300) / 100;
                    tohit = damage;
                    if env.base_id == HALVED_DAMAGE_BASE {
                        damage /= 2;
                    }
                }
                stats.add(ustat::DAMAGEPERCENT, damage);
                stats.add(ustat::ITEM_TOHIT_PERCENT, tohit);
            }
        }
        41 => effects.event_timer = true,
        _ => {}
    }
    effects
}

impl Ctx<'_> {
    /// The [`UmodEnv`] of a live monster.
    fn umod_env(&self, unit: UnitId) -> (u8, bool, i16, i32, Vec<[i32; 6]>) {
        let rules = self.st.class_rules(unit);
        (rules.difficulty, rules.multiplayer, rules.class.velocity, rules.class.base_id, rules.monlvl.iter().map(|l| l.dm).collect())
    }

    /// Initialize a live modifier. Population may supply a name seed and boss number. Otherwise
    /// use current values and draw a name seed when required.
    pub(crate) fn umod_init(&mut self, unit: UnitId, init: UmodInit, replay: bool) {
        if self.u(unit).kind != UNIT_MONSTER || !has_init(init.umod) {
            return;
        }
        let (difficulty, multiplayer, velocity, base_id, dm) = self.umod_env(unit);
        let default_rules = UmodRules::default();
        let rules = self.st.combat.rules.as_ref().map(|r| r.monskill.umod.clone()).unwrap_or(default_rules);
        let env = UmodEnv {
            difficulty,
            multiplayer,
            velocity,
            base_id,
            damage_regen: self.st.class_rules(unit).class.damage_regen,
            monlvl_dm: &dm,
            rules: &rules,
            champion: self.check_monster_type(unit, summon::montype::CHAMPION),
        };
        let effects = init_stats(&env, self.um(unit), init.umod, init.apply);
        if effects.monster_type != 0 {
            self.set_monster_data_flags(unit, effects.monster_type, true);
        }
        if effects.roll_name_seed && !replay {
            let roll = self.um(unit).seed.draw();
            self.st.combat.monskill.name_seed.insert(unit, roll as u16);
        }
        if effects.aura_enchanted {
            if replay {
                self.st.combat.monskill.name_seed.insert(unit, init.name_seed);
            }
            let boss_no = if replay { init.boss_no } else { self.st.combat.monskill.boss_no.get(&unit).copied().unwrap_or(-1) };
            // Live allocation precedes modifier replay. Resolve the saved endpoint to a
            // slot, since restored GUIDs need not increase with creation order.
            let last = init.aura_last_monster.and_then(|guid| self.find_monster(guid));
            let prior = std::mem::replace(&mut self.st.combat.monskill.population_aura, last.map(|id| (unit, id)));
            self.mon_aura_enchanted(unit, boss_no);
            self.st.combat.monskill.population_aura = prior;
        }
        if effects.teleheal {
            mon_skill::add_skill(self.st, unit, SKILL_MON_TELEPORT, 1);
            self.st.combat.monskill.modes.insert((unit, SKILL_MON_TELEPORT), 4);
            if let Some(ai) = self.um(unit).ai.as_mut() {
                ai.ai.set(0x20);
            }
        }
        if effects.event_timer {
            let frame = self.now() + UMOD_EVENT_DELAY;
            self.set_event_kind(unit, summon::EVENT_UMOD, frame, 0, 0);
        }
    }
}

/// Event that triggers a monster modifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UmodPhase {
    /// Before starting any mode except hit recovery.
    ModeStart,
    /// After the mode's start handler.
    ModeChange,
    /// Timer event 7.
    Event,
    /// When the monster lands an attack.
    AttackHit,
    /// When the monster takes damage.
    Damaged,
    /// After creating a missile, with the missile as the affected unit.
    Missile,
}

/// Damage bounds and duration stats for fire, lightning, magic, cold and poison. A duration of -1
/// means none.
const SPECTRAL_STATS: [(u32, u32, Option<u32>); 5] = [
    (ustat::FIREMINDAM, ustat::FIREMAXDAM, None),
    (ustat::LIGHTMINDAM, ustat::LIGHTMAXDAM, None),
    (ustat::MAGICMINDAM, ustat::MAGICMAXDAM, None),
    (ustat::COLDMINDAM, ustat::COLDMAXDAM, Some(ustat::COLDLENGTH)),
    (ustat::POISONMINDAM, ustat::POISONMAXDAM, Some(ustat::POISONLENGTH)),
];

/// Look up the handler for a modifier and phase. Empty slots return `None`.
pub(crate) const fn handler(umod: u8, phase: UmodPhase) -> Option<&'static str> {
    use UmodPhase::*;
    Some(match (umod, phase) {
        (7, AttackHit) => "MonsterCastAmplifyDamageOnHit",
        (9, ModeChange) => "MonsterOnDeathScheduleDelayed",
        (9, Event) => "MonsterCorpseExplode",
        (10 | 18 | 31 | 32 | 42, ModeChange) => "MonsterScheduleDeathEvent",
        (10, Event) => "MonsterDeathPoisonCloud",
        (14, ModeStart) => "ModifierSetLevelAndAttackRating",
        (15, ModeChange) => "MonsterOnDeathKillOwnerAndMinions",
        (17, ModeChange) => "MonsterLightningEnchantedModeChange",
        (17, Event) => "MonsterCastLightningUniqueBolts",
        (17, Damaged) => "MonsterCastLightningUniqueBoltsIfNotGetHit",
        (18, Event) => "MonsterDeathMissileRing",
        (19, ModeStart) => "ModifierAddBaseDamageBonus",
        (19, Missile) => "MonsterScaleMissileDamageByOwner",
        (20, ModeChange) => "MonsterScheduleEventOnGetHitOrDeath",
        (20, Event) => "MonsterBugLightningDeathBolts",
        (21, Event) => "MonsterHandleMinionDeath",
        (22, ModeChange) => "MonsterDispatchSpecialDeath",
        (23, ModeStart) => "MonsterQueenPoisonCloudDeath",
        (24, AttackHit) => "MonsterStealPotionFromBelt",
        (27, ModeStart) => "ModifierSetRandomElementalDamage",
        (27, Missile) => "ModifierSetRandomElementalForMissile",
        (29, Missile) => "MonsterMissileSplitOnHit",
        (31, Event) => "MonsterCorpseExplodeFixed",
        (32, Event) => "MonsterAoEPhysicalDamage",
        (33, ModeChange) => "MonsterHandleModeTransition",
        (33, Event) => "MonsterSuicideExplosion",
        (34, ModeChange) => "MonsterOnDeathTryScheduleRevive",
        (34, Event) => "MonsterSelfResurrect",
        (35, ModeChange) => "MonsterShatterOnDeath",
        (40, ModeChange) => "MonsterSpawnWormOnDeath",
        (41, Event) => "MonsterModifierTickAlwaysRunAi",
        (42, Event) => "MonsterShadowDeathNova",
        _ => return None,
    })
}

/// Lightning Enchanted checks the monster's hit recovery mode.
const MODE_GET_HIT: u32 = 3;

impl Ctx<'_> {
    /// A nonempty first slot enables dispatch across all nine modifier slots. The unique bit
    /// controls leader effects. Record unsupported handlers and preserve their seed consumption.
    pub(crate) fn umod_dispatch(&mut self, unit: UnitId, phase: UmodPhase) {
        if self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        let Some(list) = self.st.combat.summon.umods.get(&unit).filter(|l| l.first().is_some_and(|&u| u != 0)).cloned() else {
            return;
        };
        let unique = self.check_monster_type(unit, summon::montype::UNIQUE);
        for umod in list {
            let Some(name) = handler(umod, phase) else { continue };
            self.umod_handler(unit, umod, phase, unique, name);
        }
    }

    fn umod_handler(&mut self, unit: UnitId, umod: u8, phase: UmodPhase, unique: bool, name: &'static str) {
        use UmodPhase::*;
        let mode = self.u(unit).mode;
        let death = mode == mode::DEATH;
        match (umod, phase) {
            // Schedule a unique monster's death effect four frames later.
            (9, ModeChange) => {
                if unique && death {
                    let frame = self.now() + 4;
                    self.set_event_kind(unit, summon::EVENT_UMOD, frame, 0, 0);
                }
            }
            // Schedule event 7 four frames after death. Cold Enchanted requires a unique monster.
            (10 | 18 | 31 | 32 | 42, ModeChange) => {
                if (unique || umod != 0x12) && death {
                    let frame = self.now() + 4;
                    self.set_event_kind(unit, summon::EVENT_UMOD, frame, 0, 0);
                }
            }
            // Trigger lightning two frames after a unique enters hit recovery.
            (17, ModeChange) => {
                if unique && mode == MODE_GET_HIT {
                    let frame = self.now() + 2;
                    self.set_event_kind(unit, summon::EVENT_UMOD, frame, 0, 0);
                }
            }
            // Choose one of five elements with a single draw. Add scaled damage to the combat
            // list and extend cold or poison by 40 frames.
            (27, ModeStart) => {
                if unique {
                    let roll = self.um(unit).seed.draw();
                    self.spectral_hit(unit, SPECTRAL_STATS[(roll % 5) as usize]);
                }
            }
            // While alive, reschedule AI and repeat event 7 in 75 frames.
            (41, Event) => {
                if !self.u(unit).dead() {
                    self.reschedule_think(unit);
                    let frame = self.now() + UMOD_EVENT_DELAY;
                    self.set_event_kind(unit, summon::EVENT_UMOD, frame, 0, 0);
                }
            }
            (21, Event) => self.handle_minion_death(unit),
            (7, AttackHit) => {
                if unique {
                    self.cast_amplify_damage_on_hit(unit);
                }
            }
            // Fire a unique monster's lightning burst outside hit recovery.
            (17, Damaged) => {
                if unique && mode != MODE_GET_HIT {
                    self.cast_lightning_unique_bolts(unit);
                }
            }
            (17, Event) => {
                if unique {
                    self.cast_lightning_unique_bolts(unit);
                }
            }
            (9, Event) => self.corpse_explode(unit),
            (31, Event) => self.corpse_explode_fixed(unit),
            (18, Event) => {
                // Use half the monster level, at least one, and missile 0x77's speed for the cold
                // ring.
                if unique {
                    let level = (self.u(unit).stat(ustat::LEVEL) / 2).max(1);
                    let velocity = self.missile_row(0x77).map_or(0, |row| row.vel);
                    self.umod_missile_ring(unit, missile::COLD_UNIQUE, SKILL_ATTACK, level, velocity);
                }
            }
            (10, Event) => {
                // Spawn the poison cloud at the monster's level, at least one.
                let level = self.u(unit).stat(ustat::LEVEL).max(1);
                let at = self.u(unit).pos;
                self.umod_creating_a_missile(unit, missile::CORPSE_POISON_CLOUD, SKILL_ATTACK, level, at);
            }
            (20, ModeChange) => {
                // Schedule the effect on hit recovery or death.
                if mode == MODE_GET_HIT || death {
                    let frame = self.now() + 2;
                    self.set_event_kind(unit, summon::EVENT_UMOD, frame, 0, 0);
                }
            }
            (20, Event) => {
                // Lightning death bolts use the unit's level without a minimum.
                let level = self.u(unit).stat(ustat::LEVEL);
                self.umod_cross_bolts(unit, missile::BUG_LIGHTNING, level);
            }
            (23, ModeStart) => {
                // Modifier 23 emits poison clouds at mode start.
                let level = self.u(unit).stat(ustat::LEVEL);
                self.umod_cross_bolts(unit, missile::QUEEN_POISON_CLOUD, level);
            }
            (14, ModeStart) => self.set_level_and_attack_rating(unit),
            (19, ModeStart) => self.add_base_damage_bonus(unit),
            (15, ModeChange) => {
                if death {
                    self.kill_owner_and_minions(unit);
                }
            }
            (22, ModeChange) => self.dispatch_special_death(unit, death),
            (24, AttackHit) => {
                if unique {
                    self.steal_potion_from_belt(unit);
                }
            }
            (32, Event) => self.aoe_physical_damage(unit),
            (33, ModeChange) => {
                // Hit recovery kills the unit. It and both death modes schedule event 7 four
                // frames later.
                if mode == MODE_GET_HIT {
                    self.umod_kill(unit);
                    let frame = self.now() + 4;
                    self.set_event_kind(unit, summon::EVENT_UMOD, frame, 0, 0);
                } else if death || mode == mode::DEAD {
                    let frame = self.now() + 4;
                    self.set_event_kind(unit, summon::EVENT_UMOD, frame, 0, 0);
                }
            }
            (33, Event) => self.suicide_explosion(unit),
            (34, ModeChange) => {
                if death {
                    self.try_schedule_revive(unit);
                }
            }
            (34, Event) => self.self_resurrect(unit),
            (35, ModeChange) => {
                // Mark the corpse shattered.
                if death {
                    self.set_state(unit, STATE_SHATTER, true);
                }
            }
            (40, ModeChange) => {
                // Spawn a worm of base class 0x227 before hiding the corpse.
                if death {
                    self.spawn_monster_base(unit, CLASS_WORM, mode::NEUTRAL, 1, 0);
                    self.set_state(unit, STATE_CORPSE_NODRAW, true);
                }
            }
            (42, Event) => {
                if unique {
                    self.shadow_death_nova(unit);
                }
            }
            _ => self.unported(unit, name),
        }
    }

    /// Add level-scaled elemental damage to the monster's combat list.
    fn spectral_hit(&mut self, unit: UnitId, (min_id, max_id, length): (u32, u32, Option<u32>)) {
        let (difficulty, multiplayer, velocity, base_id, dm) = self.umod_env(unit);
        let rules = self.st.combat.rules.as_ref().map(|r| r.monskill.umod.clone()).unwrap_or_default();
        let env = UmodEnv {
            difficulty, multiplayer, velocity, base_id, damage_regen: self.st.class_rules(unit).class.damage_regen,
            monlvl_dm: &dm, rules: &rules, champion: false,
        };
        let Some((base, _)) = level_damage(&env, self.u(unit)) else { return };
        let min = rules.constant(0x1C).wrapping_mul(base) / 100;
        let max = rules.constant(0x1F).wrapping_mul(base) / 100;
        let current = length.map(|id| self.u(unit).stat(id));
        let u = self.um(unit);
        *u.combat.entry(min_id).or_default() += min;
        *u.combat.entry(max_id).or_default() += max;
        if let (Some(id), Some(value)) = (length, current) {
            *u.combat.entry(id).or_default() += value + 0x28;
        }
    }
}

/// Missile rows used by modifier effects.
pub(super) mod missile {
    pub(super) const NOVA: usize = 90;
    pub(crate) const MONSTER_CORPSE_EXPLODE: usize = 117;
    pub(super) const CORPSE_POISON_CLOUD: usize = 155;
    pub(super) const COLD_UNIQUE: usize = 194;
    pub(super) const LIGHT_UNIQUE: usize = 195;
    pub(super) const BUG_LIGHTNING: usize = 225;
    pub(super) const QUEEN_POISON_CLOUD: usize = 321;
    pub(super) const SUICIDE_CORPSE_EXPLODE: usize = 426;
    pub(super) const SUICIDE_FIRE_EXPLODE: usize = 427;
    pub(super) const SUICIDE_ICE_EXPLODE: usize = 428;
    pub(super) const MEPHISTO_DEATH_CONTROL: usize = 299;
    pub(super) const RADAMENT_DEATH: usize = 347;
}

/// Attack, Amplify Damage and Shadow Warrior skill IDs.
const SKILL_ATTACK: i32 = 0;
/// Unique charm and standard item codes for the final boss rewards.
const UBER_TORCH: u32 = u32::from_le_bytes(*b"cm2 ");
const UBER_STANDARD: u32 = u32::from_le_bytes(*b"std ");
/// Charged skill stat.
const STAT_ITEM_CHARGED_SKILL: u32 = 0xCC;
/// Equipment codes and body locations for each class.
const MONSTER_EQUIP_TABLE: [(&[u8; 4], u8); 12] = [
    (b"bsd ", 4), (b"tax ", 4), (b"vou ", 4),
    (b"tow ", 5), (b"tax ", 5), (b"rin ", 6),
    (b"fld ", 3), (b"hgl ", 10), (b"fld ", 3),
    (b"hbt ", 9), (b"hbt ", 9), (b"crn ", 1),
];
/// Magic item quality.
const QUALITY_MAGIC: i32 = 4;
/// Worm class spawned on death.
const CLASS_WORM: i32 = 0x227;
/// Self-resurrection skill.
const SKILL_SELF_RESURRECT: i32 = 293;
/// Friendly alignment in the area.
const ALIGN_GOOD: i32 = 1;
const SKILL_AMPLIFY_DAMAGE: i32 = 0x42;
const SKILL_SHADOW_WARRIOR: i32 = 268;
/// Hidden and shattered corpse states.
const STATE_CORPSE_NODRAW: u32 = 104;
const STATE_SHATTER: u32 = 107;
/// Monster type bit set during a lightning burst.
const MONTYPE_LIGHTNING_BURST: u16 = 0x100;
/// Guard bit preventing recursive missile splits.
const MONTYPE_SPLITTING: u16 = 0x80;
/// Shared directional offsets for lightning bolts and poison clouds.
const CROSS_X: [i32; 4] = [0, 1, 0, -1];
const CROSS_Y: [i32; 4] = [-1, 0, 1, 0];
/// Default area target flags and line-of-sight mask.
const AOE_DEFAULT_FLAGS: u32 = 0x583;
const AOE_SIGHT_MASK: u32 = 0x805;
/// Missiles.txt `NoMultiShot` (flag byte 1, bit 4).
const MISSILE_NO_MULTI_SHOT: u32 = 1 << 12;
const MISSILE_NO_UNIQUE_MOD: u32 = 1 << 13;

impl State {
    pub(in crate::monster::live) fn has_lightning_burst(&self, unit: UnitId) -> bool {
        self.combat.summon.mon_type.get(&unit).is_some_and(|flags| flags & MONTYPE_LIGHTNING_BURST != 0)
    }
}

/// Apply the corpse explosion percentage to maximum life, then the difficulty adjustment and 60
/// percent minimum. Preserve integer operation order in all three arithmetic branches.
pub(crate) fn corpse_explode_range(max_hp: i32, ce_percent: i32, difficulty: u8) -> (i32, i32) {
    let mut n = apply_percent(max_hp, ce_percent, 100);
    match difficulty {
        0 => n = n.wrapping_sub(n / 4),
        1 => n = n.wrapping_add(n / -3),
        2 => n /= 8,
        _ => {}
    }
    let min = if n > 0x10_0000 {
        if (n & -16) < 0x640 { (i64::from(n) * 0x3C / 100) as i32 } else { (n / 100).wrapping_mul(0x3C) }
    } else {
        n.wrapping_mul(0x3C) / 100
    };
    (n, min)
}

/// Roll once in [`corpse_explode_range`] and shift by six. Physical and fire damage share the
/// result.
pub(crate) fn corpse_explode_damage(seed: &mut crate::seed::Seed, max_hp: i32, ce_percent: i32, difficulty: u8) -> i32 {
    let (n, min) = corpse_explode_range(max_hp, ce_percent, difficulty);
    let roll = seed.draw_below(n.wrapping_sub(min)) as i32;
    roll.wrapping_add(min) << 6
}

/// Skip the curse if the low two roll bits are zero. Otherwise use one plus a fifth of the
/// monster level, at least one.
pub(crate) fn amplify_on_hit_level(seed: &mut crate::seed::Seed, unit_level: i32) -> Option<i32> {
    if seed.draw() as u8 & 3 < 1 {
        return None;
    }
    Some((unit_level / 5 + 1).max(1))
}

/// Clamp the curse radius to 1 through 40 cells.
pub(crate) fn amplify_range(calc: i32) -> i32 {
    calc.max(1).min(0x28)
}

/// A signed roll modulo 100 below `aip[7]` schedules revival after `1 + aip[0] * 10` frames.
pub(crate) fn revive_delay(seed: &mut crate::seed::Seed, chance: i32, delay: i32) -> Option<i32> {
    if ((seed.draw() % 100) as i32) >= chance {
        return None;
    }
    Some(1i32.wrapping_add(delay.wrapping_mul(10)))
}

/// Roll fixed-point Attack1 damage once. Parameter 1 adds equal fire damage. Values of two or
/// more add equal cold damage and set its duration. Otherwise use physical damage alone.
pub(crate) fn suicide_damage(seed: &mut crate::seed::Seed, a1: (i32, i32), kind: i32) -> (usize, Damage) {
    let (min, max) = a1;
    let value = min.wrapping_add(seed.draw_below(max.wrapping_sub(min)) as i32) << 8;
    let mut damage = Damage { result_flags: 8, phys: value, ..Damage::default() };
    let id = if kind == 1 {
        damage.fire = value;
        missile::SUICIDE_FIRE_EXPLODE
    } else if kind >= 2 {
        damage.cold = value;
        damage.cold_len = kind;
        missile::SUICIDE_ICE_EXPLODE
    } else {
        missile::SUICIDE_CORPSE_EXPLODE
    };
    (id, damage)
}

/// Unit type, class, alignment and undead status for a nearby boss death target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BossKillFound {
    pub(crate) kind: u32,
    pub(crate) class: i32,
    pub(crate) alignment: i32,
    pub(crate) undead: bool,
}

/// In search order, roll delays on the boss seed for hostile monsters except class 0x14D.
/// Optionally require undead. Return each matching index and delay.
pub(crate) fn boss_kill_delays(seed: &mut crate::seed::Seed, min: i32, max: i32, undead_only: bool, found: &[BossKillFound]) -> Vec<(usize, i32)> {
    let mut out = Vec::new();
    for (index, f) in found.iter().enumerate() {
        if f.kind != UNIT_MONSTER {
            continue;
        }
        let eligible = f.alignment == 0 && (!undead_only || f.undead);
        if f.class == 0x14D || !eligible {
            continue;
        }
        out.push((index, (seed.draw_below(max - min) as i32).wrapping_add(min)));
    }
    out
}

/// A signed percentage roll below 30 skips potion theft before target lookup.
pub(crate) fn steal_potion_roll(seed: &mut crate::seed::Seed) -> bool {
    ((seed.draw() % 100) as i32) >= 0x1E
}

/// Roll fire damage from elemental column zero on every difficulty and shift by eight.
pub(crate) fn aoe_physical_damage_roll(seed: &mut crate::seed::Seed, el1: (i32, i32)) -> i32 {
    el1.0.wrapping_add(seed.draw_below(el1.1.wrapping_sub(el1.0)) as i32) << 8
}

impl Ctx<'_> {
    /// Launch from the monster's cell and copy nonzero accuracy to the missile with flag 0x1000.
    pub(super) fn umod_creating_a_missile(&mut self, unit: UnitId, id: usize, skill: i32, level: i32, aim: (i32, i32)) -> Option<u32> {
        let aim = if aim.0 == 0 || aim.1 == 0 { self.target_or_cursor(unit) } else { aim };
        if aim.0 == 0 || aim.1 == 0 {
            return None;
        }
        let tohit = if self.u(unit).kind == UNIT_MONSTER { self.u(unit).stat(ustat::TOHIT) } else { 0 };
        let args = skill_sor::missile_args(id as i32, skill, level, None, aim);
        let guid = self.creating_missile(unit, &args)?;
        if tohit != 0
            && let Some(flight) = self.st.combat.flights.get_mut(&guid)
        {
            flight.tohit = tohit;
        }
        Some(guid)
    }

    /// Emit missiles along all 64 ring directions from the unit.
    fn umod_missile_ring(&mut self, unit: UnitId, id: usize, skill: i32, level: i32, velocity: i32) {
        let at = self.u(unit).pos;
        for k in 0..64 {
            let aim = (at.0 + missile_fns::SPREAD_X[k], at.1 + missile_fns::SPREAD_Y[k]);
            let mut args = skill_sor::missile_args(id as i32, skill, level, Some(at), aim);
            if velocity != 0 {
                args.velocity = Some(velocity << 8);
            }
            self.creating_missile(unit, &args);
        }
    }

    /// Send two missiles in each of four directions. Use indices zero and one for the wandering
    /// paths and retain Attack as the skill.
    fn umod_cross_bolts(&mut self, unit: UnitId, id: usize, level: i32) {
        let at = self.u(unit).pos;
        for k in 0..4 {
            let aim = (at.0 + CROSS_X[k], at.1 + CROSS_Y[k]);
            for i in 0..2 {
                let args = skill_sor::missile_args(id as i32, SKILL_ATTACK, level, Some(at), aim);
                self.creating_missile_with(unit, &args, |ctx, guid| ctx.init_charged_bolt_path(guid, i));
            }
        }
    }

    /// Apply a separate damage copy to each attackable unit with clear sight under mask 0x805.
    /// Exclude the owner and its owner. Use area order as an approximation of room order and
    /// default to flags 0x583.
    pub(super) fn missile_area_damage(&mut self, guid: u32, at: (i32, i32), radius: i32, damage: &Damage, flags: u32) -> bool {
        let flags = if flags == 0 { AOE_DEFAULT_FLAGS } else { flags };
        let Some(mut flight) = self.st.combat.flights.get(&guid).cloned() else { return false };
        let Some(row) = self.missile_row(flight.missile) else { return false };
        let owner = flight.owner;
        if self.st.combat.summon.freed.contains(&owner) {
            return false;
        }
        let owner_owner = self.st.combat.summon.stored_owner.get(&owner).copied();
        let mut any = false;
        for target in self.units_in_range(owner, at, radius, flags, None) {
            if target == owner || Some(target) == owner_owner || !HitHost::can_attack(self, owner, target) {
                continue;
            }
            let to = self.u(target).pos;
            if !self.line_of_sight_in(self.st.map.room_at(to.0, to.1), at, to, AOE_SIGHT_MASK) {
                continue;
            }
            let mut copy = damage.clone();
            self.apply_missile_hit_damage(owner, target, &mut copy, &row, &mut flight);
            any = true;
        }
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed;
        }
        any
    }

    /// Start the monster's death transition.
    fn umod_kill(&mut self, unit: UnitId) {
        let change = crate::monster::ai::ModeChange { mode: mode::DEATH, target: None, x: 0, y: 0, path_type: None };
        self.lifecycle_transition(unit, change, true);
    }

    /// On a successful roll, cast Amplify Damage around the target or cursor within the clamped
    /// aura radius. A missing point cancels the effect.
    fn cast_amplify_damage_on_hit(&mut self, unit: UnitId) {
        let unit_level = self.u(unit).stat(ustat::LEVEL);
        let Some(level) = amplify_on_hit_level(&mut self.um(unit).seed, unit_level) else { return };
        if self.combat_rules().is_none_or(|r| r.skills.len() <= SKILL_AMPLIFY_DAMAGE as usize) {
            return;
        }
        let row = self.skill_row(SKILL_AMPLIFY_DAMAGE);
        let range = amplify_range(self.skill_calc_value(unit, row.aurarangecalc, SKILL_AMPLIFY_DAMAGE, level));
        let at = self.target_or_cursor(unit);
        if at.0 == 0 || at.1 == 0 {
            return;
        }
        for target in self.units_in_range(unit, at, range, 3, None) {
            self.apply_amplify_damage_curse(unit, target, level, &row);
        }
    }

    /// Apply the timed curse and its first stat to an attackable target, then add valid nonzero
    /// aura bonuses.
    fn apply_amplify_damage_curse(&mut self, unit: UnitId, target: UnitId, level: i32, row: &SkillRow) {
        if !HitHost::can_attack(self, unit, target) {
            return;
        }
        let isc = self.summon_rules().map_or(0, |r| r.stat_events.len() as i32);
        if row.aurastat[0] < -1 || row.aurastat[0] >= isc || row.auratargetstate < 0 || !self.st.class_rules(unit).states.valid(row.auratargetstate as u32) {
            return;
        }
        let skill = SKILL_AMPLIFY_DAMAGE;
        let args = StateArgs {
            unit,
            target,
            skill: skill as u32,
            skill_level: level,
            duration_frames: self.skill_calc_value(unit, row.auralencalc, skill, level),
            stat: if row.aurastat[0] < 0 { u32::MAX } else { row.aurastat[0] as u32 },
            skill_calc: self.skill_calc_value(unit, row.aurastatcalc[0], skill, level),
            state: row.auratargetstate as u32,
        };
        let Some(index) = self.state_with_expiry(args) else { return };
        for k in 1..row.aurastat.len() {
            let id = row.aurastat[k];
            if id < 0 || id >= isc {
                continue;
            }
            let value = self.skill_calc_value(unit, row.aurastatcalc[k], skill, level);
            if value != 0 {
                let list = &mut self.um(target).states.lists[index];
                let base = list.base(id as u32);
                list.set_stat(id as u32, base.wrapping_add(value), 0);
            }
        }
        super::item_events::sync_state_item_events(self.st, target, row.aurastat);
    }

    /// Suppress bursts within ten frames of the last one and clear the burst bit. Otherwise store
    /// the frame and fire at half level, at least one.
    fn cast_lightning_unique_bolts(&mut self, unit: UnitId) {
        let now = self.now();
        let last = self.st.combat.summon.lightning_frame.get(&unit).copied().unwrap_or(0);
        if (now as i32).wrapping_sub(last as i32).wrapping_abs() < 10 {
            self.set_monster_data_flags(unit, MONTYPE_LIGHTNING_BURST, false);
            return;
        }
        self.st.combat.summon.lightning_frame.insert(unit, now);
        self.set_monster_data_flags(unit, MONTYPE_LIGHTNING_BURST, true);
        let level = (self.u(unit).stat(ustat::LEVEL) / 2).max(1);
        self.umod_cross_bolts(unit, missile::LIGHT_UNIQUE, level);
    }

    /// Use level-scaled maximum life for one corpse explosion roll. Apply equal fire and physical
    /// damage within a radius of difficulty plus four.
    fn corpse_explode(&mut self, unit: UnitId) {
        let at = self.u(unit).pos;
        let Some(guid) = self.umod_creating_a_missile(unit, missile::MONSTER_CORPSE_EXPLODE, SKILL_ATTACK, 1, at) else { return };
        let rules = self.st.class_rules(unit);
        let (difficulty, multiplayer) = (rules.difficulty, rules.multiplayer);
        let scaled = crate::monster::live::level_scaled(rules, multiplayer, self.u(unit).stat(ustat::LEVEL), 1);
        let Some(percent) = self.st.combat.rules.as_ref().and_then(|r| r.monskill.umod.ce_damage_percent) else { return };
        let value = corpse_explode_damage(&mut self.um(unit).seed, scaled.max_hp, percent[usize::from(difficulty.min(2))], difficulty);
        let damage = Damage { phys: value, fire: value, ..Damage::default() };
        self.missile_area_damage(guid, at, i32::from(difficulty) + 4, &damage, 0x581);
    }

    /// Apply 0x6400 each of physical and fire damage in a six-cell radius with flags 0x583.
    fn corpse_explode_fixed(&mut self, unit: UnitId) {
        let at = self.u(unit).pos;
        let Some(guid) = self.umod_creating_a_missile(unit, missile::MONSTER_CORPSE_EXPLODE, SKILL_ATTACK, 1, at) else { return };
        let damage = Damage { phys: 0x6400, fire: 0x6400, ..Damage::default() };
        self.missile_area_damage(guid, at, 6, &damage, 0x583);
    }

    /// Consume the elemental damage roll even though the monster source has no stored owner and
    /// missile damage cannot apply.
    fn aoe_physical_damage(&mut self, unit: UnitId) {
        let class = &self.st.class_rules(unit).class;
        let el1 = (i32::from(class.el1_min[0]), i32::from(class.el1_max[0]));
        aoe_physical_damage_roll(&mut self.um(unit).seed, el1);
    }

    /// Scale Attack1 damage by level and roll once. The first AI parameter selects the explosion
    /// element and the fourth sets the radius.
    fn suicide_explosion(&mut self, unit: UnitId) {
        let rules = self.st.class_rules(unit);
        let d = usize::from(rules.difficulty.min(2));
        let (kind, radius) = (i32::from(rules.ai.aip[0][d]), i32::from(rules.ai.aip[3][d]));
        let scaled = crate::monster::live::level_scaled(rules, rules.multiplayer, self.u(unit).stat(ustat::LEVEL), 8);
        let (id, damage) = suicide_damage(&mut self.um(unit).seed, scaled.a1, kind);
        let at = self.u(unit).pos;
        let Some(guid) = self.umod_creating_a_missile(unit, id, SKILL_ATTACK, 1, at) else { return };
        self.missile_area_damage(guid, at, radius, &damage, 0x581);
    }

    /// Scale the death nova from the owner's Shadow Warrior level, capped at 15. Use level one
    /// above ten percent life or without a skill.
    fn shadow_death_nova(&mut self, unit: UnitId) {
        let mut level = 1;
        if let Some(owner) = self.ai_owner(unit) {
            let owned = super::skill_level(self.st, self.u(owner), SKILL_SHADOW_WARRIOR);
            if owned > 0 {
                level = owned / 2 + 1;
            }
        }
        level = level.clamp(1, 15);
        let u = self.u(unit);
        let max = u.stat(ustat::MAXHP) >> 8;
        let life = if max == 0 { 0 } else { (u.stat(ustat::HITPOINTS) >> 8).wrapping_mul(100) / max };
        if life > 10 {
            level = 1;
        }
        let velocity = self.missile_row(0x5A).map_or(0, |row| row.vel);
        self.umod_missile_ring(unit, missile::NOVA, SKILL_ATTACK, level, velocity);
    }

    /// Set monster level from the room and accuracy to level plus 50, capped at 90. Classes 0x146
    /// through 0x171 also gain elemental damage.
    fn set_level_and_attack_rating(&mut self, unit: UnitId) {
        let level = match self.unit_level_id(unit) {
            0 => 2,
            id => self.mon_lvl_for_difficulty(id).max(1),
        };
        let tohit = (level + 0x32).min(0x5A);
        let u = self.um(unit);
        u.set(ustat::LEVEL, level);
        u.set(ustat::TOHIT, tohit);
        let class = self.u(unit).class_id;
        if !(0x146..=0x171).contains(&class) {
            return;
        }
        let half = level >> 1;
        let adds: &[(u32, i32)] = match class {
            0x146 => &[(ustat::MINDAMAGE, 0), (ustat::MAXDAMAGE, 0), (ustat::FIREMINDAM, half), (ustat::FIREMAXDAM, level * 3 >> 1)],
            0x147 | 0x148 => &[(ustat::MINDAMAGE, (half + 1).min(level)), (ustat::MAXDAMAGE, level)],
            0x149 => &[(ustat::MINDAMAGE, 0), (ustat::MAXDAMAGE, 0), (ustat::POISONMINDAM, level), (ustat::POISONMAXDAM, level * 2), (ustat::POISONLENGTH, level * 2)],
            0x14A | 0x171 => &[(ustat::MINDAMAGE, 0), (ustat::MAXDAMAGE, 0), (ustat::LIGHTMINDAM, half), (ustat::LIGHTMAXDAM, level * 3 >> 1)],
            _ => &[],
        };
        let adds = adds.to_vec();
        let u = self.um(unit);
        for (id, value) in adds {
            *u.combat.entry(id).or_default() += value;
        }
    }

    /// Use the room level or fall back to the area level. Zero means no level.
    pub(super) fn unit_level_id(&self, unit: UnitId) -> i32 {
        self.unit_live_room(unit).map_or(self.st.combat.level_id, |room| room.level)
    }

    /// Return [`Self::unit_level_id`] unless room flag 0x800000 suppresses the populated level.
    pub(crate) fn unit_populated_level_id(&self, unit: UnitId) -> i32 {
        match self.unit_live_room(unit) {
            Some(room) if !room.populated => 0,
            Some(room) => room.level,
            None => self.st.combat.level_id,
        }
    }

    fn unit_live_room(&self, unit: UnitId) -> Option<&crate::monster::live::ai_view::LiveRoom> {
        let room = self.u(unit).room.or_else(|| {
            let (x, y) = self.u(unit).pos;
            self.st.map.room_at(x, y).map(|r| r as u32)
        });
        room.and_then(|room| self.st.ai.rooms.get(&room))
    }

    /// Read the difficulty's normal or expansion monster level. Invalid levels or difficulties
    /// return one.
    fn mon_lvl_for_difficulty(&self, level: i32) -> i32 {
        let difficulty = usize::from(self.st.rules.difficulty);
        let Some(rules) = self.st.combat.rules.as_ref() else { return 1 };
        let table = &rules.sorc.level_mon_lvl;
        if difficulty > 2 || level <= 0 || level as usize >= table.len() {
            return 1;
        }
        i32::from(table[level as usize][usize::from(self.st.rules.expansion)][difficulty])
    }

    /// Apply population actions in order, preserving the original frame for delayed timers and
    /// the room level for quest callbacks.
    pub(crate) fn population_hooks(&mut self, unit: UnitId, hooks: &[crate::preset_resources::act1_town::moor_border::room_population::PopulationHook]) {
        use crate::preset_resources::act1_town::moor_border::room_population::PopulationHook as H;
        for &hook in hooks {
            match hook {
                H::State(state) => self.set_state(unit, state as u32, true),
                H::AttachAi(ai) => self.attach_ai(unit, ai),
                H::Event(kind, delay) => {
                    let frame = self.now().wrapping_add(delay);
                    self.set_event_kind(unit, kind, frame, 0, 0);
                }
                H::QuestAttach(quest) => {
                    let guid = self.u(unit).guid;
                    self.st.with_quests(|quests, _| quests.attach(guid, quest as u8));
                }
                H::UniqueSpawned => {
                    let u = self.u(unit);
                    let target = crate::quest::Target { guid: u.guid, class: u.class_id, unit_type: 1, room: u.room, x: u.pos.0, y: u.pos.1, ..Default::default() };
                    let level = Some(self.unit_level_id(unit)).filter(|&l| l != 0);
                    self.st.with_quests(|quests, _| crate::quest::hooks::on_unique_monster_spawned(quests, target, level));
                }
                H::NoTreasure => self.st.combat.summon.set_flag(unit, summon::uflag::NOTC, true),
                // Mark base class 0xFA as the Summoner so the first update sends 0x57 once.
                H::Summoner => self.um(unit).send_enchants = true,
                // The quest handlers for classes 0xC9 and 0x14B are empty, leaving base 0xAF
                // unchanged.
                H::A2Q4MonsterCreate(_) => {}
                // Already equipped before the unique modifiers in apply_world_traits.
                H::EquipFromClassTable => {}
            }
        }
    }

    /// Equip four magic items at the current level. Class entries start at 540 with stride three.
    /// Upgrade item codes for Nightmare and Hell.
    pub(super) fn equip_from_class_table(&mut self, unit: UnitId) {
        let class = self.u(unit).class_id;
        let Some(base) = usize::try_from(class - 540).ok().filter(|&b| b < 3) else { return };
        let level = self.u(unit).stat(ustat::LEVEL);
        let difficulty = self.st.rules.difficulty;
        for slot in 0..4 {
            let (code, loc) = MONSTER_EQUIP_TABLE[base + slot * 3];
            let mut code = u32::from_le_bytes(*code);
            if let Some(row) = self.st.loot.as_ref().and_then(|l| l.data.tables.class_from_code(code).and_then(|c| l.data.tables.item(c)).map(|r| (r.uber_code(), r.ultra_code()))) {
                match difficulty {
                    1 => code = row.0,
                    2 => code = row.1,
                    _ => {}
                }
            }
            self.create_and_equip_item(unit, summon::SummonItem { loc, code, item_level: level, quality: QUALITY_MAGIC });
        }
    }

    /// When maximum damage is positive, add secondary damage minus one and floor the totals at
    /// zero, replacing the flag-1 combat damage stats. Class 0x10F applies its bonus on missiles.
    fn add_base_damage_bonus(&mut self, unit: UnitId) {
        let u = self.u(unit);
        let (min, max) = (u.stat(ustat::MINDAMAGE), u.stat(ustat::MAXDAMAGE));
        if max <= 0 || u.class_id == 0x10F {
            return;
        }
        let min = (min + u.stat(ustat::SECONDARY_MINDAMAGE) - 1).max(0);
        let max = (max + u.stat(ustat::SECONDARY_MAXDAMAGE) - 1).max(0);
        let u = self.um(unit);
        u.set_combat(ustat::MINDAMAGE, min);
        u.set_combat(ustat::MAXDAMAGE, max);
    }

    /// Save each next GUID before detaching and killing the owner's minions. Clear the owner's
    /// link and kill it too if it is another monster.
    fn kill_owner_and_minions(&mut self, unit: UnitId) {
        let Some(owner) = self.ai_owner(unit) else { return };
        if self.u(owner).kind == UNIT_MONSTER {
            let list = self.st.combat.summon.minions.get(&owner).cloned().unwrap_or_default();
            for guid in list {
                let Some(minion) = self.find_monster(guid) else { continue };
                self.free_ai_of_minions(minion);
                self.clear_minion_owner(minion);
                if self.u(minion).mode != mode::DEATH {
                    self.umod_kill(minion);
                }
            }
        }
        self.clear_minion_owner(owner);
        if owner != unit && self.u(owner).kind == UNIT_MONSTER {
            self.umod_kill(owner);
        }
    }

    /// Cancel a hostile monster's modifier timers on death before rolling for a delayed revival.
    fn try_schedule_revive(&mut self, unit: UnitId) {
        if crate::monster::ai::AiHost::alignment(self, unit) != 0 {
            return;
        }
        let rules = self.st.class_rules(unit);
        let d = usize::from(rules.difficulty.min(2));
        let (chance, delay) = (i32::from(rules.ai.aip[7][d]), i32::from(rules.ai.aip[0][d]));
        self.remove_kind(unit, summon::EVENT_UMOD);
        let Some(after) = revive_delay(&mut self.um(unit).seed, chance, delay) else { return };
        let frame = (self.now() as i32).wrapping_add(after);
        self.set_event_kind(unit, summon::EVENT_UMOD, frame as u32, 0, 0);
    }

    /// Cancel AI timers and retry if the corpse cell is blocked. Eligible hostile non-unique
    /// corpses can resurrect twice. Restore reward eligibility and resume AI after 51 frames.
    fn self_resurrect(&mut self, unit: UnitId) {
        self.remove_kind(unit, crate::monster::live::EVENT_AI_THINK);
        if !self.mode_zero_death(unit) {
            return;
        }
        if self.has_udead_state(unit) || self.check_monster_type(unit, summon::montype::UNIQUE) {
            return;
        }
        if crate::monster::ai::AiHost::alignment(self, unit) == ALIGN_GOOD {
            return;
        }
        let at = self.u(unit).pos;
        let blocked = {
            let map = &self.st.map;
            map.block_all_type(map.room_at(at.0, at.1), at.0, at.1, 1, 0x3C01)
        };
        if blocked != 0 {
            let rules = self.st.class_rules(unit);
            let delay = i32::from(rules.ai.aip[0][usize::from(rules.difficulty.min(2))]);
            let frame = (self.now() as i32).wrapping_add(1).wrapping_add(delay.wrapping_mul(10));
            self.set_event_kind(unit, summon::EVENT_UMOD, frame as u32, 0, 0);
            return;
        }
        if self.ai_arg0(unit) >= 2 || !self.corpse_consumable(unit, false) {
            return;
        }
        if crate::monster::ai::AiHost::alignment(self, unit) != 0 {
            return;
        }
        self.server_unit_cast_skill(unit, mode::SKILL1, SKILL_SELF_RESURRECT, (0, 0));
        self.st.combat.summon.set_flag(unit, summon::uflag::NOXP, false);
        self.st.combat.summon.set_flag(unit, summon::uflag::NOTC, false);
        let count = self.ai_arg0(unit).wrapping_add(1);
        if let Some(ai) = self.um(unit).ai.as_mut() {
            ai.ai.arg0 = count;
        }
        self.remove_kind(unit, crate::monster::live::EVENT_AI_THINK);
        let frame = self.now() + 0x33;
        self.set_event_kind(unit, crate::monster::live::EVENT_AI_THINK, frame, 0, 0);
    }

    /// Start a monster skill at a point outside the normal decision cycle. If the mode transition
    /// fails, retry AI in ten frames.
    pub(crate) fn server_unit_cast_skill(&mut self, unit: UnitId, anim_mode: u32, skill: i32, at: (i32, i32)) -> bool {
        if anim_mode >= 0x10 {
            return false;
        }
        let Some(mut monster) = self.u(unit).ai.clone() else { return false };
        monster.id = unit;
        monster.mode = self.u(unit).mode;
        monster.seed = self.u(unit).seed.clone();
        monster.flags = self.mon_sync_flag_out(unit, monster.flags);
        if super::mon_skill::has_skill(self.st, unit, skill) {
            self.st.combat.current_skill.insert(unit, skill);
            self.st.combat.monskill.selected.insert(unit);
        }
        monster.flags |= super::mon_skill::SKSRVDOFUNC;
        crate::monster::ai::AiHost::set_step_num(self, unit, 1);
        let change = crate::monster::ai::ModeChange { mode: anim_mode, target: None, x: at.0, y: at.1, path_type: None };
        let ok = crate::monster::ai::AiHost::transition(self, &mut monster, change, false) != 0;
        if !ok {
            crate::monster::ai::plan_next_ai_move(self, &mut monster, 10);
        }
        self.mon_sync_flag_in(unit, monster.flags);
        let u = self.um(unit);
        u.seed = monster.seed.clone();
        if let Some(ai) = u.ai.as_mut() {
            ai.ai = monster.ai;
            ai.flags = monster.flags;
        }
        ok
    }

    /// First AI argument.
    fn ai_arg0(&self, unit: UnitId) -> i32 {
        self.u(unit).ai.as_ref().map_or(0, |ai| ai.ai.arg0)
    }

    /// Dispatch special death effects by boss class.
    fn dispatch_special_death(&mut self, unit: UnitId, death: bool) {
        match self.u(unit).class_id {
            // Andariel's death effect.
            156 if death => self.kill_monsters_around_boss(unit, 0x23, 1, 0x33, false),
            // Izual's death effect.
            256 if death => self.kill_monsters_around_boss(unit, 0x69, 1, 2, false),
            // Blood Raven's death effect.
            267 if death => self.kill_monsters_around_boss(unit, 0x23, 0x19, 0x7D, true),
            // Shenk's death effect.
            479 if death => self.kill_monsters_around_boss(unit, 0x23, 0x19, 0x7D, false),
            // Radament's death effect.
            229 if death => self.radament_death(unit),
            // Mephisto's death missile.
            242 if death => self.mephisto_death_missile(unit),
            // Check the shared reward after any of the three bosses dies.
            704 | 705 | 709 if death => self.uber_tristram_death(unit),
            // These classes have no special death effect.
            _ => {}
        }
    }

    /// Schedule nearby monster deaths using the range of missile 0x15B, then spawn that missile
    /// on Radament.
    fn radament_death(&mut self, unit: UnitId) {
        let range = self.combat_rules().and_then(|rules| rules.missile_base_range(0x15B)).unwrap_or(0);
        let max = if range - 100 >= 100 { range - 100 } else { 100 };
        self.kill_monsters_around_boss(unit, 0x23, 0x28, max, false);
        let at = self.u(unit).pos;
        self.create_missile_at_target(unit, missile::RADAMENT_DEATH as i32, SKILL_ATTACK, 1, at);
    }

    /// Spawn Mephisto's death control missile at his cell for 100 frames. Its target defaults to
    /// the same cell.
    fn mephisto_death_missile(&mut self, unit: UnitId) {
        let at = self.u(unit).pos;
        let mut args = skill_sor::missile_args(missile::MEPHISTO_DEATH_CONTROL as i32, SKILL_ATTACK, 1, Some(at), at);
        args.frames = Some(100);
        self.creating_missile(unit, &args);
    }

    /// Track the three boss deaths independently. After all three, drop a recharged unique charm
    /// and one standard per client.
    fn uber_tristram_death(&mut self, unit: UnitId) {
        let slot = match self.u(unit).class_id {
            0x2C0 => 0,
            0x2C1 => 1,
            _ => 2,
        };
        self.st.combat.summon.uber_deaths[slot] = true;
        if !self.st.combat.summon.uber_deaths.iter().all(|&dead| dead) {
            return;
        }
        if let Some(item) = self.reward_item_to_drop(unit, UBER_TORCH, crate::item::drop::quality::UNIQUE) {
            self.recharge_ground_item(item);
        }
        // Departed players retain their unit but lose the client link. Death keeps it.
        let clients = self.st.units.iter().filter(|u| u.kind == UNIT_PLAYER && u.client.is_some()).count();
        for _ in 0..clients {
            self.reward_item_to_drop(unit, UBER_STANDARD, crate::item::drop::quality::NORMAL);
        }
    }

    /// Drop the requested reward beside the unit at its level, at least one. Return the ground
    /// item index.
    fn reward_item_to_drop(&mut self, unit: UnitId, code: u32, quality: i32) -> Option<usize> {
        let mut loot = self.st.loot.take()?;
        let Some(class) = loot.data.tables.class_from_code(code) else {
            self.st.loot = Some(loot);
            self.unported(unit, "ItemRewardItemToDrop code outside the item tables (halts)");
            return None;
        };
        let rules = self.st.class_rules(unit);
        // Count effective players for NoDrop scaling.
        let players = self.st.effective_drop_players();
        let game = crate::item::ground::DropGame {
            expansion: rules.expansion,
            difficulty: rules.difficulty,
            player_count: players,
            party_in_level: 1,
            closed_non_ladder: self.st.closed_non_ladder(),
        };
        let u = self.u(unit);
        let victim = crate::item::ground::Victim {
            class_id: u.class_id,
            level: u.stat(ustat::LEVEL).max(1),
            pos: u.pos,
            room: u.room,
            monstats_flags: rules.class.flags,
            treasure: rules.class.treasure,
            tc_quest_id: rules.class.tc_quest_id,
            tc_quest_cp: rules.class.tc_quest_cp,
            kind: crate::item::drop::VictimKind::Normal,
            playercount: None,
            object: true,
        };
        let mut seed = self.u(unit).seed.clone();
        let item = loot.spawn_object_drop(&mut self.st.map, &game, &victim, &mut seed, class, quality);
        self.um(unit).seed = seed;
        let frame = self.now();
        for (_, what) in loot.unported.drain(..) {
            self.st.events.push(Event::Unported { frame, unit, what });
        }
        self.st.loot = Some(loot);
        item
    }

    /// Refill each charged skill below its maximum.
    fn recharge_ground_item(&mut self, item: usize) {
        let Some(loot) = self.st.loot.as_mut() else { return };
        let Some(ground) = loot.items.get_mut(item) else { return };
        // Restore the current charge count to the maximum.
        for list in &mut ground.item.mods {
            for (key, value) in &mut list.stats {
                let max = (*value as u32) >> 8;
                if *key >> 16 == STAT_ITEM_CHARGED_SKILL && ((*value & 0xFF) as u32) < max {
                    *value = ((max << 8) | (max & 0xFF)) as i32;
                }
            }
        }
    }

    /// Schedule modifier 21 for nearby hostile monsters except class 0x14D, rolling each delay on
    /// the boss seed. Some effects require undead.
    fn kill_monsters_around_boss(&mut self, unit: UnitId, radius: i32, min: i32, max: i32, undead_only: bool) {
        let Some(room) = self.u(unit).room else { return };
        let (x, y) = self.u(unit).pos;
        // Each eligible monster takes the next delay, so room links decide which
        // attacks can finish before the delayed deaths.
        let mut units = crate::monster::live::ai_view::monster_candidates(self.st, room, x, y, radius);
        units.retain(|&other| {
            let (tx, ty) = self.u(other).pos;
            let dx = i64::from(tx) - i64::from(x);
            let dy = i64::from(ty) - i64::from(y);
            !self.st.combat.summon.freed.contains(&other)
                && dx * dx + dy * dy <= i64::from(radius).pow(2)
                && self.check_target_flags(unit, other, AOE_DEFAULT_FLAGS)
        });
        let found: Vec<BossKillFound> = units
            .iter()
            .map(|&other| {
                let class = &self.st.class_rules(other).class;
                let undead = class.flag(crate::monster::tables::flag::L_UNDEAD) || class.flag(crate::monster::tables::flag::H_UNDEAD);
                let alignment = crate::monster::ai::AiHost::alignment(self, other);
                BossKillFound { kind: UNIT_MONSTER, class: self.u(other).class_id, alignment, undead }
            })
            .collect();
        let now = self.now() as i32;
        for (index, delay) in boss_kill_delays(&mut self.um(unit).seed, min, max, undead_only, &found) {
            let other = units[index];
            self.set_event_kind(other, summon::EVENT_UMOD, now.wrapping_add(delay) as u32, 0, 0);
            self.init_umods(other, 0x15, false);
        }
    }

    /// On a successful theft roll, copy the player's first belt item to the ground and consume
    /// it. Send the owner 0x9C with this frame's direct packets.
    fn steal_potion_from_belt(&mut self, unit: UnitId) {
        if !steal_potion_roll(&mut self.um(unit).seed) {
            return;
        }
        let Some(target) = self.u(unit).target else { return };
        if self.u(target).kind != UNIT_PLAYER {
            return;
        }
        let (Some(client), pos, room) = (self.u(target).client, self.u(target).pos, self.u(target).room) else { return };
        let frame = self.st.frame;
        let Some(loot) = self.st.loot.as_mut() else { return };
        let Some(stolen) = loot.steal_potion_from_belt(&mut self.st.map, client, pos, room, frame) else { return };
        self.st.combat.direct.extend(stolen.packets.into_iter().map(|p| (client, p)));
    }

    /// Run the monster owner's missile modifiers on the newly created missile using the owner's
    /// unique bit.
    pub(super) fn umod_dispatch_missile(&mut self, owner: UnitId, guid: u32) {
        if self.u(owner).kind != UNIT_MONSTER {
            return;
        }
        let Some(list) = self.st.combat.summon.umods.get(&owner).filter(|l| l.first().is_some_and(|&u| u != 0)).cloned() else {
            return;
        };
        let unique = self.check_monster_type(owner, summon::montype::UNIQUE);
        for umod in list {
            if handler(umod, UmodPhase::Missile).is_none() {
                continue;
            }
            match umod {
                19 => self.scale_missile_damage_by_owner(guid),
                27 if unique => self.random_elemental_for_missile(owner, guid),
                29 if unique => self.missile_split_on_hit(guid),
                _ => {}
            }
        }
    }

    /// For class 0x10F missiles with positive maximum damage, add secondary damage minus one in
    /// fixed point and floor both bounds at zero.
    fn scale_missile_damage_by_owner(&mut self, guid: u32) {
        let Some(flight) = self.st.combat.flights.get(&guid) else { return };
        let owner = flight.owner;
        let (min, max) = (flight.stat(ustat::MINDAMAGE), flight.stat(ustat::MAXDAMAGE));
        if max <= 0 || self.u(owner).class_id != 0x10F {
            return;
        }
        let o = self.u(owner);
        let min = (min - 0x100 + o.stat(ustat::SECONDARY_MINDAMAGE).wrapping_mul(0x100)).max(0);
        let max = (max - 0x100 + o.stat(ustat::SECONDARY_MAXDAMAGE).wrapping_mul(0x100)).max(0);
        if let Some(flight) = self.st.combat.flights.get_mut(&guid) {
            flight.stats.insert(ustat::MINDAMAGE, min);
            flight.stats.insert(ustat::MAXDAMAGE, max);
        }
    }

    /// Spectral Hit rolls the element even when NoUniqueMod protects the missile's
    /// damage and duration. The subsequent damage roll uses the same seed.
    fn random_elemental_for_missile(&mut self, owner: UnitId, guid: u32) {
        let (difficulty, multiplayer, velocity, base_id, dm) = self.umod_env(owner);
        let damage_regen = self.st.class_rules(owner).class.damage_regen;
        let Some(flight) = self.st.combat.flights.get_mut(&guid) else { return };
        let (min_id, max_id, length) = SPECTRAL_STATS[(flight.seed.draw() % 5) as usize];
        let Some(combat) = self.st.combat.rules.as_ref() else { return };
        let Some(row) = combat.missiles.get(flight.missile) else { return };
        if row.flags & MISSILE_NO_UNIQUE_MOD != 0 {
            return;
        }
        let rules = &combat.monskill.umod;
        let env = UmodEnv { difficulty, multiplayer, velocity, base_id, damage_regen, monlvl_dm: &dm, rules, champion: false };
        let Some((base, _)) = level_damage(&env, &FlightStats(&flight.stats)) else { return };
        flight.stats.insert(min_id, rules.constant(0x1C).wrapping_mul(base) / 100);
        flight.stats.insert(max_id, rules.constant(0x1F).wrapping_mul(base) / 100);
        if let Some(id) = length {
            let current = flight.stats.get(&id).copied().unwrap_or(0);
            flight.stats.insert(id, current + 0x28);
        }
    }

    /// Skip missiles marked `NoMultiShot`. Hold bit 0x80 while launching two copies to prevent
    /// recursion. Aim one cell to either side of the target except for missiles 0x3F through
    /// 0x42, which aim directly at it.
    fn missile_split_on_hit(&mut self, guid: u32) {
        let Some(flight) = self.st.combat.flights.get(&guid) else { return };
        let (owner, id, skill, level, sp1) = (flight.owner, flight.missile, flight.skill, flight.level, flight.sp1);
        let Some(row) = self.missile_row(id) else { return };
        if row.flags & MISSILE_NO_MULTI_SHOT != 0 || self.check_monster_type(owner, MONTYPE_SPLITTING) {
            return;
        }
        let target = match self.u(owner).target {
            Some(t) => self.u(t).pos,
            None => sp1,
        };
        let from = self.u(owner).pos;
        let (mut sx, mut sy) = ((from.0 - target.0).signum(), (from.1 - target.1).signum());
        if (0x3F..=0x42).contains(&id) {
            (sx, sy) = (0, 0);
        }
        self.set_monster_data_flags(owner, MONTYPE_SPLITTING, true);
        self.umod_creating_a_missile(owner, id, skill, level, (target.0 - sy, target.1 + sx));
        self.umod_creating_a_missile(owner, id, skill, level, (target.0 + sy, target.1 - sx));
        self.set_monster_data_flags(owner, MONTYPE_SPLITTING, false);
    }
}

/// Missile stat list exposed as [`UmodStats`].
struct FlightStats<'a>(&'a BTreeMap<u32, i32>);

impl UmodStats for FlightStats<'_> {
    fn current(&self, id: u32) -> i32 {
        self.0.get(&id).copied().unwrap_or(0)
    }
    fn base(&self, id: u32) -> i32 {
        self.current(id)
    }
    fn put(&mut self, _id: u32, _value: i32) {}
}
