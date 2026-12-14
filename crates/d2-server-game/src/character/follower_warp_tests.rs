//! Check travel queues before the next frame can repair missing assignments.

use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_save::save_header::SavedHireling;

use super::super::itemtail_tests::messages;
use super::{ConnectionId, Peer, PeerIdentity, STATE_IN_GAME, admit_pair, player, step, walk_pos};
use crate::world::generated::LUT_GHOLEIN;

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn saved_living_hireling_enters_before_the_next_frame_and_keeps_its_first_think() {
    use ServerMessage::*;
    use crate::{monster::{ai::UNIT_MONSTER, live::EVENT_AI_THINK}, unit_timers::TimerFamily};

    let mut witness = player(1, b"Witness", 0);
    witness.act = 1;
    let (mut world, [near, far]) = admit_pair(witness, player(2, b"Camp", 0), 0);
    let owner = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    let mut keeper = player(3, b"Keeper", 0);
    keeper.act = 1;
    keeper.hireling = Some(SavedHireling { seed: 0x1234, name_index: 0, hireling_id: 7, experience: 27_720, dead: false });
    world.admit(owner, keeper.client.clone(), &keeper, &[], None, &|_, _, _| Ok(())).unwrap();
    let (guid, _, dead) = world.area.npc_hireling(2).unwrap();
    assert!(!dead);
    let id = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap().id;
    let think = |world: &super::LiveWorld| world.area.timers.pending_frame(TimerFamily::Monster, &id, EVENT_AI_THINK);
    let due = world.game.frame as i32 + 2;
    assert_eq!(think(&world), due);

    // A reply between placement and the room update separates the two batches.
    let pong = crate::session::pong();
    for peer in [near, owner, far] {
        world.queue(peer, std::slice::from_ref(&pong));
    }
    step(&mut world);
    assert_eq!(think(&world), due);
    for peer in [near, owner, far] {
        let events: Vec<_> = world.queued_join_messages(peer).into_iter().filter_map(|m| Some(match m {
            AssignNpc(n) if n.unit_id == guid => "assign",
            AddState(s) if s.unit_type == 1 && s.unit_id == guid => "states",
            NpcStop(n) if n.unit_id == guid => "stop",
            Reassign(r) if r.unit_type == 1 && r.unit_id == guid => "warp",
            SetState(s) if s.unit_type == 1 && s.unit_id == guid => "delta",
            m if m == pong => "pong",
            _ => return None,
        })).collect();
        if peer == far {
            assert_eq!(events, ["pong"]);
        } else {
            assert_eq!(events, ["assign", "states", "stop", "pong", "warp", "delta"]);
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn traveler_and_observers_see_the_follower_after_the_player_changes_acts() {
    use ServerMessage::*;

    let mut hero = player(1, b"Guide", 0);
    hero.hireling = Some(SavedHireling { seed: 0x1234, name_index: 3, hireling_id: 1, experience: 100_000, dead: false });
    let (mut world, [owner, old]) = admit_pair(hero, player(2, b"Camp", 0), 0);
    let new = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    let mut resident = player(3, b"Desert", 0);
    resident.act = 1;
    world.admit(new, resident.client.clone(), &resident, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;
    step(&mut world);
    let peers = [owner, old, new];
    for peer in peers {
        world.flush(peer, false);
    }

    let guid = world.game.clients[0].guid;
    let (pet, _, dead) = world.area.npc_hireling(0).unwrap();
    assert!(!dead);
    let follower = world.area.npc_view(pet).unwrap();
    let camp = &world.act_slot(0).world;
    let room = camp.rooms[camp.local_room(follower.room.unwrap() as usize).unwrap()];
    let hide = RoomRemove(s2c::RoomRemove { x: room.origin[0] as u16, y: room.origin[1] as u16, area: room.level as u8 });
    let remove_pet = RemoveUnit(s2c::RemoveUnit { unit_type: 1, unit_id: pet });
    let remove_player = RemoveUnit(s2c::RemoveUnit { unit_type: 0, unit_id: guid });

    world.warp_to_act(0, LUT_GHOLEIN, 0).unwrap();
    let (x, y) = walk_pos(&world, 0);
    let follower = world.area.npc_view(pet).unwrap();
    assert_eq!(follower.pos, (x as i32, y as i32));
    assert_eq!(follower.room, world.game.clients[0].room);
    let [sent, left, arrived] = peers.map(|p| messages(&mut world, p));
    let removed = |m: &ServerMessage| *m == remove_pet;
    let assigned = |m: &ServerMessage| matches!(m, AssignNpc(n) if n.unit_id == pet);
    let warped = |m: &ServerMessage| matches!(m, Reassign(r) if r.unit_type == 1 && r.unit_id == pet);
    let gone = sent.iter().position(removed).unwrap();
    let hidden = sent.iter().position(|m| *m == hide).unwrap();
    let load = sent.iter().position(|m| matches!(m, LoadAct(_))).unwrap();
    let last_room = sent.iter().rposition(|m| matches!(m, RoomAdd(_))).unwrap();
    assert!(gone < hidden && hidden < load && load < last_room);
    assert!(last_room < sent.iter().position(assigned).unwrap());
    assert!(left.iter().position(|m| *m == remove_player).unwrap() < left.iter().position(removed).unwrap());
    assert!(!left.iter().any(assigned));
    assert!(!arrived.iter().any(removed));
    let player_init = arrived.iter().position(|m| matches!(m, CreatePlayer(p) if p.unit_id == guid)).unwrap();
    assert!(player_init < arrived.iter().position(assigned).unwrap());
    for packets in [&sent, &left] {
        assert_eq!(packets.iter().filter(|m| removed(m)).count(), 1);
    }
    for packets in [&sent, &arrived] {
        let mut assignments = packets.iter().filter(|m| assigned(m));
        assert!(matches!(assignments.next(), Some(AssignNpc(n)) if (n.x, n.y) == (x as u16, y as u16)));
        assert!(assignments.next().is_none());
    }
    assert!(!sent.iter().chain(&left).chain(&arrived).any(warped));

    step(&mut world);
    let warp = Reassign(s2c::Reassign { unit_type: 1, unit_id: pet, x: x as u16, y: y as u16, reassign: 1 });
    for peer in peers {
        let update = messages(&mut world, peer);
        assert!(!update.iter().any(assigned));
        let warps: Vec<_> = update.iter().filter(|m| warped(m)).collect();
        if peer == old {
            assert!(warps.is_empty());
        } else {
            assert_eq!(warps, [&warp]);
        }
    }
    step(&mut world);
    for peer in peers {
        assert!(!messages(&mut world, peer).iter().any(warped));
    }
}
