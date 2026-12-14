use super::super::{combat::summon::uflag, flag, with_dynamic_path};
use super::{Area, Game, ROOM, ROOM_SEED, SpawnSpec, client, mode, mode_observers, player_spec};
use crate::path::{CollisionMap, FLAG_FIXED, RoomGrid};
use d2_gs::monsters::{MonsterPacket, decode};

fn pursuit() -> (Game, Area) {
    let (game, mut area) = mode_observers();
    area.st.init_mark = area.st.units.len();
    area.clear_update_data();
    let target = area.st.units[0].path_target_ref();
    let monster = &mut area.st.units[2];
    monster.mode = mode::RUN;
    monster.target = Some(0);
    monster.path.dynamic.as_mut().unwrap().set_target(target);
    with_dynamic_path(&mut area.st, 2, |path, env| {
        path.set_path_type(13);
        path.set_distance(20);
        path.set_velocities(0x100);
        assert!(path.calculate_path(env, false) > 0);
        assert_eq!(path.prev_target, [94, 100]);
    });
    assert!(!area.monster_linked(2));
    (game, area)
}

fn step(area: &mut Area) -> i32 {
    area.with_ctx(|ctx| ctx.mon_process_unit_movement(2))
}

fn town_border() -> Area {
    let game = Game { clients: vec![client(0, (94, 100))], ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: ROOM_SEED, room: ROOM, class: None, creation_level: None };
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(80, 104, 40, 20, true));
    map.add_room(RoomGrid::new(80, 84, 40, 20, false));
    map.adjacent = vec![vec![0, 1], vec![1, 0]];
    Area::with_map(crate::monster::live_tests::fixture_rules(), vec![], &game, &[player_spec(0)], &[spawn], Default::default(), map)
}

#[test]
fn ai_relocation_across_rooms_stops_pursuit_but_keeps_path_settings() {
    use super::{AiHost, B, ai_id, with_view};

    let mut area = town_border();
    area.relocate_monsters(&mut Game::default());
    let target = area.st.units[0].path_target_ref();
    let path = area.st.units[1].path.dynamic.as_mut().unwrap();
    path.set_target(target);
    path.set_distance(20);
    path.set_velocities(0x180);
    area.with_ctx(|ctx| ctx.get_path_count(1, 13, 20));
    let path = area.st.units[1].path.dynamic.as_ref().unwrap();
    assert!(path.points > 0);
    let aim = path.target;

    let moved = with_view(&mut area, 1, |v| v.call(B::ServerUnitRelocateUnit, &[ai_id(1) as i32, 0, 100, 110, 0, 0]));
    assert_eq!(moved, 1);
    let monster = &area.st.units[1];
    let path = monster.path.dynamic.as_ref().unwrap();
    assert_eq!((monster.room, monster.pos), (Some(0), (100, 110)));
    assert_eq!((path.room, path.subtile()), (Some(0), [100, 110]));
    assert_eq!((path.points, path.point_index, path.velocity_xy), (0, 0, [0, 0]));
    assert_eq!((path.path_type, path.target, path.target_unit, path.velocity), (13, aim, target, 0x180));
}

#[test]
fn town_destination_checks_monster_class_and_revive_before_both_searches() {
    for (permission, revived) in [(None, false), (Some(flag::NPC), false), (Some(flag::IN_TOWN), false), (None, true)] {
        let mut area = town_border();
        if let Some(bit) = permission {
            area.st.rules.class.flags[bit >> 3] |= 1 << (bit & 7);
        }
        area.st.combat.summon.set_flag(1, uflag::ISREVIVE, revived);
        area.st.units[1].path.dynamic.as_mut().unwrap().set_sp1(100, 106);
        area.with_ctx(|ctx| ctx.get_path_count(1, 2, 20));
        let path = area.st.units[1].path.dynamic.as_ref().unwrap();
        if permission.is_some() || revived {
            assert!(path.points > 0);
            assert_eq!(path.saved_target, [100, 106]);
        } else {
            assert_eq!((path.path_type, path.points), (15, 0));
            assert_eq!(path.saved_target, [0, 0]);
        }
    }
}

#[test]
fn pursuit_stops_when_the_player_moves_into_adjacent_town() {
    let mut area = town_border();
    let target = area.st.units[0].path_target_ref();
    let path = area.st.units[1].path.dynamic.as_mut().unwrap();
    path.set_target(target);
    path.set_distance(20);
    area.with_ctx(|ctx| ctx.get_path_count(1, 13, 20));
    let path = area.st.units[1].path.dynamic.as_ref().unwrap();
    assert!(path.points > 0);
    assert_eq!(path.prev_target, [94, 100]);

    area.relocate_player_to_room(0, 94, 106, Some(0));
    assert_eq!(area.with_ctx(|ctx| ctx.mon_process_unit_movement(1)), 2);
    let path = area.st.units[1].path.dynamic.as_ref().unwrap();
    assert_eq!((path.path_type, path.points), (15, 0));
    assert_eq!(path.prev_target, [94, 100]);
    assert_eq!(path.subtile(), [100, 100]);
}

