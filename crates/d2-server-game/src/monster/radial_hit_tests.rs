//! Dispatch the impact without advancing flight or rolling the subsequent damage.

use super::*;
use crate::path::CollisionMap;

const IMPACT: (i32, i32) = (110, 100);
const TARGET: (i32, i32) = (116, 103);

fn launch(area: &mut Area, id: i32, owner: UnitId, level: i32) -> u32 {
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.game_seed.set(Seed::from_initial(7));
    let args = skill_sor::missile_args(id, 15, level, Some(IMPACT), (120, 100));
    area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap()
}

fn encounter(id: i32, owner: UnitId) -> (Area, u32) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(1);
    let game = Game { clients: vec![client], ..Default::default() };
    let zombie = SpawnSpec { guid: ZOMBIE_GUID, x: TARGET.0, y: TARGET.1, seed: (1, 2), room: 2, class: None, creation_level: None };
    let mut map = CollisionMap::default();
    // Both acts contain the impact. Only room 2 neighbors the archer.
    map.add_room(RoomGrid::new(105, 90, 20, 20, false));
    map.add_room(RoomGrid::new(85, 90, 20, 20, false));
    map.add_room(RoomGrid::new(105, 90, 20, 20, false));
    map.add_room(RoomGrid::new(190, 90, 20, 20, false));
    map.room_acts = vec![0, 1, 1, 1];
    map.adjacent = vec![vec![0], vec![1, 2], vec![2, 1], vec![3]];
    let mut area = Area::with_map(monster_rules(1, [8; 3]), vec![], &game, &[archer_spec()], &[zombie], Default::default(), map);
    let guid = launch(&mut area, id, owner, 6);
    assert_eq!(area.st.combat.flights[&guid].room, Some(2));
    (area, guid)
}

fn no_children(area: &mut Area, guid: u32, target: Option<UnitId>, result: u32) {
    let seed = area.st.combat.game_seed.read();
    let parent = area.st.combat.flights[&guid].seed.clone();
    let events = area.st.combat.events.len();
    assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, target)), Some(result));
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!(area.st.combat.game_seed.read(), seed);
    assert_eq!(area.st.combat.flights[&guid].seed, parent);
    assert_eq!(area.st.combat.events.len(), events);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_clouds_keep_ring_order_speed_lifetime_and_seeds() {
    const OUTER: [(i32, i32); 8] = [(0, 2), (2, 2), (2, 0), (2, -2), (0, -2), (-2, -2), (-2, 0), (-2, 2)];
    const INNER: [(i32, i32); 15] = [
        (1, 2), (2, 2), (2, 1), (2, 0), (2, -1), (2, -2), (1, -2), (0, -2),
        (-1, -2), (-2, -2), (-2, -1), (-2, 0), (-2, 1), (-2, 2), (-1, 2),
    ];
    // The potions add three nine-frame loops. The directional burst adds level minus one.
    for (id, function, cloud, count, frames) in [(47, 2, 222, 8, 87), (48, 2, 223, 16, 87), (49, 2, 224, 23, 87), (239, 25, 222, 8, 105)] {
        let row = &shared().rules.missiles[id as usize];
        assert_eq!((row.srv_hit_func, row.hit_sub_missile[0]), (function, cloud));
        for (target, at) in [(None, IMPACT), (Some(1), TARGET)] {
            let (mut area, guid) = encounter(id, 0);
            let mut game = area.st.combat.game_seed.read();
            let parent = area.st.combat.flights[&guid].seed.clone();
            assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, target)), Some(3));
            let combat = &area.st.combat;
            assert_eq!(combat.missile_counter, guid + count);
            assert_eq!(combat.flights[&guid].seed, parent);
            for i in 0..count as usize {
                let f = &combat.flights[&(guid + 1 + i as u32)];
                let ((dx, dy), speed) = if i < 8 {
                    (OUTER[i], 192)
                } else {
                    let stride = if id == 48 { 2 } else { 1 };
                    (INNER[(i - 8) * stride], 384)
                };
                let aim = (at.0 + dx, at.1 + dy);
                assert_eq!((f.owner, f.missile, f.skill, f.level), (0, cloud as usize, 15, 6));
                assert_eq!((f.room, f.fixed, f.sp1), (Some(2), center(at), aim));
                assert_eq!((f.target, f.direction, f.velocity), (None, direction(at, aim), speed));
                assert_eq!((f.total, f.remaining, f.activation), (frames, frames, frames));
                assert_eq!(f.unit_flags & 2, 0);
                assert_eq!(f.seed, game.fork());
            }
            assert_eq!(combat.game_seed.read(), game);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missing_owners_change_only_the_directional_hit_result() {
    for (id, result) in [(47, 3), (239, 1)] {
        let (mut area, guid) = encounter(id, 0);
        area.remove_player(0);
        no_children(&mut area, guid, Some(1), result);

        let (mut area, guid) = encounter(id, 1);
        area.st.combat.summon.freed.insert(1);
        no_children(&mut area, guid, None, result);

        let mut area = area_with_zombie();
        let guid = launch(&mut area, id, 1, 1);
        area.st.units[1].mode = mode::DEAD;
        assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, None)), Some(3));
        assert_eq!(area.st.combat.missile_counter, guid + 8);
        // The dead monster's logical room 1 shares the standalone area's only grid.
        let first = &area.st.combat.flights[&(guid + 1)];
        assert_eq!((first.owner, first.room, first.total), (1, Some(0), if id == 239 { 60 } else { 87 }));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn only_the_current_owner_neighborhood_can_supply_the_impact_room() {
    for id in [49, 239] {
        let (mut area, guid) = encounter(id, 0);
        area.map_mut().adjacent[1].clear();
        no_children(&mut area, guid, None, 3);
        area.relocate_player_to_room(0, 200, 100, Some(3));
        no_children(&mut area, guid, Some(1), 3);
        area.st.units[0].sync_player_room(None);
        no_children(&mut area, guid, None, 3);
        area.relocate_player_to_room(0, 108, 100, Some(0));
        assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, None)), Some(3));
        assert_eq!(area.st.combat.flights[&guid].room, Some(2));
        assert_eq!(area.st.combat.flights[&(guid + 1)].room, Some(0));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn rejected_contact_and_missing_child_rows_never_allocate() {
    for id in [47, 239] {
        // A valid parent cell cannot substitute for an unreachable target cell.
        let (mut area, guid) = encounter(id, 1);
        area.relocate_player_to_room(0, 200, 100, Some(3));
        no_children(&mut area, guid, Some(0), 3);
        let seed = area.st.combat.game_seed.read();
        let parent = area.st.combat.flights[&guid].seed.clone();
        // The owner starts as the last contact, so this never reaches hit dispatch.
        assert_eq!(area.with_ctx(|ctx| ctx.hits(guid, Some(1), false)), (1, false));
        assert_eq!(area.st.combat.game_seed.read(), seed);
        assert_eq!(area.st.combat.missile_counter, guid);
        assert_eq!(area.st.combat.flights[&guid].seed, parent);

        area.st.combat.rules.as_mut().unwrap().missiles[id as usize].hit_sub_missile[0] = -1;
        no_children(&mut area, guid, None, if id == 239 { 1 } else { 3 });
        area.st.combat.rules.as_mut().unwrap().missiles[id as usize].hit_sub_missile[0] = i16::MAX as i32;
        no_children(&mut area, guid, None, 3);
    }
}
