//! Monster skill initialization, animation transitions and server effects.
//!
//! Skill parameters persist across animation frames. Start handlers prepare movement and targets,
//! and action frames trigger attacks, missiles or summons.

use std::io;

use super::*;
use crate::monster::boundary::B;
use crate::monster::sequences::{SeqRow, SeqTable};

const DIFFICULTY_STRIDE: usize = 0x58;
const MONSEQ_STRIDE: usize = 6;
/// Path bit 3 records a cell change during the latest movement step.
pub(crate) const PATH_FLAG_MOVED: u32 = 0x8;

/// Round a 64-way direction to the nearest octant. Mask to six bits to keep larger inputs within the
/// direction table.
pub(crate) fn direction_octant(dir: u8) -> usize {
    ((usize::from(dir) & 0x3F) + 4) / 8 % 8
}

const STATE_SPIDERLAY: u32 = 22;
const SRV_DO_SPIDER_LAY: i32 = 23;
/// Diablo's prison skill has no sequence.
const SKILL_DIAB_PRISON: i32 = 199;
/// Skill execution flag on the AI copy.
pub(crate) const SKSRVDOFUNC: u32 = 0x40;
/// Flags for a valid, attackable and selectable target.
const UNITFLAG_TARGET_BITS: u32 = 0x02 | 0x04 | 0x08;
const MODE_SKILL3: u32 = 10;
const MODE_SKILL4: u32 = 11;
pub(crate) const MODE_SEQUENCE: u32 = 14;
const EVENT_AI_THINK: u8 = 2;
/// Blade Creeper passes this handle straight to StoreOwner. Missile GUIDs can
/// overlap live unit IDs, so keep the full GUID separate from the AI handle.
const AI_CREATED_MISSILE: i32 = -1;
const STATE_PREGNANT: u32 = 110;

/// The tables the monster skills read.
#[derive(Clone, Debug, Default)]
pub(crate) struct MonSkillRules {
    /// DifficultyLevels `MonsterSkillBonus` per difficulty.
    pub(crate) bonus: [i32; 3],
    /// monseq.bin per sequence id.
    pub(crate) seqs: Vec<Option<SeqTable>>,
    /// The index of each MonStats row in its base class chain.
    pub(crate) chain: Vec<u8>,
    /// Transform states in table order as (state, graphics type, graphics class).
    pub(crate) transforms: Vec<(u32, u8, i32)>,
    /// The player-form records (`gfxtype` 2): `{TOKEN}{mode}{wclass}` per
    /// `(class, player mode, weapon class index)`, the default record where AnimData has none.
    pub(crate) player_forms: BTreeMap<(i32, usize, usize), AnimRecord>,
    /// Base walking velocity per player class.
    pub(crate) walk_velocity: Vec<i32>,
    /// The MonUMod constants and `ChampionDamageBonus` (`umod`).
    pub(crate) umod: super::umod::UmodRules,
}

/// The monster skill lists.
#[derive(Clone, Debug, Default)]
pub(crate) struct MonSkillState {
    /// Caster and last live slot visible to the immediate pulse during population replay.
    pub(super) population_aura: Option<(UnitId, UnitId)>,
    /// Flight awaiting the blade's owner transfer.
    created_missile: Option<u32>,
    /// Monster skill IDs in insertion order.
    pub(crate) order: BTreeMap<UnitId, Vec<i32>>,
    /// Animation mode by unit and skill.
    pub(crate) modes: BTreeMap<(UnitId, i32), u32>,
    /// First parameter by unit and skill.
    pub(crate) param1: BTreeMap<(UnitId, i32), i32>,
    /// Flags for skills without a class state entry.
    pub(crate) flags: BTreeMap<(UnitId, i32), u32>,
    /// Track skills selected by AI so the next transition preserves them when clearing the previous
    /// selection.
    pub(crate) selected: BTreeSet<UnitId>,
    /// Monster name seed, defaulting to zero.
    pub(crate) name_seed: BTreeMap<UnitId, u16>,
    /// Superunique boss index, defaulting to -1.
    pub(crate) boss_no: BTreeMap<UnitId, i16>,
    /// Third and fourth parameters by unit and skill. The first two share the class skill store.
    pub(crate) params34: BTreeMap<(UnitId, i32), [i32; 2]>,
}

/// `monseq.bin` (6-byte rows): the rows of each sequence id, `counter1 = counter2 = rows`.
pub(crate) fn parse_monseq(bytes: &[u8]) -> io::Result<Vec<Option<SeqTable>>> {
    let (_, rows) = crate::preset_resources::table_records(bytes, "monseq.bin", MONSEQ_STRIDE)?;
    let rows: Vec<(i16, SeqRow)> = rows
        .chunks_exact(MONSEQ_STRIDE)
        .map(|r| (i16::from_le_bytes([r[0], r[1]]), SeqRow { mode: r[2], frame: r[3], dir: r[4], event: r[5] }))
        .collect();
    let size = rows.last().map_or(0, |(s, _)| (*s as i32 + 1).max(0) as usize);
    let mut out = vec![None; size];
    let mut i = 0;
    while i < rows.len() {
        let id = rows[i].0;
        let start = i;
        while i < rows.len() && rows[i].0 == id {
            i += 1;
        }
        if id >= 0 && (id as usize) < size && out[id as usize].is_none() {
            let list: &'static [SeqRow] = Box::leak(rows[start..i].iter().map(|(_, r)| *r).collect::<Vec<_>>().into_boxed_slice());
            out[id as usize] = Some(SeqTable { rows: list, counter1: list.len() as i32, counter2: list.len() as i32 });
        }
    }
    Ok(out)
}

/// Follow each base class chain for at most 255 links. Rows outside a chain use index zero.
pub(crate) fn chain_indexes(table: &crate::monster::monstats::MonStatsTable) -> Vec<u8> {
    let len = table.len() as i32;
    (0..len)
        .map(|entry| {
            let Some(row) = table.ai(entry) else { return 0 };
            let mut cur = i32::from(row.base_id);
            let mut idx = 0i32;
            let mut chain = 0u8;
            loop {
                if cur == entry {
                    chain = idx as u8;
                }
                let next = table.ai(cur).map_or(-1, |r| i32::from(r.next_in_class));
                idx += 1;
                if !(cur != next && idx <= 0xFF && next >= 0) {
                    break;
                }
                cur = next;
            }
            chain
        })
        .collect()
}

/// The monster skill tables from the archives.
pub(crate) fn load_tables(rules: &mut MonSkillRules, archives: &mut crate::data_source::DataSource) -> io::Result<()> {
    let roster = crate::player_classes::PlayerClasses::for_source(archives);
    let mut read = |member: &str| -> io::Result<Vec<u8>> {
        Ok(archives
            .read_gameplay(member)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, member.to_string()))?
            .bytes)
    };
    let difficulty = read(r"data\global\excel\difficultylevels.bin")?;
    let (_, rows) = crate::preset_resources::table_records(&difficulty, "difficultylevels.bin", DIFFICULTY_STRIDE)?;
    for (d, row) in rows.chunks_exact(DIFFICULTY_STRIDE).take(3).enumerate() {
        rules.bonus[d] = i32::from_le_bytes(row[0x10..0x14].try_into().unwrap());
    }
    super::umod::load_tables(&mut rules.umod, &read(r"data\global\excel\monumod.bin")?, &difficulty)?;
    rules.seqs = parse_monseq(&read(r"data\global\excel\monseq.bin")?)?;
    let monstats = read(r"data\global\excel\monstats.bin")?;
    let monstats2 = read(r"data\global\excel\monstats2.bin")?;
    let table = crate::monster::monstats::MonStatsTable::parse(&monstats, &monstats2)?;
    rules.chain = chain_indexes(&table);
    let states = read(crate::monster::states::STATES_MEMBER)?;
    rules.transforms = parse_transforms(&states)?;
    let anim = crate::monster::tables::AnimData::parse_for(&read(crate::monster::tables::ANIMDATA_MEMBER)?, roster)?;
    rules.player_forms = player_form_records(&rules.transforms, &anim);
    let charstats = read(r"data\global\excel\charstats.bin")?;
    rules.walk_velocity = super::tables::class_levels(&charstats, roster)?.iter().map(|c| c.walk_velocity).collect();
    Ok(())
}

const STATES_STRIDE: usize = 0x3C;
const STATES_FLAGS: usize = 0x10;
const STATES_GFXTYPE: usize = 0x2D;
const STATES_GFXCLASS: usize = 0x2E;
/// Transform flag in the state table.
const STATE_FLAG_TRANSFORM: u32 = 1 << 16;

/// The transform states in states.txt order with their `gfxtype` and `gfxclass`.
pub(crate) fn parse_transforms(states: &[u8]) -> io::Result<Vec<(u32, u8, i32)>> {
    let (_, rows) = crate::preset_resources::table_records(states, "states.bin", STATES_STRIDE)?;
    Ok(rows
        .chunks_exact(STATES_STRIDE)
        .enumerate()
        .filter(|(_, r)| u32::from_le_bytes(r[STATES_FLAGS..STATES_FLAGS + 4].try_into().unwrap()) & STATE_FLAG_TRANSFORM != 0)
        .map(|(state, r)| (state as u32, r[STATES_GFXTYPE], i32::from(i16::from_le_bytes([r[STATES_GFXCLASS], r[STATES_GFXCLASS + 1]]))))
        .collect())
}

/// Build player-form animation keys for every weapon class. Sequence and Knockback use the hit
/// recovery token.
fn player_form_records(transforms: &[(u32, u8, i32)], anim: &crate::monster::tables::AnimData) -> BTreeMap<(i32, usize, usize), AnimRecord> {
    let mut out = BTreeMap::new();
    for &(_, gfxtype, class) in transforms {
        let Some(token) = anim.roster.tokens().get(class.max(0) as usize).filter(|_| gfxtype == 2 && class >= 0) else { continue };
        for (pmode, code) in crate::monster::tables::PLAYER_MODE_CODES.iter().enumerate() {
            let code = if pmode == 0x12 || pmode == 0x13 { "GH" } else { code };
            for (w, wclass) in super::WEAPON_CLASSES.iter().enumerate() {
                out.insert((class, pmode, w), anim.record_or_default(&format!("{token}{code}{wclass}")));
            }
        }
    }
    out
}

/// Player animation mode corresponding to each monster mode.
const PLAYER_MODE_OF_MONSTER_MODE: [usize; 16] = [0, 1, 2, 4, 7, 8, 9, 10, 13, 14, 15, 16, 17, 19, 18, 3];

/// Five animation checks per player mode.
const PLAYER_ANIM_MODE_CHECK: [[u8; 5]; 20] = [
    [0, 0, 0, 0, 1], [0, 0, 0, 0, 0], [0, 1, 0, 0, 0], [0, 1, 0, 0, 0], [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0], [0, 1, 0, 0, 0], [0, 0, 0, 1, 0], [0, 0, 0, 1, 0], [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0], [0, 0, 0, 1, 0], [0, 0, 0, 1, 0], [1, 0, 1, 0, 0], [1, 0, 1, 0, 0],
    [1, 0, 1, 0, 0], [1, 0, 1, 0, 0], [0, 0, 0, 0, 1], [1, 0, 1, 0, 0], [0, 0, 0, 0, 0],
];

/// A monster's animation under a player-form transform state.
#[derive(Clone, Debug)]
pub(crate) struct PlayerFormAnim {
    pub(crate) record: AnimRecord,
    pub(crate) speed: i32,
    /// Walking and knockback velocities.
    pub(crate) velocity: Option<i32>,
    /// Starting frame adjustment for the player form.
    pub(crate) frame_bonus: u32,
}

/// A skill handle of the AI boundary: `(ai id << 16) | skill`; 0 is no skill.
pub(crate) fn handle(unit: UnitId, skill: i32) -> i32 {
    ((unit as i32 + 1) << 16) | (skill & 0xFFFF)
}

/// The unit and skill of a nonzero handle.
pub(crate) fn decode(h: i32) -> Option<(UnitId, i32)> {
    (h > 0xFFFF).then(|| (((h >> 16) - 1) as UnitId, h & 0xFFFF))
}

/// Grant each populated skill slot with a positive level its base level plus the difficulty bonus.
/// Apply any explicit mode override.
pub(crate) fn init_skills(st: &mut State, unit: UnitId) {
    let Some(bonus) = st.combat.rules.as_ref().map(|r| r.monskill.bonus[usize::from(st.rules.difficulty.min(2))]) else { return };
    let ai = st.class_rules(unit).ai.clone();
    for i in 0..8 {
        let skill = i32::from(ai.skills[i]);
        let level = i32::from(ai.sk_lvl[i] as i8);
        if skill < 0 || level <= 0 {
            continue;
        }
        add_skill(st, unit, skill, bonus + level);
        let mode = ai.sk_mode[i] as i8;
        if mode >= 0 && mode as u32 <= 0x20 {
            st.combat.monskill.modes.insert((unit, skill), mode as u32);
        }
    }
}

/// [`init_skills`] on every monster without a skill list: the monsters an area was built with
/// before its combat rules were attached (test fixtures).
pub(crate) fn init_spawned_skills(st: &mut State) {
    let ids: Vec<UnitId> = st.units.iter().filter(|u| u.kind == UNIT_MONSTER && !st.combat.monskill.order.contains_key(&u.id)).map(|u| u.id).collect();
    for unit in ids {
        init_skills(st, unit);
    }
}

/// Seed from the target x coordinate plus the projectile index. Return the updated seed and path
/// choice after one roll.
pub(crate) fn random_path_roll(target_x: i32, index: i32) -> (Seed, bool) {
    let mut seed = Seed::from_initial(target_x.wrapping_add(index) as u32);
    let roll = seed.draw();
    (seed, roll % 100 >= 0x14)
}

/// Aura selection rows contain the level threshold, base, multiplier, divisor and skill.
const AURA_ENCHANTED: [(i32, i32, i32, i32, i32); 8] = [
    (0, 0, 1, 6, 98),      // Might
    (0, 0, 1, 6, 102),     // Holy Fire
    (0, 0, 1, 5, 108),     // Blessed Aim
    (0, 0, 1, 7, 114),     // Holy Freeze
    (0, 0, 1, 8, 123),     // Conviction
    (0, 0, 1, 8, 122),     // Fanaticism
    (0x14, 0, 1, 8, 118),  // Holy Shock
    (0x3E7, 0, 0, 1, 103), // Thorns
];

/// Choose an eligible aura with the name seed and clamp its level to 1â€“99. Boss 0x25 uses row 5 and
/// class 0x2C0 gets level-20 Conviction.
pub(crate) fn aura_enchanted_pick(level: i32, name_seed: u16, boss_no: i16, class_id: i32) -> (i32, i32) {
    let level = level.max(1);
    let count = AURA_ENCHANTED.iter().filter(|r| r.0 <= level).count().max(1) as i32;
    let mut seed = Seed::from_initial(u32::from(name_seed));
    let mut roll = seed.draw_below(count) as usize;
    if boss_no == 0x25 {
        roll = 5;
    }
    if class_id == 0x2C0 {
        return (123, 0x14);
    }
    let (_, base, mul, div, skill) = AURA_ENCHANTED[roll];
    (skill, ((base + level) * mul / div).clamp(1, 0x63))
}

/// Append missing monster skills with their default animation modes before setting the level.
pub(crate) fn add_skill(st: &mut State, unit: UnitId, skill: i32, level: i32) {
    let list = st.combat.monskill.order.entry(unit).or_default();
    if !list.contains(&skill) {
        list.push(skill);
        let monanim = st.combat.rules.as_ref().and_then(|r| r.skills.get(skill as usize)).map_or(0, |r| r.monanim);
        st.combat.monskill.modes.insert((unit, skill), monanim as u32);
    }
    st.combat.skill_levels.entry(unit).or_default().insert(skill, level);
    // The monster owns the passive before right-hand selection can activate its aura.
    let mut unported = Vec::new();
    super::skill_cast::update_passive_skill_stats(st, unit, skill, &mut unported);
    for what in unported {
        st.events.push(Event::Unported { frame: st.frame, unit, what });
    }
}

/// Check the monster's skill list or the player's learned and default skills.
pub(crate) fn has_skill(st: &State, unit: UnitId, skill: i32) -> bool {
    let u = &st.units[unit as usize];
    if u.kind == UNIT_MONSTER {
        return st.combat.monskill.order.get(&unit).is_some_and(|l| l.contains(&skill));
    }
    st.combat.skill_levels.get(&unit).is_some_and(|m| m.contains_key(&skill)) || (0..=5).contains(&skill)
}

/// Use the sequence in the matching monster skill slot, except that Diablo's prison has none.
pub(super) fn sequence_id(st: &State, unit: UnitId, skill: i32) -> i32 {
    if skill == SKILL_DIAB_PRISON {
        return 0;
    }
    let u = &st.units[unit as usize];
    if u.kind != UNIT_MONSTER {
        return st.combat.rules.as_ref().and_then(|r| r.skills.get(skill as usize)).map_or(0, |r| r.seqnum);
    }
    let ai = &st.class_rules(unit).ai;
    (0..8).find(|&i| i32::from(ai.skills[i]) == skill).map_or(0, |i| i32::from(ai.sk_seq[i]))
}

