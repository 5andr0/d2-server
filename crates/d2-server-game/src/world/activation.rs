//! Room activation counts references at four depths. A move adds the new room before releasing the
//! old one. Visit neighbors depth first in list order through depth 3. At each depth, run the
//! handler before counting the reference if the room's status is at least that depth and no equal
//! or shallower reference exists.
//!
//! Depth 3 prepares tile data and presets. Depth 2 marks prepared rooms and can reactivate a room
//! held at depth 1. Depth 1 allocates the room, and depth 0 marks it current. Releasing depths 0–2
//! recalculates priority. The server retains rooms when depth 3 is released. Allocation order
//! determines tile construction, collision and insertion at the head of the act list.

#![cfg_attr(not(test), allow(dead_code))]

/// Status for a room outside all activation lists.
pub(crate) const INACTIVE: u8 = 4;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RoomEx {
    /// Current activation depth or inactive status.
    pub(crate) status: u8,
    /// Reference counts by depth.
    pub(crate) refs: [u16; 4],
    /// Tile data has been prepared.
    pub(crate) tile_data: bool,
    /// The room is allocated.
    pub(crate) allocated: bool,
}

/// The activation state of one level set (an act's generated levels).
pub(crate) struct Activation {
    pub(crate) rooms: Vec<RoomEx>,
    /// Neighbors include the room itself and links across level boundaries.
    near: Vec<Vec<usize>>,
    /// Whether each room's neighbor list has been initialized.
    near_initialized: Vec<bool>,
    /// Rooms allocated since the last [`Activation::take_allocated`].
    allocated: Vec<usize>,
    /// Rooms prepared since the last [`Activation::take_tiled`]. Tiles are built later at
    /// allocation.
    tiled: Vec<usize>,
}

impl Activation {
    pub(crate) fn new(near: Vec<Vec<usize>>) -> Self {
        let count = near.len();
        Self {
            rooms: vec![RoomEx { status: INACTIVE, ..RoomEx::default() }; count],
            near,
            near_initialized: vec![false; count],
            allocated: Vec::new(),
            tiled: Vec::new(),
        }
    }

    pub(crate) fn near(&self, room: usize) -> &[usize] {
        &self.near[room]
    }

    /// Whether the room's neighbor list has been initialized.
    pub(crate) fn near_initialized(&self, room: usize) -> bool {
        self.near_initialized[room]
    }

