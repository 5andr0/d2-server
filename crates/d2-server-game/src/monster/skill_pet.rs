//! Native demon attacks use the monster's own skill ranks and animation markers.

use super::*;
use crate::monster::ai::AiHost;
use crate::monster::hit::StateArgs;
use crate::monster::tables::flag;
use super::skill_sor::{Other, UnitEvent};

pub(crate) const HEALTH_LINK: i32 = 405;
pub(crate) const FRENZY: i32 = 417;
pub(crate) const CLEAVE: i32 = 419;

pub(super) fn handles(skill: i32) -> bool {
    matches!(skill, HEALTH_LINK | FRENZY | CLEAVE)
}

enum Attack {
    Frenzy,
    Cleave,
    Link(usize),
}

impl Ctx<'_> {
    fn active_demon(&self, pet: UnitId, class: i32) -> bool {
        let u = self.u(pet);
        if !self.st.rules.native_d2r || u.kind != UNIT_MONSTER || u.class_id != class || u.room.is_none()
            || u.stat(stat::HITPOINTS) <= 0 || self.mode_zero_death(pet) || self.unit_in_town(pet)
        {
            return false;
        }
        self.ai_owner(pet).is_some_and(|owner| {
            let player = self.u(owner);
            player.kind == UNIT_PLAYER && player.client.is_some() && player.room.is_some()
                && player.stat(stat::HITPOINTS) > 0 && !self.mode_zero_death(owner) && !self.unit_in_town(owner)
                && AiHost::unit_act(self, owner) == AiHost::unit_act(self, pet)
                && AiHost::player_pet_type(self, owner, u.guid).is_some()
        })
    }

    fn pet_enemy(&self, id: UnitId) -> bool {
        let u = self.u(id);
        u.room.is_some() && u.stat(stat::HITPOINTS) > 0 && !self.mode_zero_death(id)
            && !self.unit_in_town(id) && !self.st.combat.summon.freed.contains(&id)
            && (u.kind != UNIT_MONSTER || !self.st.class_rules(id).class.flag(flag::NPC) && AiHost::alignment(self, id) != 2)
    }

    /// Recheck ownership, rank and enemies at the marker. Death, dismissal and
    /// changes of allegiance can all happen after the AI has selected a skill.
    fn pet_action(&mut self, pet: UnitId, target: UnitId, skill: i32, level: i32, row: &SkillRow) -> Option<Attack> {
        if !row.native || level <= 0 || !self.pet_enemy(target) {
            return None;
        }
        match (skill, row.srvstfunc, row.srvdofunc) {
            (FRENZY, 67, 9) | (CLEAVE, 68, 164) if self.active_demon(pet, 742)
                && self.check_target_flags(pet, target, 0x8783) && HitHost::in_melee_range(self, pet, target, 0) => {
                if skill == FRENZY {
                    return Some(Attack::Frenzy);
                }
                let id = usize::try_from(mon_skill::sequence_id(self.st, pet, skill)).ok()?;
                let sequence = self.combat_rules()?.monskill.seqs.get(id)?.as_ref()?;
                (id > 0 && sequence.rows.iter().any(|r| r.event == 1)).then_some(Attack::Cleave)
            }
            (HEALTH_LINK, 70, 162) if self.active_demon(pet, 744) => self.link_capacity(pet, target, level, row),
            _ => None,
        }
    }

    pub(in crate::monster::live) fn pet_attack_ready(&mut self, pet: UnitId, target: UnitId, skill: i32) -> bool {
        let level = skill_level(self.st, self.u(pet), skill);
        let row = self.skill_row(skill);
        match self.pet_action(pet, target, skill, level, &row) {
            // AI selection prefers a useful link. The cast itself can still
            // complete if the other enemies leave during the animation.
            Some(Attack::Link(count)) => {
                let source = aura::AreaSource::Actor { unit: pet, at: self.u(target).pos };
                let group = self.link_targets(pet, target, level, &row, count, source);
                let linked = self.linked_enemies(pet, &row);
                group.iter().any(|id| !linked.contains(id)) && (group.len() > 1 || !linked.is_empty())
            }
            other => other.is_some(),
        }
    }

    pub(super) fn pet_attack(&mut self, pet: UnitId, skill: i32, level: i32, func: i32) -> bool {
        let Some(target) = self.u(pet).target else { return false };
        let row = self.skill_row(skill);
        if self.st.combat.current_skill.get(&pet) != Some(&skill) || func != row.srvdofunc
            || level != skill_level(self.st, self.u(pet), skill)
        {
            return false;
        }
        let Some(action) = self.pet_action(pet, target, skill, level, &row) else { return false };
        self.st.combat.do_done.insert(pet);
        match action {
            Attack::Frenzy => self.goatman_frenzy(pet, target, level, &row),
            Attack::Cleave => {
                let (origin, aim) = (self.u(pet).pos, self.u(target).pos);
                let slices = self.skill_calc_value(pet, row.calc[4], skill, level);
                let total = self.skill_calc_value(pet, row.calc[5], skill, level);
                let reach = self.melee_range_plus_four(pet);
                self.apply_area_effect(pet, origin, reach, row.aurafilter as u32, false, |ctx, victim| {
                    if ctx.mode_zero_death(pet) || !ctx.pet_enemy(victim) || !HitHost::in_melee_range(ctx, pet, victim, 1)
                        || !skill_warlock_weapon::inside_arc(origin, aim, ctx.u(victim).pos, slices, total)
                    {
                        return false;
                    }
                    ctx.skill_melee_swing(pet, victim, skill, level, &row)
                });
            }
            Attack::Link(count) => {
                let targets = self.link_targets(pet, target, level, &row, count, aura::AreaSource::TargetOrCursor(pet));
                return self.link_enemies(pet, targets, level, &row);
            }
        }
        true
    }

    /// The timed target lists own the links. Queue-one events provide an index
    /// without retaining a second roster through expiry, death or slot reuse.
    fn linked_enemies(&self, pet: UnitId, row: &SkillRow) -> Vec<UnitId> {
        self.owned_links(pet, row).into_iter().filter(|&id| self.pet_enemy(id)).collect()
    }

    fn owned_links(&self, pet: UnitId, row: &SkillRow) -> Vec<UnitId> {
        let guid = self.u(pet).guid;
        self.st.combat.sorc.unit_events.iter().filter_map(|(&id, events)| {
            if !events.iter().any(|e| e.skill == HEALTH_LINK && e.func == 38) {
                return None;
            }
            let enemy = self.st.units.get(id as usize)?;
            let list = &enemy.states.lists[enemy.states.by_state(row.auratargetstate as u32)?];
            (list.skill == HEALTH_LINK as u32 && list.owner_type == UNIT_MONSTER && list.owner_guid == guid
                && enemy.state(list.state)).then_some(id)
        }).collect()
    }

    /// Removing the caster state also ends its targets' links, even if
    /// the Defiler was dismissed before their own timers ran.
    pub(in crate::monster::live) fn expire_health_link(&mut self, pet: UnitId, state: u32) {
        let row = self.skill_row(HEALTH_LINK);
        if !row.native || state != row.aurastate as u32 || self.u(pet).kind != UNIT_MONSTER {
            return;
        }
        for id in self.owned_links(pet, &row) {
            if let Some(index) = self.u(id).states.by_state(row.auratargetstate as u32) {
                self.remove_stat_list(id, index);
            }
        }
    }

    fn link_capacity(&mut self, pet: UnitId, target: UnitId, level: i32, row: &SkillRow) -> Option<Attack> {
        if row.aurastate <= 0 || row.auratargetstate <= 0 || row.auraevent[0] != 11 || row.auraeventfunc[0] != 38
            || !self.check_target_flags(pet, target, row.aurafilter as u32)
        {
            return None;
        }
        let linked = self.linked_enemies(pet, row);
        let refresh = linked.contains(&target);
        if !refresh && self.u(target).state(row.auratargetstate as u32) {
            return None;
        }
        let cap = self.skill_calc_value(pet, row.calc[1], HEALTH_LINK, level).max(0) as usize;
        let per_cast = self.skill_calc_value(pet, row.calc[2], HEALTH_LINK, level).max(0) as usize;
        let remaining = cap.saturating_sub(linked.len());
        (remaining > 0 && per_cast > 0).then_some(Attack::Link(per_cast.min(remaining + usize::from(refresh))))
    }

    pub(super) fn start_health_link(&mut self, pet: UnitId, row: &SkillRow) -> bool {
        let Some(target) = self.u(pet).target else { return false };
        let level = skill_level(self.st, self.u(pet), HEALTH_LINK);
        if !matches!(self.pet_action(pet, target, HEALTH_LINK, level, row), Some(Attack::Link(_))) {
            return false;
        }
        let duration_frames = self.skill_calc_value(pet, row.auralencalc, HEALTH_LINK, level);
        let args = StateArgs {
            unit: pet, target: pet, skill: HEALTH_LINK as u32, skill_level: level, duration_frames,
            stat: u32::MAX, skill_calc: 0, state: row.aurastate as u32,
        };
        duration_frames > 0 && self.set_state_with_expiry_list(args, Expire::Default).is_some()
    }

    /// The primary consumes the first slot even on refresh. Secondary links
    /// follow the area walk around the primary and only attach to monsters.
    fn link_targets(&mut self, pet: UnitId, target: UnitId, level: i32, row: &SkillRow, count: usize, source: aura::AreaSource) -> Vec<UnitId> {
        let radius = self.skill_calc_value(pet, row.aurarangecalc, HEALTH_LINK, level);
        let mut targets = vec![target];
        self.apply_area_effect_from(source, radius, row.aurafilter as u32, false, |ctx, id| {
            if targets.len() >= count || id == target || ctx.u(id).kind != UNIT_MONSTER
                || ctx.u(id).state(row.auratargetstate as u32) || !ctx.pet_enemy(id)
            {
                return false;
            }
            targets.push(id);
            true
        });
        targets
    }

    fn link_enemies(&mut self, pet: UnitId, targets: Vec<UnitId>, level: i32, row: &SkillRow) -> bool {
        let duration_frames = self.skill_calc_value(pet, row.auralencalc, HEALTH_LINK, level);
        let args = |target, state| StateArgs {
            unit: pet, target, skill: HEALTH_LINK as u32, skill_level: level, duration_frames,
            stat: u32::MAX, skill_calc: 0, state,
        };
        if duration_frames <= 0 || !self.u(pet).state(row.aurastate as u32) {
            return false;
        }
        let mut attached = false;
        for (slot, enemy) in targets.into_iter().enumerate() {
            if slot > 0 && self.set_state_with_expiry_list(args(pet, row.aurastate as u32), Expire::Default).is_none() {
                break;
            }
            let state = row.auratargetstate as u32;
            if self.set_state_with_expiry_list(args(enemy, state), Expire::Default).is_some() {
                self.toggle_gfx(enemy, state);
                self.set_aura_events(enemy, HEALTH_LINK, level, &SkillRow { aurastate: row.auratargetstate, ..*row });
                attached = true;
            }
        }
        attached
    }

    /// Share a fraction of each direct damage channel before resistance. Like
    /// reflected hits, secondary hits skip on-hit effects and cannot feed back.
    pub(super) fn health_link_event(&mut self, victim: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let (Other::Unit(attacker), Some(hit)) = (other, damage) else { return 0 };
        if hit.result_flags & 0x20 != 0 {
            return 0;
        }
        let row = self.skill_row(HEALTH_LINK);
        let states = &self.u(victim).states;
        let Some(index) = states.by_state(row.auratargetstate as u32) else { return 0 };
        let list = &states.lists[index];
        if list.skill != HEALTH_LINK as u32 || list.owner_type != UNIT_MONSTER || !self.pet_enemy(victim) {
            return 0;
        }
        let Some(pet) = self.find_monster(list.owner_guid) else { return 0 };
        if !self.active_demon(pet, 744) || !self.u(pet).state(row.aurastate as u32)
            || !self.check_target_flags(pet, victim, row.aurafilter as u32)
        {
            return 0;
        }
        let percent = self.skill_calc_value(pet, row.calc[0], HEALTH_LINK, event.level).clamp(0, 100);
        let share = |value: i32| apply_percent(value.max(0), percent, 100);
        let copy = Damage {
            result_flags: 0x21, phys: share(hit.phys), mag: share(hit.mag), fire: share(hit.fire),
            ltng: share(hit.ltng), cold: share(hit.cold), ..Damage::default()
        };
        if (copy.phys | copy.mag | copy.fire | copy.ltng | copy.cold) == 0 {
            return 0;
        }
        let mut count = 0;
        for enemy in self.linked_enemies(pet, &row) {
            if enemy == victim || enemy == attacker || !self.check_target_flags(pet, enemy, row.aurafilter as u32)
                || !self.can_attack_target(attacker, enemy)
            {
                continue;
            }
            let mut shared = copy.clone();
            self.apply_damage_to_unit(attacker, enemy, &mut shared, true);
            self.get_hit_calculation(attacker, enemy, &mut shared);
            count += 1;
        }
        count
    }
}
