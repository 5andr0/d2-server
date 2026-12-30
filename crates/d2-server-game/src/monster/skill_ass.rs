//! Assassin skill starts and effects, martial arts charges and finishers, kicks, summons,
//! conversion and missile patterns.

use super::*;
use crate::monster::live::EVENT_REMOVE_STATE;
use crate::monster::states::{Expire, StatList};
use crate::monster::ai::AiHost;
use crate::monster::damage;
use aura::list_stat;
use skill_druid::SummonRequest;
use summon::PetCast;
use crate::monster::ai::ModeChange;
use crate::monster::hit::apply_percent;

/// Valid target flag.
const UNITFLAG_ISVALIDTARGET: u32 = 8;
use skill_sor::{STAT_MODIFIER_LEVEL, STAT_MODIFIER_SKILL, missile_args};
use std::collections::BTreeMap;

const STAT_STRENGTH: u32 = 0;
const STAT_DEXTERITY: u32 = 2;
const STAT_LEVEL: u32 = 12;
const STAT_ITEM_MAXDAMAGE_PERCENT: u32 = 17;
const STAT_DAMAGEPERCENT: u32 = 25;
const STAT_ITEM_KICKDAMAGE: u32 = 137;
const STAT_CONVERSION_LEVEL: u32 = 176;
const STAT_CONVERSION_MAXHP: u32 = 177;
const STAT_ITEM_CHARGE_NOCONSUME: u32 = 200;
pub(crate) const STAT_PROGRESSIVE_TOHIT: u32 = 325;
const STAT_PASSIVE_FIRE_MASTERY: u32 = 329;

const STATE_INFERNO: u32 = 12;
const STATE_CONVERSION: u32 = 53;
const STATE_CONVERSION_SAVE: u32 = 109;

/// Bit 2 of the first states.txt flag byte marks progressive charge-up states.
const STATES_FLAG_PROGRESSIVE: u32 = 4;
/// Monsters lose `remhit` states on a damaging hit.
const STATES_FLAG_REMHIT: u32 = 6;
/// Upper bound for finisher function indices.
const SKILLSRVDOFUNCS_SIZE: i32 = 0xBF;
/// Phoenix Strike supplies the ring's `TargetX` through Param1 plus one.
const SKILL_ROYAL_STRIKE: usize = 280;
/// Only the chain lightning spiral sets `TargetX`.
const MISSILE_ROYALSTRIKE_CHAIN_LIGHTNING: i32 = 569;
/// Frame limit for ring and spiral missile paths.
const PATH_FRAMES: i32 = 0x4D;
/// Cold damage type.
const ETYPE_COLD: i32 = 4;
/// The area models all nearby cells as one room.
const STAT_MAXHP: u32 = stat::MAXHP;

/// The per-area Assassin state.
#[derive(Clone, Debug, Default)]
pub(crate) struct AssState {
    /// Remaining kicks, the claw strike index or Blade Fury's next frame.
    pub(crate) params: BTreeMap<(UnitId, i32), i32>,
    /// Trap and shadow spawn requests.
    pub(crate) summons: Vec<SummonRequest>,
    pub(crate) log: Vec<AssEvent>,
}

/// Assassin skill events recorded alongside packet output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AssEvent {
    /// A start (`st`) or do function returned.
    Skill { frame: u32, unit: UnitId, skill: i32, func: i32, ok: bool },
    /// Charge count after the hit.
    Charge { frame: u32, unit: UnitId, state: u32, charges: i32 },
    /// Charge count and effects triggered by a finisher.
    Release { frame: u32, unit: UnitId, skill: i32, charges: i32, funcs: Vec<i32>, roll: u32 },
    /// A kick's hit check and the physical damage it filled.
    Kick { frame: u32, unit: UnitId, target: UnitId, result: u16, phys: i32, knock: bool },
    /// A missile pattern: the function, the missile row and the cells.
    Missiles { frame: u32, unit: UnitId, func: i32, missile: i32, cells: Vec<(i32, i32)> },
    /// Cloak of Shadows / Mind Blast: the units the area callback touched.
    Area { frame: u32, unit: UnitId, func: i32, hits: i32 },
    /// Mind Blast's conversion roll on a target.
    Convert { frame: u32, caster: UnitId, target: UnitId, converted: bool },
    /// Dragon Flight's relocation.
    Flight { frame: u32, unit: UnitId, to: (i32, i32) },
    /// States removed from a damaged monster.
    ClearRemHit { frame: u32, unit: UnitId, states: Vec<u32> },
}

// Damage and missile pattern calculations.

/// Scale the first parameter pair by levels above one. Nonpositive levels give zero.
pub(crate) fn skill_range(row: &SkillRow, level: i32) -> i32 {
    if level <= 0 { 0 } else { (level - 1).wrapping_mul(row.param[1]).wrapping_add(row.param[0]) }
}

/// Scale parameters 5 and 6 by levels above one. Nonpositive levels give zero.
pub(crate) fn skill_param4(row: &SkillRow, level: i32) -> i32 {
    if level <= 0 { 0 } else { (level - 1).wrapping_mul(row.param[5]).wrapping_add(row.param[4]) }
}

/// Advance the generator using both halves of the previous product as its state.
fn seed_after(value: u64) -> Seed {
    let mut seed = Seed::from_words(value as u32, (value >> 32) as u32);
    seed.draw();
    seed
}

/// Restart the caster's seed at `(target x, 666)`. Use one point for count at most one or spread
/// below two. Otherwise draw x then y within the spread and discard points less than two cells
/// from the caster. Return the final seed.
pub(crate) fn scatter_points(caster: (i32, i32), target: (i32, i32), count: i32, spread: i32) -> (Seed, Vec<(i32, i32)>) {
    let mut seed = Seed::from_initial(target.0 as u32);
    if count <= 1 || spread < 2 {
        return (seed, vec![target]);
    }
    let mut points = Vec::new();
    for _ in 0..count {
        let x = (seed.draw_below(spread * 2) as i32).wrapping_add(target.0 - spread);
        let y = (seed.draw_below(spread * 2) as i32).wrapping_add(target.1 - spread);
        let (dx, dy) = (x - caster.0, y - caster.1);
        if dx * dx + dy * dy >= 4 {
            points.push((x, y));
        }
    }
    (seed, points)
}

/// do 39's points: a copy seed `(seedv, 666)`; `r * r` rolls of `r - draw_below(2r)` for x then
/// y, kept inside the circle.
pub(crate) fn circle_points(seedv: u32, target: (i32, i32), radius: i32) -> Vec<(i32, i32)> {
    let mut seed = Seed::from_initial(seedv);
    let r2 = radius.wrapping_mul(radius);
    let mut points = Vec::new();
    for _ in 0..r2.max(0) {
        let ox = radius - seed.draw_below(radius.wrapping_mul(2)) as i32;
        let oy = radius - seed.draw_below(radius.wrapping_mul(2)) as i32;
        if oy * oy + ox * ox <= r2 {
            points.push((target.0 + ox, target.1 + oy));
        }
    }
    points
}

/// do 41's missiles: a copy seed `(seedv, 666)`; per missile the first draw gives
/// `ox = d1 % 40 - 20`, the second `oy = d2 % 40 - 20` (`(0, 0)` becomes `(20, 0)`); `TargetX`
/// is the second draw and `TargetY` packs `oy << 16 | ox` (16 bits each).
pub(crate) fn burst_missiles(seedv: u32, count: i32) -> Vec<((i32, i32), u32, u32)> {
    let mut seed = Seed::from_initial(seedv);
    let mut out = Vec::new();
    for _ in 0..count.max(0) {
        let (low, high) = seed.words();
        let first = u64::from(low) * 0x6AC6_90C5 + u64::from(high);
        let mut ox = (first as u32 % 0x28) as i32 - 0x14;
        seed = seed_after(first);
        let mut oy = (seed.low() % 0x28) as i32 - 0x14;
        if ox == 0 && oy == 0 {
            ox = 0x14;
            oy = 0;
        }
        let packed = (u32::from(oy as u16) << 16).wrapping_add(u32::from(ox as u16));
        out.push(((ox, oy), seed.low(), packed));
    }
    out
}

/// Sample every `stride` positions around the 64-point ring, drawing one parameter per missile
/// from `(seedv, 666)`. Reject nonpositive strides to avoid an infinite loop.
pub(crate) fn ring_params(seedv: u32, stride: i32) -> Option<Vec<(usize, u32)>> {
    if stride <= 0 {
        return None;
    }
    let mut seed = Seed::from_initial(seedv);
    Some((0..64).step_by(stride as usize).map(|k| (k, seed.draw())).collect())
}

/// Map a 64-way direction to its octant.
fn octant(dir: u32) -> usize {
    (((dir & 0x3F) + 4) / 8 % 8) as usize
}

/// Start the missile seed at `(param, 666)`. The first draw chooses the turn and the second sets
/// the step to 2 through 4. Every 15 frames including frame zero, reverse the turn and redraw the
/// step. Move two cells per frame along the new octant and return the path and seed.
pub(crate) fn spiral_path(param: u32, start: (i32, i32), dir: u32, frames: i32) -> (Vec<(i32, i32)>, Seed) {
    const DX: [i32; 8] = [2, 2, 0, -2, -2, -2, 0, 2];
    const DY: [i32; 8] = [0, 2, 2, 2, 0, -2, -2, -2];
    let mut seed = Seed::from_initial(param);
    let mut dir = dir & 0xFF;
    let (low, high) = seed.words();
    let first = u64::from(low) * 0x6AC6_90C5 + u64::from(high);
    let mut turn: i32 = if first & 1 != 0 { 1 } else { -1 };
    seed = seed_after(first);
    let mut step = (seed.low() % 3 + 2) as i32;
    let (mut x, mut y) = start;
    let mut points = Vec::new();
    for frame in 0..frames.max(0) {
        dir = dir.wrapping_add(step.wrapping_mul(turn) as u32);
        let o = octant(dir);
        x += DX[o];
        y += DY[o];
        points.push((i32::from(x as u16), i32::from(y as u16)));
        if frame % 15 == 0 {
            turn = -turn;
            step = (seed.draw() % 3 + 2) as i32;
        }
    }
    (points, seed)
}

/// Apply `item_kickdamage` to both bounds and again with boots. Include boot damage and attribute
/// bonuses, floor `damagepercent` at -90 and keep maximum damage at least equal to minimum.
pub(crate) fn kick_damage(kick_stat: i32, boots: Option<&WeaponProfile>, strength: i32, dexterity: i32, damage_pct: i32, max_pct: i32) -> (i32, i32, i32) {
    let (mut min, mut max, mut pct) = (kick_stat, kick_stat, 0);
    if let Some(b) = boots {
        let bmin = b.min_dam + kick_stat;
        let mut bmax = b.max_dam + kick_stat;
        let mut bonus = 0;
        if b.str_bonus != 0 {
            bonus = apply_percent(strength, b.str_bonus, 100);
        }
        if b.dex_bonus != 0 {
            bonus += apply_percent(dexterity, b.dex_bonus, 100);
        }
        let value = (bonus + damage_pct).max(-0x5A);
        if bmin >= bmax {
            bmax = bmin;
        }
        pct += max_pct + value;
        min += bmin;
        max += bmax;
    }
    (min, max, pct)
}

/// Apply the percentage increase to a kick or skill bound.
fn plus_percent(value: i32, pct: i32) -> i32 {
    value.wrapping_add(apply_percent(value, pct, 100))
}

