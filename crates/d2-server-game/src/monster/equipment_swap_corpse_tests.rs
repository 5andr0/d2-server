//! Weapon swaps, corpse recovery, equipment drops, breakage, set bonuses and belt overflow.

use std::sync::Arc;

use d2_items::items::ItemAction;

use super::inventory_moves::{
    ADDED, LOOT_SEED, TAKEN, Wire, carry, equipped, install_arms, item_packets, loot_area, loot_data, move_packet, of, on_cursor, run, stored,
};
use super::*;
use crate::egress::frame::{Game, STATE_IN_GAME};
use crate::item::body::{FLAG_BROKEN, UPDATE_AUTO_UNEQUIP, UPDATE_TAKEN, UPDATE_WEAPON_SWITCH};
use crate::item::generate::{Item, PAGE_NONE, despawn_frame, flag, mode as imode};
use crate::item::ground::Loot;
use crate::item::pickup::{PAGE_INVENTORY, Status, UPDATE_EQUIPPED, UPDATE_PUT_IN_BELT, UPDATE_PUT_IN_CONTAINER, Update};
use crate::item::serialize::action;
use crate::item::skill_select::OWN;
use crate::monster::encounter::LootConfig;
use crate::monster::live::combat::skill_cast;
use crate::monster::unit_queue::QueuedMsg;

#[path = "corpse_validation_tests.rs"]
mod corpse_validation;
#[path = "corpse_inventory_tests.rs"]
mod corpse_inventory;
#[path = "throw_replenish_tests.rs"]
mod throw_replenish;

const SOUND_CORPSE_TAKEN: u16 = 0x5D;
/// Stat used to store the set ID.
const STAT_VALUE: u32 = 71;

fn inventory(area: &Area) -> &crate::item::pickup::Inventory {
    area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap()
}

fn item(area: &Area, guid: u32) -> &Item {
    inventory(area).items.iter().find(|i| i.guid == guid).unwrap_or_else(|| panic!("item {guid:#x}"))
}

/// Strength, dexterity and level high enough for every requirement used here.
fn strong(area: &mut Area) {
    let u = &mut area.st.units[0];
    u.set(stat::STRENGTH, 100);
    u.set(stat::DEXTERITY, 100);
    u.set(stat::LEVEL, 30);
}

fn game() -> crate::egress::frame::Game {
    crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() }
}

/// Only the first observer initially holds the archer's room.
fn area_with_two_observers(frame: u32) -> (Area, Game) {
    let mut game = game();
    game.frame = frame;
    game.clients.push(observer_client(0xFFFF).client);
    let mut late = observer_client(0xFFFF).client;
    late.client_no = 3;
    late.guid = 3;
    late.unit.as_mut().unwrap().position = (110, 110);
    game.clients.push(late);
    for (client, room) in game.clients.iter_mut().zip(1..=3) {
        client.connection_state = STATE_IN_GAME;
        client.room = Some(room);
        client.adjacent_rooms = vec![room];
    }
    game.clients[1].adjacent_rooms.push(1);
    let players = [archer_spec(), observer_spec(), PlayerSpec { client: 2, ..observer_spec() }];
    let area = Area::new(monster_rules(1, [8, 8, 8]), &game, &players, &[]);
    (area, game)
}

/// The packets queued to client 0.
fn queued(game: &crate::egress::frame::Game) -> Vec<Vec<u8>> {
    let bytes: Vec<u8> = game.clients[0].queue.chain().concat();
    let mut rest = &bytes[..];
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("unsplittable {rest:02x?}") };
        out.push(rest[..size].to_vec());
        rest = &rest[size..];
    }
    out
}

fn set_skills(area: &Area) -> Vec<(bool, i32, u32)> {
    area.st.units[0]
        .queue
        .iter()
        .filter_map(|m| match *m {
            QueuedMsg::SetSkill { left, skill, owner } => Some((left, skill, owner)),
            _ => None,
        })
        .collect()
}

/// The first Amazon skill with a passive state and a passive stat.
fn amazon_passive() -> i32 {
    let rules = &shared().rules;
    (0..rules.skills.len())
        .find(|&s| {
            let r = &rules.skills[s];
            r.charclass == 0 && r.passivestate > 0 && r.passivestat[0] >= 0
        })
        .expect("an Amazon passive") as i32
}

fn passive_level(area: &Area, skill: i32) -> Option<i32> {
    let state = shared().rules.skills[skill as usize].passivestate as u32;
    let states = &area.st.units[0].states;
    states.by_state(state).map(|i| states.lists[i].base(crate::monster::live::combat::aura::MODIFIERLIST_LEVEL))
}

/// The sets.txt row of `name`.
fn set_row(name: &[u8]) -> i32 {
    let tables = &loot_data().tables;
    tables.sets.iter().position(|s| s.name.split(|&b| b == 0).next() == Some(name)).unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(name))) as i32
}

fn make_set(item: &mut Item, row: i32) {
    item.quality = 5;
    item.file_index = row;
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_swap_reports_the_destination_cell_for_each_arm() {
    use d2_items::items::{ItemLocation, decode_item_packet};

    let (mut area, ids) = loot_area(&[(b"ssd ", |i| i.place_on_body(4)), (b"buc ", |i| i.place_on_body(5))]);
    strong(&mut area);
    for slots in [[11, 12], [4, 5]] {
        assert_eq!(run(&mut area, vec![0x60]), Status::Ok);
        let packets = area.st.loot.as_mut().unwrap().updated_item_packets(0, ARCHER_GUID);
        assert_eq!(packets.len(), slots.len());
        for ((packet, &guid), slot) in packets.iter().zip(&ids).zip(slots) {
            let (msg, _) = decode_item_packet(packet).unwrap().unwrap();
            assert_eq!((msg.opcode, msg.action, msg.item_id), (0x9D, ItemAction::WeaponSwitch, guid));
            let Some(ItemLocation::Stored { body_loc, x, y, page }) = msg.item.location else { panic!("expected equipment") };
            assert_eq!((body_loc.raw(), x, y, page), (slot, slot, 0, None));
            assert_eq!(item(&area, guid).pos, (i32::from(slot), 0));
        }
        area.st.loot.as_mut().unwrap().end_frame();
    }
}

/// Swapping the sword for the axe toggles the swap flag and restores both Attack selections, left
/// first. The axe's +1 to all skills raises the learned passive to level 2 until the next swap.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_swap_moves_the_arms_and_updates_the_passives() {
    let (mut area, g) = loot_area(&[(b"ssd ", |i| equipped(4)(i)), (b"hax ", |i| {
        equipped(11)(i);
        i.set(cstat::ITEM_ALLSKILLS, 1);
    })]);
    let (sword, axe) = (g[0], g[1]);
    strong(&mut area);
    let passive = amazon_passive();
    area.st.combat.skill_levels.insert(0, [(passive, 1)].into());
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    let _ = skill_cast::apply_passive_skills(&mut area.st, 0);
    assert_eq!(passive_level(&area, passive), Some(1));

    assert_eq!(run(&mut area, vec![0x60, 0]), Status::BadParams, "size");
    assert!(inventory(&area).updates.is_empty());
    assert_eq!(run(&mut area, vec![0x60]), Status::Ok);
    let inv = inventory(&area);
    assert!(inv.hands.weapon_swapped);
    assert_eq!(inv.updates, vec![(sword, UPDATE_WEAPON_SWITCH), (axe, UPDATE_WEAPON_SWITCH)]);
    assert_eq!((item(&area, sword).body_loc, item(&area, sword).flags & TAKEN), (11, TAKEN));
    assert_eq!((item(&area, axe).body_loc, item(&area, axe).flags & ADDED), (4, ADDED));
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().map(|w| w.guid), Some(axe));
    assert_eq!(set_skills(&area), vec![(true, 0, OWN), (false, 0, OWN)]);
    assert_eq!(inv.item_stats.get(&(cstat::ITEM_ALLSKILLS << 16)).copied(), Some(1));
    assert_eq!(passive_level(&area, passive), Some(2), "{:?}", area.st.events);

    area.st.loot.as_mut().unwrap().end_frame();
    area.st.units[0].queue.clear();
    assert_eq!(run(&mut area, vec![0x60]), Status::Ok);
    assert!(!inventory(&area).hands.weapon_swapped);
    assert_eq!((item(&area, sword).body_loc, item(&area, axe).body_loc), (4, 11));
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().map(|w| w.guid), Some(sword));
    assert_eq!(set_skills(&area).len(), 2);
    assert_eq!(passive_level(&area, passive), Some(1));
}

/// The incoming wand grants Teeth before the switch acknowledgement. Removing it resets
/// the right hand before the primary set restores both saved Attack selections.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_swap_grants_teeth_before_ack_and_restores_saved_hands() {
    use crate::item::affix::ModList;
    use crate::item::equip::{body, check_equip_requirements};
    use crate::item::skill_select::{Hand, base_level, skill_level};
    use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};

    const TEETH: i32 = 67;
    let (mut area, mut game) = area_with_two_observers(0);
    area.st.rules.expansion = true;
    game.clients[0].class = 2;
    game.clients[0].level = 30;
    area.st.units[0].class = 2;
    area.st.units[0].class_id = 2;
    strong(&mut area);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let primary = carry(&mut loot, b"clb ", |i| {
        i.place_on_body(body::RIGHT_ARM);
        i.mods.clear();
    });
    let wand = carry(&mut loot, b"wnd ", |i| {
        i.place_on_body(body::SWAP_RIGHT);
        let mut bonus = ModList { flags: 0x40, ..Default::default() };
        bonus.set(cstat::ITEM_SINGLESKILL, TEETH as u32, 1);
        i.mods = vec![bonus];
    });
    let teeth = Hand { skill: TEETH, owner: OWN };
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area.sync_players_in(&game);
    let wearer = item_bridge::wearer(&area.st, 0);
    for i in &inventory(&area).items {
        assert!(check_equip_requirements(&loot_data().tables, i, &i.socketed, &wearer, true));
    }
    assert_eq!(base_level(&area.st, 0, TEETH), None);
    let attack = Hand::default();
    let hands = &inventory(&area).hands;
    assert_eq!([hands.left, hands.right, hands.switch_left, hands.switch_right], [attack; 4]);

    let unit_id = game.clients[0].guid;
    let grant = ServerMessage::ItemOskill(s2c::ItemOskill { unit_id, skill: TEETH as u16, bonus_level: 1, ..Default::default() }).encode();
    let ack = ServerMessage::WeaponSwitch(s2c::WeaponSwitch {}).encode();
    let select = |hand, skill| ServerMessage::SetSkill(s2c::SetSkill { unit_type: 0, unit_id, hand, skill, owner_id: OWN }).encode();
    let switch = ClientMessage::SwitchEquip(c2s::SwitchEquip {}).encode();
    // Inspect client replies before the unit queue broadcasts the common hand updates.
    let direct = |game: &mut Game, client| {
        amazon_summons::take_packets(game, client).into_iter().filter(|p| matches!(p[0], 0x21 | 0x97 | 0x23)).collect::<Vec<_>>()
    };
    let owner_only = |game: &mut Game, expected: &[Vec<u8>]| {
        assert_eq!(direct(game, 0), expected);
        for peer in [1, 2] {
            assert!(direct(game, peer).is_empty());
        }
    };
    for (active, right, expected) in [
        (true, attack, [grant.clone(), ack.clone(), select(1, 0), select(0, 0)]),
        (false, attack, [select(0, 0), ack.clone(), select(1, 0), select(0, 0)]),
        (true, teeth, [grant, ack, select(1, 0), select(0, TEETH as u16)]),
    ] {
        assert_eq!(area.move_item(&mut game, 0, &switch), Some(Status::Ok));
        owner_only(&mut game, &expected);
        let (equipped, reserve) = if active { (wand, primary) } else { (primary, wand) };
        assert_eq!(item(&area, equipped).body_loc, body::RIGHT_ARM);
        assert_eq!(item(&area, reserve).body_loc, body::SWAP_RIGHT);
        assert_eq!(base_level(&area.st, 0, TEETH), active.then_some(0));
        assert_eq!(skill_level(&area.st, 0, TEETH, OWN), active.then_some(1));
        let hands = &inventory(&area).hands;
        assert_eq!((hands.left, hands.right), (attack, right));
        assert_eq!(area.st.combat.right_skill[&0], right.skill);
        assert_eq!(set_skills(&area), [(true, 0, OWN), (false, right.skill, OWN)]);
        area.st.loot.as_mut().unwrap().end_frame();
        area.st.units[0].queue.clear();

        if active && right == attack {
            let request = ClientMessage::SelectSkill(c2s::SelectSkill { skill: TEETH as u16, hand: 0, source: OWN }).encode();
            assert_eq!(area.select_skill_packet(&mut game, 0, &request), Some(Status::Ok));
            owner_only(&mut game, &[select(0, TEETH as u16)]);
            assert_eq!(inventory(&area).hands.right, teeth);
            assert_eq!(area.st.combat.right_skill[&0], TEETH);
            area.st.units[0].queue.clear();
        }
    }
}

