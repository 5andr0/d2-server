//! Equipment grants, hard points and item charges on the same player.

use super::inventory_moves::{carry, equipped, loot_area};
use super::*;
use crate::item::affix::ModList;
use crate::item::generate::{flag, mode as item_mode, stat as item_stat};
use crate::item::pickup::Status;
use crate::item::skill_select::{self, OWN};
use crate::item::socket::roll_runeword;
use d2_gs::d2gs_messages::{ClientMessage, c2s};

const TELEPORT: i32 = 54;
const WARMTH: i32 = 37;
const SACRIFICE: i32 = 96;

fn runeword_player(class: i32) -> (Area, Game) {
    let (mut area, _) = loot_area(&[]);
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = class as u8;
    client.room = Some(1);
    let vitals = client.unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    let game = Game { clients: vec![client], ..Default::default() };
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.level_id = 2;
    let player = &mut area.st.units[0];
    player.class_id = class;
    player.class = class;
    player.set(stat::LEVEL, 90);
    player.set(stat::STRENGTH, 100);
    (area, game)
}

fn socket_runeword(loot: &mut crate::item::ground::Loot, ground: Option<usize>, runes: &[[u8; 4]]) {
    let start = loot.inventory(0).items.len();
    for rune in runes {
        carry(loot, rune, |item| item.mode = item_mode::SOCKETED);
    }
    let fillers = loot.inventory(0).items.split_off(start);
    let data = std::sync::Arc::clone(&loot.data);
    let item = match ground {
        Some(index) => &mut loot.items[index].item,
        None => &mut loot.inventory(0).items[0],
    };
    item.mods.clear(); // No random staff bonuses.
    item.flags |= flag::SOCKETED;
    item.set(item_stat::ITEM_NUMSOCKETS, fillers.len() as i32);
    item.socketed = fillers;
    assert!(roll_runeword(&data.tables, item));
}

fn runeword_area(class: i32, base: &[u8; 4], slot: u8, runes: &[[u8; 4]]) -> (Area, Game) {
    let (mut area, game) = runeword_player(class);
    let loot = area.st.loot.as_mut().unwrap();
    carry(loot, base, equipped(slot));
    socket_runeword(loot, None, runes);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    (area, game)
}

