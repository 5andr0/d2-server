// Act II and Act III side-dungeon walks of the live-world realm test
// (`realm_live_world_side.rs`), planned on the committed map seed by `world::side_dungeon_tests`
// `act2_and_act3_side_dungeon_routes_are_open`, which fails with the new constants when the
// layout changes. Included with `include!` by both.

#[allow(dead_code)]
struct SideDungeonWalk {
    waypoint_level: i32,
    side_level: i32,
    /// Arrival subtile after taking the waypoint.
    spawn: [i32; 2],
    /// Side-dungeon entrance subtile and warp class.
    entrance: [i32; 2],
    entrance_class: i32,
    /// Every 8th open cell of the shortest walk from `spawn` to within 4 of `entrance`.
    route: &'static [[i32; 2]],
    /// Return warp from the side dungeon.
    exit: [i32; 2],
    exit_class: i32,
}

#[allow(dead_code)]
const ACT2_SIDE: SideDungeonWalk = SideDungeonWalk {
    waypoint_level: 0x2a,
    side_level: 0x38,
    spawn: [4658, 4458],
    entrance: [4751, 4426],
    entrance_class: 33,
    route: &[
        [4666, 4458],
        [4674, 4458],
        [4682, 4458],
        [4690, 4458],
        [4694, 4454],
        [4701, 4453],
        [4708, 4452],
        [4710, 4446],
        [4717, 4445],
        [4725, 4445],
        [4733, 4445],
        [4741, 4445],
        [4749, 4445],
        [4756, 4444],
        [4756, 4436],
        [4754, 4430],
        [4753, 4430],
    ],
    exit: [15042, 6710],
    exit_class: 45,
};

#[allow(dead_code)]
const ACT3_SIDE: SideDungeonWalk = SideDungeonWalk {
    waypoint_level: 0x4c,
    side_level: 0x54,
    spawn: [5103, 4733],
    entrance: [5075, 4751],
    entrance_class: 51,
    route: &[
        [5095, 4733],
        [5090, 4736],
        [5087, 4741],
        [5084, 4746],
        [5081, 4751],
        [5079, 4751],
    ],
    exit: [7599, 5046],
    exit_class: 52,
};