fn exchange_teeth_wands(switch: bool, learned: i32, incoming: i32) {
    use crate::item::affix::ModList;
    use crate::item::equip::body;
    use crate::item::skill_select::{Hand, base_level, skill_level};
    use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};
    use d2_gs::item_commands::{BodyLoc::RightArm, ItemCommand, ItemGuid};

    const TEETH: i32 = 67;
    let (mut area, mut game) = area_with_two_observers(0);
    area.st.rules.expansion = true;
    game.clients[0].class = 2;
    game.clients[0].level = 30;
    area.st.units[0].class = 2;
    area.st.units[0].class_id = 2;
    strong(&mut area);
    if learned > 0 {
        area.st.combat.skill_levels.insert(0, [(TEETH, learned)].into());
    }
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let wand = |item: &mut Item, level| {
        item.flags |= flag::IDENTIFIED;
        let mut bonus = ModList { flags: 0x40, ..Default::default() };
        bonus.set(cstat::ITEM_SINGLESKILL, TEETH as u32, level);
        item.mods = vec![bonus];
    };
    let old = carry(&mut loot, b"wnd ", |i| {
        i.place_on_body(body::RIGHT_ARM);
        wand(i, 1);
    });
    let new = carry(&mut loot, b"wnd ", |i| {
        if switch {
            i.place_on_body(body::SWAP_RIGHT);
        } else {
            on_cursor(None)(i);
        }
        wand(i, incoming);
    });
    loot.clear_update_data();
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area.sync_players_in(&game);

    let unit_id = game.clients[0].guid;
    let select = |hand, skill| ServerMessage::SetSkill(s2c::SetSkill { unit_type: 0, unit_id, hand, skill, owner_id: OWN }).encode();
    let direct = |game: &mut Game, client| {
        amazon_summons::take_packets(game, client).into_iter().filter(|p| matches!(p[0], 0x21 | 0x23 | 0x97)).collect::<Vec<_>>()
    };
    let owner_only = |game: &mut Game, expected: &[Vec<u8>]| {
        assert_eq!(direct(game, 0), expected, "incoming +{incoming}, learned {learned}");
        for peer in [1, 2] {
            assert!(direct(game, peer).is_empty());
        }
    };
    let teeth = Hand { skill: TEETH, owner: OWN };
    let attack = Hand::default();
    let check = |area: &Area, bonus, right: Hand| {
        assert_eq!(base_level(&area.st, 0, TEETH), Some(learned));
        assert_eq!(skill_level(&area.st, 0, TEETH, OWN), Some(learned + bonus));
        let hands = &inventory(area).hands;
        assert_eq!((hands.left, hands.right), (attack, right));
        assert_eq!((area.st.combat.left_skill[&0], area.st.combat.right_skill[&0]), (attack.skill, right.skill));
    };
    let request = ClientMessage::SelectSkill(c2s::SelectSkill { skill: TEETH as u16, hand: 0, source: OWN }).encode();
    assert_eq!(area.select_skill_packet(&mut game, 0, &request), Some(Status::Ok));
    owner_only(&mut game, &[select(0, TEETH as u16)]);
    check(&area, 1, teeth);
    area.st.units[0].queue.clear();

    let command = if switch {
        ClientMessage::SwitchEquip(c2s::SwitchEquip {}).encode()
    } else {
        ItemCommand::SwapCursorWithBody { item: ItemGuid(new), loc: RightArm }.encode()
    };
    assert_eq!(area.move_item(&mut game, 0, &command), Some(Status::Ok));
    assert_eq!((item(&area, new).mode, item(&area, new).body_loc), (imode::EQUIPMENT, body::RIGHT_ARM));
    let mut expected = Vec::new();
    // The outgoing wand is detached before the replacement grants its own bonus.
    if learned == 0 {
        expected.push(select(0, 0));
        expected.push(ServerMessage::ItemOskill(s2c::ItemOskill {
            unit_id, skill: TEETH as u16, bonus_level: incoming as u8, ..Default::default()
        }).encode());
    }
    if switch {
        assert_eq!((item(&area, old).mode, item(&area, old).body_loc), (imode::EQUIPMENT, body::SWAP_RIGHT));
        assert_eq!(inventory(&area).hands.switch_right, teeth);
        expected.extend([ServerMessage::WeaponSwitch(s2c::WeaponSwitch {}).encode(), select(1, 0), select(0, 0)]);
        // Only the restored hands are broadcast with the unit update.
        assert_eq!(set_skills(&area), [(true, 0, OWN), (false, 0, OWN)]);
    } else {
        assert_eq!(item(&area, old).mode, imode::CURSOR);
        assert!(set_skills(&area).is_empty());
    }
    owner_only(&mut game, &expected);
    check(&area, incoming, if switch || learned == 0 { attack } else { teeth });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn manual_wand_exchange_resets_and_reallocates_untrained_teeth() {
    for incoming in [1, 2] {
        exchange_teeth_wands(false, 0, incoming);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn manual_wand_exchange_keeps_learned_teeth_selected() {
    exchange_teeth_wands(false, 1, 2);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_swap_reallocates_untrained_teeth_before_ack_and_saved_hands() {
    for incoming in [1, 2] {
        exchange_teeth_wands(true, 0, incoming);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_swap_restores_saved_hands_without_reallocating_learned_teeth() {
    exchange_teeth_wands(true, 1, 2);
}

/// Validate packet size, cursor item and arm slot. Equipping a two-handed staff stores the buckler
/// in the grid, moves the sword to the cursor and equips the staff, in that order.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn equip_to_weapon_swap_moves_the_opposite_arm_to_the_grid() {
    let (mut area, g) = loot_area(&[(b"sst ", |i| on_cursor(None)(i)), (b"ssd ", |i| equipped(4)(i)), (b"buc ", |i| equipped(5)(i))]);
    let (staff, sword, buckler) = (g[0], g[1], g[2]);
    strong(&mut area);
    assert_eq!(run(&mut area, move_packet(0x1E, &[staff])), Status::BadParams, "size");
    assert_eq!(run(&mut area, move_packet(0x1E, &[0x7777, 4])), Status::BadTarget);
    assert_eq!(run(&mut area, move_packet(0x1E, &[staff, 11])), Status::BadData);
    assert_eq!(run(&mut area, move_packet(0x1E, &[staff, 3])), Status::BadParams, "not an arm");
    area.st.loot.as_mut().unwrap().end_frame();
    assert_eq!(run(&mut area, move_packet(0x1E, &[staff, 4])), Status::Ok);
    let inv = inventory(&area);
    for update in [(buckler, UPDATE_AUTO_UNEQUIP), (sword, UPDATE_TAKEN), (staff, UPDATE_EQUIPPED)] {
        assert!(inv.updates.contains(&update), "{update:?} {:?}", inv.updates);
    }
    assert_eq!((item(&area, buckler).mode, item(&area, buckler).page), (imode::CONTAINER, PAGE_INVENTORY));
    assert_eq!(item(&area, sword).mode, imode::CURSOR);
    assert_eq!((item(&area, staff).mode, item(&area, staff).body_loc), (imode::EQUIPMENT, 4));
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().map(|w| w.guid), Some(staff));
}

fn swap_scepter_and_buckler(shortfall: i32, full: bool) {
    use crate::item::affix::ModList;
    use crate::item::equip::{body::{LEFT_ARM, RIGHT_ARM}, check_equip_requirements, equip_action};
    use crate::item::skill_select::{self, Hand};
    use crate::item::tables::item_type;
    use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};
    use d2_gs::item_commands::{BodyLoc::RightArm, ItemCommand, ItemGuid};
    use d2_items::items::{BodyLoc, InvPage, ItemLocation, ItemMode, decode_item_packet};

    const SACRIFICE: i32 = 96;
    let (mut area, mut game) = area_with_two_observers(10);
    area.st.loot = Some(Loot::new(loot_data(), LOOT_SEED));
    install_arms(&mut area);
    game.clients[0].class = 3;
    game.clients[0].level = 8;
    area.st.rules.expansion = false;
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.level_id = 2;
    let loot = area.st.loot.as_mut().unwrap();
    let plain = |i: &mut Item| {
        i.flags |= flag::IDENTIFIED;
        i.flags &= !flag::ETHEREAL;
        i.mods.clear();
    };
    let scepter = carry(loot, b"scp ", |i| {
        plain(i);
        equipped(RIGHT_ARM)(i);
        let mut bonus = ModList { flags: 0x40, ..Default::default() };
        bonus.set(stat::STRENGTH, 0, 2);
        bonus.set(cstat::ITEM_SINGLESKILL, SACRIFICE as u32, 1);
        i.mods.push(bonus);
    });
    let buckler = carry(loot, b"buc ", |i| {
        plain(i);
        equipped(LEFT_ARM)(i);
    });
    let axe = carry(loot, b"bax ", |i| {
        plain(i);
        on_cursor(None)(i);
    });
    if full {
        for y in 0..4 {
            for x in 0..10 {
                let code = if (x, y) == (0, 0) { b"tsc " } else { b"hp1 " };
                carry(loot, code, stored(x, y, None));
            }
        }
    }
    loot.clear_update_data();
    if full {
        let scroll = loot.inventory(0).items.iter_mut().find(|i| i.mode == imode::CONTAINER && i.pos == (0, 0)).unwrap();
        scroll.flags |= flag::CURSOR;
    }
    let data = Arc::clone(&loot.data);
    let tables = &data.tables;
    let weapon = item(&area, scepter).class_id;
    assert!(tables.is_a(weapon, item_type::WEAPON) && !tables.item(weapon).unwrap().two_handed());
    assert!(tables.is_a(item(&area, buckler).class_id, item_type::ANY_SHIELD));
    let incoming = item(&area, axe).class_id;
    let row = tables.item(incoming).unwrap();
    assert!(tables.is_a(incoming, item_type::WEAPON) && row.two_handed() && !row.one_or_two_handed());
    assert!(row.req_str() >= 27);
    let base = i32::from(row.req_str()) - shortfall;
    let player = &mut area.st.units[0];
    let unit_id = player.guid;
    player.class = 3;
    player.class_id = 3;
    player.set(stat::LEVEL, 8);
    player.set(stat::STRENGTH, base);
    player.set(stat::DEXTERITY, 20);
    area.sync_players_in(&game);
    item_bridge::sync_arms(&mut area.st, 0);
    let wearer = item_bridge::wearer(&area.st, 0);
    assert_eq!(wearer.strength, base + 2);
    assert!(check_equip_requirements(tables, item(&area, axe), &[], &wearer, false));
    assert_eq!(equip_action(tables, RIGHT_ARM, item(&area, axe), &inventory(&area).items, &wearer), 7);
    assert_eq!(skill_select::base_level(&area.st, 0, SACRIFICE), Some(0));
    assert_eq!(skill_select::skill_level(&area.st, 0, SACRIFICE, OWN), Some(1));

    let sound = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 0, unit_id, sound: 0x14 }).encode();
    let direct = |game: &mut Game, client| {
        amazon_summons::take_packets(game, client).into_iter()
            .filter(|p| matches!(p[0], 0x21 | 0x23 | 0x9C | 0x9D) || p[0] == sound[0]).collect::<Vec<_>>()
    };
    let selection = |skill| skill_select::set_skill_packet(0, unit_id, false, skill, OWN);
    let select = ClientMessage::SelectSkill(c2s::SelectSkill { skill: SACRIFICE as u16, hand: 0, source: OWN }).encode();
    assert_eq!(area.select_skill_packet(&mut game, 0, &select), Some(Status::Ok));
    assert_eq!(direct(&mut game, 0), [selection(SACRIFICE)]);
    assert!(direct(&mut game, 1).is_empty());
    assert!(direct(&mut game, 2).is_empty());
    assert_eq!(inventory(&area).hands.right, Hand { skill: SACRIFICE, owner: OWN });
    let left = inventory(&area).hands.left;

    let command = ItemCommand::SwapCursorWithBothHands { item: ItemGuid(axe), loc: RightArm }.encode();
    assert_eq!(area.move_item(&mut game, 0, &command), Some(Status::Ok));
    let succeeds = !full && shortfall == 0;
    let mut expected = Vec::new();
    if !full {
        expected.push(selection(skill::ATTACK));
        if !succeeds {
            // The restored grant does not select Sacrifice again.
            expected.push(ServerMessage::ItemOskill(s2c::ItemOskill {
                unit_id, skill: SACRIFICE as u16, bonus_level: 1, ..Default::default()
            }).encode());
        }
    }
    assert_eq!(direct(&mut game, 0), expected);
    assert!(direct(&mut game, 1).is_empty());
    assert!(direct(&mut game, 2).is_empty());
    let inv = inventory(&area);
    let right = if full { SACRIFICE } else { skill::ATTACK };
    assert_eq!(inv.hands.left, left);
    assert_eq!(inv.hands.right, Hand { skill: right, owner: OWN });
    assert_eq!(area.st.combat.right_skill[&0], right);
    assert_eq!(skill_select::base_level(&area.st, 0, SACRIFICE), (!succeeds).then_some(0));
    assert_eq!(skill_select::skill_level(&area.st, 0, SACRIFICE, OWN), (!succeeds).then_some(1));
    assert_eq!(item_bridge::wearer(&area.st, 0).strength, if succeeds { base } else { base + 2 });
    let (target, cursor) = if succeeds { (axe, scepter) } else { (scepter, axe) };
    assert_eq!(inv.items[inv.at_body_loc(RIGHT_ARM).unwrap()].guid, target);
    assert_eq!(inv.primary_weapon, Some(target));
    assert_eq!(inv.items.iter().filter(|i| i.mode == imode::CURSOR).map(|i| i.guid).collect::<Vec<_>>(), [cursor]);
    if full {
        assert_eq!(inv.items[inv.at_body_loc(LEFT_ARM).unwrap()].guid, buckler);
        let scroll = inv.items.iter().find(|i| i.mode == imode::CONTAINER && i.pos == (0, 0)).unwrap();
        assert_ne!(scroll.flags & flag::CURSOR, 0);
        assert!(inv.updates.is_empty());
    } else {
        assert_eq!(inv.at_body_loc(LEFT_ARM), None);
        let shield = item(&area, buckler);
        assert_eq!((shield.mode, shield.page, shield.pos), (imode::CONTAINER, PAGE_INVENTORY, (0, 0)));
        if succeeds {
            for update in [(buckler, UPDATE_AUTO_UNEQUIP), (scepter, UPDATE_TAKEN), (axe, UPDATE_EQUIPPED)] {
                assert!(inv.updates.contains(&update));
            }
        }
    }

    let room_packets = |game: &mut Game, client| {
        amazon_summons::take_packets(game, client).into_iter()
            .filter(|p| matches!(p[0], 0x9C | 0x9D | 0x47 | 0x48) || p[0] == sound[0]).collect::<Vec<_>>()
    };
    area.game_loop(&mut game).unwrap();
    for client in 0..3 {
        let packets = room_packets(&mut game, client);
        if full || client == 2 {
            assert!(packets.is_empty(), "client {client}: {packets:02x?}");
            continue;
        }
        let mut items = vec![(0x9D, ItemAction::AutoUnequip, buckler, Some(unit_id), Some(ItemMode::Stored))];
        if succeeds {
            items.push((0x9D, ItemAction::Unequip, scepter, Some(unit_id), Some(ItemMode::OnCursor)));
            items.push((0x9D, ItemAction::Equip, axe, Some(unit_id), Some(ItemMode::Equip)));
        } else if client == 0 {
            items.push((0x9C, ItemAction::ToCursor, axe, None, Some(ItemMode::OnCursor)));
        }
        let mut opcodes: Vec<_> = items.iter().map(|i| i.0).collect();
        opcodes.extend([0x47, 0x48]);
        if !succeeds {
            opcodes.push(sound[0]);
            assert_eq!(packets.last(), Some(&sound), "client {client}");
        }
        assert_eq!(packets.iter().map(|p| p[0]).collect::<Vec<_>>(), opcodes, "client {client}");
        let actual: Vec<_> = item_packets(&packets).into_iter().map(|w| (w.opcode, w.action, w.item, w.owner, w.mode)).collect();
        assert_eq!(actual, items, "client {client}");
        let (shield, _) = decode_item_packet(&packets[0]).unwrap().unwrap();
        assert_eq!(shield.item.location, Some(ItemLocation::Stored {
            body_loc: BodyLoc::LeftArm, x: 0, y: 0, page: Some(InvPage::Inventory),
        }), "client {client}");
    }
    if !full {
        assert_eq!(item(&area, buckler).body_loc, 0);
    }
    area.game_loop(&mut game).unwrap();
    for client in 0..3 {
        assert!(room_packets(&mut game, client).is_empty(), "repeated swap output for client {client}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn two_hand_swap_restores_scepter_grant_after_storing_buckler() {
    swap_scepter_and_buckler(2, false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn two_hand_swap_replaces_scepter_at_base_strength_requirement() {
    swap_scepter_and_buckler(0, false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn two_hand_swap_keeps_sacrifice_when_backpack_is_full() {
    swap_scepter_and_buckler(0, true);
}

/// An Amazon holding an axe cannot equip a second weapon. Recover the sword into the grid and the
/// armor onto the free torso, then unassign the empty corpse and play sound 0x5D.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn own_body_pickup_resolves_the_equip_conflict() {
    let (mut area, _) = loot_area(&[(b"ssd ", |i| equipped(4)(i)), (b"qui ", |i| equipped(3)(i))]);
    strong(&mut area);
    let mut game = game();
    area.player_death(0);
    let corpse = area.st.combat.corpses.last().expect("a body").guid;
    let body = &area.st.loot.as_ref().unwrap().corpses.iter().find(|c| c.guid == corpse).unwrap().inventory;
    let clone_at = |loc: u8| body.items.iter().find(|i| i.body_loc == loc && i.mode == imode::EQUIPMENT).map(|i| i.guid).unwrap();
    let (sword_clone, armor_clone) = (clone_at(4), clone_at(3));
    assert!(area.resurrect(&mut game, 0, 1));
    strong(&mut area);
    let axe = carry(area.st.loot.as_mut().unwrap(), b"hax ", equipped(4));
    area.st.loot.as_mut().unwrap().end_frame();

    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    let log = format!("{:#?}", area.st.events);
    assert!(area.st.combat.corpses.is_empty(), "{log}");
    assert!(area.st.loot.as_ref().unwrap().corpses.iter().all(|c| c.guid != corpse), "{log}");
    let inv = inventory(&area);
    assert_eq!(inv.sound, Some(SOUND_CORPSE_TAKEN), "{log}");
    assert_eq!((item(&area, axe).mode, item(&area, axe).body_loc), (imode::EQUIPMENT, 4));
    assert_eq!((item(&area, sword_clone).mode, item(&area, sword_clone).page), (imode::CONTAINER, PAGE_INVENTORY), "{log}");
    assert_eq!((item(&area, armor_clone).mode, item(&area, armor_clone).body_loc), (imode::EQUIPMENT, 3), "{log}");
    assert!(inv.updates.contains(&(sword_clone, UPDATE_PUT_IN_CONTAINER)), "{:?}", inv.updates);
    assert!(inv.updates.contains(&(armor_clone, UPDATE_EQUIPPED)), "{:?}", inv.updates);
    let unassign = crate::egress::writers::corpse_assign(false, ARCHER_GUID, corpse);
    assert_eq!(queued(&game).iter().filter(|p| **p == unassign).count(), 1, "{:02x?}", queued(&game));
    // A second interaction finds no body: BAD_TARGET.
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::BadTarget));
}

fn check_body_removal(area: &mut Area, game: &mut Game, picker: usize, corpse: u32, fresh: bool) {
    use super::amazon_summons::take_packets;
    use d2_gs::{d2gs_messages::{ServerMessage, s2c}, movement::ServerMotion};

    area.game_loop(game).unwrap();
    assert_eq!(game.clients[0].corpses, [corpse]);
    for index in 0..3 {
        let packets = take_packets(game, index);
        let revealed = packets.iter().any(|p| matches!(ServerMessage::decode(p), Ok(ServerMessage::CreatePlayer(body)) if body.unit_id == corpse));
        assert_eq!(revealed, index != 2);
        if revealed {
            super::inventory_moves::check_body_reveal(&packets, corpse, fresh);
            // Return after all viewers have received the creation frame.
            area.clear_corpses(game, index, 1);
            area.reveal_corpses(game, index, &[1]);
            super::inventory_moves::check_body_reveal(&take_packets(game, index), corpse, false);
        }
    }

    let unassign = ServerMessage::Motion(ServerMotion::Corpse {
        player_message: false, assign: false, owner: game.clients[picker].guid, corpse,
    }).encode();
    let remove = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_PLAYER as u8, unit_id: corpse }).encode();
    let events = |game: &mut Game, index| {
        take_packets(game, index).into_iter().filter(|p| matches!(p[0], 0x8E | 0x0A)).collect::<Vec<_>>()
    };
    assert_eq!(area.interact(game, picker, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert!(area.st.combat.corpses.is_empty());
    let loot = area.st.loot.as_mut().unwrap();
    assert!(loot.corpses.is_empty());
    assert_eq!(loot.inventory(picker).items.len(), 1);
    assert_eq!(loot.inventory(picker).sound, Some(SOUND_CORPSE_TAKEN));
    assert_eq!(loot.deleted, [(Some(1), UNIT_PLAYER as u8, corpse)]);
    for index in 0..3 {
        assert_eq!(events(game, index), [unassign.clone()], "immediate messages for client {index}");
    }

    // The original observer leaves view and the other acquires the room before delivery.
    game.clients[1].adjacent_rooms = vec![2];
    game.clients[2].adjacent_rooms.push(1);
    area.game_loop(game).unwrap();
    assert_eq!(events(game, 0), [remove.clone()]);
    assert!(events(game, 1).is_empty());
    assert_eq!(events(game, 2), [remove]);
    assert!(area.st.loot.as_ref().unwrap().deleted.is_empty());
    game.clients[1].adjacent_rooms.push(1);
    area.game_loop(game).unwrap();
    assert!((0..3).all(|index| events(game, index).is_empty()));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn permitted_fresh_body_pickup_unassigns_the_picker_before_room_removal() {
    let (mut area, mut game) = area_with_two_observers(0);
    for client in &mut game.clients {
        client.hardcore = true;
    }
    game.clients[0].player_list.push(PlayerListEntry { guid: OBSERVER_GUID, relationship_flags: 1, ..Default::default() });
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    carry(&mut loot, b"cap ", equipped(1));
    loot.inventory(1);
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area.sync_players_in(&game);
    area.player_death(0);
    area.sync_players_out(&mut game);
    let corpse = area.st.combat.corpses[0].guid;
    check_body_removal(&mut area, &mut game, 1, corpse, true);
    assert_eq!(game.clients[0].corpses, [corpse], "the teammate did not remove the owner's list entry");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn loaded_body_pickup_unassigns_the_owner_before_room_removal() {
    let (mut area, mut game) = area_with_two_observers(0);
    let corpse = area.loaded_body_guid(ARCHER_GUID);
    let mut saved = Loot::new(loot_data(), LOOT_SEED);
    carry(&mut saved, b"cap ", |i| {
        equipped(1)(i);
        i.page = PAGE_NONE;
    });
    let list = saved.carried_item_list(0);
    let records = d2_save::item_save::read_item_list(&list, &mut 0, saved.data.item_save.as_ref().unwrap()).unwrap();
    assert_eq!(records.len(), 1);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    loot.load_corpse_items(0, 0, corpse, &records, &list, false).unwrap();
    area.st.loot = Some(loot);
    install_arms(&mut area);
    game.clients[0].corpses.push(corpse);
    area.place_loaded_body(0, corpse, (104, 104), Some(1));
    check_body_removal(&mut area, &mut game, 0, corpse, false);
    assert!(game.clients[0].corpses.is_empty());
}

/// A gem inserted into a worn sword raises its required level. On recovery even a compatible
/// opposite arm must stay empty if the player cannot use the socketed sword.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn corpse_pickup_checks_socket_requirements_before_switching_arms() {
    let (mut area, ids) = loot_area(&[
        (b"ssd ", |i| {
            equipped(4)(i);
            i.flags |= flag::SOCKETED;
            i.set(crate::item::generate::stat::ITEM_NUMSOCKETS, 1);
        }),
        (b"gpy ", |i| on_cursor(None)(i)),
    ]);
    let mut game = game();
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x28, &[ids[1], ids[0]])), Some(Status::Ok));
    assert_eq!(item(&area, ids[0]).socketed.len(), 1);
    area.st.loot.as_mut().unwrap().end_frame();
    area.player_death(0);
    let corpse = area.st.combat.corpses[0].guid;
    let loot = area.st.loot.as_mut().unwrap();
    let sword = loot.corpses[0].inventory.items[0].guid;
    loot.end_frame();
    assert!(area.resurrect(&mut game, 0, 1));
    let buckler = carry(area.st.loot.as_mut().unwrap(), b"buc ", equipped(4));

    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert_eq!((item(&area, buckler).mode, item(&area, buckler).body_loc), (imode::EQUIPMENT, 4));
    assert!(inventory(&area).at_body_loc(5).is_none());
    let recovered = item(&area, sword);
    assert_eq!((recovered.mode, recovered.page), (imode::CONTAINER, PAGE_INVENTORY));
    assert_eq!(recovered.socketed.len(), 1);
    assert!(inventory(&area).updates.contains(&(sword, UPDATE_PUT_IN_CONTAINER)));
    assert!(area.st.combat.corpses.is_empty());
}

/// With one free cell, removing the belt stores the first excess potion and drops the next.
/// The hand potion goes to the body and can use the recovered belt on pickup.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn death_relocates_belt_overflow_before_recovering_the_hand_potion() {
    let (mut area, _) = loot_area(&[(b"mbl ", |i| equipped(8)(i)), (b"hp1 ", |i| on_cursor(None)(i))]);
    strong(&mut area);
    let mut game = game();
    let loot = area.st.loot.as_mut().unwrap();
    loot.inventory(0).class_id = Some(0);
    let [inner, outer, last] = [0, 4, 8].map(|slot| {
        carry(loot, b"hp1 ", |i| {
            i.mode = imode::BELT;
            i.page = PAGE_NONE;
            i.pos = (slot, 0);
        })
    });
    for cell in 0..39 {
        carry(loot, b"hp1 ", stored(cell % 10, cell / 10, None));
    }

    area.player_death(0);
    assert_eq!((item(&area, inner).mode, item(&area, inner).pos), (imode::BELT, (0, 0)));
    assert_eq!((item(&area, outer).mode, item(&area, outer).pos), (imode::CONTAINER, (9, 3)));
    assert!(inventory(&area).updates.contains(&(outer, UPDATE_PUT_IN_CONTAINER)));
    let direct: Vec<_> = area.st.combat.direct.iter().filter(|(client, _)| *client == 0).map(|(_, p)| p.clone()).collect();
    let removed: Vec<_> = item_packets(&direct).iter().filter(|w| w.action == ItemAction::RemoveFromBelt).map(|w| w.item).collect();
    assert_eq!(removed, [outer, last]);
    let corpse = area.st.combat.corpses[0].guid;
    let loot = area.st.loot.as_mut().unwrap();
    assert!(loot.find(last).is_some());
    let body = &loot.corpses[0].inventory;
    assert_eq!(body.items.len(), 2);
    let hand = body.items.iter().find(|i| i.mode == imode::CONTAINER).unwrap().guid;
    let belt = body.items[body.at_body_loc(8).unwrap()].guid;
    loot.end_frame();
    assert!(area.resurrect(&mut game, 0, 1));
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert_eq!((item(&area, belt).mode, item(&area, belt).body_loc), (imode::EQUIPMENT, 8));
    assert_eq!((item(&area, hand).mode, item(&area, hand).pos), (imode::BELT, (4, 0)));
    assert!(inventory(&area).updates.contains(&(hand, UPDATE_PUT_IN_BELT)));
    assert_eq!(item(&area, outer).mode, imode::CONTAINER);
    assert!(area.st.loot.as_ref().unwrap().find(last).is_some());
    assert!(area.st.combat.corpses.is_empty());
}

