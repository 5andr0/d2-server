use super::*;
use crate::monster::live::combat::summon::uflag;
use crate::preset_resources::{act1_town::moor_border::room_population::PopulationStart, act45::BLOODY_FOOTHILLS};
use crate::world::generated::{COMMITTED_MAP_SEED, World, WorldSource};

const CHECK: B = B::InactiveUnitCheckDeadMonsterAtCoords;

fn room(rect: [i32; 4], near: Vec<u32>) -> LiveRoom {
    LiveRoom { rect, near, seed: Seed::initial_default(), town: false, los_draw: false, level: BLOODY_FOOTHILLS, populated: true }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn spotters_step_by_class_chain_and_stop_at_the_first_dead_catapult() {
    let data = installed();
    for (spotter, class, dx, dy, steps) in [(516, 497, 0, -15, 1), (517, 498, -20, 0, 2), (518, 499, -20, 0, 3), (519, 500, 20, 0, 2)] {
        let (x, y) = (80 + steps * dx, 80 + steps * dy);
        let monsters = [(spotter, (90, 90)), (class, (x + 5, y + 6))];
        let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(96, 90)]));
        area.replace_rooms([
            (ROOM, room([80, 80, 20, 15], if steps == 1 { vec![ROOM, 2] } else { vec![ROOM] })),
            (2, room([x, y, 20, 15], vec![2])),
        ]);
        area.st.units[2].room = Some(2);
        area.st.units[2].mode = if steps == 1 { mode::DEATH } else { mode::DEAD };
        think(&mut area, 1);
        let expected: Vec<_> = (1..=steps).map(|i| vec![ROOM as i32, 80 + i * dx, 80 + i * dy, class]).collect();
        assert_eq!(calls_of(&area, CHECK), expected, "spotter {spotter}");
        assert_eq!(area.st.units[1].mode, mode::DEATH);
        assert_eq!(monster_ai(&mut area, 1).ai.arg2, 0);
    }
}

#[test]
fn spotter_prefers_adjacent_rooms_then_act_order_and_honors_the_dead_flag() {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = 516;
    let mut catapult = rules.clone();
    catapult.class.id = 497;
    let actor = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let other = SpawnSpec { guid: 33, y: 60, room: 3, class: Some(497), ..actor };
    let mut area = Area::with_classes(rules, vec![catapult], &Game::default(), &[], &[actor, other], MonsterRegion::default());
    let target = room([80, 30, 50, 50], vec![]);
    area.set_rooms([
        (ROOM, room(RECT, vec![ROOM, 2])),
        (4, LiveRoom { level: 2, ..target.clone() }),
        (3, target.clone()),
        (2, target),
    ]);
    let check = |area: &mut Area, class| with_view(area, 0, |v| v.call(CHECK, &[ROOM as i32, 80, 30, class]));
    area.st.combat.summon.set_flag(1, uflag::ISDEAD, true);
    assert_eq!(check(&mut area, 497), 0, "the adjacent room wins even without a match");
    area.st.ai.rooms.get_mut(&ROOM).unwrap().near.clear();
    assert_eq!(check(&mut area, 497), 1, "the first containing room in this act wins");
    assert_eq!(check(&mut area, 498), 0);
    area.st.combat.summon.set_flag(1, uflag::ISDEAD, false);
    assert_eq!(check(&mut area, 497), 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn spotter_reads_only_pending_dead_catapults_at_the_retired_room_origin() {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let (source, stage) = WorldSource::generate_act5(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let start = PopulationStart { game_seed: Seed::initial_default(), region_seed: 1, control_draw: 2, guids: [0; 3] };
    let mut world = World::new(&source, stage, start, EXPANSION).unwrap();
    let mut map = world.map.take().unwrap();
    let mut rooms = world.rooms.iter().enumerate().filter(|(_, r)| r.level == BLOODY_FOOTHILLS).map(|(i, _)| i);
    let (from, to) = (rooms.next().unwrap(), rooms.next().unwrap());
    for id in [from, to] {
        world.init_room_ex(&mut map, id).unwrap();
    }
    world.clients[from] = 1;
    let [x, y] = world.rooms[to].origin.map(|tile| tile * 5);
    let [sx, sy] = world.rooms[from].origin.map(|tile| tile * 5 + 5);
    let actor = SpawnSpec { guid: 32, x: sx, y: sy, seed: (1, 666), room: from as u32, class: Some(519), creation_level: None };
    let dead = SpawnSpec { guid: 33, x: x + 5, y: y + 5, room: to as u32, class: Some(500), ..actor };
    let living = SpawnSpec { guid: 34, x: x + 10, class: Some(498), ..dead };
    let rules = |class| source.classes.rules(class, EXPANSION).unwrap();
    let mut area = Area::with_map(
        rules(519), vec![rules(500), rules(498)], &Game::default(), &[], &[actor, dead, living], MonsterRegion::default(), map,
    );
    area.st.combat.rules = Some((*world.combat).clone());
    assert_eq!(with_view(&mut area, 0, |v| v.upgrade_anim_flags(ai_id(0))), (u32::MAX, 0));
    area.st.units[1].mode = mode::DEAD;
    for sample in 1..=11 {
        world.cleanup_idle_rooms(&mut area, sample * 12).unwrap();
    }
    assert_eq!(world.population.inactive[to].len(), 2);
    let check = |area: &mut Area, x, y, class| with_view(area, 0, |v| v.call(CHECK, &[from as i32, x, y, class]));
    assert_eq!(check(&mut area, x, y, 500), 1);
    assert_eq!(check(&mut area, x + 5, y + 5, 500), 0);
    assert_eq!(check(&mut area, x, y, 498), 0);
    area.st.ai.rooms.get_mut(&(from as u32)).unwrap().level = 2;
    assert_eq!(check(&mut area, x, y, 500), 0);
    world.init_room_ex(area.map_mut(), to).unwrap();
    world.push_rooms(&mut area);
    assert_eq!(check(&mut area, x, y, 500), 1, "an allocated room can still have pending records");
    world.population.room_init(to).unwrap();
    world.push_rooms(&mut area);
    assert_eq!(world.records.len(), 2);
    assert_eq!(check(&mut area, x, y, 500), 0, "consumed records must stop matching");
}
