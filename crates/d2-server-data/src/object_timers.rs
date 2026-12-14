//! Object timer callbacks update object state in place. The caller applies
//! the returned effects in order, including timer registration, room updates,
//! collision changes, sounds and damage.
//!
//! All rooms draw from one object-control stream, so the order of callbacks
//! within a frame determines which draw each object receives.

pub mod hosted;

/// Event kinds that select object timer callbacks.
pub mod slot {
    pub const TRAP: u8 = 0;
    pub const OPEN: u8 = 1;
    pub const FILL_PROGRESS: u8 = 2;
    pub const PROXIMITY: u8 = 3;
    pub const CHEST_TYPE: u8 = 4;
    pub const DEACTIVATE_SHRINE: u8 = 5;
    pub const HOVER_TEXT_EXPIRY: u8 = 6;
    pub const QUEST_ACTIVATION: u8 = 7;
    pub const DAY_NIGHT: u8 = 8;
    pub const KILL: u8 = 9;
    pub const CHEST_LOOT: u8 = 10;
    pub const RED_PORTAL: u8 = 11;
}

/// Object animation modes used by the timers.
pub mod mode {
    pub const NEUTRAL: i32 = 0;
    pub const OPERATING: i32 = 1;
    pub const OPENED: i32 = 2;
}

/// The class whose day/night timer draws from the object-control stream.
pub const RANDOM_CYCLE_CLASS: i32 = 399;
/// Player mode excluded from trap targeting.
pub const PLAYER_DEAD: i32 = 17;
/// Sound event emitted for each player who arms a floor trap.
pub const ARMING_SOUND_EVENT: u8 = 13;

/// Random draws shared by object timers across the game.
pub trait ObjectControlStream {
    /// Advance the stream once and return the new low word.
    fn draw(&mut self) -> u32;
}

/// The objects.txt fields read by these callbacks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ObjectRow {
    /// `FrameCnt[1]` in 8.8 fixed point.
    pub operating_frame_count: u32,
    /// `Mode[2]`.
    pub has_opened_mode: bool,
    /// `HasCollision[2]`.
    pub opened_collision: bool,
    /// `Parm[0]`.
    pub parm0: i32,
    /// `IsShrine` (subclass bit).
    pub shrine: bool,
}

impl ObjectRow {
    /// Schedule the opening event one frame after the whole operating frames elapse.
    fn operating_delay(&self) -> u32 {
        (self.operating_frame_count >> 8).wrapping_add(1)
    }
}

/// The object fields these callbacks read and write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectUnit {
    pub class_id: i32,
    pub mode: i32,
    /// Floor traps reuse the shrine ID to track their proximity state.
    pub shrine_id: u8,
    pub activating_player_guid: u32,
}

/// A unit in the object's room list, in list order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoomOccupant<T> {
    pub id: T,
    pub player: bool,
    pub mode: i32,
    /// Distance between the object's and occupant's collision footprints.
    pub collision_distance: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectEffect<T> {
    /// Schedule the given timer kind at an absolute game frame.
    SetEvent { kind: u8, frame: i32 },
    /// Request a room update even if the mode stays the same. `changed`
    /// indicates whether the object actually switched modes.
    ChangeMode { mode: i32, changed: bool },
    /// Set `flag` and queue the object for a room update.
    LinkUpdate { flag: u32 },
    /// Remove the object's collision footprint.
    RemoveCollision,
    /// Attach a sound event to the object's next update.
    AttachSound { event: u8 },
    /// Request a counterattack against `target` with the trap's damage argument.
    CounterAttack { target: T, arg: i32 },
    /// Release the object's expired hover text.
    FreeHoverText,
}

pub const UNITFLAG_DOUPDATE: u32 = 1;
pub const UNITFLAG_HASTXTMSG: u32 = 0x100;

fn at(frame: i32, delay: u32) -> i32 {
    (frame as u32).wrapping_add(delay) as i32
}

fn change_mode<T>(unit: &mut ObjectUnit, mode: i32, out: &mut Vec<ObjectEffect<T>>) {
    let changed = unit.mode != mode;
    unit.mode = mode;
    out.push(ObjectEffect::ChangeMode { mode, changed });
}