impl Ctx<'_> {
    /// Charge builders and finishers that use a skill animation, including
    /// the offhand swing selected by a dual-wielding player's basic Attack.
    pub(in crate::monster::live) fn classic_charge_attack(&self, id: i32) -> bool {
        !self.st.rules.native_d2r
            && (id == skill::LEFT_HAND_SWING || matches!(self.skill_row(id).srvdofunc, 34 | 35 | 42 | 46 | 50 | 52))
    }

    fn ass_log(&mut self, event: AssEvent) {
        self.st.combat.ass.log.push(event);
    }

    fn ass_param(&self, unit: UnitId, skill: i32) -> i32 {
        self.st.combat.ass.params.get(&(unit, skill)).copied().unwrap_or(0)
    }

    fn ass_set_param(&mut self, unit: UnitId, skill: i32, value: i32) {
        self.st.combat.ass.params.insert((unit, skill), value);
    }

    fn ass_valid_state(&self, state: i32) -> bool {
        state >= 0 && self.st.rules.states.valid(state as u32)
    }

    fn ass_valid_stat(&self, id: i32) -> bool {
        id >= 0 && (id as usize) < self.st.rules.states.stats.len()
    }

    fn skill_count(&self) -> i32 {
        self.combat_rules().map_or(0, |r| r.skills.len() as i32)
    }

    /// Charge-up states in states.txt order.
    pub(crate) fn charge_states(&self) -> Vec<u32> {
        let rules = &self.st.rules.states;
        (0..rules.flags.len() as u32).filter(|&s| rules.flag(s, STATES_FLAG_PROGRESSIVE)).collect()
    }

    pub(crate) fn has_charge_state(&self, unit: UnitId) -> bool {
        let states = &self.st.rules.states;
        self.u(unit).states.lists.iter().any(|list| {
            states.flag(list.state, STATES_FLAG_PROGRESSIVE) && self.u(unit).state(list.state) && self.charge_of(unit, list).is_some()
        })
    }

    fn ass_hit_check(&mut self, unit: UnitId, target: UnitId, tohit: i32, extra_range: i32) -> u16 {
        let expansion = i32::from(self.st.rules.expansion);
        hit::calculate_hit_check(self, unit, target, tohit, extra_range, expansion)
    }

    /// Roll a hit check unless the skill's result flags already force a hit,
    /// applying the remaining result flags only when the check lands.
    pub(crate) fn ass_missile_to_hit(
        &mut self,
        attacker: UnitId,
        target: UnitId,
        result_flags: u32,
        tohit: i32,
        damage: &mut Damage,
        extra_range: i32,
    ) -> u16 {
        if result_flags & 1 == 0 {
            damage.result_flags = self.ass_hit_check(attacker, target, tohit, extra_range);
            if damage.result_flags & 1 != 0 {
                damage.result_flags |= result_flags as u16;
            }
        } else {
            damage.result_flags = result_flags as u16;
        }
        damage.result_flags
    }

    /// Only the Dragon finishers bypass the attack rating roll while charged.
    fn dragon_hit_check(&mut self, unit: UnitId, target: UnitId, skill: i32, level: i32) -> u16 {
        let charged = self.st.rules.native_d2r && self.skill_row(skill).native && self.has_charge_state(unit);
        let tohit = (!charged).then(|| self.ass_to_hit(unit, skill, level).wrapping_add(self.u(unit).stat(STAT_PROGRESSIVE_TOHIT)));
        let expansion = i32::from(self.st.rules.expansion);
        hit::melee_hit_check(self, unit, target, tohit, 0, expansion)
    }

    fn ass_to_hit(&mut self, unit: UnitId, skill: i32, level: i32) -> i32 {
        self.skill_calc(unit, |c| c.calc_to_hit(skill, level))
    }

    /// A target can leave between strikes. Death alone keeps the unit registered,
    /// so a queued hit can still release its charges while the target is in reach.
    fn martial_target(&mut self, unit: UnitId) -> Option<UnitId> {
        if !self.st.rules.native_d2r && self.u(unit).kind == UNIT_PLAYER {
            self.get_target_ex(unit)
        } else {
            self.u(unit).target
        }
    }

    /// Find the queued attack against this target.
    fn ass_combat_entry(&self, attacker: UnitId, target: UnitId) -> Option<Damage> {
        self.u(attacker).combat_queue.iter().find(|e| e.target == target).map(|e| e.damage.clone())
    }

    /// Whether the monster is a hireling.
    pub(super) fn ass_is_hireling(&self, unit: UnitId) -> bool {
        self.is_hireling(unit)
    }

    /// Choose the critical hit or knockback calculation by target. Players and hirelings use
    /// index 3, bosses 2, uniques 1 and ordinary monsters 0. Dragon Talon uses 100 for ordinary
    /// monsters.
    fn calc_by_target_class(&mut self, target: UnitId, row: &SkillRow) -> (i32, bool) {
        if self.u(target).kind == UNIT_PLAYER || self.ass_is_hireling(target) {
            return (row.calc[3], true);
        }
        if AiHost::unit_is_marked_boss(self, target) {
            return (row.calc[2], true);
        }
        if HitHost::check_monster_type(self, target, 8) {
            return (row.calc[1], true);
        }
        (row.calc[0], false)
    }

    /// The level both class rolls use: `eff = target + lvl - target` (the same stat read twice)
    /// clamped to 1, replacing `lvl` only when below it.
    fn clamped_level(&self, target: UnitId, level: i32) -> i32 {
        let t = self.u(target).stat(STAT_LEVEL);
        let eff = t.wrapping_add(level).wrapping_sub(t);
        if eff.max(1) < level { eff.max(1) } else { level }
    }

    // ---- charge-up framework ----

    /// Use missile slot 1 by default. A progressive skill with an active charge list selects slot
    /// 1 through 3 by charge count.
    pub(crate) fn ass_charge_up_missile(&self, unit: UnitId, skill: i32) -> i32 {
        if skill < 0 || skill >= self.skill_count() {
            return -1;
        }
        let row = self.skill_row(skill);
        if !row.progressive() || !self.ass_valid_state(row.aurastate) || !self.ass_valid_stat(row.aurastat[0]) {
            return row.srvmissile[1];
        }
        let Some(index) = self.u(unit).states.by_state(row.aurastate as u32) else { return row.srvmissile[1] };
        let charges = list_stat(&self.u(unit).states.lists[index], row.aurastat[0] as u32);
        row.srvmissile[charges.clamp(1, 3) as usize]
    }

    /// Use the first progressive calculation by default. Active charges select the corresponding
    /// calculation, capped at three.
    pub(crate) fn charge_up_calc(&mut self, unit: UnitId, skill: i32, level: i32) -> i32 {
        if skill < 0 || skill >= self.skill_count() {
            return 0;
        }
        let row = self.skill_row(skill);
        let mut slot = 0;
        if row.progressive() && self.ass_valid_state(row.aurastate) && self.ass_valid_stat(row.aurastat[0])
            && let Some(index) = self.u(unit).states.by_state(row.aurastate as u32)
        {
            slot = list_stat(&self.u(unit).states.lists[index], row.aurastat[0] as u32).clamp(1, 3) as usize - 1;
        }
        self.skill_calc_value(unit, row.prgcalc[slot], skill, level)
    }

    /// Refresh the charge timer for `auralencalc` frames. A new charge raises the count up to
    /// three and adds the secondary aura stat before updating state and graphics.
    pub(crate) fn add_charge_up_stack(&mut self, unit: UnitId, skill: i32, level: i32, state: u32, stat_id: u32) {
        let row = self.skill_row(skill);
        let end = (self.now() as i32).wrapping_add(self.skill_calc_value(unit, row.auralencalc, skill, level));
        let index = match self.u(unit).states.by_state(state) {
            Some(index) => index,
            None => {
                let (kind, guid) = (self.u(unit).kind, self.u(unit).guid);
                let mut list = StatList::new(2, end, kind, guid);
                list.state = state;
                list.expire = Expire::ClearState;
                list.set_stat(STAT_MODIFIER_SKILL, skill, 0);
                list.set_stat(STAT_MODIFIER_LEVEL, level, 0);
                self.um(unit).states.attach(list);
                self.u(unit).states.by_state(state).expect("attached charge list")
            }
        };
        self.um(unit).states.lists[index].set_timeout(end);
        self.set_event_kind(unit, EVENT_REMOVE_STATE, end as u32, 0, 0);
        let current = list_stat(&self.u(unit).states.lists[index], stat_id);
        let charges = (current + 1).min(3);
        if current != charges {
            self.um(unit).states.lists[index].set_stat(stat_id, charges, 0);
            if self.ass_valid_stat(row.aurastat[1]) {
                let add = self.skill_calc_value(unit, row.aurastatcalc[1], skill, level);
                let id = row.aurastat[1] as u32;
                let list = &mut self.um(unit).states.lists[index];
                let value = list_stat(list, id).wrapping_add(add);
                list.set_stat(id, value, 0);
            }
            item_events::sync_state_item_events(self.st, unit, [row.aurastat[0], row.aurastat[1]]);
            self.set_state(unit, state, true);
            // Later charges change the visible stats while the state stays active.
            self.toggle_gfx(unit, state);
        }
        let frame = self.now();
        self.ass_log(AssEvent::Charge { frame, unit, state, charges });
        self.update_anim_speed(unit);
    }

    /// A charge list's skill, its level (the unit's current level when higher) and the charge
    /// count `aurastat[0]` (`None` when the skill, level or stat is invalid or no charge).
    fn charge_of(&self, unit: UnitId, list: &StatList) -> Option<(i32, i32, i32, SkillRow)> {
        self.charge_details(unit, list).filter(|&(_, _, count, _)| count > 0)
    }

    fn charge_details(&self, unit: UnitId, list: &StatList) -> Option<(i32, i32, i32, SkillRow)> {
        let skill = list_stat(list, STAT_MODIFIER_SKILL);
        if skill < 0 || skill >= self.skill_count() {
            return None;
        }
        let row = self.skill_row(skill);
        let level = list_stat(list, STAT_MODIFIER_LEVEL).max(skill_level(self.st, self.u(unit), skill));
        if level <= 0 || !self.ass_valid_stat(row.aurastat[0]) {
            return None;
        }
        let charges = list_stat(list, row.aurastat[0] as u32);
        Some((skill, level, charges, row))
    }

    /// The active charge lists of the unit, in charge-state order, with the `prgdam` of their
    /// skill (skill ids above 0 only).
    fn active_charges(&self, unit: UnitId) -> Vec<(u32, i32)> {
        let mut out = Vec::new();
        for state in self.charge_states() {
            if !self.u(unit).state(state) {
                continue;
            }
            let Some(index) = self.u(unit).states.by_state(state) else { continue };
            let skill = list_stat(&self.u(unit).states.lists[index], STAT_MODIFIER_SKILL);
            if skill > 0 && skill < self.skill_count() {
                out.push((state, self.skill_row(skill).prgdam));
            }
        }
        out
    }

    /// Tiger Strike adds `calc[0] * charges` percent damage on hit. The overlay links
    /// the target for its room update before the attacker releases the charges.
    pub(crate) fn apply_progressive_damage(&mut self, unit: UnitId, damage: &mut Damage) {
        if damage.result_flags & 1 == 0 {
            return;
        }
        for (state, prgdam) in self.active_charges(unit) {
            if prgdam != 1 {
                continue;
            }
            let Some(index) = self.u(unit).states.by_state(state) else { continue };
            let list = self.u(unit).states.lists[index].clone();
            let Some((skill, level, charges, row)) = self.charge_of(unit, &list) else { continue };
            let bonus = self.skill_calc_value(unit, row.calc[0], skill, level);
            damage.en_dmg_pct = damage.en_dmg_pct.wrapping_add(bonus.wrapping_mul(charges));
            if let Some(target) = self.get_target_ex(unit)
                && row.tgtoverlay > 0
            {
                self.set_unit_overlay(target, row.tgtoverlay);
            }
        }
    }

    /// On hit, type 2 leeches life and mana. Type 3 adds event damage and freezes at two or three
    /// cold charges for cold length divided by Param1. Type 4 uses Param4 for the third cold
    /// charge and converts a percentage of physical damage.
    pub(crate) fn dispatch_charge_up_damage(&mut self, unit: UnitId, damage: &mut Damage) {
        if damage.result_flags & 1 == 0 {
            return;
        }
        for (state, prgdam) in self.active_charges(unit) {
            if !(2..=4).contains(&prgdam) {
                continue;
            }
            let Some(index) = self.u(unit).states.by_state(state) else { continue };
            let list = self.u(unit).states.lists[index].clone();
            let Some((skill, level, charges, row)) = self.charge_of(unit, &list) else { continue };
            match prgdam {
                2 => {
                    let range = skill_range(&row, level);
                    let k = match charges {
                        1 => (1, 0),
                        2 => (1, 1),
                        3 => (2, 2),
                        _ => (0, 0),
                    };
                    damage.life_leech = damage.life_leech.wrapping_add(range.wrapping_mul(k.0));
                    damage.mana_leech = damage.mana_leech.wrapping_add(range.wrapping_mul(k.1));
                }
                3 => {
                    self.set_damage_on_event(unit, damage, skill, level, &row);
                    if row.etype == ETYPE_COLD && (2..=3).contains(&charges) && row.param[1] != 0 {
                        damage.frz_len = damage.frz_len.wrapping_add(damage.cold_len / row.param[1]);
                    }
                    damage.result_flags |= 0x4000;
                }
                _ => {
                    self.set_damage_on_event(unit, damage, skill, level, &row);
                    if row.etype == ETYPE_COLD && charges == 3 && row.param[4] != 0 {
                        damage.frz_len = damage.frz_len.wrapping_add(damage.cold_len / row.param[4]);
                    }
                    damage.result_flags |= 0x4000;
                    let pct = self.skill_calc_value(unit, row.calc[0], skill, level);
                    if pct > 0 {
                        let value = damage.phys;
                        let moved = apply_percent(value, pct.min(100), 100).min(value);
                        damage.phys = value - moved;
                        let mut seed = self.u(unit).seed.clone();
                        skill_cast::append_damage(damage, &mut seed, row.etype, moved, 0);
                        self.um(unit).seed = seed;
                    }
                }
            }
        }
    }

    /// Release at the original stack height. The preservation roll is shared by all
    /// stacks on this hit. Each progressive message previews a draw without spending it.
    pub(crate) fn release_charge_up_attack(&mut self, unit: UnitId, finisher: i32, entry: Option<&Damage>) {
        let Some(entry) = entry else { return };
        if entry.result_flags & 1 == 0 {
            return;
        }
        let Some(target) = self.martial_target(unit) else { return };
        if !HitHost::in_melee_range(self, unit, target, 0) {
            return;
        }
        self.st.combat.do_done.insert(unit);
        let cost = self.st.rules.native_d2r.then(|| self.skill_row(finisher))
            .filter(|row| row.native).map(|row| row.prgchargesconsumed);
        let mut preserve = None;
        for state in self.charge_states() {
            if !self.u(unit).state(state) {
                continue;
            }
            let Some(index) = self.u(unit).states.by_state(state) else { continue };
            let list = &self.u(unit).states.lists[index];
            let Some((skill, level, count, row)) = self.charge_details(unit, list) else {
                self.remove_stat_list(unit, index);
                continue;
            };
            if cost.is_some() && count <= 0 {
                continue;
            }
            let keep = cost.is_some() && *preserve.get_or_insert_with(|| {
                let chance = self.u(unit).stat(STAT_ITEM_CHARGE_NOCONSUME);
                (self.um(unit).seed.draw_below(100) as i32) < chance
            });
            let charges = count.clamp(1, 3);
            let stat_id = row.aurastat[0] as u32;
            let roll = self.u(unit).seed.clone().draw();
            let mut funcs = Vec::new();
            if row.prgstack() {
                for j in 1..charges {
                    let func = row.srvprgfunc[(j - 1) as usize];
                    if func > 0 && func < SKILLSRVDOFUNCS_SIZE {
                        self.set_charge_count(unit, state, stat_id, j);
                        funcs.push(func);
                        self.release_srv_do(unit, func, skill, level);
                    }
                }
                self.set_charge_count(unit, state, stat_id, charges);
            }
            let func = row.srvprgfunc[(charges - 1) as usize];
            if func > 0 && func < SKILLSRVDOFUNCS_SIZE {
                funcs.push(func);
                self.release_srv_do(unit, func, skill, level);
            }
            let frame = self.now();
            self.ass_log(AssEvent::Release { frame, unit, skill, charges, funcs, roll });
            self.send_unit_message(unit, Some(target), skill as u16, level as u16, roll, 0, charges as u8);

            let Some(index) = self.u(unit).states.by_state(state) else { continue };
            if keep {
                // A timer-only refresh leaves the visible state unchanged.
                let end = (frame as i32).wrapping_add(self.skill_calc_value(unit, row.auralencalc, skill, level));
                self.um(unit).states.lists[index].set_timeout(end);
                self.set_event_kind(unit, EVENT_REMOVE_STATE, end as u32, 0, 0);
            } else if let Some(spent) = cost.filter(|&spent| spent < charges) {
                if spent == 0 {
                    continue;
                }
                // Consumption lowers the count and accuracy but keeps the original deadline.
                self.um(unit).states.lists[index].set_stat(stat_id, charges - spent, 0);
                if self.ass_valid_stat(row.aurastat[1]) {
                    let id = row.aurastat[1] as u32;
                    let step = self.skill_calc_value(unit, row.aurastatcalc[1], skill, level);
                    let list = &mut self.um(unit).states.lists[index];
                    list.set_stat(id, list_stat(list, id).wrapping_sub(step.wrapping_mul(spent)), 0);
                    item_events::sync_state_item_events(self.st, unit, [row.aurastat[1]]);
                }
                self.toggle_gfx(unit, state);
            } else {
                self.remove_stat_list(unit, index);
            }
        }
        // Moving progressive states to the graphics flags links the attacker even
        // with no charges. A later hit in this frame keeps that room position.
        self.link_player_for_update(unit);
        self.um(unit).link_for_update();
        self.update_anim_speed(unit);
    }

    fn set_charge_count(&mut self, unit: UnitId, state: u32, stat_id: u32, value: i32) {
        if let Some(index) = self.u(unit).states.by_state(state) {
            self.um(unit).states.lists[index].set_stat(stat_id, value, 0);
        }
    }

    /// `srvprgfunc` indexes the same table as `srvdofunc`.
    fn release_srv_do(&mut self, unit: UnitId, func: i32, skill: i32, level: i32) {
        match func {
            // `ass_do` reads the row's `srvdofunc`, which here is the charge-up itself.
            33..=54 | 142 | 143 => self.ass_do_func(unit, skill, level, func),
            _ => self.dispatch_srvdofunc(unit, skill, level, func),
        };
    }

    /// Finishers and target-origin item casts supply the effect independently of the skill row.
    pub(super) fn ass_srv_do(&mut self, unit: UnitId, func: i32, skill: i32, level: i32) -> bool {
        let ok = match func {
            36 => self.release_missile_ring(unit, skill, level),
            37 => self.release_ring(unit, skill, level, false),
            143 => self.release_ring(unit, skill, level, true),
            38 => self.release_area_explosion(unit, skill, level),
            39 => self.release_circle(unit, skill, level),
            40 => self.release_single_missile(unit, skill, level),
            41 => self.release_burst(unit, skill, level),
            _ => {
                self.unported(unit, "unsupported charge release function");
                false
            }
        };
        let frame = self.now();
        self.ass_log(AssEvent::Skill { frame, unit, skill, func, ok });
        ok
    }

    /// Remove active `remhit` states and their lists when a monster takes damage.
    pub(crate) fn clear_rem_hit_states(&mut self, unit: UnitId) {
        let rules = &self.st.rules.states;
        let states: Vec<u32> = (0..rules.flags.len() as u32).filter(|&s| rules.flag(s, STATES_FLAG_REMHIT)).collect();
        let active: Vec<u32> = states.into_iter().filter(|&s| self.u(unit).state(s)).collect();
        if active.is_empty() {
            return;
        }
        for &state in &active {
            if let Some(index) = self.u(unit).states.by_state(state) {
                self.remove_stat_list(unit, index);
            }
            self.set_state(unit, state, false);
        }
        let frame = self.now();
        self.ass_log(AssEvent::ClearRemHit { frame, unit, states: active });
    }

    // ---- start functions ----

    /// Dispatch Assassin skill starts 22 through 28.
    pub(super) fn ass_start(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        let ok = match row.srvstfunc {
            22 => self.psychic_hammer_start(player),
            23 | 25 if self.st.rules.native_d2r && row.native => {
                self.ass_set_param(player, skill_id, 0);
                true
            }
            23 => self.u(player).target.is_some_and(|t| HitHost::in_melee_range(self, player, t, 0)),
            24 => self.dragon_talon_start(player, skill_id, level, &row),
            25 => self.u(player).target.is_some(),
            26 => self.blade_fury_start(player, skill_id, level, &row),
            27 => self.dragon_tail_start(player, skill_id, level, &row),
            28 => self.blade_shield_start(player, skill_id, level, &row),
            _ => false,
        };
        let frame = self.now();
        self.ass_log(AssEvent::Skill { frame, unit: player, skill: skill_id, func: row.srvstfunc, ok });
        ok
    }

    /// st 22: a target outside town (the caster's and the target's room) that is a player or
    /// monster.
    fn psychic_hammer_start(&mut self, player: UnitId) -> bool {
        let Some(target) = self.u(player).target else { return false };
        if self.unit_in_town(player) || self.unit_in_town(target) {
            return false;
        }
        self.u(target).kind <= UNIT_MONSTER
    }

    /// Native Talon defers every kick to its action marker. Legacy queues the first at start.
    fn dragon_talon_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.u(player).target else {
            self.ass_set_param(player, skill_id, 0);
            return false;
        };
        if !HitHost::in_melee_range(self, player, target, 0) {
            return false;
        }
        let count = self.skill_calc_value(player, row.calc[0], skill_id, level);
        if self.st.rules.native_d2r && row.native {
            self.ass_set_param(player, skill_id, count);
            return true;
        }
        let left = count - 1;
        self.ass_set_param(player, skill_id, left);
        self.calc_kick_damage(target, row, level, left == 0, player, skill_id);
        true
    }

    /// Blade Fury checks starting mana and opens a 21-frame channel. Renew it for seven frames,
    /// holding the animation until the next shot. Charge mana on a successful shot.
    fn blade_fury_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if self.ass_charge_up_missile(player, skill_id) < 0 {
            return false;
        }
        let now = self.now() as i32;
        let Some(index) = self.u(player).states.by_state(STATE_INFERNO) else {
            if row.startmana > 0 && self.u(player).stat(cstat::MANA) < i32::from(row.startmana) * 0x100 {
                return false;
            }
            let end = now + 0x15;
            let (kind, guid) = (self.u(player).kind, self.u(player).guid);
            let mut list = StatList::new(2, end, kind, guid);
            list.state = STATE_INFERNO;
            list.expire = Expire::ClearStateSetFlag;
            self.set_event_kind(player, EVENT_REMOVE_STATE, end as u32, 0, 0);
            self.um(player).states.attach(list);
            self.set_state(player, STATE_INFERNO, true);
            self.ass_set_param(player, skill_id, 0);
            return true;
        };
        let end = now + 7;
        self.um(player).states.lists[index].set_timeout(end);
        self.set_event_kind(player, EVENT_REMOVE_STATE, end as u32, 0, 0);
        if self.ass_param(player, skill_id) > now {
            self.setup_anim_events_with_delay(player, 1);
            return true;
        }
        let fired = self.blade_fury(player, skill_id, level);
        if fired {
            self.calculate_mana_use(player, skill_id, level);
        }
        fired
    }

    /// Dragon Tail applies the attack rate bonus before checking the target.
    /// A miss prevents the skill from starting.
    fn dragon_tail_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.apply_attack_rate_buff(player, row.param[3]);
        let Some(target) = self.u(player).target else { return false };
        let mut damage = Damage { result_flags: self.dragon_hit_check(player, target, skill_id, level), ..Damage::default() };
        if damage.result_flags & 1 == 0 {
            return false;
        }
        self.fill_kick_damage(&mut damage, target, skill_id, level, player);
        let src = if row.src_dam == 0 { 0x80 } else { row.src_dam as u8 };
        self.calculate_and_apply_damage(player, target, &mut damage, src);
        true
    }

    /// Blade Shield requires a charge missile and positive duration. Replace the old aura with a
    /// timed list containing the aura stats and skill modifiers.
    fn blade_shield_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if self.ass_charge_up_missile(player, skill_id) <= 0 || !self.ass_valid_state(row.aurastate) {
            return false;
        }
        let duration = self.skill_calc_value(player, row.auralencalc, skill_id, level);
        if duration <= 0 {
            return false;
        }
        let state = row.aurastate as u32;
        // Remove the previous aura list first.
        if let Some(index) = self.u(player).states.by_state(state) {
            self.remove_stat_list(player, index);
        }
        let args = hit::StateArgs { unit: player, target: player, skill: skill_id as u32, skill_level: level, duration_frames: duration, stat: u32::MAX, skill_calc: 0, state };
        let Some(index) = self.set_state_with_expiry_list(args, Expire::Default) else { return false };
        self.set_aura_stats(player, index, skill_id, level, row);
        let list = &mut self.um(player).states.lists[index];
        list.set_stat(STAT_MODIFIER_SKILL, skill_id, 0);
        list.set_stat(STAT_MODIFIER_LEVEL, level, 0);
        self.update_anim_speed(player);
        true
    }

    // ---- do functions ----

    /// Dispatch Assassin skill effects 33 through 54, 142 and 143.
    pub(super) fn ass_do(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let func = self.skill_row(skill_id).srvdofunc;
        self.ass_do_func(player, skill_id, level, func)
    }

    pub(super) fn ass_do_func(&mut self, player: UnitId, skill_id: i32, level: i32, func: i32) -> bool {
        let row = self.skill_row(skill_id);
        // Native claws alternate by attack entry, independent of animation frame.
        // Weapon selection and the second-strike gate read the same index.
        if self.st.rules.native_d2r && row.native && matches!(func, 34 | 35 | 46) {
            let strike = self.ass_param(player, skill_id);
            self.st.combat.seq_data.insert(player, strike);
            self.ass_set_param(player, skill_id, strike.wrapping_add(1));
        }
        let ok = match func {
            33 => self.psychic_hammer(player, skill_id, level, &row),
            34 => self.charge_up_melee(player, skill_id, level, &row),
            35 => self.charge_up_dual(player, skill_id, level, &row),
            func @ (36..=41 | 143) => return self.ass_srv_do(player, func, skill_id, level),
            42 => self.dragon_talon(player, skill_id, level, &row),
            43 => self.fire_blast(player, skill_id, level, &row),
            44 => self.blade_sentinel(player, skill_id, level, &row),
            45 => self.trap_sentry(player, skill_id, level, &row),
            46 => self.dragon_claw(player, skill_id, level),
            47 => self.cloak_of_shadows(player, skill_id, level, &row),
            48 => self.blade_fury(player, skill_id, level),
            49 => self.shadow_summon(player, skill_id, level, &row),
            50 => self.dragon_tail(player, skill_id, level, &row),
            51 => self.mind_blast(player, skill_id, level, &row),
            52 => self.dragon_flight(player, skill_id, level, &row),
            53 => self.area_pulse(player, skill_id, level, &row, false),
            142 => self.area_pulse(player, skill_id, level, &row, true),
            54 => self.blade_shield(player, skill_id, level, &row),
            _ => false,
        };
        let frame = self.now();
        self.ass_log(AssEvent::Skill { frame, unit: player, skill: skill_id, func, ok });
        ok
    }

    /// Psychic Hammer applies random and event damage immediately after validating the target.
    /// Roll critical damage on the caster's seed using the target class and clamped skill level,
    /// then resolve the hit.
    fn psychic_hammer(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if !self.psychic_hammer_start(player) {
            return false;
        }
        let Some(target) = self.u(player).target else { return false };
        let mut damage = Damage::default();
        self.add_random_skill_damage(player, &mut damage, skill_id, level);
        self.set_damage_on_event(player, &mut damage, skill_id, level, row);
        self.apply_damage_to_unit(player, target, &mut damage, true);
        damage.result_flags |= 1;
        let eff = self.clamped_level(target, level);
        let (calc, _) = self.calc_by_target_class(target, row);
        let chance = self.skill_calc_value(player, calc, skill_id, eff);
        if chance > 0 && ((self.um(player).seed.draw() % 100) as i32) < chance {
            damage.result_flags |= 8;
        }
        if self.u(target).stat(stat::HITPOINTS) & !0xFF == 0 {
            damage.result_flags |= 2;
        }
        self.get_hit_calculation(player, target, &mut damage);
        let frame = self.now();
        self.log(Event::Hit { frame, attacker: player, victim: target, result: damage.result_flags, damage: damage.dmg_total, hit_class: damage.hit_class });
        true
    }

    /// A successful melee charge attack stacks one charge before resolving the queued hit. Use
    /// 0x80 source damage when unspecified.
    fn charge_up_melee(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.martial_target(player) else { return false };
        if !self.ass_valid_state(row.aurastate) || !self.ass_valid_stat(row.aurastat[0]) {
            return false;
        }
        let tohit = self.ass_to_hit(player, skill_id, level);
        let mut damage = Damage { result_flags: self.ass_hit_check(player, target, tohit, 0), ..Damage::default() };
        let src = if row.src_dam == 0 { 0x80 } else { row.src_dam as u8 };
        self.calculate_and_apply_damage(player, target, &mut damage, src);
        if self.ass_combat_entry(player, target).is_some_and(|d| d.result_flags & 1 != 0) {
            self.add_charge_up_stack(player, skill_id, level, row.aurastate as u32, row.aurastat[0] as u32);
        }
        self.process_combat_queue_entry(player, target);
        true
    }

    /// Elemental claw attacks with two usable weapons allow a second strike on even sequence
    /// events and finish on odd events. Both strikes can add charges.
    fn charge_up_dual(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if self.dual_claws(player) && self.seq_frame(player) % 2 == 0 {
            self.st.combat.do_done.remove(&player);
        } else {
            self.st.combat.do_done.insert(player);
        }
        self.charge_up_melee(player, skill_id, level, row);
        true
    }

    /// Two distinct usable weapons in grids 4 and 5. Shadows keep their equipment
    /// on the monster even while using an Assassin animation.
    fn dual_claws(&self, unit: UnitId) -> bool {
        use crate::item::tables::item_type::WEAPON;

        if self.u(unit).kind == UNIT_MONSTER {
            let Some(gear) = self.monster_gear(unit) else { return false };
            let Some((weapon, loc, _)) = gear.weapon_info() else { return false };
            return gear.other_hand(loc).is_some_and(|other| {
                other.guid != weapon.guid && crate::item::stats::usable(other) && gear.tables.is_a(other.class_id, WEAPON)
            });
        }
        let Some(arms) = self.st.combat.arms.get(&unit) else { return false };
        match (&arms.weapon, &arms.other) {
            (Some(a), Some(b)) => a.guid != b.guid && !a.broken && !b.broken && a.profile.is_a(WEAPON) && b.profile.is_a(WEAPON),
            _ => false,
        }
    }

    /// Monster effects run before the next animation advance. Players receive
    /// their sequence data with the scheduled action event.
    fn seq_frame(&self, unit: UnitId) -> i32 {
        if self.u(unit).kind == UNIT_MONSTER && let Some(seq) = &self.u(unit).anim.seq {
            return seq.frame >> 8;
        }
        self.st.combat.seq_data.get(&unit).copied().unwrap_or(0)
    }

    /// The second Claws of Thunder charge surrounds the target with a 64-point missile ring. Add
    /// `calc[0]` to missile velocity.
    fn release_missile_ring(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let Some(target) = self.u(player).target else { return false };
        if level <= 0 {
            return false;
        }
        let missile = self.ass_charge_up_missile(player, skill_id);
        if missile <= 0 {
            return false;
        }
        let Some(mrow) = self.missile_row(missile as usize) else { return false };
        let row = self.skill_row(skill_id);
        // Missile velocity gains `VelLev * lvl / 8` above base.
        let velocity = (mrow.vel_lev * level) / 8 + mrow.vel + self.skill_calc_value(player, row.calc[0], skill_id, level);
        let at = self.u(target).pos;
        let mut cells = Vec::new();
        for k in 0..64 {
            let aim = (at.0 + missile_fns::SPREAD_X[k], at.1 + missile_fns::SPREAD_Y[k]);
            let mut args = missile_args(missile, skill_id, level, Some(at), aim);
            if velocity != 0 {
                args.velocity = Some(velocity << 8);
            }
            if self.creating_missile(player, &args).is_some() {
                cells.push(aim);
            }
        }
        let frame = self.now();
        self.ass_log(AssEvent::Missiles { frame, unit: player, func: 36, missile, cells });
        true
    }

    /// Effects 37 and 143 draw once from the caster, then sample the ring by charge stride or
    /// aura radius. Cap each missile at 0x4D frames. Ordinary rings use path type 10 and Phoenix
    /// Strike's Param1 plus one. Spirals set `TargetX` only for chain lightning.
    fn release_ring(&mut self, player: UnitId, skill_id: i32, level: i32, spiral: bool) -> bool {
        let seedv = self.um(player).seed.draw();
        let missile = self.ass_charge_up_missile(player, skill_id);
        if missile <= 0 {
            return false;
        }
        let aim = self.target_or_cursor(player);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let mut stride = self.charge_up_calc(player, skill_id, level);
        if stride == 0 {
            let row = self.skill_row(skill_id);
            stride = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        }
        let Some(params) = ring_params(seedv, stride) else {
            self.unported(player, "AssassinSkillSpawnMissileRing with a stride of 0 or less (endless loop in the reference)");
            return true;
        };
        let royal = self.combat_rules().and_then(|r| r.skills.get(SKILL_ROYAL_STRIKE).map(|s| s.param[1])).unwrap_or(0) + 1;
        let mut cells = Vec::new();
        for (k, param) in params {
            let to = (aim.0 + missile_fns::SPREAD_X[k], aim.1 + missile_fns::SPREAD_Y[k]);
            let args = missile_args(missile, skill_id, level, Some(aim), to);
            let Some(guid) = self.creating_missile(player, &args) else { continue };
            cells.push(to);
            let Some(f) = self.st.combat.flights.get_mut(&guid) else { continue };
            if f.total >= PATH_FRAMES + 1 {
                f.total = PATH_FRAMES;
                f.remaining = PATH_FRAMES;
            }
            if spiral {
                let dir = crate::path::direction_from_coords(aim.0, aim.1, to.0, to.1) as u32;
                let (points, seed) = spiral_path(param, aim, dir, f.total);
                f.seed = seed;
                f.path = Some((points, 0));
                if missile == MISSILE_ROYALSTRIKE_CHAIN_LIGHTNING {
                    f.target_xy.0 = royal;
                }
            } else {
                // Seed with `(param, 666)` and follow path type 10 toward the ring point for the
                // capped duration.
                f.target_xy.0 = royal;
                let total = f.total;
                self.set_random_path(guid, param, total, to);
            }
        }
        let frame = self.now();
        self.ass_log(AssEvent::Missiles { frame, unit: player, func: if spiral { 143 } else { 37 }, missile, cells });
        true
    }

    /// Resolve the queued hit, then copy random and event damage to units around the target. The
    /// charge calculation overrides the aura radius.
    fn release_area_explosion(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        if let Some(target) = self.u(player).target {
            self.process_combat_queue_entry(player, target);
        }
        let at = self.target_or_cursor(player);
        if at.0 == 0 || at.1 == 0 {
            return false;
        }
        let mut radius = self.charge_up_calc(player, skill_id, level);
        if radius == 0 {
            radius = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        }
        let mut damage = Damage::default();
        self.add_random_skill_damage(player, &mut damage, skill_id, level);
        self.set_damage_on_event(player, &mut damage, skill_id, level, &row);
        damage.result_flags |= 1;
        damage.hit_flags |= 1;
        let hits = self.apply_area_effect(player, at, radius, row.aurafilter as u32, false, |ctx, unit| {
            let mut copy = damage.clone();
            ctx.apply_damage_to_target(player, unit, &mut copy);
            true
        });
        let frame = self.now();
        self.ass_log(AssEvent::Area { frame, unit: player, func: 38, hits });
        true
    }

    /// Draw once from the caster to seed [`circle_points`]. Spawn charge missiles around the
    /// target within the charge radius or fallback aura radius.
    fn release_circle(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let seedv = self.um(player).seed.draw();
        let at = self.target_or_cursor(player);
        if at.0 == 0 || at.1 == 0 {
            return false;
        }
        let missile = self.ass_charge_up_missile(player, skill_id);
        if missile <= 0 {
            return false;
        }
        let mut radius = self.charge_up_calc(player, skill_id, level);
        if radius == 0 {
            let row = self.skill_row(skill_id);
            radius = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        }
        let mut cells = Vec::new();
        for cell in circle_points(seedv, at, radius) {
            if self.st.map.room_at(cell.0, cell.1).is_none() {
                continue;
            }
            let args = missile_args(missile, skill_id, level, Some(cell), cell);
            if self.creating_missile(player, &args).is_some() {
                cells.push(cell);
            }
        }
        let frame = self.now();
        self.ass_log(AssEvent::Missiles { frame, unit: player, func: 39, missile, cells });
        true
    }

    /// Spawn a single charge missile at the target point.
    fn release_single_missile(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let at = self.target_or_cursor(player);
        if at.0 == 0 || at.1 == 0 || level <= 0 {
            return false;
        }
        let missile = self.ass_charge_up_missile(player, skill_id);
        if missile <= 0 {
            return false;
        }
        let created = self.create_missile_at_target(player, missile, skill_id, level, at).is_some();
        let frame = self.now();
        self.ass_log(AssEvent::Missiles { frame, unit: player, func: 40, missile, cells: if created { vec![at] } else { Vec::new() } });
        true
    }

    /// Phoenix Strike's third charge seeds [`burst_missiles`] with one caster draw. Launch the
    /// calculated number of missiles from the target toward their offsets.
    fn release_burst(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let seedv = self.um(player).seed.draw();
        let at = self.target_or_cursor(player);
        if at.0 == 0 || at.1 == 0 {
            return false;
        }
        let missile = self.ass_charge_up_missile(player, skill_id);
        if missile <= 0 {
            return false;
        }
        let count = self.charge_up_calc(player, skill_id, level);
        if count == 0 {
            return false;
        }
        let mut cells = Vec::new();
        for ((ox, oy), target_x, target_y) in burst_missiles(seedv, count) {
            let to = (at.0 + ox, at.1 + oy);
            let args = missile_args(missile, skill_id, level, Some(at), to);
            if let Some(guid) = self.creating_missile(player, &args) {
                cells.push(to);
                if let Some(f) = self.st.combat.flights.get_mut(&guid) {
                    f.target_xy = (target_x as i32, target_y as i32);
                }
            }
        }
        let frame = self.now();
        self.ass_log(AssEvent::Missiles { frame, unit: player, func: 41, missile, cells });
        true
    }

    // ---- kicks ----

    /// Boot damage and its percentage bonus before the skill's own damage is added.
    pub(super) fn kick_damage_bounds(&self, attacker: UnitId) -> (i32, i32, i32) {
        let boots = self.st.combat.arms.get(&attacker).and_then(|a| a.boots.as_ref());
        let u = self.u(attacker);
        kick_damage(
            u.stat(STAT_ITEM_KICKDAMAGE),
            boots.map(|b| &b.profile),
            u.stat(STAT_STRENGTH),
            u.stat(STAT_DEXTERITY),
            u.stat(STAT_DAMAGEPERCENT),
            u.stat(STAT_ITEM_MAXDAMAGE_PERCENT),
        )
    }

    /// Combine scaled skill and fixed-point kick bounds before rolling physical damage once.
    /// Apply event and offensive damage, then release charges. Equipped weapons carry no separate
    /// stat lists to toggle.
    fn fill_kick_damage(&mut self, damage: &mut Damage, target: UnitId, skill_id: i32, level: i32, attacker: UnitId) {
        self.apply_progressive_damage(attacker, damage);
        damage.hit_flags |= 3;
        let (min, max) = self.skill_calc(attacker, |c| (c.calc_min_damage(skill_id, level), c.calc_max_damage(skill_id, level)));
        let pct = damage.en_dmg_pct;
        let (min, max) = (plus_percent(min, pct), plus_percent(max, pct));
        let (kmin, kmax, kpct) = self.kick_damage_bounds(attacker);
        let kick_pct = pct.wrapping_add(kpct);
        let kmin = plus_percent(kmin << 8, kick_pct).wrapping_add(min);
        let kmax = plus_percent(kmax << 8, kick_pct).wrapping_add(max);
        let roll = self.um(attacker).seed.draw_below(kmax.wrapping_sub(kmin)) as i32;
        damage.phys = damage.phys.wrapping_add(roll.wrapping_add(kmin));
        let row = self.skill_row(skill_id);
        self.set_damage_on_event(attacker, damage, skill_id, level, &row);
        damage::calculate_offensive_damage(self, attacker, target, damage, 1, 0x80);
        self.dispatch_charge_up_damage(attacker, damage);
    }

    /// Include progressive accuracy in the kick hit check. On hit, apply knockback and the skill
    /// damage bonus. Default source damage to 0x80.
    pub(crate) fn calc_kick_damage(&mut self, target: UnitId, row: &SkillRow, level: i32, knock: bool, attacker: UnitId, skill_id: i32) {
        let mut damage = Damage { result_flags: self.dragon_hit_check(attacker, target, skill_id, level), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            if knock {
                damage.result_flags |= 0xC;
            }
            damage.en_dmg_pct = skill_range(&self.skill_row(skill_id), level);
            self.fill_kick_damage(&mut damage, target, skill_id, level, attacker);
        }
        damage.hit_class = 1;
        let src = if row.src_dam == 0 { 0x80 } else { row.src_dam as u8 };
        let frame = self.now();
        self.ass_log(AssEvent::Kick { frame, unit: attacker, target, result: damage.result_flags, phys: damage.phys, knock });
        self.calculate_and_apply_damage(attacker, target, &mut damage, src);
    }

    /// Native Talon releases charges separately on every kick. Legacy releases
    /// only the hit queued at start. Only the last kick rolls for knockback.
    fn dragon_talon(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.martial_target(player) else { return false };
        let native = self.st.rules.native_d2r && row.native;
        if !native {
            let entry = self.ass_combat_entry(player, target);
            self.release_charge_up_attack(player, skill_id, entry.as_ref());
            self.process_combat_queue_entry(player, target);
        }
        let left = self.ass_param(player, skill_id) - 1;
        if left < 0 {
            return false;
        }
        self.ass_set_param(player, skill_id, left);
        let mut knock = false;
        if left <= 0 {
            let eff = self.clamped_level(target, level);
            let (calc, by_class) = self.calc_by_target_class(target, row);
            let chance = if by_class { self.skill_calc_value(player, calc, skill_id, eff) } else { 100 };
            if !by_class || chance > 0 {
                knock = ((self.um(player).seed.draw_below(100)) as i32) < chance;
            }
        }
        self.calc_kick_damage(target, row, level, knock, player, skill_id);
        if native {
            let entry = self.ass_combat_entry(player, target);
            self.release_charge_up_attack(player, skill_id, entry.as_ref());
            self.st.combat.do_done.insert(player);
        }
        self.process_combat_queue_entry(player, target);
        if left > 0 {
            self.st.combat.do_done.remove(&player);
            self.setup_anim_events_from_percent(player, 100);
        }
        true
    }

    /// Fire Blast restarts the caster's seed at the target x and launches the calculated missile
    /// count toward [`scatter_points`] using the aura radius as spread.
    fn fire_blast(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let missile = self.ass_charge_up_missile(player, skill_id);
        if missile < 0 {
            return false;
        }
        let count = self.charge_up_calc(player, skill_id, level);
        if count <= 0 {
            return false;
        }
        let spread = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        let at = self.target_or_cursor(player);
        if at.0 == 0 || at.1 == 0 {
            return false;
        }
        let (seed, points) = scatter_points(self.u(player).pos, at, count, spread);
        self.um(player).seed = seed;
        let mut cells = Vec::new();
        for point in points {
            let args = missile_args(missile, skill_id, level, None, point);
            if let Some(guid) = self.creating_missile(player, &args) {
                self.create_missile_from_unit_frames(guid, point);
                cells.push(point);
            }
        }
        let frame = self.now();
        self.ass_log(AssEvent::Missiles { frame, unit: player, func: 43, missile, cells });
        true
    }

    // ---- summons ----

    /// Validate the summon class, mode, pet type and limit. Default to the caster's cell and
    /// reject town unless allowed by the skill. Apply base stats and buffs, align the summon with
    /// the player and enter its spawn mode.
    pub(crate) fn ass_create_summon(&mut self, player: UnitId, at: Option<(i32, i32)>, skill_id: i32, level: i32, row: &SkillRow) -> Option<UnitId> {
        let (class, spawn_mode) = self.summon_class(skill_id);
        if class < 0 {
            return None;
        }
        let pet_types = self.summon_rules().map_or(0, |r| r.pet_types.len() as i32);
        let pettype = if row.pettype < 0 || row.pettype >= pet_types { 0 } else { row.pettype };
        let max = self.skill_calc_value(player, row.petmax, skill_id, level);
        let at = at.unwrap_or(self.u(player).pos);
        let mut owner = player;
        while self.u(owner).kind == UNIT_MONSTER {
            owner = self.ai_owner(owner)?;
        }
        let Some(room) = self.room_near(owner, at) else {
            return None;
        };
        if self.st.map.room_in_town(Some(room)) && row.flags & (1 << 8) == 0 {
            return None;
        }
        let frame = self.now();
        let request = SummonRequest {
            frame,
            owner: player,
            skill: skill_id,
            level,
            class,
            pettype,
            max,
            mode: Some(spawn_mode as i32),
            summon_level: self.u(player).stat(STAT_LEVEL),
            at: Some(at),
        };
        self.st.combat.ass.summons.push(request);
        let cast = PetCast { owner, class, mode: spawn_mode, flags: 1, at, pet_type: pettype, skill_calc: max, function_id: 0 };
        let pet = self.create_summon(cast)?;
        self.set_summon_base_stats(owner, pet, 0, level);
        self.apply_summon_buffs(owner, pet, skill_id, level, 0);
        crate::monster::live::quest_hooks::set_alignment(self.st, pet, 1, true);
        let pos = self.u(pet).pos;
        let change = ModeChange { mode: spawn_mode, target: None, x: pos.0, y: pos.1, path_type: None };
        self.lifecycle_transition(pet, change, true);
        Some(pet)
    }

    /// Blade Sentinel starts at the caster's level and position. Send it toward the target,
    /// schedule its first decision next frame and clear targetability.
    fn blade_sentinel(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if self.summon_class(skill_id).0 < 0 {
            return false;
        }
        self.st.combat.do_done.insert(player);
        let aim = self.target_or_cursor(player);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let Some(pet) = self.ass_create_summon(player, None, skill_id, level, row) else { return false };
        let caster_level = self.u(player).stat(STAT_LEVEL);
        self.um(pet).set(STAT_LEVEL, caster_level);
        let (x, y) = self.u(player).pos;
        self.relocate_monster(pet, x, y);
        self.new_ai_cmd(pet, [0, x, y, aim.0, aim.1]);
        self.remove_kind(pet, summon::EVENT_AI_THINK);
        let next = self.now() + 1;
        self.set_event_kind(pet, summon::EVENT_AI_THINK, next, 0, 0);
        crate::monster::live::ai_view::set_unit_flag(self, pet, UNITFLAG_ISVALIDTARGET, false);
        true
    }

    /// Spawn a sentry or wake at the target point.
    fn trap_sentry(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.st.combat.do_done.insert(player);
        let aim = self.target_or_cursor(player);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        self.ass_create_summon(player, Some(aim), skill_id, level, row).is_some()
    }

    /// Shadows inherit the caster's level and receive scaled buffs and equipment. Clamp item
    /// level to the valid range. Schedule the first decision in 20 frames and track the owner,
    /// aura and timed expiry.
    fn shadow_summon(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.st.combat.do_done.insert(player);
        let (class, spawn_mode) = self.summon_class(skill_id);
        if class < 0 {
            return false;
        }
        let pet_type = self.summon_pet_type(skill_id);
        let max = self.skill_calc_value(player, row.petmax, skill_id, level);
        let frame = self.now();
        let request = SummonRequest {
            frame,
            owner: player,
            skill: skill_id,
            level,
            class,
            pettype: pet_type,
            max,
            mode: Some(spawn_mode as i32),
            summon_level: self.u(player).stat(STAT_LEVEL),
            at: None,
        };
        self.st.combat.ass.summons.push(request);
        let cast = PetCast { owner: player, class, mode: spawn_mode, flags: 0, at: (0, 0), pet_type, skill_calc: max, function_id: 0 };
        let Some(pet) = self.create_summon(cast) else { return false };
        let caster_level = self.u(player).stat(STAT_LEVEL);
        self.um(pet).set(STAT_LEVEL, caster_level);
        self.apply_level_scaled_buffs(row, skill_id, level, pet);
        let max_level = self.st.rules.experience.max_level(0);
        let item_level = skill_param4(row, level).max(1).min(max_level);
        self.equip_summon_items(Some(player), pet, level, item_level, false);
        self.remove_kind(pet, summon::EVENT_AI_THINK);
        let next = self.now() + 0x14;
        self.set_event_kind(pet, summon::EVENT_AI_THINK, next, 0, 0);
        if self.ass_valid_state(row.aurastate) {
            self.set_state(pet, row.aurastate as u32, true);
        }
        self.store_owner(pet, Some(player));
        let duration = self.skill_calc_value(player, row.auralencalc, skill_id, level);
        if duration > 0 {
            let end = self.now().wrapping_add(duration as u32);
            self.set_event_kind(pet, summon::EVENT_UMOD, end, 0, 0);
            self.init_umods(pet, 0x15, false);
        }
        self.create_player_node(player, pet);
        true
    }

    /// From level two, raise current and maximum life by Param1 percent per extra level. Apply
    /// the summon aura and passive calculations and initialize its unique modifier.
    fn apply_level_scaled_buffs(&mut self, row: &SkillRow, skill_id: i32, level: i32, pet: UnitId) {
        if level <= 1 {
            return;
        }
        // The maximum-life change also updates base regeneration before equipment is applied.
        let percent = (level - 1).wrapping_mul(row.param[0]);
        let regen = self.st.class_rules(pet).class.damage_regen;
        umod::increase_monster_hp(self.um(pet), percent, regen);
        let stat_count = self.st.rules.states.stats.len() as i32;
        let (kind, guid) = (self.u(pet).kind, self.u(pet).guid);
        let mut list = StatList::new(0, 0, kind, guid);
        for &id in &row.aurastat {
            if id >= 0 && id < stat_count {
                let value = self.skill_calc_value(pet, row.aurastatcalc[1], skill_id, level);
                list.set_stat(id as u32, list.base(id as u32).wrapping_add(value), 0);
            }
        }
        for &id in row.passivestat.iter().take(MAIN_PASSIVE_SLOTS) {
            if id >= 0 && id < stat_count {
                let value = self.skill_calc_value(pet, row.passivecalc[1], skill_id, level);
                list.set_stat(id as u32, list.base(id as u32).wrapping_add(value), 0);
            }
        }
        self.um(pet).states.attach(list);
        if row.sumumod > 0 && row.sumumod < 0x2B {
            self.init_umods(pet, row.sumumod as u8, true);
        }
    }

    // ---- melee ----

    /// Roll with skill and progressive accuracy. On hit, apply charge bonuses, elemental
    /// conversion, event and weapon damage before releasing charges.
    fn ass_skill_melee_attack(&mut self, target: UnitId, level: i32, skill_id: i32, attacker: UnitId) {
        let row = self.skill_row(skill_id);
        let mut damage = Damage { result_flags: self.dragon_hit_check(attacker, target, skill_id, level), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            damage.hit_flags |= 2;
            self.apply_progressive_damage(attacker, &mut damage);
            damage.en_dmg_pct = damage.en_dmg_pct.wrapping_add(self.skill_calc_value(attacker, row.calc[0], skill_id, level));
            if row.etype as u8 > 0 {
                damage.conv_pct = self.skill_calc_value(attacker, row.calc[3], skill_id, level);
                if damage.conv_pct > 0 {
                    damage.conv = row.etype as u8;
                }
                self.set_damage_on_event(attacker, &mut damage, skill_id, level, &row);
            }
            damage::calculate_offensive_damage(self, attacker, target, &mut damage, 0, row.src_dam as u8);
            self.dispatch_charge_up_damage(attacker, &mut damage);
        }
        self.calculate_and_apply_damage(attacker, target, &mut damage, 0x80);
    }

    /// Dragon Claw resolves the strike and finisher. Even sequence events allow the second claw
    /// attack.
    fn dragon_claw(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let Some(target) = self.martial_target(player) else { return false };
        self.ass_skill_melee_attack(target, level, skill_id, player);
        let entry = self.ass_combat_entry(player, target);
        if entry.is_some() {
            self.release_charge_up_attack(player, skill_id, entry.as_ref());
        }
        self.process_combat_queue_entry(player, target);
        if self.seq_frame(player) % 2 == 0 {
            self.st.combat.do_done.remove(&player);
        } else {
            self.st.combat.do_done.insert(player);
        }
        true
    }

    /// Dragon Tail saves the queued damage before releasing charges and resolving the hit. Scale
    /// the fire explosion from that physical damage, the skill calculation and passive fire
    /// mastery.
    fn dragon_tail(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.martial_target(player) else { return false };
        let Some(entry) = self.ass_combat_entry(player, target) else { return false };
        self.release_charge_up_attack(player, skill_id, Some(&entry));
        self.process_combat_queue_entry(player, target);
        if self.mode_zero_death(player) {
            return true;
        }
        let pct = self.skill_calc_value(player, row.calc[0], skill_id, level).wrapping_add(self.u(player).stat(STAT_PASSIVE_FIRE_MASTERY));
        let damage = Damage { fire: apply_percent(entry.phys, pct, 100), result_flags: 9, ..Damage::default() };
        let radius = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        let at = self.u(target).pos;
        self.apply_area_damage(player, at, radius, &damage);
        true
    }

    /// Dragon Flight teleports on even sequence events, subject to level rules, and kicks and
    /// releases charges on odd events.
    fn dragon_flight(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.martial_target(player) else { return false };
        if self.seq_frame(player) % 2 == 0 {
            if self.u(player).room.is_none() {
                return false;
            }
            self.st.combat.do_done.remove(&player);
            // Use the same level and destination checks as Sorceress Teleport.
            if !self.teleport(player, skill_id, level) {
                return false;
            }
            let to = self.u(player).pos;
            let frame = self.now();
            self.ass_log(AssEvent::Flight { frame, unit: player, to });
        } else {
            let mut damage = Damage { result_flags: self.dragon_hit_check(player, target, skill_id, level), ..Damage::default() };
            if damage.result_flags & 1 != 0 {
                damage.en_dmg_pct = skill_range(row, level);
                self.fill_kick_damage(&mut damage, target, skill_id, level, player);
            }
            let src = if row.src_dam == 0 { 0x80 } else { row.src_dam as u8 };
            self.calculate_and_apply_damage(player, target, &mut damage, src);
            let entry = self.ass_combat_entry(player, target);
            self.release_charge_up_attack(player, skill_id, entry.as_ref());
            self.process_combat_queue_entry(player, target);
        }
        true
    }

    // ---- Cloak, Mind Blast, Blade Fury, Blade Shield ----

    /// Cloak of Shadows requires an inactive aura. Apply timed passive bonuses to the caster and
    /// curse eligible units in the aura radius with the target state and stats.
    fn cloak_of_shadows(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if !self.ass_valid_state(row.aurastate) || self.u(player).state(row.aurastate as u32) {
            return false;
        }
        let duration = self.skill_calc_value(player, row.auralencalc, skill_id, level);
        let calc0 = self.skill_calc_value(player, row.passivecalc[0], skill_id, level);
        let args = hit::StateArgs {
            unit: player,
            target: player,
            skill: skill_id as u32,
            skill_level: level,
            duration_frames: duration,
            stat: row.passivestat[0] as u32,
            skill_calc: calc0,
            state: row.aurastate as u32,
        };
        let Some(index) = self.set_state_with_expiry_list(args, Expire::Default) else { return false };
        for k in 1..5 {
            if row.passivestat[k] < 0 {
                continue;
            }
            let value = self.skill_calc_value(player, row.passivecalc[k], skill_id, level);
            if value != 0 {
                self.um(player).states.lists[index].set_stat(row.passivestat[k] as u32, value, 0);
            }
        }
        let list = &mut self.um(player).states.lists[index];
        list.set_stat(STAT_MODIFIER_SKILL, skill_id, 0);
        list.set_stat(STAT_MODIFIER_LEVEL, level, 0);
        item_events::sync_state_item_events(self.st, player, row.passivestat);
        self.toggle_gfx(player, row.aurastate as u32);
        self.update_anim_speed(player);
        if !self.ass_valid_state(row.auratargetstate) {
            return false;
        }
        let mut stats = [(-1, 0); 6];
        for (k, slot) in stats.iter_mut().enumerate() {
            slot.0 = row.aurastat[k];
            if row.aurastat[k] >= 0 {
                slot.1 = self.skill_calc_value(player, row.aurastatcalc[k], skill_id, level);
            }
        }
        let radius = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        let state = row.auratargetstate as u32;
        let hits = self.apply_area_effect(player, (0, 0), radius, row.aurafilter as u32, true, |ctx, unit| {
            if ctx.mode_zero_death(unit) {
                return false;
            }
            let stat0 = if stats[0].0 <= 0 { u32::MAX } else { stats[0].0 as u32 };
            let args = hit::StateArgs { unit: player, target: unit, skill: skill_id as u32, skill_level: level, duration_frames: duration, stat: stat0, skill_calc: stats[0].1, state };
            // Expire this list through the curse removal handler.
            let Some(index) = ctx.set_state_with_expiry_list(args, Expire::NecCurse) else { return false };
            for &(id, value) in &stats[1..] {
                if id >= 0 {
                    ctx.um(unit).states.lists[index].set_stat(id as u32, value, 0);
                }
            }
            item_events::sync_state_item_events(ctx.st, unit, row.aurastat);
            ctx.update_anim_speed(unit);
            if ctx.u(unit).kind == UNIT_MONSTER && ctx.can_switch_ai(unit, 10) {
                ctx.attach_ai(unit, 10);
            }
            true
        });
        let frame = self.now();
        self.ass_log(AssEvent::Area { frame, unit: player, func: 47, hits });
        true
    }

    /// Blade Fury fires after the stored frame, advances it by the charge calculation minus one
    /// and holds the animation while channeling.
    fn blade_fury(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let missile = self.ass_charge_up_missile(player, skill_id);
        if missile < 0 {
            return false;
        }
        let gap = self.charge_up_calc(player, skill_id, level) - 1;
        if gap <= 0 {
            return false;
        }
        self.st.combat.do_done.remove(&player);
        let aim = self.target_or_cursor(player);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let now = self.now() as i32;
        let mut fired = false;
        if self.ass_param(player, skill_id) < now {
            let args = missile_args(missile, skill_id, level, None, aim);
            self.creating_missile(player, &args);
            fired = true;
            self.ass_set_param(player, skill_id, now + gap);
            let frame = self.now();
            self.ass_log(AssEvent::Missiles { frame, unit: player, func: 48, missile, cells: vec![aim] });
        }
        if self.u(player).state(STATE_INFERNO) {
            self.setup_anim_events_with_delay(player, 1);
        }
        fired
    }

    /// Mind Blast attempts conversion in the charge or aura radius. Apply damage to units that
    /// resist conversion.
    fn mind_blast(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let at = self.target_or_cursor(player);
        if at.0 == 0 || at.1 == 0 {
            return false;
        }
        let mut radius = self.charge_up_calc(player, skill_id, level);
        if radius == 0 {
            radius = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        }
        let mut damage = Damage::default();
        self.add_random_skill_damage(player, &mut damage, skill_id, level);
        self.set_damage_on_event(player, &mut damage, skill_id, level, row);
        damage.result_flags |= row.result_flags as u16;
        damage.hit_flags |= row.hit_flags;
        let chance = if level <= 0 { 0 } else { skills::diminishing(level, row.param[4], row.param[5]) };
        let (length, range) = (row.param[2], row.param[3]);
        let hits = self.apply_area_effect(player, at, radius, row.aurafilter as u32, false, |ctx, unit| {
            if !ctx.mind_blast_convert(unit, player, chance, length, range) {
                let mut copy = damage.clone();
                ctx.apply_damage_to_unit(player, unit, &mut copy, true);
                ctx.get_hit_calculation(player, unit, &mut copy);
            }
            true
        });
        let frame = self.now();
        self.ass_log(AssEvent::Area { frame, unit: player, func: 51, hits });
        true
    }

    /// Only hostile non-hireling monsters eligible for an AI switch can convert. Roll on the
    /// caster's seed using an inclusive chance. Suspend auras, clear the target and save level
    /// and life before scaling stronger monsters down to the caster's level.
    pub(crate) fn mind_blast_convert(&mut self, unit: UnitId, caster: UnitId, chance: i32, length: i32, range: i32) -> bool {
        if self.u(unit).kind != UNIT_MONSTER || self.ass_is_hireling(unit) || AiHost::alignment(self, unit) != 0 {
            return false;
        }
        if !self.can_switch_ai(unit, 0xB) {
            return false;
        }
        let converted = ((self.um(caster).seed.draw() % 100) as i32) <= chance;
        let frame = self.now();
        self.ass_log(AssEvent::Convert { frame, caster, target: unit, converted });
        if !converted {
            return false;
        }
        let end = (self.um(caster).seed.draw_below(range) as i32).wrapping_add(self.now() as i32).wrapping_add(length);
        let index = match self.u(unit).states.by_state(STATE_CONVERSION) {
            Some(index) => index,
            None => {
                let (kind, guid) = (self.u(caster).kind, self.u(caster).guid);
                let mut list = StatList::new(0x802, end, kind, guid);
                list.state = STATE_CONVERSION;
                list.expire = Expire::AssConversion;
                self.um(unit).states.attach(list);
                self.set_state(unit, STATE_CONVERSION, true);
                self.u(unit).states.by_state(STATE_CONVERSION).expect("conversion list")
            }
        };
        self.um(unit).states.lists[index].set_timeout(end);
        self.set_event_kind(unit, EVENT_REMOVE_STATE, end as u32, 0, 0);
        // Release minions and join the caster's side and unit group.
        self.free_monster_minions(unit);
        crate::monster::live::quest_hooks::set_conversion(self.st, unit, true, true);
        self.create_player_node(caster, unit);
        while let Some(index) = self.u(unit).states.by_flags(8) {
            self.remove_stat_list(unit, index);
        }
        self.um(caster).target = None;
        let target_level = self.u(unit).stat(STAT_LEVEL);
        let caster_level = self.u(caster).stat(STAT_LEVEL);
        if !(target_level != 0 && caster_level < target_level) || self.u(unit).states.by_state(STATE_CONVERSION_SAVE).is_some() {
            return true;
        }
        let (kind, guid) = (self.u(unit).kind, self.u(unit).guid);
        let mut save = StatList::new(0, 0, kind, guid);
        save.state = STATE_CONVERSION_SAVE;
        let hp = self.u(unit).stat(stat::HITPOINTS);
        let max = self.u(unit).stat(STAT_MAXHP);
        save.set_stat(STAT_CONVERSION_LEVEL, target_level, 0);
        save.set_stat(STAT_CONVERSION_MAXHP, max >> 8, 0);
        self.um(unit).states.attach(save);
        let (cur, scaled_max) = skill_pal::conversion_scaled_life(hp, max, caster_level, target_level);
        self.ass_set_current(unit, STAT_LEVEL, caster_level);
        self.ass_set_current(unit, stat::HITPOINTS, cur);
        self.ass_set_current(unit, STAT_MAXHP, scaled_max);
        true
    }

    /// Adjust the unit's own stat list by the difference from the current total.
    fn ass_set_current(&mut self, unit: UnitId, id: u32, value: i32) {
        let current = self.u(unit).stat(id);
        let base = self.u(unit).base_stats().get(&id).copied().unwrap_or(0);
        self.um(unit).set(id, base.wrapping_add(value.wrapping_sub(current)));
    }

    /// Clear the state and mark the skill effect complete.
    pub(crate) fn ass_clear_state_set_flag(&mut self, unit: UnitId, state: u32) {
        self.set_state(unit, state, false);
        self.st.combat.do_done.insert(unit);
    }

    /// After the conversion list expires, restore hostility and the saved level and maximum life.
    /// Preserve the current life fraction, clamped to at least one hit point and at most the
    /// restored maximum. Remove aura lists.
    pub(crate) fn on_ass_conversion_expire(&mut self, unit: UnitId, state: u32) {
        crate::monster::live::quest_hooks::set_conversion(self.st, unit, false, true);
        self.set_state(unit, state, false);
        self.free_unit_nodes(unit);
        if let Some(index) = self.u(unit).states.by_state(STATE_CONVERSION_SAVE) {
            let save = &self.u(unit).states.lists[index];
            let (level, conv_max) = (list_stat(save, STAT_CONVERSION_LEVEL), list_stat(save, STAT_CONVERSION_MAXHP));
            let mut max = self.u(unit).stat(STAT_MAXHP) >> 8;
            let scaled = apply_percent(conv_max, self.u(unit).stat(stat::HITPOINTS) >> 8, max);
            if scaled.max(1) < max {
                max = scaled.max(1);
            }
            self.ass_set_current(unit, STAT_LEVEL, level);
            self.ass_set_current(unit, stat::HITPOINTS, max << 8);
            self.ass_set_current(unit, STAT_MAXHP, conv_max << 8);
            if let Some(index) = self.u(unit).states.by_state(STATE_CONVERSION_SAVE) {
                self.remove_stat_list(unit, index);
            }
        }
        while let Some(index) = self.u(unit).states.by_flags(8) {
            self.remove_stat_list(unit, index);
        }
    }

    /// The area pulse copies one damage roll to all nearby targets. The spinning shield checks
    /// each target independently and adds weapon damage using `SrcDam`. Both use the charge
    /// calculation or the aura radius.
    fn area_pulse(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow, spin: bool) -> bool {
        let mut radius = self.charge_up_calc(player, skill_id, level);
        if radius == 0 {
            radius = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        }
        let mut damage = Damage { hit_flags: 2, ..Damage::default() };
        self.add_random_skill_damage(player, &mut damage, skill_id, level);
        self.set_damage_on_event(player, &mut damage, skill_id, level, row);
        if row.hit_class != 0 {
            damage.hit_class = row.hit_class;
        }
        let tohit = if spin && row.result_flags & 1 == 0 { self.ass_to_hit(player, skill_id, level) } else { 0 };
        let row = row.clone();
        let hits = self.apply_area_effect(player, (0, 0), radius, row.aurafilter as u32, false, |ctx, unit| {
            let mut copy = damage.clone();
            if !spin {
                ctx.apply_damage_to_target(player, unit, &mut copy);
                return true;
            }
            ctx.ass_missile_to_hit(player, unit, row.result_flags as u32, tohit, &mut copy, 1);
            if copy.result_flags & 1 != 0 {
                copy.hit_flags |= row.hit_flags;
                if row.src_dam != 0 {
                    damage::calculate_offensive_damage(ctx, player, unit, &mut copy, 0, row.src_dam as u8);
                }
                ctx.calculate_and_apply_damage(player, unit, &mut copy, 0x80);
                ctx.process_combat_queue_entry(player, unit);
            }
            true
        });
        let frame = self.now();
        self.ass_log(AssEvent::Area { frame, unit: player, func: if spin { 142 } else { 53 }, hits });
        true
    }

    /// Trigger Blade Shield spin damage on each active pulse outside town when
    /// the caster owns the skill.
    fn blade_shield(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if !self.ass_valid_state(row.aurastate) || own_skill_level(self.st, self.u(player), skill_id).is_none_or(|lvl| lvl <= 0) {
            return false;
        }
        if !self.unit_in_town(player) {
            self.area_pulse(player, skill_id, level, row, true);
        }
        true
    }
}

