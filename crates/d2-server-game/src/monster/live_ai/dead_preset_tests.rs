//! Follow a generated Temple body from population to its first modifier event or room retirement.

use super::*;
use crate::monster::live::{
    EVENT_AI_THINK, MonsterTraits,
    combat::{summon::{EVENT_UMOD, montype}, umod::UmodPhase},
    inactive::{SaveRules, type_flag},
};
use crate::path::{COLLIDE_MONSTER, COLLIDE_WALL, PATTERN_SMALL_NO_PRESENCE};
use crate::preset_resources::{
    act1_town::moor_border::room_population::{MONSTER, PopulationHook, PopulationStart, SpawnSource},
    act45::NIHILATHAKS_TEMPLE,
};
use crate::unit_timers::TimerFamily::Monster;
use crate::world::generated::{COMMITTED_MAP_SEED, World, WorldSource};

const HORDE: i32 = 0x1b6;
const CORPSE: u16 = 0x8000;

fn deadlines(area: &Area, id: UnitId, kind: u8) -> Vec<u32> {
    area.timers.pending_delayed(Monster)
        .filter_map(|(frame, t)| (t.unit == id && t.kind == kind).then_some(frame as u32))
        .collect()
}

fn check_body(area: &Area, id: UnitId) {
    let u = &area.st.units[id as usize];
    assert_eq!((u.mode, u.ai.as_ref().unwrap().mode), (mode::DEAD, mode::DEAD));
    assert!(u.resurrect);
    assert_eq!(area.st.combat.summon.umods[&id], [34]);
    let path = u.path.dynamic.as_ref().unwrap();
    assert_eq!((path.collision_pattern, path.collision_flag), (PATTERN_SMALL_NO_PRESENCE, CORPSE));
    let cell = area.map().cell(path.room, u.pos.0, u.pos.1).unwrap();
    assert_eq!(cell & (COLLIDE_MONSTER | CORPSE), CORPSE);
    assert!(deadlines(area, id, EVENT_AI_THINK).is_empty());
}

fn temple() -> (World<'static>, Area, Game, SpawnSpec, u32) {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let (source, stage) = WorldSource::generate_act5(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let start = PopulationStart {
        game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
        region_seed: 0x13579bdf, control_draw: 0x0badf00d, guids: [41, 17, 3],
    };
    let mut world = World::new(&source, stage, start, EXPANSION).unwrap();
    let mut map = world.map.take().unwrap();
    for room in world.town_count..world.rooms.len() {
        if world.rooms[room].level == NIHILATHAKS_TEMPLE {
            world.init_room_ex(&mut map, room).unwrap();
        }
    }
    let spawns = world.init_new_rooms(&mut map).unwrap();
    let code = (world.population.monstats_len() + world.population.boss_flags.len()) as i32 + 0x20;
    let body = world.population.units.iter().find(|u| {
        u.kind == MONSTER && u.class == HORDE && world.rooms[u.room].level == NIHILATHAKS_TEMPLE
            && u.monster.as_ref().unwrap().source == SpawnSource::Preset
            && world.population.stage.rooms[u.room - world.town_count].preset_units().iter()
                .any(|&[kind, class, ..]| kind == MONSTER && class == code)
    }).expect("generated Temple MonPlace 32");
    assert_eq!(body.mode, mode::DEAD as i32);
    let spawn = *spawns.iter().find(|s| s.guid == body.guid as u32).unwrap();
    let traits = std::mem::take(&mut world.spawn_traits).into_iter().find(|t| t.guid == spawn.guid).unwrap();
    assert_eq!(spawn.seed, body.initial_seed.words());
    assert_eq!(traits.mode, Some(mode::DEAD as i32));
    assert!(traits.umod_inits.is_empty());

    // Isolate this placement so the other bodies cannot wake during the retry.
    let game = Game { frame: 17, clients: vec![Client { room: Some(spawn.room), ..Default::default() }], ..Default::default() };
    let rules = source.classes.rules(HORDE, EXPANSION).unwrap();
    let mut area = Area::with_map(rules, vec![], &game, &[], &[], world.region(), map);
    area.set_level_regions(world.level_regions());
    area.st.combat.rules = Some((*world.combat).clone());
    let (table, rows) = source.classes.spawn_tables().unwrap();
    area.set_monstats(table, rows);
    world.push_rooms(&mut area);
    let game_seed = world.population.game_seed.words();
    let room_seed = area.ai_ext().rooms[&spawn.room].seed.words();
    area.add_spawns(&game, &[spawn], 1);
    let before = &area.st.units[0];
    let appearance = (before.stat(stat::HITPOINTS), before.components);
    let mut expected = before.seed.clone();
    for _ in 0..traits.group_draws {
        expected.draw();
    }
    let delay = 250 + expected.draw() % 50;
    assert_eq!(body.seed.words(), expected.words());
    assert_eq!(traits.seed, Some(expected.words()));
    assert!(traits.hooks.contains(&PopulationHook::Event(EVENT_UMOD, delay)));
    area.apply_monster_traits(&[traits]);
    check_body(&area, 0);
    let live = &area.st.units[0];
    assert_eq!((live.stat(stat::HITPOINTS), live.components), appearance);
    assert_eq!(live.seed.words(), expected.words());
    assert_eq!(live.ai.as_ref().unwrap().seed.words(), expected.words());
    assert_eq!(area.ai_ext().rooms[&spawn.room].seed.words(), room_seed);
    assert_eq!(world.population.game_seed.words(), game_seed);
    let due = game.frame + delay;
    assert_eq!(deadlines(&area, 0, EVENT_UMOD), [due]);
    (world, area, game, spawn, due)
}

