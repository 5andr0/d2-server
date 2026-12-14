//! Retire idle rooms after repeated vacancy samples.

/// Live lists in server act-slot order. Room and unit handles identify live nodes
/// across the world. Each list must be finite and acyclic. Mutations may unlink
/// the current node, but must preserve a prefetched successor as a valid handle
/// and keep traversal finite. Later links are read from the world as visited.
///
/// All operations complete synchronously. A failure during cleanup is terminal
/// for this world. Effects already applied (including sample increments) stand.
pub trait IdleRoomWorld {
    type Room: Copy;
    type Unit: Copy;

    /// Current head for slot 0 through 4. Absent and empty acts both yield None.
    fn first_room(&self, act: usize) -> Option<Self::Room>;
    fn next_room(&self, room: Self::Room) -> Option<Self::Room>;
    /// Whether the room's current client count is nonzero.
    fn has_clients(&self, room: Self::Room) -> bool;
    /// Persistent, signed vacancy sample count belonging to this room.
    fn idle_samples_mut(&mut self, room: Self::Room) -> &mut i32;

    /// Evaluate the extended room on a valid server act. The portal bit (0x400000)
    /// vetoes retirement before the fatal check for dungeon flag 1. Room status
    /// at or below 1 also vetoes retirement. Towns and the Arreat Summit require
    /// every room in the level, including inactive rooms, to have status above 1.
    fn can_untile(&self, act: usize, room: Self::Room) -> bool;

    fn first_unit(&self, room: Self::Room) -> Option<Self::Unit>;
    fn next_unit(&self, unit: Self::Unit) -> Option<Self::Unit>;
    /// Complete this unit's disposition, including any required persistence.
    fn save_or_detach(&mut self, unit: Self::Unit);
    /// Unlink this room and complete any caller-owned neighborhood cleanup.
    fn remove_room(&mut self, act: usize, room: Self::Room);
}

/// Call once per accepted server frame, with the bits of the post-increment
/// 32-bit game-frame counter. Frame zero after wrap is a cleanup frame.
/// A vacant room starting at zero first qualifies on its eleventh sample.
pub fn retire_idle_rooms<W: IdleRoomWorld>(accepted_frame: u32, world: &mut W) {
    if (accepted_frame as i32) % 12 != 0 {
        return;
    }

    for act in 0..5 {
        let mut next_room = world.first_room(act);
        while let Some(room) = next_room {
            next_room = world.next_room(room);
            let occupied = world.has_clients(room);
            let samples = world.idle_samples_mut(room);
            *samples = if occupied { 0 } else { samples.wrapping_add(1) };
            if *samples > 10 && world.can_untile(act, room) {
                let mut next_unit = world.first_unit(room);
                while let Some(unit) = next_unit {
                    next_unit = world.next_unit(unit);
                    world.save_or_detach(unit);
                }
                world.remove_room(act, room);
            }
        }
    }
}
