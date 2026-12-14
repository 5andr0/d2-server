//! Warriv grants Act II access after loading Lut Gholein. His earlier reward dialogue has its
//! own quest record, which still belongs in the Rogue Encampment.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};

use super::super::itemtail_tests::messages;
use super::{LiveWorld, Peer, STATE_IN_GAME, admit_pair, player, step};
use crate::{
    egress::frame::STATE_CHANGING_ACT,
    quest::{Request, get, qs, real},
    world::{generated::LUT_GHOLEIN, object_ops::check_waypoint},
};

fn warriv(world: &mut LiveWorld, peer: Peer, class: i32) -> u32 {
    let guid = (0..100)
        .find_map(|_| {
            step(world);
            world.area.revealed_monster_of_class(0, class)
        })
        .expect("Warriv by the caravan");
    world.flush(peer, false);
    guid
}

fn arrive(world: &mut LiveWorld, peer: Peer, act: u8) -> Vec<ServerMessage> {
    for _ in 0..100 {
        world.wait_for_act_builds();
        step(world);
        if world.client_act(0) == act && world.game.clients[0].connection_state == STATE_IN_GAME {
            return messages(world, peer);
        }
    }
    panic!("traveler did not reach act {act}");
}

fn word(info: &s2c::QuestInfo, quest: u8) -> u16 {
    let at = usize::from(quest) * 2;
    u16::from_le_bytes([info.data[at], info.data[at + 1]])
}

fn transition(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::QuestInfo(info) if info.unit_type == 6)
        || matches!(message, ServerMessage::Cinematic(_))
}

fn check_save(world: &mut LiveWorld, peer: Peer, waypoint: u8, entered: bool) {
    let save = world.save_state(peer);
    assert_eq!(save.act, Some(u8::from(entered)));
    let (difficulty, record) = save.quests.unwrap();
    assert_eq!(difficulty, 0);
    for flag in [qs::COMPLETED, qs::JUST_COMPLETED] {
        assert_eq!(get(&record, real::ABLE_ACT2, flag), entered);
    }
    let (difficulty, words) = save.waypoints.unwrap();
    assert_eq!(difficulty, 0);
    assert_eq!(check_waypoint(&words, waypoint), entered);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn warriv_checks_each_traveler_and_saves_a_resident_crossing_before_the_next_frame() {
    let mut hero = player(1, b"Hero", 0);
    hero.quest_record[usize::from(real::ANDARIEL)] = 1 << qs::COMPLETED;
    let (mut world, [peer, other]) = admit_pair(hero, player(2, b"Witness", 0), 1);
    world.ensure_act(1).unwrap();
    let npc_id = warriv(&mut world, peer, 0x9b);
    let menu = ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id: 0 }).encode();
    let waypoint = world.act_slot(0).world.waypoint_id(LUT_GHOLEIN).unwrap();

    // Neither a refused nor an accepted menu owns these earlier requests.
    let q = world.area.quests_mut().unwrap();
    q.request(Request::EnableWaypoint { client: 1, level: LUT_GHOLEIN });
    q.request(Request::InitLevel { client: 0, level: LUT_GHOLEIN });
    let pending = q.requests.clone();
    world.flush(other, false);
    world.apply(other, &menu);
    assert_eq!(world.area.quests().unwrap().requests, pending);
    assert!(!world.travel_pending(1));
    assert!(!world.is_cutscene_pending(1));
    assert!(!messages(&mut world, other).iter().any(|m| transition(m) || matches!(m, ServerMessage::LoadAct(_))));
    check_save(&mut world, other, waypoint, false);

    world.apply(peer, &menu);
    let remaining = &world.area.quests().unwrap().requests;
    assert!(remaining.starts_with(&pending));
    assert!(!remaining[pending.len()..].iter().any(|r| matches!(
        r,
        Request::Warp { .. } | Request::ActTransition { .. } | Request::EnableWaypoint { .. }
    )));
    assert_eq!(world.game.clients[0].connection_state, STATE_CHANGING_ACT);
    assert!(world.is_cutscene_pending(0));
    world.remove(peer);
    check_save(&mut world, peer, waypoint, true);
    check_save(&mut world, other, waypoint, false);
}

