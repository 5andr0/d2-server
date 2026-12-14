//! Skill restrictions, animation timing and movement in Druid forms. A transformed player uses
//! the form's monster animations but retains class and weapon inputs for speed calculations.

use super::*;
use crate::monster::tables::MonClass;

/// The `restrict` flag in states.txt.
pub(crate) const STATE_FLAG_RESTRICT: u32 = 0x11;
/// The `meleeonly` flag in states.txt.
pub(crate) const STATE_FLAG_MELEEONLY: u32 = 0x26;
/// Attack duration without a weapon.
pub(crate) const UNARMED_ATTACK_SPEED: i32 = 0x13;
/// Skill use result when a restriction fails.
pub(crate) const CANUSE_RESTRICTED: i32 = 4;
/// Faster attack rate stat.
const STAT_FASTER_ATTACK_RATE: u32 = 93;

/// Use the form's walk speed except in monster Run mode (0xF).
pub(crate) fn monster_frame_time(class: &MonClass, mode: usize) -> i32 {
    if mode != 0xF { class.walk_anim_speed } else { class.run_anim_speed }
}

/// Class run bonus as a percentage above walk speed. A zero walk speed gives no bonus.
pub(crate) fn run_velocity_bonus(walk: i32, run: i32) -> Option<i32> {
    (walk != 0).then(|| run.wrapping_mul(100) / walk - 100)
}

/// Calculate attack speed from the human weapon animation, including both attack rate modifiers.
/// A missing record gives 0x2D and a zero divisor gives 0.
pub(crate) fn weapon_attack_speed(record: Option<&AnimRecord>, item_ias: i32, item_attackrate: i32) -> i32 {
    let Some(record) = record else { return 0x2D };
    let speed = item_ias.wrapping_add(100).wrapping_add(item_attackrate).wrapping_mul(record.speed) / 100;
    if speed == 0 {
        return 0;
    }
    ((record.frames as i32) << 8) / speed
}

/// Divide the current frame count, rounded down to whole frames in fixed point, by the
/// human attack duration. A nonpositive duration falls back to the form record's speed.
pub(crate) fn calc_attack_frames(frame_count: i32, attack_speed: i32) -> i32 {
    if attack_speed <= 0 {
        return 0;
    }
    (frame_count & !0xFF) / attack_speed
}

/// Inputs for transformed animation speed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FormSpeedInputs {
    /// Current attack rate including the weapon.
    pub(crate) attack_rate: i32,
    pub(crate) velocity_percent: i32,
    pub(crate) other_animrate: i32,
    /// Faster attack through faster run/walk stats in diminishing returns order.
    pub(crate) faster: [i32; 5],
    /// The player's mode is Sequence (-0x1E on the attack rate).
    pub(crate) sequence: bool,
    /// Current skill flags and bit 3 of flag byte 2 in skills.txt.
    pub(crate) skill_flags: Option<u32>,
    pub(crate) skill_attack_rate: bool,
    /// Active melee restriction and attack duration.
    pub(crate) meleeonly: bool,
    pub(crate) attack_frames: i32,
}

fn uses_attack_rate(row: [u8; 5], skill_attack_rate: bool) -> bool {
    row[3] != 0 || (row[2] != 0 && skill_attack_rate)
}

