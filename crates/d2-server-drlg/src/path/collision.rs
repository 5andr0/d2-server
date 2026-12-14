//! Subtile collision masks and unit footprints across room boundaries.
//!
//! Lookups try the starting room first, then its ordered neighbors in
//! [`CollisionMap::adjacent`]. A missing or empty list widens the search
//! to all loaded rooms in the same act.

pub type RoomId = usize;

pub const COLLIDE_WALL: u16 = 0x0001;
pub const COLLIDE_MISSILE_BARRIER: u16 = 0x0004;
pub const COLLIDE_PLAYER: u16 = 0x0080;
pub const COLLIDE_MONSTER: u16 = 0x0100;
pub const COLLIDE_DOOR: u16 = 0x0800;
pub const COLLIDE_UNIT_RELATED: u16 = 0x1000;
pub const COLLIDE_PET: u16 = 0x2000;
/// Returned by the cell and cross tests when no room holds the cell.
pub const COLLISION_INVALID: u16 = 0x27;

/// Collision pattern IDs select the footprint and presence flags.
pub const PATTERN_NONE: i32 = 0;
pub const PATTERN_SMALL_UNIT: i32 = 1;
pub const PATTERN_BIG_UNIT: i32 = 2;
pub const PATTERN_SMALL_PET: i32 = 3;
pub const PATTERN_BIG_PET: i32 = 4;
pub const PATTERN_SMALL_NO_PRESENCE: i32 = 5;

/// One room's subtile collision grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomGrid {
    pub x0: i32,
    pub y0: i32,
    pub width: i32,
    pub height: i32,
    pub cells: Vec<u16>,
    pub town: bool,
}

