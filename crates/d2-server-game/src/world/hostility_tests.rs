//! Hostility silently blocks other players' portals. Even the owner hears sound 0x13 and cannot
//! enter for 5,000 ms after declaring hostility. Also check the opening timer on an unpaired
//! portal.

use super::generated::{MOOR_LEVEL, WorldSource};
use super::object_ops::operate;
use super::object_ops_tests::{first_object, populated_world};
use super::portal::{Hostility, PortalOperate, REFUSED_HOSTILE_PLAYER};
use super::tests::installed;
use crate::object_timers::slot;

const OWNER: u32 = 1;
const OTHER: u32 = 2;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_hostile_player_uses_only_its_own_portal_and_waits_the_hostile_delay() {
    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    // A populated Blood Moor room (a sparkly chest's) and its first free 4x4 cell.
    let room = first_object(&world, |o| o.shape.operate == operate::OPEN_SPARKLY_CHEST && world.rooms[o.room].level == MOOR_LEVEL).room;
    let r = &world.rooms[room];
    let [x0, y0, w, h] = [r.origin[0] * 5, r.origin[1] * 5, r.size[0] * 5, r.size[1] * 5];
    let at = (y0 + 3..y0 + h - 3)
        .flat_map(|y| (x0 + 3..x0 + w - 6).map(move |x| [x, y]))
        .find(|&[x, y]| map.check_vector(Some(room), x, y, 4, 4, 0xffff) == 0)
        .expect("a free cell");
    let cast = world.town_portal_scroll(&mut map, 0, OWNER, room, at).unwrap();
    let (field, _) = cast.portals.expect("the scroll made a pair");
    let party = |_: u32| None;
    let tick = 100_000;
    let mut operate = |world: &mut super::generated::World<'_>, player: u32, hostile: Hostility| {
        world.operate_portal(&mut map, None, 0, player, room, field, tick, hostile, &party, &[], true, &mut Vec::new()).unwrap()
    };
    let hostile = Hostility { delay_tick: 0, has_hostile_player: true };
    // Another player with a hostile player: refused before the delay and the ownership tests.
    let r = operate(&mut world, OTHER, hostile);
    assert!(matches!(r, PortalOperate::Refused(REFUSED_HOSTILE_PLAYER)), "{r:?}");
    // Ownership bypasses the hostility check but the five-second delay still applies.
    let recent = Hostility { delay_tick: tick - 4999, has_hostile_player: true };
    let r = operate(&mut world, OWNER, recent);
    assert!(matches!(r, PortalOperate::Refused("hostile delay")), "{r:?}");
    // At 5000 ms the owner goes through.
    let old = Hostility { delay_tick: tick - 5000, has_hostile_player: true };
    let r = operate(&mut world, OWNER, old);
    assert!(matches!(r, PortalOperate::Destination { .. }), "{r:?}");
}

/// A town portal whose pair is gone, entered while still operating (mode 1), takes event 1 at
/// the end of its Operating animation; the event opens it (mode 2). The pair of an owner who
/// enters its own portal closes instead, without the event.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn an_unpaired_portal_opens_at_the_end_of_its_operating_animation() {
    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    let room = first_object(&world, |o| o.shape.operate == operate::OPEN_SPARKLY_CHEST && world.rooms[o.room].level == MOOR_LEVEL).room;
    let r = &world.rooms[room];
    let [x0, y0, w, h] = [r.origin[0] * 5, r.origin[1] * 5, r.size[0] * 5, r.size[1] * 5];
    let at = (y0 + 3..y0 + h - 3)
        .flat_map(|y| (x0 + 3..x0 + w - 6).map(move |x| [x, y]))
        .find(|&[x, y]| map.check_vector(Some(room), x, y, 4, 4, 0xffff) == 0)
        .expect("a free cell");
    let cast = world.town_portal_scroll(&mut map, 0, OWNER, room, at).unwrap();
    let (field, town) = cast.portals.expect("the scroll made a pair");
    // Another client entering a paired portal: no event, nothing closes.
    world.object_mut(field).unwrap().mode = 1;
    assert_eq!(world.close_after_entry(&mut map, 1, field), (Vec::new(), false));
    // Without its pair the portal still operating arms event 1.
    world.free_object(&mut map, town);
    world.object_events.retain(|e| e.guid != field);
    world.frame = 500;
    let due = world.frame + world.object(field).unwrap().shape.mode_end(1);
    assert!(due > world.frame);
    assert_eq!(world.close_after_entry(&mut map, 1, field), (Vec::new(), true));
    let events: Vec<(u8, u32)> = world.object_events.iter().filter(|e| e.guid == field).map(|e| (e.kind, e.at)).collect();
    assert_eq!(events, vec![(slot::OPEN, due)]);
    world.dispatch_object_events(&mut map, due - 1).unwrap();
    assert_eq!(world.object(field).unwrap().mode, 1, "not before the animation ends");
    world.dispatch_object_events(&mut map, due).unwrap();
    assert_eq!(world.object(field).unwrap().mode, 2, "event 1 opens the portal");
    // A portal already open arms nothing.
    assert_eq!(world.close_after_entry(&mut map, 1, field), (Vec::new(), false));
}