/// Calculate the form's animation speed and, for movement modes, path velocity.
pub(crate) fn form_anim_speed(class: &MonClass, mode: usize, record: &AnimRecord, s: &FormSpeedInputs) -> (i32, Option<i32>) {
    let dim = |k: usize| anim::diminished(k, s.faster[k]);
    let scaled = |frame: i32, pct: i32| -> i32 {
        let v = (frame as u32).wrapping_mul(pct as u32) / 100;
        if v as i32 >= 0x7FFF { 0x7FFF } else { v as i32 }
    };
    // Monster Cast uses cast rate.
    if mode == 7 {
        return (scaled(record.speed, (dim(2) + 100).min(0xAF)), None);
    }
    // Block, GetHit (TownWalk / Run of the player enum read on the monster mode).
    if mode == 6 {
        let v = (record.speed as u32).wrapping_mul((0x32 + dim(3)) as u32) / 100;
        return (if v < 1 { 1 } else { v.min(0x7FFF) as i32 }, None);
    }
    if mode == 3 {
        return (scaled(record.speed, dim(1) + 0x32), None);
    }
    // KnockBack (the player's Skill1 value).
    if mode == 13 {
        return (monster_frame_time(class, mode).clamp(0, 0x7FFF), Some(0x1000));
    }
    let row = anim::monster_anim_table_row(class.id, mode);
    let flags_ok = s.skill_flags.is_some_and(|f| f & 1 != 0 && f & 0x1000 == 0);
    let velocity_modifier = if class.flags[1] & 1 != 0 { mode == 2 || mode == 0xF } else { row[1] != 0 || (row[0] != 0 && flags_ok) };
    if velocity_modifier {
        let base = (s.velocity_percent + dim(4)).max(0x19);
        let speed = monster_frame_time(class, mode).wrapping_mul(base) / 100;
        let speed = speed.clamp(0, 0x7FFF);
        return (speed, Some((i32::from(class.velocity) << 8).wrapping_mul(base) / 100));
    }
    if uses_attack_rate(row, s.skill_attack_rate) {
        let mut base = s.attack_rate.wrapping_add(dim(0));
        if s.sequence {
            base -= 0x1E;
        }
        let base = base.clamp(0xF, 0xAF);
        let frame = if s.meleeonly && s.attack_frames != 0 { s.attack_frames } else { record.speed };
        return (scaled(frame, base), None);
    }
    if row[4] != 0 {
        return (record.speed.clamp(0, 0x7FFF), None);
    }
    (scaled(record.speed, s.other_animrate.clamp(0xF, 0xAF)), None)
}

/// Movement record, animation speed, path velocity and initial run bonus for a transformed
/// player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FormMotion {
    pub(crate) mode: usize,
    pub(crate) record: [u8; 8],
    pub(crate) speed: i32,
    pub(crate) velocity: i32,
    pub(crate) run_bonus: Option<i32>,
}

