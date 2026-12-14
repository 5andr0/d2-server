//! Subtile pathfinding and movement for players and monsters.
//!
//! - [`CollisionMap`] stores room grids and tests unit footprints.
//! - [`DynamicPath`] tracks the target, waypoints, velocity and facing.
//!   Use `calculate_path` or `recalculate_path` to plan a route and
//!   `advance_unit_along_path` to move one frame.
//! - [`PathEnv`] supplies the collision map, target, owner state, town access and seed.
//! - [`direction_from_coords`] and [`unit_distance`] measure heading and separation.

#![allow(dead_code)]

mod astar;
mod collision;
mod direction;
mod dynamic;
mod find;
mod line;
pub mod tables;
mod wallfollow;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use collision::{
    CollisionMap, Footprint, RoomGrid, RoomId, COLLIDE_DOOR, COLLIDE_MISSILE_BARRIER,
    COLLIDE_MONSTER, COLLIDE_PET, COLLIDE_PLAYER, COLLIDE_UNIT_RELATED, COLLIDE_WALL,
    PATTERN_BIG_PET, PATTERN_BIG_UNIT, PATTERN_NONE, PATTERN_SMALL_NO_PRESENCE,
    PATTERN_SMALL_PET, PATTERN_SMALL_UNIT,
};
#[allow(unused_imports)]
pub use line::{test_line, unit_line_collision};
#[allow(unused_imports)]
pub use direction::{
    path_direction_triplet, calc_direction_vector, center, direction_from_coords, direction_from_precise,
    direction_index, path_direction, simple_distance, unit_distance, weighted_distance,
    Point,
};
#[allow(unused_imports)]
pub use dynamic::{
    apply_acceleration, interact_size, normalize_fixed_point_pair, DynamicPath, PathEnv, PathTarget, TargetRef,
    FLAG_ACTIVE, FLAG_AVOID_BLOCKED_TARGET, FLAG_FIXED, FLAG_POINTS_OUTSIDE_ROOM, FLAG_REMOVE_TARGET_COLLISION, FLAG_ROOM_CHANGED,
    PATH_POINT_CAPACITY, PLAYER_MOVE_MASK,
};

/// Unit categories used by movement and collision checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitKind {
    Player,
    Monster,
    Object,
    Missile,
    Item,
    Tile,
}

/// Inputs for one path search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathArg {
    pub start: Point,
    pub target: Point,
    pub room: Option<RoomId>,
    pub room_next: Option<RoomId>,
    /// Arrival tolerance after resolving the target.
    pub ida: u8,
    pub dist_max: i32,
    /// Initial search value with the path's arrival tolerance in the low byte.
    pub ida_init: i32,
    pub path_type: i32,
    pub unit_size: i32,
    pub pattern: i32,
    pub mask: u16,
    /// Target unit position used directly for knockback.
    pub target_unit_pos: Option<Point>,
}
