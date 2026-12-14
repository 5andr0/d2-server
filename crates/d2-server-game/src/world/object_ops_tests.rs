//! Object interactions, timers, room restoration and waypoint travel with installed data.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use d2_gs::{d2gs_messages::{FrameLen, ServerMessage, s2c, s2c_frame_len}, skill_casts::CastPacket};

use super::{
    generated::{TOWN_LEVEL, World, WorldSource},
    host::{PortalStep, WorldHost, serve_world},
    object_ops::{
        ObjectEvent, ObjectRequest, OperateContext, WaypointTravel, WellHealing, check_waypoint,
        enable_waypoint, operate,
    },
    portal::{RED_PORTAL, TOWN_PORTAL},
    tests::{
        GAME, WALKER_INTRO, installed, logon, path_to, plan, run_to, start, waypoints, world_client,
    },
};
use crate::path::CollisionMap;

const PLAYER_GUID: u32 = 1;
const WAYPOINT_CLASS: i32 = 0x77;
const COLD_PLAINS: i32 = 3;
const UNIT_OBJECT: u8 = 2;

/// Populate reachable rooms by walking one client between them.
pub(super) fn populated_world(
    source: &WorldSource,
    stage: crate::preset_resources::act1_town::moor_border::room_tiles::MoorTileStage,
) -> (World<'_>, CollisionMap) {
    let mut world = World::new(source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    world.add_players(1);
    let mut old = None;
    for room in 0..world.rooms.len() {
        world.swap_active(&mut map, old, Some(room)).unwrap();
        if let Some(o) = old {
            world.clients[o] -= 1;
        }
        world.clients[room] += 1;
        old = Some(room);
        world.init_new_rooms(&mut map).unwrap();
    }
    world.linked_objects.clear();
    (world, map)
}

fn operate_with(
    world: &mut World<'_>,
    map: &mut CollisionMap,
    guid: u32,
    tick: u32,
    class: u8,
    key: bool,
) -> super::object_ops::OperateOutcome {
    operate_healing(world, map, guid, tick, class, key, &mut |_| true)
}

fn operate_healing(
    world: &mut World<'_>,
    map: &mut CollisionMap,
    guid: u32,
    tick: u32,
    class: u8,
    key: bool,
    heal: &mut dyn FnMut(WellHealing) -> bool,
) -> super::object_ops::OperateOutcome {
    let mut keys = move || key;
    let mut context = OperateContext {
        client: 0,
        player_guid: PLAYER_GUID,
        player_class: class,
        hand_item: false,
        trade_busy: false,
        in_town: true,
        tick,
        has_gem: false,
        consume_key: &mut keys,
        apply_well_healing: heal,
    };
    world.operate_object(map, guid, &mut context).unwrap()
}

fn events_of(world: &World<'_>, guid: u32) -> Vec<ObjectEvent> {
    world
        .object_events
        .iter()
        .copied()
        .filter(|event| event.guid == guid)
        .collect()
}

pub(super) fn first_object(
    world: &World<'_>,
    test: impl Fn(&super::portal::WorldObject) -> bool,
) -> super::portal::WorldObject {
    world
        .objects
        .iter()
        .find(|object| test(object))
        .cloned()
        .expect("an object of the kind")
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn objects_follow_their_operate_functions_and_timers() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);

    // The town waypoint (0x77) starts open.
    let waypoint = first_object(&world, |o| o.class == WAYPOINT_CLASS);
    assert_eq!(
        (
            waypoint.shape.operate,
            waypoint.mode,
            world.rooms[waypoint.room].level
        ),
        (operate::WAYPOINT, 2, TOWN_LEVEL)
    );
    assert_eq!(
        world.waypoint_id(TOWN_LEVEL),
        Some(0),
        "levels.txt Waypoint of the Rogue Encampment"
    );
    assert_eq!(world.waypoint_id(2), None, "the Blood Moor has no waypoint");
    assert_eq!(world.waypoint_id(COLD_PLAINS), Some(1));
    world.frame = 100;
    let outcome = operate_with(&mut world, &mut map, waypoint.guid, 4000, 0, false);
    let mut list = vec![0x63];
    list.extend_from_slice(&waypoint.guid.to_le_bytes());
    list.extend_from_slice(&[0x02, 0x01, 0x01, 0x00]);
    list.extend_from_slice(&[0; 12]);
    assert_eq!(
        list.len(),
        21,
        "NET_D2GS_SERVER_Send_0x63_WAYPOINTLIST queues 0x15 bytes"
    );
    assert!(outcome.result);
    assert_eq!(outcome.packets, vec![list]);
    assert_eq!(world.interact_info(0), Some(waypoint.guid));
    assert!(
        world.take_object_updates().is_empty(),
        "an open waypoint is not linked"
    );
    // An active interaction blocks further object use.
    let again = operate_with(&mut world, &mut map, waypoint.guid, 4040, 0, false);
    assert!(!again.result && again.packets.is_empty());
    // Selecting the current level clears the interaction without travel. Unknown waypoints also
    // stop travel.
    assert_eq!(world.take_waypoint(0, waypoint.guid, TOWN_LEVEL), None);
    assert_eq!(world.interact_info(0), None);
    assert_eq!(world.take_waypoint(0, waypoint.guid, COLD_PLAINS), None);
    let mut words = *world.waypoints(0).unwrap();
    enable_waypoint(&mut words, 1);
    assert!(check_waypoint(&words, 1) && words[1] == 3);
    world.set_waypoints(0, words);
    assert_eq!(
        world.take_waypoint(0, waypoint.guid, COLD_PLAINS),
        Some(WaypointTravel {
            level: COLD_PLAINS,
            spawn_kind: 0
        })
    );
    assert_eq!(
        world.take_waypoint(0, waypoint.guid, 0),
        None,
        "level 0 is no destination"
    );
    // A Neutral waypoint opens: Operating, then event 1 at the end of its animation.
    world.object_mut(waypoint.guid).unwrap().mode = 0;
    let opening = operate_with(&mut world, &mut map, waypoint.guid, 4080, 0, false);
    assert!(opening.result && opening.packets.is_empty());
    assert_eq!(world.object(waypoint.guid).unwrap().mode, 1);
    assert_eq!(
        events_of(&world, waypoint.guid),
        vec![ObjectEvent {
            guid: waypoint.guid,
            kind: 1,
            at: 100 + waypoint.shape.mode_end(1)
        }]
    );
    world.take_object_updates();
    world.dispatch_object_events(&mut map, 100 + waypoint.shape.mode_end(1)).expect("no halt");
    assert_eq!(
        world.object(waypoint.guid).unwrap().mode,
        2,
        "ObjectModeOpenObject: Operating to Opened"
    );
    assert!(
        world.take_object_updates().is_empty(),
        "OpenObject writes the mode without a link"
    );
    // Fires and floor traps schedule event 0 after 0x19 frames. Dispatch forwards each as a trap
    // request.
    assert!(
        world.object_requests.iter().all(|r| matches!(r, ObjectRequest::Event { kind: 0, .. })),
        "{:?}",
        world.object_requests
    );
    world.object_requests.clear();

    // --- A Blood Moor shrine. ---
    let shrine = first_object(&world, |o| {
        o.shape.operate == operate::ACTIVATE_SHRINE
            && o.mode == 0
            && world.rooms[o.room].level != TOWN_LEVEL
    });
    let row = world.population.shrine_row(shrine.shrine).unwrap();
    world.frame = 1000;
    let outcome = operate_with(&mut world, &mut map, shrine.guid, 8000, 0, false);
    assert!(outcome.result);
    let text = (u32::from(shrine.shrine) + 0xe63).to_string();
    let after = world.object(shrine.guid).unwrap().clone();
    assert_eq!((after.mode, after.activating), (1, PLAYER_GUID + 1));
    assert_eq!(
        after.hover,
        Some((
            text.as_bytes().to_vec(),
            1000 + text.len() as u32 * 8 + 0x7d
        ))
    );
    let mut expected = vec![ObjectEvent {
        guid: shrine.guid,
        kind: 6,
        at: 1300,
    }];
    if row.reset_minutes != 0 {
        expected.push(ObjectEvent {
            guid: shrine.guid,
            kind: 5,
            at: u32::from(row.reset_minutes) * 0x4b0 + 1 + 1000,
        });
    }
    let opens = shrine.shape.cycle_anim[1] == 0 && shrine.shape.modes[2] != 0;
    if opens {
        expected.push(ObjectEvent {
            guid: shrine.guid,
            kind: 1,
            at: 1000 + shrine.shape.mode_end(1),
        });
    }
    assert_eq!(events_of(&world, shrine.guid), expected);
    assert_eq!(
        world.object_requests,
        vec![ObjectRequest::ShrineEffect {
            guid: shrine.guid,
            client: 0,
            shrine: shrine.shrine,
            row
        }]
    );
    world.object_requests.clear();
    let updates = world.take_object_updates();
    assert_eq!(updates.len(), 1);
    let messages: Vec<ServerMessage> = updates[0]
        .2
        .iter()
        .map(|p| ServerMessage::decode(p).unwrap())
        .collect();
    assert!(
        matches!(&messages[0], ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode: 1, .. }) if *unit_id == shrine.guid)
    );
    assert!(
        matches!(&messages[1], ServerMessage::Cast(CastPacket::AtPoint { unit_type: 2, unit_id, skill, level, x: 0, y: 0, .. })
            if *unit_id == shrine.guid && *skill == PLAYER_GUID && *level == row.code),
        "{messages:?}"
    );
    assert!(
        matches!(&messages[2], ServerMessage::Chat(chat) if chat.chat_type == 5 && chat.unit_id == shrine.guid && chat.message == text.as_bytes())
    );
    assert!(
        !operate_with(&mut world, &mut map, shrine.guid, 8040, 0, false).result,
        "an active shrine refuses"
    );
    // Event 6 at 1300: the text expired at 1000 + len * 8 + 0x7d, so it is freed with a 0x76.
    world.dispatch_object_events(&mut map, 1300).expect("no halt");
    assert_eq!(world.object(shrine.guid).unwrap().hover, None);
    assert_eq!(
        world.object(shrine.guid).unwrap().mode,
        if opens { 2 } else { 1 }
    );
    let expiry = world.take_object_updates();
    let mut freed = vec![0x76, UNIT_OBJECT];
    freed.extend_from_slice(&shrine.guid.to_le_bytes());
    assert_eq!(expiry, vec![(shrine.guid, shrine.room, vec![freed])]);
    if row.reset_minutes != 0 {
        let at = u32::from(row.reset_minutes) * 0x4b0 + 1 + 1000;
        world.dispatch_object_events(&mut map, at).expect("no halt");
        let reset = world.object(shrine.guid).unwrap();
        assert_eq!(
            (reset.mode, reset.activating),
            (0, 0),
            "ObjectModeDeactivateShrine"
        );
        assert_eq!(world.take_object_updates().len(), 1);
    }

    // Check a sparkly chest and a container in Act I.
    world.frame = 2000;
    let chest = first_object(&world, |o| {
        o.shape.operate == operate::OPEN_SPARKLY_CHEST && o.mode == 0
    });
    let mut seed = world.population.control_seed().clone();
    let locked = chest.shrine & 0x80 != 0;
    let outcome = operate_with(&mut world, &mut map, chest.guid, 9000, 0, false);
    if locked {
        // A missing key produces only sound 0x16.
        assert_eq!(outcome.sounds, vec![0x16]);
        assert!(outcome.packets.is_empty());
        assert_eq!(world.object(chest.guid).unwrap().mode, 0);
        assert_eq!(world.population.control_seed().clone(), seed);
    } else {
        assert!(outcome.sounds.is_empty() && outcome.packets.is_empty());
        let sparkly = chest.spark & 1 != 0;
        let quality = if sparkly {
            if seed.draw() % 100 < 5 { 6 } else { 4 }
        } else {
            -1
        };
        let drops = seed.draw() % 100 >= 25 || sparkly;
        assert_eq!(
            world.population.control_seed().clone(),
            seed,
            "one draw per test in ObjectOpenSparklyChest"
        );
        let mut requests = Vec::new();
        if drops {
            requests.push(ObjectRequest::ChestDrops {
                guid: chest.guid,
                client: Some(0),
                count: 1,
                quality,
                retry_magic: sparkly,
            });
        }
        assert_eq!(world.object_requests, requests);
        let opened = world.object(chest.guid).unwrap();
        assert_eq!(
            (opened.mode, opened.targetable),
            (if chest.shape.modes[1] != 0 { 1 } else { 2 }, false)
        );
        let trap = chest.shrine & 0x7f;
        let mut expected = Vec::new();
        if chest.shape.modes[1] != 0 {
            expected.push(ObjectEvent {
                guid: chest.guid,
                kind: 1,
                at: 2000 + chest.shape.mode_end(1),
            });
        }
        if (1..8).contains(&trap) {
            expected.push(ObjectEvent {
                guid: chest.guid,
                kind: 4,
                at: 2000 + 0x23,
            });
        }
        assert_eq!(events_of(&world, chest.guid), expected);
    }
    world.object_requests.clear();
    world.take_object_updates();
    // Exercise a lock even if none rolled naturally. The Assassin needs no key.
    let locked = first_object(&world, |o| {
        o.shape.operate == operate::OPEN_SPARKLY_CHEST && o.class != 0x18d && o.mode == 0
    });
    world.object_mut(locked.guid).unwrap().shrine |= 0x80;
    let outcome = operate_with(&mut world, &mut map, locked.guid, 9000, 6, false);
    assert!(outcome.result);
    assert_eq!(outcome.sounds, vec![0x0b]);
    let unlock = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 0, unit_id: PLAYER_GUID, sound: 0x0b });
    assert_eq!(outcome.packets, vec![unlock.encode()]);
    let attempts: Vec<_> = world.object_requests.iter().filter_map(|request| match request {
        ObjectRequest::ChestDrops { guid, client, count, .. } => Some((*guid, *client, *count)),
        _ => None,
    }).collect();
    assert_eq!(attempts, [(locked.guid, Some(0), 2)]);
    let opened = world.object(locked.guid).unwrap();
    assert_eq!((opened.mode, opened.targetable), (if locked.shape.modes[1] != 0 { 1 } else { 2 }, false));
    world.object_requests.clear();
    let again = operate_with(&mut world, &mut map, locked.guid, 9000, 6, false);
    assert!(again.sounds.is_empty() && again.packets.is_empty() && world.object_requests.is_empty());
    let container = first_object(&world, |o| {
        o.shape.operate == operate::OPEN_CONTAINER && o.mode == 0
    });
    let outcome = operate_with(&mut world, &mut map, container.guid, 9000, 0, false);
    assert!(outcome.result);
    assert_eq!(
        world.object_requests[0],
        ObjectRequest::ChestDrops {
            guid: container.guid,
            client: Some(0),
            count: 1,
            quality: -1,
            retry_magic: false
        }
    );
    let opened = world.object(container.guid).unwrap();
    assert_eq!((opened.mode, opened.targetable), (1, false));
    assert_eq!(
        events_of(&world, container.guid)[0],
        ObjectEvent {
            guid: container.guid,
            kind: 1,
            at: 2000 + container.shape.mode_end(1)
        }
    );
    world.object_requests.clear();
    world.take_object_updates();
    // Operation 13 leaves an open town torch unchanged.
    let torch = first_object(&world, |o| {
        o.shape.operate == operate::ACTIVATE_SIMPLE && o.mode == 2
    });
    assert!(!operate_with(&mut world, &mut map, torch.guid, 9000, 0, false).result);
    assert_eq!(world.object(torch.guid).unwrap().mode, 2);
    assert!(world.take_object_updates().is_empty());

    // Place a door and two barrels beside a Blood Moor chest.
    let place = first_object(&world, |o| {
        o.shape.operate == operate::OPEN_SPARKLY_CHEST && world.rooms[o.room].level != TOWN_LEVEL
    });
    let free_near = |map: &CollisionMap, world: &World<'_>, dx: i32| -> [i32; 2] {
        let room = &world.rooms[place.room];
        let [x0, y0] = [room.origin[0] * 5, room.origin[1] * 5];
        let [w, h] = [room.size[0] * 5, room.size[1] * 5];
        (y0 + 3..y0 + h - 3)
            .flat_map(|y| (x0 + 3 + dx..x0 + w - 6).map(move |x| [x, y]))
            .find(|&[x, y]| map.check_vector(Some(place.room), x, y, 4, 4, 0xffff) == 0)
            .expect("a free cell")
    };
    let door_class = (0..0x23d)
        .find(|&class| {
            world.population.object_shape(class).is_ok_and(|s| {
                s.operate == operate::TOGGLE_DOOR
                    && s.size[0] > 0
                    && s.size[1] > 0
                    && s.has_collision[0] != 0
            })
        })
        .expect("an objects.txt door");
    let at = free_near(&map, &world, 0);
    let door = world
        .create_object(&mut map, door_class, at, place.room, 0)
        .unwrap();
    let shape = world.object(door).unwrap().shape.clone();
    let [sx, sy] = shape.size.map(|v| v as u32);
    let stamped = |map: &CollisionMap| {
        map.check_vector(Some(place.room), at[0], at[1], sx, sy, shape.collision_type) != 0
    };
    assert!(stamped(&map), "CreateUnit stamps a Neutral door");
    operate_with(&mut world, &mut map, door, 10_000, 0, false);
    assert_eq!(world.object(door).unwrap().mode, 2);
    assert!(!stamped(&map), "RemoveCollisionVector on opening");
    operate_with(&mut world, &mut map, door, 10_400, 0, false);
    assert_eq!(
        world.object(door).unwrap().mode,
        2,
        "the 500 ms GetTickCount debounce"
    );
    operate_with(&mut world, &mut map, door, 10_500, 0, false);
    assert_eq!(
        world.object(door).unwrap().mode,
        0,
        "nothing in 0x8180: BlockCollisionPath and Neutral"
    );
    assert!(stamped(&map));
    // A locked door (Special4) without a key sounds 0x16.
    world.object_mut(door).unwrap().mode = 6;
    let refused = operate_with(&mut world, &mut map, door, 11_000, 0, false);
    assert_eq!(
        (refused.sounds, world.object(door).unwrap().mode),
        (vec![0x16], 6)
    );
    world.take_object_updates();

    let barrel_class = 0xb;
    let barrel_shape = world.population.object_shape(barrel_class).unwrap();
    assert_eq!(barrel_shape.operate, operate::DETONATE_BARREL);
    let a = free_near(&map, &world, 8);
    let b = [a[0] + 1, a[1]];
    let first = world
        .create_object(&mut map, barrel_class, a, place.room, 0)
        .unwrap();
    let second = world
        .create_object(&mut map, barrel_class, b, place.room, 0)
        .unwrap();
    // A one-in-fourteen control roll can start a barrel in mode 2. The chain needs two neutral
    // barrels.
    for barrel in [first, second] {
        let object = world.object_mut(barrel).unwrap();
        object.mode = 0;
        object.targetable = true;
    }
    world.frame = 3000;
    // Return zero, enter Operating and disable targeting immediately. Damage, chain reactions,
    // collision removal and event 1 wait until the blast request is processed.
    let outcome = operate_with(&mut world, &mut map, first, 12_000, 0, false);
    assert!(!outcome.result, "ObjectDetonateExplosiveBarrel returns 0");
    let state = |world: &World<'_>, guid: u32| world.object(guid).map(|o| (o.mode, o.targetable)).unwrap();
    assert_eq!(state(&world, first), (1, false));
    assert_eq!(state(&world, second), (0, true), "the chain waits for the room-list walk");
    assert!(events_of(&world, first).is_empty() && events_of(&world, second).is_empty());
    assert_eq!(world.object_requests, vec![ObjectRequest::BarrelBlast { guid: first }]);
    assert!(barrel_shape.mode_end(1) > 0);
    world.object_requests.clear();
    world.take_object_updates();

    // Create a red portal (0x3c) from a Blood Moor room.
    world.frame = 4000;
    let at = free_near(&map, &world, 0);
    let (portals, _) = world
        .spawn_red_portal(&mut map, place.room, at, TOWN_LEVEL)
        .unwrap();
    let (field, town) = portals.expect("a red portal pair");
    let (field, town) = (
        world.object(field).unwrap().clone(),
        world.object(town).unwrap().clone(),
    );
    assert_eq!(
        (field.class, field.mode, field.portal_flags),
        (RED_PORTAL, 1, 0),
        "pPortal is reassigned to the linked portal"
    );
    assert_eq!(
        (town.class, town.mode, town.portal_flags),
        (RED_PORTAL, 2, 3)
    );
    // Only the field portal starts in mode 1 with event 1 armed.
    if field.shape.init == 11 {
        assert_eq!(
            events_of(&world, field.guid),
            vec![ObjectEvent {
                guid: field.guid,
                kind: 1,
                at: 4000 + field.shape.mode_end(1)
            }]
        );
    }
    assert!(events_of(&world, town.guid).is_empty());
    world.dispatch_object_events(&mut map, 4000 + field.shape.mode_end(1)).expect("no halt");
    if field.shape.init == 11 && field.shape.modes[2] != 0 {
        assert_eq!(
            world.object(field.guid).unwrap().mode,
            2,
            "ObjectModeOpenObject"
        );
    }
    assert_ne!(TOWN_PORTAL, RED_PORTAL);

    // Save the shrine deadline across retirement using the GUID and drop code as high and low
    // words. Restore event 5 at that frame or the next frame if overdue.
    let shrine = first_object(&world, |o| {
        o.shape.operate == operate::ACTIVATE_SHRINE
            && o.mode == 0
            && o.shape.restore
            && !o.shape.restore_virgins
            && world.rooms[o.room].level != TOWN_LEVEL
            && (o.resurrect || world.save_monsters.get(world.rooms[o.room].level as usize).copied().unwrap_or(false))
            && world.population.shrine_row(o.shrine).is_some_and(|row| row.reset_minutes != 0)
    });
    let row = world.population.shrine_row(shrine.shrine).unwrap();
    let respawn = u32::from(row.reset_minutes) * 0x4b0 + 1 + 5000;
    world.frame = 5000;
    assert!(operate_with(&mut world, &mut map, shrine.guid, 20_000, 0, false).result);
    world.object_requests.clear();
    world.take_object_updates();
    let operated = world.object(shrine.guid).unwrap().clone();
    let room = shrine.room;
    let cycle = |world: &mut World<'_>, map: &mut CollisionMap, free_at: u32, alloc_at: u32| {
        let saved = world.save_or_free_objects(map, room, free_at).unwrap();
        let record = world.population.inactive_objects[room]
            .iter()
            .find(|record| record.class == shrine.class && record.position == shrine.position)
            .cloned()
            .expect("the shrine's record");
        assert!(!saved.is_empty());
        world.remove_room_from_act(map, room, free_at);
        world.frame = alloc_at;
        world.swap_active(map, None, Some(room)).unwrap();
        world.init_new_rooms(map).unwrap();
        let restored = first_object(world, |o| o.class == shrine.class && o.position == shrine.position);
        // The visit ends, so the next free finds the room without references.
        world.swap_active(map, Some(room), None).unwrap();
        (record, restored)
    };
    let (record, restored) = cycle(&mut world, &mut map, 5100, 5200);
    assert_eq!(
        (record.guid, record.drop_item, record.frame, record.shrine),
        (respawn >> 16, respawn & 0xffff, 5100, i32::from(shrine.shrine))
    );
    assert_ne!(restored.guid, shrine.guid, "a restored object draws a new GUID");
    let saved_mode = if operated.mode == 1 && shrine.shape.cycle_anim[1] == 0 && shrine.shape.modes[2] != 0 { 2 } else { operated.mode };
    assert_eq!(record.mode, i32::from(saved_mode));
    assert_eq!((restored.shrine, restored.mode), (shrine.shrine, saved_mode));
    assert_eq!(
        events_of(&world, restored.guid),
        vec![ObjectEvent { guid: restored.guid, kind: 5, at: respawn }]
    );
    // Retire before the deadline and restore after it. The timer must fire next frame.
    let (record, again) = cycle(&mut world, &mut map, 5300, respawn + 50);
    assert_eq!((record.guid << 16) | record.drop_item, respawn);
    assert_eq!(
        events_of(&world, again.guid),
        vec![ObjectEvent { guid: again.guid, kind: 5, at: respawn + 51 }]
    );
}

