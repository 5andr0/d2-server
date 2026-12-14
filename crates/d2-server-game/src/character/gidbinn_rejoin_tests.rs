//! Shared Gidbinn credit survives leaving before the next frame and splitting the rewards across games.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};
use d2_save::save_sections::read_quests;

use super::super::{
    STAT_HITPOINTS, STAT_LEVEL, STAT_MAXHP, itemtail_tests::messages, quest_admission_tests::{admit, load}, relocate,
};
use super::{LivePlayer, LiveWorld, NO_PARTY, Peer, STATE_IN_GAME, admit_pair, quest_timer_tests::populate, step};
use crate::{
    character::{CharacterAdmission, PreparedCharacterTables},
    item::{
        drop::quality, generate::mode, ground::Loot, item_save_replenish_tests::{installed, make_item}, pickup::PAGE_INVENTORY,
    },
    monster::{ai::{UNIT_MONSTER, UNIT_PLAYER}, live::combat::merc_load::PETTYPE_HIREABLE},
    multi_peer::LiveDeparture,
    quest::{code, int, qs, real, set},
};

const ORMUS: i32 = 0xff;
const ASHEARA: i32 = 0xfc;
const BLADE: usize = real::BLADE as usize;
const HOLDER: u16 = 1 << qs::STEP5;
const CREDIT: u16 = 1 << qs::STEP6;
const WOLF: u16 = 1 << qs::STEP7;
const RING: u16 = 1 << qs::STEP8;
pub(super) const FINISHED: u16 = CREDIT | WOLF | RING | (1 << qs::COMPLETED) | (1 << qs::JUST_COMPLETED);

pub(super) fn reload(
    world: &mut LiveWorld, peer: Peer, mut admission: CharacterAdmission, tables: &PreparedCharacterTables,
    name: &str, guid: u32, word: u16,
) -> (CharacterAdmission, LivePlayer) {
    let merc = world.area.merc_save_data(world.index(peer).unwrap());
    world.depart(peer, LiveDeparture::Left);
    admission.set_live_save(world.save_state(peer));
    let bytes = admission.network_save().unwrap().unwrap();
    assert_eq!(read_quests(&bytes).unwrap().map(|bank| bank[BLADE]), [word, 0, 0]);
    let (admission, player) = load(tables, name, &bytes, guid);
    // Neither reward sets RewardAwaits. Only the two game-local flags disappear on load.
    let transient = (1 << qs::JUST_COMPLETED) | (1 << qs::CANNOT_COMPLETE);
    assert_eq!(player.quest_record[BLADE], word & !transient);
    assert_eq!(player.hireling.is_some(), word & WOLF != 0);
    assert_eq!(
        player.hireling.as_ref().map(|m| (m.seed, m.name_index, m.hireling_id)),
        merc.map(|m| (m.seed, m.name_index, m.hireling_id)),
    );
    (admission, player)
}

fn greet(world: &mut LiveWorld, peer: Peer, class: i32, line: u16, offered: bool) -> u32 {
    let client = world.index(peer).unwrap();
    let npc = world.area.st.units.iter()
        .find(|u| u.kind == UNIT_MONSTER && u.class_id == class && u.room.is_some()).expect("generated Kurast NPC");
    let (unit_id, room, (x, y)) = (npc.guid, npc.room.unwrap() as usize, npc.pos);
    assert_eq!(world.room_level(room), Some(75));
    world.with_frame_state(|s, a, g| relocate(s, a, g, client, room, [x, y])).unwrap().unwrap();
    step(world);
    world.flush(peer, false);
    world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id }).encode());
    let sent = messages(world, peer);
    let info = sent.iter().find_map(|m| match m {
        ServerMessage::NpcInfo(info) if info.unit_id == unit_id => Some(info),
        _ => None,
    }).expect("NPC greeting");
    assert_eq!(info.entries.iter().any(|e| e.menu == 0 && e.string_id == line), offered, "line {line:#x}");
    if class == ASHEARA && offered {
        assert!(sent.iter().any(|m| matches!(m, ServerMessage::MercForHire(_))));
    }
    world.apply(peer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, client), Some(1));
    unit_id
}

fn close(world: &mut LiveWorld, peer: Peer, unit_id: u32) {
    world.apply(peer, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, world.index(peer).unwrap()), None);
}

pub(super) fn check_rewards(world: &LiveWorld, peer: Peer, word: u16) -> (Option<u32>, Option<u32>) {
    let client = world.index(peer).unwrap();
    let q = world.area.quests().unwrap();
    let player = q.player_by_client(client).unwrap();
    assert_eq!(q.rec(player)[BLADE], word, "client {client}");
    assert!(!q.has_item(player, code(b"g33 ")));
    let st = &world.area.st;
    let inventory = st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == client).unwrap();
    assert_eq!(inventory.items.len(), usize::from(word & RING != 0));
    let ring = inventory.items.first().map(|item| {
        assert_eq!((item.code, item.quality, item.item_level), (code(b"rin "), quality::RARE, 21));
        assert_eq!((item.mode, item.page), (mode::CONTAINER, PAGE_INVENTORY));
        item.guid
    });
    let owner = st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).unwrap();
    let pets = st.combat.summon.pets.get(&owner.id).and_then(|lists| lists.get(PETTYPE_HIREABLE))
        .map(|list| list.pets.as_slice()).unwrap_or_default();
    assert_eq!(pets.len(), usize::from(word & WOLF != 0));
    let wolf = world.area.npc_hireling(client).map(|(guid, _, dead)| {
        let unit = st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap();
        assert_eq!(unit.class_id, 359);
        assert!(!dead && !unit.dead() && unit.room.is_some() && world.area.monster_hitpoints(unit.id) > 0);
        guid
    });
    assert_eq!(wolf, pets.first().copied());
    (ring, wolf)
}

