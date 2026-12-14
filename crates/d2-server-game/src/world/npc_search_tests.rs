//! Compare quest NPC placement on the population grid and the live collision map.

use super::{COMMITTED_MAP_SEED, GAME, HARROGATH, World, WorldSource, act45_live, installed, start};
use crate::{
    path::{COLLIDE_MONSTER, CollisionMap},
    preset_resources::act1_town::{
        moor_border::room_population::{MONSTER, OBJECT},
        rooms::PresetUnitKind,
    },
};

const LARZUK: i32 = 0x1ff;
const TOWN_ANYA: i32 = 0x200;
const NIHLATHAK: i32 = 0x202;
const THAWED_ANYA: i32 = 0x20f;
const FROZEN_RIVER: i32 = 114;

fn check_near(world: &mut World<'_>, map: &mut CollisionMap, room: usize, at: [i32; 2], expected: (usize, [i32; 2])) {
    let (guid, spawns) = world.spawn_quest_monster_near(map, room, at, true, THAWED_ANYA).unwrap();
    let npc = spawns.iter().find(|s| Some(s.guid) == guid).unwrap();
    assert_eq!(npc.class, Some(THAWED_ANYA));
    assert_eq!((npc.room as usize, [npc.x, npc.y]), expected, "marker {at:?}");
    assert!(world.spawn_traits.iter().any(|t| t.guid == npc.guid && t.resurrect));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn monster_near_uses_the_first_clear_square_even_at_a_room_edge() {
    let (source, stage) = WorldSource::generate_act5(&mut installed(), COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let room = (0..world.town_count).find(|&r| world.rooms[r].size.iter().all(|&n| n >= 5)).unwrap();
    world.init_room_ex(&mut map, room).unwrap();
    let left = map.rooms[room].x0;
    let [x, y] = [left + 12, map.rooms[room].y0 + 12];
    for (at, obstacle, expected) in [
        ([x, y], None, [x - 1, y + 1]),
        // Just the corner of the first 5-by-5 square is obstructed.
        ([x, y], Some([x - 4, y + 2]), [x, y + 2]),
        ([x, y], Some([x - 2, y]), [x - 4, y + 4]),
        // No neighbor is allocated to the left. The whole square must fit.
        ([left, y], None, [left + 3, y + 5]),
    ] {
        map.rooms[room].cells.fill(0);
        if let Some([ox, oy]) = obstacle {
            map.add_vector(Some(room), ox, oy, 1, 1, COLLIDE_MONSTER);
        }
        let site = act45_live::find_spawnable_location(&map, room, at, 2, COLLIDE_MONSTER, 100);
        assert_eq!(site, Some((room, expected)));
        check_near(&mut world, &mut map, room, at, site.unwrap());
    }

    // Leave only one clear footprint, at the first probe of radius 17.
    let bottom = map.rooms[room].y0;
    let at = [left + 20, bottom + 3];
    map.rooms[room].cells.fill(COLLIDE_MONSTER);
    map.remove_vector(Some(room), left + 2, bottom + 19, 5, 5, COLLIDE_MONSTER);
    let site = act45_live::find_spawnable_location(&map, room, at, 2, COLLIDE_MONSTER, 100);
    assert_eq!(site, Some((room, [left + 3, bottom + 20])));
    check_near(&mut world, &mut map, room, at, site.unwrap());
}

/// Run the placement rolls separately from the marker initializer, starting with
/// the same room seed. Even on clear terrain Larzuk starts on a ring around the site.
fn direct_spawn(world: &mut World<'_>, map: &CollisionMap, room: usize, at: [i32; 2], class: i32) -> (usize, [i32; 2]) {
    let grid = &map.rooms[room];
    let probe = if class != LARZUK && (at[0] == grid.x0 + grid.width - 1 || at[1] == grid.y0 + grid.height - 1) {
        // A marker on the last row or column exhausts all 21 diagonal steps.
        [at[1], at[1] + 21]
    } else {
        at
    };
    let site = act45_live::find_spawnable_location(map, room, probe, 2, COLLIDE_MONSTER, 100);
    let (room, pos) = if class == LARZUK { site.unwrap() } else { site.unwrap_or((room, at)) };
    let radii: &[i32] = if class == LARZUK { &[5] } else { &[-1, 5] };
    for &radius in radii {
        if let Some(index) = world.population.spawn_quest_monster_at_room_pos(room, pos, class, 1, radius, 0).unwrap() {
            let unit = &world.population.units[index];
            return (unit.room, unit.position);
        }
    }
    panic!("no placement near {pos:?} for class {class}");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn harrogath_markers_and_frozen_river_revival_match_direct_placement() {
    let (source, stage) = WorldSource::generate_act5(&mut installed(), COMMITTED_MAP_SEED).unwrap();
    let mut direct = World::new(&source, stage.clone(), start(), GAME).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let mut other = direct.map.take().unwrap();
    for room in 0..world.rooms.len() {
        if matches!(world.rooms[room].level, HARROGATH | FROZEN_RIVER) {
            world.init_room_ex(&mut map, room).unwrap();
            direct.init_room_ex(&mut other, room).unwrap();
        }
    }
    world.population.quest_view.act45.a5q3_anya_state = 2;
    for (init, class) in [(71, LARZUK), (66, TOWN_ANYA), (68, NIHLATHAK)] {
        // Isolate each marker on the same terrain, including stitched tile edges.
        for room in 0..world.town_count {
            let cells = &map.rooms[room].cells;
            world.population.active_mut(room).unwrap().cells.clone_from(cells);
            direct.population.active_mut(room).unwrap().cells.clone_from(cells);
        }
        let marker = source.town.plan.preset_units.as_ref().unwrap().iter().find(|u| {
            u.kind == PresetUnitKind::Object && u.flags & 1 == 0
                && world.population.object_shape(u.class_id).is_ok_and(|s| s.init == init)
        }).expect("Harrogath quest marker");
        let at = marker.position;
        let room = world.room_at(at).unwrap();
        let expected = direct_spawn(&mut direct, &map, room, at, class);
        world.population.create_live_object(marker.class_id, at, room, marker.mode).unwrap();
        let view = &world.population.quest_view.act45;
        let (spawned, guid) = match class {
            LARZUK => (view.a5q1_larzuk_spawned, view.a5q1_larzuk_guid),
            TOWN_ANYA => (view.a5q3_town_anya_spawned, view.a5q3_town_anya_guid),
            NIHLATHAK => (view.a5q3_rescued_anya_alive, view.a5q3_rescued_anya_guid),
            _ => unreachable!(),
        };
        assert!(spawned);
        let npc = world.population.units.iter().find(|u| u.kind == MONSTER && u.guid as u32 == guid).unwrap();
        assert_eq!((npc.class, npc.room, npc.position, npc.resurrect), (class, expected.0, expected.1, true));
    }

    let (room, at) = world.population.stage.rooms.iter().enumerate().find_map(|(i, r)| {
        if r.level != FROZEN_RIVER {
            return None;
        }
        let &[_, _, _, x, y] = r.preset_units().iter().find(|u| u[0] == OBJECT && u[1] == 460)?;
        Some((world.town_count + i, [r.origin[0] * 5 + x, r.origin[1] * 5 + y]))
    }).expect("Frozen River marker");
    for &near in world.adjacent(room) {
        direct.population.active_mut(near).unwrap().cells.clone_from(&map.rooms[near].cells);
    }
    let expected = direct_spawn(&mut direct, &map, room, at, THAWED_ANYA);
    check_near(&mut world, &mut map, room, at, expected);
}
