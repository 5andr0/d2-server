//! Malah awards the scroll while the thawed Anya is still in the Frozen River.

use super::*;
use crate::quest::{Spawn, UnitRef, quest_info, quest_state};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

const MALAH: i32 = 513;
const THAWED_ANYA: i32 = 527;

fn stop(guid: u32) -> Vec<u8> {
    ServerMessage::InteractionTarget(s2c::InteractionTarget { unit_type: qunit::MONSTER, unit_id: guid, pad_06: 0 }).encode()
}

fn prepare_reward(q: &mut Quests) {
    let ice = q.find(int::PRISON_OF_ICE).unwrap();
    q.list[ice].state = 5;
    q.list[ice].prev = 5;
    q.list[ice].sp.a5q3.anya_state = 1;
    q.qset(0, real::PRISON_OF_ICE, qs::REWARD_AWAITS);
}

fn reward_with_speakers(active: bool, speakers: &[usize]) -> Quests {
    struct Scroll;
    impl Seeds for Scroll {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }

        fn reward_item_now(&mut self, client: usize, item: u32, level: i32, quality: u8, must_drop: bool) -> Option<u32> {
            assert_eq!((client, item, level, quality, must_drop), (7, code(b"tr2 "), 0, 2, true));
            Some(item)
        }
    }

    let mut q = Quests::new(1, true, 0);
    q.picked = true;
    let malah = Target { unit_type: qunit::MONSTER, class: MALAH, guid: 70, ..Target::default() };
    let anya = Target { class: THAWED_ANYA, guid: 71, ..malah };
    if active {
        q.units.insert(anya.unit(), anya);
    }
    // Keep client numbers distinct from the quest player indices.
    for (player, client) in [7, 4, 2].into_iter().enumerate() {
        q.add_player(client, player as u32 + 1, 0, u16::MAX, [0; 48]);
        q.players[player].level = Some(if player == 0 { HARROGATH } else { 114 });
    }
    prepare_reward(&mut q);
    assert!(q.begin_npc_interaction(0, malah, 0, &mut TestNoSeeds));
    q.players[0].interacting = Some(malah.unit());
    for &player in speakers {
        assert!(q.begin_npc_interaction(player, anya, 0, &mut TestNoSeeds));
        let client = q.players[player].client;
        assert!(q.npc_move_state_0_to_1(anya.guid, client));
        q.npc_move_state_1_to_2(anya.guid, client);
        // The second speaker has since targeted an object with the same numeric ID.
        q.players[player].interacting = Some(if player == 2 { UnitRef { unit_type: qunit::OBJECT, guid: anya.guid } } else { anya.unit() });
    }
    q.drain();
    q.requests.clear();
    q.on_npc_gossip(0, Some(malah), 0x4EA4, &mut Scroll);
    assert_eq!(q.sessions, [(malah.guid, 7)]);
    assert!(q.moved_sessions.is_empty() && q.trade_sessions.is_empty());
    assert_eq!(q.players[0].interacting, Some(malah.unit()));
    assert!(q.players[1..].iter().all(|p| p.interacting.is_none()));
    let data = &q.quest(int::PRISON_OF_ICE).sp.a5q3;
    assert!(data.anya_reachable && data.anya_state == 2);
    assert_eq!(data.thawed_despawned, active && speakers.is_empty());
    q
}

#[test]
fn speakers_get_stop_then_alert_newest_first_before_malahs_final_record() {
    let q = reward_with_speakers(true, &[1, 2]);
    let ice = int::PRISON_OF_ICE;
    assert_eq!(q.out, [
        (7, quest_state(ice, 2, 0, 0)),
        (7, quest_state(ice, 0, 6, 0)),
        (4, quest_state(ice, 0, 0, 0)),
        (2, quest_state(ice, 0, 0, 0)),
        (2, stop(71)),
        (2, quest_state(ice, 0x20, 0, 0)),
        (4, stop(71)),
        (4, quest_state(ice, 0x20, 0, 0)),
        (7, quest_info(6, 0, q.rec(0), 0)),
    ]);
    assert_eq!(q.requests, [
        Request::Interact { client: 2, unit: None },
        Request::Interact { client: 4, unit: None },
        Request::RemoveInactive { act: qhooks::ACT_V, unit_type: qunit::MONSTER, class: THAWED_ANYA },
    ]);
}

