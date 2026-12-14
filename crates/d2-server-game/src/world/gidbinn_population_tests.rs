use super::*;
use crate::{
    character::live_world::live_quest_view,
    egress::frame,
    live_quest_tests::queued_frames,
    preset_resources::act1_town::rooms::PresetUnitKind,
    world::{generated::KURAST_DOCKTOWN, host, transition},
};
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, skill_casts::CastPacket};

fn altar_packets(client: &Client, guid: u32) -> Vec<ServerMessage> {
    queued_frames(client)
        .iter()
        .map(|packet| ServerMessage::decode(packet).unwrap())
        .filter(|message| match message {
            ServerMessage::WorldObject(o) => o.unit_id == guid,
            ServerMessage::Cast(CastPacket::ObjectState { unit_id, .. }) => *unit_id == guid,
            ServerMessage::RemoveUnit(u) => u.unit_type == qunit::OBJECT && u.unit_id == guid,
            _ => false,
        })
        .collect()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_altar_sends_neutral_state_on_population_only() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    world.add_players(1);
    let altar = source.town.plan.preset_units.as_ref().unwrap().iter()
        .find(|u| u.kind == PresetUnitKind::Object && u.class_id == 0xfb && u.flags & 1 == 0)
        .expect("Kurast Docks altar");
    assert_eq!(altar.mode, 0);
    let room = world.town_room_of_tile(altar.position.map(|v| v / 5)).unwrap();
    assert_eq!(world.rooms[room].level, KURAST_DOCKTOWN);
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    game.clients[0].room = None;
    game.clients[0].level_act = Some(2);

    // The client sees the room before the first population pass creates the altar.
    transition::on_client_room_change(&mut world, Some(&mut area), &mut game, &[], 0, room).unwrap();
    assert_eq!(world.clients[room], 1);
    assert!(!world.populated[room]);
    game.clients[0].queue = Default::default();
    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    world.init_new_rooms(area.map_mut()).unwrap();
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());
    host::link_population(&mut world, &mut area, &mut game, &[], &[]);
    frame::update_single_client(&mut game, 0).unwrap();

    let blade = &area.quests().unwrap().quest(int::BLADE).sp.a3q3;
    let guid = blade.serpent_object_guid.expect("registered altar");
    let object = world.object(guid).unwrap();
    assert_eq!((object.room, object.class, object.shape.init, object.mode), (room, altar.class_id, 39, 0));
    assert_eq!(object.position, altar.position);
    assert_eq!([blade.altar_x, blade.altar_y], altar.position);
    assert_eq!(blade.serpent_object_frames, object.shape.frame_cnt[1]);
    let [x, y] = altar.position;
    let assignment = ServerMessage::WorldObject(s2c::WorldObject {
        unit_type: qunit::OBJECT, unit_id: guid, object: altar.class_id as u16,
        x: x as u16, y: y as u16, object_param: 0, interact_type: 0,
    });
    let state = ServerMessage::Cast(CastPacket::ObjectState {
        unit_type: qunit::OBJECT, unit_id: guid, message: 3, targetable: false, anim_mode: 0,
    });
    assert_eq!(altar_packets(&game.clients[0], guid), [assignment.clone(), state]);
    frame::process_unit_update_flags(&mut game);

    game.clients[0].queue = Default::default();
    host::flush_object_updates(&mut world, &mut game);
    frame::update_single_client(&mut game, 0).unwrap();
    assert!(altar_packets(&game.clients[0], guid).is_empty());
    frame::process_unit_update_flags(&mut game);

    transition::clear_client_room(&mut world, Some(&mut area), &mut game, &[], 0).unwrap();
    let removal = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: qunit::OBJECT, unit_id: guid });
    assert_eq!(altar_packets(&game.clients[0], guid), [removal]);
    game.clients[0].queue = Default::default();
    transition::on_client_room_change(&mut world, Some(&mut area), &mut game, &[], 0, room).unwrap();
    assert_eq!(altar_packets(&game.clients[0], guid), [assignment]);

    // Ormus reaches the altar during monster AI, before this frame's object pass.
    game.clients[0].queue = Default::default();
    game.frame += 1;
    let due = game.frame + (world.object(guid).unwrap().shape.frame_cnt[1] >> 8) + 1;
    let q = area.quests_mut().unwrap();
    let other = Request::SetMode { unit: crate::quest::UnitRef { unit_type: qunit::MONSTER, guid }, mode: 1 };
    q.request(other.clone());
    crate::quest::a3q3::activate_serpent_object(q);
    q.request(Request::SaveFile);
    host::object_timers(&mut world, &mut area, &mut game).unwrap();
    frame::update_single_client(&mut game, 0).unwrap();
    assert_eq!(altar_packets(&game.clients[0], guid), [ServerMessage::Cast(CastPacket::ObjectState {
        unit_type: qunit::OBJECT, unit_id: guid, message: 3, targetable: false, anim_mode: 1,
    })]);
    let events = world.object_events.iter().filter(|e| e.guid == guid && e.kind == slot::OPEN);
    assert_eq!(events.map(|e| e.at).collect::<Vec<_>>(), [due]);
    assert_eq!(area.quests().unwrap().requests, [other, Request::SaveFile]);
}