impl Ctx<'_> {
    fn mon_has_seq(&self, unit: UnitId, anim_mode: u32) -> bool {
        super::super::has_anim_mode_sequence(&self.st.class_rules(unit).class, anim_mode)
    }

    fn sk_srv_done(&self, unit: UnitId) -> bool {
        self.st.combat.do_done.contains(&unit)
    }

    fn set_sk_srv_done(&mut self, unit: UnitId, on: bool) {
        if on {
            self.st.combat.do_done.insert(unit);
        } else {
            self.st.combat.do_done.remove(&unit);
        }
    }

    /// Read the execution flag from the AI copy before a transition or after a decision.
    pub(crate) fn mon_sync_flag_in(&mut self, unit: UnitId, flags: u32) {
        self.set_sk_srv_done(unit, flags & SKSRVDOFUNC != 0);
    }

    /// Copy the unit's execution flag into the AI flags.
    pub(crate) fn mon_sync_flag_out(&self, unit: UnitId, flags: u32) -> u32 {
        if self.sk_srv_done(unit) { flags | SKSRVDOFUNC } else { flags & !SKSRVDOFUNC }
    }

    /// Clear the current skill unless AI selected it for this transition.
    pub(crate) fn mon_init_mode_change(&mut self, unit: UnitId) {
        self.stop_monster_whirlwind(unit);
        if !self.st.combat.monskill.selected.remove(&unit) {
            self.st.combat.current_skill.remove(&unit);
        }
    }

    pub(crate) fn mon_clear_current_skill(&mut self, unit: UnitId) {
        self.stop_monster_whirlwind(unit);
        self.st.combat.current_skill.remove(&unit);
    }

    /// Combine class state and monster skill flags.
    pub(crate) fn mon_skill_flags(&self, unit: UnitId, skill: i32) -> u32 {
        let pal = self.st.combat.pal.skills.get(&(unit, skill)).map_or(0, |s| s.flags);
        let barb = self.st.combat.barb.skills.get(&(unit, skill)).map_or(0, |s| s.flags);
        let own = self.st.combat.monskill.flags.get(&(unit, skill)).copied().unwrap_or(0);
        pal | barb | own
    }

    pub(crate) fn mon_set_skill_flags(&mut self, unit: UnitId, skill: i32, flags: u32) {
        if let Some(s) = self.st.combat.pal.skills.get_mut(&(unit, skill)) {
            s.flags = flags;
        } else if let Some(s) = self.st.combat.barb.skills.get_mut(&(unit, skill)) {
            s.flags = flags;
        } else {
            self.st.combat.monskill.flags.insert((unit, skill), flags);
        }
    }

    /// Read the base skill level with optional bonuses.
    fn mon_skill_level(&self, unit: UnitId, skill: i32, bonus: bool) -> i32 {
        if !has_skill(self.st, unit, skill) {
            return 0;
        }
        if bonus {
            return skill_level(self.st, self.u(unit), skill);
        }
        self.st.combat.skill_levels.get(&unit).and_then(|m| m.get(&skill)).copied().unwrap_or(1)
    }

    // Monster mode handlers.

    /// Start an attack, cast, Skill1 or Skill2. Moving modes require path points except that base
    /// class 0x6E may recalculate its path.
    pub(crate) fn mon_start_attack_or_skill(&mut self, unit: UnitId, anim_mode: u32) -> i32 {
        if self.mon_has_seq(unit, anim_mode) {
            let points = self.u(unit).path.dynamic.as_ref().map_or(0, |p| p.points);
            if points == 0 {
                if self.st.class_rules(unit).class.base_id == 0x6E {
                    self.mon_calculate_path(unit);
                    self.change_anim_mode(unit, anim_mode);
                    return 1;
                }
                return 0;
            }
            self.mon_calculate_path(unit);
        }
        self.change_anim_mode(unit, anim_mode);
        if self.st.combat.current_skill.contains_key(&unit) {
            self.mon_start_current_skill(unit);
        }
        1
    }

    /// A monster without a dynamic path keeps no route to recalculate.
    fn mon_calculate_path(&mut self, unit: UnitId) {
        super::super::try_with_dynamic_path(self.st, unit, |path, env| {
            path.calculate_path(env, false);
        });
    }

    /// Movement returns 1 while advancing and 2 at the end, or at once without a dynamic path.
    pub(crate) fn mon_process_unit_movement(&mut self, unit: UnitId) -> i32 {
        // A vanished target leaves the route intact but can no longer end pursuit by proximity.
        let _ = self.get_target_ex(unit);
        let Some(more) = super::super::try_with_dynamic_path(self.st, unit, |path, env| path.advance_unit_along_path(env, 0x400)) else {
            return 2;
        };
        self.reveal_movement(unit);
        if more { 1 } else { 2 }
    }

    pub(crate) fn mon_advance(&mut self, unit: UnitId) {
        anim::advance_anim_frame(&mut self.um(unit).anim, 0);
    }

    /// Process a skill cast at the current animation frame.
    pub(crate) fn mon_process_skill_cast(&mut self, unit: UnitId) {
        let anim_mode = self.u(unit).mode;
        let Some(skill) = self.st.combat.current_skill.get(&unit).copied() else {
            let has_seq = self.mon_has_seq(unit, anim_mode);
            if has_seq {
                self.mon_process_unit_movement(unit);
                self.mon_advance(unit);
                if anim::is_at_end_of_frame_cycle(&self.u(unit).anim) {
                    return;
                }
                if anim_mode != MODE_SEQUENCE {
                    if self.u(unit).anim.action_frame != 1 {
                        return;
                    }
                } else if !self.sk_srv_done(unit) {
                    return;
                }
            }
            if !self.mon_fire_special_missile(unit, has_seq) {
                self.process_skill_cast(unit);
            }
            return;
        };
        let flags = self.mon_skill_flags(unit, skill);
        if flags & 1 != 0 && self.mon_process_unit_movement(unit) == 2 {
            self.mon_set_skill_flags(unit, skill, flags | 2);
            self.mon_periodic_spawn(unit);
            if anim_mode != MODE_SEQUENCE {
                if self.u(unit).anim.action_frame != 1 {
                    self.mon_advance(unit);
                    return;
                }
            } else if !self.sk_srv_done(unit) {
                self.mon_advance(unit);
                return;
            }
        }
        self.mon_periodic_spawn(unit);
        self.mon_advance(unit);
    }

    /// Start Skill3.
    pub(crate) fn mon_start_skill3(&mut self, unit: UnitId) -> i32 {
        self.change_anim_mode(unit, MODE_SKILL3);
        1
    }

    /// Advance Skill3 movement and enter Skill4 at the cycle boundary.
    pub(crate) fn mon_update_skill3(&mut self, unit: UnitId) {
        self.mon_process_unit_movement(unit);
        self.mon_advance(unit);
        if anim::is_at_end_of_frame_cycle(&self.u(unit).anim) {
            self.change_anim_mode(unit, MODE_SKILL4);
        }
    }

    /// Enter Skill4 and schedule AI 15 frames later.
    pub(crate) fn mon_start_skill4(&mut self, unit: UnitId) -> i32 {
        self.change_anim_mode(unit, MODE_SKILL4);
        let at = self.now() + 0xF;
        self.set_event_kind(unit, EVENT_AI_THINK, at, 0, 0);
        1
    }

    /// Enter Sequence, clear the execution flag and start the current skill.
    pub(crate) fn mon_start_sequence(&mut self, unit: UnitId) -> i32 {
        self.change_anim_mode(unit, MODE_SEQUENCE);
        self.set_sk_srv_done(unit, false);
        self.mon_start_current_skill(unit)
    }

    /// Initialize a positive sequence ID from the current skill before updating animation speed.
    pub(crate) fn mon_init_sequence(&mut self, unit: UnitId) {
        let Some(skill) = self.st.combat.current_skill.get(&unit).copied() else { return };
        let id = sequence_id(self.st, unit, skill);
        if id <= 0 {
            return;
        }
        let Some(table) = self.combat_rules().and_then(|r| r.monskill.seqs.get(id as usize).cloned().flatten()) else { return };
        let u = self.um(unit);
        let (record, speed) = (u.anim.record.clone(), u.anim.speed);
        u.anim = AnimState::init_sequence(record, table, speed);
    }

    /// Resume AI at cycle end. Moving skills advance first and trigger at path end. Frame 4 triggers
    /// the effect, as do frames 1 and 2 if it has not already run.
    pub(crate) fn mon_update_skill_cast_animation(&mut self, unit: UnitId) {
        if anim::is_at_end_of_frame_cycle(&self.u(unit).anim) {
            self.end_of_frame_ai_dispatch(unit);
            return;
        }
        let mut spawn = true;
        if let Some(skill) = self.st.combat.current_skill.get(&unit).copied() {
            let flags = self.mon_skill_flags(unit, skill);
            if flags & 1 != 0 && self.mon_process_unit_movement(unit) == 2 {
                self.mon_set_skill_flags(unit, skill, flags | 2);
                self.mon_periodic_spawn(unit);
                spawn = false;
            }
        }
        let action = self.u(unit).anim.action_frame;
        if action == 4 || spawn && !self.sk_srv_done(unit) && matches!(action, 1 | 2) {
            self.mon_periodic_spawn(unit);
        }
        self.mon_advance(unit);
    }

    /// Spawn the periodic skill effect and reschedule its timer.
    fn mon_periodic_spawn(&mut self, unit: UnitId) {
        let Some(skill) = self.st.combat.current_skill.get(&unit).copied() else { return };
        let level = self.mon_skill_level(unit, skill, true);
        if level > 0 {
            self.spawn_missile_function_at(unit, skill, level);
        }
        self.set_periodic_skill_timer(unit, skill, level, false);
    }

    /// Validate the monster's target and town restrictions before starting the skill.
    pub(crate) fn mon_start_current_skill(&mut self, unit: UnitId) -> i32 {
        let Some(skill) = self.st.combat.current_skill.get(&unit).copied() else { return 0 };
        if !self.validate_skill_target(unit, skill) {
            return 0;
        }
        if self.combat_rules().is_none_or(|r| skill < 0 || skill as usize >= r.skills.len()) {
            return 0;
        }
        let row = self.skill_row(skill);
        if (row.flags >> 8) & 1 == 0 && self.unit_in_town(unit) {
            self.st.combat.current_skill.remove(&unit);
            return 0;
        }
        i32::from(self.srv_start_skill(unit, skill))
    }

    /// Require attack permission or a matching ownership exception when the skill requests it. Drop
    /// unselectable targets. Corpse skills require a dead monster and ordinary skills exclude it.
    pub(super) fn validate_skill_target(&mut self, unit: UnitId, skill: i32) -> bool {
        let Some(target) = self.u(unit).target else { return true };
        let row = self.skill_row(skill);
        if (row.flags >> 16) & 0x10 != 0 && !HitHost::can_attack(self, unit, target) && !self.mon_skill_target_alignment(unit, target, skill) {
            return false;
        }
        self.filter_skill_target(unit, target, (row.flags >> 24) & 1 != 0);
        true
    }

    /// Only Dead counts as a corpse here. A targetable monster in its Death
    /// animation stays selected for ordinary attacks.
    pub(crate) fn filter_skill_target(&mut self, unit: UnitId, target: UnitId, corpse_skill: bool) {
        const UNITFLAG_TARGETABLE: u32 = 2;
        let targetable = crate::monster::live::ai_view::unit_flags(self, target) & UNITFLAG_TARGETABLE != 0;
        let t = self.u(target);
        let corpse = t.kind == UNIT_MONSTER && t.mode == mode::DEAD;
        if !targetable || corpse != corpse_skill {
            self.mon_clear_skill_target(unit);
        }
    }

    /// Drop the tracked unit while keeping the path's aim point.
    fn mon_clear_skill_target(&mut self, unit: UnitId) {
        let caster = self.um(unit);
        caster.target = None;
        if let Some(path) = caster.path.dynamic.as_mut() {
            path.set_target(None);
        }
    }

    /// For the ownership exception, require the skill flag and a player caster or monster target.
    /// Compare the player owner's GUID with the caster's regardless of caster type. Reject targets
    /// without AI.
    fn mon_skill_target_alignment(&self, unit: UnitId, target: UnitId, skill: i32) -> bool {
        if !(self.u(unit).kind == UNIT_PLAYER || self.u(target).kind == UNIT_MONSTER) {
            return false;
        }
        if (self.skill_row(skill).flags >> 24) & 2 == 0 {
            return false;
        }
        self.u(target).ai.as_ref().is_some_and(|m| m.ai.owner_ex_type == UNIT_PLAYER && m.ai.owner_ex_guid == self.u(unit).guid)
    }

    // Animation-triggered missiles.

    /// For moving modes, look for event 1 or 2 since the last advance. Select the missile configured
    /// for the mode.
    fn mon_missile_for_anim_event(&self, unit: UnitId, has_seq: bool) -> i32 {
        let u = self.u(unit);
        if has_seq {
            if u.anim.action_frame == 0 {
                return -1;
            }
            let (current, speed) = match &u.anim.seq {
                Some(s) => (s.frame, s.speed),
                None => (u.anim.gfx_frame, u.anim.speed),
            };
            let (cur, prev) = (current >> 8, (current - speed) >> 8);
            if prev >= cur {
                return -1;
            }
            let event = |f: i32| -> u8 {
                match &u.anim.seq {
                    Some(s) => usize::try_from(f).ok().and_then(|f| s.rows.get(f)).map_or(0, |r| r.event),
                    None => usize::try_from(f).ok().filter(|&f| f < 0x90).map_or(0, |f| u.anim.record.flags[f]),
                }
            };
            let found = (prev..=cur).find(|&f| matches!(event(f), 1 | 2));
            match found {
                Some(f) if f > prev => {}
                _ => return -1,
            }
        }
        let slot = match u.mode {
            4 => 0,
            5 => 1,
            8 => 2,
            9 => 3,
            10 => 4,
            11 => 5,
            7 => 6,
            14 => 7,
            _ => return -1,
        };
        i32::from(self.st.class_rules(unit).class.missiles[slot])
    }

    /// Fire the mode's missile at difficulty bonus plus one. Report whether the mode specifies a
    /// missile.
    fn mon_fire_special_missile(&mut self, unit: UnitId, has_seq: bool) -> bool {
        let missile = self.mon_missile_for_anim_event(unit, has_seq);
        if missile < 0 {
            return false;
        }
        let d = usize::from(self.st.rules.difficulty.min(2));
        let level = self.combat_rules().map_or(0, |r| r.monskill.bonus[d]) + 1;
        if self.mon_creating_a_missile(unit, missile, skill::ATTACK, level).is_some() {
            self.mon_spawn_from_maggot(unit, missile);
        }
        true
    }

    /// Base class 0x3F fires a seeded volley. One draw per missile flips both five-subtile offsets
    /// together. Restore the unit target but retain the last aim point.
    fn mon_spawn_from_maggot(&mut self, unit: UnitId, missile: i32) {
        const SAND_MAGGOT: i32 = 0x3F;
        if self.u(unit).kind != UNIT_MONSTER || self.st.class_rules(unit).class.base_id != SAND_MAGGOT {
            return;
        }
        let saved = self.u(unit).target;
        let saved_path = self.u(unit).path.dynamic.as_ref().and_then(|p| p.target_unit);
        let (tx, ty) = match saved {
            Some(t) => self.u(t).pos,
            None => self.u(unit).path.dynamic.as_ref().map_or((0, 0), |p| (i32::from(p.target[0]), i32::from(p.target[1]))),
        };
        let d = usize::from(self.st.rules.difficulty.min(2));
        let count = i32::from(self.st.class_rules(unit).ai.aip[2][d]);
        let mut seed = crate::seed::Seed::from_words(0x5345_4953, self.u(unit).guid);
        let (mut sx, mut sy) = (5i16, 5i16);
        self.um(unit).target = None;
        for _ in 0..count.max(0) {
            if seed.draw() & 1 != 0 {
                sx = -sx;
            }
            if seed.low() & 1 != 0 {
                sy = -sy;
            }
            let (x, y) = ((tx as i16).wrapping_add(sx) as u16, (ty as i16).wrapping_add(sy) as u16);
            if let Some(path) = self.um(unit).path.dynamic.as_mut() {
                path.set_sp1(x, y);
            }
            self.mon_creating_a_missile(unit, missile, skill::ATTACK, 1);
        }
        self.um(unit).target = saved;
        if let Some(path) = self.um(unit).path.dynamic.as_mut() {
            path.set_target(saved_path);
        }
    }

    fn has_spider_lay(&self, unit: UnitId) -> bool {
        self.u(unit).state(STATE_SPIDERLAY) && crate::monster::states::vanilla::granted_by(self.skill_rows(), SRV_DO_SPIDER_LAY, STATE_SPIDERLAY)
    }

    /// Apply walking trails before advancing movement.
    pub(crate) fn mon_walk_trails(&mut self, unit: UnitId) {
        const STATE_BLAZE: u32 = 13;
        const STATE_SPIDERLAY: u32 = 22;
        let Some(path) = self.u(unit).path.dynamic.as_ref() else { return };
        let moved = path.flags & PATH_FLAG_MOVED != 0;
        let (new_direction, at) = (path.new_direction, self.u(unit).pos);
        if self.has_blaze(unit) && moved {
            self.blaze_path(unit, at);
        }
        if self.has_spider_lay(unit) && moved {
            self.mon_spider_lay_trail(unit, new_direction, at);
        }
    }

    /// The spider's direction selects the offset for spawning one step away and aiming three steps
    /// away. Missile 143 uses the adjusted skill level. Flags 0x21 omit the velocity override.
    fn mon_spider_lay_trail(&mut self, unit: UnitId, new_direction: u8, at: (i32, i32)) {
        const DIR_LOOKUP: [u8; 8] = [0x0a, 0x08, 0x16, 0x14, 0x12, 0x10, 0x0e, 0x0c];
        const SKILL_SPIDER_LAY: i32 = 173;
        const MISSILE_SPIDERGOOLAY: i32 = 143;
        let slot = DIR_LOOKUP[direction_octant(new_direction)];
        let (ox, oy) = crate::monster::ai_act4::composite_dimensions(slot);
        let level = self.mon_skill_level(unit, SKILL_SPIDER_LAY, true);
        let origin = (at.0 + ox, at.1 + oy);
        let aim = (origin.0 + ox * 2, origin.1 + oy * 2);
        if self.missile_row(MISSILE_SPIDERGOOLAY as usize).is_none() {
            return;
        }
        let args = skill_sor::missile_args(MISSILE_SPIDERGOOLAY, SKILL_SPIDER_LAY, level, Some(origin), aim);
        self.creating_missile(unit, &args);
    }

    /// Aim at the target unit or path destination and carry the monster's hit rating.
    pub(crate) fn mon_creating_a_missile(&mut self, unit: UnitId, missile: i32, skill: i32, level: i32) -> Option<u32> {
        if missile < 0 || self.missile_row(missile as usize).is_none() {
            return None;
        }
        // The target can leave during the attack animation. Clear stale tracking
        // before resolving the shot so the path's saved aim remains available.
        let _ = self.get_target_ex(unit);
        let aim = self.mon_target_or_cursor(unit)?;
        let args = skill_sor::missile_args(missile, skill, level, None, aim);
        // Snapshot the full rating at release. Hirelings carry their level bonus outside the mode's combat list.
        let tohit = if self.u(unit).kind == UNIT_MONSTER { self.u(unit).stat(stat::TOHIT) } else { 0 };
        let guid = self.creating_missile(unit, &args)?;
        if tohit != 0 && let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.tohit = tohit;
        }
        Some(guid)
    }

    // ---- start and do functions ----

    /// Dispatch monster skill starts.
    pub(crate) fn mon_start(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        match row.srvstfunc {
            42 => self.fire_hit_start(unit, skill, level),
            43 => {
                super::super::ai_view::clear_unit_flags(self.st, unit, UNITFLAG_TARGET_BITS);
                // The hatch sequence releases the live footprint before its spawn frame.
                let st = &mut *self.st;
                if let Some(path) = st.units[unit as usize].path.dynamic.as_mut() {
                    path.set_corpse_collision_server(&mut st.map, true);
                }
                true
            }
            44 => self.maggot_up_start(unit),
            45 => self.maggot_down_start(unit),
            47 => self.jump_start(unit, skill, level),
            48 => self.swarm_move_start(unit),
            49 => self.nest_spawn_start(unit, skill),
            51 => {
                super::super::ai_view::clear_unit_flags(self.st, unit, UNITFLAG_TARGET_BITS);
                true
            }
            46 => {
                let Some(t) = self.u(unit).target else { return false };
                let p = self.u(t).pos;
                self.set_param(unit, skill, 0, p.0);
                self.set_param(unit, skill, 1, p.1);
                true
            }
            50 => {
                let Some(t) = self.u(unit).target else { return false };
                let mut damage = Damage::default();
                self.calculate_and_apply_damage(unit, t, &mut damage, 0x80);
                true
            }
            52 => {
                super::super::ai_view::set_unit_flag_bits(self.st, unit, UNITFLAG_TARGET_BITS);
                true
            }
            53 => self.mon_inferno_start(unit, skill, level, row.calc[1]),
            54 => self.diab_run_start(unit),
            55 => self.mosquito_start(unit, skill, level),
            59 => self.mon_inferno_start(unit, skill, level, row.calc[0]),
            60 => self.suck_blood_start(unit, skill, level),
            61 => self.self_resurrect_start(unit),
            62 => self.minion_spawner_start(unit, skill),
            63 => self.corpse_cycler_start(unit, skill, level),
            64 => self.u(unit).target.is_some(),
            _ => true,
        }
    }

    /// Start 61 resurrects the monster and clears its target flags.
    fn self_resurrect_start(&mut self, unit: UnitId) -> bool {
        if self.u(unit).kind != UNIT_MONSTER {
            return false;
        }
        self.resurrect_unit(unit);
        super::super::ai_view::clear_unit_flags(self.st, unit, UNITFLAG_TARGET_BITS);
        let st = &mut *self.st;
        if let Some(path) = st.units[unit as usize].path.dynamic.as_mut() {
            path.change_collision_type(&mut st.map, 0x100);
        }
        true
    }

    /// Require a room. Restore life, targetability, collision and AI. Suppress further rewards,
    /// decrement the regional kill count and restore the level quest link.
    pub(crate) fn resurrect_unit(&mut self, unit: UnitId) -> bool {
        if self.u(unit).room.is_none() {
            return false;
        }
        let max = self.u(unit).stat(stat::MAXHP);
        self.um(unit).set(stat::HITPOINTS, max);
        super::super::ai_view::set_unit_flag_bits(self.st, unit, UNITFLAG_TARGET_BITS);
        self.st.combat.summon.set_flag(unit, super::summon::uflag::NOXP, true);
        self.st.combat.summon.set_flag(unit, super::summon::uflag::NOTC, true);
        self.reschedule_think(unit);
        super::super::quest_hooks::uncount_kill(self.st, unit, crate::monster::ai::AiHost::alignment(self, unit));
        super::super::quest_hooks::attach_to_unit(self.st, unit);
        let st = &mut *self.st;
        if let Some(path) = st.units[unit as usize].path.dynamic.as_mut() {
            path.change_collision_type(&mut st.map, 0x100);
        }
        super::super::refresh_monster_collision(st, unit);
        true
    }

    /// Evaluate the channel duration once, including the mounted Imp's random roll.
    fn mon_inferno_start(&mut self, unit: UnitId, skill: i32, level: i32, calc: i32) -> bool {
        if !self.st.combat.current_skill.contains_key(&unit) {
            return false;
        }
        let duration = self.skill_calc_value(unit, calc, skill, level).max(1);
        let at = (self.now() as i32).wrapping_add(duration);
        self.st.combat.monskill.param1.insert((unit, skill), at);
        if !self.u(unit).state(skill_sor::STATE_INFERNO) {
            self.set_state(unit, skill_sor::STATE_INFERNO, true);
        }
        true
    }

    /// Dispatch monster skill effects.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn mon_do(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let func = self.skill_row(skill).srvdofunc;
        self.mon_do_func(unit, skill, level, func)
    }

    /// Dispatch a specific monster effect function (used by `dispatch_srvdofunc` and charge releases).
    pub(super) fn mon_do_func(&mut self, unit: UnitId, skill: i32, level: i32, func: i32) -> bool {
        let row = self.skill_row(skill);
        match func {
            83 => self.mon_melee_attack(unit, skill, level),
            84 => self.spawn_minions_and_suicide(unit, skill, level),
            85 => self.fire_upgraded_missile(unit, skill, level),
            86 => self.mon_self_heal(unit, skill, level),
            87 => self.spawn_behind_target(unit, skill, level),
            88 => self.fire_missile_from_body_part(unit, skill, level),
            89 => self.charge_leap_attack(unit),
            90 => self.set_anim_frame_from_calc(unit, skill, level),
            91 => self.spawn_minion_at_coords(unit, skill),
            92 => self.melee_hit_then_missile(unit, skill, level),
            93 => self.fire_leading_missile(unit, skill, level),
            94 => {
                // Submerge holds the sequence when the displayed animation reaches frame zero.
                let anim = &mut self.um(unit).anim;
                anim.action_frame = 0;
                if anim.gfx_frame >> 8 <= 0 && let Some(seq) = anim.seq.as_mut() {
                    seq.speed = 0;
                }
                true
            }
            95 | 152 => self.mon_inferno(unit, skill, level),
            96 => self.mon_heal_target(unit, skill, level),
            97 => self.resurrect_dead_monster(unit, skill),
            98 => self.teleport_to_stored_position(unit),
            99 => self.fire_missile_ring_8dir(unit, skill, level),
            100 => self.freezing_melee_attack(unit, skill, level),
            101 => self.fire_directional_missile(unit, skill, level),
            102 => self.fire_random_multi_missile(unit, skill, level),
            103 => self.charge_and_melee_strike(unit, skill, level),
            104 => self.spawn_predefined_at_target(unit, skill, level),
            105 => self.fire_parallel_missile_volley(unit, skill, level),
            106 => self.fire_missile_ring_on_target(unit, skill, level),
            107 => self.leech_melee_multi_hit(unit, skill, level),
            108 => self.devour_minion_for_hp(unit, skill, level),
            109 => self.mon_frenzy_attack(unit, skill, level),
            110 => self.fire_arrow_mod_missile(unit, skill, level),
            111 => self.apply_fetish_aura(unit, skill, level),
            112 => self.mon_random_curse(unit, level),
            125 => self.catapult_fire_bomb(unit, skill, level),
            126 => self.imp_inferno(unit, skill, level),
            127 => self.suck_blood_heal_owner(unit, skill, level),
            128 => self.monster_create_minion(unit, skill, level),
            129 => self.attach_or_detach_from_host(unit, skill, level),
            130 => self.mon_spawn_sub_missiles(unit, skill, level),
            131 => self.conditional_transform_or_buff(unit, skill, level),
            132 => self.fire_upgraded_missile(unit, skill, level),
            133 => self.set_death_spawn_state(unit, skill, level),
            134 => self.area_explosion_attack(unit, skill, level),
            135 => self.spawn_minion_from_params(unit, skill),
            136 => self.fire_speed_scaled_missile(unit, skill, level),
            137 => self.corpse_consumption_aura(unit, skill, level),
            138 => self.fire_perpendicular_missile_line(unit, skill, level),
            139 => self.fire_orthogonal_missile(unit, skill, level),
            140 => self.baal_tentacle(unit),
            141 => self.baal_corpse_explosion_wave(unit, skill, level),
            147 => self.return_to_owner(unit),
            148 => self.fire_missile_body_part(unit, skill, level, 10),
            149 => self.fire_missile_body_part(unit, skill, level, 11),
            169 if row.native && self.st.rules.native_d2r => self.ancients_heal(unit, skill, level, &row),
            171 if row.native && self.st.rules.native_d2r => self.charged_bolt_disk(unit, skill, level, &row),
            _ => {
                self.unported(unit, "unsupported monster skill action");
                false
            }
        }
    }

    /// Choose magic arrow (27), then exploding arrow (41), then ordinary arrow (0) according to item
    /// modifiers.
    pub(crate) fn mon_arrow_modifier_missile(&self, unit: UnitId, base_level: i32) -> (i32, i32) {
        let u = self.u(unit);
        let magic = u.stat(cstat::ITEM_MAGICARROW);
        if magic > 0 {
            return (missile::MAGIC_ARROW as i32, magic);
        }
        let explosive = u.stat(cstat::ITEM_EXPLOSIVEARROW);
        if explosive > 0 {
            return (missile::EXPLOSIVE_ARROW as i32, explosive);
        }
        (missile::ARROW as i32, base_level)
    }

    /// Effect 83 performs a melee attack.
    fn mon_melee_attack(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let Some(target) = self.get_target_ex(unit) else { return false };
        self.process_combat_queue_entry(unit, target);
        self.um(unit).combat_queue.retain(|e| e.target != target);
        self.mon_start(unit, skill, level)
    }

    /// Effect 84 hatches at the egg's position. Only the first attempt uses its spawn mode.
    fn spawn_minions_and_suicide(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let SummonSpawn { class, mode: anim_mode, .. } = self.mon_summon_spawn(unit, true, skill, level);
        if class < 0 || !self.st.combat.current_skill.contains_key(&unit) {
            return false;
        }
        if let Some(seq) = self.um(unit).anim.seq.as_mut() {
            seq.speed = 0;
        }
        let max_spawn = self.skill_calc_value(unit, self.skill_row(skill).calc[0], skill, level);
        if max_spawn > 0 {
            let mut spawned = 0;
            if let Some(m) = self.spawn_monster_at_unit(unit, class, anim_mode as u32, -1, 0) {
                self.st.combat.summon.set_flag(m, super::summon::uflag::NOXP, true);
                spawned = 1;
            }
            let mut radius = 1;
            for _ in 0..(2 * max_spawn) {
                if spawned >= max_spawn || radius >= 5 {
                    break;
                }
                if let Some(m) = self.spawn_monster_at_unit(unit, class, mode::SKILL1, radius, 0) {
                    self.st.combat.summon.set_flag(m, super::summon::uflag::NOXP, true);
                    spawned += 1;
                } else {
                    radius += 1;
                }
            }
        }
        self.kill_monster_by(unit, Some(unit), true);
        true
    }

    /// Effect 86 heals the caster.
    fn mon_self_heal(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        self.set_sk_srv_done(unit, true);
        let pct = self.skill_calc_value(unit, self.skill_row(skill).calc[0], skill, level);
        if pct > 0 {
            let hp = self.u(unit).stat(stat::HITPOINTS);
            let max_hp = self.u(unit).stat(stat::MAXHP);
            let new_hp = hp.wrapping_add(apply_percent(hp, pct, 100)).min(max_hp);
            self.um(unit).set(stat::HITPOINTS, new_hp);
        }
        true
    }

    /// Set a floor based on maximum life. Already healthier casters keep their life.
    fn ancients_heal(&mut self, unit: UnitId, skill: i32, level: i32, row: &SkillRow) -> bool {
        self.set_sk_srv_done(unit, true);
        let pct = self.skill_calc_value(unit, row.calc[0], skill, level);
        let max_hp = self.u(unit).stat(stat::MAXHP);
        let floor = (i64::from(max_hp) * i64::from(pct) / 100).clamp(1, i64::from(i32::MAX)) as i32;
        if self.u(unit).stat(stat::HITPOINTS) < floor {
            self.um(unit).set(stat::HITPOINTS, floor);
        }
        true
    }

    /// The disk uses the entire star table even for counts beyond the
    /// classic limit. Each wandering path starts with its target x as seed.
    fn charged_bolt_disk(&mut self, unit: UnitId, skill: i32, level: i32, row: &SkillRow) -> bool {
        let missile = self.charge_up_missile(unit, skill);
        if self.missile_row(missile as usize).is_none() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let count = self.skill_calc_value(unit, row.calc[0], skill, level);
        self.emit_missile_star(unit, count.max(0), missile, skill, level, self.u(unit).pos, true);
        true
    }

    /// Effect 87 lays an egg on the side of the caster opposite its current target.
    fn spawn_behind_target(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let SummonSpawn { class, mode, .. } = self.mon_summon_spawn(unit, true, skill, level);
        if class < 0 {
            return false;
        }
        // A player can leave during the sequence while its slot still holds the old position.
        let Some(target) = self.get_target_ex(unit) else { return false };
        let pos = self.u(unit).pos;
        let index = direction_octant(super::super::direction_to(pos, self.u(target).pos));
        let (dx, dy) = crate::monster::ai_act4::composite_dimensions(SPRAY_TABLE[index]);
        let at = (pos.0 + dx, pos.1 + dy);
        self.um(unit).anim.action_frame = 0;
        let Some(room) = self.u(unit).room else { return false };
        let Some(egg) = self.spawn_monster_at_room_pos(unit, room, at, class, mode as u32, -1, 0) else { return false };
        self.st.combat.summon.set_flag(egg, super::summon::uflag::NOXP, true);
        true
    }

    /// Effect 92 follows a melee strike with a missile.
    fn melee_hit_then_missile(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let Some(target) = self.get_target_ex(unit) else { return false };
        self.process_combat_queue_entry(unit, target);
        self.um(unit).combat_queue.retain(|e| e.target != target);
        let mut missile = self.skill_row(skill).srvmissile[1];
        if missile < 0 && self.u(unit).kind == UNIT_MONSTER {
            missile = self.mon_missile_for_anim_event(unit, true);
        }
        if missile < 0 || missile >= self.missile_count() {
            return false;
        }
        self.mon_creating_a_missile(unit, missile, skill, level).is_some()
    }

    /// Effect 93 leads the moving target.
    fn fire_leading_missile(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let missile = self.skill_row(skill).srvmissile[1];
        if missile < 0 || missile >= self.missile_count() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let Some(target) = self.u(unit).target else { return false };
        let (tx, ty) = self.u(target).pos;
        let (ux, uy) = self.u(unit).pos;
        let (mut lx, mut ly) = (tx, ty);
        if (tx - ux).abs() < (ty - uy).abs() {
            lx = ux;
            for _ in 0..4 {
                if lx > tx {
                    lx -= 1;
                } else if lx < tx {
                    lx += 1;
                }
            }
        } else {
            ly = uy;
            for _ in 0..4 {
                if ly > ty {
                    ly -= 1;
                } else if ly < ty {
                    ly += 1;
                }
            }
        }
        let (dx, dy) = (lx - ux, ly - uy);
        let origin = (ux + dx / 6 - 1, uy + dy / 6 - 1);
        let args = skill_sor::missile_args(missile, skill, level, Some(origin), (origin.0 + dx, origin.1 + dy));
        self.creating_missile(unit, &args);
        true
    }

    /// An ally can die and its corpse can be consumed before the healing frame.
    fn mon_heal_target(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let Some(target) = self.get_target_ex(unit) else { return false };
        self.set_sk_srv_done(unit, true);
        let row = self.skill_row(skill);
        let max_pct = self.skill_calc_value(unit, row.calc[1], skill, level).clamp(0, 100);
        let min_pct = self.skill_calc_value(unit, row.calc[0], skill, level).clamp(0, max_pct);
        let range = max_pct - min_pct;
        let pct = if range > 0 { self.um(unit).seed.draw_below(range) as i32 + min_pct } else { min_pct };
        let max_hp = self.u(target).stat(stat::MAXHP);
        let cur_hp = self.u(target).stat(stat::HITPOINTS);
        let new_hp = cur_hp.wrapping_add(apply_percent(max_hp, pct, 100)).clamp(1, max_hp.max(1));
        self.um(target).set(stat::HITPOINTS, new_hp);
        true
    }

    /// The AI checks corpse eligibility when choosing a target. At the action frame only
    /// hidden states, missing room membership and obstructions on the corpse's current
    /// footprint prevent resurrection.
    fn resurrect_dead_monster(&mut self, unit: UnitId, skill: i32) -> bool {
        let Some(target) = self.get_target_ex(unit) else { return false };
        self.set_sk_srv_done(unit, true);
        let corpse = self.u(target);
        if !corpse.dead() || self.any_state_flag(target, crate::monster::states::flag::HIDE) {
            return false;
        }
        let Some(path) = corpse.path.dynamic.as_ref() else { return false };
        let [x, y] = path.subtile().map(i32::from);
        if corpse.room.is_none() || path.room.is_none() || self.st.map.block_player_type(path.room, x, y, path.collision_pattern, 0x3C01) {
            return false;
        }
        let tracked = corpse.path_target_ref();
        let caster = self.um(unit);
        caster.target = Some(target);
        if let Some(path) = caster.path.dynamic.as_mut() {
            path.set_target(tracked);
        }
        self.resurrect_unit(target);

        // Mode initialization clears the old skill. Preserve only an existing, valid
        // resurrection skill through initialization, and through playback for Sequence.
        let class = &self.st.class_rules(target).class;
        let mode = class.resurrect_mode.map_or(mode::NEUTRAL, u32::from);
        let revive = i32::from(class.resurrect_skill);
        if revive > 0 && self.combat_rules().is_some_and(|r| (revive as usize) < r.skills.len()) && has_skill(self.st, target, revive) {
            self.st.combat.current_skill.insert(target, revive);
            self.st.combat.monskill.selected.insert(target);
        } else {
            self.st.combat.monskill.selected.remove(&target);
        }
        self.lifecycle_transition(target, crate::monster::ai::init_mode_change(mode), mode != MODE_SEQUENCE);
        // AI flag overrides are relative to the mode. Rebase the restored bits on the
        // living mode so the corpse's missing target flags don't become exclusions.
        super::super::ai_view::set_unit_flag_bits(self.st, target, UNITFLAG_TARGET_BITS);
        let ov = self.skill_row(skill).srvoverlay;
        if ov >= 0 {
            self.set_unit_overlay(target, ov);
        }
        true
    }

    /// Effect 98 teleports the caster to the stored path destination in a nearby room.
    fn teleport_to_stored_position(&mut self, unit: UnitId) -> bool {
        let [x, y] = self.u(unit).path.dynamic.as_ref().map_or([0, 0], |p| p.target).map(i32::from);
        let room = self.st.map.find_better_nearby_room(self.mon_room(unit), x, y).or_else(|| {
            let ai = self.u(unit).ai.as_ref()?;
            let (otype, oguid) = (ai.ai.owner_type, ai.ai.owner_guid);
            let owner = self.st.units.iter().find(|u| u.kind == otype && u.guid == oguid)?;
            owner.room.map(|r| r as usize)
        });
        self.mon_relocate(unit, room, x, y, false)
    }

    /// Effect 99 fires in eight directions.
    fn fire_missile_ring_8dir(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        const RING_X: [i32; 16] = [0, 1, 2, 2, 2, 2, 2, 1, 0, -1, -2, -2, -2, -2, -2, -1];
        const RING_Y: [i32; 16] = [2, 2, 2, 1, 0, -1, -2, -2, -2, -2, -2, -1, 0, 1, 2, 2];
        let row = self.skill_row(skill);
        let id = row.srvmissile[1];
        let Some(mrow) = usize::try_from(id).ok().and_then(|i| self.missile_row(i)) else { return false };
        self.set_sk_srv_done(unit, true);
        let origin = self.u(unit).pos;
        let sub_loop = self.skill_calc_value(unit, row.calc[0], skill, level);
        let count = self.skill_calc_value(unit, row.calc[1], skill, level).max(1);
        let mut args = skill_sor::missile_args(id, skill, level, Some(origin), origin);
        args.sub_loop = (sub_loop > 0).then_some(sub_loop);
        args.velocity = Some(mrow.param[0] << 6);
        for k in (0..16).step_by(2) {
            args.aim = (origin.0 + RING_X[k], origin.1 + RING_Y[k]);
            self.creating_missile(unit, &args);
        }
        if count > 1 {
            args.velocity = Some(mrow.param[1] << 6);
            let step = count as usize;
            for k in (1..16).step_by(step) {
                args.aim = (origin.0 + RING_X[k], origin.1 + RING_Y[k]);
                self.creating_missile(unit, &args);
            }
        }
        true
    }

    /// Effect 100 applies a freezing melee attack.
    fn freezing_melee_attack(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        self.set_sk_srv_done(unit, true);
        let Some(target) = self.get_target_ex(unit) else { return true };
        let row = self.skill_row(skill);
        let mut damage = Damage {
            result_flags: 1 | row.result_flags as u16,
            hit_flags: row.hit_flags,
            hit_class: if row.hit_class != 0 { row.hit_class } else { 0 },
            frz_len: self.skill_calc(unit, |c| c.elemental_length(skill, level)),
            ..Damage::default()
        };
        self.set_damage_on_event(unit, &mut damage, skill, level, &row);
        self.apply_damage_to_unit(unit, target, &mut damage, true);
        if self.u(target).stat(stat::HITPOINTS) == 0 {
            damage.result_flags |= 2;
        }
        self.get_hit_calculation(unit, target, &mut damage);
        if row.srvoverlay > 0 {
            self.set_unit_overlay(target, row.srvoverlay);
        }
        true
    }

    /// Effect 101 fires a directional missile.
    fn fire_directional_missile(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        let id = row.srvmissile[1];
        if id < 0 || id >= self.missile_count() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let origin = self.u(unit).pos;
        let sub_loop = self.skill_calc_value(unit, row.calc[0], skill, level);
        // Only a live target turns the caster. A lost target leaves the saved aim intact.
        let aim = if let Some(target) = self.get_target_ex(unit) {
            let pos = self.u(target).pos;
            if let Some(path) = self.um(unit).path.dynamic.as_mut() {
                let center = crate::path::center([pos.0 as u16, pos.1 as u16]);
                path.set_direction(crate::path::direction_from_precise(path.fixed, center) as u8);
            }
            pos
        } else {
            self.target_or_cursor(unit)
        };
        let mut args = skill_sor::missile_args(id, skill, level, Some(origin), aim);
        args.sub_loop = (sub_loop > 0).then_some(sub_loop);
        self.creating_missile(unit, &args);
        true
    }

    /// Effect 105 launches a parallel volley.
    fn fire_parallel_missile_volley(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        let id = row.srvmissile[1];
        if id < 0 || id >= self.missile_count() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let aim = self.target_or_cursor(unit);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let src = self.u(unit).pos;
        let (mut ox, mut oy) = (aim.0 - src.0, aim.1 - src.1);
        if ox == 0 && oy == 0 {
            return false;
        }
        let (sx, sy) = match (ox.signum(), oy.signum()) {
            (-1, -1) => (2, -2),
            (0, -1) => (2, 0),
            (1, -1) => (2, 2),
            (1, 0) => (0, 2),
            (1, 1) => (-2, 2),
            (0, 1) => (-2, 0),
            (-1, 1) => (-2, -2),
            (-1, 0) => (0, -2),
            _ => (0, 0),
        };
        let count = self.skill_calc_value(unit, row.calc[0], skill, level);
        ox -= (count / 2) * sx;
        oy -= (count / 2) * sy;
        for _ in 0..count {
            let origin = (src.0 + ox / 6, src.1 + ox / 6);
            let args = skill_sor::missile_args(id, skill, level, Some(origin), (origin.0 + ox, origin.1 + oy));
            self.creating_missile(unit, &args);
            ox += sx;
            oy += sy;
        }
        true
    }

    /// Effect 106 centers a missile ring on the target.
    fn fire_missile_ring_on_target(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let id = self.skill_row(skill).srvmissile[1];
        if id < 0 || id >= self.missile_count() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        if self.u(unit).target.is_none() {
            return false;
        }
        let origin = self.u(unit).pos;
        self.spawn_radial_pattern(unit, origin, id, skill, level, 0, 1, 0);
        true
    }

    /// Effect 109 performs a Frenzy attack.
    fn mon_frenzy_attack(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        if !self.st.combat.current_skill.contains_key(&unit) {
            return false;
        }
        let Some(target) = self.get_target_ex(unit) else { return false };
        self.um(unit).combat_queue.retain(|e| e.target != target);
        self.set_sk_srv_done(unit, true);
        let row = self.skill_row(skill);
        let tohit = self.skill_calc(unit, |c| c.calc_to_hit(skill, level));
        let expansion = i32::from(self.st.rules.expansion);
        let mut damage = Damage { result_flags: hit::calculate_hit_check(self, unit, target, tohit, 0, expansion), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            damage.result_flags |= row.result_flags as u16;
            damage.hit_flags |= row.hit_flags;
            if row.hit_class != 0 {
                damage.hit_class = row.hit_class;
            }
            damage.en_dmg_pct = self.skill_calc_value(unit, row.calc[1], skill, level);
            self.set_damage_on_event(unit, &mut damage, skill, level, &row);
        }
        self.calculate_and_apply_damage(unit, target, &mut damage, 0x80);
        self.process_combat_queue_entry(unit, target);
        let hit = i32::from(damage.result_flags & 1 != 0);
        self.set_param(unit, skill, 0, hit);
        if hit != 0 {
            self.apply_frenzy_stack(unit, skill, level, &row);
        }
        true
    }

    /// Effect 110 fires an arrow with the equipped modifier.
    fn fire_arrow_mod_missile(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        // A saved path point cannot replace a target removed during the attack.
        if self.get_target_ex(unit).is_none() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let (mod_missile, mod_level) = self.mon_arrow_modifier_missile(unit, level);
        if mod_missile != missile::ARROW as i32 && mod_missile != missile::BOLT as i32 {
            return self.mon_creating_a_missile(unit, mod_missile, skill, mod_level).is_some();
        }
        let row = self.skill_row(skill);
        let id = row.srvmissile[1];
        if id < 0 || id >= self.missile_count() {
            return false;
        }
        if row.flags & 2 != 0 {
            self.create_missile_from_unit(unit, id as usize, skill, level, false).is_some()
        } else {
            self.mon_creating_a_missile(unit, id, skill, level).is_some()
        }
    }

    /// Effect 112 chooses a random Oblivion Knight curse.
    fn mon_random_curse(&mut self, unit: UnitId, level: i32) -> bool {
        const CURSES: [i32; 5] = [0x42, 0x48, 0x52, 0x57, 0x5B];
        let idx = (self.um(unit).seed.draw() % 5) as usize;
        let curse_skill = CURSES[idx];
        let row = self.skill_row(curse_skill);
        if row.auratargetstate < 0 {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let radius = self.skill_calc_value(unit, row.aurarangecalc, curse_skill, level);
        let duration = self.skill_calc_value(unit, row.auralencalc, curse_skill, level);
        let mut stats = [-1; 6];
        let mut values = [0; 6];
        let mut events = [0; 3];
        let mut funcs = [0; 3];
        let mut anim = false;
        match idx {
            0 => {
                stats[0] = 0x24;
                values[0] = -100;
            }
            1 => {
                stats[0] = 0x19;
                values[0] = -0x32;
            }
            2 => {
                events[0] = 5;
                funcs[0] = 4;
            }
            3 => {
                events[0] = 1;
                funcs[0] = 5;
                events[1] = 2;
                funcs[1] = 5;
            }
            4 => {
                anim = true;
                stats[0] = 0x43;
                values[0] = row.param[6];
                stats[1] = 0x19;
                values[1] = -0x32;
                stats[2] = 0x24;
                values[2] = -0x32;
                stats[3] = 0x44;
                values[3] = row.param[6];
            }
            _ => {}
        }
        let args = super::skill_nec::CurseArgs {
            caster: unit,
            skill: curse_skill,
            level,
            duration,
            register: false,
            anim,
            stats,
            values,
            state: row.auratargetstate as u32,
            events,
            funcs,
        };
        self.apply_area_effect_from(aura::AreaSource::TargetOrCursor(unit), radius, 3, false, |ctx, target| {
            ctx.apply_curse_to_unit(target, &args)
        });
        true
    }

    /// Vine Attack spreads wandering missiles from the target's position at release.
    fn mon_spawn_sub_missiles(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        let id = row.srvmissile[1];
        if id <= 0 || id >= self.missile_count() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let count = self.skill_calc_value(unit, row.calc[0], skill, level);
        if count <= 0 {
            return false;
        }
        if self.st.rules.native_d2r {
            let at = self.target_or_cursor(unit);
            let at = if at == (0, 0) { self.u(unit).pos } else { at };
            for _ in 0..count {
                let args = skill_sor::missile_args(id, skill, level, Some(at), at);
                self.creating_missile(unit, &args);
            }
            return true;
        }
        let at = self.get_target_ex(unit).map_or_else(|| self.saved_cast_point(unit), |target| self.u(target).pos);
        // A missing center suppresses the missiles but still completes the attack.
        if at.0 == 0 || at.1 == 0 {
            return true;
        }
        const OFFSETS: [(i32, i32); 4] = [(0, 1), (0, -1), (1, 0), (-1, 0)];
        for i in 0..count {
            let (dx, dy) = OFFSETS[i as usize & 3];
            let args = skill_sor::missile_args(id, skill, level, Some(at), (at.0 + dx, at.1 + dy));
            self.creating_missile_with(unit, &args, |ctx, guid| ctx.init_charged_bolt_path(guid, i));
        }
        true
    }

    /// The Defiler scans for a host, then rechecks it when the skill reaches its action frame.
    fn can_impregnate_target(&self, target: UnitId) -> bool {
        if self.u(target).kind != UNIT_MONSTER || super::summon::check_for_mode_zero_death(self.st, target) {
            return false;
        }
        // Exclude the entire Defiler and Pain Worm families. Neutral monsters may host a worm.
        !matches!(self.st.class_rules(target).class.base_id, 0x222 | 0x227)
            && !self.u(target).state(STATE_PREGNANT)
            && crate::monster::damage::DamageHost::alignment(self, target) != 1
    }

    /// Effect 133 marks the monster to spawn on death.
    fn set_death_spawn_state(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        self.set_sk_srv_done(unit, true);
        let Some(target) = self.u(unit).target else { return false };
        if !self.can_impregnate_target(target) {
            return false;
        }
        let args = crate::monster::hit::StateArgs {
            unit,
            target,
            skill: skill as u32,
            skill_level: level,
            duration_frames: 0,
            stat: u32::MAX,
            skill_calc: 0,
            state: STATE_PREGNANT,
        };
        // The cast succeeds even when the target's stat-list rules reject the state.
        self.set_state_with_expiry_list(args, Expire::DeathSpawn);
        true
    }

    /// The caster owns the list, but the host alone determines whether and where to spawn.
    pub(crate) fn on_death_spawn_expire(&mut self, host: UnitId, list: &StatList) {
        self.set_state(host, list.state, false);
        if !super::summon::check_for_mode_zero_death(self.st, host) {
            return;
        }
        let mut class = 0x227;
        let mut anim = mode::NEUTRAL;
        if let Some(row) = self.combat_rules().and_then(|r| r.skills.get(list.skill as usize)) {
            if (1..self.monstats_count()).contains(&row.summon) {
                class = row.summon;
            }
            if (0..16).contains(&row.summode) {
                anim = row.summode as u32;
            }
        }
        self.spawn_monster_base(host, class, anim, 1, 0);
    }

    /// Effect 136 places the missile at the target and scales its lifetime by caster distance.
    fn fire_speed_scaled_missile(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let id = self.skill_row(skill).srvmissile[1];
        if id <= 0 || id >= self.missile_count() {
            return false;
        }
        let aim = self.target_or_cursor(unit);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let Some(guid) = self.create_missile_at_target(unit, id, skill, level, aim) else { return false };
        let dist = skill_sor::distance_to_xy(self.u(unit).pos, aim).max(1);
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            let total = f.total;
            let frames = if dist >= 10 { dist * total / 0xC } else { dist * total / 0x18 + total / 2 };
            f.total = frames;
            f.remaining = frames;
        }
        true
    }

    /// The wolf may pursue any selectable corpse, but can eat only a soft
    /// monster still available when the bite lands.
    fn corpse_consumption_aura(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        const STATE_CORPSE_NODRAW: u32 = 104;
        const SOFT: u32 = 12;
        let row = self.skill_row(skill);
        if row.aurastate < 0 {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let native = self.st.rules.native_d2r;
        let target = if native { self.u(unit).target } else { self.get_target_ex(unit) };
        let Some(target) = target else { return false };
        if !self.is_selectable_corpse(target) || (!native && !self.st.class_rules(target).class.flag2(SOFT)) {
            return false;
        }
        self.set_state(target, STATE_CORPSE_NODRAW, true);
        let duration = self.skill_calc_value(unit, row.auralencalc, skill, level);
        if !self.st.rules.native_d2r {
            // Rage carries the damage bonus on the wolf for the life of the aura.
            let end = (self.now() as i32).wrapping_add(duration);
            let index = self.timed_state_list(unit, row.aurastate as u32, end, Expire::Default);
            self.set_aura_stats(unit, index, skill, level, &row);
            self.reconcile_state_vitals(unit);
            return true;
        }
        let args = crate::monster::hit::StateArgs {
            unit,
            target: unit,
            skill: skill as u32,
            skill_level: level,
            duration_frames: duration,
            stat: u32::MAX,
            skill_calc: 0,
            state: row.aurastate as u32,
        };
        HitHost::set_state_with_expiry(self, args);
        true
    }

    /// Effect 138 fires a line of missiles perpendicular to the aim.
    fn fire_perpendicular_missile_line(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        let id = row.srvmissile[1];
        if id <= 0 || id >= self.missile_count() {
            return false;
        }
        let aim = self.target_or_cursor(unit);
        if aim.0 == 0 || aim.1 == 0 {
            return true;
        }
        let pos = self.u(unit).pos;
        let (mut dx, mut dy) = (aim.0 - pos.0, aim.1 - pos.1);
        super::skill_cast::normalize_direction_min(&mut dx, &mut dy);
        super::skill_cast::normalize_direction_perp(&mut dx, &mut dy);
        let count = self.skill_calc_value(unit, row.calc[0], skill, level);
        let frames = self.skill_calc_value(unit, row.calc[1], skill, level);
        let mut cx = aim.0 - count * dx / 2;
        let mut cy = aim.1 - count * dy / 2;
        for _ in 0..count {
            let mut args = skill_sor::missile_args(id, skill, level, None, (cx, cy));
            args.frames = Some(frames);
            self.creating_missile(unit, &args);
            cx += dx;
            cy += dy;
        }
        if self.u(unit).state(skill_sor::STATE_INFERNO) {
            let u = self.um(unit);
            if let Some(seq) = u.anim.seq.as_mut() {
                seq.frame = (seq.frame & 0xFF) + (8 << 8);
            }
            u.anim.frame_count = 0x600;
        }
        true
    }

    /// Effect 139 fires at right angles to the aim.
    fn fire_orthogonal_missile(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let id = self.skill_row(skill).srvmissile[1];
        if id <= 0 || id >= self.missile_count() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let aim = self.target_or_cursor(unit);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let pos = self.u(unit).pos;
        let (dx, dy) = (aim.0 - pos.0, aim.1 - pos.1);
        let Some(guid) = self.mon_creating_a_missile(unit, id, skill, level) else { return false };
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.target_xy = (-dy, dx);
        }
        true
    }

    /// Effect 140 rolls a tentacle count from difficulty plus two and a random offset below three.
    /// Spawn near the target or caster, suppress rewards and delay AI by 15 frames.
    fn baal_tentacle(&mut self, unit: UnitId) -> bool {
        let roll = self.um(unit).seed.draw();
        let diff = i32::from(self.st.rules.difficulty);
        let count = diff + 2 + (roll % 3) as i32;
        let (class, _, _, anim_mode) = crate::monster::live::ai_view::spawn_parameters(self, unit, 0, diff);
        let center = self.u(unit).target.map_or(self.u(unit).pos, |t| self.u(t).pos);
        for _ in 0..count {
            let x = (self.um(unit).seed.draw() % 0x12) as i32 - 9 + center.0;
            let y = (self.um(unit).seed.draw() % 0x12) as i32 - 9 + center.1;
            let Some(own) = self.u(unit).room else { continue };
            let Some(room) = crate::monster::live::ai_view::better_room(self, unit, own, x, y) else { continue };
            if let Some(m) = self.spawn_monster_at_room_pos(unit, room, (x, y), class, anim_mode, -1, 0) {
                self.st.combat.summon.set_flag(m, super::summon::uflag::NOXP, true);
                self.st.combat.summon.set_flag(m, super::summon::uflag::NOTC, true);
                let next = self.now() + 0xF;
                self.remove_kind(m, super::summon::EVENT_AI_THINK);
                self.set_event_kind(m, super::summon::EVENT_AI_THINK, next, 0, 0);
                self.store_owner(m, Some(unit));
            }
        }
        true
    }

    /// Effect 141 triggers Baal's corpse explosion wave.
    fn baal_corpse_explosion_wave(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        const SKILL_BAAL_CORPSE_EXPLODE: i32 = 285;
        let Some(room) = self.u(unit).room else { return true };
        let at = self.u(unit).pos;
        let Some(room) = super::super::ai_view::better_room(self, unit, room, at.0, at.1) else { return true };
        let row = self.skill_row(skill);
        let dist = if level <= 0 { 0 } else { (level - 1) * row.param[5] + row.param[4] };
        let ce_row = self.skill_row(SKILL_BAAL_CORPSE_EXPLODE);
        let dist = if dist == 0 { super::missile_druid::skill_range(&ce_row, level) } else { dist };
        // Collect the dead before any explosion deals damage. Each room contributes
        // its most recently linked monsters first, including those that moved in.
        let mut corpses = super::super::ai_view::monster_candidates(self.st, room, at.0, at.1, dist);
        corpses.retain(|&id| {
            let corpse = self.u(id);
            corpse.mode == mode::DEAD
                && corpse.room.is_some_and(|room| !self.effect_room_in_town(room))
                && super::skill_nec::distance_squared(at, corpse.pos) <= dist.wrapping_mul(dist)
        });
        // Each visit retargets the cast before checking whether the corpse can
        // explode. The last target stays on the path through animation end.
        for corpse in corpses {
            let tracked = self.u(corpse).path_target_ref();
            let caster = self.um(unit);
            caster.target = Some(corpse);
            if let Some(path) = caster.path.dynamic.as_mut() {
                path.set_target(tracked);
            }
            self.corpse_explosion(unit, SKILL_BAAL_CORPSE_EXPLODE, level, &ce_row);
        }
        true
    }

    /// Effect 147 follows the stored host's path. A mode update here would replay the rider's
    /// current cast on every follow tick.
    pub(super) fn return_to_owner(&mut self, unit: UnitId) -> bool {
        let Some(owner) = self.stored_owner(unit) else { return true };
        let Some(host) = self.u(owner).path.dynamic.as_ref() else { return true };
        let (fixed, room) = (host.fixed, host.room);
        let rider = &mut self.st.units[unit as usize];
        let Some(path) = rider.path.dynamic.as_mut() else { return true };
        path.follow_unit_position(&self.st.map, fixed, room);
        let [x, y] = path.subtile();
        rider.pos = (i32::from(x), i32::from(y));
        let destination = path.room.map(|room| room as u32);
        if self.st.map_rooms && rider.room != destination {
            // A transfer replaces both room links, even if an earlier callback
            // already linked the rider for updates in the old room.
            rider.update_link = destination.map_or(0, |_| crate::unit_guids::next_room_link());
            self.st.link_marks.remove(&(unit as usize));
            if self.st.teleported.contains(&unit) {
                // A pending warp still reconciles visibility during its flush.
                self.sync_monster_room(unit);
            } else {
                rider.room = destination;
                rider.room_link = rider.update_link;
                rider.followed_across_rooms = true;
            }
        }
        true
    }

    fn missile_count(&self) -> i32 {
        self.combat_rules().map_or(0, |r| r.missiles.len() as i32)
    }

    /// Effect 134 requires a valid secondary missile. Apply the skill's hit flags, hit class and
    /// rolled damage in the aura radius around the caster.
    fn area_explosion_attack(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        if row.srvmissile[1] <= 0 || row.srvmissile[1] >= self.missile_count() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let mut damage = Damage::default();
        damage.hit_flags |= 1 | row.hit_flags;
        damage.result_flags |= row.result_flags as u16;
        if row.hit_class != 0 {
            damage.hit_class = row.hit_class;
        }
        self.add_random_skill_damage(unit, &mut damage, skill, level);
        self.set_damage_on_event(unit, &mut damage, skill, level, &row);
        let radius = self.skill_calc_value(unit, row.aurarangecalc, skill, level);
        let at = self.u(unit).pos;
        self.apply_area_damage(unit, at, radius, &damage);
        true
    }

    /// Effect 85 adjusts the secondary missile by class chain position before firing.
    fn fire_upgraded_missile(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let base = self.skill_row(skill).srvmissile[1];
        if base < 0 || base >= self.missile_count() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let class = self.u(unit).class_id;
        let chain = self.combat_rules().and_then(|r| r.monskill.chain.get(class as usize).copied()).unwrap_or(0);
        let missile = base + i32::from(chain);
        if missile >= self.missile_count() {
            return false;
        }
        self.mon_creating_a_missile(unit, missile, skill, level);
        true
    }

    /// do 148 / 149: `srvmissile[1]` plus the monster's component 10 / 11 at the target.
    fn fire_missile_body_part(&mut self, unit: UnitId, skill: i32, level: i32, component: usize) -> bool {
        // These shots require the targeted unit at release, even with a saved aim point.
        if self.get_target_ex(unit).is_none() {
            return false;
        }
        let row = self.skill_row(skill);
        let base = row.srvmissile[1];
        if base < 0 || base >= self.missile_count() {
            return false;
        }
        let part = if self.u(unit).kind == UNIT_MONSTER { i32::from(self.u(unit).components[component]) } else { 0 };
        let missile = base + part;
        if missile >= self.missile_count() || self.missile_row(missile as usize).is_none() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        if row.flags & 2 != 0 {
            self.create_missile_from_unit(unit, missile as usize, skill, level, false);
        } else {
            self.mon_creating_a_missile(unit, missile, skill, level);
        }
        true
    }

    /// Schedule animation end after the configured Inferno duration, defaulting to 11 frames.
    fn mon_trigger_mode_change(&mut self, unit: UnitId) {
        let delay = if self.u(unit).kind == UNIT_MONSTER { u32::from(self.st.class_rules(unit).class.inferno_len) } else { 0xB };
        self.remove_kind(unit, EVENT_MODE_CHANGE);
        let at = self.now() + delay;
        self.set_event_kind(unit, EVENT_END_ANIM, at, 0, 0);
    }

    /// Effects 95 and 152 launch a targeted missile from the caster with level-scaled speed.
    fn mon_inferno(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        if !self.st.combat.current_skill.contains_key(&unit) {
            return false;
        }
        let row = self.skill_row(skill);
        let missile = row.srvmissile[1];
        if missile < 0 || missile >= self.missile_count() {
            return false;
        }
        let Some(mrow) = self.missile_row(missile as usize) else { return false };
        let velocity = (mrow.vel_lev as u32).wrapping_mul(level as u32) as i32 / 8 + mrow.vel;
        // A channel can outlast its target. Recheck each shot before falling back to the saved point.
        let aim = self.get_target_ex(unit).map_or_else(|| self.saved_cast_point(unit), |target| self.u(target).pos);
        if aim.0 == 0 || aim.1 == 0 {
            self.mon_trigger_mode_change(unit);
            return false;
        }
        let origin = self.u(unit).pos;
        let mut args = skill_sor::missile_args(missile, skill, level, Some(origin), aim);
        args.velocity = Some(velocity << 8);
        let Some(guid) = self.creating_missile(unit, &args) else {
            self.mon_trigger_mode_change(unit);
            return false;
        };
        // Missile animation speed has no server consumer, so only the lifetime affects simulation.
        let life = self.skill_calc_value(unit, row.calc[0], skill, level);
        let life = if life <= 0 { mrow.param[1] - 1 + level } else { life }.clamp(1, 0xFF);
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.total = life;
            f.remaining = life;
        }
        self.set_inferno_frame(unit, &row);
        let next = self.st.combat.monskill.param1.get(&(unit, skill)).copied().unwrap_or(0);
        if (self.now() as i32) < next && self.u(unit).state(skill_sor::STATE_INFERNO) {
            let delay = self.skill_calc_value(unit, row.calc[2], skill, level).max(1);
            self.remove_kind(unit, EVENT_END_ANIM);
            self.remove_kind(unit, EVENT_MODE_CHANGE);
            let at = self.now() + delay as u32;
            self.set_event_kind(unit, EVENT_MODE_CHANGE, at, 0, 0);
            return true;
        }
        self.mon_trigger_mode_change(unit);
        true
    }

    /// Effect 126 keeps firing along the last aim point if the Imp loses its target.
    fn imp_inferno(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        let missile = row.srvmissile[1];
        if missile <= 0 || !self.st.combat.current_skill.contains_key(&unit) {
            return false;
        }
        let Some(mrow) = self.missile_row(missile as usize) else { return false };
        if let Some(target) = self.u(unit).target {
            let (x, y) = self.u(target).pos;
            let tracked = self.u(target).path_target_ref();
            if let Some(path) = self.um(unit).path.dynamic.as_mut() {
                path.set_sp1(x as u16, y as u16);
                path.set_target(tracked);
            }
        }
        let [x, y] = self.u(unit).path.dynamic.as_ref().map_or([0, 0], |path| path.target).map(i32::from);
        let mut args = skill_sor::missile_args(missile, skill, level, Some(self.u(unit).pos), (x, y));
        let velocity = mrow.vel + mrow.vel_lev.wrapping_mul(level) / 8;
        args.velocity = Some(velocity << 8);
        if let Some(guid) = self.creating_missile(unit, &args) {
            let frames = self.skill_calc_value(unit, row.calc[1], skill, level) + mrow.param[1];
            if let Some(flight) = self.st.combat.flights.get_mut(&guid) {
                flight.total = frames;
                flight.remaining = frames;
            }
        }

        // A failed launch still advances the channel. The last tick hands control back to the AI.
        self.set_inferno_frame(unit, &row);
        let end = self.st.combat.monskill.param1.get(&(unit, skill)).copied().unwrap_or(0);
        let now = self.now();
        if now < end as u32 && self.u(unit).state(skill_sor::STATE_INFERNO) {
            self.remove_kind(unit, EVENT_END_ANIM);
            self.set_event_kind(unit, EVENT_MODE_CHANGE, now + 3, 0, 0);
        } else {
            self.remove_kind(unit, EVENT_MODE_CHANGE);
            self.set_event_kind(unit, EVENT_AI_THINK, now + 13, 0, 0);
        }
        true
    }

    /// Rewind a sequence to one frame before the Inferno frame and set its length one frame beyond.
    /// Other modes update the graphics frame directly.
    fn set_inferno_frame(&mut self, unit: UnitId, row: &SkillRow) {
        if self.u(unit).kind != UNIT_MONSTER {
            let u = self.um(unit);
            if let Some(seq) = u.anim.seq.as_mut() {
                seq.frame = (seq.frame & 0xFF) + (8 << 8);
            }
            u.anim.frame_count = 0x500;
            return;
        }
        let anim = i32::from(self.st.class_rules(unit).class.inferno_anim);
        let u = self.um(unit);
        if row.monanim == MODE_SEQUENCE as i32 {
            if let Some(seq) = u.anim.seq.as_mut() {
                seq.frame = (seq.frame & 0xFF) + ((anim - 1) << 8);
            }
            u.anim.frame_count = (anim + 1) * 0x100;
            return;
        }
        u.anim.gfx_frame = anim << 8;
    }

    /// Effect 102 fires the calculated number of missiles at the target, randomizing each path
    /// separately.
    fn fire_random_multi_missile(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        let missile = row.srvmissile[1];
        if missile < 0 || missile >= self.missile_count() {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let count = self.skill_calc_value(unit, row.calc[0], skill, level);
        let origin = self.u(unit).pos;
        let aim = self.target_or_cursor(unit);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        for index in 0..count {
            let args = skill_sor::missile_args(missile, skill, level, Some(origin), aim);
            self.creating_missile_with(unit, &args, |ctx, guid| ctx.randomize_missile_path(guid, index));
        }
        true
    }

    /// Cap flight at 0x4D frames. Seed by target x plus index and choose random path type 10 on
    /// rolls of 20 or higher.
    fn randomize_missile_path(&mut self, guid: u32, index: i32) {
        let Some(f) = self.st.combat.flights.get_mut(&guid) else { return };
        missile_fns::cap_path_frames(f);
        let (seed, random) = random_path_roll(i32::from(f.sp1.0 as u16), index);
        f.seed = seed;
        if !random {
            return;
        }
        let points = missile_fns::randomized_path(cell(f.fixed), f.sp1, f.total as u8, &mut f.seed);
        f.path = Some((points, 0));
    }

    /// Effect 125 places a charge-up missile at the target and stores the perpendicular vector
    /// `(-dy, dx)`.
    fn catapult_fire_bomb(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let missile = self.ass_charge_up_missile(unit, skill);
        if missile < 0 || missile >= self.missile_count() {
            return false;
        }
        let aim = self.target_or_cursor(unit);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        self.set_sk_srv_done(unit, true);
        let origin = self.u(unit).pos;
        let args = skill_sor::missile_args(missile, skill, level, Some(origin), aim);
        if let Some(guid) = self.creating_missile(unit, &args)
            && let Some(f) = self.st.combat.flights.get_mut(&guid)
        {
            let (dx, dy) = (aim.0 - origin.0, aim.1 - origin.1);
            f.target_xy = (-dy, dx);
        }
        true
    }

    // ---- the AI boundary ----

    /// Use the skill's range unless it accepts both. Then choose ranged for a drawn missile weapon
    /// and melee otherwise, subject to the player state override.
    pub(crate) fn skill_weapon_class(&self, unit: UnitId, skill: i32) -> i32 {
        let range = self.skill_row(skill).range;
        if range != 3 {
            return range;
        }
        let missile = if self.u(unit).kind == UNIT_MONSTER {
            matches!(&self.st.class_rules(unit).class.base_weapon, b"bow" | b"xbw")
        } else {
            self.st.combat.arms.get(&unit).is_some_and(|a| matches!(a.weapon_anim_class, 1 | 7))
                && !self.any_state_flag(unit, shapeshift::STATE_FLAG_MELEEONLY)
        };
        if missile { 2 } else { 1 }
    }

    /// Return class skills in skill table order.
    fn class_skills(&self, class: i32) -> Vec<i32> {
        self.combat_rules().map_or(Vec::new(), |r| (0..r.skills.len() as i32).filter(|&s| r.skills[s as usize].charclass == class).collect())
    }

    /// The skill calls of the AI boundary. `units` holds the live index of each argument read as
    /// an AI unit id. `None` leaves the call to the default.
    pub(crate) fn mon_skill_call(&mut self, b: B, args: &[i32], units: &[Option<UnitId>]) -> Option<i32> {
        let arg = |i: usize| args.get(i).copied().unwrap_or(0);
        let unit = |i: usize| units.get(i).copied().flatten();
        let h = |i: usize| decode(arg(i)).filter(|&(u, _)| (u as usize) < self.st.units.len());
        Some(match b {
            // Count roster entries across all types, including pets without a live area unit.
            B::PetsGetTotalPetCount => unit(0)
                .filter(|&owner| self.u(owner).kind == UNIT_PLAYER)
                .and_then(|owner| self.st.combat.summon.pets.get(&owner))
                .map_or(0, |lists| lists.iter().take(self.pet_type_count() as usize).map(|list| list.pets.len() as i32).sum()),
            B::SkillsCreateMissileAtTarget => {
                let Some(owner) = unit(0) else { return Some(0) };
                let mut at = (arg(4), arg(5));
                if at == (0, 0) {
                    at = self.target_or_cursor(owner);
                    if at == (0, 0) {
                        return Some(0);
                    }
                }
                let guid = self.create_missile_at_target(owner, arg(3), arg(1), arg(2), at);
                self.st.combat.monskill.created_missile = guid;
                guid.map_or(0, |_| AI_CREATED_MISSILE)
            }
            // Damage is evaluated with the summoner's equipment before the missile follows the blade.
            B::StoreOwner if arg(0) == AI_CREATED_MISSILE => {
                if let (Some(guid), Some(blade)) = (self.st.combat.monskill.created_missile.take(), unit(1))
                    && let Some(flight) = self.st.combat.flights.get_mut(&guid)
                {
                    flight.owner = blade;
                }
                0
            }
            // An orphaned blade has no player attack rating to inherit.
            B::GetAttackRate => unit(0).filter(|&u| self.u(u).kind == UNIT_PLAYER).map_or(0, |u| HitHost::attack_rate(self, u)),
            B::PlayerGetActiveWeaponForSkill => unit(0).and_then(|u| self.active_weapon_guid(u)).map_or(0, |guid| guid as i32),
            // The blade requests the current skill's to-hit bonus (kind zero).
            B::SkillsGetItemBonusDamage => unit(0).map_or(0, |owner| {
                crate::monster::damage::DamageHost::item_bonus_damage(self, owner, arg(1) as u32, arg(3)).max(0)
            }),
            B::MonsterSkillCanImpregnateTarget => i32::from(unit(1).is_some_and(|target| self.can_impregnate_target(target))),
            B::GetSkillByIdAndOwner | B::SkillsGetSkillByEnum => match unit(0) {
                Some(u) if has_skill(self.st, u, arg(1)) => handle(u, arg(1)),
                _ => 0,
            },
            B::GetSkillLevel => match (unit(0), h(1)) {
                (Some(u), Some((_, skill))) => self.mon_skill_level(u, skill, arg(2) != 0),
                _ => 0,
            },
            // Check melee reach for the Shadow Master's candidate skills and basic attacks.
            B::IsInMeleeRange => match (unit(0), unit(1)) {
                (Some(a), Some(t)) => i32::from(HitHost::in_melee_range(self, a, t, arg(2))),
                _ => 0,
            },
            // Check the line for blocking collision before accepting a skill location such as a leap
            // destination.
            B::MonstersGetGfxOffsetTable2 => direction_octant(arg(0) as u8) as i32,
            B::SkillsHasLineOfSight => {
                let map = &self.st.map;
                let mut end = (arg(2), arg(3));
                i32::from(!crate::path::test_line(map, map.room_at(arg(0), arg(1)), (arg(0), arg(1)), &mut end, arg(5) as u32))
            }
            B::GetSkillId => h(0).map_or(-1, |(_, s)| s),
            // Both Baal and his clone have Baal as their AI owner. Only the clone joins the list.
            B::AssignMinionOwner => {
                if let Some(u) = unit(0) {
                    self.assign_minion_owner_by_guid(u, arg(1) as u32, arg(2) as u32, arg(3) != 0, arg(4) != 0);
                }
                0
            }
            B::AddMinionToList => {
                if let Some(u) = unit(0) {
                    self.add_minion_to_list(u, unit(1));
                }
                0
            }
            // Set or clear the owner link during AI decisions. Baal and his clone own each other.
            B::StoreOwner => {
                if let Some(u) = unit(0) {
                    self.store_owner(u, unit(1));
                }
                0
            }
            B::SkillGetMode => h(0).map_or(0, |(u, s)| self.st.combat.monskill.modes.get(&(u, s)).copied().unwrap_or_else(|| self.skill_row(s).anim as u32) as i32),
            B::SetCurrentSkill => {
                if let Some(u) = unit(0) {
                    match h(1) {
                        Some((_, s)) => {
                            self.st.combat.current_skill.insert(u, s);
                            self.st.combat.monskill.selected.insert(u);
                        }
                        None => {
                            self.st.combat.current_skill.remove(&u);
                        }
                    }
                }
                0
            }
            B::D2GetSkillCalc => match unit(0) {
                Some(u) => self.skill_calc_value(u, arg(1), arg(2), arg(3)),
                None => 0,
            },
            B::AddSkill | B::SetSkill => {
                if let Some(u) = unit(0)
                    && self.u(u).kind == UNIT_MONSTER
                {
                    let (skill, level) = (arg(1), arg(2));
                    if level == 0 && arg(3) != 0 {
                        if let Some(l) = self.st.combat.monskill.order.get_mut(&u) {
                            l.retain(|&s| s != skill);
                        }
                        if let Some(m) = self.st.combat.skill_levels.get_mut(&u) {
                            m.remove(&skill);
                        }
                    } else {
                        add_skill(self.st, u, skill, level);
                    }
                }
                0
            }
            B::GetLeftSkill | B::GetRightSkill => match unit(0) {
                Some(u) => {
                    let map = if matches!(b, B::GetLeftSkill) { &self.st.combat.left_skill } else { &self.st.combat.right_skill };
                    match map.get(&u).copied() {
                        Some(s) => handle(u, s),
                        None if self.u(u).kind == UNIT_PLAYER => handle(u, skill::ATTACK),
                        None => 0,
                    }
                }
                None => 0,
            },
            B::SelectSkillLeft | B::SelectSkillRight => {
                if let Some(u) = unit(0)
                    && has_skill(self.st, u, arg(1))
                {
                    let map = if matches!(b, B::SelectSkillLeft) { &mut self.st.combat.left_skill } else { &mut self.st.combat.right_skill };
                    map.insert(u, arg(1));
                }
                0
            }
            B::ServerSelectSkill => {
                if let Some(u) = unit(0)
                    && has_skill(self.st, u, arg(2))
                {
                    let previous = self.st.combat.right_skill.insert(u, arg(2));
                    self.select_right_aura(u, previous, arg(2));
                }
                0
            }
            B::SkillSetParam1 => {
                if let Some((u, s)) = h(0) {
                    self.st.combat.monskill.param1.insert((u, s), arg(1));
                }
                0
            }
            B::SkillsGetSkillWeaponClass => match (unit(0), h(1)) {
                (Some(u), Some((_, s))) => self.skill_weapon_class(u, s),
                _ => 0,
            },
            // Return the player's character class or the monster's class row.
            B::GetClassId => match unit(0) {
                Some(u) if self.u(u).kind == UNIT_PLAYER => self.u(u).class,
                Some(u) => self.u(u).class_id,
                None => 0,
            },
            B::AmountOfSkillsByClassId => self.class_skills(arg(0)).len() as i32,
            B::SkillsGetClassSkillByIndex => self.class_skills(arg(0)).get(arg(1) as usize).copied().unwrap_or(-1),
            B::SkillsGetCharClassFromSkillId => {
                if self.combat_rules().is_some_and(|r| arg(0) >= 0 && (arg(0) as usize) < r.skills.len()) {
                    self.skill_row(arg(0)).charclass
                } else {
                    -1
                }
            }
            B::GetFirstSkill => match unit(0) {
                Some(u) => self.st.combat.monskill.order.get(&u).and_then(|l| l.first()).map_or(0, |&s| handle(u, s)),
                None => 0,
            },
            B::GetNext => match h(0) {
                Some((u, s)) => {
                    let list = self.st.combat.monskill.order.get(&u);
                    list.and_then(|l| l.iter().position(|&x| x == s).and_then(|i| l.get(i + 1))).map_or(0, |&n| handle(u, n))
                }
                None => 0,
            },
            B::UnitGetUnitState => match unit(0) {
                Some(u) => i32::from(arg(1) >= 0 && self.u(u).state(arg(1) as u32)),
                None => 0,
            },
            B::SetState => {
                if let Some(u) = unit(0)
                    && arg(1) >= 0
                {
                    self.set_state(u, arg(1) as u32, arg(2) != 0);
                }
                0
            }
            _ => return None,
        })
    }
}

