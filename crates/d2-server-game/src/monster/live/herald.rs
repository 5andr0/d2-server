//! Game-wide Herald progression. A warning reserves a location independently
//! of the corpse, which can disappear before placement.

use super::*;
use combat::summon::{montype, uflag};

const DELAY: u32 = 5 * 25;
const MAX_TIER: usize = 5;

#[derive(Default)]
struct Progress {
    registered: u32,
    kills: u32,
}

#[derive(Clone, Copy)]
struct Pending {
    start: u32,
    room: u32,
    level: u32,
    pos: (i32, i32),
    class: i32,
    killer: UnitId,
}

#[derive(Default)]
pub(super) struct Encounters {
    levels: BTreeMap<u32, Progress>,
    pending: Option<Pending>,
    last_tier: usize,
}

impl Encounters {
    pub(super) fn rotate(&mut self) {
        self.pending = None;
        for progress in self.levels.values_mut() {
            progress.kills = 0;
        }
    }

    fn next_tier(&self) -> usize {
        (self.last_tier + 1).min(MAX_TIER)
    }
}

impl State {
    /// Count fresh handoffs once, even before a rotation. Live summons and
    /// reloaded records never increase this fallback population.
    pub(super) fn register_herald_population(&mut self, unit: UnitId, spawn: &SpawnSpec) {
        let rules = self.class_rules(unit);
        let class = &rules.class;
        if !rules.expansion || rules.difficulty != 2 || class.align != 0
            || !class.flag(flag::KILLABLE) || class.flag(flag::NEVER_COUNT)
        {
            return;
        }
        let level = spawn.creation_level.map(|origin| origin.id).or_else(|| room_level(self, spawn.room));
        if let Some(level) = level.filter(|&level| level > 0) {
            let progress = self.heralds.levels.entry(level as u32).or_default();
            progress.registered = progress.registered.saturating_add(1);
        }
    }

    fn completion(&self, level: u32) -> f64 {
        let Some(progress) = self.heralds.levels.get(&level) else { return 0.0 };
        // Estimate total population by extrapolating the current density over
        // rooms not yet checked. Partial hosts may only know registered spawns.
        let region = self.quests.as_ref().and_then(|q| q.regions.get(&(level as i32)));
        let mut population = f64::from(progress.registered.max(1));
        if let Some(region) = region.filter(|r| r.spawn > 0) {
            population = f64::from(region.spawn);
            if region.rooms_count > 0 && region.level_rooms > region.rooms_count {
                population *= f64::from(region.level_rooms) / f64::from(region.rooms_count);
            }
        }
        (f64::from(progress.kills) / population).min(1.0)
    }

    fn group_completion(&self, zone: &ActiveZone, group: &str) -> f64 {
        let mut total = 0.0;
        let mut complete = 0.0;
        for level in zone.herald_levels.iter().filter(|l| l.zone_data_id == group) {
            total += level.zone_completion_weight;
            complete += level.zone_completion_weight * self.completion(level.level_id);
        }
        (complete / total * 100.0).clamp(0.0, 100.0)
    }

    fn herald_class(&self, victim: UnitId, level: i32) -> Option<i32> {
        let eligible = |class: &MonClass| {
            class.align == 0 && !class.cannot_desecrate && !class.cannot_herald
                && class.flag(flag::KILLABLE) && !class.flag(flag::NEVER_COUNT)
                && !class.flag(flag::NPC) && !class.flag(flag::BOSS) && !class.flag(flag::PRIME_EVIL)
                && !ai_view::monster_interacts(self, class.id)
        };
        let class = &self.class_rules(victim).class;
        let special = self.combat.summon.mon_type.get(&victim).copied().unwrap_or(0) & montype::SUPERUNIQUE != 0
            || self.combat.monskill.boss_no.contains_key(&victim);
        if !special && eligible(class) {
            return Some(class.id);
        }
        // A quest actor can contribute a kill. Substitute an ordinary loaded
        // class from this level's random roster without copying any quest data.
        self.level_regions.get(&level)?.fields.iter().find_map(|field| {
            let id = i32::from(field.class_id);
            let row = &pick_rules(&self.rules, &self.classes, id).class;
            (field.rarity > 0 && id != class.id && row.id == id && eligible(row)).then_some(id)
        })
    }
}

