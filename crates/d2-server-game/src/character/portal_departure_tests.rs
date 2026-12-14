//! A town portal belongs to the player until actual departure, including after act travel.

use d2_gs::{d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}, skill_casts::CastPacket};

use super::super::{PLAYER_UNIT_TYPE, itemtail_tests::{carried, messages}, operate_world_object, relocate};
use super::{ConnectionId, LiveWorld, Peer, PeerIdentity, STATE_IN_GAME, player, step, two_players, walk_pos};
use crate::{
    egress::frame,
    item::{generate::mode, pickup::PAGE_INVENTORY},
    multi_peer::LiveDeparture,
    world::{generated::LUT_GHOLEIN, host::flush_object_updates, portal::{RED_PORTAL, TOWN_PORTAL, UNIT_OBJECT}, warp_tile::UNIT_WARP},
};

const COLD_PLAINS: i32 = 3;

fn join(world: &mut LiveWorld, peer: Peer, guid: u32, name: &[u8]) {
    let hero = player(guid, name, 0);
    world.admit(peer, hero.client.clone(), &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients.last_mut().unwrap().connection_state = STATE_IN_GAME;
}

fn cast(world: &mut LiveWorld, peer: Peer) -> [u32; 2] {
    let seat = world.index(peer).unwrap();
    let loot = world.area.st.loot.as_mut().unwrap();
    let scroll = carried(loot, *b"tsc ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    let item_id = scroll.guid;
    loot.inventory(seat).items.push(scroll);
    let (x, y) = walk_pos(world, seat);
    world.apply(peer, &ClientMessage::UseItem(c2s::UseItem { item_id, x, y }).encode());
    let (field, Some(town)) = world.act_slot(0).world.own_portals(seat).unwrap() else { panic!("missing return portal") };
    [field, town]
}

fn removals(world: &mut LiveWorld, peer: Peer, pair: [u32; 2]) -> Vec<u32> {
    messages(world, peer).into_iter().filter_map(|m| match m {
        ServerMessage::RemoveUnit(u) if u.unit_type == UNIT_OBJECT && pair.contains(&u.unit_id) => Some(u.unit_id),
        _ => None,
    }).collect()
}

#[test]
fn unlink_preserves_mixed_room_links_and_a_warp_with_the_same_guid() {
    let mut game = frame::Game::default();
    game.clients.push(frame::Client { room: Some(1), ..Default::default() });
    let state = |unit_id| ServerMessage::Cast(CastPacket::ObjectState {
        unit_type: UNIT_OBJECT, unit_id, message: 3, targetable: true, anim_mode: 2,
    }).encode();
    let warp = ServerMessage::AssignWarp(s2c::AssignWarp { unit_type: UNIT_WARP, unit_id: 7, class_id: 1, x: 10, y: 20 }).encode();
    frame::link_room_update(&mut game, 1, Some(7), vec![state(7)]);
    frame::link_unit(&mut game, 0);
    frame::link_object(&mut game, 1, vec![warp.clone()]);
    frame::link_room_update(&mut game, 1, Some(7), vec![state(7)]);
    frame::link_room_update(&mut game, 1, Some(8), vec![state(8)]);
    let links = frame::room_links(&game, 1);
    frame::unlink_object(&mut game, 7);
    assert_eq!(frame::room_links(&game, 1), links);
    assert!(game.object_updates[0].packets.is_empty());
    assert_eq!(game.object_updates[1].packets, [warp]);
    assert!(game.object_updates[2].packets.is_empty());
    assert_eq!(game.object_updates[3].packets, [state(8)]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn departure_removes_the_owner_and_portal_in_room_order_then_newest_first() {
    for (player_at, portal_at) in [(0, 1), (1, 0), (0, 0)] {
        let (mut world, [viewer, owner]) = two_players();
        let owner_room = world.game.clients[1].room.unwrap();
        // Exercise both orders of the observer's old rooms independently of map layout.
        let rooms = &mut world.game.clients[0].adjacent_rooms;
        let current = rooms.iter().position(|&r| r == owner_room).unwrap();
        rooms.swap(player_at, current);
        let room = rooms[portal_at] as usize;
        let act = &mut world.acts[0].as_mut().unwrap().world;
        let point = act.rooms[room].origin.map(|tile| tile * 5 + 2);
        let portal = act.create_object(world.area.map_mut(), TOWN_PORTAL, point, room, 2).unwrap();
        act.unique_ids[1] = Some(portal);

        let player = (PLAYER_UNIT_TYPE, world.game.clients[1].guid);
        let object = (UNIT_OBJECT, portal);
        let removals = |world: &mut LiveWorld| messages(world, viewer).into_iter().filter_map(|m| match m {
            ServerMessage::RemoveUnit(u) => Some((u.unit_type, u.unit_id)),
            _ => None,
        }).filter(|&unit| unit == player || unit == object).collect::<Vec<_>>();
        world.depart(owner, LiveDeparture::Left);
        assert!(removals(&mut world).is_empty());
        step(&mut world);
        // In the same room the portal goes first because it was torn down last.
        let expected = if player_at < portal_at { [player, object] } else { [object, player] };
        assert_eq!(removals(&mut world), expected);
        step(&mut world);
        assert!(removals(&mut world).is_empty());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn leaving_another_act_removes_only_the_owners_pair_for_each_observer() {
    let (mut world, [owner, field_viewer]) = two_players();
    let town_viewer = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    join(&mut world, town_viewer, 3, b"Guide");
    for seat in 0..2 {
        world.host_init_level(seat, COLD_PLAINS, 0).unwrap();
    }
    step(&mut world);
    let pair @ [field, town] = cast(&mut world, owner);
    let [other, back] = cast(&mut world, field_viewer);
    let act = &world.act_slot(0).world;
    let [field_room, town_room] = pair.map(|id| act.object(id).unwrap().room);
    let at = act.object(town).unwrap().position;
    let room = act.global_room(town_room);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 2, room, at)).unwrap().unwrap();
    step(&mut world);
    for (peer, id) in [(field_viewer, field), (town_viewer, town)] {
        assert!(messages(&mut world, peer).iter().any(|m| matches!(m, ServerMessage::PortalOwner(p) if p.portal_id == id)));
    }

    world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 0, field)).unwrap().unwrap();
    step(&mut world);
    world.warp_to_act(0, LUT_GHOLEIN, 0).unwrap();
    assert!((0..200).any(|_| {
        step(&mut world);
        world.game.clients[0].connection_state == STATE_IN_GAME
    }));
    assert_eq!(world.client_act(0), 1);
    for viewer in [field_viewer, town_viewer] {
        assert!(removals(&mut world, viewer, pair).is_empty());
    }

    // The room hold is one flag, even when a red portal shares the room.
    let act = &mut world.acts[0].as_mut().unwrap().world;
    let point = act.rooms[field_room].origin.map(|tile| tile * 5 + 2);
    let red = world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 0, |map| {
        act.create_object(map, RED_PORTAL, point, field_room, 2).unwrap()
    });
    assert_eq!(act.own_portals(0), Some((field, Some(town))));
    assert!(act.portal_hold[field_room] && act.portal_hold[town_room]);
    assert!(world.area.ai_ext().objects.iter().any(|o| o.guid == field));
    world.depart(owner, LiveDeparture::Left);
    let act = &world.act_slot(0).world;
    assert!(act.own_portals(0).is_none());
    assert!(pair.iter().all(|&id| act.object(id).is_none()));
    assert!(!act.portal_hold[field_room] && !act.portal_hold[town_room]);
    assert_eq!(act.object(red).unwrap().timer_owner, None);
    assert_eq!(act.own_portals(1), Some((other, Some(back))));
    assert_eq!(act.object(back).unwrap().pair, Some(other));
    assert!(!world.area.ai_ext().objects.iter().any(|o| o.guid == field));
    assert!(world.area.ai_ext().objects.iter().any(|o| o.guid == other));

    // A new connection can join before either observer's next room update.
    let returning = Peer { identity: owner.identity, connection: ConnectionId(4) };
    join(&mut world, returning, 4, b"Seller");
    assert!(world.act_slot(0).world.own_portals(world.index(returning).unwrap()).is_none());
    step(&mut world);
    assert_eq!(removals(&mut world, field_viewer, pair), [field]);
    assert_eq!(removals(&mut world, town_viewer, pair), [town]);
    step(&mut world);
    for viewer in [field_viewer, town_viewer] {
        assert!(removals(&mut world, viewer, pair).is_empty());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn leaving_on_the_cast_frame_cancels_only_the_departing_players_portal_links() {
    let (mut world, [owner, viewer]) = two_players();
    for seat in 0..2 {
        world.host_init_level(seat, COLD_PLAINS, 0).unwrap();
    }
    step(&mut world);
    world.flush(viewer, false);
    let [gone, back] = cast(&mut world, owner);
    let [kept, _] = cast(&mut world, viewer);
    // Queue a separate mode change after both pairs' initialization.
    let act = &mut world.acts[0].as_mut().unwrap().world;
    act.change_object_mode(gone, 2);
    flush_object_updates(act, &mut world.game);
    let pending = |game: &frame::Game, guid| game.object_updates.iter()
        .filter(|update| update.object_guid == Some(guid) && !update.packets.is_empty()).count();
    assert!(pending(&world.game, gone) >= 2 && pending(&world.game, back) > 0);
    world.depart(owner, LiveDeparture::Left);
    assert_eq!(pending(&world.game, gone), 0);
    assert_eq!(pending(&world.game, back), 0);
    assert!(pending(&world.game, kept) > 0);
    step(&mut world);
    let sent = messages(&mut world, viewer);
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == UNIT_OBJECT && u.unit_id == gone)));
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == gone)));
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::Cast(CastPacket::ObjectState { unit_type: UNIT_OBJECT, unit_id, .. }) if *unit_id == gone)));
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::TownPortalState(p) if p.unit_id == gone)));
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::PortalOwner(p) if p.portal_id == kept)));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dropped_owner_retires_the_detached_field_end_without_a_room_delete() {
    let (mut world, [owner, _]) = two_players();
    world.host_init_level(0, COLD_PLAINS, 0).unwrap();
    step(&mut world);
    let [field, town] = cast(&mut world, owner);
    step(&mut world);
    world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 0, field)).unwrap().unwrap();
    step(&mut world);
    let act = &mut world.acts[0].as_mut().unwrap().world;
    let room = act.object(field).unwrap().room;
    // Model another portal in this room having released the shared flag.
    act.portal_hold[room] = false;
    for sample in 1..=11 {
        act.cleanup_idle_rooms(&mut world.area, sample * 12).unwrap();
    }
    assert!(act.object(field).is_none());
    assert_eq!(act.own_portals(0), Some((field, Some(town))));
    let town_room = act.global_room(act.object(town).unwrap().room) as u32;
    world.depart(owner, LiveDeparture::Dropped);
    let act = &mut world.acts[0].as_mut().unwrap().world;
    assert!(act.own_portals(0).is_none() && act.object(town).is_none());
    let deleted = &world.area.st.loot.as_ref().unwrap().deleted;
    assert!(!deleted.iter().any(|&(_, kind, id)| kind == UNIT_OBJECT && id == field));
    assert!(deleted.contains(&(Some(town_room), UNIT_OBJECT, town)));
    act.init_room_ex(world.area.map_mut(), room).unwrap();
    act.init_new_rooms(world.area.map_mut()).unwrap();
    assert!(act.object(field).is_none());
}
