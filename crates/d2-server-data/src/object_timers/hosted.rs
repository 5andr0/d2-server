//! Create preset objects, dispatch their timers and send room updates to clients.
//!
//! New rooms create objects after the frame's environment update. Object timers
//! run after missile, player and monster timers. Each placed object joins the
//! front of the update list at most once per frame. Send each visible room's
//! updates to all interested clients before clearing the list.
//!
//! The caller draws each unit's seed. These rooms keep no collision map, and
//! their initializers produce no hover text. [`ObjectClass::check_supported`]
//! rejects classes requiring shrine (0x4D) or portal (0x60) updates.
//! [`HostedObjects::place`] accepts counterattacking objects only in town,
//! where attacks consume no draws and deal no damage. The live world handles
//! damage outside town.

use d2_gs::{d2gs_messages::{ServerMessage, s2c}, skill_casts::CastPacket};

use super::{
    ObjectControlStream, ObjectEffect, ObjectRow, ObjectUnit, RoomOccupant, deactivate_shrine,
    open_object, slot, update_day_night, update_hover_text_expiry, update_proximity, update_trap,
};
use crate::unit_timers::{DelayedUnitTimers, TimerError, TimerFamily, UnitTimer};

pub const OBJECTS_RECORD_SIZE: usize = 0x1c0;
const UNIT_OBJECT: u8 = 2;

pub const UNITFLAG_DOUPDATE: u32 = 0x1;
pub const UNITFLAG_TARGETABLE: u32 = 0x2;
pub const UNITFLAG_INITSEEDSET: u32 = 0x10;
pub const UNITFLAG_HASTXTMSG: u32 = 0x100;
pub const UNITFLAG_HASEVENTSOUND: u32 = 0x400;
pub const UNITFLAG_ISLINKREFRESHMSG: u32 = 0x2000;

/// Supported initializers for inert objects, fires, floor traps and fissures.
pub const SUPPORTED_INIT_FNS: [u8; 4] = [0, 22, 24, 58];
/// Initializers whose timers can trigger counterattacks.
const COUNTER_ATTACK_INIT_FNS: [u8; 2] = [22, 24];

/// The objects.txt (objects.bin) fields the hosted runtime reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectClass {
    pub class_id: u16,
    pub selectable: [bool; 8],
    pub size_x: i32,
    /// Per-mode frame counts converted to 8.8 fixed point.
    pub frame_count: [u32; 8],
    pub has_collision: [bool; 8],
    pub pre_operate: bool,
    pub modes: [bool; 8],
    pub subclass: u8,
    pub parm0: i32,
    pub init_fn: u8,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObjectClassError {
    Truncated,
    MissingRow { class_id: u16, rows: u32 },
    UnsupportedInitFn { class_id: u16, init_fn: u8 },
    UnsupportedSubclass { class_id: u16, subclass: u8 },
}

impl std::fmt::Display for ObjectClassError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => write!(f, "objects.bin is truncated"),
            Self::MissingRow { class_id, rows } => {
                write!(f, "objects.bin has {rows} rows, no class {class_id}")
            }
            Self::UnsupportedInitFn { class_id, init_fn } => write!(
                f,
                "object class {class_id} uses InitFn {init_fn}, which the hosted runtime does not create"
            ),
            Self::UnsupportedSubclass { class_id, subclass } => write!(
                f,
                "object class {class_id} has subclass {subclass:#x} (shrine or portal state output is not hosted)"
            ),
        }
    }
}

fn read_u32(record: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(record[offset..offset + 4].try_into().unwrap())
}

fn flags8(record: &[u8], offset: usize) -> [bool; 8] {
    std::array::from_fn(|index| record[offset + index] != 0)
}

