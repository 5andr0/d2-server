use super::*;

const CORRUPT_ROGUE: i32 = 43;

fn encounter(difficulty: u8, distance: i32) -> Area {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.difficulty = difficulty;
    rules.class.id = CORRUPT_ROGUE;
    rules.class.base_id = CORRUPT_ROGUE;
    rules.ai.ai = 10;
    rules.ai.aip[0] = [0; 3]; // A voluntary approach always fails its first roll.
    rules.ai.aip[3] = [30, 40, 50];
    let game = Game { clients: vec![client(0, (100 + distance, 100))], ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    Area::new(rules, &game, &[player_spec(0)], &[spawn])
}

#[test]
fn difficulty_requires_monster_data_but_ignores_room_and_alignment() {
    let mut area = encounter(1, 18);
    let monster = ai_id(1) as i32;
    area.st.rules.class.align = 1;
    area.st.rules.ai.align = 1;
    monster_ai(&mut area, 1).stats.align = 1;
    with_view(&mut area, 1, |v| assert_eq!(v.call(B::MonsterInitLevelDifficultyScaling, &[-1, monster]), 1));
    area.st.rules.difficulty = 3;
    with_view(&mut area, 1, |v| {
        let callback = B::MonsterInitLevelDifficultyScaling;
        for id in [0, ai_id(0) as i32, OBJECT_BASE as i32] {
            assert_eq!(v.call(callback, &[ROOM as i32, id]), 0);
        }
        assert_eq!(v.difficulty(), 3);
        assert_eq!(v.call(callback, &[-1, monster]), 2);
        assert_eq!(v.difficulty(), 2);
    });
    area.st.units[1].ai = None;
    with_view(&mut area, 1, |v| assert_eq!(v.call(B::MonsterInitLevelDifficultyScaling, &[-1, monster]), 0));
}

#[test]
fn corrupt_rogue_rolls_at_the_cutoff_and_rushes_without_a_roll_beyond_it() {
    for (difficulty, cutoff, velocity) in [(0, 20, 30), (1, 17, 40), (2, 14, 50)] {
        for distance in [cutoff, cutoff + 1] {
            let mut area = encounter(difficulty, distance);
            area.st.units[1].seed = Seed::from_words(0, 99);
            think(&mut area, 1);
            assert_eq!(thinks(&area, 1), ["ThinkCorruptRogue"]);
            assert_eq!(calls_of(&area, B::MonsterInitLevelDifficultyScaling), [vec![ROOM as i32, ai_id(1) as i32]]);
            let rogue = &area.st.units[1];
            if distance == cutoff {
                assert_eq!(rogue.seed.words(), (99, 0));
                assert_eq!(rogue.mode, mode::NEUTRAL);
            } else {
                assert_eq!(rogue.seed.words(), (0, 99));
                assert_eq!((rogue.mode, rogue.target), (mode::RUN, Some(0)));
                let path = rogue.path.dynamic.as_ref().unwrap();
                assert_eq!((path.path_type, path.step_num + 1, rogue.path.velocity), (13, 3, velocity));
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_corrupt_rogue_rushes_at_18_in_nightmare_and_15_in_hell() {
    let data = installed();
    for (difficulty, distance) in [(1, 18), (2, 15)] {
        let game = LiveGame { difficulty, ..EXPANSION };
        let mut area = data.area(Fixture::new(game, &[(CORRUPT_ROGUE, (100, 100))], &[(100 + distance, 100)]));
        let before = area.st.units[1].seed.clone();
        think(&mut area, 1);
        assert_eq!(thinks(&area, 1), ["ThinkCorruptRogue"]);
        let rogue = &area.st.units[1];
        assert_eq!((rogue.mode, rogue.target), (mode::RUN, Some(0)));
        assert_eq!(rogue.seed, before);
    }
}
