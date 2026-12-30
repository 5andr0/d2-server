//! Skill formula evaluation, parameter lookup, damage scaling, accuracy and mana costs.

use super::tables::level_breakpoints;
use super::{SkillRow, cstat};
use crate::monster::hit::apply_percent;
use crate::seed::Seed;
/// Argument counts for min, max, rand, skill, miss, stat and sklvl.
pub(crate) const CALC_METHOD_ARGS: [u8; 7] = [2, 2, 2, 2, 2, 2, 3];
const STAT_PART_BASE: i32 = 1;
const STAT_PART_MOD: i32 = 2;

/// The `tohit` parameter reads attack rate.
const STAT_TOHIT: i32 = 19;
/// Stat lookup bound from the installed ItemStatCost rows.
const ITEMSTATCOST_ROWS: i32 = 359;
const NATIVE_ITEMSTATCOST_ROWS: i32 = 368;

/// Method calls and parameter reads for the formula evaluator.
pub(crate) trait CalcHost {
    /// The parameter callback (opcodes 4, 5, 6); the code is truncated to a byte by the
    /// callback's signature.
    fn param(&mut self, code: u8) -> i32;
    /// Method `index` of the table, called with the popped operands oldest first.
    fn method(&mut self, index: usize, a: i32, b: i32, c: i32) -> i32;
    /// The method's argument count, `None` past the table.
    fn arg_count(&self, index: usize) -> Option<u8>;
}

/// Evaluate stack bytecode. Opcodes 4 through 9 read parameters or signed literals at three
/// widths. Division by zero yields zero and nonpositive powers give one. Empty pops read zero and
/// full stacks drop pushes. Unknown opcodes return the top value, but running off the end returns
/// zero.
pub(crate) fn evaluate(code: &[u8], host: &mut impl CalcHost) -> i32 {
    let len = code.len();
    if len == 0 {
        return 0;
    }
    let mut stack = [0i32; 64];
    let mut n = 0usize;
    let pop = |stack: &[i32; 64], n: &mut usize| -> i32 {
        if *n == 0 {
            0
        } else {
            *n -= 1;
            stack[*n]
        }
    };
    let push = |stack: &mut [i32; 64], n: &mut usize, value: i32| {
        if *n < 64 {
            stack[*n] = value;
            *n += 1;
        }
    };
    let byte = |at: usize| code.get(at).copied().unwrap_or(0);
    let half = |at: usize| i16::from_le_bytes([byte(at), byte(at + 1)]);
    let word = |at: usize| i32::from_le_bytes([byte(at), byte(at + 1), byte(at + 2), byte(at + 3)]);
    let mut pc = 0usize;
    loop {
        let operand = pc + 1;
        let mut next = operand;
        match code[pc] {
            op @ (4 | 5 | 6 | 7 | 8 | 9) => {
                if operand >= len {
                    return 0;
                }
                let (value, size) = match op {
                    4 => (host.param(byte(operand)), 1),
                    5 => (host.param(half(operand) as u8), 2),
                    6 => (host.param(word(operand) as u8), 4),
                    7 => (i32::from(byte(operand) as i8), 1),
                    8 => (i32::from(half(operand)), 2),
                    _ => (word(operand), 4),
                };
                push(&mut stack, &mut n, value);
                next = operand + size;
            }
            1 => {
                let index = usize::from(byte(operand));
                next = operand + 1;
                match host.arg_count(index) {
                    Some(3) => {
                        let c = pop(&stack, &mut n);
                        let b = pop(&stack, &mut n);
                        let a = pop(&stack, &mut n);
                        let value = host.method(index, a, b, c);
                        push(&mut stack, &mut n, value);
                    }
                    Some(count @ 0..=2) => {
                        let (a, b) = match count {
                            2 => {
                                let b = pop(&stack, &mut n);
                                (pop(&stack, &mut n), b)
                            }
                            1 => (pop(&stack, &mut n), 0),
                            _ => (0, 0),
                        };
                        let value = host.method(index, a, b, 0);
                        push(&mut stack, &mut n, value);
                    }
                    _ => push(&mut stack, &mut n, 0),
                }
            }
            op @ 10..=20 => {
                let b = pop(&stack, &mut n);
                let a = pop(&stack, &mut n);
                let value = match op {
                    10 => i32::from(a < b),
                    11 => i32::from(a > b),
                    12 => i32::from(a <= b),
                    13 => i32::from(a >= b),
                    14 => i32::from(a == b),
                    15 => i32::from(a != b),
                    16 => a.wrapping_add(b),
                    17 => a.wrapping_sub(b),
                    18 => a.wrapping_mul(b),
                    19 if b == 0 => 0,
                    19 => a.wrapping_div(b),
                    _ if b > 0 => (1..b).fold(a, |acc, _| acc.wrapping_mul(a)),
                    _ => 1,
                };
                push(&mut stack, &mut n, value);
            }
            21 => {
                let a = pop(&stack, &mut n);
                push(&mut stack, &mut n, a.wrapping_neg());
            }
            22 => {
                let c = pop(&stack, &mut n);
                let b = pop(&stack, &mut n);
                let value = if n == 0 {
                    c
                } else {
                    n -= 1;
                    if stack[n] == 0 { c } else { b }
                };
                push(&mut stack, &mut n, value);
            }
            _ => return if n > 0 { stack[n - 1] } else { 0 },
        }
        pc = next;
        if pc >= len {
            return 0;
        }
    }
}

