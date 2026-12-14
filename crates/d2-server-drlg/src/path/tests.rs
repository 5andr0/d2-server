//! Path search, movement and collision tests using fixed scenes and expected routes.
use super::collision::{CollisionMap, RoomGrid, COLLIDE_WALL};
use super::direction::{calc_direction_vector, direction_index, weighted_distance};
use super::dynamic::DynamicPath;
use super::{astar, find, PathArg, TargetRef, UnitKind};

#[path = "vectors.rs"]
mod vectors;
use vectors::{FindCase, DIRECTION_INDEX, DIRECTION_VECTORS, FIND_CASES, ROOM, WEIGHTED_DISTANCE};

/// The wall layout of a path scene.
#[derive(Clone, Copy, Debug)]
pub(super) enum Scene {
    Open,
    OpenFar,
    WallGap,
    UTrap,
    BlockedTarget,
    DiagWall,
    Pocket,
    Near,
    TcpWall,
    TcpBlocked,
    TcpFirst,
    TcpBack,
    TcpUnit,
}

/// The cells from `(x0, y0)` to `(x1, y1)` inclusive along a horizontal, vertical or diagonal line.
fn line(x0: u16, y0: u16, x1: u16, y1: u16) -> Vec<[u16; 2]> {
    let (dx, dy) = (i32::from(x1) - i32::from(x0), i32::from(y1) - i32::from(y0));
    let n = dx.abs().max(dy.abs());
    (0..=n)
        .map(|i| {
            let step = |d: i32| if n == 0 { 0 } else { i * d / n };
            [(i32::from(x0) + step(dx)) as u16, (i32::from(y0) + step(dy)) as u16]
        })
        .collect()
}

/// Every cell of `xs` x `ys`.
fn block(xs: std::ops::Range<u16>, ys: std::ops::Range<u16>) -> Vec<[u16; 2]> {
    xs.flat_map(|x| ys.clone().map(move |y| [x, y])).collect()
}

fn walls(scene: Scene) -> Vec<[u16; 2]> {
    match scene {
        Scene::Open | Scene::OpenFar | Scene::TcpFirst | Scene::TcpBack | Scene::TcpUnit => Vec::new(),
        Scene::WallGap => line(120, 100, 120, 135),
        Scene::UTrap => [line(118, 108, 118, 122), line(112, 108, 118, 108), line(112, 122, 118, 122)].concat(),
        Scene::BlockedTarget => block(129..132, 114..117),
        Scene::DiagWall => line(112, 132, 132, 112),
        Scene::Pocket => [
            line(125, 105, 125, 125),
            line(125, 105, 140, 105),
            line(125, 125, 140, 125),
            line(140, 105, 140, 112),
            line(140, 118, 140, 125),
        ]
        .concat(),
        Scene::Near => vec![[113, 110], [113, 111], [113, 109]],
        Scene::TcpWall => vec![[110, 107], [110, 108], [110, 109]],
        Scene::TcpBlocked => block(111..114, 107..110),
    }
}

fn map_with(walls: &[[u16; 2]]) -> CollisionMap {
    let mut map = CollisionMap::default();
    let mut grid = RoomGrid::new(ROOM[0], ROOM[1], ROOM[2], ROOM[3], false);
    for w in walls {
        let i = ((i32::from(w[1]) - ROOM[1]) * ROOM[2] + (i32::from(w[0]) - ROOM[0])) as usize;
        grid.cells[i] |= COLLIDE_WALL;
    }
    map.add_room(grid);
    map
}