impl ObjectClass {
    /// Read one 0x1C0-byte `objects.bin` record by class ID.
    pub fn read(objects_bin: &[u8], class_id: u16) -> Result<Self, ObjectClassError> {
        let rows = objects_bin
            .get(..4)
            .map(|count| u32::from_le_bytes(count.try_into().unwrap()))
            .ok_or(ObjectClassError::Truncated)?;
        if u32::from(class_id) >= rows {
            return Err(ObjectClassError::MissingRow { class_id, rows });
        }
        let start = 4 + usize::from(class_id) * OBJECTS_RECORD_SIZE;
        let record = objects_bin
            .get(start..start + OBJECTS_RECORD_SIZE)
            .ok_or(ObjectClassError::Truncated)?;
        Ok(Self {
            class_id,
            selectable: flags8(record, 0xC4),
            size_x: read_u32(record, 0xD0) as i32,
            frame_count: std::array::from_fn(|index| read_u32(record, 0xD8 + index * 4) << 8),
            has_collision: flags8(record, 0x120),
            pre_operate: record[0x13D] != 0,
            modes: flags8(record, 0x13F),
            subclass: record[0x167],
            parm0: read_u32(record, 0x178) as i32,
            init_fn: record[0x1B1],
        })
    }

    /// Reject unsupported initializers and shrine or portal subclasses.
    pub fn check_supported(&self) -> Result<(), ObjectClassError> {
        if !SUPPORTED_INIT_FNS.contains(&self.init_fn) {
            return Err(ObjectClassError::UnsupportedInitFn {
                class_id: self.class_id,
                init_fn: self.init_fn,
            });
        }
        if self.subclass & 5 != 0 {
            return Err(ObjectClassError::UnsupportedSubclass {
                class_id: self.class_id,
                subclass: self.subclass,
            });
        }
        Ok(())
    }

    fn row(&self) -> ObjectRow {
        ObjectRow {
            operating_frame_count: self.frame_count[1],
            has_opened_mode: self.modes[2],
            opened_collision: self.has_collision[2],
            parm0: self.parm0,
            shrine: self.subclass & 1 != 0,
        }
    }
}

/// One player in the object's room list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoomPlayer {
    pub guid: u32,
    pub position: [i32; 2],
    /// Player footprint width used for collision checks.
    pub size_x: i32,
    pub mode: i32,
}

/// Subtract both half-widths on each axis, then add half the smaller
/// remaining gap to the larger one. Touching footprints have distance zero.
pub fn collision_distance(unit: ([i32; 2], i32), target: ([i32; 2], i32)) -> i32 {
    let reach = target.1 / 2 + unit.1 / 2;
    let dx = ((unit.0[0] - target.0[0]).abs() - reach).max(0);
    let dy = ((unit.0[1] - target.0[1]).abs() - reach).max(0);
    (dx.min(dy) + 2 * dx.max(dy)) / 2
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostedObject {
    pub guid: u32,
    pub class: ObjectClass,
    pub position: [i32; 2],
    pub unit: ObjectUnit,
    pub flags: u32,
    pub event_sound: u16,
    pub hover_expiry: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlaceError {
    Class(ObjectClassError),
    /// Only the live world handles counterattack damage outside town.
    CounterAttackOutsideTown {
        class_id: u16,
    },
}

impl std::fmt::Display for PlaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Class(error) => error.fmt(f),
            Self::CounterAttackOutsideTown { class_id } => write!(
                f,
                "object class {class_id} deals counter-attack damage, which is only hosted in town"
            ),
        }
    }
}

struct Pending {
    class: ObjectClass,
    position: [i32; 2],
    mode: i32,
}

/// The objects of one hosted act and their timer queue.
pub struct HostedObjects<S> {
    objects: Vec<HostedObject>,
    pending: Vec<Pending>,
    /// Indices on the room update list, most recently linked first.
    update_list: Vec<usize>,
    timers: DelayedUnitTimers<usize, ()>,
    control: S,
    in_town: bool,
}

impl<S: ObjectControlStream> HostedObjects<S> {
    pub fn new(control: S, in_town: bool) -> Self {
        Self {
            objects: Vec::new(),
            pending: Vec::new(),
            update_list: Vec::new(),
            timers: DelayedUnitTimers::default(),
            control,
            in_town,
        }
    }

    /// Queue a preset object for creation when the room first becomes active.
    pub fn place(
        &mut self,
        class: ObjectClass,
        position: [i32; 2],
        mode: i32,
    ) -> Result<(), PlaceError> {
        class.check_supported().map_err(PlaceError::Class)?;
        if !self.in_town && COUNTER_ATTACK_INIT_FNS.contains(&class.init_fn) {
            return Err(PlaceError::CounterAttackOutsideTown {
                class_id: class.class_id,
            });
        }
        self.pending.push(Pending {
            class,
            position,
            mode,
        });
        Ok(())
    }