/// The unit side of the skill callbacks.
pub(crate) trait SkillUnit {
    fn stat(&self, id: u32) -> i32;
    /// The unit's own value without item or state bonuses (`stat('x'.base)`).
    fn base_stat(&self, id: u32) -> i32 {
        self.stat(id)
    }
    /// Base rank, including zero for an equipment grant. Absent skills return None.
    fn base_level(&self, skill: i32) -> Option<i32>;
    /// Skill level with item bonuses, zero if absent.
    fn total_level(&self, skill: i32) -> i32;
    fn seed(&mut self) -> &mut Seed;
    /// Attack rate used for to-hit queries.
    fn attack_rate(&self) -> i32;
    fn is_player(&self) -> bool;
    /// Formula offset for an additional native passive slot.
    fn extra_passive_calc(&self, _skill: i32, _slot: usize) -> Option<i32> {
        None
    }
    /// Resolve a missile parameter for the current unit.
    fn missile_special_param(&mut self, _missile_id: i32, _param_id: u8, _level: i32) -> i32 {
        0
    }
}

/// Scale from minimum to maximum with diminishing returns.
pub(crate) fn diminishing(level: i32, min: i32, max: i32) -> i32 {
    let value = (level * 0x6E / (level + 6)).wrapping_mul(max - min) / 100 + min;
    if value <= max { value } else { max }
}

/// Elemental duration increments change at levels 9 and 17.
fn length_breakpoints(level: i32, c: &[i32; 3]) -> i32 {
    if level > 0x10 {
        (level - 0x10) * c[2] + c[1] * 8 + c[0] * 7
    } else if level > 8 {
        (level - 8) * c[1] + c[0] * 7
    } else {
        (level - 1) * c[0]
    }
}

/// Tables and unit shared by one skill formula evaluation.
pub(crate) struct SkillCalc<'a, U: SkillUnit + ?Sized> {
    pub(crate) rows: &'a [SkillRow],
    /// Skill formula bytecode.
    pub(crate) code: &'a [u8],
    pub(crate) unit: &'a mut U,
    /// Callback codes and methods not modelled (logged by the caller).
    pub(crate) unported: Vec<&'static str>,
}

struct Frame<'c, 'a, U: SkillUnit + ?Sized> {
    calc: &'c mut SkillCalc<'a, U>,
    skill: i32,
    level: i32,
}

impl<U: SkillUnit + ?Sized> CalcHost for Frame<'_, '_, U> {
    fn param(&mut self, code: u8) -> i32 {
        self.calc.param(code, self.skill, self.level)
    }