impl Ctx<'_> {
    /// Refresh passive skills before recalculating player pet limits.
    pub(crate) fn update_passives_and_pets(&mut self, unit: UnitId) {
        self.reconcile_state_vitals(unit);
        let unported = super::skill_cast::update_all_passive_skills(self.st, unit);
        self.reconcile_state_vitals(unit);
        for what in unported {
            self.unported(unit, what);
        }
        if self.u(unit).kind == UNIT_PLAYER {
            self.recalc_pet_limits(unit);
        }
    }

    /// Grant the rolled aura and select it in the right hand to activate it.
    pub(crate) fn mon_aura_enchanted(&mut self, unit: UnitId, boss_no: i16) {
        if self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        let level = self.u(unit).stat(stat::LEVEL);
        let name_seed = self.st.combat.monskill.name_seed.get(&unit).copied().unwrap_or(0);
        let class_id = self.u(unit).class_id;
        let (skill, skill_level) = aura_enchanted_pick(level, name_seed, boss_no, class_id);
        add_skill(self.st, unit, skill, skill_level);
        let previous = self.st.combat.right_skill.insert(unit, skill);
        self.select_right_aura(unit, previous, skill);
    }
}

impl Ctx<'_> {
    pub(crate) fn mon_player_form(&self, unit: UnitId) -> Option<i32> {
        (self.u(unit).kind == UNIT_MONSTER).then(|| self.transform_player_class(unit))?
    }

    /// Use the first active transform state in table order that selects a monster or player form.
    /// Graphics type 2 selects a player class.
    pub(crate) fn transform_player_class(&self, unit: UnitId) -> Option<i32> {
        let u = self.u(unit);
        let rules = &self.combat_rules()?.monskill;
        let &(_, gfxtype, class) = rules
            .transforms
            .iter()
            .find(|(state, gfxtype, _)| u.state(*state) && matches!(gfxtype, 1 | 2))?;
        (gfxtype == 2).then_some(class)
    }

    /// Map monster modes to player modes. Assassin forms use Kick for Attack1.
    fn mon_form_player_mode(class: i32, monster_mode: u32) -> usize {
        if class == 6 && monster_mode == 4 {
            return 0xC;
        }
        PLAYER_MODE_OF_MONSTER_MODE.get(monster_mode as usize).copied().unwrap_or(1)
    }

    /// The monster's equipped items at grid 4 and 5 that are neither broken nor disabled.
    fn mon_arm_items(&self, unit: UnitId) -> [Option<crate::item::generate::Item>; 2] {
        let items = self.st.combat.summon.equipment.get(&unit);
        let at = |loc: u8| {
            items
                .and_then(|l| l.iter().find(|i| i.body_loc == loc && i.mode == crate::item::generate::mode::EQUIPMENT))
                .filter(|i| crate::item::stats::usable(i))
                .cloned()
        };
        [at(4), at(5)]
    }

    /// Death modes use unarmed animations. Throw allows only one-handed swing or thrust classes.
    /// Return the weapon class index and selected item's animation class.
    fn mon_form_weapon_class(&self, unit: UnitId, class: i32, pmode: usize) -> (usize, usize) {
        let index = |code: &str| super::WEAPON_CLASSES.iter().position(|c| *c == code).unwrap_or(0);
        if pmode == 0 || pmode == 0x11 {
            return (0, 0);
        }
        let Some(tables) = self.st.loot.as_ref().map(|l| std::sync::Arc::clone(&l.data)) else { return (0, 0) };
        let tables = &tables.tables;
        let component = |i: &crate::item::generate::Item| tables.item(i.class_id).map_or(0, |r| r.component());
        let [right, left] = self.mon_arm_items(unit);
        // Prefer grid 4 with component 5 or 6, otherwise grid 5.
        let picked = match &right {
            Some(r) if matches!(component(r), 5 | 6) => Some(r.clone()),
            _ => left.clone(),
        };
        let Some(picked) = picked.filter(|p| matches!(component(p), 5 | 6)) else { return (0, 0) };
        let other = if right.as_ref().is_some_and(|r| r.guid == picked.guid) { left } else { right };
        let profile = |i: &crate::item::generate::Item| super::WeaponProfile::from_tables(tables, i.class_id);
        let (Some(w), o) = (profile(&picked), other.as_ref().and_then(profile)) else { return (0, 0) };
        let code = super::tables::resolve_weapon_class(class, Some(&w), o.as_ref());
        let own = index(&w.wclass);
        if pmode == 0xB && !matches!(code.as_str(), "1HS" | "1HT" | "1JS" | "1JT" | "1SS" | "1ST") {
            return (0, own);
        }
        (index(&code), own)
    }

    /// Use the player form's class and equipped weapon to resolve animation speed. Cast, block, hit
    /// recovery, knockback and movement have distinct rates. Shadow summons average both weapons'
    /// attack rates before applying diminished speed bonuses.
    pub(crate) fn mon_player_form_anim(&self, unit: UnitId, monster_mode: u32) -> Option<PlayerFormAnim> {
        let class = self.mon_player_form(unit)?;
        let rules = &self.combat_rules()?.monskill;
        let pmode = Self::mon_form_player_mode(class, monster_mode);
        let (wclass, own) = self.mon_form_weapon_class(unit, class, pmode);
        let record = rules.player_forms.get(&(class, pmode, wclass)).cloned().unwrap_or_else(AnimRecord::default_record);
        let u = self.u(unit);
        let dim = |k: usize| anim::diminished(k, u.stat(anim::DIMINISHED_STATS[k].0));
        let scale = |base: i32| ((record.speed as u32).wrapping_mul(base as u32) / 100) as i32;
        let clamp = |v: i32| v.clamp(0, 0x7FFF);
        let check = PLAYER_ANIM_MODE_CHECK.get(pmode).copied().unwrap_or([0; 5]);
        let skill = self.st.combat.current_skill.get(&unit).copied();
        let row = skill.map(|s| self.skill_row(s));
        let frame_bonus = if pmode == 7 || pmode == 8 { anim::player_frame_bonus(class, own as u32) } else { 0 };
        let done = |speed: i32, velocity: Option<i32>| Some(PlayerFormAnim { record: record.clone(), speed: clamp(speed), velocity, frame_bonus });
        if pmode == 10 || (pmode == 0x12 && row.is_some_and(|r| r.seqtrans == 10)) {
            return done(scale((dim(2) + 100).min(0xAF)), None);
        }
        if pmode == 9 {
            let base = if self.has_holy_shield(unit) { 100 } else { 0x32 };
            return done(scale(base + dim(3)).max(1), None);
        }
        if pmode == 4 {
            return done(scale(dim(1) + 0x32), None);
        }
        if pmode == 0x13 {
            return done(0xD5, Some(0x1000));
        }
        let skill_flags = skill.map_or(0, |s| self.mon_skill_flags(unit, s));
        if check[1] != 0 || (check[0] != 0 && skill_flags & 1 != 0 && skill_flags & 0x1000 == 0) {
            let percent = (u.stat(stat::VELOCITYPERCENT) + dim(4)).max(0x19);
            let frame_time = if pmode == 3 { 0x65 } else { 0xD5 };
            let walk = rules.walk_velocity.get(class as usize).copied().unwrap_or(0) << 8;
            return done(frame_time * percent / 100, Some(walk * percent / 100));
        }
        if check[3] != 0 || (check[2] != 0 && row.is_some_and(|r| r.use_attack_rate())) {
            let mut rate = u.stat(stat::ATTACKRATE) + dim(0);
            if matches!(u.class_id, 0x1A1 | 0x1A2) {
                let [right, left] = self.mon_arm_items(unit);
                if let (Some(r), Some(l)) = (right, left) {
                    let weapon = |i: &crate::item::generate::Item| {
                        self.st.loot.as_ref().is_some_and(|loot| loot.data.tables.is_a(i.class_id, ITYPE_WEAPON))
                    };
                    if weapon(&r) && weapon(&l) {
                        let (ra, la) = (r.stat(ITEM_ATTACKRATE), l.stat(ITEM_ATTACKRATE));
                        rate += (la + ra) / 2 - ra;
                    }
                }
            }
            let base = rate.clamp(0xF, 0xAF);
            let frame_time = if self.mon_has_state_flag(unit, STATE_FLAG_ATTACK_ACCUMULATE) {
                let calc = self.skill_calc_attack_frames(unit);
                if calc != 0 { calc } else { record.speed }
            } else {
                record.speed
            };
            let speed = ((frame_time as u32).wrapping_mul(base as u32) / 100) as i32;
            return done(speed, None);
        }
        if check[4] != 0 {
            return done(record.speed, None);
        }
        done(scale(u.stat(stat::OTHER_ANIMRATE).clamp(0xF, 0xAF)), None)
    }
}

