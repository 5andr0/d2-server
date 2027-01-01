//! Druid forms, summons, melee skills, elemental missiles and timed weather effects.

use std::io;

use super::*;
use crate::monster::live::EVENT_REMOVE_STATE;
use summon::PetCast;

/// Targetable by attacks.
const UNITFLAG_CANBEATTACKED: u32 = 4;
use crate::monster::states::{Expire, StatList};
use std::collections::BTreeMap;
use crate::monster::tables::{AnimData, MONSTER_MODE_CODES, MonClassTable};
use skill_sor::{Other, STAT_MODIFIER_LEVEL, STAT_MODIFIER_SKILL, UnitEvent};

/// Active state timer for weather effects and attached riders.
pub(crate) const EVENT_ACTIVE_STATE: u8 = 5;
/// Feral Rage and Maul stacks.
pub(crate) const STAT_SKILL_FRENZY: u32 = 169;
/// Last reported Cyclone Armor percentage.
pub(crate) const STAT_UNSENTPARAM1: u32 = 84;
/// Creeper state.
pub(crate) const STATE_VINE_BEAST: u32 = 150;
/// Life regeneration stat.
const STAT_HPREGEN: u32 = 74;

const STATES_STRIDE: usize = 0x3C;
/// Bit 16 marks transform states.
const STATES_FLAGS: usize = 0x10;
const STATES_GFXTYPE: usize = 0x2D;
const STATES_GFXCLASS: usize = 0x2E;
const STATES_SRVACTIVEFUNC: usize = 0x36;
const STATE_FLAG_TRANSFORM: u32 = 1 << 16;
/// Monster size flags for small and large targets.
pub(crate) const MONSTATS2_SMALL: u32 = 10;
pub(crate) const MONSTATS2_LARGE: u32 = 11;

/// Monster animation mode corresponding to each player mode.
pub(crate) const PLAYER_TO_MONSTER_MODE: [usize; 20] = [0, 1, 2, 0xF, 3, 1, 2, 4, 5, 6, 7, 4, 0xB, 8, 9, 0xA, 0xB, 0xC, 0xE, 0xD];

/// Follow fallback modes until the form supports the animation or reaches neutral.
pub(crate) fn validate_anim_mode(player_mode: usize, has: impl Fn(usize) -> bool) -> usize {
    let mut mode = PLAYER_TO_MONSTER_MODE.get(player_mode).copied().unwrap_or(1);
    loop {
        if has(mode) {
            return mode;
        }
        mode = match mode {
            0xF => 2,
            9..=0xB => 8,
            5 | 7 => 4,
            6 => 3,
            1 => return 1,
            _ => 1,
        };
    }
}

/// Absorption remaining after one damage component.
pub(crate) fn absorb_field(field: &mut i32, absorb: i32) -> i32 {
    if absorb <= *field {
        *field -= absorb;
        return 0;
    }
    let left = absorb - *field;
    *field = 0;
    left
}

/// Spend the pool on positive fire, cold and lightning damage in order. Request a state refresh
/// whenever the remaining percentage changes by at least five percentage points.
pub(crate) fn cyclone_absorb(damage: &mut Damage, absorb: i32, max: i32, old_pct: i32) -> (i32, Option<(i32, bool)>) {
    let mut left = absorb;
    if left != 0 {
        for field in [&mut damage.fire, &mut damage.cold, &mut damage.ltng] {
            if *field > 0 {
                left = absorb_field(field, left);
            }
        }
    }
    if left <= 0 {
        return (left, None);
    }
    let pct = apply_percent(left, 100, max);
    (left, Some((pct, (pct - old_pct).abs() >= 5)))
}

/// Players need a positive size step to use `dParam2`. Monster knockback chance scales by size.
pub(crate) fn knockback_chance(player: bool, small: bool, large: bool, d1: i32, d2: i32) -> i32 {
    if player {
        return if d1 >= 1 { d2 } else { 0 };
    }
    match d1 {
        d if d < 1 => {
            if small {
                d2
            } else {
                0
            }
        }
        1 => {
            if small {
                2 * d2
            } else if large {
                0
            } else {
                d2
            }
        }
        _ => {
            if small {
                3 * d2
            } else if !large {
                2 * d2
            } else {
                d2
            }
        }
    }
}

/// Seed Armageddon with `(param1, 666)`, draw the next parameter modulo one million and try up to
/// five offsets in the radius square. Keep the first accepted point.
pub(crate) fn armageddon_offsets(param1: i32, range: i32, mut accept: impl FnMut((i32, i32)) -> bool) -> (Seed, i32, Option<(i32, i32)>) {
    let mut seed = Seed::from_initial(param1 as u32);
    let next = seed.draw_below(1_000_000) as i32;
    let width = 2 * range + 1;
    for _ in 0..5 {
        let dx = seed.draw_below(width) as i32 - range;
        let dy = seed.draw_below(width) as i32 - range;
        if accept((dx, dy)) {
            return (seed, next, Some((dx, dy)));
        }
    }
    (seed, next, None)
}

/// Seed Volcano with `(TargetX, 666)`, draw x then y in the radius square and store the low seed
/// word in `TargetX`.
pub(crate) fn volcano_offset(target_x: i32, radius: i32) -> (Seed, (i32, i32)) {
    let mut seed = Seed::from_initial(target_x as u32);
    let width = 2 * radius + 1;
    let dx = seed.draw_below(width) as i32 - radius;
    let dy = seed.draw_below(width) as i32 - radius;
    (seed, (dx, dy))
}

/// A transform state's monster (`gfxtype` 1) and its records per player mode.
#[derive(Clone, Debug, Default)]
pub(crate) struct Form {
    pub(crate) state: u32,
    /// `gfxclass`: the monstats row.
    pub(crate) class: i32,
    pub(crate) token: String,
    /// Per player mode: the validated monster mode and `{token}{mode}{wclass}` (default record
    /// when AnimData has none).
    pub(crate) modes: Vec<(usize, AnimRecord)>,
    /// Movement speed, animation rates and flags from the form's monster row.
    pub(crate) monster: crate::monster::tables::MonClass,
}

