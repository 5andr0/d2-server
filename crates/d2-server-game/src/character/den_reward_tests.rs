//! A late arrival must leave each pending Akara conversation and reward independent.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};
use d2_save::save_header::checksum;

use super::super::{STAT_NEWSKILLS, itemtail_tests::messages, quest_admission_tests::{admit, load}, relocate};
use super::{LivePlayer, LiveWorld, Peer, STATE_IN_GAME, admit_pair, quest_timer_tests::populate, step};
use crate::{
    item::item_save_replenish_tests::installed,
    monster::ai::UNIT_MONSTER,
    quest::{qs, real},
    world::generated::COMMITTED_MAP_SEED,
};

const DEN: usize = real::DEN as usize;
const RESPEC: usize = real::RESPEC as usize;
const REWARD: u16 = 0x4c;
const PENDING: (u16, u16) = (0x8002, 0);
const CLAIMED: (u16, u16) = (0x8001, 0x2002);

fn words(data: &[u8]) -> (u16, u16) {
    let word = |i: usize| u16::from_le_bytes([data[2 * i], data[2 * i + 1]]);
    (word(DEN), word(RESPEC))
}

fn open(world: &mut LiveWorld, peer: Peer, unit_id: u32) {
    world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id }).encode());
    let sent = messages(world, peer);
    assert!(sent.windows(3).any(|window| matches!(window,
        [ServerMessage::NpcInfo(menu), ServerMessage::GameQuestInfo(_), ServerMessage::QuestInfo(record)]
            if menu.unit_id == unit_id && menu.unit_type == 1
                && menu.entries.iter().take(usize::from(menu.count)).any(|e| e.menu == 0 && e.string_id == REWARD)
                && record.unit_type == 1 && record.unit_id == unit_id && words(&record.data) == PENDING
    )), "missing Akara reward offer for {peer:?}");
    world.apply(peer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: UNIT_MONSTER, unit_id }).encode());
}

fn skill_points(message: &ServerMessage) -> Option<i32> {
    match message {
        ServerMessage::StatByte(s) if s.stat == 5 => Some(i32::from(s.value)),
        ServerMessage::StatWord(s) if s.stat == 5 => Some(i32::from(s.value)),
        ServerMessage::StatDword(s) if s.stat == 5 => Some(s.value),
        _ => None,
    }
}

fn check_records(world: &mut LiveWorld, peers: [Peer; 3], claimed: [bool; 3]) {
    for (peer, done) in peers.into_iter().zip(claimed) {
        let expected = if done { CLAIMED } else { PENDING };
        let save = world.save_state(peer);
        let (_, record) = save.quests.unwrap();
        assert_eq!((record[DEN], record[RESPEC]), expected, "{peer:?}");
        assert!(save.stats.contains(&(STAT_NEWSKILLS, i32::from(done))), "{peer:?}");
        // A departed player's final save is still available, but has no live quest log.
        if world.index(peer).is_none() {
            continue;
        }
        world.apply(peer, &ClientMessage::QuestLog(c2s::QuestLog {}).encode());
        let sent = messages(world, peer);
        assert!(sent.iter().any(|m| matches!(m, ServerMessage::QuestInfo(q)
            if q.unit_type == 6 && words(&q.data) == expected)), "personal quest log for {peer:?}");
    }
}

