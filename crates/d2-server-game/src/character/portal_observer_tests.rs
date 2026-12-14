//! A portal starts its exit path before a pending approach finishes the player update.

use super::super::{CastPacket, ServerMessage, itemtail_tests::messages, pmode, relocate};
use super::{ConnectionId, LiveWorld, MoveCommand, Peer, PeerIdentity, Position, STATE_IN_GAME, interact, player, step, two_players};
use crate::{
    egress::vitals::PlayerMode,
    path::{COLLIDE_WALL, PLAYER_MOVE_MASK},
    world::portal::{TOWN_PORTAL, UNIT_OBJECT},
};

const COLD_PLAINS: i32 = 3;

// Each observer holds just one end. Put both the approach and the exit inside
// the observed room so that walking cannot itself trigger a visibility change.
fn endpoint(world: &mut LiveWorld, observer: usize, level: i32) -> u32 {
    let client = &world.game.clients[observer];
    let map = &mut world.area.st.map;
    let act = &mut world.acts[0].as_mut().unwrap().world;
    let room = client.room.into_iter().chain(client.adjacent_rooms.iter().copied())
        .map(|r| r as usize)
        .find(|&r| act.rooms[r].level == level && map.rooms[r].width >= 17 && map.rooms[r].height >= 11)
        .expect("visible room with space for both walks");
    let grid = &map.rooms[room];
    let point = [grid.x0 + 10, grid.y0 + 4];
    act.create_object(map, TOWN_PORTAL, point, room, 2).unwrap()
}

fn pair() -> (LiveWorld, [Peer; 3], [u32; 2]) {
    let (mut world, [owner, field_viewer]) = two_players();
    let town_viewer = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    let viewer = player(3, b"Guide", 0);
    world.admit(town_viewer, viewer.client.clone(), &viewer, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;
    world.host_init_level(1, COLD_PLAINS, 0).unwrap();
    step(&mut world);
    let field = endpoint(&mut world, 1, COLD_PLAINS);
    let town = endpoint(&mut world, 2, 1);
    let act = &mut world.acts[0].as_mut().unwrap().world;
    for (guid, partner, level) in [(field, town, 1), (town, field, COLD_PLAINS)] {
        let portal = act.object_mut(guid).unwrap();
        portal.pair = Some(partner);
        portal.shrine = level as u8;
        portal.timer_owner = Some(1);
    }
    act.unique_ids[0] = Some(field);
    (world, [owner, field_viewer, town_viewer], [field, town])
}

#[derive(Debug, PartialEq)]
enum Update {
    Remove,
    Assign([u16; 2]),
    Reassign([u16; 2]),
    Stop([u16; 2]),
    Exit([u16; 2]),
    Walk([u16; 2], [u16; 2]),
    Run([u16; 2], [u16; 2]),
}
use Update::*;

fn updates(world: &mut LiveWorld, peer: Peer) -> Vec<Update> {
    messages(world, peer).into_iter().filter_map(|m| match m {
        ServerMessage::RemoveUnit(p) if p.unit_type == 0 && p.unit_id == 1 => Some(Remove),
        ServerMessage::CreatePlayer(p) if p.unit_id == 1 => Some(Assign([p.x, p.y])),
        ServerMessage::Reassign(p) if p.unit_type == 0 && p.unit_id == 1 && p.reassign == 1 => Some(Reassign([p.x, p.y])),
        ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id: 1, hit_class: 7, x, y, .. }) => Some(Stop([x, y])),
        ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id: 1, hit_class: 1, x, y, hit_type: 0, life: 0 }) => Some(Exit([x, y])),
        ServerMessage::PlayerMove(p) if p.unit_type == 0 && p.unit_id == 1 => Some(match p.flags {
            1 => Walk([p.x, p.y], [p.target_x, p.target_y]),
            0x17 => Run([p.x, p.y], [p.target_x, p.target_y]),
            flags => panic!("unexpected movement flags {flags}"),
        }),
        ServerMessage::Cast(CastPacket::ToTarget { unit_type: 0, unit_id: 1, .. }) => panic!("stale approach target"),
        _ => None,
    }).collect()
}

