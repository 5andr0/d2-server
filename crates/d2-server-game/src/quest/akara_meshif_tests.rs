//! Dialogue consumes an exchange input on failure. Final rewards also consume the claim.

use super::{QuestItem, Seed, Seeds, code, game, int, monster, qs, real};
use crate::quest::{a1q4, ev};

#[derive(Default)]
struct Rewards {
    removed: Vec<u32>,
    replacements: Vec<u32>,
    guid: Option<u32>,
    claims: Vec<(u32, i32, u8)>,
}

impl Seeds for Rewards {
    fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
        None
    }

    fn remove_quest_item_now(&mut self, client: usize, code: u32) {
        assert_eq!(client, 0);
        self.removed.push(code);
    }

    fn reward_quest_item_guid(&mut self, client: usize, code: u32) -> Option<u32> {
        assert_eq!(client, 0);
        assert_eq!(self.removed.len(), self.replacements.len() + 1);
        self.replacements.push(code);
        self.guid
    }

    fn reward_item_now(&mut self, client: usize, item: u32, level: i32, quality: u8, must_drop: bool) -> Option<u32> {
        assert_eq!((client, must_drop), (0, true));
        self.claims.push((item, level, quality));
        None
    }
}

#[test]
fn akara_deciphers_only_a_created_scroll_and_records_its_guid() {
    for guid in [None, Some(0x1234)] {
        let mut world = Rewards { guid, ..Rewards::default() };
        let mut q = game(1, true, 1);
        q.players[0].items.push(QuestItem { guid: 77, code: a1q4::SCROLL, quest: int::CAIN + 1 });
        let index = q.find(int::CAIN).unwrap();
        let quest = &mut q.list[index];
        quest.state = 4;
        quest.prev = 2;
        quest.packet_flags = 1;
        quest.sp.a1q4.reward_retry_count = 1;
        quest.sp.a1q4.scroll_guid = 77;
        for _ in 0..2 {
            q.on_npc_gossip(0, Some(monster(0x94, 10)), 0x70, &mut world);
        }
        assert_eq!(world.removed, [a1q4::SCROLL]);
        assert_eq!(world.replacements, [a1q4::DECIPHERED]);
        assert!(!q.has_item(0, a1q4::SCROLL));
        assert!(q.requests.is_empty());
        let quest = &q.list[index];
        let data = &quest.sp.a1q4;
        let created = guid.is_some();
        assert_eq!(data.reward_retry_count, i32::from(created));
        assert_eq!(data.scroll_guid, guid.unwrap_or(77));
        assert_eq!([data.deciphered_pending, data.scroll_guid_set, data.scroll_deciphered], [created; 3]);
        assert_eq!((quest.state, quest.prev, quest.packet_flags), if created { (5, 3, 0) } else { (4, 2, 1) });
    }
}

#[test]
fn meshif_consumes_jade_but_counts_only_a_created_bird() {
    for guid in [None, Some(123)] {
        let mut world = Rewards { guid, ..Rewards::default() };
        let mut q = game(1, true, 0x4B);
        q.players[0].items.push(QuestItem { guid: 43, code: code(b"j34 "), quest: int::GOLDEN_BIRD + 1 });
        let index = q.find(int::GOLDEN_BIRD).unwrap();
        q.list[index].state = 2;
        q.list[index].sp.a3q4.bird_item_count = 1;
        for _ in 0..2 {
            q.on_npc_gossip(0, Some(monster(0x108, 11)), 0x211, &mut world);
        }
        assert_eq!(world.removed, [code(b"j34 ")]);
        assert_eq!(world.replacements, [code(b"g34 ")]);
        assert!(!q.has_item(0, code(b"j34 ")));
        assert!(q.requests.is_empty());
        let quest = &q.list[index];
        assert!(quest.has(ev::NPC_DEACTIVATE));
        assert_eq!(quest.sp.a3q4.bird_item_count, i32::from(guid.is_some()));
        assert_eq!(quest.sp.a3q4.jade_given_to_meshif, guid.is_some());
        assert_eq!(quest.state, if guid.is_some() { 3 } else { 2 });
    }
}

#[test]
fn failed_ring_and_potion_creation_still_spends_each_claim_once() {
    for (difficulty, level, quality) in [(0, 7, 4), (1, 30, 6), (2, 60, 6)] {
        let mut world = Rewards::default();
        let mut q = game(1, true, 1);
        q.difficulty = difficulty;
        q.qset(0, real::CAIN, qs::REWARD_AWAITS);
        q.qset(0, real::CAIN, qs::JUST_COMPLETED);
        for _ in 0..2 {
            q.on_npc_gossip(0, Some(monster(0x94, 10)), 0x76, &mut world);
        }
        assert_eq!(world.claims, [(code(b"rin "), level, quality)]);
        assert!(q.qget(0, real::CAIN, qs::COMPLETED));
        assert!(!q.qget(0, real::CAIN, qs::REWARD_AWAITS));
        assert_eq!(q.quest(int::CAIN).guids, [1]);
        assert!(q.requests.is_empty());
    }

    let mut world = Rewards::default();
    let mut q = game(1, true, 0x4B);
    q.qset(0, real::GOLDEN_BIRD, qs::REWARD_AWAITS);
    q.qset(0, real::GOLDEN_BIRD, qs::STEP4);
    for _ in 0..2 {
        q.on_npc_gossip(0, Some(monster(0xFE, 12)), 0x21A, &mut world);
    }
    assert_eq!(world.claims, [(code(b"xyz "), 0, 2)]);
    let word = (1 << qs::COMPLETED) | (1 << qs::JUST_COMPLETED) | (1 << qs::STEP5);
    assert_eq!(q.rec(0)[usize::from(real::GOLDEN_BIRD)], word);
    assert_eq!(q.quest(int::GOLDEN_BIRD).guids, [1]);
    assert!(q.game_flag(real::GOLDEN_BIRD, qs::JUST_COMPLETED));
    assert!(q.requests.is_empty());
}
