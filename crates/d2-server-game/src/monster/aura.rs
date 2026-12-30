//! Player, hireling and monster auras share periodic updates, target filters and state lists.

use super::*;
use crate::item::statlist::StatCost;
use crate::monster::hit::StateArgs;
use crate::monster::live::EVENT_REMOVE_STATE;
use crate::monster::states::{self, Expire, StatList};
use crate::monster::tables::flag;

/// Periodic skill event.
pub(crate) const EVENT_PERIODIC_SKILLS: u8 = 8;
/// Periodic item-stat aura event.
pub(crate) const EVENT_PERIODIC_STATS: u8 = 9;
/// Item-granted aura stat.
pub(crate) const STAT_ITEM_AURA: u32 = 151;
pub(crate) const STATE_NOMANAREGEN: u32 = 85;
const STATE_POISON: u32 = 2;
const STATE_JUSTHIT: u32 = 86;
pub(crate) const MODIFIERLIST_SKILL: u32 = 350;
pub(crate) const MODIFIERLIST_LEVEL: u32 = 351;
const ITEM_POISONLENGTHRESIST: i32 = 110;
const VELOCITYPERCENT: i32 = 67;
const ATTACKRATE: i32 = 68;
const OTHER_ANIMRATE: u32 = 69;
/// `damageresist`, `magicresist`, `fireresist`, `lightresist`, `coldresist`, `poisonresist`.
const RESISTS: [i32; 6] = [36, 37, 39, 41, 43, 45];
/// MonStats primeevil (byte 0, bit 7) and noaura flags.
const MONFLAG_PRIMEEVIL: usize = 7;
const MONFLAG_NOAURA: usize = 27;

/// The source selects the room list and supplies the attacker for target checks.
/// A missile's owner can change registration between hits.
#[derive(Clone, Copy)]
pub(super) enum AreaSource {
    Actor { unit: UnitId, at: (i32, i32) },
    TargetOrCursor(UnitId),
    Missile(u32),
}

impl AreaSource {
    pub(super) fn attacker(self, st: &State) -> Option<UnitId> {
        match self {
            Self::Actor { unit, .. } | Self::TargetOrCursor(unit) => Some(unit),
            Self::Missile(guid) => missile_owner(st, st.combat.flights.get(&guid)?.owner).map(|u| u.id),
        }
    }
}

/// ItemStatCost fields used when applying an aura.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AuraStat {
    /// Flag bit 4 marks a direct increase to the current stat.
    pub(crate) direct: bool,
    /// `maxstat` (0x32): the cap of a direct stat.
    pub(crate) maxstat: u16,
}

pub(crate) fn aura_stats(costs: &[StatCost]) -> Vec<AuraStat> {
    costs.iter().map(|c| AuraStat { direct: c.flags & 0x10 != 0, maxstat: c.maxstat }).collect()
}

/// Shared state for one aura application.
#[derive(Clone, Debug, Default)]
pub(crate) struct AuraArg {
    pub(crate) skill: i32,
    pub(crate) level: i32,
    /// Duration through the next periodic tick, plus one frame.
    pub(crate) delay: i32,
    pub(crate) state: i32,
    pub(crate) stats: [i32; 6],
    pub(crate) calcs: [i32; 6],
    /// State to remove for function 65 or target stat switch for function 66.
    pub(crate) flag: i32,
    pub(crate) applied: i32,
    /// Last refreshed or attached list.
    pub(crate) list: Option<usize>,
    /// Expiry callback for Holy Freeze on the caster.
    pub(crate) expire: Option<Expire>,
    /// Area damage for offensive auras.
    pub(crate) damage: Option<Damage>,
}

/// Clamp the delay to at least five frames. Use the next multiple after `frame - 1`, plus one.
pub(crate) fn per_delay_interval(frame: i32, per_delay: i32) -> i32 {
    let per_delay = per_delay.max(5);
    (frame - 1 + per_delay) / per_delay * per_delay + 1
}