#[test]
fn idle_and_unloaded_anya_take_distinct_removal_paths_without_alerts() {
    for active in [true, false] {
        let q = reward_with_speakers(active, &[]);
        let expected = if active {
            Request::KillMonsterInstantly { unit: UnitRef { unit_type: qunit::MONSTER, guid: 71 } }
        } else {
            Request::RemoveInactive { act: qhooks::ACT_V, unit_type: qunit::MONSTER, class: THAWED_ANYA }
        };
        assert_eq!(q.requests, [expected]);
        let forbidden = [stop(71), quest_state(int::PRISON_OF_ICE, 0x20, 0, 0)];
        assert!(!q.out.iter().any(|(_, packet)| forbidden.contains(packet)));
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn malah_rewards_one_player_while_another_talks_to_anya() {
    use crate::live_quest_tests::queued_frames;
    use crate::monster::live::quest_hooks::NpcCommand;

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let room = source.start.room;
    let pos = world.rooms[room].origin.map(|v| v * 5 + 18);
    let (mut area, mut game) = live_harness(&mut data, &mut world, room, pos, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, HARROGATH);
    let malah = *area.quests().unwrap().units.values().find(|t| t.unit_type == qunit::MONSTER && t.class == MALAH).unwrap();
    let anya = act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
        q.spawn(Spawn::MonsterNear { class: THAWED_ANYA, room: Some(room as u32), x: pos[0], y: pos[1], resurrect: true }, seeds)
    }).flatten().unwrap();
    game.clients.push(Client { guid: 101, client_no: 2, ..game.clients[0].clone() });
    let other = area.add_player(&game, &PlayerSpec {
        client: 1, strength: 30, dexterity: 25, armor_class: 10, tohit: 0, tohit_factor: 5,
        seed: (123, 666), vitality: 25, energy: 15, stats: &[],
    }, &[]);
    area.st.units[other as usize].pos = (anya.x, anya.y);
    let owner = area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    move_player(&mut area, &mut game, owner, malah.room.unwrap() as usize, [malah.x, malah.y]);
    let q = area.quests_mut().unwrap();
    q.add_player(1, 101, 0, u16::MAX, [0; 48]);
    prepare_reward(q);
    for (client, guid) in [(0, malah.guid), (1, anya.guid)] {
        area.st.loot.as_mut().unwrap().inventory(client);
        assert_eq!(area.npc_interact(&mut game, client, guid), NpcCommand::Began);
        assert_eq!(area.st.loot.as_mut().unwrap().inventory(client).interact, Some((qunit::MONSTER, guid)));
        game.clients[client].queue = Default::default();
    }
    // The act-local target takes precedence over the inventory's NPC target.
    world.interact.resize(2, None);
    world.interact[1] = Some(anya.guid);
    act45_live::npc_gossip_with_world(&mut world, &mut area, &mut game, 0, malah.guid, 0x4EA4);
    let q = area.quests().unwrap();
    assert!(q.npc_busy(malah.guid, Some(0)) && !q.npc_busy(anya.guid, None));
    assert!(area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && u.guid == anya.guid && !u.dead()));
    let events = |client: usize| queued_frames(&game.clients[client]).into_iter()
        .filter(|packet| matches!(packet[0], 0x28 | 0x5D | 0x62)).collect::<Vec<_>>();
    let ice = int::PRISON_OF_ICE;
    assert_eq!(events(0), [quest_state(ice, 2, 0, 0), quest_state(ice, 0, 6, 0), quest_info(6, 0, q.rec(0), 0)]);
    assert_eq!(events(1), [quest_state(ice, 0, 0, 0), stop(anya.guid), quest_state(ice, 0x20, 0, 0)]);
    let loot = area.st.loot.as_mut().unwrap();
    assert_eq!(loot.inventory(0).interact, Some((qunit::MONSTER, malah.guid)));
    assert_eq!(loot.inventory(1).interact, None);
    assert_eq!(world.interact_info(1), None);
    assert!(!loot.inventory(1).cutscene_pending);
}