fn leaf_pickup(occupied: bool) {
    use crate::item::equip::{body::RIGHT_ARM, check_equip_requirements, required_level};
    use crate::item::pickup::{PAGE_INVENTORY, UNIT_ITEM};
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let (mut area, mut game) = runeword_player(1);
    area.st.rules.expansion = true;
    game.clients[0].level = 90;
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(1);
    observer.adjacent_rooms.push(1);
    game.clients.push(observer);
    let loot = area.st.loot.as_mut().unwrap();
    let guid = loot.place(&mut area.st.map, *b"sst ", (100, 101), 1, true, None).unwrap();
    let index = loot.find(guid).unwrap();
    socket_runeword(loot, Some(index), &[*b"r03 ", *b"r08 "]);
    if occupied {
        carry(loot, b"clb ", equipped(RIGHT_ARM));
    }
    loot.clear_update_data();
    area.sync_players_in(&game);
    let wearer = item_bridge::wearer(&area.st, 0);
    let loot = area.st.loot.as_ref().unwrap();
    let staff = &loot.items[index].item;
    assert_eq!(required_level(&loot.data.tables, staff, &staff.socketed, &wearer), 19);
    assert!(check_equip_requirements(&loot.data.tables, staff, &staff.socketed, &wearer, true));

    let state = shared().rules.skills[WARMTH as usize].passivestate as u32;
    let check = |area: &Area, active: bool| {
        assert_eq!(skill_select::base_level(&area.st, 0, WARMTH), active.then_some(0));
        assert_eq!(skill_select::skill_level(&area.st, 0, WARMTH, OWN), active.then_some(6));
        assert_eq!(area.st.units[0].states.get(state), active);
        assert_eq!(area.st.units[0].stat(cstat::MANARECOVERYBONUS), if active { 90 } else { 0 });
    };
    check(&area, false);
    assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, false), Some(Status::Ok));
    check(&area, !occupied);
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    let staff = inventory.items.iter().find(|item| item.guid == guid).unwrap();
    if occupied {
        assert_eq!((staff.mode, staff.page), (item_mode::CONTAINER, PAGE_INVENTORY));
    } else {
        assert_eq!((staff.mode, staff.body_loc), (item_mode::EQUIPMENT, RIGHT_ARM));
    }

    // Leaf grants Fire Bolt, Warmth and Inferno. Each allocation precedes
    // the fire bonus that raises the effective ranks to six.
    let allocations = [36, WARMTH, 41].map(|skill| ServerMessage::ItemOskill(s2c::ItemOskill {
        unit_id: area.st.units[0].guid, skill: skill as u16, bonus_level: 3, ..Default::default()
    }).encode());
    let grants = |game: &mut Game, client| {
        amazon_summons::take_packets(game, client).into_iter().filter(|p| p[0] == 0x21).collect::<Vec<_>>()
    };
    assert_eq!(grants(&mut game, 0), if occupied { vec![] } else { Vec::from(allocations) });
    assert!(grants(&mut game, 1).is_empty());
    area.sync_players_in(&game);
    check(&area, !occupied);
    assert!(grants(&mut game, 0).is_empty());
    assert!(grants(&mut game, 1).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn leaf_ground_pickup_auto_equips_and_grants_warmth_once() {
    leaf_pickup(false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn leaf_ground_pickup_with_occupied_arm_stows_without_warmth() {
    leaf_pickup(true);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn manual_potion_wand_exchange_updates_teeth_before_weapon_skills() {
    use super::inventory_moves::{on_cursor, stored};
    use crate::item::skill_select::Hand;
    use crate::item::skill_use::SKILL_THROW;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};
    use d2_gs::item_commands::{BodyLoc::RightArm, ItemCommand, ItemGuid};

    const TEETH: i32 = 67;
    let (mut area, mut game) = runeword_player(2);
    game.clients[0].level = 90;
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(1);
    observer.adjacent_rooms.push(1);
    game.clients.push(observer);
    let loot = area.st.loot.as_mut().unwrap();
    let potion = ItemGuid(carry(loot, b"opl ", on_cursor(Some(3))));
    let wand = ItemGuid(carry(loot, b"wnd ", |item| {
        stored(0, 0, None)(item);
        item.mods.clear();
        item.mods.push(ModList {
            state: 0, flags: 0x40, stats: vec![((cstat::ITEM_SINGLESKILL << 16) | TEETH as u32, 1)],
        });
    }));
    loot.clear_update_data();
    area.sync_players_in(&game);
    let guid = area.st.units[0].guid;
    let attack = Hand { skill: skill::ATTACK, owner: OWN };
    let throw = Hand { skill: SKILL_THROW, owner: OWN };
    let teeth = Hand { skill: TEETH, owner: OWN };
    let selection = |left, hand: Hand| skill_select::set_skill_packet(0, guid, left, hand.skill, hand.owner);
    let packets = |game: &mut Game| {
        assert!(amazon_summons::take_packets(game, 1).iter().all(|p| !matches!(p[0], 0x21 | 0x23)));
        let owner = amazon_summons::take_packets(game, 0);
        if let Some(last) = owner.iter().rposition(|p| matches!(p[0], 0x21 | 0x23)) {
            assert!(owner[..last].iter().all(|p| !matches!(p[0], 0x9C | 0x9D)));
        }
        owner.into_iter().filter(|p| matches!(p[0], 0x21 | 0x23)).collect::<Vec<_>>()
    };
    let check = |area: &mut Area, left: Hand, right: Hand, granted: bool| {
        let hands = &area.st.loot.as_mut().unwrap().inventory(0).hands;
        assert_eq!((hands.left, hands.right, hands.left_data), (left, right, attack));
        assert_eq!((area.st.combat.left_skill[&0], area.st.combat.right_skill[&0]), (left.skill, right.skill));
        assert_eq!(skill_select::base_level(&area.st, 0, TEETH), granted.then_some(0));
        assert_eq!(skill_select::skill_level(&area.st, 0, TEETH, OWN), granted.then_some(1));
    };

    assert_eq!(area.st.loot.as_mut().unwrap().inventory(0).hands.left, attack);
    assert_eq!(skill_select::base_level(&area.st, 0, TEETH), None);
    let equip = ItemCommand::EquipCursorItem { item: potion, loc: RightArm }.encode();
    assert_eq!(area.move_item(&mut game, 0, &equip), Some(Status::Ok));
    assert_eq!(packets(&mut game), [selection(true, throw)]);
    check(&mut area, throw, attack, false);

    let pick = ItemCommand::PickUpStoredItem { item: wand }.encode();
    assert_eq!(area.move_item(&mut game, 0, &pick), Some(Status::Ok));
    assert!(packets(&mut game).is_empty());
    let exchange = |item| ItemCommand::SwapCursorWithBody { item, loc: RightArm }.encode();
    let grant = ServerMessage::ItemOskill(s2c::ItemOskill {
        unit_id: guid, skill: TEETH as u16, bonus_level: 1, ..Default::default()
    }).encode();
    let equip_wand = |area: &mut Area, game: &mut Game| {
        assert_eq!(area.move_item(game, 0, &exchange(wand)), Some(Status::Ok));
        assert_eq!(packets(game), [grant.clone(), selection(true, attack)]);
        check(area, attack, attack, true);
    };
    equip_wand(&mut area, &mut game);

    let select = ClientMessage::SelectSkill(c2s::SelectSkill { skill: TEETH as u16, hand: 0, source: OWN }).encode();
    assert_eq!(area.select_skill_packet(&mut game, 0, &select), Some(Status::Ok));
    assert_eq!(packets(&mut game), [selection(false, teeth)]);
    check(&mut area, attack, teeth, true);
    assert_eq!(area.move_item(&mut game, 0, &exchange(potion)), Some(Status::Ok));
    assert_eq!(packets(&mut game), [selection(false, attack), selection(true, throw)]);
    check(&mut area, throw, attack, false);

    equip_wand(&mut area, &mut game);
    let select_left = ClientMessage::SelectSkill(c2s::SelectSkill {
        skill: TEETH as u16, hand: 0x8000, source: OWN,
    }).encode();
    assert_eq!(area.select_skill_packet(&mut game, 0, &select_left), Some(Status::Ok));
    assert_eq!(packets(&mut game), [selection(true, teeth)]);
    assert_eq!(area.st.loot.as_mut().unwrap().inventory(0).hands.left, teeth);
    assert_eq!(area.st.combat.left_skill[&0], TEETH);

    // Losing Teeth resets the hand before Throw remembers the previous selection.
    assert_eq!(area.move_item(&mut game, 0, &exchange(potion)), Some(Status::Ok));
    assert_eq!(packets(&mut game), [selection(true, attack), selection(true, throw)]);
    check(&mut area, throw, attack, false);
    equip_wand(&mut area, &mut game);
}

enum ScepterExchange {
    Success,
    Rollback,
    InitiallyIneligible,
}

fn sacrifice_scepter_exchange(base_strength: i32, opposite: bool, outcome: ScepterExchange) {
    use super::inventory_moves::on_cursor;
    use crate::item::body::{UPDATE_EXCHANGE, UPDATE_EXCHANGE_OPPOSITE};
    use crate::item::equip::{body::{LEFT_ARM, RIGHT_ARM}, check_equip_requirements};
    use crate::item::skill_select::Hand;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};
    use d2_gs::item_commands::{BodyLoc::{LeftArm, RightArm}, ItemCommand, ItemGuid};

    let (mut area, mut game) = runeword_player(3);
    area.st.rules.expansion = false;
    game.clients[0].level = 8;
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(1);
    observer.adjacent_rooms.push(1);
    game.clients.push(observer);
    let player = &mut area.st.units[0];
    let guid = player.guid;
    player.set(stat::LEVEL, 8);
    player.set(stat::STRENGTH, base_strength);
    player.set(stat::DEXTERITY, 20);
    let loot = area.st.loot.as_mut().unwrap();
    let scepter = carry(loot, b"scp ", |item| {
        equipped(RIGHT_ARM)(item);
        item.flags |= flag::IDENTIFIED;
        item.flags &= !flag::ETHEREAL;
        item.mods.clear();
        item.mods.push(ModList {
            state: 0, flags: 0x40,
            stats: vec![(stat::STRENGTH << 16, 2), ((cstat::ITEM_SINGLESKILL << 16) | SACRIFICE as u32, 1)],
        });
    });
    let mace = carry(loot, b"mac ", |item| {
        on_cursor(None)(item);
        item.flags |= flag::IDENTIFIED;
        item.flags &= !flag::ETHEREAL;
        item.mods.clear();
    });
    loot.clear_update_data();
    area.sync_players_in(&game);
    item_bridge::sync_arms(&mut area.st, 0);
    let select = ClientMessage::SelectSkill(c2s::SelectSkill {
        skill: SACRIFICE as u16, hand: 0, source: OWN,
    }).encode();
    assert_eq!(area.select_skill_packet(&mut game, 0, &select), Some(Status::Ok));
    let selection = |skill| skill_select::set_skill_packet(0, guid, false, skill, OWN);
    let packets = |game: &mut Game| {
        let observer = amazon_summons::take_packets(game, 1);
        let owner = amazon_summons::take_packets(game, 0);
        if opposite {
            assert!(observer.iter().chain(&owner).all(|p| p[0] != 0x2C));
        }
        assert!(observer.iter().all(|p| !matches!(p[0], 0x21 | 0x23)));
        owner.into_iter()
            .filter(|p| matches!(p[0], 0x21 | 0x23 | 0x9C | 0x9D)).collect::<Vec<_>>()
    };
    assert_eq!(packets(&mut game), [selection(SACRIFICE)]);
    let wearer = item_bridge::wearer(&area.st, 0);
    assert_eq!((wearer.level, wearer.strength, wearer.dexterity), (8, base_strength + 2, 20));
    assert_eq!(skill_select::base_level(&area.st, 0, SACRIFICE), Some(0));
    assert_eq!(skill_select::skill_level(&area.st, 0, SACRIFICE, OWN), Some(1));
    assert_eq!(area.st.combat.right_skill[&0], SACRIFICE);
    let loot = area.st.loot.as_mut().unwrap();
    let data = std::sync::Arc::clone(&loot.data);
    let inventory = loot.inventory(0);
    assert_eq!(inventory.hands.right, Hand { skill: SACRIFICE, owner: OWN });
    assert_eq!(inventory.at_body_loc(LEFT_ARM), None);
    assert_eq!(inventory.primary_weapon, Some(scepter));
    let incoming = inventory.items.iter().find(|i| i.guid == mace).unwrap();
    assert_eq!(incoming.mode, item_mode::CURSOR);
    assert_eq!(data.tables.item(incoming.class_id).unwrap().req_str(), 27);
    let positions = |items: &[crate::item::generate::Item]| {
        let mut result = items.iter().map(|i| (i.guid, i.mode, i.body_loc, i.page, i.pos)).collect::<Vec<_>>();
        result.sort_by_key(|i| i.0);
        result
    };
    let before = positions(&inventory.items);

    let succeeds = matches!(outcome, ScepterExchange::Success);
    let exchange = if opposite {
        ItemCommand::EquipReplacingOppositeHand { item: ItemGuid(mace), loc: LeftArm }
    } else {
        ItemCommand::SwapCursorWithBody { item: ItemGuid(mace), loc: RightArm }
    }.encode();
    if matches!(outcome, ScepterExchange::InitiallyIneligible) {
        assert!(!check_equip_requirements(&data.tables, incoming, &[], &wearer, false));
        assert_eq!(area.move_item(&mut game, 0, &exchange), Some(Status::BadParams));
        assert!(amazon_summons::take_packets(&mut game, 0).is_empty());
        assert!(amazon_summons::take_packets(&mut game, 1).is_empty());
        assert_eq!(area.st.combat.right_skill[&0], SACRIFICE);
        assert_eq!(skill_select::skill_level(&area.st, 0, SACRIFICE, OWN), Some(1));
        let loot = area.st.loot.as_mut().unwrap();
        let inventory = loot.inventory(0);
        assert_eq!(inventory.hands.right, Hand { skill: SACRIFICE, owner: OWN });
        assert_eq!(inventory.primary_weapon, Some(scepter));
        assert_eq!(positions(&inventory.items), before);
        assert!(inventory.updates.is_empty());
        assert!(loot.player_packets(0, guid).is_empty());
        return;
    }
    assert!(check_equip_requirements(&data.tables, incoming, &[], &wearer, false));
    assert_eq!(area.move_item(&mut game, 0, &exchange), Some(Status::Ok));
    let mut expected = vec![selection(skill::ATTACK)];
    if !succeeds {
        // Restoring the scepter allocates Sacrifice again without reselecting it.
        expected.push(ServerMessage::ItemOskill(s2c::ItemOskill {
            unit_id: guid, skill: SACRIFICE as u16, bonus_level: 1, ..Default::default()
        }).encode());
    }
    assert_eq!(packets(&mut game), expected);
    assert_eq!(area.st.combat.right_skill[&0], skill::ATTACK);
    assert_eq!(skill_select::base_level(&area.st, 0, SACRIFICE), (!succeeds).then_some(0));
    assert_eq!(skill_select::skill_level(&area.st, 0, SACRIFICE, OWN), (!succeeds).then_some(1));
    assert_eq!(item_bridge::wearer(&area.st, 0).strength, if succeeds { base_strength } else { base_strength + 2 });
    let loot = area.st.loot.as_mut().unwrap();
    let inventory = loot.inventory(0);
    assert_eq!(inventory.hands.right, Hand { skill: skill::ATTACK, owner: OWN });
    if opposite && succeeds {
        assert_eq!(inventory.at_body_loc(RIGHT_ARM), None);
        let equipped = inventory.at_body_loc(LEFT_ARM).unwrap();
        assert_eq!(inventory.items[equipped].guid, mace);
        assert_eq!(inventory.primary_weapon, Some(mace));
        assert!(inventory.items.iter().any(|i| i.guid == scepter && i.mode == item_mode::CURSOR));
        assert_eq!(inventory.sound, None);
        assert_eq!(inventory.updates, vec![(mace, UPDATE_EXCHANGE_OPPOSITE)]);
        store_exchanged_scepter(&mut area, &mut game, scepter, mace, opposite);
        return;
    }
    assert_eq!(inventory.at_body_loc(LEFT_ARM), None);
    let equipped = inventory.at_body_loc(RIGHT_ARM).unwrap();
    assert_eq!(inventory.items[equipped].guid, if succeeds { mace } else { scepter });
    assert_eq!(inventory.primary_weapon, Some(inventory.items[equipped].guid));
    if succeeds {
        assert!(inventory.items.iter().any(|i| i.guid == scepter && i.mode == item_mode::CURSOR));
        assert_eq!(inventory.sound, None);
        for id in [scepter, mace] {
            assert!(inventory.updates.contains(&(id, UPDATE_EXCHANGE)));
        }
        store_exchanged_scepter(&mut area, &mut game, scepter, mace, opposite);
    } else {
        assert_eq!(positions(&inventory.items), before);
        assert!(inventory.updates.is_empty());
        let sound = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 0, unit_id: guid, sound: 0x14 }).encode();
        assert_eq!(loot.player_packets(0, guid), [sound]);
    }
}