/// Slot 8 uses Act I's period of day in every act. Fissures instead draw
/// their next activation delay from the object-control stream.
pub fn update_day_night<T>(
    unit: &mut ObjectUnit,
    row: &ObjectRow,
    frame: i32,
    period: i32,
    seed: &mut impl ObjectControlStream,
) -> Vec<ObjectEffect<T>> {
    let mut out = Vec::new();
    if unit.class_id == RANDOM_CYCLE_CLASS {
        if unit.mode != mode::NEUTRAL && unit.mode != mode::OPENED {
            return out;
        }
        let draw = seed.draw();
        out.push(ObjectEffect::SetEvent {
            kind: slot::DAY_NIGHT,
            frame: at(frame, draw % 0xFA + 0x19),
        });
        change_mode(unit, mode::OPERATING, &mut out);
        out.push(ObjectEffect::SetEvent {
            kind: slot::OPEN,
            frame: at(frame, row.operating_delay()),
        });
        return out;
    }
    if period != 0 {
        if (1..=3).contains(&period) {
            if unit.mode == mode::NEUTRAL {
                change_mode(unit, mode::OPERATING, &mut out);
                out.push(ObjectEffect::SetEvent {
                    kind: slot::OPEN,
                    frame: at(frame, row.operating_delay()),
                });
            }
            out.push(ObjectEffect::SetEvent {
                kind: slot::DAY_NIGHT,
                frame: at(frame, 1000),
            });
        } else {
            out.push(ObjectEffect::SetEvent {
                kind: slot::DAY_NIGHT,
                frame: at(frame, 600),
            });
        }
        return out;
    }
    if unit.mode == mode::OPERATING || unit.mode == mode::OPENED {
        change_mode(unit, mode::NEUTRAL, &mut out);
    }
    out.push(ObjectEffect::SetEvent {
        kind: slot::DAY_NIGHT,
        frame: at(frame, 1000),
    });
    out
}

/// Slot 1 moves an operating object directly to Opened if that mode exists.
/// This skips the room update list and removes collision if Opened has none.
pub fn open_object<T>(unit: &mut ObjectUnit, row: &ObjectRow) -> Vec<ObjectEffect<T>> {
    let mut out = Vec::new();
    if unit.mode != mode::OPERATING || !row.has_opened_mode {
        return out;
    }
    unit.mode = mode::OPENED;
    if !row.opened_collision {
        out.push(ObjectEffect::RemoveCollision);
    }
    out
}

/// Slot 5 resets a shrine to Neutral and clears its activating player.
pub fn deactivate_shrine<T>(unit: &mut ObjectUnit, row: &ObjectRow) -> Vec<ObjectEffect<T>> {
    let mut out = Vec::new();
    if !row.shrine {
        return out;
    }
    out.push(ObjectEffect::LinkUpdate {
        flag: UNITFLAG_DOUPDATE,
    });
    change_mode(unit, mode::NEUTRAL, &mut out);
    unit.activating_player_guid = 0;
    out
}

/// Slot 6 compares frame numbers as unsigned values. Free expired text or
/// reschedule at its expiry frame. `None` means the object has no hover text.
pub fn update_hover_text_expiry<T>(expire_frame: Option<u32>, frame: i32) -> Vec<ObjectEffect<T>> {
    let Some(expire) = expire_frame else {
        return Vec::new();
    };
    if expire <= frame as u32 {
        vec![
            ObjectEffect::FreeHoverText,
            ObjectEffect::LinkUpdate {
                flag: UNITFLAG_HASTXTMSG,
            },
        ]
    } else {
        vec![ObjectEffect::SetEvent {
            kind: slot::HOVER_TEXT_EXPIRY,
            frame: expire as i32,
        }]
    }
}

fn live_player<T>(occupant: &RoomOccupant<T>) -> bool {
    occupant.player && occupant.mode != PLAYER_DEAD
}

