use super::{
    BLOODY_FOOTHILLS, COMMITTED_MAP_SEED, FRIGID_HIGHLANDS, GAME, QuestObjectView, Quests, TestNoSeeds,
    World, WorldSource, installed, int, qs, real, start,
};
use crate::{
    character::live_world::live_quest_view,
    egress::frame::NO_PARTY,
    live_handoff::LiveGame,
    preset_resources::act1_town::moor_border::room_population::{MONSTER, SpawnSource},
};

fn join(quests: &mut Quests, client: usize, siege_flag: Option<u8>) {
    let player = quests.add_player(client, 100 + client as u32, 0, NO_PARTY, [0; 48]);
    if let Some(flag) = siege_flag {
        quests.qset(player, real::SIEGE, flag);
    }
    quests.on_player_join(player, 0, &mut TestNoSeeds);
}

#[test]
fn siege_presets_follow_the_first_join_even_when_a_later_player_has_different_progress() {
    let mut view = QuestObjectView::default();
    assert!(view.act45.a5q1_not_intro);
    for (flag, expected) in [
        (None, true),
        (Some(qs::REWARD_AWAITS), true),
        (Some(qs::COMPLETED), false),
        (Some(qs::FINISHED_PREVIOUS), false),
    ] {
        let mut quests = Quests::new(7, true, 0);
        join(&mut quests, 0, flag);
        join(&mut quests, 1, expected.then_some(qs::COMPLETED));
        live_quest_view::pull(&mut view, &quests);
        assert_eq!(view.act45.a5q1_not_intro, expected, "first player flag {flag:?}");
    }

    // The active bit is separate from the introduction flag consumed by room population.
    let mut quests = Quests::new(7, true, 0);
    join(&mut quests, 0, Some(qs::COMPLETED));
    let siege = quests.find(int::SIEGE).unwrap();
    quests.list[siege].active = true;
    live_quest_view::pull(&mut view, &quests);
    assert!(!view.act45.a5q1_not_intro);

    // A missing quest permits the substitutions even after reusing a completed game's view.
    quests.list.remove(siege);
    live_quest_view::pull(&mut view, &quests);
    assert!(!view.act45.a5q1_present);
    assert!(view.act45.a5q1_not_intro);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn fresh_foothills_catapults_and_spotters_follow_siege_on_all_difficulties() {
    let mut data = installed();
    for difficulty in 0..=2 {
        let (source, stage) = WorldSource::generate_act5_for_difficulty(&mut data, COMMITTED_MAP_SEED, difficulty).unwrap();
        for completed in [false, true] {
            let mut quests = Quests::new(7, true, difficulty);
            join(&mut quests, 0, completed.then_some(qs::COMPLETED));
            let mut world = World::new(&source, stage.clone(), start(), LiveGame { difficulty, ..GAME }).unwrap();
            live_quest_view::pull(&mut world.population.quest_view, &quests);
            let mut map = world.map.take().unwrap();
            let mut previous = None;
            let mut seen = [false; 2];
            for room in world.town_count..world.rooms.len() {
                if !matches!(world.rooms[room].level, BLOODY_FOOTHILLS | FRIGID_HIGHLANDS) {
                    continue;
                }
                world.swap_active(&mut map, previous, Some(room)).unwrap();
                previous = Some(room);
                let first = world.population.units.len();
                let spawns = world.init_new_rooms(&mut map).unwrap();
                for unit in &world.population.units[first..] {
                    if unit.kind != MONSTER {
                        continue;
                    }
                    let (index, original, alternate) = match unit.class {
                        498 | 499 => (0, 498, 499),
                        517 | 518 => (1, 517, 518),
                        _ => continue,
                    };
                    let level = world.rooms[unit.room].level;
                    if !matches!(level, BLOODY_FOOTHILLS | FRIGID_HIGHLANDS) {
                        continue;
                    }
                    let tiles = &world.population.stage.rooms[unit.room - world.town_count];
                    // A retry can move the spawn. Use rooms whose presets identify the original class unambiguously.
                    let has = |id| tiles.preset_units().iter().any(|&[kind, class, mode, ..]| {
                        kind == MONSTER && class == id && mode == unit.mode
                    });
                    if !has(original) || has(alternate) {
                        continue;
                    }
                    let expected = if level == BLOODY_FOOTHILLS && !completed { alternate } else { original };
                    assert_eq!(unit.class, expected, "level {level}, difficulty {difficulty}, completed {completed}");
                    assert_eq!(unit.monster.as_ref().unwrap().source, SpawnSource::Preset);
                    assert!(unit.resurrect);
                    let spawn = spawns.iter().find(|s| s.guid == unit.guid as u32).unwrap();
                    assert_eq!(spawn.class, Some(expected));
                    seen[index] |= level == BLOODY_FOOTHILLS;
                }
            }
            assert_eq!(seen, [true; 2], "missing Foothills presets on difficulty {difficulty}, completed {completed}");
        }
    }
}