    fn method(&mut self, index: usize, a: i32, b: i32, c: i32) -> i32 {
        match index {
            0 => a.min(b),
            1 => a.max(b),
            // Draw from the unit's seed.
            2 if a >= b => a,
            2 => (self.calc.unit.seed().draw_below(b.wrapping_sub(a).wrapping_add(1)) as i32).wrapping_add(a),
            // Evaluate another skill at its current level.
            3 => {
                let level = self.calc.unit.total_level(a);
                self.calc.param(b as u8, a, level)
            }
            // Look up a missile parameter.
            4 => self.calc.unit.missile_special_param(a, b as u8, self.level),
            // To-hit uses attack rate. Other stat reads use the stored combat value.
            5 => {
                let native = self.calc.rows.get(self.skill as usize).is_some_and(|row| row.native);
                let count = if native { NATIVE_ITEMSTATCOST_ROWS } else { ITEMSTATCOST_ROWS };
                if !(0..count).contains(&a) {
                    0
                } else if a == STAT_TOHIT {
                    self.calc.unit.attack_rate()
                } else if b == STAT_PART_BASE {
                    self.calc.unit.base_stat(a as u32)
                } else if b == STAT_PART_MOD {
                    self.calc.unit.stat(a as u32).wrapping_sub(self.calc.unit.base_stat(a as u32))
                } else {
                    self.calc.unit.stat(a as u32)
                }
            }
            // Evaluate a skill parameter at a calculated level.
            _ => {
                let inner = self.calc.param(b as u8, self.skill, self.level);
                self.calc.param(c as u8, a, inner)
            }
        }
    }

    fn arg_count(&self, index: usize) -> Option<u8> {
        CALC_METHOD_ARGS.get(index).copied()
    }
}

/// When enabled, wrap the weapon damage product before signed division by 128.
fn weapon_part(row: &SkillRow, weapon: Option<i32>) -> i32 {
    match weapon {
        Some(damage) if row.src_dam != 0 => ((row.src_dam as u32).wrapping_mul(damage as u32) as i32) / 128,
        _ => 0,
    }
}

impl<'a, U: SkillUnit + ?Sized> SkillCalc<'a, U> {
    pub(crate) fn new(rows: &'a [SkillRow], code: &'a [u8], unit: &'a mut U) -> Self {
        Self { rows, code, unit, unported: Vec::new() }
    }

    fn row(&self, skill: i32) -> Option<SkillRow> {
        usize::try_from(skill).ok().and_then(|i| self.rows.get(i)).copied()
    }

    /// A native missile retains the level of its linked skill even for a
    /// charged cast. Synergy skills use the owner's current ranks.
    pub(super) fn missile_skill_param(&mut self, linked: i32, level: i32, skill: i32, code: u8) -> i32 {
        let level = if linked == skill && self.rows.get(skill as usize).is_some_and(|r| r.native) {
            level
        } else {
            self.unit.total_level(skill)
        };
        self.param(code, skill, level)
    }

    /// Evaluate skill bytecode at the given offset. Out-of-range offsets return zero.
    pub(crate) fn calc(&mut self, offset: i32, skill: i32, level: i32) -> i32 {
        let Some(code) = usize::try_from(offset).ok().and_then(|o| self.code.get(o..)) else { return 0 };
        if code.is_empty() {
            return 0;
        }
        evaluate(code, &mut Frame { calc: self, skill, level })
    }

