use super::*;
use crate::item::ground::Loot;
use crate::preset_resources::act1_town::moor_border::room_population::InactiveObject;
use crate::seed::streams::UnitType;
use crate::unit_guids::UnitGuids;

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn inactive_item_draws_precede_warps_and_follow_the_act_room_list() {
    let path = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&path, true).unwrap();
    let (source, stage) = WorldSource::generate(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let start = PopulationStart {
        game_seed: Seed::from_words(17, 666), region_seed: 31, control_draw: 23, guids: [0; 3],
    };
    let settings = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
    let mut world = World::new(&source, stage, start, settings).unwrap();
    let mut map = world.map.take().unwrap();
    let mut loot = Loot::new(Arc::new(LootData::load(&mut archives).unwrap()), 1);
    world.frame = 200;
    for room in [0, 1] {
        world.init_room_ex(&mut map, room).unwrap();
        world.clients[room] = 1;
        world.population.populated[room] = true;
        let position = world.rooms[room].origin.map(|v| v * 5 + 2);
        world.population.inactive_objects[room].push(InactiveObject {
            kind: WARP, class: 4, position, mode: 0, shrine: 0, guid: 0, drop_item: 0, drop_code: 0, frame: 100,
        });
        let [x, y] = position;
        let id = room as u32;
        loot.place(&mut map, *b"gld ", (x, y), id, true, Some(10)).unwrap();
        loot.place(&mut map, *b"gld ", (x + 1, y), id, true, Some(20)).unwrap();
        assert_eq!(loot.save_inactive_items(id, 100), 2);
        let records = loot.inactive_items.get_mut(&id).unwrap();
        records[0].despawn_frame = world.frame - 1;
        records[1].despawn_frame = world.frame;
    }

    let guids = UnitGuids::default();
    guids.set(UnitType::Item, 40);
    world.population.shared_guids = Some(guids.clone());
    loot.guids = Some(guids.clone());
    loot.rng.adopt_game(world.population.game_seed.share());
    let mut stream = world.population.game_seed.read();
    world.init_new_rooms_with_items(&mut map, Some(&mut loot)).unwrap();
    assert_eq!(world.population_items.len(), 2);
    // The most recently allocated room is first. Only the item at its
    // deadline survives, consuming two draws before the warp takes one.
    let mut previous_link = 0;
    for (before, (room, guid)) in [(1, 41), (0, 42)].into_iter().enumerate() {
        let _unit = stream.fork();
        let modifier = stream.fork();
        let warp = world.population.units.iter().find(|u| u.kind == WARP && u.room == room).unwrap();
        assert_eq!(warp.initial_seed, stream.fork());
        assert_eq!(loot.restore_inactive_items(&mut map, room as u32, world.frame), [guid]);
        let ground = &loot.items[loot.find(guid).unwrap()];
        // The second room's item follows the first room's warp in the update pass too.
        assert_eq!(world.population_items[before], (guid, before, ground.room_link));
        let warp = world.warps.iter().find(|warp| warp.room == room && warp.class == 4).unwrap();
        assert!(previous_link < ground.room_link && ground.room_link < warp.room_link);
        previous_link = warp.room_link;
        let item = &ground.item;
        assert_eq!(item.init_seed, 0);
        assert_eq!(item.seed, Seed::from_initial(0));
        assert_eq!(item.item_seed, modifier);
        assert_eq!(item.mod_seed, modifier.low());
    }
    assert_eq!(guids.last(UnitType::Item), 42);
    assert_eq!(world.population.game_seed.words(), stream.words());
}