#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn temple_body_keeps_the_delay_draw_and_retries_only_when_blocked() {
    for blocked in [false, true] {
        let (_, mut area, _, spawn, mut due) = temple();
        let room = Some(spawn.room as usize);
        assert_eq!(area.map().block_all_type(room, spawn.x, spawn.y, 1, 0x3c01), 0);
        if blocked {
            let seed = area.st.units[0].seed.words();
            area.map_mut().add_width(room, spawn.x, spawn.y, 1, COLLIDE_WALL);
            area.st.frame = due;
            area.dispatch_timer_families(due as i32, &[Monster]);
            check_body(&area, 0);
            assert_eq!(area.st.units[0].seed.words(), seed);
            due += 1 + 10 * area.st.rules.ai.aip[0][0] as u32;
            assert_eq!(deadlines(&area, 0, EVENT_UMOD), [due]);
            area.map_mut().remove_width(room, spawn.x, spawn.y, 1, COLLIDE_WALL);
        }
        area.st.frame = due;
        area.dispatch_timer_families(due as i32, &[Monster]);
        let u = &area.st.units[0];
        assert_eq!(u.mode, mode::SKILL1);
        assert_eq!(u.ai.as_ref().unwrap().ai.arg0, 1);
        assert_eq!(u.stat(stat::HITPOINTS), u.stat(stat::MAXHP));
        assert_eq!(u.path.dynamic.as_ref().unwrap().collision_flag, COLLIDE_MONSTER);
        assert!(deadlines(&area, 0, EVENT_UMOD).is_empty());
        assert_eq!(deadlines(&area, 0, EVENT_AI_THINK), [due + 51]);
    }
}

#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn occupied_temple_restore_keeps_the_body_without_replaying_the_delay() {
    let (mut world, mut area, mut game, spawn, _) = temple();
    let room = spawn.room as usize;
    // The room's first retirement draw is divisible by three, retaining this corpse.
    area.st.ai.rooms.get_mut(&spawn.room).unwrap().seed = Seed::from_words(0, 3);
    for sample in 1..=11 {
        world.cleanup_idle_rooms(&mut area, sample * 12).unwrap();
    }
    let saved = world.population.inactive[room].iter().find(|s| s.guid as u32 == spawn.guid).unwrap();
    assert_eq!(saved.type_flags & type_flag::DEAD, type_flag::DEAD);
    assert_eq!(saved.umods[0], 34);
    assert!(deadlines(&area, 0, EVENT_UMOD).is_empty());
    world.init_room_ex(area.map_mut(), room).unwrap();
    world.clients[room] = 1;
    let spawns = world.init_new_rooms(area.map_mut()).unwrap();
    let restored = *spawns.iter().find(|s| s.guid == spawn.guid).unwrap();
    let traits = world.spawn_traits.iter().find(|t| t.guid == spawn.guid).unwrap();
    assert_eq!(traits.mode, Some(mode::DEAD as i32));
    assert_eq!(traits.seed, None);
    assert!(!traits.hooks.iter().any(|h| matches!(h, PopulationHook::Event(EVENT_UMOD, _))));
    world.push_rooms(&mut area);
    game.clients[0].room = Some(restored.room);
    area.st.frame = 150;
    area.add_spawns(&game, &[restored], 1);
    let seed = area.st.units[1].seed.words();
    area.apply_monster_traits(std::slice::from_ref(traits));
    assert!(deadlines(&area, 1, EVENT_AI_THINK).is_empty());
    let record = world.restored.iter().find(|r| r.guid == spawn.guid).unwrap();
    area.restore_monster(record, &|_| true);
    check_body(&area, 1);
    assert_eq!(area.st.units[1].seed.words(), seed);
    assert_eq!(area.st.units[1].ai.as_ref().unwrap().seed.words(), seed);
    assert!(deadlines(&area, 1, EVENT_UMOD).is_empty());
}

