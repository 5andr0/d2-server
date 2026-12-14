use super::*;
use crate::{
    character::live_world::live_quest_view,
    egress::frame,
    live_quest_tests::queued_frames,
    preset_resources::act1_town::moor_border::room_population::OBJECT,
    world::{host, portal::WorldObject, transition},
};
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, skill_casts::CastPacket};

fn object_packets(client: &Client, guid: u32) -> Vec<ServerMessage> {
    queued_frames(client)
        .iter()
        .map(|packet| ServerMessage::decode(packet).unwrap())
        .filter(|message| match message {
            ServerMessage::WorldObject(o) => o.unit_id == guid,
            ServerMessage::Cast(CastPacket::ObjectState { unit_id, .. }) => *unit_id == guid,
            _ => false,
        })
        .collect()
}

fn assignment(object: &WorldObject, mode: u8) -> ServerMessage {
    ServerMessage::WorldObject(s2c::WorldObject {
        unit_type: 2,
        unit_id: object.guid,
        object: object.class as u16,
        x: object.position[0] as u16,
        y: object.position[1] as u16,
        object_param: mode,
        interact_type: 0,
    })
}

fn state(object: &WorldObject, mode: u32) -> ServerMessage {
    ServerMessage::Cast(CastPacket::ObjectState {
        unit_type: 2,
        unit_id: object.guid,
        message: 3,
        targetable: object.shape.selectable[0] != 0,
        anim_mode: mode,
    })
}

fn check_reveal<const N: usize>(world: &mut World<'_>, area: &mut Area, game: &mut Game, room: usize, objects: [u32; N], mode: u8) {
    transition::clear_client_room(world, Some(area), game, &[], 0).unwrap();
    game.clients[0].queue = Default::default();
    transition::on_client_room_change(world, Some(area), game, &[], 0, room).unwrap();
    for guid in objects {
        let object = world.object(guid).unwrap();
        assert_eq!(object.mode, mode);
        assert_eq!(object_packets(&game.clients[0], guid), [assignment(object, mode)]);
    }
}

// Reveal the neighborhood before the first population pass creates the quest object.
fn populate_act3_preset(world: &mut World<'_>, area: &mut Area, game: &mut Game, level: i32, class: i32) -> usize {
    game.clients[0].room = None;
    game.clients[0].level_act = Some(2);

    let stage = &mut world.population.stage;
    let index = (0..stage.rooms.len()).find(|&i| {
        if stage.rooms[i].level != level {
            return false;
        }
        stage.create_monster_presets(i).unwrap();
        stage.rooms[i].preset_units().iter().any(|&[kind, id, mode, _, _]| (kind, id, mode) == (OBJECT, class, 0))
    }).unwrap_or_else(|| panic!("missing neutral preset {class} on level {level}"));
    let room = world.town_count + index;
    transition::on_client_room_change(world, Some(area), game, &[], 0, room).unwrap();
    assert!(!world.populated[room]);
    game.clients[0].queue = Default::default();
    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    world.init_new_rooms(area.map_mut()).unwrap();
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());
    host::link_population(world, area, game, &[], &[]);
    frame::update_single_client(game, 0).unwrap();
    room
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn lam_esen_tome_sends_neutral_state_on_population_only() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    world.add_players(1);
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    let room = populate_act3_preset(&mut world, &mut area, &mut game, 94, 193);
    let tome = world.room_objects(room).into_iter().find(|o| o.class == 193).unwrap();
    let guid = tome.guid;
    assert_eq!((tome.shape.init, tome.mode), (23, 0));
    assert_eq!(object_packets(&game.clients[0], guid), [assignment(tome, 0), state(tome, 0)]);
    frame::process_unit_update_flags(&mut game);
    check_reveal(&mut world, &mut area, &mut game, room, [guid], 0);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn sewer_stairs_send_neutral_state_on_population_only() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    world.add_players(1);
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    let room = populate_act3_preset(&mut world, &mut area, &mut game, 92, 366);
    let khalim = &area.quests().unwrap().quest(int::KHALIM).sp.a3q2;
    assert!(khalim.sewer_stairs_initialized);
    let guid = khalim.sewer_stairs_guid;
    let stairs = world.object(guid).unwrap();
    assert_eq!((stairs.room, stairs.class, stairs.shape.init, stairs.mode), (room, 366, 41, 0));
    assert_eq!(object_packets(&game.clients[0], guid), [assignment(stairs, 0), state(stairs, 0)]);
    frame::process_unit_update_flags(&mut game);
    check_reveal(&mut world, &mut area, &mut game, room, [guid], 0);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn guardian_bridge_and_gate_send_neutral_state_on_population_only() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    world.add_players(1);
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    let room = populate_act3_preset(&mut world, &mut area, &mut game, 102, 341);

    let guardian = &area.quests().unwrap().quest(int::GUARDIAN).sp.a3q6;
    assert!(guardian.bridge_valid && guardian.bridge2_valid);
    let (bridge, gate) = (guardian.bridge2_guid, guardian.bridge_guid);
    for (guid, class, init) in [(bridge, 341, 45), (gate, 342, 44)] {
        let object = world.object(guid).unwrap();
        assert_eq!((object.class, object.shape.init, object.mode), (class, init, 0));
        assert_eq!(world.clients[object.room], 1);
        assert_eq!(object_packets(&game.clients[0], guid), [assignment(object, 0), state(object, 0)]);
    }
    frame::process_unit_update_flags(&mut game);
    check_reveal(&mut world, &mut area, &mut game, room, [bridge, gate], 0);

    let deck = world.object(bridge).unwrap();
    let [x, y] = deck.position;
    let west = [x - deck.shape.size[0] / 2 - 2, y];
    let mask = deck.shape.collision_type;
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, room, west);
    act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, _| {
        let boss = Target {
            guid: 0x7fff_ffff, class: 0xf2, unit_type: qunit::MONSTER,
            room: Some(room as u32), x: west[0], y, ..Target::default()
        };
        assert!(q.attach(boss.guid, int::GUARDIAN));
        q.on_monster_killed(boss, Some(0), None, &mut TestNoSeeds);
    }).unwrap();
    let gate_delay = (world.object(gate).unwrap().shape.frame_cnt[1] >> 8).max(1);
    assert!(world.object_events.iter().any(|e| e.guid == gate && e.kind == slot::OPEN && e.at == world.frame + gate_delay));

    // The gate finishes silently on event 1. Both bridge polls send an update.
    game.clients[0].queue = Default::default();
    for elapsed in 0..=gate_delay.max(44) {
        if elapsed != 0 {
            step_object_events(&mut world, &mut area, &mut game, 1);
        }
        let mode = match elapsed {
            0..=19 => 0,
            20..=43 => 1,
            _ => 2,
        };
        assert_eq!(world.object(gate).unwrap().mode, if elapsed < gate_delay { 1 } else { 2 });
        assert_eq!(world.object(bridge).unwrap().mode, mode);
        assert_eq!(area.map().cell(Some(room), x, y).unwrap() & mask != 0, mode != 2);
        host::flush_object_updates(&mut world, &mut game);
        frame::update_single_client(&mut game, 0).unwrap();
        frame::process_unit_update_flags(&mut game);
    }
    let deck = world.object(bridge).unwrap();
    assert_eq!(object_packets(&game.clients[0], bridge), [state(deck, 1), state(deck, 2)]);
    assert_eq!(object_packets(&game.clients[0], gate), [state(world.object(gate).unwrap(), 1)]);

    check_reveal(&mut world, &mut area, &mut game, room, [bridge, gate], 2);
}
