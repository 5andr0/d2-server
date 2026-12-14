use super::*;
use crate::monster::live::MonsterTraits;
use crate::preset_resources::act1_town::moor_border::room_population::{PopulationStart, SpawnSource};
use crate::world::generated::{MOOR_LEVEL, World, WorldSource};

fn install() -> DataSource {
    let path = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    DataSource::open_legacy(&path, true).unwrap()
}

fn start() -> PopulationStart {
    PopulationStart {
        game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
        region_seed: 0x13579bdf,
        control_draw: 0x0badf00d,
        guids: [41, 17, 3],
    }
}

#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn generated_moor_packs_keep_the_unit_stream_after_party_and_group_rolls() {
    let mut data = install();
    let (source, stage) = WorldSource::generate(&mut data, 3).unwrap();
    let mut world = World::new(&source, stage, start(), EXPANSION).unwrap();
    let mut map = world.map.take().unwrap();
    let mut old = None;
    let mut samples = BTreeMap::new();
    for room in world.town_count..world.rooms.len() {
        if world.rooms[room].level != MOOR_LEVEL {
            continue;
        }
        world.swap_active(&mut map, old, Some(room)).unwrap();
        if let Some(old) = old {
            world.clients[old] -= 1;
        }
        world.clients[room] += 1;
        old = Some(room);
        let spawns = world.init_new_rooms(&mut map).unwrap();
        for t in std::mem::take(&mut world.spawn_traits) {
            let spawn = spawns.iter().find(|s| s.guid == t.guid).unwrap();
            if spawn.creation_level.map(|origin| origin.id) != Some(MOOR_LEVEL) || t.seed.is_some() {
                continue;
            }
            let unit = world.population.units.iter()
                .find(|u| u.monster.is_some() && u.guid as u32 == t.guid).unwrap();
            let draws = match (unit.class, unit.monster.as_ref().unwrap().source) {
                // A Fallen party leader rolls its party and a forced singleton group.
                (19, SpawnSource::Leader) => 2,
                (5 | 63, SpawnSource::Leader) => 1,
                (19 | 5 | 63, SpawnSource::Minion) => 0,
                _ => continue,
            };
            assert_eq!(t.group_draws, draws, "class {} guid {}", unit.class, t.guid);
            assert_eq!(spawn.seed, unit.initial_seed.words());
            samples.entry(draws).or_insert((*spawn, t, unit.seed.words()));
        }
        if samples.len() == 3 {
            break;
        }
    }
    assert_eq!(samples.len(), 3);
    let game = Game::default();
    let (rules, classes) = world.roster_rules().unwrap();
    let mut area = Area::with_map(rules, classes, &game, &[], &[], world.region(), map);
    area.set_level_regions(world.level_regions());
    let (table, rows) = source.classes.spawn_tables().unwrap();
    area.set_monstats(table, rows);
    world.push_rooms(&mut area);
    let game_seed = world.population.game_seed.words();
    for (draws, (spawn, traits, expected)) in samples {
        let id = area.st.units.len();
        let room = spawn.room;
        let room_seed = area.ai_ext().rooms[&room].seed.words();
        area.add_spawns(&game, &[spawn], 1);
        let u = &area.st.units[id];
        let before = (u.stat(stat::HITPOINTS), u.components);
        let mut seed = u.seed.clone();
        for _ in 0..draws {
            seed.draw();
        }
        assert_eq!(seed.words(), expected, "class {:?}", spawn.class);
        area.apply_monster_traits(&[traits]);
        let u = &area.st.units[id];
        assert_eq!((u.stat(stat::HITPOINTS), u.components), before);
        assert_eq!(u.seed.words(), expected);
        assert_eq!(u.ai.as_ref().unwrap().seed.words(), expected);
        assert_eq!(area.ai_ext().rooms[&room].seed.words(), room_seed);
    }
    assert_eq!(world.population.game_seed.words(), game_seed);
}

