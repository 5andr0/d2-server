//! Act clocks when a game starts in Lut Gholein.

use super::{ConnectionId, DataRoot, LiveWorld, Peer, PeerIdentity, STATE_IN_GAME, data, frames, player};
use crate::world::generated::{LUT_GHOLEIN, TOWN_LEVEL};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

#[path = "live_world_environment_equipment_tests.rs"]
mod equipment;

fn admit(world: &mut LiveWorld, id: u16, name: &[u8], act: u8) -> Peer {
    let peer = Peer { identity: PeerIdentity(id), connection: ConnectionId(u64::from(id)) };
    let (client, mut hero) = player(u32::from(id), name, 0);
    hero.act = act;
    world.admit(peer, client, &hero, &[], None, &|client, messages, _| {
        for message in messages {
            client.queue_packet(&message.encode());
        }
        Ok(())
    }).unwrap();
    world.game.clients.last_mut().unwrap().connection_state = STATE_IN_GAME;
    peer
}

fn check_load(world: &mut LiveWorld, peer: Peer, act: u8, ticks: i32) {
    let mut packets = Vec::new();
    frames(world.flush(peer, false), &mut packets);
    let at = packets.iter().position(|p| p[0] == 0x03).expect("act load");
    let ServerMessage::LoadAct(load) = ServerMessage::decode(&packets[at]).unwrap() else {
        panic!("expected 0x03");
    };
    assert_eq!(load.act, act);
    assert_eq!(
        ServerMessage::decode(&packets[at + 1]).unwrap(),
        ServerMessage::ActTimer(s2c::ActTimer { index: 2, ticks, eclipse: 0 }),
    );
}

fn advance(world: &mut LiveWorld, count: u32) {
    for _ in 0..count {
        world.frame(world.game.frame + 1, Default::default()).unwrap();
    }
}

fn start_in_lut_gholein() -> (LiveWorld, Peer) {
    let mut world = LiveWorld::create_game(None, &DataRoot::legacy(&data()), true, 0, false, 1).unwrap();
    let first = admit(&mut world, 1, b"First", 1);
    check_load(&mut world, first, 1, 0);
    advance(&mut world, 7);
    assert_eq!(world.act_slot(1).env.ticks, 7);
    assert_eq!(world.act_slot(0).env.ticks, 0);
    (world, first)
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn returning_player_sees_the_loaded_act_clock_advance_after_the_last_departure() {
    let (mut world, first) = start_in_lut_gholein();
    world.advance_if_vacant(8).unwrap();
    assert_eq!(world.game.frame, 7, "an occupied game has its own frame pass");
    world.depart(first, crate::multi_peer::LiveDeparture::Left);
    for frame in 8..=15 {
        world.advance_if_vacant(frame).unwrap();
    }
    let second = admit(&mut world, 2, b"Second", 1);
    check_load(&mut world, second, 1, 15);
    assert_eq!(world.act_slot(0).env.ticks, 0, "Act I is still unused");
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn first_act_one_admission_starts_the_clock_and_vacancy_keeps_it_running() {
    let (mut world, _) = start_in_lut_gholein();
    let second = admit(&mut world, 2, b"Second", 0);
    check_load(&mut world, second, 0, 0);
    advance(&mut world, 3);

    world.warp_to_act(1, LUT_GHOLEIN, 0).unwrap();
    check_load(&mut world, second, 1, 10);
    assert_eq!((world.client_act(0), world.client_act(1)), (1, 1));
    advance(&mut world, 5);
    world.warp_to_act(1, TOWN_LEVEL, 0).unwrap();
    check_load(&mut world, second, 0, 8);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn first_act_one_travel_starts_the_clock_for_later_admissions() {
    let (mut world, first) = start_in_lut_gholein();
    world.warp_to_act(0, TOWN_LEVEL, 0).unwrap();
    check_load(&mut world, first, 0, 0);
    advance(&mut world, 3);
    let second = admit(&mut world, 2, b"Second", 0);
    check_load(&mut world, second, 0, 3);
}