    /// Resolve a description parameter for a skill and level.
    pub(crate) fn param(&mut self, code: u8, skill: i32, level: i32) -> i32 {
        let Some(row) = self.row(skill) else { return 0 };
        let p = row.param;
        let linear = |a: i32, b: i32| if level <= 0 { 0 } else { (level - 1) * b + a };
        let diminished = |a: i32, b: i32| if level <= 0 { 0 } else { diminishing(level, a, b) };
        let mana = || (i32::from(row.lvlmana) * (level - 1) + i32::from(row.mana)) << (row.manashift & 31);
        let offset = match code {
            0 => return linear(p[0], p[1]),
            1 => return diminished(p[0], p[1]),
            2 => return linear(p[2], p[3]),
            3 => return diminished(p[2], p[3]),
            4 => return linear(p[4], p[5]),
            5 => return diminished(p[4], p[5]),
            6 => return linear(p[6], p[7]),
            // Apply diminishing returns without checking the level.
            7 => return diminishing(level, p[6], p[7]),
            8..=0xF => return p[usize::from(code - 8)],
            0x10 => return level,
            0x11 => return self.server_min_damage(skill, level, false) >> 8,
            0x12 => return self.server_max_damage(skill, level, false) >> 8,
            0x13 => return self.elemental_length(skill, level),
            0x14 => return self.calc_to_hit(skill, level),
            0x15 => return if level <= 0 { 0 } else { mana() >> 8 },
            0x16 => {
                return if level <= 0 {
                    0
                } else {
                    ((i32::from(row.lvlmana) * (level - 1) + i32::from(row.mana)) * 0x19 / 2) << (row.manashift & 31) >> 8
                };
            }
            0x17..=0x19 => {
                // Calculate the passive elemental bonus.
                if level <= 0 {
                    return 0;
                }
                let (min_stat, max_stat) = match code - 0x17 {
                    0 => (0x156, 0x159),
                    1 => (0x157, 0x15A),
                    _ => (0x158, 0x15B),
                };
                for i in 0..row.passivestat.len() {
                    if row.passivestat[i] == min_stat || row.passivestat[i] == max_stat {
                        return self.calc(row.passivecalc[i], skill, level);
                    }
                }
                return 0;
            }
            0x1A | 0x1D | 0x20 => {
                if level <= 0 {
                    return 0;
                }
                let Some(missile) = row.descmissile[usize::from(code - 0x1A) / 3] else { return 0 };
                return self.unit.missile_special_param(i32::from(missile), 0x13, level);
            }
            0x1B | 0x1E | 0x21 => {
                if level <= 0 {
                    return 0;
                }
                let Some(missile) = row.descmissile[usize::from(code - 0x1B) / 3] else { return 0 };
                return self.unit.missile_special_param(i32::from(missile), 0x14, level);
            }
            0x1C | 0x1F | 0x22 => {
                if level <= 0 {
                    return 0;
                }
                let Some(missile) = row.descmissile[usize::from(code - 0x1C) / 3] else { return 0 };
                return self.unit.missile_special_param(i32::from(missile), 0x15, level);
            }
            0x23..=0x25 => {
                let Some(missile) = row.descmissile[usize::from(code - 0x23)] else { return 0 };
                return self.unit.missile_special_param(i32::from(missile), 0x1C, level);
            }
            0x2B | 0x2D | 0x2F => {
                // Parameter groups start at 0x2b and contain three entries.
                if level <= 0 {
                    return 0;
                }
                let Some(missile) = row.descmissile[usize::from(code - 0x2B) / 3] else { return 0 };
                return self.unit.missile_special_param(i32::from(missile), 0x16, level);
            }
            0x2C | 0x2E | 0x30 => {
                // Parameter groups start at 0x2c and contain three entries.
                if level <= 0 {
                    return 0;
                }
                let Some(missile) = row.descmissile[usize::from(code - 0x2C) / 3] else { return 0 };
                return self.unit.missile_special_param(i32::from(missile), 0x17, level);
            }
            0x26 => return self.server_min_damage(skill, level, false),
            0x27 => return self.server_max_damage(skill, level, false),
            0x28 => return self.unit.stat(super::stat::LEVEL),
            0x29 => return self.unit.base_level(skill).unwrap_or(0),
            0x2A => return if level <= 0 { 0 } else { mana() },
            0x31 => return self.server_min_damage(skill, level, true) >> 8,
            0x32 => return self.server_max_damage(skill, level, true) >> 8,
            0x33 => return self.elemental_length(skill, level),
            0x34 => return self.server_min_damage(skill, level, true),
            0x35 => return self.server_max_damage(skill, level, true),
            0x36 => row.auralencalc,
            0x37..=0x3A => row.calc[usize::from(code - 0x37)],
            0x3B => row.aurarangecalc,
            0x3C..=0x41 => row.aurastatcalc[usize::from(code - 0x3C)],
            0x42..=0x46 => row.passivecalc[usize::from(code - 0x42)],
            0x47 => row.petmax,
            0x48 => row.skpoints,
            _ if !row.native => return 0,
            0x49 => return self.calc_min_damage(skill, level) >> 8,
            0x4A => return self.calc_max_damage(skill, level) >> 8,
            0x4B => return self.calc_min_damage(skill, level),
            0x4C => return self.calc_max_damage(skill, level),
            0x4D => return self.mastery_percent(row.etype, true),
            0x4E | 0x4F | 0x63 => {
                if level <= 0 {
                    return 0;
                }
                // Throwing pierce, no-consume chance and item requirements.
                let stat = match code {
                    0x4E => cstat::SKILL_PIERCE as i32,
                    0x4F => 206,
                    _ => 203,
                };
                let Some(i) = row.passivestat.iter().position(|&s| s == stat) else { return 0 };
                row.passivecalc[i]
            }
            0x50..=0x53 => return p[8 + usize::from(code - 0x50)],
            // Pairs 9/10 and 11/12 interleave the linear and diminishing codes.
            0x54..=0x57 => {
                let i = 8 + usize::from((code - 0x54) & !1);
                return if code & 1 == 0 { linear(p[i], p[i + 1]) } else { diminished(p[i], p[i + 1]) };
            }
            0x58..=0x59 => row.calc[4 + usize::from(code - 0x58)],
            0x5A..=0x62 => self.unit.extra_passive_calc(skill, usize::from(code - 0x5A)).unwrap_or(-1),
            0x64 => return self.unit.stat(363),
            0x65..=0x68 => row.calc[6 + usize::from(code - 0x65)],
            0x69..=0x70 => return p[12 + usize::from(code - 0x69)],
            // Pairs 13/14 through 19/20 have separate runs of four codes.
            0x71..=0x78 => {
                let i = 12 + 2 * usize::from((code - 0x71) % 4);
                return if code < 0x75 { linear(p[i], p[i + 1]) } else { diminished(p[i], p[i + 1]) };
            }
            0x79..=0x7E => {
                if level <= 0 {
                    return 0;
                }
                let i = usize::from(code - 0x79);
                let Some(missile) = row.descmissile[i / 2] else { return 0 };
                let damage = self.unit.missile_special_param(i32::from(missile), 0x16 + (i % 2) as u8, level);
                let bonus = apply_percent(damage, self.mastery_percent(row.etype, true), 100);
                return damage.wrapping_add(bonus) >> 8;
            }
            _ => return 0,
        };
        self.calc(offset, skill, level)
    }

