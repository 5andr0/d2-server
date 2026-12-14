//! Population and room updates on the waypoint trip from Pandemonium Fortress to the City.

use std::collections::BTreeMap;

use d2_gs::{d2gs_messages::{ServerMessage, s2c}, skill_casts::CastPacket};

use super::{super::{LiveWorld, itemtail_tests::messages}, gameseed_tests::player};
use crate::{
    data_source::DataRoot,
    egress::frame::STATE_IN_GAME,
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    preset_resources::{act1_town::moor_border::room_population::Components, act45::CITY_OF_THE_DAMNED},
    world::object_ops::WaypointTravel,
};

const ACT_IV: u8 = 3;

#[path = "city_window_tests.rs"]
mod city_window_tests;

#[path = "river_guard_tests.rs"]
mod river_guard_tests;

fn in_fortress() -> (LiveWorld, Peer) {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let (client, mut actor) = player(1, "CityTraveler");
    actor.act = ACT_IV;
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &actor, 22).unwrap();
    assert_eq!(world.rng.monster_seed(), 0x2d10_7388);
    world.admit(peer, client, &actor, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    (world, peer)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn city_waypoint_uses_the_generated_roster_and_sends_mixed_room_updates_in_order() {
    let (mut world, peer) = in_fortress();
    // Check the installed roster before any spawns can add classes to it.
    let region = &world.area.st.level_regions[&CITY_OF_THE_DAMNED];
    let field = region.fields.iter().find(|f| f.class_id == 361).expect("City megademon");
    assert_eq!(field.count, 3);
    assert_eq!(field.variants[1][5], 1, "right hand of the second appearance");

    // The two town fires share the object stream with the City. Each runs once
    // 25 frames after creation. Depart before either of the rearmed events fires.
    for frame in 1..=56 {
        world.frame(frame, BTreeMap::new()).unwrap();
        world.flush(peer, false);
    }
    assert_eq!(world.act_slot(ACT_IV).world.population.control.read().words(), (0xb90a_4f46, 0x60f3_a6bf));
    world.finish_waypoint(0, WaypointTravel { level: CITY_OF_THE_DAMNED, spawn_kind: 0 }).unwrap();
    // The room change activates the neighbors. The next frame populates them for this client.
    world.frame(57, BTreeMap::new()).unwrap();
    world.flush(peer, false);
    world.frame(58, BTreeMap::new()).unwrap();
    let updates = messages(&mut world, peer);

    let act = &world.act_slot(ACT_IV).world;
    let unit = act.population.units.iter().find(|u| u.guid == 15 && u.monster.is_some()).expect("monster 15");
    let room = &act.rooms[unit.room];
    assert_eq!((room.level, room.origin), (CITY_OF_THE_DAMNED, [1136, 1096]));
    assert_eq!((unit.class, unit.position, unit.initial_seed.words()), (361, [5715, 5483], (0xdbe7_1284, 666)));
    let spawn = unit.monster.as_ref().unwrap();
    assert_eq!(spawn.containing, Some(unit.room));
    assert_eq!(spawn.components, Components::Pack(1));

    assert_mixed_updates(&updates);
}

fn assert_mixed_updates(updates: &[ServerMessage]) {
    use ServerMessage::{AddState, AssignNpc, AssignWarp, Cast, NpcStop, WorldObject};

    // Object initialization places the soul first, so the newest-first update walk sends it second.
    let object = updates.iter().position(|m| matches!(m, WorldObject(o) if o.unit_id == 0x40)).expect("soul spawner");
    assert!(matches!(
        &updates[object..],
        [WorldObject(o), Cast(CastPacket::ObjectState { unit_type: 2, unit_id: 0x40, .. }),
         AssignNpc(soul), AddState(state), NpcStop(stop), ..]
        if o.object == 369 && (o.x, o.y) == (5676, 5445)
            && (soul.unit_id, soul.class_id, soul.x, soul.y) == (0x17, 404, o.x, o.y)
            && (state.unit_type, state.unit_id, stop.unit_id) == (1, 0x17, 0x17)
    ), "object 0x40 and its trapped soul must be consecutive");

    let demon = updates.iter().position(|m| matches!(m, AssignNpc(npc) if npc.unit_id == 15)).expect("megademon assignment");
    assert_eq!(updates[demon], AssignNpc(s2c::AssignNpc {
        unit_id: 15, class_id: 361, x: 5715, y: 5483, life: 128, bits: vec![0x11, 0x04, 0, 0],
    }));

    // The River room's warp entered before its objects and monster. It closes the population pass.
    let last = updates.iter().rposition(|m| matches!(m, AssignNpc(_) | WorldObject(_) | AssignWarp(_))).expect("room updates");
    assert!(object < demon && demon < last, "soul spawner, megademon, then River warp");
    assert!(matches!(
        &updates[..=last],
        [.., AssignNpc(npc), AddState(state), NpcStop(stop), WorldObject(a), WorldObject(b),
         WorldObject(c), WorldObject(d), AssignWarp(warp)]
        if (npc.unit_id, npc.class_id, state.unit_id, stop.unit_id) == (5, 153, 5, 5)
            && [a.unit_id, b.unit_id, c.unit_id, d.unit_id] == [0x2e, 0x2d, 0x2c, 0x2b]
            && (warp.unit_id, warp.class_id) == (2, 70)
    ), "the River monster and objects must precede warp 2");
}
