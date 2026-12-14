use super::*;
use crate::monster::live::{ai_view, flag};

const VULTURE: i16 = 23;
const ZEALOT: i16 = 48;
const FROG: i16 = 52;
const ARMS: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

fn encounter(ai: i16, class: i32) -> Area {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = class;
    rules.class.base_id = if ai == FROG { 247 } else { class };
    rules.class.flags2 |= 1 << flag::IS_ATT;
    rules.ai.ai = ai;
    rules.ai.base_id = rules.class.base_id as i16;
    rules.ai.skills = [-1; 8];
    let game = Game { clients: vec![client(0, (116, 100))], ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    Area::new(rules, &game, &[player_spec(0)], &[spawn])
}

fn check_path(area: &mut Area, pattern: i32, mask: u16, targetable: bool) {
    let path = area.st.units[1].path.dynamic.as_ref().unwrap();
    assert_eq!((path.collision_pattern, path.move_test_mask, path.collision_flag), (pattern, mask, 0x100));
    assert_eq!(ai_view::can_be_attacked(&area.st, 1), targetable);
    let flags = with_view(area, 1, |v| v.unit_flags(ai_id(1)));
    assert_eq!(flags & 0xE, if targetable { 0xE } else { 0 });
}

#[test]
fn frog_dive_clears_only_the_center_and_emergence_restores_presence() {
    for class in 247..=249 {
        let mut area = encounter(FROG, class);
        let m = monster_ai(&mut area, 1);
        m.stats.skills[..2].copy_from_slice(&[1, 2]);
        m.stats.sk_mode[..2].copy_from_slice(&[8, 9]);
        m.stats.aip[7] = [20; 3];
        *area.st.map.cell_at_mut(100, 100).unwrap() |= 0x40;
        let mut expected = area.st.map.clone();
        assert_eq!(expected.cell_at(100, 100), Some(0x1140));
        *expected.cell_at_mut(100, 100).unwrap() = 0x40;
        think(&mut area, 1);
        assert_eq!(thinks(&area, 1), ["ThinkFrogDemon"]);
        assert_eq!(monster_ai(&mut area, 1).ai.arg2, 1);
        check_path(&mut area, 5, 0, false);
        assert_eq!(area.st.map, expected);

        think(&mut area, 1);
        assert_eq!(monster_ai(&mut area, 1).ai.arg2, 2);
        check_path(&mut area, 1, 0x3C01, true);
        assert_eq!(area.st.units[1].pos, (100, 100));
        *expected.cell_at_mut(100, 100).unwrap() = 0x1140;
        assert_eq!(area.st.map, expected);
    }
}

#[test]
fn frog_retries_a_blocked_landing_then_stamps_the_relocated_cross() {
    let mut area = encounter(FROG, 247);
    monster_ai(&mut area, 1).ai.arg2 = 1;
    think(&mut area, 1);
    let m = monster_ai(&mut area, 1);
    m.stats.skills[1] = 2;
    m.stats.sk_mode[1] = 9;
    m.stats.aip[7] = [20; 3];
    for cell in &mut area.st.map.rooms[0].cells {
        *cell |= 1;
    }
    let blocked = area.st.map.rooms[0].clone();
    think(&mut area, 1);
    assert_eq!(calls_of(&area, B::ServerUnitRelocateUnit).len(), 1);
    assert!(calls_of(&area, B::AddCollisionType).is_empty());
    assert!(!area.st.teleported.contains(&1));
    assert_eq!(area.st.map.rooms[0], blocked);
    assert_eq!(monster_ai(&mut area, 1).ai.arg2, 1);
    check_path(&mut area, 5, 0, false);

    *area.st.map.cell_at_mut(104, 100).unwrap() = 0;
    for (dx, dy) in ARMS {
        *area.st.map.cell_at_mut(104 + dx, 100 + dy).unwrap() = 0;
    }
    think(&mut area, 1);
    assert_eq!(monster_ai(&mut area, 1).ai.arg2, 2);
    assert_eq!(area.st.units[1].pos, (104, 100));
    assert!(area.st.teleported.contains(&1));
    assert_eq!(calls_of(&area, B::AddCollisionType), [vec![ROOM as i32, 104, 100, 1, 0x100]]);
    check_path(&mut area, 1, 0x3C01, true);
    assert_eq!(area.st.map.cell_at(104, 100), Some(0x1100));
    for (dx, dy) in ARMS {
        assert_eq!(area.st.map.cell_at(100 + dx, 100 + dy), Some(1));
        assert_eq!(area.st.map.cell_at(104 + dx, 100 + dy), Some(0x100));
    }
    assert_eq!(area.st.map.cell_at(105, 101), Some(1));
}

#[test]
fn vulture_restores_targeting_before_the_landing_search() {
    for blocked in [false, true] {
        let mut area = encounter(VULTURE, 110);
        monster_ai(&mut area, 1).ai.arg0 = 2;
        think(&mut area, 1);
        assert_eq!(thinks(&area, 1), ["ThinkVulture"]);
        assert_eq!(monster_ai(&mut area, 1).ai.arg0, 1);
        check_path(&mut area, 5, 0, false);
        if blocked {
            area.st.map.rooms[0].cells.fill(1);
        }
        think(&mut area, 1);
        assert_eq!(calls_of(&area, B::ServerUnitRelocateUnit).len(), 1);
        if blocked {
            assert_eq!(monster_ai(&mut area, 1).ai.arg0, 8);
            assert!(calls_of(&area, B::AddCollisionType).is_empty());
            check_path(&mut area, 5, 0, true);
        } else {
            assert_eq!(monster_ai(&mut area, 1).ai.arg0, -1);
            check_path(&mut area, 1, 0x3C01, true);
            assert_eq!(area.st.map.cell_at(100, 100), Some(0x1100));
        }
    }
}

#[test]
fn relocation_keeps_the_flight_pattern_until_presence_is_added() {
    let mut area = encounter(FROG, 247);
    monster_ai(&mut area, 1).ai.arg2 = 1;
    think(&mut area, 1);
    let room = ROOM as i32;
    with_view(&mut area, 1, |v| {
        assert_eq!(v.call(B::ServerUnitRelocateUnit, &[ai_id(1) as i32, room, 104, 100, 0, 0]), 1);
    });
    check_path(&mut area, 5, 0, false);
    assert_eq!(area.st.map.cell_at(104, 100), Some(0x100));
    with_view(&mut area, 1, |v| v.call(B::AddCollisionType, &[room, 104, 100, 1, 0x100]));
    assert_eq!(area.st.map.cell_at(104, 100), Some(0x1100));
    check_path(&mut area, 5, 0, false);
}

#[test]
fn masked_cell_returns_matching_bits_or_the_unmasked_invalid_value() {
    let mut area = encounter(FROG, 247);
    *area.st.map.cell_at_mut(100, 100).unwrap() = 0x8841;
    *area.st.map.cell_at_mut(101, 100).unwrap() = 0xFFFF;
    with_view(&mut area, 1, |v| {
        let check = B::CheckCollisionBlockPlayerMissile;
        assert_eq!(v.call(check, &[ROOM as i32, 100, 100, 0x10C01]), 0x801);
        assert_eq!(v.call(check, &[ROOM as i32, 100, 100, -1]), 0x8841);
        assert_eq!(v.call(check, &[ROOM as i32, 100, 100, 0x400]), 0);
        assert_eq!(v.call(check, &[ROOM as i32, -1, -1, 0]), 0x27);
        assert_eq!(v.call(check, &[-1, 100, 100, 0x40]), 0x27);
    });
}

#[test]
fn frog_and_zealot_use_distinct_center_cell_masks() {
    for (bits, frog_state, zealot_delay) in [(0, 2, 1), (0x40, 2, 2), (0x400, 0, 1), (0x800, 0, 1), (1, 0, 1)] {
        let mut frog = encounter(FROG, 249);
        let mut zealot = encounter(ZEALOT, 237);
        zealot.st.units[1].ai_state = 3;
        monster_ai(&mut zealot, 1).ai.arg1 = 2;
        for area in [&mut frog, &mut zealot] {
            *area.st.map.cell_at_mut(100, 100).unwrap() |= bits;
            *area.st.map.cell_at_mut(99, 100).unwrap() |= 0xC41;
            think(area, 1);
        }
        assert_eq!(calls_of(&frog, B::CheckCollisionBlockPlayerMissile), [vec![ROOM as i32, 100, 100, 0xC01]]);
        assert_eq!(monster_ai(&mut frog, 1).ai.arg2, frog_state);
        assert_eq!(calls_of(&zealot, B::CheckCollisionBlockPlayerMissile), [vec![ROOM as i32, 100, 100, 0x40]]);
        assert_eq!(monster_ai(&mut zealot, 1).ai.arg1, zealot_delay);
    }
}