fn pending_party(expansion: bool) -> (LiveWorld, [Peer; 2], LivePlayer, u32, usize, [i32; 2]) {
    use crate::{character::CharacterAdmission, save_transfer::UploadGameSpec};
    use std::num::NonZeroU32;

    let (_, tables) = installed();
    let pending = |name: &str, guid, class, [str_, energy, dex, vit, hp, mana, stamina]: [i32; 7]| {
        let empty = tables.empty_save(name, class, expansion).unwrap();
        let stats = [
            (0, str_), (1, energy), (2, dex), (3, vit), (6, hp << 8), (7, hp << 8),
            (8, mana << 8), (9, mana << 8), (10, stamina << 8), (11, stamina << 8),
        ];
        let mut bytes = tables.write_with_carried_and_stats(&empty, expansion, b"JM\0\0", &stats).unwrap();
        let normal = bytes.windows(4).position(|w| w == b"Woo!").unwrap() + 10;
        bytes[normal + 2 * DEN] = 1 << qs::REWARD_AWAITS;
        bytes[0xa8] = 0x80;
        let sum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
        if expansion {
            return load(&tables, name, &bytes, guid).1;
        }
        let spec = UploadGameSpec { char_name: name, expansion, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
        let mut admission = CharacterAdmission::from_network_save(&bytes, &spec, &tables).unwrap().unwrap();
        let id = NonZeroU32::new(guid).unwrap();
        if let crate::session::ApplicationLoad::Refused(error) = admission.load_for_peer(id).unwrap() {
            panic!("Classic load refused for {name}: {error:?}");
        }
        let player = admission.live_player(id).unwrap();
        assert!(!player.created && !player.expansion && player.items.is_some());
        player
    };
    let first = pending("SageIris", 1, 1, [10, 35, 25, 10, 40, 35, 74]);
    let second = pending("SageRowan", 2, 3, [25, 15, 20, 25, 55, 15, 89]);
    let late = pending("SageAsh", 3, 0, [20, 15, 25, 20, 50, 15, 84]);
    let (mut world, [first, second]) = admit_pair(first, second, COMMITTED_MAP_SEED);
    populate(&mut world, 0, 1);
    let akara = world.area.st.units.iter()
        .find(|u| u.kind == UNIT_MONSTER && u.class_id == 0x94 && u.room.is_some()).expect("Rogue Encampment Akara");
    let (npc_id, room, (x, y)) = (akara.guid, akara.room.unwrap() as usize, akara.pos);
    for client in 0..2 {
        world.with_frame_state(|s, a, g| relocate(s, a, g, client, room, [x, y])).unwrap().unwrap();
    }
    step(&mut world);
    world.flush(first, false);
    (world, [first, second], late, npc_id, room, [x, y])
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn two_pending_den_rewards_survive_a_third_join_during_akara_dialogue() {
    let (mut world, [first, second], late, npc_id, room, [x, y]) = pending_party(true);
    open(&mut world, first, npc_id);
    assert_eq!(world.area.quests().unwrap().npc_session_state(npc_id, 0), Some(1));
    let third = admit(&mut world, &late);
    world.game.clients[2].connection_state = STATE_IN_GAME;
    let peers = [first, second, third];
    world.with_frame_state(|s, a, g| relocate(s, a, g, 2, room, [x, y])).unwrap().unwrap();
    step(&mut world);
    for peer in peers {
        world.flush(peer, false);
    }
    open(&mut world, second, npc_id);
    let sessions = |world: &LiveWorld| [0, 1, 2].map(|client| world.area.quests().unwrap().npc_session_state(npc_id, client));
    assert_eq!(sessions(&world), [Some(1), Some(1), None]);
    open(&mut world, third, npc_id);
    assert_eq!(sessions(&world), [Some(1); 3]);
    check_records(&mut world, peers, [false; 3]);

    // Both choices arrive in one frame. Reverse the order for the replay.
    claim_frame(&mut world, npc_id, peers, &[first, second], true);
    check_records(&mut world, peers, [true, true, false]);
    claim_frame(&mut world, npc_id, peers, &[second, first], false);
    check_records(&mut world, peers, [true, true, false]);

    // Closing a rewarded player's dialogue must leave the late arrival's offer usable.
    world.apply(first, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: UNIT_MONSTER, unit_id: npc_id }).encode());
    assert_eq!(sessions(&world), [None, Some(1), Some(1)]);
    check_records(&mut world, peers, [true, true, false]);
    for fresh in [true, false] {
        claim_frame(&mut world, npc_id, peers, &[third], fresh);
        assert_eq!(sessions(&world), [None, Some(1), Some(1)]);
        check_records(&mut world, peers, [true; 3]);
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn classic_den_reward_stays_open_across_a_second_claimants_departure() {
    use crate::multi_peer::LiveDeparture;

    let (mut world, [first, second], late, npc_id, room, point) = pending_party(false);
    let sessions = |world: &LiveWorld| [0, 1, 2].map(|client| world.area.quests().unwrap().npc_session_state(npc_id, client));
    world.flush(second, false);
    open(&mut world, first, npc_id);
    open(&mut world, second, npc_id);
    assert_eq!(sessions(&world), [Some(1), Some(1), None]);

    let third = admit(&mut world, &late);
    world.game.clients[2].connection_state = STATE_IN_GAME;
    let peers = [first, second, third];
    world.with_frame_state(|s, a, g| relocate(s, a, g, 2, room, point)).unwrap().unwrap();
    step(&mut world);
    for peer in peers {
        world.flush(peer, false);
    }
    assert_eq!(sessions(&world), [Some(1), Some(1), None]);
    open(&mut world, third, npc_id);
    assert_eq!(sessions(&world), [Some(1); 3]);
    assert_eq!(world.area.quests().unwrap().flags[DEN], 0x8000);
    check_records(&mut world, peers, [false; 3]);

    for fresh in [true, false] {
        claim_frame(&mut world, npc_id, peers, &[second, first], fresh);
        assert_eq!(sessions(&world), [Some(1); 3]);
        check_records(&mut world, peers, [true, true, false]);
    }

    world.apply(second, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: UNIT_MONSTER, unit_id: npc_id }).encode());
    assert_eq!(sessions(&world), [Some(1), None, Some(1)]);
    world.depart(second, LiveDeparture::Left);
    assert!(world.index(second).is_none());
    assert_eq!(sessions(&world), [Some(1), None, Some(1)]);
    check_records(&mut world, peers, [true, true, false]);

    // The original offer remains usable after the middle seat has gone.
    for fresh in [true, false] {
        claim_frame(&mut world, npc_id, [first, third], &[third], fresh);
        assert_eq!(sessions(&world), [Some(1), None, Some(1)]);
        assert_eq!(world.area.quests().unwrap().flags[DEN], 0x8000);
        check_records(&mut world, peers, [true; 3]);
    }
}