/// Assassin missile movement effects.
pub(crate) const ASS_PORTED_DO: [i32; 2] = [20, 35];

/// Restart the ice missile seed from `TargetX` and unpack the previous offset from `TargetY`. The
/// low bit chooses a quarter-step rotation in either direction. Replace zero components with one
/// and return the new offset and packed state.
pub(crate) fn chaos_ice_turn(target_x: u32, target_y: u32) -> ((i32, i32), u32, u32) {
    let mut seed = Seed::from_initial(target_x);
    let x = i32::from(target_y as u16 as i16);
    let y = i32::from((target_y >> 16) as u16 as i16);
    let (mut new_x, mut new_y) = if seed.draw() & 1 != 0 { (-y, x) } else { (y, -x) };
    new_x = new_x.wrapping_add(x * 4) / 4;
    new_y = new_y.wrapping_add(y * 4) / 4;
    if new_x == 0 {
        new_x = 1;
    }
    if new_y == 0 {
        new_y = 1;
    }
    let packed = (new_y as u32).wrapping_mul(0x10000).wrapping_add(u32::from(new_x as u16));
    ((new_x, new_y), seed.low(), packed)
}

/// Weapon Block's passive stat, layered by item type.
const STAT_PASSIVE_WEAPONBLOCK: u16 = 0x15C;

