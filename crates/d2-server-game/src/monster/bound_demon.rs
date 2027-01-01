use std::io;

use d2_save::layout::{
    char_stats::{self, CharStat, CharStats},
    d2r_item_lists::Demon,
};
use d2_tables::{BaseColumns, SaveTables, StatColumns};

use super::skill_bind::BIND;
use super::summon::{montype, uflag};
use super::*;
use crate::monster::ai::ModeChange;
use crate::monster::live::{Area, SpawnSpec, attach_monster_path, monster_regen, push_monster_without_room, quest_hooks};

pub(crate) const DEMON_TYPE_STANDARD: u16 = 1;
pub(crate) const DEMON_TYPE_SUPER_UNIQUE: u16 = 2;
pub(crate) const DEMON_RECORD_LEN: usize = 90;
const DEMON_NUM_STATS: u16 = 16;
const STAT_END: u16 = 0x1ff;

struct DemonTables<'a>(&'a dyn SaveTables);

impl SaveTables for DemonTables<'_> {
    fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
        self.0.base(code)
    }

    fn stat(&self, id: u16) -> Option<StatColumns> {
        Some(StatColumns { csv_bits: 32, ..self.0.stat(id)? })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BoundDemonOrigin {
    pub(crate) num_stats: u16,
    pub(crate) difficulty: u8,
    pub(crate) game_version: u8,
    pub(crate) is_ladder: u32,
    pub(crate) game_type: u8,
    pub(crate) level_id: u32,
    pub(crate) monster_level: u8,
    pub(crate) is_terrorized: u8,
    pub(crate) terror_zone_param: u32,
    pub(crate) level_bonus: u32,
    pub(crate) bonus_damage_percent: u32,
    pub(crate) player_count_hp_bonus: i32,
    pub(crate) player_count_experience_bonus: i32,
    pub(crate) player_count_skill_bonus: i32,
    pub(crate) player_count_difficulty: i32,
    pub(crate) player_count: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BoundDemonSave {
    pub(crate) demon_type: u16,
    pub(crate) class_id: u16,
    pub(crate) name_seed: u16,
    pub(crate) mon_flags: u16,
    pub(crate) origin: BoundDemonOrigin,
    pub(crate) components: [u8; 16],
    pub(crate) mon_umod: [u8; 9],
    pub(crate) stats: Vec<(u16, u32, u32)>,
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn scale_hp(hp: i32, from_max: i32, to_max: i32) -> i32 {
    let from_max = from_max.max(1);
    let to_max = to_max.max(1);
    let hp = hp.clamp(1, from_max);
    if from_max == to_max {
        return hp;
    }
    if hp == from_max {
        return to_max;
    }
    let scaled = (i64::from(hp) * i64::from(to_max) + i64::from(from_max) / 2) / i64::from(from_max);
    (scaled as i32).clamp(1, to_max)
}

fn sanitize_umods(ids: impl IntoIterator<Item = u8>, rules: Option<&umod::UmodRules>) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    for id in ids {
        let valid = rules.map_or((1..=umod::MAX_UMOD_ID).contains(&id), |r| r.is_valid(id));
        if valid && !out.contains(&id) {
            out.push(id);
            if out.len() == 9 {
                break;
            }
        }
    }
    out
}

impl BoundDemonSave {
    pub(crate) fn from_d2s(demon: &Demon, tables: &dyn SaveTables) -> Option<Self> {
        let rec = &demon.record;
        if rec.len() != DEMON_RECORD_LEN {
            return None;
        }
        let raw_type = u16_at(rec, 0);
        let raw_class = u16_at(rec, 2);
        // Zero in the 1-based class slot marks an invalid record without wrapping to u16::MAX.
        let (demon_type, class_id) = match raw_class.checked_sub(1) {
            Some(id) => (raw_type, id),
            None => (0, 0),
        };
        let mut components = [0u8; 16];
        components.copy_from_slice(&rec[62..78]);
        let mut mon_umod = [0u8; 9];
        mon_umod.copy_from_slice(&rec[78..87]);
        let stat_end = STAT_END;
        let decoded = CharStats::decode(&demon.stats, &char_stats::Params {}, &DemonTables(tables)).ok()?;
        let stats = decoded
            .stats
            .into_iter()
            .take_while(|row| row.id != stat_end)
            .map(|row| (row.id, row.param.unwrap_or(0) as u32, row.value.unwrap_or(0) as u32))
            .collect();
        Some(Self {
            demon_type,
            class_id,
            name_seed: u16_at(rec, 4),
            mon_flags: u16_at(rec, 6),
            origin: BoundDemonOrigin {
                num_stats: u16_at(rec, 8),
                difficulty: rec[10],
                game_version: rec[11],
                is_ladder: u32_at(rec, 14),
                game_type: rec[18],
                level_id: u32_at(rec, 22),
                monster_level: rec[26],
                is_terrorized: rec[27],
                terror_zone_param: u32_at(rec, 30),
                level_bonus: u32_at(rec, 34),
                bonus_damage_percent: u32_at(rec, 38),
                player_count_hp_bonus: u32_at(rec, 42) as i32,
                player_count_experience_bonus: u32_at(rec, 46) as i32,
                player_count_skill_bonus: u32_at(rec, 50) as i32,
                player_count_difficulty: u32_at(rec, 54) as i32,
                player_count: u32_at(rec, 58) as i32,
            },
            components,
            mon_umod,
            stats,
        })
    }

    pub(crate) fn to_d2s(&self, tables: &dyn SaveTables) -> io::Result<Demon> {
        let mut record = Vec::with_capacity(DEMON_RECORD_LEN);
        let num_stats = if self.origin.num_stats == 0 { DEMON_NUM_STATS } else { self.origin.num_stats };
        record.extend_from_slice(&self.demon_type.to_le_bytes());
        record.extend_from_slice(&self.class_id.wrapping_add(1).to_le_bytes());
        record.extend_from_slice(&self.name_seed.to_le_bytes());
        record.extend_from_slice(&self.mon_flags.to_le_bytes());
        record.extend_from_slice(&num_stats.to_le_bytes());
        record.push(self.origin.difficulty);
        record.push(self.origin.game_version);
        record.extend_from_slice(&0u16.to_le_bytes());
        record.extend_from_slice(&self.origin.is_ladder.to_le_bytes());
        record.push(self.origin.game_type);
        record.extend_from_slice(&[0u8; 3]);
        record.extend_from_slice(&self.origin.level_id.to_le_bytes());
        record.push(self.origin.monster_level);
        record.push(self.origin.is_terrorized);
        record.extend_from_slice(&0u16.to_le_bytes());
        record.extend_from_slice(&self.origin.terror_zone_param.to_le_bytes());
        record.extend_from_slice(&self.origin.level_bonus.to_le_bytes());
        record.extend_from_slice(&self.origin.bonus_damage_percent.to_le_bytes());
        record.extend_from_slice(&(self.origin.player_count_hp_bonus as u32).to_le_bytes());
        record.extend_from_slice(&(self.origin.player_count_experience_bonus as u32).to_le_bytes());
        record.extend_from_slice(&(self.origin.player_count_skill_bonus as u32).to_le_bytes());
        record.extend_from_slice(&(self.origin.player_count_difficulty as u32).to_le_bytes());
        record.extend_from_slice(&(self.origin.player_count as u32).to_le_bytes());
        record.extend_from_slice(&self.components);
        record.extend_from_slice(&self.mon_umod);
        record.extend_from_slice(&[0u8; 3]);
        debug_assert_eq!(record.len(), DEMON_RECORD_LEN);

        let stat_end = STAT_END;
        let mut rows = Vec::with_capacity(self.stats.len() + 1);
        for &(id, param, value) in &self.stats {
            if id >= stat_end {
                continue;
            }
            let Some(col) = tables.stat(id) else { continue };
            if (col.csv_param == 0 && param != 0) || (col.csv_param > 0 && u64::from(param) >= (1u64 << col.csv_param)) {
                continue;
            }
            rows.push(CharStat { id, param: Some(u64::from(param)), value: Some(u64::from(value)) });
        }
        rows.push(CharStat { id: stat_end, param: None, value: None });
        let stats = CharStats { stats: rows, ..Default::default() }
            .encode(&DemonTables(tables))
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        let stats_size = u16::try_from(stats.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bound demon stat list exceeds u16 length"))?;
        Ok(Demon { stats_size, record, stats })
    }

    pub(crate) fn stat(&self, id: u16) -> Option<i32> {
        self.stats.iter().find(|&&(sid, param, _)| sid == id && param == 0).map(|&(_, _, val)| val as i32)
    }
}

impl Area {
    pub(crate) fn bound_demon_save_data(&self, client: usize) -> Option<BoundDemonSave> {
        let owner = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))?.id;
        let bind_row = self.st.combat.rules.as_ref()?.skills.get(BIND as usize)?;
        let pet_type = bind_row.pettype as u8 as usize;
        if pet_type == 0 {
            return None;
        }
        let summon = &self.st.combat.summon;
        let pets = &summon.pets.get(&owner)?.get(pet_type)?.pets;
        let unit = pets.iter().find_map(|&guid| {
            let u = self.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid && !summon.freed.contains(&u.id))?;
            if summon::check_for_mode_zero_death(&self.st, u.id) || u.stat(stat::HITPOINTS) <= 0 {
                return None;
            }
            Some(u)
        })?;
        let mon_flags = summon.mon_type.get(&unit.id).copied().unwrap_or(0);
        let (demon_type, class_id) = if mon_flags & montype::SUPERUNIQUE != 0
            && let Some(&boss_no) = self.st.combat.monskill.boss_no.get(&unit.id)
            && boss_no >= 0
        {
            (DEMON_TYPE_SUPER_UNIQUE, boss_no as u16)
        } else {
            (DEMON_TYPE_STANDARD, u16::try_from(unit.class_id).ok()?)
        };
        let name_seed = self.st.combat.monskill.name_seed.get(&unit.id).copied().unwrap_or(0);
        let mut mon_umod = [0u8; 9];
        if let Some(umods) = summon.umods.get(&unit.id) {
            let umod_rules = self.st.combat.rules.as_ref().map(|r| &r.monskill.umod);
            for (dst, src) in mon_umod.iter_mut().zip(sanitize_umods(umods.iter().copied(), umod_rules)) {
                *dst = src;
            }
        }
        let origin = summon.bound_origin.get(&unit.id).copied().unwrap_or_else(|| BoundDemonOrigin {
            num_stats: DEMON_NUM_STATS,
            difficulty: self.st.rules.difficulty,
            game_version: 3,
            is_ladder: u32::from(self.st.ladder),
            game_type: if self.st.rules.multiplayer { 3 } else { 0 },
            level_id: unit.level.and_then(|lvl| u32::try_from(lvl).ok()).unwrap_or(0),
            monster_level: unit.stat(stat::LEVEL).clamp(0, i32::from(u8::MAX)) as u8,
            is_terrorized: u8::from(unit.desecrated()),
            terror_zone_param: 0,
            level_bonus: 0,
            bonus_damage_percent: 0,
            player_count_hp_bonus: 0,
            player_count_experience_bonus: 0,
            player_count_skill_bonus: 0,
            player_count_difficulty: 0,
            player_count: unit.stat(stat::MONSTER_PLAYERCOUNT).max(1),
        });
        let effective_max_hp = unit.stat(stat::MAXHP).max(1);
        let max_hp = unit.base_stats().get(&stat::MAXHP).copied().filter(|&v| v > 0).unwrap_or(effective_max_hp);
        let hp = scale_hp(unit.stat(stat::HITPOINTS), effective_max_hp, max_hp);
        let level = unit.stat(stat::LEVEL).max(1);
        let exp = unit.stat(stat::EXPERIENCE);
        let stats = vec![
            (stat::HITPOINTS as u16, 0, hp as u32),
            (stat::MAXHP as u16, 0, max_hp as u32),
            (stat::LEVEL as u16, 0, level as u32),
            (stat::EXPERIENCE as u16, 0, exp as u32),
        ];
        Some(BoundDemonSave {
            demon_type,
            class_id,
            name_seed,
            mon_flags,
            origin,
            components: unit.components,
            mon_umod,
            stats,
        })
    }

    pub(crate) fn can_respawn_bound_demon(&self, saved: &BoundDemonSave) -> Option<(i32, Option<i16>)> {
        let combat_rules = self.st.combat.rules.as_ref()?;
        let bind_row = combat_rules.skills.get(BIND as usize)?;
        if !self.st.rules.native_d2r || (bind_row.pettype as u8 as i32) <= 0 {
            return None;
        }
        let resolved = match saved.demon_type {
            DEMON_TYPE_STANDARD => {
                if saved.mon_flags & montype::SUPERUNIQUE != 0 {
                    eprintln!("live world: skipping saved standard bound demon with superunique flag");
                    return None;
                }
                Some((i32::from(saved.class_id), None))
            }
            DEMON_TYPE_SUPER_UNIQUE => i16::try_from(saved.class_id)
                .ok()
                .and_then(|boss| self.super_unique_class_id(usize::from(saved.class_id)).map(|class| (class, Some(boss)))),
            other => {
                eprintln!("live world: skipping saved bound demon with unknown demon_type {other}");
                return None;
            }
        };
        let Some((class_id, boss_no)) = resolved else {
            eprintln!("live world: skipping saved bound demon with unknown superunique id {}", saved.class_id);
            return None;
        };
        let valid_class = class_id >= 0
            && (self.has_monstats_row(class_id)
                || !self.has_monstats_table()
                    && (self.st.rules.class.id == class_id
                        || self.st.classes.iter().any(|r| r.class.id == class_id)
                        || combat_rules.summon.classes.is_some() && class_id < combat_rules.summon.monstats_count));
        if !valid_class {
            eprintln!("live world: skipping saved bound demon with unknown monster class {class_id}");
            return None;
        }
        if !combat_rules.summon.bind.allows(class_id, boss_no) {
            eprintln!("live world: skipping saved bound demon class {class_id} (boss {boss_no:?}) not allowlisted by Bind Demon");
            return None;
        }
        Some((class_id, boss_no))
    }

    pub(crate) fn respawn_bound_demon(
        &mut self,
        client: usize,
        saved: &BoundDemonSave,
        guid: u32,
        seed: (u32, u32),
        at: (i32, i32),
        room: u32,
    ) -> Option<UnitId> {
        let (class_id, boss_no) = self.can_respawn_bound_demon(saved)?;
        let owner = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))?.id;
        self.with_ctx(|ctx| ctx.restore_bound_demon(owner, saved, class_id, boss_no, guid, seed, at, room))
    }
}