    pub fn objects(&self) -> &[HostedObject] {
        &self.objects
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    fn link(&mut self, index: usize) {
        let object = &mut self.objects[index];
        if object.flags & UNITFLAG_ISLINKREFRESHMSG != 0 {
            return;
        }
        object.flags |= UNITFLAG_ISLINKREFRESHMSG;
        self.update_list.insert(0, index);
    }

    /// Mark the object for an update even if its mode is unchanged. Only placed
    /// objects can join the room's update list.
    fn mark_mode_change(&mut self, index: usize, placed: bool) {
        if placed {
            self.link(index);
        }
        self.objects[index].flags |= UNITFLAG_DOUPDATE;
    }

    fn change_mode(&mut self, index: usize, mode: i32, placed: bool) {
        self.objects[index].unit.mode = mode;
        self.mark_mode_change(index, placed);
    }

    fn schedule(
        &mut self,
        now: i32,
        index: usize,
        kind: u8,
        frame: i32,
    ) -> Result<i32, TimerError> {
        self.timers.schedule(now, frame, timer(index, kind))
    }

    /// Create queued objects in placement order. The caller draws the unit seed
    /// and assigns its GUID. After initialization, use the original mode to set
    /// targetability, then check `PreOperate` with a separate draw modulo 14
    /// if enabled. Placement links the object for its first update.
    pub fn create_pending(
        &mut self,
        frame: i32,
        mut allocate_guid: impl FnMut() -> u32,
    ) -> Result<(), TimerError> {
        for pending in std::mem::take(&mut self.pending) {
            let index = self.objects.len();
            let initial_mode = pending.mode;
            self.objects.push(HostedObject {
                guid: allocate_guid(),
                class: pending.class,
                position: pending.position,
                unit: ObjectUnit {
                    class_id: i32::from(pending.class.class_id),
                    mode: initial_mode,
                    shrine_id: 0,
                    activating_player_guid: 0,
                },
                flags: UNITFLAG_INITSEEDSET,
                event_sound: 0,
                hover_expiry: None,
            });
            let class = pending.class;
            match class.init_fn {
                22 => {
                    if class.modes[2] && initial_mode == 0 && !class.modes[0] {
                        self.change_mode(index, 2, false);
                    }
                    self.schedule(frame, index, slot::TRAP, frame.wrapping_add(0x19))?;
                }
                24 => {
                    self.schedule(frame, index, slot::PROXIMITY, frame.wrapping_add(0x19))?;
                }
                58 => {
                    let draw = self.control.draw();
                    let at = (frame as u32).wrapping_add(draw % 0xFA + 0x19) as i32;
                    self.schedule(frame, index, slot::DAY_NIGHT, at)?;
                }
                _ => {}
            }
            let selectable = usize::try_from(initial_mode)
                .ok()
                .and_then(|mode| class.selectable.get(mode).copied())
                .unwrap_or(false);
            let object = &mut self.objects[index];
            if selectable {
                object.flags |= UNITFLAG_TARGETABLE;
            } else {
                object.flags &= !UNITFLAG_TARGETABLE;
            }
            if class.pre_operate && self.control.draw() % 0xE == 0 {
                self.change_mode(index, 2, false);
            }
            // Placement provides the first link even if initialization changed the mode.
            self.link(index);
        }
        Ok(())
    }

    /// Run this frame's object timers using Act I's period of day.
    pub fn dispatch(
        &mut self,
        frame: i32,
        act_one_period: i32,
        players: &[RoomPlayer],
    ) -> Result<(), TimerError> {
        let mut due = Vec::new();
        self.timers.dispatch(frame, |_, timer| due.push(timer))?;
        // New timers cannot fire before the next frame, so collecting the due
        // timers first preserves dispatch order.
        for timer in due {
            self.run(frame, timer.unit, timer.kind, act_one_period, players)?;
        }
        Ok(())
    }

    fn run(
        &mut self,
        frame: i32,
        index: usize,
        kind: u8,
        act_one_period: i32,
        players: &[RoomPlayer],
    ) -> Result<(), TimerError> {
        let object = &self.objects[index];
        let row = object.class.row();
        let mut unit = object.unit;
        let occupants: Vec<RoomOccupant<u32>> = players
            .iter()
            .map(|player| RoomOccupant {
                id: player.guid,
                player: true,
                mode: player.mode,
                collision_distance: collision_distance(
                    (object.position, object.class.size_x),
                    (player.position, player.size_x),
                ),
            })
            .collect();
        let effects = match kind {
            slot::TRAP => update_trap(&mut unit, &row, frame, &occupants, &mut self.control),
            slot::OPEN => open_object(&mut unit, &row),
            slot::PROXIMITY => update_proximity(&mut unit, &row, frame, &occupants),
            slot::DEACTIVATE_SHRINE => deactivate_shrine(&mut unit, &row),
            slot::HOVER_TEXT_EXPIRY => update_hover_text_expiry(object.hover_expiry, frame),
            slot::DAY_NIGHT => {
                update_day_night(&mut unit, &row, frame, act_one_period, &mut self.control)
            }
            // No hosted initializer or callback arms another slot.
            _ => Vec::new(),
        };
        // The callbacks write the unit fields (including the mode) directly.
        self.objects[index].unit = unit;
        for effect in effects {
            match effect {
                ObjectEffect::SetEvent { kind, frame: at } => {
                    self.schedule(frame, index, kind, at)?;
                }
                ObjectEffect::ChangeMode { .. } => self.mark_mode_change(index, true),
                ObjectEffect::LinkUpdate { flag } => {
                    self.objects[index].flags |= flag;
                    self.link(index);
                }
                ObjectEffect::AttachSound { event } => {
                    let object = &mut self.objects[index];
                    object.flags |= UNITFLAG_HASEVENTSOUND;
                    object.event_sound = u16::from(event);
                    self.link(index);
                }
                ObjectEffect::FreeHoverText => self.objects[index].hover_expiry = None,
                // In town the damage routine returns before any draw or packet.
                ObjectEffect::CounterAttack { .. } => debug_assert!(self.in_town),
                // The hosted room keeps no object collision map.
                ObjectEffect::RemoveCollision => {}
            }
        }
        Ok(())
    }

    /// Append each listed object's pending packets for one client in order of
    /// initialization (0x51), state (0x0E) and sound (0x2C).
    pub fn egress(&self, out: &mut Vec<ServerMessage>) {
        for &index in &self.update_list {
            let object = &self.objects[index];
            if object.flags & UNITFLAG_INITSEEDSET != 0 {
                out.push(ServerMessage::WorldObject(s2c::WorldObject {
                    unit_type: UNIT_OBJECT,
                    unit_id: object.guid,
                    object: object.class.class_id,
                    x: object.position[0] as u16,
                    y: object.position[1] as u16,
                    object_param: object.unit.mode as u8,
                    interact_type: object.unit.shrine_id,
                }));
            }
            if object.flags & UNITFLAG_DOUPDATE != 0 {
                out.push(ServerMessage::Cast(CastPacket::ObjectState {
                    unit_type: UNIT_OBJECT,
                    unit_id: object.guid,
                    message: 3,
                    targetable: object.flags & UNITFLAG_TARGETABLE != 0,
                    anim_mode: object.unit.mode as u16 as u32,
                }));
            }
            if object.flags & UNITFLAG_HASEVENTSOUND != 0 {
                out.push(ServerMessage::PlaySound(s2c::PlaySound {
                    unit_type: UNIT_OBJECT,
                    unit_id: object.guid,
                    sound: object.event_sound,
                }));
            }
        }
    }

    /// Clear the update list and transient flags after all clients receive the frame.
    pub fn clear_update_data(&mut self) {
        for index in std::mem::take(&mut self.update_list) {
            self.objects[index].flags &= !(UNITFLAG_INITSEEDSET
                | UNITFLAG_DOUPDATE
                | UNITFLAG_HASEVENTSOUND
                | UNITFLAG_ISLINKREFRESHMSG);
        }
    }
}

fn timer(index: usize, kind: u8) -> UnitTimer<usize, ()> {
    UnitTimer {
        family: TimerFamily::Object,
        unit: index,
        kind,
        arg1: 0,
        arg2: 0,
        callback: (),
    }
}

#[cfg(test)]
mod tests;
