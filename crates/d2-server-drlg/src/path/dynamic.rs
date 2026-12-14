//! Dynamic paths track a unit's route, facing, velocity and collision footprint
//! as it moves between subtiles.
use super::collision::{CollisionMap, Footprint, RoomId, COLLIDE_PLAYER};
use super::direction::{calc_direction_vector, center, unit_distance, Point};
use super::tables::{DIFFDIRECTIONS, GA_UNIT_TYPE_INTERACT_SIZES, PATHTYPEFLAGS, PATHTYPEPOINTS};
use super::{find, PathArg, UnitKind};

pub const PATH_POINT_CAPACITY: usize = 78;

pub const FLAG_POINTS_OUTSIDE_ROOM: u32 = 0x1;
pub const FLAG_ROOM_CHANGED: u32 = 0x2;
pub const FLAG_UPDATE_COLLISION: u32 = 0x4;
pub const FLAG_MOVED: u32 = 0x8;
pub const FLAG_FIXED: u32 = 0x10;
pub const FLAG_ACTIVE: u32 = 0x20;
pub const FLAG_NO_TURN: u32 = 0x40;
pub const FLAG_REVERSE: u32 = 0x200;
pub const FLAG_REMOVE_TARGET_COLLISION: u32 = 0x800;
pub const FLAG_AVOID_BLOCKED_TARGET: u32 = 0x1000;
pub const FLAG_SAVE_PREV_TYPE: u32 = 0x2000;
pub const FLAG_KEEP_PREV_TYPE: u32 = 0x4000;
pub const FLAG_SAVE_VELOCITY: u32 = 0x8000;
pub const FLAG_KEEP_VELOCITY: u32 = 0x10000;
pub const FLAG_SAVE_COORDS: u32 = 0x20000;
pub const FLAG_BBOX: u32 = 0x40000;

/// Default collision mask for player movement.
pub const PLAYER_MOVE_MASK: u16 = 0x1c09;

/// The unit a path follows, identified by type and ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetRef {
    pub kind: UnitKind,
    pub id: u32,
}

/// What the path code reads from the target unit during a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathTarget {
    pub kind: UnitKind,
    /// Current subtile position, fixed for objects.
    pub pos: Point,
    /// Unit width in subtiles.
    pub size_x: i32,
    /// Whether a door has orientation 1, or `None` for other targets.
    pub door_orientation_1: Option<bool>,
    pub room: Option<RoomId>,
    /// Footprint that can be lifted during the search. Dead units and objects
    /// without collision have none.
    pub removable: Option<Footprint>,
}

/// Map and unit state for one path search or movement step.
pub struct PathEnv<'a> {
    pub map: &'a mut CollisionMap,
    pub target: Option<PathTarget>,
    /// Players and monsters in Death or Dead mode keep their collision in place.
    pub owner_collision_removable: bool,
    /// Whether the owner can enter town. Always true for players.
    pub can_be_in_town: bool,
    /// Owner seed, used by path type 16 only.
    pub seed: Option<&'a mut [u32; 2]>,
}

/// Choose a pattern by width, with alternate patterns for noninteractive town monsters.
pub fn interact_size(size_x: i32, town_monster_without_interact: bool) -> i32 {
    if !(0..=3).contains(&size_x) {
        return 1;
    }
    let size = GA_UNIT_TYPE_INTERACT_SIZES[size_x as usize];
    match (town_monster_without_interact, size) {
        (true, 1) => 3,
        (true, 2) => 4,
        _ => size,
    }
}

