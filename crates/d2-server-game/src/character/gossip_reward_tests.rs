//! A quest claim and the next command can both precede the next game frame.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};

use super::super::{LiveSave, STAT_NEWSKILLS, STAT_STATPTS, itemtail_tests::messages};
use super::{LiveWorld, Peer, admit_pair, player, step};
use crate::{
    multi_peer::LiveDeparture,
    npc::rolls::hire_names,
    quest::{Request, code, get, qs, real},
    world::generated::COMMITTED_MAP_SEED,
};

const AWAITS: u16 = 1 << qs::REWARD_AWAITS;
const RING_CLAIMED: u16 = (1 << qs::STEP6) | (1 << qs::STEP8);

fn town(act: u8, quest: u8, flags: u16) -> (LiveWorld, [Peer; 2]) {
    let mut hero = player(1, b"Hero", 0);
    let mut other = player(2, b"Other", 0);
    for who in [&mut hero, &mut other] {
        who.act = act;
        who.client.level = 24;
        if act >= 2 {
            who.quest_record[usize::from(real::ABLE_ACT3)] = 1 << qs::COMPLETED;
        }
        if act == 3 {
            who.quest_record[usize::from(real::ABLE_ACT4)] = 1 << qs::COMPLETED;
        }
    }
    hero.quest_record[usize::from(quest)] = flags;
    hero.new_skills = 3;
    hero.stat_points = 2;
    admit_pair(hero, other, COMMITTED_MAP_SEED)
}

fn greet(world: &mut LiveWorld, hero: Peer, class: i32, line: u16) -> (u32, Vec<ServerMessage>) {
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let unit_id = world.spawn_quest_monster(class, room, x + 3, y).unwrap();
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id }).encode());
    let sent = messages(world, hero);
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::NpcInfo(info)
        if info.unit_id == unit_id && info.entries.iter().any(|e| e.menu == 0 && e.string_id == line))),
        "NPC {class:#x} must offer {line:#x}");
    world.apply(hero, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 0), Some(1));
    (unit_id, sent)
}

fn claim(world: &mut LiveWorld, hero: Peer, npc_id: u32, line: u16) {
    let pending = world.area.quests().unwrap().requests.clone();
    world.apply(hero, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: u32::from(line) }).encode());
    assert_eq!(world.area.quests().unwrap().requests, pending);
}

