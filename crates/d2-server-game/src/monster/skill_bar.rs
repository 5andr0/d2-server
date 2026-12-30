//! Barbarian melee, corpse skills, warcries and movement during Whirlwind, Leap and Leap Attack.

use super::*;
use crate::monster::hit::StateArgs;
use crate::monster::live::{EVENT_AI_THINK, EVENT_REMOVE_STATE};
use crate::monster::states::{Expire, StatList};
use crate::path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK};

/// Skill movement state.
pub(crate) const STATE_SKILL_MOVE: u32 = 18;
/// Terror state and skill applied by Howl.
pub(crate) const STATE_TERROR: u32 = 56;
const SKILL_TERROR: u32 = 77;
/// Corpse visibility and selection states.
pub(crate) const STATE_CORPSE_NODRAW: u32 = 104;
pub(crate) const STATE_CORPSE_NOSELECT: u32 = 118;
/// Stun state.
const STATE_STUNNED_LIST: u32 = 21;
const STATE_HEALTHPOT: u32 = 100;
/// Frenzy stack count.
pub(crate) const STAT_SKILL_FRENZY: u32 = 169;
/// Increased attack speed.
const STAT_ITEM_FASTERATTACKRATE: u32 = 93;
/// Melee weapon item type.
const ITYPE_MELEE_WEAPON: i32 = 46;
/// MonStats2 flag dword bits: `corpseSel`, `small`, `large`, `soft`.
const M2_CORPSE_SEL: u32 = 7;
const M2_SMALL: u32 = 10;
const M2_LARGE: u32 = 11;
const M2_SOFT: u32 = 12;
/// End-of-animation timer kind.
const SET_EVENT_END_ANIM: u8 = EVENT_END_ANIM;

/// Per-skill flags.
pub(crate) mod sflag {
    /// Advance the unit along the skill path.
    pub(crate) const MOVE: u32 = 1;
    /// The path ended.
    pub(crate) const ENDED: u32 = 2;
    /// Leap: the destination is set, the transport path is next.
    pub(crate) const LEAP_DEST: u32 = 0x80;
    /// Leap: the transport path runs.
    pub(crate) const LEAP_FLIGHT: u32 = 0x100;
    /// Leap: landed.
    pub(crate) const LEAP_LANDED: u32 = 0x200;
    /// Leap Attack: the strike after the landing.
    pub(crate) const LEAP_ATTACK: u32 = 0x1000;
    /// Whirlwind: the hit toggle.
    pub(crate) const WHIRL_TOGGLE: u32 = 0x2000;
}

/// Find Potion codes by `act + difficulty * 5`, ordered by healing, mana and rejuvenation.
pub(crate) const POTION_CODES: [[u32; 3]; 15] = [
    [0x2032_7068, 0x2032_706d, 0x2073_7672],
    [0x2033_7068, 0x2033_706d, 0x2073_7672],
    [0x2033_7068, 0x2033_706d, 0x2073_7672],
    [0x2034_7068, 0x2034_706d, 0x206c_7672],
    [0x2034_7068, 0x2034_706d, 0x206c_7672],
    [0x2034_7068, 0x2034_706d, 0x206c_7672],
    [0x2034_7068, 0x2035_706d, 0x206c_7672],
    [0x2035_7068, 0x2035_706d, 0x206c_7672],
    [0x2035_7068, 0x2035_706d, 0x206c_7672],
    [0x2035_7068, 0x2035_706d, 0x206c_7672],
    [0x2035_7068, 0x2035_706d, 0x206c_7672],
    [0x2035_7068, 0x2035_706d, 0x206c_7672],
    [0x2035_7068, 0x2035_706d, 0x206c_7672],
    [0x2035_7068, 0x2035_706d, 0x206c_7672],
    [0x2035_7068, 0x2035_706d, 0x206c_7672],
];

/// The first roll band gives mana, the next rejuvenation and the remainder healing.
pub(crate) fn potion_column(roll: i32, first: i32, second: i32) -> usize {
    if roll < first {
        1
    } else if roll < second + first {
        2
    } else {
        0
    }
}

/// The potion code of an act (0..=4) and difficulty: `None` outside the table.
pub(crate) fn potion_code(act: i32, difficulty: u8, column: usize) -> Option<[u8; 4]> {
    if act as u32 > 4 {
        return None;
    }
    let index = act as usize + usize::from(difficulty) * 5;
    POTION_CODES.get(index).map(|row| row[column].to_le_bytes())
}

/// Use the last matching Find Item tier, defaulting to tier one.
pub(crate) fn find_item_tier(roll: i32, param: &[i32]) -> i32 {
    let (mut tier, mut low, mut high) = (1, 0, 0);
    for (i, &p) in param.iter().take(4).enumerate() {
        high += p;
        if roll >= low && roll < high {
            tier = i as i32 + 1;
        }
        low += p;
    }
    tier
}

/// Weapon attack duration in frames, defaulting to 0x2D without animation data.
pub(crate) fn weapon_attack_frames(frames: i32, anim_speed: i32, ias: i32, rate: i32) -> i32 {
    let speed = (ias + 100 + rate) * anim_speed / 100;
    if frames <= 0 || speed <= 0 {
        return 0x2D;
    }
    (frames << 8) / speed
}

/// Whirlwind hit interval from attack frames, defaulting to ten when unarmed.
pub(crate) fn whirlwind_interval(attack_frames: Option<i32>) -> i32 {
    match attack_frames {
        None => 10,
        Some(f) if f < 0xC => 4,
        Some(f) if f < 0xF => 6,
        Some(f) if f < 0x12 => 8,
        Some(f) if f < 0x14 => 10,
        Some(f) if f < 0x17 => 0xC,
        Some(f) if f >= 0x1A => 0x10,
        Some(_) => 0xE,
    }
}

/// Native Whirlwind uses the first nonzero Attack1 marker, including its zero-based index.
pub(super) fn native_whirlwind_interval(record: Option<&AnimRecord>, rate: i32, ias: i32) -> i32 {
    let Some(record) = record else { return 10 };
    let marker = record.flags.iter().take(record.frames as usize).take_while(|&&flag| flag == 0).count() as i32;
    let rate = rate.wrapping_add(anim::diminished(0, ias)).clamp(15, 175);
    let speed = record.speed.wrapping_mul(rate) / 100;
    if speed <= 0 { 10 } else { (marker << 8) / speed }
}

/// Return this frame's hit count and any change to the next hit frame.
pub(crate) fn whirlwind_hits(expansion: bool, now: i32, param4: i32, interval: i32, dual: bool) -> (i32, Option<i32>) {
    if !expansion {
        return (1, None);
    }
    if param4 == 0 {
        return (1, Some(now + 4));
    }
    if now < param4 {
        return (0, None);
    }
    let mut next = param4 + interval;
    if next < now {
        next = now + interval;
    }
    (if dual { 2 } else { 1 }, Some(next))
}

/// Clamp the landing point to leap range and compute the two sideways alternatives.
pub(crate) fn leap_candidates(src: (i32, i32), target: (i32, i32), range: i32, dist: i32) -> [(i32, i32); 3] {
    let dist = dist.max(1);
    let mut t = target;
    if dist > range {
        t = ((t.0 - src.0) * range / dist + src.0, (t.1 - src.1) * range / dist + src.1);
    }
    let dy = (t.1 - src.1).clamp(-2, 2);
    let dx = (src.0 - t.0).clamp(-2, 2);
    [t, (t.0 + dy, t.1 + dx), (t.0 - dy, t.1 - dx)]
}

/// Aim two cells beyond the target along the approach line.
pub(crate) fn leap_attack_point(unit: (i32, i32), target: (i32, i32), dist: i32) -> Option<(i32, i32)> {
    if dist == 0 {
        return None;
    }
    Some(((target.0 - unit.0) * 2 / dist + target.0, (target.1 - unit.1) * 2 / dist + target.1))
}

/// Barbarian Frenzy, MonFrenzy and BloodLordFrenzy share a start and action in native games.
pub(super) fn native_frenzy(skill: i32, row: &SkillRow) -> bool {
    matches!(skill, 147 | 215 | 328) && row.srvstfunc == 67 && row.srvdofunc == 9
}

fn frenzy_clock(anim: &anim::AnimState) -> (i32, i32) {
    anim.seq.as_ref().map_or((anim.speed, anim.frame_count), |seq| (seq.speed, seq.frame_count))
}

fn frenzy_event(anim: &anim::AnimState, frame: i32) -> u8 {
    match &anim.seq {
        Some(seq) => seq.rows.get(frame as usize).map_or(0, |row| row.event),
        None => anim.record.flags.get(frame as usize).copied().unwrap_or(0),
    }
}

fn frenzy_timers(anim: &anim::AnimState, now: u32, mut offset: i32, mut count: i32, mut set: impl FnMut(u8, u32, i32, i32)) {
    let (speed, total) = frenzy_clock(anim);
    if speed <= 0 {
        set(EVENT_END_ANIM, now.wrapping_add(1), 0, 0);
        return;
    }
    let mut at = now;
    let mut frame = (offset >> 8) + 1;
    while offset + speed < total {
        offset += speed;
        at = at.wrapping_add(1);
        while frame <= offset >> 8 {
            match frenzy_event(anim, frame) {
                kind @ (1 | 2 | 4) => {
                    set(EVENT_MODE_CHANGE, at, i32::from(kind), count);
                    count += 1;
                }
                3 => set(EVENT_MODE_CHANGE, at, 3, 0),
                _ => {}
            }
            frame += 1;
        }
    }
    set(EVENT_END_ANIM, at.wrapping_add(if at == now { 2 } else { 1 }), 0, 0);
}

#[test]
fn native_frenzy_timers_preserve_fraction_and_skip_the_consumed_marker() {
    let mut anim = anim::AnimState::default();
    anim.frame_count = 11 << 8;
    anim.speed = 384;
    anim.record.flags[4] = 1;
    anim.record.flags[6] = 3;
    anim.record.flags[9] = 1;
    let mut events = Vec::new();
    frenzy_timers(&anim, 100, 4 * 256 + 128, 1, |kind, at, arg, data| events.push((kind, at, arg, data)));
    assert_eq!(events, [(EVENT_MODE_CHANGE, 101, 3, 0), (EVENT_MODE_CHANGE, 103, 1, 1), (EVENT_END_ANIM, 105, 0, 0)]);
}

/// New Frenzy stack count.
pub(crate) fn frenzy_stacks(base: i32, level: i32) -> i32 {
    (base + 1).min(level)
}

/// Flags and parameters for one unit's skill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BarbSkill {
    pub(crate) params: [i32; 4],
    pub(crate) flags: u32,
}

/// Barbarian skill events recorded alongside packet output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BarbEvent {
    /// A start (`st`) or do function ran (`ok` its result).
    Skill { frame: u32, unit: UnitId, skill: i32, level: i32, func: i32, ok: bool },
    /// The unit moved along its skill path this frame.
    Move { frame: u32, unit: UnitId, pos: (i32, i32) },
    /// A Leap or Leap Attack landed.
    Land { frame: u32, unit: UnitId, pos: (i32, i32) },
    /// 0xA5 was queued.
    Stop { frame: u32, unit: UnitId, skill: i32 },
    /// A warcry state on a unit from a caster.
    Buff { frame: u32, unit: UnitId, caster: UnitId, state: u32, until: i32 },
    Terror { frame: u32, victim: UnitId, frames: i32 },
    Taunt { frame: u32, victim: UnitId, caster: UnitId },
    Potion { frame: u32, corpse: UnitId, code: [u8; 4] },
    FindItem { frame: u32, corpse: UnitId, tier: i32 },
    Frenzy { frame: u32, unit: UnitId, stacks: i32 },
    Whirl { frame: u32, unit: UnitId, victim: UnitId },
    GrimWard { frame: u32, corpse: UnitId, missile: i32 },
    /// A forced basic attack.
    ForceAttack { frame: u32, unit: UnitId, target: UnitId },
}

/// The per-area Barbarian state.
#[derive(Clone, Debug, Default)]
pub(crate) struct BarbState {
    pub(crate) skills: BTreeMap<(UnitId, i32), BarbSkill>,
    /// Players on a skill path (their area position is the client's).
    pub(crate) moving: BTreeSet<UnitId>,
    /// Players whose skill path ended this frame (written back once).
    pub(crate) moved: BTreeSet<UnitId>,
    pub(crate) log: Vec<BarbEvent>,
}

fn args(id: i32, skill: i32, level: i32, origin: Option<(i32, i32)>, aim: (i32, i32)) -> MissileArgs {
    MissileArgs { id: id as usize, skill, level, origin, aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None }
}