impl Ctx<'_> {
    #[allow(clippy::too_many_arguments)]
    fn restore_bound_demon(
        &mut self,
        owner: UnitId,
        saved: &BoundDemonSave,
        class_id: i32,
        boss_no: Option<i16>,
        guid: u32,
        seed: (u32, u32),
        at: (i32, i32),
        room: u32,
    ) -> Option<UnitId> {
        // The owner supplies Bind Demon on every admission. A saved modifier
        // level cannot grant the skill or override the character's current rank.
        let bind_level = own_skill_level(self.st, self.u(owner), BIND).or_else(|| {
            item_charges::charged_skills(self.st, owner)
                .into_iter()
                .filter(|node| node.skill == BIND)
                .map(|node| node.effective_level(self.st))
                .max()
        })?;
        if bind_level <= 0 {
            return None;
        }
        if !self.ensure_class(class_id) {
            eprintln!("live world: skipping saved bound demon with unloadable monster class {class_id}");
            return None;
        }
        let row = self.skill_row(BIND);
        let pet_type = self.summon_pet_type(BIND);
        if pet_type <= 0 {
            return None;
        }
        let spawn_at = if self.st.ai.rooms.contains_key(&room) {
            crate::monster::live::ai_view::place_monster(self, owner, room, at, class_id, 4, 0x42).unwrap_or(at)
        } else {
            at
        };
        let spec = SpawnSpec { guid, x: spawn_at.0, y: spawn_at.1, seed, room, class: Some(class_id), creation_level: None };
        let monster = push_monster_without_room(self.st, &spec);
        let unit = self.finish_monster_init(monster);
        let counts = self.st.class_rules(unit).class.components.counts;
        let mut comps = [0u8; 16];
        for (slot, (&raw, &limit)) in saved.components.iter().zip(counts.iter()).enumerate() {
            if limit > 0 && raw < limit {
                comps[slot] = raw;
            }
        }
        self.um(unit).components = comps;
        if saved.origin.level_id != 0 {
            self.um(unit).level = Some(saved.origin.level_id as i32);
        }
        let saved_level = saved
            .stat(stat::LEVEL as u16)
            .filter(|&lvl| lvl > 0)
            .or_else(|| (saved.origin.monster_level > 0).then_some(i32::from(saved.origin.monster_level)));
        if let Some(level) = saved_level {
            self.um(unit).set(stat::LEVEL, level);
        }
        if let Some(exp) = saved.stat(stat::EXPERIENCE as u16) {
            self.um(unit).set(stat::EXPERIENCE, exp);
        }
        if saved.origin.player_count > 0 {
            self.um(unit).set(stat::MONSTER_PLAYERCOUNT, saved.origin.player_count);
        }
        if let Some(boss) = boss_no {
            self.st.combat.monskill.boss_no.insert(unit, boss);
        }
        if saved.name_seed != 0 {
            self.st.combat.monskill.name_seed.insert(unit, saved.name_seed);
        }
        if saved.mon_flags != 0 {
            self.st.combat.summon.mon_type.insert(unit, saved.mon_flags);
        }

        self.free_monster_minions(unit);
        self.free_unit_nodes(unit);
        if let Some(ai) = self.um(unit).ai.as_mut() {
            ai.ai.clear(1 | 2);
        }
        self.assign_minion_owner(unit, Some(owner), false, false);
        self.set_owner_guid_and_type(unit, owner);
        self.store_owner(unit, Some(owner));
        self.st.combat.summon.switch_ai.remove(&unit);
        self.st.combat.summon.set_flag(unit, uflag::ISREVIVE | uflag::NOXP | uflag::NOTC, true);
        quest_hooks::set_alignment(self.st, unit, 1, true);

        let limit = self.skill_calc_value(owner, row.petmax, BIND, bind_level).max(1);
        self.resummon_pet(owner, Some(unit), pet_type, limit);
        self.create_player_node(owner, unit);

        self.apply_summon_buffs(owner, unit, BIND, bind_level, 0);
        self.apply_summon_resist_passive(owner, unit);
        let umod_rules = self.st.combat.rules.as_ref().map(|r| &r.monskill.umod);
        let saved_umods = sanitize_umods(saved.mon_umod, umod_rules);
        for &umod in &saved_umods {
            if !self.st.combat.summon.umods.get(&unit).is_some_and(|ids| ids.contains(&umod)) {
                self.init_umods(unit, umod, true);
            }
        }
        // Restore exact saved flags, name seed and umod ordering after modifier initializers run.
        if saved.mon_flags != 0 {
            self.st.combat.summon.mon_type.insert(unit, saved.mon_flags);
        } else {
            self.st.combat.summon.mon_type.remove(&unit);
        }
        if saved.name_seed != 0 {
            self.st.combat.monskill.name_seed.insert(unit, saved.name_seed);
        }
        if !saved_umods.is_empty() {
            self.st.combat.summon.umods.insert(unit, saved_umods);
        } else {
            self.st.combat.summon.umods.remove(&unit);
        }

        if let Some(level) = saved_level {
            self.um(unit).set(stat::LEVEL, level);
        }
        if let Some(exp) = saved.stat(stat::EXPERIENCE as u16) {
            self.um(unit).set(stat::EXPERIENCE, exp);
        }
        let saved_base_max = saved.stat(stat::MAXHP as u16).filter(|&v| v > 0);
        if let Some(max_hp) = saved_base_max {
            self.um(unit).set(stat::MAXHP, max_hp);
        }
        match self.skill_calc_value(owner, row.calc[6], BIND, bind_level) {
            1 => self.um(unit).set(stat::HPREGEN, 0),
            2 => {
                let rate = self.st.class_rules(unit).class.damage_regen;
                let max = self.u(unit).stat(stat::MAXHP);
                self.um(unit).set(stat::HPREGEN, monster_regen(max, rate));
            }
            _ => {}
        }
        let effective_max_hp = self.u(unit).stat(stat::MAXHP).max(1);
        // Rejoining heals the pet after applying its base stats and active bonuses.
        self.um(unit).set(stat::HITPOINTS, effective_max_hp);

        self.st.combat.summon.bound_origin.insert(unit, saved.origin);
        self.register_warlock_minion(unit, BIND, bind_level);
        attach_monster_path(self.st, unit as usize);
        self.st.combat.summon.summoned.insert(unit);
        let (x, y) = self.u(unit).pos;
        let change = ModeChange { mode: mode::NEUTRAL, target: None, x, y, path_type: None };
        self.lifecycle_transition(unit, change, true);
        self.um(unit).pending_spawn = true;
        self.reschedule_think(unit);
        self.send_pet_ally_info(owner, unit);
        Some(unit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monster::live_tests::kill_award_area;
    use d2_gs::d2gs_messages::ServerMessage;

    struct DemonTestTables;

    impl SaveTables for DemonTestTables {
        fn base(&self, _: [u8; 4]) -> Option<BaseColumns> {
            None
        }

        fn stat(&self, id: u16) -> Option<StatColumns> {
            matches!(id, 6 | 7 | 12 | 13 | 351).then_some(StatColumns::default())
        }
    }

    fn bind_area() -> Area {
        let mut area = kill_award_area();
        area.st.rules.native_d2r = true;
        let mut rows = vec![SkillRow::default(); BIND as usize + 1];
        let row = &mut rows[BIND as usize];
        row.native = true;
        row.srvstfunc = 64;
        row.srvdofunc = 158;
        row.pettype = 21;
        row.aurastate = 207;
        let mut rules = CombatRules { skills: rows.into(), ..Default::default() };
        rules.summon.pet_types = vec![summon::PetTypeRow { basemax: 1, ..Default::default() }; 22];
        rules.summon.monstats_count = area.st.rules.class.id + 1;
        rules.summon.bind = skill_bind::BindRules::allow_for_test([area.st.rules.class.id], []).into();
        area.st.combat.rules = Some(rules);
        area.st.combat.set_player_skill(0, BIND, 12);
        area
    }

    #[test]
    fn bound_demon_codec_capture_respawn_and_clear_round_trip() {
        let mut area = bind_area();
        let class_id = area.st.rules.class.id;
        area.with_ctx(|ctx| {
            let pet = 2;
            ctx.um(pet).set(stat::MAXHP, 400 << 8);
            ctx.um(pet).set(stat::HITPOINTS, 150 << 8);
            ctx.um(pet).set(stat::LEVEL, 37);
            ctx.um(pet).set(stat::EXPERIENCE, 9876);
            ctx.st.combat.summon.mon_type.insert(pet, montype::UNIQUE | montype::CHAMPION);
            ctx.st.combat.monskill.name_seed.insert(pet, 0xBEEF);
            ctx.st.combat.summon.umods.insert(pet, vec![5, 6, 27]);
            ctx.assign_minion_owner(pet, Some(0), false, false);
            ctx.set_owner_guid_and_type(pet, 0);
            ctx.store_owner(pet, Some(0));
            ctx.resummon_pet(0, Some(pet), 21, 1);
            ctx.register_warlock_minion(pet, BIND, 12);
        });

        let saved = area.bound_demon_save_data(0).expect("bound demon captured");
        assert_eq!(saved.demon_type, DEMON_TYPE_STANDARD);
        assert_eq!(saved.class_id, class_id as u16);
        assert_eq!(saved.mon_flags, montype::UNIQUE | montype::CHAMPION);
        assert_eq!(saved.name_seed, 0xBEEF);
        assert_eq!(&saved.mon_umod[..4], &[5, 6, 27, 0]);
        assert_eq!(saved.stat(stat::HITPOINTS as u16), Some(150 << 8));
        assert_eq!(saved.stat(stat::MAXHP as u16), Some(400 << 8));
        assert_eq!(saved.stat(stat::LEVEL as u16), Some(37));
        assert_eq!(saved.stat(aura::MODIFIERLIST_LEVEL as u16), None);

        let tables = DemonTestTables;
        let encoded = saved.to_d2s(&tables).unwrap();
        assert_eq!(encoded.record.len(), DEMON_RECORD_LEN);
        assert_eq!(usize::from(encoded.stats_size), encoded.stats.len());
        let decoded = BoundDemonSave::from_d2s(&encoded, &tables).unwrap();
        assert_eq!(decoded, saved);

        let mut saved = saved;
        saved.stats.push((aura::MODIFIERLIST_LEVEL as u16, 0, 20));
        let mut fresh = bind_area();
        fresh.st.combat.skill_levels.remove(&0);
        let before = fresh.st.units.len();
        assert!(fresh.respawn_bound_demon(0, &saved, 777, (11, 22), (102, 100), 0).is_none());
        assert_eq!(fresh.st.units.len(), before);
        // The fixture caps ranks at four. A current rank of three must win
        // over both the saved modifier and the previous owner's rank.
        fresh.st.combat.set_player_skill(0, BIND, 3);
        let before_direct = fresh.st.combat.direct.len();
        let restored = fresh
            .respawn_bound_demon(0, &saved, 777, (11, 22), (102, 100), 0)
            .expect("bound demon respawned");
        let u = &fresh.st.units[restored as usize];
        assert_eq!(u.guid, 777);
        assert_eq!(u.class_id, class_id);
        assert_eq!(u.stat(stat::MAXHP), 400 << 8);
        assert_eq!(u.stat(stat::HITPOINTS), 400 << 8);
        assert_eq!(u.stat(stat::LEVEL), 37);
        assert_eq!(u.stat(stat::EXPERIENCE), 9876);
        assert_eq!(fresh.st.combat.summon.mon_type.get(&restored).copied(), Some(montype::UNIQUE | montype::CHAMPION));
        assert_eq!(fresh.st.combat.monskill.name_seed.get(&restored).copied(), Some(0xBEEF));
        assert_eq!(fresh.st.combat.summon.umods.get(&restored).map(Vec::as_slice), Some(&[5u8, 6, 27][..]));
        assert_eq!(fresh.st.combat.warlock.minion_level(777), Some(3));
        assert_eq!(fresh.st.combat.summon.owners_pet_type(0, 777), 21);
        assert!(fresh.st.combat.direct[before_direct..].iter().any(|&(to, ref pkt)| {
            to == 0
                && matches!(
                    ServerMessage::decode(pkt),
                    Ok(ServerMessage::PetUpdate(p))
                        if p.add == 1 && p.pet_type == 21 && p.monstats == class_id as u16 && p.pet_id == 777
                )
        }));

        fresh.with_ctx(|ctx| ctx.remove_pet_by_guid(0, 777, true));
        assert_eq!(fresh.bound_demon_save_data(0), None, "dead/removed demon clears save data");
    }

    #[test]
    fn invalid_saved_bound_demon_is_skipped_without_panic() {
        let mut area = bind_area();
        for bad in [
            BoundDemonSave { demon_type: DEMON_TYPE_STANDARD, class_id: 9999, ..Default::default() },
            BoundDemonSave { demon_type: DEMON_TYPE_SUPER_UNIQUE, class_id: 999, ..Default::default() },
            BoundDemonSave { demon_type: 99, class_id: 0, ..Default::default() },
            BoundDemonSave { demon_type: 0, class_id: 0, ..Default::default() },
        ] {
            assert_eq!(area.can_respawn_bound_demon(&bad), None);
            assert_eq!(area.respawn_bound_demon(0, &bad, 888, (1, 2), (102, 100), 0), None);
        }
        let zero_class = Demon { stats_size: 4, record: vec![0; DEMON_RECORD_LEN], stats: vec![b'g', b'f', 0xff, 0x01] };
        let parsed = BoundDemonSave::from_d2s(&zero_class, &DemonTestTables).unwrap();
        assert_eq!(area.can_respawn_bound_demon(&parsed), None);
    }

    #[test]
    fn non_allowlisted_saved_demon_is_refused_without_panic() {
        let mut area = bind_area();
        let allowed_class = area.st.rules.class.id;
        let unlisted_class = allowed_class + 1;
        let mut unlisted_rules = area.st.rules.clone();
        unlisted_rules.class.id = unlisted_class;
        area.st.classes.push(unlisted_rules);
        let mut su_bin = Vec::with_capacity(4 + 3 * 0x34);
        su_bin.extend_from_slice(&3u32.to_le_bytes());
        for (hc_idx, class) in [(0i32, unlisted_class), (1, allowed_class), (2, allowed_class)] {
            let mut row = [0u8; 0x34];
            row[4..8].copy_from_slice(&class.to_le_bytes());
            row[8..12].copy_from_slice(&hc_idx.to_le_bytes());
            su_bin.extend_from_slice(&row);
        }
        area.set_super_uniques(&su_bin);
        let rules = area.st.combat.rules.as_mut().unwrap();
        rules.summon.monstats_count = unlisted_class + 1;
        rules.summon.bind = skill_bind::BindRules::allow_for_test([allowed_class], [(1, allowed_class)]).into();

        // Standard unlisted class, unlisted superunique, mismatched superunique class, and unnumbered superunique are all refused.
        for refused in [
            BoundDemonSave { demon_type: DEMON_TYPE_STANDARD, class_id: unlisted_class as u16, ..Default::default() },
            BoundDemonSave { demon_type: DEMON_TYPE_SUPER_UNIQUE, class_id: 0, mon_flags: montype::SUPERUNIQUE, ..Default::default() },
            BoundDemonSave { demon_type: DEMON_TYPE_SUPER_UNIQUE, class_id: 2, mon_flags: montype::SUPERUNIQUE, ..Default::default() },
            BoundDemonSave {
                demon_type: DEMON_TYPE_STANDARD,
                class_id: allowed_class as u16,
                mon_flags: montype::SUPERUNIQUE,
                ..Default::default()
            },
        ] {
            assert_eq!(area.can_respawn_bound_demon(&refused), None);
            assert_eq!(area.respawn_bound_demon(0, &refused, 889, (1, 2), (102, 100), 0), None);
        }
        let allowed_su = BoundDemonSave {
            demon_type: DEMON_TYPE_SUPER_UNIQUE,
            class_id: 1,
            mon_flags: montype::SUPERUNIQUE | montype::UNIQUE,
            ..Default::default()
        };
        assert_eq!(area.can_respawn_bound_demon(&allowed_su), Some((allowed_class, Some(1))));
    }

    #[test]
    fn multi_rejoin_hp_is_stable_with_aura_and_temporary_max_life_buffs() {
        use crate::monster::states::StatList;

        let make_area = || {
            let mut area = bind_area();
            let rules = area.st.combat.rules.as_mut().unwrap();
            let mut code = Vec::new();
            let aura_calc = code.len() as i32;
            code.extend([7, 50, 0]);
            let skills = std::sync::Arc::make_mut(&mut rules.skills);
            let row = &mut skills[BIND as usize];
            row.calc = [-1; 10];
            row.aurastat = [-1; 6];
            row.aurastat[0] = stat::ITEM_MAXHP_PERCENT as i32;
            row.aurastatcalc[0] = aura_calc;
            rules.skill_code = code.into();
            rules.summon.stat_events.resize(stat::ITEM_MAXHP_PERCENT as usize + 1, [0; 4]);
            area
        };

        let mut area = make_area();
        let class_id = area.st.rules.class.id;
        let (base_max, aura_eff_max) = area.with_ctx(|ctx| {
            let pet = 2;
            ctx.um(pet).set(stat::MAXHP, 400 << 8);
            ctx.assign_minion_owner(pet, Some(0), false, false);
            ctx.set_owner_guid_and_type(pet, 0);
            ctx.store_owner(pet, Some(0));
            ctx.resummon_pet(0, Some(pet), 21, 1);
            ctx.apply_summon_buffs(0, pet, BIND, 12, 0);
            let post_base = ctx.u(pet).base_stats().get(&stat::MAXHP).copied().unwrap();
            let post_eff = ctx.u(pet).stat(stat::MAXHP);
            assert_eq!(post_eff, post_base + post_base / 2);
            // Attach a temporary Battle Orders +50% max-life state on top of the +50% Bind Demon aura.
            let mut bo = StatList::new(0, 0, UNIT_MONSTER, ctx.u(pet).guid);
            bo.state = 32;
            bo.set_stat(stat::ITEM_MAXHP_PERCENT, 50, 0);
            ctx.um(pet).states.attach(bo);
            ctx.set_state(pet, 32, true);
            assert_eq!(ctx.u(pet).base_stats().get(&stat::MAXHP).copied(), Some(post_base));
            assert_eq!(ctx.u(pet).stat(stat::MAXHP), post_base * 2);
            ctx.um(pet).set(stat::HITPOINTS, post_base);
            ctx.register_warlock_minion(pet, BIND, 12);
            (post_base, post_eff)
        });

        let first_save = area.bound_demon_save_data(0).expect("bound demon saved");
        assert_eq!(first_save.class_id, class_id as u16);
        assert_eq!(first_save.stat(stat::MAXHP as u16), Some(base_max));
        assert_eq!(first_save.stat(stat::HITPOINTS as u16), Some(base_max / 2));

        let mut current_save = first_save.clone();
        for cycle in 0..3 {
            let mut rejoined = make_area();
            let restored = rejoined
                .respawn_bound_demon(0, &current_save, 700 + cycle, (5, 6), (102, 100), 0)
                .expect("respawned");
            let u = &rejoined.st.units[restored as usize];
            assert_eq!(u.base_stats().get(&stat::MAXHP).copied(), Some(base_max), "cycle {cycle}");
            assert_eq!(u.stat(stat::MAXHP), aura_eff_max, "cycle {cycle}");
            assert_eq!(u.stat(stat::HITPOINTS), aura_eff_max, "cycle {cycle}");
            current_save = rejoined.bound_demon_save_data(0).expect("re-saved");
            assert_eq!(current_save.stat(stat::MAXHP as u16), Some(base_max), "cycle {cycle}");
            assert_eq!(current_save.stat(stat::HITPOINTS as u16), Some(base_max), "cycle {cycle}");
        }
    }

    #[test]
    fn invalid_and_duplicate_umods_are_stripped_and_deduplicated() {
        let mut area = bind_area();
        let class_id = area.st.rules.class.id;
        area.st.combat.rules.as_mut().unwrap().monskill.umod.constants = vec![0; 43];
        let saved = BoundDemonSave {
            demon_type: DEMON_TYPE_STANDARD,
            class_id: class_id as u16,
            mon_flags: montype::UNIQUE,
            mon_umod: [0, 5, 99, 6, 5, 43, 27, 6, 255],
            stats: vec![(stat::HITPOINTS as u16, 0, 100 << 8), (stat::MAXHP as u16, 0, 200 << 8)],
            ..Default::default()
        };
        let restored = area
            .respawn_bound_demon(0, &saved, 778, (11, 22), (102, 100), 0)
            .expect("respawned with sanitized umods");
        assert_eq!(area.st.combat.summon.umods.get(&restored).map(Vec::as_slice), Some(&[5u8, 6, 27][..]));
        let resaved = area.bound_demon_save_data(0).expect("resaved");
        assert_eq!(resaved.mon_umod, [5, 6, 27, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn all_zero_components_are_faithfully_restored_and_invalid_slots_clamped() {
        let mut area = bind_area();
        let class_id = area.st.rules.class.id;
        area.st.rules.class.components.counts = [4; 16];
        let seed = (11, 22);
        let rolled = {
            let probe = push_monster_without_room(
                &mut area.st,
                &SpawnSpec { guid: 770, x: 102, y: 100, seed, room: 0, class: Some(class_id), creation_level: None },
            );
            area.st.units[probe.id as usize].components
        };
        assert!(rolled.iter().any(|&c| c != 0), "fresh spawn should roll nonzero components for this seed");

        let zero_saved = BoundDemonSave {
            demon_type: DEMON_TYPE_STANDARD,
            class_id: class_id as u16,
            components: [0; 16],
            stats: vec![(stat::HITPOINTS as u16, 0, 100 << 8), (stat::MAXHP as u16, 0, 100 << 8)],
            ..Default::default()
        };
        let restored = area
            .respawn_bound_demon(0, &zero_saved, 779, seed, (102, 100), 0)
            .expect("respawned with all-zero components");
        assert_eq!(area.st.units[restored as usize].components, [0; 16]);

        let mixed_saved = BoundDemonSave {
            demon_type: DEMON_TYPE_STANDARD,
            class_id: class_id as u16,
            components: [0, 3, 4, 255, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            stats: vec![(stat::HITPOINTS as u16, 0, 100 << 8), (stat::MAXHP as u16, 0, 100 << 8)],
            ..Default::default()
        };
        let restored_mixed = area
            .respawn_bound_demon(0, &mixed_saved, 780, seed, (102, 100), 0)
            .expect("respawned with mixed components");
        assert_eq!(area.st.units[restored_mixed as usize].components, [0, 3, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
}
