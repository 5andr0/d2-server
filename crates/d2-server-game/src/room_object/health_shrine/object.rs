use std::collections::BTreeMap;

use super::{ACT, CLASS, Error, ROOM_ORIGIN};
use crate::{
    room_object::{
        ObjectRecord, ObjectRow, ObjectState, ObjectTimer, RestoreEffect, RestoreWorld,
        RetireEffect, retire_object,
    },
    seed::Seed,
    unit_timers::{
        TimerError, TimerFamily, UnitTimer,
        mixed::{UnitTimerEdits, UnitTimerQueue},
    },
};

pub(super) const DO_UPDATE: u32 = 1;
pub(super) const TARGETABLE: u32 = 2;
pub(super) const SEED_SET: u32 = 0x10;
const HAS_TEXT: u32 = 0x100;
pub(super) const LINKED_UPDATE: u32 = 0x2000;
const IS_INIT: u32 = 0x0100_0000;
const RESURRECT: u32 = 0x0200_0000;
const EXPANSION_SERVER: u32 = 0x0600_0000;

const END_ANIMATION: u8 = 1;
const RESET: u8 = 5;
const HOVER: u8 = 6;
const HEALTH_ROW: ObjectRow = ObjectRow {
    restore: true,
    restore_virgins: false,
    cycle_mode_one: false,
    has_mode_two: true,
    shrine: true,
    growable: false,
};

pub(super) struct Live {
    pub state: ObjectState,
    pub activator: Option<u32>,
    pub shrine_row: u8,
    hover: bool,
    // Frame count, initial graphics frame and animation speed in Q8. Creation sets the mode
    // directly. Subsequent mode changes initialize these fields.
    pub animation: (u32, u32, i16),
}

impl Live {
    fn change_mode(&mut self, mode: i32) {
        self.state.flags |= DO_UPDATE | LINKED_UPDATE;
        self.state.mode = mode;
        // Class 77: Sync = 1, Start[0..2] = 0, FrameDelta[0..2] = [0,128].
        self.animation = match mode {
            0 => (1 << 8, 0, 0),
            1 => (16 << 8, 0, 128),
            _ => unreachable!("shrine ChangeAnimMode only activates or resets"),
        };
    }
}

pub(super) struct Objects {
    pub frame: i32,
    counter: u32,
    level: u8,
    pub seed: Seed,
    pub live: Option<Live>,
    pub records: BTreeMap<(u8, [i32; 2]), ObjectRecord>,
    timers: UnitTimerQueue<u32, ()>,
    pub last_reset: Option<(u32, i32)>,
    pub reset_count: u32,
    pub spawn_flag_argument: u32,
}

impl Objects {
    pub fn new(counter: u32, seed: Seed, level: u8) -> Self {
        Self {
            frame: 0,
            counter,
            level,
            seed,
            live: None,
            records: BTreeMap::new(),
            timers: UnitTimerQueue::default(),
            last_reset: None,
            reset_count: 0,
            spawn_flag_argument: 0,
        }
    }

    pub fn timers_for(&self, guid: u32) -> Vec<ObjectTimer> {
        self.timers
            .pending_delayed(TimerFamily::Object)
            .filter(|(_, t)| t.unit == guid)
            .map(|(frame, t)| ObjectTimer {
                frame,
                kind: t.kind,
            })
            .collect()
    }

    fn schedule(&mut self, frame: i32, due: i32, guid: u32, kind: u8) {
        self.timers
            .schedule(
                frame,
                due,
                UnitTimer {
                    family: TimerFamily::Object,
                    unit: guid,
                    kind,
                    arg1: 0,
                    arg2: 0,
                    callback: None,
                },
            )
            .expect("preflighted positive object deadline");
    }

    pub fn activate(&mut self, frame: i32, guid: u32, player: u32) -> Result<(), Error> {
        let shrine = self
            .live
            .as_mut()
            .filter(|s| s.state.guid == guid && s.state.mode == 0 && s.activator.is_none())
            .ok_or(Error::CannotActivate)?;
        let reset = frame
            .checked_add(1 + 5 * 1200)
            .ok_or(Error::Timer(TimerError::FrameOverflow))?;
        shrine.activator = Some(player + 1);
        shrine.change_mode(1);
        shrine.hover = true;
        shrine.state.flags |= HAS_TEXT;
        self.schedule(frame, frame + 300, guid, HOVER);
        self.schedule(frame, reset, guid, RESET);
        self.schedule(frame, frame + 16 + 1, guid, END_ANIMATION);
        Ok(())
    }

