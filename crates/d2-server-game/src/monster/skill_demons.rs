//! Native Warlock demon summons and commands. The pet roster is authoritative
//! at both animation start and impact, since a pet can die between them.

use super::*;
use crate::monster::hit::StateArgs;
use d2_tables::table::Table;
use std::io;

#[path = "skill_blood_oath.rs"]
mod blood_oath;

pub(super) const GOATMAN: i32 = 373;
const DEATH_MARK: i32 = 375;
const TAINTED: i32 = 376;
const DEFILER: i32 = 377;
const BLOOD_OATH: i32 = 378;
const ENGORGE: i32 = 379;
const BLOOD_BOIL: i32 = 380;
pub(crate) const CONSUME: i32 = 381;
const ENEMIES: u32 = 0x8583;

pub(super) fn requires_demon(skill: i32) -> bool {
    matches!(skill, DEATH_MARK | BLOOD_OATH | ENGORGE | BLOOD_BOIL | CONSUME)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Species {
    Monster(i32),
    Superunique(i16),
}

pub(super) fn load_demons(rules: &mut summon::SummonRules, archives: &mut crate::data_source::DataSource) -> io::Result<()> {
    let mut read = |name: &str| -> io::Result<Option<Table>> {
        let path = format!(r"data\global\excel\{name}");
        Ok(archives.read(&path).map_err(io::Error::other)?.map(|m| Table::parse(name, &m.bytes)))
    };
    if let Some(types) = read("pettype.txt")? {
        for (ty, row) in rules.pet_types.iter_mut().zip(types.records()) {
            ty.pool = types.get(row, "pool").trim().parse().unwrap_or(0);
        }
    }
    let Some(pets) = read("monpet.txt")? else { return Ok(()) };
    let mut species = BTreeMap::new();
    if let (Some(classes), Some(bosses)) = (read("monstats.txt")?, read("superuniques.txt")?) {
        rules.bind = skill_bind::BindRules::load(&pets, &classes, &bosses).into();
        for (id, r) in classes.records().into_iter().enumerate() {
            species.insert(classes.get(r, "Id").to_ascii_lowercase(), Species::Monster(id as i32));
        }
        for r in bosses.records() {
            if let Ok(id) = bosses.get(r, "hcIdx").trim().parse() {
                species.insert(bosses.get(r, "Superunique").to_ascii_lowercase(), Species::Superunique(id));
            }
        }
    }
    let mut layers = BTreeMap::new();
    if let Some(skills) = read("skills.txt")? {
        for r in skills.records() {
            if let Ok(id) = skills.get(r, "*Id").trim().parse::<u16>() {
                layers.insert(skills.get(r, "skill").to_ascii_lowercase(), id);
            }
        }
    }
    let Some(stats) = read("itemstatcost.txt")? else { return Ok(()) };
    let ids: BTreeMap<_, _> = stats.records().into_iter().enumerate()
        .map(|(i, r)| (stats.get(r, "Stat").to_ascii_lowercase(), i as u32))
        .collect();
    for row in pets.records() {
        let Some(&key) = species.get(&pets.get(row, "monster").to_ascii_lowercase()) else { continue };
        for k in 1..=5 {
            let name = pets.get(row, &format!("consumestat{k}")).trim().to_ascii_lowercase();
            let Some(&stat) = ids.get(&name) else { continue };
            let code = crate::data_tables::compile_consume_calc(pets.get(row, &format!("consumecalc{k}")));
            if !code.is_empty() {
                let param = pets.get(row, &format!("consumepar{k}")).trim().to_ascii_lowercase();
                let layer = if param.is_empty() { 0 } else if let Some(&id) = layers.get(&param) { id } else { continue };
                rules.consume.entry(key).or_default().push((stat, layer, code));
            }
        }
    }
    Ok(())
}

struct ConsumeSource {
    difficulty: u8,
    rank: i32,
    mark: i32,
}

impl skills::CalcHost for ConsumeSource {
    fn param(&mut self, code: u8) -> i32 {
        match code {
            0 => i32::from(self.difficulty) + 1,
            1 => self.rank,
            2 => self.mark,
            _ => 0,
        }
    }

    fn method(&mut self, index: usize, a: i32, b: i32, _: i32) -> i32 {
        match index {
            0 => a.min(b),
            1 => a.max(b),
            _ => 0,
        }
    }

    fn arg_count(&self, index: usize) -> Option<u8> {
        (index <= 1).then_some(2)
    }
}

impl Ctx<'_> {
    fn demons(&self, caster: UnitId, row: &SkillRow) -> Vec<UnitId> {
        let roster = self.st.combat.summon.pets.get(&caster).and_then(|lists| lists.get(row.pettype as usize));
        roster.into_iter().flat_map(|list| &list.pets)
            .filter_map(|&guid| self.find_monster(guid))
            .filter(|&pet| {
                let u = self.u(pet);
                matches!(u.class_id, 742..=744) && !self.mode_zero_death(pet) && u.room.is_some()
                    && u.stat(stat::HITPOINTS) > 0 && self.ai_owner(pet) == Some(caster)
            })
            .collect()
    }

    /// Consume can also select a bound demon through the shared pet pool.
    fn consume_target(&self, caster: UnitId, pet: UnitId, row: &SkillRow) -> bool {
        let u = self.u(pet);
        if u.kind != UNIT_MONSTER || u.room.is_none() || self.mode_zero_death(pet) || u.stat(stat::HITPOINTS) <= 0
            || self.ai_owner(pet) != Some(caster) || self.find_monster(u.guid) != Some(pet)
        {
            return false;
        }
        let ty = self.st.combat.summon.owners_pet_type(caster, u.guid);
        let Some(types) = self.summon_rules().map(|rules| &rules.pet_types) else { return false };
        let Some(required) = types.get(row.pettype as usize) else { return false };
        ty > 0 && (ty == row.pettype || required.pool > 0 && types.get(ty as usize).is_some_and(|t| t.pool == required.pool))
    }

    pub(super) fn demon_start(&mut self, caster: UnitId, skill: i32, row: &SkillRow) -> bool {
        if self.u(caster).kind != UNIT_PLAYER {
            return false;
        }
        let target = self.u(caster).target;
        match (skill, row.srvstfunc) {
            (GOATMAN | TAINTED | DEFILER, 0) => self.summon_pet_type(skill) > 0 && matches!(row.summon, 742..=744),
            (DEATH_MARK, 0) => target.is_some_and(|t| self.check_target_flags(caster, t, ENEMIES) && !self.unit_in_town(t))
                && !self.demons(caster, row).is_empty(),
            (ENGORGE, 17) => target.is_some_and(|t| !self.unit_in_town(t) && self.is_selectable_corpse(t))
                && !self.demons(caster, row).is_empty(),
            (BLOOD_BOIL, 0) => !self.demons(caster, row).is_empty(),
            (CONSUME, 69) => target.is_some_and(|pet| self.consume_target(caster, pet, row)),
            // Demonic Mastery and Blood Oath are learned passives.
            _ => false,
        }
    }

    pub(super) fn demon_do(&mut self, caster: UnitId, skill: i32, level: i32, func: i32) -> bool {
        let row = self.skill_row(skill);
        if level <= 0 || !self.demon_start(caster, skill, &row) {
            return false;
        }
        let target = self.u(caster).target;
        let applied = match (skill, func, target) {
            (GOATMAN | TAINTED | DEFILER, 56, _) => return self.summon_servant(caster, skill, level, &row),
            (DEATH_MARK, 155, Some(enemy)) => self.death_mark(caster, enemy, level, &row),
            (ENGORGE, 161, Some(corpse)) => self.engorge(caster, corpse, level, &row),
            (BLOOD_BOIL, 160, _) => self.blood_boil(caster, level, &row),
            (CONSUME, 159, Some(pet)) => self.consume_demon(caster, pet, level, &row),
            _ => false,
        };
        if applied {
            self.st.combat.do_done.insert(caster);
            if matches!(skill, ENGORGE | CONSUME) {
                self.warlock_success(caster, skill, target);
            }
        }
        applied
    }

    /// The common summon path has applied slots 1 through 5. Pierce is inherited separately.
    pub(super) fn demon_passives(&mut self, caster: UnitId, pet: UnitId, skill: i32, level: i32) {
        let Some(slots) = self.summon_rules().and_then(|r| r.native_passives.get(skill as usize)).copied() else { return };
        for (id, calc) in slots {
            // Physical resistance, added damage and crushing blow.
            if !matches!(id, 36 | 111 | 136) {
                continue;
            }
            let bonus = self.skill_calc_value(caster, calc, skill, level);
            let base = self.u(pet).base_stats().get(&(id as u32)).copied().unwrap_or(0);
            self.um(pet).set(id as u32, base.wrapping_add(bonus));
            self.stat_item_events(pet, id);
        }
    }

    fn demon_buff(&mut self, caster: UnitId, target: UnitId, skill: i32, level: i32, row: &SkillRow) -> Option<usize> {
        let state = if skill == DEATH_MARK { row.auratargetstate } else { row.aurastate };
        let duration_frames = self.skill_calc_value(caster, row.auralencalc, skill, level);
        if state <= 0 || duration_frames <= 0 {
            return None;
        }
        let args = StateArgs {
            unit: caster, target, skill: skill as u32, skill_level: level, duration_frames,
            stat: u32::MAX, skill_calc: 0, state: state as u32,
        };
        let index = self.set_state_with_expiry_list(args, Expire::Default)?;
        for (id, calc) in row.aurastat.into_iter().zip(row.aurastatcalc) {
            if id < 0 {
                continue;
            }
            let value = self.skill_calc_value(caster, calc, skill, level);
            self.um(target).states.lists[index].set_stat(id as u32, value, 0);
        }
        item_events::sync_state_item_events(self.st, target, row.aurastat);
        self.toggle_gfx(target, state as u32);
        self.update_anim_speed(target);
        Some(index)
    }

    fn death_mark(&mut self, caster: UnitId, enemy: UnitId, level: i32, row: &SkillRow) -> bool {
        let Some(room) = self.u(enemy).room else { return false };
        let at = self.u(enemy).pos;
        let range = self.skill_calc_value(caster, row.aurarangecalc, DEATH_MARK, level);
        if range <= 0 || skill_sor::distance_to_xy(self.u(caster).pos, at) > range {
            return false;
        }
        if self.demon_buff(caster, enemy, DEATH_MARK, level, row).is_none() {
            return false;
        }
        let clear = self.skill_calc_value(caster, row.calc[0], DEATH_MARK, level) != 0;
        let max = self.skill_calc_value(caster, row.calc[1], DEATH_MARK, level).max(0);
        for pet in self.demons(caster, row).into_iter().take(max as usize) {
            if clear {
                for state in [STATE_STUNNED, skill_sor::STATE_FREEZE, super::super::STATE_COLD] {
                    if let Some(i) = self.u(pet).states.by_state(state) {
                        self.remove_stat_list(pet, i);
                    }
                    self.set_state(pet, state, false);
                }
            }
            let mut point = [at.0, at.1];
            let size = size_x(self.st, self.u(pet));
            let near = self.st.map.room_at(at.0, at.1);
            let Some(dest) = crate::world::free_coords::with_neighbour_rooms(&self.st.map, near, &mut point, size, 0x1C09, false) else {
                continue;
            };
            let dest = if self.st.map_rooms { dest as u32 } else { room };
            self.teleport_pet_to_room(pet, (point[0], point[1]), dest);
            self.force_attack_target(pet, enemy);
            if row.sumoverlay > 0 {
                self.set_unit_overlay(pet, row.sumoverlay as i32);
            }
        }
        true
    }

    fn engorge(&mut self, caster: UnitId, corpse: UnitId, level: i32, row: &SkillRow) -> bool {
        let heal = self.skill_calc_value(caster, row.calc[0], ENGORGE, level);
        let mut applied = false;
        for pet in self.demons(caster, row) {
            if self.demon_buff(caster, pet, ENGORGE, level, row).is_some() {
                let amount = apply_percent(self.u(pet).stat(stat::MAXHP), heal, 100);
                self.apply_healing(pet, amount);
                self.send_pet_ally_info(caster, pet);
                applied = true;
            }
        }
        if applied {
            self.set_state(corpse, skill_bar::STATE_CORPSE_NODRAW, true);
        }
        applied
    }

    fn blood_boil(&mut self, caster: UnitId, level: i32, row: &SkillRow) -> bool {
        let pets = self.demons(caster, row);
        let Some(cost_index) = pets.len().min(3).checked_sub(1) else { return false };
        let cost = self.skill_calc_value(caster, row.calc[cost_index], BLOOD_BOIL, level);
        let radius = self.skill_calc_value(caster, row.aurarangecalc, BLOOD_BOIL, level);
        let delay = self.skill_calc_value(caster, row.calc[3], BLOOD_BOIL, level);
        if cost <= 0 || radius <= 0 {
            return false;
        }
        let mut applied = false;
        for pet in pets {
            let hp = self.u(pet).stat(stat::HITPOINTS);
            let loss = apply_percent(self.u(pet).stat(stat::MAXHP), cost, 100);
            if hp - loss < 256 {
                continue;
            }
            self.um(pet).set(stat::HITPOINTS, hp - loss);
            self.send_pet_ally_info(caster, pet);
            self.warlock_success(caster, BLOOD_BOIL, Some(pet));
            applied = true;
            let mut damage = Damage { result_flags: 1, ..Damage::default() };
            self.add_random_skill_damage(caster, &mut damage, BLOOD_BOIL, level);
            self.set_damage_on_event(caster, &mut damage, BLOOD_BOIL, level, row);
            let at = self.u(pet).pos;
            // Skip recent hits so overlapping explosions respect the hit delay.
            self.apply_area_effect(caster, at, radius, ENEMIES | 0x80000, false, |ctx, target| {
                let mut hit = damage.clone();
                ctx.apply_damage_to_target(caster, target, &mut hit);
                if delay > 0 && !ctx.mode_zero_death(target) {
                    let args = StateArgs {
                        unit: caster, target, skill: BLOOD_BOIL as u32, skill_level: level,
                        duration_frames: delay, stat: u32::MAX, skill_calc: 0, state: STATE_JUSTHIT,
                    };
                    ctx.set_state_with_expiry_list(args, Expire::ClearState);
                }
                true
            });
        }
        applied
    }

    pub(super) fn consume_demon(&mut self, caster: UnitId, pet: UnitId, level: i32, row: &SkillRow) -> bool {
        let species = if self.check_monster_type(pet, summon::montype::SUPERUNIQUE) {
            self.st.combat.monskill.boss_no.get(&pet).copied().map(Species::Superunique)
        } else {
            Some(Species::Monster(self.u(pet).class_id))
        };
        let mut source = ConsumeSource {
            difficulty: self.st.rules.difficulty,
            rank: level,
            mark: own_skill_base(self.st, self.u(caster), DEATH_MARK).unwrap_or(0),
        };
        let Some(index) = self.demon_buff(caster, caster, CONSUME, level, row) else { return false };
        // Refreshing at equal level reuses the list. Drop the previous species' bonuses.
        let st = &mut *self.st;
        let Some(rules) = st.combat.rules.as_ref().map(|r| &r.summon) else { return false };
        let list = &mut st.units[caster as usize].states.lists[index];
        for &(stat, layer, _) in rules.consume.values().flatten() {
            list.set_stat(stat, 0, layer);
        }
        if let Some(bonuses) = species.and_then(|key| rules.consume.get(&key)) {
            for (stat, layer, code) in bonuses {
                list.set_stat(*stat, skills::evaluate(code, &mut source), *layer);
            }
        }
        self.reconcile_state_vitals(caster);
        item_events::sync_player_item_events(self.st, caster);
        self.remove_pet_by_guid(caster, self.u(pet).guid, true);
        true
    }

    pub(in crate::monster::live) fn consume_expired(&mut self, caster: UnitId) {
        let max = self.u(caster).stat(stat::MAXHP);
        if self.u(caster).stat(stat::HITPOINTS) > max {
            self.um(caster).set(stat::HITPOINTS, max);
        }
    }
}
