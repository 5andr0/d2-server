use super::*;

fn field() -> Area {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let monster = SpawnSpec { guid: ZOMBIE_GUID, x: 110, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[monster]);
    let mut rules = CombatRules::default();
    rules.missiles = vec![MissileRow::default(), MissileRow { vel: 16, range: 20, size: 1, ..Default::default() }];
    area.st.combat.rules = Some(rules);
    area
}

fn launch(area: &mut Area, aim: (i32, i32)) -> u32 {
    let args = skill_sor::missile_args(1, 0, 1, None, aim);
    area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap()
}

#[test]
fn direct_flight_accelerates_before_moving_and_stops_accelerating_above_the_cap() {
    let mut area = field();
    let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[1];
    row.max_vel = 13;
    row.accel = 256;
    let guid = launch(&mut area, (120, 100));
    let (mut x, y) = center((100, 100));
    for step in 1..=10 {
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let flight = &area.st.combat.flights[&guid];
        let speed = if step < 5 { 12 << 8 } else { 13 << 8 };
        x += (speed * 16) as u32;
        assert_eq!((flight.velocity, flight.fixed), (speed, (x, y)), "step {step}");
        assert_eq!(flight.acceleration, if step < 10 { 256 } else { 0 });
    }
}

#[test]
fn signed_deceleration_can_end_a_direct_flight_before_expiry() {
    let mut area = field();
    let mut bytes = [0; ctables::MISSILES_STRIDE];
    bytes[0x96..0x98].copy_from_slice(&20i16.to_le_bytes());
    bytes[0x9A] = 16;
    bytes[0x9C] = 160;
    bytes[0x9E..0xA0].copy_from_slice(&(-1600i16).to_le_bytes());
    let row = MissileRow::parse(&bytes);
    assert_eq!((row.max_vel, row.accel), (160, -1600));
    area.st.combat.rules.as_mut().unwrap().missiles[1] = row;
    let guid = launch(&mut area, (120, 100));
    for step in 1..=9 {
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let speed = if step < 5 { 3072 } else { 1472 };
        assert_eq!(area.st.combat.flights[&guid].velocity, speed);
    }
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert!(!area.st.combat.flights.contains_key(&guid));
    assert!(matches!(area.st.combat.events.last(), Some(MissileEvent::Retire {
        cell: (105, 100), why: Retire::Expired, ..
    })));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn queen_poison_cloud_accelerates_across_waypoints() {
    let mut area = field();
    area.st.combat.rules = Some(shared().rules.clone());
    let args = skill_sor::missile_args(321, 0, 1, None, (100, 99));
    let guid = area.with_ctx(|ctx| {
        ctx.creating_missile_with(0, &args, |ctx, guid| ctx.init_charged_bolt_path(guid, 0))
    }).unwrap();
    let start = center((100, 100));
    // The first step consumes the origin. The next three move diagonally at launch speed.
    for step in 1..=4u32 {
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let flight = &area.st.combat.flights[&guid];
        let offset = (step - 1) * 17376;
        assert_eq!((flight.velocity, flight.fixed), (1536, (start.0 + offset, start.1 - offset)));
    }
    area.with_ctx(|ctx| ctx.missile_step(guid));
    let flight = &area.st.combat.flights[&guid];
    // The two signed products round down independently.
    assert_eq!(flight.velocity, 1537);
    assert_eq!(flight.fixed, (start.0 + 3 * 17376 + 17387, start.1 - 3 * 17376 - 17388));
    for _ in 6..=9 {
        area.with_ctx(|ctx| ctx.missile_step(guid));
    }
    let corner = center((102, 98));
    assert_eq!(area.st.combat.flights[&guid].fixed, corner);
    area.with_ctx(|ctx| ctx.missile_step(guid));
    let flight = &area.st.combat.flights[&guid];
    assert_eq!((flight.velocity, flight.fixed), (1538, (corner.0 - 17399, corner.1 - 17399)));
}

#[test]
fn moving_footprints_clear_shared_cells_and_stop_at_barriers() {
    for collision in [false, true] {
        let mut area = field();
        let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[1];
        row.collision = collision;
        row.collide_type = 3;
        row.vel = 48;
        let guid = launch(&mut area, (105, 100));
        let marked = |area: &Area, x| area.st.map.cell_at(x, 100).unwrap() & COLLIDE_MISSILE != 0;
        assert_eq!(marked(&area, 100), collision);

        // A fast missile crosses another marker before reaching its own endpoint.
        area.st.map.add_width(Some(0), 101, 100, 1, COLLIDE_MISSILE);
        area.with_ctx(|ctx| ctx.missile_step(guid));
        assert_eq!(cell(area.st.combat.flights[&guid].fixed), (102, 100));
        assert!(!marked(&area, 100));
        assert_eq!(marked(&area, 101), !collision);
        assert_eq!(marked(&area, 102), collision);

        area.st.map.add_width(Some(0), 104, 100, 1, 4 | COLLIDE_MISSILE);
        area.with_ctx(|ctx| ctx.missile_step(guid));
        assert!(!area.st.combat.flights.contains_key(&guid));
        assert!(!marked(&area, 102));
        assert!(!marked(&area, 103));
        assert!(marked(&area, 104));
    }
}

#[test]
fn unreachable_room_clears_the_last_mark_of_a_partial_step() {
    let mut area = field();
    split_rooms(&mut area, 102);
    area.st.map.adjacent = vec![vec![0], vec![1]];
    let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[1];
    row.collision = true;
    row.vel = 48;
    let guid = launch(&mut area, (105, 100));
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert!(matches!(area.st.combat.events.last(), Some(MissileEvent::Retire { why: Retire::RoomBoundary, .. })));
    for x in 100..=102 {
        assert_eq!(area.st.map.cell_at(x, 100).unwrap() & COLLIDE_MISSILE, 0);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn queen_poison_cloud_marks_the_monster_footprint_along_its_random_path() {
    let mut area = field();
    area.st.combat.rules = Some(shared().rules.clone());
    let args = skill_sor::missile_args(321, 0, 1, None, (101, 100));
    let guid = area.with_ctx(|ctx| {
        ctx.creating_missile_with(0, &args, |ctx, guid| ctx.init_charged_bolt_path(guid, 0))
    }).unwrap();
    let flight = &area.st.combat.flights[&guid];
    let (x, y) = flight.path.as_ref().unwrap().0[1];
    // The first waypoint touches the edge of a large unit one cell farther east.
    let overlaps = |area: &Area| {
        area.st.map.block_player_type(Some(0), x + 1, y, crate::path::PATTERN_BIG_UNIT, COLLIDE_MISSILE)
    };
    assert!(!overlaps(&area));
    assert_ne!(area.st.map.cell_at(100, 100).unwrap() & COLLIDE_MISSILE, 0);
    for _ in 0..10 {
        area.with_ctx(|ctx| ctx.missile_step(guid));
        if cell(area.st.combat.flights[&guid].fixed) == (x, y) {
            break;
        }
    }
    assert_eq!(cell(area.st.combat.flights[&guid].fixed), (x, y));
    assert_eq!(area.st.map.cell_at(100, 100).unwrap() & COLLIDE_MISSILE, 0);
    assert!(overlaps(&area));
    area.free_room_missiles(0, 10);
    assert!(!overlaps(&area));
}

#[test]
fn launch_checks_only_valid_moving_targets_against_the_start_room() {
    let mut area = field();
    split_rooms(&mut area, 102);
    for (aim, check) in [((101, 100), false), ((102, 100), true), ((199, 100), true)] {
        let guid = launch(&mut area, aim);
        assert_eq!(area.st.combat.flights[&guid].check_room, check, "{aim:?}");
    }
    let mut args = skill_sor::missile_args(1, 0, 1, Some((101, 100)), (101, 100));
    let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
    let flight = &area.st.combat.flights[&guid];
    assert_eq!(flight.sp1, (102, 101));
    assert!(flight.check_room);

    args.origin = Some((99, 99));
    for aim in [(0, 99), (99, 0)] {
        args.aim = aim;
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
        assert!(!area.st.combat.flights[&guid].check_room);
    }
    args.aim = (199, 99);
    assert!(area.with_ctx(|ctx| ctx.creating_missile(0, &args)).is_none());
    args.aim = (102, 99);
    args.velocity = Some(0);
    let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
    assert!(!area.st.combat.flights[&guid].check_room);
}

#[test]
fn launch_uses_unsigned_sp1_and_the_room_at_the_missile_origin() {
    let mut area = field();
    area.st.map.add_room(RoomGrid::new(32760, 90, 10, 20, false));
    area.st.map.adjacent = vec![vec![0, 1], vec![1, 0]];
    for (x, check) in [(32769, false), (32770, true)] {
        let args = skill_sor::missile_args(1, 0, 1, Some((32767, 100)), (x, 100));
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
        let flight = &area.st.combat.flights[&guid];
        assert_eq!(flight.room, Some(1));
        assert_eq!(flight.check_room, check);
    }
}

#[test]
fn guided_recalculation_arms_once_and_invalid_targets_leave_the_bit_alone() {
    let mut area = field();
    split_rooms(&mut area, 102);
    let guid = launch(&mut area, (101, 100));
    for point in [(200, 100), (100, 200), (0, 100)] {
        assert!(area.with_ctx(|ctx| ctx.missile_path_toward(guid, point)).is_none());
        assert!(!area.st.combat.flights[&guid].check_room);
    }
    area.with_ctx(|ctx| ctx.guided_steer(guid, 1, 8));
    assert_eq!(area.st.combat.flights[&guid].sp1, (110, 100));
    assert!(area.st.combat.flights[&guid].check_room);
    area.with_ctx(|ctx| ctx.missile_path_toward(guid, (101, 100))).unwrap();
    assert!(area.st.combat.flights[&guid].check_room);
    assert!(area.with_ctx(|ctx| ctx.missile_path_toward(guid, (200, 100))).is_none());
    assert!(area.st.combat.flights[&guid].check_room);
}

fn monster_flight(func: i32, aim: (i32, i32)) -> (Area, u32) {
    let mut area = field();
    let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[1];
    row.srv_do_func = func;
    if func == 11 {
        row.param = [2, 20, 3, 0, 0];
    }
    let args = skill_sor::missile_args(1, 0, 1, None, aim);
    let guid = area.with_ctx(|ctx| ctx.creating_missile(1, &args)).unwrap();
    (area, guid)
}

#[test]
fn guided_flight_drops_departed_players_but_keeps_its_course_and_flags() {
    for (mode, leave, remaining) in [
        (pmode::NEUTRAL, false, 20),
        (pmode::DEAD, false, 20),
        (pmode::NEUTRAL, true, 20),
        (pmode::NEUTRAL, true, 19),
    ] {
        let aim = (110, 110);
        let (mut area, guid) = monster_flight(7, aim);
        let f = area.st.combat.flights.get_mut(&guid).unwrap();
        f.target = Some(0);
        f.target_xy = (1, 10 << 16);
        f.remaining = remaining;
        let (start, direction) = (f.fixed, f.direction);
        area.st.units[0].mode = mode;
        if leave {
            area.remove_player(0);
        }
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let f = &area.st.combat.flights[&guid];
        assert_eq!((f.target, f.target_xy), ((!leave).then_some(0), (1, 10 << 16)));
        assert_eq!(f.remaining, remaining - 1);
        assert_ne!(f.fixed, start);
        if leave || mode == pmode::DEAD {
            assert_eq!((f.sp1, f.direction), (aim, direction));
        } else {
            assert_eq!(f.sp1, (100, 100));
            assert_ne!(f.direction, direction);
        }
    }
}

#[test]
fn spider_rechecks_the_owner_path_before_turning_toward_a_player() {
    for leave in [false, true] {
        let aim = (110, 110);
        let (mut area, guid) = monster_flight(11, aim);
        let target = area.st.units[0].path_target_ref();
        let owner = &mut area.st.units[1];
        owner.target = Some(0);
        owner.path.dynamic.as_mut().unwrap().set_target(target);
        if leave {
            area.remove_player(0);
        } else {
            area.st.units[0].mode = pmode::DEAD;
        }
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let owner = &area.st.units[1];
        assert_eq!(owner.target, (!leave).then_some(0));
        assert_eq!(owner.path.dynamic.as_ref().unwrap().target_unit, if leave { None } else { target });
        let f = &area.st.combat.flights[&guid];
        assert_eq!((f.remaining, f.sp1), (19, if leave { aim } else { (107, 100) }));
    }
}

#[test]
fn frozen_orb_nova_turns_from_its_fractional_position() {
    let mut area = field();
    let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[1];
    row.srv_do_func = 16;
    row.vel = 24;
    row.param = [6, 2, 0, 0, 0];
    let guid = launch(&mut area, (127, 111));
    area.st.combat.flights.get_mut(&guid).unwrap().target_xy = (27, 11);

    // Two steps toward (108, 119) leave the missile off centre in (101, 102).
    for _ in 0..2 {
        area.with_ctx(|ctx| ctx.missile_step(guid));
    }
    let flight = &area.st.combat.flights[&guid];
    let start = center((100, 100));
    assert_eq!(flight.fixed, (start.0 + 2 * 28386, start.1 + 2 * 68040));
    area.with_ctx(|ctx| ctx.missile_step(guid));
    let flight = &area.st.combat.flights[&guid];
    assert_eq!((flight.target_xy, flight.sp1), ((-5, 13), (96, 115)));
    assert_eq!(flight.direction, (-1421, 3841));

    // After the final turn, the half-step enters the side cell before the diagonal.
    for _ in 3..12 {
        area.with_ctx(|ctx| ctx.missile_step(guid));
    }
    assert_eq!(area.st.combat.flights[&guid].saved, [(92, 107), (92, 108)]);
}

#[test]
fn spider_nova_and_chaos_ice_arm_on_their_new_direct_targets() {
    let mut area = field();
    split_rooms(&mut area, 102);
    for (func, target_xy) in [(11, (0, 0)), (16, (6, 0)), (35, (0, 4))] {
        let guid = launch(&mut area, (101, 100));
        let flight = area.st.combat.flights.get_mut(&guid).unwrap();
        flight.target_xy = target_xy;
        if func == 11 {
            flight.target = Some(1);
        }
        let row = MissileRow { srv_do_func: func, param: [1, 20, 3, 0, 0], size: 1, ..Default::default() };
        area.with_ctx(|ctx| ctx.missile_do_before(guid, &row));
        let flight = &area.st.combat.flights[&guid];
        assert!(flight.sp1.0 >= 102 && flight.check_room, "function {func}");
        assert_eq!(flight.target, None);
    }
}

#[test]
fn random_and_circular_waypoints_inherit_the_direct_path_bit() {
    let mut area = field();
    split_rooms(&mut area, 102);
    let hammer = SkillRow { srvdofunc: 73, srvmissile: [0, 1, 0, 0], ..Default::default() };
    area.st.combat.rules.as_mut().unwrap().skills = vec![SkillRow::default(), hammer].into();
    for (aim, check) in [((101, 100), false), ((102, 100), true)] {
        let guid = launch(&mut area, aim);
        area.with_ctx(|ctx| ctx.set_random_path(guid, 7, 20, aim));
        let flight = &area.st.combat.flights[&guid];
        assert!(flight.path.as_ref().unwrap().0.iter().any(|&(x, _)| x >= 102));
        assert_eq!(flight.check_room, check);

        area.st.combat.sorc.cursor.insert(0, aim);
        area.with_ctx(|ctx| ctx.pal_do(0, 1, 1));
        let flight = &area.st.combat.flights[&area.st.combat.missile_counter];
        let points = &flight.path.as_ref().unwrap().0;
        assert_eq!(points.len(), 77);
        assert!(points.iter().any(|&(x, _)| x >= 102));
        assert_eq!(flight.check_room, check);
    }
}

#[test]
fn owner_relocation_compares_room_identity_before_resolving_the_cell() {
    let mut area = field();
    area.st.units[0].room = Some(1);
    let guid = launch(&mut area, (101, 100));
    // Both logical rooms still share the standalone grid.
    area.with_ctx(|ctx| ctx.update_path_to_owner(guid));
    assert!(!area.st.combat.flights[&guid].check_room);

    // The supplied room now differs, even though the old room still contains the cell.
    area.st.map.add_room(RoomGrid::new(90, 90, 20, 20, false));
    area.st.map.room_acts = vec![0, 1];
    area.with_ctx(|ctx| ctx.update_path_to_owner(guid));
    let flight = &area.st.combat.flights[&guid];
    assert!(flight.check_room);
    assert_eq!(flight.room, Some(0));
    area.st.units[0].room = Some(0);
    area.with_ctx(|ctx| ctx.update_path_to_owner(guid));
    assert!(area.st.combat.flights[&guid].check_room);
}