fn run_case(c: &FindCase) -> (i32, DynamicPath, [u32; 2]) {
    let map = map_with(&walls(c.scene));
    let room = Some(0);
    let mut path = if c.monster {
        DynamicPath::new_monster(c.start[0], c.start[1], room, 1, c.pattern, c.mask)
    } else {
        DynamicPath::new_player(c.start[0], c.start[1], room, 1)
    };
    path.flags = c.flags;
    path.path_type = c.path_type;
    path.collision_pattern = c.pattern;
    path.move_test_mask = c.mask;
    path.velocity = c.velocity;
    path.dist = c.dist;
    path.dist_max = c.dist_max;
    path.ida_star = c.ida_init;
    path.dir_offset = c.dir_offset;
    path.target = c.target;
    if c.target_unit.is_some() {
        path.target_unit = Some(TargetRef { kind: UnitKind::Monster, id: 1 });
    }
    let mut arg = PathArg {
        start: c.start,
        target: c.target,
        room,
        room_next: room,
        ida: c.ida,
        dist_max: i32::from(c.dist_max),
        ida_init: i32::from(c.ida_init),
        path_type: c.path_type,
        unit_size: 1,
        pattern: c.pattern,
        mask: c.mask,
        target_unit_pos: c.target_unit,
    };
    let mut seed = c.seed;
    let ret = find::dispatch(&mut arg, &mut path, &map, Some(&mut seed));
    (ret, path, seed)
}

#[test]
fn path_type_functions_match_the_recorded_vectors() {
    let mut failures = Vec::new();
    for c in FIND_CASES {
        let (ret, path, seed) = run_case(c);
        let n = ret.clamp(0, 78) as usize;
        let got = &path.path_points[..n];
        if ret != c.ret
            || got != c.points
            || path.points != c.path_points
            || path.target != c.final_target
            || seed != c.final_seed
            || path.dir_offset != c.final_dir_offset
        {
            failures.push(format!(
                "{}: ret {ret} (want {}), points {got:?} (want {:?}), path.points {} (want {}), target {:?} (want {:?}), seed {seed:x?} (want {:x?}), offset {} (want {})",
                c.name, c.ret, c.points, path.points, c.path_points, path.target, c.final_target, c.final_seed,
                path.dir_offset, c.final_dir_offset
            ));
        }
    }
    assert!(failures.is_empty(), "{} of {} cases differ:\n{}", failures.len(), FIND_CASES.len(), failures.join("\n"));
}

#[test]
fn toward_records_the_cell_before_each_turn() {
    let route = |limit| {
        let mut map = map_with(&[[130, 132]]);
        let mut path = DynamicPath::new_monster(130, 130, Some(0), 1, super::PATTERN_NONE, COLLIDE_WALL);
        path.target = [130, 136];
        path.dist_max = limit;
        let mut env = super::PathEnv {
            map: &mut map,
            target: None,
            owner_collision_removable: true,
            can_be_in_town: true,
            seed: None,
        };
        let count = path.calculate_path(&mut env, false);
        assert_eq!(path.points, count);
        path.path_points[..count as usize].to_vec()
    };

    // The clipped ray ends one cell south of the start. The first turn
    // records that cell again, even though only its Y differs from the start.
    let clipped = [130, 131];
    let corner = [131, 132];
    assert_eq!(route(1), [clipped, clipped]);
    assert_eq!(route(2), [clipped, clipped, corner]);
    // A straight final step appends its endpoint. Turning back onto the
    // target line leaves the corner as the last waypoint instead.
    assert_eq!(route(3), [clipped, clipped, corner, [131, 134]]);
    assert_eq!(route(6), [clipped, clipped, corner, [131, 135]]);
}

#[test]
fn direction_index_matches_the_recorded_vectors() {
    let offsets = (-7..=7).flat_map(|dy| (-7..=7).map(move |dx| (dx, dy)));
    for ((dx, dy), &want) in offsets.zip(&DIRECTION_INDEX) {
        assert_eq!(direction_index([200, 300], [200 + dx, 300 + dy]), want, "({dx}, {dy})");
    }
}

#[test]
fn weighted_distance_matches_the_recorded_vectors() {
    let offsets = (-10..=10).flat_map(|dy| (-10..=10).map(move |dx| (dx, dy)));
    for ((dx, dy), &want) in offsets.zip(&WEIGHTED_DISTANCE) {
        let b = [(500 + dx) as u16, (600 + dy) as u16];
        assert_eq!(weighted_distance([500, 600], b), want, "({dx}, {dy})");
    }
}