/// The installed Druid tables.
#[derive(Clone, Debug, Default)]
pub(crate) struct DruidRules {
    /// Transform states in states.txt order.
    pub(crate) transforms: Vec<u32>,
    pub(crate) forms: Vec<Form>,
    /// states.txt `srvactivefunc` per state.
    pub(crate) active_func: Vec<i16>,
    /// `{CLASS}S3{wclass}` per class and weapon class (`class * 14 + wclass`).
    pub(crate) player_s3: Vec<AnimRecord>,
    /// `{CLASS}S4{wclass}` per class and weapon class (`class * 14 + wclass`).
    pub(crate) player_s4: Vec<AnimRecord>,
}

impl DruidRules {
    pub(crate) fn form(&self, state: u32) -> Option<&Form> {
        self.forms.iter().find(|f| f.state == state)
    }

    pub(super) fn active_form(&self, unit: &Unit) -> Option<&Form> {
        self.transforms.iter().find(|&&s| unit.state(s)).and_then(|&s| self.form(s))
    }
}

/// The transform states, their forms and active functions, the class S3 records.
pub(crate) fn load_tables(rules: &mut DruidRules, states: &[u8], monstats: &[u8], monstats2: &[u8], anim: &AnimData) -> io::Result<()> {
    let classes = MonClassTable::parse(monstats, monstats2, anim)?;
    let (_, rows) = crate::preset_resources::table_records(states, "states.bin", STATES_STRIDE)?;
    let i16_at = |r: &[u8], o: usize| i16::from_le_bytes([r[o], r[o + 1]]);
    for (state, row) in rows.chunks_exact(STATES_STRIDE).enumerate() {
        rules.active_func.push(i16_at(row, STATES_SRVACTIVEFUNC));
        let flags = u32::from_le_bytes(row[STATES_FLAGS..STATES_FLAGS + 4].try_into().unwrap());
        if flags & STATE_FLAG_TRANSFORM == 0 {
            continue;
        }
        rules.transforms.push(state as u32);
        if row[STATES_GFXTYPE] != 1 {
            continue;
        }
        let class = i32::from(i16_at(row, STATES_GFXCLASS));
        let Some(mc) = classes.class(class) else { continue };
        let token = mc.token();
        let modes = (0..20)
            .map(|p| {
                let m = validate_anim_mode(p, |bit| mc.mdt_flag(bit));
                let w = mc.animation_weapon(m as u32);
                (m, anim.record_or_default(&format!("{token}{}{w}", MONSTER_MODE_CODES[m])))
            })
            .collect();
        rules.forms.push(Form { state: state as u32, class, token, modes, monster: mc.clone() });
    }
    for token in anim.roster.tokens() {
        for w in WEAPON_CLASSES {
            rules.player_s3.push(anim.record_or_default(&format!("{token}S3{w}")));
            rules.player_s4.push(anim.record_or_default(&format!("{token}S4{w}")));
        }
    }
    Ok(())
}

/// Request to spawn a Druid pet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SummonRequest {
    pub(crate) frame: u32,
    pub(crate) owner: UnitId,
    pub(crate) skill: i32,
    pub(crate) level: i32,
    /// Monster class from the `summon` column.
    pub(crate) class: i32,
    pub(crate) pettype: i32,
    /// Calculated pet limit.
    pub(crate) max: i32,
    /// Creepers use mode 8. Leave the mode unset to use the spawn default.
    pub(crate) mode: Option<i32>,
    /// `calc[1]` (at least 1): the summon's level.
    pub(crate) summon_level: i32,
    /// Target or cursor position for effect 119.
    pub(crate) at: Option<(i32, i32)>,
}

/// What the Druid code did, for assertions next to the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DruidEvent {
    /// A start or do function ran (`ok` its result).
    Skill { frame: u32, unit: UnitId, skill: i32, level: i32, func: i32, ok: bool },
    /// A shapeshift began (`on`) or its list expired.
    Shapeshift { frame: u32, unit: UnitId, state: u32, on: bool, until: i32 },
    /// Feral Rage / Maul stacks.
    Frenzy { frame: u32, unit: UnitId, skill: i32, stacks: i32 },
    /// Timed aura applied to a target.
    AuraBuff { frame: u32, caster: UnitId, target: UnitId, state: u32, until: i32 },
    /// An active-state tick (do 145 / 146) and its point.
    Tick { frame: u32, unit: UnitId, skill: i32, func: i32, at: Option<(i32, i32)> },
    /// Cyclone Armor's pool after a hit.
    Absorb { frame: u32, unit: UnitId, left: i32, pct: Option<i32> },
    /// The transformed record a skill mode started with.
    Anim { frame: u32, unit: UnitId, mode: usize, record: [u8; 8] },
    /// Animation speed for the current form and mode.
    FormSpeed { frame: u32, unit: UnitId, mode: usize, speed: i32, attack_frames: i32 },
    /// Restriction result and skill actually started.
    CanUse { frame: u32, unit: UnitId, skill: i32, code: i32, used: i32 },
    /// Unit message 0xA3 queued for the room update.
    UnitMessage { frame: u32, unit: UnitId, skill: i32, level: i32, at: (i32, i32), param: u8 },
    /// Skill granted to the summon.
    SummonSkill { frame: u32, owner: UnitId, pet: UnitId, skill: i32, level: i32 },
    /// Missile damage function 14's roll.
    Knockback { frame: u32, chance: i32, landed: bool },
}

/// The per-area Druid state.
#[derive(Clone, Debug, Default)]
pub(crate) struct DruidState {
    /// Pending pet spawn requests.
    pub(crate) summons: Vec<SummonRequest>,
    /// Owners of summons initialized by [`Ctx::summon_skills`].
    pub(crate) pets: BTreeMap<UnitId, UnitId>,
    pub(crate) log: Vec<DruidEvent>,
}