/// Slot 0 changes Operating to Opened without queuing a room update.
/// Request a counterattack for each live player within `Parm[0] + 1`
/// in room order, then draw the next delay.
pub fn update_trap<T: Copy>(
    unit: &mut ObjectUnit,
    row: &ObjectRow,
    frame: i32,
    room: &[RoomOccupant<T>],
    seed: &mut impl ObjectControlStream,
) -> Vec<ObjectEffect<T>> {
    let mut out = Vec::new();
    if unit.mode == 1 {
        unit.mode = 2;
    }
    let reach = row.parm0.wrapping_add(1);
    for occupant in room {
        if live_player(occupant) && occupant.collision_distance <= reach {
            out.push(ObjectEffect::CounterAttack {
                target: occupant.id,
                arg: 1,
            });
        }
    }
    let draw = seed.draw();
    out.push(ObjectEffect::SetEvent {
        kind: slot::TRAP,
        frame: at(frame, draw % 0x23 + 0xF),
    });
    out
}

/// Slot 3 stores the floor trap state in `shrine_id` (0 idle, 1 armed, 2 fired).
/// The first proximity check runs 25 frames after creation.
pub fn update_proximity<T: Copy>(
    unit: &mut ObjectUnit,
    row: &ObjectRow,
    frame: i32,
    room: &[RoomOccupant<T>],
) -> Vec<ObjectEffect<T>> {
    let mut out = Vec::new();
    let state = unit.shrine_id;
    if state == 0 || state == 1 {
        let armed = state == 1;
        let mut arming = false;
        let mut hit = false;
        for occupant in room {
            if live_player(occupant) && occupant.collision_distance <= 0 {
                if armed {
                    out.push(ObjectEffect::CounterAttack {
                        target: occupant.id,
                        arg: 0,
                    });
                    hit = true;
                } else {
                    out.push(ObjectEffect::AttachSound {
                        event: ARMING_SOUND_EVENT,
                    });
                    arming = true;
                }
            }
        }
        if arming {
            unit.shrine_id = 1;
            out.push(ObjectEffect::SetEvent {
                kind: slot::PROXIMITY,
                frame: at(frame, 0x19),
            });
            return out;
        }
        if armed {
            if hit {
                unit.shrine_id = 2;
                change_mode(unit, mode::OPERATING, &mut out);
            } else {
                unit.shrine_id = 0;
            }
            out.push(ObjectEffect::SetEvent {
                kind: slot::PROXIMITY,
                frame: at(frame, row.operating_delay()),
            });
            return out;
        }
    } else if state == 2 && unit.mode != mode::NEUTRAL {
        change_mode(unit, mode::NEUTRAL, &mut out);
        unit.shrine_id = 0;
    }
    out.push(ObjectEffect::SetEvent {
        kind: slot::PROXIMITY,
        frame: at(frame, 0xF),
    });
    out
}

/// Slot 11 selects a red portal destination from the source level.
pub fn red_portal_destination(level: i32) -> i32 {
    const FRIGID_HIGHLANDS: i32 = 111;
    const ARREAT_PLATEAU: i32 = 112;
    const ABADDON: i32 = 125;
    const PIT_OF_ACHERON: i32 = 126;
    const INFERNAL_PIT: i32 = 127;
    match level {
        FRIGID_HIGHLANDS => ABADDON,
        ARREAT_PLATEAU => PIT_OF_ACHERON,
        _ => INFERNAL_PIT,
    }
}

/// Red portal operations in execution order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RedPortalStep {
    /// Link the source level to the chosen destination.
    LinkPortal { destination: i32, source_level: i32 },
    /// Set both low flag bits on a successfully linked portal.
    OrPortalFlags(u8),
    /// Keep the source room active.
    HoldObjectRoom,
    HoldPortalRoom,
}

/// Slot 11 holds the source and any linked return portal.
pub fn red_portal_steps(source_level: i32, linked: bool) -> Vec<RedPortalStep> {
    let mut out = vec![RedPortalStep::LinkPortal {
        destination: red_portal_destination(source_level),
        source_level,
    }];
    if linked {
        out.push(RedPortalStep::OrPortalFlags(3));
    }
    out.push(RedPortalStep::HoldObjectRoom);
    out.push(RedPortalStep::HoldPortalRoom);
    out
}

#[cfg(test)]
mod tests;