fn claim(world: &mut LiveWorld, peer: Peer, class: i32, word: u16) {
    let line = if class == ORMUS { 0x251 } else { 0x24d };
    let npc_id = greet(world, peer, class, line, true);
    let command = ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: u32::from(line) }).encode();
    world.apply(peer, &command);
    let rewards = check_rewards(world, peer, word);
    world.apply(peer, &command);
    step(world);
    assert_eq!(check_rewards(world, peer, word), rewards);
    close(world, peer, npc_id);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_party_credit_and_both_reward_orders_survive_rejoining() {
    let (data, tables) = installed();
    let mut loot = Loot::new(data.clone(), 1);
    loot.inventory(0).items.push(make_item(&data.tables, 500, b"g33 ", mode::CONTAINER, PAGE_INVENTORY, 0));
    let prepare = |name: &str, guid, act, items: &[u8]| {
        let empty = tables.empty_save(name, 0, true).unwrap();
        let stats = [(STAT_LEVEL, 24), (STAT_HITPOINTS, 50 << 8), (STAT_MAXHP, 50 << 8)];
        let bytes = tables.write_with_carried_and_stats(&empty, true, items, &stats).unwrap();
        let (admission, mut player) = load(&tables, name, &bytes, guid);
        // All three can enter Kurast. Only two are there when Ormus takes the blade.
        player.act = act;
        set(&mut player.quest_record, real::ABLE_ACT3, qs::COMPLETED);
        (admission, player)
    };
    let (first, holder) = prepare("Holder", 1, 2, &loot.carried_item_list(0));
    let (second, ally) = prepare("Ally", 2, 2, b"JM\0\0");
    let (third, away) = prepare("Away", 3, 0, b"JM\0\0");
    let (mut world, [holder, ally]) = admit_pair(holder, ally, 0);
    let away = admit(&mut world, &away);
    world.game.clients[2].connection_state = STATE_IN_GAME;
    for (peer, player_id) in [(ally, 2), (away, 3)] {
        world.apply(holder, &ClientMessage::Party(c2s::Party { action: 6, player_id }).encode());
        world.apply(peer, &ClientMessage::Party(c2s::Party { action: 8, player_id: 1 }).encode());
    }
    populate(&mut world, 2, 75);
    let ormus = greet(&mut world, holder, ORMUS, 0x24b, true);
    let q = world.area.quests().unwrap();
    assert_ne!(q.players[0].party, NO_PARTY);
    assert_eq!(q.party_members(q.players[0].party).len(), 3);
    assert_eq!([0, 1, 2].map(|p| q.player_act(p)), [Some(2), Some(2), Some(0)]);
    assert_eq!([0, 1, 2].map(|p| q.rec(p)[BLADE]), [HOLDER, 0, 0]);
    assert!(q.has_item(0, code(b"g33 ")));
    assert_eq!(q.quest(int::BLADE).sp.a3q3.blade_item_count, 1);

    let frame = world.game.frame;
    world.apply(holder, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id: ormus, message: 0x24b }).encode());
    check_rewards(&world, holder, HOLDER | CREDIT);
    check_rewards(&world, ally, CREDIT);
    check_rewards(&world, away, 1 << qs::CANNOT_COMPLETE);
    assert_eq!(world.area.quests().unwrap().quest(int::BLADE).sp.a3q3.blade_item_count, 0);
    let (second, returning) = reload(&mut world, ally, second, &tables, "Ally", 4, CREDIT);
    let ally = admit(&mut world, &returning);
    let client = world.index(ally).unwrap();
    world.game.clients[client].connection_state = STATE_IN_GAME;
    assert_eq!(world.game.frame, frame);
    check_rewards(&world, ally, CREDIT);
    close(&mut world, holder, ormus);
    reload(&mut world, away, third, &tables, "Away", 5, 1 << qs::CANNOT_COMPLETE);

    claim(&mut world, holder, ASHEARA, HOLDER | CREDIT | WOLF);
    claim(&mut world, ally, ORMUS, CREDIT | RING);
    let (second, ally) = reload(&mut world, ally, second, &tables, "Ally", 2, CREDIT | RING);
    let (first, holder) = reload(&mut world, holder, first, &tables, "Holder", 1, HOLDER | CREDIT | WOLF);
    drop(world);

    let (mut world, [holder, ally]) = admit_pair(holder, ally, 0);
    populate(&mut world, 2, 75);
    check_rewards(&world, holder, HOLDER | CREDIT | WOLF);
    check_rewards(&world, ally, CREDIT | RING);
    claim(&mut world, holder, ORMUS, HOLDER | FINISHED);
    claim(&mut world, ally, ASHEARA, FINISHED);
    for (peer, word) in [(holder, HOLDER | FINISHED), (ally, FINISHED)] {
        let rewards = check_rewards(&world, peer, word);
        for (class, line) in [(ORMUS, 0x251), (ASHEARA, 0x24d)] {
            let npc = greet(&mut world, peer, class, line, false);
            close(&mut world, peer, npc);
        }
        assert_eq!(check_rewards(&world, peer, word), rewards);
    }
    reload(&mut world, ally, second, &tables, "Ally", 2, FINISHED);
    reload(&mut world, holder, first, &tables, "Holder", 1, HOLDER | FINISHED);
}