fn first_trip(resident: bool) -> (LiveWorld, Peer) {
    use ServerMessage::{ActTimer, Cinematic, LoadAct, QuestInfo, UnloadComplete};

    let mut hero = player(1, b"Hero", 0);
    hero.quest_record[usize::from(real::ANDARIEL)] = (1 << qs::REWARD_AWAITS) | (1 << qs::JUST_COMPLETED);
    let (mut world, [peer, _]) = admit_pair(hero, player(2, b"Witness", 0), 1);
    if resident {
        world.ensure_act(1).unwrap();
    }
    let npc_id = warriv(&mut world, peer, 0x9b);
    let waypoint = world.act_slot(0).world.waypoint_id(LUT_GHOLEIN).unwrap();
    world.apply(peer, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: 0xb7 }).encode());
    let gossip = messages(&mut world, peer);
    let mut updates = gossip.iter().filter(|m| transition(m));
    let Some(QuestInfo(reward)) = updates.next() else { panic!("missing Warriv reward update") };
    assert!(updates.next().is_none());
    assert_ne!(word(reward, real::ANDARIEL) & (1 << qs::COMPLETED), 0);
    assert_eq!(word(reward, real::ANDARIEL) & (1 << qs::REWARD_AWAITS), 0);
    assert_eq!(word(reward, real::ABLE_ACT2) & (1 << qs::COMPLETED), 0);

    world.apply(peer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id: 0 }).encode());
    assert!(world.is_cutscene_pending(0));
    assert!(world.is_trade_busy(0));
    assert!(!world.is_cutscene_pending(1));
    assert_eq!(world.travel_pending(0), !resident);
    check_save(&mut world, peer, waypoint, resident);
    let mut sent = messages(&mut world, peer);
    if resident {
        assert_eq!(world.game.clients[0].connection_state, STATE_CHANGING_ACT);
        assert!(sent.iter().any(|m| matches!(m, Cinematic(_))));
    } else {
        assert!(!sent.iter().any(|m| transition(m) || matches!(m, LoadAct(_))));
    }
    sent.extend(arrive(&mut world, peer, 1));
    let load = sent.iter().position(|m| matches!(m, LoadAct(_))).unwrap();
    assert!(matches!(
        &sent[load - 1..=load + 1],
        [UnloadComplete(_), LoadAct(act), ActTimer(_)] if act.act == 1 && i32::from(act.town_area) == LUT_GHOLEIN
    ));
    assert!(!sent[..=load + 1].iter().any(transition));
    let mut updates = sent[load + 2..].iter().filter(|m| transition(m));
    let Some(QuestInfo(access)) = updates.next() else { panic!("missing Act II access update") };
    let flags = (1 << qs::COMPLETED) | (1 << qs::JUST_COMPLETED);
    assert_eq!(word(access, real::ABLE_ACT2) & flags, flags);
    assert!(matches!(updates.next(), Some(Cinematic(s2c::Cinematic { cinematic: 2 }))));
    assert!(updates.next().is_none());
    assert!(check_waypoint(&world.waypoints[0], waypoint));
    assert!(world.is_cutscene_pending(0));
    world.apply(peer, &ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode());
    assert!(!world.is_trade_busy(0));
    check_save(&mut world, peer, waypoint, true);
    (world, peer)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn warriv_waits_for_parked_act_two_before_granting_access() {
    first_trip(false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn warriv_loads_resident_act_two_before_granting_access_only_once() {
    let (mut world, peer) = first_trip(true);
    for (class, destination) in [(0xaf, 0), (0x9b, 1)] {
        let npc_id = warriv(&mut world, peer, class);
        world.apply(peer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id: 0 }).encode());
        assert_eq!(world.client_act(0), destination);
        assert!(!world.is_cutscene_pending(0));
        let sent = arrive(&mut world, peer, destination);
        assert!(!sent.iter().any(transition));
        assert!(!world.is_cutscene_pending(0));
    }
}