/// The cursor's War Hat can only go into the open head slot. Returning the lost
/// experience reaches its required level on the first pickup.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn corpse_experience_unlocks_the_cursor_item_on_first_pickup() {
    let (mut area, ids) = loot_area(&[(b"xap ", |i| {
        on_cursor(None)(i);
        i.flags |= flag::IDENTIFIED;
    })]);
    strong(&mut area);
    let mut game = game();
    let tables = &area.st.loot.as_ref().unwrap().data.tables;
    let required = i32::from(tables.item(item(&area, ids[0]).class_id).unwrap().level_req());
    assert!(required > 1);
    let start = area.st.rules.experience.line_level(0, required - 2);
    let threshold = area.st.rules.experience.line_level(0, required - 1);
    area.st.units[0].set(stat::LEVEL, required - 1);
    area.st.units[0].set(stat::EXPERIENCE, start as i32);
    area.st.combat.exp_loss.insert(0, 400);
    area.player_death(0);
    area.sync_players_out(&mut game);
    let corpse = area.st.combat.corpses[0].guid;
    assert!(area.resurrect(&mut game, 0, 1));
    // The owner earns more experience before returning to the body.
    game.clients[0].unit.as_mut().unwrap().experience = threshold - 300;
    let loot = area.st.loot.as_mut().unwrap();
    loot.end_frame();
    let hat = loot.corpses[0].inventory.items[0].guid;
    for cell in 0..40 {
        carry(loot, b"hp1 ", stored(cell % 10, cell / 10, None));
    }
    assert!(inventory(&area).at_body_loc(1).is_none());

    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert_eq!(area.st.units[0].stat(stat::LEVEL), required);
    assert_eq!(game.clients[0].unit.unwrap().experience, threshold);
    assert_eq!((item(&area, hat).mode, item(&area, hat).body_loc), (imode::EQUIPMENT, 1));
    assert!(inventory(&area).updates.contains(&(hat, UPDATE_EQUIPPED)));
    assert!(area.st.combat.corpses.is_empty());
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::BadTarget));
    let gains: Vec<_> = area.st.events.iter().filter_map(|e| match e { Event::Experience { unit: 0, gain, .. } => Some(*gain), _ => None }).collect();
    assert_eq!(gains, [300]);
}

/// The right ring moves to the only free finger. The left ring stays on the body until a
/// potion moves out of the full grid. Only the first pickup returns experience.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn occupied_rings_retain_the_remaining_corpse_item_until_retry() {
    fn ring(item: &mut Item, loc: u8) {
        equipped(loc)(item);
        item.flags |= flag::IDENTIFIED;
    }

    let (mut area, _) = loot_area(&[(b"rin ", |i| ring(i, 6)), (b"rin ", |i| ring(i, 7))]);
    strong(&mut area);
    let mut game = game();
    let start = area.st.rules.experience.line_level(0, 29);
    area.st.units[0].set(stat::EXPERIENCE, start as i32);
    area.st.combat.exp_loss.insert(0, 400);
    area.player_death(0);
    area.sync_players_out(&mut game);
    let corpse = area.st.combat.corpses[0].guid;
    let unassign = crate::egress::writers::corpse_assign(false, ARCHER_GUID, corpse);
    assert!(area.resurrect(&mut game, 0, 1));
    let loot = area.st.loot.as_mut().unwrap();
    loot.end_frame();
    let body = &loot.corpses[0].inventory;
    let [right, left] = [6, 7].map(|loc| body.items[body.at_body_loc(loc).unwrap()].guid);
    let worn = carry(loot, b"rin ", |i| ring(i, 6));
    let potion = carry(loot, b"hp1 ", stored(0, 0, None));
    for cell in 1..40 {
        carry(loot, b"hp1 ", stored(cell % 10, cell / 10, None));
    }

    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert_eq!(inventory(&area).sound, Some(0x17));
    assert_eq!((item(&area, worn).mode, item(&area, worn).body_loc), (imode::EQUIPMENT, 6));
    assert_eq!((item(&area, right).mode, item(&area, right).body_loc), (imode::EQUIPMENT, 7));
    assert!(inventory(&area).updates.contains(&(right, UPDATE_EQUIPPED)));
    assert!(inventory(&area).items.iter().all(|i| i.guid != left));
    assert_eq!(area.st.combat.corpses[0].experience, 0);
    assert_eq!(game.clients[0].unit.unwrap().experience, start + 300);
    assert_eq!(game.clients[0].corpses, [corpse]);
    assert!(!queued(&game).contains(&unassign));
    let loot = area.st.loot.as_mut().unwrap();
    assert!(loot.deleted.is_empty(), "a partial pickup keeps the body in its room");
    let remaining = &loot.corpses[0].inventory.items;
    assert_eq!(remaining.len(), 1);
    assert_eq!((remaining[0].guid, remaining[0].mode, remaining[0].body_loc), (left, imode::EQUIPMENT, 7));
    loot.end_frame();

    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x63, &[potion])), Some(Status::Ok));
    assert_eq!(item(&area, potion).mode, imode::BELT);
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert_eq!((item(&area, left).mode, item(&area, left).pos), (imode::CONTAINER, (0, 0)));
    assert_eq!(inventory(&area).updates, [(left, UPDATE_PUT_IN_CONTAINER)]);
    assert_eq!(inventory(&area).sound, Some(SOUND_CORPSE_TAKEN));
    assert_eq!(game.clients[0].unit.unwrap().experience, start + 300);
    assert!(game.clients[0].corpses.is_empty());
    assert!(area.st.combat.corpses.is_empty());
    assert!(area.st.loot.as_ref().unwrap().corpses.is_empty());
    assert_eq!(count(&queued(&game), &unassign), 1);
}