#[test]
fn direction_vector_matches_the_recorded_vectors() {
    for &(fx, fy, tx, ty, vx, vy, dir) in DIRECTION_VECTORS {
        assert_eq!(calc_direction_vector([fx, fy], [tx, ty]), ([vx, vy], dir), "{fx:#x},{fy:#x} -> {tx:#x},{ty:#x}");
    }
}

#[test]
fn set_path_type_saves_previous_type_and_velocity() {
    // Type 8 (0x1e600) saves the previous path type (0x2000) and velocity (0x8000).
    let mut path = DynamicPath::new_player(10, 10, None, 1);
    assert_eq!(path.path_type, 7);
    path.velocity = 0x600;
    path.set_path_type(8);
    assert_eq!(path.prev_path_type, 7);
    assert_eq!(path.current_velocity, 0x600);
    assert_eq!(path.flags & 0x7ff00, 0x1e600);
    path.velocity = 0x1000;
    path.restore_velocity_and_path_type();
    assert_eq!(path.velocity, 0x600);
    assert_eq!(path.path_type, 7);
    assert_eq!(path.dir_offset, 0);
}

#[test]
fn step_num_and_distance_setters_follow_the_allowed_ranges() {
    let mut path = DynamicPath::new_monster(10, 10, None, 1, 1, 0x3c01);
    path.set_step_num(0x13);
    assert_eq!(path.step_num, 0x12);
    path.set_step_num(0x14);
    assert_eq!(path.step_num, 0);
    path.set_step_num(0);
    assert_eq!(path.step_num, 0);
    path.overwrite_dist_and_max(0x60);
    assert_eq!((path.dist, path.dist_max), (0x4d, 0x4d));
    path.distance = 3;
    path.add_to_distance(-5);
    assert_eq!(path.distance, 0);
    path.add_to_distance(300);
    assert_eq!(path.distance, 0xff);
}

#[test]
fn pursuit_rechecks_both_axis_limits_when_the_target_moves() {
    let follow = |pos| {
        let mut map = CollisionMap::default();
        let room = Some(map.add_room(RoomGrid::new(90, 90, 220, 220, false)));
        let mut path = DynamicPath::new_player(200, 200, room, 2);
        path.set_target(Some(TargetRef { kind: UnitKind::Player, id: 2 }));
        let mut env = super::PathEnv {
            map: &mut map,
            target: Some(super::PathTarget {
                kind: UnitKind::Player,
                pos: [210, 200],
                size_x: 2,
                door_orientation_1: None,
                room,
                removable: None,
            }),
            owner_collision_removable: true,
            can_be_in_town: true,
            seed: None,
        };
        assert_eq!(path.calculate_path(&mut env, false), 1);
        env.target.as_mut().unwrap().pos = pos;
        let moving = path.advance_unit_along_path(&mut env, 0x400);
        assert!(path.take_owner_update());
        assert_eq!(path.saved_target, if moving { pos } else { [210, 200] });
        moving
    };

    // Both limits are inclusive. Being exactly on the west edge must
    // still enforce the north and south edges.
    assert!(follow([100, 300]));
    assert!(follow([300, 100]));
    assert!(!follow([100, 301]));
    assert!(!follow([100, 99]));
    assert!(!follow([99, 300]));
    assert!(!follow([301, 100]));
}

#[test]
fn interpolate_direction_turns_by_the_diff_step() {
    // The turn table uses four bytes per wrapped heading difference.
    let mut path = DynamicPath::new_player(10, 10, None, 1);
    path.set_direction_and_new(0);
    path.set_direction(0x10);
    let diff = path.diff_direction;
    let mut steps = 0;
    while path.direction != 0x10 && steps < 64 {
        path.interpolate_direction();
        steps += 1;
    }
    assert_eq!(path.direction, 0x10, "diff {diff:#x}");
    assert!(steps > 0);
}

