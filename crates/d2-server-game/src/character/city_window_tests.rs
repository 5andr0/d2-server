//! Approach the two rows of boundary presets from the City waypoint with a live client.

use std::collections::BTreeMap;

use d2_gs::{d2gs::Position, d2gs_messages::{ClientMessage, ServerMessage, c2s}, movement::MoveCommand};

use super::super::super::{pmode, relocate};
use super::{ACT_IV, CITY_OF_THE_DAMNED, LiveWorld, Peer, in_fortress, messages};
use crate::{
    live_handoff::ClassTables,
    monster::live::ai_view::SpawnRow,
    object_timers::slot,
    path::{COLLIDE_UNIT_RELATED, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
    preset_resources::{
        act1_town::moor_border::room_population::{MONSTER, SpawnSource},
        act45::RIVER_OF_FLAME,
    },
    world::{
        act45_tests::{EDGE_WINDOWS, Window, city_path, window_open},
        object_ops::operate,
        warp_tile::resolve_warp_destination,
    },
};

fn fire_deadlines(world: &LiveWorld) -> Vec<(u32, u32)> {
    let act = &world.act_slot(ACT_IV).world;
    let mut due: Vec<_> = act.object_events.iter()
        .filter(|e| e.kind == slot::TRAP && act.object(e.guid).is_some_and(|o|
            o.class == 345 && act.rooms[o.room].level == act.town_level))
        .map(|e| (e.guid, e.at)).collect();
    due.sort_unstable();
    due
}

struct Route {
    rows: BTreeMap<i32, SpawnRow>,
    expected: BTreeMap<Window, bool>,
    visibility: BTreeMap<Window, Vec<bool>>,
    sent: Vec<ServerMessage>,
}

impl Route {
    fn step(&mut self, world: &mut LiveWorld, peer: Peer) {
        // A room change allocates grids at frame end. Read each footprint before the
        // next frame can populate the room or stamp the window's own collision.
        let act = &world.act_slot(ACT_IV).world;
        for key @ (class, at @ [x, y]) in EDGE_WINDOWS {
            let owner = act.room_at(at).unwrap();
            if act.activation.is_allocated(owner) && !act.populated[owner] {
                let across = if class == 0x188 { [x, y - 1] } else { [x - 1, y] };
                let neighbor = act.room_at(across).unwrap();
                assert_eq!(act.activation.is_allocated(neighbor), class == 0x189, "first neighbor at {at:?}");
                let free = window_open(world.area.map(), act.global_room(owner), at, self.rows[&class]);
                assert!(self.expected.insert(key, free).is_none(), "second population at {at:?}");
            }
        }
        // The vacant Fortress still consumes the shared object stream. The first
        // two deadlines after arrival precede the next City room population.
        let frame = world.game.frame + 1;
        let history = (72..=79).contains(&frame).then(|| (fire_deadlines(world), act.population.control.read()));
        world.frame(frame, BTreeMap::new()).unwrap();
        let act = &world.act_slot(ACT_IV).world;
        if let Some((mut fires, mut seed)) = history {
            for (_, due) in &mut fires {
                if *due == frame {
                    *due = frame + 15 + seed.draw() % 35;
                }
            }
            assert_eq!(fire_deadlines(world), fires, "Fortress timers at {frame}");
            assert_eq!(act.population.control.read().words(), seed.words(), "object stream at {frame}");
        }
        // A detour can cross the same boundary more than once. Each interval
        // in view needs a fresh assignment of the same unit, separated by a removal.
        for key @ (_, position) in EDGE_WINDOWS {
            let room = act.room_at(position).unwrap();
            let visible = act.populated[room]
                && world.game.clients[0].adjacent_rooms.contains(&(act.global_room(room) as u32));
            let changes = self.visibility.entry(key).or_default();
            if changes.last().copied().unwrap_or(false) != visible {
                changes.push(visible);
            }
        }
        self.sent.extend(messages(world, peer));
    }
}

fn arrive() -> (LiveWorld, Peer, Route) {
    let (mut world, peer) = in_fortress();
    for frame in 8..70 {
        world.frame(frame, BTreeMap::new()).unwrap();
        world.flush(peer, false);
        if frame == 32 {
            let act = &world.act_slot(ACT_IV).world;
            for guid in [27, 28] {
                let fire = act.object(guid).unwrap();
                assert_eq!((fire.class, fire.shape.init, act.clients[fire.room]), (345, 22, 1));
            }
            assert_eq!(fire_deadlines(&world), [(27, 33), (28, 33)]);
            assert_eq!(act.population.control.read().words(), (0x99d5_67b1, 666));
        }
    }
    assert_eq!(fire_deadlines(&world), [(27, 79), (28, 72)]);
    let act = &world.act_slot(ACT_IV).world;
    assert_eq!(act.population.control.read().words(), (0xb90a_4f46, 0x60f3_a6bf));

    // Stage the town approach only. The waypoint command selects the City's arrival group.
    let wp = act.objects.iter().find(|o| o.shape.operate == operate::WAYPOINT && act.rooms[o.room].level == act.town_level)
        .expect("Fortress waypoint");
    let (room, at, waypoint_id) = (act.global_room(wp.room), wp.position, wp.guid);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, at)).unwrap().unwrap();
    world.apply(peer, &ClientMessage::Waypoint(c2s::Waypoint { waypoint_id, area: CITY_OF_THE_DAMNED as u32 }).encode());
    world.frame(70, BTreeMap::new()).unwrap();
    let mut data = world.data_root.open(world.expansion).unwrap();
    let (_, rows) = ClassTables::read(&mut data).unwrap().spawn_tables().unwrap();
    let mut route = Route {
        rows,
        expected: BTreeMap::new(),
        visibility: BTreeMap::new(),
        sent: messages(&mut world, peer),
    };
    route.step(&mut world, peer);
    assert_eq!(fire_deadlines(&world), [(27, 79), (28, 72)]);
    (world, peer, route)
}

