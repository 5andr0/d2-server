//! Bind Demon resolves a living monster in place. The timed channel counts
//! successful starts independently of the animation's action marker.

use super::*;
use crate::monster::ai::ModeChange;
use crate::monster::live::{EVENT_REMOVE_STATE, monster_regen, quest_hooks};
use crate::monster::states::{Expire, StatList};
use d2_tables::table::Table;
use summon::{montype, uflag};

pub(crate) const BIND: i32 = 382;
const DEATH_MARK: i32 = 375;
const ENEMY_IN_SIGHT: u32 = 0x8782;
const CHANNEL_MAKER: usize = 723;
const CHANNEL: usize = 724;
const CHANNEL_STATE: u32 = 216;
const CHANNEL_TARGET: u32 = 84;
const CHANNEL_TICK: u32 = 363;

pub(super) fn channel_missile(skill: i32, id: usize, func: i32) -> bool {
    skill == BIND && matches!((id, func), (CHANNEL_MAKER, 43) | (CHANNEL, 4))
}

#[derive(Default)]
pub(super) struct BindRules {
    monsters: BTreeMap<i32, BindRow>,
    bosses: BTreeMap<i16, BindRow>,
}

struct BindRow {
    class: i32,
    calc: [Vec<u8>; 5],
    chance: Vec<u8>,
    life: Vec<u8>,
}

impl BindRules {
    fn lookup(&self, class: i32, boss: Option<i16>) -> Option<&BindRow> {
        match boss {
            Some(id) => self.bosses.get(&id).filter(|row| row.class == class),
            None => self.monsters.get(&class),
        }
    }

    pub(super) fn allows(&self, class: i32, boss: Option<i16>) -> bool {
        self.lookup(class, boss).is_some()
    }

    #[cfg(test)]
    pub(super) fn allow_for_test(
        monsters: impl IntoIterator<Item = i32>,
        bosses: impl IntoIterator<Item = (i16, i32)>,
    ) -> Self {
        let row = |class| BindRow { class, calc: Default::default(), chance: Vec::new(), life: Vec::new() };
        Self {
            monsters: monsters.into_iter().map(|class| (class, row(class))).collect(),
            bosses: bosses.into_iter().map(|(id, class)| (id, row(class))).collect(),
        }
    }

    #[cfg(test)]
    pub(super) fn counts(&self) -> (usize, usize) {
        (self.monsters.len(), self.bosses.len())
    }

    pub(super) fn load(pets: &Table, classes: &Table, bosses: &Table) -> Self {
        use crate::data_tables::compile_bind_calc;
        let mut rules = Self::default();
        let class_ids: BTreeMap<_, _> = classes.records().into_iter().enumerate()
            .map(|(i, r)| (classes.get(r, "Id").to_ascii_lowercase(), i as i32))
            .collect();
        let boss_ids: BTreeMap<_, _> = bosses.records().into_iter().filter_map(|r| {
            let id = bosses.get(r, "hcIdx").trim().parse::<i16>().ok()?;
            let class = *class_ids.get(&bosses.get(r, "Class").to_ascii_lowercase())?;
            Some((bosses.get(r, "Superunique").to_ascii_lowercase(), (id, class)))
        }).collect();

        // The numeric index is local to either MonStats or SuperUniques.
        // Resolve names first so a boss cannot make an unrelated class bindable.
        for r in pets.records() {
            if pets.get(r, "bindchancecalc").is_empty() || !pets.get(r, "BoundStat1").eq_ignore_ascii_case("maxhp") {
                continue;
            }
            let name = pets.get(r, "monster").to_ascii_lowercase();
            let (boss, class) = match (class_ids.get(&name), boss_ids.get(&name)) {
                (Some(&class), None) => (None, class),
                (None, Some(&(id, class))) => (Some(id), class),
                _ => continue,
            };
            let row = BindRow {
                class,
                calc: std::array::from_fn(|k| compile_bind_calc(pets.get(r, &format!("calc{}", k + 1)))),
                chance: compile_bind_calc(pets.get(r, "bindchancecalc")),
                life: compile_bind_calc(pets.get(r, "BoundCalc1")),
            };
            if row.calc.iter().any(Vec::is_empty) || row.chance.is_empty() || row.life.is_empty() {
                continue;
            }
            if let Some(id) = boss {
                rules.bosses.insert(id, row);
            } else {
                rules.monsters.insert(class, row);
            }
        }
        rules
    }
}

