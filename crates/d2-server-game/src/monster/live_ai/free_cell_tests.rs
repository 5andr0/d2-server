use super::*;
use crate::monster::ai::{AiParam, run_think};
use crate::monster::ai_move::validate_skill_at_position;
use crate::monster::live::{EVENT_AI_THINK, combat};
use crate::path::RoomGrid;
use crate::unit_timers::TimerFamily::Monster;

fn search_area() -> Area {
    let spawn = SpawnSpec { guid: 32, x: 90, y: 90, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    Area::new(crate::monster::live_tests::fixture_rules(), &Game::default(), &[], &[spawn])
}

#[test]
fn increment_samples_the_cross_and_skips_unsampled_cells() {
    let mut area = search_area();
    // The eastern arm hits a door. Unit steps favor the west cell, but the
    // three-step search skips it and breaks the vertical tie toward lower Y.
    *area.st.map.cell_at_mut(101, 100).unwrap() = 0x800;
    let before = area.st.map.clone();
    with_view(&mut area, 0, |v| {
        let room = ROOM as i32;
        assert_eq!(v.free_coordinates_increment(room, 100, 100, 1, 0x805, 3), Some((0, 100, 100)));
        assert_eq!(v.free_coordinates_increment(room, 100, 100, 2, 0x805, 3), Some((0, 100, 99)));
        assert_eq!(v.free_coordinates_increment(room, 100, 100, 2, 0x805, 1), Some((0, 99, 100)));
        assert_eq!(v.free_coordinates(room, 100, 100, 2, 0x3C01, 0), Some((0, 99, 100)));
    });
    assert_eq!(area.st.map, before);
}

#[test]
fn only_the_permissive_search_returns_a_blocked_origin_on_exhaustion() {
    let mut area = search_area();
    area.st.map.rooms[0].cells.fill(4);
    with_view(&mut area, 0, |v| {
        assert_eq!(v.free_coordinates_increment(0, 100, 100, 2, 0x805, 3), None);
        assert_eq!(v.free_coordinates(0, 100, 100, 2, 0xFFFF, 0), None);
        assert_eq!(v.free_coordinates(0, 100, 100, 2, 0xFFFF, 1), Some((0, 100, 100)));
        assert_eq!(v.free_coordinates(0, 100, 100, 2, 0x100, 0), Some((0, 100, 100)));
    });
}

#[test]
fn an_open_area_without_grids_still_requires_a_room_and_a_positive_step() {
    let mut area = search_area();
    area.st.map.rooms.clear();
    with_view(&mut area, 0, |v| {
        assert_eq!(v.free_coordinates(1, 100, 100, 2, 0xFFFF, 1), Some((1, 100, 100)));
        assert_eq!(v.free_coordinates_increment(1, 100, 100, 2, 0x805, 3), Some((1, 100, 100)));
        assert_eq!(v.free_coordinates(-1, 100, 100, 2, 0xFFFF, 1), None);
        assert_eq!(v.free_coordinates_increment(-1, 100, 100, 2, 0x805, 3), None);
        assert_eq!(v.free_coordinates_increment(1, 100, 100, 2, 0x805, 0), None);
    });
}

#[test]
fn searches_follow_adjacent_rooms_and_require_a_starting_room() {
    let mut area = search_area();
    area.st.map.rooms = vec![RoomGrid::new(80, 80, 20, 40, false), RoomGrid::new(100, 80, 20, 40, false)];
    area.st.map.adjacent = vec![vec![0, 1], vec![1, 0]];
    area.st.map.rooms[0].cells.fill(1);
    with_view(&mut area, 0, |v| {
        assert_eq!(v.free_coordinates_increment(0, 100, 100, 2, 0x805, 3), Some((1, 101, 99)));
        assert_eq!(v.free_coordinates(0, 100, 100, 2, 0xFFFF, 1), Some((1, 101, 100)));
        for missing in [-1, 2] {
            assert_eq!(v.free_coordinates_increment(missing, 110, 100, 2, 0x805, 3), None);
            assert_eq!(v.free_coordinates(missing, 110, 100, 2, 0xFFFF, 1), None);
        }
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn spotter_casts_at_radius_four_or_retries_in_fifteen_frames() {
    let data = installed();
    let class = data.with_ai(AI_CATAPULT_SPOTTER)[0];
    for clear in [false, true] {
        let mut area = data.area(Fixture::new(EXPANSION, &[(class, (90, 90))], &[(110, 110)]));
        area.st.frame = 100;
        let mut m = monster_ai(&mut area, 1).clone();
        m.id = ai_id(1);
        m.ai.arg2 = 1;
        // Zero rolls choose the first skill and both low ends of the scatter range.
        m.seed = Seed::from_words(0, 0);
        assert_eq!(m.stats.aip(3, 0), 10);
        area.st.map.rooms[0].cells.fill(1);
        area.st.map.remove_width(Some(0), 100, 98, 2, 1);
        if clear {
            area.st.map.remove_width(Some(0), 100, 96, 2, 1);
        }
        let p = AiParam { target: Some(ai_id(0)), ..Default::default() };
        area.st.ai.calls.clear();
        with_view(&mut area, 1, |v| assert!(run_think(v, &mut m, &p, "ThinkCatapultSpotter")));
        if clear {
            assert_eq!(m.ai.arg2, 100);
            assert_eq!(area.st.units[1].path.dynamic.as_ref().unwrap().target, [100, 96]);
        } else {
            assert_eq!(m.ai.arg2, 1);
            assert!(calls_of(&area, B::GetSkillByIdAndOwner).is_empty());
            assert_eq!(area.timers.pending_frame(Monster, &1, EVENT_AI_THINK), 115);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn leap_validates_the_original_mirrored_point_even_when_a_neighbor_is_free() {
    let mut area = installed().area(Fixture::new(CLASSIC, &[(78, (100, 100))], &[(104, 100)]));
    area.st.combat.rules = Some(combat::tests::installed_combat_rules());
    let mut m = monster_ai(&mut area, 1).clone();
    m.id = ai_id(1);
    let leap = i32::from(m.stats.skills[0]);
    let valid = |area: &mut Area| with_view(area, 1, |v| validate_skill_at_position(v, &m, leap, Some(ai_id(0)), 0, 0));
    assert!(valid(&mut area));
    *area.st.map.cell_at_mut(109, 100).unwrap() = 1;
    assert_eq!(with_view(&mut area, 1, |v| v.free_coordinates(ROOM as i32, 108, 100, 2, 0x3C01, 0)), Some((0, 107, 100)));
    assert!(!valid(&mut area));
}