impl Ctx<'_> {
    /// Start from the unlayered block value and keep the highest bonus matching either equipped
    /// weapon.
    pub(crate) fn ass_passive_weapon_block(&self, unit: UnitId) -> i32 {
        let arms = self.st.combat.arms.get(&unit);
        let is_a = |item_type: i32| {
            arms.is_some_and(|a| a.other.as_ref().is_some_and(|w| w.profile.is_a(item_type)) || a.weapon.as_ref().is_some_and(|w| w.profile.is_a(item_type)))
        };
        let mut best = 0;
        // Learned Weapon Block contributes through a passive list on the same layer as other bonuses.
        for (layer, value) in self.u(unit).stat_layers(STAT_PASSIVE_WEAPONBLOCK, 32) {
            let item_type = i32::from(layer as u16);
            if item_type == 0 {
                best = value;
            } else if is_a(item_type) && value > best {
                best = value;
            }
        }
        best
    }

    /// Get the equipped weapon animation class. Two claws use 13 and empty hands use 0.
    pub(crate) fn ass_weapon_class(&self, unit: UnitId) -> u32 {
        self.st.combat.arms.get(&unit).map_or(0, |a| a.weapon_anim_class)
    }

    /// The Assassin missile do functions before the basic flight.
    pub(super) fn ass_missile_do(&mut self, guid: u32, row: &MissileRow) {
        match row.srv_do_func {
            20 => self.blade_creeper(guid),
            35 => self.chaos_ice(guid, row),
            _ => {}
        }
    }

    /// Follow the living blade and reset the countdown to 10 before the basic step consumes
    /// one frame. End the missile if the blade dies or disappears.
    fn blade_creeper(&mut self, guid: u32) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let here = cell(flight.fixed);
        if self.mode_zero_death(flight.owner) {
            self.hits(guid, None, true);
            self.retire(guid, here, Retire::Expired);
            return;
        }
        self.update_path_to_owner(guid);
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.remaining = 10;
        }
    }

    /// Turn the ice missile via [`chaos_ice_turn`] every `Param1` remaining frames, with a
    /// minimum interval of one.
    fn chaos_ice(&mut self, guid: u32, row: &MissileRow) {
        let interval = row.param[0].max(1);
        let Some(f) = self.st.combat.flights.get_mut(&guid) else { return };
        if f.remaining % interval != 0 {
            return;
        }
        let ((dx, dy), target_x, target_y) = chaos_ice_turn(f.target_xy.0 as u32, f.target_xy.1 as u32);
        let here = cell(f.fixed);
        let aim = (i32::from((here.0 as i16).wrapping_add(dx as i16)), i32::from((here.1 as i16).wrapping_add(dy as i16)));
        let mut seed = Seed::from_initial(f.target_xy.0 as u32);
        seed.draw();
        f.seed = seed;
        f.sp1 = aim;
        f.record_direct_path(&self.st.map);
        if aim != here {
            f.direction = direction(here, aim);
        }
        f.target_xy = (target_x as i32, target_y as i32);
    }

    /// Missile hit effects for wall splash (3), wall sub-missiles (36) and unconditional piercing
    /// (37).
    pub(super) fn ass_hit_function(&mut self, guid: u32, target: Option<UnitId>) -> Option<u32> {
        let flight = self.st.combat.flights.get(&guid)?.clone();
        let row = self.missile_row(flight.missile)?;
        match row.srv_hit_func {
            3 => Some(if target.is_none() { self.area_splash_damage(guid, &flight, &row, None) } else { 0 }),
            36 => {
                if row.hit_sub_missile[0] < 0 {
                    return Some(1);
                }
                if target.is_some() {
                    return Some(0);
                }
                let at = cell(flight.fixed);
                let sub = self.create_missile_at_target(flight.owner, row.hit_sub_missile[0], flight.skill, flight.level, at);
                if let Some(f) = sub.and_then(|g| self.st.combat.flights.get_mut(&g)) {
                    f.target_xy.0 = flight.target_xy.0;
                }
                Some(1)
            }
            37 => Some(if target.is_some() { 2 } else { 0 }),
            _ => None,
        }
    }

    /// Apply splash damage with the row's hit and result flags. Use `sHitPar1` or the aura
    /// radius, at least one. Return 1 on a hit and 3 otherwise.
    pub(super) fn area_splash_damage(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let owner = flight.owner;
        let mut radius = row.hit_par1;
        if radius == 0 {
            let calc = self.skill_row(flight.skill).aurarangecalc;
            radius = self.skill_calc_value(owner, calc, flight.skill, flight.level).max(1);
        }
        let mut flight = flight.clone();
        let mut damage = self.missile_set_damage(&mut flight, target);
        damage.result_flags |= row.result_flags as u16;
        damage.hit_flags |= row.hit_flags as i32;
        let at = cell(flight.fixed);
        let hit = self.apply_area_damage(owner, at, radius, &damage);
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed;
        }
        if hit { 1 } else { 3 }
    }
}

