use super::*;
use crate::monster::live::combat::mon_skill;
use crate::world::host::link_population;
use crate::world::portal::TOWN_PORTAL;

const DIABLO: i32 = 243;
const PRISON: i32 = 199;
const BOSS: UnitId = 1;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn diablo_chooses_the_field_portal_and_casts_prison_around_it() {
    let (source, mut world, room, at) = player_identity::sanctuary();
    let mut map = world.map.take().unwrap();
    let mut player = client(0, (at[0] + 5, at[1]));
    player.room = Some(room as u32);
    let (field, town) = world.town_portal_scroll(&mut map, 0, player.guid, room, at).unwrap().portals.unwrap();
    let [x, y] = world.object(field).unwrap().position;
    let mut game = Game { clients: vec![player], ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: x + 15, y, seed: (1, 666), room: room as u32, class: Some(DIABLO), creation_level: None };
    let rules = source.classes.rules(DIABLO, EXPANSION).unwrap();
    let pieces = (340..=343).map(|class| source.classes.rules(class, EXPANSION).unwrap()).collect();
    let mut area = Area::with_map(rules, pieces, &game, &[player_spec(0)], &[spawn], world.region(), map);
    let (stats, rows) = source.classes.spawn_tables().unwrap();
    area.set_monstats(stats, rows);
    area.st.combat.rules = Some((*world.combat).clone());
    mon_skill::init_spawned_skills(&mut area.st);
    world.push_rooms(&mut area);
    link_population(&mut world, &mut area, &mut game, &[field], &[town]);

    // Already alerted, one player at range, clear line of sight. The portal adds
    // the final 15 to the other actions' combined weight of 85.
    let boss = monster_ai(&mut area, BOSS);
    boss.ai.set(0x10);
    assert_eq!(boss.ai.arg0, 0);
    area.st.units[BOSS as usize].seed = Seed::from_words(0, 99);
    think(&mut area, BOSS);
    assert_eq!(thinks(&area, BOSS), ["ThinkDiablo"]);
    assert_eq!(calls_of(&area, B::GetPlayerUniqueId), [vec![ai_id(0) as i32], vec![ai_id(0) as i32]]);
    assert_eq!(
        calls_of(&area, B::MonsterSpawnPredefinedAtUnit),
        [vec![room as i32, 0, 0, ai_id(0) as i32, 340, 1], vec![room as i32, 0, 0, OBJECT_BASE as i32, 340, 1]]
    );
    assert_eq!(area.st.units.len(), 2);
    let caster = &area.st.units[BOSS as usize];
    assert_eq!(area.st.combat.current_skill.get(&BOSS), Some(&PRISON));
    assert_eq!(caster.target, None);
    assert_eq!(caster.path.dynamic.as_ref().unwrap().target, [field as u16, 2]);

    area.with_ctx(|ctx| ctx.mode_update(BOSS));
    assert_eq!(area.st.units.len(), 6);
    for (class, dx, dy) in [(340, 1, 1), (341, 1, -1), (342, -1, -1), (343, -1, 1)] {
        let piece = area.st.units.iter().find(|u| u.class_id == class).unwrap();
        assert_eq!((piece.room, piece.pos), (Some(room as u32), (x + dx, y + dy)));
    }

    // A cached path cannot substitute for a portal that has since closed.
    world.destroy_portal_pair(area.map_mut(), 0);
    link_population(&mut world, &mut area, &mut game, &[], &[]);
    assert!(!area.with_ctx(|ctx| ctx.mon_do(BOSS, PRISON, 1)));
    assert_eq!(area.st.units.len(), 6);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn prison_validation_stops_at_the_first_unplaceable_segment() {
    let data = installed();
    let mut area = data.area(Fixture::new(EXPANSION, &[(DIABLO, (100, 100))], &[(110, 100)]));
    let portal = area.add_object(LiveObject {
        footprint: None,
        guid: 42, class: TOWN_PORTAL, pos: (RECT[0], 100), room: Some(ROOM), size_x: 1, mode: 1, is_door: false, monster_ok: false,
    });
    let mut seed = area.st.ai.rooms[&ROOM].seed.clone();
    with_view(&mut area, BOSS, |v| {
        let mut probe = |target: UnitId, class| v.call(B::MonsterSpawnPredefinedAtUnit, &[ROOM as i32, 0, 0, target as i32, class, 1]);
        assert_eq!(probe(ai_id(0), 341), 0);
        assert_eq!(probe(portal + 1, 340), 0);
        assert_eq!(probe(ai_id(0), 340), 1);
        assert_eq!(probe(portal, 340), 0);
    });
    // Four checks around the player. The portal's third offset leaves the room.
    for _ in 0..(4 + 3) * 3 {
        seed.draw();
    }
    assert_eq!(area.st.ai.rooms[&ROOM].seed, seed);
    assert_eq!(area.st.units.len(), 2);
}
