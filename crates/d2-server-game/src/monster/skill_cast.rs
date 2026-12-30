//! Player skill casting, passive stats, missile formulas, combat effects and ammunition handling.

use super::skills::{self, CalcHost, SkillCalc, SkillUnit};
use crate::item::{skill_select, skill_use};
use crate::monster::hit::StateArgs;
use crate::monster::live::EVENT_REMOVE_STATE;
use super::aura::{AreaSource, MODIFIERLIST_LEVEL, MODIFIERLIST_SKILL};
use crate::monster::states::{Expire, StatList};
use super::*;

/// Elemental damage codes used by skills.
mod etype {
    pub(crate) const FIRE: i32 = 1;
    pub(crate) const LIGHTNING: i32 = 2;
    pub(crate) const MAGIC: i32 = 3;
    pub(crate) const COLD: i32 = 4;
    pub(crate) const POISON: i32 = 5;
    pub(crate) const LIFE: i32 = 6;
    pub(crate) const MANA: i32 = 7;
    pub(crate) const STAMINA: i32 = 8;
    pub(crate) const STUN: i32 = 9;
    pub(crate) const RANDOM: i32 = 10;
    pub(crate) const BURNING: i32 = 11;
    pub(crate) const FREEZE: i32 = 12;
}

/// Depleted ammunition or throwable item and its replacement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Reload {
    pub(crate) frame: u32,
    pub(crate) unit: UnitId,
    pub(crate) removed: u32,
    /// Reload from a stored item of the same type and class.
    pub(crate) equipped: Option<u32>,
    /// Weapon re-equipped after throwing from inventory.
    pub(crate) reequipped: Option<u32>,
}

/// Missile creation parameters.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MissileArgs {
    pub(crate) id: usize,
    /// Skill and level recorded on the missile.
    pub(crate) skill: i32,
    pub(crate) level: i32,
    /// Spawn at the owner's or parent missile's cell.
    pub(crate) origin: Option<(i32, i32)>,
    /// The target point (flag 0x20 or the owner's target).
    pub(crate) aim: (i32, i32),
    /// Flag 0x800 overrides the activation frame.
    pub(crate) activate: Option<i32>,
    /// Flag 0x10000: missile flag 2 (hit flag 0x80).
    pub(crate) flag2: bool,
    /// Ammunition left after this shot (the launch event).
    pub(crate) quantity: i32,
    /// Flag 4 supplies velocity, shifted by eight unless flag 0x10 is set.
    pub(crate) velocity: Option<i32>,
    /// Flag 0x8000 overrides the range in frames.
    pub(crate) frames: Option<i32>,
    /// Flag 8 supplies the sub-loop multiplier.
    pub(crate) sub_loop: Option<i32>,
}

/// Skill formula callbacks for a unit in the area.
pub(super) struct UnitView<'s> {
    st: &'s mut State,
    unit: UnitId,
}

impl<'s> UnitView<'s> {
    pub(super) fn new(st: &'s mut State, unit: UnitId) -> Self {
        Self { st, unit }
    }
}

impl SkillUnit for UnitView<'_> {
    fn stat(&self, id: u32) -> i32 {
        self.st.units[self.unit as usize].stat(id)
    }
    fn base_stat(&self, id: u32) -> i32 {
        self.st.units[self.unit as usize].base_stats().get(&id).copied().unwrap_or(0)
    }
    fn base_level(&self, skill: i32) -> Option<i32> {
        own_skill_base(self.st, &self.st.units[self.unit as usize], skill)
    }
    fn total_level(&self, skill: i32) -> i32 {
        // A formula looks up the unit's own skill even during a charged cast.
        own_skill_level(self.st, &self.st.units[self.unit as usize], skill).unwrap_or(0)
    }
    fn seed(&mut self) -> &mut Seed {
        &mut self.st.units[self.unit as usize].seed
    }
    fn attack_rate(&self) -> i32 {
        // Combine to-hit, five times dexterity above seven and the class bonus.
        let u = &self.st.units[self.unit as usize];
        u.stat(stat::TOHIT) + 5 * (u.stat(stat::DEXTERITY) - 7) + u.stat(1000)
    }
    fn is_player(&self) -> bool {
        self.st.units[self.unit as usize].kind == UNIT_PLAYER
    }
    fn extra_passive_calc(&self, skill: i32, slot: usize) -> Option<i32> {
        let rows = &self.st.combat.rules.as_ref()?.summon.native_passives;
        rows.get(skill as usize)?.get(slot).map(|&(_, calc)| calc)
    }
    fn missile_special_param(&mut self, missile_id: i32, param_id: u8, level: i32) -> i32 {
        let Some(rules) = self.st.combat.rules.as_ref() else { return 0 };
        let Some(&row) = usize::try_from(missile_id).ok().and_then(|i| rules.missiles.get(i)) else { return 0 };
        let code = rules.miss_code.clone();
        let (rows, skill_code) = (rules.skills.clone(), rules.skill_code.clone());
        let unit = self.unit;
        let mut seed = self.st.units[unit as usize].seed.clone();
        let mut view = UnitView { st: self.st, unit };
        let mut calc = SkillCalc::new(&rows, &skill_code, &mut view);
        let mut skill_eval = |skill, code| calc.missile_skill_param(row.skill, level, skill, code);
        let value = missile_special_param_with(&code, &row, param_id, level, Some(&mut seed), Some(&mut skill_eval));
        self.st.units[unit as usize].seed = seed;
        value
    }
}

/// Runs `f` with a [`SkillCalc`] over the unit; returns the value and the callback codes not
/// modelled.
fn with_calc<R>(st: &mut State, unit: UnitId, f: impl FnOnce(&mut SkillCalc<'_, UnitView<'_>>) -> R) -> (R, Vec<&'static str>) {
    let (rows, code) = st.combat.rules.as_ref().map_or_else(Default::default, |r| (r.skills.clone(), r.skill_code.clone()));
    let mut view = UnitView { st, unit };
    let mut calc = SkillCalc::new(&rows, &code, &mut view);
    let value = f(&mut calc);
    let unported = std::mem::take(&mut calc.unported);
    (value, unported)
}

/// Enable owned passive states and refresh their stats after skill changes. Return unsupported
/// formula callback codes.
pub(crate) fn apply_passive_skills(st: &mut State, unit: UnitId) -> Vec<&'static str> {
    let mut unported = Vec::new();
    for skill_id in passive_skills(st, unit) {
        update_passive_skill_stats(st, unit, skill_id, &mut unported);
    }
    unported
}

/// Refresh owned passives whose states are active.
pub(crate) fn update_all_passive_skills(st: &mut State, unit: UnitId) -> Vec<&'static str> {
    let mut unported = Vec::new();
    for skill_id in passive_skills(st, unit) {
        let state = st.combat.rules.as_ref().map_or(0, |r| r.skills[skill_id as usize].passivestate);
        if st.units[unit as usize].states.get(state as u32) {
            update_passive_skill_stats(st, unit, skill_id, &mut unported);
        }
    }
    unported
}

/// A learned skill and one or more equipment bonuses share a single passive.
fn passive_skills(st: &State, unit: UnitId) -> Vec<i32> {
    let Some(rules) = st.combat.rules.as_ref() else { return Vec::new() };
    let learned = st.combat.skill_levels.get(&unit).into_iter().flat_map(|m| m.keys().copied());
    let mut passives: Vec<_> = learned
        .chain(skill_select::granted_skills(st, unit))
        .filter(|&id| rules.skills.get(id as usize).is_some_and(|r| r.passivestate > 0))
        .collect();
    passives.sort_unstable();
    passives.dedup();
    passives
}

/// The passive state follows ownership. Zero level or an active competing aura
/// removes only the list. Otherwise reuse an unchanged level or recalculate valid passive stats
/// on the item-type layer and mark them for the next update.
pub(crate) fn update_passive_skill_stats(st: &mut State, unit: UnitId, skill_id: i32, unported: &mut Vec<&'static str>) {
    let Some(rules) = st.combat.rules.as_ref() else { return };
    let Some(&row) = rules.skills.get(skill_id as usize) else { return };
    if row.passivestate <= 0 || !st.rules.states.valid(row.passivestate as u32) {
        return;
    }
    let state = row.passivestate as u32;
    let owned = own_skill_level(st, &st.units[unit as usize], skill_id);
    st.units[unit as usize].states.set(&st.rules.states, state, owned.is_some());
    let suppressed = row.aurastate > 0 && st.units[unit as usize].states.get(row.aurastate as u32);
    let level = if suppressed { 0 } else { owned.unwrap_or(0) };
    let index = st.units[unit as usize].states.by_state(state);
    if level == 0 {
        if let Some(index) = index {
            let list = st.units[unit as usize].states.lists.remove(index);
            item_events::sync_state_item_events(st, unit, list.stat_ids());
        }
        return;
    }
    let index = match index {
        Some(index) => index,
        None => {
            let u = &mut st.units[unit as usize];
            let mut list = StatList::new(0, 0, u.kind, u.guid);
            list.state = state;
            // An aura can detach the bonus while ownership keeps the passive state active.
            list.expire = Expire::NoCallback;
            u.states.attach(list);
            u.states.lists.len() - 1
        }
    };
    if st.units[unit as usize].states.lists[index].base(MODIFIERLIST_LEVEL) == level {
        return;
    }
    let item_stats = st.rules.states.stats.len();
    for (&id, &code) in row.passivestat.iter().zip(&row.passivecalc) {
        if id < 0 || id as usize >= item_stats {
            break;
        }
        let (value, missing) = with_calc(st, unit, |c| c.calc(code, skill_id, level));
        unported.extend(missing);
        let item_type = if row.passiveitype > 0 { row.passiveitype as u16 } else { 0 };
        st.units[unit as usize].states.lists[index].set_stat(id as u32, value, item_type);
    }
    let list = &mut st.units[unit as usize].states.lists[index];
    list.set_stat(MODIFIERLIST_SKILL, skill_id, 0);
    list.set_stat(MODIFIERLIST_LEVEL, level, 0);
    let rules = &st.rules.states;
    st.units[unit as usize].states.toggle_gfx(rules, state);
    item_events::sync_state_item_events(st, unit, row.passivestat);
}

/// Missile formula inputs include row parameters, damage codes 0x13 through 0x1B, range rolls and
/// owner skill parameters.
struct MissileCalcHost<'r, 'c, 's, 'f, 'd> {
    code: &'c [u8],
    row: &'r MissileRow,
    level: i32,
    frame: i32,
    depth: u8,
    seed: Option<&'s mut Seed>,
    skill_eval: Option<&'f mut (dyn FnMut(i32, u8) -> i32 + 'd)>,
}

impl MissileCalcHost<'_, '_, '_, '_, '_> {
    fn eval_nested(&mut self, offset: u32) -> i32 {
        if self.depth >= 8 {
            return 0;
        }
        let Some(blob) = self.code.get(offset as usize..).filter(|b| !b.is_empty()) else { return 0 };
        let mut child = MissileCalcHost {
            code: self.code,
            row: self.row,
            level: self.level,
            frame: self.frame,
            depth: self.depth + 1,
            seed: self.seed.as_deref_mut(),
            skill_eval: self.skill_eval.as_deref_mut(),
        };
        skills::evaluate(blob, &mut child)
    }

    fn apply_sym(&mut self, raw: i32, calc: i32) -> i32 {
        let mut value = raw;
        if calc != -1 {
            let pct = self.eval_nested(calc as u32);
            if pct != 0 {
                value = value.wrapping_add(apply_percent(value, pct, 100));
            }
        }
        value.wrapping_shl(self.row.hit_shift as u32 & 31)
    }

    fn min_damage(&mut self) -> i32 {
        let (min, _) = self.row.physical_raw(self.level);
        self.apply_sym(min, self.row.dmg_sym_per_calc)
    }

    fn max_damage(&mut self) -> i32 {
        let (_, max) = self.row.physical_raw(self.level);
        self.apply_sym(max, self.row.dmg_sym_per_calc)
    }

    fn min_elem_damage(&mut self) -> i32 {
        let (min, _, _) = self.row.elemental_raw(self.level);
        self.apply_sym(min, self.row.e_dmg_sym_per_calc)
    }

    fn max_elem_damage(&mut self) -> i32 {
        let (_, max, _) = self.row.elemental_raw(self.level);
        self.apply_sym(max, self.row.e_dmg_sym_per_calc)
    }
}

impl CalcHost for MissileCalcHost<'_, '_, '_, '_, '_> {
    fn param(&mut self, code: u8) -> i32 {
        let row = self.row;
        let level = self.level;
        let linear = |a: i32, b: i32| a.wrapping_add((level - 1).wrapping_mul(b));
        let diminished = |a: i32, b: i32| skills::diminishing(level, a, b);
        let (p, c, h, ch, d) = (row.param, row.clt_param, [row.hit_par1, row.hit_par2, row.hit_par3], row.c_hit_par, row.d_param);
        match code {
            0..=4 => p[usize::from(code)],
            5..=9 => c[usize::from(code - 5)],
            0xA..=0xC => h[usize::from(code - 0xA)],
            0xD..=0xF => ch[usize::from(code - 0xD)],
            0x10 | 0x11 => d[usize::from(code - 0x10)],
            0x12 => level,
            0x13 => self.min_elem_damage() >> 8,
            0x14 => self.max_elem_damage() >> 8,
            0x15 => row.elemental_length(level),
            0x16 => self.min_elem_damage(),
            0x17 => self.max_elem_damage(),
            0x18 => self.min_damage() >> 8,
            0x19 => self.max_damage() >> 8,
            0x1A => self.min_damage(),
            0x1B => self.max_damage(),
            0x1C => match row.range_calc {
                Some(offset) => self.eval_nested(offset),
                None => row.lev_range.wrapping_mul(level).wrapping_add(row.range),
            },
            0x1D => linear(p[0], p[1]),
            0x1E => diminished(p[0], p[1]),
            0x1F => linear(p[2], p[3]),
            0x20 => diminished(p[2], p[3]),
            0x21 => linear(c[0], c[1]),
            0x22 => diminished(c[0], c[1]),
            0x23 => linear(c[2], c[3]),
            0x24 => diminished(c[2], c[3]),
            0x25 => linear(h[0], h[1]),
            0x26 => diminished(h[0], h[1]),
            0x27 => linear(ch[0], ch[1]),
            0x28 => diminished(ch[0], ch[1]),
            0x29 => linear(d[0], d[1]),
            0x2A => diminished(d[0], d[1]),
            0x2B if row.native => self.eval_nested(row.clt_calc1),
            0x2C if row.native => self.eval_nested(row.srv_calc1),
            0x2D => row.radius_calc.map_or(0, |offset| self.eval_nested(offset).clamp(0, 0x7fff)),
            0x2E if row.native => self.frame,
            _ => 0,
        }
    }
    fn method(&mut self, index: usize, a: i32, b: i32, _c: i32) -> i32 {
        match index {
            0 => a.min(b),
            1 => a.max(b),
            // Draw a random value within the requested range.
            2 => {
                if a >= b {
                    a
                } else if let Some(seed) = self.seed.as_deref_mut() {
                    (seed.draw_below(b.wrapping_sub(a).wrapping_add(1)) as i32).wrapping_add(a)
                } else {
                    a
                }
            }
            // Evaluate a skill parameter for the missile.
            3 => match self.skill_eval.as_deref_mut() {
                Some(eval) => eval(a, b as u8),
                None => 0,
            },
            _ => 0,
        }
    }
    fn arg_count(&self, index: usize) -> Option<u8> {
        (index < 4).then_some(2)
    }
}

/// Evaluate a missile parameter using its owner, row and level.
pub(crate) fn missile_special_param_with<'d>(
    code: &[u8],
    row: &MissileRow,
    param_id: u8,
    level: i32,
    seed: Option<&mut Seed>,
    skill_eval: Option<&mut (dyn FnMut(i32, u8) -> i32 + 'd)>,
) -> i32 {
    let mut host = MissileCalcHost { code, row, level, frame: 0, depth: 0, seed, skill_eval };
    host.param(param_id)
}

/// Evaluate a missile formula with optional randomness and owner skill lookup.
pub(crate) fn missile_calc_with<'d>(
    code: &[u8],
    offset: u32,
    row: &MissileRow,
    level: i32,
    seed: Option<&mut Seed>,
    skill_eval: Option<&mut (dyn FnMut(i32, u8) -> i32 + 'd)>,
) -> i32 {
    let Some(blob) = code.get(offset as usize..).filter(|b| !b.is_empty()) else { return 0 };
    let mut host = MissileCalcHost { code, row, level, frame: 0, depth: 0, seed, skill_eval };
    skills::evaluate(blob, &mut host)
}

impl CombatRules {
    /// AI and quest timers request the base range without a caster or skill level.
    pub(crate) fn missile_base_range(&self, id: usize) -> Option<i32> {
        let row = self.missiles.get(id)?;
        Some(row.range_calc.map_or(row.range, |offset| missile_calc_with(&self.miss_code, offset, row, 0, None, None)))
    }
}