impl Ctx<'_> {
    /// Check death modes and the dead flag together.
    pub(crate) fn mode_zero_death(&self, unit: UnitId) -> bool {
        super::summon::check_for_mode_zero_death(&*self.st, unit)
    }

    /// Compute the next periodic skill frame.
    pub(crate) fn calc_per_delay_interval(&mut self, unit: UnitId, row: &SkillRow, skill: i32, level: i32) -> i32 {
        let per_delay = self.skill_calc_value(unit, row.perdelay, skill, level);
        per_delay_interval(self.now() as i32, per_delay)
    }

    /// Schedule the next tick. Argument 1 is -1 for the right-hand aura. Other timers store skill
    /// and level.
    pub(crate) fn set_periodic_skill_timer(&mut self, unit: UnitId, skill: i32, level: i32, reset: bool) {
        let row = self.skill_row(skill);
        if !(row.periodic() || row.aura()) {
            return;
        }
        let frame = self.calc_per_delay_interval(unit, &row, skill, level);
        let (arg1, arg2) = if reset { (-1, 0) } else { (skill, level) };
        self.remove_kind_arg(unit, EVENT_PERIODIC_SKILLS, arg1);
        self.set_event_kind(unit, EVENT_PERIODIC_SKILLS, frame as u32, arg1, arg2);
        let now = self.now();
        self.st.combat.sorc.log.push(skill_sor::SorcEvent::Periodic { frame: now, unit, skill: arg1, next: frame as u32 });
    }

    /// Right-hand skill and level.
    fn right_skill(&self, unit: UnitId) -> Option<(i32, i32)> {
        let skill = self.st.combat.right_skill.get(&unit).copied()?;
        let level = skill_level(self.st, self.u(unit), skill);
        Some((skill, level))
    }

    /// Run the periodic skill event.
    pub(crate) fn periodic_skills_callback(&mut self, unit: UnitId, skill: i32, _level: i32) {
        if skill == -1 {
            if let Some((right, level)) = self.right_skill(unit)
                && self.skill_row(right).aura()
                && !self.mode_zero_death(unit)
            {
                self.spawn_missile_function_at(unit, right, level);
                self.set_periodic_skill_timer(unit, right, level, true);
                return;
            }
            self.remove_kind_arg(unit, EVENT_PERIODIC_SKILLS, -1);
            return;
        }
        if skill <= 0 {
            return;
        }
        let row = self.skill_row(skill);
        if row.aurastate >= 0 && self.st.rules.states.valid(row.aurastate as u32) && self.u(unit).state(row.aurastate as u32) {
            let states = &self.u(unit).states;
            if let Some(index) = states.by_state(row.aurastate as u32) {
                let list = &states.lists[index];
                let level = list_stat(list, MODIFIERLIST_LEVEL);
                let owner_skill = list_stat(list, MODIFIERLIST_SKILL);
                if skill_level(self.st, self.u(unit), skill) > 0 && owner_skill == skill {
                    self.spawn_missile_function_at(unit, skill, level);
                    self.set_periodic_skill_timer(unit, skill, level, false);
                    return;
                }
            }
        }
        self.remove_kind_arg(unit, EVENT_PERIODIC_SKILLS, skill);
    }

    /// Schedule the next periodic item-aura tick keyed by `owner_key`.
    pub(crate) fn set_periodic_stat_timer(&mut self, unit: UnitId, owner_key: i32, skill: i32, level: i32) {
        let Some(row) = self.combat_rules().and_then(|r| r.skills.get(usize::try_from(skill).ok()?)).copied() else {
            return;
        };
        if !(row.periodic() || row.aura()) {
            return;
        }
        let frame = self.calc_per_delay_interval(unit, &row, skill, level);
        self.remove_kind_arg(unit, EVENT_PERIODIC_STATS, owner_key);
        self.set_event_kind(unit, EVENT_PERIODIC_STATS, frame as u32, owner_key, skill);
    }

    /// Arm a periodic item-granted aura and run immediate auras right away.
    pub(crate) fn process_periodic_aura_tick(&mut self, unit: UnitId, owner_key: i32, skill: i32, level: i32) {
        let Some(row) = self.combat_rules().and_then(|r| r.skills.get(usize::try_from(skill).ok()?)).copied() else {
            return;
        };
        if !row.aura() || row.aurastate < 0 || !self.st.rules.states.valid(row.aurastate as u32) {
            return;
        }
        self.remove_kind_arg(unit, EVENT_PERIODIC_STATS, owner_key);
        if self.mode_zero_death(unit) || level <= 0 {
            return;
        }
        let next = self.calc_per_delay_interval(unit, &row, skill, level);
        self.set_event_kind(unit, EVENT_PERIODIC_STATS, next as u32, owner_key, skill);
        if row.immediate() {
            self.spawn_missile_function_at(unit, skill, level);
        }
    }

    /// Clear an item-granted aura's state, stat list and periodic timer.
    pub(crate) fn deactivate_aura(&mut self, unit: UnitId, owner_key: i32, skill: i32) {
        let Some(row) = self.combat_rules().and_then(|r| r.skills.get(usize::try_from(skill).ok()?)).copied() else {
            return;
        };
        if !row.aura() || row.aurastate < 0 || !self.st.rules.states.valid(row.aurastate as u32) {
            return;
        }
        let state = row.aurastate as u32;
        self.set_state(unit, state, false);
        if let Some(index) = self.u(unit).states.by_state(state) {
            self.remove_stat_list(unit, index);
            self.update_anim_speed(unit);
        }
        self.remove_kind_arg(unit, EVENT_PERIODIC_STATS, owner_key);
    }

    /// Run a periodic item-granted aura tick using the combined level across equipped items.
    pub(crate) fn periodic_stats_callback(&mut self, unit: UnitId, owner_key: i32, skill: i32) {
        let Some(row) = self.combat_rules().and_then(|r| r.skills.get(usize::try_from(skill).ok()?)).copied() else {
            self.remove_kind_arg(unit, EVENT_PERIODIC_STATS, owner_key);
            return;
        };
        if row.aurastate < 0 || !self.st.rules.states.valid(row.aurastate as u32) || self.mode_zero_death(unit) {
            self.remove_kind_arg(unit, EVENT_PERIODIC_STATS, owner_key);
            return;
        }
        let level = self.u(unit).stat(((skill as u32) << 16) | STAT_ITEM_AURA);
        if level <= 0 {
            self.remove_kind_arg(unit, EVENT_PERIODIC_STATS, owner_key);
            return;
        }
        self.spawn_missile_function_at(unit, skill, level);
        self.set_periodic_stat_timer(unit, owner_key, skill, level);
    }

    /// Reconcile item-granted aura timers against a snapshot of the unit's previous item stats.
    /// Keying each timer by skill ID avoids duplicate pulses when multiple items stack the same aura.
    pub(crate) fn sync_item_auras(&mut self, unit: UnitId, before: &BTreeMap<u32, i32>) {
        if self.combat_rules().is_none() {
            return;
        }
        let after = self.u(unit).item_stats.clone();
        let range = (STAT_ITEM_AURA << 16)..((STAT_ITEM_AURA + 1) << 16);
        let mut keys: Vec<u32> = before
            .range(range.clone())
            .chain(after.range(range))
            .map(|(&key, _)| key)
            .collect();
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            let old = before.get(&key).copied().unwrap_or(0);
            let new = after.get(&key).copied().unwrap_or(0);
            if old == new {
                continue;
            }
            let skill = (key & 0xFFFF) as i32;
            if new > 0 {
                self.process_periodic_aura_tick(unit, skill, skill, new);
            } else {
                self.deactivate_aura(unit, skill, skill);
            }
        }
    }

    /// An aura needs a valid state and positive level. Immediate auras run at once, others attach a
    /// state list. Both schedule the next tick.
    pub(crate) fn init_aura_skill(&mut self, unit: UnitId, skill: i32) {
        let row = self.skill_row(skill);
        if !row.aura() || row.aurastate < 0 || !self.st.rules.states.valid(row.aurastate as u32) {
            return;
        }
        let level = skill_level(self.st, self.u(unit), skill);
        if level <= 0 {
            return;
        }
        let state = row.aurastate as u32;
        if row.immediate() {
            self.spawn_missile_function_at(unit, skill, level);
        } else {
            self.set_state(unit, state, true);
            let (kind, guid) = (self.u(unit).kind, self.u(unit).guid);
            let mut list = match self.u(unit).states.by_state(state) {
                // Reattaching moves the list to the active head.
                Some(index) => self.um(unit).states.lists.remove(index),
                None => {
                    let mut list = StatList::new(0, 0, kind, guid);
                    // The initial placeholder has no effect to unwind.
                    if !self.st.rules.native_d2r {
                        list.expire = Expire::NoCallback;
                    }
                    list
                }
            };
            list.state = state;
            list.skill = skill as u32;
            list.skill_level = level;
            list.set_stat(MODIFIERLIST_SKILL, skill, 0);
            list.set_stat(MODIFIERLIST_LEVEL, level, 0);
            self.um(unit).states.attach(list);
        }
        self.set_periodic_skill_timer(unit, skill, level, true);
    }

    /// Switching right-hand skills clears the previous aura's list, state and timers before
    /// initializing the new aura.
    pub(crate) fn select_right_aura(&mut self, unit: UnitId, previous: Option<i32>, skill: i32) {
        if self.u(unit).kind == UNIT_PLAYER && self.u(unit).state(STATE_NOMANAREGEN) {
            self.set_state(unit, STATE_NOMANAREGEN, false);
        }
        if let Some(previous) = previous {
            let row = self.skill_row(previous);
            if row.aura() && row.aurastate >= 0 {
                let state = row.aurastate as u32;
                if let Some(index) = self.u(unit).states.by_state(state) {
                    if self.st.rules.native_d2r {
                        let list = self.um(unit).states.lists.remove(index);
                        self.reconcile_state_vitals(unit);
                        item_events::sync_state_item_events(self.st, unit, list.stat_ids());
                    } else {
                        // Detaching the aura restores suppressed passives even when
                        // the same skill is immediately selected again.
                        self.remove_stat_list(unit, index);
                    }
                }
                self.set_state(unit, state, false);
                self.remove_kind_arg(unit, EVENT_PERIODIC_SKILLS, -1);
            }
        }
        if self.skill_row(skill).aura() {
            self.init_aura_skill(unit, skill);
        }
    }

    /// Casts and aura ticks share payment, after their separate mana checks.
    pub(crate) fn deduct_mana_cost(&mut self, unit: UnitId, cost: i32) -> bool {
        if self.u(unit).kind != UNIT_PLAYER {
            return true;
        }
        if self.u(unit).state(can_use::STATE_BLOOD_MANA) {
            return self.pay_blood_mana(unit, cost);
        }
        if self.u(unit).stat(cstat::MANA) < cost {
            return false;
        }
        self.add_unit_stat(unit, cstat::MANA, -cost);
        true
    }

    /// The curse's skill sets the life threshold. Only a shortfall at payment forces one HP.
    fn pay_blood_mana(&mut self, unit: UnitId, cost: i32) -> bool {
        if self.u(unit).kind == UNIT_PLAYER && self.u(unit).god_mode {
            return true;
        }
        let curse = self.u(unit).states.by_state(can_use::STATE_BLOOD_MANA);
        if self.u(unit).stat(stat::HITPOINTS) < cost {
            if let Some(index) = curse {
                self.remove_stat_list(unit, index);
            }
            self.um(unit).set(stat::HITPOINTS, 1 << 8);
            return false;
        }
        self.add_unit_stat(unit, stat::HITPOINTS, -cost);
        if let Some(index) = curse {
            let skill = self.u(unit).states.lists[index].skill;
            let threshold = self.skill_row(skill as i32).param[4] << 8;
            if self.u(unit).stat(stat::HITPOINTS) < threshold {
                self.remove_stat_list(unit, index);
            }
        }
        true
    }

    /// Functions 65, 66 and 81 disable mana regeneration and charge the player on success.
    /// Otherwise restore regeneration.
    pub(crate) fn aura_mana(&mut self, unit: UnitId, cost: i32, applied: i32) {
        if cost > 0 && self.u(unit).kind == UNIT_PLAYER {
            if applied > 0 {
                self.set_state(unit, STATE_NOMANAREGEN, true);
                self.deduct_mana_cost(unit, cost);
            } else {
                self.set_state(unit, STATE_NOMANAREGEN, false);
            }
        }
    }

    /// Handle aura expiry.
    pub(crate) fn on_aura_expire(&mut self, unit: UnitId, state: u32) {
        self.set_state(unit, state, false);
        if self.u(unit).state(STATE_NOMANAREGEN) {
            self.set_state(unit, STATE_NOMANAREGEN, false);
        }
        for what in skill_cast::apply_passive_skills(self.st, unit) {
            self.unported(unit, what);
        }
        self.reconcile_state_vitals(unit);
        self.clamp_hp_mana_stamina(unit);
    }

    /// Clamp life, mana and stamina to their maxima.
    fn clamp_hp_mana_stamina(&mut self, unit: UnitId) {
        for (current, max) in [(stat::HITPOINTS, stat::MAXHP), (cstat::MANA, cstat::MAXMANA), (cstat::STAMINA, cstat::MAXSTAMINA)] {
            let (value, cap) = (self.u(unit).stat(current), self.u(unit).stat(max));
            if value > cap {
                self.add_unit_stat(unit, current, cap - value);
            }
        }
    }

    /// Write the base value on the unit's own stat list.
    fn add_unit_stat(&mut self, unit: UnitId, id: u32, delta: i32) {
        let base = self.u(unit).base_stats().get(&id).copied().unwrap_or(0);
        self.um(unit).set(id, base.wrapping_add(delta));
    }

    /// Reduce resistance penalties to one fifth against immune monsters other than hirelings.
    pub(crate) fn clamp_resist_penalty(&self, unit: UnitId, stat: i32, value: i32) -> i32 {
        let u = self.u(unit);
        if RESISTS.contains(&stat) && value <= 0 && u.kind != UNIT_PLAYER && !self.is_hireling(unit) {
            let resist = if self.st.rules.native_d2r {
                // Refreshes and overlapping curses use the same immunity threshold.
                u.states.resistance_before_penalties(stat as u32, u.stat(stat as u32))
            } else {
                // Check the unit's own base resistance so active penalties do not drop it below
                // the immunity threshold on refreshes or overlapping curses.
                u.base_stats().get(&(stat as u32)).copied().unwrap_or(0)
            };
            if resist >= 100 {
                return value / 5;
            }
        }
        value
    }

    /// Whether this unit has a hireling type.
    pub(crate) fn is_hireling(&self, unit: UnitId) -> bool {
        self.merc_type_of(unit) != 0
    }

    /// Hireling type by monster class, or zero for other units.
    pub(crate) fn merc_type_of(&self, unit: UnitId) -> i32 {
        let u = self.u(unit);
        if u.kind == UNIT_MONSTER { crate::monster::monstats::merc_type(u.class_id) } else { 0 }
    }

    /// MonStats cold effect for the difficulty, or -50 for other units.
    pub(crate) fn monster_cold_effect(&self, unit: UnitId) -> i32 {
        if self.u(unit).kind == UNIT_MONSTER {
            let difficulty = usize::from(self.st.rules.difficulty).min(2);
            i32::from(self.st.class_rules(unit).class.cold_effect[difficulty])
        } else {
            -0x32
        }
    }

    /// Poison and active curses with state flag 12 retain `percent` of their remaining duration.
    fn reduce_poison_and_curse_duration(&mut self, unit: UnitId, percent: i32) -> bool {
        let frame = self.now() as i32;
        let mut reduced = false;
        let shorten = |ctx: &mut Self, state: u32| {
            if let Some(index) = ctx.u(unit).states.by_state(state) {
                let left = ctx.u(unit).states.lists[index].timeout - frame;
                let at = apply_percent(left, percent, 100) + frame;
                ctx.um(unit).states.lists[index].timeout = at;
                ctx.set_event_kind(unit, EVENT_REMOVE_STATE, at as u32, 0, 0);
                return true;
            }
            false
        };
        if self.u(unit).state(STATE_POISON) && shorten(self, STATE_POISON) {
            reduced = true;
        }
        let curses: Vec<u32> =
            (0..self.st.rules.states.flags.len() as u32).filter(|&s| self.st.rules.states.flag(s, states::flag::CURSE)).collect();
        for state in curses {
            if !self.u(unit).state(state) || self.u(unit).states.by_state(state).is_none() {
                continue;
            }
            if self.st.rules.states.flag(state, 12) {
                shorten(self, state);
            }
            reduced = true;
        }
        reduced
    }

    /// The installed ItemStatCost row count and the aura columns of `stat`.
    fn aura_stat(&self, stat: i32) -> Option<AuraStat> {
        let count = self.st.rules.states.stats.len() as i32;
        if !(stat > 0 && stat < count) {
            return None;
        }
        Some(self.combat_rules().and_then(|r| r.aura_stats.get(stat as usize)).copied().unwrap_or_default())
    }

    /// Apply the state for `delay` frames, then process nonzero stat pairs. Cleansing shortens
    /// poison, cold limits speed penalties and direct gains respect `maxstat`.
    pub(crate) fn apply_aura_state_to_target(&mut self, caster: UnitId, target: UnitId, arg: &mut AuraArg) -> bool {
        let expire = arg.expire.unwrap_or(if caster == target { Expire::Aura } else { Expire::Default });
        let state = arg.state as u32;
        let args = StateArgs {
            unit: caster,
            target,
            skill: arg.skill as u32,
            skill_level: arg.level,
            duration_frames: arg.delay,
            stat: u32::MAX,
            skill_calc: 0,
            state,
        };
        let Some(index) = self.set_state_with_expiry_list(args, expire) else { return false };
        arg.list = Some(index);
        let count = self.st.rules.states.stats.len() as i32;
        for k in 0..6 {
            let (stat, value) = (arg.stats[k], arg.calcs[k]);
            if value == 0 || !(stat > 0 && stat < count) {
                continue;
            }
            if stat == ITEM_POISONLENGTHRESIST {
                if self.reduce_poison_and_curse_duration(target, value) {
                    arg.applied += 1;
                }
                continue;
            }
            let mut value = self.clamp_resist_penalty(target, stat, value);
            if value == 0 {
                continue;
            }
            let Some(cost) = self.aura_stat(stat) else { continue };
            if !cost.direct {
                if list_stat(&self.u(target).states.lists[index], stat as u32) != value {
                    self.toggle_gfx(target, state);
                }
                if stat == VELOCITYPERCENT || stat == ATTACKRATE {
                    value = value.max(self.monster_cold_effect(target));
                }
                let list = &mut self.um(target).states.lists[index];
                list.set_stat(stat as u32, value, 0);
                if stat == ATTACKRATE {
                    list.set_stat(OTHER_ANIMRATE, value, 0);
                }
                arg.applied += 1;
            } else {
                let current = self.u(target).stat(stat as u32);
                let mut result = value.wrapping_add(current);
                if i32::from(cost.maxstat) < count {
                    result = result.min(self.u(target).stat(u32::from(cost.maxstat)));
                }
                if result != current {
                    self.add_unit_stat(target, stat as u32, result - current);
                    arg.applied += 1;
                }
            }
        }
        item_events::sync_state_item_events(self.st, target, arg.stats);
        self.reconcile_state_vitals(target);
        self.update_anim_speed(target);
        let list = &mut self.um(target).states.lists[index];
        list.set_stat(MODIFIERLIST_SKILL, arg.skill, 0);
        list.set_stat(MODIFIERLIST_LEVEL, arg.level, 0);
        if arg.flag > 0
            && let Some(passive) = self.u(target).states.by_state(arg.flag as u32)
        {
            self.remove_stat_list(target, passive);
            self.toggle_gfx(target, arg.flag as u32);
        }
        arg.list = self.u(target).states.by_state(state);
        true
    }

    /// Resolve owners before checking identity, shared party and alignment.
    pub(crate) fn can_target_ally(&self, unit: UnitId, other: UnitId) -> bool {
        let unit = self.pet_owner(unit).unwrap_or(unit);
        let other = self.pet_owner(other).unwrap_or(other);
        if unit == other {
            return true;
        }
        let (a, b) = (self.u(unit), self.u(other));
        if a.kind == UNIT_PLAYER && b.kind == UNIT_PLAYER {
            let party = |id: UnitId| self.st.combat.parties.get(&id).copied().unwrap_or(NO_PARTY);
            let (pa, pb) = (party(unit), party(other));
            return pa == pb && pb != NO_PARTY;
        }
        let (ua, ub) = (self.unit_alignment(unit), self.unit_alignment(other));
        // Compare unit alignments for alliance.
        if ua != 0 {
            ua == 2 && ub == 2
        } else {
            ub == 0
        }
    }

    /// Players use alignment 1. Monsters use their converted alignment or MonStats Align.
    fn unit_alignment(&self, unit: UnitId) -> i32 {
        let u = self.u(unit);
        if u.kind == UNIT_PLAYER {
            return 1;
        }
        if let Some(&align) = self.st.combat.pal.alignment.get(&unit) {
            return align;
        }
        i32::from(self.st.class_rules(unit).class.align)
    }

    /// Resolve the AI owner first, then hireling or Druid summon ownership.
    fn pet_owner(&self, unit: UnitId) -> Option<UnitId> {
        if let Some(owner) = self.ai_owner(unit) {
            return Some(owner);
        }
        if let Some(&owner) = self.st.combat.druid.pets.get(&unit) {
            return Some(owner);
        }
        let guid = self.u(unit).guid;
        let loot = self.st.loot.as_ref()?;
        let client = loot.inventories.iter().find(|i| i.hireling == Some(guid))?.client;
        (self.u(unit).kind == UNIT_MONSTER).then(|| self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id))?
    }

    /// Filter targets by attackability and validity (0x80 and 0x400), accounting for Redemption.
    /// Flag 0x200 also requires a clear collision line.
    pub(crate) fn check_target_flags(&mut self, unit: UnitId, target: UnitId, flags: u32) -> bool {
        let t = self.u(target);
        match t.kind {
            UNIT_PLAYER => {
                if flags & 1 == 0 {
                    return false;
                }
                if flags & 0x1000 != 0 {
                    if t.mode != pmode::DEAD {
                        return false;
                    }
                } else if matches!(t.mode, pmode::DEAD | pmode::DEATH) {
                    return false;
                }
            }
            UNIT_MONSTER => {
                if flags & 2 == 0 {
                    return false;
                }
                if flags & 0x1000 != 0 {
                    if t.mode != mode::DEAD {
                        return false;
                    }
                } else if t.mode == mode::DEAD || t.mode == mode::DEATH {
                    return false;
                }
                let class = &self.st.class_rules(target).class;
                if flags & 4 != 0 && !(class.flag(flag::L_UNDEAD) || class.flag(flag::H_UNDEAD)) {
                    return false;
                }
                if flags & 0x4000 != 0 && class.flag(flag::BOSS) {
                    return false;
                }
                if flags & 0x40000 != 0 && class.flag(MONFLAG_PRIMEEVIL) {
                    return false;
                }
            }
            _ => return false,
        }
        let selectable = !self.st.combat.pal.unselectable.contains(&target);
        if (flags & 0x80 != 0 || flags & 0x400 != 0) && !selectable {
            return false;
        }
        // Use live AI flags for summons, Bone Wall and freed corpses. Flag 0x100 also checks town
        // rooms.
        let unit_flags = crate::monster::live::ai_view::unit_flags(self, target);
        if (flags & 0x80 != 0 && unit_flags & super::skill_nec::UNITFLAG_CANBEATTACKED == 0)
            || (flags & 0x400 != 0 && unit_flags & super::skill_nec::UNITFLAG_ISVALIDTARGET == 0)
        {
            return false;
        }
        if flags & 0x100 != 0 && self.u(target).room.is_some_and(|room| self.effect_room_in_town(room)) {
            return false;
        }
        if flags & 0x10000 != 0 {
            if !self.can_target_ally(unit, target) {
                return false;
            }
            if self.u(target).kind == UNIT_MONSTER && self.st.class_rules(target).class.flag(flag::NPC) {
                return false;
            }
        }
        if flags & 0x8000 != 0 && !self.can_attack_target(unit, target) {
            return false;
        }
        if flags & 0x20000 != 0 && !HitHost::in_melee_range(self, unit, target, 0) {
            return false;
        }
        if self.st.rules.native_d2r && flags & 0x100000 != 0 {
            let extra = if self.u(unit).kind == UNIT_MONSTER { 3 } else { 1 };
            if !HitHost::in_melee_range(self, unit, target, extra) {
                return false;
            }
        }
        if flags & 0x80000 != 0 && self.u(target).state(STATE_JUSTHIT) {
            return false;
        }
        if flags & 0x200 == 0 {
            return true;
        }
        let (a, b) = (self.u(unit).pos, self.u(target).pos);
        let map = &self.st.map;
        let (Some(room), Some(_)) = (self.u(unit).room, self.u(target).room) else { return false };
        let room = if !self.st.map_rooms && map.rooms.len() == 1 { 0 } else { room as usize };
        !crate::path::unit_line_collision(map, Some(room), a, 0, b, 0, 4)
    }

    /// Converted monsters fight hostiles and cease to be player targets.
    /// [`Self::check_if_can_attack`] resolves owners and alignment overrides.
    pub(crate) fn can_attack_target(&self, attacker: UnitId, defender: UnitId) -> bool {
        self.check_if_can_attack(attacker, defender)
    }

    /// Visit the source's linked rooms in adjacency order even when the effect is
    /// centered elsewhere. A standalone area can share one grid across rooms.
    pub(super) fn effect_rooms(&self, room: u32) -> Vec<u32> {
        let map = &self.st.map;
        if self.st.map_rooms || map.rooms.len() != 1 {
            let from = room as usize;
            if from >= map.rooms.len() {
                return Vec::new();
            }
            if let Some(near) = map.adjacent.get(from) {
                return near.iter().copied()
                    .filter(|&r| r < map.rooms.len() && map.room_act(r) == map.room_act(from))
                    .map(|r| r as u32)
                    .collect();
            }
        }
        self.st.ai.rooms.get(&room).map_or_else(|| vec![room], |r| r.near.clone())
    }

    pub(in crate::monster::live) fn effect_room_in_town(&self, room: u32) -> bool {
        if !self.st.map_rooms && self.st.map.rooms.len() == 1 {
            return self.st.ai.rooms.get(&room).map_or(self.st.map.rooms[0].town, |r| r.town);
        }
        self.st.map.room_in_town(Some(room as usize))
    }

    pub(crate) fn apply_area_effect(
        &mut self,
        owner: UnitId,
        at: (i32, i32),
        radius: i32,
        flags: u32,
        skip_no_aura: bool,
        callback: impl FnMut(&mut Self, UnitId) -> bool,
    ) -> i32 {
        self.apply_area_effect_from(AreaSource::Actor { unit: owner, at }, radius, flags, skip_no_aura, callback)
    }

    /// Visit nearby rooms in order and each room's occupants newest first. Resolve the
    /// position and target flags at the callback, since earlier effects can change them.
    pub(super) fn apply_area_effect_from(
        &mut self,
        source: AreaSource,
        radius: i32,
        flags: u32,
        skip_no_aura: bool,
        mut callback: impl FnMut(&mut Self, UnitId) -> bool,
    ) -> i32 {
        if radius <= 0 {
            return 0;
        }
        let (room, at, excluded) = match source {
            AreaSource::Actor { unit, at } => {
                let Some(room) = self.u(unit).room else { return 0 };
                let at = if at.0 == 0 || at.1 == 0 { self.u(unit).pos } else { at };
                (room, at, Some(unit))
            }
            AreaSource::TargetOrCursor(unit) => {
                let Some(from) = self.u(unit).room else { return 0 };
                let at = self.target_or_cursor(unit);
                if at.0 == 0 || at.1 == 0 {
                    return 0;
                }
                // Targeted effects walk the neighbors of the aim point's room. Standalone
                // areas can share a single collision grid across several logical rooms.
                let room = if !self.st.map_rooms && self.st.map.rooms.len() == 1 {
                    self.live_target(unit).and_then(|id| self.u(id).room).unwrap_or(from)
                } else {
                    let Some(room) = self.st.map.find_better_nearby_room(Some(from as usize), at.0, at.1) else { return 0 };
                    room as u32
                };
                (room, at, None)
            }
            AreaSource::Missile(guid) => {
                let Some(flight) = self.st.combat.flights.get(&guid) else { return 0 };
                let Some(room) = flight.room else { return 0 };
                (room as u32, cell(flight.fixed), None)
            }
        };
        let flags = if flags == 0 { 0x583 } else { flags };
        let r2 = i64::from(radius).pow(2);
        let limit = match self.st.combat.monskill.population_aura {
            Some((caster, last)) if excluded == Some(caster) => last as usize + 1,
            _ => usize::MAX,
        };
        let mut hits = 0;
        let mut candidates = Vec::new();
        for room in self.effect_rooms(room) {
            if flags & 0x2000 != 0 && self.effect_room_in_town(room) {
                continue;
            }
            candidates.clear();
            candidates.extend(self.st.units.iter().take(limit)
                .filter(|u| Some(u.id) != excluded && u.room == Some(room) && matches!(u.kind, UNIT_PLAYER | UNIT_MONSTER))
                .map(|u| (std::cmp::Reverse(u.room_link), u.id)));
            candidates.sort_unstable();
            for &(_, target) in &candidates {
                let t = self.u(target);
                if t.room != Some(room) || (t.kind == UNIT_PLAYER && t.client.is_none()) || self.st.combat.summon.freed.contains(&target) {
                    continue;
                }
                let dx = i64::from(t.pos.0) - i64::from(at.0);
                let dy = i64::from(t.pos.1) - i64::from(at.1);
                if dx * dx + dy * dy > r2 {
                    continue;
                }
                let Some(owner) = source.attacker(self.st) else { return hits };
                if !self.check_target_flags(owner, target, flags) {
                    continue;
                }
                if skip_no_aura && self.u(target).kind == UNIT_MONSTER && self.st.class_rules(target).class.flag(MONFLAG_NOAURA) {
                    continue;
                }
                if callback(self, target) {
                    hits += 1;
                }
            }
        }
        hits
    }
}

/// Base stat at layer zero.
pub(crate) fn list_stat(list: &StatList, stat: u32) -> i32 {
    let key = stat << 16;
    list.stats.binary_search_by_key(&key, |(k, _)| *k).map_or(0, |i| list.stats[i].1)
}