struct BindSource {
    inputs: [i32; 8],
    values: [i32; 5],
}

impl skills::CalcHost for BindSource {
    fn param(&mut self, code: u8) -> i32 {
        self.inputs.iter().chain(&self.values).nth(code as usize).copied().unwrap_or(0)
    }

    fn method(&mut self, index: usize, a: i32, b: i32, _: i32) -> i32 {
        if index == 0 { a.min(b) } else { a.max(b) }
    }

    fn arg_count(&self, index: usize) -> Option<u8> {
        (index <= 1).then_some(2)
    }
}

#[cfg(test)]
mod demon_passive_tests {
    use super::*;
    use crate::monster::live_tests::kill_award_area;

    #[test]
    fn extended_demon_passives_apply_exactly_once_in_every_rules_profile() {
        use skill_demons::{DEFILER, GOATMAN, TAINTED};
        const SLOTS: [(usize, i32, i32); 5] = [(5, 189, 5), (7, 36, 10), (8, 111, 20), (11, 136, 30), (13, 192, 40)];
        for native_d2r in [false, true] {
            for skill in [GOATMAN, TAINTED, DEFILER, BIND] {
                let mut area = kill_award_area();
                area.st.rules.native_d2r = native_d2r;
                let class = area.st.rules.class.id;
                let mut row = SkillRow {
                    native: true, summon: class, passivestat: [-1; 14], passivecalc: [-1; 14],
                    aurastat: [-1; 6], auraevent: [-1; 3], sumskill: [-1; 5], calc: [-1; 10], ..Default::default()
                };
                let mut code = Vec::new();
                let mut native = [(-1, -1); 9];
                for (slot, stat, value) in SLOTS {
                    let calc = code.len() as i32;
                    code.extend([7, value as u8, 0]);
                    (row.passivestat[slot], row.passivecalc[slot]) = (stat, calc);
                    native[slot - MAIN_PASSIVE_SLOTS] = (stat, calc);
                }
                let mut rows = vec![SkillRow::default(); BIND as usize + 1];
                rows[skill as usize] = row;
                let mut rules = CombatRules { skills: rows.into(), skill_code: code.into(), ..Default::default() };
                rules.summon.monstats_count = class + 1;
                rules.summon.stat_events.resize(368, [0; 4]);
                rules.summon.native_passives = vec![[(-1, -1); 9]; BIND as usize + 1];
                rules.summon.native_passives[skill as usize] = native;
                area.st.combat.rules = Some(rules);
                area.st.combat.sorc.cursor.insert(0, (104, 100));
                let before = area.st.units.len();
                area.with_ctx(|ctx| {
                    let row = ctx.skill_row(skill);
                    let pet = if skill == BIND {
                        for (_, stat, _) in SLOTS {
                            ctx.um(2).set(stat as u32, 0);
                        }
                        ctx.bind_monster(0, 2, 1, &row, 1, 100 << 8);
                        2
                    } else {
                        assert!(ctx.summon_servant(0, skill, 1, &row));
                        before as UnitId
                    };
                    let got = SLOTS.map(|(_, stat, _)| ctx.u(pet).stat(stat as u32));
                    assert_eq!(got, SLOTS.map(|(.., value)| value), "skill {skill} native_d2r={native_d2r}");
                });
            }
        }
    }
}