fn reload_exchanged_scepter(area: &mut Area, opposite: bool) {
    use crate::item::equip::body::{LEFT_ARM, RIGHT_ARM};
    use crate::item::generate::PAGE_NONE;
    use crate::item::ground::Loot;
    use crate::item::statlist::{UnitRef, unit_type};
    use crate::item::stats::player_graph;
    use d2_gs::d2gs_messages::ServerMessage;
    use d2_items::item_codec::MODE_EQUIP;
    use d2_items::items::{BodyLoc, ItemAction, ItemLocation, ItemMode, decode_item_packet};

    let owner = UnitRef { kind: unit_type::PLAYER, guid: area.st.units[0].guid, class_id: 3 };
    let wearer = item_bridge::wearer(&area.st, 0);
    assert!(!wearer.expansion);
    let source = area.st.loot.as_mut().unwrap();
    let (data, save) = crate::item::item_save_replenish_tests::installed();
    let base = save.empty_save("Scepter", 3, false).unwrap();
    let image = save.write_with_carried(&base, false, &source.carried_item_list(0), 0, 0).unwrap();
    let (range, records) = save.player_items(&image).unwrap();
    let list = &image[range];
    let [mace, cursor] = records.as_slice() else { panic!("expected mace followed by cursor scepter") };
    let (arm, vacant) = if opposite { (LEFT_ARM, RIGHT_ARM) } else { (RIGHT_ARM, LEFT_ARM) };
    let slot = if opposite { RIGHT_ARM } else { 0 };
    assert_eq!((mace.code, mace.mode, mace.body_loc), (*b"mac ", MODE_EQUIP, u32::from(arm)));
    assert_eq!((cursor.code, cursor.mode, cursor.page, cursor.body_loc),
        (*b"scp ", u32::from(item_mode::CURSOR), 0, u32::from(slot)));

    let mut loot = Loot::new(std::sync::Arc::clone(&data), 2);
    loot.inventory(0).class_id = Some(3);
    loot.inventory(0).player_guid = owner.guid;
    let mut placed = loot.restore_loaded(0, &records, 0, owner.guid);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    assert!(loot.prepare_restored_player(0, &mut placed, &records, list, false, Some(&wearer)));
    let inv = loot.inventory(0);
    let [weapon, scepter] = inv.items.as_slice() else { panic!("expected both restored items") };
    assert_eq!((weapon.code, weapon.mode, weapon.body_loc), (u32::from_le_bytes(*b"mac "), item_mode::EQUIPMENT, arm));
    assert_eq!(inv.at_body_loc(arm), Some(0));
    assert_eq!(inv.at_body_loc(vacant), None);
    assert_eq!(inv.primary_weapon, Some(weapon.guid));
    assert_eq!(inv.hand_item(), Some(1));
    assert_eq!(scepter.code, u32::from_le_bytes(*b"scp "));
    assert_eq!((scepter.mode, scepter.page, scepter.body_loc), (item_mode::CURSOR, PAGE_NONE, slot));
    assert_eq!(scepter.pos, (cursor.x as i32, cursor.y as i32));
    let bonus = (cstat::ITEM_SINGLESKILL << 16) | SACRIFICE as u32;
    assert!(scepter.mods.iter().any(|m| m.stats.contains(&(bonus, 1))));
    let (graph, root) = player_graph(&data.tables, &inv.items, inv.primary_weapon, &wearer, owner, &Default::default(), Default::default());
    assert!(skill_select::loaded_grant_updates(&data.skill_rules, 3, &[], &graph, root, &placed).is_empty());

    // The cursor keeps its own coordinates even when it remembers the old arm.
    let guid = scepter.guid;
    let messages = loot.updated_item_messages(0, owner.guid);
    let mut placements = messages.iter().filter(|message| {
        matches!(message, ServerMessage::ItemWorld(item) if item.item_id == guid)
    });
    let bytes = placements.next().expect("owner cursor placement").encode();
    assert!(placements.next().is_none());
    let (packet, len) = decode_item_packet(&bytes).unwrap().unwrap();
    assert_eq!(len, bytes.len());
    assert_eq!((packet.opcode, packet.action), (0x9C, ItemAction::ToCursor));
    assert_eq!(packet.item.mode, Some(ItemMode::OnCursor));
    assert_eq!(packet.item.location, Some(ItemLocation::Stored {
        body_loc: if opposite { BodyLoc::RightArm } else { BodyLoc::None },
        x: cursor.x as _, y: cursor.y as _, page: None,
    }));
    loot.end_frame();
    assert_eq!(loot.carried_item_list(0), list);
}

