use super::*;
use crate::path::CollisionMap;
use skill_druid::DruidEvent;

const AT: (i32, i32) = (110, 108);

fn field() -> Area {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let mut area = Area::new(monster_rules(1, [8; 3]), &game, &[archer_spec()], &[]);
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.sorc.cursor.insert(0, AT);
    area
}

fn launch(area: &mut Area, missile: i32, skill: i32, at: (i32, i32), frames: i32) -> u32 {
    let args = MissileArgs { frames: Some(frames), ..skill_sor::missile_args(missile, skill, 1, Some(at), at) };
    area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap()
}

fn check_footprint(area: &Area, room: RoomId, present: bool) {
    for y in AT.1 - 2..=AT.1 + 2 {
        for x in AT.0 - 2..=AT.0 + 2 {
            let inside = (x - AT.0).abs() <= 1 && (y - AT.1).abs() <= 1;
            let mask = area.st.map.cell(Some(room), x, y).unwrap();
            assert_eq!(mask & COLLIDE_MISSILE != 0, present && inside, "room {room}, ({x}, {y})");
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn volcano_checks_the_casters_room_and_corners_before_drawing() {
    let mut area = field();
    let mut other = CollisionMap::default();
    other.add_room(RoomGrid::new(90, 90, 40, 40, false));
    let room = area.st.map.append_act(1, other);
    area.warp_player_to_act(0, 100, 100, room as u32);
    let mut seed = area.st.units[0].seed.clone();
    for (dx, dy, flag) in [(-1, 1, 4), (1, 0, 1)] {
        area.st.map.add_width(Some(room), AT.0 + dx, AT.1 + dy, 1, flag);
        assert!(!area.with_ctx(|ctx| ctx.druid_do(0, 244, 1)));
        assert_eq!(area.st.units[0].seed.words(), seed.words());
        assert!(!area.st.combat.do_done.contains(&0));
        assert!(area.st.combat.flights.is_empty());
        assert!(!area.st.combat.druid.log.iter().any(|e| matches!(e, DruidEvent::UnitMessage { .. })));
        area.st.map.remove_width(Some(room), AT.0 + dx, AT.1 + dy, 1, flag);
    }

    // A blocked center in the other act and a wall just outside the square are harmless.
    area.st.map.add_width(Some(0), AT.0, AT.1, 1, 5);
    area.st.map.add_width(Some(room), AT.0 + 2, AT.1, 1, 4);
    assert!(area.with_ctx(|ctx| ctx.druid_do(0, 244, 1)));
    let flight = area.st.combat.flights.values().next().unwrap();
    assert_eq!((flight.missile, flight.room, flight.target_xy.0), (479, Some(room), seed.draw_below(256) as i32));
    check_footprint(&area, room, true);
    check_footprint(&area, 0, false);
    area.warp_player_to_act(0, 100, 100, 0);
    area.free_room_missiles(room, 1);
    check_footprint(&area, room, false);
    assert_eq!(area.st.map.cell(Some(0), AT.0, AT.1).unwrap() & 5, 5);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fire_wall_and_blizzard_check_only_the_target_cell_for_cast_blockers() {
    for (skill, missile) in [(51, 68), (59, 158)] {
        let mut area = field();
        area.st.map.add_width(Some(0), AT.0, AT.1, 1, 4);
        area.with_ctx(|ctx| ctx.sorc_do(0, skill, 1));
        assert!(area.st.combat.flights.is_empty());
        area.st.map.remove_width(Some(0), AT.0, AT.1, 1, 4);
        area.st.map.add_width(Some(0), AT.0 - 1, AT.1, 1, 4);
        area.st.map.add_width(Some(0), AT.0, AT.1, 1, COLLIDE_MISSILE);
        area.with_ctx(|ctx| ctx.sorc_do(0, skill, 1));
        assert!(area.st.combat.flights.values().any(|f| f.missile == missile));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_footprints_clear_on_expiry_wall_and_room_retirement() {
    for (missile, skill) in [(462, 234), (479, 244)] {
        for why in [Retire::Expired, Retire::Wall, Retire::RoomRetired] {
            let mut area = field();
            let frames = if why == Retire::Expired { 1 } else { 2 };
            let guid = launch(&mut area, missile, skill, AT, frames);
            check_footprint(&area, 0, true);
            area.st.frame = 1;
            if why == Retire::RoomRetired {
                area.free_room_missiles(0, 1);
            } else {
                if why == Retire::Wall {
                    area.st.map.add_width(Some(0), AT.0 + 1, AT.1 - 1, 1, 4);
                }
                area.with_ctx(|ctx| ctx.missile_step(guid));
            }
            assert!(!area.st.combat.flights.contains_key(&guid));
            assert!(area.st.combat.events.contains(&MissileEvent::Retire { frame: 1, guid, cell: AT, why }));
            check_footprint(&area, 0, false);
            if why == Retire::Wall {
                assert_eq!(area.st.map.cell_at(AT.0 + 1, AT.1 - 1).unwrap() & 4, 4);
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fissure_rejects_a_candidate_inside_a_fresh_crack() {
    let mut area = field();
    // Equal X and elapsed frames give equal offsets. Shift only Y so the second
    // candidate touches the first crack's edge before that crack has had a turn.
    for (dy, expected) in [(0, 1), (1, 1), (2, 2)] {
        let guid = launch(&mut area, 461, 234, (AT.0, AT.1 + dy), 2);
        area.with_ctx(|ctx| ctx.missile_step(guid));
        assert_eq!(area.st.combat.flights.values().filter(|f| f.missile == 462).count(), expected, "dy {dy}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blizzard_and_fissure_controllers_tick_on_a_newly_blocked_center() {
    for (missile, skill) in [(106, 0), (158, 59), (461, 234)] {
        let mut area = field();
        let guid = launch(&mut area, missile, skill, AT, 2);
        check_footprint(&area, 0, false);
        area.st.map.add_width(Some(0), AT.0, AT.1, 1, 5);
        area.st.frame = 1;
        area.with_ctx(|ctx| ctx.missile_step(guid));
        assert_eq!(area.st.combat.flights[&guid].remaining, 1);
        area.st.frame = 2;
        area.with_ctx(|ctx| ctx.missile_step(guid));
        assert!(area.st.combat.events.contains(&MissileEvent::Retire { frame: 2, guid, cell: AT, why: Retire::Expired }));
        assert_eq!(area.st.map.cell_at(AT.0, AT.1).unwrap() & 5, 5);
    }
}