    /// Apply the optional synergy percentage to the base value.
    fn sym_percent(&mut self, value: i32, offset: i32, skill: i32, level: i32) -> i32 {
        if offset == -1 {
            return value;
        }
        let percent = self.calc(offset, skill, level);
        if percent == 0 { value } else { value + apply_percent(value, percent, 100) }
    }

    /// Minimum physical damage without a weapon contribution. Use kick damage or the level-scaled
    /// minimum with synergy and hit shift.
    pub(crate) fn calc_min_damage(&mut self, skill: i32, level: i32) -> i32 {
        self.calc_min_damage_with(skill, level, None)
    }

    /// Add the weapon contribution before base minimum damage and synergy.
    pub(crate) fn calc_min_damage_with(&mut self, skill: i32, level: i32, weapon: Option<i32>) -> i32 {
        let Some(row) = self.row(skill) else { return 1 };
        if row.kick() {
            return self.kick_damage() / 4 << 8;
        }
        let base = weapon_part(&row, weapon) + level_breakpoints(level, &row.min_lev_dam) + row.min_dam;
        self.sym_percent(base, row.dmg_sym_per_calc, skill, level) << (row.hit_shift & 31)
    }

    /// Maximum physical damage without a weapon contribution.
    pub(crate) fn calc_max_damage(&mut self, skill: i32, level: i32) -> i32 {
        self.calc_max_damage_with(skill, level, None)
    }

    /// Apply the same weapon scaling as [`Self::calc_min_damage_with`] to the upper bound.
    pub(crate) fn calc_max_damage_with(&mut self, skill: i32, level: i32, weapon: Option<i32>) -> i32 {
        let Some(row) = self.row(skill) else { return 2 };
        if row.kick() {
            return self.kick_damage() / 3 * 0x100;
        }
        let base = weapon_part(&row, weapon) + level_breakpoints(level, &row.max_lev_dam) + row.max_dam;
        self.sym_percent(base, row.dmg_sym_per_calc, skill, level) << (row.hit_shift & 31)
    }

    /// Kick damage starts at strength plus dexterity minus 20 for players and three times level
    /// for other units. Clamp the result to at least one.
    fn kick_damage(&self) -> i32 {
        let value = if self.unit.is_player() {
            self.unit.stat(super::stat::DEXTERITY) + self.unit.stat(super::stat::STRENGTH) - 0x14
        } else {
            self.unit.stat(super::stat::LEVEL) * 3
        };
        value.max(1)
    }

