use super::*;
use crate::egress::frame::Game;
use crate::item::ground::Loot;
use crate::live_handoff::live_spawns;
use crate::monster::components::roll_component_appearance;
use crate::seed::streams::UnitType;
use crate::unit_guids::UnitGuids;

const SETTINGS: LiveGame = LiveGame { difficulty: 0, expansion: true, multiplayer: true };

fn install() -> DataSource {
    let path = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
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
fn burial_grounds_preset_carries_the_item_before_the_first_follower() {
    let mut archives = install();
    let (source, stage) = WorldSource::generate(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), SETTINGS).unwrap();
    let mut map = world.map.take().unwrap();
    let mut previous = None;
    for room in 0..world.rooms.len() {
        if world.rooms[room].level != 17 {
            continue;
        }
        world.swap_active(&mut map, previous, Some(room)).unwrap();
        previous = Some(room);
        let spawns = world.init_new_rooms(&mut map).unwrap();
        let Some(spawn) = spawns.iter().find(|s| s.class == Some(267)) else { continue };
        let origin = spawn.creation_level.unwrap();
        assert_eq!(origin.id, 17);
        assert_eq!(origin.equipment.draws, 1);
        let item = origin.equipment.item.unwrap();
        let units = &world.population.units;
        let index = units.iter().position(|u| u.class == 267 && u.kind == MONSTER && u.guid as u32 == spawn.guid).unwrap();
        let raven = &units[index];
        assert_eq!(raven.monster.as_ref().unwrap().source, SpawnSource::Preset);
        // The next low word is the product plus the previous high word.
        // Recover that carry without assuming how many rooms were populated.
        let carry = item.init_seed.wrapping_sub(Seed::from_words(spawn.seed.0, 0).draw());
        let mut game = Seed::from_words(spawn.seed.0, carry);
        assert_eq!((game.draw(), game.draw()), (item.init_seed, item.mod_seed));
        assert_eq!(units[index + 1].initial_seed, game.fork());
        return;
    }
    panic!("missing Blood Raven in the Burial Grounds");
}