// Only removable footprints lose the small-unit cross (0x100 on all five cells
// and 0x1000 at the center). The corpse marks the full 3x3 box with 0x8000
// and snaps to the subtile center.
#[test]
fn corpse_collision_replaces_the_footprint_with_a_3x3_corpse_box() {
    let x = ROOM[0] + 5;
    let y = ROOM[1] + 5;
    for remove in [true, false] {
        let mut map = map_with(&[]);
        let mut path = DynamicPath::new_monster(x as u16, y as u16, Some(0), 1, 1, 0x3c01);
        path.add_unit_collision(&mut map);
        path.set_corpse_collision_server(&mut map, remove);
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                let corpse = if dx.abs() <= 1 && dy.abs() <= 1 { 0x8000 } else { 0 };
                let cross = match (dx.abs(), dy.abs()) {
                    (0, 0) => 0x1100,
                    (1, 0) | (0, 1) => 0x100,
                    _ => 0,
                };
                let footprint = if remove { 0 } else { cross };
                assert_eq!(map.cell(Some(0), x + dx, y + dy), Some(corpse | footprint), "({dx}, {dy}) remove {remove}");
            }
        }
        assert_eq!(path.subtile(), [x as u16, y as u16]);
    }
}

/// Size 0 leaves another unit's bit intact on departure. Sizes 1, 2 and 3
/// mark a cell, a cross and a 3x3 box respectively.
#[test]
fn width_collision_by_unit_size() {
    let x = ROOM[0] + 5;
    let y = ROOM[1] + 5;
    let flag = 0x0040; // the missile bit
    let marked = |map: &CollisionMap| -> Vec<(i32, i32)> {
        let mut cells = Vec::new();
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                if map.cell(Some(0), x + dx, y + dy).unwrap() & flag != 0 {
                    cells.push((dx, dy));
                }
            }
        }
        cells
    };
    let mut map = map_with(&[]);
    map.add_width(Some(0), x, y, 0, flag);
    assert!(marked(&map).is_empty(), "size 0 marks nothing");
    map.add_width(Some(0), x, y, 1, flag);
    map.remove_width(Some(0), x, y, 0, flag);
    assert_eq!(marked(&map), [(0, 0)], "size 0 keeps the other unit's bit");
    map.remove_width(Some(0), x, y, 1, flag);
    assert!(marked(&map).is_empty());
    map.add_width(Some(0), x, y, 2, flag);
    assert_eq!(marked(&map), [(0, -1), (-1, 0), (0, 0), (1, 0), (0, 1)]);
    map.remove_width(Some(0), x, y, 2, flag);
    map.add_width(Some(0), x, y, 3, flag);
    assert_eq!(marked(&map).len(), 9);
    map.remove_width(Some(0), x, y, 3, flag);
    assert!(marked(&map).is_empty());
    map.add_width(Some(0), x, y, 1, flag);
    map.remove_width(None, x, y, 1, flag);
    assert_eq!(marked(&map), [(0, 0)], "no room: nothing cleared");
}

#[test]
fn short_endpoints_extend_only_along_the_longest_axes() {
    let map = map_with(&[]);
    let mut arg = PathArg {
        start: [130, 130],
        target: [130, 130],
        room: Some(0),
        room_next: Some(0),
        ida: 1,
        dist_max: 73,
        ida_init: 70,
        path_type: 7,
        unit_size: 1,
        pattern: super::PATTERN_SMALL_UNIT,
        mask: super::PLAYER_MOVE_MASK,
        target_unit_pos: None,
    };
    // Include the center and the first ring outside the extension range.
    for dx in -5i32..=5 {
        for dy in -5i32..=5 {
            let span = dx.abs().max(dy.abs());
            let end = |d: i32| {
                let offset = if d.abs() == span { 5 * d.signum() } else { d };
                (130 + offset) as u16
            };
            arg.target = [(130 + dx) as u16, (130 + dy) as u16];
            find::extend_path_endpoint(&mut arg, &map);
            assert_eq!(arg.target, [end(dx), end(dy)], "offset ({dx}, {dy})");
        }
    }
}