impl Ctx<'_> {
    pub(super) fn druid_log(&mut self, event: DruidEvent) {
        self.st.combat.druid.log.push(event);
    }

    fn is_current_skill(&self, unit: UnitId, skill_id: i32) -> bool {
        self.st.combat.current_skill.get(&unit) == Some(&skill_id)
    }

    /// Active transform state with a valid monster form.
    pub(super) fn active_form(&self, unit: UnitId) -> Option<Form> {
        self.combat_rules()?.druid.active_form(self.u(unit)).cloned()
    }

    /// Use the disguise class's or form's supported animation for the player mode, or `fallback`.
    pub(super) fn skill_mode_record(&mut self, unit: UnitId, player_mode: usize, fallback: AnimRecord) -> AnimRecord {
        if let Some(class) = self.transform_player_class(unit) {
            let wclass = self.st.combat.arms.get(&unit).map_or(0, |a| a.weapon_anim_class as usize);
            let key = (class, player_mode, wclass);
            return self.combat_rules().and_then(|r| r.monskill.player_forms.get(&key).cloned()).unwrap_or(fallback);
        }
        let Some(form) = self.active_form(unit) else { return fallback };
        let Some((mode, record)) = form.modes.get(player_mode).cloned() else { return fallback };
        let frame = self.now();
        self.druid_log(DruidEvent::Anim { frame, unit, mode, record: record.name });
        record
    }

    /// `{CLASS}S3{wclass}`.
    pub(super) fn player_s3_record(&self, class: i32, wclass: u32) -> AnimRecord {
        let index = class.max(0) as usize * WEAPON_CLASSES.len() + wclass as usize;
        self.combat_rules().and_then(|r| r.druid.player_s3.get(index).cloned()).unwrap_or_else(AnimRecord::default_record)
    }

    /// `{CLASS}S4{wclass}`.
    pub(super) fn player_s4_record(&self, class: i32, wclass: u32) -> AnimRecord {
        let index = class.max(0) as usize * WEAPON_CLASSES.len() + wclass as usize;
        self.combat_rules().and_then(|r| r.druid.player_s4.get(index).cloned()).unwrap_or_else(AnimRecord::default_record)
    }

    /// Check and apply the hit without extra accuracy.
    fn calc_to_hit_and_apply(&mut self, unit: UnitId, target: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> u16 {
        if row.result_flags & 1 != 0 {
            return row.result_flags as u16;
        }
        let tohit = self.skill_calc(unit, |c| c.calc_to_hit(skill_id, level));
        let expansion = i32::from(self.st.rules.expansion);
        let mut result = hit::calculate_hit_check(self, unit, target, tohit, 0, expansion);
        if result & 1 != 0 {
            result |= row.result_flags as u16;
        }
        result
    }

    /// Start the skill delay.
    fn apply_skill_delay(&mut self, unit: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        if row.native {
            return self.start_native_delays(unit, skill_id, level, row);
        }
        let delay = self.skill_calc_value(unit, row.delay, skill_id, level);
        if delay > 0 {
            self.set_timeout_effect(unit, delay);
        }
    }

    /// Create or reuse the timed state list and schedule removal at `end`. Return its index.
    pub(super) fn timed_state_list(&mut self, unit: UnitId, state: u32, end: i32, expire: Expire) -> usize {
        let index = match self.u(unit).states.by_state(state) {
            Some(index) => index,
            None => {
                let (kind, guid) = (self.u(unit).kind, self.u(unit).guid);
                let mut list = StatList::new(2, end, kind, guid);
                list.state = state;
                list.expire = expire;
                self.um(unit).states.attach(list);
                self.set_state(unit, state, true);
                self.u(unit).states.by_state(state).expect("attached state list")
            }
        };
        self.um(unit).states.lists[index].set_timeout(end);
        self.set_event_kind(unit, EVENT_REMOVE_STATE, end as u32, 0, 0);
        index
    }

    fn set_modifier(&mut self, unit: UnitId, index: usize, skill_id: i32, level: i32) {
        let list = &mut self.um(unit).states.lists[index];
        list.set_stat(STAT_MODIFIER_SKILL, skill_id, 0);
        list.set_stat(STAT_MODIFIER_LEVEL, level, 0);
    }

    // ---- start functions ----

    /// Dispatch Druid skill starts 56 through 58.
    pub(super) fn druid_start(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        let ok = match row.srvstfunc {
            56 => self.feral_rage_maul_start(player, skill_id, level, &row),
            57 => self.rabies_start(player, skill_id, level, &row),
            58 => self.fire_claws_start(player, skill_id, level, &row),
            _ => true,
        };
        let frame = self.now();
        self.druid_log(DruidEvent::Skill { frame, unit: player, skill: skill_id, level, func: row.srvstfunc, ok });
        ok
    }

    /// Feral Rage and Maul record the hit in Param1. On hit apply damage conversion and the
    /// percent bonus.
    fn feral_rage_maul_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if !self.st.combat.current_skill.contains_key(&player) {
            return false;
        }
        let Some(target) = self.u(player).target else { return false };
        let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill_id, level));
        let expansion = i32::from(self.st.rules.expansion);
        let mut damage = Damage { result_flags: hit::calculate_hit_check(self, player, target, tohit, 0, expansion), ..Damage::default() };
        let landed = damage.result_flags & 1 != 0;
        if landed {
            if row.etype > 0 {
                damage.conv_pct = self.skill_calc_value(player, row.calc[3], skill_id, level);
                if damage.conv_pct > 0 {
                    damage.conv = row.etype as u8;
                }
            }
            damage.en_dmg_pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
        }
        let src = if row.src_dam as u8 == 0 { 0x80 } else { row.src_dam as u8 };
        self.calculate_and_apply_damage(player, target, &mut damage, src);
        self.set_param(player, skill_id, 0, i32::from(landed));
        true
    }

    /// st 57 `Rabies`: the current skill, a target, the caster's `aurastate` when set; Param1 =
    /// 0, the hit check (a miss fails); the `calc[0]` / `calc[3]` reads; Param1 = 1.
    fn rabies_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if !self.is_current_skill(player, skill_id) {
            return false;
        }
        let Some(target) = self.u(player).target else { return false };
        if row.aurastate >= 0 && !self.u(player).state(row.aurastate as u32) {
            return false;
        }
        self.set_param(player, skill_id, 0, 0);
        let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill_id, level));
        let expansion = i32::from(self.st.rules.expansion);
        if hit::calculate_hit_check(self, player, target, tohit, 0, expansion) & 1 == 0 {
            return false;
        }
        self.skill_calc_value(player, row.calc[0], skill_id, level);
        if row.etype > 0 {
            self.skill_calc_value(player, row.calc[3], skill_id, level);
        }
        self.set_param(player, skill_id, 0, 1);
        true
    }

    /// Fire Claws adds the skill's hit flags, class, weapon damage and event damage on hit.
    /// Effect 2 resolves the queue.
    fn fire_claws_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.u(player).target else { return false };
        let mut damage = Damage { result_flags: self.calc_to_hit_and_apply(player, target, skill_id, level, row), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            damage.hit_flags |= 2 | row.hit_flags;
            if row.hit_class != 0 {
                damage.hit_class = row.hit_class;
            }
            damage.en_dmg_pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
            crate::monster::damage::calculate_offensive_damage(self, player, target, &mut damage, 0, row.src_dam as u8);
            self.set_damage_on_event(player, &mut damage, skill_id, level, row);
            self.calculate_and_apply_damage(player, target, &mut damage, 0x80);
        }
        true
    }

    // ---- do functions ----

    /// Dispatch Druid effects 114 through 124, 145 and 146.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn druid_do(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let func = self.skill_row(skill_id).srvdofunc;
        self.druid_do_func(player, skill_id, level, func)
    }

    /// Dispatch a specific Druid effect function (used directly by `dispatch_srvdofunc` and charge releases).
    pub(super) fn druid_do_func(&mut self, player: UnitId, skill_id: i32, level: i32, func: i32) -> bool {
        let row = self.skill_row(skill_id);
        let ok = match func {
            114 | 115 | 119 => self.druid_summon(player, skill_id, level, &row, func),
            116 => self.werewolf(player, skill_id, level, &row),
            117 => self.firestorm(player, skill_id, level, &row),
            118 => self.twister(player, skill_id, level, &row),
            120 => self.feral_rage(player, skill_id, level, &row),
            121 => self.rabies(player, skill_id, level, &row),
            122 => self.hunger(player, skill_id, level, &row),
            123 if skill_id != skill_fire::APOCALYPSE => self.volcano(player, skill_id, level),
            124 => self.armageddon(player, skill_id, level, &row),
            145 => self.hurricane_tick(player, skill_id, level, &row),
            146 => self.armageddon_tick(player, skill_id, level, &row),
            _ => false,
        };
        let frame = self.now();
        self.druid_log(DruidEvent::Skill { frame, unit: player, skill: skill_id, level, func, ok });
        ok
    }

    /// Validate the monster class and pet type before spawning. Creepers use mode 8 and effect
    /// 119 requires a target point. Apply the pet limit and [`Self::summon_setup`].
    fn druid_summon(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow, func: i32) -> bool {
        let (class, spawn_mode) = self.summon_class(skill_id);
        let pet_types = self.summon_rules().map_or(0, |r| r.pet_types.len() as i32);
        let pettype = i32::from(row.pettype as i8);
        if class < 0 || pettype < 0 || pettype >= pet_types {
            return false;
        }
        self.st.combat.do_done.insert(player);
        // A unit cast retains the path point. If the target leaves during the
        // animation, use that point even when the last ground cast aimed elsewhere.
        let aim = if self.st.rules.native_d2r || self.u(player).kind != UNIT_PLAYER || self.u(player).target.is_none() {
            self.target_or_cursor(player)
        } else if let Some(target) = self.get_target_ex(player) {
            self.u(target).pos
        } else {
            let path = &self.u(player).path;
            let [x, y] = path.dynamic.as_ref().map_or(path.walk_target, |p| p.target);
            (i32::from(x), i32::from(y))
        };
        let at = if func == 119 {
            if aim.0 == 0 || aim.1 == 0 {
                return false;
            }
            Some(aim)
        } else {
            None
        };
        let max = self.skill_calc_value(player, row.petmax, skill_id, level);
        let summon_level = self.skill_calc_value(player, row.calc[1], skill_id, level).max(1);
        let frame = self.now();
        let mode = if func == 115 { 8 } else { spawn_mode };
        let request = SummonRequest {
            frame,
            owner: player,
            skill: skill_id,
            level,
            class,
            pettype,
            max,
            mode: (func == 115).then_some(8),
            summon_level,
            at,
        };
        self.st.combat.druid.summons.push(request);
        let cast = PetCast { owner: player, class, mode, flags: 1, at: aim, pet_type: pettype, skill_calc: max, function_id: 0 };
        let Some(pet) = self.create_summon(cast) else { return false };
        self.summon_setup(func, player, pet, skill_id, level, summon_level);
        true
    }

    /// Calculate inherited ranks on the owner, then apply their passives on the pet.
    /// Selecting an aura on the right hand activates it for the spirit.
    pub(crate) fn summon_skills(&mut self, owner: UnitId, pet: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        self.st.combat.druid.pets.insert(pet, owner);
        let count = self.combat_rules().map_or(0, |r| r.skills.len() as i32);
        for (summon_skill, calc) in row.sumskill.into_iter().zip(row.sumskcalc) {
            if summon_skill <= 0 || summon_skill >= count {
                continue;
            }
            let summon_level = self.skill_calc_value(owner, calc, skill_id, level);
            if summon_level <= 0 {
                // MonStats preloads all four attacks. The summon formulas unlock them one at a time.
                if self.st.rules.native_d2r && skill_id == skill_demons::GOATMAN {
                    if let Some(levels) = self.st.combat.skill_levels.get_mut(&pet) {
                        levels.remove(&summon_skill);
                    }
                    if let Some(order) = self.st.combat.monskill.order.get_mut(&pet) {
                        order.retain(|&s| s != summon_skill);
                    }
                    self.st.combat.monskill.modes.remove(&(pet, summon_skill));
                }
                continue;
            }
            self.st.combat.skill_levels.entry(pet).or_default().insert(summon_skill, summon_level);
            let granted = self.skill_row(summon_skill);
            if granted.passivestate > 0 {
                self.set_state(pet, granted.passivestate as u32, true);
            }
            self.update_passives_and_pets(pet);
            if granted.aura() {
                let previous = self.st.combat.right_skill.insert(pet, summon_skill);
                self.select_right_aura(pet, previous, summon_skill);
            }
            let frame = self.now();
            self.druid_log(DruidEvent::SummonSkill { frame, owner, pet, skill: summon_skill, level: summon_level });
        }
    }

    /// Ravens lose attackability and regeneration. Creepers gain their state and level. Group
    /// creepers and effect 119 summons with their owner, then apply summon buffs.
    fn summon_setup(&mut self, func: i32, player: UnitId, pet: UnitId, skill_id: i32, level: i32, summon_level: i32) {
        match func {
            114 => {
                crate::monster::live::ai_view::set_unit_flag(self, pet, UNITFLAG_CANBEATTACKED, false);
                self.um(pet).set(STAT_HPREGEN, 0);
                self.set_summon_base_stats(player, pet, summon_level, level);
            }
            115 => {
                self.create_player_node(player, pet);
                self.set_state(pet, STATE_VINE_BEAST, true);
                self.um(pet).set(stat::LEVEL, summon_level);
            }
            _ => {
                self.create_player_node(player, pet);
                self.set_summon_base_stats(player, pet, summon_level, level);
            }
        }
        self.apply_summon_buffs(player, pet, skill_id, level, 0);
    }

    /// Toggling off a wolf or bear form starts the skill delay. Otherwise attach the timed
    /// transformation, its aura stats and expiry event.
    fn werewolf(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if row.aurastate < 0 {
            return false;
        }
        self.st.combat.do_done.insert(player);
        let state = row.aurastate as u32;
        if self.update_state_group(player, row.aurastate, true) {
            self.apply_skill_delay(player, skill_id, level, row);
            return false;
        }
        if self.u(player).states.by_state(state).is_some() {
            return false;
        }
        let len = self.skill_calc_value(player, row.auralencalc, skill_id, level);
        let end = self.now() as i32 + len;
        let (kind, guid) = (self.u(player).kind, self.u(player).guid);
        let mut list = StatList::new(2, end, kind, guid);
        list.state = state;
        list.expire = Expire::Shapeshift;
        self.um(player).states.attach(list);
        self.set_state(player, state, true);
        self.set_event_kind(player, EVENT_REMOVE_STATE, end as u32, 0, 0);
        let index = self.u(player).states.by_state(state).expect("attached shapeshift list");
        self.set_aura_stats(player, index, skill_id, level, row);
        self.reconcile_state_vitals(player);
        let index = self.u(player).states.by_state(state).unwrap_or(index);
        self.set_modifier(player, index, skill_id, level);
        let frame = self.now();
        self.druid_log(DruidEvent::Shapeshift { frame, unit: player, state, on: true, until: end });
        true
    }

    /// Clear related forms and buffs before deactivating the expired form.
    pub(crate) fn shapeshift_expire(&mut self, unit: UnitId, list: &StatList) {
        let state = list.state;
        self.update_state_group(unit, state as i32, true);
        self.set_state(unit, state, false);
        let frame = self.now();
        self.druid_log(DruidEvent::Shapeshift { frame, unit, state, on: false, until: frame as i32 });
    }

    /// Optionally launch one ordinary missile first. Assign each remaining missile an indexed
    /// charged bolt path toward the target.
    fn cast_multi_missile(&mut self, player: UnitId, count: i32, missile: i32, skill_id: i32, level: i32, first: bool) -> bool {
        let mut count = count;
        if first {
            let aim = self.target_or_cursor(player);
            if aim.0 != 0 && aim.1 != 0 {
                let args = skill_sor::missile_args(missile, skill_id, level, None, aim);
                self.creating_missile(player, &args);
            }
            count -= 1;
            if count <= 0 {
                return true;
            }
        }
        let aim = self.target_or_cursor(player);
        if aim.0 == 0 || aim.1 == 0 {
            return true;
        }
        let start = self.u(player).pos;
        for i in 0..count {
            let args = skill_sor::missile_args(missile, skill_id, level, Some(start), aim);
            self.creating_missile_with(player, &args, |ctx, guid| ctx.init_charged_bolt_path(guid, i));
        }
        true
    }

    /// Firestorm launches the calculated missile count with one ordinary missile first.
    fn firestorm(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let missile = self.charge_up_missile(player, skill_id);
        if missile < 0 {
            return false;
        }
        self.st.combat.do_done.insert(player);
        let count = self.skill_calc_value(player, row.calc[0], skill_id, level);
        count > 0 && self.cast_multi_missile(player, count, missile, skill_id, level, true)
    }

    /// Twister and Tornado launch the calculated number of wandering missiles.
    fn twister(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let missile = self.charge_up_missile(player, skill_id);
        if missile < 0 {
            return false;
        }
        self.st.combat.do_done.insert(player);
        let count = self.skill_calc_value(player, row.calc[0], skill_id, level);
        count > 0 && self.cast_multi_missile(player, count, missile, skill_id, level, false)
    }

    /// Resolve the queued hit. On success, increase Feral Rage or Maul stacks up to the cap,
    /// refresh the duration and calculate aura stats at the new count.
    fn feral_rage(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if row.aurastate < 0 || !self.is_current_skill(player, skill_id) {
            return false;
        }
        self.st.combat.do_done.insert(player);
        if let Some(target) = self.u(player).target {
            self.process_combat_queue_entry(player, target);
        }
        if self.param(player, skill_id)[0] == 0 {
            return true;
        }
        let len = self.skill_calc_value(player, row.auralencalc, skill_id, level);
        let end = self.now() as i32 + len;
        let state = row.aurastate as u32;
        let index = self.timed_state_list(player, state, end, Expire::Default);
        // Every landed hit refreshes the visible aura, even at the stack cap.
        self.toggle_gfx(player, state);
        let cap = self.skill_calc_value(player, row.calc[1], skill_id, level);
        let base = self.u(player).states.lists[index].stats.iter().find(|(k, _)| *k == STAT_SKILL_FRENZY << 16).map_or(0, |(_, v)| *v);
        let stacks = cap.min(base + 1);
        self.um(player).states.lists[index].set_stat(STAT_SKILL_FRENZY, stacks, 0);
        self.set_modifier(player, index, skill_id, level);
        self.set_aura_stats(player, index, skill_id, stacks, row);
        let frame = self.now();
        self.druid_log(DruidEvent::Frenzy { frame, unit: player, skill: skill_id, stacks });
        true
    }

    /// Apply a target-owned timed aura only when absent. Calculate its stats using the caster.
    fn apply_timed_aura_buff(&mut self, caster: UnitId, target: UnitId, duration: i32, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if row.auratargetstate < 0 {
            return false;
        }
        let state = row.auratargetstate as u32;
        if self.u(target).states.by_state(state).is_some() {
            return false;
        }
        let end = self.now() as i32 + duration;
        let index = self.timed_state_list(target, state, end, Expire::Default);
        for k in 0..6 {
            let id = row.aurastat[k];
            if id < 0 {
                continue;
            }
            let value = self.skill_calc_value(caster, row.aurastatcalc[k], skill_id, level);
            if value != 0 {
                self.um(target).states.lists[index].set_stat(id as u32, value, 0);
            }
        }
        item_events::sync_state_item_events(self.st, target, row.aurastat);
        self.reconcile_state_vitals(target);
        self.update_anim_speed(target);
        let frame = self.now();
        self.druid_log(DruidEvent::AuraBuff { frame, caster, target, state, until: end });
        true
    }

    /// Apply the buff, then attach a missile to the target for the same duration. The missile
    /// points back to the caster.
    pub(super) fn apply_aura_with_missile(&mut self, caster: UnitId, target: UnitId, duration: i32, skill_id: i32, level: i32) -> bool {
        if level <= 0 {
            return false;
        }
        let row = self.skill_row(skill_id);
        if self.apply_timed_aura_buff(caster, target, duration, skill_id, level, &row) {
            let missile = self.charge_up_missile(caster, skill_id);
            if missile > 0 {
                let at = self.u(target).pos;
                let caster_ref = (self.u(caster).kind as i32, self.u(caster).guid as i32);
                let mut args = skill_sor::missile_args(missile, skill_id, level, Some(at), at);
                args.frames = Some(duration);
                if let Some(guid) = self.creating_missile(target, &args)
                    && let Some(f) = self.st.combat.flights.get_mut(&guid)
                {
                    f.target_xy = caster_ref;
                }
            }
        }
        true
    }

    /// Apply the skill's damage flags and bonuses on hit and keep the elemental duration at least
    /// ten frames. Resolve the queued damage.
    fn rabies_bite(&mut self, caster: UnitId, target: UnitId, duration: i32, skill_id: i32, level: i32, row: &SkillRow) {
        let duration = duration.max(10);
        let mut damage = Damage { result_flags: self.calc_to_hit_and_apply(caster, target, skill_id, level, row), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            damage.hit_flags |= row.hit_flags;
            if row.hit_class != 0 {
                damage.hit_class = row.hit_class;
            }
            damage.en_dmg_pct = self.skill_calc_value(caster, row.calc[0], skill_id, level);
            self.set_damage_on_event(caster, &mut damage, skill_id, level, row);
        }
        // Store the duration in the matching elemental length field.
        missile_fns::set_damage_by_element_type(&mut damage, row.etype, duration);
        self.calculate_and_apply_damage(caster, target, &mut damage, 0x80);
        self.process_combat_queue_entry(caster, target);
    }

    /// Sum accuracy from the active transform skills before checking the hit. Default source
    /// damage to 0x80.
    pub(crate) fn accumulated_state_damage(&mut self, player: UnitId, level: i32) -> bool {
        let Some(target) = self.u(player).target else { return false };
        let transforms = self.combat_rules().map(|r| r.druid.transforms.clone()).unwrap_or_default();
        let (mut tohit, mut src) = (0, 0x80u8);
        for state in transforms {
            if !self.u(player).state(state) {
                continue;
            }
            let Some(index) = self.u(player).states.by_state(state) else { continue };
            let skill = self.u(player).states.lists[index].stats.iter().find(|(k, _)| *k == STAT_MODIFIER_SKILL << 16).map_or(0, |(_, v)| *v);
            if skill < 0 || skill as usize >= self.combat_rules().map_or(0, |r| r.skills.len()) {
                continue;
            }
            tohit += self.skill_calc(player, |c| c.calc_to_hit(skill, level));
            let sd = self.skill_row(skill).src_dam as u8;
            if sd != 0 {
                src = sd;
            }
        }
        let expansion = i32::from(self.st.rules.expansion);
        let mut damage = Damage { result_flags: hit::calculate_hit_check(self, player, target, tohit, 0, expansion), hit_class: 1, ..Damage::default() };
        self.calculate_and_apply_damage(player, target, &mut damage, src);
        true
    }

    /// do 121 `Rabies`: a target, the current skill; with Param1 (st 57 landed): Param1 = 0, the
    /// accumulated form damage and its queued hit, then the poison buff with its plague missile
    /// for the elemental length, and the bite.
    fn rabies(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.u(player).target else { return false };
        if !self.is_current_skill(player, skill_id) || self.param(player, skill_id)[0] == 0 {
            return false;
        }
        self.set_param(player, skill_id, 0, 0);
        self.accumulated_state_damage(player, level);
        self.process_combat_queue_entry(player, target);
        let duration = self.skill_calc(player, |c| c.elemental_length(skill_id, level));
        self.apply_aura_with_missile(player, target, duration, skill_id, level);
        self.rabies_bite(player, target, duration, skill_id, level, row);
        true
    }

    /// Hunger adds weapon and event damage on hit, then adjusts physical damage, life leech and
    /// mana leech before resolving the queued hit.
    fn hunger(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.u(player).target else { return false };
        self.st.combat.do_done.insert(player);
        let mut damage = Damage { result_flags: self.calc_to_hit_and_apply(player, target, skill_id, level, row), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            damage.hit_flags |= 2 | row.hit_flags;
            damage.result_flags |= row.result_flags as u16;
            if row.hit_class != 0 {
                damage.hit_class = row.hit_class;
            }
            crate::monster::damage::calculate_offensive_damage(self, player, target, &mut damage, 0, row.src_dam as u8);
            self.set_damage_on_event(player, &mut damage, skill_id, level, row);
            let pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
            damage.phys += apply_percent(damage.phys, pct, 100);
            damage.life_leech += self.skill_calc_value(player, row.calc[1], skill_id, level);
            damage.mana_leech += self.skill_calc_value(player, row.calc[2], skill_id, level);
            self.calculate_and_apply_damage(player, target, &mut damage, 0x80);
            self.process_combat_queue_entry(player, target);
        }
        true
    }

    /// After checking the target square for collision, draw one byte from the caster for Volcano's
    /// missile seed and send the 0xA3 update.
    fn volcano(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let missile = self.charge_up_missile(player, skill_id);
        if missile <= 0 {
            return false;
        }
        let Some(at) = self.check_missile_collision(player, missile) else { return false };
        self.st.combat.do_done.insert(player);
        let random = self.um(player).seed.draw_below(0x100) as u8;
        let args = skill_sor::missile_args(missile, skill_id, level, Some(at), at);
        let Some(guid) = self.creating_missile(player, &args) else { return false };
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.target_xy.0 = i32::from(random);
        }
        self.unit_message(player, skill_id, level, at, random);
        true
    }

    /// Queue a 0xA3 skill message with the impact point and parameter.
    fn unit_message(&mut self, unit: UnitId, skill: i32, level: i32, at: (i32, i32), param: u8) {
        let frame = self.now();
        self.druid_log(DruidEvent::UnitMessage { frame, unit, skill, level, at, param });
        self.send_unit_message(unit, None, skill as u16, level as u16, at.0 as u32, at.1 as u32, param);
    }

    /// Seed Armageddon or Hurricane with one 16-bit draw. Apply the aura for at least one frame
    /// and schedule its first pulse after `param[3]` frames.
    fn armageddon(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if row.aurastate < 0 || !self.is_current_skill(player, skill_id) {
            return false;
        }
        self.st.combat.do_done.insert(player);
        let seed = self.um(player).seed.draw_below(0x10000) as i32;
        let len = self.skill_calc_value(player, row.auralencalc, skill_id, level).max(1);
        let end = self.now() as i32 + len;
        let index = self.timed_state_list(player, row.aurastate as u32, end, Expire::Default);
        self.set_aura_stats(player, index, skill_id, level, row);
        let index = self.u(player).states.by_state(row.aurastate as u32).unwrap_or(index);
        self.set_modifier(player, index, skill_id, level);
        let next = (self.now() as i32 + row.param[3]) as u32;
        self.remove_kind_arg(player, EVENT_ACTIVE_STATE, skill_id);
        self.set_event_kind(player, EVENT_ACTIVE_STATE, next, skill_id, level);
        self.set_param(player, skill_id, 0, seed);
        true
    }

    /// Timer 5 calls the server function selected by the skill's aura state.
    pub(crate) fn state_active_callback(&mut self, unit: UnitId, skill_id: i32, level: i32) {
        let row = self.skill_row(skill_id);
        let func = (row.aurastate >= 0)
            .then(|| self.combat_rules().and_then(|r| r.druid.active_func.get(row.aurastate as usize).copied()))
            .flatten()
            .unwrap_or(0);
        let ok = match func {
            145 => self.hurricane_tick(unit, skill_id, level, &row),
            146 => self.armageddon_tick(unit, skill_id, level, &row),
            147 => self.return_to_owner(unit),
            // No server function: the dispatch returns.
            0 => false,
            _ => {
                self.unported(unit, "unsupported active state server function");
                false
            }
        };
        let frame = self.now();
        self.druid_log(DruidEvent::Skill { frame, unit, skill: skill_id, level, func: i32::from(func), ok });
    }

    /// Hurricane and Armageddon require a positive level and active state. Cancel the timer on
    /// failure and remove the aura if town rules forbid it.
    fn active_state_live(&mut self, unit: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if level <= 0 || row.aurastate < 0 || !self.u(unit).state(row.aurastate as u32) {
            self.remove_kind_arg(unit, EVENT_ACTIVE_STATE, skill_id);
            return false;
        }
        if !row.in_town() && self.u(unit).room.is_some() && self.unit_in_town(unit) {
            if let Some(index) = self.u(unit).states.by_state(row.aurastate as u32) {
                self.remove_stat_list(unit, index);
            }
            self.set_state(unit, row.aurastate as u32, false);
            self.remove_kind_arg(unit, EVENT_ACTIVE_STATE, skill_id);
            return false;
        }
        true
    }

    /// Hurricane requires a radius. Rearm after `param[3]` frames and apply random area damage
    /// outside town.
    fn hurricane_tick(&mut self, unit: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if !self.active_state_live(unit, skill_id, level, row) {
            return false;
        }
        let radius = self.skill_calc_value(unit, row.aurarangecalc, skill_id, level);
        if radius <= 0 {
            self.remove_kind_arg(unit, EVENT_ACTIVE_STATE, skill_id);
            return false;
        }
        let next = (self.now() as i32 + row.param[3]) as u32;
        self.remove_kind_arg(unit, EVENT_ACTIVE_STATE, skill_id);
        self.set_event_kind(unit, EVENT_ACTIVE_STATE, next, skill_id, level);
        if self.u(unit).room.is_none() || self.unit_in_town(unit) {
            return false;
        }
        let mut damage = Damage::default();
        let (min, max) = self.skill_calc(unit, |c| (c.calc_min_damage(skill_id, level), c.calc_max_damage(skill_id, level)));
        damage.phys += self.um(unit).seed.draw_below(max - min) as i32 + min;
        self.set_damage_on_event(unit, &mut damage, skill_id, level, row);
        damage.result_flags |= row.result_flags as u16;
        damage.hit_flags |= row.hit_flags;
        let at = self.u(unit).pos;
        self.apply_filtered_area_damage(unit, at, radius, &damage, row.aurafilter as u32);
        let frame = self.now();
        self.druid_log(DruidEvent::Tick { frame, unit, skill: skill_id, func: 145, at: Some(at) });
        true
    }

    /// Rearm Armageddon and try [`armageddon_offsets`] outside town. Require clear sight under
    /// mask 0x805 and no player missile obstruction. Send 0xA3 for the chosen point.
    fn armageddon_tick(&mut self, unit: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if !self.active_state_live(unit, skill_id, level, row) {
            return false;
        }
        let missile = self.charge_up_missile(unit, skill_id);
        let range = self.skill_calc_value(unit, row.aurarangecalc, skill_id, level);
        if missile <= 0 || range <= 0 {
            self.remove_kind_arg(unit, EVENT_ACTIVE_STATE, skill_id);
            return false;
        }
        let next = (self.now() as i32 + row.param[3]) as u32;
        self.remove_kind_arg(unit, EVENT_ACTIVE_STATE, skill_id);
        self.set_event_kind(unit, EVENT_ACTIVE_STATE, next, skill_id, level);
        if self.u(unit).room.is_none() || self.unit_in_town(unit) {
            return false;
        }
        let pos = self.u(unit).pos;
        let map = &self.st.map;
        let room = map.room_at(pos.0, pos.1);
        let param1 = self.param(unit, skill_id)[0];
        let (seed, next_param, offset) = armageddon_offsets(param1, range, |(dx, dy)| {
            let at = (pos.0 + dx, pos.1 + dy);
            let mut end = pos;
            let sight = !crate::path::test_line(map, room, at, &mut end, 0x805);
            sight && map.find_better_nearby_room(room, at.0, at.1).is_some() && map.cell_at(at.0, at.1).is_some_and(|m| m & 1 == 0)
        });
        self.um(unit).seed = seed;
        self.set_param(unit, skill_id, 0, next_param);
        let frame = self.now();
        let Some((dx, dy)) = offset else {
            self.druid_log(DruidEvent::Tick { frame, unit, skill: skill_id, func: 146, at: None });
            return false;
        };
        let at = (pos.0 + dx, pos.1 + dy);
        self.create_missile_at_target(unit, missile, skill_id, level, at);
        self.unit_message(unit, skill_id, level, at, 0);
        self.druid_log(DruidEvent::Tick { frame, unit, skill: skill_id, func: 146, at: Some(at) });
        true
    }

    // ---- unit events ----

    /// Cyclone Armor absorbs fire, cold and lightning from the first aura stat up to the second
    /// stat's maximum. Remove the list and state when depleted.
    pub(super) fn cyclone_armor_absorb(&mut self, unit: UnitId, _other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let Some(damage) = damage else { return 0 };
        let row = self.skill_row(event.skill);
        if row.aurastate < 0 {
            return 0;
        }
        let state = row.aurastate as u32;
        let Some(index) = self.u(unit).states.by_state(state) else { return 0 };
        if row.aurastat[0] < 0 || row.aurastat[1] < 0 {
            return 0;
        }
        let base = |ctx: &Self, id: u32| ctx.u(unit).states.lists[index].stats.iter().find(|(k, _)| *k == id << 16).map_or(0, |(_, v)| *v);
        let max = base(self, row.aurastat[1] as u32);
        if max <= 0 {
            return 0;
        }
        let absorb = base(self, row.aurastat[0] as u32);
        let old = base(self, STAT_UNSENTPARAM1);
        let (left, pct) = cyclone_absorb(damage, absorb, max, old);
        if absorb != 0 {
            self.um(unit).states.lists[index].set_stat(row.aurastat[0] as u32, left, 0);
            item_events::sync_state_item_events(self.st, unit, [row.aurastat[0]]);
        }
        let frame = self.now();
        self.druid_log(DruidEvent::Absorb { frame, unit, left, pct: pct.map(|p| p.0) });
        match pct {
            Some((pct, send)) => {
                if send {
                    // Include the updated percentage in the next state delta.
                    self.toggle_gfx(unit, state);
                    self.um(unit).states.lists[index].set_stat(STAT_UNSENTPARAM1, pct, 0);
                }
            }
            None => {
                self.set_state(unit, state, false);
                self.remove_stat_list(unit, index);
            }
        }
        1
    }
}