impl Ctx<'_> {
    pub(super) fn herald_kill(&mut self, victim: UnitId, attacker: UnitId) {
        let Some((zone, _)) = &self.st.terror_zone else { return };
        let rules = self.st.class_rules(victim);
        let unit = self.u(victim);
        if !rules.native_d2r || !rules.expansion || rules.difficulty != 2 || zone.herald_tiers.is_empty()
            || unit.kind != UNIT_MONSTER || unit.summoner || unit.terror.is_some_and(|t| t.herald.is_some())
            || self.st.combat.summon.summoned.contains(&victim) || self.st.combat.summon.has_flag(victim, uflag::NOXP)
            || quest_hooks::alignment(self.st, victim) != 0
        {
            return;
        }
        let Some(killer) = self.kill_experience_owner(attacker, victim) else { return };
        let Some(room) = unit.room else { return };
        let Some(live) = self.st.ai.rooms.get(&room).filter(|r| r.populated && !r.town && r.level > 0) else { return };
        let level = live.level as u32;
        let Some(group) = zone.herald_level(level) else { return };
        let pos = unit.pos;
        let progress = self.st.heralds.levels.entry(level).or_default();
        progress.kills = progress.kills.saturating_add(1);
        if self.st.heralds.pending.is_some() {
            return;
        }
        let completion = self.st.group_completion(zone, &group.zone_data_id);
        let Some(chance) = zone.herald_chance_at(self.st.heralds.next_tier(), completion) else { return };
        if chance <= 0.0 || f64::from(self.st.combat.game_seed.draw()) >= chance * 4_294_967_296.0 {
            return;
        }
        let Some(class) = self.st.herald_class(victim, live.level) else { return };
        self.st.heralds.pending = Some(Pending { start: self.now(), room, level, pos, class, killer });
    }

    fn spawn_herald(&mut self, pending: Pending, tier: usize) -> Option<UnitId> {
        let Pending { room, pos, class, killer, .. } = pending;
        // Flag 8 keeps a bonus encounter out of quest spawn and kill counts.
        let id = self.spawn_monster_at_room_pos(killer, room, pos, class, mode::NEUTRAL, -1, 8)
            .or_else(|| self.spawn_monster_at_room_pos(killer, room, pos, class, mode::NEUTRAL, 3, 8))?;
        self.set_monster_data_flags(id, 1 | montype::UNIQUE, true);
        // Retain the base modifiers so the assignment includes the unique
        // flags and name seed, even without additional random enchantments.
        let modifiers = vec![1, 2, 3, 4];
        for &umod in &modifiers {
            self.umod_init(id, combat::umod::UmodInit { umod, apply: true, ..Default::default() }, false);
        }
        self.st.combat.summon.umods.insert(id, modifiers);
        self.apply_herald_tier(id, tier as u32);
        let name = self.st.combat.monskill.name_seed.get(&id).copied().unwrap_or_default();
        let Some(herald) = self.um(id).terror.as_mut().and_then(|t| t.herald.as_mut()) else {
            self.free_server_unit(id);
            return None;
        };
        herald.live_name = Some(name);
        Some(id)
    }
}

impl Area {
    pub(super) fn deliver_herald(&mut self) {
        let Some(pending) = self.st.heralds.pending else { return };
        if self.st.frame.wrapping_sub(pending.start) < DELAY {
            return;
        }
        self.st.heralds.pending = None;
        let room = pending.room;
        if !self.st.occupied_rooms.contains(&room)
            || !self.st.ai.rooms.get(&room).is_some_and(|r| r.populated && !r.town && r.level == pending.level as i32)
            || !self.st.map.rooms.get(room as usize).is_some_and(|grid| grid.contains(pending.pos.0, pending.pos.1))
        {
            return;
        }
        let tier = self.st.heralds.next_tier();
        let previous = self.st.map.active_act;
        self.st.map.active_act = Some(self.st.map.room_act(room as usize));
        let created = self.with_ctx(|ctx| ctx.spawn_herald(pending, tier));
        self.st.map.active_act = previous;
        if created.is_none() {
            return;
        }
        self.st.heralds.last_tier = tier;
        let Some((zone, _)) = &self.st.terror_zone else { return };
        let Some(group) = zone.herald_level(pending.level) else { return };
        for level in zone.herald_levels.iter().filter(|l| l.zone_data_id == group.zone_data_id) {
            if let Some(progress) = self.st.heralds.levels.get_mut(&level.level_id) {
                progress.kills = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests;