#[cfg(test)]
mod fire_blast_tests {
    use super::*;
    use crate::monster::live::{Area, TimerFamily};
    use crate::monster::live_tests::kill_award_area;

    const SKILL: i32 = 251;
    const CASTER: UnitId = 0;
    const MONSTER: UnitId = 2;
    const AIR_MISSILE: usize = 1;
    const LAND_MISSILE: usize = 2;
    const AIR_VEL: i32 = 24;
    const AIR_RANGE: i32 = 50;

    fn expected_lob_frames(origin: (i32, i32), aim: (i32, i32), velocity: i32) -> i32 {
        let distance = skill_sor::distance_to_xy(origin, aim).max(1) as u32;
        let step = (velocity as u32) << 4;
        let frames = if step != 0 { (distance << 16) / step } else { 0 };
        (frames as i32).clamp(-0x8000, 0x7FFF)
    }

    fn area(native_d2r: bool, count: u8, spread: u8) -> Area {
        let mut area = kill_award_area();
        area.st.rules.native_d2r = native_d2r;
        area.st.units[CASTER as usize].pos = (100, 100);
        area.st.units[MONSTER as usize].pos = (100, 100);
        let mut skills = vec![SkillRow::default(); SKILL as usize + 1];
        let skill = &mut skills[SKILL as usize];
        skill.srvdofunc = 43;
        skill.srvmissile = [-1, AIR_MISSILE as i32, -1, -1];
        skill.prgcalc = [1, 0, 0];
        skill.aurarangecalc = 4;
        let mut missiles = vec![MissileRow::default(); LAND_MISSILE + 1];
        missiles[AIR_MISSILE] = MissileRow {
            vel: AIR_VEL,
            max_vel: AIR_VEL,
            range: AIR_RANGE,
            srv_hit_func: 36,
            hit_sub_missile: [LAND_MISSILE as i32, -1, -1, -1],
            size: 1,
            ..Default::default()
        };
        missiles[LAND_MISSILE] = MissileRow {
            vel: 0,
            range: 20,
            size: 1,
            hit_sub_missile: [-1; 4],
            ..Default::default()
        };
        let skill_code = vec![0, 7, count, 0, 7, spread, 0];
        area.st.combat.rules = Some(CombatRules {
            skills: skills.into(),
            missiles: missiles.into(),
            skill_code: skill_code.into(),
            ..Default::default()
        });
        area
    }

