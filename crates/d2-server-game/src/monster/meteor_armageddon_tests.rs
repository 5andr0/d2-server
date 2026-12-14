//! Separate the controller's damage roll from the game seed spent on each accepted fire.

use super::*;
use crate::path::CollisionMap;

const IMPACT: (i32, i32) = (110, 100);
const CONTROLLERS: [(i32, UnitId); 5] = [(101, 0), (133, 1), (422, 1), (577, 0), (670, 1)];
const METEOR: [(i32, i32); 18] = [
    (2, -2), (-2, -2), (0, 2), (0, 5), (-3, 3), (0, 3), (3, 3), (-1, 2), (1, 1),
    (-1, -1), (2, -1), (-4, -2), (-3, -2), (-1, -3), (0, -4), (1, -3), (3, -3), (4, -2),
];

fn launch(id: i32, owner: UnitId) -> (Area, u32) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    // Both acts have a victim one cell west of impact. The original act splits at the center.
    let zombies = [0, 2].map(|room| SpawnSpec {
        guid: ZOMBIE_GUID + room, x: 109, y: 100, seed: (1, 2), room, class: None, creation_level: None,
    });
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(90, 90, 20, 20, false));
    map.add_room(RoomGrid::new(110, 90, 20, 20, false));
    map.add_room(RoomGrid::new(90, 90, 40, 20, false));
    map.add_room(RoomGrid::new(150, 90, 20, 20, false));
    map.room_acts = vec![0, 0, 1, 0];
    map.adjacent = vec![vec![0, 1], vec![1, 0], vec![2], vec![3]];
    let mut area = Area::with_map(monster_rules(1, [100; 3]), vec![], &game, &[archer_spec()], &zombies, Default::default(), map);
    area.st.map_rooms = true;
    area.st.rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    let rules = &shared().rules;
    let row = &rules.missiles[id as usize];
    assert_eq!(row.srv_hit_func, if matches!(id, 101 | 133 | 422) { 14 } else { 56 });
    assert!(row.hit_sub_missile[0] >= 0);
    area.st.combat.rules = Some(rules.clone());
    area.st.combat.game_seed.set(Seed::from_initial(7));
    let args = MissileArgs {
        frames: Some(1), velocity: Some(0),
        ..skill_sor::missile_args(id, row.skill.max(0), 1, Some(IMPACT), IMPACT)
    };
    let guid = area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
    let parent = area.st.combat.flights.get_mut(&guid).unwrap();
    assert_eq!(parent.room, Some(1));
    // Give every variant the same single, nonlethal fire roll.
    parent.stats = [(cstat::FIREMINDAM, 512), (cstat::FIREMAXDAM, 768)].into();
    (area, guid)
}

fn life(area: &Area) -> [i32; 2] {
    [1usize, 2].map(|id| area.st.units[id].stat(stat::HITPOINTS))
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn departed_players_and_freed_monsters_stop_before_damage_or_fire() {
    for (id, owner) in CONTROLLERS {
        let (mut area, guid) = launch(id, owner);
        if owner == 0 {
            area.remove_player(0);
        } else {
            area.free_server_unit(owner);
        }
        let hp = life(&area);
        let game = area.st.combat.game_seed.read();
        let seed = area.st.combat.flights[&guid].seed.clone();
        area.st.combat.events.clear();
        // Inspect the callback directly while the parent seed is still observable.
        assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, None)), Some(1));
        assert_eq!(area.st.combat.flights[&guid].seed, seed);
        area.with_ctx(|ctx| ctx.missile_step(guid));
        assert!(area.st.combat.flights.is_empty());
        assert_eq!(area.st.combat.events, [MissileEvent::Retire {
            frame: area.st.frame, guid, cell: IMPACT, why: Retire::Expired,
        }]);
        assert_eq!(life(&area), hp);
        assert_eq!(area.st.combat.missile_counter, guid);
        assert_eq!(area.st.combat.game_seed.read(), game);
    }
}

fn impact(area: &mut Area, guid: u32, victim: Option<usize>, offsets: &[(i32, i32)]) {
    let mut hp = life(area);
    let mut seed = area.st.combat.flights[&guid].seed.clone();
    let fire = 512 + seed.draw_below(256) as i32;
    if let Some(id) = victim {
        hp[id - 1] -= fire;
    }
    let mut game = area.st.combat.game_seed.read();
    assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, None)), Some(1));
    assert_eq!(life(area), hp);
    let combat = &area.st.combat;
    let parent = &combat.flights[&guid];
    assert_eq!(parent.seed, seed);
    assert_eq!(parent.room, Some(1));
    assert_eq!(combat.missile_counter, guid + offsets.len() as u32);
    let sub = shared().rules.missiles[parent.missile].hit_sub_missile[0] as usize;
    for (i, &(dx, dy)) in offsets.iter().enumerate() {
        let child = &combat.flights[&(guid + 1 + i as u32)];
        let room = if area.st.units[parent.owner as usize].room == Some(2) { 2 } else { usize::from(dx >= 0) };
        assert_eq!((child.owner, child.missile, child.room), (parent.owner, sub, Some(room)));
        assert_eq!(cell(child.fixed), (IMPACT.0 + dx, IMPACT.1 + dy));
        assert_eq!(child.seed, game.fork());
    }
    assert_eq!(combat.game_seed.read(), game);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dead_registered_owners_still_roll_and_create_fire() {
    for (id, owner) in CONTROLLERS {
        let (mut area, guid) = launch(id, owner);
        area.st.units[owner as usize].mode = if owner == 0 { pmode::DEAD } else { mode::DEAD };
        let offsets: &[(i32, i32)] = if matches!(id, 577 | 670) { &[(0, 0)] } else { &METEOR };
        impact(&mut area, guid, (owner == 0).then_some(1), offsets);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn teleport_changes_victims_and_fire_rooms_without_suppressing_the_roll() {
    for id in [101, 577] {
        let (mut area, guid) = launch(id, 0);
        area.st.units[0].sync_player_room(None);
        impact(&mut area, guid, None, &[]);

        let (mut area, guid) = launch(id, 0);
        area.relocate_player_to_room(0, 160, 100, Some(3));
        impact(&mut area, guid, None, &[]);

        let (mut area, guid) = launch(id, 0);
        area.relocate_player_to_room(0, 100, 100, Some(2));
        impact(&mut area, guid, Some(2), if id == 101 { &METEOR } else { &[(0, 0)] });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unreachable_center_keeps_nearby_damage_and_only_the_western_fires() {
    let west: Vec<_> = METEOR.into_iter().filter(|&(dx, _)| dx < 0).collect();
    for id in [101, 577] {
        let (mut area, guid) = launch(id, 0);
        area.map_mut().adjacent[0] = vec![0];
        impact(&mut area, guid, Some(1), if id == 101 { &west } else { &[] });
    }
}
