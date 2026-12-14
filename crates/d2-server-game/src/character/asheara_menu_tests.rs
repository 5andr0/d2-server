//! Asheara's greeting and hire menu share the Iron Wolves available for the Gidbinn reward.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};

use super::super::{WalkRequest, itemtail_tests::messages, relocate, retry_interact};
use super::{LiveWorld, Peer, admit_pair, player, step};
use crate::{
    path::{COLLIDE_MONSTER, COLLIDE_UNIT_RELATED, COLLIDE_WALL},
    quest::{qs, real, unit},
    seed::Seed,
    world::generated::COMMITTED_MAP_SEED,
};

const ASHEARA: i32 = 0xfc;
const IRON_WOLF: i32 = 359;
const REWARD: u16 = 0x24d;

#[path = "pet_departure_tests.rs"]
mod pet_departure;

fn kurast_players() -> (LiveWorld, [Peer; 2]) {
    let mut hero = player(1, b"Hero", 100_000);
    hero.act = 2;
    hero.client.level = 24;
    hero.quest_record[usize::from(real::ABLE_ACT3)] = 1 << qs::COMPLETED;
    // Ormus has the blade and has already given the player the ring.
    hero.quest_record[usize::from(real::BLADE)] = (1 << qs::STEP6) | (1 << qs::STEP8);
    let mut witness = player(2, b"Witness", 0);
    witness.act = 2;
    admit_pair(hero, witness, COMMITTED_MAP_SEED)
}

fn kurast() -> (LiveWorld, [Peer; 2], u32) {
    let (mut world, peers) = kurast_players();
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let guid = world.spawn_quest_monster(ASHEARA, room, x + 3, y).expect("Asheara in Kurast Docks");
    let seller = world.npc.control.npc(ASHEARA).unwrap();
    assert!(!seller.hirelings_ready && seller.hire.is_empty());
    (world, peers, guid)
}

fn offers(sent: &[ServerMessage]) -> Vec<(u16, u32)> {
    assert!(matches!(sent.first(), Some(ServerMessage::MercListStart(_))));
    sent[1..]
        .iter()
        .map_while(|message| match message {
            ServerMessage::MercForHire(row) => Some((row.name_id, row.seed)),
            _ => None,
        })
        .collect()
}

pub(super) fn greet(world: &mut LiveWorld, hero: Peer, guid: u32) -> Vec<(u16, u32)> {
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: guid }).encode());
    read_greeting(world, hero, guid)
}

fn read_greeting(world: &mut LiveWorld, hero: Peer, guid: u32) -> Vec<(u16, u32)> {
    let sent = messages(world, hero);
    let rows = offers(&sent);
    assert_eq!(rows.len(), 10);
    assert!(rows.windows(2).all(|pair| pair[0].0 < pair[1].0));
    let ServerMessage::NpcInfo(info) = &sent[1 + rows.len()] else { panic!("expected dialogue after the offers") };
    assert_eq!(info.unit_id, guid);
    assert!(info.entries.iter().any(|entry| entry.menu == 0 && entry.string_id == REWARD));
    world.apply(hero, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: guid }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(guid, 0), Some(1));
    rows
}

pub(super) fn menu(world: &mut LiveWorld, hero: Peer, npc_id: u32) -> Vec<(u16, u32)> {
    world.apply(hero, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 3, npc_id, item_id: 0 }).encode());
    let sent = messages(world, hero);
    let rows = offers(&sent);
    assert_eq!(sent.len(), 1 + rows.len());
    rows
}

fn claim(world: &mut LiveWorld, hero: Peer, npc_id: u32) -> Vec<ServerMessage> {
    world.apply(hero, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: u32::from(REWARD) }).encode());
    step(world);
    let q = world.area.quests().unwrap();
    for flag in [qs::STEP7, qs::JUST_COMPLETED, qs::COMPLETED] {
        assert!(q.qget(0, real::BLADE, flag));
    }
    let sent = messages(world, hero);
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::NpcTransaction(_) | ServerMessage::MercListStart(_) | ServerMessage::MercForHire(_))));
    sent
}

fn assert_no_hire(sent: &[ServerMessage]) {
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::QuestSpecial(s) if s.quest == 2)));
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::AssignMerc(_))));
}