#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn slot_then_party_and_fresh_equipment_only_on_recreation() {
    let mut archives = install();
    let data = Arc::new(LootData::load(&mut archives).unwrap());
    let stats = archives.read(r"data\global\excel\monstats.bin").unwrap().unwrap().bytes;
    let game = Game::default();
    for (class, level) in [(267, 17), (234, 41)] {
        let (source, stage) = if level == 17 {
            WorldSource::generate(&mut archives, COMMITTED_MAP_SEED)
        } else {
            WorldSource::generate_act2(&mut archives, COMMITTED_MAP_SEED)
        }.unwrap();
        let mut world = World::new(&source, stage, start(), SETTINGS).unwrap();
        let mut map = world.map.take().unwrap();
        let room = (0..world.rooms.len()).find(|&r| {
            let entry = world.rooms[r];
            if entry.level != level || entry.size.iter().any(|&size| size < 4) {
                return false;
            }
            world.init_room_ex(&mut map, r).unwrap();
            class == 267 || world.population.populated_level(r) == level
        }).unwrap();
        map.rooms[room].cells.fill(0);
        let at = world.rooms[room].origin.map(|tile| 5 * tile + 10);
        let guids = UnitGuids::default();
        guids.set(UnitType::Item, 40);
        guids.set(UnitType::Monster, 80);
        world.population.shared_guids = Some(guids.clone());
        let mut stream = start().game_seed;
        world.population.game_seed.set(stream.clone());
        let spawns = if class == 234 {
            assert_eq!(world.trap_monster_class(level), Some(class));
            world.populate(&mut map, vec![], |p| p.spawn_monster_from_object(room, at, class).map(drop)).unwrap()
        } else {
            world.spawn_quest_monster_at(&mut map, room, at, class, 1, -1, 0).unwrap().1
        };
        let spawn = spawns[0];
        assert_eq!((spawn.class, spawn.guid, spawn.room), (Some(class), 81, room as u32));
        assert_eq!(spawns, live_spawns(&world.population));
        let mut seed = stream.fork();
        assert_eq!(spawn.seed, seed.words());
        let origin = spawn.creation_level.unwrap();
        assert_eq!((origin.id, origin.equipment.draws), (level, 1));
        let item = origin.equipment.item.unwrap();
        assert_eq!((item.guid, item.init_seed, item.mod_seed), (41, stream.draw(), stream.draw()));
        let rules = source.classes.rules(class, SETTINGS).unwrap();
        assert_eq!(item.request.item_level, i32::from(rules.class.level[0]));
        let mut region = world.level_regions().into_iter().find(|r| r.0 == level).unwrap().1;
        let field = region.initialize_spawn_count(class, &rules.class.components, &mut seed);
        roll_component_appearance(field.as_ref(), &rules.class.components, class, &mut seed);
        seed.draw(); // HP
        if let Some(props) = &rules.class.mon_props {
            props.roll(0, &mut seed, |_, _, _| {});
        }
        seed.draw(); // equipment slot, including a single choice
        let initialized = seed.clone();
        let row = &stats[4 + class as usize * 0x1a8..];
        let has_party = i16::from_le_bytes([row[0x26], row[0x27]]) >= 0;
        let (min, max) = (u32::from(row[0x2c]), u32::from(row[0x2d]));
        let followers = if !has_party { 0 } else if min < max { min + seed.draw() % (max - min + 1) } else { min };
        assert_eq!(spawns.len(), 1 + followers as usize);
        assert_eq!(world.spawn_traits[0].group_draws, u8::from(has_party && min < max));
        assert_eq!(world.population.units[0].seed, seed);
        for follower in &spawns[1..] {
            assert_eq!(follower.seed, stream.fork().words());
        }
        assert_eq!(world.population.game_seed.words(), stream.words());
        let mut area = Area::with_map(rules, vec![], &game, &[], &[], world.region(), map);
        area.set_level_regions(world.level_regions());
        area.st.combat.rules = Some((*world.combat).clone());
        let (table, rows) = source.classes.spawn_tables().unwrap();
        area.set_monstats(table, rows);
        world.push_rooms(&mut area);
        let mut loot = Loot::new(data.clone(), 1);
        loot.guids = Some(guids.clone());
        loot.rng.adopt_game(world.population.game_seed.share());
        area.st.loot = Some(loot);
        area.add_spawns(&game, &[spawn], 1);
        assert_eq!(area.st.units[0].seed, initialized);
        area.apply_monster_traits(&world.spawn_traits[..1]);
        assert_eq!(area.st.units[0].seed, seed);
        let worn = &area.st.combat.summon.equipment[&0][0];
        assert_eq!((worn.guid, worn.init_seed, worn.mod_seed), (41, item.init_seed, item.mod_seed));
        assert!(!area.st.units[0].item_stats.is_empty());
        assert_eq!(guids.last(UnitType::Item), 41);
        assert_eq!(world.population.game_seed.words(), stream.words());

        let save = SaveRules { save_monsters: true, restore: 2 };
        let mut record = area.save_or_free_monster(0, &save, &mut || panic!("living monster")).unwrap();
        assert!(!area.st.combat.summon.equipment.contains_key(&0));
        let mut inactive = InactiveSpawn {
            class, position: at, guid: record.guid as i32, dead: false, type_flags: record.type_flags,
            umods: record.umods, name_seed: 0, boss_no: record.boss_no, deleted: false, record: 0,
        };
        world.records.push(record.clone());
        world.population.inactive[room].push(inactive.clone());
        let restored = world.populate(&mut area.st.map, vec![], |p| p.room_init(room)).unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].guid, spawn.guid);
        assert_eq!(restored[0].seed, stream.fork().words());
        area.add_spawns(&game, &restored, 1);
        area.restore_monster(&record, &|_| false);
        let replacement = &area.st.combat.summon.equipment[&1][0];
        assert_eq!((replacement.guid, replacement.init_seed, replacement.mod_seed), (42, stream.draw(), stream.draw()));
        assert_eq!(world.population.game_seed.words(), stream.words());
        assert_eq!(guids.last(UnitType::Monster), 81 + followers);

        inactive.deleted = true;
        inactive.position[0] += 1;
        record.deleted = true;
        record.pos.0 += 1;
        world.records[0] = record.clone();
        world.population.inactive[room].push(inactive);
        assert!(world.populate(&mut area.st.map, vec![], |p| p.room_init(room)).unwrap().is_empty());
        area.restore_monster(&record, &|_| false);
        assert_eq!(area.st.units[1].pos, record.pos);
        let equipment = &area.st.combat.summon.equipment[&1];
        assert_eq!((equipment.len(), equipment[0].guid), (1, 42));
        assert_eq!(guids.last(UnitType::Item), 42);
        assert_eq!(world.population.game_seed.words(), stream.words());
        assert_eq!(area.st.loot.as_mut().unwrap().create_item_unit(), (43, stream.fork(), stream.fork()));
        assert_eq!(world.population.game_seed.words(), stream.words());
    }
}