/// Weapon item type.
const ITYPE_WEAPON: i32 = 45;
/// Item attack rate stat.
const ITEM_ATTACKRATE: u32 = 68;

/// State flag 0x26 modifies basic attacks.
const STATE_FLAG_ATTACK_ACCUMULATE: u32 = 0x26;

impl Ctx<'_> {
    /// Only player units calculate attack frames. Transformed monsters still return zero.
    pub(crate) fn skill_calc_attack_frames(&self, unit: UnitId) -> i32 {
        if self.u(unit).kind != UNIT_PLAYER {
            return 0;
        }
        let arms = self.st.combat.arms.get(&unit);
        let weapon = arms.and_then(|a| a.weapon.as_ref());
        let attack_speed = match (weapon, arms) {
            (Some(w), Some(a)) => super::shapeshift::weapon_attack_speed(Some(&a.attack), w.stat(93), -w.profile.wsm),
            _ => super::shapeshift::UNARMED_ATTACK_SPEED,
        };
        super::shapeshift::calc_attack_frames(self.u(unit).anim.frame_count, attack_speed)
    }

    /// Determine the weapon class from equipped arms for a player-form monster.
    pub(crate) fn mon_weapon_class_index(&self, unit: UnitId) -> usize {
        let mode = self.u(unit).mode;
        match self.mon_player_form(unit) {
            Some(class) => self.mon_form_weapon_class(unit, class, Self::mon_form_player_mode(class, mode)).0,
            None => {
                let class = &self.st.class_rules(unit).class;
                let code = class.animation_weapon(mode).to_ascii_uppercase();
                super::WEAPON_CLASSES.iter().position(|c| *c == code).unwrap_or(0)
            }
        }
    }

    /// A bow or crossbow animation counts as a drawn missile weapon.
    fn mon_has_weapon_drawn(&self, unit: UnitId) -> bool {
        if self.u(unit).kind == UNIT_PLAYER {
            return self.st.combat.arms.get(&unit).is_some_and(|arms| matches!(arms.weapon_anim_class, 1 | 7));
        }
        matches!(self.mon_weapon_class_index(unit), 1 | 7)
    }

    fn mon_has_state_flag(&self, unit: UnitId, bit: u32) -> bool {
        let u = self.u(unit);
        (0..0x100).any(|s| u.states.get(s) && self.st.rules.states.flag(s, bit))
    }

    /// Start 1 initializes the attack frame from the frame bonus and checks state flag 0x26.
    pub(crate) fn mon_st_attack(&mut self, unit: UnitId, level: i32) -> bool {
        let bonus = self.mon_player_form_anim(unit, self.u(unit).mode).map_or(0, |form| form.frame_bonus);
        self.um(unit).anim.gfx_frame = (bonus << 8) as i32;
        if self.mon_has_state_flag(unit, STATE_FLAG_ATTACK_ACCUMULATE) {
            return self.accumulated_state_damage(unit, level);
        }
        if !self.mon_has_weapon_drawn(unit) {
            return true;
        }
        self.check_throwable_ammo(unit)
    }

    /// Effect 1 fires the selected arrow modifier with a drawn bow or resolves a melee attack.
    pub(crate) fn mon_do_attack(&mut self, unit: UnitId, level: i32) {
        self.st.combat.do_done.insert(unit);
        if self.mon_has_weapon_drawn(unit) {
            let (arrow_missile, arrow_level) = self.mon_arrow_modifier_missile(unit, level);
            self.mon_creating_a_missile(unit, arrow_missile, skill::ATTACK, arrow_level);
            return;
        }
        self.melee_attack_effect(unit, skill::ATTACK);
    }

    /// Resolve the melee branch of Attack and Left Hand Swing at the action marker.
    pub(super) fn melee_attack_effect(&mut self, unit: UnitId, skill_id: i32) -> bool {
        let target = if self.u(unit).kind == UNIT_MONSTER { self.get_target_ex(unit) } else { self.u(unit).target };
        let Some(target) = target else { return false };
        let tohit = self.u(unit).stat(super::skill_ass::STAT_PROGRESSIVE_TOHIT);
        let expansion = i32::from(self.st.rules.expansion);
        let mut damage = Damage { result_flags: hit::calculate_hit_check(self, unit, target, tohit, 0, expansion), ..Damage::default() };
        damage.hit_flags |= 2;
        self.apply_progressive_damage(unit, &mut damage);
        crate::monster::damage::calculate_offensive_damage(self, unit, target, &mut damage, 0, 0x80);
        self.dispatch_charge_up_damage(unit, &mut damage);
        self.calculate_and_apply_damage(unit, target, &mut damage, 0x80);
        if self.mon_has_state_flag(unit, STATE_FLAG_ATTACK_ACCUMULATE) {
            // Mark the skill executed and attack the target.
            self.set_sk_srv_done(unit, true);
            self.process_combat_queue_entry(unit, target);
            return true;
        }
        let entry = self.u(unit).combat_queue.iter().find(|e| e.target == target).map(|e| e.damage.clone());
        if entry.is_some() {
            self.release_charge_up_attack(unit, skill_id, entry.as_ref());
        }
        self.process_combat_queue_entry(unit, target);
        true
    }
}

