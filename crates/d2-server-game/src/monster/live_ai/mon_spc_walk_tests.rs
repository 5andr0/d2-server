use super::*;
use crate::monster::ai::{self, AiParam};
use crate::preset_resources::act1_town::moor_border::room_population::PopulationStart;
use crate::world::generated::{COMMITTED_MAP_SEED, World, WorldSource, WorldTables};

const JAIL_1: i32 = 0x1d;
const DARK_ONE: i32 = 22;

fn archives() -> DataSource {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    DataSource::open_legacy(&root, true).unwrap()
}

fn start() -> PopulationStart {
    PopulationStart { game_seed: Seed::initial_default(), region_seed: 1, control_draw: 2, guids: [0; 3] }
}

#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn room_refresh_installs_level_bytes_in_every_act_including_zero() {
    let mut data = archives();
    let levels = data.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let expected = |level: i32| levels[4 + level as usize * 0x220 + 0x2f];
    let tables = WorldTables::read(&mut data, 0).unwrap();
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &Game::default(), &[], &[]);
    let mut checked = Vec::new();
    for act in 0..5 {
        let (source, stage) = WorldSource::generate_act(&mut data, act, COMMITTED_MAP_SEED, 0, &tables).unwrap();
        let mut world = World::new(&source, stage, start(), EXPANSION).unwrap();
        let mut map = world.map.take().unwrap();
        let field = if act == 0 { JAIL_1 } else { world.town_level + 1 };
        for level in [world.town_level, field] {
            let room = world.rooms.iter().position(|r| r.level == level).unwrap();
            world.init_room_ex(&mut map, room).unwrap();
            // A missing installation must fail even when the table byte is zero.
            area.set_mon_spc_walk(level, !expected(level));
            checked.push(level);
        }
        world.push_rooms(&mut area);
        with_view(&mut area, 0, |v| {
            for &level in &checked {
                assert_eq!(v.level_mon_spc_walk(level), expected(level), "level {level}");
            }
        });
    }
    assert!(checked.iter().any(|&level| expected(level) == 0));
    assert_ne!(expected(JAIL_1), 0);
}

#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn jail_melee_checks_side_rays_and_alternates_before_wandering() {
    let (source, stage) = WorldSource::load(&mut archives()).unwrap();
    let mut world = World::new(&source, stage, start(), EXPANSION).unwrap();
    let mut map = world.map.take().unwrap();
    let room = world.rooms.iter().position(|r| r.level == JAIL_1 && r.size[0] >= 8 && r.size[1] >= 8).unwrap();
    world.init_room_ex(&mut map, room).unwrap();
    // Keep the generated room and replace its terrain with two controlled sight lines.
    map.rooms[room].cells.fill(0);
    let [x, y] = world.rooms[room].origin.map(|tile| tile * 5 + 10);
    let mut clients = vec![client(0, (x + 24, y)), client(1, (x, y + 26))];
    for player in &mut clients {
        player.room = Some(room as u32);
    }
    let game = Game { clients, ..Game::default() };
    let rules = source.classes.rules(DARK_ONE, EXPANSION).unwrap();
    let mut area = Area::with_map(rules, vec![], &game, &[player_spec(0), player_spec(1)], &[], MonsterRegion::default(), map);
    let (table, rows) = source.classes.spawn_tables().unwrap();
    area.set_monstats(table, rows);
    world.push_rooms(&mut area);
    let spawn = SpawnSpec { guid: 32, x, y, seed: (1, 666), room: room as u32, class: Some(DARK_ONE), creation_level: None };
    area.add_spawns(&game, &[spawn], 2);

    let mut m = monster_ai(&mut area, 2).clone();
    m.id = ai_id(2);
    let (first, second) = (ai_id(0), ai_id(1));
    let limit = with_view(&mut area, 2, |v| i32::from(v.level_mon_spc_walk(v.room_level(room as u32))));
    assert!(limit > 0 && limit < 24);
    let check = |area: &mut Area, distance| {
        let mut actor = m.clone();
        let mut p = AiParam { target: Some(first), distance, engaged: false };
        with_view(area, 2, |v| assert!(!ai::distance_and_collision_checks(v, &mut actor, &mut p)));
        assert_eq!(actor.seed, m.seed);
        (p.target, p.distance)
    };
    assert_eq!(check(&mut area, 24), (Some(first), 24));
    // Leave only one side ray clear, then extend the wall across all three.
    for dy in -4..=0 {
        *area.map_mut().cell_at_mut(x + 12, y + dy).unwrap() |= 1;
    }
    assert_eq!(check(&mut area, 24), (Some(first), 24));
    for dy in 1..=4 {
        *area.map_mut().cell_at_mut(x + 12, y + dy).unwrap() |= 1;
    }
    assert_eq!(check(&mut area, limit), (Some(first), limit));
    let alternate_distance = with_view(&mut area, 2, |v| ai::get_distance(v, second, m.id));
    assert_eq!(check(&mut area, limit + 1), (Some(second), alternate_distance));

    // Both targets remain visible for acquisition, but neither can be hit.
    for dx in -4..=4 {
        *area.map_mut().cell_at_mut(x + dx, y + 12).unwrap() |= 1;
    }
    area.set_mon_spc_walk(JAIL_1, 0);
    assert_eq!(check(&mut area, 24), (Some(first), 24));
    world.push_rooms(&mut area);

    // The four draws select the X axis, a one-subtile offset, negative X and positive Y.
    let mut expected = Seed::from_words(0, 1);
    area.st.units[2].seed = expected.clone();
    think(&mut area, 2);
    for _ in 0..4 {
        expected.draw();
    }
    let unit = &area.st.units[2];
    assert_eq!(unit.seed, expected);
    assert_eq!((unit.mode, unit.target), (mode::WALK, None));
    assert_eq!(unit.path.last_target, (None, (x - 4) as u16, (y + 1) as u16));
    assert!(thinks(&area, 2).is_empty());
}