#[test]
fn direct_restore_respects_dead_collision_and_pack_spawn_modes() {
    let game = Game { clients: vec![Client { room: Some(0), ..Default::default() }], ..Default::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    let save = SaveRules { save_monsters: true, restore: 2 };
    for (kind, expected) in [(0, mode::DEAD), (1 | montype::UNIQUE, mode::NEUTRAL), (montype::MINION, mode::NEUTRAL)] {
        let mut rules = crate::monster::live_tests::fixture_rules();
        rules.class.flags2 |= 1 << crate::monster::tables::flag::DEAD_COL;
        let mut area = Area::new(rules, &game, &[], &[spawn]);
        area.st.units[0].mode = mode::DEAD;
        area.st.combat.summon.mon_type.insert(0, kind);
        let record = area.save_or_free_monster(0, &save, &mut || 0).unwrap();
        assert!(record.dead);
        area.add_spawns(&game, &[spawn], 1);
        area.restore_monster(&record, &|_| true);
        let u = &area.st.units[1];
        assert_eq!(u.mode, expected);
        assert_eq!(u.path.dynamic.as_ref().unwrap().collision_flag, COLLIDE_MONSTER);
        assert_eq!(area.map().cell(Some(0), 100, 100).unwrap() & (COLLIDE_MONSTER | CORPSE), COLLIDE_MONSTER);
        assert_eq!(deadlines(&area, 1, EVENT_AI_THINK).is_empty(), expected == mode::DEAD);
    }
}

#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn ordinary_horde_rolls_on_death_and_a_unique_body_cannot_revive() {
    let data = installed();
    let mut area = data.area(Fixture::new(EXPANSION, &[(HORDE, (100, 100))], &[]));
    area.apply_monster_traits(&[MonsterTraits {
        guid: 0x20, umods: vec![34], mode: Some(mode::NEUTRAL as i32), ..Default::default()
    }]);
    assert!(!deadlines(&area, 0, EVENT_AI_THINK).is_empty());
    assert!(deadlines(&area, 0, EVENT_UMOD).is_empty());
    let mut expected = area.st.units[0].seed.clone();
    let success = (expected.draw() % 100) < area.st.rules.ai.aip[7][0] as u32;
    area.with_ctx(|ctx| {
        ctx.um(0).mode = mode::DEATH;
        ctx.umod_dispatch(0, UmodPhase::ModeChange);
    });
    assert_eq!(area.st.units[0].seed.words(), expected.words());
    let delay = 1 + 10 * area.st.rules.ai.aip[0][0] as u32;
    assert_eq!(deadlines(&area, 0, EVENT_UMOD), if success { vec![delay] } else { vec![] });

    let mut area = data.area(Fixture::new(EXPANSION, &[(HORDE, (100, 100))], &[]));
    area.apply_monster_traits(&[MonsterTraits {
        guid: 0x20, umods: vec![34], mode: Some(mode::DEAD as i32), monster_type: montype::UNIQUE,
        hooks: vec![PopulationHook::Event(EVENT_UMOD, 250)], ..Default::default()
    }]);
    area.st.frame = 250;
    area.dispatch_timer_families(250, &[Monster]);
    assert_eq!(area.st.units[0].mode, mode::DEAD);
    assert!(deadlines(&area, 0, EVENT_AI_THINK).is_empty());
    assert!(deadlines(&area, 0, EVENT_UMOD).is_empty());
}