// Movement, spawning, leech and host attachment.

/// States for the Fetish aura, class changes and attachment.
const STATE_FETISH_AURA: u32 = 25;
const STATE_CHANGE_CLASS: u32 = 142;
/// Stat holding the new class on a class-change list.
const STAT_SHORT_PARAM1: u32 = 355;
/// Sand leapers follow a leap with a dash past the target.
const BASE_CHARGE_LEAP: i32 = 0x4E;
const BASE_ANCIENT: i32 = 540;
const BASE_COLOSSAL: i32 = 745;
/// The parasite and its two host base classes (do 129).
const BASE_PARASITE: i32 = 0x1EC;
const BASE_HOSTS: [i32; 2] = [0x1B3, 0x1B9];
/// The base class do 131 transforms only on a `calc[0]` roll.
const BASE_TRANSFORM_ROLL: i32 = 0x1C5;
/// Only this class supports the predefined spawn pattern.
const CLASS_PREDEFINED: i32 = 0x154;
/// Entries give x and y offsets and spawn type. Advance the class per entry. Type 1 creates a
/// self-owned leader and type 3 a minion of the last leader.
const PREDEFINED_PATTERN: [(i32, i32, u8); 4] = [(1, 1, 1), (1, -1, 3), (-1, -1, 3), (-1, 1, 3)];
/// Effect 88 selects the body component by octant.
const BODY_PART_OFFSET_DIR: [u8; 8] = [0x1d, 0x1c, 0x1b, 0x1a, 0x19, 0x18, 0x1f, 0x1e];
/// Effect 87 uses the first eight directions for placement. Effect 88 uses the following
/// nine spray slots per octant (99 means none).
const SPRAY_TABLE: [u8; 80] = [
    0x0a, 0x08, 0x16, 0x14, 0x12, 0x10, 0x0e, 0x0c, //
    0x1b, 0x0e, 0x0f, 0x03, 0x63, 0x07, 0x15, 0x16, 0x1f, //
    0x1a, 0x0c, 0x0d, 0x02, 0x63, 0x06, 0x13, 0x14, 0x1e, //
    0x19, 0x0a, 0x0b, 0x01, 0x63, 0x05, 0x11, 0x12, 0x1d, //
    0x18, 0x08, 0x09, 0x00, 0x63, 0x04, 0x0f, 0x10, 0x1c, //
    0x1f, 0x16, 0x17, 0x07, 0x63, 0x03, 0x0d, 0x0e, 0x1b, //
    0x1e, 0x14, 0x07, 0x06, 0x63, 0x02, 0x01, 0x0c, 0x1a, //
    0x1d, 0x12, 0x13, 0x05, 0x63, 0x01, 0x09, 0x0a, 0x19, //
    0x1c, 0x10, 0x11, 0x04, 0x63, 0x00, 0x17, 0x08, 0x18,
];