fn claim_frame<const N: usize>(world: &mut LiveWorld, npc_id: u32, peers: [Peer; N], order: &[Peer], fresh: bool) {
    let claim = ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: u32::from(REWARD) }).encode();
    for &owner in order {
        world.apply(owner, &claim);
        for peer in peers {
            let sent = messages(world, peer);
            assert!(sent.iter().all(|m| skill_points(m).is_none()), "early skill update for {peer:?}");
            let replies: Vec<_> = sent.iter().filter(|m| matches!(m,
                ServerMessage::NpcInfo(_) | ServerMessage::GameQuestInfo(_) | ServerMessage::QuestInfo(_)
            )).collect();
            if fresh && peer == owner {
                assert!(matches!(replies.as_slice(), [ServerMessage::NpcInfo(menu), ServerMessage::GameQuestInfo(_)]
                    if menu.unit_id == npc_id), "claim response for {peer:?}");
            } else {
                assert!(replies.is_empty(), "unexpected claim response for {peer:?}");
            }
        }
        if fresh && order.len() == 2 && owner == order[0] {
            let save = world.save_state(order[1]);
            let (_, record) = save.quests.unwrap();
            assert_eq!((record[DEN], record[RESPEC]), PENDING);
            assert!(save.stats.contains(&(STAT_NEWSKILLS, 0)));
        }
    }
    step(world);
    for peer in peers {
        let sent = messages(world, peer);
        assert!(!sent.iter().any(|m| matches!(m, ServerMessage::NpcInfo(_) | ServerMessage::GameQuestInfo(_))));
        let points: Vec<_> = sent.iter().filter_map(skill_points).collect();
        let expected: &[i32] = if fresh && order.contains(&peer) { &[1] } else { &[] };
        assert_eq!(points, expected, "skill updates for {peer:?}");
    }
}
