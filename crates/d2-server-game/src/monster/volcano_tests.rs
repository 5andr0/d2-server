//! Step the controller and debris independently so the draws for each launch are visible.

use super::*;
use crate::path::CollisionMap;

const ORIGIN: (i32, i32) = (110, 100);
const AIM: (i32, i32) = (112, 111);
const IMPACT: (i32, i32) = (112, 112);

fn launch(owner: UnitId) -> (Area, u32) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let zombie = SpawnSpec { guid: ZOMBIE_GUID, x: 98, y: 106, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(90, 90, 15, 40, false));
    map.add_room(RoomGrid::new(105, 90, 30, 22, false));
    map.add_room(RoomGrid::new(105, 112, 30, 18, false));
    map.add_room(RoomGrid::new(190, 90, 20, 20, false));
    map.adjacent = vec![vec![0, 1, 2], vec![1, 0, 2], vec![2, 0, 1], vec![]];
    let mut area = Area::with_map(monster_rules(1, [8; 3]), vec![], &game, &[archer_spec()], &[zombie], Default::default(), map);
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.game_seed.set(Seed::from_initial(7));
    let args = skill_sor::missile_args(479, 244, 1, Some(ORIGIN), ORIGIN);
    let guid = area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
    area.st.combat.set_missile_target_x(guid, 30);
    (area, guid)
}

fn step(area: &mut Area, guid: u32, count: usize) {
    for _ in 0..count {
        area.with_ctx(|ctx| ctx.missile_step(guid));
    }
}

fn check_scatter(area: &Area, guid: u32, words: (u32, u32)) {
    let controller = &area.st.combat.flights[&guid];
    assert_eq!(controller.seed.words(), words);
    assert_eq!(controller.target_xy, (words.0 as i32, 0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn scatter_window_seed_and_distance_from_controller() {
    let (mut area, guid) = launch(0);
    let mut game_seed = area.st.combat.game_seed.read();
    let initial = area.st.combat.flights[&guid].seed.clone();
    area.map_mut().add_width(Some(1), AIM.0, AIM.1, 1, 4);
    step(&mut area, guid, 4); // elapsed 0 through 3, including the excluded lower bound
    let controller = &area.st.combat.flights[&guid];
    assert_eq!((controller.remaining, controller.target_xy.0), (146, 30));
    assert_eq!(controller.seed, initial);
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!(area.st.combat.game_seed.read(), game_seed);

    // At 4 the radius-12 draws give (+2, +11). Distance 12 at 14 * 256 * 75%
    // gives 18 frames, even though the row range is 16 and the aim is blocked.
    step(&mut area, guid, 1);
    check_scatter(&area, guid, (3_467_060_348, 918_577_399));
    let debris = &area.st.combat.flights[&(guid + 1)];
    assert_eq!((debris.missile, debris.owner, debris.skill, debris.level), (481, 0, 244, 1));
    assert_eq!((cell(debris.fixed), debris.room, debris.sp1), (ORIGIN, Some(1), AIM));
    assert_eq!((debris.velocity, debris.remaining, debris.total, debris.activation), (2688, 18, 16, 16));
    assert_eq!(debris.seed, game_seed.fork());

    // Advance to 126 without launching the intervening volleys. Reinitializing
    // from the previous low word and 666 gives (-10, +1), or 15 frames.
    area.st.combat.flights.get_mut(&guid).unwrap().remaining = 150 - 126;
    step(&mut area, guid, 1);
    check_scatter(&area, guid, (3_826_880_988, 1_084_986_426));
    let second = &area.st.combat.flights[&(guid + 2)];
    assert_eq!((second.sp1, second.remaining), ((100, 101), 15));
    assert_eq!(second.seed, game_seed.fork());
    step(&mut area, guid, 2); // 127 and the excluded upper bound 128
    check_scatter(&area, guid, (3_826_880_988, 1_084_986_426));
    assert_eq!(area.st.combat.missile_counter, guid + 2);
    assert_eq!(area.st.combat.game_seed.read(), game_seed);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn travel_spends_scatter_draws_and_departure_stops_them() {
    let (mut area, guid) = launch(0);
    let mut game_seed = area.st.combat.game_seed.read();
    area.relocate_player_to_room(0, 200, 100, Some(3));
    step(&mut area, guid, 5);
    check_scatter(&area, guid, (3_467_060_348, 918_577_399));
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!(area.st.combat.game_seed.read(), game_seed);

    area.relocate_player_to_room(0, 100, 100, Some(0));
    step(&mut area, guid, 2);
    assert_eq!(area.st.combat.flights[&(guid + 1)].sp1, (100, 101));
    game_seed.draw();
    area.remove_player(0);
    step(&mut area, guid, 2);
    check_scatter(&area, guid, (3_826_880_988, 1_084_986_426));
    assert_eq!(area.st.combat.flights[&guid].remaining, 141);
    assert_eq!(area.st.combat.missile_counter, guid + 1);
    assert_eq!(area.st.combat.game_seed.read(), game_seed);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fire_uses_impact_cell_and_keeps_registered_dead_owners() {
    for owner in [0, 1] {
        let (mut area, guid) = launch(owner);
        area.st.units[1].mode = mode::DEAD;
        step(&mut area, guid, 5);
        let mut game_seed = area.st.combat.game_seed.read();
        step(&mut area, guid + 1, 18);
        assert!(!area.st.combat.flights.contains_key(&(guid + 1)));
        let fire = &area.st.combat.flights[&(guid + 2)];
        assert_eq!((fire.missile, fire.owner, fire.skill, fire.level), (483, owner, 244, 1));
        assert_eq!((cell(fire.fixed), fire.room, fire.sp1), (IMPACT, Some(2), IMPACT));
        assert_eq!((fire.velocity, fire.remaining), (0, 18));
        assert_eq!(fire.seed, game_seed.fork());
        assert_eq!(area.st.combat.game_seed.read(), game_seed);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn debris_expires_without_fire_after_departure_or_loss_of_impact_room() {
    for departed in [true, false] {
        let (mut area, guid) = launch(0);
        step(&mut area, guid, 5);
        let game_seed = area.st.combat.game_seed.read();
        if departed {
            area.remove_player(0);
        } else {
            // After travel the controller and aim are still reachable from the new
            // room, but the debris crosses into room 2 on its last step.
            area.map_mut().adjacent[3] = vec![3, 1];
            area.relocate_player_to_room(0, 200, 100, Some(3));
        }
        let debris = guid + 1;
        step(&mut area, debris, 17);
        let flight = &area.st.combat.flights[&debris];
        assert_eq!((flight.remaining, cell(flight.fixed)), (1, AIM));
        step(&mut area, debris, 1);
        assert!(!area.st.combat.flights.contains_key(&debris));
        assert_eq!(area.st.combat.events.last(), Some(&MissileEvent::Retire {
            frame: 0, guid: debris, cell: IMPACT, why: Retire::Expired,
        }));
        assert_eq!(area.st.combat.missile_counter, debris);
        assert_eq!(area.st.combat.game_seed.read(), game_seed);
    }
}