/// Spawn requested by a skill or nest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SummonSpawn {
    /// The MonStats row, -1 for none.
    pub(crate) class: i32,
    pub(crate) mode: i32,
    pub(crate) x: i32,
    pub(crate) y: i32,
}

impl Ctx<'_> {
    fn mon_current(&self, unit: UnitId) -> Option<i32> {
        self.st.combat.current_skill.get(&unit).copied()
    }

    /// Read the current skill's four parameters by zero-based index.
    fn mon_param(&self, unit: UnitId, n: usize) -> i32 {
        let Some(skill) = self.mon_current(unit) else { return 0 };
        if n < 2 {
            return self.param(unit, skill)[n];
        }
        self.st.combat.monskill.params34.get(&(unit, skill)).map_or(0, |p| p[n - 2])
    }

    /// Write a current skill parameter by zero-based index.
    fn mon_set_param(&mut self, unit: UnitId, n: usize, value: i32) {
        let Some(skill) = self.mon_current(unit) else { return };
        if n < 2 {
            self.set_param(unit, skill, n, value);
        } else {
            self.st.combat.monskill.params34.entry((unit, skill)).or_insert([0, 0])[n - 2] = value;
        }
    }

    fn mon_current_flags(&self, unit: UnitId) -> u32 {
        self.mon_current(unit).map_or(0, |s| self.mon_skill_flags(unit, s))
    }

    fn mon_set_current_flags(&mut self, unit: UnitId, flags: u32) {
        if let Some(skill) = self.mon_current(unit) {
            self.mon_set_skill_flags(unit, skill, flags);
        }
    }

    /// Resolve target or cursor position and reject zero coordinates.
    fn mon_target_or_cursor(&self, unit: UnitId) -> Option<(i32, i32)> {
        let at = self.target_or_cursor(unit);
        (at.0 != 0 && at.1 != 0).then_some(at)
    }

    /// Replace the sequence frame while preserving its fractional byte.
    fn mon_set_sequence_frame(&mut self, unit: UnitId, frame: i32) {
        self.st.combat.seq_data.insert(unit, frame);
        if let Some(seq) = self.um(unit).anim.seq.as_mut() {
            seq.frame = (seq.frame & 0xFF).wrapping_add(frame.wrapping_mul(0x100));
        }
    }

    /// Round down to a whole frame and advance one frame.
    fn mon_reset_frame_count(&mut self, unit: UnitId) {
        let anim = &mut self.um(unit).anim;
        anim.frame_count = (anim.frame_count & !0xFF).wrapping_add(0x100);
    }

    /// Find a unit by type and GUID.
    fn mon_find_unit(&self, kind: i32, guid: i32) -> Option<UnitId> {
        crate::monster::ai::AiHost::find_unit(self, kind as u32, guid as u32)
    }

    fn mon_base(&self, unit: UnitId) -> i32 {
        self.st.class_rules(unit).class.base_id
    }

    fn mon_room(&self, unit: UnitId) -> Option<usize> {
        self.u(unit).room.map(|r| r as usize)
    }

    /// A lethal hit during the action already applied its damage. On release, resolve only
    /// the death reaction, using the last attacker if it is still registered.
    pub(in crate::monster::live) fn set_uninterruptable_state(&mut self, unit: UnitId, on: bool) {
        self.set_state(unit, hit::STATE_UNINTERRUPTABLE, on);
        if !on && self.u(unit).state(STATE_DEATH_DELAY) {
            self.set_state(unit, STATE_DEATH_DELAY, false);
            if let Some(killer) = self.u(unit).last_attacker.filter(|&id| registered_actor(self.st, id).is_some()) {
                let mut damage = Damage { result_flags: 2, ..Damage::default() };
                self.get_hit_calculation(killer, unit, &mut damage);
            } else {
                self.kill_monster_by(unit, None, true);
            }
        }
        self.remove_kind(unit, EVENT_AI_THINK);
    }

    /// Result flag 1 guarantees a hit.
    fn mon_calc_to_hit_and_apply(&mut self, unit: UnitId, target: UnitId, skill: i32, level: i32, row: &SkillRow) -> u16 {
        if row.result_flags & 1 != 0 {
            return row.result_flags as u16;
        }
        let tohit = self.skill_calc(unit, |c| c.calc_to_hit(skill, level));
        let expansion = i32::from(self.st.rules.expansion);
        let mut result = hit::calculate_hit_check(self, unit, target, tohit, 0, expansion);
        if result & 1 != 0 {
            result |= row.result_flags as u16;
        }
        result
    }

    /// Roll against the target using the skill's hit bonus.
    fn mon_hit_check(&mut self, unit: UnitId, target: UnitId, skill: i32, level: i32) -> u16 {
        let tohit = self.skill_calc(unit, |c| c.calc_to_hit(skill, level));
        let expansion = i32::from(self.st.rules.expansion);
        hit::calculate_hit_check(self, unit, target, tohit, 0, expansion)
    }

    /// Relocate to the supplied room, the room containing the point or the unit's room in that
    /// order. Search for free space unless skipped.
    fn mon_relocate(&mut self, unit: UnitId, room: Option<usize>, x: i32, y: i32, skip_free: bool) -> bool {
        let current = self.mon_room(unit);
        let Some(room) = room.or_else(|| self.st.map.find_better_nearby_room(None, x, y)).or_else(|| self.st.map.find_better_nearby_room(current, x, y))
        else {
            return false;
        };
        let mut pt = [x, y];
        let dest = if skip_free {
            self.st.map.room_at_near(Some(room), x, y)
        } else {
            let size = size_x(self.st, self.u(unit));
            crate::world::free_coords::with_neighbour_rooms(&self.st.map, Some(room), &mut pt, size, 0x1c09, false)
        };
        let Some(dest) = dest else { return false };
        // Moving the existing path stops the route but keeps the cast's SP1 and target.
        let caster = &mut self.st.units[unit as usize];
        let Some(path) = caster.path.dynamic.as_mut() else { return false };
        if !path.move_unit_to_position(&mut self.st.map, Some(dest), pt) {
            return false;
        }
        caster.pos = (pt[0], pt[1]);
        self.sync_monster_room(unit);
        // The warp takes its place before any host state changes, without replaying the cast.
        self.um(unit).link_for_update();
        self.st.teleported.insert(unit);
        self.reveal_skill_relocation(unit);
        true
    }

    /// Resolve the summon class, offsets and mode from the skill or the monster's spawn columns.
    pub(crate) fn mon_summon_spawn(&self, unit: UnitId, use_monstats: bool, skill: i32, default_mode: i32) -> SummonSpawn {
        let count = self.monstats_count();
        let pos = self.u(unit).pos;
        let checked_mode = |m: i32| if (0..0x10).contains(&m) { m } else { 1 };
        let mut s = SummonSpawn { class: -1, mode: default_mode, x: 0, y: 0 };
        if use_monstats && self.u(unit).kind == UNIT_MONSTER {
            let class = &self.st.class_rules(unit).class;
            s = SummonSpawn {
                class: i32::from(class.spawn),
                mode: checked_mode(i32::from(class.spawn_mode)),
                x: pos.0 + i32::from(class.spawn_x),
                y: pos.1 + i32::from(class.spawn_y),
            };
        } else {
            let row = self.skill_row(skill);
            if row.summon >= 0 && row.summon < count {
                s = SummonSpawn { class: row.summon, mode: checked_mode(row.summode), x: pos.0, y: pos.1 };
            }
        }
        if s.class < 0 || s.class >= count {
            s.class = self.u(unit).ai.as_ref().map_or(0, |a| a.ai.generic_spawner);
            if s.class <= 0 || s.class >= count {
                s.class = -1;
            }
        }
        s
    }

    /// Apply a curse with duration proportional to level and a stat value increasing from the
    /// level-one base.
    fn set_state_with_curse(&mut self, unit: UnitId, target: UnitId, skill: i32, level: i32, stat_id: u32, state: u32) {
        let p = self.skill_row(skill).param;
        let args = hit::StateArgs {
            unit,
            target,
            skill: skill as u32,
            skill_level: level,
            duration_frames: p[1].wrapping_mul(level),
            stat: stat_id,
            skill_calc: (level - 1).wrapping_mul(p[2]).wrapping_add(p[0]),
            state,
        };
        self.set_state_with_expiry_list(args, Expire::Default);
    }

    /// Flag 1 probes every prison segment in order, advancing the room seed without
    /// creating any units. Only the skill effect spawns the leader and its minions.
    pub(crate) fn mon_spawn_predefined(&mut self, caller: UnitId, room: u32, at: (i32, i32), class: i32, flags: u16) -> bool {
        if class != CLASS_PREDEFINED {
            return false;
        }
        let mut class = class;
        let mut result = false;
        let mut leader: Option<UnitId> = None;
        for (dx, dy, kind) in PREDEFINED_PATTERN {
            let kind = if flags & 1 != 0 { 4 } else { kind };
            let pos = (at.0 + dx, at.1 + dy);
            match kind {
                1 | 2 => {
                    leader = self.spawn_monster_at_room_pos(caller, room, pos, class, mode::SKILL1, -1, 0);
                    if let Some(b) = leader {
                        self.assign_minion_owner(b, Some(b), true, kind == 2);
                        result = true;
                    }
                }
                3 => {
                    if let Some(b) = leader
                        && let Some(boss_room) = self.u(b).room
                        && let Some(m) = self.spawn_monster_at_room_pos(b, boss_room, pos, class, mode::SKILL1, -1, 0)
                    {
                        self.assign_minion_owner(m, Some(b), false, false);
                        self.add_minion_to_list(b, Some(m));
                        result = true;
                    }
                }
                0 => {
                    if self.spawn_monster_at_room_pos(caller, room, pos, class, mode::SKILL1, -1, flags).is_some() {
                        result = true;
                    }
                }
                4 => {
                    if crate::monster::live::ai_view::place_monster(self, caller, room, pos, class, -1, flags).is_none() {
                        return false;
                    }
                    result = true;
                }
                _ => {}
            }
            class += 1;
        }
        result
    }

    // ---- start functions ----

    /// Start 42 applies the aura for a player strike. Monster hits use the skill's hit and result
    /// flags.
    fn fire_hit_start(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let Some(target) = self.u(unit).target else { return false };
        let row = self.skill_row(skill);
        if self.u(unit).kind == UNIT_PLAYER {
            return self.strike_with_aura_state(unit, skill, level, &row).is_some();
        }
        let mut damage = Damage { result_flags: self.mon_hit_check(unit, target, skill, level), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            damage.result_flags |= row.result_flags as u16;
            damage.hit_flags |= row.hit_flags;
            if row.hit_class != 0 {
                damage.hit_class = row.hit_class;
            }
            self.recalculate_combat_stats(unit, mode::SKILL1);
        }
        self.calculate_and_apply_damage(unit, target, &mut damage, 0x80);
        true
    }

    /// Start 44 brings the maggot to a free cell and restores targeting and small-unit collision.
    fn maggot_up_start(&mut self, unit: UnitId) -> bool {
        let (x, y) = self.u(unit).pos;
        let room = self.mon_room(unit);
        if !self.mon_relocate(unit, room, x, y, false) {
            return false;
        }
        super::super::ai_view::set_unit_flag_bits(self.st, unit, UNITFLAG_TARGET_BITS);
        let (nx, ny) = self.u(unit).pos;
        let room = self.mon_room(unit);
        self.st.map.add_type(room, nx, ny, crate::path::PATTERN_SMALL_UNIT, 0x1000);
        true
    }

    /// Start 45 burrows the maggot, clearing targeting and small-unit presence.
    fn maggot_down_start(&mut self, unit: UnitId) -> bool {
        super::super::ai_view::clear_unit_flags(self.st, unit, UNITFLAG_TARGET_BITS);
        let (x, y) = self.u(unit).pos;
        let room = self.mon_room(unit);
        self.st.map.remove_type(room, x, y, crate::path::PATTERN_SMALL_NO_PRESENCE, 0x1000);
        true
    }

    /// Start 47 mirrors the jumper across its target to find the landing point. Without a target use
    /// the path destination.
    fn jump_start(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        if self.mon_current(unit).is_none() || self.u(unit).path.dynamic.is_none() || self.u(unit).state(skill_sor::STATE_FREEZE) {
            return false;
        }
        let target = self.u(unit).target;
        let (lx, ly) = match target {
            Some(t) => {
                let (tx, ty) = self.u(t).pos;
                let (ux, uy) = self.u(unit).pos;
                (2 * tx - ux, 2 * ty - uy)
            }
            None => {
                self.mon_set_param(unit, 3, -1);
                let sp1 = self.u(unit).path.dynamic.as_ref().map_or([0, 0], |p| p.target);
                (i32::from(sp1[0]), i32::from(sp1[1]))
            }
        };
        let Some(room) = self.st.map.find_better_nearby_room(self.mon_room(unit), lx, ly) else { return false };
        if let Some(t) = target {
            let row = self.skill_row(skill);
            let mut damage = Damage { result_flags: self.mon_hit_check(unit, t, skill, level), ..Damage::default() };
            if damage.result_flags & 1 != 0 {
                damage.result_flags |= row.result_flags as u16;
                damage.hit_flags |= row.hit_flags;
                if row.hit_class != 0 {
                    damage.hit_class = row.hit_class;
                }
                damage.en_dmg_pct = self.skill_calc_value(unit, row.calc[0], skill, level);
                self.set_damage_on_event(unit, &mut damage, skill, level, &row);
            }
            self.calculate_and_apply_damage(unit, t, &mut damage, 0x80);
            let (kind, guid) = (self.u(t).kind as i32, self.u(t).guid as i32);
            self.mon_set_param(unit, 2, kind);
            self.mon_set_param(unit, 3, guid);
        }
        let pattern = self.u(unit).path.dynamic.as_ref().map_or(0, |p| p.collision_pattern);
        self.st.map.add_type(Some(room), lx, ly, pattern, 0x100);
        self.set_uninterruptable_state(unit, true);
        self.mon_set_param(unit, 0, lx);
        self.mon_set_param(unit, 1, ly);
        self.mon_set_current_flags(unit, 0x80);
        true
    }

    /// Start 48 tries a type-2 path of distance five, then type 1. Fail if neither provides points.
    fn swarm_move_start(&mut self, unit: UnitId) -> bool {
        if self.u(unit).target.is_none() || self.u(unit).path.dynamic.is_none() || self.mon_current(unit).is_none() {
            return false;
        }
        let mut points = super::super::with_dynamic_path(self.st, unit, |path, env| {
            path.overwrite_dist_and_max(5);
            path.set_path_type(2);
            path.calculate_path(env, false);
            path.points
        });
        if points == 0 {
            points = super::super::with_dynamic_path(self.st, unit, |path, env| {
                path.set_path_type(1);
                path.calculate_path(env, false);
                path.points
            });
            if points == 0 {
                return false;
            }
        }
        self.mon_set_current_flags(unit, 1);
        true
    }

    /// Death invokes Nest immediately without replacing the death animation.
    pub(super) fn colossal_death_nest(&mut self, unit: UnitId, skill: i32, index: usize, count: u8) {
        let saved = self.st.combat.current_skill.insert(unit, skill);
        if self.nest_spawn_start(unit, skill) {
            self.st.colossal.pending[index] = count;
            self.spawn_minion_at_coords(unit, skill);
        }
        if let Some(previous) = saved {
            self.st.combat.current_skill.insert(unit, previous);
        } else {
            self.mon_clear_current_skill(unit);
        }
    }

    /// Start 49 stores the nest's spawn class, coordinates and mode and reserves the cell.
    fn nest_spawn_start(&mut self, unit: UnitId, skill: i32) -> bool {
        if self.mon_current(unit).is_none() {
            return false;
        }
        let s = self.mon_summon_spawn(unit, true, skill, 0);
        if s.class < 0 {
            return false;
        }
        self.mon_set_param(unit, 0, s.class);
        self.mon_set_param(unit, 1, s.x);
        self.mon_set_param(unit, 2, s.y);
        self.mon_set_param(unit, 3, s.mode);
        let room = self.st.map.find_better_nearby_room(self.mon_room(unit), s.x, s.y);
        self.st.map.add_type(room, s.x, s.y, crate::path::PATTERN_SMALL_UNIT, 0x100);
        self.set_uninterruptable_state(unit, true);
        self.remove_kind(unit, EVENT_END_ANIM);
        true
    }

    /// Start 54 saves the target's GUID and type, then runs to its coordinates without following it.
    fn diab_run_start(&mut self, unit: UnitId) -> bool {
        if self.mon_current(unit).is_none() {
            return false;
        }
        let Some(t) = self.u(unit).target else { return false };
        self.mon_set_current_flags(unit, 0);
        let (guid, kind) = (self.u(t).guid as i32, self.u(t).kind as i32);
        self.mon_set_param(unit, 0, guid);
        self.mon_set_param(unit, 1, kind);
        let (x, y) = self.u(t).pos;
        // The cast and the path use a point. Only the strike retains the target identity.
        self.mon_clear_skill_target(unit);
        if let Some(path) = self.um(unit).path.dynamic.as_mut() {
            path.set_sp1(x as i16 as u16, y as i16 as u16);
        }
        true
    }

    /// Start 55 seeds the hit count from both GUIDs and guarantees at least one hit.
    fn mosquito_start(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        if self.mon_current(unit).is_none() {
            return false;
        }
        let Some(t) = self.u(unit).target else { return false };
        let mut seed = Seed::from_initial(self.u(unit).guid.wrapping_add(self.u(t).guid));
        let row = self.skill_row(skill);
        let min = self.skill_calc_value(unit, row.calc[0], skill, level);
        let max = self.skill_calc_value(unit, row.calc[1], skill, level);
        let hits = (seed.draw_below(max.wrapping_sub(min)) as i32).wrapping_add(min).max(1);
        self.mon_set_param(unit, 0, hits);
        let (guid, kind) = (self.u(t).guid as i32, self.u(t).kind as i32);
        self.mon_set_param(unit, 1, guid);
        self.mon_set_param(unit, 2, kind);
        true
    }

    /// Start 60 applies physical damage and leech on a successful hit.
    fn suck_blood_start(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let Some(t) = self.u(unit).target else { return false };
        let row = self.skill_row(skill);
        let mut damage = Damage::default();
        damage.result_flags = self.mon_calc_to_hit_and_apply(unit, t, skill, level, &row);
        if damage.result_flags & 1 != 0 {
            damage.hit_flags |= 2 | row.hit_flags;
            if row.hit_class != 0 {
                damage.hit_class = row.hit_class;
            }
            let min = self.skill_calc(unit, |c| c.calc_min_damage(skill, level));
            let max = self.skill_calc(unit, |c| c.calc_max_damage(skill, level));
            damage.phys = crate::monster::damage::calculate_physical_damage(self, unit, false, None, min, max, 0, 0, 0x80) as i32;
            self.set_damage_on_event(unit, &mut damage, skill, level, &row);
            let pct = self.skill_calc_value(unit, row.calc[0], skill, level);
            damage.phys = damage.phys.wrapping_add(apply_percent(damage.phys, pct, 100));
            let life = self.skill_calc_value(unit, row.calc[1], skill, level);
            let mana = self.skill_calc_value(unit, row.calc[2], skill, level);
            damage.life_leech = damage.life_leech.wrapping_add(life);
            damage.mana_leech = damage.mana_leech.wrapping_add(mana);
            self.calculate_and_apply_damage(unit, t, &mut damage, 0x80);
        }
        true
    }

    /// Start 62 stores the configured spawn class, position and mode without checking the class.
    fn minion_spawner_start(&mut self, unit: UnitId, skill: i32) -> bool {
        if self.mon_current(unit).is_none() {
            return false;
        }
        let s = self.mon_summon_spawn(unit, true, skill, 0);
        self.mon_set_param(unit, 0, s.class);
        self.mon_set_param(unit, 1, s.x);
        self.mon_set_param(unit, 2, s.y);
        self.mon_set_param(unit, 3, s.mode);
        true
    }

    /// Start 63 claims a selectable corpse and launches the secondary missile from its cell.
    fn corpse_cycler_start(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        if self.u(unit).kind != UNIT_MONSTER {
            return false;
        }
        let missile = self.skill_row(skill).srvmissile[1];
        if missile <= 0 || missile >= self.missile_count() {
            return false;
        }
        let Some(owner) = self.ai_owner(unit) else { return false };
        let Some(t) = self.u(unit).target else { return false };
        if self.u(t).state(super::item_events::STATE_CORPSE_NOSELECT) {
            return false;
        }
        self.set_state(t, super::item_events::STATE_CORPSE_NOSELECT, true);
        self.um(t).request_mode_update();
        let at = self.u(t).pos;
        let args = skill_sor::missile_args(missile, skill, level, Some(at), at);
        self.creating_missile(owner, &args);
        self.send_unit_message(unit, Some(t), skill as u16, 1, 0, 0, 0);
        true
    }

    // ---- do functions ----

    /// Effect 88 selects a body offset by aim direction and a spray offset by animation frame. Fire
    /// the secondary missile without a skill ID.
    fn fire_missile_from_body_part(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let missile = self.skill_row(skill).srvmissile[1];
        if missile < 0 || missile >= self.missile_count() || self.mon_current(unit).is_none() {
            return false;
        }
        let mut to = (self.mon_param(unit, 0), self.mon_param(unit, 1));
        if to.0 == 0 || to.1 == 0 {
            let Some(at) = self.mon_target_or_cursor(unit) else { return false };
            to = at;
        }
        let pos = self.u(unit).pos;
        let index = direction_octant(super::super::direction_to(pos, to)) & 7;
        let (ox, oy) = crate::monster::ai_act4::composite_dimensions(BODY_PART_OFFSET_DIR[index]);
        let mut aim = (pos.0 + ox, pos.1 + oy);
        let frame = ((self.u(unit).anim.gfx_frame >> 8) - 4).clamp(0, 8) as usize;
        let spray = SPRAY_TABLE[8 + 9 * index + frame];
        if spray != 99 {
            let (sx, sy) = crate::monster::ai_act4::composite_dimensions(spray);
            aim = (aim.0 + sx, aim.1 + sy);
        }
        let args = skill_sor::missile_args(missile, 0, level, None, aim);
        self.creating_missile(unit, &args);
        true
    }

    /// Keep a monster's leap on its airborne sequence until it reaches the landing cell.
    /// The Ancients use a second hold frame for the last part of the jump.
    pub(super) fn mon_update_leap(&mut self, unit: UnitId, [x, y, kind, guid]: [i32; 4]) -> bool {
        let base = self.mon_base(unit);
        let pos = self.u(unit).pos;
        if pos != (x, y) {
            let ancient = base == BASE_ANCIENT || (self.st.rules.native_d2r && base == BASE_COLOSSAL);
            let frame = match base {
                BASE_CHARGE_LEAP => 8,
                _ if ancient && skill_sor::distance_to_xy(pos, (x, y)) < 2 => 12,
                _ if ancient => 10,
                _ => 0,
            };
            self.mon_set_sequence_frame(unit, frame);
            self.mon_reset_frame_count(unit);
            return false;
        }
        let st = &mut *self.st;
        let Some(path) = st.units[unit as usize].path.dynamic.as_mut() else { return false };
        st.map.remove_type(path.room, x, y, path.collision_pattern, crate::path::COLLIDE_MONSTER);
        path.change_collision_type(&mut st.map, crate::path::COLLIDE_MONSTER);
        path.move_test_mask = 0x3c01;
        path.set_path_type(2);
        if base == BASE_CHARGE_LEAP {
            if let Some(target) = self.mon_find_unit(kind, guid) {
                self.mon_set_current_flags(unit, 1);
                self.mon_charge_past_target(unit, target, x, y);
            }
        } else {
            self.mon_set_current_flags(unit, skill_bar::sflag::LEAP_LANDED);
            let anim = &mut self.um(unit).anim;
            anim.frame_count = (anim.frame_count & !0xff).wrapping_sub(0x100);
        }
        true
    }

    fn mon_charge_past_target(&mut self, unit: UnitId, target: UnitId, x: i32, y: i32) {
        self.mon_set_sequence_frame(unit, 0xC);
        self.mon_reset_frame_count(unit);
        let (tx, ty) = self.u(target).pos;
        let (dx, dy) = (x.wrapping_mul(3).wrapping_sub(tx.wrapping_mul(2)), y.wrapping_mul(3).wrapping_sub(ty.wrapping_mul(2)));
        super::super::with_dynamic_path(self.st, unit, |path, env| {
            let fixed = path.fixed;
            path.set_path_position(env.map, [(fixed[0] & 0xFFFF_0000) + 0x8000, (fixed[1] & 0xFFFF_0000) + 0x8000]);
            path.overwrite_dist_and_max(5);
            path.set_step_num(1);
            path.set_target(None);
            let room = env.map.find_better_nearby_room(path.room, dx, dy);
            if env.map.room_in_town(room) {
                return;
            }
            path.set_sp1(dx as u16, dy as u16);
            path.set_path_type(8);
            path.set_distance(5);
            path.calculate_path(env, false);
        });
    }

    /// Effect 89 launches a collision-free leap on flag 0x80. Hold the frame until landing, restore
    /// collision and let sand leapers dash past the target. Action frame 2 resolves the queued hit.
    fn charge_leap_attack(&mut self, unit: UnitId) -> bool {
        let Some(skill) = self.mon_current(unit) else { return false };
        if self.u(unit).path.dynamic.is_none() {
            return false;
        }
        self.remove_kind(unit, EVENT_END_ANIM);
        if self.u(unit).anim.action_frame == 2 {
            self.um(unit).anim.action_frame = 0;
            if let Some(t) = self.mon_find_unit(self.mon_param(unit, 2), self.mon_param(unit, 3)) {
                self.process_combat_queue_entry(unit, t);
            }
            return true;
        }
        let flags = self.mon_current_flags(unit);
        let (p1, p2) = (self.mon_param(unit, 0), self.mon_param(unit, 1));
        if flags & 0x100 != 0 {
            let charging = self.mon_base(unit) == BASE_CHARGE_LEAP;
            if self.u(unit).pos != (p1, p2) {
                self.mon_set_sequence_frame(unit, if charging { 8 } else { 0 });
                self.mon_reset_frame_count(unit);
                return true;
            }
            let (kind, guid) = (self.mon_param(unit, 2), self.mon_param(unit, 3));
            self.mon_set_current_flags(unit, 0);
            self.set_uninterruptable_state(unit, false);
            let pattern = self.u(unit).path.dynamic.as_ref().map_or(0, |p| p.collision_pattern);
            let room = self.mon_room(unit);
            self.st.map.remove_type(room, p1, p2, pattern, 0x100);
            let st = &mut *self.st;
            if let Some(path) = st.units[unit as usize].path.dynamic.as_mut() {
                path.change_collision_type(&mut st.map, 0x100);
                path.move_test_mask = 0x3c01;
                path.set_path_type(0x65);
            }
            if !charging {
                return true;
            }
            let Some(t) = self.mon_find_unit(kind, guid) else { return true };
            self.mon_set_skill_flags(unit, skill, 1);
            self.mon_charge_past_target(unit, t, p1, p2);
            return true;
        }
        if flags & 0x80 != 0 {
            self.mon_set_current_flags(unit, 0x101);
            let velocity = self.walk_velocity(unit);
            {
                let st = &mut *self.st;
                if let Some(path) = st.units[unit as usize].path.dynamic.as_mut() {
                    path.move_test_mask = 0;
                    path.change_collision_type(&mut st.map, 0);
                    path.set_sp1(p1 as u16, p2 as u16);
                    path.set_path_type(9);
                    path.set_velocities(velocity);
                }
            }
            self.mon_calculate_path(unit);
            return true;
        }
        self.mon_set_current_flags(unit, 0);
        true
    }

    /// Effect 90 uses the first calculated sequence frame unless flag 2 selects the second and
    /// clears the flag.
    fn set_anim_frame_from_calc(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        if self.mon_current(unit).is_none() {
            return false;
        }
        let row = self.skill_row(skill);
        let calc = if self.mon_current_flags(unit) & 2 != 0 {
            self.mon_set_current_flags(unit, 0);
            row.calc[1]
        } else {
            row.calc[0]
        };
        let frame = self.skill_calc_value(unit, calc, skill, level);
        self.mon_set_sequence_frame(unit, frame);
        true
    }

    /// Effect 91 frees the nest's reserved cell before spawning within radius one. Suppress rewards
    /// and apply the summon overlay.
    fn spawn_minion_at_coords(&mut self, unit: UnitId, skill: i32) -> bool {
        if self.mon_current(unit).is_none() {
            return false;
        }
        self.remove_kind(unit, EVENT_END_ANIM);
        if let Some(index) = self.colossal_index(unit) {
            // A deferred death may consume the pending cast and run a new Nest here.
            self.set_uninterruptable_state(unit, false);
            return self.colossal_nest(unit, index, self.skill_row(skill).sumoverlay);
        }
        // Death clears the current skill, but this action still uses its reserved spawn.
        let (class, x, y, anim_mode) = (self.mon_param(unit, 0), self.mon_param(unit, 1), self.mon_param(unit, 2), self.mon_param(unit, 3));
        self.set_uninterruptable_state(unit, false);
        let room = self.st.map.find_better_nearby_room(self.mon_room(unit), x, y);
        let Some(room) = room.filter(|_| x != 0 && y != 0) else { return false };
        self.st.map.remove_type(Some(room), x, y, crate::path::PATTERN_SMALL_UNIT, 0x100);
        let Some(m) = self.spawn_monster_at_room_pos(unit, room as u32, (x, y), class, anim_mode as u32, 1, 0) else { return false };
        self.st.combat.summon.set_flag(m, super::summon::uflag::NOXP, true);
        self.st.combat.summon.set_flag(m, super::summon::uflag::NOTC, true);
        let overlay = self.skill_row(skill).sumoverlay;
        if overlay >= 0 {
            self.set_unit_overlay(m, overlay);
        }
        true
    }

    /// Effect 103 restarts the sequence on flag 2. Configured frames start the charge and skip
    /// ahead. Strike the stored target on the action frame if still in melee range.
    fn charge_and_melee_strike(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        if self.mon_current(unit).is_none() {
            return false;
        }
        let row = self.skill_row(skill);
        if self.mon_current_flags(unit) & 2 != 0 {
            self.mon_set_current_flags(unit, 0);
            self.um(unit).anim.frame_count = row.param[0] << 8;
            self.mon_set_sequence_frame(unit, row.param[1]);
            return true;
        }
        let frame = self.u(unit).anim.gfx_frame >> 8;
        if frame == row.param[2] {
            if self.u(unit).path.dynamic.is_none() {
                return false;
            }
            let velocity = self.skill_calc_value(unit, row.calc[0], skill, level).wrapping_mul(0x100).max(0x100);
            let pct = self.u(unit).stat(stat::VELOCITYPERCENT);
            let velocity = apply_percent(velocity, pct, 100);
            if let Some(path) = self.um(unit).path.dynamic.as_mut() {
                path.set_velocities(velocity);
                path.set_path_type(1);
            }
            self.mon_calculate_path(unit);
            self.mon_set_current_flags(unit, 1);
            return true;
        }
        if frame == row.param[3] {
            self.um(unit).anim.frame_count = row.param[4] << 8;
            self.mon_set_sequence_frame(unit, row.param[5]);
            return true;
        }
        if self.u(unit).anim.action_frame == 1
            && let Some(t) = self.mon_find_unit(self.mon_param(unit, 1), self.mon_param(unit, 0))
            // A disconnected player's slot still holds its last position and GUID.
            && registered_actor(self.st, t).is_some()
            && HitHost::in_melee_range(self, unit, t, 0)
        {
            self.um(unit).anim.action_frame = 0;
            let mut damage = Damage::default();
            damage.result_flags = self.mon_calc_to_hit_and_apply(unit, t, skill, level, &row);
            if damage.result_flags & 1 != 0 {
                damage.hit_flags = row.hit_flags | 0x20;
                if row.hit_class != 0 {
                    damage.hit_class = row.hit_class;
                }
                self.add_random_skill_damage(unit, &mut damage, skill, level);
                self.set_damage_on_event(unit, &mut damage, skill, level, &row);
                self.apply_damage_to_unit(unit, t, &mut damage, true);
                if self.u(t).stat(stat::HITPOINTS) == 0 {
                    damage.result_flags |= 2;
                }
                self.get_hit_calculation(unit, t, &mut damage);
                self.mon_log_hit(unit, t, &damage);
            }
        }
        true
    }

    fn mon_log_hit(&mut self, attacker: UnitId, victim: UnitId, damage: &Damage) {
        let frame = self.now();
        self.log(Event::Hit { frame, attacker, victim, result: damage.result_flags, damage: damage.dmg_total, hit_class: damage.hit_class });
    }

    /// Effect 104 places the predefined pattern around the target or the object encoded in the path
    /// destination.
    fn spawn_predefined_at_target(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let class = self.mon_summon_spawn(unit, false, skill, level).class;
        if class < 0 {
            return false;
        }
        let (room, at) = match self.u(unit).target {
            Some(t) => (self.u(t).room, self.u(t).pos),
            None => {
                let Some(path) = self.u(unit).path.dynamic.as_ref() else { return false };
                if path.target[1] != 2 {
                    return false;
                }
                let guid = u32::from(path.target[0]);
                let Some(object) = self.st.ai.objects.iter().find(|o| o.guid == guid) else { return false };
                (object.room, object.pos)
            }
        };
        let Some(room) = room else { return false };
        if self.st.map.room_in_town(Some(room as usize)) {
            return false;
        }
        self.mon_spawn_predefined(unit, room, at, class, 0);
        true
    }

    /// Effect 107 repeats melee strikes while hits remain. Roll poison and mana and stamina leech
    /// from weapon damage and heal a percentage of physical damage.
    fn leech_melee_multi_hit(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        if self.mon_current(unit).is_none() {
            return false;
        }
        let Some(t) = self.mon_find_unit(self.mon_param(unit, 2), self.mon_param(unit, 1)) else { return false };
        // Each bite uses the original victim, whose slot can outlive the connection.
        if registered_actor(self.st, t).is_none() || !HitHost::in_melee_range(self, unit, t, 0) {
            return false;
        }
        let hits = self.mon_param(unit, 0);
        let row = self.skill_row(skill);
        let weapon_min = self.u(unit).stat(stat::MINDAMAGE);
        let weapon_max = self.u(unit).stat(stat::MAXDAMAGE);
        let min = self.skill_calc(unit, |c| c.calc_min_damage_with(skill, level, Some(weapon_min))) >> 8;
        let max = self.skill_calc(unit, |c| c.calc_max_damage_with(skill, level, Some(weapon_max))) >> 8;
        let mut damage = Damage::default();
        self.add_random_skill_damage(unit, &mut damage, skill, level);
        self.set_damage_on_event(unit, &mut damage, skill, level, &row);
        let roll = self.um(unit).seed.draw_below(max.wrapping_sub(min)) as i32;
        damage.pois = roll.wrapping_add(min).wrapping_mul(2);
        damage.pois_len = self.skill_calc(unit, |c| c.elemental_length(skill, level));
        let roll = self.um(unit).seed.draw_below(max.wrapping_sub(min)) as i32;
        damage.mana_leech = roll.wrapping_add(min) << 8;
        let roll = self.um(unit).seed.draw_below(max.wrapping_sub(min)) as i32;
        damage.stam_leech = roll.wrapping_add(min) << 8;
        damage.result_flags = 1;
        let pct = self.skill_calc_value(unit, row.calc[2], skill, level);
        let heal = apply_percent(damage.phys, pct, 100);
        let hp = self.u(unit).stat(stat::HITPOINTS).wrapping_add(heal).min(self.u(unit).stat(stat::MAXHP));
        self.um(unit).set(stat::HITPOINTS, hp);
        self.apply_damage_to_unit(unit, t, &mut damage, true);
        if self.u(t).stat(stat::HITPOINTS) == 0 {
            damage.result_flags |= 2;
        }
        self.get_hit_calculation(unit, t, &mut damage);
        self.mon_log_hit(unit, t, &damage);
        let left = hits - 1;
        if left > 0 {
            self.mon_set_param(unit, 0, left);
            self.mon_set_sequence_frame(unit, row.param[0]);
            self.mon_reset_frame_count(unit);
        }
        true
    }

    /// Effect 108 consumes a dead non-hireling monster and heals a percentage of the caster's
    /// maximum life.
    fn devour_minion_for_hp(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let Some(t) = self.get_target_ex(unit) else { return false };
        if self.u(t).kind != UNIT_MONSTER || self.is_hireling(t) || self.u(t).mode != mode::DEAD {
            return false;
        }
        let target_max = self.u(t).stat(stat::MAXHP);
        self.free_monster_with_room_delete(t);
        let hp = self.u(unit).stat(stat::HITPOINTS);
        let max = self.u(unit).stat(stat::MAXHP);
        if target_max > 0 {
            let pct = self.skill_calc_value(unit, self.skill_row(skill).calc[0], skill, level);
            let new = hp.wrapping_add(apply_percent(target_max, pct, 100));
            let value = if new.max(1) < max { new.max(1) } else { max };
            self.um(unit).set(stat::HITPOINTS, value);
        }
        true
    }

    /// Effect 111 applies the Fetish aura to eligible allies around the target. Range grows by two
    /// per level.
    fn apply_fetish_aura(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let Some(at) = self.mon_target_or_cursor(unit) else { return false };
        self.set_sk_srv_done(unit, true);
        let range = self.skill_row(skill).param[3].wrapping_add(level * 2);
        for u in self.units_in_range(unit, at, range, 1411, None) {
            if self.check_if_can_attack(unit, u) {
                continue;
            }
            let class = self.u(u).class_id;
            if !((0x8D..=0x91).contains(&class) || (0x18C..=0x190).contains(&class)) {
                continue;
            }
            if crate::monster::states::vanilla::unclaimed(self.skill_rows(), STATE_FETISH_AURA) && self.validate_attackable_target(unit, u) {
                self.set_state_with_curse(unit, u, skill, level, stat::ATTACKRATE, STATE_FETISH_AURA);
            }
        }
        true
    }

    /// Effect 127 heals the AI owner or caster from queued damage capped at the victim's life, then
    /// resolves the hit.
    fn suck_blood_heal_owner(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let Some(t) = self.u(unit).target else { return false };
        self.set_sk_srv_done(unit, true);
        let Some(entry) = self.u(unit).combat_queue.iter().find(|e| e.target == t).map(|e| e.damage.clone()) else { return false };
        if entry.result_flags & 1 != 0 && self.u(unit).kind == UNIT_MONSTER {
            let owner = self.ai_owner(unit).unwrap_or(unit);
            let hp = self.u(owner).stat(stat::HITPOINTS);
            let max = self.u(owner).stat(stat::MAXHP);
            let dealt = entry.phys.min(self.u(t).stat(stat::HITPOINTS));
            let pct = self.skill_calc_value(unit, self.skill_row(skill).calc[0], skill, level);
            let new = hp.wrapping_add(apply_percent(dealt, pct, 100));
            let value = if new.max(1) < max { new.max(1) } else { max };
            self.um(owner).set(stat::HITPOINTS, value);
        }
        self.process_combat_queue_entry(unit, t);
        true
    }

    /// Effect 128 sends the owner's minions command 1 at the target for at least one frame.
    fn monster_create_minion(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let Some(t) = self.u(unit).target else { return false };
        if self.u(unit).kind != UNIT_MONSTER {
            return false;
        }
        let row = self.skill_row(skill);
        let duration = self.skill_calc_value(unit, row.calc[0], skill, level).max(1);
        let until = (self.now() as i32).wrapping_add(duration);
        let cmd = [1, self.u(t).kind as i32, self.u(t).guid as i32, until, 0];
        if let Some(owner) = self.ai_owner(unit).filter(|&o| self.u(o).kind == UNIT_MONSTER && self.u(o).ai.is_some()) {
            let minions = self.st.combat.summon.minions.get(&owner).cloned().unwrap_or_default();
            for guid in minions {
                if let Some(m) = self.find_monster(guid).filter(|&m| self.u(m).ai.is_some()) {
                    self.new_ai_cmd(m, cmd);
                }
            }
        }
        if row.srvoverlay > 0 {
            self.set_unit_overlay(t, row.srvoverlay);
        }
        true
    }

    /// Effect 129 detaches a rider at the target point or attaches to a free living host. Without a
    /// target, teleport to the stored position.
    fn attach_or_detach_from_host(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let state = self.skill_row(skill).aurastate;
        if state < 0 || !self.st.rules.states.valid(state as u32) {
            return false;
        }
        // The target may have left the area since the cast began.
        if self.u(unit).target.is_some_and(|t| self.st.combat.summon.freed.contains(&t)) {
            self.mon_clear_skill_target(unit);
        }
        if let Some(owner) = self.stored_owner(unit) {
            let at = self.target_or_cursor(unit);
            self.mon_relocate(unit, None, at.0, at.1, false);
            self.detach_from_host(unit, owner, skill);
            return true;
        }
        let Some(t) = self.u(unit).target else { return self.teleport_to_stored_position(unit) };
        if self.stored_owner(t).is_some() || self.mode_zero_death(t) {
            return false;
        }
        let (room, (x, y)) = (self.mon_room(t), self.u(t).pos);
        if self.mon_relocate(unit, room, x, y, true) {
            self.attach_to_host(unit, t, skill, level);
            return true;
        }
        false
    }

    /// Read the stored owner link.
    fn stored_owner(&self, unit: UnitId) -> Option<UnitId> {
        crate::monster::ai::AiHost::unit_owner(self, unit)
    }

    fn parasite_and_host(&self, unit: UnitId, host: UnitId) -> bool {
        self.mon_base(unit) == BASE_PARASITE && BASE_HOSTS.contains(&self.mon_base(host))
    }

    #[cfg(test)]
    pub(in crate::monster::live) fn has_imp_rider(&self, host: UnitId) -> bool {
        self.stored_owner(host).is_some_and(|rider| {
            self.stored_owner(rider) == Some(host) && self.parasite_and_host(rider, host)
        })
    }

    /// Set the attachment state, link both owners, arm the recurring active state and switch
    /// the untargetable rider to AI 0x10.
    fn attach_to_host(&mut self, unit: UnitId, host: UnitId, skill: i32, level: i32) {
        if !self.parasite_and_host(unit, host) {
            return;
        }
        if let Some(state) = crate::monster::states::vanilla::attached(self.skill_rows()) {
            self.set_state(unit, state, true);
        }
        self.store_owner(unit, Some(host));
        self.store_owner(host, Some(unit));
        self.remove_kind_arg(unit, skill_druid::EVENT_ACTIVE_STATE, skill);
        self.set_event_kind(unit, skill_druid::EVENT_ACTIVE_STATE, u32::MAX, skill, level);
        super::super::ai_view::clear_unit_flags(self.st, unit, UNITFLAG_TARGET_BITS);
        self.attach_ai(unit, 0x10);
    }

    /// Clear both owners before checking life. A fatal jump leaves the follow timer running
    /// without a host until the unit is freed.
    fn detach_from_host(&mut self, unit: UnitId, host: UnitId, skill: i32) {
        if !self.parasite_and_host(unit, host) {
            return;
        }
        if let Some(state) = crate::monster::states::vanilla::attached(self.skill_rows()) {
            self.set_state(unit, state, false);
        }
        self.store_owner(unit, None);
        self.store_owner(host, None);
        if self.life_percentage(unit) < 10 {
            self.kill_monster_by(unit, None, true);
            return;
        }
        super::super::ai_view::set_unit_flag_bits(self.st, unit, UNITFLAG_TARGET_BITS);
        self.remove_kind_arg(unit, skill_druid::EVENT_ACTIVE_STATE, skill);
        self.attach_ai(unit, 0);
    }

    /// Effect 131 buffs a living target. Transform base class 0x1C5 instead if the roll fails and
    /// the aura state is absent.
    fn conditional_transform_or_buff(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        if row.auratargetstate < 0 || !self.st.rules.states.valid(row.auratargetstate as u32) {
            return false;
        }
        let Some(t) = self.u(unit).target else { return false };
        if self.mode_zero_death(t) {
            return false;
        }
        let mut skip = true;
        if self.u(t).kind == UNIT_MONSTER && self.mon_base(t) == BASE_TRANSFORM_ROLL {
            let chance = self.skill_calc_value(unit, row.calc[0], skill, level);
            skip = (self.um(unit).seed.draw_below(100) as i32) < chance;
        }
        if skip || self.u(t).state(row.auratargetstate as u32) {
            self.apply_aura_buff(unit, t, skill, level, &row);
            return true;
        }
        self.transform_monster_class(unit, t, skill, level, &row);
        true
    }

    /// Apply the aura stats and target state for the calculated duration.
    fn apply_aura_buff(&mut self, unit: UnitId, target: UnitId, skill: i32, level: i32, row: &SkillRow) {
        let duration = self.skill_calc_value(unit, row.auralencalc, skill, level);
        let args = hit::StateArgs {
            unit,
            target,
            skill: skill as u32,
            skill_level: level,
            duration_frames: duration,
            stat: u32::MAX,
            skill_calc: 0,
            state: row.auratargetstate as u32,
        };
        if let Some(index) = self.set_state_with_expiry_list(args, Expire::Default) {
            // The Overseer refreshes its own animation. A walking minion keeps its
            // current speed until its next animation update.
            self.aura_stats_into(unit, target, index, skill, level, row);
            self.reconcile_state_vitals(target);
        }
    }

    /// Advance the summon class by the target's class chain index before transforming it.
    fn transform_monster_class(&mut self, unit: UnitId, target: UnitId, skill: i32, level: i32, row: &SkillRow) {
        let s = self.mon_summon_spawn(unit, false, skill, level);
        if s.class < 0 || self.u(target).kind != UNIT_MONSTER {
            return;
        }
        let class_id = self.u(target).class_id;
        let steps = self.combat_rules().and_then(|r| r.monskill.chain.get(class_id as usize).copied()).unwrap_or(0);
        let upgraded = {
            let mut view = super::super::ai_view::AiView { ctx: self, unit: target };
            let upgraded = crate::monster::ai_act4::monster_class_by_difficulty(&view, s.class, i32::from(steps));
            let id = super::super::ai_view::ai_id(target) as i32;
            crate::monster::ai::AiHost::call(&mut view, B::MonsterTransformMonsterClass, &[id, upgraded, s.mode]);
            upgraded
        };
        self.attach_ai(target, 0xF);
        let change = crate::monster::ai::init_mode_change(s.mode as u32);
        self.lifecycle_transition(target, change, true);
        self.set_state(target, STATE_CHANGE_CLASS, true);
        let (kind, guid) = (self.u(unit).kind, self.u(unit).guid);
        let mut list = StatList::new(0, 0, kind, guid);
        list.state = STATE_CHANGE_CLASS;
        list.set_stat(STAT_SHORT_PARAM1, upgraded, 0);
        self.um(target).states.attach(list);
        if row.sumumod > 0 && row.sumumod < 0x2B {
            self.init_umods(target, row.sumumod as u8, false);
        }
    }

    /// Effect 135 tries the stored point before searching within radius four. Set the spawner as
    /// owner, suppress rewards and apply the overlay.
    fn spawn_minion_from_params(&mut self, unit: UnitId, skill: i32) -> bool {
        if self.mon_current(unit).is_none() {
            return false;
        }
        let (class, x, y, anim_mode) = (self.mon_param(unit, 0), self.mon_param(unit, 1), self.mon_param(unit, 2), self.mon_param(unit, 3));
        let Some(room) = self.st.map.find_better_nearby_room(self.mon_room(unit), x, y) else { return false };
        let room = room as u32;
        let spawned = self
            .spawn_monster_at_room_pos(unit, room, (x, y), class, anim_mode as u32, -1, 0)
            .or_else(|| self.spawn_monster_at_room_pos(unit, room, (x, y), class, anim_mode as u32, 4, 0));
        let Some(m) = spawned else { return false };
        self.st.combat.summon.set_flag(m, super::summon::uflag::NOXP, true);
        self.st.combat.summon.set_flag(m, super::summon::uflag::NOTC, true);
        self.store_owner(m, Some(unit));
        let overlay = self.skill_row(skill).sumoverlay;
        if overlay >= 0 {
            self.set_unit_overlay(m, overlay);
        }
        true
    }
}

