//! Qual-Kehk attempts every rune before the player can leave with a spent reward.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};
use d2_save::save_sections::read_quests;

use super::super::{LiveSave, STAT_HITPOINTS, STAT_MAXHP, itemtail_tests::messages, relocate};
use super::{ConnectionId, Peer, PeerIdentity, admit_pair, player, quest_timer_tests::populate, shenk_larzuk_tests::load, step};
use crate::{
    item::item_save_replenish_tests::installed,
    monster::ai::UNIT_MONSTER,
    multi_peer::LiveDeparture,
    quest::{ModeFilter, Quests, Request, Seeds, Target, UnitRef, a5q2, code, ev, int, qs, quest_state, real, unit},
    seed::Seed,
    world::generated::{COMMITTED_MAP_SEED, HARROGATH},
};

const QUAL_KEHK: i32 = 0x203;
const CLAIM: u16 = 0x4e8e;
const RESCUE: usize = real::RESCUE as usize;
const EARNED: u16 = (1 << qs::JUST_COMPLETED) | (1 << qs::REWARD_AWAITS);
const CLAIMED: u16 = (1 << qs::JUST_COMPLETED) | (1 << qs::COMPLETED);
const RUNES: [u32; 3] = [code(b"r07 "), code(b"r08 "), code(b"r09 ")];

fn monster(class: i32, guid: u32) -> Target {
    Target { class, guid, unit_type: unit::MONSTER, room: Some(1), mode: 1, x: 100, y: 200 }
}

#[derive(Default)]
struct Rewards {
    attempts: Vec<u32>,
    succeeds: [bool; 3],
}

impl Seeds for Rewards {
    fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
        None
    }

    fn monsters_near(&mut self, _: UnitRef, _: i32, _: UnitRef, _: i32, _: ModeFilter) -> Vec<Target> {
        vec![Target { mode: 12, ..monster(0x1b2, 20) }]
    }

    fn reward_item_now(&mut self, client: usize, item: u32, level: i32, quality: u8, must_drop: bool) -> Option<u32> {
        assert_eq!((client, level, quality, must_drop), (3, 0, 2, true));
        let index = self.attempts.len();
        self.attempts.push(item);
        self.succeeds[index].then_some(item)
    }
}

fn rescue(freed: i32, tier: u8) -> Quests {
    let mut q = Quests::new(1, true, 0);
    q.picked = true;
    q.add_player(3, 42, 0, u16::MAX, [0; 48]);
    q.players[0].room = Some(1);
    q.players[0].level = Some(0x6f);
    let index = q.find(int::RESCUE).unwrap();
    let data = &mut q.list[index].sp.a5q2;
    data.total_prisoners = 15;
    data.group_spawned = [true; 3];
    data.group_complete = [true, true, false];
    data.freed = freed;
    data.killed_by_monsters = 15 - freed;
    let man = monster(a5q2::PRISONER, 10);
    data.prisoner_guids[10] = Some(man.guid);
    a5q2::on_barricade_destroyed(&mut q, 0, man, &mut Rewards::default());
    assert_eq!(q.rec(0)[RESCUE], EARNED | (1 << tier));
    q.players[0].level = Some(HARROGATH);
    q.drain();
    q.requests.clear();
    q
}

fn claim(q: &mut Quests, succeeds: [bool; 3], expected: &[u32]) {
    let mut rewards = Rewards { succeeds, ..Rewards::default() };
    let before = q.rec(0)[RESCUE];
    q.on_npc_gossip(0, Some(monster(QUAL_KEHK, 30)), CLAIM, &mut rewards);
    assert_eq!(rewards.attempts, expected);
    assert!(q.requests.is_empty());
    let mut sent = q.drain().into_iter();
    let granted = succeeds[..expected.len()].contains(&true);
    if granted {
        assert_eq!(sent.next(), Some((3, quest_state(int::RESCUE, 2, 0, 0))));
    }
    assert_eq!(q.rec(0)[RESCUE], if granted { CLAIMED } else { before });
    let quest = q.quest(int::RESCUE);
    assert_eq!((quest.state, quest.prev), (5, 0xd));
    assert!(!quest.has(ev::NPC_DEACTIVATE));
    assert_eq!(quest.guids.contains(&42), granted);
    let (3, packet) = sent.next().unwrap() else { panic!("missing claimant gossip") };
    let ServerMessage::NpcInfo(info) = ServerMessage::decode(&packet).unwrap() else { panic!("expected gossip") };
    let menu = if granted { 2 } else { 0 };
    assert!(info.entries.iter().any(|entry| entry.string_id == CLAIM && entry.menu == menu));
    assert!(matches!(ServerMessage::decode(&sent.next().unwrap().1).unwrap(), ServerMessage::GameQuestInfo(_)));
    assert!(sent.next().is_none());
}