impl Ctx<'_> {
    /// An unlisted or unnumbered superunique never falls back to its ordinary class.
    fn bind_species(&self, target: UnitId) -> Option<(&BindRow, i32)> {
        let rules = &self.summon_rules()?.bind;
        let class = self.u(target).class_id;
        if self.check_monster_type(target, montype::SUPERUNIQUE) {
            let boss = *self.st.combat.monskill.boss_no.get(&target)?;
            return Some((rules.lookup(class, Some(boss))?, 3));
        }
        let elite = if self.check_monster_type(target, montype::CHAMPION) {
            2
        } else if self.check_monster_type(target, montype::UNIQUE) {
            1
        } else if self.check_monster_type(target, montype::MINION) {
            4
        } else {
            0
        };
        Some((rules.lookup(class, None)?, elite))
    }

    /// Check the current target again on every tick. A monster can change
    /// sides, die or leave the link while the player is still channeling.
    fn bind_attempt(&mut self, caster: UnitId, level: i32, row: &SkillRow, tick: Option<i32>) -> Option<(UnitId, i32, i32)> {
        let player = registered_actor(self.st, caster)?;
        if !self.st.rules.native_d2r || player.kind != UNIT_PLAYER || player.room.is_none()
            || player.stat(stat::HITPOINTS) <= 0 || self.mode_zero_death(caster) || self.unit_in_town(caster) || level <= 0
            || !row.native || row.srvstfunc != 64 || row.srvdofunc != 158 || self.summon_pet_type(BIND) <= 0
            || row.aurastate <= 0 || !self.st.rules.states.valid(row.aurastate as u32)
        {
            return None;
        }
        let target = player.target?;
        let monster = registered_actor(self.st, target)?;
        if monster.kind != UNIT_MONSTER || monster.room.is_none() || monster.ai.is_none() || monster.path.dynamic.is_none()
            || monster.stat(stat::HITPOINTS) <= 0 || monster.stat(stat::MAXHP) < 256 || monster.state(row.aurastate as u32)
            || monster.state(row.auratargetstate as u32) || self.mode_zero_death(target) || self.unit_in_town(target)
            || quest_hooks::alignment(self.st, target) != 0 || self.st.combat.summon.stored_owner.contains_key(&target)
            || self.ai_owner(target).is_some_and(|owner| self.u(owner).kind == UNIT_PLAYER)
            || self.check_monster_type(target, 0x600) || !self.check_target_flags(caster, target, ENEMY_IN_SIGHT)
        {
            return None;
        }
        let link = self.missile_row(row.srvmissile[1] as usize)?;
        let range = self.eval_missile_calc(caster, None, link.srv_calc1, &link, level);
        if skill_sor::distance_to_xy(self.u(caster).pos, self.u(target).pos) > range {
            return None;
        }

        let (species, elite) = self.bind_species(target)?;
        let mut source = BindSource {
            inputs: [
                self.life_percentage(target), elite,
                own_skill_base(self.st, self.u(caster), BIND).unwrap_or(0),
                skills::diminishing(level, row.param[2], row.param[3]),
                own_skill_base(self.st, self.u(caster), DEATH_MARK).unwrap_or(0), tick.unwrap_or(0),
                self.u(target).stat(stat::MAXHP), self.u(target).stat(stat::MONSTER_PLAYERCOUNT).max(1),
            ],
            values: [0; 5],
        };
        for (i, code) in species.calc.iter().enumerate() {
            source.values[i] = skills::evaluate(code, &mut source);
        }
        // Start checks quality separately. The chance formula includes it on release.
        if tick.is_none() && source.values[1] == 0 {
            return None;
        }
        let chance = skills::evaluate(&species.chance, &mut source);
        let life = skills::evaluate(&species.life, &mut source).checked_mul(256)?;
        (life > 0).then_some((target, chance, life))
    }

    pub(super) fn bind_start(&mut self, caster: UnitId, level: i32, row: &SkillRow) -> bool {
        if self.u(caster).stat(cstat::MANA) < i32::from(row.startmana) << 8 {
            return false;
        }
        let Some((target, _, _)) = self.bind_attempt(caster, level, row, None) else { return false };
        let guid = self.u(target).guid as i32;
        let now = self.now();
        let states = &self.u(caster).states;
        let (index, tick, timeout) = if let Some(index) = states.by_state(CHANNEL_STATE) {
            let list = &states.lists[index];
            if list.base(CHANNEL_TARGET) != guid {
                self.set_state(caster, CHANNEL_STATE, false);
                return false;
            }
            let tick = list.base(CHANNEL_TICK).wrapping_add(1);
            let timeout = now.wrapping_add(7);
            let list = &mut self.um(caster).states.lists[index];
            list.set_timeout(timeout as i32);
            list.set_stat(CHANNEL_TICK, tick, 0);
            if self.u(caster).mode == pmode::SEQUENCE {
                self.restart_anim_from_frame(caster, 8);
            }
            (index, tick, timeout)
        } else {
            let timeout = now.wrapping_add(20);
            let mut list = StatList::new(2, timeout as i32, UNIT_PLAYER, self.u(caster).guid);
            list.state = CHANNEL_STATE;
            list.expire = Expire::BindChannel;
            list.set_stat(aura::MODIFIERLIST_SKILL, BIND, 0);
            list.set_stat(CHANNEL_TARGET, guid, 0);
            list.set_stat(CHANNEL_TICK, 1, 0);
            let index = states.lists.len();
            self.um(caster).states.attach(list);
            self.set_state(caster, CHANNEL_STATE, true);
            (index, 1, timeout)
        };
        self.set_event_kind(caster, EVENT_REMOVE_STATE, timeout, 0, 0);
        self.set_skill_params(caster, [guid, tick, 0]);
        self.st.combat.do_done.remove(&caster);
        // The channel references the one-frame maker. Its dispatched link
        // has a separate lifetime and stays attached to the original target.
        let source = self.u(caster).states.lists[index].base(summon::STAT_SOURCE_UNIT_ID) as u32;
        let maker = row.srvmissile[1];
        if maker as usize == CHANNEL_MAKER && self.missile_row(CHANNEL_MAKER).is_some_and(|r| r.srv_do_func == 43)
            && !self.st.combat.flights.get(&source).is_some_and(|f| f.owner == caster && f.missile == CHANNEL_MAKER)
            && let Some(id) = self.launch_bind_missile(caster, target, level, maker, self.u(target).pos, 0)
        {
            let list = &mut self.um(caster).states.lists[index];
            list.set_stat(summon::STAT_SOURCE_UNIT_TYPE, 3, 0);
            list.set_stat(summon::STAT_SOURCE_UNIT_ID, id as i32, 0);
        }
        true
    }

    pub(in crate::monster::live) fn bind_expired(&mut self, caster: UnitId, state: u32) {
        self.set_state(caster, state, false);
        if self.st.combat.current_skill.get(&caster) == Some(&BIND) {
            self.st.combat.do_done.insert(caster);
            self.st.combat.skill_params.remove(&caster);
        }
    }

    fn launch_bind_missile(&mut self, caster: UnitId, target: UnitId, level: i32, id: i32, at: (i32, i32), length: i32) -> Option<u32> {
        let target_guid = self.u(target).guid;
        let guid = self.create_missile_at_target(caster, id, BIND, level, at)?;
        let flight = self.st.combat.flights.get_mut(&guid)?;
        flight.target = Some(target);
        // Keep the link bound to the original monster even if its slot is reused.
        flight.target_xy = (length, target_guid as i32);
        Some(guid)
    }

    /// The one-frame maker passes its attachment to a non-damaging link.
    /// Binding rolls stay on the skill's animation markers.
    pub(super) fn bind_missile_step(&mut self, guid: u32, mut flight: Flight, row: &MissileRow) {
        let at = cell(flight.fixed);
        let Some(target) = flight.target.and_then(|id| registered_actor(self.st, id))
            .filter(|u| u.kind == UNIT_MONSTER && u.guid == flight.target_xy.1 as u32 && u.room.is_some())
        else { return self.retire(guid, at, Retire::Expired) };
        let (id, pos) = (target.id, target.pos);
        let Some(owner) = missile_owner(self.st, flight.owner) else {
            return self.retire(guid, at, Retire::Expired);
        };
        if flight.missile == CHANNEL_MAKER {
            let child = row.sub_missile[0];
            if child as usize == CHANNEL && self.missile_row(CHANNEL).is_some_and(|r| r.srv_do_func == 4) {
                let length = self.eval_missile_calc(flight.owner, None, row.srv_calc1, row, flight.level);
                let _ = self.launch_bind_missile(flight.owner, id, flight.level, child, at, length);
            }
            return self.retire(guid, at, Retire::Expired);
        }
        if flight.target_xy.0 > 0 && skill_sor::distance_to_xy(owner.pos, pos) > flight.target_xy.0 {
            return self.retire(guid, at, Retire::Expired);
        }
        let Some(room) = flight.room.and_then(|from| self.nearby_missile_room(from, pos)) else {
            return self.retire(guid, at, Retire::Expired);
        };
        flight.fixed = center(pos);
        if flight.room != Some(room) {
            self.transfer_missile(guid, &mut flight, room);
        }
        flight.remaining -= 1;
        if flight.remaining <= 0 {
            return self.retire(guid, pos, Retire::Expired);
        }
        self.st.combat.flights.insert(guid, flight);
    }

    pub(super) fn bind_tick(&mut self, caster: UnitId, level: i32) -> bool {
        let row = self.skill_row(BIND);
        if !row.native || row.srvstfunc != 64 || row.srvdofunc != 158 {
            return false;
        }
        let Some([guid, tick, _]) = self.st.combat.skill_params.remove(&caster) else { return false };
        // Consume this marker even if the target has disappeared. Only a
        // successful start pays for and arms another attempt.
        self.st.combat.do_done.insert(caster);
        let Some(target) = self.u(caster).target.and_then(|id| registered_actor(self.st, id)) else { return false };
        if target.kind != UNIT_MONSTER || target.guid != guid as u32 {
            return false;
        }
        // Once the target and aura resolve, failing the release checks still
        // completes the action without drawing a roll.
        if row.aurastate <= 0 || !self.st.rules.states.valid(row.aurastate as u32) {
            return false;
        }
        let Some((target, chance, life)) = self.bind_attempt(caster, level, &row, Some(tick)) else { return true };
        // Zero skips the draw. Positive thresholds include the matching roll.
        if chance > 0 && (self.um(caster).seed.draw_below(100) as i32) <= chance {
            let limit = self.skill_calc_value(caster, row.petmax, BIND, level);
            if limit <= 0 {
                return false;
            }
            self.bind_monster(caster, target, level, &row, limit, life);
            if self.ai_owner(target) != Some(caster) || !self.u(target).state(row.aurastate as u32)
                || self.st.combat.summon.owners_pet_type(caster, guid as u32) != row.pettype
            {
                return false;
            }
            self.register_warlock_minion(target, BIND, level);
            self.warlock_success(caster, BIND, Some(target));
            return true;
        }
        // The action ran even when the monster escaped this attempt.
        true
    }

    fn bind_monster(&mut self, caster: UnitId, target: UnitId, level: i32, row: &SkillRow, limit: i32, life: i32) {
        self.free_monster_minions(target);
        self.free_unit_nodes(target);
        if let Some(ai) = self.um(target).ai.as_mut() {
            ai.ai.clear(1 | 2);
        }
        self.assign_minion_owner(target, Some(caster), false, false);
        self.set_owner_guid_and_type(target, caster);
        self.store_owner(target, Some(caster));
        self.st.combat.summon.switch_ai.remove(&target);
        self.st.combat.summon.set_flag(target, uflag::ISREVIVE | uflag::NOXP | uflag::NOTC, true);
        quest_hooks::set_alignment(self.st, target, 1, true);
        self.resummon_pet(caster, Some(target), row.pettype, limit);
        self.create_player_node(caster, target);

        self.um(target).set(stat::MAXHP, life);
        self.apply_summon_buffs(caster, target, BIND, level, 0);
        self.apply_summon_resist_passive(caster, target);
        for &calc in &row.calc[1..5] {
            let affix = self.skill_calc_value(caster, calc, BIND, level);
            if (1..=42).contains(&affix) && !self.st.combat.summon.umods.get(&target).is_some_and(|ids| ids.contains(&(affix as u8))) {
                self.init_umods(target, affix as u8, true);
            }
        }
        // Elite spawn bonuses can suppress base regeneration. Bind can restore
        // the class rate using the pet's capped life, leaving poison lists intact.
        match self.skill_calc_value(caster, row.calc[6], BIND, level) {
            1 => self.um(target).set(stat::HPREGEN, 0),
            2 => {
                let rate = self.st.class_rules(target).class.damage_regen;
                let max = self.u(target).stat(stat::MAXHP);
                self.um(target).set(stat::HPREGEN, monster_regen(max, rate));
            }
            _ => {}
        }
        let (x, y) = self.u(target).pos;
        let change = ModeChange { mode: mode::NEUTRAL, target: None, x, y, path_type: None };
        self.lifecycle_transition(target, change, true);
        self.reschedule_think(target);
        self.send_pet_ally_info(caster, target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires table paths via D2_SERVER_TEST_MONPET_TXT, D2_SERVER_TEST_MONSTATS_TXT, and D2_SERVER_TEST_SUPERUNIQUES_TXT"]
    fn external_monpet_bind_rules_load_and_allowlist() {
        let monpet_path = std::env::var_os("D2_SERVER_TEST_MONPET_TXT").expect("set D2_SERVER_TEST_MONPET_TXT");
        let monstats_path = std::env::var_os("D2_SERVER_TEST_MONSTATS_TXT").expect("set D2_SERVER_TEST_MONSTATS_TXT");
        let su_path = std::env::var_os("D2_SERVER_TEST_SUPERUNIQUES_TXT").expect("set D2_SERVER_TEST_SUPERUNIQUES_TXT");
        let pets = Table::parse("monpet.txt", &std::fs::read(&monpet_path).unwrap());
        let classes = Table::parse("monstats.txt", &std::fs::read(&monstats_path).unwrap());
        let bosses = Table::parse("superuniques.txt", &std::fs::read(&su_path).unwrap());

        let expected_bindable = pets
            .records()
            .into_iter()
            .filter(|&r| !pets.get(r, "bindchancecalc").is_empty() && pets.get(r, "BoundStat1").eq_ignore_ascii_case("maxhp"))
            .count();
        assert!(expected_bindable > 0);
        let rules = BindRules::load(&pets, &classes, &bosses);
        let (mon_count, boss_count) = rules.counts();
        assert_eq!(mon_count + boss_count, expected_bindable, "every bindable row in monpet.txt must compile and resolve");

        let class_id = |name: &str| -> i32 {
            classes
                .records()
                .into_iter()
                .enumerate()
                .find_map(|(i, r)| classes.get(r, "Id").eq_ignore_ascii_case(name).then_some(i as i32))
                .unwrap_or_else(|| panic!("missing monstats row {name}"))
        };
        let boss_entry = |name: &str| -> (i16, i32) {
            bosses
                .records()
                .into_iter()
                .find_map(|r| {
                    bosses.get(r, "Superunique").eq_ignore_ascii_case(name).then(|| {
                        let hc = bosses.get(r, "hcIdx").trim().parse::<i16>().unwrap();
                        (hc, class_id(bosses.get(r, "Class")))
                    })
                })
                .unwrap_or_else(|| panic!("missing superunique row {name}"))
        };
        let env_list = |key: &str| -> Vec<String> {
            std::env::var(key)
                .map(|val| val.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect())
                .unwrap_or_default()
        };

        for allowed in ["fallen1"].into_iter().map(str::to_owned).chain(env_list("D2_SERVER_TEST_MONPET_ALLOW")) {
            assert!(rules.lookup(class_id(&allowed), None).is_some(), "expected {allowed} to be bindable");
        }
        for allowed_su in ["Rakanishu", "The Smith"].into_iter().map(str::to_owned).chain(env_list("D2_SERVER_TEST_MONPET_ALLOW_SU")) {
            let (hc, class) = boss_entry(&allowed_su);
            assert!(rules.lookup(class, Some(hc)).is_some(), "expected superunique {allowed_su} to be bindable");
            assert!(rules.lookup(class + 1, Some(hc)).is_none(), "mismatched class for {allowed_su} must be rejected");
        }
        for rejected in [
            "andariel", "mephisto", "diablo", "baalcrab",
            "ubermephisto", "diabloclone",
            "akara", "skeleton1", "zombie1", "quillrat1",
        ]
        .into_iter()
        .map(str::to_owned)
        .chain(env_list("D2_SERVER_TEST_MONPET_REJECT"))
        {
            assert!(rules.lookup(class_id(&rejected), None).is_none(), "expected {rejected} to be rejected");
        }
        for rejected_su in ["The Countess", "Griswold", "Radament"].into_iter().map(str::to_owned).chain(env_list("D2_SERVER_TEST_MONPET_REJECT_SU")) {
            let (hc, class) = boss_entry(&rejected_su);
            assert!(rules.lookup(class, Some(hc)).is_none(), "expected superunique {rejected_su} to be rejected");
        }
    }
}
