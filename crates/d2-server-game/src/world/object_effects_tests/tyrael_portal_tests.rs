//! Isolate the two return searches on the generated Lut Gholein grid.

use super::{Arc, LUT_GHOLEIN, TOWN_PORTAL, WorldSource, installed, place_player, populated_world, room_center};
use crate::{
    preset_resources::act1_town::rooms::SpawnPoint,
    quest::{PortalReturn, Seeds, Spawn, Target, int, unit},
    world::act45_live::run_with_world_seeds,
};

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tyrael_probes_the_ordinary_point_by_sevens_then_places_by_fives() {
    let mut archives = installed();
    let (mut source, stage) = WorldSource::generate_act2(&mut archives, 0).unwrap();
    // Supply distinct, single-choice markers in one room, independent of town file order.
    let plan = Arc::get_mut(&mut source.town.plan).unwrap();
    let town = plan.rooms.iter().position(|r| r.size == [8, 8]).unwrap();
    let [tx, ty] = plan.rooms[town].origin;
    plan.spawn_points = vec![
        SpawnPoint { tile: [tx + 2, ty + 2], spawn_type: 0xb },
        SpawnPoint { tile: [tx + 5, ty + 2], spawn_type: 0xc },
    ];
    let [x, y] = [tx * 5 + 13, ty * 5 + 13];
    let (mut world, map) = populated_world(&source, stage);
    let lair = world.rooms.iter().enumerate().filter(|(_, r)| r.level == 73)
        .max_by_key(|(_, r)| r.size[0].min(r.size[1])).unwrap().0;
    let (mut area, mut game) = place_player(&mut world, map, lair, &mut archives);
    let [fx, fy] = room_center(&world, lair);
    let spawn = Spawn::Portal { class: TOWN_PORTAL, room: Some(lair as u32), x: fx, y: fy, level: LUT_GHOLEIN, mode: 0 };
    // A completely blocked town cannot leave a lone field end that would grant credit.
    for grid in &mut area.map_mut().rooms {
        grid.cells.fill(1);
    }
    area.map_mut().rooms[lair].cells.fill(0);
    let before = world.objects.len();
    world.portal_hold[lair] = true;
    run_with_world_seeds(&mut world, &mut area, &mut game, |_, seeds| {
        assert!(seeds.spawn_portal(&spawn, PortalReturn::Tyrael).is_none());
    }).unwrap();
    assert_eq!(world.objects.len(), before);
    assert!(world.portal_hold[lair]);
    world.portal_hold[lair] = false;

    // Bit 0x10 allows the initial size-three spawns but blocks the portal searches.
    // Open only the second ring of the increment-five search around each marker.
    let prepare_town = |map: &mut crate::path::CollisionMap, allow_probe: bool| {
        map.rooms[town].cells.fill(0x10);
        for dx in [6, 21] {
            map.remove_vector(Some(town), x + dx, y - 6, 3, 3, 0x10);
        }
        if allow_probe {
            map.remove_vector(Some(town), x - 8, y - 8, 3, 3, 0x10);
        }
    };
    let mut expected_seed = world.town_level_seed.clone();
    // Both the ordinary caller with a clear probe and Tyrael with a failed probe
    // use the ordinary marker. Only Tyrael draws a second preset.
    for pending in [false, true] {
        prepare_town(area.map_mut(), !pending);
        let field = run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
            let i = q.find(int::TOMBS).unwrap();
            q.list[i].sp.a2q6.portal_spawn_in_progress = pending;
            let field = q.spawn(spawn.clone(), seeds).unwrap();
            q.list[i].sp.a2q6.portal_spawn_in_progress = false;
            field.guid
        }).unwrap();
        expected_seed.draw();
        if pending {
            expected_seed.draw();
        }
        assert_eq!(world.town_level_seed, expected_seed);
        let partner = world.object(field).unwrap().pair.unwrap();
        assert_eq!(world.object(partner).unwrap().position, [x + 6, y - 6]);
        world.free_object(area.map_mut(), partner);
        world.free_object(area.map_mut(), field);
    }

    // Only the ordinary point has a free increment-seven ring. Its result qualifies
    // Tyrael's marker but must never become the actual return position.
    prepare_town(area.map_mut(), true);
    let npc = Target { class: 0xfb, unit_type: unit::MONSTER, room: Some(lair as u32), ..Target::default() };
    run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
        q.on_npc_gossip(0, Some(npc), 0x12e, seeds);
    }).unwrap();
    let field = world.objects.iter().find(|o| o.class == TOWN_PORTAL && o.room == lair).unwrap();
    let partner = world.object(field.pair.unwrap()).unwrap();
    assert_eq!((partner.room, partner.position), (town, [x + 21, y - 6]));
    assert_eq!(partner.pair, Some(field.guid));
}