    pub fn dispatch_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut UnitTimerQueue<u32, ()>,
        impl FnMut(&mut UnitTimerEdits<'_, u32, ()>, &UnitTimer<u32, Option<()>>),
    ) {
        let Self {
            live,
            timers,
            last_reset,
            reset_count,
            ..
        } = self;
        (
            timers,
            move |_: &mut UnitTimerEdits<'_, u32, ()>, timer: &UnitTimer<u32, Option<()>>| {
                let Some(shrine) = live.as_mut().filter(|s| s.state.guid == timer.unit) else {
                    return;
                };
                match timer.kind {
                    END_ANIMATION if shrine.state.mode == 1 => {
                        // Opening sets mode 2 directly and keeps collision enabled.
                        shrine.state.mode = 2;
                    }
                    RESET => {
                        shrine.change_mode(0);
                        shrine.activator = None;
                        *last_reset = Some((timer.unit, frame));
                        *reset_count += 1;
                    }
                    HOVER if shrine.hover => {
                        // The four-digit message expires after 4*8+125 frames,
                        // always before this class's first 300-frame hover check.
                        shrine.hover = false;
                        shrine.state.flags |= LINKED_UPDATE | HAS_TEXT;
                    }
                    _ => {}
                }
            },
        )
    }

    pub fn clear_update_flags(&mut self) {
        if let Some(shrine) = &mut self.live {
            shrine.state.flags &= !(DO_UPDATE | HAS_TEXT | SEED_SET | LINKED_UPDATE);
        }
    }

    pub fn retire(&mut self, guid: u32) {
        let state = self.live.as_ref().expect("linked shrine").state;
        assert_eq!(guid, state.guid);
        let timers = self.timers_for(guid);
        // LevelDefs[2].SaveMonsters = 1. The input timer snapshot and the
        // cancellations below use the same dispatch queue.
        retire_object(
            state,
            HEALTH_ROW,
            true,
            self.frame,
            &timers,
            |effect| match effect {
                RetireEffect::CancelEndAnimation => {
                    self.timers
                        .cancel(TimerFamily::Object, &guid, END_ANIMATION, 0)
                }
                RetireEffect::SetMode(mode) => self.live.as_mut().unwrap().state.mode = mode,
                RetireEffect::Store(record) => {
                    let previous = self.records.insert((ACT, ROOM_ORIGIN), record);
                    assert!(previous.is_none(), "one live shrine per archive");
                }
                RetireEffect::FreeUnit => {
                    self.timers.remove_unit(TimerFamily::Object, &guid);
                    self.live = None;
                }
                RetireEffect::MarkDetached | RetireEffect::ClearRoomLink => {
                    unreachable!("ordinary shrine")
                }
            },
        );
    }
}

impl RestoreWorld for Objects {
    type Unit = u32;

    fn lookup(&mut self, guid: u32) -> Option<u32> {
        self.live
            .as_ref()
            .filter(|s| s.state.guid == guid)
            .map(|s| s.state.guid)
    }

    fn relocate(&mut self, _: u32, _: [i32; 2]) {
        unreachable!("ordinary shrine is freed");
    }
    fn mark_seed_set(&mut self, _: u32) {
        unreachable!("ordinary shrine is recreated");
    }

    fn spawn(&mut self, class_id: i32, position: [i32; 2], mode: i32, flags: u32) -> u32 {
        assert!(self.live.is_none() && class_id == CLASS);
        self.counter = self.counter.wrapping_add(1);
        if self.counter == u32::MAX {
            self.counter = 1;
        }

        // Category 2 rows require level 1 or 2. Try at most eight draws, then map row 4 to Health.
        let mut row = [2, 4][self.seed.draw_below(2) as usize];
        for _ in 1..8 {
            if row == 2 || self.level >= 2 {
                break;
            }
            row = [2, 4][self.seed.draw_below(2) as usize];
        }
        let shrine_row = if row == 4 { 2 } else { row };
        self.spawn_flag_argument = flags;
        let mut primary = SEED_SET | LINKED_UPDATE | IS_INIT | RESURRECT;
        if mode == 0 {
            primary |= TARGETABLE;
        }
        self.live = Some(Live {
            state: ObjectState {
                class_id,
                position,
                mode,
                guid: self.counter,
                flags: primary,
                flags_ex: EXPANSION_SERVER,
                shrine_id: shrine_row,
                spark: 0,
                drop_code: 0,
            },
            shrine_row,
            activator: None,
            hover: false,
            animation: (0, 0, 0),
        });
        self.counter
    }

    fn classify(&self, _: u32) -> ObjectRow {
        HEALTH_ROW
    }

    fn apply(&mut self, unit: u32, effect: RestoreEffect) {
        let shrine = self.live.as_mut().expect("fresh shrine");
        assert_eq!(shrine.state.guid, unit);
        match effect {
            RestoreEffect::ScheduleActiveState(due) => self.schedule(self.frame, due, unit, RESET),
            RestoreEffect::SetShrineId(id) => shrine.state.shrine_id = id,
            RestoreEffect::BindShrineRow(id) => shrine.shrine_row = id,
            RestoreEffect::SetSpark(value) => shrine.state.spark = value,
            RestoreEffect::SetDropCode(value) => shrine.state.drop_code = value,
            RestoreEffect::RestoreGrowth { .. } => unreachable!("ordinary shrine"),
        }
    }
}