    #[test]
    fn single_point_lob_lands_and_spawns_hit_sub_missile_at_target() {
        for native_d2r in [false, true] {
            let mut area = area(native_d2r, 1, 0);
            let target = (114, 100);
            area.st.combat.sorc.cursor.insert(CASTER, target);

            let ok = area.with_ctx(|ctx| ctx.ass_do(CASTER, SKILL, 1));
            assert!(ok, "native_d2r={native_d2r}");
            assert_eq!(area.st.combat.flights.len(), 1, "native_d2r={native_d2r}");

            let (&air_guid, air) = area.st.combat.flights.iter().next().unwrap();
            let want_frames = expected_lob_frames((100, 100), target, air.velocity);
            assert_eq!(want_frames, 12, "native_d2r={native_d2r}");
            assert_eq!((air.missile, air.total, air.remaining), (AIR_MISSILE, AIR_RANGE, want_frames), "native_d2r={native_d2r}");
            assert!(area.st.combat.ass.log.iter().any(|e| matches!(
                e,
                AssEvent::Missiles { unit: CASTER, func: 43, missile, cells, .. }
                    if *missile == AIR_MISSILE as i32 && cells == &[target]
            )), "native_d2r={native_d2r}");

            for step in 1..want_frames {
                area.st.frame += 1;
                area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Missile]);
                assert!(area.st.combat.flights.contains_key(&air_guid), "native_d2r={native_d2r} still flying on step {step}");
                assert!(!area.st.combat.flights.values().any(|f| f.missile == LAND_MISSILE), "native_d2r={native_d2r} no early sub-missile on step {step}");
            }