#[test]
fn pursuit_keeps_its_route_when_the_player_leaves_within_reach() {
    for departed in [false, true] {
        let (_, mut area) = pursuit();
        assert_eq!(step(&mut area), 1);
        area.relocate_player(0, 98, 100);
        let path = area.st.units[2].path.dynamic.as_mut().unwrap();
        path.set_step_num(4);
        let before = path.fixed;
        let destination = (path.target, path.saved_target);

        if departed {
            area.remove_player(0);
            assert_eq!(step(&mut area), 1);
            let monster = &area.st.units[2];
            let path = monster.path.dynamic.as_ref().unwrap();
            assert_eq!((monster.target, path.target_unit), (None, None));
            assert_eq!((path.target, path.saved_target), destination);
            assert!(path.fixed[0] < before[0]);
        } else {
            assert_eq!(step(&mut area), 2);
            assert_eq!(area.st.units[2].target, Some(0));
        }
    }
}

#[test]
fn pursuit_refreshes_once_at_six_even_without_a_subtile_change() {
    let (game, mut area) = pursuit();
    area.relocate_player(0, 94, 105);
    assert_eq!(step(&mut area), 1);
    assert!(!area.monster_linked(2));
    let before = area.st.units[2].path.dynamic.as_ref().unwrap();
    assert_eq!(before.prev_target, [94, 100]);
    let fixed = before.fixed;

    area.relocate_player(0, 94, 106);
    assert_eq!(step(&mut area), 1);
    let after = area.st.units[2].path.dynamic.as_ref().unwrap();
    assert_eq!(after.prev_target, [94, 106]);
    assert_ne!(after.fixed, fixed);
    assert_eq!(area.st.units[2].pos, (100, 100));
    assert!(area.monster_linked(2));

    // A reveal carries its own mode packet without consuming the room refresh.
    let reveal = area.init_unit_packets(&game, 0, 2);
    let refresh = area.monster_update(&game, 0, 2, Some(0));
    assert_eq!(refresh.len(), 1);
    assert_eq!(reveal.last(), refresh.first());
    let MonsterPacket::MoveToTarget { target, position, .. } = decode(&refresh[0]).unwrap().unwrap().0 else {
        panic!("expected targeted run")
    };
    assert_eq!((target.unit_type, target.id.0), (0, game.clients[0].guid));
    assert_eq!((position.x, position.y), (100, 100));
    // The other observer cannot see the target.
    let far = area.monster_update(&game, 1, 2, Some(1));
    assert!(matches!(decode(&far[0]).unwrap().unwrap().0, MonsterPacket::Move { .. }));

    area.clear_update_data();
    assert_eq!(step(&mut area), 1);
    assert!(!area.monster_linked(2));
}

#[test]
fn fixed_and_zero_distance_paths_skip_the_refresh() {
    let (_, mut fixed) = pursuit();
    fixed.st.units[2].path.dynamic.as_mut().unwrap().flags |= FLAG_FIXED;
    fixed.relocate_player(0, 94, 106);
    assert_eq!(step(&mut fixed), 1);
    assert_eq!(fixed.st.units[2].path.dynamic.as_ref().unwrap().prev_target, [94, 106]);
    assert!(!fixed.monster_linked(2));

    let (_, mut exhausted) = pursuit();
    exhausted.st.units[2].path.dynamic.as_mut().unwrap().set_distance(0);
    exhausted.relocate_player(0, 94, 106);
    assert_eq!(step(&mut exhausted), 2);
    assert!(!exhausted.monster_linked(2));
}

#[test]
fn failed_replacement_still_requests_a_refresh() {
    let (_, mut failed) = pursuit();
    // Beyond the search limit for both the directional path and its fallback.
    failed.relocate_player(0, 94, 201);
    assert_eq!(step(&mut failed), 2);
    assert_eq!(failed.st.units[2].path.dynamic.as_ref().unwrap().path_type, 15);
    assert!(failed.st.units[2].do_update);
}

#[test]
fn types_five_and_six_refresh_by_point_and_stop_without_replanning_at_the_end() {
    for path_type in [5, 6] {
        let (game, mut area) = pursuit();
        area.st.units[2].path.dynamic.as_mut().unwrap().set_path_type(path_type);
        area.relocate_player(0, 94, 106);
        assert_eq!(step(&mut area), 1);
        let packets = area.monster_update(&game, 0, 2, Some(0));
        assert!(matches!(decode(&packets[0]).unwrap().unwrap().0, MonsterPacket::Move { .. }));

        area.clear_update_data();
        let path = area.st.units[2].path.dynamic.as_mut().unwrap();
        path.point_index = path.points;
        area.relocate_player(0, 94, 112);
        assert_eq!(step(&mut area), 2);
        assert!(!area.monster_linked(2));
    }
}