/// The body shares the client for staff updates. Only recovery reads the
/// picker's progress with Cain and puts the clone in a live quest inventory.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fresh_body_cube_uses_its_own_record_until_recovery() {
    use crate::monster::live::quest_hooks::flush_quest_item_events;
    use crate::quest::{QuestItem, Quests, a2q2, int, qs, quest_state, real};

    let (mut area, ids) = loot_area(&[(b"box ", |i| on_cursor(None)(i)), (b"tr1 ", |i| stored(0, 0, None)(i))]);
    let mut game = game();
    let mut q = Quests::new(0, false, 0);
    let owner = q.add_player(0, ARCHER_GUID, 0, 0xFFFF, [0; 48]);
    q.room_levels.insert(1, 40);
    q.players[owner].room = Some(1);
    q.players[owner].level = Some(40);
    q.qset(owner, real::ABLE_ACT2, qs::COMPLETED);
    q.qset(owner, real::STAFF, qs::STEP3);
    let record = *q.rec(owner);
    game.clients[0].quest_record = record.to_vec();
    let cube = QuestItem { guid: ids[0], code: a2q2::CUBE, quest: int::STAFF + 1 };
    let scroll = QuestItem { guid: ids[1], code: a2q2::SCROLL, quest: int::STAFF + 1 };
    q.players[owner].items = vec![cube, scroll];
    assert!(q.quest(int::STAFF).active);
    area.set_quests(q);

    let loot = area.st.loot.as_mut().unwrap();
    let body = loot.create_corpse_items(&mut area.st.map, 0, ARCHER_GUID, 0, 0x55, (100, 100), Some(1), 0);
    let clone = body.in_body[0].1;
    assert_eq!(loot.corpses[0].inventory.items[0].guid, clone);
    flush_quest_item_events(&mut area.st, &mut game);
    let q = area.quests().unwrap();
    assert_eq!(q.quest(int::STAFF).prev, 6);
    assert_eq!(q.players.len(), 1);
    assert_eq!(q.players[owner].items, [scroll]);
    assert_eq!(*q.rec(owner), record);
    assert_eq!(game.clients[0].quest_record, record);
    assert_eq!(area.st.combat.direct, [(0, quest_state(int::STAFF, 0, 0, 0))]);

    let (_, picker) = area.picker(&game, 0).unwrap();
    assert!(area.st.loot.as_mut().unwrap().equip_corpse_items(0, &picker, &picker.wearer(), 0x55));
    flush_quest_item_events(&mut area.st, &mut game);
    let q = area.quests().unwrap();
    assert_eq!(q.quest(int::STAFF).prev, 2);
    assert_eq!(q.players[owner].items, [scroll, QuestItem { guid: clone, ..cube }]);
    assert_eq!(area.st.combat.direct.last(), Some(&(0, quest_state(int::STAFF, 0, 2, 0))));
}

/// The Malus updates the shared quest and broadcasts once to the live player.
/// Its one-shot bit and self-only sound belong to the body.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fresh_body_malus_broadcasts_without_marking_the_owner() {
    use crate::quest::{Quests, int, qs, quest_state, real};

    let (mut area, _) = loot_area(&[(b"hdm ", |i| on_cursor(None)(i)), (b"msf ", |i| equipped(4)(i))]);
    let mut game = game();
    let mut q = Quests::new(0, false, 0);
    let owner = q.add_player(0, ARCHER_GUID, 0, 0xFFFF, [0; 48]);
    q.players[owner].room = Some(1);
    q.players[owner].level = Some(2);
    q.qset(owner, real::STAFF, qs::STEP3);
    let record = *q.rec(owner);
    game.clients[0].quest_record = record.to_vec();
    area.set_quests(q);

    let loot = area.st.loot.as_mut().unwrap();
    loot.create_corpse_items(&mut area.st.map, 0, ARCHER_GUID, 0, 0x55, (100, 100), Some(1), 0);
    crate::monster::live::quest_hooks::flush_quest_item_events(&mut area.st, &mut game);
    let q = area.quests().unwrap();
    assert_eq!(q.quest(int::TOOLS).prev, 2);
    assert_eq!(q.quest(int::STAFF).prev, 6, "equipped clone also uses the body");
    assert_eq!(area.st.combat.direct, [(0, quest_state(int::TOOLS, 0, 2, 0))]);
    assert!(q.requests.is_empty());
    assert_eq!(q.players.len(), 1);
    assert!(q.players[owner].items.is_empty());
    assert!(!q.qget(owner, real::TOOLS, qs::STEP6));
    assert_eq!(game.clients[0].quest_record, record);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn malus_pickups_notify_before_body_assignment_and_recovery_sound_wins() {
    use super::amazon_summons::take_packets;
    use crate::quest::{Quests, Request, int, qs, quest_state, real};

    let (mut area, mut game) = area_with_two_observers(0);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let original = carry(&mut loot, b"hdm ", on_cursor(None));
    // Restore the axe first so the Malus goes to the grid. Auto-equipping a
    // loose corpse item skips the quest pickup callback.
    let axe = carry(&mut loot, b"hax ", equipped(4));
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area.sync_players_in(&game);
    let mut q = Quests::new(0, false, 0);
    for (client, guid) in [(0, ARCHER_GUID), (1, OBSERVER_GUID)] {
        let player = q.add_player(client, guid, 0, 0xFFFF, [0; 48]);
        q.players[player].room = Some(1);
        q.players[player].level = Some(2);
    }
    area.set_quests(q);
    area.player_death(0);
    area.sync_players_out(&mut game);
    let body = area.st.combat.corpses[0].guid;
    let corpse = &area.st.loot.as_ref().unwrap().corpses[0].inventory;
    let clone = corpse.items.iter().find(|i| i.mode == imode::CONTAINER).unwrap().guid;
    let axe_clone = corpse.items[corpse.at_body_loc(4).unwrap()].guid;
    assert_ne!(original, clone);
    assert_ne!(axe, axe_clone);
    let check = |game: &mut Game, assign| {
        for client in [0, 1] {
            let packets: Vec<_> = take_packets(game, client).into_iter().filter(|p| matches!(p[0], 0x5D | 0x8E)).collect();
            assert_eq!(packets, [
                quest_state(int::TOOLS, 0, 2, 0),
                crate::egress::writers::corpse_assign(assign, ARCHER_GUID, body),
            ]);
        }
    };
    area.game_loop(&mut game).unwrap();
    check(&mut game, true);
    assert!(!area.quests().unwrap().qget(0, real::TOOLS, qs::STEP6));

    assert!(area.resurrect(&mut game, 0, 1));
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, body, false), Some(Status::Ok));
    assert_eq!((item(&area, axe_clone).mode, item(&area, axe_clone).body_loc), (imode::EQUIPMENT, 4));
    assert_eq!(item(&area, clone).mode, imode::CONTAINER);
    check(&mut game, false);
    assert_eq!(inventory(&area).sound, Some(SOUND_CORPSE_TAKEN));
    let q = area.quests().unwrap();
    assert!(q.qget(0, real::TOOLS, qs::STEP6));
    assert!(!q.qget(1, real::TOOLS, qs::STEP6));
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Sound { client: 0, .. })));
}

/// Recovery notifies the picker first for the re-equipped staff, then for the cube
/// placed in the grid. The ordinary armor does not generate a quest pickup.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn corpse_recovery_notifies_the_picker_for_equipped_and_stored_quest_clones() {
    let (mut area, originals) = loot_area(&[
        (b"msf ", |i| {
            equipped(4)(i);
            i.flags |= flag::IDENTIFIED;
        }),
        (b"box ", |i| on_cursor(None)(i)),
        (b"qui ", |i| equipped(3)(i)),
    ]);
    strong(&mut area);
    let (_, mut picker) = area.picker(&game(), 0).unwrap();
    picker.guid = ARCHER_GUID + 1;
    let loot = area.st.loot.as_mut().unwrap();
    let body = loot.create_corpse_items(&mut area.st.map, 0, ARCHER_GUID, 0, 0x55, (100, 100), Some(1), 0);
    let [staff, cube] = [originals[0], originals[1]].map(|original| {
        body.in_body.iter().find(|&&(id, _, _)| id == original).unwrap().1
    });
    // Separate creation callbacks from recovery by a permitted looter.
    loot.quest_item_events.clear();
    assert!(loot.equip_corpse_items(1, &picker, &picker.wearer(), 0x55));
    let events = &loot.quest_item_events;
    assert_eq!(events.len(), 2);
    for (event, guid, mode, code) in [
        (&events[0], staff, imode::EQUIPMENT, *b"msf "),
        (&events[1], cube, imode::CONTAINER, *b"box "),
    ] {
        assert_eq!((event.client, event.picked_up, event.guid), (Some(1), true, guid));
        assert!(event.body.is_none());
        assert_eq!((event.mode, event.code, event.room), (mode, u32::from_le_bytes(code), None));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn picker_keeps_the_client_record_without_a_live_quest_player() {
    let mut area = area_with_zombie();
    let mut game = game();
    game.clients[0].quest_record = vec![0x1234; 48];
    assert_eq!(area.picker(&game, 0).unwrap().1.quest_record, game.clients[0].quest_record);
    area.set_quests(crate::quest::Quests::new(1, true, 0));
    assert_eq!(area.picker(&game, 0).unwrap().1.quest_record, game.clients[0].quest_record);
}

/// One party member hands in a blade. The other receives credit without ever having
/// picked one up. A third player brings a different blade and drops it after dialogue.
fn gidbinn_pickup(to_cursor: bool, hire: bool, ring: bool) {
    use crate::item::pickup::UNIT_ITEM;
    use crate::quest::{QuestItem, Quests, Request, Target, code, int, qs, real, unit};
    use d2_gs::d2gs_messages::{ClientMessage, c2s};

    let mut game = game();
    game.clients[0].party_id = 1;
    game.clients.push(observer_client(1).client);
    let mut donor = observer_client(0xFFFF).client;
    donor.guid = 3;
    donor.client_no = 3;
    donor.unit.as_mut().unwrap().position = (98, 97);
    game.clients.push(donor);
    for client in &mut game.clients {
        client.room = Some(1);
    }
    let players = [archer_spec(), observer_spec(), PlayerSpec { client: 2, ..observer_spec() }];
    let mut area = Area::new(monster_rules(1, [8; 3]), &game, &players, &[]);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    // Occupy both arms so inventory pickup uses the grid.
    carry(&mut loot, b"ssd ", equipped(4));
    carry(&mut loot, b"buc ", equipped(5));
    let blade = code(b"g33 ");
    let [original, dropped] = [1, 2].map(|client| {
        let guid = carry(&mut loot, b"g33 ", stored(0, 0, None));
        let item = loot.inventory(0).items.pop().unwrap();
        loot.inventory(client).items.push(item);
        QuestItem { guid, code: blade, quest: int::BLADE + 1 }
    });
    assert_ne!(original.guid, dropped.guid);
    area.st.loot = Some(loot);

    // The player who hands in the blade started the game. Quest slots differ from client slots.
    let mut q = Quests::new(1, true, 0);
    let [giver, picker, donor] = [1, 0, 2].map(|client| {
        let c = &mut game.clients[client];
        let p = q.add_player(client, c.guid, c.class, c.party_id, [0; 48]);
        q.qset(p, real::ABLE_ACT3, qs::COMPLETED);
        c.quest_record = q.players[p].record.to_vec();
        q.players[p].room = c.room;
        q.players[p].level = Some(75);
        if client != 0 {
            q.players[p].items.push(if client == 1 { original } else { dropped });
        }
        q.on_player_join(p, 0, &mut area.st);
        p
    });
    area.set_quests(q);
    let ormus = Target { class: 0xff, guid: 70, unit_type: unit::MONSTER, room: Some(1), ..Target::default() };
    let asheara = Target { class: 0xfc, guid: 71, ..ormus };
    area.with_quests_queued(&mut game, |q, seeds| {
        let mut talk = |player, npc, message| {
            assert!(q.begin_npc_interaction(player, npc, 0, seeds));
            q.on_npc_gossip(player, Some(npc), message, seeds);
            q.end_npc_interaction(player, npc, seeds);
        };
        talk(giver, ormus, 0x24b);
        if hire {
            talk(picker, asheara, 0x24d);
        }
        if ring {
            talk(picker, ormus, 0x251);
        }
        assert!(q.requests.contains(&Request::RemoveItem { client: 1, code: blade }));
        q.requests.clear();
    }).unwrap();
    area.remove_quest_item(&mut game, 1, blade);

    let guid = dropped.guid;
    for packet in [
        ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: guid }).encode(),
        ClientMessage::DropItem(c2s::DropItem { item_id: guid }).encode(),
    ] {
        assert_eq!(area.move_item(&mut game, 2, &packet), Some(Status::Ok));
    }
    let q = area.quests().unwrap();
    assert!(!q.has_item(donor, blade));
    assert!(!q.has_item(giver, blade));
    assert!(q.qget(picker, real::BLADE, qs::STEP6));
    assert_eq!(q.qget(picker, real::BLADE, qs::STEP7), hire);
    assert_eq!(q.qget(picker, real::BLADE, qs::STEP8), ring);
    assert_eq!(q.qget(picker, real::BLADE, qs::COMPLETED), hire && ring);
    assert_eq!(game.clients[0].quest_record[usize::from(real::BLADE)], 0);
    let before = q.players[picker].record;
    if !hire && !ring {
        assert_eq!(before[usize::from(real::BLADE)], 1 << qs::STEP6);
        assert_eq!(area.picker(&game, 0).unwrap().1.quest_record, before);
    }
    let loot = area.st.loot.as_mut().unwrap();
    loot.end_frame();
    let ground = &loot.items[loot.find(guid).unwrap()];
    let spot = (ground.room, ground.item.pos);
    assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, to_cursor), Some(Status::Ok));

    let loot = area.st.loot.as_ref().unwrap();
    let inv = inventory(&area);
    let q = area.quests().unwrap();
    assert!(loot.quest_item_events.is_empty());
    if hire || ring {
        let index = loot.find(guid).unwrap_or_else(|| panic!("accepted blade with hire={hire}, ring={ring}, to_cursor={to_cursor}"));
        let ground = &loot.items[index];
        assert_eq!((ground.room, ground.item.pos), spot);
        assert_eq!((ground.item.code, ground.item.mode, ground.item.page), (blade, imode::GROUND, PAGE_NONE));
        assert!(ground.refresh);
        assert_eq!(loot.deleted, [(spot.0, UNIT_ITEM, guid)]);
        assert_eq!(inv.sound, Some(0x13));
        assert!(!inv.items.iter().any(|i| i.code == blade));
        assert!(inv.updates.is_empty());
        assert!(!q.has_item(picker, blade));
        assert_eq!(q.players[picker].record, before);
        assert_eq!(q.quest(int::BLADE).state, 5);
        assert!(q.requests.is_empty());
    } else {
        assert!(loot.find(guid).is_none());
        let item = item(&area, guid);
        let (mode, page, update) = if to_cursor {
            (imode::CURSOR, PAGE_NONE, Update::Ex(action::PICKED_FROM_GROUND))
        } else {
            (imode::CONTAINER, PAGE_INVENTORY, UPDATE_PUT_IN_CONTAINER)
        };
        assert_eq!((item.code, item.mode, item.page), (blade, mode, page));
        assert_eq!(inv.updates, [(guid, update)]);
        assert_eq!(inv.sound, Some(if to_cursor { 1 } else { 0x41 }));
        assert_eq!(q.players[picker].items, [dropped]);
        assert_eq!(q.quest(int::BLADE).state, 4);
        assert!(q.qget(picker, real::BLADE, qs::STEP9));
        assert!(!q.qget(picker, real::BLADE, qs::STEP5));
        assert!(q.requests.is_empty());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn first_quest_pickup_plays_only_the_last_sound_for_its_destination() {
    use crate::item::pickup::UNIT_ITEM;
    use crate::quest::{Quests, Request, qs, real};
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    for (to_cursor, sound) in [(false, 0x41), (true, 1)] {
        let (mut area, _) = loot_area(&[(b"ssd ", |i| equipped(4)(i)), (b"buc ", |i| equipped(5)(i))]);
        let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
        let mut q = Quests::new(1, true, 0);
        let player = q.add_player(0, ARCHER_GUID, 0, 0xFFFF, [0; 48]);
        q.qset(player, real::ABLE_ACT3, qs::COMPLETED);
        q.players[player].room = Some(1);
        q.players[player].level = Some(78);
        q.on_player_join(player, 0, &mut area.st);
        q.requests.clear();
        q.sound(player, 0x23);
        area.set_quests(q);
        let loot = area.st.loot.as_mut().unwrap();
        let guid = loot.place(&mut area.st.map, *b"g33 ", (100, 101), 1, true, None).unwrap();
        assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, to_cursor), Some(Status::Ok));
        let q = area.quests().unwrap();
        assert!(q.qget(player, real::BLADE, qs::STEP9));
        assert_eq!(q.requests, [Request::Sound { client: 0, sound: 0x23, only_self: true }]);
        let parts = area.st.loot.as_mut().unwrap().player_update(0, ARCHER_GUID);
        assert_eq!(parts.sound, [ServerMessage::PlaySound(s2c::PlaySound { unit_type: 0, unit_id: ARCHER_GUID, sound }).encode()]);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gidbinn_party_credit_allows_inventory_and_cursor_pickup_before_rewards() {
    for to_cursor in [false, true] {
        gidbinn_pickup(to_cursor, false, false);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gidbinn_dialogue_rewards_block_inventory_and_cursor_pickup() {
    for (hire, ring) in [(true, false), (false, true), (true, true)] {
        for to_cursor in [false, true] {
            gidbinn_pickup(to_cursor, hire, ring);
        }
    }
}

/// With 16 corpses already present, death drops equipped items with despawn timers instead of
/// creating another corpse.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_seventeenth_death_drops_the_carried_items() {
    let (mut area, _) = loot_area(&[]);
    strong(&mut area);
    let mut game = game();
    for _ in 0..16 {
        area.player_death(0);
        assert!(area.resurrect(&mut game, 0, 1));
    }
    assert_eq!(area.st.combat.corpses.len(), 16);
    let loot = area.st.loot.as_mut().unwrap();
    let sword = carry(loot, b"ssd ", equipped(4));
    let armor = carry(loot, b"qui ", equipped(3));
    install_arms(&mut area);
    area.st.frame = 77;
    let ground_before = area.st.loot.as_ref().unwrap().items.len();
    area.player_death(0);
    assert_eq!(area.st.combat.corpses.len(), 16);
    assert!(area.st.combat.death.drop_all.is_empty());
    let loot = area.st.loot.as_ref().unwrap();
    let dropped: Vec<&Item> = loot.items[ground_before..].iter().map(|g| &g.item).collect();
    assert_eq!(dropped.len(), 2, "{:?}", loot.items.iter().map(|g| g.item.guid).collect::<Vec<_>>());
    for clone in dropped {
        assert!(![sword, armor].contains(&clone.guid));
        assert_eq!(clone.mode, imode::GROUND);
        assert_ne!(clone.action_stamp, 0);
        assert_eq!(clone.action_stamp, despawn_frame(&loot.data.tables, clone, 77));
    }
    assert!(inventory(&area).items.iter().all(|i| i.mode != imode::EQUIPMENT));

    // The body still processes its updates even though nobody receives them.
    let loot = area.st.loot.as_mut().unwrap();
    let axe = carry(loot, b"hax ", equipped(4));
    loot.end_frame();
    let out = loot.create_corpse_items(&mut crate::path::CollisionMap::default(), 0, ARCHER_GUID, 0, 0x55, (100, 100), None, 0);
    assert_eq!(out.in_body.iter().map(|&(o, _, loc)| (o, loc)).collect::<Vec<_>>(), vec![(axe, 4)]);
    let clone = out.in_body[0].1;
    let body = &loot.corpses.last().unwrap().inventory;
    assert!(body.refresh && body.updates.contains(&(clone, UPDATE_EQUIPPED)));
    loot.end_corpse_frame();
    let body = &loot.corpses.last().unwrap().inventory;
    assert!(!body.refresh && body.updates.is_empty());
    assert_eq!(body.items[body.at_body_loc(4).unwrap()].guid, clone);
}

/// A drop exactly on a sweep boundary expires on its deadline. A drop one frame
/// later survives to the following sweep. The quest clone has no deadline.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dropped_death_clones_expire_on_sweeps_and_release_their_cells() {
    use crate::item::drop_spot::{ITEM_COLLISION, open_area};
    use crate::item::pickup::UNIT_ITEM;

    let mut game = crate::egress::frame::Game::default();
    let mut area = Area::new(monster_rules(1, [8, 8, 8]), &game, &[], &[]);
    area.st.map = open_area(1, (0, 0), 200);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    carry(&mut loot, b"msf ", on_cursor(None));
    carry(&mut loot, b"qui ", equipped(3));
    carry(&mut loot, b"ssd ", equipped(4));
    let first = loot.drop_all_items(&mut area.st.map, 0, ARCHER_GUID, (100, 100), Some(1), 1500);
    let (_, quest, qx, qy) = first.dropped[0];
    let (_, armor, _, _) = first.dropped[1];
    let (_, sword, x, y) = first.dropped[2];
    carry(&mut loot, b"hax ", equipped(4));
    let second = loot.drop_all_items(&mut area.st.map, 0, ARCHER_GUID, (110, 100), Some(1), 1501);
    let (_, axe, ax, ay) = second.dropped[0];
    let stamp = |guid| loot.items[loot.find(guid).unwrap()].item.action_stamp;
    assert_eq!((stamp(quest), stamp(sword), stamp(axe)), (0, 16_500, 16_501));
    area.st.loot = Some(loot);

    let blocked = |area: &Area, x, y| area.st.map.cell_mask_or_blocked(Some(1), x, y, ITEM_COLLISION) != 0;
    game.frame = 16_498;
    area.game_loop(&mut game).unwrap();
    assert!(blocked(&area, x, y));
    area.game_loop(&mut game).unwrap();
    let loot = area.st.loot.as_ref().unwrap();
    assert!(loot.find(sword).is_none());
    assert!(!blocked(&area, x, y));
    assert_eq!(loot.deleted, [(Some(1), UNIT_ITEM, sword), (Some(1), UNIT_ITEM, armor)]);
    area.game_loop(&mut game).unwrap();
    let loot = area.st.loot.as_ref().unwrap();
    assert!(loot.deleted.is_empty());
    assert!(loot.find(axe).is_some() && blocked(&area, ax, ay));

    game.frame = 17_999;
    area.game_loop(&mut game).unwrap();
    let loot = area.st.loot.as_ref().unwrap();
    assert!(loot.find(axe).is_none());
    assert!(!blocked(&area, ax, ay));
    assert_eq!(loot.deleted, [(Some(1), UNIT_ITEM, axe)]);
    assert!(loot.find(quest).is_some() && blocked(&area, qx, qy));
}

/// A drop between death and a walk takes its own room's place in each viewer's update pass.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_treasure_follows_each_viewers_room_order_then_newest_link_first() {
    use crate::path::{CollisionMap, RoomGrid};

    for (border, drop_room) in [(102, 1), (108, 0)] {
        let mut game = Game { clients: vec![placed_archer(), observer_client(0xFFFF).client], ..Default::default() };
        for (client, room) in game.clients.iter_mut().zip(0..=1) {
            client.connection_state = STATE_IN_GAME;
            client.room = Some(room);
            client.adjacent_rooms = vec![room, 1 - room];
        }
        game.clients[1].unit.as_mut().unwrap().position = (96, 110);
        let mut map = CollisionMap::default();
        map.add_room(RoomGrid::new(80, 80, 40, border - 80, false));
        map.add_room(RoomGrid::new(80, border, 40, 120 - border, false));
        map.adjacent = vec![vec![0, 1], vec![1, 0]];
        let victim = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
        let walker = SpawnSpec { guid: ZOMBIE_GUID + 1, x: 96, y: 96, ..victim };
        let mut area = Area::with_map(
            monster_rules(1, [8, 8, 8]), Vec::new(), &game, &[archer_spec(), observer_spec()], &[victim, walker], Default::default(), map,
        );
        area.st.init_mark = area.st.units.len();
        area.reveal_rooms(&mut game);
        area.clear_update_data();
        for client in &mut game.clients {
            client.queue = Default::default();
        }
        let data = loot_data();
        area.st.rules.class.treasure[0][0] = data.tcs.find("weap3").unwrap() as i16;
        area.st.loot = Some(Loot::new(data, LOOT_SEED));
        area.with_ctx(|ctx| {
            ctx.on_death_dispatch(2);
            ctx.um(3).target = None;
            ctx.set_anim_mode(3, mode::WALK);
        });
        let drop = &area.st.loot.as_ref().unwrap().items[0];
        assert_eq!((drop.room, drop.item.pos), (Some(drop_room), (104, 103)));
        let guid = drop.item.guid;

        area.reveal_rooms(&mut game);
        area.link_dirty_units(&mut game);
        for index in 0..2 {
            area.send_unit_updates(&mut game, index, (0, 0), &mut |_, _, _, _| Vec::new());
            let packets = split_packets(&game.clients[index].queue.chain().concat());
            let order: Vec<_> = packets.iter().map(|p| p[0]).filter(|op| matches!(*op, 0x67 | 0x69 | 0x9C)).collect();
            let expected = match (drop_room, index) {
                (0, _) => [0x67, 0x9C, 0x69],
                (_, 0) => [0x67, 0x69, 0x9C],
                _ => [0x9C, 0x67, 0x69],
            };
            assert_eq!(order, expected, "border {border}, viewer {index}");
            let items = item_packets(&packets);
            assert_eq!((items[0].item, items[0].action), (guid, ItemAction::AddToGround));
        }
        let loot = area.st.loot.as_mut().unwrap();
        assert!(loot.init_packets(0, &[drop_room]).is_empty());
        assert_eq!(loot.init_packets(2, &[drop_room])[0][1], action::ADD_TO_GROUND);
        loot.clear_update_data();
        assert_eq!(loot.init_packets_with(3, &[drop_room], |_, _, _| true)[0][1], action::ON_GROUND);
    }
}