            area.st.frame += 1;
            area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Missile]);
            assert!(!area.st.combat.flights.contains_key(&air_guid), "native_d2r={native_d2r} expired on landing frame");
            assert!(area.st.combat.events.contains(&MissileEvent::Retire {
                frame: area.st.frame,
                guid: air_guid,
                cell: target,
                why: Retire::Expired,
            }), "native_d2r={native_d2r}: {:?}", area.st.combat.events);

            let landed: Vec<_> = area.st.combat.flights.values().filter(|f| f.missile == LAND_MISSILE).collect();
            assert_eq!(landed.len(), 1, "native_d2r={native_d2r}");
            assert_eq!(cell(landed[0].fixed), target, "native_d2r={native_d2r}");
        }
    }

    #[test]
    fn multi_point_scatter_lobs_each_missile_to_its_scattered_point() {
        let origin = (100, 100);
        let cursor = (112, 104);
        let (_, expected_points) = scatter_points(origin, cursor, 4, 4);
        assert!(expected_points.len() >= 2);

        let mut area = area(false, 4, 4);
        area.st.combat.sorc.cursor.insert(CASTER, cursor);

        let ok = area.with_ctx(|ctx| ctx.ass_do(CASTER, SKILL, 1));
        assert!(ok);
        assert_eq!(area.st.combat.flights.len(), expected_points.len());

        let mut launched: Vec<_> = area.st.combat.flights.iter().map(|(&g, f)| (g, f.clone())).collect();
        launched.sort_by_key(|&(g, _)| g);
        let mut max_frames = 0;
        for ((_, flight), &point) in launched.iter().zip(&expected_points) {
            let want = expected_lob_frames(origin, point, flight.velocity);
            assert!(want < AIR_RANGE, "expected lob frames {want} below table range {AIR_RANGE}");
            assert_eq!((flight.missile, flight.total, flight.remaining, flight.sp1), (AIR_MISSILE, AIR_RANGE, want, point));
            max_frames = max_frames.max(want);
        }

        for _ in 0..max_frames {
            area.st.frame += 1;
            area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Missile]);
        }

        for &(guid, ref flight) in &launched {
            assert!(!area.st.combat.flights.contains_key(&guid));
            let retire_cell = area.st.combat.events.iter().find_map(|e| match *e {
                MissileEvent::Retire { guid: g, cell: c, why: Retire::Expired, .. } if g == guid => Some(c),
                _ => None,
            }).expect("air missile expired");
            let err = (retire_cell.0 - flight.sp1.0).abs().max((retire_cell.1 - flight.sp1.1).abs());
            assert!(err <= 1, "air missile retired at {retire_cell:?}, expected near {:?}", flight.sp1);
        }
        let mut retire_cells: Vec<(i32, i32)> = launched.iter().map(|&(guid, _)| {
            area.st.combat.events.iter().find_map(|e| match *e {
                MissileEvent::Retire { guid: g, cell: c, why: Retire::Expired, .. } if g == guid => Some(c),
                _ => None,
            }).unwrap()
        }).collect();
        let mut sub_cells: Vec<(i32, i32)> = area.st.combat.flights.values()
            .filter(|f| f.missile == LAND_MISSILE)
            .map(|f| cell(f.fixed))
            .collect();
        retire_cells.sort();
        sub_cells.sort();
        assert_eq!(sub_cells, retire_cells);
    }

    #[test]
    fn rejects_zero_target_coordinates_for_single_and_scatter() {
        for (count, spread) in [(1, 0), (4, 4)] {
            for bad in [(0, 0), (0, 105), (105, 0)] {
                let mut area = area(false, count, spread);
                area.st.combat.sorc.cursor.insert(CASTER, bad);
                assert!(!area.with_ctx(|ctx| ctx.ass_do(CASTER, SKILL, 1)), "count={count} spread={spread} bad={bad:?}");
                assert!(area.st.combat.flights.is_empty());
                assert!(!area.st.combat.ass.log.iter().any(|e| matches!(e, AssEvent::Missiles { .. })));
            }
        }
    }

    #[test]
    fn monster_caster_uses_lob_frames_and_rejects_zero_target() {
        let mut area = area(false, 1, 0);
        area.st.units[MONSTER as usize].path.dynamic.as_mut().unwrap().target = [0, 0];
        assert!(!area.with_ctx(|ctx| ctx.ass_do(MONSTER, SKILL, 1)));
        assert!(area.st.combat.flights.is_empty());

        let target = (114, 100);
        area.st.units[MONSTER as usize].path.dynamic.as_mut().unwrap().target = [target.0 as u16, target.1 as u16];
        assert!(area.with_ctx(|ctx| ctx.ass_do(MONSTER, SKILL, 1)));
        let (&air_guid, air) = area.st.combat.flights.iter().next().unwrap();
        let want_frames = expected_lob_frames((100, 100), target, air.velocity);
        assert_eq!((air.owner, air.total, air.remaining), (MONSTER, AIR_RANGE, want_frames));

        for _ in 0..want_frames {
            area.st.frame += 1;
            area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Missile]);
        }
        assert!(!area.st.combat.flights.contains_key(&air_guid));
        let landed: Vec<_> = area.st.combat.flights.values().filter(|f| f.missile == LAND_MISSILE).collect();
        assert_eq!(landed.len(), 1);
        assert_eq!(cell(landed[0].fixed), target);
    }
}