fn claimed(save: &LiveSave, quest: u8) {
    let (_, record) = save.quests.unwrap();
    assert!(get(&record, quest, qs::COMPLETED));
    assert!(!get(&record, quest, qs::REWARD_AWAITS));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn another_players_caravan_releases_cains_speaker_before_the_next_command() {
    use crate::quest::{a1q4, int, unit};
    use crate::world::generated::LUT_GHOLEIN;

    let (mut world, [speaker, _]) = town(0, real::CAIN, AWAITS);
    world.ensure_act(1).unwrap();
    // Stage the rescued NPC within reach and acknowledge his line before travel.
    let (cain, _) = greet(&mut world, speaker, a1q4::CAIN_TRISTRAM, 0x7C);
    claim(&mut world, speaker, cain, 0x7C);
    assert_eq!(world.interaction_target(0), Some((unit::MONSTER, cain)));
    world.flush(speaker, false);
    world.warp_to_act(1, LUT_GHOLEIN, 0).unwrap();
    assert_eq!(world.interaction_target(0), None);
    assert!(!world.is_trade_busy(0));
    let packets = messages(&mut world, speaker);
    assert!(packets.windows(2).any(|pair| matches!(pair,
        [ServerMessage::InteractionTarget(stop), ServerMessage::QuestItemState(alert)]
            if stop.unit_type == unit::MONSTER && stop.unit_id == cain && alert.quest == int::CAIN && alert.flags == 1
    )));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn only_a_monster_can_supply_the_speaker_for_a_saved_introduction() {
    use crate::{character::save_file::NpcIntroBanks, seed::streams::UnitType};

    // Drognan and a chest share class number 177 in separate unit tables.
    let mut hero = player(1, b"Hero", 0);
    hero.act = 1;
    hero.difficulty = 1;
    hero.quest_record[usize::from(real::ABLE_ACT2)] = 1 << qs::COMPLETED;
    hero.spoken = 1 << 33;
    hero.intro2 = 1 << 9;
    let mut other = player(2, b"Other", 0);
    other.difficulty = 1;
    let (mut world, [peer, witness]) = admit_pair(hero, other, COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let counters = &world.shared_guids;
    let last = counters.last(UnitType::Monster).max(counters.last(UnitType::Object));
    counters.set(UnitType::Object, last);
    counters.set(UnitType::Monster, last);
    let act = &mut world.acts[1].as_mut().unwrap().world;
    let local = act.local_room(room.unwrap() as usize).unwrap();
    let chest = world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 1, |map| {
        act.create_object(map, 177, [x + 3, y], local, 0).unwrap()
    });
    let mut expected = NpcIntroBanks { difficulty: 1, spoken: 1 << 33, intro2: 1 << 9 };
    claim(&mut world, peer, chest, 0x11d);
    assert_eq!(world.save_state(peer).intro, Some(expected));

    // The identical command now resolves to the newly allocated monster.
    let drognan = world.spawn_quest_monster(177, room, x - 3, y).unwrap();
    assert_eq!(drognan, chest);
    claim(&mut world, peer, drognan, 0x11d);
    expected.spoken |= 1 << 9;
    world.depart(peer, LiveDeparture::Left);
    assert_eq!(world.save_state(peer).intro, Some(expected));
    assert_eq!(world.save_state(witness).intro, Some(NpcIntroBanks { difficulty: 1, ..Default::default() }));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn den_and_izual_save_skill_points_once_without_consuming_earlier_requests() {
    for (act, quest, class, line, total) in [(0, real::DEN, 0x94, 0x4c, 4), (3, real::FALLEN_ANGEL, 0x16f, 0x2a4, 5)] {
        let (mut world, [hero, other]) = town(act, quest, AWAITS);
        let (npc, _) = greet(&mut world, hero, class, line);
        // Include a sound the act dispatcher would handle and older rewards for both clients.
        world.area.quests_mut().unwrap().requests.extend([
            Request::NewSkills { client: 0 },
            Request::Sound { client: 1, sound: 0x4b, only_self: true },
            Request::AddStat { client: 1, stat: STAT_STATPTS as u16, value: 5 },
            Request::HireMerc { client: 0, npc: 0x96 },
        ]);
        claim(&mut world, hero, npc, line);
        assert!(world.save_state(hero).stats.contains(&(STAT_NEWSKILLS, total)));
        assert!(world.save_state(other).stats.contains(&(STAT_STATPTS, 0)));
        claim(&mut world, hero, npc, line);
        world.depart(hero, LiveDeparture::Left);
        let save = world.save_state(hero);
        claimed(&save, quest);
        assert!(save.stats.contains(&(STAT_NEWSKILLS, total)));
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn lam_esen_points_are_spendable_by_the_other_player_before_a_frame() {
    let (mut world, [hero, other]) = town(2, real::LAM_ESEN, 0);
    let tome = code(b"bbb ");
    assert!(world.reward_item_in_inventory(0, tome, 1, 2, false));
    step(&mut world);
    world.flush(hero, false);
    let (alkor, _) = greet(&mut world, hero, 0xfe, 0x234);
    claim(&mut world, hero, alkor, 0x234);
    assert!(!world.area.st.loot.as_ref().unwrap().inventories[0].items.iter().any(|i| i.code == tome));
    for (peer, total) in [(hero, 7), (other, 5)] {
        let save = world.save_state(peer);
        claimed(&save, real::LAM_ESEN);
        assert!(save.stats.contains(&(STAT_STATPTS, total)));
    }
    world.apply(other, &ClientMessage::StatPoint(c2s::StatPoint { stat: 0 }).encode());
    claim(&mut world, hero, alkor, 0x234);
    for (peer, total) in [(other, 4), (hero, 7)] {
        world.depart(peer, LiveDeparture::Left);
        let save = world.save_state(peer);
        claimed(&save, real::LAM_ESEN);
        assert!(save.stats.contains(&(STAT_STATPTS, total)));
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn kashya_and_asheara_save_the_first_offer_once_before_a_frame() {
    for (act, quest, flags, class, line, merc_class) in [
        (0, real::BURIAL, AWAITS, 0x96, 0x5c, 271),
        (2, real::BLADE, RING_CLAIMED, 0xfc, 0x24d, 359),
    ] {
        let (mut world, [hero, other]) = town(act, quest, flags);
        let (npc, sent) = greet(&mut world, hero, class, line);
        let offer = sent.iter().find_map(|m| match m {
            ServerMessage::MercForHire(row) => Some(row),
            _ => None,
        }).expect("first hire offer");
        let (first, _) = hire_names(&world.npc.tables.as_ref().unwrap().hirelings, true, class).unwrap();
        claim(&mut world, hero, npc, line);
        let hire = world.area.npc_hireling(0).unwrap();
        assert_eq!(world.area.npc_view(hire.0).unwrap().class, merc_class);
        let (header, _) = world.save_state(hero).pets.unwrap().merc.unwrap();
        assert_eq!((header.seed, header.name_index, header.dead), (offer.seed, offer.name_id - first, false));
        assert!(world.save_state(other).pets.unwrap().merc.is_none());
        claim(&mut world, hero, npc, line);
        assert_eq!(world.area.npc_hireling(0), Some(hire));
        world.depart(hero, LiveDeparture::Left);
        let save = world.save_state(hero);
        claimed(&save, quest);
        assert_eq!(save.pets.unwrap().merc.unwrap().0, header);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn missing_offers_spend_the_hire_claim_before_the_list_returns() {
    // Leave the ring outstanding so Asheara's own claim flag must prevent a second hire.
    for (act, quest, flags, class, line, spent) in [
        (0, real::BURIAL, AWAITS, 0x96, 0x5c, qs::COMPLETED),
        (2, real::BLADE, 1 << qs::STEP6, 0xfc, 0x24d, qs::STEP7),
    ] {
        let (mut world, [hero, _]) = town(act, quest, flags);
        let (npc, _) = greet(&mut world, hero, class, line);
        let offers = std::mem::take(&mut world.npc.control.npc(class).unwrap().hire);
        assert!(!offers.is_empty());
        claim(&mut world, hero, npc, line);
        let save = world.save_state(hero);
        assert!(get(&save.quests.unwrap().1, quest, spent));
        assert!(save.pets.unwrap().merc.is_none());
        assert!(world.npc.control.npc(class).unwrap().hire.is_empty());
        world.npc.control.npc(class).unwrap().hire = offers;
        claim(&mut world, hero, npc, line);
        world.depart(hero, LiveDeparture::Left);
        let save = world.save_state(hero);
        assert!(get(&save.quests.unwrap().1, quest, spent));
        assert!(save.pets.unwrap().merc.is_none());
    }
}