/// A held room reveals its old pile before the sweep. The deletion precedes the
/// next room updates, while an unloaded pile survives its own deadline.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dropped_gold_expires_after_reveal_but_inactive_gold_returns_with_a_new_deadline() {
    use super::amazon_summons::take_packets;
    use crate::item::{drop_spot::{ITEM_COLLISION, open_area}, pickup::UNIT_ITEM};
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let (mut area, mut game) = area_with_two_observers(1499);
    area.st.map = open_area(1, (80, 80), 40);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let idle_map = || open_area(4, (200, 200), 40);
    loot.current_frame = game.frame;
    assert_eq!(loot.spawn_gold_piles(&mut idle_map(), (210, 210), 4, true, 100), [100]);
    assert_eq!(loot.items[0].item.action_stamp, 16_499);
    let idle = loot.items[0].item.guid;
    area.st.loot = Some(loot);
    area.game_loop_with(&mut game, &mut |area, game| {
        assert_eq!(area.save_inactive_items(4, game.frame), 1);
        for amount in [10_000, 10_001] {
            assert_eq!(area.with_ctx(|ctx| ctx.spawn_gold_piles(0, amount)), [amount]);
        }
        Ok(())
    }, &mut |_, _, _| Ok(())).unwrap();
    let loot = area.st.loot.as_ref().unwrap();
    let [small, large] = [&loot.items[0].item, &loot.items[1].item];
    assert_eq!((small.action_stamp, large.action_stamp), (16_500, 46_500));
    let (guid, (x, y), survivor) = (small.guid, small.pos, large.guid);
    assert_eq!(area.st.map.cell_mask_or_blocked(Some(1), x, y, ITEM_COLLISION), ITEM_COLLISION);
    assert!(item_packets(&take_packets(&mut game, 2)).is_empty());

    game.frame = 16_499;
    game.clients[2].adjacent_rooms.push(1);
    area.game_loop(&mut game).unwrap();
    let sent = take_packets(&mut game, 2);
    let removal = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_ITEM, unit_id: guid }).encode();
    assert!(!sent.contains(&removal));
    let reveal: Vec<_> = sent.into_iter().filter(|p| p[0] == 0x9C && p[1] == action::ON_GROUND).collect();
    assert!(item_packets(&reveal).iter().any(|w| w.item == guid));
    assert_eq!(area.st.map.cell_mask_or_blocked(Some(1), x, y, ITEM_COLLISION), 0);
    let loot = area.st.loot.as_mut().unwrap();
    assert!(loot.find(guid).is_none() && loot.find(survivor).is_some());
    assert_eq!(loot.deleted, [(Some(1), UNIT_ITEM, guid)]);
    assert_eq!(loot.inactive_items[&4][0].despawn_frame, game.frame);
    let restored = loot.restore_inactive_items(&mut idle_map(), 4, game.frame);
    assert_eq!(restored.len(), 1);
    assert_ne!(restored[0], idle);
    assert_eq!(loot.items[loot.find(restored[0]).unwrap()].item.action_stamp, 31_500);

    let marker = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 2, unit_id: 31 }).encode();
    crate::egress::frame::link_object(&mut game, 1, vec![marker.clone()]);
    area.game_loop(&mut game).unwrap();
    let sent = take_packets(&mut game, 2);
    let order: Vec<_> = sent.iter().filter(|p| **p == removal || **p == marker).collect();
    assert_eq!(order, [&removal, &marker]);
    area.game_loop(&mut game).unwrap();
    assert!(!take_packets(&mut game, 2).contains(&removal));
}