#[cfg(test)]
mod disguise_tests {
    use super::*;
    use crate::monster::live_tests::kill_award_area;

    #[test]
    fn gfxtype_2_state_animates_the_player_as_its_gfxclass() {
        let record = |frames| AnimRecord { frames, ..AnimRecord::default_record() };
        let mut rules = CombatRules::default();
        rules.monskill.transforms = vec![(97, 2, 1)];
        rules.monskill.player_forms.insert((1, 7, 0), record(0x1100));
        let mut area = kill_award_area();
        area.st.rules.states.flags.resize(186, 0);
        area.st.combat.rules = Some(rules);
        area.with_ctx(|ctx| {
            assert_eq!(ctx.skill_mode_record(0, 7, record(0x900)).frames, 0x900);
            ctx.set_state(0, 97, true);
            ctx.set_state(2, 97, true);
            assert_eq!(ctx.transform_player_class(0), Some(1));
            assert_eq!(ctx.skill_mode_record(0, 7, record(0x900)).frames, 0x1100);
            assert_eq!(ctx.skill_mode_record(0, 10, record(0x900)).frames, 0x900, "no record for the mode");
            assert!(ctx.active_form(0).is_none());
            assert_eq!(ctx.mon_player_form(0), None, "monster query stays monster-only");
            assert_eq!(ctx.mon_player_form(2), Some(1));
        });
    }
}