#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn pattern_direction_and_party_suppression_count_only_draws_that_run() {
    let mut data = install();
    let (source, stage) = WorldSource::generate(&mut data, 3).unwrap();
    let mut world = World::new(&source, stage, start(), EXPANSION).unwrap();
    let mut map = world.map.take().unwrap();
    let room = world.rooms.iter().position(|r| r.level == MOOR_LEVEL && r.size[0] >= 5 && r.size[1] >= 5).unwrap();
    world.init_room_ex(&mut map, room).unwrap();
    let [x, y] = world.rooms[room].origin;
    for (k, (class, flags, draws)) in [(19, 0xc0, 0), (19, 0x80, 1), (261, 0x80, 2)].into_iter().enumerate() {
        let at = [5 * x + 5 + k as i32 * 6, 5 * y + 9];
        let (guid, _) = world.spawn_quest_monster_at(&mut map, room, at, class, 1, -1, flags).unwrap();
        let leader = guid.unwrap();
        let traits = std::mem::take(&mut world.spawn_traits);
        assert_eq!(traits.iter().find(|t| t.guid == leader).unwrap().group_draws, draws);
        for follower in traits.iter().filter(|t| t.guid != leader) {
            assert_eq!(follower.group_draws, 0);
        }
    }
}

#[test]
fn live_initialization_precedes_group_rolls_and_a_final_seed_already_includes_them() {
    let rules = crate::monster::live_tests::fixture_rules();
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    for final_seed in [None, Some((0x1234, 0x5678))] {
        let mut area = Area::new(rules.clone(), &Game::default(), &[], &[spawn]);
        // A draw during initialization must stay separate from the later group draw.
        area.st.units[0].seed.draw();
        let mut next = area.st.units[0].seed.clone();
        next.draw();
        let expected = final_seed.unwrap_or_else(|| next.words());
        area.apply_monster_traits(&[MonsterTraits {
            guid: spawn.guid, seed: final_seed, group_draws: 1, ..Default::default()
        }]);
        assert_eq!(area.st.units[0].seed.words(), expected);
        assert_eq!(monster_ai(&mut area, 0).seed.words(), expected);
    }
}

// Keep the first position clear of the act start and all possible warps. A single
// coordinate region lets the group and unique paths use the same room stream.
fn open_pack_room(world: &mut World<'_>, map: &mut crate::path::CollisionMap) -> usize {
    let (entry, _) = world.population.spawn_room(0).unwrap();
    world.init_room_ex(map, entry).unwrap();
    for room in world.town_count..world.rooms.len() {
        let r = world.rooms[room];
        if r.level != MOOR_LEVEL || r.size != [8, 8] {
            continue;
        }
        world.init_room_ex(map, room).unwrap();
        if world.population.pack_room_for_test(room, Seed::from_words(0, 19)).unwrap() {
            map.rooms[room].cells.fill(0);
            return room;
        }
    }
    panic!("no open Blood Moor room");
}