    /// Scale minimum elemental damage by level and hit shift. Apply synergy above 0x100 or with a
    /// nonzero first increment, then mastery.
    pub(crate) fn server_min_damage(&mut self, skill: i32, level: i32, mastery: bool) -> i32 {
        let Some(row) = self.row(skill) else { return 0 };
        if level <= 0 {
            return 0;
        }
        let mut damage = (level_breakpoints(level, &row.e_min_lev) + row.emin) << (row.hit_shift & 31);
        if damage > 0x100 || row.e_min_lev[0] != 0 {
            damage = self.sym_percent(damage, row.e_dmg_sym_per_calc, skill, level);
        }
        if mastery {
            damage += apply_percent(damage, self.mastery_percent(row.etype, row.native), 100);
        }
        damage
    }

    /// Maximum elemental damage follows the minimum calculation without its 0x100 threshold.
    pub(crate) fn server_max_damage(&mut self, skill: i32, level: i32, mastery: bool) -> i32 {
        let Some(row) = self.row(skill) else { return 0 };
        if level <= 0 {
            return 0;
        }
        let mut damage = (level_breakpoints(level, &row.e_max_lev) + row.emax) << (row.hit_shift & 31);
        damage = self.sym_percent(damage, row.e_dmg_sym_per_calc, skill, level);
        if mastery {
            damage += apply_percent(damage, self.mastery_percent(row.etype, row.native), 100);
        }
        damage
    }

    fn mastery_percent(&self, etype: i32, native: bool) -> i32 {
        super::mastery_stat(etype, native).map_or(0, |stat| self.unit.stat(stat))
    }

    /// Add elemental duration increments before applying the length synergy.
    pub(crate) fn elemental_length(&mut self, skill: i32, level: i32) -> i32 {
        let Some(row) = self.row(skill) else { return 0 };
        if level <= 0 {
            return 0;
        }
        let length = row.elen + length_breakpoints(level, &row.e_lev_len);
        self.sym_percent(length, row.e_len_sym_per_calc, skill, level)
    }

    /// Evaluate `ToHitCalc` or use base accuracy plus the per-level increment.
    pub(crate) fn calc_to_hit(&mut self, skill: i32, level: i32) -> i32 {
        let Some(row) = self.row(skill) else { return 0 };
        if level <= 0 {
            return 0;
        }
        if row.to_hit_calc != -1 {
            return self.calc(row.to_hit_calc, skill, level);
        }
        (level - 1) * row.lev_to_hit + row.to_hit
    }
}

/// Scale mana cost by levels above one before applying the mana shift.
pub(crate) fn mana_cost(row: &SkillRow, level: i32) -> i32 {
    (i32::from(row.lvlmana) * (level - 1) + i32::from(row.mana)) << (row.manashift & 31)
}

#[cfg(test)]
mod stat_part_tests {
    use super::*;

    struct PartUnit(crate::seed::Seed);

    impl SkillUnit for PartUnit {
        fn stat(&self, id: u32) -> i32 {
            if id == 0 { 130 } else { 0 }
        }
        fn base_stat(&self, id: u32) -> i32 {
            if id == 0 { 100 } else { 0 }
        }
        fn base_level(&self, _skill: i32) -> Option<i32> {
            Some(1)
        }
        fn total_level(&self, _skill: i32) -> i32 {
            1
        }
        fn seed(&mut self) -> &mut Seed {
            &mut self.0
        }
        fn attack_rate(&self) -> i32 {
            5
        }
        fn is_player(&self) -> bool {
            true
        }
    }

    #[test]
    fn stat_part_selectors_read_total_base_and_added_values() {
        use d2_tables::calc::{CalcKind, MapResolver, compile};
        let resolver = MapResolver::default().stat("strength", 0);
        let rows = [SkillRow { native: true, ..Default::default() }];
        for (text, value) in [
            ("stat('strength'.accr)", 130),
            ("stat('strength'.base)", 100),
            ("stat('strength'.mod)", 30),
        ] {
            let code = compile(text.as_bytes(), CalcKind::Skills, &resolver).unwrap();
            let mut unit = PartUnit(Seed::from_words(1, 2));
            assert_eq!(SkillCalc::new(&rows, &code, &mut unit).calc(0, 0, 1), value, "{text}");
        }
    }
}