/// Fresh monster treasure is placed directly, without the timer of a cursor drop.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_treasure_starts_without_a_ground_deadline() {
    let mut area = area_with_zombie();
    let data = loot_data();
    area.st.rules.class.treasure[0][0] = data.tcs.find("weap3").unwrap() as i16;
    area.st.loot = Some(Loot::new(data, LOOT_SEED));
    area.with_ctx(|ctx| ctx.on_death_dispatch(1));
    let loot = area.st.loot.as_ref().unwrap();
    assert_eq!(loot.items.len(), 1);
    let drop = &loot.items[0].item;
    assert_eq!((drop.mode, drop.action_stamp), (imode::GROUND, 0));
    let guid = drop.guid;
    area.free_unused_items(46_500);
    let loot = area.st.loot.as_ref().unwrap();
    assert!(loot.find(guid).is_some());
    assert!(loot.deleted.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn restored_items_join_room_updates_between_existing_and_later_links() {
    use crate::egress::frame;
    use crate::item::drop_spot::open_area;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let (mut area, mut game) = area_with_two_observers(200);
    area.st.map = open_area(1, (80, 80), 40);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    for x in [104, 105] {
        loot.place(&mut area.st.map, *b"gld ", (x, 100), 1, true, Some(10)).unwrap();
    }
    area.st.loot = Some(loot);
    assert_eq!(area.save_inactive_items(1, 100), 2);
    area.st.map = open_area(1, (80, 80), 40);
    let object = |unit_id| ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 2, unit_id }).encode();
    frame::link_object(&mut game, 1, vec![object(31)]);
    area.restore_room_items(1, &game);
    frame::link_object(&mut game, 1, vec![object(32)]);
    let expected: Vec<_> = area.st.loot.as_ref().unwrap().items.iter().rev().map(|g| g.item.guid).collect();
    // The second viewer enters now and receives each item only once.
    area.reveal_room_items(&mut game, 1, 1);
    area.reveal_rooms(&mut game);
    area.link_dirty_units(&mut game);
    let mark = frame::link_mark(&game);
    for index in 0..2 {
        area.send_unit_updates(&mut game, index, mark, &mut |_, _, _, _| Vec::new());
        let packets = split_packets(&game.clients[index].queue.chain().concat());
        let items = item_packets(&packets);
        assert_eq!(items.iter().map(|item| item.item).collect::<Vec<_>>(), expected);
        assert!(items.iter().all(|item| item.action == ItemAction::AddToGround));
        let order: Vec<_> = packets.iter().filter(|p| matches!(p[0], 0x0A | 0x9C)).map(|p| p[0]).collect();
        assert_eq!(order, if index == 0 { [0x0A, 0x9C, 0x9C, 0x0A] } else { [0x9C, 0x9C, 0x0A, 0x0A] });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn restored_items_keep_their_place_among_monsters_after_another_room_links() {
    use crate::{egress::frame, item::drop_spot::open_area, unit_guids::next_room_link};
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let (mut area, mut game) = area_with_two_observers(200);
    area.st.map = open_area(1, (80, 80), 40);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    loot.place(&mut area.st.map, *b"gld ", (104, 100), 1, true, Some(10)).unwrap();
    assert_eq!(loot.save_inactive_items(1, 100), 1);
    assert!(loot.reserve_inactive_items(1, game.frame));

    // Both monsters and the item follow a link in another room. A later monster
    // is placed before the collision map is available for the restored item.
    let first = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    let last = SpawnSpec { guid: ZOMBIE_GUID + 1, x: 96, y: 96, ..first };
    let earlier = next_room_link();
    let mut items = Vec::new();
    loot.link_inactive_items(1, |guid, stamp| items.push((guid, 1, stamp)));
    let later = next_room_link();
    area.st.init_mark = area.st.units.len();
    area.add_spawns(&game, &[first, last], game.clients.len());
    area.st.loot = Some(loot);
    area.restore_room_items(1, &game);
    let object = |unit_id| ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 2, unit_id }).encode();
    frame::link_object(&mut game, 2, vec![object(31)]);
    frame::link_object(&mut game, 1, vec![object(32)]);
    area.mark_population_units(&[(first.guid, 1, earlier), (last.guid, 1, later)], &items, 0, &[0, 1, 2]);
    area.reveal_rooms(&mut game);
    area.link_dirty_units(&mut game);
    let mark = frame::link_mark(&game);
    area.send_unit_updates(&mut game, 0, mark, &mut |_, _, _, _| Vec::new());
    let packets = queued(&game);
    let order: Vec<_> = packets.iter().map(|p| p[0]).filter(|op| matches!(*op, 0x0A | 0xAC | 0x9C)).collect();
    assert_eq!(order, [0x0A, 0xAC, 0x9C, 0xAC]);
    let assignments: Vec<_> = packets.iter().filter(|p| p[0] == 0xAC)
        .map(|p| monsters::decode(p).unwrap().unwrap().0.unit_id().0)
        .collect();
    assert_eq!(assignments, [last.guid, first.guid]);
    assert_eq!(item_packets(&packets)[0].item, items[0].0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn inactive_item_sweeps_and_room_activation_compare_signed_frames() {
    use crate::item::drop_spot::open_area;

    let mut area = Area::new(monster_rules(1, [8, 8, 8]), &Default::default(), &[], &[]);
    area.st.loot = Some(Loot::new(loot_data(), LOOT_SEED));
    let unload = |area: &mut Area, room: u32, frame: u32| {
        area.st.map = open_area(room as usize, (0, 0), 20);
        area.st.loot.as_mut().unwrap().place(&mut area.st.map, *b"cap ", (10, 10), room, true, None).unwrap();
        assert_eq!(area.save_inactive_items(room, frame), 1);
    };

    // Both paths discard a negative deadline at a positive frame. A still-valid
    // positive deadline outranks a minimum lifetime that crossed the sign bit.
    let last_positive_sweep = i32::MAX as u32 / 1500 * 1500;
    unload(&mut area, 1, last_positive_sweep - 1500);
    unload(&mut area, 2, last_positive_sweep - 1500);
    unload(&mut area, 3, last_positive_sweep - 15_000);
    assert!(area.restore_inactive_items(1, last_positive_sweep).is_empty());
    area.st.map = open_area(3, (0, 0), 20);
    assert_eq!(area.restore_inactive_items(3, last_positive_sweep - 1).len(), 1);
    assert_eq!(area.st.loot.as_ref().unwrap().items[0].item.action_stamp, last_positive_sweep);
    area.free_unused_items(last_positive_sweep);
    let loot = area.st.loot.as_mut().unwrap();
    assert!(loot.items.is_empty() && loot.inactive_items.is_empty());
    loot.end_frame();

    // The negative frame itself must be a multiple of 1500.
    unload(&mut area, 4, (-18_000i32) as u32);
    area.free_unused_items((-3000i32) as u32);
    area.free_unused_items((-2999i32) as u32);
    assert_eq!(area.st.loot.as_ref().unwrap().inactive_items[&4].len(), 1);
    area.free_unused_items((-1500i32) as u32);
    assert!(area.st.loot.as_ref().unwrap().inactive_items.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cursor_drop_preserves_but_does_not_request_a_player_refresh() {
    use super::amazon_summons::take_packets;
    use d2_gs::d2gs_messages::{ClientMessage, c2s};

    let (mut area, mut game) = area_with_two_observers(10);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let first = carry(&mut loot, b"hax ", stored(0, 0, None));
    let second = carry(&mut loot, b"cap ", stored(2, 0, None));
    area.st.loot = Some(loot);
    install_arms(&mut area);

    let take = |item_id| ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id }).encode();
    let drop_item = |item_id| ClientMessage::DropItem(c2s::DropItem { item_id }).encode();
    let flush = |area: &mut Area, game: &mut Game| {
        area.game_loop(game).unwrap();
        [0, 1, 2].map(|client| {
            take_packets(game, client)
                .into_iter()
                .map(|p| p[0])
                .filter(|op| matches!(*op, 0x9C | 0x9D | 0x47 | 0x48))
                .collect::<Vec<_>>()
        })
    };

    // Only the owner sees the container removal. Both viewers see the ground item.
    assert_eq!(area.move_item(&mut game, 0, &take(first)), Some(Status::Ok));
    assert_eq!(flush(&mut area, &mut game), [vec![0x9D, 0x47, 0x48], vec![0x47, 0x48], vec![]]);
    assert_eq!(area.move_item(&mut game, 0, &drop_item(first)), Some(Status::Ok));
    assert_eq!(flush(&mut area, &mut game), [vec![0x9C], vec![0x9C], vec![]]);

    // Taking and dropping in one frame leaves the owner's take and refresh pending.
    assert_eq!(area.move_item(&mut game, 0, &take(second)), Some(Status::Ok));
    assert_eq!(area.move_item(&mut game, 0, &drop_item(second)), Some(Status::Ok));
    assert_eq!(flush(&mut area, &mut game), [vec![0x9C, 0x9D, 0x47, 0x48], vec![0x9C, 0x47, 0x48], vec![]]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ground_pickup_then_drop_clears_the_position_at_the_owners_update() {
    use super::amazon_summons::take_packets;
    use crate::item::{drop_spot::{ITEM_COLLISION, open_area}, pickup::UNIT_ITEM};
    use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};
    use d2_items::items::{ItemAction::{DropToGround, GroundToCursor}, ItemLocation::Ground, ItemMode, decode_item_packet};

    for observer_first in [false, true] {
        let (mut area, mut game) = area_with_two_observers(10);
        game.appended_clients = true;
        // The newest registration receives its room updates first.
        game.clients[usize::from(observer_first)].registration = 1;
        area.st.map = open_area(1, (80, 80), 40);
        let mut loot = Loot::new(loot_data(), LOOT_SEED);
        let guid = loot.place(&mut area.st.map, *b"gcr ", (101, 100), 1, true, None).unwrap();
        area.st.loot = Some(loot);
        install_arms(&mut area);
        let drop = ClientMessage::DropItem(c2s::DropItem { item_id: guid }).encode();
        assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, true), Some(Status::Ok));
        assert_eq!(area.move_item(&mut game, 0, &drop), Some(Status::Ok));
        assert_eq!(area.st.loot.as_ref().unwrap().items[0].item.pos, (102, 103));
        area.game_loop(&mut game).unwrap();

        let removal = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_ITEM, unit_id: guid }).encode();
        let [owner, near, far] = [0, 1, 2].map(|client| {
            let packets = take_packets(&mut game, client);
            let ops: Vec<_> = packets.iter()
                .filter(|p| **p == removal || matches!(p[0], 0x9C | 0x9D | 0x47 | 0x48))
                .map(|p| p[0])
                .collect();
            let items = packets.iter().filter(|p| matches!(p[0], 0x9C | 0x9D)).map(|p| {
                let (msg, _) = decode_item_packet(p).unwrap().unwrap();
                assert_eq!((msg.item_id, msg.item.mode), (guid, Some(ItemMode::OnGround)));
                (msg.action, msg.item.location.unwrap())
            }).collect::<Vec<_>>();
            (ops, items)
        });
        let site = Ground { x: 102, y: 103 };
        let cleared = Ground { x: 0, y: 0 };
        assert_eq!(owner.0, [0x0A, 0x9C, 0x9C, 0x47, 0x48]);
        assert_eq!(owner.1, [(DropToGround, site), (GroundToCursor, cleared)]);
        assert_eq!(near.0, [0x0A, 0x9C, 0x47, 0x48]);
        assert_eq!(near.1, [(DropToGround, if observer_first { site } else { cleared })]);
        assert!(far.0.is_empty() && far.1.is_empty());
        let ground = &area.st.loot.as_ref().unwrap().items[0];
        assert_eq!((ground.room, ground.item.pos), (Some(1), (0, 0)));
        assert_ne!(area.st.map.cell_mask_or_blocked(Some(1), 102, 103, ITEM_COLLISION), 0);
        assert!(inventory(&area).updates.is_empty());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cube_drop_orders_each_ground_item_around_the_inventory_refresh() {
    use super::amazon_summons::take_packets;
    use crate::item::cube::PAGE_CUBE;
    use d2_gs::d2gs_messages::{ClientMessage, c2s};
    use d2_items::items::ItemAction::{DropToGround, PutInContainer, RemoveFromContainer};

    for overflow in [false, true] {
        let (mut area, mut game) = area_with_two_observers(10);
        let mut loot = Loot::new(loot_data(), LOOT_SEED);
        if overflow {
            // Only the cube's former 2x2 space is free. The first gem takes part of it.
            for slot in 0..9 {
                carry(&mut loot, b"cap ", stored(slot % 5 * 2, slot / 5 * 2, None));
            }
        }
        let cube = carry(&mut loot, b"box ", on_cursor(None));
        let in_cube = |x| move |item: &mut Item| {
            stored(x, 0, None)(item);
            item.page = PAGE_CUBE;
            item.previous_page = PAGE_INVENTORY;
        };
        let gem = carry(&mut loot, b"gcr ", in_cube(0));
        let cap = carry(&mut loot, b"cap ", in_cube(1));
        area.st.loot = Some(loot);
        install_arms(&mut area);
        let drop = ClientMessage::DropItem(c2s::DropItem { item_id: cube }).encode();
        assert_eq!(area.move_item(&mut game, 0, &drop), Some(Status::Ok));
        area.game_loop(&mut game).unwrap();

        let [owner, near, far] = [0, 1, 2].map(|client| {
            let packets = take_packets(&mut game, client);
            let ops: Vec<_> = packets.iter().map(|p| p[0]).filter(|op| matches!(*op, 0x9C | 0x9D | 0x47 | 0x48)).collect();
            let items: Vec<_> = item_packets(&packets).into_iter().map(|p| (p.item, p.action)).collect();
            (ops, items)
        });
        assert!(far.0.is_empty() && far.1.is_empty());
        assert_eq!(owner.0, [0x9D, 0x9D, 0x9C, 0x9C, 0x47, 0x48, 0x9C]);
        assert_eq!(&owner.1[..2], &[(gem, RemoveFromContainer), (cap, RemoveFromContainer)]);
        if overflow {
            assert_eq!(&owner.1[2..], &[(cap, DropToGround), (gem, PutInContainer), (cube, DropToGround)]);
            assert_eq!(near, (vec![0x9C, 0x47, 0x48, 0x9C], vec![(cap, DropToGround), (cube, DropToGround)]));
        } else {
            assert_eq!(&owner.1[2..], &[(gem, PutInContainer), (cap, PutInContainer), (cube, DropToGround)]);
            assert_eq!(near, (vec![0x47, 0x48, 0x9C], vec![(cube, DropToGround)]));
        }
    }
}

/// Pickup contributes a removal to this frame. Expiry contributes one to the next
/// client pass, using the rooms held then, even if the viewer never saw the drop.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cursor_drops_sweep_after_pickup_and_reach_only_next_frame_neighbors() {
    use super::amazon_summons::take_packets;
    use crate::item::pickup::UNIT_ITEM;
    use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};

    let (mut area, mut game) = area_with_two_observers(1500);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let mut idle = crate::item::drop_spot::open_area(4, (200, 200), 20);
    let stored = loot.place(&mut idle, *b"cap ", (210, 210), 4, true, None).unwrap();
    area.st.loot = Some(loot);
    assert_eq!(area.save_inactive_items(4, game.frame), 1);
    install_arms(&mut area);
    let [claimed, expired] = [b"hax ", b"qui "].map(|code| {
        let item_id = carry(area.st.loot.as_mut().unwrap(), code, on_cursor(None));
        let packet = ClientMessage::DropItem(c2s::DropItem { item_id }).encode();
        assert_eq!(area.move_item(&mut game, 0, &packet), Some(Status::Ok));
        let loot = area.st.loot.as_ref().unwrap();
        let ground = &loot.items[loot.find(item_id).unwrap()];
        assert_eq!((ground.room, ground.item.action_stamp), (Some(1), 16_500));
        item_id
    });

    area.game_loop(&mut game).unwrap();
    for client in 0..3 {
        let sent = item_packets(&take_packets(&mut game, client));
        for guid in [claimed, expired] {
            assert_eq!(sent.iter().any(|w| w.item == guid && w.action == ItemAction::DropToGround), client != 2);
        }
    }

    let removals = |game: &mut Game| {
        [0, 1, 2].map(|client| {
            take_packets(game, client).into_iter().filter(|p| p[0] == 0x0A).collect::<Vec<_>>()
        })
    };
    let remove = |unit_id| ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_ITEM, unit_id }).encode();
    game.frame = 16_499;
    area.game_loop_with(
        &mut game,
        &mut |area, game| {
            assert_eq!(game.frame, 16_500);
            assert_eq!(area.interact(game, 0, u32::from(UNIT_ITEM), claimed, true), Some(Status::Ok));
            Ok(())
        },
        &mut |_, _, _| Ok(()),
    ).unwrap();
    assert_eq!(removals(&mut game), [vec![remove(claimed)], vec![remove(claimed)], vec![]]);
    assert_eq!(item(&area, claimed).mode, imode::CURSOR);
    let loot = area.st.loot.as_ref().unwrap();
    assert!(loot.find(claimed).is_none() && loot.find(expired).is_none());
    assert_eq!(loot.deleted, [(Some(1), UNIT_ITEM, expired)]);
    let record = &loot.inactive_items[&4][0];
    assert_eq!((record.item.guid, record.despawn_frame), (stored, game.frame));

    game.clients[1].adjacent_rooms = vec![2];
    game.clients[2].adjacent_rooms.push(1);
    area.game_loop(&mut game).unwrap();
    assert_eq!(removals(&mut game), [vec![remove(expired)], vec![], vec![remove(expired)]]);
    assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), expired, true), Some(Status::BadTarget));
    game.clients[1].adjacent_rooms.push(1);
    area.game_loop(&mut game).unwrap();
    assert!(removals(&mut game).iter().all(Vec::is_empty));
    assert_eq!(area.st.loot.as_ref().unwrap().inactive_items[&4].len(), 1);

    game.frame = 17_999;
    area.game_loop(&mut game).unwrap();
    let loot = area.st.loot.as_ref().unwrap();
    assert!(loot.inactive_items.is_empty() && loot.deleted.is_empty());
    assert_eq!(item(&area, claimed).mode, imode::CURSOR);
}

/// Breaking the sword clears durability and its stat bonuses. Queue the broken flag update (0x7D)
/// and send the owner durability zero (0x3E).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn broken_weapon_leaves_the_item_stats() {
    let (mut area, g) = loot_area(&[(b"ssd ", |i| equipped(4)(i))]);
    let sword = g[0];
    strong(&mut area);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    let before = inventory(&area).item_stats.clone();
    assert!(!before.is_empty());
    area.with_ctx(|ctx| ctx.break_item(0, false));
    let broken = item(&area, sword);
    assert_eq!(broken.flags & FLAG_BROKEN, FLAG_BROKEN);
    assert_eq!(broken.stats.get(&cstat::DURABILITY).copied(), Some(0));
    let inv = inventory(&area);
    assert_ne!(inv.item_stats, before);
    assert!(inv.updates.contains(&(sword, Update::UnitEx(action::UPDATE_STATS))), "{:?}", inv.updates);
    let durability = update_item_stats(sword, true, cstat::DURABILITY, 0, 0);
    assert!(area.st.combat.direct.iter().any(|(c, p)| *c == 0 && *p == durability));
    assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { what, .. } if what.contains("BreakItem"))), "{:?}", area.st.events);
}

