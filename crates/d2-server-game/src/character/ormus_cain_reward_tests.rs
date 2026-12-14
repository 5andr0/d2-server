//! Inventory rewards must survive a departure in the same command batch as the dialogue.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};

use super::super::{itemtail_tests::messages, quest_admission_tests::{load, save}, relocate};
use super::{LiveWorld, Peer, admit_pair, player, quest_timer_tests::populate, step};
use crate::{
    item::{drop::quality, generate::mode, item_save_replenish_tests::installed, pickup::PAGE_INVENTORY},
    monster::ai::UNIT_MONSTER,
    multi_peer::LiveDeparture,
    quest::{Quests, Request, Seeds, Target, code, int, qs, real, set, unit},
    seed::Seed,
};

const ORMUS: i32 = 0xff;
const CAIN: i32 = 0xf6;
const RING: u32 = code(b"rin ");
const SOULSTONE: u32 = code(b"mss ");

#[derive(Default)]
struct Rewards {
    attempts: Vec<(usize, u32, i32, u8, bool)>,
    succeed: bool,
}

impl Seeds for Rewards {
    fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
        None
    }

    fn reward_item_now(&mut self, client: usize, item: u32, level: i32, quality: u8, must_drop: bool) -> Option<u32> {
        self.attempts.push((client, item, level, quality, must_drop));
        self.succeed.then_some(item)
    }
}

#[test]
fn ormus_consumes_the_ring_offer_even_when_creation_fails() {
    let ormus = Target { class: ORMUS, guid: 70, unit_type: unit::MONSTER, ..Target::default() };
    for (difficulty, level, hired) in [(0, 21, false), (0, 21, true), (1, 35, false), (2, 75, true)] {
        let mut q = Quests::new(1, true, difficulty);
        let mut rewards = Rewards::default();
        let p = q.add_player(3, 1, 0, u16::MAX, [0; 48]);
        q.players[p].level = Some(75);
        q.on_npc_gossip(p, Some(ormus), 0x251, &mut rewards);
        assert!(rewards.attempts.is_empty());
        q.qset(p, real::BLADE, qs::STEP6);
        if hired {
            q.qset(p, real::BLADE, qs::STEP7);
        }
        for _ in 0..2 {
            q.on_npc_gossip(p, Some(ormus), 0x251, &mut rewards);
            assert_eq!(rewards.attempts, [(3, RING, level, 6, true)]);
            assert!(q.requests.is_empty());
            assert!(q.qget(p, real::BLADE, qs::STEP8));
            assert_eq!(q.qget(p, real::BLADE, qs::JUST_COMPLETED), hired);
            assert_eq!(q.qget(p, real::BLADE, qs::COMPLETED), hired);
            assert_eq!(q.has_participated(q.find(int::BLADE).unwrap(), p), hired);
        }
    }
}

#[test]
fn cain_retries_after_failed_creation_and_records_step_five_on_close() {
    let cain = Target { class: CAIN, guid: 71, unit_type: unit::MONSTER, ..Target::default() };
    let mut q = Quests::new(1, true, 0);
    let mut rewards = Rewards::default();
    let p = q.add_player(3, 1, 0, u16::MAX, [0; 48]);
    q.players[p].level = Some(103);
    q.on_player_join(p, 0, &mut rewards);
    q.drain();
    q.requests.clear();
    let before = *q.rec(p);
    let grant = (3, SOULSTONE, 0, 2, true);
    q.on_npc_gossip(p, Some(cain), 0x2a7, &mut rewards);
    assert_eq!(rewards.attempts, [grant]);
    let forge = q.quest(int::FORGE);
    assert_eq!(forge.state, 1);
    assert!(!forge.sp.a4q3.accepted && !forge.sp.a4q3.got_hammer);
    assert_eq!(*q.rec(p), before);
    assert!(q.requests.is_empty() && q.drain().is_empty());

    rewards.succeed = true;
    q.on_npc_gossip(p, Some(cain), 0x2a7, &mut rewards);
    assert_eq!(rewards.attempts, [grant, grant]);
    assert!(q.requests.is_empty());
    let forge = q.quest(int::FORGE);
    assert_eq!(forge.state, 2);
    assert!(forge.sp.a4q3.accepted && forge.sp.a4q3.got_hammer);
    assert_eq!(*q.rec(p), before);
    let replies = q.drain();
    let ServerMessage::NpcInfo(info) = ServerMessage::decode(&replies[0].1).unwrap() else { panic!("Cain's gossip") };
    assert_eq!(info.unit_id, cain.guid);
    assert!(!info.entries.iter().any(|entry| entry.string_id == 0x2a7));
    q.end_npc_interaction(p, cain, &mut rewards);
    assert_eq!(q.quest(int::FORGE).prev, 4);
    assert!(q.qget(p, real::FORGE, qs::STEP5));
}

