//! Animation speed, frame advancement and event scheduling for player and monster combat.
//! Players use fixed sequence tables and monsters use the sequence in their skill slot.

use super::tables::{AnimRecord, MonClass, flag};

/// Mode change and animation end events.
pub(crate) const EVENT_MODE_CHANGE: u8 = 0;
pub(crate) const EVENT_END_ANIM: u8 = 1;

/// Classic mode flags in order are skill velocity, velocity, skill attack rate, attack rate and
/// fixed speed.
const ANIM_TABLE_CLASSIC: [[u8; 5]; 16] = [
    [0, 0, 0, 0, 1],
    [0, 0, 0, 0, 0],
    [0, 1, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 1, 0],
    [0, 0, 0, 1, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [1, 1, 1, 0, 0],
    [1, 1, 1, 0, 0],
    [1, 1, 1, 0, 0],
    [1, 1, 1, 0, 0],
    [0, 0, 0, 0, 1],
    [0, 0, 0, 0, 0],
    [1, 0, 1, 0, 0],
    [0, 1, 0, 0, 0],
];

/// Expansion mode flags for classes starting at 0x19A.
const ANIM_TABLE_EXPANSION: [[u8; 5]; 16] = [
    [0, 0, 0, 0, 1],
    [0, 0, 0, 0, 0],
    [0, 1, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 1, 0],
    [0, 0, 0, 1, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [1, 0, 1, 0, 0],
    [1, 0, 1, 0, 0],
    [1, 0, 1, 0, 0],
    [1, 0, 1, 0, 0],
    [0, 0, 0, 0, 1],
    [0, 0, 0, 0, 0],
    [1, 0, 1, 0, 0],
    [0, 1, 0, 0, 0],
];

/// Select classic rows below class 0x19A and expansion rows otherwise.
pub(crate) fn monster_anim_table_row(class_id: i32, mode: usize) -> [u8; 5] {
    let table = if class_id < 0x19A { &ANIM_TABLE_CLASSIC } else { &ANIM_TABLE_EXPANSION };
    table.get(mode).copied().unwrap_or([0; 5])
}

/// Current animation record, playback speed, frame count, position and action frame.
#[derive(Clone, Debug)]
pub(crate) struct AnimState {
    pub(crate) record: AnimRecord,
    pub(crate) speed: i32,
    pub(crate) frame_count: i32,
    pub(crate) gfx_frame: i32,
    pub(crate) action_frame: u8,
    /// Optional sequence playback state.
    pub(crate) seq: Option<Sequence>,
}

/// The sequence fields of a unit in a sequence mode.
#[derive(Clone, Debug)]
pub(crate) struct Sequence {
    pub(crate) rows: &'static [super::sequences::SeqRow],
    pub(crate) frame: i32,
    pub(crate) frame_count: i32,
    pub(crate) speed: i32,
    pub(crate) mode: u32,
}

impl Sequence {
    /// Return the current row and its event if the frame is unchanged. Otherwise use the last
    /// nonzero event crossed since the previous frame.
    fn frame_info(&self, end: i32) -> (u32, u32, u8) {
        let start = (self.frame >> 8) as usize;
        let row = self.rows.get(start).copied().unwrap_or_default();
        if self.frame == end {
            return (u32::from(row.mode), u32::from(row.frame), row.event);
        }
        let first = ((end >> 8) + 1) as usize;
        let mut event = 0;
        if first <= start {
            for r in &self.rows[first.min(self.rows.len())..(start + 1).min(self.rows.len())] {
                if r.event != 0 {
                    event = r.event;
                }
            }
        }
        (u32::from(row.mode), u32::from(row.frame), event)
    }

    /// Get the sequence event for a whole frame.
    fn event(&self, frame: i32) -> u8 {
        self.rows.get(frame as usize).map_or(0, |r| r.event)
    }
}

impl Default for AnimState {
    fn default() -> Self {
        Self {
            record: AnimRecord::default_record(),
            speed: 0x100,
            frame_count: 0x800 << 8,
            gfx_frame: 0,
            action_frame: 0,
            seq: None,
        }
    }
}

impl AnimState {
    /// Clear sequence state and frame position, recompute speed and store the frame count in 8.8
    /// units.
    pub(crate) fn init(record: AnimRecord, speed: i32) -> Self {
        let frame_count = (record.frames as i32) << 8;
        Self { record, speed, frame_count, gfx_frame: 0, action_frame: 0, seq: None }
    }

    /// Start the sequence at zero without an attack frame bonus.
    pub(crate) fn init_sequence(record: AnimRecord, table: super::sequences::SeqTable, speed: i32) -> Self {
        let seq = Sequence { rows: table.rows, frame: 0, frame_count: table.counter1 << 8, speed, mode: 0 };
        let mut anim = Self { record, speed, frame_count: table.counter2 << 8, gfx_frame: 0, action_frame: 0, seq: Some(seq) };
        anim.update_sequence_mode(0);
        anim
    }

    /// Update the displayed frame, mode and action from the current row. Return whether the mode
    /// changed.
    fn update_sequence_mode(&mut self, end: i32) -> bool {
        let Some(seq) = self.seq.as_mut() else { return false };
        let previous = seq.mode;
        let (mode, frame, event) = seq.frame_info(end);
        seq.mode = mode;
        self.gfx_frame = (frame << 8) as i32;
        self.action_frame = event;
        mode != previous
    }
}

fn clamp_speed(value: u32) -> i32 {
    (value as i32).clamp(0, 0x7FFF)
}

/// Monster stats used to compute animation speed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SpeedStats {
    pub(crate) attack_rate: i32,
    pub(crate) velocity_percent: i32,
    pub(crate) other_animrate: i32,
    pub(crate) holy_shield: bool,
    /// Runtime movement flags and the separate UseAttackRate setting of the current skill.
    pub(crate) skill_flags: u32,
    pub(crate) skill_attack_rate: bool,
    /// Raw item bonuses to attack, hit recovery, casting, blocking and movement speed.
    pub(crate) faster: [i32; 5],
}

/// Stat IDs and bases for diminishing returns.
pub(crate) const DIMINISHED_STATS: [(u32, i32); 5] = [(93, 0x78), (99, 0x78), (105, 0x78), (102, 0x78), (96, 0x96)];

/// Compute `base * value / (base + value)` with truncating 32-bit division.
pub(crate) fn diminished(index: usize, value: i32) -> i32 {
    if value == 0 {
        return 0;
    }
    let base = DIMINISHED_STATS[index].1;
    base.wrapping_mul(value) / base.wrapping_add(value)
}

impl Default for SpeedStats {
    /// Default attack and animation rates are 100, with velocity at 75 percent.
    fn default() -> Self {
        Self { attack_rate: 100, velocity_percent: 75, other_animrate: 100, holy_shield: false, skill_flags: 0, skill_attack_rate: false, faster: [0; 5] }
    }
}

/// A rate change can also affect the sequence clock or the movement path.
pub(crate) enum RateUpdate {
    AnimationOnly,
    Sequence,
    Velocity(i32),
}

/// Monster animation speed and the additional clock or velocity to update.
pub(crate) fn monster_anim_speed(
    class: &MonClass,
    mode: u32,
    record: &AnimRecord,
    stats: SpeedStats,
) -> (i32, RateUpdate) {
    use RateUpdate::{AnimationOnly, Sequence, Velocity};
    let mode = mode as usize;
    // Apply diminishing returns to the five rate bonuses.
    let dim = |k: usize| diminished(k, stats.faster[k]);
    let (dim0, dim1, dim2, dim3, dim4) = (dim(0), dim(1), dim(2), dim(3), dim(4));
    if mode == 7 {
        let base = (dim2 + 100).min(0xAF);
        return (clamp_speed((record.speed as u32).wrapping_mul(base as u32) / 100), Sequence);
    }
    if mode == 6 {
        let base = if stats.holy_shield { 100 } else { 0x32 };
        let value = (record.speed as u32).wrapping_mul((base + dim3) as u32) / 100;
        return (clamp_speed(value.max(1)), AnimationOnly);
    }
    if mode == 3 {
        let value = (record.speed as u32).wrapping_mul((dim1 + 0x32) as u32) / 100;
        return (clamp_speed(value), AnimationOnly);
    }
    if mode == 13 {
        return (anim_frame_time(class, mode as u32).clamp(0, 0x7FFF), Velocity(0x1000));
    }
    let row = if class.id < 0x19A { ANIM_TABLE_CLASSIC[mode] } else { ANIM_TABLE_EXPANSION[mode] };
    let moving_skill = row[0] != 0 && stats.skill_flags & 0x1001 == 1;
    let velocity_modifier = if class.flag(flag::NPC) { mode == 2 || mode == 15 } else { row[1] != 0 || moving_skill };
    if velocity_modifier {
        let percent = (stats.velocity_percent + dim4).max(0x19);
        let speed = clamp_speed((anim_frame_time(class, mode as u32) * percent / 100) as u32);
        let velocity = (i32::from(class.velocity) << 8) * percent / 100;
        return (speed, Velocity(velocity));
    }
    if row[3] != 0 || (row[2] != 0 && stats.skill_attack_rate) {
        let rate = (stats.attack_rate + dim0).clamp(0xF, 0xAF);
        return (clamp_speed((record.speed as u32).wrapping_mul(rate as u32) / 100), Sequence);
    }
    if row[4] != 0 {
        return (record.speed.clamp(0, 0x7FFF), AnimationOnly);
    }
    let rate = stats.other_animrate.clamp(0xF, 0xAF);
    (clamp_speed((record.speed as u32).wrapping_mul(rate as u32) / 100), AnimationOnly)
}

/// Use the load-time walk value outside Run mode.
fn anim_frame_time(class: &MonClass, mode: u32) -> i32 {
    if mode != 15 { class.walk_anim_speed } else { class.run_anim_speed }
}

/// For untransformed single-weapon attacks, scale record speed by the attack rate plus diminished
/// bonuses clamped to 0x0F..=0xAF.
pub(crate) fn player_attack_speed(record: &AnimRecord, attack_rate: i32) -> i32 {
    let rate = attack_rate.clamp(0xF, 0xAF);
    clamp_speed((record.speed as u32).wrapping_mul(rate as u32) / 100)
}

/// The seven-column attack bonus table gives no bonus to additional classes.
pub(crate) fn player_frame_bonus(class: i32, weapon_anim_class: u32) -> u32 {
    const TABLE: [u32; 98] = [
        1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        2, 2, 0, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 0,
        2, 2, 0, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 0,
        2, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    TABLE.chunks_exact(7).nth(weapon_anim_class as usize)
        .and_then(|row| row.get(class as usize)).copied().unwrap_or(0)
}

/// Schedule animation events and return the updated graphics frame.
pub(crate) fn setup_anim_timer_events(
    anim: &mut AnimState,
    now: u32,
    frame_bonus: u32,
    mut set_event: impl FnMut(u8, u32, i32, i32),
) {
    let (speed, total) = match anim.seq.as_ref() {
        Some(seq) => (seq.speed as u32, seq.frame_count),
        None => (anim.speed as u32, anim.frame_count),
    };
    if speed == 0 {
        set_event(EVENT_END_ANIM, now.wrapping_add(1), 0, 0);
        return;
    }
    let mut next = now;
    let mut accum = ((frame_bonus << 8) + speed) as i32;
    let mut frame = ((frame_bonus << 8) as i32) >> 8;
    let mut event_data = 0;
    while accum < total {
        let index = accum >> 8;
        next = next.wrapping_add(1);
        while frame <= index && frame < 0x90 {
            let kind = match anim.seq.as_ref() {
                Some(seq) => seq.event(frame),
                None => anim.record.flags[frame as usize],
            };
            match kind {
                kind @ (1 | 2 | 4) => {
                    set_event(EVENT_MODE_CHANGE, next, i32::from(kind), event_data);
                    event_data += 1;
                }
                3 => set_event(EVENT_MODE_CHANGE, next, 3, 0),
                _ => {}
            }
            frame += 1;
        }
        accum = accum.wrapping_add(speed as i32);
    }
    if next == now {
        next = next.wrapping_add(1);
    }
    set_event(EVENT_END_ANIM, next.wrapping_add(1), 0, 0);
    anim.gfx_frame = (now << 8) as i32;
}

/// After clearing old timers, scale elapsed frames by `100 - percent`. Queue remaining events 1
/// through 4 as mode changes, then end the animation. An initial index of -1 has no event.
pub(crate) fn setup_anim_timer_events_from_percent(
    anim: &mut AnimState,
    now: u32,
    percent: i32,
    set_event: impl FnMut(u8, u32, i32, i32),
) {
    let elapsed = now.wrapping_sub((anim.gfx_frame >> 8) as u32) as i32;
    let offset = elapsed.wrapping_mul(100 - percent) / 100;
    arm_from_offset(anim, now, offset, set_event);
}

/// After clearing old timers, subtract a positive delay from elapsed frames and reschedule as in
/// [`setup_anim_timer_events_from_percent`]. Ignore nonpositive delays.
pub(crate) fn setup_anim_timer_events_with_delay(
    anim: &mut AnimState,
    now: u32,
    delay: i32,
    set_event: impl FnMut(u8, u32, i32, i32),
) {
    if delay <= 0 {
        return;
    }
    let offset = (now.wrapping_sub((anim.gfx_frame >> 8) as u32) as i32).wrapping_sub(delay);
    arm_from_offset(anim, now, offset, set_event);
}

/// Set the graphics frame to `(now - offset) << 8`, then queue remaining action events and the
/// animation end.
fn arm_from_offset(anim: &mut AnimState, now: u32, mut offset: i32, mut set_event: impl FnMut(u8, u32, i32, i32)) {
    anim.gfx_frame = (now.wrapping_sub(offset as u32) << 8) as i32;
    let (speed, total) = match anim.seq.as_ref() {
        Some(seq) => (seq.speed, seq.frame_count),
        None => (anim.speed, anim.frame_count),
    };
    if speed == 0 {
        set_event(EVENT_END_ANIM, now.wrapping_add(1), 0, 0);
        return;
    }
    let mut next = now;
    let mut index = offset - 1;
    offset = offset.wrapping_mul(0x100);
    let mut accum = offset.wrapping_add(speed);
    while accum < total {
        next = next.wrapping_add(1);
        offset = offset.wrapping_add(speed);
        accum = accum.wrapping_add(speed);
        while index <= offset >> 8 {
            let kind = if index < 0 {
                0
            } else {
                match anim.seq.as_ref() {
                    Some(seq) => seq.event(index),
                    None => anim.record.flags.get(index as usize).copied().unwrap_or(0),
                }
            };
            if (1..=4).contains(&kind) {
                set_event(EVENT_MODE_CHANGE, next, i32::from(kind), 0);
            }
            index += 1;
        }
    }
    if next == now {
        next = next.wrapping_add(1);
    }
    set_event(EVENT_END_ANIM, next.wrapping_add(1), 0, 0);
}

/// Restart at `frame` after clearing both timers. Schedule mode events from `frame - 1` onward and
/// end the animation after the last row.
pub(crate) fn setup_anim_timer_events_from_frame(anim: &mut AnimState, now: u32, frame: i32, mut set_event: impl FnMut(u8, u32, i32, i32)) {
    anim.gfx_frame = (now.wrapping_sub(frame as u32) << 8) as i32;
    let (speed, total) = match anim.seq.as_ref() {
        Some(seq) => (seq.speed, seq.frame_count),
        None => (anim.speed, anim.frame_count),
    };
    if speed == 0 {
        set_event(EVENT_END_ANIM, now.wrapping_add(1), 0, 0);
        return;
    }
    let mut next = now;
    let mut index = frame - 1;
    let mut offset = frame.wrapping_mul(0x100);
    let mut accum = offset.wrapping_add(speed);
    while accum < total {
        next = next.wrapping_add(1);
        offset = offset.wrapping_add(speed);
        accum = accum.wrapping_add(speed);
        while index <= offset >> 8 {
            let kind = if index < 0 {
                0
            } else {
                match anim.seq.as_ref() {
                    Some(seq) => seq.event(index),
                    None => anim.record.flags.get(index as usize).copied().unwrap_or(0),
                }
            };
            if (1..=4).contains(&kind) {
                set_event(EVENT_MODE_CHANGE, next, i32::from(kind), 0);
            }
            index += 1;
        }
    }
    if next == now {
        next = next.wrapping_add(1);
    }
    set_event(EVENT_END_ANIM, next.wrapping_add(1), 0, 0);
}

/// Advance playback with the attack frame bonus.
pub(crate) fn advance_anim_frame(anim: &mut AnimState, frame_bonus: u32) {
    anim.action_frame = 0;
    if let Some(seq) = anim.seq.as_mut() {
        let old = seq.frame;
        let next = seq.speed.wrapping_add(old);
        seq.frame = if next >= seq.frame_count { next - seq.frame_count } else { next };
        anim.frame_count = anim.frame_count.wrapping_sub(seq.speed);
        anim.update_sequence_mode(old);
        return;
    }
    let mark = |anim: &mut AnimState, frame: i32| {
        if (0..0x90).contains(&frame) {
            let value = anim.record.flags[frame as usize];
            if (1..=4).contains(&value) {
                anim.action_frame = value;
            }
        }
    };
    let mut previous = anim.gfx_frame >> 8;
    if anim.speed >= 0x100 {
        previous += 1;
    }
    anim.gfx_frame = anim.gfx_frame.wrapping_add(anim.speed);
    while anim.gfx_frame >= anim.frame_count {
        for frame in previous..(anim.frame_count >> 8) {
            mark(anim, frame);
        }
        anim.gfx_frame -= anim.frame_count;
        previous = 0;
        anim.gfx_frame += (frame_bonus << 8) as i32;
    }
    let last = anim.gfx_frame >> 8;
    for frame in previous..=last {
        mark(anim, frame);
    }
}

/// Check whether playback has reached the end of the cycle.
pub(crate) fn is_at_end_of_frame_cycle(anim: &AnimState) -> bool {
    if anim.seq.is_some() {
        return anim.frame_count <= 0;
    }
    anim.speed + anim.gfx_frame >= anim.frame_count
}