    /// The rooms allocated since the last call, in allocation order.
    pub(crate) fn take_allocated(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.allocated)
    }

    /// The rooms whose tile data was initialized since the last call, in order.
    pub(crate) fn take_tiled(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.tiled)
    }

    /// Whether the room is allocated.
    pub(crate) fn is_allocated(&self, room: usize) -> bool {
        self.rooms[room].allocated
    }

    /// Prepare and allocate a room without changing its activation status.
    pub(crate) fn has_tile_data(&self, room: usize) -> bool {
        self.rooms[room].tile_data
    }

    pub(crate) fn init_room_ex(&mut self, room: usize) {
        self.near_initialized[room] = true;
        self.rooms[room].tile_data = true;
        self.rooms[room].allocated = true;
    }

    /// Mark an idle room as freed.
    pub(crate) fn free(&mut self, room: usize) {
        self.rooms[room].allocated = false;
    }

    /// Acquire the new room before releasing the old room.
    pub(crate) fn swap_active(&mut self, old: Option<usize>, new: Option<usize>) {
        if old == new {
            return;
        }
        if let Some(new) = new {
            self.add_room_data_actual(new, 0);
        }
        if let Some(old) = old
            && self.rooms[old].refs[0] != 0
        {
            self.rooms[old].refs[0] -= 1;
            self.deactivate(0, old);
            self.propagate_dec_ref_count(old, 1);
        }
    }

    fn eligible(&self, room: usize, depth: u8) -> bool {
        let state = &self.rooms[room];
        state.status >= depth && state.refs[..=usize::from(depth)].iter().all(|&count| count == 0)
    }

    /// Add a reference after visiting neighboring rooms.
    fn add_room_data_actual(&mut self, room: usize, depth: u8) {
        self.init_near_rooms(room, depth + 1);
        if self.eligible(room, depth) {
            self.activate(depth, room);
        }
        self.rooms[room].refs[usize::from(depth)] += 1;
    }

    /// Visit neighbors in list order, recursing before counting each reference.
    fn init_near_rooms(&mut self, room: usize, depth: u8) {
        self.near_initialized[room] = true;
        for index in 0..self.near[room].len() {
            let near = self.near[room][index];
            if depth < 3 {
                self.init_near_rooms(near, depth + 1);
            }
            if self.eligible(near, depth) {
                self.activate(depth, near);
            }
            self.rooms[near].refs[usize::from(depth)] += 1;
        }
    }

    /// Release references through the same neighborhood depths.
    fn propagate_dec_ref_count(&mut self, room: usize, depth: u8) {
        for index in 0..self.near[room].len() {
            let near = self.near[room][index];
            let count = &mut self.rooms[near].refs[usize::from(depth)];
            *count = count.wrapping_sub(1);
            self.deactivate(depth, near);
            if depth < 3 {
                self.propagate_dec_ref_count(near, depth + 1);
            }
        }
    }

    /// Status values below 4 select an activation list.
    fn move_to(&mut self, room: usize, status: u8) {
        if status < INACTIVE {
            self.rooms[room].status = status;
        }
    }

    fn activate(&mut self, depth: u8, room: usize) {
        match depth {
            0 => self.move_to(room, 0),
            1 => self.activate_room_ex(room),
            2 => {
                // Realized town and Blood Moor rooms are already prepared because they have no
                // type-2 monster presets.
                let state = self.rooms[room];
                if state.tile_data && state.status > 2 {
                    self.move_to(room, 2);
                    if self.rooms[room].refs[1] != 0 {
                        self.activate_room_ex(room);
                    }
                }
            }
            _ => {
                // Prepare tile data and presets once.
                if !self.rooms[room].tile_data {
                    self.tiled.push(room);
                }
                self.rooms[room].tile_data = true;
                if self.rooms[room].status > 3 {
                    self.move_to(room, 3);
                }
            }
        }
    }

    /// Allocate the room if needed and promote it to depth 1.
    fn activate_room_ex(&mut self, room: usize) {
        if !self.rooms[room].allocated {
            // Initialize room data before allocation.
            self.near_initialized[room] = true;
            self.rooms[room].allocated = true;
            self.allocated.push(room);
        }
        if self.rooms[room].status > 1 {
            self.move_to(room, 1);
        }
    }

    fn deactivate(&mut self, depth: u8, room: usize) {
        if depth == 3 && self.rooms[room].status == INACTIVE {
            // The server retains inactive rooms.
            return;
        }
        self.recalc_priority(room);
    }

    /// Set priority from the shallowest remaining reference.
    fn recalc_priority(&mut self, room: usize) {
        let state = self.rooms[room];
        if state.status < INACTIVE && state.refs[usize::from(state.status)] != 0 {
            return;
        }
        let priority = (0..INACTIVE).find(|&p| state.refs[usize::from(p)] != 0).unwrap_or(INACTIVE);
        self.move_to(room, priority);
        self.rooms[room].status = priority;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Five rooms in a row, with neighbors ordered left, self, right.
    fn row() -> Activation {
        Activation::new(vec![vec![0, 1], vec![0, 1, 2], vec![1, 2, 3], vec![2, 3, 4], vec![3, 4]])
    }

    fn statuses(activation: &Activation) -> Vec<u8> {
        activation.rooms.iter().map(|room| room.status).collect()
    }

    /// Entering room 0 allocates rooms 0 and 1 in order. Rooms 2 and 3 reach their respective
    /// depths.
    #[test]
    fn entering_a_room_allocates_its_near_rooms_in_near_order() {
        let mut activation = row();
        activation.swap_active(None, Some(0));
        assert_eq!(activation.take_allocated(), vec![0, 1]);
        // The deepest rooms receive tile data first.
        assert_eq!(activation.take_tiled(), vec![0, 1, 2, 3]);
        assert_eq!(statuses(&activation), vec![0, 1, 2, 3, INACTIVE]);
        assert_eq!(activation.rooms[0].refs, [1, 1, 2, 4]);
        assert_eq!(activation.rooms[1].refs, [0, 1, 2, 5]);
        assert_eq!(activation.rooms[2].refs, [0, 0, 1, 3]);
        assert_eq!(activation.rooms[3].refs, [0, 0, 0, 1]);
    }

    /// Moving allocates the next neighbor before releasing old references and recalculating
    /// priority.
    #[test]
    fn moving_on_allocates_ahead_and_demotes_behind() {
        let mut activation = row();
        activation.swap_active(None, Some(0));
        activation.take_allocated();
        activation.swap_active(Some(0), Some(1));
        assert_eq!(activation.take_allocated(), vec![2]);
        assert_eq!(statuses(&activation), vec![1, 0, 1, 2, 3]);
        activation.swap_active(Some(1), Some(2));
        activation.swap_active(Some(2), Some(3));
        assert_eq!(activation.take_allocated(), vec![3, 4]);
        // Room 0 is two rooms behind: no depth-0 or depth-1 reference remains.
        assert_eq!(statuses(&activation), vec![3, 2, 1, 0, 1]);
        // Every count returns to zero when the client leaves.
        activation.swap_active(Some(3), None);
        assert_eq!(statuses(&activation), vec![INACTIVE; 5]);
        assert!(activation.rooms.iter().all(|room| room.refs == [0; 4]));
    }

    /// The next depth-1 activation reallocates a freed room.
    #[test]
    fn a_freed_room_is_allocated_again() {
        let mut activation = row();
        activation.swap_active(None, Some(0));
        activation.swap_active(Some(0), Some(1));
        activation.swap_active(Some(1), Some(2));
        activation.swap_active(Some(2), Some(3));
        activation.take_allocated();
        activation.free(0);
        activation.swap_active(Some(3), Some(2));
        activation.swap_active(Some(2), Some(1));
        assert_eq!(activation.take_allocated(), vec![0]);
    }

    /// Entering room 0 initializes neighbor lists through room 2. Room 3 is visited at the
    /// recursion limit, so its list stays uninitialized.
    #[test]
    fn near_lists_exist_two_near_steps_from_the_active_room() {
        let mut near = vec![vec![0, 1]];
        near.extend((1..6).map(|room| vec![room - 1, room, room + 1]));
        near.push(vec![5, 6]);
        let mut activation = Activation::new(near);
        activation.swap_active(None, Some(0));
        let initialized: Vec<bool> = (0..7).map(|room| activation.near_initialized(room)).collect();
        assert_eq!(initialized, [true, true, true, false, false, false, false]);
    }
}