/// Put Asheara on the east edge of the first ring in an open patch of the player's room.
/// The default seed probes one subtile south of her, then two subtiles south.
fn placement_in_kurast() -> (LiveWorld, [Peer; 2], u32, u32) {
    let (mut world, peers) = kurast_players();
    let room = world.area.npc_player(0).unwrap().2.unwrap();
    let [left, top, width, height] = world.area.st.ai.rooms[&room].rect;
    let (x, y) = (left + width / 2, top + height / 2);
    let grid = Some(room as usize);
    world.area.map_mut().remove_vector(grid, x, y, 9, 9, u16::MAX);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room as usize, [x, y])).unwrap().unwrap();
    world.flush(peers[0], false);
    assert_eq!(world.area.npc_player(0).unwrap().1, (x, y));
    let guid = world.spawn_quest_monster(ASHEARA, Some(room), x + 3, y).unwrap();
    assert_eq!(world.area.npc_view(guid).unwrap().pos, (x + 3, y));
    let map = world.area.map();
    assert_eq!(map.block_all_width(grid, x + 3, y + 1, 2, 0x3c01), COLLIDE_UNIT_RELATED);
    assert_eq!(map.block_all_width(grid, x + 3, y + 2, 2, 0x3c01 | COLLIDE_MONSTER), COLLIDE_MONSTER);
    world.area.st.ai.rooms.get_mut(&room).unwrap().seed = Seed::initial_default();
    (world, peers, guid, room)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_iron_wolf_skips_ashearas_center_and_accepts_outer_overlap_immediately() {
    let (mut world, [hero, witness], npc_id, room) = placement_in_kurast();
    let rows = greet(&mut world, hero, npc_id);
    let (name, seed) = rows[0];
    let (x, y) = world.area.npc_view(npc_id).unwrap().pos;
    world.apply(hero, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: u32::from(REWARD) }).encode());

    // Neither the assignment nor the offer removal waits for the next frame.
    let (merc, _, dead) = world.area.npc_hireling(0).unwrap();
    assert!(!dead);
    let wolf = world.area.st.units.iter().find(|u| u.guid == merc && u.class_id == IRON_WOLF).unwrap();
    let class = &world.area.st.rules_for(wolf).class;
    assert_eq!((class.size_x, class.spawn_col), (2, Some(0)));
    assert_eq!((wolf.room, wolf.pos), (Some(room), (x, y + 2)));
    let mut expected = Seed::initial_default();
    for _ in 0..4 {
        expected.draw();
    }
    assert_eq!(world.area.st.ai.rooms[&room].seed, expected);
    let sent = messages(&mut world, hero);
    let assigned = |m: &ServerMessage| matches!(m, ServerMessage::AssignMerc(a)
        if a.pet_id == merc && a.name_string == u32::from(name) && a.name_seed == seed);
    let announced = sent.iter().position(|m| matches!(m, ServerMessage::QuestSpecial(s)
        if s.quest == 2 && s.payload[..2] == name.to_le_bytes())).unwrap();
    assert!(announced < sent.iter().position(assigned).unwrap());
    assert!(messages(&mut world, witness).iter().any(assigned));
    assert_eq!(menu(&mut world, hero, npc_id), rows[1..]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_iron_wolf_spends_the_offer_when_ashearas_center_blocks_the_only_opening() {
    let (mut world, [hero, witness], npc_id, room) = placement_in_kurast();
    let rows = greet(&mut world, hero, npc_id);
    let (x, y) = world.area.npc_view(npc_id).unwrap().pos;
    // Leave just the first probe's cross open. Its north cell is Asheara's center.
    let map = world.area.map_mut();
    for cell in &mut map.rooms[room as usize].cells {
        *cell |= COLLIDE_WALL;
    }
    map.remove_width(Some(room as usize), x, y + 1, 2, COLLIDE_WALL);
    world.apply(hero, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: u32::from(REWARD) }).encode());
    let mut expected = Seed::initial_default();
    for _ in 0..4 * (4 + 6 + 12) {
        expected.draw();
    }
    assert_eq!(world.area.st.ai.rooms[&room].seed, expected);
    assert!(world.area.npc_hireling(0).is_none());
    let sent = messages(&mut world, hero);
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::QuestSpecial(s)
        if s.quest == 2 && s.payload[..2] == rows[0].0.to_le_bytes())));
    let observed = messages(&mut world, witness);
    assert!(!sent.iter().chain(&observed).any(|m| matches!(m, ServerMessage::AssignMerc(_))));
    assert_eq!(menu(&mut world, hero, npc_id), rows[1..]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_hires_the_first_iron_wolf_from_ashearas_greeting_before_menu_selection() {
    let (mut world, [hero, witness], guid) = kurast();
    let rows = greet(&mut world, hero, guid);
    assert!(!messages(&mut world, witness).iter().any(|m| matches!(m, ServerMessage::MercListStart(_) | ServerMessage::MercForHire(_))));
    let (name, seed) = rows[0];
    let gold = world.area.st.loot.as_ref().unwrap().inventories[0].gold;
    let sent = claim(&mut world, hero, guid);
    let (merc, _, dead) = world.area.npc_hireling(0).unwrap();
    assert!(!dead);
    assert_eq!(world.area.npc_view(merc).unwrap().class, IRON_WOLF);
    assert_eq!(world.area.st.loot.as_ref().unwrap().inventories[0].gold, gold);
    let announced = sent.iter().position(|m| matches!(m, ServerMessage::QuestSpecial(s)
        if s.quest == 2 && s.payload[..2] == name.to_le_bytes())).unwrap();
    let assigned = sent.iter().position(|m| matches!(m, ServerMessage::AssignMerc(a)
        if a.pet_id == merc && a.name_string == u32::from(name) && a.name_seed == seed)).unwrap();
    assert!(announced < assigned);
    assert_eq!(menu(&mut world, hero, guid), rows[1..]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_uses_the_same_offers_after_an_approach_and_hire_menu_selection() {
    let (mut world, [hero, _], guid) = kurast();
    // Resume the interaction at the point where walking has brought the player into range.
    let arrival = WalkRequest::interact(0, unit::MONSTER, guid, false);
    world.with_frame_state(|state, area, game| retry_interact(state, area, game, arrival)).unwrap().unwrap();
    let rows = read_greeting(&mut world, hero, guid);
    assert_eq!(menu(&mut world, hero, guid), rows);
    let (name, seed) = rows[0];
    let sent = claim(&mut world, hero, guid);
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::AssignMerc(a)
        if a.name_string == u32::from(name) && a.name_seed == seed)));
    assert_eq!(menu(&mut world, hero, guid), rows[1..]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_preserves_a_purchased_iron_wolf_and_the_remaining_offers() {
    let (mut world, [hero, _], guid) = kurast();
    let rows = greet(&mut world, hero, guid);
    let seed = world.rng.npc_control().clone();
    assert_eq!(menu(&mut world, hero, guid), rows);
    assert_eq!(*world.rng.npc_control(), seed);
    world.apply(hero, &ClientMessage::Hire(c2s::Hire { npc_id: guid, hireling_id: u32::from(rows[0].0) }).encode());
    let hired = world.area.npc_hireling(0).expect("paid hire");
    assert!(messages(&mut world, hero).iter().any(|m| matches!(m, ServerMessage::NpcTransaction(t) if t.result == 5 && t.unit_id == hired.0)));
    let gold = world.area.st.loot.as_ref().unwrap().inventories[0].gold;
    assert_no_hire(&claim(&mut world, hero, guid));
    assert_eq!(world.area.npc_hireling(0), Some(hired));
    assert_eq!(world.area.st.loot.as_ref().unwrap().inventories[0].gold, gold);
    assert_eq!(menu(&mut world, hero, guid), rows[1..]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_without_a_hire_list_spends_the_reward_without_rolling_offers() {
    let (mut world, [hero, _], guid) = kurast();
    assert_no_hire(&claim(&mut world, hero, guid));
    assert!(world.area.npc_hireling(0).is_none());
    let seller = world.npc.control.npc(ASHEARA).unwrap();
    assert!(!seller.hirelings_ready && seller.hire.is_empty());
    let rows = menu(&mut world, hero, guid);
    assert_eq!(rows.len(), 10);
    assert_no_hire(&claim(&mut world, hero, guid));
    assert_eq!(menu(&mut world, hero, guid), rows);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_refreshes_an_exhausted_asheara_menu_without_hiring_from_the_refill() {
    let (mut world, [hero, _], guid) = kurast();
    let rows = menu(&mut world, hero, guid);
    assert_eq!(rows.len(), 10);
    // Failed placement spends the announced slot and skips the normal post-hire refill.
    let owner = world.area.st.units.iter().position(|unit| unit.client == Some(0)).unwrap();
    let room = world.area.st.units[owner].room.take();
    for &(name, _) in &rows {
        world.hire_quest_merc(0, ASHEARA);
        assert!(matches!(messages(&mut world, hero).as_slice(), [ServerMessage::QuestSpecial(s)]
            if s.quest == 2 && s.payload[..2] == name.to_le_bytes()));
    }
    world.area.st.units[owner].room = room;
    assert!(menu(&mut world, hero, guid).is_empty());
    assert_no_hire(&claim(&mut world, hero, guid));
    assert!(world.area.npc_hireling(0).is_none());
    let refill = menu(&mut world, hero, guid);
    assert_eq!(refill.len(), 10);
    assert_ne!(refill, rows);
}