fn position_for_entry(world: &mut LiveWorld, peers: [Peer; 3], guid: u32, approach: bool, blocked: bool) -> ([u16; 2], bool) {
    let act = &world.acts[0].as_ref().unwrap().world;
    let source = act.object(guid).unwrap();
    let destination = act.object(source.pair.unwrap()).unwrap();
    let into_town = act.rooms[destination.room].level == act.town_level;
    let room = source.room;
    let [x, y] = source.position;
    let landing = destination.position;
    for [cx, cy] in [source.position, landing] {
        for dx in -9..=6 {
            for dy in -2..=6 {
                let cell = world.area.st.map.cell_at_mut(cx + dx, cy + dy).unwrap();
                *cell &= !(PLAYER_MOVE_MASK | 0x804);
                // Leave just the size-two landing footprint free.
                if blocked && [cx, cy] == landing && dx.abs() + dy.abs() > 1 {
                    *cell |= COLLIDE_WALL;
                }
            }
        }
    }
    let distance = if approach { 8 } else { 1 };
    let start = [x - distance, y];
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, start)).unwrap().unwrap();
    step(world);
    for peer in peers {
        world.flush(peer, false);
    }
    (landing.map(|v| v as u16), into_town)
}

fn enter(world: &mut LiveWorld, peers: [Peer; 3], guid: u32, approach: bool, blocked: bool) -> [u16; 2] {
    let (landing, into_town) = position_for_entry(world, peers, guid, approach, blocked);
    world.apply(peers[0], &interact(u32::from(UNIT_OBJECT), guid));
    assert_eq!(world.area.st.pending_interacts.contains_key(&0), approach);
    if approach {
        assert_eq!(world.slots[0].as_ref().unwrap().walker.target, Some(guid));
    } else if !blocked {
        let mode = if into_town { pmode::TOWN_WALK } else { pmode::WALK };
        assert_eq!(world.area.player_mode_mut(0).copied(), Some(mode));
        assert_eq!(world.slots[0].as_ref().unwrap().walker.moving, Some(mode));
    }
    for _ in 0..80 {
        step(world);
        if !world.area.st.pending_interacts.contains_key(&0) {
            return landing;
        }
        assert!(updates(world, peers[0]).is_empty());
        world.flush(peers[1], false);
        assert!(updates(world, peers[2]).is_empty());
    }
    panic!("portal approach never finished")
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn portal_exit_uses_the_landing_room_mode_until_arrival() {
    let (mut world, [owner, field_viewer, town_viewer], [field, town]) = pair();
    for (guid, old, new, walk, vitals, idle) in [
        (field, field_viewer, town_viewer, pmode::TOWN_WALK, PlayerMode::TownWalk, pmode::TOWN_NEUTRAL),
        (town, town_viewer, field_viewer, pmode::WALK, PlayerMode::Walk, pmode::NEUTRAL),
    ] {
        let landing = enter(&mut world, [owner, old, new], guid, false, false);
        let target = landing.map(|v| v + 5);
        for _ in 0..80 {
            let walker = &world.slots[0].as_ref().unwrap().walker;
            if walker.moving.is_none() {
                break;
            }
            assert_eq!(walker.moving, Some(walk));
            assert_eq!(world.area.player_mode_mut(0).copied(), Some(walk));
            assert_eq!(world.game.clients[0].unit.unwrap().mode, vitals);
            assert_eq!(walker.path.target, target);
            step(&mut world);
        }
        let walker = &world.slots[0].as_ref().unwrap().walker;
        assert_eq!(walker.moving, None);
        assert_eq!(walker.path.subtile(), target);
        assert_eq!(world.area.player_mode_mut(0).copied(), Some(idle));
    }
}

fn round_trip(approach: bool, blocked: bool) {
    let (mut world, peers @ [owner, field_viewer, town_viewer], [field, town]) = pair();
    for (guid, old, new) in [(field, field_viewer, town_viewer), (town, town_viewer, field_viewer)] {
        let at = enter(&mut world, [owner, old, new], guid, approach, blocked);
        let target = at.map(|v| v + 5);
        let walker = &world.slots[0].as_ref().unwrap().walker;
        let current = walker.path.subtile();
        let landing_path = (walker.path.fixed, walker.path.target, walker.path.points, walker.path.velocity_xy);
        assert_eq!(walker.moving.is_none(), approach || blocked);
        if approach {
            assert_eq!(current, at);
            let (idle, vitals) = if guid == field {
                (pmode::TOWN_NEUTRAL, PlayerMode::TownNeutral)
            } else {
                (pmode::NEUTRAL, PlayerMode::Neutral)
            };
            if !blocked {
                assert_eq!(walker.path.target, target);
                assert!(walker.path.points > 0);
                assert_ne!(walker.path.velocity_xy, [0, 0]);
            }
            assert_eq!(world.area.player_mode_mut(0).copied(), Some(idle));
            assert_eq!(world.game.clients[0].unit.unwrap().mode, vitals);
        }
        let mode = if approach || blocked { Stop(at) } else { Walk(current, target) };
        assert_eq!(updates(&mut world, owner), [Exit(target), Reassign(at)]);
        assert_eq!(updates(&mut world, old), [Remove]);
        assert_eq!(updates(&mut world, new), [Assign(at), Stop(at), Reassign(at), mode]);
        step(&mut world);
        if approach {
            let walker = &world.slots[0].as_ref().unwrap().walker;
            assert_eq!((walker.path.fixed, walker.path.target, walker.path.points, walker.path.velocity_xy), landing_path);
            assert_eq!(walker.moving, None);
        }
        for peer in peers {
            assert_eq!(updates(&mut world, peer), []);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn direct_entry_preserves_owner_and_observer_order_both_ways() {
    round_trip(false, false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn direct_portal_during_a_run_reveals_the_incoming_target_before_the_exit_walk() {
    let (mut world, peers @ [owner, _, observer], [field, _]) = pair();
    let (at, _) = position_for_entry(&mut world, peers, field, false, false);
    let [x, y] = world.slots[0].as_ref().unwrap().walker.path.subtile();
    let goal = Position { x: x - 5, y };
    world.game.clients[0].unit.as_mut().unwrap().stamina = 10 << 8;
    world.apply(owner, &MoveCommand::Run(goal).encode());
    assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::RUN));
    world.apply(owner, &interact(u32::from(UNIT_OBJECT), field));
    assert_eq!(updates(&mut world, observer), [Assign(at), Run(at, [goal.x, goal.y])]);
    assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_WALK));
    step(&mut world);
    let current = world.slots[0].as_ref().unwrap().walker.path.subtile();
    assert_eq!(updates(&mut world, observer), [Reassign(at), Walk(current, at.map(|v| v + 5))]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn arrival_retry_keeps_the_exit_path_but_stops_at_both_landings() {
    round_trip(true, false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blocked_exit_stops_at_the_destination_both_ways() {
    round_trip(true, true);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn refused_retry_keeps_the_approach_stop_in_the_source_room() {
    let (mut world, peers @ [owner, old, new], [field, _]) = pair();
    world.game.clients[0].hostile_delay_tick = world.game.frame * 40;
    enter(&mut world, peers, field, true, false);
    let at = world.slots[0].as_ref().unwrap().walker.path.subtile();
    assert_eq!(updates(&mut world, old), [Stop(at)]);
    assert_eq!(updates(&mut world, new), []);
    assert_eq!(updates(&mut world, owner), []);
}
