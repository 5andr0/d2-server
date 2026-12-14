//! A failed return lookup can retire a red portal before its opening animation finishes.

use std::sync::Arc;

use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

use super::super::itemtail_tests::messages;
use super::{LiveWorld, admit_pair, player, step};
use crate::{
    object_timers::slot,
    path::RoomGrid,
    preset_resources::act45::FRIGID_HIGHLANDS,
    quest::{qs, real},
    world::{generated::COMMITTED_MAP_SEED, host::link_objects, portal::{RED_PORTAL, TOWN_PORTAL, UNIT_OBJECT}},
};

const ABADDON: i32 = 125;

// Make a synthetic chain of three rooms. The free-space search walks through the
// middle room, but the original spawn room cannot resolve the final coordinates.
// Blocking every cell instead would exhaust the search and leave the source alive.
fn break_return_lookup(world: &mut LiveWorld, start: usize) {
    let act = &mut world.acts[4].as_mut().unwrap().world;
    let [x, y] = act.population.spawn_position(start, false).unwrap().map(|v| v * 5 + 3);
    let mut others = (0..act.rooms.len()).filter(|&i| i != start && act.rooms[i].level == ABADDON);
    let (middle, end) = (others.next().unwrap(), others.next().unwrap());
    world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 4, |map| {
        // A one-cell-high start leaves the first ring's last successful lookup
        // in the middle room. The next ring can then reach the end room.
        map.rooms[start] = RoomGrid::new(x - 1, y, 2, 1, false);
        map.rooms[middle] = RoomGrid::new(x + 1, y - 1, 1, 3, false);
        map.rooms[end] = RoomGrid::new(x + 2, y - 1, 3, 3, false);
        map.rooms[start].cells.fill(1);
        map.rooms[middle].cells.fill(1);
        map.adjacent[start] = vec![start, middle];
        map.adjacent[middle] = vec![start, middle, end];
        map.adjacent[end] = vec![middle, end];
        assert_eq!(act.init_level(map, ABADDON, 0xb, 3).unwrap(), None);
    });
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn failed_highlands_links_cancel_timers_and_remove_newest_first_for_both_viewers() {
    let mut host = player(1, b"Host", 0);
    let mut observer = player(2, b"Observer", 0);
    for player in [&mut host, &mut observer] {
        player.act = 4;
        player.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
    }
    let (mut world, peers) = admit_pair(host, observer, COMMITTED_MAP_SEED);
    for seat in 0..2 {
        world.host_init_level(seat, FRIGID_HIGHLANDS, 0xd).unwrap();
    }
    step(&mut world);
    let act = &mut world.acts[4].as_mut().unwrap().world;
    let room = world.game.clients[0].adjacent_rooms.iter()
        .filter(|r| world.game.clients[1].adjacent_rooms.contains(r))
        .filter_map(|&r| act.local_room(r as usize))
        .find(|&r| act.rooms[r].level == FRIGID_HIGHLANDS && !act.portal_hold[r])
        .expect("an unheld Highlands room visible to both players");
    let [x, y] = act.rooms[room].origin.map(|v| v * 5 + 3);
    let (start, sources, live) = world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 4, |map| {
        // Use the room center as the fixed starting point for the collision fixture.
        Arc::make_mut(&mut act.population.level_positions)[ABADDON as usize] = 0;
        let start = act.act_spawn_room(map, ABADDON, 0xb).unwrap();
        let sources = [0, 5].map(|dx| act.create_object(map, RED_PORTAL, [x + dx, y], room, 0).unwrap());
        let live = act.create_object(map, TOWN_PORTAL, [x + 10, y], room, 2).unwrap();
        (start, sources, live)
    });
    // Let both clients see the sources one frame before the two link attempts.
    for guid in sources {
        let link = act.object_events.iter_mut().find(|e| e.guid == guid && e.kind == slot::RED_PORTAL).unwrap();
        assert_eq!(link.at, world.game.frame + 1);
        link.at += 1;
    }
    link_objects(act, &mut world.game, &[sources[0], sources[1], live]);
    step(&mut world);
    for peer in peers {
        let sent = messages(&mut world, peer);
        for guid in sources {
            assert!(sent.iter().any(|m| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == guid)));
        }
    }

    break_return_lookup(&mut world, start);
    let act = &mut world.acts[4].as_mut().unwrap().world;
    for guid in sources {
        assert!(act.object_events.iter().any(|e| e.guid == guid && e.kind == slot::OPEN && e.at > world.game.frame + 1));
        act.change_object_mode(guid, 1);
    }
    act.change_object_mode(live, 1);
    let holds = act.portal_hold.clone();
    assert!(!holds[room]);
    step(&mut world);
    let act = &world.act_slot(4).world;
    for guid in sources {
        assert!(act.object(guid).is_none());
        assert!(act.object_events.iter().all(|e| e.guid != guid));
        assert!(act.objects.iter().all(|o| o.pair != Some(guid)));
    }
    for (i, r) in act.rooms.iter().enumerate() {
        if i == room || r.level == ABADDON {
            assert_eq!(act.portal_hold[i], holds[i]);
        }
    }
    for peer in peers {
        let sent = messages(&mut world, peer);
        let order: Vec<_> = sent.iter().filter_map(|m| match m {
            ServerMessage::RemoveUnit(u) if u.unit_type == UNIT_OBJECT && sources.contains(&u.unit_id) => Some((0x0a, u.unit_id)),
            ServerMessage::Cast(CastPacket::ObjectState { unit_type: UNIT_OBJECT, unit_id, .. })
                if *unit_id == live || sources.contains(unit_id) => Some((0x0e, *unit_id)),
            ServerMessage::WorldObject(o) if sources.contains(&o.unit_id) => Some((0x51, o.unit_id)),
            ServerMessage::TownPortalState(p) if sources.contains(&p.unit_id) => Some((0x60, p.unit_id)),
            ServerMessage::PortalOwner(p) if sources.contains(&p.portal_id) => Some((0x82, p.portal_id)),
            _ => None,
        }).collect();
        assert_eq!(order, [(0x0a, sources[1]), (0x0a, sources[0]), (0x0e, live)]);
    }
}