/// Formula offsets outside the code return zero.
pub(crate) fn missile_calc(code: &[u8], offset: u32, row: &MissileRow, level: i32, _unported: &mut Vec<&'static str>) -> i32 {
    missile_calc_with(code, offset, row, level, None, None)
}

/// Physical damage bounds including `DmgSymPerCalc`.
pub(crate) fn missile_physical_damage<'d>(
    code: &[u8],
    row: &MissileRow,
    level: i32,
    mut seed: Option<&mut Seed>,
    mut skill_eval: Option<&mut (dyn FnMut(i32, u8) -> i32 + 'd)>,
) -> (i32, i32) {
    let (mut lo, mut hi) = row.physical_raw(level);
    if row.dmg_sym_per_calc != -1 {
        let pct_lo = missile_calc_with(code, row.dmg_sym_per_calc as u32, row, level, seed.as_deref_mut(), skill_eval.as_deref_mut());
        if pct_lo != 0 {
            lo = lo.wrapping_add(apply_percent(lo, pct_lo, 100));
        }
        let pct_hi = missile_calc_with(code, row.dmg_sym_per_calc as u32, row, level, seed, skill_eval);
        if pct_hi != 0 {
            hi = hi.wrapping_add(apply_percent(hi, pct_hi, 100));
        }
    }
    let shift = row.hit_shift as u32 & 31;
    (lo.wrapping_shl(shift), hi.wrapping_shl(shift))
}

/// Elemental damage bounds and duration including `EDmgSymPerCalc`.
pub(crate) fn missile_elemental_damage<'d>(
    code: &[u8],
    row: &MissileRow,
    level: i32,
    mut seed: Option<&mut Seed>,
    mut skill_eval: Option<&mut (dyn FnMut(i32, u8) -> i32 + 'd)>,
) -> (i32, i32, i32) {
    let (mut lo, mut hi, len) = row.elemental_raw(level);
    if row.e_dmg_sym_per_calc != -1 {
        let pct_lo = missile_calc_with(code, row.e_dmg_sym_per_calc as u32, row, level, seed.as_deref_mut(), skill_eval.as_deref_mut());
        if pct_lo != 0 {
            lo = lo.wrapping_add(apply_percent(lo, pct_lo, 100));
        }
        let pct_hi = missile_calc_with(code, row.e_dmg_sym_per_calc as u32, row, level, seed, skill_eval);
        if pct_hi != 0 {
            hi = hi.wrapping_add(apply_percent(hi, pct_hi, 100));
        }
    }
    let shift = row.hit_shift as u32 & 31;
    (lo.wrapping_shl(shift), hi.wrapping_shl(shift), len)
}

/// Normalize the aim direction for missile spread.
pub(crate) fn normalize_direction_min(dx: &mut i32, dy: &mut i32) {
    let mut len = *dy * *dy + *dx * *dx;
    if len < 4 {
        *dx *= 4;
        *dy <<= 2;
        len = *dy * *dy + *dx * *dx;
    }
    if len >= 0x10 {
        return;
    }
    *dx *= 2;
    *dy <<= 1;
}

/// Compute the perpendicular step across the aim line.
pub(crate) fn normalize_direction_perp(dx: &mut i32, dy: &mut i32) {
    let mut ny = *dy;
    let mut neg = -*dx;
    let mut len = neg * neg + ny * ny;
    while len > 3 {
        ny /= 2;
        neg /= 2;
        len = neg * neg + ny * ny;
    }
    *dx = ny;
    *dy = neg;
}

/// Add event damage. Random elements consume the unit's seed.
pub(crate) fn append_damage(damage: &mut Damage, seed: &mut Seed, mut kind: i32, value: i32, mut duration: i32) {
    if kind == etype::RANDOM {
        kind = [1, 2, 4, 5][(seed.draw() & 3) as usize];
        if duration <= 0 {
            duration = 0x32;
        }
    }
    match kind {
        etype::FIRE => {
            damage.fire += value;
            damage.hit_class = 0x20;
        }
        etype::LIGHTNING => {
            damage.ltng += value;
            damage.hit_class = 0x40;
        }
        etype::MAGIC => damage.mag += value,
        etype::COLD => {
            damage.cold += value;
            damage.cold_len = duration;
            damage.hit_class = 0x30;
        }
        etype::POISON => {
            damage.pois += value;
            damage.pois_len = duration;
            damage.hit_class = 0x50;
        }
        etype::LIFE => damage.life_leech += value,
        etype::MANA => damage.mana_leech += value,
        etype::STAMINA => damage.stam_leech += value,
        etype::STUN => {
            damage.stun_len += value + duration;
            damage.hit_class = 0x60;
        }
        etype::BURNING => {
            damage.burn += value;
            damage.burn_len = duration;
        }
        etype::FREEZE => {
            damage.cold += value;
            damage.frz_len = duration;
            damage.hit_class = 0x30;
        }
        _ => damage.phys += value,
    }
}

/// Apply bonuses and clear damage fields according to missile element.
fn clear_damage_struct(damage: &mut Damage, kind: i32) {
    damage.hit_flags &= !0x700;
    damage.phys = 0;
    damage.fire = 0;
    damage.ltng = 0;
    damage.mag = 0;
    damage.cold = 0;
    damage.pois = 0;
    damage.life_leech = 0;
    damage.mana_leech = 0;
    damage.stam_leech = 0;
    damage.stun_len = 0;
    damage.burn = 0;
    match kind {
        etype::POISON => {
            damage.cold_len = 0;
            damage.frz_len = 0;
            damage.burn_len = 0;
        }
        etype::BURNING => {
            damage.cold_len = 0;
            damage.pois_len = 0;
            damage.frz_len = 0;
        }
        etype::COLD | etype::FREEZE => {
            damage.pois_len = 0;
            damage.burn_len = 0;
        }
        _ => {
            damage.cold_len = 0;
            damage.frz_len = 0;
            damage.pois_len = 0;
            damage.burn_len = 0;
        }
    }
}

pub(super) fn add_elemental_bonus(damage: &mut Damage, kind: i32, bonus: i32) {
    match kind {
        0 => damage.phys += bonus,
        etype::FIRE => damage.fire += bonus,
        etype::LIGHTNING => damage.ltng += bonus,
        etype::MAGIC => damage.mag += bonus,
        etype::COLD => damage.cold += bonus,
        etype::POISON => damage.pois += bonus,
        etype::LIFE => damage.life_leech += bonus,
        etype::MANA => damage.mana_leech += bonus,
        etype::STAMINA => damage.stam_leech += bonus,
        etype::STUN => damage.stun_len += bonus,
        etype::BURNING => damage.burn += bonus,
        etype::FREEZE => damage.cold = bonus,
        _ => {}
    }
}