impl RoomGrid {
    pub fn new(x0: i32, y0: i32, width: i32, height: i32, town: bool) -> Self {
        Self {
            x0,
            y0,
            width,
            height,
            cells: vec![0; (width.max(0) * height.max(0)) as usize],
            town,
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x0 + self.width && y >= self.y0 && y < self.y0 + self.height
    }

    fn index(&self, x: i32, y: i32) -> usize {
        ((y - self.y0) * self.width + (x - self.x0)) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Box4 {
    left: i32,
    right: i32,
    bottom: i32,
    top: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollisionMap {
    pub rooms: Vec<RoomGrid>,
    /// Ordered neighbors for each room, including itself. A missing or empty entry
    /// allows a search across the act.
    pub adjacent: Vec<Vec<RoomId>>,
    /// Per room, act index (`0..=4`) when hosting multiple acts concurrently.
    /// Empty in single-act / fixture maps (all rooms belong to act 0).
    pub room_acts: Vec<u8>,
    /// Optional act filter for position-only `room_at(x, y)` lookups while executing
    /// act-scoped unit/client logic in a multi-act game.
    pub active_act: Option<u8>,
}

impl CollisionMap {
    pub fn add_room(&mut self, grid: RoomGrid) -> RoomId {
        self.rooms.push(grid);
        self.rooms.len() - 1
    }

    /// Act index (`0..=4`) of a global room id (`0` in single-act maps).
    pub fn room_act(&self, room: RoomId) -> u8 {
        self.room_acts.get(room).copied().unwrap_or(0)
    }

    /// The room holding a cell in act `act`.
    pub fn room_at_in_act(&self, act: u8, x: i32, y: i32) -> Option<RoomId> {
        self.rooms
            .iter()
            .enumerate()
            .position(|(i, g)| self.room_acts.get(i).copied().unwrap_or(0) == act && g.contains(x, y))
    }

    /// The room holding a cell, using `hint` (if present) to stay within the hint room's act.
    pub fn room_at_near(&self, hint: Option<RoomId>, x: i32, y: i32) -> Option<RoomId> {
        if let Some(r) = hint {
            if let Some(found) = self.find_better_nearby_room(Some(r), x, y) {
                return Some(found);
            }
            if !self.room_acts.is_empty() {
                return self.room_at_in_act(self.room_act(r), x, y);
            }
        }
        self.room_at(x, y)
    }

    /// Appends another act's room grids and adjacency lists onto this multi-act collision map,
    /// returning the global room base offset assigned to `act`.
    pub fn append_act(&mut self, act: u8, mut act_map: CollisionMap) -> usize {
        if self.room_acts.len() < self.rooms.len() {
            self.room_acts.resize(self.rooms.len(), 0);
        }
        let base = self.rooms.len();
        let count = act_map.rooms.len();
        if act_map.adjacent.len() < count {
            act_map.adjacent.resize_with(count, Vec::new);
        }
        for list in &mut act_map.adjacent {
            for near in list.iter_mut() {
                *near += base;
            }
        }
        self.rooms.append(&mut act_map.rooms);
        if self.adjacent.len() < base {
            self.adjacent.resize_with(base, Vec::new);
        }
        self.adjacent.append(&mut act_map.adjacent);
        self.room_acts.resize(base + count, act);
        base
    }

    /// Runs `f` on a local (`0..count`) view of act `act`'s slice `[base .. base + count)`.
    /// Fast-paths directly when `base == 0 && self.rooms.len() == count` (single-act game).
    pub fn with_act_slice<R>(
        &mut self,
        base: usize,
        count: usize,
        act: u8,
        f: impl FnOnce(&mut CollisionMap) -> R,
    ) -> R {
        if base == 0 && self.rooms.len() == count {
            let prev = self.active_act;
            self.active_act = Some(act);
            let res = f(self);
            self.active_act = prev;
            return res;
        }
        let end = base + count;
        if self.adjacent.len() < end {
            self.adjacent.resize_with(end, Vec::new);
        }
        let mut local_rooms = Vec::with_capacity(count);
        for grid in &mut self.rooms[base..end] {
            local_rooms.push(std::mem::replace(grid, RoomGrid::new(0, 0, 0, 0, false)));
        }
        let mut local_adjacent = Vec::with_capacity(count);
        for list in &mut self.adjacent[base..end] {
            let mut taken = std::mem::take(list);
            for near in &mut taken {
                *near = near.saturating_sub(base);
            }
            local_adjacent.push(taken);
        }
        let mut local = CollisionMap {
            rooms: local_rooms,
            adjacent: local_adjacent,
            room_acts: Vec::new(),
            active_act: None,
        };
        let res = f(&mut local);
        for (dst, src) in self.rooms[base..end].iter_mut().zip(local.rooms) {
            *dst = src;
        }
        for (dst, mut src) in self.adjacent[base..end].iter_mut().zip(local.adjacent) {
            for near in &mut src {
                *near += base;
            }
            *dst = src;
        }
        if self.room_acts.len() < end {
            self.room_acts.resize(end, 0);
        }
        for slot in &mut self.room_acts[base..end] {
            *slot = act;
        }
        res
    }

    /// The room holding a cell, without a starting room.
    pub fn room_at(&self, x: i32, y: i32) -> Option<RoomId> {
        if let Some(act) = self.active_act
            && !self.room_acts.is_empty()
        {
            return self.room_at_in_act(act, x, y);
        }
        self.rooms.iter().position(|g| g.contains(x, y))
    }

    /// Search the given room, then its neighbors in order. With no neighbors
    /// listed, search the act.
    pub fn find_better_nearby_room(
        &self,
        room: Option<RoomId>,
        x: i32,
        y: i32,
    ) -> Option<RoomId> {
        let room = room?;
        if self.rooms.get(room)?.contains(x, y) {
            return Some(room);
        }
        match self.adjacent.get(room) {
            Some(list) if !list.is_empty() => list
                .iter()
                .copied()
                .find(|&near| self.rooms.get(near).is_some_and(|g| g.contains(x, y))),
            _ => {
                if !self.room_acts.is_empty() {
                    self.room_at_in_act(self.room_act(room), x, y)
                } else {
                    self.room_at(x, y)
                }
            }
        }
    }

    pub fn room_in_town(&self, room: Option<RoomId>) -> bool {
        room.and_then(|r| self.rooms.get(r)).is_some_and(|g| g.town)
    }

    pub fn room_contains(&self, room: Option<RoomId>, x: i32, y: i32) -> bool {
        room.and_then(|r| self.rooms.get(r))
            .is_some_and(|g| g.contains(x, y))
    }

    /// Raw cell read through the room lookup.
    pub fn cell(&self, room: Option<RoomId>, x: i32, y: i32) -> Option<u16> {
        let r = self.find_better_nearby_room(room, x, y)?;
        let g = &self.rooms[r];
        Some(g.cells[g.index(x, y)])
    }

    /// The stored mask of the subtile, looked up by position alone.
    pub fn cell_at(&self, x: i32, y: i32) -> Option<u16> {
        let g = &self.rooms[self.room_at(x, y)?];
        Some(g.cells[g.index(x, y)])
    }

    /// Mutable access to the stored mask of the subtile.
    pub fn cell_at_mut(&mut self, x: i32, y: i32) -> Option<&mut u16> {
        let r = self.room_at(x, y)?;
        let g = &mut self.rooms[r];
        let i = g.index(x, y);
        Some(&mut g.cells[i])
    }

    fn cell_mut(&mut self, room: Option<RoomId>, x: i32, y: i32) -> Option<&mut u16> {
        let r = self.find_better_nearby_room(room, x, y)?;
        let g = &mut self.rooms[r];
        let i = g.index(x, y);
        Some(&mut g.cells[i])
    }

    fn set_mask(&mut self, room: Option<RoomId>, x: i32, y: i32, flag: u16) {
        if let Some(c) = self.cell_mut(room, x, y) {
            *c |= flag;
        }
    }

    fn clear_mask(&mut self, room: Option<RoomId>, x: i32, y: i32, flag: u16) {
        if let Some(c) = self.cell_mut(room, x, y) {
            *c &= !flag;
        }
    }

    /// Return matching bits or the unmasked invalid value for a missing cell.
    pub fn cell_mask_or_blocked(
        &self,
        room: Option<RoomId>,
        x: i32,
        y: i32,
        mask: u16,
    ) -> u16 {
        self.cell(room, x, y).map_or(COLLISION_INVALID, |c| c & mask)
    }

    const CROSS: [(i32, i32); 5] = [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)];

    /// Combine matching bits across the cross. A missing center room returns the full mask.
    fn check_cross(&self, room: Option<RoomId>, x: i32, y: i32, mask: u16) -> u16 {
        let Some(center) = self.find_better_nearby_room(room, x, y) else {
            return mask;
        };
        Self::CROSS.iter().fold(0, |acc, (dx, dy)| {
            acc | self
                .cell(Some(center), x + dx, y + dy)
                .map_or(COLLISION_INVALID, |c| c & mask)
        })
    }

    /// Stop at the first missing or blocked cell of the cross.
    fn block_player_cross(&self, room: Option<RoomId>, x: i32, y: i32, mask: u16) -> bool {
        let Some(center) = self.find_better_nearby_room(room, x, y) else {
            return true;
        };
        Self::CROSS.iter().any(|(dx, dy)| {
            self.cell(Some(center), x + dx, y + dy)
                .is_none_or(|c| c & mask != 0)
        })
    }

    /// Clip to the corner room and split off overflow to the right and top.
    fn adapt_box(&self, room: RoomId, b: Box4) -> Vec<Box4> {
        if b.bottom > b.top || b.left > b.right {
            return Vec::new();
        }
        let g = &self.rooms[room];
        let mut first = b;
        let mut out = vec![first];
        let max_x = g.x0 + g.width;
        if b.right >= max_x {
            first.right = max_x - 1;
            out.push(Box4 {
                left: max_x,
                right: b.right,
                bottom: first.bottom,
                top: first.top,
            });
        }
        let max_y = g.y0 + g.height;
        if b.top >= max_y {
            first.top = max_y - 1;
            out.push(Box4 {
                left: first.left,
                right: first.right,
                bottom: first.top + 1,
                top: b.top,
            });
        }
        out[0] = first;
        out
    }

    fn grid_box_or(&self, room: RoomId, b: Box4, mask: u16) -> u16 {
        let g = &self.rooms[room];
        let mut acc = 0;
        for y in b.bottom..=b.top {
            for x in b.left..=b.right {
                acc |= g.cells.get(g.index(x, y)).copied().unwrap_or(0) & mask;
            }
        }
        acc
    }

    fn grid_box_apply(&mut self, room: RoomId, b: Box4, flag: u16, add: bool) {
        let g = &mut self.rooms[room];
        for y in b.bottom..=b.top {
            for x in b.left..=b.right {
                let i = g.index(x, y);
                if let Some(c) = g.cells.get_mut(i) {
                    if add {
                        *c |= flag;
                    } else {
                        *c &= !flag;
                    }
                }
            }
        }
    }

    /// Combine matching bits across all room slices of the box.
    fn check_box(&self, room: Option<RoomId>, b: Box4, mask: u16) -> u16 {
        let Some(r) = self.find_better_nearby_room(room, b.left, b.bottom) else {
            return COLLISION_INVALID;
        };
        let parts = self.adapt_box(r, b);
        let Some(first) = parts.first() else {
            return COLLISION_INVALID;
        };
        let mut acc = self.grid_box_or(r, *first, mask);
        for part in &parts[1..] {
            acc |= self.check_box(Some(r), *part, mask);
        }
        acc
    }

    /// Stop at the first missing or blocked portion of the box.
    fn block_player_box(&self, room: Option<RoomId>, b: Box4, mask: u16) -> bool {
        let Some(r) = self.find_better_nearby_room(room, b.left, b.bottom) else {
            return true;
        };
        let parts = self.adapt_box(r, b);
        let Some(first) = parts.first() else {
            return true;
        };
        if self.grid_box_or(r, *first, mask) != 0 {
            return true;
        }
        parts[1..]
            .iter()
            .any(|part| self.block_player_box(Some(r), *part, mask))
    }

    /// Set or clear flags in each room slice of the box.
    fn apply_box(&mut self, room: Option<RoomId>, b: Box4, flag: u16, add: bool) {
        let Some(r) = self.find_better_nearby_room(room, b.left, b.bottom) else {
            return;
        };
        let parts = self.adapt_box(r, b);
        let Some(first) = parts.first().copied() else {
            return;
        };
        self.grid_box_apply(r, first, flag, add);
        for part in parts[1..].to_vec() {
            self.apply_box(Some(r), part, flag, add);
        }
    }

    fn box1(x: i32, y: i32) -> Box4 {
        Box4 {
            left: x - 1,
            right: x + 1,
            bottom: y - 1,
            top: y + 1,
        }
    }

    fn apply_cross(&mut self, room: Option<RoomId>, x: i32, y: i32, flag: u16, add: bool) {
        for (dx, dy) in [(-1, 0), (0, 0), (1, 0), (0, -1), (0, 1)] {
            if add {
                self.set_mask(room, x + dx, y + dy, flag);
            } else {
                self.clear_mask(room, x + dx, y + dy, flag);
            }
        }
    }

    /// Test a movement footprint. Unknown patterns block movement.
    pub fn block_player_type(
        &self,
        room: Option<RoomId>,
        x: i32,
        y: i32,
        pattern: i32,
        mask: u16,
    ) -> bool {
        match pattern {
            PATTERN_NONE => self.cell_mask_or_blocked(room, x, y, mask) != 0,
            PATTERN_SMALL_UNIT | PATTERN_SMALL_PET | PATTERN_SMALL_NO_PRESENCE => {
                self.block_player_cross(room, x, y, mask)
            }
            PATTERN_BIG_UNIT | PATTERN_BIG_PET => {
                self.block_player_box(room, Self::box1(x, y), mask)
            }
            _ => true,
        }
    }

    /// Combine matching bits under a pattern. Unknown patterns return all bits set.
    pub fn block_all_type(
        &self,
        room: Option<RoomId>,
        x: i32,
        y: i32,
        pattern: i32,
        mask: u16,
    ) -> u16 {
        match pattern {
            PATTERN_NONE => self.cell_mask_or_blocked(room, x, y, mask),
            PATTERN_SMALL_UNIT | PATTERN_SMALL_PET | PATTERN_SMALL_NO_PRESENCE => {
                self.check_cross(room, x, y, mask)
            }
            PATTERN_BIG_UNIT | PATTERN_BIG_PET => self.check_box(room, Self::box1(x, y), mask),
            _ => 0xffff,
        }
    }

    /// Test a cell for sizes 0 and 1, a cross for 2, or a 3x3 box for 3.
    pub fn block_all_width(
        &self,
        room: Option<RoomId>,
        x: i32,
        y: i32,
        size: i32,
        mask: u16,
    ) -> u16 {
        match size {
            0 | 1 => self.cell_mask_or_blocked(room, x, y, mask),
            2 => self.check_cross(room, x, y, mask),
            3 => self.check_box(room, Self::box1(x, y), mask),
            _ => 0xffff,
        }
    }

    fn apply_type(&mut self, room: Option<RoomId>, x: i32, y: i32, pattern: i32, flag: u16, add: bool) {
        let center = |m: &mut Self, f| {
            if add {
                m.set_mask(room, x, y, f)
            } else {
                m.clear_mask(room, x, y, f)
            }
        };
        match pattern {
            PATTERN_SMALL_UNIT => {
                self.apply_cross(room, x, y, flag, add);
                if flag != 0 {
                    center(self, COLLIDE_UNIT_RELATED);
                }
            }
            PATTERN_BIG_UNIT => {
                self.apply_box(room, Self::box1(x, y), flag, add);
                if flag != 0 {
                    self.apply_cross(room, x, y, COLLIDE_UNIT_RELATED, add);
                }
            }
            PATTERN_SMALL_PET => {
                self.apply_cross(room, x, y, flag, add);
                if flag != 0 {
                    center(self, COLLIDE_PET);
                }
            }
            PATTERN_BIG_PET => {
                self.apply_box(room, Self::box1(x, y), flag, add);
                if flag != 0 {
                    self.apply_cross(room, x, y, COLLIDE_PET, add);
                }
            }
            PATTERN_SMALL_NO_PRESENCE => self.apply_cross(room, x, y, flag, add),
            _ => {}
        }
    }

    /// Mark the pattern's footprint and presence bits.
    pub fn add_type(&mut self, room: Option<RoomId>, x: i32, y: i32, pattern: i32, flag: u16) {
        self.apply_type(room, x, y, pattern, flag, true);
    }

    /// Clear the pattern's footprint and presence bits when a room is available.
    pub fn remove_type(&mut self, room: Option<RoomId>, x: i32, y: i32, pattern: i32, flag: u16) {
        if room.is_some() {
            self.apply_type(room, x, y, pattern, flag, false);
        }
    }

    /// Mark the footprint for the given unit size.
    pub fn add_width(&mut self, room: Option<RoomId>, x: i32, y: i32, size: i32, flag: u16) {
        match size {
            1 => self.set_mask(room, x, y, flag),
            2 => self.apply_cross(room, x, y, flag, true),
            3 => self.apply_box(room, Self::box1(x, y), flag, true),
            _ => {}
        }
    }

    /// Clear the footprint. Size 0 leaves all cells untouched, just as `add_width` does.
    pub fn remove_width(&mut self, room: Option<RoomId>, x: i32, y: i32, size: i32, flag: u16) {
        if room.is_none() {
            return;
        }
        match size {
            1 => self.clear_mask(room, x, y, flag),
            2 => self.apply_cross(room, x, y, flag, false),
            3 => self.apply_box(room, Self::box1(x, y), flag, false),
            _ => {}
        }
    }

    fn vector_box(x: i32, y: i32, sx: u32, sy: u32) -> Box4 {
        let left = x.wrapping_sub((sx >> 1) as i32);
        let bottom = y.wrapping_sub((sy >> 1) as i32);
        Box4 {
            left,
            right: left - 1 + sx as i32,
            bottom,
            top: bottom - 1 + sy as i32,
        }
    }

    /// Mark a rectangular footprint, with a fast path for one cell.
    pub fn add_vector(&mut self, room: Option<RoomId>, x: i32, y: i32, sx: u32, sy: u32, flag: u16) {
        if sx == 1 && sy == 1 {
            self.set_mask(room, x, y, flag);
        } else {
            self.apply_box(room, Self::vector_box(x, y, sx, sy), flag, true);
        }
    }

    /// Test a single cell when both dimensions are at most one, otherwise test the box.
    pub fn check_vector(&self, room: Option<RoomId>, x: i32, y: i32, sx: u32, sy: u32, mask: u16) -> u16 {
        if sx <= 1 && sy <= 1 {
            return self.cell_mask_or_blocked(room, x, y, mask);
        }
        self.check_box(room, Self::vector_box(x, y, sx, sy), mask)
    }

    /// Clear a rectangular footprint only when both dimensions are positive.
    pub fn remove_vector(&mut self, room: Option<RoomId>, x: i32, y: i32, sx: u32, sy: u32, flag: u16) {
        if !((sx as i32) > 0 && (sy as i32) > 0) {
            return;
        }
        if sx == 1 && sy == 1 {
            self.clear_mask(room, x, y, flag);
        } else {
            self.apply_box(room, Self::vector_box(x, y, sx, sy), flag, false);
        }
    }

    /// Lift the old footprint, test the destination and restore the old footprint if blocked.
    #[allow(clippy::too_many_arguments)]
    pub fn remove_get_type(
        &mut self,
        room: Option<RoomId>,
        old: [i32; 2],
        new: [i32; 2],
        pattern: i32,
        flag: u16,
        check: u16,
    ) -> u16 {
        self.remove_type(room, old[0], old[1], pattern, flag);
        let result = self.block_all_type(room, new[0], new[1], pattern, check);
        if result == 0 {
            self.add_type(room, new[0], new[1], pattern, flag);
        } else {
            self.add_type(room, old[0], old[1], pattern, flag);
        }
        result
    }

    /// Move a size-based footprint unless a wall or missile barrier blocks it.
    #[allow(clippy::too_many_arguments)]
    pub fn remove_get_width(
        &mut self,
        room: Option<RoomId>,
        old: [i32; 2],
        new: [i32; 2],
        size: i32,
        flag: u16,
        check: u16,
    ) -> u16 {
        self.remove_width(room, old[0], old[1], size, flag);
        let result = self.block_all_width(room, new[0], new[1], size, check);
        if result & (COLLIDE_MISSILE_BARRIER | COLLIDE_WALL) != 0 {
            self.add_width(room, old[0], old[1], size, flag);
        } else {
            self.add_width(room, new[0], new[1], size, flag);
        }
        result
    }

    /// Move the pattern without testing the destination if the old room is known.
    #[allow(clippy::too_many_arguments)]
    pub fn update_type(
        &mut self,
        old_room: Option<RoomId>,
        old: [i32; 2],
        room: Option<RoomId>,
        new: [i32; 2],
        pattern: i32,
        flag: u16,
    ) {
        if old_room.is_some() {
            self.remove_type(old_room, old[0], old[1], pattern, flag);
            self.add_type(room, new[0], new[1], pattern, flag);
        }
    }
}

/// Collision footprint added or removed as a unit moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Footprint {
    /// Players and monsters: the dynamic path's pattern and collision type.
    Type { pattern: i32, flag: u16 },
    /// Objects: a size box.
    Vector { sx: u32, sy: u32, flag: u16 },
    /// Other unit types.
    Width { size: i32, flag: u16 },
}

impl Footprint {
    pub fn add(self, map: &mut CollisionMap, room: Option<RoomId>, x: i32, y: i32) {
        match self {
            Self::Type { pattern, flag } => map.add_type(room, x, y, pattern, flag),
            Self::Vector { sx, sy, flag } => map.add_vector(room, x, y, sx, sy, flag),
            Self::Width { size, flag } => map.add_width(room, x, y, size, flag),
        }
    }

    pub fn remove(self, map: &mut CollisionMap, room: Option<RoomId>, x: i32, y: i32) {
        match self {
            Self::Type { pattern, flag } => map.remove_type(room, x, y, pattern, flag),
            Self::Vector { sx, sy, flag } => map.remove_vector(room, x, y, sx, sy, flag),
            Self::Width { size, flag } => map.remove_width(room, x, y, size, flag),
        }
    }
}