/// Substitute a growable object (subclass 0x20) in an Act I retirement record. Below the cap of
/// twice Parm[2], catch up at most one stage, set mode to 2 minus stage / Parm[2] and schedule
/// event 2 for each remaining stage at Parm[0] intervals. Future records retain their initial mode
/// and stage. Full objects need no events.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn growable_objects_restore_their_stage() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    let (class, shape) = (0..0x23d)
        .filter_map(|class| world.population.object_shape(class).ok().map(|shape| (class, shape)))
        .find(|(_, shape)| shape.sub_class & 0x21 == 0x20 && shape.parm[0] > 0 && shape.parm[2] > 0 && shape.restore)
        .expect("a growable class");
    let interval = shape.parm[0] as u32;
    let max = (shape.parm[2] * 2) as i32;
    eprintln!("growable class {class} parm {:?}", shape.parm);
    let host = first_object(&world, |o| {
        o.shape.restore
            && !o.shape.restore_virgins
            && o.mode == 0
            && o.shape.sub_class & 0x21 == 0
            && world.rooms[o.room].level != TOWN_LEVEL
            && (o.resurrect || world.save_monsters.get(world.rooms[o.room].level as usize).copied().unwrap_or(false))
    });
    let (room, at) = (host.room, host.position);
    // (stage, saved frame, free frame, restore frame, want stage, want mode, want events)
    let creation = 1;
    let cases: [(i32, u32, u32, u32, i32, Option<i32>, i32); 4] = [
        (0, 6000, 6000, 6000 + 3 * interval, 1, Some(2 - 1 / shape.parm[2]), max - 1),
        (max - 1, 100_000, 100_000, 100_000 + interval, max, Some(2 - max / shape.parm[2]), 0),
        (1, 200_000 + 3 * interval, 200_000, 200_001, 1, None, max - 1),
        (max, 300_000, 300_000, 300_000 + interval, -1, None, 0),
    ];
    let mut fails = Vec::new();
    for (index, (stage, saved, free_at, alloc_at, want_stage, want_mode, want_events)) in cases.into_iter().enumerate() {
        world.save_or_free_objects(&mut map, room, free_at).unwrap();
        let record = world.population.inactive_objects[room]
            .iter_mut()
            .find(|record| record.position == at)
            .expect("the host's record");
        record.class = class;
        record.shrine = stage;
        record.frame = saved;
        record.mode = creation;
        record.guid = 0;
        record.drop_item = 0;
        record.drop_code = 0;
        world.remove_room_from_act(&mut map, room, free_at);
        world.frame = alloc_at;
        world.object_events.clear();
        world.swap_active(&mut map, None, Some(room)).unwrap();
        world.init_new_rooms(&mut map).unwrap();
        let restored = first_object(&world, |o| o.class == class && o.position == at);
        let events: Vec<u32> = events_of(&world, restored.guid).iter().filter(|event| event.kind == 2).map(|event| event.at).collect();
        let want: Vec<u32> = (1..=want_events.max(0) as u32).map(|k| alloc_at + k * interval).collect();
        if events != want {
            fails.push(format!("case {index}: events {events:?} want {want:?}"));
        }
        if want_stage >= 0 && i32::from(restored.shrine) != want_stage {
            fails.push(format!("case {index}: stage {} want {want_stage}", restored.shrine));
        }
        let mode = want_mode.unwrap_or(creation);
        if i32::from(restored.mode) != mode {
            fails.push(format!("case {index}: mode {} want {mode}", restored.mode));
        }
        world.swap_active(&mut map, Some(room), None).unwrap();
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// The first Act I well starts with twice Parm[2] charges. Healing consumes one charge and
/// schedules event 2 after Parm[0] + 1 frames. Each refill restores one charge. The mode changes at
/// multiples of Parm[2]. Empty wells skip healing and ineffective drinks leave charges unchanged.
/// Every use returns zero.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn healing_wells_drink_and_refill() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    let well = first_object(&world, |object| object.shape.operate == operate::HEALING_WELL);
    let guid = well.guid;
    let parm = well.shape.parm;
    eprintln!("well class {} parm {parm:?} shrine {} mode {}", well.class, well.shrine, well.mode);
    let full = (parm[2] * 2) as u8;
    let mut fails = Vec::new();
    if well.shrine != full || full == 0 {
        fails.push(format!("charges {} want 2 * Parm[2] = {full}", well.shrine));
    }
    world.object_events.clear();
    let state = |world: &World<'_>| world.object(guid).map(|o| (o.shrine, o.mode)).unwrap();
    let start = state(&world);
    world.frame = 5000;
    let mut asked = Vec::new();
    let outcome = operate_healing(&mut world, &mut map, guid, 0, 0, false, &mut |h| {
        asked.push(h);
        false
    });
    if outcome.result || state(&world) != start || !world.object_events.is_empty() {
        fails.push(format!("nothing healed: {outcome:?} state {:?}", state(&world)));
    }
    if asked != [WellHealing { percent: parm[1], flags: parm[3] }] {
        fails.push(format!("healing asked {asked:?}"));
    }
    let mut mode = start.1;
    for k in 0..u32::from(full) {
        world.frame = 5000 + k;
        let outcome = operate_with(&mut world, &mut map, guid, 0, 0, false);
        let charges = full - 1 - k as u8;
        if charges % (full / 2) == 0 {
            mode = (2 - i32::from(charges) / parm[2]) as u8;
        }
        let event = events_of(&world, guid).last().map(|e| (e.kind, e.at));
        if outcome.result || state(&world) != (charges, mode) || event != Some((2, world.frame + 1 + parm[0] as u32)) {
            fails.push(format!("drink {k}: {outcome:?} state {:?} want {:?}, event {event:?}", state(&world), (charges, mode)));
        }
    }
    let mut called = false;
    let outcome = operate_healing(&mut world, &mut map, guid, 0, 0, false, &mut |_| {
        called = true;
        true
    });
    if called || outcome.result || state(&world).0 != 0 {
        fails.push(format!("empty well: healing called {called}, {outcome:?}"));
    }
    // The refills, one charge per event 2.
    let last = world.object_events.iter().map(|e| e.at).max().unwrap_or(0);
    let mut seen = Vec::new();
    for frame in 5000..=last {
        world.dispatch_object_events(&mut map, frame).expect("no halt");
        if seen.last() != Some(&state(&world)) {
            seen.push(state(&world));
        }
    }
    let mut want = vec![(0, mode)];
    let mut m = mode;
    for stage in 1..=full {
        if stage % (full / 2) == 0 {
            m = (2 - i32::from(stage) / parm[2]) as u8;
        }
        want.push((stage, m));
    }
    if seen != want || world.object_requests.iter().any(|r| matches!(r, ObjectRequest::Event { kind: 2, .. })) {
        fails.push(format!("refill {seen:?} want {want:?}, requests {:?}", world.object_requests));
    }
    // Refilling a full well halts with 0xdc and leaves its charge count unchanged.
    world.set_object_event(guid, 2, last + 1);
    let halted = world.dispatch_object_events(&mut map, last + 1);
    if halted.is_ok() || state(&world).0 != full {
        fails.push(format!("event 2 at a full well: {halted:?}, state {:?}", state(&world)));
    }
    assert!(fails.is_empty(), "{}", fails.join("
"));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn maggot_lair_chest_spark_guarantees_a_roll_and_enables_magic_retries() {
    use super::{generated::COMMITTED_MAP_SEED, portal::WorldObject};
    use crate::seed::Seed;

    let (source, stage) = WorldSource::generate_act2(&mut installed(), COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    world.add_players(1);
    let room = world.rooms.iter().position(|r| r.level == 0x3e).unwrap();
    world.swap_active(&mut map, None, Some(room)).unwrap();
    let at = world.rooms[room].origin.map(|v| v * 5 + 3);

    // Both sides of the spark cutoff, including a failed and a passed ordinary drop gate.
    for (initial, lair, gate, count, quality) in [
        (78, 50, 8, 1, 4),
        (377, 51, 7, 0, -1),
        (4, 51, 28, 1, -1),
        (3037, 50, 8, 2, 4),
        (18051, 50, 8, 1, 6),
    ] {
        let mut seed = Seed::from_initial(initial);
        *world.population.control_seed() = seed.clone();
        let unit = world.population.init_unit_object_for_test(0x244, at, room, 0).unwrap().unwrap();
        let created = &world.population.units[unit];
        let shape = world.population.object_shape(created.class).unwrap();
        let chest = WorldObject::from_unit(created, shape);
        let guid = chest.guid;
        assert_eq!((shape.init, shape.operate), (3, 4));
        let sparkly = lair <= 50;
        assert_eq!((chest.spark, chest.shrine), (u8::from(sparkly), if count == 2 { 0x80 } else { 0 }), "seed {initial}");
        world.adopt_object(chest, unit);

        // Class, trap check (no trap), lock check and chest seed precede the Lair roll.
        for _ in 0..4 {
            seed.draw();
        }
        assert_eq!(seed.draw() % 100, lair);
        assert_eq!(*world.population.control_seed(), seed);
        if sparkly {
            seed.draw();
        }
        assert_eq!(seed.draw() % 100, gate);
        assert!(operate_with(&mut world, &mut map, guid, 9000, 0, true).result);
        assert_eq!(*world.population.control_seed(), seed, "seed {initial}");
        let expected = (count != 0).then_some(ObjectRequest::ChestDrops {
            guid, client: Some(0), count, quality, retry_magic: sparkly,
        });
        assert_eq!(world.object_requests, expected.as_slice(), "seed {initial}");
        world.object_requests.clear();
    }
}

/// For class 0x18d, the quality draw precedes a roll modulo 10,000 that selects the drop chain.
/// Reopening returns 1 without consuming a draw.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_unique_sparkly_chest_draws_its_drop_roll() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    let shape = world.population.object_shape(0x18d).unwrap();
    assert_eq!(shape.operate, operate::OPEN_SPARKLY_CHEST, "objects.txt row 0x18d");
    let place = first_object(&world, |o| o.shape.operate == operate::OPEN_SPARKLY_CHEST && world.rooms[o.room].level != TOWN_LEVEL);
    let room = &world.rooms[place.room];
    let [x0, y0] = [room.origin[0] * 5, room.origin[1] * 5];
    let [w, h] = [room.size[0] * 5, room.size[1] * 5];
    let at = (y0 + 3..y0 + h - 3)
        .flat_map(|y| (x0 + 3..x0 + w - 6).map(move |x| [x, y]))
        .find(|&[x, y]| map.check_vector(Some(place.room), x, y, 4, 4, 0xffff) == 0)
        .expect("a free cell");
    let guid = world.create_object(&mut map, 0x18d, at, place.room, 0).unwrap();
    let chest = world.object(guid).cloned().unwrap();
    world.frame = 3000;
    world.object_requests.clear();
    world.object_events.clear();
    let mut seed = world.population.control_seed().clone();
    let outcome = operate_with(&mut world, &mut map, guid, 9000, 6, false);
    if chest.spark & 1 != 0 {
        seed.draw();
    }
    let roll = seed.draw() % 10000;
    let mut fails = Vec::new();
    if world.population.control_seed().clone() != seed {
        fails.push("the draws".to_string());
    }
    let want = vec![ObjectRequest::SparklyChestDrops { guid, client: Some(0), roll }];
    let dropped: Vec<_> = world.object_requests.iter().filter(|r| !matches!(r, ObjectRequest::Event { .. })).cloned().collect();
    if !outcome.result || dropped != want {
        fails.push(format!("{outcome:?} requests {:?} want {want:?}", world.object_requests));
    }
    let opened = world.object(guid).unwrap();
    let mode = if chest.shape.modes[1] != 0 { 1 } else { 2 };
    if (opened.mode, opened.targetable) != (mode, false) {
        fails.push(format!("opened mode {} targetable {}", opened.mode, opened.targetable));
    }
    world.object_requests.clear();
    let before = world.population.control_seed().clone();
    let again = operate_with(&mut world, &mut map, guid, 9000, 6, false);
    if !again.result || !world.object_requests.is_empty() || world.population.control_seed().clone() != before {
        fails.push(format!("second operate {again:?} {:?}", world.object_requests));
    }
    // Callbacks 8 and 9 use the first matching regional class. The town's lone Rogue (152) leaves
    // the default 0xea. Blood Moor zombies 5..9 select 5 and skeletons 0..3 select 0.
    let town = world.trap_monster_class(TOWN_LEVEL);
    let moor_fields: Vec<i32> = {
        let wild = world.population.wild.iter().find(|w| w.id == 2).unwrap();
        wild.region.fields.iter().take(wild.region.counter).map(|f| f.class).collect()
    };
    let moor = world.trap_monster_class(2);
    let want = moor_fields.iter().find_map(|&c| match c {
        5..=9 => Some(5),
        0..=3 => Some(0),
        _ => None,
    });
    eprintln!("trap monsters: town {town:?}, Blood Moor {moor:?} from fields {moor_fields:?}");
    if town != Some(0xea) || moor != Some(want.unwrap_or(0xea)) {
        fails.push(format!("trap monsters town {town:?} moor {moor:?} fields {moor_fields:?}"));
    }
    assert!(fails.is_empty(), "{}", fails.join("
"));
}

fn waypoint_client(mut wire: TcpStream, script: Vec<u8>, travel: Option<u32>) -> Vec<u8> {
    wire.write_all(&script).unwrap();
    let mut received = Vec::new();
    let mut parsed = 2;
    let mut operated = false;
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        let read = wire.read(&mut chunk).unwrap();
        if read == 0 {
            break;
        }
        received.extend_from_slice(&chunk[..read]);
        while received.len() > parsed {
            let size = match s2c_frame_len(&received[parsed..]) {
                FrameLen::Complete(size) if parsed + size <= received.len() => size,
                FrameLen::Complete(_) | FrameLen::Incomplete => break,
                FrameLen::Unsupported => panic!(
                    "unframable server packet {:02x?}",
                    &received[parsed..received.len().min(parsed + 16)]
                ),
            };
            let packet = received[parsed..parsed + size].to_vec();
            parsed += size;
            if let (0x63, Some(level)) = (packet[0], travel) {
                // The nine-byte waypoint command (0x49) carries the waypoint GUID and level.
                let mut reply = vec![0x49];
                reply.extend_from_slice(&packet[1..5]);
                reply.extend_from_slice(&level.to_le_bytes());
                wire.write_all(&reply).unwrap();
            }
            if let Ok(ServerMessage::WorldObject(object)) = ServerMessage::decode(&packet)
                && object.unit_type == UNIT_OBJECT
                && object.object == WAYPOINT_CLASS as u16
                && !operated
            {
                operated = true;
                let mut reply = vec![0x13];
                reply.extend_from_slice(&u32::from(UNIT_OBJECT).to_le_bytes());
                reply.extend_from_slice(&object.unit_id.to_le_bytes());
                wire.write_all(&reply).unwrap();
            }
        }
    }
    received
}

fn split(stream: &[u8]) -> Vec<ServerMessage> {
    let mut rest = &stream[2..];
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else {
            panic!("unsplittable server packet")
        };
        if let Ok(message) = ServerMessage::decode(&rest[..size]) {
            out.push(message);
        }
        rest = &rest[size..];
    }
    out
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_town_waypoint_sends_its_list_over_tcp() {
    let planner = plan();
    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    // The waypoint's footprint from a populated copy of the same world.
    let (probe, _) = populated_world(&source, WorldSource::load(&mut data).unwrap().1);
    let waypoint = first_object(&probe, |o| o.class == WAYPOINT_CLASS);
    drop(probe);
    let tree = planner.bfs(planner.start);
    let [sx, sy] = waypoint.shape.size;
    let [ox, oy] = [waypoint.position[0] - sx / 2, waypoint.position[1] - sy / 2];
    // Nearest reachable cell inside the waypoint interaction bounds.
    let goal = *tree
        .iter()
        .filter(|(at, _)| {
            let [x, y] = **at;
            (ox - 1..=ox + sx + 1).contains(&x) && (oy - 1..=oy + sy + 1).contains(&y)
        })
        .min_by_key(|&(at, &(_, depth))| (depth, *at))
        .expect("a reachable cell beside the waypoint")
        .0;
    let points = waypoints(&path_to(&tree, goal));
    let world = World::new(&source, stage, start(), GAME).unwrap();
    let mut walker = world_client(1, b"Walker", planner.start, points.len(), WALKER_INTRO);
    walker.portal = vec![PortalStep::Operate];
    let config = WorldHost {
        clients: vec![walker],
        frames: 300 + 3 * points.len() as u32 * 8,
        quests: None,
    };
    let mut script = logon(b"Walker");
    for point in &points {
        script.extend(run_to(point[0] as u16, point[1] as u16));
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (stream, report) = thread::scope(|scope| {
        let wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(600)))
            .unwrap();
        let reader = scope.spawn(move || waypoint_client(wire, script, None));
        let report = serve_world(&listener, &config, world).unwrap();
        (reader.join().unwrap(), report)
    });
    let summary = format!(
        "portal {:#?}, walks {:?}, last {:?}, goal {goal:?}",
        report.portal,
        report.walks,
        report.positions.last()
    );
    assert_eq!(report.portal.len(), 1, "{summary}");
    let operated = &report.portal[0];
    // Guids follow the reveal order, so the operated object is identified by its 0x51 (the
    // waypoint class at the probe's position).
    let [guid] = operated.objects[..] else {
        panic!(
            "one operated object
{summary}"
        )
    };
    let messages = split(&stream);
    assert!(
        messages.iter().any(
            |m| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == guid
            && o.object == WAYPOINT_CLASS as u16
            && [i32::from(o.x), i32::from(o.y)] == waypoint.position)
        ),
        "{summary}"
    );
    assert!(
        operated
            .outcome
            .starts_with(&format!("operate {guid}: result true")),
        "{summary}"
    );
    let mut expected = vec![0x63];
    expected.extend_from_slice(&guid.to_le_bytes());
    expected.extend_from_slice(&[0x02, 0x01, 0x01, 0x00]);
    expected.extend_from_slice(&[0; 12]);
    assert!(
        stream
            .windows(expected.len())
            .any(|window| window == expected.as_slice()),
        "0x63 on the wire
{summary}"
    );
    // The runs move at most two subtiles per frame (no teleport) and every path was found.
    for frame in 1..report.positions.len() {
        let [a, b] = [report.positions[frame - 1][0], report.positions[frame][0]];
        assert!(
            (a[0] - b[0]).abs() <= 2 && (a[1] - b[1]).abs() <= 2,
            "jump {a:?} -> {b:?} at frame {frame}"
        );
    }
    assert!(
        report.walks.len() == points.len() && report.walks.iter().all(|walk| walk.3),
        "{summary}"
    );
}

/// Travel over TCP from town to the Cold Plains, Stony Field, Dark Wood and Black Marsh. Each trip
/// relocates the walker once to the destination waypoint. The town observer loses sight of the
/// walker when the old room disappears.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_town_waypoint_takes_the_walker_to_every_act_one_wild_waypoint_over_tcp() {
    let mut fails = Vec::new();
    for level in [COLD_PLAINS, 4, 5, 6] {
        if let Err(panic) = std::panic::catch_unwind(|| town_waypoint_trip(level)) {
            let text = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            fails.push(format!("level {level}: {text}"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("
---
"));
}

fn town_waypoint_trip(level: i32) {
    let planner = plan();
    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    assert!(
        source.wild_levels.iter().any(|wild| wild.id == level),
        "the act holds level {level}: {:?}",
        source.plains_error
    );
    let (probe, _) = populated_world(&source, WorldSource::load(&mut data).unwrap().1);
    let waypoint = first_object(&probe, |o| o.class == WAYPOINT_CLASS && probe.rooms[o.room].level == TOWN_LEVEL);
    drop(probe);
    let tree = planner.bfs(planner.start);
    let [sx, sy] = waypoint.shape.size;
    let [ox, oy] = [waypoint.position[0] - sx / 2, waypoint.position[1] - sy / 2];
    let goal = *tree
        .iter()
        .filter(|(at, _)| {
            let [x, y] = **at;
            (ox - 1..=ox + sx + 1).contains(&x) && (oy - 1..=oy + sy + 1).contains(&y)
        })
        .min_by_key(|&(at, &(_, depth))| (depth, *at))
        .expect("a reachable cell beside the waypoint")
        .0;
    let route = path_to(&tree, goal);
    let points = waypoints(&route);
    // The observer stands in town 6..10 cells off the waypoint and off the route.
    let idle = *tree
        .keys()
        .filter(|at| {
            let off = (at[0] - goal[0]).abs().max((at[1] - goal[1]).abs());
            (6..=10).contains(&off)
                && route
                    .iter()
                    .all(|r| (r[0] - at[0]).abs().max((r[1] - at[1]).abs()) >= 3)
                && planner.level(**at) == Some(TOWN_LEVEL)
        })
        .min_by_key(|at| ((at[0] - goal[0]).abs().max((at[1] - goal[1]).abs()), **at))
        .expect("an observer cell near the waypoint");
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    // The walker's saved record enables the destination.
    let plains_id = world.waypoint_id(level).expect("the destination waypoint id");
    let mut words = super::object_ops::new_waypoints();
    enable_waypoint(&mut words, plains_id);
    world.set_waypoints(0, words);
    let mut walker = world_client(1, b"Walker", planner.start, points.len(), WALKER_INTRO);
    walker.portal = vec![PortalStep::Operate, PortalStep::Waypoint];
    let observer = world_client(2, b"Idle", idle, 0, 0);
    // The 0x49 is read after frame 250 (the hostile delay); the destination rooms then run 150
    // more frames.
    let frames = 400 + 3 * route.len() as u32;
    let config = WorldHost { clients: vec![walker, observer], frames, quests: None };
    let mut script = logon(b"Walker");
    for point in &points {
        script.extend(run_to(point[0] as u16, point[1] as u16));
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (streams, report) = thread::scope(|scope| {
        let wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(600))).unwrap();
        let walker = scope.spawn(move || waypoint_client(wire, script, Some(level as u32)));
        let mut idle_wire = TcpStream::connect(address).unwrap();
        idle_wire.set_read_timeout(Some(Duration::from_secs(600))).unwrap();
        idle_wire.write_all(&logon(b"Idle")).unwrap();
        let idle = scope.spawn(move || {
            let mut received = Vec::new();
            idle_wire.read_to_end(&mut received).unwrap();
            received
        });
        let report = serve_world(&listener, &config, world).unwrap();
        ([walker.join().unwrap(), idle.join().unwrap()], report)
    });
    let summary = format!(
        "portal {:#?}, walks {:?}, changes {:?}",
        report.portal,
        report.walks,
        report
            .changes
            .iter()
            .filter(|c| c.client == 0)
            .map(|c| (c.frame, c.old, c.new, c.level_entry))
            .collect::<Vec<_>>()
    );
    assert_eq!(report.portal.len(), 2, "{summary}");
    let [operated, travel] = [&report.portal[0], &report.portal[1]];
    assert!(operated.outcome.starts_with("operate "), "{summary}");
    assert_eq!(travel.step, PortalStep::Waypoint, "{summary}");
    assert_eq!(travel.objects, operated.objects, "the 0x49 names the operated waypoint");
    assert!(travel.frame * 40 >= 10000, "{summary}");
    assert!(
        travel.outcome.starts_with(&format!("to level {level} ")),
        "{summary}"
    );
    // The relocation's room change enters the destination level from the town.
    let entry = report
        .changes
        .iter()
        .find(|c| c.client == 0 && c.frame >= travel.frame && report.rooms[c.new].0 == level)
        .unwrap_or_else(|| panic!("a destination room change\n{summary}"));
    assert_eq!(entry.level_entry, Some((TOWN_LEVEL, level)), "{summary}");
    let (_, origin, size) = report.rooms[entry.new];
    // The first frame position inside the destination room is the relocation's frame.
    let inside = |at: [i32; 2]| (0..2).all(|axis| (origin[axis] * 5..(origin[axis] + size[axis]) * 5).contains(&at[axis]));
    let jump = report
        .positions
        .iter()
        .position(|frame| inside(frame[0]))
        .unwrap_or_else(|| panic!("no position inside room {} {origin:?} {size:?}\n{summary}", entry.new));
    assert!(jump.abs_diff(travel.frame as usize) <= 1, "relocated at position {jump}\n{summary}");
    let landed = report.positions[jump][0];
    assert!(
        travel.outcome.contains(&format!("at [{}, {}]", landed[0], landed[1])),
        "landed at {landed:?}\n{summary}"
    );
    // The walker stays in place after the relocation (no run, no drift); before it, every
    // frame moves at most two subtiles.
    for frame in 1..report.positions.len() {
        let [a, b] = [report.positions[frame - 1][0], report.positions[frame][0]];
        if frame == jump {
            continue;
        }
        assert!(
            (a[0] - b[0]).abs() <= 2 && (a[1] - b[1]).abs() <= 2,
            "jump {a:?} -> {b:?} at frame {frame}\n{summary}"
        );
    }
    assert_eq!(*report.positions.last().unwrap(), vec![landed, idle], "{summary}");
    assert!(
        report.positions.iter().all(|frame| frame[1] == idle),
        "the observer stands still"
    );
    // The observer saw the walker in town and then lost it (0x0A of player 1).
    let observed = split(&streams[1]);
    assert!(
        observed.iter().any(|m| matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 0 && u.unit_id == PLAYER_GUID)),
        "the observer receives the walker's 0x0A\n{summary}"
    );
    // The walker received the destination rooms (0x07 with the level) and, standing in the act
    // spawn room, the 0x0D at its position plus 3.
    let walker_messages = split(&streams[0]);
    assert!(
        walker_messages.iter().any(|m| matches!(m, ServerMessage::RoomAdd(r) if i32::from(r.area) == level)),
        "the walker receives destination rooms\n{summary}"
    );
    assert!(travel.outcome.ends_with("spawn room move true"), "{summary}");
    assert!(
        walker_messages.iter().any(|m| matches!(m, ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id: PLAYER_GUID, hit_class: 1, x, y, .. })
            if [i32::from(*x), i32::from(*y)] == [landed[0] + 3, landed[1] + 3])),
        "the walker receives the 0x0D\n{summary}"
    );
}