impl Ctx<'_> {
    /// Evaluate a missile formula with the owner's skill context and optional random seed.
    pub(super) fn eval_missile_calc(&mut self, owner: UnitId, seed: Option<&mut Seed>, offset: u32, row: &MissileRow, level: i32) -> i32 {
        self.eval_missile_frame_calc(owner, seed, offset, row, level, 0)
    }

    pub(super) fn eval_missile_frame_calc(&mut self, owner: UnitId, seed: Option<&mut Seed>, offset: u32, row: &MissileRow, level: i32, frame: i32) -> i32 {
        let code = self.combat_rules().map(|r| r.miss_code.clone()).unwrap_or_default();
        let (rows, skill_code) =
            self.combat_rules().map_or_else(Default::default, |r| (r.skills.clone(), r.skill_code.clone()));
        let mut view = UnitView { st: self.st, unit: owner };
        let mut calc = SkillCalc::new(&rows, &skill_code, &mut view);
        let mut skill_eval = |skill, code| calc.missile_skill_param(row.skill, level, skill, code);
        let mut host = MissileCalcHost { code: &code, row, level, frame, depth: 0, seed, skill_eval: Some(&mut skill_eval) };
        let value = code.get(offset as usize..).filter(|b| !b.is_empty()).map_or(0, |blob| skills::evaluate(blob, &mut host));
        let unported = std::mem::take(&mut calc.unported);
        for what in unported {
            self.unported(owner, what);
        }
        value
    }

    /// Runs `f` with a [`SkillCalc`] over the unit, then logs the callback codes not modelled.
    pub(super) fn skill_calc<R>(&mut self, unit: UnitId, f: impl FnOnce(&mut SkillCalc<'_, UnitView<'_>>) -> R) -> R {
        let (value, unported) = with_calc(self.st, unit, f);
        for what in unported {
            self.unported(unit, what);
        }
        value
    }

    /// Evaluate a skill formula at the given level.
    pub(super) fn skill_calc_value(&mut self, unit: UnitId, offset: i32, skill: i32, level: i32) -> i32 {
        self.skill_calc(unit, |c| c.calc(offset, skill, level))
    }

    /// Skill formula inputs at the missile's level.
    pub(super) fn skill_damage(&mut self, unit: UnitId, skill: i32, level: i32) -> SkillDamage {
        let row = self.skill_row(skill);
        self.skill_calc(unit, |c| SkillDamage {
            src: row.src_dam,
            min: c.calc_min_damage(skill, level),
            max: c.calc_max_damage(skill, level),
            etype: row.etype,
            emin: c.server_min_damage(skill, level, true),
            emax: c.server_max_damage(skill, level, true),
            elen: c.elemental_length(skill, level),
        })
    }

    /// Carried weapons already contribute their signed speed through the player's stat lists.
    /// Standalone combat arms have only the weapon profile for this contribution.
    pub(super) fn raw_skill_attack_rate(&mut self, player: UnitId, skill_id: i32, standalone_wsm: i32) -> i32 {
        use crate::item::stats::{WeaponStats, can_dual_wield, dual_wield_rate_adjustment, update_weapon_stats};

        let adjustment = if item_bridge::carried_client(self.st, player).is_none() {
            standalone_wsm.wrapping_neg()
        } else if can_dual_wield(self.u(player).class_id) {
            let selected = self.weapon_guid_for_skill(player, Some(skill_id), 0);
            update_weapon_stats(self.st, player, WeaponStats::Damage { selected, reset: false });
            match (self.gear_of(player), self.u(player).weapon_graph.as_deref()) {
                (Some(gear), Some(graph)) => dual_wield_rate_adjustment(gear.tables, gear.items, graph),
                _ => 0,
            }
        } else {
            0
        };
        self.u(player).stat(stat::ATTACKRATE).wrapping_add(adjustment)
    }

    pub(super) fn skill_attack_rate(&mut self, player: UnitId, skill_id: i32, arms: &Arms) -> i32 {
        let rate = self.raw_skill_attack_rate(player, skill_id, arms.weapon.as_ref().map_or(0, |w| w.profile.wsm));
        rate.wrapping_add(anim::diminished(0, self.u(player).stat(anim::DIMINISHED_STATS[0].0)))
    }

    /// Start the selected left skill using its animation and weapon record. Failure returns the
    /// player to neutral. Attacks and throws use attack rate, casts use diminished cast speed and
    /// eligible sequences subtract 30 from attack rate.
    pub(super) fn start_skill(&mut self, player: UnitId, target: Option<UnitId>, skill_id: i32, arms: &Arms) {
        self.start_skill_hand(player, target, true, skill_id, arms);
    }

    pub(super) fn start_skill_hand(&mut self, player: UnitId, target: Option<UnitId>, left: bool, skill_id: i32, arms: &Arms) {
        // Remove temporary stat lists and finish any skill path on mode change.
        self.barb_idle(player);
        let row = self.skill_row(skill_id);
        let class = self.u(player).class;
        // A gfxtype 2 disguise animates as its gfxclass.
        let look = self.transform_player_class(player).unwrap_or(class);
        let other = self.u(player).stat(stat::OTHER_ANIMRATE).clamp(0xF, 0xAF);
        let attack_rate = row.use_attack_rate();
        let native_impale = self.st.rules.native_d2r && row.native && row.srvstfunc == 7;
        // An Assassin's native Left Hand Swing uses Skill4 instead of the row's Skill3.
        let mode = if class == 6 && skill_id == skill::LEFT_HAND_SWING { 16 } else { row.anim };
        let (new_mode, anim_state, bonus) = match mode {
            // Werewolf and Werebear use the form's monster animation record.
            7 | 8 | 11..=16 => {
                let (fallback, bonus) = match mode {
                    7 => (arms.attack.clone(), anim::player_frame_bonus(look, arms.weapon_anim_class)),
                    8 => (self.player_a2_record(look, arms.weapon_anim_class, &arms.attack), anim::player_frame_bonus(look, arms.weapon_anim_class)),
                    11 => (arms.throw.clone(), 0),
                    12 => (arms.kick.clone(), 0),
                    13 => (arms.skill1.clone(), 0),
                    14 => (arms.skill2.clone(), 0),
                    15 => (self.player_s3_record(look, arms.weapon_anim_class), 0),
                    16 => (self.player_s4_record(look, arms.weapon_anim_class), 0),
                    _ => unreachable!(),
                };
                let record = self.skill_mode_record(player, mode as usize, fallback);
                // Attack, Throw and Kick always use attack rate. Skill1..4 defer to the skill.
                let speed = if mode <= 12 || attack_rate {
                    anim::player_attack_speed(&record, self.skill_attack_rate(player, skill_id, arms))
                } else {
                    record.speed * other / 100
                };
                (mode as u32, AnimState::init(record, speed), bonus)
            }
            10 => {
                let record = self.skill_mode_record(player, 10, arms.cast.clone());
                let fcr = anim::diminished(2, self.u(player).stat(anim::DIMINISHED_STATS[2].0));
                let speed = (record.speed as u32).wrapping_mul((100 + fcr).min(0xAF) as u32) / 100;
                (pmode::CAST, AnimState::init(record, (speed as i32).clamp(0, 0x7FFF)), 0)
            }
            18 if self.st.rules.native_d2r && skill_warlock_weapon::sequence(skill_id, &row) => {
                let level = skill_level(self.st, self.u(player), skill_id);
                self.ensure_sequence_rate(player, skill_id, level, &row);
                let rate = self.skill_attack_rate(player, skill_id, arms);
                let timing = skill_warlock_weapon::sequence_timing(skill_id, arms.weapon_anim_class);
                let speed = anim::player_attack_speed(&arms.attack, rate);
                (pmode::SEQUENCE, AnimState::init(timing, speed), 0)
            }
            18 => {
                let Some(table) = crate::monster::sequences::player_table(row.seqnum, arms.weapon_anim_class) else {
                    self.unported(player, "player sequence table supports only Jab and Impale");
                    return;
                };
                let record = arms.sequence.clone();
                let speed = if row.seqtrans == 10 {
                    // Sequences that transition to Cast use cast rate.
                    let fcr = anim::diminished(2, self.u(player).stat(anim::DIMINISHED_STATS[2].0));
                    ((record.speed as u32).wrapping_mul((100 + fcr).min(0xAF) as u32) / 100).min(0x7FFF) as i32
                } else if attack_rate {
                    if self.native_double_swing(&row) {
                        let level = skill_level(self.st, self.u(player), skill_id);
                        self.ensure_sequence_rate(player, skill_id, level, &row);
                    } else if native_impale {
                        // Plan both sequence timers at the boosted rate from frame zero.
                        let level = skill_level(self.st, self.u(player), skill_id);
                        self.sequence_rate(player, skill_id, level, row.param[8]);
                    }
                    anim::player_attack_speed(&record, self.skill_attack_rate(player, skill_id, arms).wrapping_sub(0x1E))
                } else {
                    record.speed * other / 100
                };
                (pmode::SEQUENCE, AnimState::init_sequence(record, table, speed), 0)
            }
            _ => {
                self.unported(player, "skill anim mode outside Attack1, Attack2, Cast, Throw and Sequence");
                return;
            }
        };
        // Transformed modes use the form's speed without a frame bonus.
        let (anim_state, bonus) = self.form_skill_anim(player, skill_id, new_mode, anim_state, bonus);
        let frame = self.now();
        // A cast can interrupt knockback while its path still tracks the attacker.
        // Replace the tracked unit without changing the saved point.
        let paladin_melee = self.classic_paladin_melee(skill_id);
        if paladin_melee {
            let tracked = target.and_then(|id| self.u(id).path_target_ref());
            let caster = self.um(player);
            caster.combat_queue.clear();
            if let Some(path) = caster.path.dynamic.as_mut() {
                path.set_target(tracked);
            }
        } else if (self.classic_arrow_cast(player, &row)
            || !self.st.rules.native_d2r && matches!(row.srvdofunc, 9 | 69 | 70 | 72 | 74 | 75 | 114 | 115 | 119))
            && let Some(id) = target
            && let Some(tracked) = self.u(id).path_target_ref()
            && let Some(path) = self.um(player).path.dynamic.as_mut()
        {
            path.set_target(Some(tracked));
        }
        // A strike can replace a knockback path whose tracked unit is still the attacker.
        if self.classic_javelin_strike(player, skill_id)
            || (!self.st.rules.native_d2r && matches!(row.srvdofunc, 10 | 12 | 13))
            || native_impale
            || self.native_double_swing(&row)
        {
            let tracked = target.and_then(|id| self.u(id).path_target_ref());
            if let Some(path) = self.um(player).path.dynamic.as_mut() {
                path.set_target(tracked);
            }
        }
        let u = self.um(player);
        u.mode = new_mode;
        u.target = target;
        u.anim = anim_state;
        u.do_update = true;
        self.init_form_attack_frame(player, skill_id);
        // The casting hand identifies the item supplying a charged skill.
        let owner = item_charges::hand_owner(self.st, player, left, skill_id);
        self.st.combat.current_skill.insert(player, skill_id);
        if owner == crate::item::skill_select::OWN {
            self.st.combat.current_owner.remove(&player);
        } else {
            self.st.combat.current_owner.insert(player, (skill_id, owner));
        }
        self.st.combat.ranged.insert(player);
        self.st.combat.do_done.remove(&player);
        self.st.combat.seq_data.remove(&player);
        self.st.combat.skill_params.remove(&player);
        self.st.combat.cast_to_owner.remove(&player);
        self.log(Event::Mode { frame, unit: player, mode: new_mode });
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        self.setup_anim_events(player, bonus);
        // A registered corpse starts the cast, then loses its target before
        // Unsummon checks ownership. Failed startup returns the caster to idle.
        if !self.st.rules.native_d2r && skill_id == skill::UNSUMMON && let Some(target) = target {
            self.filter_skill_target(player, target, false);
        }
        if target.is_some() && (paladin_melee || self.classic_charge_attack(skill_id))
            && (self.get_target_ex(player).is_none() || !self.validate_skill_target(player, skill_id))
        {
            self.set_idle_mode(player);
            return;
        }
        if !self.cancel_town_skill(player, skill_id) && !self.srv_start_skill(player, skill_id) {
            self.set_idle_mode(player);
        }
    }

    /// `{CLASS}A2{wclass}`, else the Attack1 record.
    fn player_a2_record(&self, class: i32, wclass: u32, attack: &AnimRecord) -> AnimRecord {
        self.st.combat.player_anim.as_ref()
            .and_then(|anim| {
                let token = anim.0.roster.tokens().get(usize::try_from(class).ok()?)?;
                let wclass = WEAPON_CLASSES.get(wclass as usize)?;
                anim.0.record(&format!("{token}A2{wclass}")).filter(|record| record.frames > 0).cloned()
            })
            .unwrap_or_else(|| attack.clone())
    }

    /// The Amazon's single arrows use the attack animation and a primary missile.
    fn classic_arrow_cast(&self, player: UnitId, row: &SkillRow) -> bool {
        !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER
            && row.charclass == 0 && row.anim == 7 && row.srvmissile[0] >= 0
    }

    /// Even a caster-centered effect can require a clear line from the aim
    /// point back to the caster. Reversing the ray can visit different cells.
    fn skill_aim_is_clear(&self, unit: UnitId, sight: u8) -> bool {
        if sight == 0 {
            return true;
        }
        let aim = self.target_or_cursor(unit);
        if aim.0 == 0 || aim.1 == 0 {
            return true;
        }
        let mask = match sight {
            1 => 0x004,
            2 => 0x1C09,
            3 => 0x180,
            4 => 0x804,
            5 => 0x805,
            _ => return false,
        };
        let caster = self.u(unit);
        let (x, y) = caster.pos;
        let room = self.st.map.room_at_near(caster.room.map(|r| r as usize), x, y);
        self.line_of_sight_in(room, aim, caster.pos, mask)
    }

    /// Only players require a mana check. Item-charged skills require a positive charge count
    /// instead of mana; other skills check cast mana at the clamped skill level.
    pub(super) fn check_mana_for_cast(&self, player: UnitId, skill_id: i32, row: &SkillRow, level: i32) -> bool {
        if self.u(player).kind != UNIT_PLAYER {
            return true;
        }
        match item_charges::current_item_owner(self.st, player, skill_id) {
            Some(owner) => item_charges::charged_node(self.st, player, skill_id, owner).is_some_and(|n| n.charges > 0),
            None => self.meets_cast_mana_requirement(player, row, skills::mana_cost(row, level.max(1))),
        }
    }

    /// Check mana before starting the skill. Charge mana after a successful
    /// start handler unless `usemanaondo` defers payment. This path does not check skill delay.
    pub(super) fn srv_start_skill(&mut self, player: UnitId, skill_id: i32) -> bool {
        let row = self.skill_row(skill_id);
        if row.native && skill_pet::handles(skill_id) {
            if skill_id == skill_pet::HEALTH_LINK {
                return self.start_health_link(player, &row);
            }
            if !self.u(player).target.is_some_and(|target| self.pet_attack_ready(player, target, skill_id)) {
                return false;
            }
            if skill_id == skill_pet::CLEAVE {
                // Monster sequences initialize playback before the skill starts.
                let level = skill_level(self.st, self.u(player), skill_id);
                self.ensure_sequence_rate(player, skill_id, level, &row);
                self.update_monster_playback(player);
            }
            return skill_id != skill_pet::FRENZY || self.bar_start(player, skill_id, skill_level(self.st, self.u(player), skill_id));
        }
        let mut level = skill_level(self.st, self.u(player), skill_id);
        if d2_mod::has_global_hooks() {
            let (caster_guid, caster_kind, caster_pos) = {
                let u = self.u(player);
                (u.guid, u.kind as u8, u.pos)
            };
            let mut payload = crate::mod_hooks::ServerSkillCastPayload {
                caster_guid,
                caster_kind,
                skill_id,
                skill_level: level,
                caster_x: caster_pos.0,
                caster_y: caster_pos.1,
            };
            if let Some(report) = crate::mod_hooks::dispatch_skill_cast(&mut payload) {
                if report.cancelled {
                    return false;
                }
                level = payload.skill_level.max(1);
            }
        }
        if !self.check_mana_for_cast(player, skill_id, &row, level) {
            return false;
        }
        if !self.skill_aim_is_clear(player, row.line_of_sight) {
            return false;
        }
        if self.st.rules.native_d2r && (373..=skill_bind::BIND).contains(&skill_id) {
            let ok = if skill_id == skill_bind::BIND {
                self.bind_start(player, level, &row)
            } else {
                self.demon_start(player, skill_id, &row)
            };
            if ok && row.srvstfunc != 0 && !row.use_mana_on_do() {
                self.calculate_mana_use(player, skill_id, level);
            }
            return ok;
        }
        if row.srvstfunc == 0 {
            // A null start function succeeds without the start cost (the do function pays).
            return true;
        }
        let ok = match row.srvstfunc {
            68 if self.st.rules.native_d2r && skill_warlock_weapon::sequence(skill_id, &row) => {
                let ok = self.warlock_weapon_start(player, skill_id, &row);
                if ok {
                    self.ensure_sequence_rate(player, skill_id, level, &row);
                }
                ok
            }
            2 => self.kick_start(player, skill_id),
            3 => self.unsummon_start(player),
            4 => self.check_throwable_ammo(player),
            65 => self.throw_start(player),
            5 => self.u(player).target.is_some(),
            6 => self.power_strike(player, skill_id, level),
            7 => self.impale(player, skill_id, level),
            8 => self.strafe_start(player, skill_id, level),
            9 => self.fend_start(player, skill_id, level),
            10 => self.lightning_strike_start(player, skill_id, level),
            11..=14 => self.sorc_start(player, skill_id, level),
            29 | 31 | 35 | 36 | 37 => self.pal_start(player, skill_id, level),
            56..=58 => self.druid_start(player, skill_id, level),
            32..=34 | 38..=41 | 67 => self.bar_start(player, skill_id, level),
            68 if self.native_double_swing(&row) => self.bar_start(player, skill_id, level),
            22..=28 => self.ass_start(player, skill_id, level),
            15..=21 => self.nec_start(player, skill_id, level),
            42..=55 | 59..=64 => self.mon_start(player, skill_id, level),
            1 if self.u(player).kind == UNIT_MONSTER || skill_id == skill::LEFT_HAND_SWING => self.mon_st_attack(player, level),
            _ => {
                self.unported(player, "skill start function outside the ported Amazon set");
                true
            }
        };
        if ok && !row.use_mana_on_do() {
            self.calculate_mana_use(player, skill_id, level);
        }
        ok
    }

    /// Item charges take precedence over both mana and life payments.
    pub(super) fn calculate_mana_use(&mut self, player: UnitId, skill_id: i32, level: i32) {
        if self.u(player).kind != UNIT_PLAYER {
            return;
        }
        if let Some(owner) = item_charges::current_item_owner(self.st, player, skill_id) {
            self.use_charged_skill_charge(player, skill_id, owner);
            return;
        }
        let row = self.skill_row(skill_id);
        if row.mana == 0 && row.lvlmana == 0 {
            return;
        }
        let cost = skills::mana_cost(&row, level.max(1)).max(i32::from(row.minmana) * 256);
        self.deduct_mana_cost(player, cost);
    }

    /// Bows and crossbows can use either arm's stackable or throwable ammunition. Other weapons
    /// supply their own quantity. Run weapon upkeep on failure.
    pub(super) fn check_throwable_ammo(&mut self, player: UnitId) -> bool {
        if self.u(player).kind != UNIT_PLAYER {
            return true;
        }
        let active_guid = self.active_weapon_guid(player);
        let Some(arms) = self.st.combat.arms.get(&player) else { return false };
        let Some(active) = [arms.weapon.as_ref(), arms.other.as_ref()].into_iter().flatten().find(|w| Some(w.guid) == active_guid) else {
            return false;
        };
        let any = active.profile.is_a(ITYPE_BOW) || active.profile.is_a(ITYPE_CROSSBOW);
        let mut found = None;
        for item in [arms.weapon.as_ref(), arms.other.as_ref()].into_iter().flatten() {
            if !(any || item.guid == active.guid) {
                continue;
            }
            if item.profile.stackable || item.profile.throwable || item.stat(cstat::ITEM_THROWABLE) != 0 {
                found = Some(!item.profile.stackable || item.stat(cstat::QUANTITY) > 0);
                break;
            }
        }
        if found == Some(true) {
            return true;
        }
        self.weapon_upkeep(player);
        false
    }

    /// Power Strike applies damage at startup. A hit includes the damage bonus, elemental
    /// conversion and event damage.
    fn power_strike(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let Some(target) = self.u(player).target else { return false };
        let row = self.skill_row(skill_id);
        let mut damage = Damage::default();
        let expansion = i32::from(self.st.rules.expansion);
        damage.result_flags = hit::calculate_hit_check(self, player, target, 0, 0, expansion);
        if damage.result_flags & 1 != 0 {
            self.skill_hit_bonus(player, &mut damage, skill_id, level, &row);
        }
        self.calculate_and_apply_damage(player, target, &mut damage, row.src_dam as u8);
        true
    }

    /// Power Strike and Jab share the damage bonus, conversion and event damage roll on the unit
    /// seed.
    pub(super) fn skill_hit_bonus(&mut self, player: UnitId, damage: &mut Damage, skill_id: i32, level: i32, row: &SkillRow) {
        damage.en_dmg_pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
        if row.etype > 0 {
            damage.conv_pct = self.skill_calc_value(player, row.calc[3], skill_id, level);
            if damage.conv_pct > 0 {
                damage.conv = row.etype as u8;
            }
        }
        let (len, min, max) = self.skill_calc(player, |c| {
            (c.elemental_length(skill_id, level), c.server_min_damage(skill_id, level, true), c.server_max_damage(skill_id, level, true))
        });
        let seed = &mut self.um(player).seed;
        let value = seed.draw_below(max - min) as i32 + min;
        append_damage(damage, seed, row.etype, value, len);
    }

    /// Jab checks accuracy, applies the strike bonus and resolves queued damage using `SrcDam` or
    /// 0x80.
    fn jab(&mut self, unit: UnitId, skill_id: i32, level: i32) {
        let Some(target) = self.u(unit).target else { return };
        let row = self.skill_row(skill_id);
        let tohit = self.skill_calc(unit, |c| c.calc_to_hit(skill_id, level));
        if self.u(unit).kind == UNIT_MONSTER {
            // Each thrust uses Skill1 combat stats while the sequence keeps playing.
            self.recalculate_combat_stats(unit, mode::SKILL1);
        }
        let mut damage = Damage::default();
        let expansion = i32::from(self.st.rules.expansion);
        damage.result_flags = hit::calculate_hit_check(self, unit, target, tohit, 0, expansion);
        if damage.result_flags & 1 != 0 {
            self.skill_hit_bonus(unit, &mut damage, skill_id, level, &row);
        }
        let src = if row.src_dam == 0 { 0x80 } else { row.src_dam as u8 };
        self.calculate_and_apply_damage(unit, target, &mut damage, src);
        self.process_combat_queue_entry(unit, target);
    }

    // Fend uses its own stored victim and can seek a replacement.
    fn classic_javelin_strike(&self, player: UnitId, skill_id: i32) -> bool {
        if self.st.rules.native_d2r || self.u(player).kind != UNIT_PLAYER {
            return false;
        }
        // Jab, Power Strike, Impale, Charged Strike and Lightning Strike by their h2h handler pairs.
        let row = self.skill_row(skill_id);
        row.range == 1 && matches!((row.srvstfunc, row.srvdofunc), (5, 7) | (6, 2) | (7, 2) | (6, 11) | (10, 14))
    }

    /// At an action marker, apply the skill effect and launch the primary missile before paying
    /// deferred mana, quantity and delay costs.
    pub(super) fn spawn_missile_function(&mut self, player: UnitId, skill_id: i32) {
        // Recheck every thrust before rolling Jab, resolving queued damage or launching bolts.
        // Generic melee and Charged Strike consume their marker even without a victim.
        if self.classic_javelin_strike(player, skill_id) && self.get_target_ex(player).is_none() {
            if matches!(self.skill_row(skill_id).srvdofunc, 2 | 11) {
                self.st.combat.do_done.insert(player);
            }
            return;
        }
        let level = skill_level(self.st, self.u(player), skill_id);
        self.spawn_missile_function_at(player, skill_id, level);
    }

    /// Run the item effect's start handler without spending mana or charges.
    pub(super) fn start_item_effect_skill(&mut self, unit: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        if !self.skill_aim_is_clear(unit, row.line_of_sight) {
            return false;
        }
        if self.st.rules.native_d2r && skill_id == skill_bind::BIND {
            // A triggered item effect cannot establish a player channel.
            return false;
        }
        if self.st.rules.native_d2r && (373..=381).contains(&skill_id) {
            return self.demon_start(unit, skill_id, &row);
        }
        match row.srvstfunc {
            0 => true,
            2 => self.kick_start(unit, skill_id),
            3 => self.unsummon_start(unit),
            4 => self.check_throwable_ammo(unit),
            65 => self.throw_start(unit),
            5 => self.u(unit).target.is_some(),
            6 => self.power_strike(unit, skill_id, level),
            7 => self.impale(unit, skill_id, level),
            8 => self.strafe_start(unit, skill_id, level),
            9 => self.fend_start(unit, skill_id, level),
            10 => self.lightning_strike_start(unit, skill_id, level),
            11..=14 => self.sorc_start(unit, skill_id, level),
            29 | 31 | 35 | 36 | 37 => self.pal_start(unit, skill_id, level),
            56..=58 => self.druid_start(unit, skill_id, level),
            32..=34 | 38..=41 | 67 => self.bar_start(unit, skill_id, level),
            68 if self.native_double_swing(&row) => self.bar_start(unit, skill_id, level),
            22..=28 => self.ass_start(unit, skill_id, level),
            15..=21 => self.nec_start(unit, skill_id, level),
            42..=55 | 59..=64 => self.mon_start(unit, skill_id, level),
            1 if self.u(unit).kind == UNIT_MONSTER => self.mon_st_attack(unit, level),
            _ => true,
        }
    }

    /// Trigger an item effect without costs or delay. Target-origin effects may override the
    /// handler and launch the primary missile from the target cell.
    pub(super) fn spawn_item_effect_skill(&mut self, unit: UnitId, skill_id: i32, level: i32, from_target: bool) -> bool {
        let row = self.skill_row(skill_id);
        if row.srvdofunc < 0 || row.srvdofunc >= 0xBF {
            return false;
        }
        let func = if from_target && row.item_effect > 1 { i32::from(row.item_effect) } else { row.srvdofunc };
        let mut ok = self.dispatch_srvdofunc(unit, skill_id, level, func);
        let missile = row.srvmissile[0];
        if missile >= 0 && self.missile_row(missile as usize).is_some() {
            self.st.combat.do_done.insert(unit);
            let aim = self.target_or_cursor(unit);
            if aim.0 != 0 && aim.1 != 0 {
                let (origin, dest) = if from_target {
                    let pos = self.u(unit).pos;
                    let (dx, dy) = (aim.0 - pos.0, aim.1 - pos.1);
                    (Some(aim), (aim.0 + dx, aim.1 + dy))
                } else {
                    (None, aim)
                };
                let args = MissileArgs { id: missile as usize, skill: skill_id, level, origin, aim: dest, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
                let guid = self.creating_missile(unit, &args);
                if row.flags & 2 != 0
                    && let Some(guid) = guid
                {
                    self.create_missile_from_unit_frames(guid, dest);
                }
                ok = true;
            }
        }
        ok
    }

    /// Dispatch the skill's effect by function index.
    pub(super) fn dispatch_srvdofunc(&mut self, player: UnitId, skill_id: i32, level: i32, func: i32) -> bool {
        if skill_pet::handles(skill_id) && self.skill_row(skill_id).native {
            return self.pet_attack(player, skill_id, level, func);
        }
        if self.st.rules.native_d2r && skill_id == skill_bind::BIND {
            return func == 158 && self.bind_tick(player, level);
        }
        if self.st.rules.native_d2r && (373..=381).contains(&skill_id) {
            return self.demon_do(player, skill_id, level, func);
        }
        if matches!(func, 168..=171) {
            let row = self.skill_row(skill_id);
            if !self.st.rules.native_d2r || !row.native || row.srvdofunc != func {
                return false;
            }
        }
        let classic_player = !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER;
        match func {
            // Native Town Portal reuses the classic monster Frenzy slot.
            109 if self.st.rules.native_d2r => self.town_portal_skill(player),
            157 if self.st.rules.native_d2r && skill_sigil::is_sigil(skill_id) => self.cast_sigil(player, skill_id, level),
            28 if skill_id == skill_sigil::ABYSS && self.skill_row(skill_id).native => {
                self.st.rules.native_d2r && self.meteor(player, skill_id, level, &self.skill_row(skill_id))
            }
            164 | 166 if self.st.rules.native_d2r && skill_warlock_weapon::handles(skill_id, func) => {
                self.warlock_weapon_attack(player, skill_id, level)
            }
            _ if skill_fire::handles_cast(skill_id, func) => {
                // A native spell must never fall through to a different classic
                // handler that happens to use the same function number.
                self.st.rules.native_d2r && self.cast_fire_skill(player, skill_id, level)
            }
            165 if self.st.rules.native_d2r && skill_id == skill_hex::ELDRITCH_BLAST => self.eldritch_blast(player, level),
            0 => false,
            1 if self.u(player).kind == UNIT_MONSTER => {
                self.mon_do_attack(player, level);
                true
            }
            1 if skill_id == skill::LEFT_HAND_SWING => {
                self.st.combat.do_done.insert(player);
                // The offhand uses a skill animation, so it bypasses Attack's marker check.
                if !self.st.rules.native_d2r && self.get_target_ex(player).is_none() {
                    return false;
                }
                self.melee_attack_effect(player, skill_id)
            }
            2 => {
                // Vengeance queues its damage at startup but resolves the target again at impact.
                if self.classic_paladin_melee(skill_id) && self.u(player).kind == UNIT_PLAYER && self.get_target_ex(player).is_none() {
                    self.st.combat.do_done.insert(player);
                    return false;
                }
                self.generic_melee_hit(player, skill_id, level);
                true
            }
            4 => self.remove_pet_by_skill_param(player),
            5 => self.left_hand_throw(player, skill_id, level),
            113 => self.use_scroll_or_book(player, skill_id),
            6 => self.inner_sight(player, skill_id, level),
            7 => {
                self.jab(player, skill_id, level);
                true
            }
            8 => {
                self.multiple_shot(player, skill_id, level);
                true
            }
            10 => self.guided_arrow(player, skill_id, level),
            11 => {
                self.charged_strike(player, skill_id, level);
                true
            }
            12 => {
                self.strafe_continue(player, skill_id, level);
                true
            }
            13 => {
                self.multi_hit_attack(player, skill_id, level);
                true
            }
            14 => {
                self.lightning_strike(player, skill_id, level);
                true
            }
            15 => self.summon_decoy(player, skill_id, level),
            16 => self.summon_valkyrie(player, skill_id, level),
            21 | 24 | 28 if classic_player => self.sorc_do_func(player, skill_id, level, func),
            27 => self.sorc_do_func(player, skill_id, level, func),
            144 if !self.skill_row(skill_id).native => self.sorc_do_func(player, skill_id, level, func),
            17..=26 | 28 | 29 | 144 | 151 => {
                self.sorc_do_func(player, skill_id, level, func);
                true
            }
            80 if classic_player => self.pal_do_func(player, skill_id, level, func),
            64..=67 | 73 | 79..=82 | 150 => {
                self.pal_do_func(player, skill_id, level, func) || self.u(player).kind != UNIT_PLAYER || !self.classic_paladin_melee(skill_id)
            }
            116 => self.druid_do_func(player, skill_id, level, func),
            114 | 115 | 119 => self.druid_do_func(player, skill_id, level, func) || self.st.rules.native_d2r,
            117 | 118 | 120..=124 | 145 | 146 => self.druid_do_func(player, skill_id, level, func) || !classic_player,
            9 if self.st.rules.native_d2r && skill_bar::native_frenzy(skill_id, &self.skill_row(skill_id)) => self.bar_do_func(player, skill_id, level, func),
            9 | 70 | 71 | 74 if classic_player => self.bar_do_func(player, skill_id, level, func),
            9 | 68..=72 | 74..=78 | 168 | 170 => {
                self.bar_do_func(player, skill_id, level, func);
                true
            }
            // Frost Nova and Nova select the target-centered ring through ItemEffect.
            36 => self.ass_srv_do(player, func, skill_id, level),
            47 if !self.st.rules.native_d2r => self.ass_do_func(player, skill_id, level, func),
            33..=54 | 142 | 143 => self.ass_do_func(player, skill_id, level, func) || !classic_player,
            30..=32 | 55..=63 => self.nec_do_with_func(player, skill_id, level, func) || !classic_player,
            83..=112 | 125..=141 | 147..=149 | 152 | 169 | 171 => self.mon_do_func(player, skill_id, level, func),
            167 if self.st.rules.native_d2r && skill_id == skill_miasma::CHAINS => self.miasma_chains(player, level),
            _ => {
                self.unported(player, "skill do function outside the ported Amazon, Sorceress, Paladin, Druid, Barbarian, Assassin and Necromancer sets");
                false
            }
        }
    }

    /// Run the skill at the supplied level. Periodic effects use the aura list's stored level.
    pub(super) fn spawn_missile_function_at(&mut self, player: UnitId, skill_id: i32, level: i32) {
        let row = self.skill_row(skill_id);
        if row.native && (skill_sigil::is_sigil(skill_id) || skill_id == skill_sigil::ABYSS) && !self.st.rules.native_d2r {
            return;
        }
        if row.use_mana_on_do() && !self.check_mana_for_cast(player, skill_id, &row, level) {
            return;
        }
        if row.srvdofunc == 21 && self.defer_telekinesis(player, skill_id, level) {
            return;
        }
        let applied = self.dispatch_srvdofunc(player, skill_id, level, row.srvdofunc);
        self.finish_skill_action(player, skill_id, level, row, applied);
    }

    /// Apply release effects only after the skill's action has resolved.
    pub(super) fn finish_skill_action(&mut self, player: UnitId, skill_id: i32, level: i32, row: SkillRow, applied: bool) {
        let ground_cast = row.native && (skill_sigil::is_sigil(skill_id) || skill_id == skill_sigil::ABYSS);
        if !applied && (ground_cast || (self.st.rules.native_d2r
            && ((373..=skill_bind::BIND).contains(&skill_id)
                || skill_fire::handles_cast(skill_id, row.srvdofunc)
                || skill_warlock_weapon::handles(skill_id, row.srvdofunc))))
        {
            return;
        }
        let missile = row.srvmissile[0];
        // A valid primary missile completes the cast even if the effect failed.
        // Otherwise a failed classic player action skips costs and delay at release.
        // Any payment already made at startup, such as Hydra's, stays spent.
        if ((!row.native && !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER)
            || matches!(row.srvdofunc, 9 | 27 | 47 | 52 | 70 | 114..=116 | 119 | 144)
            || self.classic_paladin_melee(skill_id))
            && !applied
            && (missile < 0 || self.missile_row(missile as usize).is_none())
        {
            return;
        }
        if missile >= 0 && self.u(player).kind == UNIT_MONSTER && self.missile_row(missile as usize).is_some() {
            // Player modes mark the effect complete at the animation marker.
            self.st.combat.do_done.insert(player);
        }
        if missile >= 0 {
            // Arrow skills pay their release costs even when neither coordinate pair is usable.
            let aim = if self.classic_arrow_cast(player, &row) {
                self.ranged_release_aim(player)
            } else {
                self.target_or_cursor(player)
            };
            if aim.0 != 0 && aim.1 != 0 {
                let args = MissileArgs { id: missile as usize, skill: skill_id, level, origin: None, aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
                let guid = self.creating_missile(player, &args);
                if row.flags & 2 != 0
                    && let Some(guid) = guid
                {
                    self.create_missile_from_unit_frames(guid, aim);
                }
            }
        }
        if row.srvstfunc == 0 || row.use_mana_on_do() {
            self.calculate_mana_use(player, skill_id, level);
        }
        if row.decquant() {
            self.remove_quantity_on_use(player);
        }
        if row.native {
            let first = self.st.combat.seq_data.get(&player).copied().unwrap_or(0) == 0;
            if self.u(player).kind == UNIT_PLAYER && (row.anim != 18 || first) {
                self.start_native_delays(player, skill_id, level, &row);
            }
            return;
        }
        let delay = if row.delay != -1 { self.skill_calc_value(player, row.delay, skill_id, level) } else { 0 };
        if delay > 0 && self.u(player).kind == UNIT_PLAYER {
            // Start sequence delay only on the first event.
            let first = self.st.combat.seq_data.get(&player).copied().unwrap_or(0) == 0;
            if row.anim != 18 || first {
                self.set_timeout_effect(player, delay);
            }
        }
    }

    /// Global delays share the ordinary delay state. Each local cooldown has
    /// its own expiry and the skill ID selects its layer on the caster.
    pub(super) fn start_native_delays(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        let class = self.u(player).class as usize;
        let minimum = self.combat_rules().and_then(|r| r.classes.get(class)).map_or(0, |c| c.minimum_casting_delay);
        let global = self.skill_calc_value(player, row.global_delay, skill_id, level);
        if global > 0 {
            self.set_timeout_effect(player, global.max(minimum));
        }
        let local = self.skill_calc_value(player, row.delay, skill_id, level);
        if local <= 0 {
            return;
        }
        let at = (self.now() as i32).wrapping_add(local.max(minimum));
        let unit = self.um(player);
        let mut list = StatList::new(2, at, unit.kind, unit.guid);
        list.state = STATE_COOLDOWN;
        list.skill = skill_id as u32;
        list.expire = Expire::ClearState;
        list.set_stat(STAT_SKILL_COOLDOWN, at, skill_id as u16);
        if let Some(old) = unit.states.lists.iter_mut().find(|l| l.state == STATE_COOLDOWN && l.skill == list.skill) {
            *old = list;
        } else {
            unit.states.attach(list);
        }
        self.set_state(player, STATE_COOLDOWN, true);
        self.set_event_kind(player, EVENT_REMOVE_STATE, at as u32, 0, 0);
    }

    /// Create or refresh the skill delay list and schedule its removal at `frame + delay`.
    pub(super) fn set_timeout_effect(&mut self, player: UnitId, delay: i32) {
        let at = (self.now() as i32).wrapping_add(delay);
        let index = match self.u(player).states.by_state(STATE_SKILLDELAY) {
            Some(index) => index,
            None => {
                let (kind, guid) = (self.u(player).kind, self.u(player).guid);
                let mut list = StatList::new(2, at, kind, guid);
                list.state = STATE_SKILLDELAY;
                list.expire = Expire::Default;
                self.um(player).states.attach(list);
                self.set_state(player, STATE_SKILLDELAY, true);
                self.u(player).states.by_state(STATE_SKILLDELAY).expect("attached skill delay list")
            }
        };
        self.um(player).states.lists[index].set_timeout(at);
        self.set_event_kind(player, EVENT_REMOVE_STATE, at as u32, 0, 0);
    }

    /// Impale checks target eligibility and accuracy. On hit, roll physical damage, apply
    /// conversion and event damage, then roll `calc[1]` percent to wear the active weapon by
    /// `calc[2]`.
    pub(super) fn impale(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let Some(target) = self.u(player).target else { return false };
        if !HitHost::can_attack(self, player, target) {
            return false;
        }
        let row = self.skill_row(skill_id);
        let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill_id, level));
        let mut damage = Damage::default();
        let expansion = i32::from(self.st.rules.expansion);
        let always_hit = self.st.rules.native_d2r && row.native && row.always_hit;
        damage.result_flags = hit::melee_hit_result(self, player, target, Some(tohit), 0, expansion, always_hit);
        if damage.result_flags & 1 != 0 {
            let pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
            damage.phys = crate::monster::damage::calculate_physical_damage(self, player, true, None, 0, 0, pct, 0, row.src_dam as u8) as i32;
            if row.etype > 0 {
                damage.conv_pct = self.skill_calc_value(player, row.calc[3], skill_id, level);
                if damage.conv_pct > 0 {
                    damage.conv = row.etype as u8;
                }
            }
            self.set_damage_on_event(player, &mut damage, skill_id, level, &row);
            damage.hit_flags = 1;
            if let Some(weapon) = self.active_weapon_guid(player)
                && self.skill_wear(player, weapon).is_some_and(|w| w.durable)
            {
                let chance = self.skill_calc_value(player, row.calc[1], skill_id, level);
                let loss = self.skill_calc_value(player, row.calc[2], skill_id, level);
                self.use_quantity_and_durability(player, weapon, chance, loss);
            }
        }
        self.calculate_and_apply_damage(player, target, &mut damage, 0x80);
        true
    }

    /// Mark the equipped item broken, zero durability and notify the owner with 0x3E. Exclude it
    /// from weapon selection.
    pub(super) fn break_item(&mut self, player: UnitId, other: bool) {
        let Some(arms) = self.st.combat.arms.get(&player) else { return };
        let Some(guid) = (if other { arms.other.as_ref() } else { arms.weapon.as_ref() }).map(|item| item.guid) else { return };
        self.break_item_guid(player, guid);
    }

    /// The break of item `guid` of `player`: the arm copies with the guid take the
    /// broken flag and durability 0, the carried item breaks (`break_carried_item`), and the
    /// owner gets the 0x3E durability update.
    pub(super) fn break_item_guid(&mut self, player: UnitId, guid: u32) {
        let client = self.u(player).client;
        if let Some(arms) = self.st.combat.arms.get_mut(&player) {
            let copies = [arms.weapon.as_mut(), arms.other.as_mut(), arms.boots.as_mut()].into_iter().flatten().chain(arms.reserve.iter_mut());
            for item in copies.filter(|e| e.guid == guid) {
                item.broken = true;
                item.stats.insert(cstat::DURABILITY, 0);
            }
        }
        let frame = self.now();
        self.st.combat.broken.push((frame, player, guid));
        let carried = self.break_carried_item(player, guid);
        if let Some(client) = client {
            self.st.combat.direct.push((client, update_item_stats(guid, true, cstat::DURABILITY, 0, 0)));
        }
        if !carried {
            self.unported(player, "cannot refresh equipment stats and set bonuses without a carried item");
        }
    }

    /// Roll the skill's elemental damage on the unit seed and apply its duration.
    pub(super) fn set_damage_on_event(&mut self, player: UnitId, damage: &mut Damage, skill_id: i32, level: i32, row: &SkillRow) -> i32 {
        let (len, min, max) = self.skill_calc(player, |c| {
            (c.elemental_length(skill_id, level), c.server_min_damage(skill_id, level, true), c.server_max_damage(skill_id, level, true))
        });
        let seed = &mut self.um(player).seed;
        let value = seed.draw_below(max - min) as i32 + min;
        append_damage(damage, seed, row.etype, value, len);
        value
    }

    /// Cycle through eligible targets by GUID. A bounce moves the center of the
    /// search, but the rooms still come from the caster.
    pub(super) fn next_area_target_by_guid(&mut self, owner: UnitId, at: (i32, i32), radius: i32, flags: u32, after: u32) -> Option<UnitId> {
        self.area_target_and_count_by_guid(owner, at, radius, flags, after).0
    }

    fn area_target_and_count_by_guid(&mut self, owner: UnitId, at: (i32, i32), radius: i32, flags: u32, after: u32) -> (Option<UnitId>, i32) {
        let (mut next, mut next_guid) = (None, u32::MAX);
        let (mut lowest, mut lowest_guid) = (None, after);
        let count = self.apply_area_effect(owner, at, radius, flags | 0xA783, false, |ctx, target| {
            if ctx.st.rules.native_d2r && flags & 0x10_0000 != 0 {
                let extend = if ctx.u(owner).kind == UNIT_MONSTER { 3 } else { 1 };
                if !HitHost::in_melee_range(ctx, owner, target, extend) {
                    return false;
                }
            }
            let guid = ctx.u(target).guid;
            if guid > after && guid < next_guid {
                next = Some(target);
                next_guid = guid;
            } else if guid <= lowest_guid {
                lowest = Some(target);
                lowest_guid = guid;
            }
            true
        });
        (next.or(lowest), count)
    }

    /// Count eligible units and select the smallest GUID above `after`, wrapping to the lowest. A
    /// zero coordinate uses the caster's cell.
    pub(super) fn find_next_unit_in_area(&mut self, owner: UnitId, at: (i32, i32), radius: i32, after: u32) -> (Option<UnitId>, i32) {
        self.area_target_and_count_by_guid(owner, at, radius, 3, after)
    }

    /// Extend melee reach by four cells.
    pub(super) fn melee_range_plus_four(&self, unit: UnitId) -> i32 {
        HitHost::melee_range(self, unit) + 4
    }

    /// Set the first three current skill parameters.
    pub(super) fn set_skill_params(&mut self, player: UnitId, params: [i32; 3]) {
        self.st.combat.skill_params.insert(player, params);
    }

    /// Resolve the registered unit stored in parameters 2 and 3.
    fn param_target(&self, player: UnitId) -> Option<UnitId> {
        let [_, kind, guid] = self.st.combat.skill_params.get(&player).copied()?;
        self.st.actor_by_guid(kind as u32, guid as u32).map(|u| u.id)
    }

    /// Strafe checks ammunition, clamps nearby target count to the skill's arrow limits, stores
    /// the first target and consumes ammunition.
    fn strafe_start(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        if !self.check_throwable_ammo(player) {
            return false;
        }
        let row = self.skill_row(skill_id);
        let radius = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        let mut target = self.get_target_ex(player);
        let area = match target {
            None => {
                let (found, count) = self.find_next_unit_in_area(player, (0, 0), radius, u32::MAX);
                target = found;
                count
            }
            Some(_) => self.find_next_unit_in_area(player, (0, 0), radius, u32::MAX).1,
        };
        let mut most = self.skill_calc_value(player, row.calc[2], skill_id, level);
        let mut least = self.skill_calc_value(player, row.calc[0], skill_id, level);
        if most > least {
            most = least;
        }
        let hits = if area <= most { most } else { area };
        let count = if hits >= least {
            least
        } else {
            least = most;
            if area <= most { least } else { area }
        };
        let (kind, guid) = target.map_or((1, -1), |t| (self.u(t).kind as i32, self.u(t).guid as i32));
        self.set_skill_params(player, [count, kind, guid]);
        self.remove_quantity_on_use(player);
        true
    }

    /// Fire at the stored or next target with the Strafe damage bonus. If arrows remain, advance
    /// by GUID and restart the animation at `param[4]` percent.
    fn strafe_continue(&mut self, player: UnitId, skill_id: i32, level: i32) {
        let row = self.skill_row(skill_id);
        let radius = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        let Some([left, _, guid]) = self.st.combat.skill_params.get(&player).copied() else { return };
        if left == 0 {
            return;
        }
        let target = match self.param_target(player) {
            Some(t) => t,
            None => match self.find_next_unit_in_area(player, (0, 0), radius, guid as u32).0 {
                Some(t) => t,
                None => return,
            },
        };
        self.um(player).target = Some(target);
        let wclass = self.st.combat.arms.get(&player).map_or(0, |a| a.weapon_anim_class);
        let mut id = row.srvmissile[1];
        if wclass != 1 && row.srvmissile[2] >= 0 {
            id = row.srvmissile[2];
        }
        if id < 0 || self.missile_row(id as usize).is_none() {
            return;
        }
        let pct = self.skill_calc_value(player, row.calc[1], skill_id, level);
        let aim = self.u(target).pos;
        let args = MissileArgs { id: id as usize, skill: skill_id, level, origin: None, aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
        self.creating_missile_with(player, &args, |ctx, guid| ctx.add_damage_percent(guid, pct));
        let left = left - 1;
        if let Some(p) = self.st.combat.skill_params.get_mut(&player) {
            p[0] = left;
        }
        if left <= 0 {
            return;
        }
        let after = self.u(target).guid;
        if let Some(next) = self.find_next_unit_in_area(player, (0, 0), radius, after).0 {
            let (kind, guid) = (self.u(next).kind as i32, self.u(next).guid as i32);
            self.set_skill_params(player, [left, kind, guid]);
            self.setup_anim_events_from_percent(player, row.param[4]);
        }
    }

    /// Add the skill bonus to missile damage percent.
    fn add_damage_percent(&mut self, guid: u32, pct: i32) {
        if pct == 0 {
            return;
        }
        if let Some(flight) = self.st.combat.flights.get_mut(&guid) {
            *flight.stats.entry(cstat::DAMAGEPERCENT).or_default() += pct;
        }
    }

    /// Restart player animation timers at the requested percentage.
    pub(super) fn setup_anim_events_from_percent(&mut self, player: UnitId, percent: i32) {
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        let now = self.now();
        let mut state = self.u(player).anim.clone();
        let mut armed = Vec::new();
        anim::setup_anim_timer_events_from_percent(&mut state, now, percent, |kind, frame, a1, a2| armed.push((kind, frame, a1, a2)));
        self.um(player).anim = state;
        for (kind, frame, a1, a2) in armed {
            self.set_event_kind(player, kind, frame, a1, a2);
        }
    }

    /// Delay animation timers while channeling Inferno or Arctic Blast.
    pub(super) fn setup_anim_events_with_delay(&mut self, unit: UnitId, delay: i32) {
        if delay <= 0 {
            return;
        }
        self.remove_kind(unit, EVENT_MODE_CHANGE);
        self.remove_kind(unit, EVENT_END_ANIM);
        let now = self.now();
        let mut state = self.u(unit).anim.clone();
        let mut armed = Vec::new();
        anim::setup_anim_timer_events_with_delay(&mut state, now, delay, |kind, frame, a1, a2| armed.push((kind, frame, a1, a2)));
        self.um(unit).anim = state;
        for (kind, frame, a1, a2) in armed {
            self.set_event_kind(unit, kind, frame, a1, a2);
        }
    }

    /// The extra four cells widen the search radius. Each candidate must still be in reach.
    fn multi_hit_candidates(&mut self, player: UnitId, range: i32, after: u32) -> (Option<UnitId>, i32) {
        self.area_target_and_count_by_guid(player, (0, 0), range, 0x20003, after)
    }

    /// st 9 `Fend`: the target, else the next unit within melee range + 4 (none: param 1 = 0);
    /// the hit count from the units there, at most `calc[0]`; the target into params 2/3.
    fn fend_start(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        let range = self.melee_range_plus_four(player);
        let explicit = self.get_target_ex(player);
        let (first, count) = self.multi_hit_candidates(player, range, u32::MAX);
        let Some(target) = explicit.or(first) else {
            self.set_skill_params(player, [0, 0, 0]);
            return true;
        };
        let most = self.skill_calc_value(player, row.calc[0], skill_id, level);
        let (kind, guid) = (self.u(target).kind as i32, self.u(target).guid as i32);
        self.set_skill_params(player, [count.min(most), kind, guid]);
        true
    }

    /// Use the stored target in reach or search for a replacement. Resolve the strike
    /// with conversion and event damage. If hits remain, advance by GUID and restart at
    /// `param[0]` percent.
    fn multi_hit_attack(&mut self, player: UnitId, skill_id: i32, level: i32) {
        let row = self.skill_row(skill_id);
        let range = self.melee_range_plus_four(player);
        let Some([_, _, guid]) = self.st.combat.skill_params.get(&player).copied() else { return };
        // Multi-hit skills can strike a registered corpse, while a departed
        // player's retained slot no longer resolves by type and GUID.
        let stored = self.param_target(player).filter(|&t| HitHost::in_melee_range(self, player, t, 0));
        let Some(target) = stored.or_else(|| self.multi_hit_candidates(player, range, guid as u32).0) else { return };
        let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill_id, level));
        let mut damage = Damage::default();
        let expansion = i32::from(self.st.rules.expansion);
        damage.result_flags = hit::calculate_hit_check(self, player, target, tohit, 0, expansion);
        if damage.result_flags & 1 != 0 {
            damage.en_dmg_pct = self.skill_calc_value(player, row.calc[1], skill_id, level);
            if row.etype > 0 {
                damage.conv_pct = self.skill_calc_value(player, row.calc[3], skill_id, level);
                if damage.conv_pct > 0 {
                    damage.conv = row.etype as u8;
                }
                self.set_damage_on_event(player, &mut damage, skill_id, level, &row);
            }
        }
        let src = if row.src_dam == 0 { 0x80 } else { row.src_dam as u8 };
        self.calculate_and_apply_damage(player, target, &mut damage, src);
        self.process_combat_queue_entry(player, target);
        let left = self.st.combat.skill_params.get(&player).map_or(0, |p| p[0]) - 1;
        if let Some(p) = self.st.combat.skill_params.get_mut(&player) {
            p[0] = left;
        }
        if left > 0 {
            let after = self.u(target).guid;
            if let Some(next) = self.multi_hit_candidates(player, range, after).0 {
                let (kind, guid) = (self.u(next).kind as i32, self.u(next).guid as i32);
                self.set_skill_params(player, [left, kind, guid]);
                self.setup_anim_events_from_percent(player, row.param[0]);
            }
        }
    }

    /// Lightning Strike checks with zero extra accuracy. Roll lightning damage on the unit seed
    /// and apply the bonus and conversion on hit.
    fn lightning_strike_start(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let Some(target) = self.get_target_ex(player) else { return false };
        let row = self.skill_row(skill_id);
        let mut damage = Damage::default();
        let expansion = i32::from(self.st.rules.expansion);
        damage.result_flags = hit::calculate_hit_check(self, player, target, 0, 0, expansion);
        if damage.result_flags & 1 != 0 {
            let (min, max) = self.skill_calc(player, |c| (c.server_min_damage(skill_id, level, true), c.server_max_damage(skill_id, level, true)));
            damage.ltng = self.um(player).seed.draw_below(max - min) as i32 + min;
            damage.en_dmg_pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
            if row.etype > 0 {
                damage.conv_pct = self.skill_calc_value(player, row.calc[3], skill_id, level);
                if damage.conv_pct > 0 {
                    damage.conv = row.etype as u8;
                }
            }
        }
        let src = if row.src_dam == 0 { 0x80 } else { row.src_dam as u8 };
        self.calculate_and_apply_damage(player, target, &mut damage, src);
        true
    }

    /// Resolve the queued hit and launch a chain from the target to the next unit within
    /// `calc[0]`. Store `calc[1]` as the chain count.
    fn lightning_strike(&mut self, player: UnitId, skill_id: i32, level: i32) {
        let Some(target) = self.get_target_ex(player) else { return };
        self.process_combat_queue_entry(player, target);
        let row = self.skill_row(skill_id);
        let radius = self.skill_calc_value(player, row.calc[0], skill_id, level);
        let at = self.u(target).pos;
        let after = self.u(target).guid;
        let Some(next) = self.find_next_unit_in_area(player, at, radius, after).0 else { return };
        let id = self.charge_up_missile(player, skill_id);
        if id < 0 || self.missile_row(id as usize).is_none() {
            return;
        }
        let chain = self.skill_calc_value(player, row.calc[1], skill_id, level);
        let aim = self.u(next).pos;
        let args = MissileArgs { id: id as usize, skill: skill_id, level, origin: Some(at), aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
        if let Some(guid) = self.creating_missile(player, &args)
            && let Some(f) = self.st.combat.flights.get_mut(&guid)
        {
            f.target_xy.0 = chain;
        }
    }

    /// Select the missile for the current charge count.
    pub(super) fn charge_up_missile(&mut self, player: UnitId, skill_id: i32) -> i32 {
        self.ass_charge_up_missile(player, skill_id)
    }

    /// Resolve Charged Strike and launch `calc[0]` indexed bolts from the target along the
    /// incoming line.
    fn charged_strike(&mut self, player: UnitId, skill_id: i32, level: i32) {
        self.st.combat.do_done.insert(player);
        let Some(target) = self.u(player).target else { return };
        self.process_combat_queue_entry(player, target);
        let row = self.skill_row(skill_id);
        let count = self.skill_calc_value(player, row.calc[0], skill_id, level);
        let at = self.u(target).pos;
        let me = self.u(player).pos;
        let aim = (at.0 * 2 - me.0, at.1 * 2 - me.1);
        let id = self.charge_up_missile(player, skill_id);
        if id < 0 || self.missile_row(id as usize).is_none() {
            return;
        }
        for i in 0..count.max(0) {
            let args = MissileArgs { id: id as usize, skill: skill_id, level, origin: Some(at), aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
            self.creating_missile_with(player, &args, |ctx, guid| ctx.init_charged_bolt_path(guid, i));
        }
    }

    /// Guided Arrow stores the target (flag 1) or cursor point (flag 2), plus the packed cursor
    /// offset for later steering. Apply `calc[0]` percent bonus damage.
    fn guided_arrow(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        self.st.combat.do_done.insert(player);
        let row = self.skill_row(skill_id);
        let had_target = self.u(player).target.is_some();
        let target = self.get_target_ex(player);
        let aim = if let Some(t) = target {
            self.u(t).pos
        } else if had_target && !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER {
            let path = &self.u(player).path;
            let [x, y] = path.dynamic.as_ref().map_or(path.walk_target, |p| p.target);
            (i32::from(x), i32::from(y))
        } else {
            self.target_or_cursor(player)
        };
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
        let wclass = self.st.combat.arms.get(&player).map_or(0, |a| a.weapon_anim_class);
        let mut id = row.srvmissile[1];
        if wclass != 1 && row.srvmissile[2] >= 0 {
            id = row.srvmissile[2];
        }
        if id < 0 || self.missile_row(id as usize).is_none() {
            return false;
        }
        let args = MissileArgs { id: id as usize, skill: skill_id, level, origin: None, aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
        // Apply frame and damage overrides before dispatching unique modifiers.
        if let Some(guid) = self.creating_missile_with(player, &args, |ctx, guid| {
            if target.is_none() {
                ctx.create_missile_from_unit_frames(guid, aim);
            }
            if pct != 0 {
                ctx.add_damage_percent(guid, pct);
            }
        }) {
            let (px, py) = self.u(player).pos;
            let (dx, dy) = ((aim.0 - px) as i16, (aim.1 - py) as i16);
            if let Some(f) = self.st.combat.flights.get_mut(&guid) {
                f.target = target;
                f.target_xy = (if target.is_some() { 1 } else { 2 }, (i32::from(dy) << 16).wrapping_add(i32::from(dx)));
            }
        }
        true
    }

    /// Inner Sight and Slow Missiles apply a timed stat to eligible nearby units.
    fn inner_sight(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        if row.auratargetstate < 0 || row.aurastat0 < 0 {
            return false;
        }
        let duration = self.skill_calc_value(player, row.auralencalc, skill_id, level);
        let value = self.skill_calc_value(player, row.aurastatcalc[0], skill_id, level);
        let radius = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        self.apply_area_effect(player, (0, 0), radius, row.aurafilter as u32, true, |ctx, target| {
            let args = StateArgs {
                unit: player,
                target,
                skill: skill_id as u32,
                skill_level: level,
                duration_frames: duration,
                stat: row.aurastat0 as u32,
                skill_calc: value,
                state: row.auratargetstate as u32,
            };
            HitHost::set_state_with_expiry(ctx, args);
            true
        });
        true
    }

    /// Spread Multiple Shot across the aim line. A zero centre count includes every arrow. Side
    /// groups carry flag 2 and the activation frame comes from `calc[1]`.
    fn multiple_shot(&mut self, player: UnitId, skill_id: i32, level: i32) {
        self.st.combat.do_done.insert(player);
        let row = self.skill_row(skill_id);
        // Resolve the aim from the target or cursor.
        let (mut tx, mut ty) = self.target_or_cursor(player);
        if tx == 0 || ty == 0 {
            return;
        }
        let spread = self.skill_calc_value(player, row.calc[0], skill_id, level);
        let origin = self.u(player).pos;
        let (mut dx, mut dy) = (tx - origin.0, ty - origin.1);
        normalize_direction_min(&mut dx, &mut dy);
        normalize_direction_perp(&mut dx, &mut dy);
        tx -= dx.wrapping_mul(spread) / 2;
        ty -= dy.wrapping_mul(spread) / 2;
        let wclass = self.st.combat.arms.get(&player).map_or(0, |a| a.weapon_anim_class);
        let mut id = row.srvmissile[1];
        if wclass != 1 && row.srvmissile[2] >= 0 {
            id = row.srvmissile[2];
        }
        if id < 0 || self.missile_row(id as usize).is_none() {
            return;
        }
        let mut center = self.skill_calc_value(player, row.calc[2], skill_id, level);
        if center == 0 {
            center = spread;
        }
        let activate = self.skill_calc_value(player, row.calc[1], skill_id, level);
        let side = (spread - center) / 2;
        let rest = spread - side - center;
        let mut args = MissileArgs { id: id as usize, skill: skill_id, level, origin: None, aim: (0, 0), activate: Some(activate), flag2: true, quantity: -1, velocity: None, frames: None, sub_loop: None };
        for (count, flag2) in [(side, true), (center, false), (rest, true)] {
            args.flag2 = flag2;
            for _ in 0..count.max(0) {
                args.aim = (tx, ty);
                self.creating_missile(player, &args);
                tx += dx;
                ty += dy;
            }
        }
    }

    /// Both arm changes can reset either hand. Restore the original skill and owner only
    /// after the right and left arms have both been processed.
    pub(crate) fn check_weapon_quantity(&mut self, player: UnitId) {
        if self.u(player).kind != UNIT_PLAYER {
            return;
        }
        let hands = |st: &State| {
            let client = st.units[player as usize].client?;
            let inv = st.loot.as_ref()?.inventories.iter().find(|i| i.client == client)?;
            Some((client, inv.hands.left, inv.hands.right))
        };
        let saved = hands(self.st);
        self.handle_depleted(player, false);
        self.handle_depleted(player, true);
        let Some((client, left, right)) = saved else { return };
        let Some((_, current_left, current_right)) = hands(self.st) else { return };
        let guid = self.u(player).guid;
        let mut packets = Vec::new();
        for (is_left, wanted, current) in [(true, left, current_left), (false, right, current_right)] {
            if wanted.skill == skill::ATTACK || wanted == current
                || skill_select::skill_level(self.st, player, wanted.skill, wanted.owner).is_none()
                || matches!(skill_use::can_use_skill(self.st, player, wanted), can_use::CANUSE_WEAPON | can_use::CANUSE_NO_LEVEL)
            {
                continue;
            }
            let Some(loot) = self.st.loot.as_mut() else { return };
            let data = std::sync::Arc::clone(&loot.data);
            let mut unported = Vec::new();
            loot.inventory(client).server_select_skill(&data.skill_rules, guid, is_left, wanted.skill, wanted.owner, &mut packets, &mut unported);
            loot.unported.extend(unported);
        }
        self.apply_reload_selections(client, packets);
    }

    fn apply_reload_selections(&mut self, client: usize, packets: Vec<Vec<u8>>) {
        if !packets.is_empty() {
            skill_select::apply_selection(self.st, client);
            self.st.combat.direct.extend(packets.into_iter().map(|packet| (client, packet)));
        }
    }

    /// Zero throwable stat holders, break magic or better weapons and remove other depleted
    /// stacks. Reload eligible slots with the first unbroken match by type and class.
    fn handle_depleted(&mut self, player: UnitId, other: bool) {
        let Some(arms) = self.st.combat.arms.get_mut(&player) else { return };
        let slot = if other { &mut arms.other } else { &mut arms.weapon };
        let Some(item) = slot.as_mut() else { return };
        let holder = item.stat(cstat::ITEM_THROWABLE);
        if !(item.profile.stackable || item.profile.throwable || holder != 0) || item.stat(cstat::QUANTITY) > 0 {
            return;
        }
        if holder != 0 {
            let guid = item.guid;
            item.stats.insert(cstat::QUANTITY, 0);
            self.mirror_item_stat(player, guid, cstat::QUANTITY, 0);
            return;
        }
        if item.profile.is_a(ITYPE_WEAPON) && (4..=9).contains(&item.quality) {
            // Break the item once and leave it equipped.
            if !item.broken {
                self.break_item(player, other);
            }
            return;
        }
        let (removed, reload, reequip) = (item.guid, item.profile.reload, item.profile.reequip);
        let (class, item_type) = (item.profile.class, item.profile.item_type);
        let matches_stack = |r: &Equipped| r.profile.is_a(item_type) && r.profile.class == class && !r.broken;
        let frame = self.now();
        if let Some(done) = self.depleted_carried_item(player, other, reload, reequip) {
            self.st.combat.reloads.push(Reload { frame, unit: player, removed, equipped: done.reloaded, reequipped: done.reequipped });
            return;
        }
        self.change_anim_mode_neutral(player);
        let Some(arms) = self.st.combat.arms.get_mut(&player) else { return };
        let slot = if other { &mut arms.other } else { &mut arms.weapon };
        let Some(removed) = slot.take() else { return };
        let mut equipped = None;
        if removed.profile.reload && let Some(k) = arms.reserve.iter().position(matches_stack) {
            let replacement = arms.reserve.remove(k);
            equipped = Some(replacement.guid);
            *slot = Some(replacement);
        }
        let mut reequipped = None;
        if removed.profile.reequip && equipped.is_none() {
            if let Some(weapon_guid) = arms.reequip_weapon.take()
                && let Some(k) = arms.reserve.iter().position(|r| r.guid == weapon_guid && !r.broken)
            {
                let replacement = arms.reserve.remove(k);
                reequipped = Some(replacement.guid);
                *slot = Some(replacement);
            }
        }
        self.st.combat.reloads.push(Reload { frame, unit: player, removed: removed.guid, equipped, reequipped });
    }

    /// Dispatch missile hit effects, returning `None` for unsupported handlers.
    pub(super) fn missile_hit_function(&mut self, guid: u32, target: Option<UnitId>) -> Option<u32> {
        let flight = self.st.combat.flights.get(&guid)?.clone();
        let row = self.missile_row(flight.missile)?;
        let prev = std::mem::replace(&mut self.st.combat.source_missile, Some(guid));
        let out = match row.srv_hit_func {
            1 if self.st.rules.native_d2r && skill_fire::ring_missile(&flight, &row) => {
                Some(self.ring_explosion(guid, flight, &row))
            }
            1 => Some(self.area_elemental_explosion(guid, &flight, &row)),
            2 => Some(self.spawn_radial_sub_missiles(&flight, &row, target)),
            4 => Some(self.spawn_hit_sub_missiles(&flight, &row, target)),
            7 => Some(self.heal_target(guid, &flight, &row, target)),
            22 => Some(self.spawn_sub_missile_invert_frame_in_area(guid, &flight, &row)),
            9 | 10 | 20 => self.ama_hit_function(guid, target),
            17 | 18 | 21 | 26 => self.bar_hit_function(guid, target),
            3 | 36 | 37 => self.ass_hit_function(guid, target),
            34 | 42 if self.st.rules.native_d2r => self.warlock_weapon_impact(guid, &flight, &row, target),
            41 if self.st.rules.native_d2r => self.miasma_hit(&flight, &row, target),
            _ => self.sorc_hit_function(guid, target).or_else(|| self.extra_hit_function(guid, target)),
        };
        self.st.combat.source_missile = prev;
        out
    }

    /// Hit 2 spawns a radial pattern around the target or, without one, the missile.
    fn spawn_radial_sub_missiles(&mut self, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 || !self.missile_owner_present(flight.owner) {
            return 3;
        }
        let Some(at) = self.radial_hit_origin(flight, target) else { return 3 };
        self.spawn_radial_pattern(flight.owner, at, sub, flight.skill, flight.level, row.hit_par1, row.hit_par2, row.hit_par3);
        3
    }

    /// Use two 16-point rings with independent strides. Start the inner ring at the second point
    /// and scale both velocities by 128.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_radial_pattern(&mut self, owner: UnitId, at: (i32, i32), id: i32, skill: i32, level: i32, ring2: i32, ring1: i32, sub_loop: i32) {
        const DX: [i32; 16] = [0, 1, 2, 2, 2, 2, 2, 1, 0, -1, -2, -2, -2, -2, -2, -1];
        const DY: [i32; 16] = [2, 2, 2, 1, 0, -1, -2, -2, -2, -2, -2, -1, 0, 1, 2, 2];
        let Some(sub_row) = self.missile_row(id as usize) else { return };
        let sub_loop = (sub_loop > 0).then_some(sub_loop);
        let mut args = MissileArgs {
            id: id as usize,
            skill,
            level,
            origin: Some(at),
            aim: at,
            activate: None,
            flag2: false,
            quantity: -1,
            velocity: Some(sub_row.param[0] << 7),
            frames: None,
            sub_loop,
        };
        let step = ring1.max(1) as usize;
        for k in (0..16).step_by(step) {
            args.aim = (at.0 + DX[k], at.1 + DY[k]);
            self.creating_missile(owner, &args);
        }
        if ring2 == 0 {
            return;
        }
        if ring2 < 0 {
            self.unported(owner, "MissilesSpawnRadialPattern negative inner ring step");
            return;
        }
        args.velocity = Some(sub_row.param[1] << 7);
        for k in (0..15).step_by(ring2 as usize) {
            args.aim = (at.0 + DX[k + 1], at.1 + DY[k + 1]);
            self.creating_missile(owner, &args);
        }
    }

    /// Hit 4 spawns each configured sub-missile at the impact cell with the parent's skill and
    /// level. Positive `sHitPar1` triggers an immediate hit.
    fn spawn_hit_sub_missiles(&mut self, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let at = cell(flight.fixed);
        for sub in row.hit_sub_missile {
            if sub <= 0 {
                continue;
            }
            let args = MissileArgs { id: sub as usize, skill: flight.skill, level: flight.level, origin: Some(at), aim: at, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
            if let Some(spawned) = self.creating_missile(flight.owner, &args)
                && row.hit_par1 > 0
            {
                self.hits(spawned, target, true);
            }
        }
        3
    }

    /// Hit 1 applies elemental damage around the missile using the row's flags and radius,
    /// falling back to the skill calculation with a minimum of one.
    fn area_elemental_explosion(&mut self, guid: u32, flight: &Flight, row: &MissileRow) -> u32 {
        let owner = flight.owner;
        let mut radius = row.hit_par1;
        if radius <= 0 {
            let calc = self.skill_row(flight.skill).calc[0];
            radius = self.skill_calc_value(owner, calc, flight.skill, flight.level).max(1);
        }
        let mut flight = flight.clone();
        let mut damage = self.calculate_elemental_damage(&mut flight, row);
        damage.hit_flags |= row.hit_flags as i32;
        damage.result_flags |= row.result_flags as u16;
        let at = cell(flight.fixed);
        self.apply_area_damage(owner, at, radius, &damage);
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed;
        }
        1
    }

    /// Roll the row's element using the missile's seed and damage stats.
    pub(super) fn calculate_elemental_damage(&mut self, flight: &mut Flight, row: &MissileRow) -> Damage {
        let mut damage = Damage::default();
        self.roll_missile_component(flight, row, None, &mut damage);
        damage
    }

    /// Replace just the selected component. A direct hit can already carry other damage
    /// and flags when its damage function calls for a second roll.
    pub(super) fn roll_missile_component(&mut self, flight: &mut Flight, row: &MissileRow, target: Option<UnitId>, damage: &mut Damage) {
        // Include mastery for the selected element.
        let roll = |flight: &mut Flight, lo: u32, hi: u32, mastery: u32| {
            let (lo, hi, m) = (flight.stat(lo), flight.stat(hi), flight.stat(mastery));
            roll_elemental_mastery(&mut flight.seed, lo, hi, m)
        };
        match row.etype {
            0 => {
                let (min, max) = (flight.stat(cstat::MINDAMAGE), flight.stat(cstat::MAXDAMAGE));
                let mut phys = roll_elemental_mastery(&mut flight.seed, min, max, 0);
                let mut pct = flight.stat(cstat::DAMAGEPERCENT);
                if let Some(target) = target {
                    if HitHost::is_demon(self, target) {
                        pct += flight.stat(cstat::ITEM_DEMONDAMAGE_PERCENT);
                    }
                    if HitHost::is_undead(self, target) {
                        pct += flight.stat(cstat::ITEM_UNDEADDAMAGE_PERCENT);
                    }
                }
                phys = phys.wrapping_mul(pct.max(-90)) / 100 + phys;
                if flight.stat(cstat::DEADLYSTRIKE) != 0 {
                    phys = phys.wrapping_mul(2);
                    damage.result_flags |= 0x2000;
                }
                damage.phys = phys;
            }
            etype::FIRE => damage.fire = roll(flight, cstat::FIREMINDAM, cstat::FIREMAXDAM, cstat::PASSIVE_FIRE_MASTERY),
            etype::LIGHTNING => damage.ltng = roll(flight, cstat::LIGHTMINDAM, cstat::LIGHTMAXDAM, cstat::PASSIVE_LTNG_MASTERY),
            etype::MAGIC => damage.mag = roll(flight, cstat::MAGICMINDAM, cstat::MAGICMAXDAM, cstat::PASSIVE_MAG_MASTERY),
            etype::COLD => {
                damage.cold = roll(flight, cstat::COLDMINDAM, cstat::COLDMAXDAM, cstat::PASSIVE_COLD_MASTERY);
                damage.cold_len = flight.stat(cstat::COLDLENGTH);
            }
            etype::POISON => {
                damage.pois = roll(flight, cstat::POISONMINDAM, cstat::POISONMAXDAM, cstat::PASSIVE_POIS_MASTERY);
                damage.pois_len = flight.stat(cstat::POISONLENGTH);
                let count = flight.stat(cstat::POISON_COUNT);
                if count > 1 {
                    damage.pois_len /= count;
                }
            }
            etype::BURNING => {
                damage.burn = roll(flight, cstat::BURNINGMIN, cstat::BURNINGMAX, cstat::PASSIVE_FIRE_MASTERY);
                damage.burn_len = flight.stat(cstat::FIRELENGTH);
            }
            etype::FREEZE => {
                damage.cold = roll(flight, cstat::COLDMINDAM, cstat::COLDMAXDAM, cstat::PASSIVE_COLD_MASTERY);
                damage.frz_len = flight.stat(cstat::COLDLENGTH);
            }
            _ => self.unported(flight.owner, "MissilesCalculateElementalDamage element"),
        }
    }

    /// The area dispatch succeeds independently of how many targets take damage.
    pub(super) fn apply_area_damage(&mut self, owner: UnitId, at: (i32, i32), radius: i32, damage: &Damage) -> bool {
        self.apply_filtered_area_damage(owner, at, radius, damage, 0)
    }

    pub(super) fn apply_filtered_area_damage(&mut self, owner: UnitId, at: (i32, i32), radius: i32, damage: &Damage, flags: u32) -> bool {
        if registered_actor(self.st, owner).is_some() {
            self.apply_area_damage_from(AreaSource::Actor { unit: owner, at }, radius, damage, flags);
        }
        true
    }

    pub(super) fn apply_area_damage_from(&mut self, source: AreaSource, radius: i32, damage: &Damage, flags: u32) {
        let flags = if flags == 0 { 0x8583 } else { flags };
        self.apply_area_effect_from(source, radius, flags, false, |ctx, target| {
            let Some(owner) = source.attacker(ctx.st) else { return false };
            let mut copy = damage.clone();
            ctx.apply_damage_to_target(owner, target, &mut copy);
            true
        });
    }

    /// Only monster attackers with a critical chance can trigger critical damage here.
    pub(crate) fn apply_damage_to_target(&mut self, owner: UnitId, target: UnitId, damage: &mut Damage) {
        if damage.result_flags == 0 {
            return;
        }
        let expansion = i32::from(self.st.rules.expansion);
        let flags = hit::check_block_and_evasion(self, owner, target, true, false, expansion);
        if flags & 2 != 0 {
            damage.result_flags |= 0x100;
        }
        if flags & 4 != 0 {
            damage.result_flags |= 0x80;
        }
        if flags & 0x10 != 0 {
            damage.result_flags |= 0x8000;
        }
        if flags & 1 != 0 {
            damage.result_flags |= 0x10;
        }
        if flags != 0 {
            damage.result_flags &= 0xFFFE;
        }
        if damage.result_flags & 1 != 0 && !self.u(target).state(STATE_UNINTERRUPTABLE) {
            damage.result_flags |= 4;
        }
        crate::monster::damage::apply_damage_critical(self, owner, target, damage);
        if damage.result_flags & 1 != 0 {
            self.apply_damage_to_unit(owner, target, damage, true);
        }
        self.get_hit_calculation(owner, target, damage);
        let frame = self.now();
        self.log(Event::Hit { frame, attacker: owner, victim: target, result: damage.result_flags, damage: damage.dmg_total, hit_class: damage.hit_class });
    }

    /// Apply missile damage effects after the initial damage calculation.
    pub(super) fn missile_damage_function(&mut self, flight: &mut Flight, row: &MissileRow, target: UnitId, damage: &mut Damage) {
        match row.srv_dmg_func {
            15 if self.st.rules.native_d2r && row.native && row.etype == etype::MAGIC => {
                self.bolt_damage(flight, row, target, damage);
            }
            // Echo damage shares the post-block weapon-copy path with mirrored arrows.
            16 if self.st.rules.native_d2r && skill_warlock_weapon::echo_missile(flight.skill, row) => {
                damage.hit_flags |= row.hit_flags as i32;
            }
            1 => {
                // Convert 1 to 100 percent of physical damage to the missile's element.
                let mut pct = self.eval_missile_calc(flight.owner, Some(&mut flight.seed), row.dmg_calc1, row, flight.level);
                if pct <= 0 {
                    return;
                }
                pct = pct.min(100);
                let phys = damage.phys;
                let moved = apply_percent(phys, pct, 100).min(phys);
                damage.phys = phys - moved;
                add_elemental_bonus(damage, row.etype, moved);
            }
            2 => {
                // Scale cold length by nonnegative `dParam1` percent into freeze length, then
                // clear cold length.
                let len = flight.stat(cstat::COLDLENGTH);
                damage.frz_len = apply_percent(len, row.d_param[0].max(0), 100);
                damage.cold_len = 0;
            }
            3 => {
                // Compare the low seven bits of the missile roll with `dParam1`.
                if ((flight.seed.draw() & 0x7F) as i32) < row.d_param[0] {
                    damage.result_flags |= 0x4000;
                }
            }
            5 => self.elemental_bonus_vs_undead_demon(flight, row, target, damage),
            4 => {
                // Move cold length to freeze length.
                damage.frz_len = damage.cold_len;
                damage.cold_len = 0;
            }
            12 => {
                // Clear the previous element and combine a fresh roll with the converted share of
                // physical damage.
                let pct = self.eval_missile_calc(flight.owner, Some(&mut flight.seed), row.dmg_calc1, row, flight.level);
                if pct <= 0 {
                    return;
                }
                let moved = apply_percent(damage.phys, pct.min(100), 100).min(damage.phys);
                let rolled = self.calculate_elemental_damage(flight, row);
                let value = match row.etype {
                    0 => rolled.phys,
                    etype::FIRE => rolled.fire,
                    etype::LIGHTNING => rolled.ltng,
                    etype::MAGIC => rolled.mag,
                    etype::COLD => rolled.cold,
                    etype::POISON => rolled.pois,
                    _ => 0,
                };
                clear_damage_struct(damage, row.etype);
                // The lengths the roll wrote that the clear keeps.
                match row.etype {
                    etype::COLD => damage.cold_len = rolled.cold_len,
                    etype::POISON => damage.pois_len = rolled.pois_len,
                    _ => {}
                }
                add_elemental_bonus(damage, row.etype, moved + value);
            }
            // Blades of Ice copies cold length to freeze length.
            10 => damage.frz_len = damage.cold_len,
            _ => {
                if !self.druid_damage_function(flight, row, damage, Some(target))
                    && !self.extra_damage_function(flight, row, target, damage)
                {
                    self.unported(flight.owner, "Missile server damage function");
                }
            }
        }
    }
}
<<<<<<< HEAD
=======

#[cfg(test)]
mod gate_tests {
    use super::*;
    use crate::RuntimeProfile;
    use crate::monster::live::Area;
    use crate::monster::live_tests::kill_award_area;

    const PLAYER: UnitId = 0;
    const ZOMBIE: UnitId = 2;
    const MANA: i32 = 100 << 8;
    const PROFILES: [(RuntimeProfile, bool); 3] = [
        (RuntimeProfile::d2r34_vanilla(), true),
        (RuntimeProfile::d2r34_classic_113c(), true),
        (RuntimeProfile::legacy_114d(), false),
    ];

    fn row(srvstfunc: i32, srvdofunc: i32) -> SkillRow {
        SkillRow { native: true, flags: 0x400, srvstfunc, srvdofunc, srvmissile: [-1; 4], delay: -1, global_delay: -1, ..Default::default() }
    }

    fn area(profile: RuntimeProfile, rows: &[(usize, SkillRow)], skill_code: &[u8]) -> Area {
        let mut area = kill_award_area();
        area.st.rules.runtime_profile = profile;
        area.st.rules.states.flags.resize(186, 0);
        let mut skills = vec![SkillRow::default(); rows.iter().map(|&(id, _)| id).max().unwrap_or(0) + 1];
        for &(id, row) in rows {
            skills[id] = row;
            area.st.combat.set_player_skill(PLAYER, id as i32, 1);
        }
        area.st.combat.rules = Some(CombatRules { skills: skills.into(), skill_code: skill_code.to_vec().into(), ..Default::default() });
        area.st.units[PLAYER as usize].set(cstat::MANA, MANA);
        area
    }

    fn unported(area: &Area) -> usize {
        area.st.events.iter().filter(|event| matches!(event, Event::Unported { .. })).count()
    }

    #[test]
    fn warlock_start_dispatch_follows_added_content_not_the_d2r34_mechanics() {
        for (profile, routed) in PROFILES {
            // A routed demon or Bind start refuses without a pet type or target; a null start function of an unrouted row succeeds.
            let rows = [(373, row(0, 56)), (382, row(0, 158)), (375, row(0, 155))];
            let mut area = area(profile, &rows, &[]);
            area.with_ctx(|ctx| {
                for skill in [373, 382, 375] {
                    assert_eq!(ctx.srv_start_skill(PLAYER, skill), !routed, "{profile} skill {skill}");
                    assert_eq!(ctx.start_item_effect_skill(PLAYER, skill, 1), !routed, "{profile} item effect {skill}");
                }
            });
        }
    }

    #[test]
    fn warlock_do_dispatch_follows_added_content_not_the_d2r34_mechanics() {
        let rows = [(382, row(64, 158)), (400, row(0, 157)), (384, row(0, 165)), (375, row(0, 155)), (419, row(0, 56))];
        for (profile, routed) in PROFILES {
            let mut area = area(profile, &rows, &[]);
            for (skill, func) in [(382, 158), (400, 157), (384, 165), (375, 155)] {
                let before = unported(&area);
                assert!(!area.with_ctx(|ctx| ctx.dispatch_srvdofunc(PLAYER, skill, 1, func)), "{profile} skill {skill}");
                // A routed Warlock handler refuses this bare row; an unrouted one reaches the unported fallback.
                assert_eq!(unported(&area) - before, usize::from(!routed), "{profile} skill {skill} func {func}");
            }
        }
    }

    #[test]
    fn start_slot_71_refuses_without_mana_do_or_hit() {
        let refusing = row(71, 2);
        for profile in [RuntimeProfile::d2r34_vanilla(), RuntimeProfile::d2r34_classic_113c()] {
            let mut area = area(profile, &[(7, SkillRow { mana: 4, startmana: 4, ..refusing }), (8, SkillRow { mana: 4, ..row(0, 2) })], &[]);
            area.with_ctx(|ctx| {
                ctx.um(PLAYER).target = Some(ZOMBIE);
                assert!(!ctx.srv_start_skill(PLAYER, 7), "{profile}");
                assert!(!ctx.start_item_effect_skill(PLAYER, 7, 1), "{profile}");
                // The same row with a null start function does start, so the refusal above is the slot's.
                assert!(ctx.srv_start_skill(PLAYER, 8), "{profile}");
            });
            let spent = MANA - area.st.units[PLAYER as usize].stat(cstat::MANA);
            assert_eq!(spent, 0, "{profile}: no mana spent by the refused start");
            assert!(!area.st.combat.do_done.contains(&PLAYER), "{profile}: no do function");
            assert!(area.st.combat.flights.is_empty(), "{profile}: no missile");
            assert!(area.st.events.iter().all(|event| !matches!(event, Event::Hit { .. })), "{profile}: no hit");
        }
    }

    #[test]
    fn start_slot_71_is_a_d2r_schema_slot_only() {
        let legacy = SkillRow { native: false, ..row(71, 0) };
        let mut area = area(RuntimeProfile::legacy_114d(), &[(7, legacy)], &[]);
        assert!(area.with_ctx(|ctx| ctx.srv_start_skill(PLAYER, 7)));
    }

    #[test]
    fn frenzy_start_slot_67_is_table_driven_under_classic_rules() {
        let frenzy = SkillRow { mana: 4, minmana: 4, ..row(67, 9) };
        let legacy = RuntimeProfile::new(crate::DataProfile::Legacy114d, crate::GameRules::Classic113cExtended);
        for profile in [RuntimeProfile::d2r34_classic_113c(), legacy, RuntimeProfile::d2r34_vanilla()] {
            let mut area = area(profile, &[(50, frenzy)], &[]);
            area.with_ctx(|ctx| {
                assert!(!ctx.srv_start_skill(PLAYER, 50), "{profile}: not the current skill");
                assert_eq!(ctx.u(PLAYER).stat(cstat::MANA), MANA, "{profile}: a refused start is free");
                ctx.st.combat.current_skill.insert(PLAYER, 50);
                assert!(ctx.srv_start_skill(PLAYER, 50), "{profile}");
                assert_eq!(MANA - ctx.u(PLAYER).stat(cstat::MANA), 4 * 256, "{profile}");
                assert!(ctx.start_item_effect_skill(PLAYER, 50, 1), "{profile}");
            });
            assert_eq!(unported(&area), 0, "{profile}");
        }
    }

    /// The delay column is the global delay under the classic rules: 245 frames block every delayed cast, with no per-skill cooldown.
    #[test]
    fn global_delay_245_frames_under_classic_113c_uses_the_skill_delay_state_only() {
        let delayed = SkillRow { delay: 0, global_delay: 4, ..row(0, 2) };
        let code = [8, 245, 0, 0, 8, 100, 0, 0];
        let mut classic = area(RuntimeProfile::d2r34_classic_113c(), &[(7, delayed)], &code);
        classic.with_ctx(|ctx| {
            ctx.finish_skill_action(PLAYER, 7, 1, delayed, true);
            let now = ctx.now() as i32;
            let list = ctx.u(PLAYER).states.by_state(STATE_SKILLDELAY).expect("skill delay list");
            assert_eq!(ctx.u(PLAYER).states.lists[list].timeout, now + 245);
            assert!(!ctx.u(PLAYER).state(STATE_COOLDOWN));
            assert!(ctx.u(PLAYER).state(STATE_SKILLDELAY));
            assert_eq!(ctx.skill_calc_value(PLAYER, 0, 7, 1), 245);
            assert_eq!(ctx.can_use_skill(PLAYER, 7), can_use::CANUSE_DELAY);
        });
        let mut native = area(RuntimeProfile::d2r34_vanilla(), &[(7, delayed)], &code);
        native.with_ctx(|ctx| {
            ctx.finish_skill_action(PLAYER, 7, 1, delayed, true);
            let now = ctx.now() as i32;
            let list = ctx.u(PLAYER).states.by_state(STATE_SKILLDELAY).expect("skill delay list");
            assert_eq!(ctx.u(PLAYER).states.lists[list].timeout, now + 100);
            assert!(ctx.u(PLAYER).state(STATE_COOLDOWN));
        });
    }

    #[test]
    fn offhand_throwable_matching_itypea_passes_ammo_check_and_consumes_offhand() {
        const ITYPE_SWORD: i32 = 30;
        const ITYPE_TAXE: i32 = 43;
        const ITYPE_JAVE: i32 = 44;
        let throw_row = SkillRow {
            flags: 0x400 | 1,
            itypea1: ITYPE_TAXE,
            srvstfunc: 4,
            srvdofunc: 2,
            ..row(4, 2)
        };
        let plain_throw = SkillRow { flags: 0x400 | 1, itypea1: 0, srvstfunc: 4, srvdofunc: 2, ..row(4, 2) };
        let mut a = area(RuntimeProfile::d2r34_classic_113c(), &[(7, throw_row), (8, plain_throw)], &[]);
        let sword = Equipped {
            guid: 101,
            profile: WeaponProfile { types: vec![ITYPE_WEAPON, ITYPE_SWORD], ..Default::default() },
            ..Default::default()
        };
        let taxe = |qty| Equipped {
            guid: 102,
            profile: WeaponProfile { throwable: true, stackable: true, types: vec![ITYPE_WEAPON, ITYPE_TAXE], ..Default::default() },
            stats: [(cstat::QUANTITY, qty)].into(),
            ..Default::default()
        };
        let jave = Equipped {
            guid: 103,
            profile: WeaponProfile { throwable: true, stackable: true, types: vec![ITYPE_WEAPON, ITYPE_JAVE], ..Default::default() },
            stats: [(cstat::QUANTITY, 9)].into(),
            ..Default::default()
        };

        a.st.combat.arms.insert(PLAYER, Arms { weapon: Some(sword.clone()), other: Some(taxe(5)), ..Default::default() });
        a.with_ctx(|ctx| {
            assert!(ctx.srv_start_skill(PLAYER, 7));
            ctx.finish_skill_action(PLAYER, 7, 1, throw_row, true);
            assert_eq!(ctx.st.combat.arms[&PLAYER].other.as_ref().unwrap().stat(cstat::QUANTITY), 4);
            assert!(!ctx.srv_start_skill(PLAYER, 8));
        });

        a.st.combat.arms.insert(PLAYER, Arms { weapon: Some(sword), other: Some(taxe(0)), ..Default::default() });
        assert!(!a.with_ctx(|ctx| ctx.srv_start_skill(PLAYER, 7)));

        a.st.combat.arms.insert(PLAYER, Arms { weapon: Some(jave.clone()), other: Some(taxe(6)), ..Default::default() });
        a.with_ctx(|ctx| {
            assert!(ctx.srv_start_skill(PLAYER, 7));
            ctx.finish_skill_action(PLAYER, 7, 1, throw_row, true);
            assert_eq!(ctx.st.combat.arms[&PLAYER].weapon.as_ref().unwrap().stat(cstat::QUANTITY), 9);
            assert_eq!(ctx.st.combat.arms[&PLAYER].other.as_ref().unwrap().stat(cstat::QUANTITY), 5);
        });

        // Mismatched mainhand javelin with no matching offhand must NOT validate or consume mainhand.
        a.st.combat.arms.insert(PLAYER, Arms { weapon: Some(jave.clone()), other: None, ..Default::default() });
        a.with_ctx(|ctx| {
            assert!(!ctx.srv_start_skill(PLAYER, 7));
            ctx.finish_skill_action(PLAYER, 7, 1, throw_row, true);
            assert_eq!(ctx.st.combat.arms[&PLAYER].weapon.as_ref().unwrap().stat(cstat::QUANTITY), 9);
        });

        // Broken matching mainhand falls back to usable matching offhand.
        let mut broken_taxe = taxe(4);
        broken_taxe.guid = 104;
        broken_taxe.broken = true;
        a.st.combat.arms.insert(PLAYER, Arms { weapon: Some(broken_taxe), other: Some(taxe(6)), ..Default::default() });
        a.with_ctx(|ctx| {
            assert!(ctx.srv_start_skill(PLAYER, 7));
            ctx.finish_skill_action(PLAYER, 7, 1, throw_row, true);
            assert_eq!(ctx.st.combat.arms[&PLAYER].weapon.as_ref().unwrap().stat(cstat::QUANTITY), 4);
            assert_eq!(ctx.st.combat.arms[&PLAYER].other.as_ref().unwrap().stat(cstat::QUANTITY), 5);
        });

        // Sparse itypea ([0, ITYPE_TAXE, 0]) and exclusion-only etypea ([0, ITYPE_JAVE]) via skill_rules.
        use crate::item::ground::{Loot, LootData};
        use crate::item::skill_select::SkillRule;
        use crate::item::tables::ItemTables;
        let mut loot_data = LootData::new(ItemTables::synthetic(Vec::new(), Vec::new(), Vec::new()));
        loot_data.skill_rules = vec![SkillRule::default(); 10];
        loot_data.skill_rules[7].itypea = [0, ITYPE_TAXE as i16, 0];
        loot_data.skill_rules[8].etypea = [0, ITYPE_JAVE as i16];
        a.st.loot = Some(Loot::new(std::sync::Arc::new(loot_data), 1));
        a.st.combat.arms.insert(PLAYER, Arms { weapon: Some(jave), other: Some(taxe(3)), ..Default::default() });
        a.with_ctx(|ctx| {
            assert!(ctx.srv_start_skill(PLAYER, 7));
            ctx.finish_skill_action(PLAYER, 7, 1, throw_row, true);
            assert_eq!(ctx.st.combat.arms[&PLAYER].weapon.as_ref().unwrap().stat(cstat::QUANTITY), 9);
            assert_eq!(ctx.st.combat.arms[&PLAYER].other.as_ref().unwrap().stat(cstat::QUANTITY), 2);

            assert!(ctx.srv_start_skill(PLAYER, 8));
            ctx.finish_skill_action(PLAYER, 8, 1, plain_throw, true);
            assert_eq!(ctx.st.combat.arms[&PLAYER].weapon.as_ref().unwrap().stat(cstat::QUANTITY), 9);
            assert_eq!(ctx.st.combat.arms[&PLAYER].other.as_ref().unwrap().stat(cstat::QUANTITY), 1);
        });
    }

    #[test]
    fn search_enemy_xy_acquires_closest_attackable_hostile_in_reach_on_point_cast() {
        use crate::egress::frame::{Client, Game};
        use crate::egress::vitals::PlayerVitals;
        use crate::monster::live::{PlayerSpec, SpawnSpec};
        use crate::monster::live_tests::fixture_rules;

        let strike = SkillRow {
            flags: 0x400 | (1 << 20) | SKILL_FLAG_SEARCH_ENEMY_XY,
            anim: pmode::ATTACK1 as i32,
            srvstfunc: 6,
            srvdofunc: 2,
            ..row(6, 2)
        };
        let no_search = SkillRow { flags: 0x400 | (1 << 20), anim: pmode::ATTACK1 as i32, ..strike };
        let mut rules = fixture_rules();
        rules.runtime_profile = RuntimeProfile::d2r34_classic_113c();
        rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
        let client_at = |client_no: i32, guid: u32, pos: (u32, u32)| Client {
            client_no,
            guid,
            room: Some(0),
            level: 1,
            party_id: 0xFFFF,
            unit: Some(PlayerVitals { position: pos, max_mana: MANA, mana: MANA, ..PlayerVitals::default() }),
            ..Client::default()
        };
        let game = Game {
            clients: vec![client_at(1, 10, (100, 100)), client_at(2, 11, (101, 100))],
            ..Game::default()
        };
        let spec = |client: usize| PlayerSpec {
            client,
            strength: 20,
            dexterity: 25,
            armor_class: 0,
            tohit: 0,
            tohit_factor: 5,
            seed: (0, 50),
            vitality: 20,
            energy: 15,
            stats: &[],
        };
        let spawns = [
            SpawnSpec { guid: 1001, x: 101, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None },
            SpawnSpec { guid: 1002, x: 99, y: 100, seed: (3, 4), room: 0, class: None, creation_level: None },
        ];
        let mut a = Area::new(rules, &game, &[spec(0), spec(1)], &spawns);
        let mut skills = vec![SkillRow::default(); 9];
        skills[7] = strike;
        skills[8] = no_search;
        a.st.combat.rules = Some(CombatRules { skills: skills.into(), ..Default::default() });
        a.st.combat.set_player_skill(PLAYER, 7, 1);
        a.st.combat.set_player_skill(PLAYER, 8, 1);
        a.st.units[PLAYER as usize].set(cstat::MANA, MANA);
        a.st.combat.left_skill.insert(PLAYER, 7);
        a.st.combat.arms.insert(PLAYER, Arms::default());

        a.player_skill_at(&game, 0, 102, 100);
        assert_eq!(a.st.units[PLAYER as usize].target, Some(2));
        assert_eq!(a.st.units[PLAYER as usize].mode, pmode::ATTACK1);
        assert!(!a.st.units[PLAYER as usize].combat_queue.is_empty());

        a.st.units[PLAYER as usize].target = None;
        a.st.units[PLAYER as usize].mode = pmode::NEUTRAL;
        a.player_skill_at(&game, 0, 98, 100);
        assert_eq!(a.st.units[PLAYER as usize].target, Some(3));

        a.st.units[PLAYER as usize].target = None;
        a.st.units[PLAYER as usize].mode = pmode::NEUTRAL;
        a.st.combat.left_skill.insert(PLAYER, 8);
        a.player_skill_at(&game, 0, 102, 100);
        assert_eq!(a.st.units[PLAYER as usize].target, None);
        assert_eq!(a.st.units[PLAYER as usize].mode, pmode::NEUTRAL);

        a.st.combat.left_skill.insert(PLAYER, 7);
        a.st.units[2].pos = (112, 100);
        a.st.units[3].pos = (112, 100);
        a.player_skill_at(&game, 0, 112, 100);
        assert_eq!(a.st.units[PLAYER as usize].target, None);
        assert_eq!(a.st.units[PLAYER as usize].mode, pmode::NEUTRAL);

        a.player_skill_at(&game, 0, 101, 100);
        assert_eq!(a.st.units[PLAYER as usize].target, None);

        a.st.units[2].pos = (101, 100);
        a.st.units[2].mode = mode::DEAD;
        a.player_skill_at(&game, 0, 101, 100);
        assert_eq!(a.st.units[PLAYER as usize].target, None);

        a.st.units[2].mode = mode::NEUTRAL;
        a.st.combat.pal.unselectable.insert(2);
        a.player_skill_at(&game, 0, 101, 100);
        assert_eq!(a.st.units[PLAYER as usize].target, None);
        a.st.combat.pal.unselectable.remove(&2);

        a.st.units[2].pos = (102, 100);
        *a.st.map.cell_at_mut(101, 100).unwrap() |= 0x804;
        a.player_skill_at(&game, 0, 102, 100);
        assert_eq!(a.st.units[PLAYER as usize].target, None);
    }
}

>>>>>>> 117c959 (skills: fix P1 cursor aim, classic start/stop gates, state guards, calc modes, passive slots, morphs and regen)
#[cfg(test)]
mod reassigned_skill_tests {
    use super::*;
    use crate::monster::live::Area;
    use crate::monster::live_tests::kill_award_area;
    use crate::monster::tables::AnimData;

    const PLAYER: UnitId = 0;
    const ALLY: UnitId = 1;

    fn row(anim: i32, range: i32, srvstfunc: i32, srvdofunc: i32) -> SkillRow {
        SkillRow {
            native: true, flags: 0x400, anim, range, srvstfunc, srvdofunc, srvmissile: [-1; 4], passivestat: [-1; _],
            aurastate: -1, passivestate: -1, delay: -1, global_delay: -1, ..Default::default()
        }
    }

    fn area(rows: &[(usize, SkillRow)]) -> Area {
        let mut area = kill_award_area();
        area.st.rules.native_d2r = false;
        area.st.rules.states.flags.resize(186, 0);
        let mut skills = vec![SkillRow::default(); rows.iter().map(|&(id, _)| id).max().unwrap_or(0) + 1];
        for &(id, row) in rows {
            skills[id] = row;
            area.st.combat.set_player_skill(PLAYER, id as i32, 1);
        }
        let missiles = vec![MissileRow { range: 20, vel: 16, ..Default::default() }];
        area.st.combat.rules = Some(CombatRules { skills: skills.into(), missiles: missiles.into(), ..Default::default() });
        area.st.units[PLAYER as usize].class = 0;
        area
    }

    fn arms() -> Arms {
        Arms { attack: AnimRecord { frames: 0xA00, ..AnimRecord::default_record() }, ..Default::default() }
    }

    fn anim_data(name: &str, frames: u32) -> AnimData {
        let mut key = [0u8; 8];
        key[..name.len()].copy_from_slice(name.as_bytes());
        let hash = name.bytes().map(u32::from).sum::<u32>() & 0xFF;
        let mut bytes = Vec::new();
        for bucket in 0..256 {
            bytes.extend(u32::from(bucket == hash).to_le_bytes());
            if bucket == hash {
                bytes.extend(key);
                bytes.extend(frames.to_le_bytes());
                bytes.extend(256i32.to_le_bytes());
                bytes.extend([0u8; 144]);
            }
        }
        AnimData::parse(&bytes).unwrap()
    }

    #[test]
    fn attack2_skill_starts_with_its_record_or_the_attack1_record() {
        let present = format!("AMA2{}", WEAPON_CLASSES[0]);
        for (record, frames) in [(None, 0xA00), (Some("AMA1XXX"), 0xA00), (Some(present.as_str()), 0xC00)] {
            let mut area = area(&[(7, row(8, 0, 0, 0))]);
            area.st.combat.player_anim = record.map(|name| crate::monster::live::combat::item_bridge::PlayerAnim(anim_data(name, 0xC00).into()));
            area.with_ctx(|ctx| {
                ctx.start_skill(PLAYER, Some(2), 7, &arms());
                assert_eq!(ctx.u(PLAYER).mode, pmode::ATTACK2, "{record:?}");
                assert_eq!(ctx.u(PLAYER).anim.frame_count, frames << 8, "{record:?}");
            });
            assert!(!area.st.events.iter().any(|event| matches!(event, Event::Unported { .. })), "{record:?}");
        }
    }

    #[test]
    fn attack2_skill_runs_its_start_function() {
        let mut area = area(&[(7, row(8, 0, 71, 0))]);
        area.with_ctx(|ctx| {
            ctx.start_skill(PLAYER, Some(2), 7, &arms());
            assert_ne!(ctx.u(PLAYER).mode, pmode::ATTACK2, "the refusing start idles the caster");
        });
    }

    #[test]
    fn disguised_attack_uses_the_gfxclass_record() {
        let mut area = area(&[(7, row(7, 0, 0, 0))]);
        let rules = area.st.combat.rules.as_mut().unwrap();
        rules.monskill.transforms = vec![(97, 2, 1)];
        rules.monskill.player_forms.insert((1, 7, 0), AnimRecord { frames: 0x1100, ..AnimRecord::default_record() });
        area.with_ctx(|ctx| {
            ctx.set_state(PLAYER, 97, true);
            ctx.start_skill(PLAYER, Some(2), 7, &arms());
            assert_eq!(ctx.u(PLAYER).anim.frame_count, 0x1100 << 8);
        });
    }

    #[test]
    fn passive_refresh_applies_every_passive_slot() {
        let mut passive = SkillRow { passivestate: 97, ..row(10, 0, 0, 0) };
        for (k, stat) in passive.passivestat.iter_mut().enumerate() {
            *stat = 200 + k as i32;
        }
        let mut area = area(&[(7, passive)]);
        area.st.combat.rules.as_mut().unwrap().skill_code = vec![7, 100, 0].into();
        area.st.rules.states.stats.resize(256, Default::default());
        let mut unported = Vec::new();
        update_passive_skill_stats(&mut area.st, PLAYER, 7, &mut unported);
        let states = &area.st.units[PLAYER as usize].states;
        let list = &states.lists[states.by_state(97).unwrap()];
        for stat in passive.passivestat {
            assert_eq!(list.base(stat as u32), 100, "stat {stat}");
        }
    }

    #[test]
    fn javelin_recheck_follows_the_row_not_the_skill_id() {
        let stock = [(10, 5, 7), (14, 6, 2), (19, 7, 2), (24, 6, 11), (34, 10, 14)];
        for (id, start, func) in stock {
            let mut area = area(&[(id, SkillRow { srvmissile: [0, -1, -1, -1], ..row(7, 1, start, func) })]);
            area.st.combat.sorc.cursor.insert(PLAYER, (106, 102));
            area.with_ctx(|ctx| {
                assert!(ctx.classic_javelin_strike(PLAYER, id as i32), "stock skill {id}");
                ctx.spawn_missile_function(PLAYER, id as i32);
                assert!(ctx.st.combat.flights.is_empty(), "stock skill {id} needs a victim");
            });
        }
        for (id, reassigned) in [(24, SkillRow { srvmissile: [0, -1, -1, -1], ..row(7, 2, 0, 0) }), (34, row(10, 0, 0, 18))] {
            let mut area = area(&[(id, reassigned)]);
            area.st.combat.sorc.cursor.insert(PLAYER, (106, 102));
            area.with_ctx(|ctx| {
                assert!(!ctx.classic_javelin_strike(PLAYER, id as i32), "reassigned skill {id}");
                ctx.spawn_missile_function(PLAYER, id as i32);
                assert_eq!(ctx.st.combat.flights.len(), usize::from(id == 24), "reassigned skill {id}");
            });
        }
    }

    #[test]
    fn reassigned_paladin_ids_keep_a_cast_on_an_ally() {
        for (id, reassigned, kept) in [(96, row(10, 0, 0, 68), true), (111, row(10, 0, 0, 0), true), (96, row(7, 1, 29, 64), false)] {
            // Flag bit 20 makes the strike's mode-start check refuse an ally.
            let mut area = area(&[(id, SkillRow { flags: 0x10_0400, ..reassigned })]);
            area.with_ctx(|ctx| {
                assert_eq!(ctx.classic_paladin_melee(id as i32), !kept, "skill {id}");
                ctx.start_skill(PLAYER, Some(ALLY), id as i32, &arms());
                let mode = if kept { pmode::CAST } else { pmode::ATTACK1 };
                assert_eq!(ctx.u(PLAYER).mode == mode, kept, "skill {id}");
            });
        }
    }

    fn grant(area: &mut Area, state: u32, skill: u32) {
        let states = area.st.rules.states.clone();
        let player = &mut area.st.units[PLAYER as usize];
        let mut list = StatList::new(0, 0, player.kind, player.guid);
        list.state = state;
        list.skill = skill;
        player.states.attach(list);
        player.states.set(&states, state, true);
    }

    #[test]
    fn unit_view_separates_base_stats_from_state_bonuses() {
        use d2_tables::calc::{CalcKind, MapResolver, compile};
        let mut area = area(&[]);
        area.st.units[PLAYER as usize].set(stat::STRENGTH, 100);
        let mut list = StatList::new(0, 0, 0, 10);
        list.set_stat(stat::STRENGTH, 30, 0);
        area.st.units[PLAYER as usize].states.attach(list);
        let mut view = UnitView::new(&mut area.st, PLAYER);
        assert_eq!((view.base_stat(stat::STRENGTH), view.stat(stat::STRENGTH)), (100, 130));
        let resolver = MapResolver::default().stat("strength", stat::STRENGTH as i32);
        let rows = [SkillRow { native: true, ..Default::default() }];
        for (text, value) in [("stat('strength'.base)", 100), ("stat('strength'.accr)", 130), ("stat('strength'.mod)", 30)] {
            let code = compile(text.as_bytes(), CalcKind::Skills, &resolver).unwrap();
            assert_eq!(SkillCalc::new(&rows, &code, &mut view).calc(0, 0, 1), value, "{text}");
        }
    }

    #[test]
    fn holy_shield_needs_a_list_from_a_holy_shield_skill() {
        let poison = SkillRow { aurastate: 101, ..row(10, 0, 0, 17) };
        let holy_shield = SkillRow { aurastate: 101, ..row(10, 0, 36, 18) };
        for (skill, source, expected) in [(53, poison, false), (117, holy_shield, true)] {
            let mut area = area(&[(skill, source)]);
            grant(&mut area, 101, skill as u32);
            area.with_ctx(|ctx| {
                assert_eq!(ctx.has_holy_shield(PLAYER), expected, "skill {skill}");
                assert_eq!(ctx.holy_shield_defense_percent(PLAYER), 0, "skill {skill} without a shield");
            });
        }
        let mut bare = area(&[]);
        grant(&mut bare, 101, 0);
        bare.st.combat.rules = None;
        assert!(bare.with_ctx(|ctx| ctx.has_holy_shield(PLAYER)));
    }

    #[test]
    fn blaze_and_skeleton_mastery_states_need_a_granting_skill() {
        let shout = SkillRow { aurastate: 13, ..row(10, 0, 0, 17) };
        let blaze = SkillRow { aurastate: 13, srvmissile: [-1, 0, -1, -1], ..row(10, 0, 0, 23) };
        for (source, expected) in [(shout, false), (blaze, true)] {
            let mut area = area(&[(46, source)]);
            grant(&mut area, 13, 46);
            assert_eq!(area.with_ctx(|ctx| ctx.has_blaze(PLAYER)), expected);
        }
        let mastery = SkillRow { passivestate: 97, ..row(10, 0, 0, 0) };
        for (source, expected) in [(row(10, 0, 0, 0), false), (mastery, true)] {
            assert_eq!(area(&[(69, source)]).with_ctx(|ctx| ctx.grants_skeleton_mastery()), expected);
        }
    }

    #[test]
    fn sanctuary_state_comes_from_the_undead_damage_aura() {
        use crate::monster::defense::sanctuary_state_from_skills;
        let stance = SkillRow { aurastate: 47, ..row(10, 0, 0, 66) };
        let mut passivestat = [-1; _];
        passivestat[..2].copy_from_slice(&[122, 124]);
        let sanctuary = SkillRow { passivestat, ..stance };
        assert_eq!(sanctuary_state_from_skills(&[stance]), None);
        assert_eq!(sanctuary_state_from_skills(&[stance, sanctuary]), Some(47));
        assert_eq!(sanctuary_state_from_skills(&[]), Some(47));
    }
}