#[test]
fn blocked_target_extension_respects_owner_and_first_collision() {
    use super::{FLAG_AVOID_BLOCKED_TARGET, PATTERN_NONE, PathEnv};

    let saved = |mut path: DynamicPath, walls: &[[u16; 2]]| {
        let mut map = map_with(walls);
        path.target = [127, 130];
        path.calculate_path(&mut PathEnv {
            map: &mut map,
            target: None,
            owner_collision_removable: true,
            can_be_in_town: true,
            seed: None,
        }, false);
        path.saved_target
    };
    let mut player = DynamicPath::new_player(130, 130, Some(0), 1);
    player.collision_pattern = PATTERN_NONE;
    player.move_test_mask = COLLIDE_WALL;
    let mut monster = DynamicPath::new_monster(130, 130, Some(0), 1, PATTERN_NONE, COLLIDE_WALL);
    monster.flags |= FLAG_AVOID_BLOCKED_TARGET;

    // The westward order and the cell straight back are blocked. The first
    // side cell is free for both owners, but only a player continues west.
    let wall = [[127, 130], [128, 130]];
    assert_eq!(saved(monster, &wall), [127, 131]);
    assert_eq!(saved(player.clone(), &wall), [125, 131]);
    assert_eq!(saved(player.clone(), &[wall[0], wall[1], [125, 131]]), [126, 131]);
    assert_eq!(saved(player.clone(), &[wall[0], wall[1], [127, 131]]), [125, 129]);
    assert_eq!(saved(player.clone(), &[]), [127, 130]);
    player.flags &= !FLAG_AVOID_BLOCKED_TARGET;
    assert_eq!(saved(player, &wall), [127, 130]);
}

/// Type 7 retries a short walk with local A* if it ends outside the arrival tolerance
/// and the squared target distance is at most 0x144. Farther targets keep the walk.
/// A wall five cells tall sits two cells west of the start.
#[test]
fn type7_tries_a_star_only_within_eighteen_cells() {
    // Keep the toward path when it ends within ida of the target (and not on the start); otherwise,
    // only when dx^2+dy^2 <= 0x144, take the A* local pool result if it has points.
    let wall: Vec<[u16; 2]> = (127..=131u16).flat_map(|y| [[137, y], [138, y]]).collect();
    let start = [140u16, 129u16];
    #[derive(Clone, Copy)]
    enum How { Dispatch, Toward, AStar }
    let solve = |target: [u16; 2], how: How| {
        let map = map_with(&wall);
        let mut path = DynamicPath::new_player(start[0], start[1], Some(0), 1);
        path.target = target;
        let mut arg = PathArg {
            start,
            target,
            room: Some(0),
            room_next: Some(0),
            ida: 1,
            dist_max: i32::from(path.dist_max),
            ida_init: i32::from(path.ida_star),
            path_type: 7,
            unit_size: path.unit_size,
            pattern: path.collision_pattern,
            mask: path.move_test_mask,
            target_unit_pos: None,
        };
        let n = match how {
            How::Dispatch => find::dispatch(&mut arg, &mut path, &map, None),
            How::Toward => find::find_path_toward(&mut arg, &mut path, &map),
            How::AStar => astar::find_path_astar_local_pool(&mut arg, &mut path, &map),
        };
        path.path_points[..n.max(0) as usize].to_vec()
    };
    let ends_within_ida = |points: &[[u16; 2]], target: [u16; 2]| {
        points.last().is_some_and(|&q| q != start && (i32::from(q[0]) - i32::from(target[0])).abs() <= 1 && (i32::from(q[1]) - i32::from(target[1])).abs() <= 1)
    };
    // 12 west: 144 <= 0x144 and the toward path stops at the wall, so A* routes around it.
    let near = [128, 129];
    let toward = solve(near, How::Toward);
    assert!(!ends_within_ida(&toward, near), "the toward path does not cross the wall: {toward:?}");
    let a_star = solve(near, How::AStar);
    assert_eq!(a_star.last(), Some(&near), "A* reaches the target: {a_star:?}");
    assert_eq!(solve(near, How::Dispatch), a_star, "type 7 takes the A* result within 18 cells");
    // 40 west: 1600 > 0x144, type 7 returns the toward result unchanged.
    let far = [100, 129];
    assert!(!ends_within_ida(&solve(far, How::Toward), far));
    assert_eq!(solve(far, How::Dispatch), solve(far, How::Toward), "no A* beyond 18 cells");
}