/// Losing the sword's strength disables the plate. Only the hand using the plate's
/// charges loses its selection, even when both items grant the same skill.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn worn_out_weapon_disables_dependent_gear_and_clears_its_hand_skill() {
    use crate::item::generate::flag;
    use crate::item::skill_select::{self, Hand};
    const FIRE_BOLT: i32 = 36;
    let (mut area, ids) = loot_area(&[
        (b"ssd ", |i| {
            equipped(4)(i);
            i.set(cstat::DURABILITY, 0);
            i.set(stat::STRENGTH, 25);
        }),
        (b"gth ", |i| equipped(3)(i)),
        (b"cap ", |i| equipped(1)(i)),
    ]);
    strong(&mut area);
    area.st.units[0].set(stat::STRENGTH, 50);
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    for piece in &mut inv.items[1..] {
        let mut charges = crate::item::affix::ModList { flags: 0x40, ..Default::default() };
        charges.add(item_charges::STAT_ITEM_CHARGED_SKILL, ((FIRE_BOLT as u32) << 6) | 1, (5 << 8) | 2);
        piece.mods.push(charges);
    }
    let kept = Hand { skill: FIRE_BOLT, owner: ids[2] };
    inv.hands.left = kept;
    inv.hands.right = Hand { skill: FIRE_BOLT, owner: ids[1] };
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    skill_select::apply_selection(&mut area.st, 0);
    assert_eq!(item_charges::charged_skills(&area.st, 0).len(), 2);
    area.with_ctx(|ctx| ctx.weapon_upkeep(0));
    assert_ne!(item(&area, ids[0]).flags & FLAG_BROKEN, 0);
    assert_ne!(item(&area, ids[1]).flags & flag::DISABLED, 0);
    assert_eq!(inventory(&area).hands.left, kept);
    assert_eq!(inventory(&area).hands.right, Hand::default());
    assert_eq!((area.st.combat.left_skill[&0], area.st.combat.right_skill[&0]), (FIRE_BOLT, skill::ATTACK));
    assert_eq!(item_charges::charged_skills(&area.st, 0).len(), 1);
}

/// Taking off the piece that supplied the strength switches the dependent armour off, and putting it back on
/// switches it on again. A character who joins with such armour gets nothing from it.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn removing_a_strength_piece_disables_dependent_armour() {
    use crate::item::generate::flag;
    let pieces: [(&[u8; 4], fn(&mut Item)); 2] = [
        (b"cap ", |i| {
            equipped(1)(i);
            i.set(stat::STRENGTH, 25);
        }),
        (b"gth ", |i| {
            equipped(3)(i);
            i.set(stat::ARMORCLASS, 130);
        }),
    ];
    let (mut area, ids) = loot_area(&pieces);
    let (cap, plate) = (ids[0], ids[1]);
    strong(&mut area);
    area.st.units[0].set(stat::STRENGTH, 50);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    let mut g = game();
    let armour = |area: &Area| inventory(area).item_stats.get(&(stat::ARMORCLASS << 16)).copied().unwrap_or(0);
    assert!(armour(&area) >= 130);
    assert_eq!(area.move_item(&mut g, 0, &[0x1C, 1, 0]), Some(Status::Ok));
    assert_ne!(item(&area, plate).flags & flag::DISABLED, 0);
    let owner = area.st.units[0].guid;
    let notice = |set| {
        use d2_gs::d2gs_messages::{ServerMessage, s2c};
        ServerMessage::SetItemState(s2c::SetItemState { unit_type: 0, unit_id: owner, item_id: plate, flag: flag::DISABLED, set }).encode()
    };
    assert!(queued(&g).contains(&notice(flag::DISABLED)));
    assert_eq!(armour(&area), 0);
    assert_eq!(area.move_item(&mut g, 0, &move_packet(0x1A, &[cap, 1])), Some(Status::Ok));
    assert_eq!(item(&area, plate).flags & flag::DISABLED, 0);
    assert!(queued(&g).contains(&notice(0)));
    assert!(armour(&area) >= 130);

    let (mut area, ids) = loot_area(&pieces[1..]);
    strong(&mut area);
    area.st.units[0].set(stat::STRENGTH, 50);
    item_bridge::sync_loaded_equipment(&mut area.st, 0, 0);
    assert_ne!(item(&area, ids[0]).flags & flag::DISABLED, 0);
    assert_eq!(armour(&area), 0);
}

fn last_magic_javelin(i: &mut Item) {
    equipped(4)(i);
    i.quality = 4;
    i.flags |= flag::IDENTIFIED;
    i.set(cstat::QUANTITY, 1);
    i.set(cstat::ITEM_REPLENISH_QUANTITY, 50);
    i.set(stat::STRENGTH, 25);
}

/// The first replenished javelin restores the weapon, its strength bonus and the armour
/// that needed that strength. The stack stays in the same hand throughout.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn depleted_magic_stack_restores_dependent_armour_on_refill() {
    let (mut area, ids) = loot_area(&[
        (b"jav ", last_magic_javelin),
        (b"gth ", |i| {
            equipped(3)(i);
            i.set(stat::ARMORCLASS, 130);
        }),
    ]);
    let (stack, plate) = (ids[0], ids[1]);
    strong(&mut area);
    area.st.units[0].set(stat::STRENGTH, 50);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert_eq!(area.st.units[0].stat(stat::STRENGTH), 75);
    assert_eq!(inventory(&area).item_stats[&(stat::ARMORCLASS << 16)], 130);
    area.st.frame = 10;
    area.with_ctx(|ctx| ctx.bow_decrease_quantity(0, false));
    assert_ne!(item(&area, stack).flags & FLAG_BROKEN, 0);
    assert_ne!(item(&area, plate).flags & flag::DISABLED, 0);
    assert_eq!(area.st.units[0].stat(stat::STRENGTH), 50);
    assert!(!inventory(&area).item_stats.contains_key(&(stat::ARMORCLASS << 16)));
    assert_eq!(inventory(&area).primary_weapon, None);
    assert!(area.st.combat.reloads.is_empty());
    assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { what, .. } if what.contains("BreakItem"))));

    let mut game = game();
    game.frame = 61;
    area.tick_loot_replenish(&mut game);
    let weapon = area.st.combat.arms[&0].weapon.as_ref().unwrap();
    assert_eq!((weapon.guid, weapon.broken, weapon.stat(cstat::QUANTITY)), (stack, false, 1));
    assert_eq!(weapon.stat(cstat::DURABILITY), item(&area, stack).stat(cstat::MAXDURABILITY));
    assert_eq!(inventory(&area).primary_weapon, Some(stack));
    assert_eq!(item(&area, plate).flags & flag::DISABLED, 0);
    assert_eq!(area.st.units[0].stat(stat::STRENGTH), 75);
    assert_eq!(inventory(&area).item_stats[&(stat::ARMORCLASS << 16)], 130);
    assert!(!inventory(&area).validate_skills);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn last_throw_and_refill_rescale_partial_owner_vitals() {
    let (mut area, ids) = loot_area(&[
        (b"jav ", last_magic_javelin),
        (b"gth ", |i| {
            equipped(3)(i);
            i.set(stat::MAXHP, 20 << 8);
            i.set(cstat::MAXMANA, 25 << 8);
            i.set(cstat::MAXSTAMINA, 30 << 8);
        }),
    ]);
    let mut game = game();
    strong(&mut area);
    let player = &mut area.st.units[0];
    player.set(stat::STRENGTH, 50);
    player.set(stat::MAXHP, 80 << 8);
    player.set(cstat::MAXMANA, 75 << 8);
    player.set(cstat::MAXSTAMINA, 90 << 8);
    player.set(stat::HITPOINTS, (51 << 8) + 1);
    player.set(cstat::MANA, (50 << 8) + 1);
    player.set(cstat::STAMINA, (91 << 8) + 2);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    area.sync_players_out(&mut game);

    // The plate needs the stack's strength. Each transition truncates separately,
    // and the next import must see the result without counting the plate twice.
    let check = |area: &mut Area, game: &Game, maxima, current| {
        let v = game.clients[0].unit.unwrap();
        assert_eq!((v.max_life, v.max_mana, v.max_stamina), maxima);
        assert_eq!((v.hitpoints, v.mana, v.stamina), current);
        area.sync_players_in(game);
        let u = &area.st.units[0];
        assert_eq!((u.stat(stat::HITPOINTS), u.stat(cstat::MANA), u.stat(cstat::STAMINA)), current);
        let base = u.base_stats();
        assert_eq!((base[&stat::MAXHP], base[&cstat::MAXMANA], base[&cstat::MAXSTAMINA]), (80 << 8, 75 << 8, 90 << 8));
    };
    let full = (100 << 8, 100 << 8, 120 << 8);
    check(&mut area, &game, full, ((51 << 8) + 1, (50 << 8) + 1, (91 << 8) + 2));
    area.with_game_ctx(Some(&mut game), |ctx| ctx.bow_decrease_quantity(0, false));
    assert_ne!(item(&area, ids[0]).flags & FLAG_BROKEN, 0);
    check(&mut area, &game, (80 << 8, 75 << 8, 90 << 8), (10445, 9600, 17473));

    game.frame = area.st.loot.as_ref().unwrap().replenish_timers[&ids[0]];
    area.tick_loot_replenish(&mut game);
    assert_eq!(item(&area, ids[0]).flags & FLAG_BROKEN, 0);
    check(&mut area, &game, full, (51 << 8, 50 << 8, 23297));
}

/// The two intact pieces only regain their shared bonus on the next equipment change.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn breaking_a_set_piece_detaches_the_shared_bonus_until_reequip() {
    let (mut area, ids) = loot_area(&[
        (b"qui ", |i| equipped(3)(i)),
        (b"vbl ", |i| equipped(8)(i)),
        (b"tgl ", |i| equipped(10)(i)),
        (b"cap ", |i| on_cursor(None)(i)),
    ]);
    strong(&mut area);
    let rows = [set_row(b"Arctic Furs"), set_row(b"Arctic Binding"), set_row(b"Arctic Mitts")];
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    for (piece, row) in inv.items.iter_mut().zip(rows) {
        make_set(piece, row);
    }
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    let marker = STAT_VALUE << 16;
    let set = inventory(&area).item_stats[&marker];
    area.with_ctx(|ctx| ctx.break_item_guid(0, ids[2]));
    assert!(!inventory(&area).item_stats.contains_key(&marker));
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert!(!inventory(&area).item_stats.contains_key(&marker));
    assert_eq!(run(&mut area, move_packet(0x1A, &[ids[3], 1])), Status::Ok);
    assert_eq!(inventory(&area).item_stats[&marker], set);
    assert_ne!(item(&area, ids[2]).flags & FLAG_BROKEN, 0);
}

/// Arctic Binding worn with Arctic Furs grants the two-piece bonus. A plain belt or the set belt
/// alone grants none.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn set_piece_equip_adds_the_partial_bonus() {
    let (furs, binding) = (set_row(b"Arctic Furs"), set_row(b"Arctic Binding"));
    let build = |rows: [Option<i32>; 2]| {
        let (mut area, g) = loot_area(&[(b"qui ", |i| equipped(3)(i)), (b"vbl ", |i| on_cursor(None)(i))]);
        strong(&mut area);
        for (guid, row) in g.iter().zip(rows) {
            if let Some(row) = row {
                let loot = area.st.loot.as_mut().unwrap();
                make_set(loot.inventory(0).items.iter_mut().find(|i| i.guid == *guid).unwrap(), row);
            }
        }
        assert_eq!(run(&mut area, move_packet(0x1A, &[g[1], 8])), Status::Ok);
        assert_eq!(item(&area, g[1]).body_loc, 8);
        inventory(&area).item_stats.clone()
    };
    let plain = build([None, None]);
    let mut one = build([None, Some(binding)]);
    let mut both = build([Some(furs), Some(binding)]);
    // The bonus list stores the set ID in stat 71 starting with the first piece.
    let set = |row: i32| i32::from(i16::from_le_bytes(loot_data().tables.sets[row as usize].row[0x2C..0x2E].try_into().unwrap()));
    assert_eq!(one.remove(&(STAT_VALUE << 16)), Some(set(binding)), "{one:?}");
    assert_eq!(both.remove(&(STAT_VALUE << 16)), Some(set(furs)), "{both:?}");
    assert_eq!(one, plain);
    assert_eq!(both.remove(&(stat::STRENGTH << 16)), Some(5));
    assert_eq!(both, plain);
}

/// Check the shared strength bonus, Binding's two-piece magic find and the
/// individual cold resistances in both the inventory and the live player.
#[track_caller]
fn assert_arctic_stats(area: &Area, strength: i32, magic_find: i32, cold_resist: i32) {
    use crate::monster::defense::stat::COLDRESIST;
    for (id, base, bonus) in [(stat::STRENGTH, 100, strength), (stat::ITEM_MAGICBONUS, 0, magic_find), (COLDRESIST, 0, cold_resist)] {
        assert_eq!(inventory(area).item_stats.get(&(id << 16)).copied().unwrap_or(0), bonus, "inventory stat {id}");
        assert_eq!(area.st.units[0].stat(id), base + bonus, "player stat {id}");
    }
}

fn arctic_corpse() -> (Area, crate::egress::frame::Game, u32) {
    let (mut area, _) = loot_area(&[(b"qui ", |i| equipped(3)(i)), (b"vbl ", |i| equipped(8)(i))]);
    strong(&mut area);
    let rows = [set_row(b"Arctic Furs"), set_row(b"Arctic Binding")];
    let loot = area.st.loot.as_mut().unwrap();
    let data = Arc::clone(&loot.data);
    for (piece, row) in loot.inventory(0).items.iter_mut().zip(rows) {
        make_set(piece, row);
        crate::item::affix::apply_affix_stats(&data.tables, piece, 4, None);
    }
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert_arctic_stats(&area, 5, 40, 50);

    area.player_death(0);
    // Check before a frame sync or resurrection can mask stale equipment stats.
    assert_arctic_stats(&area, 0, 0, 0);
    assert!(!inventory(&area).item_stats.contains_key(&(STAT_VALUE << 16)));
    let corpse = area.st.combat.corpses[0].guid;
    let mut game = game();
    area.sync_players_out(&mut game);
    area.st.loot.as_mut().unwrap().end_frame();
    assert!(area.resurrect(&mut game, 0, 1));
    assert_arctic_stats(&area, 0, 0, 0);
    (area, game, corpse)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn death_strips_arctic_bonuses_until_both_pieces_are_recovered() {
    let (mut area, mut game, corpse) = arctic_corpse();
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert!(area.st.combat.corpses.is_empty());
    assert_arctic_stats(&area, 5, 40, 50);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn partial_corpse_pickup_grants_only_binding_stats_until_retry() {
    let (mut area, mut game, corpse) = arctic_corpse();
    let loot = area.st.loot.as_mut().unwrap();
    let armor = carry(loot, b"qui ", equipped(3));
    for cell in 0..40 {
        carry(loot, b"hp1 ", stored(cell % 10, cell / 10, None));
    }
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    let remaining = &area.st.loot.as_ref().unwrap().corpses[0].inventory.items;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].file_index, set_row(b"Arctic Furs"));
    assert_arctic_stats(&area, 0, 0, 40);

    area.st.loot.as_mut().unwrap().end_frame();
    assert_eq!(area.move_item(&mut game, 0, &[0x1C, 3, 0]), Some(Status::Ok));
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x17, &[armor])), Some(Status::Ok));
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert!(area.st.combat.corpses.is_empty());
    assert_arctic_stats(&area, 5, 40, 50);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn recovered_furs_in_the_grid_do_not_activate_arctic_bonuses() {
    let (mut area, mut game, corpse) = arctic_corpse();
    let loot = area.st.loot.as_mut().unwrap();
    let body = &loot.corpses[0].inventory;
    let furs = body.items[body.at_body_loc(3).unwrap()].guid;
    carry(loot, b"qui ", equipped(3));
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert!(area.st.combat.corpses.is_empty());
    assert_eq!((item(&area, furs).mode, item(&area, furs).page), (imode::CONTAINER, PAGE_INVENTORY));
    assert_arctic_stats(&area, 0, 0, 40);
}