impl Ctx<'_> {
    /// Whether any active state restricts skills.
    pub(crate) fn has_restrict_state(&self, unit: UnitId) -> bool {
        self.any_state_flag(unit, STATE_FLAG_RESTRICT)
    }

    /// Check the requested flag across active states.
    pub(crate) fn any_state_flag(&self, unit: UnitId, bit: u32) -> bool {
        let rules = &self.st.rules.states;
        (0..0x100).any(|s| rules.valid(s) && rules.flag(s, bit) && self.u(unit).state(s))
    }

    /// Restriction 0 requires no restricting state. Value 1 always passes. Value 2 requires a
    /// restriction and a matching listed state. A negative entry ends the scan.
    pub(crate) fn check_restriction(&self, unit: UnitId, row: &SkillRow) -> bool {
        match row.restrict as u8 {
            0 => !self.has_restrict_state(unit),
            2 => {
                if !self.has_restrict_state(unit) {
                    return false;
                }
                for &state in &row.restrict_states {
                    if state < 0 {
                        return false;
                    }
                    if self.u(unit).state(state as u32) {
                        return true;
                    }
                }
                false
            }
            _ => true,
        }
    }

    /// Both cast paths retry a restricted `AttackNoMana` skill as Attack. Return `None` if the
    /// replacement also fails or the skill has no fallback.
    pub(crate) fn usable_cast_skill(&mut self, player: UnitId, skill_id: i32) -> Option<i32> {
        // Delegate the complete skill check to `can_use`.
        self.cast_usability(player, skill_id).ok()
    }

    /// The form's monster class (`gfxclass`) of the active transform state.
    fn form_class(&self, unit: UnitId) -> Option<(skill_druid::Form, MonClass)> {
        let form = self.active_form(unit)?;
        let class = form.monster.clone();
        Some((form, class))
    }

    /// The human duration uses the selected weapon's base class, even when the displayed
    /// composite is two-handed. Only the weapon's own undiminished IAS enters this divisor.
    fn form_weapon_speed(&self, player: UnitId, skill_id: i32, arms: &Arms) -> (i32, i32) {
        use crate::item::replenish::item_stat_total;

        let mut weapons = arms.weapon.iter().chain(&arms.other);
        let (w, ias, rate) = if let Some(gear) = self.gear_of(player) {
            let selected = self.weapon_guid_for_skill(player, Some(skill_id), 0);
            let Some(item) = gear.items.iter().find(|i| Some(i.guid) == selected) else { return (UNARMED_ATTACK_SPEED, 0) };
            let Some(w) = weapons.find(|w| w.guid == item.guid) else { return (UNARMED_ATTACK_SPEED, 0) };
            (w, item_stat_total(item, STAT_FASTER_ATTACK_RATE), item_stat_total(item, stat::ATTACKRATE))
        } else {
            let Some(w) = weapons.find(|w| !w.broken && w.profile.is_a(ITYPE_WEAPON)) else { return (UNARMED_ATTACK_SPEED, 0) };
            let rate = w.stats.get(&stat::ATTACKRATE).copied().unwrap_or_else(|| w.profile.wsm.wrapping_neg());
            (w, w.stat(STAT_FASTER_ATTACK_RATE), rate)
        };
        let roster = self.st.combat.player_anim.as_ref().map(|anim| anim.0.roster).unwrap_or_default();
        let record = roster.tokens().get(self.u(player).class as usize).and_then(|token| {
            let name = format!("{token}A1{}", w.profile.wclass);
            match &self.st.combat.player_anim {
                Some(anim) => anim.0.record(&name),
                None => arms.attack.name.starts_with(name.as_bytes()).then_some(&arms.attack),
            }
        });
        (weapon_attack_speed(record, ias, rate), w.profile.wsm)
    }

    fn form_speed_inputs(&self, player: UnitId, skill_id: Option<i32>, player_mode: u32) -> FormSpeedInputs {
        let u = self.u(player);
        let row = skill_id.map(|s| self.skill_row(s));
        FormSpeedInputs {
            attack_rate: u.stat(stat::ATTACKRATE),
            velocity_percent: u.stat(stat::VELOCITYPERCENT),
            other_animrate: u.stat(stat::OTHER_ANIMRATE),
            faster: std::array::from_fn(|k| u.stat(anim::DIMINISHED_STATS[k].0)),
            sequence: player_mode == pmode::SEQUENCE,
            skill_flags: row.map(|r| r.flags),
            skill_attack_rate: row.is_some_and(|r| r.use_attack_rate()),
            meleeonly: self.any_state_flag(player, STATE_FLAG_MELEEONLY),
            attack_frames: 0,
        }
    }

    fn form_mode_speed(&mut self, player: UnitId, skill_id: i32, player_mode: u32, form: &skill_druid::Form) -> i32 {
        let (mode, record) = &form.modes[player_mode as usize];
        let row = anim::monster_anim_table_row(form.monster.id, *mode);
        let attack = uses_attack_rate(row, self.skill_row(skill_id).use_attack_rate());
        let (duration, rate) = if attack {
            let (duration, wsm) = self.st.combat.arms.get(&player)
                .map_or((UNARMED_ATTACK_SPEED, 0), |arms| self.form_weapon_speed(player, skill_id, arms));
            (duration, self.raw_skill_attack_rate(player, skill_id, wsm))
        } else {
            (0, 0)
        };
        let mut inputs = self.form_speed_inputs(player, Some(skill_id), player_mode);
        inputs.attack_rate = rate;
        inputs.attack_frames = calc_attack_frames(self.u(player).anim.frame_count, duration);
        let (speed, _) = form_anim_speed(&form.monster, *mode, record, &inputs);
        let frame = self.now();
        self.druid_log(skill_druid::DruidEvent::FormSpeed { frame, unit: player, mode: *mode, speed, attack_frames: inputs.attack_frames });
        speed
    }

    /// A form uses monster speed with no frame bonus. Compute it before replacing the frame count
    /// because attack timing depends on the previous mode. Keep the caller's settings outside a
    /// form.
    pub(crate) fn form_skill_anim(&mut self, player: UnitId, skill_id: i32, player_mode: u32, mut state: AnimState, bonus: u32) -> (AnimState, u32) {
        let Some(form) = self.active_form(player) else {
            return (state, bonus);
        };
        if form.modes.get(player_mode as usize).is_none_or(|(_, record)| record.name != state.record.name) {
            // The caller kept the human record (a mode the form does not replace).
            return (state, bonus);
        }
        state.speed = self.form_mode_speed(player, skill_id, player_mode, &form);
        (state, 0)
    }

    /// The Attack skill's `Attack1` under a form (`melee_attack1`): the form's record with the
    /// transformed speed and no frame bonus; `None` without a form.
    pub(crate) fn form_attack1(&mut self, player: UnitId) -> Option<(AnimState, u32)> {
        let form = self.active_form(player)?;
        let (mode, record) = form.modes.get(pmode::ATTACK1 as usize).cloned()?;
        self.druid_log(skill_druid::DruidEvent::Anim { frame: self.now(), unit: player, mode, record: record.name });
        let speed = self.form_mode_speed(player, skill::ATTACK, pmode::ATTACK1, &form);
        Some((AnimState::init(record, speed), 0))
    }

    /// Mode change used the old frame count. Initialize the attack clock again after the
    /// new record is installed, before scheduling its action and end events.
    pub(crate) fn init_form_attack_frame(&mut self, player: UnitId, skill_id: i32) {
        let Some(form) = self.active_form(player) else { return };
        let u = self.u(player);
        let Some((mode, record)) = form.modes.get(u.mode as usize) else { return };
        let row = anim::monster_anim_table_row(form.monster.id, *mode);
        if record.name != u.anim.record.name || !uses_attack_rate(row, self.skill_row(skill_id).use_attack_rate()) {
            return;
        }
        let speed = self.form_mode_speed(player, skill_id, u.mode, &form);
        self.um(player).anim.speed = speed;
    }

    /// Apply the class run bonus for Run and KnockBack. Scale the form's movement animation and
    /// fixed-point velocity by the velocity modifier and faster run/walk stat.
    pub(crate) fn form_motion(&self, player: UnitId, player_mode: u32, _arms: Option<&Arms>) -> Option<FormMotion> {
        let (form, class) = self.form_class(player)?;
        let (mode, record) = form.modes.get(player_mode as usize).cloned()?;
        let run_bonus = if matches!(mode, 0xD | 0xF) {
            let class_row = self.combat_rules().and_then(|r| r.classes.get(self.u(player).class.max(0) as usize).cloned());
            class_row.and_then(|c| run_velocity_bonus(c.walk_velocity, c.run_velocity))
        } else {
            None
        };
        let mut inputs = self.form_speed_inputs(player, self.st.combat.current_skill.get(&player).copied(), player_mode);
        inputs.velocity_percent += run_bonus.unwrap_or(0);
        let (speed, velocity) = form_anim_speed(&class, mode, &record, &inputs);
        Some(FormMotion { mode, record: record.name, speed, velocity: velocity.unwrap_or(0), run_bonus })
    }

    /// Update the transformed player's movement animation, log
    /// [`skill_druid::DruidEvent::FormSpeed`] and return the motion for path velocity. Return
    /// `None` outside a form.
    pub(crate) fn apply_form_motion(&mut self, player: UnitId, player_mode: u32) -> Option<FormMotion> {
        let motion = self.form_motion(player, player_mode, self.st.combat.arms.get(&player))?;
        let (form, _) = self.form_class(player)?;
        let (_, record) = form.modes.get(player_mode as usize).cloned()?;
        self.um(player).anim = AnimState::init(record, motion.speed);
        let frame = self.now();
        self.druid_log(skill_druid::DruidEvent::FormSpeed { frame, unit: player, mode: motion.mode, speed: motion.speed, attack_frames: 0 });
        Some(motion)
    }
}

impl CombatState {
    /// Current movement modifiers before the class run bonus. A form owns its own path velocity.
    pub(crate) fn human_movement_percent(&self, player: &Unit) -> Option<i32> {
        if self.rules.as_ref().and_then(|r| r.druid.active_form(player)).is_some() {
            return None;
        }
        let faster = anim::diminished(4, player.stat(anim::DIMINISHED_STATS[4].0));
        Some(player.stat(stat::VELOCITYPERCENT).wrapping_add(faster))
    }
}

impl crate::monster::live::Area {
    /// Applies [`Ctx::apply_form_motion`] for `client`'s player entering Walk/TownWalk/Run.
    pub(crate) fn apply_form_motion(&mut self, client: usize, player_mode: u32) -> Option<FormMotion> {
        self.with_ctx(|ctx| {
            let player = ctx.st.units.iter().position(|u| u.client == Some(client))? as UnitId;
            ctx.apply_form_motion(player, player_mode)
        })
    }
}