#[test]
fn fifteen_fourteen_and_twelve_survivors_grant_three_two_and_one_runes_in_order() {
    for (freed, tier, count) in [(15, qs::STEP5, 3), (14, qs::STEP6, 2), (12, qs::STEP7, 1)] {
        let mut q = rescue(freed, tier);
        claim(&mut q, [true; 3], &RUNES[..count]);
    }
}

#[test]
fn failed_rune_creation_preserves_the_tier_for_retry() {
    let mut q = rescue(14, qs::STEP6);
    claim(&mut q, [false; 3], &RUNES[..2]);
    claim(&mut q, [true; 3], &RUNES[..2]);
}

#[test]
fn partial_success_attempts_every_rune_and_blocks_a_duplicate_claim() {
    let mut q = rescue(15, qs::STEP5);
    claim(&mut q, [false, true, false], &RUNES);
    let mut retry = Rewards::default();
    q.on_npc_gossip(0, Some(monster(QUAL_KEHK, 30)), CLAIM, &mut retry);
    assert!(retry.attempts.is_empty() && q.requests.is_empty() && q.drain().is_empty());
    assert_eq!(q.rec(0)[RESCUE], CLAIMED);
    assert_eq!(q.quest(int::RESCUE).guids, [42]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn qual_kehk_dialogue_saves_all_runes_on_same_frame_departure_and_rejoin() {
    let (_, tables) = installed();
    let empty = tables.empty_save("Rescuer", 0, true).unwrap();
    let stats = [(STAT_HITPOINTS, 50 << 8), (STAT_MAXHP, 50 << 8)];
    let bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
    // Load a pending reward earned in an earlier game, without the live completion latch.
    let (mut prior, _) = load(&tables, "Rescuer", 2, &bytes, 0);
    let mut record = [0; 48];
    record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
    record[RESCUE] = EARNED | (1 << qs::STEP5);
    prior.set_live_save(LiveSave { act: Some(4), progression: 5, quests: Some((0, record)), ..LiveSave::default() });
    let (mut admission, hero) = load(&tables, "Rescuer", 2, &prior.network_save().unwrap().unwrap(), 0);
    assert_eq!(hero.quest_record[RESCUE], (1 << qs::FINISHED_PREVIOUS) | (1 << qs::REWARD_AWAITS) | (1 << qs::STEP5));
    let mut host = player(1, b"Host", 0);
    host.act = 4;
    host.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
    let (mut world, [_, peer]) = admit_pair(host, hero, COMMITTED_MAP_SEED);
    populate(&mut world, 4, HARROGATH);
    let npc = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == QUAL_KEHK).expect("Qual-Kehk in Harrogath");
    let (unit_id, room, (x, y)) = (npc.guid, npc.room.unwrap(), npc.pos);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room as usize, [x, y])).unwrap().unwrap();
    step(&mut world);
    world.flush(peer, false);
    world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert!(messages(&mut world, peer).iter().any(|m| matches!(m, ServerMessage::NpcInfo(info)
        if info.unit_id == unit_id && info.entries.iter().any(|entry| entry.menu == 0 && entry.string_id == CLAIM))));
    world.apply(peer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 1), Some(1));
    let frame = world.game.frame;
    world.apply(peer, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id: unit_id, message: u32::from(CLAIM) }).encode());
    world.depart(peer, LiveDeparture::Left);
    assert!(!world.area.quests().unwrap().requests.iter().any(|r| matches!(r, Request::RewardItem { .. })));
    admission.set_live_save(world.save_state(peer));
    let bytes = admission.network_save().unwrap().unwrap();
    let spent = (1 << qs::COMPLETED) | (1 << qs::FINISHED_PREVIOUS);
    assert_eq!(read_quests(&bytes).unwrap().map(|bank| bank[RESCUE]), [spent, 0, 0]);
    let (_, items) = tables.player_items(&bytes).unwrap();
    assert_eq!(items.iter().map(|item| code(&item.code)).collect::<Vec<_>>(), RUNES);

    let (_, returning) = load(&tables, "Rescuer", 3, &bytes, 0);
    let guest = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    world.admit(guest, returning.client.clone(), &returning, &[], None, &|_, _, _| Ok(())).unwrap();
    assert_eq!(world.game.frame, frame);
    let client = world.index(guest).unwrap();
    let q = world.area.quests().unwrap();
    let player = q.player_by_client(client).unwrap();
    assert_eq!(q.rec(player)[RESCUE], spent);
    let inv = world.area.st.loot.as_mut().unwrap().inventory(client);
    assert_eq!(inv.items.iter().map(|item| item.code).collect::<Vec<_>>(), RUNES);
}