/// Replacing a three-row belt with a two-row belt moves potion 8 into inventory. Only the owner sees
/// it leave the belt. Potion 0 stays.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn smaller_belt_moves_the_outer_potions_to_the_grid() {
    let (mut area, g) = loot_area(&[
        (b"vbl ", |i| on_cursor(None)(i)),
        (b"mbl ", |i| equipped(8)(i)),
        (b"hp1 ", |i| {
            i.mode = imode::BELT;
            i.page = PAGE_NONE;
            i.pos = (0, 0);
        }),
        (b"hp1 ", |i| {
            i.mode = imode::BELT;
            i.page = PAGE_NONE;
            i.pos = (8, 0);
        }),
    ]);
    let (light, belt, inner, outer) = (g[0], g[1], g[2], g[3]);
    strong(&mut area);
    let mut game = game();
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x1D, &[light, 8])), Some(Status::Ok));
    assert_eq!((item(&area, light).mode, item(&area, light).body_loc), (imode::EQUIPMENT, 8));
    assert_eq!(item(&area, belt).mode, imode::CURSOR);
    assert_eq!(item(&area, inner).mode, imode::BELT);
    assert_eq!((item(&area, outer).mode, item(&area, outer).page), (imode::CONTAINER, PAGE_INVENTORY));
    assert!(inventory(&area).updates.contains(&(outer, UPDATE_PUT_IN_CONTAINER)));
    let direct = item_packets(&queued(&game));
    let removed: Vec<_> = of(&direct, outer).iter().map(|w| (w.opcode, w.action)).collect();
    assert_eq!(removed, vec![(0x9C, ItemAction::RemoveFromBelt)], "{direct:#?}");
    assert!(of(&direct, inner).is_empty());
}

/// Compare owner and observer updates through a belt change, weapon swap, death and resurrection.
/// The owner alone sees potion overflow and the swap acknowledgement. Equipping a spare sword before
/// corpse recovery forces the axe clone into inventory. Both clients see the corpse unassigned.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn amazon_swaps_dies_and_takes_her_body_back() {
    const CORPSE: u32 = 3;
    let data = loot_data();
    let (furs_row, binding_row) = (set_row(b"Arctic Furs"), set_row(b"Arctic Binding"));
    let mut probe = Loot::new(Arc::clone(&data), LOOT_SEED);
    let spare = probe.place(&mut crate::path::CollisionMap::default(), *b"ssd ", (100, 100), 1, true, None).unwrap();
    let codes: [&[u8; 4]; 7] = [b"ssd ", b"hax ", b"qui ", b"mbl ", b"hp1 ", b"hp1 ", b"vbl "];
    let g: Vec<u32> = codes.iter().map(|code| carry(&mut probe, code, |_| {})).collect();
    let class = |guid: u32| probe.inventories.iter().find(|i| i.client == 0).unwrap().items.iter().find(|i| i.guid == guid).unwrap().class_id;
    let (axe_class, sword_class) = (class(g[1]), class(g[0]));
    let (sword, axe, furs, belt, inner, outer, binding) = (g[0], g[1], g[2], g[3], g[4], g[5], g[6]);

    let mut config = encounter(0xFFFF, 0xFFFF, 0, 200, None);
    config.frames = 60;
    config.loot = Some(LootConfig { data: Arc::clone(&data), forced_seed: LOOT_SEED, ground: vec![(*b"ssd ", 100, 100, 1, None)], carried: Vec::new() });
    let mut script = logon(0, b"Archer");
    let mut commands = Vec::new();
    let mut step = |frame: u32, command: Command, packet: Vec<u8>| {
        script.extend(packet);
        commands.push((frame, command));
    };
    let mv = |opcode: u8| Command::MoveItem { client: 0, opcode };
    step(5, mv(0x1D), move_packet(0x1D, &[binding, 8]));
    step(8, mv(0x18), move_packet(0x18, &[belt, 6, 0, 0]));
    step(10, mv(0x60), vec![0x60]);
    step(20, Command::PlayerDeath { unit: 0 }, Vec::new());
    step(30, Command::Resurrect { client: 0 }, vec![0x41]);
    step(35, Command::Interact { client: 0 }, move_packet(0x16, &[4, spare, 1]));
    step(38, mv(0x1A), move_packet(0x1A, &[spare, 4]));
    step(40, Command::Interact { client: 0 }, move_packet(0x16, &[0, CORPSE, 0]));
    config.commands = commands;
    let (archer, observer, report) = serve_script(config, script, move |area| {
        let loot = area.st.loot.as_mut().unwrap();
        assert_eq!(carry(loot, b"ssd ", equipped(4)), sword);
        assert_eq!(carry(loot, b"hax ", |i| {
            equipped(11)(i);
            i.set(cstat::ITEM_ALLSKILLS, 1);
        }), axe);
        assert_eq!(carry(loot, b"qui ", |i| {
            equipped(3)(i);
            make_set(i, furs_row);
        }), furs);
        assert_eq!(carry(loot, b"mbl ", equipped(8)), belt);
        for (slot, guid) in [(0, inner), (8, outer)] {
            assert_eq!(carry(loot, b"hp1 ", move |i| {
                i.mode = imode::BELT;
                i.page = PAGE_NONE;
                i.pos = (slot, 0);
            }), guid);
        }
        assert_eq!(carry(loot, b"vbl ", |i| {
            on_cursor(None)(i);
            make_set(i, binding_row);
        }), binding);
        install_arms(area);
        strong(area);
    });
    let (archer, observer) = (packets(&archer), packets(&observer));
    let (mine, seen) = (item_packets(&archer), item_packets(&observer));
    let log = format!("{:#?}\n{:#?}\n{:#?}", report.item_moves, report.interactions, unported(&report));

    assert_eq!(report.item_moves.iter().map(|m| (m.2, m.3)).collect::<Vec<_>>(), vec![
        (0x1D, Status::Ok),
        (0x18, Status::Ok),
        (0x60, Status::Ok),
        (0x1A, Status::Ok),
    ], "{log}");
    assert_eq!(report.interactions.iter().map(|i| (i.0, i.2)).collect::<Vec<_>>(), vec![(35, Status::Ok), (40, Status::Ok)], "{log}");

    // The belt and the set piece.
    let outer_moves: Vec<_> = of(&mine, outer).iter().map(|w| (w.opcode, w.action)).collect();
    assert_eq!(outer_moves, vec![(0x9C, ItemAction::RemoveFromBelt), (0x9C, ItemAction::PutInContainer)], "{log}");
    assert!(of(&seen, outer).is_empty(), "{seen:#?}");
    for stream in [&mine, &seen] {
        let swap: Vec<&Wire> = of(stream, binding).into_iter().filter(|w| w.action == ItemAction::SwapBodyItem).collect();
        assert_eq!(swap.len(), 1, "{log}\n{stream:#?}");
        assert_ne!(swap[0].flags & ADDED, 0);
    }

    // The weapon swap.
    for stream in [&mine, &seen] {
        // Send updates in insertion order, starting with the sword.
        let switched: Vec<u32> = stream.iter().filter(|w| w.action == ItemAction::WeaponSwitch).map(|w| w.item).collect();
        assert_eq!(switched, vec![sword, axe], "{log}\n{stream:#?}");
    }
    assert_eq!((archer.iter().filter(|p| **p == [0x97]).count(), observer.iter().filter(|p| **p == [0x97]).count()), (1, 0), "{log}");
    let select = |all: &[Vec<u8>]| -> Vec<(u8, u16, u32)> {
        all.iter()
            .filter(|p| p[0] == 0x23 && p[1] == 0 && p[2..6] == ARCHER_GUID.to_le_bytes())
            .map(|p| (p[6], u16::from_le_bytes([p[7], p[8]]), u32::from_le_bytes(p[9..13].try_into().unwrap())))
            .collect()
    };
    assert_eq!(select(&observer), vec![(1, 0, OWN), (0, 0, OWN)], "{log}");
    let mine_select = select(&archer);
    assert!(mine_select.ends_with(&[(1, 0, OWN), (0, 0, OWN)]), "{mine_select:?}\n{log}");

    // The body pickup.
    use d2_gs::d2gs_messages::{ServerMessage, s2c};
    let unassign = crate::egress::writers::corpse_assign(false, ARCHER_GUID, CORPSE);
    let remove = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_PLAYER as u8, unit_id: CORPSE }).encode();
    for stream in [&archer, &observer] {
        let recovery: Vec<_> = stream.iter().filter(|p| **p == unassign || **p == remove).collect();
        assert_eq!(recovery, [&unassign, &remove], "{log}");
    }
    assert!(report.corpses.is_empty(), "{:?}\n{log}", report.corpses.iter().map(|c| c.guid).collect::<Vec<_>>());
    let carried: Vec<_> = report.carried.iter().filter(|c| c.0 == 0).collect();
    let axes: Vec<_> = carried.iter().filter(|c| c.2 == axe_class).collect();
    assert_eq!(axes.len(), 1, "{carried:?}");
    assert_ne!(axes[0].1, axe, "a clone");
    assert_eq!(axes[0].3, imode::CONTAINER, "the conflict goes to the grid {carried:?}");
    let swords: Vec<_> = carried.iter().filter(|c| c.2 == sword_class).collect();
    assert_eq!(swords.len(), 2, "{carried:?}");
    assert!(swords.iter().all(|c| c.3 == imode::EQUIPMENT), "{carried:?}");
    assert!(carried.iter().all(|c| ![sword, axe, furs, binding].contains(&c.1)), "{carried:?}");
    assert!(carried.iter().any(|c| c.1 == spare && c.3 == imode::EQUIPMENT), "{carried:?}");
}

/// Socketing a worn item re-evaluates equipment requirements across all body slots: raising
/// requirements disables the item and strips its bonuses, while a Hel rune or stat-granting gem
/// re-enables newly qualified gear without letting a disabled piece self-enable from its own stats.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn equipped_socket_insertion_rechecks_requirements_and_reenables_gear() {
    use crate::item::generate::stat as istat;

    // 1. Level-1 wearer sockets a low-req Chipped Ruby, then a level-17 Tal rune into 3os armor.
    let (mut area, ids) = loot_area(&[
        (b"brs ", |i| {
            equipped(3)(i);
            i.flags |= flag::SOCKETED | flag::IDENTIFIED;
            i.set(istat::ITEM_NUMSOCKETS, 3);
            i.set(stat::ARMORCLASS, 68);
        }),
        (b"gcr ", |i| on_cursor(None)(i)),
        (b"r07 ", |i| stored(0, 0, None)(i)),
    ]);
    let (armor, ruby, tal) = (ids[0], ids[1], ids[2]);
    let mut g = game();
    area.st.units[0].set(stat::LEVEL, 1);
    area.st.units[0].set(stat::STRENGTH, 35);
    area.st.units[0].set(stat::DEXTERITY, 20);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert_eq!(inventory(&area).item_stats.get(&(stat::ARMORCLASS << 16)).copied(), Some(68));

    assert_eq!(area.move_item(&mut g, 0, &move_packet(0x28, &[ruby, armor])), Some(Status::Ok));
    assert_eq!(item(&area, armor).flags & flag::DISABLED, 0);
    assert_eq!(inventory(&area).item_stats.get(&(stat::ARMORCLASS << 16)).copied(), Some(68));
    assert_eq!(inventory(&area).item_stats.get(&(stat::MAXHP << 16)).copied(), Some(10 << 8));

    // Move Tal to cursor and socket it into the worn Breast Plate -> level 1 < 17 disables armor.
    area.st.loot.as_mut().unwrap().inventory(0).items.iter_mut().find(|i| i.guid == tal).unwrap().mode = imode::CURSOR;
    assert_eq!(area.move_item(&mut g, 0, &move_packet(0x28, &[tal, armor])), Some(Status::Ok));
    assert_ne!(item(&area, armor).flags & flag::DISABLED, 0);
    assert!(inventory(&area).refresh);
    assert!(!inventory(&area).item_stats.contains_key(&(stat::ARMORCLASS << 16)));
    assert!(!inventory(&area).item_stats.contains_key(&(stat::MAXHP << 16)));
    assert!(!inventory(&area).item_stats.contains_key(&(45 << 16)));
    assert_eq!(area.st.units[0].item_stats.get(&(stat::ARMORCLASS << 16)).copied(), None);

    // 2. Disabled Gothic Plate (req 70 str) with its own +10 str stays disabled on an unrelated
    // gem, then re-enables once a Hel rune (-15% req -> 60 str) is socketed into it.
    let (mut area, ids) = loot_area(&[
        (b"gth ", |i| {
            equipped(3)(i);
            i.flags |= flag::SOCKETED | flag::IDENTIFIED | flag::DISABLED;
            i.set(istat::ITEM_NUMSOCKETS, 3);
            i.set(stat::ARMORCLASS, 130);
            i.set(stat::STRENGTH, 10);
        }),
        (b"gcr ", |i| on_cursor(None)(i)),
        (b"r15 ", |i| stored(0, 0, None)(i)),
    ]);
    let (plate, ruby, hel) = (ids[0], ids[1], ids[2]);
    let mut g = game();
    area.st.units[0].set(stat::LEVEL, 20);
    area.st.units[0].set(stat::STRENGTH, 60);
    area.st.units[0].set(stat::DEXTERITY, 20);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert!(!inventory(&area).item_stats.contains_key(&(stat::ARMORCLASS << 16)));

    // Unrelated Chipped Ruby must not let the disabled plate self-enable using its own +10 str.
    assert_eq!(area.move_item(&mut g, 0, &move_packet(0x28, &[ruby, plate])), Some(Status::Ok));
    assert_ne!(item(&area, plate).flags & flag::DISABLED, 0);
    assert!(!inventory(&area).item_stats.contains_key(&(stat::ARMORCLASS << 16)));

    // Socketing a Hel rune lowers the requirement to 60 str and re-enables the worn plate.
    area.st.loot.as_mut().unwrap().inventory(0).items.iter_mut().find(|i| i.guid == hel).unwrap().mode = imode::CURSOR;
    assert_eq!(area.move_item(&mut g, 0, &move_packet(0x28, &[hel, plate])), Some(Status::Ok));
    assert_eq!(item(&area, plate).flags & flag::DISABLED, 0);
    assert_eq!(inventory(&area).item_stats.get(&(stat::ARMORCLASS << 16)).copied(), Some(130));
    assert_eq!(area.st.units[0].stat(stat::STRENGTH), 70);

    // 3. Socketing a Perfect Amethyst (+10 str) into a worn helm re-enables a separate disabled
    // Gothic Plate (req 70 str).
    let (mut area, ids) = loot_area(&[
        (b"cap ", |i| {
            equipped(1)(i);
            i.flags |= flag::SOCKETED | flag::IDENTIFIED;
            i.set(istat::ITEM_NUMSOCKETS, 1);
            i.set(stat::ARMORCLASS, 5);
        }),
        (b"gth ", |i| {
            equipped(3)(i);
            i.flags |= flag::IDENTIFIED | flag::DISABLED;
            i.set(stat::ARMORCLASS, 130);
        }),
        (b"gpv ", |i| on_cursor(None)(i)),
    ]);
    let (cap, plate, amethyst) = (ids[0], ids[1], ids[2]);
    let mut g = game();
    area.st.units[0].set(stat::LEVEL, 20);
    area.st.units[0].set(stat::STRENGTH, 60);
    area.st.units[0].set(stat::DEXTERITY, 20);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert_ne!(item(&area, plate).flags & flag::DISABLED, 0);
    assert_eq!(inventory(&area).item_stats.get(&(stat::ARMORCLASS << 16)).copied(), Some(5));

    assert_eq!(area.move_item(&mut g, 0, &move_packet(0x28, &[amethyst, cap])), Some(Status::Ok));
    assert_eq!(item(&area, cap).flags & flag::DISABLED, 0);
    assert_eq!(item(&area, plate).flags & flag::DISABLED, 0);
    assert_eq!(area.st.units[0].stat(stat::STRENGTH), 70);
    assert_eq!(inventory(&area).item_stats.get(&(stat::ARMORCLASS << 16)).copied(), Some(135));
}
