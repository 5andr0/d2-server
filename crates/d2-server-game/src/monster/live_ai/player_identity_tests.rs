use super::*;
use crate::monster::ai::run_think;
use crate::preset_resources::act1_town::moor_border::room_population::PopulationStart;
use crate::preset_resources::act45::CHAOS_SANCTUARY;
use crate::world::generated::{COMMITTED_MAP_SEED, World, WorldSource};
use crate::world::host::link_population;
use crate::world::portal::UNIT_OBJECT;

const DIABLO: i32 = 243;
const BAAL_CRAB: i32 = 544;
const PLAYER: UnitId = 0;
const BOSS: UnitId = 1;
const SPAWN: SpawnSpec = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };

fn decision(area: &mut Area, name: &str, action: i32) {
    let mut boss = monster_ai(area, BOSS).clone();
    boss.id = ai_id(BOSS);
    boss.ai.arg0 = action;
    area.st.ai.calls.clear();
    with_view(area, BOSS, |v| assert!(run_think(v, &mut boss, &Default::default(), name)));
    assert_eq!(calls_of(area, B::GetPlayerUniqueId), [vec![ai_id(PLAYER) as i32]]);
}

#[test]
fn diablo_cannot_cast_at_the_player_guid_before_a_portal_exists() {
    let game = Game { clients: vec![client(0, (110, 100))], ..Game::default() };
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.ai.skills[6] = 199;
    let mut area = Area::new(rules, &game, &[player_spec(0)], &[SPAWN]);
    with_view(&mut area, BOSS, |v| assert_eq!(v.call(B::GetPlayerUniqueId, &[ai_id(PLAYER) as i32]), 0));
    area.add_object(LiveObject {
        footprint: None,
        guid: game.clients[0].guid, class: 13, pos: (103, 100), room: Some(ROOM), size_x: 1, mode: 0, is_door: true, monster_ok: false,
    });
    decision(&mut area, "ThinkDiablo", 15);
    assert!(calls_of(&area, B::GetSkillByIdAndOwner).is_empty());
}

/// Leave a clear strip east of the portal for the player and Diablo.
pub(super) fn sanctuary() -> (WorldSource, World<'static>, usize, [i32; 2]) {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let (source, stage) = WorldSource::generate_act4(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let start = PopulationStart {
        game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
        region_seed: 0x13579bdf,
        control_draw: 0x0badf00d,
        guids: [41, 17, 3],
    };
    let mut world = World::new(&source, stage, start, EXPANSION).unwrap();
    world.add_players(2);
    let mut map = world.map.take().unwrap();
    let (room, at) = (0..world.rooms.len()).find_map(|room| {
        if world.rooms[room].level != CHAOS_SANCTUARY {
            return None;
        }
        world.init_room_ex(&mut map, room).unwrap();
        let r = &world.rooms[room];
        let [x, y] = r.origin.map(|v| v * 5);
        (y + 3..y + r.size[1] * 5 - 3)
            .flat_map(|py| (x + 3..x + r.size[0] * 5 - 18).map(move |px| [px, py]))
            .find(|&[px, py]| map.check_vector(Some(room), px + 7, py, 21, 7, 0xffff) == 0)
            .map(|at| (room, at))
    }).expect("open portal location in the Sanctuary");
    world.map = Some(map);
    (source, world, room, at)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn bosses_resolve_the_field_portal_and_lose_the_object_after_closure() {
    let (source, mut world, room, at) = sanctuary();
    let mut map = world.map.take().unwrap();
    // The first live player occupies the second client slot. Both ends have the same owner.
    let mut game = Game { clients: vec![Client::default(), client(1, (110, 100))], ..Game::default() };
    let owner = 0x1234;
    game.clients[1].guid = owner;
    let cast = world.town_portal_scroll(&mut map, 1, owner, room, at).unwrap();
    let (field, town) = cast.portals.unwrap();
    world.room_base = 1000;
    let portal = world.object(field).unwrap();
    let global = world.global_room(portal.room) as u32;
    let [x, y] = portal.position;
    for (class, name) in [(BAAL_CRAB, "ThinkBaalCrab"), (DIABLO, "ThinkDiablo")] {
        let rules = source.classes.rules(class, EXPANSION).unwrap();
        let mut area = Area::new(rules, &game, &[player_spec(1)], &[SPAWN]);
        link_population(&mut world, &mut area, &mut game, &[field], &[town]);
        link_population(&mut world, &mut area, &mut game, &[], &[]);
        assert_eq!(area.st.ai.objects.len(), 1);
        with_view(&mut area, BOSS, |v| {
            let id = v.call(B::GetPlayerUniqueId, &[ai_id(PLAYER) as i32]) as u32;
            assert_eq!(id, field);
            let object = v.find_unit(u32::from(UNIT_OBJECT), id).unwrap();
            assert_eq!((v.room(object), v.position(object)), (Some(global), (x, y)));
            assert_eq!(v.find_unit(u32::from(UNIT_OBJECT), town), None);
        });
        decision(&mut area, name, 0);
        assert_eq!(calls_of(&area, B::RoomGetLevelIdFromRoom), [vec![global as i32]]);
        if class != DIABLO {
            continue;
        }
        // Isolate the action's second lookup from the weighted decision.
        decision(&mut area, name, 15);
        assert!(calls_of(&area, B::GetSkillByIdAndOwner).contains(&vec![ai_id(BOSS) as i32, 199, -1]));
        world.destroy_portal_pair(&mut map, 1);
        link_population(&mut world, &mut area, &mut game, &[], &[]);
        decision(&mut area, name, 15);
        assert!(calls_of(&area, B::GetSkillByIdAndOwner).is_empty());
        with_view(&mut area, BOSS, |v| {
            assert_eq!(v.call(B::GetPlayerUniqueId, &[ai_id(PLAYER) as i32]) as u32, field);
            assert_eq!(v.find_unit(u32::from(UNIT_OBJECT), field), None);
            v.ctx.um(PLAYER).guid = owner + 1;
            assert_eq!(v.call(B::GetPlayerUniqueId, &[ai_id(PLAYER) as i32]), 0);
        });
    }
}