fn greet(world: &mut LiveWorld, hero: Peer, class: i32, line: u16, offered: bool) -> u32 {
    let act = world.client_act(0);
    let town = world.act_slot(act).world.town_level;
    populate(world, act, town);
    let npc = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == class && u.room.is_some()).unwrap();
    let (unit_id, room, (x, y)) = (npc.guid, npc.room.unwrap(), npc.pos);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room as usize, [x, y])).unwrap().unwrap();
    step(world);
    world.flush(hero, false);
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id }).encode());
    let info = messages(world, hero).into_iter().find_map(|message| match message {
        ServerMessage::NpcInfo(info) if info.unit_id == unit_id => Some(info),
        _ => None,
    }).expect("town NPC greeting");
    assert_eq!(info.entries.iter().any(|e| e.string_id == line), offered);
    world.apply(hero, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: UNIT_MONSTER, unit_id }).encode());
    unit_id
}

fn check_inventory(world: &LiveWorld, item: u32, reloaded: bool) {
    let loot = world.area.st.loot.as_ref().unwrap();
    let inventory = &loot.inventories[0];
    let [reward] = inventory.items.as_slice() else { panic!("expected exactly one reward") };
    assert_eq!((reward.code, reward.mode, reward.page), (item, mode::CONTAINER, PAGE_INVENTORY));
    if item == RING {
        assert_eq!((reward.quality, reward.item_level), (quality::RARE, 21));
    } else {
        // Cain requests normal quality, then the Soulstone's item row forces unique.
        assert_eq!(item, SOULSTONE);
        let row = loot.data.tables.item(reward.class_id).unwrap();
        assert!(row.unique() && row.compact_save());
        // Compact records omit quality and level. The loader supplies normal and level one.
        if reloaded {
            assert_eq!((reward.quality, reward.item_level), (quality::NORMAL, 1));
        } else {
            assert_eq!(reward.quality, quality::UNIQUE);
        }
    }
}

fn claim_and_rejoin(class: i32, line: u16, item: u32) {
    let (_, tables) = installed();
    let name = "Traveler";
    let (mut admission, mut hero) = load(&tables, name, &save(&tables, name, b"JM\0\0"), 1);
    // Stage town access and the earlier Gidbinn hand-in. Use the generated NPC and live commands.
    set(&mut hero.quest_record, real::ABLE_ACT3, qs::COMPLETED);
    if class == ORMUS {
        hero.act = 2;
        set(&mut hero.quest_record, real::BLADE, qs::STEP6);
    } else {
        hero.act = 3;
        set(&mut hero.quest_record, real::ABLE_ACT4, qs::COMPLETED);
    }
    let (mut world, [peer, _]) = admit_pair(hero, player(2, b"Witness", 0), 0);
    let npc_id = greet(&mut world, peer, class, line, true);
    let frame = world.game.frame;
    let command = ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: u32::from(line) }).encode();
    world.apply(peer, &command);
    if class == ORMUS {
        world.apply(peer, &command);
    }
    check_inventory(&world, item, false);
    let q = world.area.quests().unwrap();
    assert!(!q.requests.iter().any(|r| matches!(r, Request::RewardItem { .. })));
    if class == ORMUS {
        assert!(q.qget(0, real::BLADE, qs::STEP8));
        assert!(!q.qget(0, real::BLADE, qs::COMPLETED));
    } else {
        let forge = q.quest(int::FORGE);
        assert!(forge.sp.a4q3.accepted && forge.sp.a4q3.got_hammer);
        assert!(!q.qget(0, real::FORGE, qs::STEP5));
    }
    world.depart(peer, LiveDeparture::Left);
    assert_eq!(world.game.frame, frame);
    admission.set_live_save(world.save_state(peer));
    let bytes = admission.network_save().unwrap().unwrap();
    drop(world);

    let (_, returning) = load(&tables, name, &bytes, 1);
    let (mut world, [peer, _]) = admit_pair(returning, player(2, b"Witness", 0), 0);
    check_inventory(&world, item, true);
    let q = world.area.quests().unwrap();
    if class == ORMUS {
        assert!(q.qget(0, real::BLADE, qs::STEP8));
        assert!(!q.qget(0, real::BLADE, qs::STEP7));
    } else {
        assert!(q.has_item(0, SOULSTONE));
        assert!(!q.qget(0, real::FORGE, qs::STEP5));
    }
    greet(&mut world, peer, class, line, false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn ormus_ring_survives_departure_before_the_next_frame() {
    claim_and_rejoin(ORMUS, 0x251, RING);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn cain_soulstone_survives_departure_before_the_next_frame() {
    claim_and_rejoin(CAIN, 0x2a7, SOULSTONE);
}
