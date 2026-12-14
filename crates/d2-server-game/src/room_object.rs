//! Disposition of one live object and consumption of one inactive object record.
//! The caller owns rooms, live identities, timers and the per-room record list.

pub mod health_shrine;

const RESURRECT: u32 = 0x0200_0000;
const DETACHED: u32 = 0x100;
const ACTIVE_STATE: u8 = 5;

/// Object-table predicates, including the independent shrine and growth subclass bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjectRow {
    pub restore: bool,
    pub restore_virgins: bool,
    pub cycle_mode_one: bool,
    pub has_mode_two: bool,
    pub shrine: bool,
    pub growable: bool,
}

/// State at the start of the unit's idle-room disposition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectState {
    pub class_id: i32,
    pub position: [i32; 2],
    pub mode: i32,
    pub guid: u32,
    pub flags: u32,
    pub flags_ex: u32,
    pub shrine_id: u8,
    pub spark: u8,
    pub drop_code: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectTimer {
    pub kind: u8,
    pub frame: i32,
}

/// In-memory reconstruction state. Two fields have different interpretations
/// depending on the saving and restoring branches. Keeping their actual values
/// also preserves behavior when the destination row or extended flags differ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectRecord {
    pub class_id: i32,
    pub position: [i32; 2],
    pub mode: i32,
    pub flags: u32,
    pub flags_ex: u32,
    pub saved_frame: i32,
    pub identity_or_high: u32,
    pub spark_or_low: u32,
    pub shrine_id: u8,
    pub drop_code: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetireEffect {
    /// Cancel every type-1 unit timer, regardless of its arguments.
    CancelEndAnimation,
    /// Set extended unit flag 0x100 on the live object before storing it.
    MarkDetached,
    /// Assign the live mode directly during the snapshot, before storing it.
    SetMode(i32),
    /// Insert at the head of the inactive object/unit list for this room.
    Store(ObjectRecord),
    /// Detach the live object, preserving its table identity and remaining timers.
    ClearRoomLink,
    /// Tear down the live object, including its table identity and remaining timers.
    FreeUnit,
}

/// Apply effects synchronously within the retiring world's per-unit callback.
/// `timers` is this object's timer list at disposition. Removing type 1 does
/// not change the type-5 deadline used below. Effects are ordered and terminal
/// world failures do not roll them back.
pub fn retire_object(
    object: ObjectState,
    row: ObjectRow,
    level_saves: bool,
    frame: i32,
    timers: &[ObjectTimer],
    mut apply: impl FnMut(RetireEffect),
) {
    let keep_live = matches!(object.class_id, 0x3b | 0x3c);
    let store = keep_live
        || ((level_saves || object.flags & RESURRECT != 0)
            && row.restore
            && object.spark & 2 == 0
            && (!row.restore_virgins || object.mode == 0));

    apply(RetireEffect::CancelEndAnimation);
    let mut flags_ex = object.flags_ex;
    if keep_live {
        flags_ex |= DETACHED;
        apply(RetireEffect::MarkDetached);
    }

    if store {
        let mode = if object.mode == 1 && !row.cycle_mode_one && row.has_mode_two {
            apply(RetireEffect::SetMode(2));
            2
        } else {
            object.mode
        };
        let (identity_or_high, spark_or_low) = if row.shrine {
            let deadline = timers
                .iter()
                .filter(|timer| timer.kind == ACTIVE_STATE && timer.frame > 0)
                .map(|timer| timer.frame)
                .min()
                .unwrap_or(0) as u32;
            (deadline >> 16, deadline & 0xffff)
        } else if keep_live || object.class_id == 100 {
            (object.guid, 0)
        } else {
            (0, u32::from(object.spark))
        };
        apply(RetireEffect::Store(ObjectRecord {
            class_id: object.class_id,
            position: object.position,
            mode,
            flags: object.flags,
            flags_ex,
            saved_frame: frame,
            identity_or_high,
            spark_or_low,
            shrine_id: object.shrine_id,
            drop_code: object.drop_code,
        }));
    }

    apply(if keep_live {
        RetireEffect::ClearRoomLink
    } else {
        RetireEffect::FreeUnit
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreEffect {
    SetShrineId(u8),
    SetSpark(u8),
    SetDropCode(u32),
    /// Request a type-5 event at this absolute signed frame, with zero arguments.
    ScheduleActiveState(i32),
    BindShrineRow(u8),
    /// Delegate the subclass-specific growth and type-2 events to the world.
    RestoreGrowth {
        saved_frame: i32,
        stage: u8,
        current_frame: i32,
    },
}

/// A synchronous adapter bound to the room currently being populated.
pub trait RestoreWorld {
    type Unit: Copy;

    /// Look up a live object in this game's object identity table.
    fn lookup(&mut self, guid: u32) -> Option<Self::Unit>;
    /// Reattach the same object to the destination act and room. Clear extended
    /// flag 0x100, rebuild its static path and mode-dependent collision, and
    /// perform the room and update-list bookkeeping of object relocation.
    fn relocate(&mut self, unit: Self::Unit, position: [i32; 2]);
    /// Set primary flag 0x10 on the relocated object.
    fn mark_seed_set(&mut self, unit: Self::Unit);
    /// Allocate a new object; inability to spawn is terminal for this world.
    fn spawn(&mut self, class_id: i32, position: [i32; 2], mode: i32, flags: u32) -> Self::Unit;
    fn classify(&self, unit: Self::Unit) -> ObjectRow;
    fn apply(&mut self, unit: Self::Unit, effect: RestoreEffect);
}

/// Consume one record during the population pass's inactive-restore effect.
pub fn restore_object(record: ObjectRecord, frame: i32, world: &mut impl RestoreWorld) {
    if record.flags_ex & DETACHED != 0 {
        if let Some(unit) = world.lookup(record.identity_or_high) {
            world.relocate(unit, record.position);
            world.mark_seed_set(unit);
            world.apply(unit, RestoreEffect::SetShrineId(record.shrine_id));
        }
        return;
    }

    let unit = world.spawn(record.class_id, record.position, record.mode, record.flags);
    let row = world.classify(unit);
    if row.shrine && record.saved_frame != 0 {
        let deadline = ((record.identity_or_high << 16) | (record.spark_or_low & 0xffff)) as i32;
        if deadline > 0 {
            let due = if deadline <= frame {
                frame.wrapping_add(1)
            } else {
                deadline
            };
            world.apply(unit, RestoreEffect::ScheduleActiveState(due));
        }
        world.apply(unit, RestoreEffect::SetShrineId(record.shrine_id));
        world.apply(unit, RestoreEffect::BindShrineRow(record.shrine_id));
    } else if row.growable {
        world.apply(
            unit,
            RestoreEffect::RestoreGrowth {
                saved_frame: record.saved_frame,
                stage: record.shrine_id,
                current_frame: frame,
            },
        );
    } else {
        world.apply(unit, RestoreEffect::SetShrineId(record.shrine_id));
        world.apply(unit, RestoreEffect::SetSpark(record.spark_or_low as u8));
        if record.drop_code != 0 {
            world.apply(unit, RestoreEffect::SetDropCode(record.drop_code));
        }
    }
}