#[cfg(test)]
mod directional_missile_aim_tests {
    use super::*;
    use crate::monster::live_tests::kill_award_area;

    fn area() -> crate::monster::live::Area {
        let mut area = kill_award_area();
        let row = SkillRow { srvdofunc: 101, srvmissile: [-1, 0, -1, -1], calc: [-1; 10], delay: -1, global_delay: -1, ..Default::default() };
        let missiles = vec![MissileRow { range: 20, vel: 16, ..Default::default() }];
        area.st.combat.rules = Some(CombatRules { skills: vec![row; 8].into(), missiles: missiles.into(), ..Default::default() });
        area
    }

    #[test]
    fn player_ground_cast_aims_at_the_cursor_not_the_walk_point() {
        for walk in [None, Some((-7, -7))] {
            let mut area = area();
            area.with_ctx(|ctx| {
                let pos = ctx.u(0).pos;
                let cursor = (pos.0 + 6, pos.1 + 2);
                ctx.st.combat.sorc.cursor.insert(0, cursor);
                let room = ctx.st.map.room_at(pos.0, pos.1);
                let path = crate::path::DynamicPath::new_player(pos.0 as u16, pos.1 as u16, room, 2);
                ctx.um(0).path.dynamic = Some(Box::new(path));
                if let Some((dx, dy)) = walk {
                    ctx.um(0).path.dynamic.as_mut().unwrap().target = [(pos.0 + dx) as u16, (pos.1 + dy) as u16];
                }
                ctx.um(0).target = None;
                assert!(ctx.fire_directional_missile(0, 7, 1));
                let aims: Vec<_> = ctx.st.combat.flights.values().map(|f| f.sp1).collect();
                assert_eq!(aims, [cursor], "walk point {walk:?}");
            });
        }
    }

    #[test]
    fn monster_without_a_target_keeps_its_saved_path_aim() {
        let mut area = area();
        area.with_ctx(|ctx| {
            let pos = ctx.u(2).pos;
            let saved = (pos.0 - 5, pos.1 + 3);
            ctx.um(2).target = None;
            ctx.um(2).path.dynamic.as_mut().unwrap().target = [saved.0 as u16, saved.1 as u16];
            ctx.st.combat.sorc.cursor.insert(2, (pos.0 + 9, pos.1));
            assert!(ctx.fire_directional_missile(2, 7, 1));
            assert_eq!(ctx.st.combat.flights.values().map(|f| f.sp1).collect::<Vec<_>>(), [saved]);
        });
    }
}