#[cfg(test)]
mod charge_release_tests {
    use super::*;
    use crate::RuntimeProfile;
    use crate::monster::live::{Area, Event};
    use crate::monster::live_tests::kill_award_area;

    const SKILL: i32 = 1;
    const CASTER: UnitId = 0;
    const MONSTER: UnitId = 2;
    const STATE: u32 = 10;
    const STAT: u32 = 1;
    const NOVA: i32 = 22;
    const MIND_BLAST: i32 = 51;
    const CHARGE_UP: i32 = 34;

    fn area(stacks: bool) -> Area {
        let mut area = kill_award_area();
        area.st.rules.runtime_profile = RuntimeProfile::d2r34_classic_113c();
        area.st.rules.states.flags = vec![0; STATE as usize + 1];
        area.st.rules.states.flags[STATE as usize] = 1 << STATES_FLAG_PROGRESSIVE;
        area.st.rules.states.stats = vec![Default::default(); STAT as usize + 1];
        area.st.units[CASTER as usize].pos = (100, 100);
        area.st.units[MONSTER as usize].pos = (101, 100);
        area.st.units[CASTER as usize].target = Some(MONSTER);
        let mut skills = vec![SkillRow::default(); SKILL as usize + 1];
        let skill = &mut skills[SKILL as usize];
        skill.flags = 4 | if stacks { 0x80 } else { 0 };
        skill.srvdofunc = CHARGE_UP;
        skill.srvprgfunc = [NOVA, MIND_BLAST, NOVA];
        skill.srvmissile = [-1, 1, 2, 3];
        skill.aurastate = STATE as i32;
        skill.aurastat[0] = STAT as i32;
        skill.prgcalc = [1; 3];
        let missile = MissileRow { vel: 24, max_vel: 24, range: 50, size: 1, hit_sub_missile: [-1; 4], ..Default::default() };
        area.st.combat.rules = Some(CombatRules {
            skills: skills.into(),
            missiles: vec![missile; 4].into(),
            skill_code: vec![0, 7, 5, 0].into(),
            ..Default::default()
        });
        area
    }

    fn release(stacks: bool, charges: i32) -> Area {
        let mut area = area(stacks);
        area.with_ctx(|ctx| {
            let (kind, guid) = (ctx.u(CASTER).kind, ctx.u(CASTER).guid);
            let mut list = StatList::new(2, 1000, kind, guid);
            list.state = STATE;
            list.set_stat(STAT_MODIFIER_SKILL, SKILL, 0);
            list.set_stat(STAT_MODIFIER_LEVEL, 1, 0);
            list.set_stat(STAT, charges, 0);
            ctx.um(CASTER).states.attach(list);
            ctx.set_state(CASTER, STATE, true);
            let hit = Damage { result_flags: 1, ..Damage::default() };
            ctx.release_charge_up_attack(CASTER, skill::ATTACK, Some(&hit));
        });
        area
    }

    fn released(area: &Area) -> Vec<i32> {
        area.st.combat.ass.log.iter().filter_map(|e| match e {
            AssEvent::Release { funcs, .. } => Some(funcs.clone()),
            _ => None,
        }).flatten().collect()
    }

    /// Nova launches 64 missiles from the tier's slot and Mind Blast logs its own function.
    fn assert_ran(area: &Area, tiers: &[usize], charges: i32) {
        let funcs: Vec<i32> = tiers.iter().map(|&t| [NOVA, MIND_BLAST, NOVA][t - 1]).collect();
        assert_eq!(released(area), funcs, "{charges} charges");
        for missile in 1..=3 {
            let want = if missile != 2 && tiers.contains(&missile) { 64 } else { 0 };
            assert_eq!(area.st.combat.flights.values().filter(|f| f.missile == missile).count(), want, "{charges} charges, missile {missile}");
        }
        let ran: Vec<i32> = area.st.combat.ass.log.iter().filter_map(|e| match e {
            AssEvent::Skill { func, .. } => Some(*func),
            _ => None,
        }).collect();
        assert_eq!(ran, if tiers.contains(&2) { vec![MIND_BLAST] } else { Vec::new() }, "{charges} charges");
        assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { .. })), "{charges} charges: {:?}", area.st.events);
    }

    #[test]
    fn each_charge_tier_dispatches_its_own_function() {
        for charges in 1..=3 {
            assert_ran(&release(false, charges), &[charges as usize], charges);
        }
    }

    #[test]
    fn stacking_release_dispatches_every_tier_up_to_the_count() {
        for charges in 1..=3 {
            let tiers: Vec<usize> = (1..=charges as usize).collect();
            assert_ran(&release(true, charges), &tiers, charges);
        }
    }

    #[test]
    fn charge_release_dispatches_cross_class_druid_summon_func_119() {
        const DRUID_SUMMON: i32 = 119;
        let mut area = area(false);
        let rules = std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills);
        rules[SKILL as usize].srvprgfunc = [NOVA, DRUID_SUMMON, MIND_BLAST];
        area.with_ctx(|ctx| {
            let (kind, guid) = (ctx.u(CASTER).kind, ctx.u(CASTER).guid);
            let mut list = StatList::new(2, 1000, kind, guid);
            list.state = STATE;
            list.set_stat(STAT_MODIFIER_SKILL, SKILL, 0);
            list.set_stat(STAT_MODIFIER_LEVEL, 1, 0);
            list.set_stat(STAT, 2, 0);
            ctx.um(CASTER).states.attach(list);
            ctx.set_state(CASTER, STATE, true);
            let hit = Damage { result_flags: 1, ..Damage::default() };
            ctx.release_charge_up_attack(CASTER, skill::ATTACK, Some(&hit));
        });
        assert_eq!(released(&area), vec![DRUID_SUMMON]);
        assert!(
            area.st.combat.druid.log.iter().any(|e| matches!(e, super::skill_druid::DruidEvent::Skill { func: DRUID_SUMMON, .. })),
            "expected DruidEvent::Skill with func 119, got {:?}",
            area.st.combat.druid.log
        );
        assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { .. })));
    }
}