/// The Quill Rats have a single component draw. Use an open room with enough space
/// for every follower so the number placed also checks the leader's count roll.
#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn monprop_precedes_group_and_unique_rolls_and_live_stats_apply_once() {
    use crate::preset_resources::act1_town::moor_border::room_population::MONTYPE_CHAMPION;

    let mut data = install();
    let game = Game::default();
    for difficulty in 0..=2 {
        let settings = LiveGame { difficulty, ..EXPANSION };
        let (source, stage) = WorldSource::generate_for_difficulty(&mut data, 3, difficulty).unwrap();
        let mut world = World::new(&source, stage, start(), settings).unwrap();
        let mut map = world.map.take().unwrap();
        let room = open_pack_room(&mut world, &mut map);

        // A missing link, a fixed property, and all three variable Thorns rows.
        // On Nightmare and Hell, low words 1 and 9 put the champion check on opposite
        // sides of the threshold. Omitting Thorns reverses both decisions.
        for (class, low, unique) in [
            (63, 1, false), (186, 1, false), (605, 1, false), (606, 8, false),
            (607, 1, false), (605, 1, true), (607, 9, true),
        ] {
            let mut game_seed = Seed::from_words(0, low);
            world.population.game_seed.set(game_seed.clone());
            let control = world.population.control.words();
            // The first position is well inside the room, clear of the boundary.
            let mut room_seed = Seed::from_words(0, 19);
            world.population.active_mut(room).unwrap().seed = room_seed.clone();
            let first = world.population.units.len();
            let spawns = if unique {
                world.spawn_room_unique_pack(&mut map, room, class).unwrap().1
            } else {
                world.spawn_group_for_test(&mut map, room, class).unwrap()
            };
            let traits = std::mem::take(&mut world.spawn_traits);
            let units = &world.population.units[first..];
            assert_eq!(spawns.len(), units.len());
            assert_eq!(traits.len(), units.len());
            let mut expected = Seed::from_initial(low);
            expected.draw(); // appearance
            expected.draw(); // HP
            let thorns = match (class, difficulty) {
                (605..=607, 1) => 15 + (expected.draw() % 6) as i32,
                (605..=607, 2) => 30 + (expected.draw() % 11) as i32,
                _ => 0,
            };
            let initialized = expected.clone();
            let leader = traits.first().expect("pack leader");
            let count = if unique {
                let mut mods = [0; 9];
                let champion = source.tables.roll_and_assign_umods(&mut expected, class, difficulty, true, &mut mods, true);
                assert_eq!(champion, if difficulty == 0 { low == 1 } else { low == 9 });
                assert_eq!(leader.monster_type & MONTYPE_CHAMPION != 0, champion);
                assert_eq!(leader.umods, mods.into_iter().take_while(|&id| id != 0).collect::<Vec<_>>());
                let minions = if champion { 0 } else { 3 + expected.draw() % 4 };
                assert_eq!(leader.name_seed, expected.draw() as u16);
                assert_eq!(leader.seed, Some(expected.words()));
                1 + minions
            } else {
                assert_eq!(leader.seed, None);
                let min = if class >= 605 { 3 } else { 1 };
                min + expected.draw() % 2
            };
            assert_eq!(units.len(), count as usize, "class {class}, difficulty {difficulty}");
            assert_eq!(units[0].seed, expected);
            for (i, unit) in units.iter().enumerate() {
                assert_eq!(unit.initial_seed, game_seed.fork());
                assert_eq!(spawns[i].seed, unit.initial_seed.words());
                assert_eq!(traits[i].group_draws, u8::from(!unique && i == 0));
            }
            // Position, probe and creation, then one radius-three search per follower.
            for _ in 0..8 + 4 * (count - 1) {
                room_seed.draw();
            }
            assert_eq!(world.population.active(room).unwrap().seed, room_seed);
            assert_eq!(world.population.game_seed.words(), game_seed.words());
            assert_eq!(world.population.control.words(), control);

            let rules = source.classes.rules(class, settings).unwrap();
            let mut area = Area::with_map(rules, vec![], &game, &[], &[], world.region(), map.clone());
            world.push_rooms(&mut area);
            area.add_spawns(&game, &spawns, 1);
            let u = &area.st.units[0];
            assert_eq!(u.seed, initialized);
            assert_eq!(u.stat(78), thorns);
            let properties = u.states.monster_properties().cloned();
            if class == 186 && difficulty > 0 {
                assert_eq!(u.stat(136), if difficulty == 1 { 15 } else { 25 });
            } else {
                assert_eq!(properties.is_some(), thorns != 0);
            }
            area.apply_monster_traits(&traits);
            assert_eq!(area.st.units[0].states.monster_properties(), properties.as_ref());
            assert_eq!(area.st.units[0].stat(78), thorns);
            for (u, placed) in area.st.units.iter().zip(units) {
                assert_eq!(u.seed, placed.seed);
                assert_eq!(u.ai.as_ref().unwrap().seed, placed.seed);
            }
            assert_eq!(area.ai_ext().rooms[&(room as u32)].seed, room_seed);
        }
    }
}
