use super::*;
use crate::path::RoomGrid;
use crate::world::{
    free_coords,
    portal::{Hostility, PLAYER_SIZE, PortalOperate, RED_PORTAL, WorldObject},
};

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn anya_retries_a_missing_temple_return_then_allows_travel_both_ways() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, HARROGATH);
    let marker = world.objects.iter().find(|o| o.class == 0x1CB).unwrap().clone();
    let at = [marker.position[0] + 10, marker.position[1] + 5];
    let town = area.map().find_better_nearby_room(Some(marker.room), at[0], at[1]).unwrap();
    let betrayal = area.quests().unwrap().find(int::BETRAYAL).unwrap();
    area.quests_mut().unwrap().list[betrayal].sp.a5q4.notified_completion = true;

    // Check an unavailable level and then valid grids with isolated clear cells.
    // Neither offers a landing, even though the second search can resolve a room.
    let mut temple_rooms = Vec::new();
    for room in 0..world.rooms.len() {
        if world.rooms[room].level == NIHILATHAKS_TEMPLE {
            world.init_room_ex(area.map_mut(), room).unwrap();
            temple_rooms.push(room);
        }
    }
    assert!(!temple_rooms.is_empty());
    let mut grids = Vec::new();
    for &room in &temple_rooms {
        let grid = &mut area.map_mut().rooms[room];
        let empty = RoomGrid::new(grid.x0, grid.y0, 0, 0, false);
        grids.push((room, std::mem::replace(grid, empty)));
    }

    let is_source = |o: &&WorldObject| o.class == RED_PORTAL && o.shrine == NIHILATHAKS_TEMPLE as u8;
    let retry = |world: &World<'_>| {
        world.object_events.iter()
            .filter(|e| e.guid == marker.guid && e.kind == slot::QUEST_ACTIVATION)
            .map(|e| e.at)
            .collect::<Vec<_>>()
    };
    world.set_object_event(marker.guid, slot::QUEST_ACTIVATION, world.frame + 12);
    for held in [true, false] {
        if !held {
            for (room, original) in &grids {
                let mut blocked = original.clone();
                blocked.cells.fill(0x1c09);
                let center = (blocked.height / 2 * blocked.width + blocked.width / 2) as usize;
                blocked.cells[center] = 0;
                area.map_mut().rooms[*room] = blocked;
            }
        }
        world.portal_hold[town] = held;
        let before = world.drlg_deletes.len();
        step_object_events(&mut world, &mut area, &mut game, 12);
        let quest = &area.quests().unwrap().list[betrayal].sp.a5q4;
        assert!(quest.notified_completion && !quest.portal_spawned);
        assert_eq!(retry(&world), [world.frame + 12]);
        assert_eq!(world.objects.iter().filter(is_source).count(), 0);
        assert_eq!(world.portal_hold[town], held);
        assert!(temple_rooms.iter().all(|&room| !world.portal_hold[room]));
        assert!(world.drlg_deletes[before..].iter().any(|&(room, kind, guid)| {
            room == town && kind == qunit::OBJECT && world.object(guid).is_none() && world.object_events.iter().all(|e| e.guid != guid)
        }));
    }

    for (room, grid) in grids {
        area.map_mut().rooms[room] = grid;
    }
    step_object_events(&mut world, &mut area, &mut game, 11);
    assert_eq!(world.objects.iter().filter(is_source).count(), 0);
    step_object_events(&mut world, &mut area, &mut game, 1);
    let quest = &area.quests().unwrap().list[betrayal].sp.a5q4;
    assert!(quest.portal_spawned && !quest.notified_completion);
    assert!(retry(&world).is_empty());
    let mut sources = world.objects.iter().filter(is_source);
    let portal = sources.next().unwrap().clone();
    assert!(sources.next().is_none());
    let back = world.object(portal.pair.unwrap()).unwrap().clone();
    assert_eq!((portal.room, portal.position, portal.mode), (town, at, 1));
    assert_eq!(world.rooms[back.room].level, NIHILATHAKS_TEMPLE);
    // The temple has a clear preset landing. Only the return end gets the link flags.
    let (markers, _) = &source.level_spawn_points[&NIHILATHAKS_TEMPLE];
    assert!(markers.iter().any(|&[x, y, _]| back.position == [x * 5 + 3, y * 5 + 3]));
    assert_eq!((portal.portal_flags, back.portal_flags), (0, 3));
    assert_eq!((back.class, back.shrine, back.mode, back.pair), (RED_PORTAL, HARROGATH as u8, 2, Some(portal.guid)));
    assert!(world.portal_hold[town] && world.portal_hold[back.room]);

    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, town, at);
    for (from, to, transition) in [(&portal, &back, Some((HARROGATH, NIHILATHAKS_TEMPLE))), (&back, &portal, None)] {
        let room = game.clients[0].unit_room.unwrap() as usize;
        let outcome = world.operate_portal(
            area.map_mut(), None, 0, game.clients[0].guid, room, from.guid, 5000, Hostility::default(), &|_| None, &[], true, &mut Vec::new(),
        ).unwrap();
        let PortalOperate::Destination { room: Some(dest), mut point, entered } = outcome else { panic!("portal refused") };
        assert_eq!((dest, point, entered), (to.room, to.position, transition));
        let landing = free_coords::with_neighbour_rooms(area.map(), Some(dest), &mut point, PLAYER_SIZE, 0x1c09, false).unwrap();
        assert_eq!(world.rooms[landing].level, world.rooms[to.room].level);
        move_player(&mut area, &mut game, player, landing, point);
        assert!(world.close_after_entry(area.map_mut(), 0, from.guid).0.is_empty());
    }
}