/// Apply the signed velocity change before every fifth movement step.
/// Only exceeding the upper limit disables further acceleration.
#[inline]
pub fn apply_acceleration(velocity: &mut i32, max_velocity: i32, acceleration: &mut i32, counter: &mut i32) {
    if *acceleration == 0 {
        return;
    }
    *counter += 1;
    if *counter >= 5 {
        *velocity = velocity.wrapping_add(*acceleration);
        if *velocity > max_velocity {
            *velocity = max_velocity;
            *acceleration = 0;
        } else if *velocity < 0 {
            *velocity = 0;
        }
        *counter = 0;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicPath {
    pub owner: UnitKind,
    owner_update_pending: bool,
    pub fixed: [u32; 2],
    pub room: Option<RoomId>,
    pub room_next: Option<RoomId>,
    pub target: Point,
    pub prev_target: Point,
    pub saved_target: Point,
    pub point_index: i32,
    pub points: i32,
    pub path_points: [Point; PATH_POINT_CAPACITY],
    pub saved_path_points: i32,
    pub flags: u32,
    pub path_type: i32,
    pub prev_path_type: i32,
    pub unit_size: i32,
    pub collision_pattern: i32,
    pub collision_flag: u16,
    pub move_test_mask: u16,
    pub collision_result: u16,
    pub target_unit: Option<TargetRef>,
    pub direction: u8,
    pub new_direction: u8,
    pub diff_direction: u8,
    pub dir_vector: [i32; 2],
    pub velocity_xy: [i32; 2],
    pub velocity: i32,
    pub current_velocity: i32,
    pub max_velocity: i32,
    pub acceleration: i32,
    pub acceleration_counter: i32,
    pub dist: u8,
    pub dist_max: u8,
    pub ida_star: u8,
    pub step_num: u8,
    pub distance: u8,
    pub dir_offset: i32,
    pub save_coords: [Point; 10],
    pub save_size: i32,
}

impl DynamicPath {
    /// Initialize the movement state shared by players and monsters.
    fn alloc(owner: UnitKind, x: u16, y: u16, room: Option<RoomId>, size_x: i32, pattern: i32) -> Self {
        let mut save_coords = [[0; 2]; 10];
        save_coords[0] = [x, y];
        Self {
            owner,
            owner_update_pending: false,
            fixed: center([x, y]),
            room,
            room_next: None,
            target: [0; 2],
            prev_target: [0; 2],
            saved_target: [0; 2],
            point_index: 0,
            points: 0,
            path_points: [[0; 2]; PATH_POINT_CAPACITY],
            saved_path_points: 0,
            flags: 0,
            path_type: 0,
            prev_path_type: 0,
            unit_size: size_x,
            collision_pattern: pattern,
            collision_flag: 0,
            move_test_mask: 0,
            collision_result: 0,
            target_unit: None,
            direction: 0,
            new_direction: 0,
            diff_direction: 0,
            dir_vector: [0; 2],
            velocity_xy: [0; 2],
            velocity: 0x800,
            current_velocity: 0,
            max_velocity: 0,
            acceleration: 0,
            acceleration_counter: 0,
            dist: 0,
            dist_max: 0,
            ida_star: 0,
            step_num: 0,
            distance: 0,
            dir_offset: 0,
            save_coords,
            save_size: 1,
        }
    }

    /// Clear the active flag and waypoint count.
    pub fn zero_path_points_size(&mut self) {
        self.flags &= !0x20;
        self.points = 0;
    }

    /// Create a player path. The caller adds the footprint once the room is set.
    pub fn new_player(x: u16, y: u16, room: Option<RoomId>, size_x: i32) -> Self {
        let mut path = Self::alloc(UnitKind::Player, x, y, room, size_x, interact_size(size_x, false));
        path.collision_flag = COLLIDE_PLAYER;
        path.move_test_mask = PLAYER_MOVE_MASK;
        path.set_path_type(7);
        path.dist_max = 0x49;
        path.ida_star = 0x46;
        path
    }

    /// Create a monster path with the supplied footprint and movement mask.
    /// Base ID 0x26 uses pattern 5 and mask 0x804. Other monsters use their
    /// interaction size and movement settings.
    pub fn new_monster(x: u16, y: u16, room: Option<RoomId>, size_x: i32, pattern: i32, move_mask: u16) -> Self {
        let mut path = Self::alloc(UnitKind::Monster, x, y, room, size_x, pattern);
        path.collision_flag = 0x100;
        path.flags &= 0xfff8_00ff;
        path.path_type = 2;
        path.dir_offset = 0;
        path.move_test_mask = move_mask;
        path.dist_max = 0xe;
        path
    }

    pub fn subtile(&self) -> Point {
        [(self.fixed[0] >> 16) as u16, (self.fixed[1] >> 16) as u16]
    }

    /// Apply the type's flags and direction offset. Ignore unknown types.
    pub fn set_path_type(&mut self, path_type: i32) {
        let Some(&type_flags) = PATHTYPEFLAGS.get(path_type as usize) else {
            return;
        };
        if type_flags & FLAG_SAVE_PREV_TYPE != 0 && self.flags & FLAG_KEEP_PREV_TYPE == 0 {
            self.prev_path_type = self.path_type;
        }
        if type_flags & FLAG_SAVE_VELOCITY != 0 && self.flags & FLAG_KEEP_VELOCITY == 0 {
            self.current_velocity = self.velocity;
        }
        self.flags = (self.flags & 0xfff8_00ff) | type_flags;
        self.path_type = path_type;
        self.dir_offset = PATHTYPEPOINTS[path_type as usize];
    }

    /// Restore saved movement settings. Players return to type 7.
    pub fn restore_velocity_and_path_type(&mut self) {
        if self.flags & FLAG_SAVE_VELOCITY != 0 {
            self.velocity = self.current_velocity;
        }
        if self.owner == UnitKind::Player {
            self.set_path_type(7);
        } else if self.flags & FLAG_SAVE_PREV_TYPE != 0 {
            self.set_path_type(self.prev_path_type);
        }
    }

    /// Set both speeds and reset the saved point count when the speed changes.
    pub fn set_velocities(&mut self, value: i32) {
        if value != self.velocity {
            self.saved_path_points = 0xf;
        }
        self.velocity = value;
        self.max_velocity = value;
    }

    /// Walk toward a fixed point and stop tracking any unit.
    pub fn set_sp1(&mut self, x: u16, y: u16) {
        self.target = [x, y];
        self.target_unit = None;
    }

    /// Set or clear the tracked unit without changing the target coordinates.
    pub fn set_target(&mut self, target: Option<TargetRef>) {
        self.target_unit = target;
    }

    /// Set the remaining movement count without changing its limit.
    pub fn set_dist(&mut self, value: u8) {
        self.dist = value;
    }

    /// Set the current and maximum counts together, capped at 0x4d.
    pub fn overwrite_dist_and_max(&mut self, value: u8) {
        let value = value.min(0x4d);
        self.dist_max = value;
        self.dist = value;
    }

    /// Convert steps 1 through 19 to a zero-based threshold. Other values select zero.
    pub fn set_step_num(&mut self, value: u8) {
        self.step_num = if (1..=0x13).contains(&value) { value - 1 } else { 0 };
    }

    /// Set the initial search tolerance.
    pub fn set_ida_star(&mut self, value: u8) {
        self.ida_star = value;
    }

    /// Keep the previous distance if the new value exceeds one byte.
    pub fn set_distance(&mut self, value: u32) {
        if value <= 0xff {
            self.distance = value as u8;
        }
    }

    /// Adjust the distance, saturating at either end of the byte range.
    pub fn add_to_distance(&mut self, value: i32) {
        self.distance = (i32::from(self.distance) + value).clamp(0, 0xff) as u8;
    }

    /// Set a 64-way heading, queuing a turn for units that interpolate their facing.
    pub fn set_direction(&mut self, raw: u8) {
        let dir = raw & 0x3f;
        match self.owner {
            UnitKind::Missile if self.flags & FLAG_NO_TURN != 0 => {}
            UnitKind::Missile | UnitKind::Object | UnitKind::Item => self.direction = dir,
            _ => {
                if dir != self.new_direction {
                    self.new_direction = dir;
                    self.diff_direction =
                        DIFFDIRECTIONS[usize::from(dir.wrapping_sub(self.direction) & 0x3f) * 4];
                }
            }
        }
    }

    /// Snap both the current and requested headings to the same direction.
    pub fn set_direction_and_new(&mut self, dir: u8) {
        self.direction = dir & 0x3f;
        self.new_direction = dir & 0x3f;
    }

    /// Advance the turn and stop at the requested heading.
    pub fn interpolate_direction(&mut self) {
        if self.direction == self.new_direction || self.flags & FLAG_NO_TURN != 0 {
            return;
        }
        let cur = self.diff_direction.wrapping_add(self.direction) & 0x3f;
        self.direction = cur;
        let t = cur.wrapping_sub(self.new_direction) & 0x3f;
        if (t > 0x1f && self.diff_direction > 0x3f) || (t < 0x1f && self.diff_direction < 0x3f) {
            self.direction = self.new_direction;
        }
    }

    fn point(&self, index: i32) -> Point {
        self.path_points
            .get(usize::try_from(index).unwrap_or(usize::MAX))
            .copied()
            .unwrap_or([0; 2])
    }

    pub fn set_point(&mut self, index: i32, p: Point) {
        if let Some(slot) = usize::try_from(index).ok().and_then(|i| self.path_points.get_mut(i)) {
            *slot = p;
        }
    }

    /// Skip reached waypoints and aim the velocity at the next subtile center.
    pub fn advance_along_path_points(&mut self, set_dir_on_waypoint: bool, force_direction: bool) -> bool {
        let mut target = center(self.point(self.point_index));
        while target[0] == self.fixed[0] && target[1] == self.fixed[1] {
            if self.point_index >= self.points - 1 {
                self.dir_vector = [0; 2];
                self.velocity_xy = [0; 2];
                self.point_index = self.points;
                self.velocity = 0;
                return true;
            }
            self.point_index += 1;
            target = center(self.point(self.point_index));
        }
        let (vector, mut dir) = calc_direction_vector(self.fixed, target);
        self.dir_vector = vector;
        if self.flags & FLAG_REVERSE != 0 {
            dir = dir.wrapping_sub(0x20) & 0x3f;
        }
        let vx = self.velocity.wrapping_mul(vector[0]) >> 8;
        let vy = self.velocity.wrapping_mul(vector[1]) >> 8;
        self.velocity_xy = [vx, vy];
        let reached = target[0] >> 16 == self.fixed[0].wrapping_add(vx as u32) >> 16
            && target[1] >> 16 == self.fixed[1].wrapping_add(vy as u32) >> 16;
        if force_direction || (reached && set_dir_on_waypoint) {
            self.set_direction(dir as u8);
        }
        reached
    }

    /// Resolve the new position from the current room, then from the fallback room.
    fn update_unit_room(&mut self, map: &CollisionMap, room: Option<RoomId>) {
        let [x, y] = self.subtile().map(i32::from);
        if map.room_contains(self.room, x, y) {
            return;
        }
        let better = map.find_better_nearby_room(self.room, x, y).or_else(|| map.find_better_nearby_room(room, x, y));
        if better.is_none() && self.flags & FLAG_BBOX != 0 {
            self.points = 0;
            return;
        }
        self.room_next = self.room;
        self.flags |= FLAG_ROOM_CHANGED;
        self.room = better;
    }

    /// Set the 16.16 position without a fallback room.
    pub fn set_path_position(&mut self, map: &CollisionMap, fixed: [u32; 2]) {
        self.set_path_position_in(map, fixed, None);
    }

    /// Follow another unit's precise position without resetting the route or moving collision.
    pub fn follow_unit_position(&mut self, map: &CollisionMap, fixed: [u32; 2], room: Option<RoomId>) {
        if self.subtile() == fixed.map(|coord| (coord >> 16) as u16) {
            self.flags &= !FLAG_MOVED;
        } else {
            self.flags |= FLAG_MOVED;
        }
        if self.room != room {
            self.flags |= FLAG_POINTS_OUTSIDE_ROOM;
        }
        self.set_path_position_in(map, fixed, room);
    }

    /// Update the fixed position, using `room` as a fallback when crossing a boundary.
    fn set_path_position_in(&mut self, map: &CollisionMap, fixed: [u32; 2], room: Option<RoomId>) {
        if self.flags & FLAG_BBOX != 0
            && map
                .find_better_nearby_room(self.room, (fixed[0] >> 16) as i32, (fixed[1] >> 16) as i32)
                .is_none()
        {
            self.points = 0;
            return;
        }
        self.fixed = fixed;
        if self.flags & FLAG_POINTS_OUTSIDE_ROOM != 0 {
            self.update_unit_room(map, room);
        }
    }

    /// Center the unit on the target subtile and move its footprint. At (0, 0),
    /// remove the old footprint without marking a new one. On room changes, use
    /// `room` as a fallback. An unreachable nonzero target returns false after
    /// placement, before the path state resets.
    pub fn move_unit_to_position(&mut self, map: &mut CollisionMap, room: Option<RoomId>, target: [i32; 2]) -> bool {
        let old = self.subtile().map(i32::from);
        if target != [0, 0] {
            map.update_type(self.room, old, room, target, self.collision_pattern, self.collision_flag);
        } else {
            map.remove_type(self.room, old[0], old[1], self.collision_pattern, self.collision_flag);
        }
        self.finish_relocation(map, room, target)
    }

    /// Center and stop the existing path without changing collision. Act travel
    /// reaches this step with the old footprint removed and the path detached.
    pub fn finish_relocation(&mut self, map: &CollisionMap, room: Option<RoomId>, target: [i32; 2]) -> bool {
        if self.room != room {
            self.flags |= FLAG_POINTS_OUTSIDE_ROOM;
        }
        let fixed = [((target[0] as u32) << 16) + 0x8000, ((target[1] as u32) << 16) + 0x8000];
        self.set_path_position_in(map, fixed, room);
        if target != [0, 0] && map.find_better_nearby_room(room, target[0], target[1]).is_none() {
            return false;
        }
        self.reset_path_state(map);
        true
    }

    fn snapped(&self) -> [u32; 2] {
        [(self.fixed[0] & 0xffff_0000) + 0x8000, (self.fixed[1] & 0xffff_0000) + 0x8000]
    }

    /// Center the position without changing the route, velocity or collision.
    pub fn snap_position_to_tile(&mut self, map: &CollisionMap) {
        let snapped = self.snapped();
        self.set_path_position(map, snapped);
    }

    /// Stop movement, clear the route and snap to the current subtile center.
    pub fn reset_path_state(&mut self, map: &CollisionMap) {
        self.snap_position_to_tile(map);
        self.flags &= !FLAG_ACTIVE;
        self.points = 0;
        self.point_index = 0;
        self.velocity_xy = [0; 2];
    }

    /// Flag paths with any waypoint outside the current room.
    fn check_path_points_in_room(&mut self, map: &CollisionMap) {
        self.flags &= !FLAG_POINTS_OUTSIDE_ROOM;
        for i in 0..self.points.max(0) {
            let [x, y] = self.point(i).map(i32::from);
            if !map.room_contains(self.room, x, y) {
                self.flags |= FLAG_POINTS_OUTSIDE_ROOM;
                return;
            }
        }
    }

    /// Mark the owner's footprint at its current position.
    pub fn add_unit_collision(&self, map: &mut CollisionMap) {
        let [x, y] = self.subtile().map(i32::from);
        map.add_type(self.room, x, y, self.collision_pattern, self.collision_flag);
    }

    /// Clear the owner's footprint at its current position.
    pub fn remove_unit_collision(&self, map: &mut CollisionMap) {
        let [x, y] = self.subtile().map(i32::from);
        map.remove_type(self.room, x, y, self.collision_pattern, self.collision_flag);
    }

    /// Replace the collision flag on the unit's current footprint.
    pub fn change_collision_type(&mut self, map: &mut CollisionMap, flag: u16) {
        let [x, y] = self.subtile().map(i32::from);
        if self.room.is_some() {
            map.remove_type(self.room, x, y, self.collision_pattern, self.collision_flag);
        }
        self.collision_flag = flag;
        if self.room.is_some() {
            map.add_type(self.room, x, y, self.collision_pattern, flag);
        }
    }

    /// Optionally remove the live footprint, mark a 3x3 corpse with 0x8000 and
    /// snap to the subtile center. Monsters in Death or Dead mode keep their footprint.
    pub fn set_corpse_collision_server(&mut self, map: &mut CollisionMap, remove: bool) {
        if remove {
            self.remove_unit_collision(map);
        }
        let [x, y] = self.subtile().map(i32::from);
        map.add_vector(self.room, x, y, 3, 3, 0x8000);
        self.snap_position_to_tile(map);
    }

    /// Refresh the target from the tracked unit and return the arrival tolerance.
    fn resolve_target_position(&mut self, target: Option<&PathTarget>) -> u8 {
        if self.target_unit.is_none() {
            return 1;
        }
        let Some(t) = target else {
            return 1;
        };
        self.target = t.pos;
        if t.pos == [0, 0] {
            return 0;
        }
        match t.kind {
            UnitKind::Player | UnitKind::Monster => 1,
            UnitKind::Object => {
                if let Some(orientation_1) = t.door_orientation_1 {
                    let [sx, sy] = self.subtile();
                    if orientation_1 {
                        self.target[1] = if sy >= t.pos[1] { self.target[1].wrapping_add(2) } else { self.target[1].wrapping_sub(2) };
                    } else {
                        self.target[0] = if sx >= t.pos[0] { self.target[0].wrapping_add(2) } else { self.target[0].wrapping_sub(2) };
                    }
                }
                2
            }
            UnitKind::Item => 2,
            _ => 1,
        }
    }

    /// Plan a route for a player or monster. Missile creation handles direct (4),
    /// randomized (10) and circular (14) paths.
    pub fn calculate_path(&mut self, env: &mut PathEnv<'_>, ignore_area_check: bool) -> i32 {
        self.collision_result = 0;
        let target = if self.target_unit.is_some() { env.target } else { None };
        if self.target_unit.is_some() {
            match target {
                Some(t) if t.pos[0] != 0 && t.pos[1] != 0 => {}
                _ => return 0,
            }
        }
        let start = self.subtile();
        if start != [0, 0] && self.calculate_inner(env, target, start, ignore_area_check) {
            return self.points;
        }
        self.point_index = 0;
        self.points = 0;
        self.flags &= !FLAG_ACTIVE;
        0
    }

    fn calculate_inner(
        &mut self,
        env: &mut PathEnv<'_>,
        target: Option<PathTarget>,
        start: Point,
        ignore_area_check: bool,
    ) -> bool {
        let ida = self.resolve_target_position(target.as_ref());
        if self.target == [0, 0] || self.target == start {
            return false;
        }
        let mut arg = PathArg {
            start,
            target: self.target,
            room: self.room,
            room_next: None,
            ida,
            dist_max: i32::from(self.dist_max),
            ida_init: i32::from(self.ida_star),
            path_type: self.path_type,
            unit_size: self.unit_size,
            pattern: self.collision_pattern,
            mask: self.move_test_mask,
            target_unit_pos: target.map(|t| t.pos),
        };
        if arg.target[0].abs_diff(start[0]) > 100 || arg.target[1].abs_diff(start[1]) > 100 {
            return false;
        }
        arg.room_next = env
            .map
            .find_better_nearby_room(arg.room, i32::from(arg.target[0]), i32::from(arg.target[1]));
        if arg.room.is_none() || arg.room_next.is_none() {
            return false;
        }
        // Check town access at the destination before lifting either footprint.
        let area_ok = self.owner != UnitKind::Monster
            || env.can_be_in_town
            || !env.map.room_in_town(arg.room_next);
        if !(area_ok || ignore_area_check) {
            return false;
        }
        if env.owner_collision_removable {
            self.remove_unit_collision(env.map);
        }
        let lifted = match target {
            Some(t) if t.size_x != 0 && self.flags & FLAG_REMOVE_TARGET_COLLISION != 0 => {
                t.removable.inspect(|fp| {
                    fp.remove(env.map, t.room, i32::from(t.pos[0]), i32::from(t.pos[1]))
                })
            }
            _ => None,
        };
        let mut can_proceed = true;
        if self.flags & FLAG_AVOID_BLOCKED_TARGET != 0
            && env.map.block_player_type(
                arg.room,
                i32::from(arg.target[0]),
                i32::from(arg.target[1]),
                self.collision_pattern,
                self.move_test_mask,
            )
        {
            can_proceed = find::find_alternate_around_obstacle(&mut arg, self, env.map);
        }
        self.saved_target = arg.target;
        self.point_index = 0;
        self.points = 0;
        let mut found = 0;
        if can_proceed {
            found = find::dispatch(&mut arg, self, env.map, env.seed.as_deref_mut());
        }
        self.points = found;
        if let (Some(fp), Some(t)) = (lifted, target) {
            fp.add(env.map, t.room, i32::from(t.pos[0]), i32::from(t.pos[1]));
        }
        self.add_unit_collision(env.map);
        if self.points == 0 {
            self.flags &= !FLAG_ACTIVE;
            return true;
        }
        self.advance_along_path_points(true, true);
        if self.point_index < self.points {
            self.check_path_points_in_room(env.map);
            self.prev_target = self.target;
            self.saved_path_points = 0;
            if self.flags & FLAG_FIXED == 0 && self.target_unit.is_none() {
                self.target = self.point(self.points - 1);
            }
            self.flags |= FLAG_ACTIVE;
            return true;
        }
        false
    }

    /// Consume the owner's refresh request independently of whether movement continued.
    pub fn take_owner_update(&mut self) -> bool {
        std::mem::take(&mut self.owner_update_pending)
    }

    /// Replan the remaining route, retrying failed directional walks with wall following.
    pub fn recalculate_path(&mut self, env: &mut PathEnv<'_>, has_target_unit: bool) -> i32 {
        if self.flags & FLAG_FIXED == 0 {
            if self.owner == UnitKind::Monster && self.distance == 0 {
                return 0;
            }
            // Request the update even if both replacement searches fail.
            self.owner_update_pending = true;
            self.add_to_distance(-self.point_index);
        }
        if matches!(self.path_type, 2 | 0xd | 0xf) {
            if has_target_unit {
                self.path_type = 0xd;
            } else {
                self.path_type = 2;
                self.target = self.saved_target;
            }
            let found = self.calculate_path(env, false);
            if found != 0 {
                return found;
            }
            self.path_type = 0xf;
        }
        self.calculate_path(env, false)
    }

    /// Size-adjusted distance from the owner to the target.
    fn target_distance(&self, t: &PathTarget) -> i32 {
        unit_distance(t.pos, t.size_x, self.subtile(), self.unit_size)
    }

    /// Replan as needed. A zero result stops the step.
    fn check_if_target_reached(&mut self, env: &mut PathEnv<'_>) -> i32 {
        if matches!(self.path_type, 5 | 6) && self.point_index >= self.points {
            return 1;
        }
        let target = if self.target_unit.is_some() { env.target } else { None };
        let Some(t) = target else {
            if self.point_index >= self.points && self.subtile() != self.saved_target {
                return self.recalculate_path(env, false);
            }
            return 1;
        };
        if self.target_distance(&t) <= i32::from(self.step_num) {
            return 0;
        }
        let old = self.subtile();
        if matches!(t.kind, UnitKind::Player | UnitKind::Monster) {
            let dx = (i32::from(self.prev_target[0]) - i32::from(t.pos[0])).abs();
            let dy = (i32::from(self.prev_target[1]) - i32::from(t.pos[1])).abs();
            if dx > 5 || dy > 5 {
                return self.recalculate_path(env, true);
            }
        }
        if self.point_index < self.points || self.saved_target == old {
            return 1;
        }
        self.recalculate_path(env, true)
    }

    /// Check for a unit in range or arrival at the target subtile.
    pub fn has_reached_target(&self, target: Option<&PathTarget>) -> bool {
        if self.target_unit.is_some()
            && let Some(t) = target
            && self.target_distance(t) <= i32::from(self.step_num)
        {
            return true;
        }
        self.subtile() == self.target
    }

    /// Apply acceleration every fifth tick and project scaled speed onto both axes.
    fn update_velocity_with_acceleration(&mut self, scale: i32) {
        let scale = if scale <= 0 { 0x400 } else { scale };
        apply_acceleration(&mut self.velocity, self.max_velocity, &mut self.acceleration, &mut self.acceleration_counter);
        let scaled = self.velocity.wrapping_mul(scale) >> 6;
        self.velocity_xy = [
            self.dir_vector[0].wrapping_mul(scaled) >> 12,
            self.dir_vector[1].wrapping_mul(scaled) >> 12,
        ];
    }

    /// Update the footprint and check whether movement can continue.
    fn check_collision_on_step(&mut self, map: &mut CollisionMap, new: Point, old: Point) -> bool {
        let new_i = new.map(i32::from);
        let old_i = old.map(i32::from);
        if self.flags & FLAG_UPDATE_COLLISION != 0 {
            map.update_type(self.room, old_i, self.room, new_i, self.collision_pattern, self.collision_flag);
            return true;
        }
        let bbox = self.flags & FLAG_BBOX != 0;
        let mask = if self.move_test_mask == 0x3401 { 0x3c01 } else { self.move_test_mask };
        let result = if bbox {
            map.remove_get_width(self.room, old_i, new_i, self.unit_size, self.collision_flag, mask)
        } else {
            map.remove_get_type(self.room, old_i, new_i, self.collision_pattern, self.collision_flag, mask)
        };
        self.collision_result |= result;
        if bbox {
            self.collision_result & 5 == 0
        } else {
            self.collision_result == 0
        }
    }

    /// Trace the step and return `(collided, final position)`.
    fn trace_collision_path(&mut self, map: &mut CollisionMap, step: [i32; 2]) -> (bool, [u32; 2]) {
        self.save_size = 0;
        let norm = normalize_fixed_point_pair(step);
        let [mut cur_x, mut cur_y] = self.fixed;
        let mut cur_cell: Point = [(cur_x >> 16) as u16, (cur_y >> 16) as u16];
        let target_x = cur_x.wrapping_add(step[0] as u32);
        let target_y = cur_y.wrapping_add(step[1] as u32);
        let target_cell: Point = [(target_x >> 16) as u16, (target_y >> 16) as u16];
        let save = self.flags & FLAG_SAVE_COORDS != 0;
        while cur_cell != target_cell {
            let next_x = cur_x.wrapping_add(norm[0] as u32);
            let next_y = cur_y.wrapping_add(norm[1] as u32);
            let next_cell: Point = [(next_x >> 16) as u16, (next_y >> 16) as u16];
            if cur_cell != next_cell {
                if !self.check_collision_on_step(map, next_cell, cur_cell) {
                    return (true, [(cur_x & 0xffff_0000) + 0x8000, (cur_y & 0xffff_0000) + 0x8000]);
                }
                if save && let Some(slot) = self.save_coords.get_mut(self.save_size as usize) {
                    *slot = next_cell;
                }
                self.save_size += 1;
                if self.save_size >= 10 {
                    break;
                }
            }
            cur_cell = next_cell;
            cur_x = next_x;
            cur_y = next_y;
        }
        if self.save_size != 0 {
            self.flags |= FLAG_MOVED;
        }
        (false, [target_x, target_y])
    }

    /// Shorten the step to land on a nearby waypoint, except for direct missile paths.
    fn compute_direct_movement_vector(&self) -> ([i32; 2], bool) {
        let vel = self.velocity_xy;
        if self.path_type == 4 {
            return (vel, false);
        }
        let target = center(self.point(self.point_index));
        let dx = target[0].wrapping_sub(self.fixed[0]) as i32;
        let dy = target[1].wrapping_sub(self.fixed[1]) as i32;
        let max = vel[0].wrapping_abs().max(vel[1].wrapping_abs());
        if dx.wrapping_abs() <= max && dy.wrapping_abs() <= max {
            return ([dx, dy], true);
        }
        (vel, false)
    }

    /// Resolve collision and waypoint changes for one step and return the new position.
    fn compute_movement_step(&mut self, env: &mut PathEnv<'_>) -> [u32; 2] {
        self.collision_result = 0;
        let recalc_on_collision = self.owner == UnitKind::Monster && self.flags & FLAG_FIXED != 0;
        if self.velocity_xy == [0, 0] {
            self.points = 0;
            self.point_index = 0;
            return self.snapped();
        }
        let (vel, snapped) = self.compute_direct_movement_vector();
        let new = [
            self.fixed[0].wrapping_add(vel[0] as u32),
            self.fixed[1].wrapping_add(vel[1] as u32),
        ];
        if (self.fixed[0] >> 16) as i16 != (new[0] >> 16) as i16 || (self.fixed[1] >> 16) as i16 != (new[1] >> 16) as i16 {
            if self.dist != 0 && self.path_type != 8 && self.path_type != 0xb {
                self.dist -= 1;
            }
            let (collided, stop) = self.trace_collision_path(env.map, vel);
            if collided {
                if recalc_on_collision {
                    let has_target = self.target_unit.is_some();
                    self.recalculate_path(env, has_target);
                } else {
                    self.point_index = self.points;
                }
                return stop;
            }
        }
        if snapped {
            self.point_index += 1;
        }
        new
    }

    /// Advance one frame at the supplied scale (normally 0x400). Return false when movement ends.
    pub fn advance_unit_along_path(&mut self, env: &mut PathEnv<'_>, scale: i32) -> bool {
        self.flags &= !FLAG_MOVED;
        if self.flags & FLAG_BBOX != 0 {
            self.collision_result = 0;
        }
        if self.flags & FLAG_ACTIVE != 0
            && self.points > 0
            && self.velocity != 0
            && (self.flags & FLAG_BBOX != 0 || self.check_if_target_reached(env) != 0)
            && self.point_index < self.points
        {
            self.update_velocity_with_acceleration(scale);
            if self.velocity_xy != [0, 0] {
                let new = self.compute_movement_step(env);
                self.set_path_position(env.map, new);
                if self.path_type != 4 && self.point_index < self.points {
                    self.advance_along_path_points(true, true);
                }
                if self.point_index < self.points {
                    return true;
                }
            }
        }
        self.reset_path_state(env.map);
        false
    }
}

/// Halve both components together until each fits within one 16.16 unit.
pub fn normalize_fixed_point_pair([mut x, mut y]: [i32; 2]) -> [i32; 2] {
    if x >= 0 {
        while x > 0x10000 {
            x >>= 1;
            y >>= 1;
        }
    } else {
        while x < -0x10000 {
            x >>= 1;
            y >>= 1;
        }
    }
    if y >= 0 {
        while y > 0x10000 {
            x >>= 1;
            y >>= 1;
        }
    } else {
        while y < -0x10000 {
            x >>= 1;
            y >>= 1;
        }
    }
    [x, y]
}