fn store_exchanged_scepter(area: &mut Area, game: &mut Game, scepter: u32, mace: u32, opposite: bool) {
    use super::inventory_moves::item_packets;
    use d2_gs::item_commands::{GridCell, ItemCommand, ItemGuid, StoragePage};
    use d2_items::items::{BodyLoc, InvPage, ItemAction, ItemLocation, ItemMode, decode_item_packet};

    // Let both clients see the equip and let the frame clear its transient flags.
    game.clients[0].adjacent_rooms.push(1);
    for client in &mut game.clients {
        client.connection_state = crate::egress::frame::STATE_IN_GAME;
    }
    area.game_loop(game).unwrap();
    for client in 0..2 {
        let items = item_packets(&amazon_summons::take_packets(game, client));
        assert!(items.iter().any(|i| i.item == mace && i.mode == Some(ItemMode::Equip)), "{items:?}");
        if opposite {
            assert!(items.iter().all(|i| i.item != scepter), "{items:?}");
        }
    }

    reload_exchanged_scepter(area, opposite);

    let store = ItemCommand::PlaceCursorItem {
        item: ItemGuid(scepter), cell: GridCell { x: 0, y: 0 }, page: StoragePage::Inventory,
    }.encode();
    assert_eq!(area.move_item(game, 0, &store), Some(Status::Ok));
    area.game_loop(game).unwrap();
    let peer = item_packets(&amazon_summons::take_packets(game, 1));
    assert!(peer.is_empty(), "{peer:?}");
    let owner = amazon_summons::take_packets(game, 0);
    let mut items = owner.iter().filter(|p| matches!(p[0], 0x9C | 0x9D));
    let packet = items.next().expect("stored scepter");
    assert!(items.next().is_none());
    let (msg, len) = decode_item_packet(packet).unwrap().unwrap();
    assert_eq!(len, packet.len());
    assert_eq!((msg.opcode, msg.action, msg.item_id), (0x9C, ItemAction::PutInContainer, scepter));
    assert_eq!(msg.item.mode, Some(ItemMode::Stored));
    // Only the silent opposite-arm transfer retains the old arm in the backpack.
    assert_eq!(msg.item.location, Some(ItemLocation::Stored {
        body_loc: if opposite { BodyLoc::RightArm } else { BodyLoc::None },
        x: 0, y: 0, page: Some(InvPage::Inventory),
    }));

    let owner_location = |area: &mut Area, game: &mut Game, opcode, action, mode| {
        area.game_loop(game).unwrap();
        let owner = amazon_summons::take_packets(game, 0);
        let mut items = owner.iter().filter(|p| matches!(p[0], 0x9C | 0x9D));
        let packet = items.next().expect("scepter update");
        assert!(items.next().is_none());
        let (update, len) = decode_item_packet(packet).unwrap().unwrap();
        assert_eq!(len, packet.len());
        assert_eq!((update.opcode, update.action, update.item_id), (opcode, action, scepter));
        assert_eq!(update.item.mode, Some(mode));
        update.item.location
    };
    let lift = ItemCommand::PickUpStoredItem { item: ItemGuid(scepter) }.encode();
    let lift_scepter = |area: &mut Area, game: &mut Game| {
        assert_eq!(area.move_item(game, 0, &lift), Some(Status::Ok));
        // Removal reports the previous page even though the item is on the cursor.
        let location = owner_location(area, game, 0x9D, ItemAction::RemoveFromContainer, ItemMode::OnCursor);
        assert_eq!(location, msg.item.location);
    };
    let store_scepter = |area: &mut Area, game: &mut Game| {
        assert_eq!(area.move_item(game, 0, &store), Some(Status::Ok));
        let location = owner_location(area, game, 0x9C, ItemAction::PutInContainer, ItemMode::Stored);
        assert_eq!(location, msg.item.location);
    };
    lift_scepter(area, game);
    store_scepter(area, game);
    lift_scepter(area, game);

    area.st.map = crate::item::drop_spot::open_area(1, (80, 80), 40);
    let drop = ItemCommand::DropCursorItem { item: ItemGuid(scepter) }.encode();
    assert_eq!(area.move_item(game, 0, &drop), Some(Status::Ok));
    let ground = owner_location(area, game, 0x9C, ItemAction::DropToGround, ItemMode::OnGround);
    assert!(matches!(ground, Some(ItemLocation::Ground { .. })));

    let unit_item = u32::from(crate::item::pickup::UNIT_ITEM);
    assert_eq!(area.interact(game, 0, unit_item, scepter, true), Some(Status::Ok));
    let cursor = owner_location(area, game, 0x9C, ItemAction::GroundToCursor, ItemMode::OnCursor);
    assert_eq!(cursor, Some(ItemLocation::Stored {
        body_loc: if opposite { BodyLoc::RightArm } else { BodyLoc::None },
        x: 0, y: 0, page: None,
    }));
    store_scepter(area, game);

    // Discard the observer's ground traffic before checking private inventory moves.
    let _ = amazon_summons::take_packets(game, 1);
    lift_scepter(area, game);
    assert!(item_packets(&amazon_summons::take_packets(game, 1)).is_empty());
    exchange_and_cube_scepter(area, game, scepter, mace, opposite);
}