impl Ctx<'_> {
    fn barb_log(&mut self, event: BarbEvent) {
        self.st.combat.barb.log.push(event);
    }

    /// Test melee reach without extra range.
    fn in_melee(&self, unit: UnitId, target: UnitId) -> bool {
        super::super::melee_reach(self, unit, target, 0)
    }

    fn bskill(&self, unit: UnitId, skill: i32) -> BarbSkill {
        self.st.combat.barb.skills.get(&(unit, skill)).copied().unwrap_or_default()
    }

    fn bskill_mut(&mut self, unit: UnitId, skill: i32) -> &mut BarbSkill {
        self.st.combat.barb.skills.entry((unit, skill)).or_default()
    }

    /// Queue the skill stop and record the Barbarian event.
    fn queue_skill_stop(&mut self, unit: UnitId, skill: i32) {
        self.unit_queue_0xa5(unit, skill);
        let frame = self.now();
        self.barb_log(BarbEvent::Stop { frame, unit, skill });
    }

    /// Clear skill movement now and queue the stop for each client receiving this unit's update.
    pub(super) fn unit_queue_0xa5(&mut self, unit: UnitId, skill: i32) {
        self.set_state(unit, STATE_SKILL_MOVE, false);
        let (unit_type, guid) = (self.u(unit).kind as u8, self.u(unit).guid);
        self.queue_message(unit, crate::monster::unit_queue::QueuedMsg::SkillStop { unit_type, guid, skill: skill as u16 });
    }

    /// Clear combat and the active skill, return to neutral, then start a basic attack against
    /// the target. Players use the bow or crossbow record when applicable.
    pub(super) fn force_attack_target(&mut self, unit: UnitId, target: UnitId) -> bool {
        let frame = self.now();
        self.barb_log(BarbEvent::ForceAttack { frame, unit, target });
        match self.u(unit).kind {
            UNIT_PLAYER => {
                let u = self.um(unit);
                u.combat_queue.clear();
                u.mode = pmode::NEUTRAL;
                self.free_temp_lists(unit);
                self.st.combat.current_skill.remove(&unit);
                self.st.combat.ranged.remove(&unit);
                self.st.combat.do_done.remove(&unit);
                if !self.bow_attack_with(unit, target, skill::ATTACK) {
                    self.melee_attack1(unit, target);
                }
            }
            UNIT_MONSTER => {
                self.change_anim_mode(unit, mode::NEUTRAL);
                self.st.combat.current_skill.remove(&unit);
                let change = crate::monster::ai::ModeChange { target: Some(target), ..crate::monster::ai::init_mode_change(mode::ATTACK1) };
                self.lifecycle_transition(unit, change, true);
            }
            _ => {}
        }
        true
    }

    /// Stun only interruptible, non-unique monsters without a boss mark. Refresh an existing
    /// timeout or start a 100-frame stun. Schedule removal and return the monster to neutral
    /// without setting the update flag.
    pub(super) fn apply_stun_state(&mut self, unit: UnitId, state: u32) {
        if self.u(unit).state(STATE_UNINTERRUPTABLE) || self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        if HitHost::check_monster_type(self, unit, 8) || HitHost::unit_is_marked_boss(self, unit) {
            return;
        }
        let now = self.now() as i32;
        match self.u(unit).states.by_state(state) {
            None => {
                let expire = now + 100;
                let (kind, guid) = (self.u(unit).kind, self.u(unit).guid);
                let mut list = StatList::new(2, expire, kind, guid);
                list.state = STATE_STUNNED_LIST;
                list.expire = Expire::Default;
                self.set_event_kind(unit, EVENT_REMOVE_STATE, expire as u32, 0, 0);
                self.um(unit).states.attach(list);
                self.set_state(unit, STATE_STUNNED_LIST, true);
            }
            Some(index) => {
                let expire = now + state as i32;
                self.um(unit).states.lists[index].set_timeout(expire);
                self.set_event_kind(unit, EVENT_REMOVE_STATE, expire as u32, 0, 0);
            }
        }
        let change = crate::monster::ai::init_mode_change(mode::NEUTRAL);
        self.lifecycle_transition(unit, change, true);
        self.um(unit).do_update = false;
    }

    /// Check that the melee overlay is a positive index within the overlay table.
    fn srvoverlay_in_range(&self, overlay: i32) -> bool {
        let count = self.st.combat.rules.as_ref().and_then(|r| r.overlay_count).unwrap_or(u32::MAX);
        overlay > 0 && overlay as u32 <= count
    }

    /// Toggle interruption protection.
    fn set_uninterruptable(&mut self, unit: UnitId, on: bool) {
        self.set_state(unit, STATE_UNINTERRUPTABLE, on);
    }

    /// Resolve a lethal hit deferred during the native movement skill.
    fn finish_skill_movement(&mut self, unit: UnitId, skill: i32) {
        if self.st.rules.native_d2r && self.u(unit).kind == UNIT_MONSTER && self.u(unit).state(STATE_DEATH_DELAY)
            && matches!(self.skill_row(skill).srvdofunc, 168 | 170)
        {
            self.set_uninterruptable_state(unit, false);
        } else {
            self.set_uninterruptable(unit, false);
        }
        self.queue_skill_stop(unit, skill);
    }

    /// Test the line of sight using the supplied collision mask.
    pub(super) fn line_of_sight_in(&self, room: Option<crate::path::RoomId>, from: (i32, i32), to: (i32, i32), mask: u32) -> bool {
        let mut end = to;
        !crate::path::test_line(&self.st.map, room, from, &mut end, mask)
    }

    /// Create the player's area path at its current cell on first use.
    fn ensure_player_path(&mut self, unit: UnitId) {
        if self.u(unit).path.dynamic.is_some() {
            return;
        }
        let u = self.u(unit);
        let (x, y, room) = (u.pos.0 as u16, u.pos.1 as u16, self.st.map.room_at(u.pos.0, u.pos.1));
        let path = DynamicPath::new_player(x, y, room, 2);
        self.um(unit).path.dynamic = Some(Box::new(path));
    }

    /// Fixed-point walk speed from class or monster stats, defaulting to 0x600.
    pub(super) fn walk_velocity(&self, unit: UnitId) -> i32 {
        if self.u(unit).kind == UNIT_MONSTER {
            return i32::from(self.st.class_rules(unit).class.velocity) << 8;
        }
        let class = self.u(unit).class;
        self.combat_rules().and_then(|r| r.classes.get(class as usize)).map_or(0x600, |c| c.walk_velocity << 8)
    }

    fn run_velocity(&self, unit: UnitId) -> i32 {
        if self.u(unit).kind == UNIT_MONSTER {
            return i32::from(self.st.class_rules(unit).class.run) << 8;
        }
        let class = self.u(unit).class;
        self.combat_rules().and_then(|r| r.classes.get(class as usize)).map_or(0x900, |c| c.run_velocity << 8)
    }

    /// A selectable corpse requires dead mode, `corpseSel`, grounded (not airborne), and no active `udead` state.
    pub(super) fn selectable_corpse(&self, unit: UnitId) -> bool {
        let u = self.u(unit);
        u.kind == UNIT_MONSTER
            && u.mode == mode::DEAD
            && !u.airborne
            && !self.has_udead_state(unit)
            && self.st.class_rules(unit).class.flag2(M2_CORPSE_SEL)
    }

    /// Only selectable corpses of soft monsters can be revived.
    fn revivable_corpse(&self, unit: UnitId) -> bool {
        self.selectable_corpse(unit) && self.st.class_rules(unit).class.flag2(M2_SOFT)
    }

    /// Apply the strike flags and class before the damage bonus, elemental conversion and event
    /// damage.
    fn strike_bonus(&mut self, unit: UnitId, damage: &mut Damage, skill_id: i32, level: i32, row: &SkillRow) {
        damage.result_flags |= row.result_flags as u16;
        damage.hit_flags |= row.hit_flags;
        if row.hit_class != 0 {
            damage.hit_class = row.hit_class;
        }
        self.skill_hit_bonus(unit, damage, skill_id, level, row);
    }

    fn src_dam(row: &SkillRow) -> u8 {
        if row.src_dam == 0 { 0x80 } else { row.src_dam as u8 }
    }

    fn hit_check(&mut self, unit: UnitId, target: UnitId, skill_id: i32, level: i32) -> u16 {
        let tohit = self.skill_calc(unit, |c| c.calc_to_hit(skill_id, level));
        let expansion = i32::from(self.st.rules.expansion);
        hit::calculate_hit_check(self, unit, target, tohit, 0, expansion)
    }

    /// A new flags-4 list on the unit (freed on the next mode change).
    fn temp_list(&mut self, unit: UnitId, state: u32) -> usize {
        let (kind, guid) = (self.u(unit).kind, self.u(unit).guid);
        let mut list = StatList::new(4, 0, kind, guid);
        list.state = state;
        list.expire = Expire::Default;
        self.um(unit).states.attach(list);
        self.u(unit).states.lists.len() - 1
    }

    /// Attach a temporary attack rate bonus and immediately refresh animation speed.
    pub(crate) fn apply_attack_rate_buff(&mut self, unit: UnitId, rate: i32) {
        let index = self.temp_list(unit, 0);
        self.um(unit).states.lists[index].set_stat(stat::ATTACKRATE, rate, 0);
        self.update_anim_speed(unit);
    }

    /// Mode changes remove all flags-4 lists and their states.
    pub(in crate::monster::live) fn free_temp_lists(&mut self, unit: UnitId) {
        while let Some(index) = self.u(unit).states.lists.iter().position(|l| l.flags & 4 != 0) {
            let list = self.um(unit).states.lists.remove(index);
            item_events::sync_state_item_events(self.st, unit, list.stat_ids());
            if list.state != 0 {
                self.set_state(unit, list.state, false);
            }
        }
    }

    /// The unit used for aura calculations also gets the animation refresh, even
    /// when another unit owns the stat list.
    pub(super) fn aura_stats_into(&mut self, calc: UnitId, owner: UnitId, index: usize, skill_id: i32, level: i32, row: &SkillRow) {
        for k in 0..6 {
            let id = row.aurastat[k];
            if id < 0 {
                continue;
            }
            let value = self.skill_calc_value(calc, row.aurastatcalc[k], skill_id, level);
            if value == 0 {
                continue;
            }
            let list = &mut self.um(owner).states.lists[index];
            list.set_stat(id as u32, value, 0);
            if id as u32 == stat::ATTACKRATE {
                list.set_stat(stat::OTHER_ANIMRATE, value, 0);
            }
        }
        item_events::sync_state_item_events(self.st, owner, row.aurastat);
        self.update_anim_speed(calc);
    }

    /// The left skill starts on a corpse (start functions 33 and 34: Find Potion, Find Item,
    /// Grim Ward; 15, 17 and 21: Raise Skeleton / Mage, Corpse and Poison Explosion, Revive),
    /// so a dead target does not end the request.
    pub(crate) fn corpse_skill_selected_hand(&self, player: UnitId, left: bool) -> bool {
        let selected = if left { self.st.combat.left_skill.get(&player) } else { self.st.combat.right_skill.get(&player) };
        let Some(&skill_id) = selected else { return false };
        self.combat_rules().is_some() && matches!(self.skill_row(skill_id).srvstfunc, 15 | 17 | 21 | 33 | 34)
    }

    // ---- start functions ----

    /// Double Swing shares its native start slot with other weapon skills.
    pub(super) fn native_double_swing(&self, row: &SkillRow) -> bool {
        self.st.rules.native_d2r && row.srvstfunc == 68 && row.srvdofunc == 70
    }

    /// Sequence timing and the start handler share one temporary attack-rate list.
    /// The next mode change removes it, including when a cast is cancelled.
    pub(super) fn ensure_sequence_rate(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        let caster = self.u(player);
        if caster.states.lists.iter().any(|list| list.state == 0 && list.owner_guid == caster.guid && list.skill == skill_id as u32) {
            return;
        }
        let rate = self.skill_calc_value(player, row.calc[2], skill_id, level);
        self.sequence_rate(player, skill_id, level, rate);
    }

    pub(super) fn sequence_rate(&mut self, player: UnitId, skill_id: i32, level: i32, rate: i32) {
        let index = self.temp_list(player, 0);
        let list = &mut self.um(player).states.lists[index];
        list.skill = skill_id as u32;
        list.skill_level = level;
        list.set_stat(stat::ATTACKRATE, rate, 0);
    }

    /// Dispatch Barbarian skill starts.
    pub(super) fn bar_start(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        if matches!(row.srvdofunc, 168 | 170) && !(row.native && self.st.rules.native_d2r) {
            return false;
        }
        let ok = match row.srvstfunc {
            67 => {
                if self.st.combat.current_skill.get(&player) != Some(&skill_id) {
                    return false;
                }
                // A new sequence resets progress and swing count, keeping the timed aura.
                self.bskill_mut(player, skill_id).params[..2].fill(0);
                let tracked = self.u(player).target.and_then(|id| self.u(id).path_target_ref());
                if let Some(path) = self.um(player).path.dynamic.as_mut() {
                    path.set_target(tracked);
                }
                true
            }
            32 => match self.strike_with_aura_state(player, skill_id, level, &row) {
                Some((target, result)) => {
                    // Smite and Conversion record their strikes with the Paladin events.
                    let frame = self.now();
                    self.st.combat.pal.log.push(super::skill_pal::PalEvent::Strike { frame, unit: player, skill: skill_id, target, result });
                    true
                }
                None => false,
            },
            33 => match self.get_target_ex(player) {
                Some(t) => self.revivable_corpse(t) && !self.u(t).state(STATE_CORPSE_NOSELECT),
                None => false,
            },
            34 => self.get_target_ex(player).is_some_and(|t| self.selectable_corpse(t)),
            38 => self.whirlwind_start(player, skill_id, level, &row),
            39 => self.berserk(player, skill_id, level, &row),
            40 => self.leap_start(player, skill_id, level, &row),
            41 => self.leap_attack_start(player, skill_id, &row),
            68 if self.native_double_swing(&row) => {
                self.ensure_sequence_rate(player, skill_id, level, &row);
                true
            }
            _ => true,
        };
        let frame = self.now();
        self.barb_log(BarbEvent::Skill { frame, unit: player, skill: skill_id, level, func: row.srvstfunc, ok });
        ok
    }

    /// Start a strike outside town. Apply the attack rate bonus before the hit check, queue
    /// damage including the fixed-point physical bonus, then attach the temporary aura. Return
    /// the target and result flags.
    pub(super) fn strike_with_aura_state(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> Option<(UnitId, u16)> {
        let target = self.u(player).target?;
        if self.unit_in_town(target) {
            return None;
        }
        if !self.native_double_swing(row) {
            let rate = self.skill_calc_value(player, row.calc[2], skill_id, level);
            self.apply_attack_rate_buff(player, rate);
        }
        let mut damage = Damage { result_flags: self.hit_check(player, target, skill_id, level), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            self.strike_bonus(player, &mut damage, skill_id, level, row);
        }
        self.calculate_and_apply_damage(player, target, &mut damage, Self::src_dam(row));
        let extra = self.skill_calc_value(player, row.calc[1], skill_id, level);
        if let Some(entry) = self.um(player).combat_queue.iter_mut().find(|e| e.target == target) {
            entry.damage.phys = entry.damage.phys.wrapping_add(extra << 8);
        }
        if row.aurastate >= 0 {
            let state = row.aurastate as u32;
            let index = match self.u(player).states.by_state(state) {
                Some(i) => i,
                None => self.temp_list(player, state),
            };
            self.set_state(player, state, true);
            self.aura_stats_into(player, player, index, skill_id, level, row);
        }
        Some((target, damage.result_flags))
    }

    /// st 39 `Berserk`: the strike with the hit bonus, the damage; the aura state for `calc[1]`
    /// frames (`now + 10` when not later) with its aura stats.
    fn berserk(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.u(player).target else { return false };
        let mut damage = Damage { result_flags: self.hit_check(player, target, skill_id, level), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            self.strike_bonus(player, &mut damage, skill_id, level, row);
        }
        self.calculate_and_apply_damage(player, target, &mut damage, Self::src_dam(row));
        if row.aurastate < 0 {
            return true;
        }
        let now = self.now() as i32;
        let mut expire = now + self.skill_calc_value(player, row.calc[1], skill_id, level);
        if expire <= now {
            expire = now + 10;
        }
        let index = self.timed_list(player, player, row.aurastate as u32, expire);
        self.um(player).states.lists[index].set_timeout(expire);
        self.set_event_kind(player, EVENT_REMOVE_STATE, expire as u32, 0, 0);
        self.aura_stats_into(player, player, index, skill_id, level, row);
        true
    }

    /// The state's list on `unit`, else a new timed one (flags 2, default expire) owned by
    /// `owner` with the state on.
    fn timed_list(&mut self, unit: UnitId, owner: UnitId, state: u32, expire: i32) -> usize {
        if let Some(index) = self.u(unit).states.by_state(state) {
            return index;
        }
        let (kind, guid) = (self.u(owner).kind, self.u(owner).guid);
        let mut list = StatList::new(2, expire, kind, guid);
        list.state = state;
        list.expire = Expire::Default;
        self.um(unit).states.attach(list);
        self.set_state(unit, state, true);
        self.u(unit).states.lists.len() - 1
    }

    /// Whirlwind requires a destination and no active Inferno. A target already in reach triggers
    /// a stop and basic attack. Otherwise reserve the endpoint, move at walk speed without
    /// interruption and apply the timed aura.
    fn whirlwind_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let aim = self.target_or_cursor(player);
        if aim.0 == 0 || aim.1 == 0 {
            self.queue_skill_stop(player, skill_id);
            return false;
        }
        if self.u(player).state(skill_sor::STATE_INFERNO) {
            return false;
        }
        if let Some(t) = self.u(player).target
            && self.in_melee(player, t)
        {
            self.queue_skill_stop(player, skill_id);
            return self.force_attack_target(player, t);
        }
        // Players 0x1C09 and collision type 0x80; monsters 0x3C01 and 0x100.
        let is_player = self.u(player).kind == UNIT_PLAYER;
        let (restore_mask, collide) = if is_player { (PLAYER_MOVE_MASK, crate::path::COLLIDE_PLAYER) } else { (0x3C01, crate::path::COLLIDE_MONSTER) };
        if is_player {
            self.ensure_player_path(player);
        } else if self.u(player).path.dynamic.is_none() {
            self.queue_skill_stop(player, skill_id);
            return false;
        }
        let velocity = self.walk_velocity(player);
        {
            let path = self.um(player).path.dynamic.as_mut().expect("player path");
            path.set_target(None);
            path.set_sp1(aim.0 as u16, aim.1 as u16);
            path.move_test_mask = 0xC01;
            path.set_path_type(7);
        }
        let points = super::super::with_dynamic_path(self.st, player, |path, env| path.calculate_path(env, false));
        if points <= 0 {
            self.queue_skill_stop(player, skill_id);
            if let Some(path) = self.um(player).path.dynamic.as_mut() {
                path.move_test_mask = restore_mask;
            }
            return false;
        }
        let (fx, fy, room, pattern) = {
            let path = self.um(player).path.dynamic.as_mut().expect("player path");
            path.set_velocities(velocity);
            path.move_test_mask = 0x401;
            let [fx, fy] = path.path_points[(points - 1) as usize];
            (i32::from(fx), i32::from(fy), path.room, path.collision_pattern)
        };
        self.st.map.add_type(room, fx, fy, pattern, collide);
        self.set_uninterruptable(player, true);
        self.set_state(player, STATE_SKILL_MOVE, true);
        *self.bskill_mut(player, skill_id) = BarbSkill { params: [fx, fy, -1, 0], flags: sflag::MOVE };
        self.st.combat.barb.moving.insert(player);
        if row.aurastate < 0 {
            return true;
        }
        self.update_state_group(player, row.aurastate, false);
        let Some(index) = self.skill_state(player, player, skill_id, level, row) else { return false };
        self.set_aura_stats(player, index, skill_id, level, row);
        let index = self.u(player).states.by_state(row.aurastate as u32).unwrap_or(index);
        self.set_passive_stats(player, index, skill_id, level, row);
        self.set_aura_events(player, skill_id, level, row);
        self.toggle_gfx(player, row.aurastate as u32);
        if is_player && skill_id == 151 && self.st.rules.native_d2r && row.native {
            for delay in [1, 2] {
                self.set_event_kind(player, EVENT_MODE_CHANGE, self.now().wrapping_add(delay), 4, 0);
            }
        }
        true
    }

    /// Losing the last equipment grant stops the active player-owned skill before removal.
    pub(crate) fn stop_granted_skill(&mut self, unit: UnitId, skill: i32) {
        if self.skill_row(skill).srvstopfunc != 1 {
            return;
        }
        let spin = self.bskill(unit, skill);
        if spin.flags & sflag::MOVE != 0 {
            self.whirlwind_deactivate(unit, skill, (spin.params[0], spin.params[1]));
        }
    }

    /// A monster can select its next skill before leaving the old mode. Find
    /// the running spin by its movement flag even if the selection changed.
    pub(super) fn stop_monster_whirlwind(&mut self, unit: UnitId) {
        if !self.st.combat.barb.moving.contains(&unit) {
            return;
        }
        let spin = self.st.combat.barb.skills.range((unit, i32::MIN)..=(unit, i32::MAX))
            .find(|&(&(_, skill), state)| state.flags & sflag::MOVE != 0 && self.skill_row(skill).srvstopfunc == 1);
        if let Some((&(_, skill), state)) = spin {
            let [x, y, ..] = state.params;
            self.whirlwind_deactivate(unit, skill, (x, y));
        }
    }

    /// Stop the skill, release the endpoint, restore collision and interruptibility and remove
    /// the aura.
    fn whirlwind_deactivate(&mut self, player: UnitId, skill_id: i32, at: (i32, i32)) {
        self.bskill_mut(player, skill_id).flags = 0;
        self.finish_skill_movement(player, skill_id);
        let is_player = self.u(player).kind == UNIT_PLAYER;
        let (mask, collide) = if is_player { (PLAYER_MOVE_MASK, crate::path::COLLIDE_PLAYER) } else { (0x3C01, crate::path::COLLIDE_MONSTER) };
        let st = &mut *self.st;
        if let Some(path) = st.units[player as usize].path.dynamic.as_mut() {
            if at.0 != 0 && at.1 != 0 {
                st.map.remove_type(path.room, at.0, at.1, path.collision_pattern, collide);
            }
            path.change_collision_type(&mut st.map, collide);
            path.move_test_mask = mask;
        } else {
            return;
        }
        self.stop_moving(player);
        let row = self.skill_row(skill_id);
        if row.aurastate < 0 {
            return;
        }
        self.set_state(player, row.aurastate as u32, false);
        if let Some(index) = self.u(player).states.by_state(row.aurastate as u32) {
            self.remove_stat_list(player, index);
        }
    }

    fn stop_moving(&mut self, player: UnitId) {
        if self.st.combat.barb.moving.remove(&player) {
            self.st.combat.barb.moved.insert(player);
        }
    }

    /// Reserve a valid landing cell and prevent interruption. Town landings require the skill's
    /// town flag. Monsters use [`Ctx::monster_leap_start`] to leap past their targets.
    fn leap_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if self.u(player).kind == UNIT_MONSTER {
            return self.monster_leap_start(player, skill_id);
        }
        let aim = self.target_or_cursor(player);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let Some(room) = self.room_near(player, aim) else { return false };
        if (row.flags >> 8) & 1 == 0 && self.st.map.room_in_town(Some(room)) {
            return false;
        }
        let Some(dest) = self.find_valid_leap_target(player, skill_id, level, row, aim) else { return false };
        self.reserve_and_flag(player, skill_id, dest, [dest.0, dest.1, 0, 0], sflag::LEAP_DEST);
        true
    }

    /// Resolve the monster's initial strike before leaping. If it survives, look for a free cell
    /// at `2 * target - unit` or the cast point. Reserve it and store the destination and target
    /// separately.
    fn monster_leap_start(&mut self, unit: UnitId, skill_id: i32) -> bool {
        let target = self.live_target(unit);
        let mut params = self.bskill(unit, skill_id).params;
        let dest = match target {
            Some(t) => {
                self.recalculate_combat_stats(unit, mode::ATTACK1);
                self.process_skill_cast(unit);
                params[2] = self.u(t).kind as i32;
                params[3] = self.u(t).guid as i32;
                if self.mode_zero_death(unit) {
                    return false;
                }
                let (tp, up) = (self.u(t).pos, self.u(unit).pos);
                (tp.0 * 2 - up.0, tp.1 * 2 - up.1)
            }
            None => {
                let aim = self.target_or_cursor(unit);
                if aim.0 == 0 || aim.1 == 0 {
                    self.st.combat.current_skill.remove(&unit);
                    return false;
                }
                params[3] = -1;
                aim
            }
        };
        let size = super::super::size_x(self.st, self.u(unit));
        let room = self.unit_map_room(unit);
        let mut point = [dest.0, dest.1];
        if crate::world::free_coords::with_neighbour_rooms(&self.st.map, room, &mut point, size, 0x3C01, false).is_none() {
            self.st.combat.current_skill.remove(&unit);
            return false;
        }
        let dest = (point[0], point[1]);
        params[0] = dest.0;
        params[1] = dest.1;
        if let Some(t) = target {
            params[2] = self.u(t).kind as i32;
            params[3] = self.u(t).guid as i32;
        }
        self.reserve_and_flag(unit, skill_id, dest, params, sflag::LEAP_DEST);
        true
    }

    fn reserve_and_flag(&mut self, player: UnitId, skill_id: i32, dest: (i32, i32), params: [i32; 4], flags: u32) {
        let room = self.room_near(player, dest);
        let pattern = self.u(player).path.dynamic.as_ref().map_or(PATTERN_SMALL_UNIT, |path| path.collision_pattern);
        self.st.map.add_type(room, dest.0, dest.1, pattern, crate::path::COLLIDE_PLAYER);
        self.set_uninterruptable(player, true);
        self.set_state(player, STATE_SKILL_MOVE, true);
        *self.bskill_mut(player, skill_id) = BarbSkill { params, flags };
    }

    /// Try [`leap_candidates`] in order. Require a free footprint within aura range and a clear
    /// line of sight under mask 0x804.
    fn find_valid_leap_target(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow, aim: (i32, i32)) -> Option<(i32, i32)> {
        let src = self.u(player).pos;
        let range = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        let dist = skill_sor::distance_to_xy(src, aim);
        let size = super::super::size_x(self.st, self.u(player));
        let unit_room = self.unit_map_room(player);
        for candidate in leap_candidates(src, aim, range, dist) {
            let near = self.st.map.find_better_nearby_room(unit_room, candidate.0, candidate.1);
            let mut point = [candidate.0, candidate.1];
            let Some(room) = crate::world::free_coords::with_neighbour_rooms(&self.st.map, near, &mut point, size, PLAYER_MOVE_MASK, true) else {
                continue;
            };
            let cell = (point[0], point[1]);
            if self.st.map.block_player_type(Some(room), cell.0, cell.1, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK) {
                continue;
            }
            if !self.line_of_sight_in(Some(room), src, cell, 0x804) {
                continue;
            }
            if skill_sor::distance_to_xy(src, cell) <= range {
                return Some(cell);
            }
        }
        None
    }

    /// Leap Attack prefers two cells past the target, falling back to a free cell near it.
    /// Require line of sight outside town and retain the target for the landing strike.
    fn leap_attack_start(&mut self, player: UnitId, skill_id: i32, row: &SkillRow) -> bool {
        let target = self.get_target_ex(player);
        match self.find_teleport_position(player, target) {
            Some(dest) => {
                let (kind, guid) = target.map_or((6, -1), |t| (self.u(t).kind as i32, self.u(t).guid as i32));
                self.reserve_and_flag(player, skill_id, dest, [dest.0, dest.1, kind, guid], sflag::LEAP_ATTACK | sflag::LEAP_DEST);
                // An uninterruptible target already fails the stun check.
                if let Some(t) = target
                    && self.u(t).state(STATE_UNINTERRUPTABLE)
                {
                    self.apply_stun_state(t, STATE_HEALTHPOT);
                }
                // Korlic starts moving before his first sequence marker.
                if row.srvdofunc == 170 && self.u(player).kind == UNIT_MONSTER {
                    return self.init_transport_path(player, skill_id);
                }
                true
            }
            None => match target {
                Some(t) if self.in_melee(player, t) => self.force_attack_target(player, t),
                _ => false,
            },
        }
    }

    fn find_teleport_position(&self, player: UnitId, target: Option<UnitId>) -> Option<(i32, i32)> {
        if target.is_some_and(|t| self.in_melee(player, t)) {
            return None;
        }
        let unit = self.u(player).pos;
        let t = target.map_or_else(|| self.saved_cast_point(player), |t| self.u(t).pos);
        if t.0 == 0 || t.1 == 0 {
            return None;
        }
        let mut p = leap_attack_point(unit, t, skill_sor::distance_to_xy(unit, t))?;
        let mut room = Some(self.unit_map_room(player)?);
        if self.st.map.block_player_type(room, p.0, p.1, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK) {
            // Search from the target cell using the player's footprint and collision mask.
            let size = super::super::size_x(self.st, self.u(player));
            let mut point = [t.0, t.1];
            room = Some(crate::world::free_coords::with_neighbour_rooms(&self.st.map, room, &mut point, size, PLAYER_MOVE_MASK, false)?);
            p = (point[0], point[1]);
        }
        if !self.line_of_sight_in(room, unit, p, 0x804) {
            return None;
        }
        let dest_room = self.room_near(player, p)?;
        if self.st.map.room_in_town(Some(dest_room)) {
            return None;
        }
        Some(p)
    }

    // ---- do functions ----

    /// Dispatch Barbarian skill effects, including the native movement variants.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn bar_do(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let func = self.skill_row(skill_id).srvdofunc;
        self.bar_do_func(player, skill_id, level, func)
    }

    /// Dispatch a specific Barbarian effect function (used by `dispatch_srvdofunc` and charge releases).
    pub(super) fn bar_do_func(&mut self, player: UnitId, skill_id: i32, level: i32, func: i32) -> bool {
        let row = self.skill_row(skill_id);
        let ok = match func {
            9 => self.frenzy(player, skill_id, level, &row),
            68 => self.war_cry(player, skill_id, level, &row),
            69 => self.find_potion(player, skill_id, level, &row),
            70 => self.double_swing(player, skill_id, level, &row),
            71 => self.taunt(player, skill_id, level, &row),
            72 => self.find_item(player, skill_id, level, &row),
            74 => self.double_throw(player, skill_id, level, &row),
            75 => self.grim_ward(player, skill_id, level, &row),
            76 => self.whirlwind(player, skill_id, level, &row),
            77 => self.leap(player, skill_id, level, &row),
            78 => self.leap_attack(player, skill_id, level, &row),
            168 if row.native && self.st.rules.native_d2r => {
                // Every action consumes the chance draw, even before escalation.
                let chance = self.skill_calc_value(player, row.calc[2], skill_id, level);
                if (self.um(player).seed.draw_below(100) as i32) < chance {
                    let effect = self.skill_calc_value(player, row.calc[5], skill_id, level);
                    let rank = self.skill_calc_value(player, row.calc[1], skill_id, level);
                    self.colossal_cast(player, effect, rank);
                }
                let ok = self.whirlwind(player, skill_id, level, &row);
                if self.bskill(player, skill_id).flags & sflag::MOVE == 0 {
                    self.st.combat.do_done.insert(player);
                }
                ok
            }
            170 if row.native && self.st.rules.native_d2r => {
                // The follow-up also runs on flight checks and failed strikes.
                let ok = self.leap_attack(player, skill_id, level, &row);
                let effect = self.skill_calc_value(player, row.calc[4], skill_id, level);
                if effect > 0 {
                    let rank = self.skill_calc_value(player, row.calc[5], skill_id, level);
                    self.colossal_cast(player, effect, rank);
                }
                ok
            }
            _ => false,
        };
        let frame = self.now();
        self.barb_log(BarbEvent::Skill { frame, unit: player, skill: skill_id, level, func, ok });
        ok
    }

    /// On a successful strike, calculate the timed target aura using the target's stats. Apply
    /// the caster's temporary aura before resolving the queued hit.
    pub(super) fn generic_melee_hit(&mut self, player: UnitId, skill_id: i32, level: i32) {
        let row = self.skill_row(skill_id);
        // Impale's target slow follows the impact range check. Leaving reach
        // consumes the queued strike without applying its target effects.
        if self.st.rules.native_d2r && row.native && row.srvstfunc == 7 {
            self.st.combat.do_done.insert(player);
            if let Some(t) = self.get_target_ex(player)
                && self.resolve_combat_queue_entry(player, t)
                && self.get_target_ex(player) == Some(t)
            {
                if self.srvoverlay_in_range(row.srvoverlay) {
                    self.set_unit_overlay(t, row.srvoverlay);
                }
                if row.auratargetstate >= 0 {
                    self.melee_target_aura(player, t, skill_id, level, &row);
                }
            }
            return;
        }
        // Bash queues its hit at startup. A target that left before the marker
        // cannot receive that hit, even if its slot still holds the same GUID.
        let target = if skill_id == 126 && !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER {
            self.get_target_ex(player)
        } else {
            self.u(player).target
        };
        // srvoverlay (1 to the Overlay.txt count) on a target whose queued entry hit; no
        // target or no entry ends the do function.
        if self.srvoverlay_in_range(row.srvoverlay) {
            let Some(t) = target else { return };
            let Some(entry) = self.u(player).combat_queue.iter().find(|e| e.target == t) else { return };
            if entry.damage.result_flags & 1 != 0 {
                self.set_unit_overlay(t, row.srvoverlay);
            }
        }
        if row.auratargetstate >= 0
            && let Some(t) = target
        {
            let Some(entry) = self.u(player).combat_queue.iter().find(|e| e.target == t) else { return };
            if entry.damage.result_flags & 1 != 0 {
                self.melee_target_aura(player, t, skill_id, level, &row);
            }
        }
        if row.aurastate > 0 {
            let state = row.aurastate as u32;
            let index = match self.u(player).states.by_state(state) {
                Some(i) => i,
                None => self.temp_list(player, state),
            };
            self.set_state(player, state, true);
            self.aura_stats_into(player, player, index, skill_id, level, &row);
        }
        self.st.combat.do_done.insert(player);
        if let Some(t) = target {
            self.process_combat_queue_entry(player, t);
        }
    }

    fn melee_target_aura(&mut self, player: UnitId, target: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        let state = row.auratargetstate as u32;
        let now = self.now() as i32;
        let expire = now + self.skill_calc_value(player, row.auralencalc, skill_id, level).max(1);
        let index = self.timed_list(target, target, state, expire);
        self.set_event_kind(target, EVENT_REMOVE_STATE, expire as u32, 0, 0);
        self.aura_stats_into(target, target, index, skill_id, level, row);
    }

    /// Emit a 64-point missile ring before applying the warcry to the caster.
    fn war_cry(&mut self, player: UnitId, skill_id: i32, level: i32, _row: &SkillRow) -> bool {
        self.st.combat.do_done.insert(player);
        let missile = self.charge_up_missile(player, skill_id);
        if missile < 0 {
            return false;
        }
        let at = self.u(player).pos;
        for k in 0..64 {
            let aim = (at.0 + missile_fns::SPREAD_X[k], at.1 + missile_fns::SPREAD_Y[k]);
            self.creating_missile(player, &args(missile, skill_id, level, Some(at), aim));
        }
        self.apply_war_cry_buff(player, player, skill_id, level);
        if skill_id == i32::from(d2_server_drlg::ragdoll_mod::SKILL_WAR_CRY)
            && d2_server_drlg::ragdoll_mod::is_ragdoll_active()
        {
            d2_server_drlg::ragdoll_mod::record_ragdoll_blast(
                d2_server_drlg::ragdoll_mod::RagdollBlast {
                    origin_x: at.0,
                    origin_y: at.1,
                    skill_id: d2_server_drlg::ragdoll_mod::SKILL_WAR_CRY,
                    radius: 6,
                    exclude_corpse_id: None,
                },
            );
        }
        true
    }

    /// Apply the caster's timed warcry stats, refresh graphics and expiry, then update passives
    /// and pets.
    pub(crate) fn apply_war_cry_buff(&mut self, unit: UnitId, caster: UnitId, skill_id: i32, level: i32) {
        let row = self.skill_row(skill_id);
        if row.aurastate < 0 {
            return;
        }
        let state = row.aurastate as u32;
        let expire = self.now() as i32 + self.skill_calc_value(caster, row.auralencalc, skill_id, level);
        let index = self.timed_list(unit, caster, state, expire);
        self.toggle_gfx(unit, state);
        self.um(unit).states.lists[index].set_timeout(expire);
        self.set_event_kind(unit, EVENT_REMOVE_STATE, expire as u32, 0, 0);
        self.aura_stats_into(caster, unit, index, skill_id, level, &row);
        self.update_passives_and_pets(unit);
        let frame = self.now();
        self.barb_log(BarbEvent::Buff { frame, unit, caster, state, until: expire });
    }

    /// Mark a revivable corpse as used before rolling for a potion based on act and difficulty.
    fn find_potion(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(corpse) = self.get_target_ex(player) else { return false };
        if !self.revivable_corpse(corpse) || self.u(corpse).state(STATE_CORPSE_NOSELECT) {
            return false;
        }
        self.set_state(corpse, STATE_CORPSE_NOSELECT, true);
        let chance = self.skill_calc_value(player, row.calc[0], skill_id, level);
        if ((self.um(player).seed.draw() % 100) as i32) >= chance {
            return true;
        }
        let Some(room) = self.u(player).room else { return true };
        let act = super::super::room_level(self.st, room)
            .or_else(|| self.st.quests.as_ref()?.room_levels.get(&room).copied())
            .map(death_tail::act_of_level)
            .unwrap_or_else(|| i32::from(self.st.map.room_act(room as usize)));
        if !(0..=4).contains(&act) {
            return true;
        }
        let roll = (self.um(player).seed.draw() % 100) as i32;
        let column = potion_column(roll, row.param[2], row.param[3]);
        let Some(code) = potion_code(act, self.st.rules.difficulty, column) else { return true };
        self.drop_found_potion(corpse, code);
        let frame = self.now();
        self.barb_log(BarbEvent::Potion { frame, corpse, code });
        true
    }

    /// The caster determines the potion code. The corpse supplies its location and item level.
    fn drop_found_potion(&mut self, corpse: UnitId, code: [u8; 4]) {
        use crate::item::{drop::quality, generate, ground::GroundItem};

        let source = &self.st.units[corpse as usize];
        let Some(room) = source.room else { return };
        let Some(loot) = self.st.loot.as_mut() else { return };
        let Some(class) = loot.data.tables.class_from_code(u32::from_le_bytes(code)) else { return };
        let Some((room, pos)) = loot.find_best_spot(&self.st.map, Some(room), source.pos) else { return };
        let rules = &self.st.rules;
        let ctx = generate::drop_context(class, quality::NORMAL, -1, 0, source.class_id, source.stat(stat::LEVEL), pos, rules.expansion, rules.difficulty);
        let Some(item) = loot.generate_ground_item(&ctx) else { return };
        for step in &item.unported {
            loot.unported.push((item.guid, step));
        }
        loot.put_on_ground(&mut self.st.map, GroundItem::new(item, Some(room)));
    }

    /// Consume a selectable corpse before the success roll. On success, roll a tier and generate
    /// drops with the caster as killer.
    fn find_item(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(corpse) = self.get_target_ex(player) else { return false };
        if !self.selectable_corpse(corpse) || self.u(corpse).state(STATE_CORPSE_NOSELECT) {
            return false;
        }
        self.set_state(corpse, STATE_CORPSE_NOSELECT, true);
        let chance = self.skill_calc_value(player, row.calc[0], skill_id, level);
        if ((self.um(player).seed.draw() % 100) as i32) >= chance {
            return false;
        }
        let roll = (self.um(player).seed.draw() % 100) as i32;
        let tier = find_item_tier(roll, &row.param);
        let killer = self.u(corpse).target;
        self.um(corpse).target = Some(player);
        self.try_drop_treasure_with(corpse, true);
        self.um(corpse).target = killer;
        let frame = self.now();
        self.barb_log(BarbEvent::FindItem { frame, corpse, tier });
        true
    }

    /// Player timers already supply the integer marker index. Both swings need
    /// the original target to remain registered, even if the first hit killed it.
    fn dual_swing_marker(&mut self, player: UnitId) -> Option<(UnitId, bool)> {
        let seq = self.st.combat.seq_data.get(&player).copied().unwrap_or(0);
        if !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER {
            self.u(player).target?;
            Some((self.get_target_ex(player)?, seq & 1 != 0))
        } else {
            Some((self.u(player).target?, (seq >> 8) & 1 != 0))
        }
    }

    fn next_swing_target(&mut self, player: UnitId, target: UnitId) -> Option<UnitId> {
        let range = self.melee_range_plus_four(player);
        let after = self.u(target).guid;
        if !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER {
            self.track_next_swing(player, range, 0x20003, after)
        } else {
            self.find_next_unit_in_area(player, (0, 0), range, after).0
        }
    }

    fn track_next_swing(&mut self, player: UnitId, range: i32, flags: u32, after: u32) -> Option<UnitId> {
        let next = self.next_area_target_by_guid(player, (0, 0), range, flags, after)?;
        let tracked = self.u(next).path_target_ref();
        if let Some(path) = self.um(player).path.dynamic.as_mut() {
            path.set_target(tracked);
        }
        Some(next)
    }

    /// Player timers store whole marker indices. Native Double Swing can restart
    /// the GUID search at the lowest eligible unit after losing its first target.
    fn double_swing_target(&mut self, player: UnitId, row: &SkillRow) -> Option<UnitId> {
        if self.native_double_swing(row) && self.u(player).kind == UNIT_PLAYER {
            let target = self.get_target_ex(player);
            if self.st.combat.seq_data.get(&player).copied().unwrap_or(0) & 1 == 0 {
                return target;
            }
            self.st.combat.do_done.insert(player);
            let after = target.map_or(u32::MAX, |id| self.u(id).guid);
            let range = self.melee_range_plus_four(player);
            return self.track_next_swing(player, range, 0x100003, after);
        }
        let (target, second) = self.dual_swing_marker(player)?;
        if second {
            self.st.combat.do_done.insert(player);
            self.next_swing_target(player, target)
        } else {
            Some(target)
        }
    }

    fn double_swing(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(victim) = self.double_swing_target(player, row) else { return false };
        self.um(player).target = Some(victim);
        self.strike_with_aura_state(player, skill_id, level, row);
        self.process_combat_queue_entry(player, victim);
        true
    }

    /// Check the hit, apply the strike bonus and resolve queued damage. Record a hit in Param1.
    fn skill_melee_attack(&mut self, player: UnitId, target: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        self.um(player).target = Some(target);
        let hit = self.skill_melee_swing(player, target, skill_id, level, row);
        self.bskill_mut(player, skill_id).params[0] = i32::from(hit);
    }

    /// Resolve a single strike without redirecting the attacker to a secondary target.
    pub(super) fn skill_melee_swing(&mut self, player: UnitId, target: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let mut damage = Damage { result_flags: self.hit_check(player, target, skill_id, level), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            self.strike_bonus(player, &mut damage, skill_id, level, row);
        }
        self.calculate_and_apply_damage(player, target, &mut damage, Self::src_dam(row));
        self.process_combat_queue_entry(player, target);
        damage.result_flags & 1 != 0
    }

    /// The Goatman has a single attack marker. Award a stack on that swing's hit.
    pub(super) fn goatman_frenzy(&mut self, pet: UnitId, target: UnitId, level: i32, row: &SkillRow) {
        self.advance_frenzy_marker(pet, skill_pet::FRENZY);
        self.native_frenzy_strike(pet, target, skill_pet::FRENZY, level, row);
    }

    /// Classic Barbarian swings record their hit in the melee skill's first parameter.
    fn frenzy_stack(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        if self.bskill(player, skill_id).params[0] != 0 {
            self.apply_frenzy_stack(player, skill_id, level, row);
        }
    }

    /// Both monster and Barbarian hits refresh the state, even at the stack limit.
    pub(super) fn apply_frenzy_stack(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        if row.aurastate < 0 {
            return;
        }
        let state = row.aurastate as u32;
        let expire = self.now() as i32 + self.skill_calc_value(player, row.auralencalc, skill_id, level);
        let index = self.timed_list(player, player, state, expire);
        self.um(player).states.lists[index].set_timeout(expire);
        self.set_event_kind(player, EVENT_REMOVE_STATE, expire as u32, 0, 0);
        self.toggle_gfx(player, state);
        let base = {
            let list = &self.u(player).states.lists[index];
            list.stats.iter().find(|(k, _)| *k == STAT_SKILL_FRENZY << 16).map_or(0, |(_, v)| *v)
        };
        let stacks = frenzy_stacks(base, level);
        self.um(player).states.lists[index].set_stat(STAT_SKILL_FRENZY, stacks, 0);
        self.aura_stats_into(player, player, index, skill_id, stacks, row);
        let frame = self.now();
        self.barb_log(BarbEvent::Frenzy { frame, unit: player, stacks });
    }

    /// Advance by whole playback ticks, preserving any fraction past the action marker.
    fn advance_frenzy_marker(&mut self, unit: UnitId, skill: i32) -> i32 {
        let [progress, count, ..] = self.bskill(unit, skill).params;
        let anim = &self.u(unit).anim;
        let (speed, total) = frenzy_clock(anim);
        let next = |from: i32| ((from + 1)..(total >> 8)).find(|&frame| frenzy_event(anim, frame) != 0);
        let marker = next(progress >> 8).unwrap_or(progress >> 8);
        let mut offset = progress;
        if speed > 0 {
            while offset < marker << 8 {
                offset += speed;
            }
        }
        if next(marker).is_none() {
            self.st.combat.do_done.insert(unit);
        }
        let swing = count.wrapping_add(1);
        self.bskill_mut(unit, skill).params[..2].copy_from_slice(&[offset, swing]);
        swing
    }

    /// The first swing prefers the tracked unit. Later swings cycle from its GUID.
    fn native_frenzy_swing(&mut self, unit: UnitId, skill: i32, level: i32, row: &SkillRow) -> bool {
        if self.st.combat.current_skill.get(&unit) != Some(&skill) {
            return false;
        }
        let swing = self.advance_frenzy_marker(unit, skill);
        let target = self.get_target_ex(unit);
        let victim = match target {
            Some(id) if swing == 1 => id,
            _ => {
                let after = target.map_or(u32::MAX, |id| self.u(id).guid);
                let range = self.melee_range_plus_four(unit);
                let Some(next) = self.next_area_target_by_guid(unit, (0, 0), range, 0x10_0003, after) else { return false };
                next
            }
        };
        self.native_frenzy_strike(unit, victim, skill, level, row);
        true
    }

    fn native_frenzy_strike(&mut self, unit: UnitId, victim: UnitId, skill: i32, level: i32, row: &SkillRow) {
        self.process_combat_queue_entry(unit, victim);
        self.weapon_upkeep(unit);
        let tracked = self.u(victim).path_target_ref();
        let attacker = self.um(unit);
        attacker.target = Some(victim);
        if let Some(path) = attacker.path.dynamic.as_mut() {
            path.set_target(tracked);
        }
        if self.skill_melee_swing(unit, victim, skill, level, row) && row.aurastate >= 0 {
            self.apply_frenzy_stack(unit, skill, level, row);
            self.resume_frenzy(unit, skill);
        }
    }

    /// A hit can change attack speed. Keep the consumed marker and hand index when
    /// replacing the remaining timers. Monster sequences advance on their own tick.
    fn resume_frenzy(&mut self, unit: UnitId, skill: i32) {
        if self.st.combat.current_skill.get(&unit) != Some(&skill) {
            return;
        }
        if self.u(unit).kind == UNIT_MONSTER {
            if super::super::has_anim_mode_sequence(&self.st.class_rules(unit).class, self.u(unit).mode) {
                return;
            }
        } else if self.u(unit).anim.seq.is_some() && let Some(arms) = self.st.combat.arms.get(&unit).cloned() {
            let rate = self.skill_attack_rate(unit, skill, &arms).wrapping_sub(30);
            let speed = anim::player_attack_speed(&self.u(unit).anim.record, rate);
            let anim = &mut self.um(unit).anim;
            anim.speed = speed;
            if let Some(seq) = &mut anim.seq {
                seq.speed = speed;
            }
        }
        let [offset, count, ..] = self.bskill(unit, skill).params;
        let mut timers = Vec::new();
        frenzy_timers(&self.u(unit).anim, self.now(), offset, count, |kind, at, a1, a2| timers.push((kind, at, a1, a2)));
        self.remove_kind(unit, EVENT_MODE_CHANGE);
        self.remove_kind(unit, EVENT_END_ANIM);
        for (kind, at, a1, a2) in timers {
            self.set_event_kind(unit, kind, at, a1, a2);
        }
    }

    /// Frenzy applies the previous hit's stack before selecting a second victim.
    fn frenzy(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if self.st.rules.native_d2r && native_frenzy(skill_id, row) {
            return self.native_frenzy_swing(player, skill_id, level, row);
        }
        let Some((target, second)) = self.dual_swing_marker(player) else { return false };
        if second {
            self.st.combat.do_done.insert(player);
        }
        self.process_combat_queue_entry(player, target);
        self.weapon_upkeep(player);
        self.frenzy_stack(player, skill_id, level, row);
        let victim = if second {
            let Some(next) = self.next_swing_target(player, target) else { return false };
            next
        } else {
            target
        };
        self.skill_melee_attack(player, victim, skill_id, level, row);
        true
    }

    /// Keep the combat target and the dynamic path in sync for the next AI decision.
    fn target_warcry_caster(&mut self, victim: UnitId, caster: UnitId) {
        let kind = if self.u(caster).kind == UNIT_PLAYER { UnitKind::Player } else { UnitKind::Monster };
        let unit = self.um(victim);
        unit.target = Some(caster);
        if let Some(path) = unit.path.dynamic.as_mut() {
            path.set_target(Some(TargetRef { kind, id: caster }));
        }
    }

    fn taunt_candidate(&mut self, unit: UnitId) -> bool {
        !self.st.combat.summon.freed.contains(&unit)
            && self.can_switch_ai(unit, 12)
            && !self.mode_zero_death(unit)
            && self.u(unit).ai.as_ref().is_none_or(|a| a.ai.owner_ex_guid == crate::monster::ai::NO_OWNER || a.ai.owner_ex_type != UNIT_PLAYER)
    }

    /// Prefer the selected monster, then the nearest eligible monster within 20 cells.
    fn taunt(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if !self.st.class_rules(player).states.valid(row.auratargetstate as u32) {
            return false;
        }
        let mut target = self.get_target_ex(player);
        if !target.is_some_and(|t| self.taunt_candidate(t) && HitHost::can_attack(self, player, t)) {
            target = None;
            let at = self.u(player).pos;
            let mut best = i32::MAX;
            self.apply_area_effect(player, at, 20, 0x8783, false, |ctx, t| {
                if !ctx.taunt_candidate(t) {
                    return false;
                }
                let pos = ctx.u(t).pos;
                let (dx, dy) = (pos.0 - at.0, pos.1 - at.1);
                let distance = dx * dx + dy * dy;
                if distance < best {
                    best = distance;
                    target = Some(t);
                }
                true
            });
        }
        let Some(target) = target else { return false };
        let duration = self.skill_calc_value(player, row.auralencalc, skill_id, level);
        let (stats, values, anim) = self.curse_stats(player, skill_id, level, row, 0);
        let curse = skill_nec::CurseArgs {
            caster: player,
            skill: skill_id,
            level,
            duration,
            register: true,
            anim,
            stats,
            values,
            state: row.auratargetstate as u32,
            events: [0; 3],
            funcs: [0; 3],
        };
        // Even a resisted curse redirects the target and schedules a decision.
        self.apply_curse_to_unit(target, &curse);
        if let Some(ai) = self.um(target).ai.as_mut() {
            ai.ai.owner_guid = crate::monster::ai::NO_OWNER;
            ai.ai.owner_type = UNIT_MONSTER;
        }
        self.remove_kind(target, EVENT_AI_THINK);
        let next = self.now() + 1;
        self.set_event_kind(target, EVENT_AI_THINK, next, 0, 0);
        self.target_warcry_caster(target, player);
        let frame = self.now();
        self.barb_log(BarbEvent::Taunt { frame, victim: target, caster: player });
        true
    }

    /// Losing a unit at the first release clears its reference. The second release
    /// still aims at the retained path point, even when an older cast aimed elsewhere.
    fn double_throw_aim(&mut self, player: UnitId) -> (i32, i32) {
        if self.u(player).target.is_some() {
            if let Some(target) = self.get_target_ex(player) {
                return self.u(target).pos;
            }
        } else if self.st.combat.sorc.cast_sp1.contains(&player) {
            return self.saved_cast_point(player);
        }
        let path = &self.u(player).path;
        let [x, y] = path.dynamic.as_ref().map_or(path.walk_target, |p| p.target);
        (i32::from(x), i32::from(y))
    }

    /// Double Throw consumes ammunition and adds skill accuracy and damage to the active weapon's
    /// missile. A valid missile type counts as success even if launch fails.
    fn double_throw(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(arms) = self.st.combat.arms.get(&player) else { return false };
        // The missile and the ammunition must come from the same hand.
        let selected = if !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER {
            let Some(guid) = self.active_weapon_guid(player) else { return false };
            arms.weapon.iter().chain(&arms.other).find(|weapon| weapon.guid == guid)
        } else {
            arms.weapon.as_ref()
        };
        let Some(weapon) = selected else { return false };
        let missile = weapon.profile.missile_type;
        if missile <= 0 || self.combat_rules().is_some_and(|r| missile as usize >= r.missiles.len()) {
            return false;
        }
        const ITYPE_MISSILE_POTION: i32 = 38;
        let potion = weapon.profile.is_a(ITYPE_MISSILE_POTION);
        let launched = if !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER {
            let aim = self.double_throw_aim(player);
            let launched = self.launch_aimed_missile(player, missile as usize, skill_id, level, true, aim);
            if potion && let Some(guid) = launched {
                self.create_missile_from_unit_frames(guid, aim);
            }
            launched
        } else if potion {
            self.create_missile_from_unit(player, missile as usize, skill_id, level, true)
        } else {
            self.creating_a_missile(player, missile as usize, skill_id, level, true)
        };
        let Some(guid) = launched else { return true };
        let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill_id, level));
        let pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
        if let Some(flight) = self.st.combat.flights.get_mut(&guid) {
            flight.tohit += tohit;
            *flight.stats.entry(cstat::DAMAGEPERCENT).or_default() += pct;
        }
        true
    }

    /// Grim Ward places a totem near a revivable corpse. Choose its missile by monster size, then
    /// hide the corpse and prevent reuse.
    fn grim_ward(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let target = if !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER {
            self.get_target_ex(player)
        } else {
            self.u(player).target
        };
        let Some(corpse) = target else { return false };
        if !self.revivable_corpse(corpse) || self.u(corpse).room.is_none() {
            return false;
        }
        // Find space for a size-two totem near the corpse.
        let pos = self.u(corpse).pos;
        let mut point = [pos.0, pos.1];
        let room = self.st.map.room_at(pos.0, pos.1);
        if crate::world::free_coords::with_neighbour_rooms(&self.st.map, room, &mut point, 2, 0x1000, true).is_none() {
            return false;
        }
        let at = (point[0], point[1]);
        let class = &self.st.class_rules(corpse).class;
        let mut missile = row.srvmissile[1];
        if class.flag2(M2_LARGE) {
            missile = row.srvmissile[3];
        } else if class.flag2(M2_SMALL) {
            missile = row.srvmissile[2];
        }
        if missile < 0 {
            return false;
        }
        self.creating_missile(player, &args(missile, skill_id, level, Some(at), at));
        self.set_state(corpse, STATE_CORPSE_NODRAW, true);
        self.set_state(corpse, STATE_CORPSE_NOSELECT, true);
        let frame = self.now();
        self.barb_log(BarbEvent::GrimWard { frame, corpse, missile });
        true
    }

    /// Stop Whirlwind on a cleared destination or completed path. Monsters roll for a strike
    /// on each sequence action. Players schedule strikes by weapon speed.
    fn whirlwind(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let s = self.bskill(player, skill_id);
        let at = (s.params[0], s.params[1]);
        if at.0 == 0 || at.1 == 0 {
            self.whirlwind_deactivate(player, skill_id, at);
            return false;
        }
        // Native spins still resolve the final strike window, without restarting the animation.
        let ended = s.flags & 3 == 3;
        if ended && !(self.st.rules.native_d2r && row.native) {
            self.whirlwind_deactivate(player, skill_id, at);
            return true;
        }
        // Death mode also ends a player's Whirlwind.
        if s.flags & sflag::MOVE == 0 || self.mode_zero_death(player) {
            return false;
        }
        let count = if self.u(player).kind == UNIT_MONSTER {
            if !ended {
                self.monster_sequence_restart(player);
            }
            i32::from(self.um(player).seed.draw() & 1 == 0)
        } else if skill_id == 151 && self.st.rules.native_d2r && row.native && self.u(player).kind == UNIT_PLAYER {
            let now = self.now() as i32;
            if !ended {
                let end = self.timers.pending(TimerFamily::Player, player, EVENT_END_ANIM);
                if end.wrapping_sub(now) <= 1 {
                    self.restart_anim_from_frame(player, 3);
                } else {
                    self.remove_kind(player, EVENT_MODE_CHANGE);
                    self.set_event_kind(player, EVENT_MODE_CHANGE, self.now().wrapping_add(1), 1, 0);
                }
            }
            if !self.st.rules.expansion {
                1
            } else if now < s.params[3] {
                0
            } else {
                let (interval, hits) = self.native_whirlwind_cycle(player);
                self.bskill_mut(player, skill_id).params[3] = now.wrapping_add(interval);
                hits
            }
        } else {
            if !ended {
                self.restart_anim_from_frame(player, 3);
            }
            let interval = whirlwind_interval(self.weapon_attack_frames(player, skill_id));
            let dual = self.dual_melee(player);
            let now = self.now() as i32;
            let (count, next) = whirlwind_hits(self.st.rules.expansion, now, s.params[3], interval, dual);
            if let Some(next) = next {
                self.bskill_mut(player, skill_id).params[3] = next;
            }
            count
        };
        for _ in 0..count {
            let after = self.bskill(player, skill_id).params[2] as u32;
            let target = self.find_next_unit_in_area(player, (0, 0), 5, after).0;
            match target {
                None => {
                    self.bskill_mut(player, skill_id).params[2] = -1;
                }
                Some(victim) => {
                    self.bskill_mut(player, skill_id).params[2] = self.u(victim).guid as i32;
                    let mut damage = Damage { result_flags: self.hit_check(player, victim, skill_id, level), ..Damage::default() };
                    if damage.result_flags & 1 != 0 {
                        damage.result_flags |= row.result_flags as u16;
                        damage.hit_flags |= row.hit_flags;
                        if row.hit_class != 0 {
                            damage.hit_class = row.hit_class;
                        }
                        damage.en_dmg_pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
                        self.set_damage_on_event(player, &mut damage, skill_id, level, row);
                    }
                    self.calculate_and_apply_damage(player, victim, &mut damage, Self::src_dam(row));
                    self.process_combat_queue_entry(player, victim);
                    let frame = self.now();
                    self.barb_log(BarbEvent::Whirl { frame, unit: player, victim });
                }
            }
            self.bskill_mut(player, skill_id).flags ^= sflag::WHIRL_TOGGLE;
            if target.is_none() {
                break;
            }
        }
        if ended {
            self.whirlwind_deactivate(player, skill_id, at);
        }
        true
    }

    /// Measure each usable melee hand with its own stats attached. Both attacks share
    /// the rounded-up mean interval, including on the first action.
    fn native_whirlwind_cycle(&mut self, player: UnitId) -> (i32, i32) {
        use crate::item::stats::{WeaponStats, update_weapon_stats, usable};

        let carried = self.gear_of(player);
        let selected = if carried.is_some() {
            self.active_weapon_guid(player)
        } else {
            self.equipped_weapon_info(player).map(|(guid, _, _)| guid)
        };
        let pair = if let Some(gear) = &carried {
            let hand = |component| gear.find_worn_item_by_type(component)
                .filter(|item| usable(item) && gear.tables.is_a(item.class_id, ITYPE_MELEE_WEAPON))
                .map(|item| item.guid);
            hand(5).zip(hand(6))
        } else {
            self.st.combat.arms.get(&player).and_then(|arms| {
                let melee = |w: &&Equipped| !w.broken && w.profile.is_a(ITYPE_MELEE_WEAPON);
                Some((arms.weapon.as_ref().filter(melee)?.guid, arms.other.as_ref().filter(melee)?.guid))
            })
        };
        let attached = carried.is_some();
        let Some((first, second)) = pair else {
            return (self.native_whirlwind_hand(player, selected, attached), 1);
        };
        let mut total = 0;
        for guid in [first, second] {
            if attached {
                update_weapon_stats(self.st, player, WeaponStats::Damage { selected: Some(guid), reset: false });
            }
            total += self.native_whirlwind_hand(player, Some(guid), attached);
        }
        if attached {
            update_weapon_stats(self.st, player, WeaponStats::Damage { selected, reset: false });
        }
        ((total + 1) / 2, 2)
    }

    fn native_whirlwind_hand(&self, player: UnitId, guid: Option<u32>, attached: bool) -> i32 {
        let arms = self.st.combat.arms.get(&player);
        let weapon = arms.and_then(|a| a.weapon.iter().chain(&a.other).find(|w| !w.broken && Some(w.guid) == guid));
        let class = weapon.map_or("HTH", |w| w.profile.wclass.as_str());
        let anim = self.st.combat.player_anim.as_ref();
        let roster = anim.map(|a| a.0.roster).unwrap_or_default();
        let unit = self.u(player);
        let record = roster.tokens().get(unit.class as usize).and_then(|token| {
            let name = format!("{token}A1{class}");
            match anim {
                Some(a) => a.0.record(&name),
                None => arms.map(|a| &a.attack).filter(|r| r.name.starts_with(name.as_bytes())),
            }
        });
        let mut rate = unit.stat(stat::ATTACKRATE);
        let mut ias = unit.stat(STAT_ITEM_FASTERATTACKRATE);
        if !attached && let Some(w) = weapon {
            rate = rate.wrapping_add(w.stats.get(&stat::ATTACKRATE).copied().unwrap_or_else(|| w.profile.wsm.wrapping_neg()));
            ias = ias.wrapping_add(w.stat(STAT_ITEM_FASTERATTACKRATE));
        }
        native_whirlwind_interval(record, rate, ias)
    }

    /// Select the active weapon for 1.14d weapon speed checks, respecting dual-wield
    /// hand selection and falling back to the primary usable weapon when unavailable.
    fn active_weapon_for_frames(&self, player: UnitId, skill_id: i32) -> Option<&Equipped> {
        let arms = self.st.combat.arms.get(&player)?;
        let skill = self.st.combat.current_skill.get(&player).copied().unwrap_or(skill_id);
        let seq_data = self.st.combat.seq_data.get(&player).copied().unwrap_or(0);
        if let Some(gear) = self.gear_of(player)
            && gear.items.iter().any(|i| i.mode == crate::item::generate::mode::EQUIPMENT && matches!(i.body_loc, 4 | 5))
        {
            let guid = self.weapon_guid_for_skill(player, Some(skill), seq_data)?;
            return arms.weapon.iter().chain(&arms.other).find(|w| w.guid == guid);
        }
        fn is_weapon(w: Option<&Equipped>) -> Option<&Equipped> {
            w.filter(|i| i.profile.is_a(ITYPE_WEAPON))
        }
        fn usable(w: Option<&Equipped>) -> Option<&Equipped> {
            is_weapon(w).filter(|i| i.usable())
        }
        let equipped = usable(arms.weapon.as_ref()).or_else(|| usable(arms.other.as_ref()));
        if !crate::item::stats::can_dual_wield(self.u(player).class_id) {
            return equipped;
        }
        let weapsel = self.combat_rules().and_then(|r| r.skills.get(skill as usize)).map(|row| row.weapsel);
        let Some(weapsel) = weapsel else { return equipped };
        let chosen = match weapsel {
            2 => {
                let left_flag = self.bskill(player, skill).flags & sflag::WHIRL_TOGGLE != 0;
                let right = arms.weapon.as_ref();
                let left = arms.other.as_ref();
                if is_weapon(right).is_none() || (is_weapon(left).is_some() && left_flag) {
                    left
                } else {
                    right
                }
            }
            3 => if seq_data % 2 != 0 { arms.other.as_ref() } else { arms.weapon.as_ref() },
            4 => return None,
            1 => arms.other.as_ref(),
            _ => is_weapon(arms.weapon.as_ref()).or(arms.other.as_ref()),
        };
        usable(chosen).or(equipped)
    }

    fn weapon_attack_record<'a>(&'a self, player: UnitId, arms: &'a Arms, weapon: &Equipped) -> Option<&'a AnimRecord> {
        if let Some(anim) = self.st.combat.player_anim.as_ref()
            && !weapon.profile.wclass.is_empty()
        {
            let token = anim.0.roster.tokens().get(self.u(player).class as usize)?;
            let name = format!("{token}A1{}", weapon.profile.wclass);
            return anim.0.record(&name);
        }
        Some(&arms.attack)
    }

    /// Use the active weapon's Attack1 record and increased attack speed.
    fn weapon_attack_frames(&self, player: UnitId, skill_id: i32) -> Option<i32> {
        let arms = self.st.combat.arms.get(&player)?;
        let weapon = self.active_weapon_for_frames(player, skill_id)?;
        // A missing Attack1 record gives 0x2D.
        let Some(record) = self.weapon_attack_record(player, arms, weapon) else {
            return Some(0x2D);
        };
        if record.name == [0; 8] {
            return Some(0x2D);
        }
        let ias = weapon.stat(STAT_ITEM_FASTERATTACKRATE);
        let rate = weapon.stats.get(&stat::ATTACKRATE).copied().unwrap_or_else(|| weapon.profile.wsm.wrapping_neg());
        Some(weapon_attack_frames(record.frames as i32, record.speed, ias, rate))
    }

    /// Check for melee weapons in both hands.
    fn dual_melee(&self, player: UnitId) -> bool {
        let Some(arms) = self.st.combat.arms.get(&player) else { return false };
        matches!((&arms.weapon, &arms.other), (Some(a), Some(b)) if a.profile.is_a(ITYPE_MELEE_WEAPON) && b.profile.is_a(ITYPE_MELEE_WEAPON))
    }

    /// Replace the player's mode and animation timers when restarting at a frame. Monster
    /// Whirlwind resets the sequence and uses a four-frame count.
    fn monster_sequence_restart(&mut self, unit: UnitId) {
        self.st.combat.seq_data.insert(unit, 0);
        if let Some(seq) = self.um(unit).anim.seq.as_mut() {
            seq.frame &= 0xFF;
        }
        self.um(unit).anim.frame_count = 0x400;
    }

    pub(super) fn restart_anim_from_frame(&mut self, player: UnitId, frame: i32) {
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        let now = self.now();
        let mut state = self.u(player).anim.clone();
        let mut armed = Vec::new();
        anim::setup_anim_timer_events_from_frame(&mut state, now, frame, |kind, at, a1, a2| armed.push((kind, at, a1, a2)));
        self.um(player).anim = state;
        for (kind, at, a1, a2) in armed {
            self.set_event_kind(player, kind, at, a1, a2);
        }
    }

    /// Disable collision and start a type-9 path to the landing point at run speed.
    fn init_transport_path(&mut self, player: UnitId, skill_id: i32) -> bool {
        if self.u(player).path.dynamic.is_none() {
            if self.u(player).kind == UNIT_MONSTER {
                return false;
            }
            self.borrow_player_path(player);
        }
        self.bskill_mut(player, skill_id).flags = 0x1101;
        let [x, y, _, _] = self.bskill(player, skill_id).params;
        let velocity = self.run_velocity(player);
        {
            let st = &mut *self.st;
            let path = st.units[player as usize].path.dynamic.as_mut().expect("player path");
            path.move_test_mask = 0;
            path.change_collision_type(&mut st.map, 0);
        }
        if x == 0 || y == 0 {
            return false;
        }
        // Leap Attack now follows a point. Only the skill's saved type and
        // GUID carry the original victim across the flight and landing.
        if skill_id == 143 && !self.st.rules.native_d2r && self.u(player).kind == UNIT_PLAYER {
            self.um(player).target = None;
        }
        {
            let path = self.um(player).path.dynamic.as_mut().expect("player path");
            path.set_target(None);
            path.set_sp1(x as u16, y as u16);
            path.set_path_type(9);
            path.set_velocities(velocity);
        }
        super::super::with_dynamic_path(self.st, player, |path, env| path.calculate_path(env, false));
        if self.u(player).kind == UNIT_PLAYER {
            self.st.combat.barb.moving.insert(player);
        }
        true
    }

    /// Monsters hold their sequence in flight. Players repeat from frame ten on a timer.
    fn update_leap(&mut self, player: UnitId, skill_id: i32) -> bool {
        let Some(path) = self.u(player).path.dynamic.as_ref() else { return false };
        if self.u(player).room.is_none() {
            return false;
        }
        let params @ [x, y, _, _] = self.bskill(player, skill_id).params;
        let [px, py] = path.subtile();
        if self.u(player).kind == UNIT_MONSTER {
            if !self.mon_update_leap(player, params) {
                return false;
            }
        } else if (i32::from(px), i32::from(py)) == (x, y) {
            let st = &mut *self.st;
            let path = st.units[player as usize].path.dynamic.as_mut().expect("player path");
            st.map.remove_type(path.room, x, y, path.collision_pattern, crate::path::COLLIDE_PLAYER);
            path.change_collision_type(&mut st.map, crate::path::COLLIDE_PLAYER);
            path.move_test_mask = PLAYER_MOVE_MASK;
            path.set_path_type(7);
            // Landing checks the subtile before the next step can snap to its center.
            let movement = &mut st.units[player as usize].path;
            movement.host_path = movement.dynamic.take();
            movement.combat_path_ended = true;
            let flags = self.bskill(player, skill_id).flags & sflag::LEAP_ATTACK;
            self.bskill_mut(player, skill_id).flags = flags | sflag::LEAP_LANDED;
            self.remove_kind(player, EVENT_END_ANIM);
            let next = self.now() + 1;
            self.set_event_kind(player, SET_EVENT_END_ANIM, next, 0, 0);
            self.stop_moving(player);
        } else {
            self.restart_anim_from_frame(player, 10);
            return false;
        }
        self.finish_skill_movement(player, skill_id);
        let frame = self.now();
        self.barb_log(BarbEvent::Land { frame, unit: player, pos: (x, y) });
        if matches!(skill_id, 132 | 143) && d2_server_drlg::ragdoll_mod::is_ragdoll_active() {
            d2_server_drlg::ragdoll_mod::record_ragdoll_blast(
                d2_server_drlg::ragdoll_mod::RagdollBlast {
                    origin_x: x,
                    origin_y: y,
                    skill_id: skill_id as u16,
                    radius: 6,
                    exclude_corpse_id: None,
                },
            );
        }
        true
    }

    /// Start the reserved leap or check for landing in flight. Landing knocks back units within
    /// the calculated radius.
    fn leap(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.remove_kind(player, EVENT_END_ANIM);
        let flags = self.bskill(player, skill_id).flags;
        if flags & sflag::LEAP_FLIGHT != 0 {
            if self.update_leap(player, skill_id) && self.u(player).kind == UNIT_PLAYER {
                let radius = self.skill_calc_value(player, row.calc[0], skill_id, level);
                let at = self.u(player).pos;
                let damage = Damage { result_flags: 9, ..Damage::default() };
                self.apply_area_damage(player, at, radius, &damage);
            }
            return true;
        }
        if flags & sflag::LEAP_DEST != 0 {
            return self.init_transport_path(player, skill_id);
        }
        if self.u(player).kind == UNIT_PLAYER {
            self.bskill_mut(player, skill_id).flags = 0;
        }
        true
    }

    /// Prefer the current target in reach. A stored target that dies in flight still owns
    /// the strike until it leaves the game. Only then search for a replacement.
    fn acquire_next_target(&mut self, player: UnitId, skill_id: i32) -> Option<UnitId> {
        let mut target = self.get_target_ex(player).filter(|&t| self.in_melee(player, t));
        if target.is_none() {
            let [_, _, kind, guid] = self.bskill(player, skill_id).params;
            if kind != 6 {
                target = self.st.units.iter()
                    .find(|u| u.kind as i32 == kind && u.guid as i32 == guid && registered_actor(self.st, u.id).is_some())
                    .map(|u| u.id);
            }
            if target.is_none() {
                let range = self.melee_range_plus_four(player);
                // Only a replacement must pass the area filters and be in melee reach.
                target = self.next_area_target_by_guid(player, (0, 0), range, 0x20003, u32::MAX);
            }
        }
        if let Some(t) = target {
            let (kind, guid) = (self.u(t).kind as i32, self.u(t).guid as i32);
            let s = self.bskill_mut(player, skill_id);
            s.params[2] = kind;
            s.params[3] = guid;
        } else {
            self.bskill_mut(player, skill_id).params[2] = 6;
        }
        target
    }

    /// Start the leap, then acquire a target on landing and restart at frame 16 for the strike.
    /// Without a target, end the animation four frames later.
    fn leap_attack(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let flags = self.bskill(player, skill_id).flags;
        if flags & sflag::LEAP_FLIGHT != 0 {
            if self.update_leap(player, skill_id) {
                // The monster sequence owns its remaining strike markers.
                // Replacing its repeating timer with player events loses them.
                if row.srvdofunc == 170 && self.u(player).kind == UNIT_MONSTER {
                    return self.acquire_next_target(player, skill_id).is_some();
                }
                if self.acquire_next_target(player, skill_id).is_none() {
                    self.remove_kind(player, EVENT_END_ANIM);
                    let next = self.now() + 4;
                    self.set_event_kind(player, SET_EVENT_END_ANIM, next, 0, 0);
                    return false;
                }
                self.restart_anim_from_frame(player, 0x10);
            }
            return true;
        }
        if flags & sflag::LEAP_DEST != 0 {
            return self.init_transport_path(player, skill_id);
        }
        if flags & sflag::LEAP_LANDED != 0 {
            return self.leap_attack_hit(player, skill_id, level, row);
        }
        self.bskill_mut(player, skill_id).flags = sflag::LEAP_ATTACK;
        true
    }

    /// Resolve the landing strike with the attacker's hit class and strike bonus. Apply a valid
    /// overlay and remove the target's stun.
    fn leap_attack_hit(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.acquire_next_target(player, skill_id) else { return false };
        let mut damage = Damage { result_flags: self.hit_check(player, target, skill_id, level), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            damage.result_flags |= 8;
            damage.hit_class = self.hit_class_of(player);
            damage.hit_flags |= 0x20;
            self.skill_hit_bonus(player, &mut damage, skill_id, level, row);
            self.calculate_and_apply_damage(player, target, &mut damage, Self::src_dam(row));
            self.process_combat_queue_entry(player, target);
            if self.srvoverlay_in_range(row.srvoverlay) {
                self.set_unit_overlay(target, row.srvoverlay);
            }
            if let Some(index) = self.u(target).states.by_state(STATE_STUNNED_LIST) {
                self.remove_stat_list(target, index);
            }
        }
        true
    }

    // ---- skill movement ----

    /// The first marker builds the transport path. Later markers step it before checking
    /// for landing, including the repeated marker after a restart from frame ten.
    pub(super) fn leap_movement(&mut self, player: UnitId) -> bool {
        if !self.u(player).path.dynamic.as_deref().is_some_and(|path| path.path_type == 9) {
            return false;
        }
        let Some(skill_id) = self.st.combat.current_skill.get(&player).copied() else { return false };
        self.advance_barb_path(player, skill_id)
    }

    /// Whirlwind runs in the movement pass and refreshes its effect at the end of the path.
    pub(crate) fn whirlwind_move_step(&mut self, player: UnitId) {
        let Some(skill_id) = self.st.combat.current_skill.get(&player).copied() else {
            self.stop_moving(player);
            return;
        };
        if self.advance_barb_path(player, skill_id) {
            let level = skill_level(self.st, self.u(player), skill_id);
            self.spawn_missile_function_at(player, skill_id, level);
            self.set_periodic_skill_timer(player, skill_id, level, false);
        }
    }

    fn advance_barb_path(&mut self, player: UnitId, skill_id: i32) -> bool {
        if self.bskill(player, skill_id).flags & sflag::MOVE == 0 || self.u(player).path.dynamic.is_none() {
            return false;
        }
        let moving = super::super::with_dynamic_path(self.st, player, |path, env| path.advance_unit_along_path(env, 0x400));
        let frame = self.now();
        let pos = self.u(player).pos;
        self.barb_log(BarbEvent::Move { frame, unit: player, pos });
        if !moving {
            self.bskill_mut(player, skill_id).flags |= sflag::ENDED;
        }
        !moving
    }

    /// On a mode change, drop temporary stat lists and the area path. Write the final position
    /// back once.
    pub(super) fn barb_idle(&mut self, player: UnitId) {
        self.free_temp_lists(player);
        // The basic Attack toggle also persists here, but owns no movement or reserved point.
        if self.st.combat.barb.moving.contains(&player) || self.st.combat.barb.skills.keys().any(|&(u, id)| u == player && id != skill::ATTACK) {
            let reserved: Vec<(i32, BarbSkill)> = self.st.combat.barb.skills.iter().filter(|((u, _), _)| *u == player).map(|((_, s), b)| (*s, *b)).collect();
            for (skill, b) in reserved {
                // A move skill cut short (death, knockback) releases its reserved point.
                if b.flags & (sflag::MOVE | sflag::LEAP_DEST) != 0 && b.params[0] != 0 && b.params[1] != 0 {
                    let room = self.room_near(player, (b.params[0], b.params[1]));
                    self.st.map.remove_type(room, b.params[0], b.params[1], PATTERN_SMALL_UNIT, crate::path::COLLIDE_PLAYER);
                    self.set_uninterruptable(player, false);
                    self.set_state(player, STATE_SKILL_MOVE, false);
                }
                self.bskill_mut(player, skill).flags = 0;
            }
            if self.st.combat.barb.moving.remove(&player) || self.u(player).path.dynamic.is_some() && !self.st.combat.knockback.contains(&player) {
                self.st.combat.barb.moved.insert(player);
            }
            if !self.st.combat.knockback.contains(&player) && self.u(player).kind == UNIT_PLAYER {
                // The host's walk owns the player again: the path's collision stays at the cell.
                if let Some(mut path) = self.um(player).path.dynamic.take() {
                    path.change_collision_type(&mut self.st.map, crate::path::COLLIDE_PLAYER);
                    let [x, y] = path.subtile();
                    self.um(player).pos = (i32::from(x), i32::from(y));
                    if path.path_type == 9 {
                        path.move_test_mask = PLAYER_MOVE_MASK;
                        path.set_path_type(7);
                        let movement = &mut self.um(player).path;
                        movement.host_path = Some(path);
                        movement.combat_path_ended = true;
                    }
                }
            }
        }
    }

    // ---- missile functions ----

    /// The Barbarian missile hit functions (17, 18, 21, 26).
    pub(super) fn bar_hit_function(&mut self, guid: u32, target: Option<UnitId>) -> Option<u32> {
        let flight = self.st.combat.flights.get(&guid)?.clone();
        let row = self.missile_row(flight.missile)?;
        match row.srv_hit_func {
            17 => Some(self.apply_terror(&flight, target)),
            18 => Some(self.war_cry_hit(&flight, target)),
            21 => Some(self.state_hit(&flight, target)),
            26 => Some(self.periodic_sub_missile(&flight, &row)),
            _ => None,
        }
    }

    /// Howl applies terror to monsters below the combined owner level, skill level and second
    /// parameter unless the target state is already active.
    fn apply_terror(&mut self, flight: &Flight, target: Option<UnitId>) -> u32 {
        let Some(t) = target else { return 0 };
        if self.u(t).kind != UNIT_MONSTER {
            return 0;
        }
        let row = self.skill_row(flight.skill);
        if !self.st.class_rules(t).states.valid(row.auratargetstate as u32) {
            return 1;
        }
        if self.u(t).state(row.auratargetstate as u32) {
            return 0;
        }
        let owner = flight.owner;
        let terror_level = self.u(owner).stat(stat::LEVEL) + flight.level + row.param[1];
        if terror_level <= self.u(t).stat(stat::LEVEL) {
            return 0;
        }
        let frames = if flight.level <= 0 { 0 } else { (flight.level - 1) * row.param[5] + row.param[4] };
        self.terrorize(owner, t, frames);
        0
    }

    /// Only AI states 10 through 12 require a class check. The optional restriction also excludes
    /// type 2.
    fn ai_can_switch_ai(&self, unit: UnitId, state: i32, param: bool) -> bool {
        if !matches!(state, 10..=12) {
            return true;
        }
        if param && self.monster_type(unit, 2) {
            return false;
        }
        crate::monster::live::ai_view::can_switch_ai_class(self.st, self.u(unit).class_id)
    }

    /// Test the requested monster type bits.
    fn monster_type(&self, unit: UnitId, mask: u16) -> bool {
        self.check_monster_type(unit, mask)
    }

    /// Terror requires a live, interruptible, attackable monster eligible for AI state 0xB. Apply
    /// level-one Terror and schedule a decision targeting the caster next frame. Undead status
    /// has no effect.
    pub(crate) fn terrorize(&mut self, caster: UnitId, t: UnitId, frames: i32) {
        let u = self.u(t);
        if self.mode_zero_death(t) || u.kind != UNIT_MONSTER || u.state(STATE_UNINTERRUPTABLE) {
            return;
        }
        if !crate::monster::live::ai_view::can_switch_ai_class(self.st, u.class_id) || !crate::monster::live::ai_view::can_be_attacked(self.st, t) {
            return;
        }
        if HitHost::check_monster_type(self, t, 10) || !self.ai_can_switch_ai(t, 0xB, true) {
            return;
        }
        let args = StateArgs { unit: caster, target: t, skill: SKILL_TERROR, skill_level: 1, duration_frames: frames, stat: u32::MAX, skill_calc: 0, state: STATE_TERROR };
        HitHost::set_state_with_expiry(self, args);
        self.target_warcry_caster(t, caster);
        crate::monster::live::ai_view::attach_special(self, t, 0xB);
        self.remove_kind(t, EVENT_AI_THINK);
        let next = self.now() + 1;
        self.set_event_kind(t, EVENT_AI_THINK, next, 0, 0);
        let frame = self.now();
        self.barb_log(BarbEvent::Terror { frame, victim: t, frames });
    }

    /// Apply the warcry only to allies of the missile owner.
    fn war_cry_hit(&mut self, flight: &Flight, target: Option<UnitId>) -> u32 {
        let owner = flight.owner;
        if !self.missile_owner_present(owner) {
            return 1;
        }
        let Some(t) = target else { return 0 };
        if self.can_target_ally(owner, t) && matches!(self.u(t).kind, UNIT_PLAYER | UNIT_MONSTER) {
            self.apply_war_cry_buff(t, owner, flight.skill, flight.level);
        }
        0
    }

    /// Hit 21: apply the skill's `auratargetstate` for `auralencalc` frames with its aura stats
    /// when the target passes the filtered target flags (0xA783 when `aurafilter` is set, else 0).
    fn state_hit(&mut self, flight: &Flight, target: Option<UnitId>) -> u32 {
        let owner = flight.owner;
        if !self.missile_owner_present(owner) {
            return 1;
        }
        let Some(t) = target else { return 1 };
        let row = self.skill_row(flight.skill);
        if row.auratargetstate < 0 || !self.st.class_rules(t).states.valid(row.auratargetstate as u32) {
            return 1;
        }
        let filter = if row.aurafilter != 0 { 0xA783 } else { 0 };
        if !self.check_target_flags(owner, t, filter) {
            return 1;
        }
        let duration = self.skill_calc_value(owner, row.auralencalc, flight.skill, flight.level);
        let args = StateArgs { unit: owner, target: t, skill: flight.skill as u32, skill_level: flight.level, duration_frames: duration, stat: u32::MAX, skill_calc: 0, state: row.auratargetstate as u32 };
        let Some(index) = self.state_with_expiry(args) else { return 0 };
        self.aura_stats_into(t, t, index, flight.skill, flight.level, &row);
        let frame = self.now();
        self.barb_log(BarbEvent::Buff { frame, unit: t, caster: owner, state: row.auratargetstate as u32, until: self.u(t).states.lists[index].timeout });
        0
    }

    /// Hit 26: the first hit sub-missile on the missile's cell for `HitPar1` frames, else
    /// `calc[0]` of the skill (at least 5). Returns 1 (no sub-missile: 1).
    fn periodic_sub_missile(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 {
            return 1;
        }
        let frames = if row.hit_par1 > 0 {
            row.hit_par1
        } else {
            let calc = self.skill_row(flight.skill).calc[0];
            self.skill_calc_value(flight.owner, calc, flight.skill, flight.level).max(5)
        };
        let at = cell(flight.fixed);
        let mut a = args(sub, flight.skill, flight.level, Some(at), at);
        a.frames = Some(frames);
        self.creating_missile(flight.owner, &a);
        1
    }

}
<<<<<<< HEAD
=======

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egress::frame::Game;
    use crate::monster::live::Area;
    use crate::monster::live_tests::fixture_rules;
    use crate::ruleset::classic_113c::golden::Golden;
    use crate::{DataProfile, GameRules, RuntimeProfile};

    const WHIRLWIND_GOLDEN: &str = include_str!("../ruleset/classic_113c/golden/whirlwind.tsv");

    /// `(native_spin, runs_added_skill)` of `row` in an empty area running `profile`.
    fn gates(profile: RuntimeProfile, row: SkillRow) -> (bool, bool) {
        let mut rules = fixture_rules();
        rules.runtime_profile = profile;
        let mut area = Area::new(rules, &Game::default(), &[], &[]);
        area.with_ctx(|ctx| (ctx.native_spin(&row), ctx.runs_added_skill(&row)))
    }

    #[test]
    fn spin_dispatch_follows_the_action_function_not_the_skill_id() {
        let spin = SkillRow { native: true, srvdofunc: 76, ..Default::default() };
        let other = SkillRow { native: true, srvdofunc: 168, ..Default::default() };
        // Every srvdofunc 76 row is a native spin under D2R rules, whatever its skill id; no other action function is.
        assert_eq!(gates(RuntimeProfile::d2r34_vanilla(), spin), (true, true));
        assert_eq!(gates(RuntimeProfile::d2r34_vanilla(), other), (false, true));
        // Classic 1.13c rules never take D2R's spin timing, so every spin row keeps the 1.13c table.
        assert_eq!(gates(RuntimeProfile::d2r34_classic_113c(), spin), (false, true));
        let legacy_rows = RuntimeProfile::new(DataProfile::Legacy114d, GameRules::Classic113cExtended);
        assert_eq!(gates(legacy_rows, SkillRow { srvdofunc: 76, ..Default::default() }), (false, false));
        assert_eq!(gates(RuntimeProfile::legacy_114d(), spin), (false, false));
    }

    #[test]
    fn added_skills_need_d2r_data_and_a_d2r_row() {
        let added = SkillRow { native: true, srvdofunc: 170, ..Default::default() };
        assert!(gates(RuntimeProfile::d2r34_classic_113c(), added).1);
        assert!(gates(RuntimeProfile::d2r34_vanilla(), added).1);
        assert!(!gates(RuntimeProfile::d2r34_vanilla(), SkillRow { native: false, ..added }).1);
        assert!(!gates(RuntimeProfile::legacy_114d(), added).1);
    }

    #[test]
    fn interval_is_the_golden_delay_table_and_ten_unarmed() {
        let golden = Golden::parse(WHIRLWIND_GOLDEN).unwrap();
        let table: Vec<_> = golden.records().filter(|r| r["fn"] == 0).collect();
        assert!(table.len() > 40);
        for r in table {
            assert_eq!(i64::from(whirlwind_interval(Some(r["a"] as i32))), r["out"], "frames {}", r["a"]);
        }
        assert_eq!(whirlwind_interval(None), 10);
    }

    fn frenzy_test_area(profile: RuntimeProfile, hp: i32) -> Area {
        let mut area = crate::monster::live_tests::kill_award_area();
        area.st.rules.runtime_profile = profile;
        area.st.rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
        area.st.rules.states.flags.resize(160, 0);
        let mut skills = vec![SkillRow::default(); 8];
        skills[7] = SkillRow {
            flags: 0x400,
            srvdofunc: 9,
            aurastate: 50,
            auralencalc: 0,
            aurastat: [-1; 6],
            srvmissile: [-1; 4],
            calc: [-1; 10],
            delay: -1,
            global_delay: -1,
            ..Default::default()
        };
        area.st.combat.rules = Some(CombatRules {
            skills: skills.into(),
            skill_code: vec![7, 150, 0].into(),
            ..Default::default()
        });
        area.st.combat.set_player_skill(0, 7, 3);
        area.st.units[0].set(cstat::MANA, 100 << 8);
        area.st.units[0].set(cstat::MINDAMAGE, 20);
        area.st.units[0].set(cstat::MAXDAMAGE, 20);
        area.st.units[0].seed = Seed::from_words(0, 1);
        area.st.units[2].pos = (101, 100);
        area.st.units[2].set(stat::HITPOINTS, hp << 8);
        area.st.units[2].set(stat::MAXHP, hp << 8);
        area
    }

    #[test]
    fn classic_113c_frenzy_applies_stack_on_one_shot_kill_and_does_not_double_apply() {
        let mut one_shot = frenzy_test_area(RuntimeProfile::d2r34_classic_113c(), 1);
        one_shot.with_ctx(|ctx| {
            ctx.um(0).target = Some(2);
            ctx.st.combat.seq_data.insert(0, 0);
            assert!(ctx.bar_do(0, 7, 3));
            assert!(ctx.u(0).state(50));
            assert_eq!(ctx.u(0).stat(STAT_SKILL_FRENZY), 1);

            ctx.free_unit(2);
            ctx.st.combat.seq_data.insert(0, 1);
            assert!(!ctx.bar_do(0, 7, 3));
            assert!(ctx.u(0).state(50));
            assert_eq!(ctx.u(0).stat(STAT_SKILL_FRENZY), 1);
        });

        let mut two_hits = frenzy_test_area(RuntimeProfile::d2r34_classic_113c(), 500);
        two_hits.with_ctx(|ctx| {
            ctx.um(0).target = Some(2);
            ctx.st.combat.seq_data.insert(0, 0);
            assert!(ctx.bar_do(0, 7, 3));
            assert_eq!(ctx.u(0).stat(STAT_SKILL_FRENZY), 1);

            ctx.um(0).seed = Seed::from_words(0, 1);
            ctx.st.combat.seq_data.insert(0, 1);
            assert!(ctx.bar_do(0, 7, 3));
            assert_eq!(ctx.u(0).stat(STAT_SKILL_FRENZY), 2);
        });

        let mut legacy = frenzy_test_area(RuntimeProfile::legacy_114d(), 500);
        legacy.with_ctx(|ctx| {
            ctx.um(0).target = Some(2);
            ctx.st.combat.seq_data.insert(0, 0);
            assert!(ctx.bar_do(0, 7, 3));
            assert!(!ctx.u(0).state(50));
            ctx.free_unit(2);
            ctx.st.combat.seq_data.insert(0, 1);
            assert!(!ctx.bar_do(0, 7, 3));
            assert!(!ctx.u(0).state(50));
        });
    }

    #[test]
    fn stop_func_1_cleans_up_a_spin_under_classic_rules() {
        let spin = SkillRow { srvstopfunc: 1, aurastate: 50, ..Default::default() };
        let legacy = RuntimeProfile::new(DataProfile::Legacy114d, GameRules::Classic113cExtended);
        for profile in [RuntimeProfile::d2r34_classic_113c(), legacy] {
            let mut area = crate::monster::live_tests::kill_award_area();
            area.st.rules.runtime_profile = profile;
            area.st.rules.states.flags.resize(186, 0);
            area.st.combat.rules = Some(CombatRules { skills: vec![spin; 8].into(), ..Default::default() });
            area.with_ctx(|ctx| {
                ctx.ensure_player_path(0);
                for monster in [false, true] {
                    let unit = if monster { 2 } else { 0 };
                    ctx.set_state(unit, 50, true);
                    *ctx.bskill_mut(unit, 7) = BarbSkill { params: [0, 0, -1, 0], flags: sflag::MOVE };
                    ctx.st.combat.barb.moving.insert(unit);
                    if monster {
                        ctx.stop_monster_whirlwind(unit);
                    } else {
                        ctx.stop_granted_skill(unit, 7);
                    }
                    assert_eq!(ctx.bskill(unit, 7).flags, 0, "{profile} unit {unit}");
                    assert!(!ctx.u(unit).state(50), "{profile} unit {unit}");
                }
            });
        }
    }
}
>>>>>>> 117c959 (skills: fix P1 cursor aim, classic start/stop gates, state guards, calc modes, passive slots, morphs and regen)
