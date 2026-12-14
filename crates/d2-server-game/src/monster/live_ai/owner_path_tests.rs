use super::*;
use crate::character::live_world::sp1_tests::owner_walk;
use crate::monster::ai_pet::pet_priority;

fn owner_game() -> Game {
    Game { clients: vec![client(0, (100, 100))], ..Game::default() }
}

fn owner_points(area: &mut Area) -> ([u16; 2], [u16; 2]) {
    with_view(area, 1, |v| {
        let owner = [ai_id(0) as i32];
        let mut read = |b| v.call(b, &owner) as u16;
        ([read(B::GetXSP1), read(B::GetYSP1)], [read(B::GetXSP3), read(B::GetYSP3)])
    })
}

fn pet_area(game: &Game) -> Area {
    let pet = SpawnSpec { guid: 32, x: 100, y: 116, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    Area::new(crate::monster::live_tests::fixture_rules(), game, &[player_spec(0)], &[pet])
}

#[test]
fn ordinary_owner_walk_publishes_both_points_and_turn_without_a_second_path() {
    let mut game = owner_game();
    let mut area = pet_area(&game);
    assert_eq!(owner_points(&mut area), ([0, 0], [0, 0]));
    let mut path = owner_walk(&mut area, &mut game, [100, 108]);
    assert_eq!(owner_points(&mut area), ([100, 108], [100, 108]));
    assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((100, 108)));
    assert_eq!(area.st.units[0].direction, path.direction);
    assert_ne!(path.direction, path.new_direction);
    with_view(&mut area, 1, |v| {
        let owner = [ai_id(0) as i32];
        assert_eq!(v.call(B::UpdateDirection, &owner), i32::from(path.new_direction));
        assert_eq!(v.call(B::GetTargetUnit, &owner), 0);
    });
    path.interpolate_direction();
    area.mirror_player_path(0, &path);
    assert_ne!(path.direction, 0);
    assert_eq!(area.st.units[0].direction, path.direction);
    assert!(area.st.units[0].path.dynamic.is_none());

    // Refreshing player stats must not erase the walker's targets.
    area.sync_players_in(&game);
    assert_eq!(owner_points(&mut area), ([100, 108], [100, 108]));
}

#[test]
fn owner_path_queries_preserve_an_active_unit_target() {
    use crate::path::{TargetRef, UnitKind};

    let mut game = owner_game();
    let mut area = pet_area(&game);
    let mut path = owner_walk(&mut area, &mut game, [100, 108]);
    // An area movement takes over the player while the ordinary walk is suspended.
    path.set_target(Some(TargetRef { kind: UnitKind::Monster, id: 1 }));
    area.st.units[0].path.dynamic = Some(Box::new(path));
    super::super::with_dynamic_path(&mut area.st, 0, |p, env| {
        assert!(p.calculate_path(env, false) > 0);
    });
    assert_eq!(owner_points(&mut area), ([100, 116], [100, 116]));
    with_view(&mut area, 1, |v| {
        assert_eq!(v.call(B::GetTargetUnit, &[ai_id(0) as i32]), ai_id(1) as i32);
    });
    assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((100, 108)));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn rogue_271_flanks_the_walking_owners_saved_destination() {
    let mut game = owner_game();
    let mut area = installed().area(Fixture::new(EXPANSION, &[(271, (92, 120))], &[(100, 100)]));
    let ai = &mut monster_ai(&mut area, 1).ai;
    ai.owner_ex_type = crate::monster::ai::UNIT_PLAYER;
    ai.owner_ex_guid = game.clients[0].guid;
    for x in 80..=120 {
        *area.st.map.cell_at_mut(x, 110).unwrap() |= 1;
    }
    let path = owner_walk(&mut area, &mut game, [100, 119]);
    assert_ne!(path.target, path.saved_target);
    think(&mut area, 1);
    assert_eq!(thinks(&area, 1), ["ThinkHireable"]);
    assert_eq!(calls_of(&area, B::GetDirectionToCoords), [vec![ai_id(0) as i32, 100, 119]]);
    // Positive Y rounds to octant 1, whose mirrored step is (-1, 1).
    let rogue = &area.st.units[1];
    assert_eq!(rogue.mode, mode::WALK);
    assert_eq!(rogue.path.dynamic.as_ref().unwrap().saved_target, [92, 127]);
}

#[test]
fn pet_priority_uses_both_detour_axes_before_the_distance_override() {
    for (goal, walking, radius, expected) in [
        ([100, 120], false, 24, None),
        ([120, 120], false, 24, Some([120, 128])),
        ([120, 120], true, 6, Some([120, 120])),
    ] {
        let mut game = owner_game();
        let mut area = pet_area(&game);
        // A corner clips the diagonal and lets the walker turn along the wall.
        // The pet starts on the far side, in the same grid as the owner.
        for y in 80..=113 {
            *area.st.map.cell_at_mut(110, y).unwrap() |= 1;
        }
        for x in 80..=110 {
            *area.st.map.cell_at_mut(x, 113).unwrap() |= 1;
        }
        let path = owner_walk(&mut area, &mut game, goal);
        assert_eq!(path.saved_target, goal);
        assert_ne!(path.target[1], goal[1]);
        if goal[0] == 100 {
            assert_eq!(path.target[0], goal[0]);
        } else {
            assert!(path.points > 1);
            assert_ne!(path.target[0], goal[0]);
        }
        assert_eq!(owner_points(&mut area), (path.target, goal));
        assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((u32::from(path.target[0]), u32::from(path.target[1]))));
        if !walking {
            area.player_set_idle(0);
        }
        let mut pet = monster_ai(&mut area, 1).clone();
        pet.id = ai_id(1);
        let moved = with_view(&mut area, 1, |v| pet_priority(v, &mut pet, None, ai_id(0), false, true, radius));
        assert_eq!(moved, i32::from(expected.is_some()));
        let unit = &area.st.units[1];
        assert_eq!((unit.mode == mode::WALK).then(|| unit.path.dynamic.as_ref().unwrap().saved_target), expected);
    }
}