fn exchange_and_cube_scepter(area: &mut Area, game: &mut Game, scepter: u32, mace: u32, opposite: bool) {
    use super::inventory_moves::stored;
    use crate::item::cube::PAGE_CUBE;
    use crate::item::equip::body::{LEFT_ARM, RIGHT_ARM};
    use crate::item::generate::PAGE_NONE;
    use crate::item::pickup::PAGE_INVENTORY;
    use d2_gs::item_commands::{GridCell, ItemCommand, ItemGuid};
    use d2_items::items::{BodyLoc, InvPage, ItemAction, ItemLocation, ItemMode, decode_item_packet};

    let loot = area.st.loot.as_mut().unwrap();
    let potion = carry(loot, b"hp1 ", stored(3, 1, None));
    let cube_id = carry(loot, b"box ", stored(7, 0, None));
    let check = |area: &mut Area, game: &mut Game, action, expected: &[(u32, u8, u8, u8)]| {
        area.game_loop(game).unwrap();
        let peer = amazon_summons::take_packets(game, 1);
        assert!(peer.iter().all(|p| !matches!(p[0], 0x9C | 0x9D)));
        let owner = amazon_summons::take_packets(game, 0);
        let updates = owner.iter().filter(|p| matches!(p[0], 0x9C | 0x9D)).map(|packet| {
            let (msg, len) = decode_item_packet(packet).unwrap().unwrap();
            assert_eq!(len, packet.len());
            assert_eq!((msg.opcode, msg.action), (0x9C, action));
            msg
        }).collect::<Vec<_>>();
        assert_eq!(updates.len(), expected.len());

        assert_eq!(skill_select::skill_level(&area.st, 0, SACRIFICE, OWN), None);
        assert_eq!(area.st.combat.right_skill[&0], skill::ATTACK);
        let inv = area.st.loot.as_mut().unwrap().inventory(0);
        let (occupied, free) = if opposite { (LEFT_ARM, RIGHT_ARM) } else { (RIGHT_ARM, LEFT_ARM) };
        assert_eq!(inv.at_body_loc(free), None);
        assert_eq!(inv.items[inv.at_body_loc(occupied).unwrap()].guid, mace);
        assert_eq!(inv.primary_weapon, Some(mace));
        for &(id, page, x, y) in expected {
            let (loc, body_loc) = if id == scepter && opposite {
                (RIGHT_ARM, BodyLoc::RightArm)
            } else {
                (0, BodyLoc::None)
            };
            let (mode, wire_mode, wire_page) = match page {
                PAGE_NONE => (item_mode::CURSOR, ItemMode::OnCursor, None),
                PAGE_INVENTORY => (item_mode::CONTAINER, ItemMode::Stored, Some(InvPage::Inventory)),
                PAGE_CUBE => (item_mode::CONTAINER, ItemMode::Stored, Some(InvPage::Cube)),
                _ => unreachable!(),
            };
            let item = inv.items.iter().find(|i| i.guid == id).unwrap();
            assert_eq!((item.mode, item.body_loc, item.page, item.pos), (mode, loc, page, (x.into(), y.into())));
            let msg = updates.iter().find(|m| m.item_id == id).unwrap();
            assert_eq!(msg.item.mode, Some(wire_mode));
            assert_eq!(msg.item.location, Some(ItemLocation::Stored { body_loc, x, y, page: wire_page }));
        }
    };

    // Each item keeps its own body field and the lifted item keeps its grid coordinates.
    for (cursor, grid) in [(scepter, potion), (potion, scepter)] {
        let swap = ItemCommand::SwapCursorWithStored {
            cursor: ItemGuid(cursor), stored: ItemGuid(grid), cell: GridCell { x: 3, y: 1 },
        }.encode();
        assert_eq!(area.move_item(game, 0, &swap), Some(Status::Ok));
        check(area, game, ItemAction::SwapInContainer, &[
            (cursor, PAGE_INVENTORY, 3, 1), (grid, PAGE_NONE, 3, 1),
        ]);
    }

    let cube = ClientMessage::ItemToCube(c2s::ItemToCube { item_id: scepter, cube_id }).encode();
    assert_eq!(area.move_item(game, 0, &cube), Some(Status::Ok));
    check(area, game, ItemAction::PutInContainer, &[(scepter, PAGE_CUBE, 0, 0)]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mace_exchange_restores_scepter_grant_when_strength_depends_on_it() {
    sacrifice_scepter_exchange(25, false, ScepterExchange::Rollback);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mace_exchange_succeeds_with_enough_strength_without_scepter() {
    sacrifice_scepter_exchange(27, false, ScepterExchange::Success);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn opposite_arm_mace_restores_scepter_grant_after_strength_recheck() {
    sacrifice_scepter_exchange(25, true, ScepterExchange::Rollback);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn opposite_arm_mace_replaces_scepter_without_restoring_grant() {
    sacrifice_scepter_exchange(27, true, ScepterExchange::Success);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn opposite_arm_mace_silently_refuses_insufficient_initial_strength() {
    sacrifice_scepter_exchange(24, true, ScepterExchange::InitiallyIneligible);
}

fn unequip(area: &mut Area, game: &mut Game) {
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    let before = inventory.item_stats.clone();
    inventory.items[0].mode = item_mode::CONTAINER;
    inventory.items[0].body_loc = 0;
    area.end_item_op(game, 0, 0, &before, &[]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn reequipped_teleport_is_announced_before_all_skills_apply() {
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let (mut area, mut game) = runeword_area(0, b"brs ", 3, &[*b"r31 ", *b"r06 ", *b"r30 "]);
    unequip(&mut area, &mut game);
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    let before = inventory.item_stats.clone();
    inventory.items[0].place_on_body(3);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    let mut packets = Vec::new();
    area.with_ctx(|ctx| crate::item::skill_use::item_stat_callback(ctx, 0, &before, &mut packets));
    let grant = ServerMessage::ItemOskill(s2c::ItemOskill {
        unit_id: area.st.units[0].guid, skill: TELEPORT as u16, bonus_level: 1, ..Default::default()
    });
    assert_eq!(packets, [grant.encode()]);
    assert_eq!(skill_select::skill_level(&area.st, 0, TELEPORT, OWN), Some(3));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn enigma_teleport_casts_at_three_until_unequipped() {
    let (mut area, mut game) = runeword_area(0, b"brs ", 3, &[*b"r31 ", *b"r06 ", *b"r30 "]);
    let select = ClientMessage::SelectSkill(c2s::SelectSkill { skill: TELEPORT as u16, hand: 0, source: OWN }).encode();
    assert_eq!(area.select_skill_packet(&mut game, 0, &select), Some(Status::Ok));
    assert_eq!(area.st.combat.right_skill[&0], TELEPORT);
    assert_eq!(skill_select::base_level(&area.st, 0, TELEPORT), Some(0));
    assert_eq!(skill_select::skill_level(&area.st, 0, TELEPORT, OWN), Some(3));
    assert_eq!(skill_level(&area.st, &area.st.units[0], TELEPORT), 3);
    assert_eq!(area.with_ctx(|ctx| ctx.can_use_skill(0, TELEPORT)), can_use::CANUSE_OK);
    area.player_right_skill_at(&game, 0, 106, 100);
    assert_eq!(area.st.combat.current_skill[&0], TELEPORT);
    area.with_ctx(|ctx| ctx.spawn_missile_function(0, TELEPORT));
    assert_eq!(area.st.units[0].pos, (106, 100));
    assert!(area.st.combat.sorc.log.iter().any(|e| matches!(e,
        skill_sor::SorcEvent::Skill { skill: TELEPORT, level: 3, func: 27, ok: true, .. }
    )));

    unequip(&mut area, &mut game);
    assert_eq!(area.st.combat.right_skill[&0], skill::ATTACK);
    assert!(!area.st.combat.current_skill.contains_key(&0));
    assert_eq!(area.with_ctx(|ctx| ctx.can_use_skill(0, TELEPORT)), can_use::CANUSE_NO_LEVEL);
    assert_eq!(area.select_skill_packet(&mut game, 0, &select), Some(Status::BadParams));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn equipment_moves_preserve_partial_mana_and_stamina_across_commands() {
    use d2_gs::item_commands::{BodyLoc::Head, ItemCommand, ItemGuid};

    let (mut area, ids) = loot_area(&[(b"cap ", |item| {
        equipped(Head as u8)(item);
        item.set(cstat::MAXMANA, 25 << 8);
        item.set(cstat::MAXSTAMINA, 30 << 8);
    })]);
    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let player = &mut area.st.units[0];
    player.set(cstat::MAXMANA, 75 << 8);
    player.set(cstat::MAXSTAMINA, 90 << 8);
    player.set(cstat::MANA, (50 << 8) + 1);
    player.set(cstat::STAMINA, (91 << 8) + 2);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    area.sync_players_out(&mut game);
    let initial = game.clients[0].unit.unwrap();
    assert_eq!((initial.max_mana, initial.max_stamina), (100 << 8, 120 << 8));

    // Each move truncates in fixed-point units. A second command in this same frame
    // must use the previous result without attaching the bonuses a second time.
    let remove = ItemCommand::UnequipToCursor { loc: Head }.encode();
    let equip = ItemCommand::EquipCursorItem { item: ItemGuid(ids[0]), loc: Head }.encode();
    for (command, mana_max, stamina_max, mana, stamina) in [
        (&remove, 75, 90, 9600, 17473),
        (&equip, 100, 120, 12800, 23297),
    ] {
        assert_eq!(area.move_item(&mut game, 0, command), Some(Status::Ok));
        let vitals = game.clients[0].unit.unwrap();
        assert_eq!((vitals.mana, vitals.stamina), (mana, stamina));
        assert_eq!((vitals.max_mana, vitals.max_stamina), (mana_max << 8, stamina_max << 8));
        area.sync_players_in(&game);
        let unit = &area.st.units[0];
        assert_eq!((unit.stat(cstat::MANA), unit.stat(cstat::STAMINA)), (mana, stamina));
        assert_eq!((unit.base_stats()[&cstat::MAXMANA], unit.base_stats()[&cstat::MAXSTAMINA]), (75 << 8, 90 << 8));
    }

    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.mana = 0;
    vitals.stamina = 0;
    for command in [&remove, &equip] {
        assert_eq!(area.move_item(&mut game, 0, command), Some(Status::Ok));
        let vitals = game.clients[0].unit.unwrap();
        assert_eq!((vitals.mana, vitals.stamina), (0, 0));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn enigma_equipment_moves_rescale_wounded_life_in_owner_vitals() {
    use d2_gs::d2gs_messages::ServerMessage;
    use d2_gs::item_commands::{BodyLoc::Torso, ItemCommand, ItemGuid};

    let (mut area, mut game) = runeword_area(0, b"brs ", Torso as u8, &[*b"r31 ", *b"r06 ", *b"r30 "]);
    let item = ItemGuid(area.st.loot.as_mut().unwrap().inventory(0).items[0].guid);
    area.st.units[0].set(stat::MAXHP, 1200 << 8);
    area.st.units[0].set(stat::HITPOINTS, 840 << 8);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    area.sync_players_out(&mut game);
    assert_eq!(game.clients[0].unit.unwrap().max_life, 1260 << 8);

    let report = |game: &mut Game, ticker| {
        let client = &mut game.clients[0];
        client.room_ticker = ticker;
        crate::egress::vitals::send_player_vital_stats(
            &mut client.room_ticker, &mut client.basics, client.unit.as_ref(), game.frame as i32, &mut client.queue,
        );
        amazon_summons::take_packets(game, 0)
            .iter()
            .filter_map(|packet| match ServerMessage::decode(packet) {
                Ok(ServerMessage::Vitals(v)) => Some(v.life),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(report(&mut game, 20), [840]);
    // The five percent gain rounds just below 840 in single precision.
    for (command, maximum, life) in [
        (ItemCommand::UnequipToCursor { loc: Torso }, 1200, 800 << 8),
        (ItemCommand::EquipCursorItem { item, loc: Torso }, 1260, (840 << 8) - 1),
    ] {
        assert_eq!(area.move_item(&mut game, 0, &command.encode()), Some(Status::Ok));
        assert_eq!(game.clients[0].unit.unwrap().max_life, maximum << 8);
        area.sync_players_in(&game);
        let player = &area.st.units[0];
        assert_eq!(player.base_stats()[&stat::MAXHP], 1200 << 8);
        assert_eq!((player.stat(stat::MAXHP), player.stat(stat::HITPOINTS)), (maximum << 8, life));
        assert!(report(&mut game, 1).is_empty());
        assert_eq!(report(&mut game, 20), [(life >> 8) as u16]);
        area.st.loot.as_mut().unwrap().end_frame();
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn leaf_warmth_grants_recovery_without_synergy_points() {
    let (mut area, mut game) = runeword_area(1, b"sst ", 4, &[*b"r03 ", *b"r08 "]);
    // Load with no learned ranks. Leaf adds three to Warmth and three to fire skills.
    assert!(!area.st.combat.skill_levels.contains_key(&0));
    sync_in(&mut area.st, &game);
    let state = shared().rules.skills[WARMTH as usize].passivestate as u32;
    assert!(area.st.units[0].states.get(state));
    assert_eq!(skill_select::skill_level(&area.st, 0, WARMTH, OWN), Some(6));
    assert_eq!(skill_level(&area.st, &area.st.units[0], WARMTH), 6);
    assert_eq!(area.st.units[0].stat(cstat::MANARECOVERYBONUS), 90);
    assert_eq!(area.with_ctx(|ctx| ctx.skill_calc(0, |calc| calc.param(0x29, WARMTH, 6))), 0);
    assert_eq!(area.with_ctx(|ctx| ctx.can_use_skill(0, WARMTH)), can_use::CANUSE_PASSIVE);

    area.st.units[0].set(cstat::ITEM_ALLSKILLS, 1);
    assert!(skill_cast::update_all_passive_skills(&mut area.st, 0).is_empty());
    assert_eq!(area.st.units[0].stat(cstat::MANARECOVERYBONUS), 102);
    unequip(&mut area, &mut game);
    assert_eq!(skill_level(&area.st, &area.st.units[0], WARMTH), 0);
    assert!(!area.st.units[0].states.get(state));
    assert!(area.st.units[0].states.by_state(state).is_none());
    assert_eq!(area.st.units[0].stat(cstat::MANARECOVERYBONUS), 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn leaf_single_skill_requires_the_matching_class_and_preserves_learned_ranks() {
    let (mut area, mut game) = runeword_area(0, b"sst ", 4, &[*b"r03 ", *b"r08 "]);
    area.end_item_op(&mut game, 0, 0, &Default::default(), &[]);
    assert_eq!(skill_level(&area.st, &area.st.units[0], WARMTH), 0);
    assert_eq!(area.st.units[0].stat(cstat::MANARECOVERYBONUS), 0);

    let (mut area, mut game) = runeword_area(1, b"sst ", 4, &[*b"r03 ", *b"r08 "]);
    area.end_item_op(&mut game, 0, 0, &Default::default(), &[]);
    assert_eq!(area.st.units[0].stat(cstat::MANARECOVERYBONUS), 90);
    area.st.combat.skill_levels.insert(0, [(WARMTH, 2)].into());
    assert!(skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
    assert_eq!(skill_level(&area.st, &area.st.units[0], WARMTH), 8);
    assert_eq!(area.with_ctx(|ctx| ctx.skill_calc(0, |calc| calc.param(0x29, WARMTH, 8))), 2);
    unequip(&mut area, &mut game);
    assert_eq!(skill_level(&area.st, &area.st.units[0], WARMTH), 2);
    assert_eq!(area.st.units[0].stat(cstat::MANARECOVERYBONUS), 42);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn charged_teleport_and_player_grant_keep_separate_owners() {
    let (mut area, mut game) = runeword_area(0, b"brs ", 3, &[*b"r31 ", *b"r06 ", *b"r30 "]);
    let owner = carry(area.st.loot.as_mut().unwrap(), b"wnd ", |item| {
        equipped(4)(item);
        let layer = ((TELEPORT as u32) << 6) | 9;
        item.mods.push(ModList { state: 0, flags: 0x40, stats: vec![((item_charges::STAT_ITEM_CHARGED_SKILL << 16) | layer, (5 << 8) | 2)] });
    });
    area.st.combat.current_skill.insert(0, TELEPORT);
    area.st.combat.current_owner.insert(0, (TELEPORT, owner));
    assert_eq!(skill_level(&area.st, &area.st.units[0], TELEPORT), 9);
    assert_eq!(area.with_ctx(|ctx| ctx.skill_calc(0, |calc| calc.unit.total_level(TELEPORT))), 3);
    unequip(&mut area, &mut game);
    assert_eq!(skill_level(&area.st, &area.st.units[0], TELEPORT), 9);
    assert_eq!(area.with_ctx(|ctx| ctx.skill_calc(0, |calc| calc.unit.total_level(TELEPORT))), 0);
    assert_eq!(area.with_ctx(|ctx| ctx.can_use_skill(0, TELEPORT)), can_use::CANUSE_NO_LEVEL);
    assert_eq!(area.with_ctx(|ctx| ctx.can_use_skill_owned(0, TELEPORT, owner)), can_use::CANUSE_OK);
}