fn at(world: &LiveWorld) -> [i32; 2] {
    world.slots[0].as_ref().unwrap().walker.path.subtile().map(i32::from)
}

fn north_of_row([x, y]: [i32; 2], row: i32) -> bool {
    (5640..5720).contains(&x) && y < row
}

fn next_leg(world: &LiveWorld, north_of: i32) -> Option<Position> {
    let start = at(world);
    let walker = &world.slots[0].as_ref().unwrap().walker;
    // Each cardinal first step still covers the player's center. Lift the walker's
    // footprint as pathfinding does, only on the copy used to choose the next click.
    let mut map = world.area.map().clone();
    walker.path.remove_unit_collision(&mut map);
    let act = &world.act_slot(ACT_IV).world;
    let path = city_path(act, &map, walker.path.room.unwrap(), start, |_, cell| north_of_row(cell, north_of))?;
    // Stop at the first turn so a command cannot cut through a blocked corner.
    let [x, y] = path.into_iter().skip(1).take(8)
        .take_while(|&[x, y]| x == start[0] || y == start[1]).last().unwrap();
    Some(Position { x: x as u16, y: y as u16 })
}

fn walk_north(world: &mut LiveWorld, peer: Peer, north_of: i32, route: &mut Route) {
    let deadline = world.game.frame + 400;
    let mut walked = false;
    loop {
        let [x, y] = at(world);
        if north_of_row([x, y], north_of) {
            assert!(walked, "crossed {north_of} without walking");
            route.step(world, peer);
            return;
        }
        assert!(world.game.frame < deadline, "stalled at {x},{y} northbound to {north_of}");
        let Some(target) = next_leg(world, north_of) else {
            // A moving monster can temporarily close a passage.
            route.step(world, peer);
            continue;
        };
        world.apply(peer, &MoveCommand::Walk(target).encode());
        for _ in 0..24 {
            let walking = world.slots[0].as_ref().unwrap().walker.moving == Some(pmode::WALK);
            let before = at(world);
            route.step(world, peer);
            walked |= walking && at(world) != before;
            if at(world) == [i32::from(target.x), i32::from(target.y)] || world.slots[0].as_ref().unwrap().walker.moving.is_none() {
                break;
            }
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn city_of_the_damned_waypoint_route_initializes_the_nine_edge_windows() {
    let (mut world, peer, mut route) = arrive();
    assert_eq!(at(&world), [5668, 5488]);
    let player = &world.slots[0].as_ref().unwrap().walker.path;
    let [x, y] = at(&world);
    let center = world.area.map().cell(player.room, x, y).unwrap();
    assert_eq!((player.collision_pattern, player.move_test_mask), (PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK));
    assert_ne!(center & player.move_test_mask & COLLIDE_UNIT_RELATED, 0, "occupied waypoint arrival");
    let act = &world.act_slot(ACT_IV).world;
    let current = act.local_room(world.game.clients[0].room.unwrap() as usize).unwrap();
    assert_eq!((act.rooms[current].level, act.rooms[current].origin), (CITY_OF_THE_DAMNED, [1128, 1096]));
    let river = act.rooms.iter().position(|r| r.level == RIVER_OF_FLAME && r.origin == [1556, 1240]).unwrap();
    let river_id = act.global_room(river) as u32;
    assert!(world.game.clients[0].adjacent_rooms.contains(&river_id));
    let warp = act.warp(2).unwrap();
    assert_eq!((warp.room, warp.class), (river, 70));
    let (city, class) = resolve_warp_destination(act, river, 70).expect("return to City");
    assert_eq!(act.rooms[city].level, CITY_OF_THE_DAMNED);
    assert_eq!(resolve_warp_destination(act, city, class), Some((river, 70)));
    assert!(act.room_warps(city).iter().any(|w| w.class == class));
    assert_eq!(route.sent.iter().filter(|m| matches!(m, ServerMessage::AssignWarp(w)
        if (w.unit_type, w.unit_id, w.class_id) == (5, 2, 70))).count(), 1);

    // The four north-facing footprints lack the row across y=5440 on first population.
    // The five west-facing ones first appear with their western neighbors on this approach.
    for (class, [x, y]) in EDGE_WINDOWS {
        let owner = act.room_at([x, y]).unwrap();
        assert_eq!(act.populated[owner], class == 0x188, "waypoint population at {x},{y}");
        if class == 0x188 {
            assert!(!act.activation.is_allocated(act.room_at([x, y - 1]).unwrap()));
        }
    }
    walk_north(&mut world, peer, 5480, &mut route);
    assert!(!world.game.clients[0].adjacent_rooms.contains(&river_id));
    assert_eq!(route.sent.iter().filter(|m| matches!(m, ServerMessage::RemoveUnit(u)
        if (u.unit_type, u.unit_id) == (5, 2))).count(), 1);
    let act = &world.act_slot(ACT_IV).world;
    for (class, [x, y]) in EDGE_WINDOWS {
        if class == 0x189 {
            for col in [x - 1, x] {
                assert_eq!(act.populated[act.room_at([col, y]).unwrap()], y >= 5400, "first crossing at {col},{y}");
            }
        }
    }
    walk_north(&mut world, peer, 5440, &mut route);

    // The first vacant sample is frame 72. At the eleventh one the empty
    // town can retire, cancelling both events even if the walk took a detour.
    while world.game.frame < 192 {
        route.step(&mut world, peer);
    }
    let act = &world.act_slot(ACT_IV).world;
    for guid in [27, 28] {
        assert!(act.object_disposals.iter().any(|&(frame, id, class, _, _)| (frame, id, class) == (192, guid, 345)));
        assert!(act.object(guid).is_none() && act.object_events.iter().all(|e| e.guid != guid));
    }
    // A retry can move a blocked window off the edge. Check for extra placements as well
    // as missing ones, including those outside the nine exact cells.
    for unit in &act.population.units {
        if unit.kind != MONSTER || !matches!(unit.class, 0x188 | 0x189) || act.rooms[unit.room].level != CITY_OF_THE_DAMNED {
            continue;
        }
        assert_eq!(unit.monster.as_ref().unwrap().source, SpawnSource::Preset);
        assert!(unit.resurrect);
        let tiles = &act.population.stage.rooms[unit.room - act.town_count];
        let [left, top] = tiles.origin.map(|v| v * 5);
        assert!(tiles.preset_units().iter().any(|&[kind, id, _, dx, dy]|
            (kind, id, [left + dx, top + dy]) == (MONSTER, unit.class, unit.position)),
            "displaced window at {:?}", unit.position);
    }
    for (class, [x, y]) in EDGE_WINDOWS {
        let owner = act.room_at([x, y]).unwrap();
        assert_eq!(act.rooms[owner].level, CITY_OF_THE_DAMNED);
        assert!(act.populated[owner], "unreached window {x},{y}");
        let tiles = &act.population.stage.rooms[owner - act.town_count];
        let [left, top] = tiles.origin.map(|v| v * 5);
        let across = if class == 0x188 { [x, y - 1] } else { [x - 1, y] };
        assert!(act.populated[act.room_at(across).unwrap()], "missing neighbor at {across:?}");
        assert_eq!(tiles.preset_units().iter().filter(|&&[kind, id, _, dx, dy]|
            (kind, id, left + dx, top + dy) == (MONSTER, class, x, y)).count(), 1, "preset {x},{y}");
        let units: Vec<_> = act.population.units.iter().filter(|u| u.kind == MONSTER && u.class == class
            && u.position == [x, y]).map(|u| (u.room, u.guid as u32)).collect();
        let assigned: Vec<_> = route.sent.iter().filter_map(|m| match m {
            ServerMessage::AssignNpc(n) if (i32::from(n.class_id), i32::from(n.x), i32::from(n.y)) == (class, x, y) => Some(n.unit_id),
            _ => None,
        }).collect();
        let free = route.expected[&(class, [x, y])];
        assert_eq!(free, class == 0x189, "first footprint at {x},{y}");
        if !free {
            assert!(units.is_empty() && assigned.is_empty(), "retried edge {x},{y}: {units:?} {assigned:?}");
        } else {
            assert_eq!(units.len(), 1, "west edge {x},{y}");
            assert_eq!(units[0].0, owner);
            let guid = units[0].1;
            let expected = &route.visibility[&(class, [x, y])];
            assert_eq!(expected.first(), Some(&true), "never in view at {x},{y}");
            let changes: Vec<_> = route.sent.iter().filter_map(|m| match m {
                ServerMessage::AssignNpc(n) if n.unit_id == guid => Some(true),
                ServerMessage::RemoveUnit(u) if (u.unit_type, u.unit_id) == (1, guid) => Some(false),
                _ => None,
            }).collect();
            assert_eq!(&changes, expected, "visibility at {x},{y}");
            assert_eq!(assigned, vec![guid; expected.iter().filter(|&&show| show).count()], "west edge {x},{y}");
        }
    }
}
