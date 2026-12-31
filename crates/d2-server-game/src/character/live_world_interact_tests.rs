//! Test interaction requests 0x13 and 0x16 and NPC menu selection after a greeting.

use std::collections::BTreeMap;

use d2_gs::{d2gs::Position, d2gs_messages::{ClientMessage, c2s}, movement::MoveCommand};

use crate::{
    egress::{frame::{Client, NO_PARTY, STATE_IN_GAME}, vitals::PlayerVitals},
    monster::{anim::EVENT_END_ANIM, live::combat::{pmode, skill}},
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    unit_timers::{TimerFamily, UnitTimer},
};

use super::{LivePlayer, LiveWorld};

#[path = "act5_idle_tests.rs"]
mod act5_idle_tests;
#[path = "arcane_portal_tests.rs"]
mod arcane_portal_tests;
#[path = "asheara_menu_tests.rs"]
mod asheara_menu_tests;
#[path = "cancel_interaction_tests.rs"]
mod cancel_interaction_tests;
#[path = "chamber_baal_tests.rs"]
mod chamber_baal_tests;
#[path = "chaos_cleanup_tests.rs"]
mod chaos_cleanup_tests;
#[path = "countess_chest_tests.rs"]
mod countess_chest_tests;
#[path = "den_reward_tests.rs"]
mod den_reward_tests;
#[path = "durance_crossing_tests.rs"]
mod durance_crossing_tests;
#[path = "durance_stair_tests.rs"]
mod durance_stair_tests;
#[path = "duriel_portal_tests.rs"]
mod duriel_portal_tests;
#[path = "follower_warp_tests.rs"]
mod follower_warp_tests;
#[path = "frigid_highlands_tests.rs"]
mod frigid_highlands_tests;
#[path = "frozen_river_tests.rs"]
mod frozen_river_tests;
#[path = "gidbinn_rejoin_tests.rs"]
mod gidbinn_rejoin_tests;
#[path = "gidbinn_route_tests.rs"]
mod gidbinn_route_tests;
#[path = "gossip_reward_tests.rs"]
mod gossip_reward_tests;
#[path = "harrogath_marker_tests.rs"]
mod harrogath_marker_tests;
#[path = "hellforge_tests.rs"]
mod hellforge_tests;
#[path = "countess_chest_restore_tests.rs"]
mod countess_chest_restore_tests;
#[path = "larzuk_socket_tests.rs"]
mod larzuk_socket_tests;
#[path = "level_entry_tests.rs"]
mod level_entry_tests;
#[path = "malah_grant_tests.rs"]
mod malah_grant_tests;
#[path = "missile_room_tcp_tests.rs"]
mod missile_room_tcp_tests;
#[path = "live_world_move_target_tests.rs"]
mod move_target_tests;
#[path = "live_world_approach_tests.rs"]
mod approach_tests;
#[path = "npc_busy_tests.rs"]
mod npc_busy_tests;
#[path = "npc_replenish_tests.rs"]
mod npc_replenish_tests;
#[path = "object_busy_tests.rs"]
mod object_busy_tests;
#[path = "ormus_cain_reward_tests.rs"]
mod ormus_cain_reward_tests;
#[path = "paid_hire_tests.rs"]
mod paid_hire_tests;
#[path = "live_world_replan_tests.rs"]
mod player_replan;
#[path = "portal_departure_tests.rs"]
mod portal_departure_tests;
#[path = "portal_observer_tests.rs"]
mod portal_observer_tests;
#[path = "prison_door_tests.rs"]
mod prison_door_tests;
#[path = "qual_kehk_tests.rs"]
mod qual_kehk_tests;
#[path = "quest_item_ownership_tests.rs"]
mod quest_item_ownership_tests;
#[path = "live_world_quest_timer_tests.rs"]
mod quest_timer_tests;
#[path = "red_portal_tests.rs"]
mod red_portal_tests;
#[path = "live_world_resurrection_tests.rs"]
mod resurrection_tests;
#[path = "saved_replenish_tests.rs"]
mod saved_replenish_tests;
#[path = "scroll_book_tests.rs"]
mod scroll_book_tests;
#[path = "sewer_stair_tests.rs"]
mod sewer_stair_tests;
#[path = "shenk_credit_tests.rs"]
mod shenk_credit_tests;
#[path = "shenk_larzuk_tests.rs"]
mod shenk_larzuk_tests;
#[path = "summit_spawn_tests.rs"]
mod summit_spawn_tests;
#[path = "town_idle_tests.rs"]
mod town_idle_tests;
#[path = "warriv_travel_tests.rs"]
mod warriv_travel_tests;
#[path = "worldstone_exit_tests.rs"]
mod worldstone_exit_tests;

fn player(guid: u32, name: &[u8], gold: i32) -> LivePlayer {
    let client = Client {
        guid,
        char_name: name.to_vec(),
        level: 1,
        // Alone, not the default party 0: a party pickup splits the gold.
        party_id: NO_PARTY,
        unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, ..PlayerVitals::default() }),
        ..Client::default()
    };
    LivePlayer {
        native_items: None,
        client,
        strength: 30,
        dexterity: 20,
        vitality: 25,
        energy: 10,
        armor_class: 5,
        stat_points: 0,
        new_skills: 0,
        gold_bank: 0,
        saved_stats: Vec::new(),
        spoken: 0,
        intro2: 0,
        items: None,
        gold,
        expansion: true,
        difficulty: 0,
        ladder: false,
        quest_record: [0; 48],
        hireling: None,
        act: 0,
        skills: Vec::new(),
        golem: None,
        hands: None,
        hotkeys: None,
        hireling_items: Vec::new(),
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    }
}

/// Two players admitted to the Rogue Encampment, one frame run, the queues emptied.
fn two_players() -> (LiveWorld, [Peer; 2]) {
    two_players_at(true, 0)
}

fn two_players_at(expansion: bool, difficulty: u8) -> (LiveWorld, [Peer; 2]) {
    let (mut first, mut second) = (player(1, b"Seller", 1000), player(2, b"Buyer", 0));
    for player in [&mut first, &mut second] {
        player.expansion = expansion;
        player.difficulty = difficulty;
    }
    admit_pair(first, second, crate::world::generated::COMMITTED_MAP_SEED)
}

fn admit_pair(first: LivePlayer, second: LivePlayer, seed: u32) -> (LiveWorld, [Peer; 2]) {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &first, seed).unwrap();
    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    for (peer, player) in peers.iter().zip([&first, &second]) {
        world.admit(*peer, player.client.clone(), player, &[], None, &|_, _, _| Ok(())).unwrap();
    }
    for client in &mut world.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    let frame = world.game.frame + 1;
    world.frame(frame, BTreeMap::new()).unwrap();
    for peer in peers {
        world.flush(peer, false);
    }
    (world, peers)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn hireling_equipment_refreshes_the_owner_without_requesting_a_mode_change() {
    use super::itemtail_tests::messages;
    use crate::item::{generate::{PAGE_NONE, mode}, hireling::SOUND_MERC_EQUIP_OK, item_save_replenish_tests::make_item, serialize::action};
    use crate::monster::ai::UNIT_MONSTER;
    use d2_gs::d2gs_messages::{ServerMessage::*, s2c};
    use d2_save::save_header::SavedHireling;

    let mut hero = player(1, b"Guide", 0);
    hero.hireling = Some(SavedHireling { seed: 0x1234, name_index: 3, hireling_id: 1, experience: 100_000, dead: false });
    let (mut world, [owner, witness]) = admit_pair(hero, player(2, b"Camp", 0), 0);
    let (merc, _, _) = world.area.npc_hireling(0).unwrap();
    let unit = world.area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == merc).unwrap();
    let loot = world.area.st.loot.as_mut().unwrap();
    let guid = loot.create_item_unit().0;
    let cap = make_item(&loot.data.tables, guid, b"cap ", mode::CURSOR, PAGE_NONE, 0);
    loot.inventory(0).items.push(cap);

    let command = |body_loc| ClientMessage::DropPickupMercItem(c2s::DropPickupMercItem { body_loc }).encode();
    let updates = |world: &mut LiveWorld, peer| {
        messages(world, peer).into_iter().filter(|m| match m {
            ItemOwned(i) => i.owner_type == 1 && i.owner_id == merc,
            Relator1(_) | Relator2(_) | ClearCursor(_) => true,
            PlaySound(s) => s.unit_type == 1 && s.unit_id == merc,
            _ => false,
        }).collect::<Vec<_>>()
    };
    let requirements = Relator2(s2c::Relator2 { unit_type: 1, unit_id: merc, ..Default::default() });
    world.apply(owner, &command(0));
    assert!(!world.area.st.units[unit].do_update);
    assert_eq!(messages(&mut world, owner), [ClearCursor(s2c::ClearCursor { unit_type: 0, unit_id: 1 })]);
    step(&mut world);
    let sent = updates(&mut world, owner);
    assert!(matches!(sent.as_slice(), [ItemOwned(i), check, PlaySound(s)]
        if i.action == action::EQUIP && *check == requirements && s.sound == SOUND_MERC_EQUIP_OK), "{sent:?}");
    assert!(updates(&mut world, witness).is_empty());

    // Taking the cap back links the hireling without a sound and refreshes the player's cursor.
    world.apply(owner, &command(1));
    assert!(!world.area.st.units[unit].do_update);
    step(&mut world);
    let (player, sent): (Vec<_>, Vec<_>) = updates(&mut world, owner).into_iter().partition(|m| match m {
        Relator1(r) => r.unit_type == 0,
        Relator2(r) => r.unit_type == 0,
        _ => false,
    });
    assert!(matches!(sent.as_slice(), [ItemOwned(i), check] if i.action == action::UNEQUIP && *check == requirements), "{sent:?}");
    assert_eq!(player, [
        Relator1(s2c::Relator1 { unit_id: 1, ..Default::default() }),
        Relator2(s2c::Relator2 { unit_id: 1, ..Default::default() }),
    ]);
    assert_eq!(updates(&mut world, witness), player);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn last_viewer_disconnect_preserves_monster_timers_in_the_departed_act() {
    use crate::monster::live::{EVENT_AI_THINK, EVENT_STAT_REGEN};

    let mut traveler = player(1, b"Traveler", 0);
    traveler.act = 1;
    let (mut world, [_, camp]) = admit_pair(traveler, player(2, b"Camp", 0), 0);
    let (think, unit, room) = world.area.timers.pending_delayed(TimerFamily::Monster).find_map(|(due, timer)| {
        let room = world.area.st.units[timer.unit as usize].room?;
        (timer.kind == EVENT_AI_THINK && world.game.clients[1].adjacent_rooms.contains(&room))
            .then_some((due, timer.unit, room))
    }).expect("a scheduled think in the encampment");
    let local = world.act_slot(0).world.local_room(room as usize).unwrap();
    assert_eq!(world.act_slot(0).world.clients[local], 1);
    let now = world.game.frame as i32;
    let regen = UnitTimer { family: TimerFamily::Monster, unit, kind: EVENT_STAT_REGEN, arg1: 0, arg2: 0, callback: None };
    world.area.timers.schedule(now, now + 1, regen).unwrap();

    world.remove(camp);
    assert_eq!(world.act_slot(0).world.clients[local], 0);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_AI_THINK), think);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_STAT_REGEN), now + 1);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn first_ally_poll_counts_from_placement_after_the_host_has_ticked() {
    use crate::monster::live::combat::summon::EVENT_ALLY_INFO;

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let hero = player(1, b"Hero", 0);
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &hero, 0).unwrap();
    world.set_initial_frame(17);
    world.admit(peer, hero.client.clone(), &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    let id = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &id, EVENT_ALLY_INFO), 267);

    // The host announces a tick before the live world advances to it.
    world.set_initial_frame(18);
    assert_eq!(world.game.frame, 17);
    step(&mut world);
    assert_eq!(world.game.frame, 18);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &id, EVENT_ALLY_INFO), 267);
}

fn interact(unit_type: u32, guid: u32) -> Vec<u8> {
    let mut packet = vec![0x13];
    packet.extend_from_slice(&unit_type.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

fn interact_ex(unit_type: u32, guid: u32, to_cursor: u32) -> Vec<u8> {
    let mut packet = interact(unit_type, guid);
    packet[0] = 0x16;
    packet.extend_from_slice(&to_cursor.to_le_bytes());
    packet
}

fn has(bytes: &[u8], packet: &[u8]) -> bool {
    bytes.windows(packet.len()).any(|window| window == packet)
}

/// Both requests start trade in town with 0x77 subtypes 0 and 1 for the initiator and target.
/// Missiles, invalid types and self-targets start nothing.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn interact_with_entity_requests_a_trade_and_ignores_bad_targets() {
    let (mut world, peers) = two_players();
    let sent = |world: &mut LiveWorld, seat: usize| -> Vec<u8> { world.flush(peers[seat], false).concat() };
    let interacting = |world: &mut LiveWorld, seat: usize| world.area.st.loot.as_mut().unwrap().inventory(seat).interact;

    for packet in [interact(3, 2), interact(6, 2), interact(0xFFFF_FFFF, 2), interact_ex(0, 1, 0), interact(0, 1)] {
        world.apply(peers[0], &packet);
        let (own, other) = (sent(&mut world, 0), sent(&mut world, 1));
        assert!(!has(&own, &[0x77]) && !has(&other, &[0x77]), "{packet:02x?}: {own:02x?} {other:02x?}");
        assert_eq!((interacting(&mut world, 0), interacting(&mut world, 1)), (None, None), "{packet:02x?}");
    }

    world.apply(peers[0], &interact(0, 2));
    assert!(has(&sent(&mut world, 0), &[0x77, 0]));
    assert!(has(&sent(&mut world, 1), &[0x77, 1]));
    assert_eq!((interacting(&mut world, 0), interacting(&mut world, 1)), (Some((0, 2)), Some((0, 1))));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trade_cancel_refreshes_the_partner_before_the_clicking_player() {
    use super::{ServerMessage, itemtail_tests::{carried, messages}};
    use crate::item::{generate::mode, pickup::PAGE_INVENTORY, serialize::action};

    let (mut world, [seller, buyer]) = two_players();
    assert_eq!(world.game.clients[0].room, world.game.clients[1].room);
    let loot = world.area.st.loot.as_mut().unwrap();
    let gem = carried(loot, *b"gcv ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    let old_id = gem.guid;
    loot.inventory(1).items.push(gem);

    let click = |button| ClientMessage::UiButton(c2s::UiButton { button, param_high: 0, param_low: 0 }).encode();
    world.apply(seller, &ClientMessage::Interact(c2s::Interact { unit_type: 0, unit_id: 2 }).encode());
    world.apply(buyer, &click(3));
    step(&mut world);
    for peer in [seller, buyer] {
        assert!(messages(&mut world, peer).iter().any(|m| matches!(m, ServerMessage::TradeAccepted(_))));
    }

    // Both clients see the empty seller's refresh first. Only the buyer sees
    // the restored gem, immediately before the buyer's own refresh.
    world.apply(buyer, &click(2));
    step(&mut world);
    let new_id = world.area.st.loot.as_mut().unwrap().inventory(1).items[0].guid;
    assert_ne!(new_id, old_id);
    let updates = |world: &mut LiveWorld, peer| {
        messages(world, peer).into_iter().filter_map(|m| match m {
            ServerMessage::TradeAction(a) if a.action == 12 => Some(("close", 0)),
            ServerMessage::ItemWorld(i) if i.action == action::PUT_IN_CONTAINER => Some(("item", i.item_id)),
            ServerMessage::Relator1(u) if u.unit_type == 0 => Some(("modifiers", u.unit_id)),
            ServerMessage::Relator2(u) if u.unit_type == 0 => Some(("requirements", u.unit_id)),
            _ => None,
        }).collect::<Vec<_>>()
    };
    assert_eq!(updates(&mut world, seller), [
        ("close", 0), ("modifiers", 1), ("requirements", 1), ("modifiers", 2), ("requirements", 2),
    ]);
    assert_eq!(updates(&mut world, buyer), [
        ("close", 0), ("modifiers", 1), ("requirements", 1), ("item", new_id), ("modifiers", 2), ("requirements", 2),
    ]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trade_offers_update_book_and_scroll_charges_on_both_grids() {
    use crate::{
        item::{generate::stat, pickup::Status, stack::update_item_skill},
        npc::store,
    };
    use d2_gs::{
        d2gs_messages::{ServerMessage, s2c},
        item_commands::{GridCell, ItemCommand, ItemGuid, StoragePage},
    };

    let (mut world, peers) = two_players();
    let guids = [0, 1].map(|seat| world.game.clients[seat].guid);
    let sent = |world: &mut LiveWorld, seat: usize| world.flush(peers[seat], false).concat();
    let advance = |world: &mut LiveWorld| {
        step(world);
        for peer in peers {
            world.flush(peer, false);
        }
    };
    let place = |item, page| ItemCommand::PlaceCursorItem { item, cell: GridCell { x: 0, y: 0 }, page }.encode();
    let action = |action| ServerMessage::TradeAction(s2c::TradeAction { action }).encode();
    // Populate both backpacks before either player has issued an item command.
    let offers = [(0, *b"tbk ", 220, 7u8), (1, *b"tsc ", 219, 1)].map(|(seat, code, skill, charges)| {
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);
        let class = data.tables.class_from_code(u32::from_le_bytes(code)).unwrap();
        let mut item = store::create_from_template(loot, &data.tables, &store::template_context(class, 2, 1, true, 0, 0)).unwrap();
        if code == *b"tbk " {
            item.set(stat::QUANTITY, i32::from(charges));
        }
        let id = ItemGuid(item.guid);
        loot.inventory(seat).items.push(item);
        assert_eq!(loot.item_to_inventory(seat, guids[seat], 0, &place(id, StoragePage::Inventory), true), Status::Ok);
        assert_eq!(std::mem::take(&mut loot.inventory(seat).direct), [update_item_skill(0, guids[seat], skill, charges)]);
        (seat, id, skill, charges)
    });
    advance(&mut world);
    world.apply(peers[0], &interact(0, 2));
    world.apply(peers[1], &ClientMessage::UiButton(c2s::UiButton { button: 3, param_high: 0, param_low: 0 }).encode());
    advance(&mut world);

    for (seat, item, skill, charges) in offers {
        let other = 1 - seat;
        let quantity = |index: usize, n| update_item_skill(0, guids[index], skill, n);
        let pickup = ItemCommand::PickUpStoredItem { item }.encode();
        world.apply(peers[seat], &pickup);
        assert_eq!(sent(&mut world, seat), [action(6), quantity(seat, 0)].concat());
        assert_eq!(sent(&mut world, other), action(6));
        advance(&mut world);

        world.apply(peers[seat], &place(item, StoragePage::Trade));
        for index in [seat, other] {
            assert_eq!(sent(&mut world, index), quantity(index, charges));
        }
        advance(&mut world);

        world.apply(peers[seat], &pickup);
        for index in [seat, other] {
            assert_eq!(sent(&mut world, index), [action(6), quantity(index, 0), action(0x0e)].concat());
        }
        world.apply(peers[seat], &place(item, StoragePage::Inventory));
        assert_eq!(sent(&mut world, seat), quantity(seat, charges));
        assert!(sent(&mut world, other).is_empty());
        advance(&mut world);
    }
}

/// Two players arrive in Lut Gholein, but only one has finished the cinematic.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn warriv_cutscene_blocks_trade_until_the_traveler_acknowledges_it() {
    use crate::quest::{qs, real};
    use d2_gs::{d2gs_events::GameEvent, d2gs_messages::{ServerMessage, s2c}};

    let mut first = player(1, b"Seller", 1000);
    let mut second = player(2, b"Buyer", 0);
    for hero in [&mut first, &mut second] {
        hero.quest_record[usize::from(real::ANDARIEL)] = 1 << qs::COMPLETED;
    }
    let (mut world, [seller, buyer]) = admit_pair(first, second, 1);
    let warriv = (0..100)
        .find_map(|_| {
            step(&mut world);
            world.area.revealed_monster_of_class(0, 0x9b)
        })
        .expect("Warriv in the Rogue Encampment");
    let travel = ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id: warriv, item_id: 0 }).encode();
    let finished = ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode();
    for (index, peer) in [seller, buyer].into_iter().enumerate() {
        world.apply(peer, &travel);
        assert!(world.is_cutscene_pending(index));
        let arrived = (0..200).any(|_| {
            world.wait_for_act_builds();
            step(&mut world);
            world.client_act(index) == 1 && world.game.clients[index].connection_state == STATE_IN_GAME
        });
        assert!(arrived, "player {index} did not reach Lut Gholein");
    }
    world.apply(seller, &finished);
    assert!(!world.is_trade_busy(0));
    assert!(world.is_cutscene_pending(1));
    for peer in [seller, buyer] {
        world.flush(peer, false);
    }

    // A pending initiator is silent. A pending target is named only to the requester.
    let from_buyer = ClientMessage::PickupItem(c2s::PickupItem { unit_type: 0, unit_id: 1, to_cursor: 0 }).encode();
    let from_seller = ClientMessage::Interact(c2s::Interact { unit_type: 0, unit_id: 2 }).encode();
    world.apply(buyer, &from_buyer);
    assert!(world.flush(seller, false).is_empty());
    assert!(world.flush(buyer, false).is_empty());
    world.apply(seller, &from_seller);
    let ServerMessage::GameEvent(message) = ServerMessage::decode(&world.flush(seller, false).concat()).unwrap() else {
        panic!("expected a busy event");
    };
    let event = GameEvent::parse(&message);
    assert_eq!(event.event_type(), 8);
    assert_eq!(event.text().as_deref(), Some("Buyer"));
    assert!(world.flush(buyer, false).is_empty());
    for index in 0..2 {
        assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(index).interact, None);
    }

    world.apply(buyer, &finished);
    world.apply(buyer, &from_buyer);
    for (peer, action) in [(buyer, 0), (seller, 1)] {
        assert_eq!(world.flush(peer, false).concat(), ServerMessage::TradeAction(s2c::TradeAction { action }).encode());
    }
}

/// Gheed offers trade and gambling but has no action for menu 0. The greeting stays open.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gheed_menu_zero_leaves_the_greeting_open_without_a_reply() {
    const GHEED: i32 = 0x93;
    let (mut world, [player, observer]) = two_players();
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let guid = world.spawn_quest_monster(GHEED, room, x + 3, y).expect("Gheed in town");
    let npc = world.area.npc_view(guid).unwrap();
    assert_eq!(npc.class, GHEED);
    assert!(npc.interacts && npc.has_ai);

    world.apply(player, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: guid }).encode());
    world.apply(player, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: guid }).encode());
    let session = |world: &LiveWorld| world.area.quests().unwrap().npc_session_state(guid, 0);
    assert_eq!(session(&world), Some(1));
    assert!(!world.flush(player, false).is_empty(), "the greeting reached the player");
    world.flush(observer, false);

    let menu = |action| ClientMessage::NpcTrade(c2s::NpcTrade { action, npc_id: guid, item_id: 0 }).encode();
    world.apply(player, &menu(0));
    assert!(!world.npc.has_shop_updates());
    for peer in [player, observer] {
        let sent = world.flush(peer, false);
        assert!(sent.is_empty(), "unexpected menu reply to {peer:?}: {sent:02x?}");
    }
    assert_eq!(session(&world), Some(1));
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).interact, Some((1, guid)));
    let vendor = world.npc.control.npc(GHEED).unwrap();
    assert!(!vendor.trading && !vendor.store_filled && vendor.proxies.is_empty());

    // The same target and range must admit a trade request.
    world.apply(player, &menu(1));
    assert_eq!(session(&world), Some(2));
    assert!(world.npc.control.npc(GHEED).unwrap().trading);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn npc_menu_rejects_an_in_range_vendor_in_another_act_before_rolling_stock() {
    const GHEED: i32 = 0x93;
    let (mut world, [player, _]) = two_players();
    world.ensure_act(1).unwrap();
    let other_room = world.act_slot(1).room_base;
    assert_eq!(world.area.st.map.room_act(other_room), 1);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let guid = world.spawn_quest_monster(GHEED, room, x + 3, y).expect("Gheed in town");
    world.apply(player, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: guid }).encode());
    let session = |world: &LiveWorld| world.area.quests().unwrap().npc_session_state(guid, 0);

    // Keep the coordinates fixed so only the act distinguishes the requests.
    let slot = world.area.st.units.iter().position(|u| u.guid == guid && u.class_id == GHEED).unwrap();
    let original = world.area.st.units[slot].room.replace(other_room as u32);
    let greet = ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: guid }).encode();
    world.apply(player, &greet);
    assert_eq!(session(&world), Some(0));
    world.area.st.units[slot].room = original;
    world.apply(player, &greet);
    assert_eq!(session(&world), Some(1));
    world.flush(player, false);

    world.area.st.units[slot].room = Some(other_room as u32);
    let before = world.rng.npc_control().clone();
    let trade = ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id: guid, item_id: 0 }).encode();
    world.apply(player, &trade);
    assert!(!world.npc.has_shop_updates());
    assert!(world.flush(player, false).is_empty());
    assert_eq!(session(&world), Some(1));
    assert_eq!(*world.rng.npc_control(), before);
    let vendor = world.npc.control.npc(GHEED).unwrap();
    assert!(!vendor.trading && !vendor.store_filled && vendor.items.is_empty());

    world.area.st.units[slot].room = original;
    world.apply(player, &trade);
    assert_eq!(session(&world), Some(2));
    assert!(world.npc.control.npc(GHEED).unwrap().store_filled);
    assert_ne!(*world.rng.npc_control(), before);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shared_purchase_precedes_same_frame_shop_open_for_both_traders() {
    check_shared_shop_purchase(true);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shared_shop_open_preserves_the_offer_on_same_frame_purchase_for_both_traders() {
    check_shared_shop_purchase(false);
}

fn shop(world: &mut LiveWorld, peer: Peer) -> Vec<(u8, u32, Vec<u8>)> {
    use super::{ServerMessage, itemtail_tests::messages};

    messages(world, peer)
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::ItemWorld(item) if matches!(item.action, 0x0B | 0x0C) => Some((item.action, item.item_id, item.bits)),
            _ => None,
        })
        .collect()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gamble_refresh_replays_each_traders_removals_after_the_remaining_offers() {
    let mut first = player(1, b"First", 0);
    let mut second = player(2, b"Second", 0);
    first.gold_bank = 100_000;
    second.gold_bank = 100_000;
    let (mut world, peers) = admit_pair(first, second, crate::world::generated::COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(0x93, room, x + 3, y).expect("Gheed in town");
    let npc = world.area.npc_view(npc_id).unwrap();
    world.with_frame_state(|s, a, g| super::relocate(s, a, g, 1, npc.room.unwrap() as usize, [npc.pos.0, npc.pos.1 + 3])).unwrap().unwrap();
    step(&mut world);
    let open = |world: &mut LiveWorld, peer| {
        world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
        world.apply(peer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
        world.apply(peer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 2, npc_id, item_id: 0 }).encode());
    };
    let cancel = ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: 1, unit_id: npc_id }).encode();
    for peer in peers {
        open(&mut world, peer);
    }
    step(&mut world);
    let offers = peers.map(|peer| shop(&mut world, peer));
    let mut removals = [Vec::new(), Vec::new()];
    for (index, peer) in peers.into_iter().enumerate() {
        let other = 1 - index;
        let rows = &offers[index];
        assert!(rows.len() > 1 && rows.iter().all(|row| row.0 == 0x0B));
        let item_id = rows[0].1;
        let buy = c2s::NpcBuy { npc_id, item_id, transaction_type: 2, ..Default::default() };
        world.apply(peer, &ClientMessage::NpcBuy(buy).encode());
        step(&mut world);
        removals[index] = shop(&mut world, peer);
        assert!(matches!(removals[index].as_slice(), [(0x0C, id, _)] if *id == item_id));
        assert_eq!(shop(&mut world, peers[other]), removals[other]);

        step(&mut world);
        for trader in peers {
            assert!(shop(&mut world, trader).is_empty());
        }

        // The other trader keeps the private inventory alive across the cancellation.
        world.apply(peer, &cancel);
        step(&mut world);
        for trader in peers {
            assert!(shop(&mut world, trader).is_empty());
        }
        open(&mut world, peer);
        step(&mut world);
        let mut expected = rows[1..].to_vec();
        expected.extend_from_slice(&removals[index]);
        assert_eq!(shop(&mut world, peer), expected);
        assert_eq!(shop(&mut world, peers[other]), removals[other]);
    }

    // The last trader to close gets a new inventory with no retained removals.
    for peer in peers {
        world.apply(peer, &cancel);
    }
    step(&mut world);
    open(&mut world, peers[1]);
    step(&mut world);
    let fresh = shop(&mut world, peers[1]);
    assert!(!fresh.is_empty() && fresh.iter().all(|row| row.0 == 0x0B));
    assert!(shop(&mut world, peers[0]).is_empty());
}

fn check_shared_shop_purchase(buy_first: bool) {
    use super::relocate;
    use crate::item::{cube::FLAG_MAGICAL, generate::{PAGE_NONE, mode}, serialize::serialize_item, tables::item_type};

    const CHARSI: i32 = 0x9a;
    let mut hero = player(1, b"Buyer", 10_000);
    hero.gold_bank = 100_000;
    let (mut world, [buyer, visitor]) = admit_pair(hero, player(2, b"Visitor", 0), crate::world::generated::COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(CHARSI, room, x + 3, y).expect("Charsi in town");
    let npc = world.area.npc_view(npc_id).unwrap();
    world.with_frame_state(|s, a, g| relocate(s, a, g, 1, npc.room.unwrap() as usize, [npc.pos.0, npc.pos.1 + 3])).unwrap().unwrap();
    step(&mut world);
    for (index, peer) in [buyer, visitor].into_iter().enumerate() {
        world.flush(peer, false);
        world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
        world.apply(peer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
        assert_eq!(world.area.quests().unwrap().npc_session_state(npc_id, index), Some(1));
    }
    let trade = ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id, item_id: 0 }).encode();
    world.apply(buyer, &trade);
    step(&mut world);
    let mut expected = shop(&mut world, buyer);
    assert!(shop(&mut world, visitor).is_empty());
    let tables = &world.area.st.loot.as_ref().unwrap().data.tables;
    let vendor = world.npc.control.npc(CHARSI).unwrap();
    let mut item = vendor.items.iter().find(|i| tables.is_a(i.class_id, item_type::ANY_ARMOR)).expect("armor for sale").clone();
    let item_id = item.guid;
    let row = expected.iter().position(|&(action, guid, _)| action == 0x0B && guid == item_id).unwrap();
    assert!(expected.len() > 1);
    item.mode = mode::CURSOR;
    item.flags |= FLAG_MAGICAL;
    if buy_first {
        expected.remove(row);
        expected.insert(0, (0x0C, item_id, serialize_item(tables, &item, 0).unwrap()));
    } else {
        item.page = PAGE_NONE;
        expected[row].2 = serialize_item(tables, &item, 0).unwrap();
    }

    // Both commands reach the vendor before either client receives the next inventory update.
    let buy = ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id, ..Default::default() }).encode();
    if buy_first {
        world.apply(buyer, &buy);
        world.apply(visitor, &trade);
    } else {
        world.apply(visitor, &trade);
        world.apply(buyer, &buy);
    }
    assert!(!world.npc.control.npc(CHARSI).unwrap().items.iter().any(|i| i.guid == item_id));
    step(&mut world);
    for peer in [buyer, visitor] {
        assert_eq!(shop(&mut world, peer), expected, "{peer:?}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn repairing_selling_and_buying_equipment_preserve_the_wearers_life_fraction() {
    use crate::{
        item::{generate::{PAGE_NONE, mode, stat as item_stat}, item_save_replenish_tests::make_item},
        monster::live::stat,
        npc::store,
    };

    const CHARSI: i32 = 0x9a;
    let mut hero = player(1, b"Mender", 9000);
    hero.client.unit.as_mut().unwrap().hitpoints = 25 << 8;
    let (mut world, [owner, _]) = admit_pair(hero, player(2, b"Watcher", 0), crate::world::generated::COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(CHARSI, room, x + 3, y).unwrap();
    let loot = world.area.st.loot.as_mut().unwrap();
    let data = std::sync::Arc::clone(&loot.data);
    let item_id = 5701;
    let mut cap = make_item(&data.tables, item_id, b"cap ", mode::EQUIPMENT, PAGE_NONE, 1);
    cap.pos = (1, 0);
    cap.set(item_stat::MAXDURABILITY, 12);
    cap.set(item_stat::DURABILITY, 0);
    cap.set(stat::MAXHP, 30 << 8);
    cap.flags |= store::FLAG_BROKEN;
    let class = cap.class_id;
    loot.inventory(0).items.push(cap);
    let mut stock = store::create_from_template(loot, &data.tables, &store::template_context(class, 2, 1, true, 0, CHARSI)).unwrap();
    stock.set(stat::MAXHP, 20 << 8);
    let vendor = world.npc.control.npc(CHARSI).unwrap();
    let stock_id = store::stock_item(&data.tables, vendor, stock).unwrap();
    vendor.store_filled = true;

    let check = |world: &LiveWorld, life, maximum| {
        let player = &world.area.st.units[world.player_unit_id(0).unwrap() as usize];
        let vitals = world.game.clients[0].unit.unwrap();
        assert_eq!((player.stat(stat::HITPOINTS), player.stat(stat::MAXHP)), (life << 8, maximum << 8));
        assert_eq!((vitals.hitpoints, vitals.max_life), (life << 8, maximum << 8));
        assert_eq!(player.base_stats()[&stat::MAXHP], 50 << 8);
    };
    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(owner, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(owner, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id, item_id: 0 }).encode());
    step(&mut world);
    check(&world, 25, 50);
    world.apply(owner, &ClientMessage::Repair(c2s::Repair { npc_id, item_id, ..Default::default() }).encode());
    check(&world, 40, 80);
    step(&mut world);
    check(&world, 40, 80);
    let sale = c2s::NpcSell { npc_id, item_id, item_mode: u16::from(mode::EQUIPMENT), ..Default::default() };
    world.apply(owner, &ClientMessage::NpcSell(sale).encode());
    check(&world, 25, 50);
    world.apply(owner, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id: stock_id, ..Default::default() }).encode());
    check(&world, 35, 70);
    step(&mut world);
    check(&world, 35, 70);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn purchased_sword_equips_at_the_right_arm_cell() {
    use crate::{item::generate::flag, npc::store};
    use d2_items::items::{BodyLoc, ItemAction, ItemLocation, decode_item_packet};

    const CHARSI: i32 = 0x9a;
    let (mut world, [buyer, _]) = two_players();
    let (player, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(CHARSI, room, x + 3, y).unwrap();
    let loot = world.area.st.loot.as_mut().unwrap();
    let data = std::sync::Arc::clone(&loot.data);
    let class = data.tables.class_from_code(u32::from_le_bytes(*b"ssd ")).unwrap();
    let sword = store::create_from_template(loot, &data.tables, &store::template_context(class, 2, 1, true, 0, CHARSI)).unwrap();
    let vendor = world.npc.control.npc(CHARSI).unwrap();
    let item_id = store::stock_item(&data.tables, vendor, sword).unwrap();
    vendor.store_filled = true;

    world.apply(buyer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(buyer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(buyer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id, item_id: 0 }).encode());
    step(&mut world);
    world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id, ..Default::default() }).encode());

    let packets = world.area.st.loot.as_mut().unwrap().updated_item_packets(0, player);
    let [packet] = packets.as_slice() else { panic!("expected one purchased item") };
    let (equip, _) = decode_item_packet(packet).unwrap().unwrap();
    assert_eq!(equip.action, ItemAction::Equip);
    assert_eq!(equip.item.location, Some(ItemLocation::Stored { body_loc: BodyLoc::RightArm, x: 4, y: 0, page: None }));
    assert_eq!(equip.item.flags.unwrap().0 & (store::FLAG_BOUGHT | flag::RELOAD), store::FLAG_BOUGHT);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn purchased_ammunition_equips_only_beside_a_matching_weapon() {
    use crate::item::{equip::body, generate::{mode, stat}, pickup::PAGE_INVENTORY, stack};
    use crate::npc::store;

    const CHARSI: i32 = 0x9a;
    let mut hero = player(1, b"Archer", 10_000);
    hero.dexterity = 40;
    let (mut world, [buyer, _]) = admit_pair(hero, player(2, b"Visitor", 0), crate::world::generated::COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(CHARSI, room, x + 3, y).unwrap();
    world.apply(buyer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(buyer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(buyer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id, item_id: 0 }).encode());
    step(&mut world);

    let loot = world.area.st.loot.as_mut().unwrap();
    let initial = loot.inventory(0).clone();
    let data = std::sync::Arc::clone(&loot.data);
    let t = &data.tables;
    let vendor = world.npc.control.npc(CHARSI).unwrap();
    let [arrows, bolts] = [*b"aqv ", *b"cqv "].map(|code| {
        let class = t.class_from_code(u32::from_le_bytes(code)).unwrap();
        vendor.items.iter().find(|item| item.class_id == class).expect("quiver for sale").guid
    });
    let buy = |world: &mut LiveWorld, item_id, multibuy| {
        world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id, multibuy, ..Default::default() }).encode());
    };
    for (weapon, arm, ammo, slot) in [
        (None, 0, arrows, None),
        (Some(*b"ssd "), body::RIGHT_ARM, bolts, None),
        (Some(*b"sbw "), body::RIGHT_ARM, bolts, None),
        (Some(*b"lxb "), body::LEFT_ARM, arrows, None),
        (Some(*b"sbw "), body::RIGHT_ARM, arrows, Some(body::LEFT_ARM)),
        (Some(*b"lxb "), body::LEFT_ARM, bolts, Some(body::RIGHT_ARM)),
    ] {
        let loot = world.area.st.loot.as_mut().unwrap();
        *loot.inventory(0) = initial.clone();
        if let Some(code) = weapon {
            let class = t.class_from_code(u32::from_le_bytes(code)).unwrap();
            let mut item = store::create_from_template(loot, t, &store::template_context(class, 2, 1, true, 0, CHARSI)).unwrap();
            item.place_on_body(arm);
            loot.inventory(0).primary_weapon = Some(item.guid);
            loot.inventory(0).items.push(item);
        }
        buy(&mut world, ammo, false);
        let items = &mut world.area.st.loot.as_mut().unwrap().inventory(0).items;
        assert_eq!(items.len(), usize::from(weapon.is_some()) + 1);
        let quiver = items.last_mut().unwrap();
        let Some(slot) = slot else {
            assert_eq!((quiver.mode, quiver.page), (mode::CONTAINER, PAGE_INVENTORY));
            continue;
        };
        assert_eq!((quiver.mode, quiver.body_loc, quiver.pos), (mode::EQUIPMENT, slot, (i32::from(slot), 0)));

        // A normal purchase leaves a partial quiver alone. Shift-buy refills it in place.
        let guid = quiver.guid;
        let max = stack::max_stack(t, quiver);
        quiver.set(stat::QUANTITY, max - 1);
        buy(&mut world, ammo, false);
        let items = &world.area.st.loot.as_mut().unwrap().inventory(0).items;
        assert_eq!(items.len(), 3);
        assert_eq!((items[2].mode, items[2].page), (mode::CONTAINER, PAGE_INVENTORY));
        assert_eq!(items[1].stat(stat::QUANTITY), max - 1);
        buy(&mut world, ammo, true);
        let items = &world.area.st.loot.as_mut().unwrap().inventory(0).items;
        assert_eq!(items.len(), 3);
        assert_eq!((items[1].guid, items[1].body_loc, items[1].stat(stat::QUANTITY)), (guid, slot, max));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn purchased_scrolls_into_belt_and_inventory_update_skills_and_flush_direct_packets() {
    use super::itemtail_tests::messages;
    use crate::item::{
        equip::body,
        generate::{PAGE_NONE, flag, mode},
        pickup::PAGE_INVENTORY,
        stack,
    };
    use crate::npc::store;
    use d2_items::items::{ItemAction, ItemLocation, decode_item_packet};

    const AKARA: i32 = 0x94;
    let mut hero = player(1, b"Scroller", 10_000);
    hero.strength = 40;
    let (mut world, [buyer, _]) = admit_pair(hero, player(2, b"Visitor", 0), crate::world::generated::COMMITTED_MAP_SEED);
    let (player_guid, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(AKARA, room, x + 3, y).unwrap();
    world.apply(buyer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(buyer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(buyer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id, item_id: 0 }).encode());
    step(&mut world);

    // Equip a 3-row belt (12 boxes) and seed row 0 with one Town Portal scroll and one Identify
    // scroll. Mark the Identify scroll with FLAG_CURSOR to verify 0x3F is flushed first.
    let (tp_skill, id_skill, cursor_guid, tsc_shop, isc_shop, hp1_shop) = {
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);
        let t = &data.tables;
        let make = |loot: &mut crate::item::ground::Loot, code: [u8; 4]| {
            let class = t.class_from_code(u32::from_le_bytes(code)).unwrap();
            store::create_from_template(loot, t, &store::template_context(class, 2, 1, true, 0, AKARA)).unwrap()
        };
        let mut belt = make(loot, *b"mbl ");
        belt.place_on_body(body::BELT);
        let mut tsc0 = make(loot, *b"tsc ");
        tsc0.mode = mode::BELT;
        tsc0.page = PAGE_NONE;
        tsc0.pos = (0, 0);
        let mut isc1 = make(loot, *b"isc ");
        isc1.mode = mode::BELT;
        isc1.page = PAGE_NONE;
        isc1.pos = (1, 0);
        isc1.flags |= flag::CURSOR;
        let tp_skill = stack::item_skill_id(t, &tsc0);
        let id_skill = stack::item_skill_id(t, &isc1);
        let cursor_guid = isc1.guid;
        let inv = loot.inventory(0);
        inv.items.clear();
        inv.items.extend([belt, tsc0, isc1]);
        inv.skills.retain(|&(id, _)| id != tp_skill && id != id_skill);
        inv.skills.extend([(tp_skill, 1), (id_skill, 1)]);
        inv.direct.clear();

        let vendor = world.npc.control.npc(AKARA).unwrap();
        let find_shop = |code: [u8; 4]| {
            let class = t.class_from_code(u32::from_le_bytes(code)).unwrap();
            vendor.items.iter().find(|i| i.class_id == class).expect("Akara stocks item").guid
        };
        (tp_skill, id_skill, cursor_guid, find_shop(*b"tsc "), find_shop(*b"isc "), find_shop(*b"hp1 "))
    };
    world.flush(buyer, false);

    // 1. Single buy of Town Portal scroll into belt slot 4: sends 0x3F, then 0x22 (qty 2), then 0x2A.
    let bought_guid = |msg: &super::ServerMessage| match msg {
        super::ServerMessage::NpcTransaction(tx) if tx.transaction_type == 4 && tx.result == 0 => tx.unit_id,
        other => panic!("expected bought 0x2A, got {other:?}"),
    };
    world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id: tsc_shop, ..Default::default() }).encode());
    let immediate = messages(&mut world, buyer);
    assert_eq!(immediate.len(), 3, "{immediate:?}");
    assert_eq!(immediate[0].encode(), stack::clear_spell_icon(cursor_guid));
    assert_eq!(immediate[1].encode(), stack::update_item_skill(0, player_guid, tp_skill, 2));
    let bought_tsc = bought_guid(&immediate[2]);
    {
        let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
        assert!(inv.direct.is_empty());
        assert_eq!(inv.items.iter().find(|i| i.guid == cursor_guid).unwrap().flags & flag::CURSOR, 0);
        let placed = inv.items.iter().find(|i| i.guid == bought_tsc).unwrap();
        assert_eq!((placed.mode, placed.page, placed.pos, placed.body_loc), (mode::BELT, PAGE_NONE, (4, 0), 0));
        assert!(inv.skills.contains(&(tp_skill, 2)), "{:?}", inv.skills);
    }
    step(&mut world);
    let belt_put: Vec<_> = messages(&mut world, buyer)
        .into_iter()
        .filter_map(|m| decode_item_packet(&m.encode()).ok().flatten())
        .filter(|(p, _)| p.item_id == bought_tsc)
        .collect();
    assert_eq!(belt_put.len(), 1);
    assert_eq!(belt_put[0].0.action, ItemAction::PutInBelt);
    assert!(matches!(belt_put[0].0.item.location, Some(ItemLocation::Stored { x: 4, y: 0, page: None, .. })), "{:?}", belt_put[0].0);

    // 2. Shift-buy of Identify scroll fills remaining column slots 5 and 9, interleaving 0x22 and 0x2A.
    world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id: isc_shop, multibuy: true, ..Default::default() }).encode());
    let immediate = messages(&mut world, buyer);
    assert_eq!(immediate.len(), 4, "{immediate:?}");
    assert_eq!(immediate[0].encode(), stack::update_item_skill(0, player_guid, id_skill, 2));
    let isc_a = bought_guid(&immediate[1]);
    assert_eq!(immediate[2].encode(), stack::update_item_skill(0, player_guid, id_skill, 3));
    let isc_b = bought_guid(&immediate[3]);
    {
        let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
        assert!(inv.direct.is_empty());
        assert_eq!(inv.items.iter().find(|i| i.guid == isc_a).unwrap().pos, (5, 0));
        assert_eq!(inv.items.iter().find(|i| i.guid == isc_b).unwrap().pos, (9, 0));
        assert!(inv.skills.contains(&(id_skill, 3)), "{:?}", inv.skills);
    }
    step(&mut world);
    world.flush(buyer, false);

    // 3. Non-scroll potion into belt behaves identically: no 0x22, skills unchanged.
    let skills_before = world.area.st.loot.as_mut().unwrap().inventory(0).skills.clone();
    world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id: hp1_shop, ..Default::default() }).encode());
    let immediate = messages(&mut world, buyer);
    assert_eq!(immediate.len(), 1, "{immediate:?}");
    let hp_guid = bought_guid(&immediate[0]);
    {
        let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
        assert!(inv.direct.is_empty());
        assert_eq!(inv.skills, skills_before);
        let hp = inv.items.iter().find(|i| i.guid == hp_guid).unwrap();
        assert_eq!((hp.mode, hp.page, hp.pos), (mode::BELT, PAGE_NONE, (2, 0)));
    }
    step(&mut world);
    world.flush(buyer, false);

    // 4. Fill slot 8 with a Town Portal scroll (qty 3), then buy one more into inventory (qty 4)
    //    and verify 0x22 is flushed immediately before 0x2A on the inventory path too.
    world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id: tsc_shop, ..Default::default() }).encode());
    step(&mut world);
    world.flush(buyer, false);
    world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id: tsc_shop, ..Default::default() }).encode());
    let immediate = messages(&mut world, buyer);
    assert_eq!(immediate.len(), 2, "{immediate:?}");
    assert_eq!(immediate[0].encode(), stack::update_item_skill(0, player_guid, tp_skill, 4));
    let inv_tsc = bought_guid(&immediate[1]);
    let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
    assert!(inv.direct.is_empty());
    assert!(inv.skills.contains(&(tp_skill, 4)), "{:?}", inv.skills);
    let placed = inv.items.iter().find(|i| i.guid == inv_tsc).unwrap();
    assert_eq!((placed.mode, placed.page), (mode::CONTAINER, PAGE_INVENTORY));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn purchased_auto_equipped_weapon_clears_cursor_icon_before_0x2a_and_syncs_arms() {
    use super::itemtail_tests::messages;
    use crate::item::{
        equip::body,
        generate::{flag, mode},
        pickup::PAGE_INVENTORY,
        stack,
    };
    use crate::npc::store;

    const CHARSI: i32 = 0x9a;
    let (mut world, [buyer, _]) = two_players();
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(CHARSI, room, x + 3, y).unwrap();
    let (item_id, cursor_guid) = {
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);
        let t = &data.tables;
        let sword_class = t.class_from_code(u32::from_le_bytes(*b"ssd ")).unwrap();
        let sword = store::create_from_template(loot, t, &store::template_context(sword_class, 2, 1, true, 0, CHARSI)).unwrap();
        let scroll_class = t.class_from_code(u32::from_le_bytes(*b"isc ")).unwrap();
        let mut scroll = store::create_from_template(loot, t, &store::template_context(scroll_class, 2, 1, true, 0, CHARSI)).unwrap();
        scroll.mode = mode::CONTAINER;
        scroll.page = PAGE_INVENTORY;
        scroll.pos = (0, 0);
        scroll.flags |= flag::CURSOR;
        let cursor_guid = scroll.guid;
        loot.inventory(0).items.push(scroll);
        let vendor = world.npc.control.npc(CHARSI).unwrap();
        let item_id = store::stock_item(t, vendor, sword).unwrap();
        vendor.store_filled = true;
        (item_id, cursor_guid)
    };

    world.apply(buyer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(buyer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(buyer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id, item_id: 0 }).encode());
    step(&mut world);
    world.flush(buyer, false);

    world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id, ..Default::default() }).encode());
    let immediate = messages(&mut world, buyer);
    assert_eq!(immediate.len(), 2, "{immediate:?}");
    assert_eq!(immediate[0].encode(), stack::clear_spell_icon(cursor_guid));
    let super::ServerMessage::NpcTransaction(tx) = &immediate[1] else { panic!("expected 0x2A, got {:?}", immediate[1]) };
    assert_eq!((tx.transaction_type, tx.result), (4, 0));
    let sword_guid = tx.unit_id;
    let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!(inv.items.iter().find(|i| i.guid == cursor_guid).unwrap().flags & flag::CURSOR, 0);
    let equipped = inv.items.iter().find(|i| i.guid == sword_guid).unwrap();
    assert_eq!((equipped.mode, equipped.body_loc), (mode::EQUIPMENT, body::RIGHT_ARM));
    let unit = world.player_unit_id(0).unwrap();
    assert_eq!(world.area.st.combat.arms[&unit].weapon.as_ref().map(|w| w.guid), Some(sword_guid));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shop_inventory_keeps_its_room_link_between_monsters_and_the_buyer() {
    use super::{ServerMessage, itemtail_tests::messages};
    use crate::item::tables::item_type;

    const CHARSI: i32 = 0x9a;
    let mut hero = player(1, b"Buyer", 10_000);
    hero.gold_bank = 100_000;
    let (mut world, [buyer, observer]) = admit_pair(hero, player(2, b"Visitor", 0), crate::world::generated::COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(CHARSI, room, x + 3, y).unwrap();
    assert_eq!(world.area.npc_view(npc_id).unwrap().room, room);
    step(&mut world);
    world.apply(buyer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(buyer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
    let trade = ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id, item_id: 0 }).encode();
    let spawn = |world: &mut LiveWorld| {
        let guid = world.spawn_quest_monster(5, room, x, y).unwrap();
        assert_eq!(world.area.npc_view(guid).unwrap().room, room);
        let unit = world.area.with_ctx(|ctx| ctx.find_monster(guid)).unwrap();
        world.area.timers.remove_unit(TimerFamily::Monster, &unit);
        guid
    };

    // Both updates are in one occupied room. Opening the shop links it after the spawn.
    let earlier = spawn(&mut world);
    world.apply(buyer, &trade);
    step(&mut world);
    let sent = messages(&mut world, buyer);
    let stock = sent.iter().rposition(|m| matches!(m, ServerMessage::ItemWorld(i) if i.action == 0x0B)).unwrap();
    let assignment = sent.iter().position(|m| matches!(m, ServerMessage::AssignNpc(n) if n.unit_id == earlier)).unwrap();
    assert!(stock < assignment);
    world.flush(observer, false);

    // Placement links the buyer, removal links the vendor, then a later spawn
    // prepends itself. Reopening the shop must keep the original vendor link.
    let tables = &world.area.st.loot.as_ref().unwrap().data.tables;
    let vendor = world.npc.control.npc(CHARSI).unwrap();
    let item_id = vendor.items.iter().find(|i| tables.is_a(i.class_id, item_type::ANY_ARMOR)).unwrap().guid;
    world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id, ..Default::default() }).encode());
    let later = spawn(&mut world);
    world.apply(buyer, &trade);
    step(&mut world);
    let order: Vec<_> = messages(&mut world, buyer).into_iter().filter_map(|m| match m {
        ServerMessage::AssignNpc(n) if n.unit_id == later => Some("spawn"),
        ServerMessage::ItemWorld(i) if i.action == 0x0C && i.item_id == item_id => Some("removal"),
        ServerMessage::Relator1(u) if u.unit_type == 0 && u.unit_id == 1 => Some("buyer"),
        _ => None,
    }).collect();
    assert_eq!(order, ["spawn", "removal", "buyer"]);
    assert!(!messages(&mut world, observer).iter().any(|m| matches!(m, ServerMessage::ItemWorld(i) if matches!(i.action, 0x0B | 0x0C))));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gamble_purchase_sends_private_removal_at_the_vendor_room_update() {
    use super::{ServerMessage, itemtail_tests::decode_messages, relocate};
    use crate::item::serialize::action;

    const GHEED: i32 = 0x93;
    let mut hero = player(1, b"Buyer", 9_000);
    hero.gold_bank = 200_000;
    let (mut world, [buyer, visitor]) = admit_pair(hero, player(2, b"Visitor", 0), crate::world::generated::COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(GHEED, room, x + 3, y).unwrap();
    let npc = world.area.npc_view(npc_id).unwrap();
    assert_eq!(npc.room, room);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room.unwrap() as usize, [npc.pos.0, npc.pos.1 + 3])).unwrap().unwrap();
    step(&mut world);
    for peer in [buyer, visitor] {
        world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
        world.apply(peer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
        world.apply(peer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 2, npc_id, item_id: 0 }).encode());
    }
    step(&mut world);
    for peer in [buyer, visitor] {
        world.flush(peer, false);
    }
    let vendor = world.npc.control.npc(GHEED).unwrap();
    let ring = vendor.proxy(1).unwrap().items[0].guid;
    assert_ne!(ring, vendor.proxy(2).unwrap().items[0].guid);

    // The next flush will include the carried balance in the regular status pass.
    world.game.clients[0].basics.gold = 9_000;
    world.game.clients[0].room_ticker = 9;
    world.apply(buyer, &ClientMessage::NpcBuy(c2s::NpcBuy {
        npc_id, item_id: ring, transaction_type: 2, cost: 50_000, ..Default::default()
    }).encode());
    let bought = world.area.st.loot.as_mut().unwrap().inventory(0).items.last().expect("purchased ring").guid;
    assert_ne!(bought, ring);
    step(&mut world);
    let mut events = |peer| {
        decode_messages(world.flush(peer, true)).into_iter().filter_map(|m| match m {
            ServerMessage::NpcTransaction(t) => {
                assert_eq!((t.transaction_type, t.result, t.gold), (4, 0, 0));
                Some(("purchase", t.unit_id))
            }
            ServerMessage::ItemWorld(i) if i.action == 0x0C => Some(("removal", i.item_id)),
            ServerMessage::ItemWorld(i) if i.action == action::PUT_IN_CONTAINER => Some(("stored", i.item_id)),
            ServerMessage::Relator1(u) if u.unit_type == 0 => Some(("modifiers", u.unit_id)),
            ServerMessage::Relator2(u) if u.unit_type == 0 => Some(("requirements", u.unit_id)),
            ServerMessage::StatDword(s) if s.stat == 15 => Some(("stash", s.value as u32)),
            ServerMessage::StatByte(s) if s.stat == 14 => Some(("carried", s.value as u32)),
            _ => None,
        }).collect::<Vec<_>>()
    };
    assert_eq!(events(buyer), [
        ("purchase", bought), ("removal", ring), ("stored", bought), ("modifiers", 1),
        ("requirements", 1), ("stash", 159_000), ("carried", 0),
    ]);
    assert_eq!(events(visitor), [("modifiers", 1), ("requirements", 1)]);
}

/// Hold the game frame fixed across the fill, town departures and pending refill.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn npc_store_refresh_uses_host_ticks_on_departure_and_refill() {
    const GHEED: i32 = 0x93;
    let (mut world, [player, _]) = two_players();
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let guid = world.spawn_quest_monster(GHEED, room, x + 3, y).expect("Gheed in town");
    let trade = ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id: guid, item_id: 0 }).encode();
    let stock = |world: &mut LiveWorld| {
        let npc = world.npc.control.npc(GHEED).unwrap();
        assert!(npc.store_filled);
        (npc.last_tick, npc.refill_pending)
    };

    world.area.st.ai.history_tick_ms = Some(123);
    world.apply(player, &trade);
    assert_eq!(stock(&mut world), (123, false));

    world.area.st.ai.history_tick_ms = Some(240_123);
    world.npc_client_removed(1);
    assert_eq!(stock(&mut world), (123, false), "exactly four minutes");
    world.area.st.ai.history_tick_ms = Some(240_124);
    world.npc_level_changes();
    assert_eq!(stock(&mut world), (123, false), "nobody left town");
    let town = world.game.clients[1].room.take();
    world.npc_level_changes();
    assert_eq!(stock(&mut world), (240_124, true));
    world.game.clients[1].room = town;

    world.area.st.ai.history_tick_ms = Some(240_125);
    world.apply(player, &trade);
    assert_eq!(stock(&mut world), (240_124, true), "no active interaction");
    world.apply(player, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: guid }).encode());
    world.apply(player, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: guid }).encode());
    world.area.st.ai.history_tick_ms = Some(u32::MAX - 1);
    world.apply(player, &trade);
    assert_eq!(stock(&mut world), (u32::MAX - 1, false));

    // The unsigned deadline has wrapped below the current tick.
    world.area.st.ai.history_tick_ms = Some(u32::MAX);
    world.npc_client_removed(1);
    assert_eq!(stock(&mut world), (u32::MAX, true));
}

/// An unobstructed gold pile within four subtiles moves into carried gold on 0x13.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn interact_with_entity_picks_a_ground_item_to_the_inventory() {
    let (mut world, _) = two_players();
    let (_, pos, room, _) = world.area.npc_player(1).expect("the second player in the area");
    let room = room.expect("the player's room");
    let before: Vec<u32> = world.area.st.loot.as_ref().unwrap().items.iter().map(|g| g.item.guid).collect();
    let st = &mut world.area.st;
    let piles = st.loot.as_mut().unwrap().spawn_gold_piles(&mut st.map, pos, room, true, 50);
    assert_eq!(piles, vec![50]);
    let loot = world.area.st.loot.as_ref().unwrap();
    let pile = loot.items.iter().find(|g| !before.contains(&g.item.guid)).expect("the new pile");
    let (guid, at) = (pile.item.guid, pile.item.pos);
    assert!((at.0 - pos.0).abs() <= 3 && (at.1 - pos.1).abs() <= 3, "pile {at:?}, player {pos:?}");

    world.apply(Peer { identity: PeerIdentity(2), connection: ConnectionId(2) }, &interact(4, guid));
    let loot = world.area.st.loot.as_mut().unwrap();
    assert!(loot.items.iter().all(|g| g.item.guid != guid), "the pile left the ground");
    assert_eq!(loot.inventory(1).gold, 50);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_full_backpack_removes_then_refreshes_the_drop_for_both_viewers() {
    check_full_backpack_pickup(EmoteTiming::None);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_full_backpack_refusal_replaces_a_public_emote() {
    check_full_backpack_pickup(EmoteTiming::BeforePickup);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_full_backpack_refusal_blocks_a_later_emote() {
    check_full_backpack_pickup(EmoteTiming::AfterPickup);
}

enum EmoteTiming {
    None,
    BeforePickup,
    AfterPickup,
}

fn check_full_backpack_pickup(timing: EmoteTiming) {
    use super::{ServerMessage, itemtail_tests::{carried, messages}};
    use crate::item::{generate::{PAGE_NONE, mode}, pickup::PAGE_INVENTORY};
    use d2_items::items::{ItemAction, ItemLocation, decode_item_packet};

    let (mut world, [picker, dropper]) = two_players_at(false, 0);
    let loot = world.area.st.loot.as_mut().unwrap();
    let mut fillers = Vec::new();
    for y in 0..4 {
        for x in 0..10 {
            let gem = carried(loot, *b"gcv ", mode::CONTAINER, PAGE_INVENTORY, (x, y));
            fillers.push((gem.guid, gem.mode, gem.page, gem.pos));
            loot.inventory(0).items.push(gem);
        }
    }
    let rune = carried(loot, *b"r02 ", mode::CURSOR, PAGE_NONE, (0, 0));
    let item_id = rune.guid;
    loot.inventory(1).items.push(rune);
    // Drain the fixture's ground removals before the peer makes the real drop.
    step(&mut world);
    for peer in [picker, dropper] {
        world.flush(peer, false);
    }

    world.apply(dropper, &ClientMessage::DropItem(c2s::DropItem { item_id }).encode());
    let loot = world.area.st.loot.as_ref().unwrap();
    let ground = &loot.items[loot.find(item_id).expect("peer dropped the rune")];
    let (x, y) = ground.item.pos;
    let room = ground.room.unwrap() as usize;
    world.with_frame_state(|s, a, g| super::relocate(s, a, g, 0, room, [x, y])).unwrap().unwrap();

    let updates = |world: &mut LiveWorld, peer| {
        let mut items = Vec::new();
        let mut sounds = Vec::new();
        for message in messages(world, peer) {
            match &message {
                ServerMessage::RemoveUnit(p) if p.unit_type == 4 => {
                    assert_eq!(p.unit_id, item_id);
                    items.push("remove");
                }
                ServerMessage::ItemWorld(p) => {
                    assert_eq!(p.item_id, item_id);
                    let (wire, _) = decode_item_packet(&message.encode()).unwrap().unwrap();
                    assert_eq!(wire.action, ItemAction::DropToGround);
                    assert_eq!(wire.item.location, Some(ItemLocation::Ground { x: x as u16, y: y as u16 }));
                    items.push("drop");
                }
                ServerMessage::ItemOwned(_) | ServerMessage::ItemStats(_) => panic!("unexpected inventory update"),
                ServerMessage::PlaySound(p) if p.unit_type == 0 => sounds.push((p.unit_id, p.sound)),
                _ => {}
            }
        }
        (items, sounds)
    };
    step(&mut world);
    for peer in [picker, dropper] {
        assert_eq!(updates(&mut world, peer), (vec!["drop"], vec![]));
    }

    let emote = |world: &mut LiveWorld| {
        let request = ClientMessage::decode(&[0x3f, 0x19, 0x00]).unwrap();
        world.apply(picker, &request.encode());
    };
    if !matches!(timing, EmoteTiming::None) {
        // An isolated emote from this picker must reach both listeners exactly once.
        emote(&mut world);
        step(&mut world);
        for peer in [picker, dropper] {
            assert_eq!(updates(&mut world, peer), (vec![], vec![(1, 0x19)]));
        }
        step(&mut world);
        for peer in [picker, dropper] {
            assert_eq!(updates(&mut world, peer), (vec![], vec![]));
        }
    }

    // Both commands must reach the picker before either viewer receives the frame.
    if matches!(timing, EmoteTiming::BeforePickup) {
        emote(&mut world);
    }
    world.apply(picker, &ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id: item_id, to_cursor: 0 }).encode());
    if matches!(timing, EmoteTiming::AfterPickup) {
        emote(&mut world);
    }
    // The failed pickup invalidates the previously visible item before publishing it again.
    step(&mut world);
    assert_eq!(updates(&mut world, picker), (vec!["remove", "drop"], vec![(1, 23)]));
    assert_eq!(updates(&mut world, dropper), (vec!["remove", "drop"], vec![]));
    step(&mut world);
    for peer in [picker, dropper] {
        assert_eq!(updates(&mut world, peer), (vec![], vec![]));
    }

    let loot = world.area.st.loot.as_mut().unwrap();
    let carried = loot.inventory(0).items.iter().map(|i| (i.guid, i.mode, i.page, i.pos)).collect::<Vec<_>>();
    assert_eq!(carried, fillers);
    assert!(loot.inventory(1).items.is_empty());
    let runes = loot.items.iter().filter(|g| g.item.guid == item_id).map(|g| (g.item.mode, g.item.pos)).collect::<Vec<_>>();
    assert_eq!(runes, [(mode::GROUND, (x, y))]);
}

fn area_pos(world: &LiveWorld, seat: usize) -> (i32, i32) {
    world.area.st.units.iter().find(|unit| unit.client == Some(seat)).expect("the player in the area").pos
}

/// The player's position as the world's walk writes it each frame.
fn walk_pos(world: &LiveWorld, seat: usize) -> (u32, u32) {
    world.game.clients[seat].unit.expect("the player's unit").position
}

fn moving(world: &LiveWorld, seat: usize) -> Option<u32> {
    world.slots[seat].as_ref().expect("the seat").walker.moving
}

fn move_target(world: &LiveWorld, seat: usize) -> Option<(u8, u32, u32)> {
    let walker = &world.slots[seat].as_ref()?.walker;
    let act = &world.act_slot(world.client_act(seat)).world;
    let (target, room) = walker.move_target(world.game.clients[seat].guid, act, &world.area, &world.game)?;
    Some((target.kind as u8, target.id, room))
}

fn step(world: &mut LiveWorld) {
    let frame = world.game.frame + 1;
    world.frame(frame, BTreeMap::new()).unwrap();
}

/// Open a short eastbound lane so wandering town units cannot change the probe's endpoint.
fn sync_lane(world: &mut LiveWorld) -> (u32, Position) {
    let (x, y) = area_pos(world, 0);
    let st = &mut world.area.st;
    for dx in 0..=20 {
        for dy in -2..=2 {
            *st.map.cell_at_mut(x + dx, y + dy).unwrap() &= !crate::path::PLAYER_MOVE_MASK;
        }
    }
    let room = st.map.room_at(x + 8, y).unwrap() as u32;
    let item = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", (x + 8, y), room, true, None).unwrap();
    (item, Position { x: (x + 18) as u16, y: y as u16 })
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn point_skill_clicks_share_the_owner_correction_timer_with_movement() {
    use super::{ServerMessage, itemtail_tests::messages};
    use d2_gs::skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget};

    let mut hero = player(1, b"Caster", 0);
    hero.skills.push((219, 1));
    let (mut world, [owner, observer]) = admit_pair(hero, player(2, b"Viewer", 0), crate::world::generated::COMMITTED_MAP_SEED);
    let (x, y) = walk_pos(&world, 0);
    let (x, y) = (x as u16, y as u16);
    let cast = |hand, repeat, offset: u16| ClientMessage::Cast(CastCommand {
        hand, repeat, stand: false, target: CastTarget::Point { x: x + offset, y },
    }).encode();
    let corrections = |world: &mut LiveWorld, peer| messages(world, peer).into_iter().filter_map(|m| match m {
        ServerMessage::Reassign(r) => Some((r.unit_id, r.x, r.y, r.reassign)),
        _ => None,
    }).collect::<Vec<_>>();
    // The last scroll is gone. Selecting its skill still succeeds and an in-range
    // click stamps the frame before the quantity check rejects the cast.
    world.apply(owner, &ClientMessage::SelectSkill(c2s::SelectSkill { skill: 219, hand: 0, source: u32::MAX }).encode());
    assert!(messages(&mut world, owner).iter().any(|m| matches!(m, ServerMessage::SetSkill(s) if s.skill == 219)));
    for _ in 0..26 {
        step(&mut world);
    }
    world.apply(owner, &cast(CastHand::Right, CastRepeat::Press, 50));
    let outside = MoveCommand::Run(Position { x, y: y + 51 }).encode();
    world.apply(owner, &outside);
    assert!(corrections(&mut world, owner).is_empty());
    for _ in 0..25 {
        step(&mut world);
    }
    world.apply(owner, &cast(CastHand::Left, CastRepeat::Held, 51));
    assert!(corrections(&mut world, owner).is_empty());
    step(&mut world);
    for hand in [CastHand::Left, CastHand::Right] {
        for repeat in [CastRepeat::Press, CastRepeat::Held] {
            world.apply(owner, &cast(hand, repeat, 51));
            assert_eq!(corrections(&mut world, owner), [(1, x, y, 1)]);
        }
    }
    assert!(corrections(&mut world, observer).is_empty());
    world.apply(owner, &MoveCommand::Walk(Position { x, y }).encode());
    world.apply(owner, &cast(CastHand::Right, CastRepeat::Held, 51));
    assert!(corrections(&mut world, owner).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn targeted_sync_keeps_the_probe_endpoint_and_directs_corrections_to_the_right_peer() {
    use super::{CastPacket, ServerMessage, itemtail_tests::messages};
    use crate::path::COLLIDE_WALL;

    let (mut world, [owner, observer]) = two_players();
    let (item, point) = sync_lane(&mut world);
    let [x, y] = world.slots[0].as_ref().unwrap().walker.path.subtile();
    world.apply(owner, &MoveCommand::WalkToUnit { unit_type: 4, unit_id: item }.encode());
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    let target = path.target_unit.expect("walk to item");
    assert_eq!(target.id, item);
    let original = path.target;
    world.apply(owner, &MoveCommand::UpdatePlayerPos(Position { x: x + 12, y }).encode());
    assert_eq!(world.slots[0].as_ref().unwrap().walker.path.target_unit, Some(target));

    let sync = MoveCommand::UpdatePlayerPos(point).encode();
    *world.area.map_mut().cell_at_mut(point.x.into(), point.y.into()).unwrap() |= COLLIDE_WALL;
    world.apply(owner, &sync);
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.target_unit, Some(target));
    assert_eq!(path.saved_target, [point.x, point.y]);
    assert!(path.points > 0);
    let end = path.path_points[path.points as usize - 1];
    assert_ne!(end, original);
    assert_ne!(end, path.saved_target);
    assert_eq!(path.target, end);
    assert_eq!(world.game.clients[0].unit.unwrap().path_sp1, Some((end[0].into(), end[1].into())));
    let walker = &world.slots[0].as_ref().unwrap().walker;
    let (_, fallback) = walker.mode_to_others(0, &world.act_slot(0).world, &world.area, &world.game).1.unwrap();
    assert!(matches!(ServerMessage::decode(&fallback), Ok(ServerMessage::PlayerMove(m)) if [m.target_x, m.target_y] == end));
    let correction = |message: &ServerMessage| matches!(message, ServerMessage::Reassign(r) if r.unit_id == 1 && r.reassign == 0);
    let follows = |message: &ServerMessage| matches!(message,
        ServerMessage::Cast(CastPacket::ToTarget { unit_id: 1, flags: 0, target_type: 4, target_id, .. }) if *target_id == item);
    step(&mut world);
    let own = messages(&mut world, owner);
    let other = messages(&mut world, observer);
    assert!(own.iter().any(|m| correction(m) && matches!(m, ServerMessage::Reassign(r) if (r.x, r.y) == (x, y))));
    assert!(!own.iter().any(follows));
    assert!(other.iter().any(follows));
    assert!(!other.iter().any(correction));
    // At the next status evaluation, velocity uses the partial endpoint, even though
    // the nearby observer saw the item ID and the owner got a position correction.
    let client = &mut world.game.clients[0];
    let vitals = client.unit.unwrap();
    let (px, py) = (vitals.position.0 as u16, vitals.position.1 as u16);
    client.room_ticker = 20;
    client.basics.health = (vitals.hitpoints >> 8) as u16;
    client.basics.mana = (vitals.mana >> 8) as u16;
    let stamina = (vitals.stamina >> 8) as u16;
    client.basics.stamina = stamina.wrapping_add(1);
    let expected = crate::egress::writers::vitals_small(
        stamina, px, py, px.wrapping_sub(end[0]) as u8, py.wrapping_sub(end[1]) as u8,
    );
    assert!(has(&world.flush(owner, true).concat(), &expected));

    *world.area.map_mut().cell_at_mut(point.x.into(), point.y.into()).unwrap() &= !COLLIDE_WALL;
    world.apply(owner, &sync);
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.target_unit, Some(target));
    assert_eq!(path.target, [point.x, point.y]);
    assert_eq!(path.subtile(), path.target);
    assert_eq!(path.points, 0);
    step(&mut world);
    assert_eq!(moving(&world, 0), None);
    let vitals = world.game.clients[0].unit.unwrap();
    assert_eq!(vitals.path_sp1, Some(vitals.position));
    assert!(!messages(&mut world, owner).iter().any(correction));
    let other = messages(&mut world, observer);
    assert!(other.iter().any(|m| correction(m) && matches!(m, ServerMessage::Reassign(r) if (r.x, r.y) == (point.x, point.y))));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sync_warp_uses_the_active_item_approach_and_preserves_its_pending_pickup() {
    let (mut world, [owner, _]) = two_players();
    let (item, point) = sync_lane(&mut world);
    world.apply(owner, &interact(4, item));
    assert!(moving(&world, 0).is_some());
    assert_eq!(world.area.st.pending_interacts[&0].guid, item);
    world.apply(owner, &MoveCommand::UpdatePlayerPos(point).encode());
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.target_unit.unwrap().id, item);
    assert_eq!(path.target, [point.x, point.y]);
    assert_eq!(path.saved_target, path.target);
    assert_eq!(path.subtile(), path.target);
    assert_eq!(path.points, 0);
    assert_eq!(world.area.st.pending_interacts[&0].guid, item);
    assert_eq!(world.game.clients[0].unit.unwrap().path_sp1, Some((point.x.into(), point.y.into())));
}

/// The observer stays beside the old field portal while the owner changes acts.
/// Only casting again removes that pair. Both ends of the replacement are in Act II.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_dry_hills_town_portal_replaces_the_act_one_pair_and_returns_its_owner() {
    use crate::{
        item::{generate::mode, pickup::PAGE_INVENTORY},
        world::{
            generated::{LUT_GHOLEIN, TOWN_LEVEL},
            portal::{TOWN_PORTAL, UNIT_OBJECT},
        },
    };
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    const COLD_PLAINS: i32 = 3;
    const DRY_HILLS: i32 = 0x2a;

    let (mut world, [owner, observer]) = two_players();
    let cast = |world: &mut LiveWorld, field_level| {
        let loot = world.area.st.loot.as_mut().unwrap();
        let scroll = super::itemtail_tests::carried(loot, *b"tsc ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
        let item_id = scroll.guid;
        loot.inventory(0).items.push(scroll);
        let (x, y) = walk_pos(world, 0);
        world.apply(owner, &ClientMessage::UseItem(c2s::UseItem { item_id, x, y }).encode());
        let map = &world.act_slot(world.client_act(0)).world;
        let (field, Some(town)) = map.own_portals(0).expect("owner's field portal") else { panic!("missing return portal") };
        for (guid, partner, level) in [(field, town, field_level), (town, field, map.town_level)] {
            let portal = map.object(guid).unwrap();
            assert_eq!(portal.class, TOWN_PORTAL);
            assert_eq!(map.rooms[portal.room].level, level);
            assert_eq!(portal.pair, Some(partner));
            assert_eq!(portal.timer_owner, Some(world.game.clients[0].guid));
        }
        (field, town)
    };
    let enter = |world: &mut LiveWorld, guid, level| {
        // Dispatch after the approach check and let the next update change the client's room.
        world.with_frame_state(|state, area, game| super::operate_world_object(state, area, game, 0, guid)).unwrap().unwrap();
        step(world);
        let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
        assert_eq!(world.game.clients[0].room, Some(room as u32));
        assert_eq!(world.room_level(room), Some(level));
    };
    let state = |unit_id, area: i32, flags| ServerMessage::TownPortalState(s2c::TownPortalState { unit_id, area: area as u8, flags }).encode();
    let removed = |unit_id| ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_OBJECT, unit_id }).encode();

    for seat in 0..2 {
        world.host_init_level(seat, COLD_PLAINS, 0).unwrap();
    }
    step(&mut world);
    let (old_field, old_town) = cast(&mut world, COLD_PLAINS);
    step(&mut world);
    assert!(has(&world.flush(observer, false).concat(), &state(old_field, TOWN_LEVEL, 0)));
    enter(&mut world, old_field, TOWN_LEVEL);
    world.warp_to_act(0, DRY_HILLS, 0).unwrap();
    assert!((0..200).any(|_| {
        step(&mut world);
        world.game.clients[0].connection_state == STATE_IN_GAME
    }));
    let previous = &world.act_slot(0).world;
    assert_eq!(previous.own_portals(0), Some((old_field, Some(old_town))));
    assert!(previous.object(old_town).is_some());
    assert!(!has(&world.flush(observer, false).concat(), &removed(old_field)));
    world.flush(owner, false);

    let (field, town) = cast(&mut world, DRY_HILLS);
    for guid in [old_field, old_town] {
        assert!(world.act_slot(0).world.object(guid).is_none());
    }
    step(&mut world);
    assert!(has(&world.flush(observer, false).concat(), &removed(old_field)));
    assert!(has(&world.flush(owner, false).concat(), &state(field, LUT_GHOLEIN, 0)));
    enter(&mut world, field, LUT_GHOLEIN);
    assert!(has(&world.flush(owner, false).concat(), &state(town, DRY_HILLS, 3)));
    enter(&mut world, town, DRY_HILLS);
    assert_eq!(world.client_act(0), 1);
    for guid in [field, town] {
        assert!(world.act_slot(1).world.object(guid).is_none());
    }
    assert!(has(&world.flush(owner, false).concat(), &removed(town)));
}

mod summit_portals {
    use super::{ClientMessage, LiveWorld, Peer, admit_pair, c2s, player, step, walk_pos};
    use super::super::{STATE_IN_GAME, itemtail_tests::carried, operate_world_object, prepare};
    use crate::{
        item::{generate::mode, pickup::PAGE_INVENTORY},
        monster::ai::UNIT_MONSTER,
        quest::{a5q5::{self, ARREAT_SUMMIT}, int},
        world::{act45_live, generated::{COMMITTED_MAP_SEED, HARROGATH}, host, object_ops::operate},
    };

    fn summit() -> (LiveWorld, [Peer; 2]) {
        let mut players = [player(1, b"Climber", 0), player(2, b"Guide", 0)];
        for p in &mut players {
            p.act = 4;
            p.client.level = 20;
        }
        let [first, second] = players;
        let (mut world, peers) = admit_pair(first, second, COMMITTED_MAP_SEED);
        world.host_init_level(0, ARREAT_SUMMIT, 0).unwrap();
        step(&mut world);
        assert_eq!(world.room_level(world.slots[0].as_ref().unwrap().walker.path.room.unwrap()), Some(ARREAT_SUMMIT));
        (world, peers)
    }

    fn rite(world: &LiveWorld) -> &a5q5::Data {
        &world.area.quests().unwrap().quest(int::RITE).sp.a5q5
    }

    pub(super) fn read_scroll(world: &mut LiveWorld, owner: Peer) -> u32 {
        let loot = world.area.st.loot.as_mut().unwrap();
        let scroll = carried(loot, *b"tsc ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
        let item_id = scroll.guid;
        loot.inventory(0).items.push(scroll);
        let (x, y) = walk_pos(world, 0);
        world.apply(owner, &ClientMessage::UseItem(c2s::UseItem { item_id, x, y }).encode());
        item_id
    }

    fn pair(world: &LiveWorld, level: i32) -> (u32, u32) {
        let map = &world.act_slot(world.client_act(0)).world;
        let (field, Some(town)) = map.own_portals(0).expect("player portal") else { panic!("missing town end") };
        assert_eq!(map.rooms[map.object(field).unwrap().room].level, level);
        assert_eq!(map.rooms[map.object(town).unwrap().room].level, map.town_level);
        (field, town)
    }

    fn operate(world: &mut LiveWorld, guid: u32) {
        world.with_frame_state(|state, area, game| operate_world_object(state, area, game, 0, guid)).unwrap().unwrap();
    }

    fn summit_with_altar() -> (LiveWorld, [Peer; 2], u32) {
        let (mut world, peers) = summit();
        let map = &mut world.acts[4].as_mut().unwrap().world;
        world.area.map_mut().with_act_slice(map.room_base, map.rooms.len(), 4, |collision| {
            for room in 0..map.rooms.len() {
                if map.rooms[room].level == ARREAT_SUMMIT {
                    map.init_room_ex(collision, room).unwrap();
                }
            }
        });
        world.with_frame_state(prepare).unwrap().unwrap();
        let altar = world.act_slot(4).world.objects.iter().find(|o| o.shape.operate == operate::ANCIENTS_ALTAR).unwrap().guid;
        (world, peers, altar)
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn altar_removes_each_portal_once_for_viewers_of_its_room() {
        use super::super::{itemtail_tests::messages, relocate};
        use crate::world::portal::UNIT_OBJECT;
        use d2_gs::d2gs_messages::ServerMessage;

        let (mut world, [owner, guide], altar) = summit_with_altar();
        read_scroll(&mut world, owner);
        let (field, town) = pair(&world, ARREAT_SUMMIT);
        let map = &world.act_slot(4).world;
        let portal = map.object(town).unwrap();
        let (room, point) = (map.global_room(portal.room), portal.position);
        world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room, point)).unwrap().unwrap();
        step(&mut world);
        for peer in [owner, guide] {
            world.flush(peer, false);
        }

        let removals = |world: &mut LiveWorld, peer| messages(world, peer).into_iter().filter_map(|m| match m {
            ServerMessage::RemoveUnit(u) if u.unit_type == UNIT_OBJECT && [field, town].contains(&u.unit_id) => Some(u.unit_id),
            _ => None,
        }).collect::<Vec<_>>();
        operate(&mut world, altar);
        assert!(removals(&mut world, owner).is_empty());
        assert!(removals(&mut world, guide).is_empty());
        step(&mut world);
        assert_eq!(removals(&mut world, owner), [field]);
        assert_eq!(removals(&mut world, guide), [town]);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn the_altar_closes_summit_portals_and_a_new_scroll_resets_the_fight() {
        let (mut world, [owner, _], altar) = summit_with_altar();
        read_scroll(&mut world, owner);
        let (field, town) = pair(&world, ARREAT_SUMMIT);
        assert_eq!(rite(&world).resurrections, 1);
        let pending = |world: &LiveWorld, id| world.game.object_updates.iter()
            .any(|update| update.object_guid == Some(id) && !update.packets.is_empty());
        assert!(pending(&world, field));
        operate(&mut world, altar);
        assert!(!pending(&world, field) && !pending(&world, town));
        assert_eq!(rite(&world).resurrections, 0);
        assert!([field, town].iter().all(|&id| world.act_slot(4).world.object(id).is_none()));
        act45_live::npc_gossip_with_world(&mut world.acts[4].as_mut().unwrap().world, &mut world.area, &mut world.game, 0, altar, 0x4E22);
        assert!(rite(&world).fight_started && rite(&world).ancients_active);
        assert_eq!(rite(&world).statue_mode, [3; 3]);
        // Process the statue timers before any monster turns.
        world.game.frame += 20;
        host::object_timers(&mut world.acts[4].as_mut().unwrap().world, &mut world.area, &mut world.game).unwrap();
        assert_eq!(rite(&world).alive, 3);
        let ancients = rite(&world).ancient_guid;

        // Cast in the room shared by two registered statues. The third statue
        // gives us a separate hold that must survive both reset and departure.
        let map = &world.act_slot(4).world;
        let [shared, second, other] = rite(&world).statue_guid.map(|id| map.object(id).unwrap().room);
        assert_eq!(shared, second);
        assert_ne!(shared, other);
        assert!(map.portal_hold[shared] && map.portal_hold[other]);
        let room = map.global_room(shared);
        let point = map.rooms[shared].origin.map(|tile| tile * 5 + 20);
        world.with_frame_state(|s, a, g| super::super::relocate(s, a, g, 0, room, point)).unwrap().unwrap();
        read_scroll(&mut world, owner);
        let (field, _) = pair(&world, ARREAT_SUMMIT);
        let map = &world.act_slot(4).world;
        assert_eq!(map.object(field).unwrap().room, shared);
        assert!(map.portal_hold[shared] && map.portal_hold[other]);
        let data = rite(&world);
        assert_eq!(data.resurrections, 1);
        assert!(!data.fight_started && !data.ancients_active);
        assert_eq!((data.alive, data.spawned_count), (0, 0));
        for guid in ancients {
            let ancient = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap();
            assert_eq!((ancient.room, ancient.mode), (None, crate::monster::ai::mode::DEAD));
        }
        assert_eq!(data.statue_mode, [0; 3]);
        for guid in data.statue_guid.into_iter().chain([altar]) {
            assert_eq!(world.act_slot(4).world.object(guid).unwrap().mode, 0);
        }

        world.remove(owner);
        assert_eq!(rite(&world).resurrections, 0);
        let map = &world.act_slot(4).world;
        assert!(map.object(field).is_none());
        assert!(!map.portal_hold[shared] && map.portal_hold[other]);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn owner_return_and_cross_act_replacement_count_the_summit_field_end_once() {
        let (mut world, [owner, _]) = summit();
        read_scroll(&mut world, owner);
        let original = pair(&world, ARREAT_SUMMIT);
        read_scroll(&mut world, owner);
        let (field, town) = pair(&world, ARREAT_SUMMIT);
        assert_ne!(original, (field, town));
        assert_eq!(rite(&world).resurrections, 1);
        operate(&mut world, field);
        step(&mut world);
        assert_eq!(world.room_level(world.slots[0].as_ref().unwrap().walker.path.room.unwrap()), Some(HARROGATH));
        let refused = read_scroll(&mut world, owner);
        assert_eq!(pair(&world, ARREAT_SUMMIT), (field, town));
        assert_eq!(rite(&world).resurrections, 1);
        operate(&mut world, town);
        step(&mut world);
        assert_eq!(rite(&world).resurrections, 0);
        assert!(world.act_slot(4).world.own_portals(0).is_none());
        let (x, y) = walk_pos(&world, 0);
        world.apply(owner, &ClientMessage::UseItem(c2s::UseItem { item_id: refused, x, y }).encode());
        let (field, town) = pair(&world, ARREAT_SUMMIT);
        operate(&mut world, field);
        step(&mut world);
        world.warp_to_act(0, 3, 0).unwrap();
        assert!((0..200).any(|_| {
            step(&mut world);
            world.game.clients[0].connection_state == STATE_IN_GAME
        }));
        assert_eq!(rite(&world).resurrections, 1);
        read_scroll(&mut world, owner);
        pair(&world, 3);
        assert!([field, town].iter().all(|&id| world.act_slot(4).world.object(id).is_none()));
        assert_eq!(rite(&world).resurrections, 0);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn victory_skips_the_summit_reset_but_owner_return_still_decrements() {
        let (mut world, [owner, _]) = summit();
        let quests = world.area.quests_mut().unwrap();
        let index = quests.find(int::RITE).unwrap();
        let data = &mut quests.list[index].sp.a5q5;
        data.ancients_defeated = true;
        data.statue_mode = [2; 3];
        read_scroll(&mut world, owner);
        let (field, town) = pair(&world, ARREAT_SUMMIT);
        assert_eq!(rite(&world).resurrections, 0);
        assert_eq!(rite(&world).statue_mode, [2; 3]);
        operate(&mut world, field);
        step(&mut world);
        operate(&mut world, town);
        assert_eq!(rite(&world).resurrections, -1);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn hostility_and_departure_release_the_owners_summit_portal() {
        let (mut world, [owner, _]) = summit();
        read_scroll(&mut world, owner);
        let (field, _) = pair(&world, ARREAT_SUMMIT);
        operate(&mut world, field);
        step(&mut world);
        world.party_screen(0, 4, world.game.clients[1].guid, 1);
        assert!(world.act_slot(4).world.own_portals(0).is_none());
        assert_eq!(rite(&world).resurrections, 0);
        world.host_init_level(0, ARREAT_SUMMIT, 0).unwrap();
        step(&mut world);
        read_scroll(&mut world, owner);
        assert_eq!(rite(&world).resurrections, 1);
        world.remove(owner);
        assert!(world.act_slot(4).world.own_portals(0).is_none());
        assert_eq!(rite(&world).resurrections, 0);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn obelisk_consumes_the_gem_and_rolls_the_players_mana_refill() {
    use super::{STAT_MANA, STAT_MAXMANA, itemtail_tests::{carried, messages}};
    use crate::item::generate::{PAGE_NONE, mode};
    use d2_gs::d2gs_messages::ServerMessage::{ClearCursor, UnitActionResult};

    let (mut world, [owner, witness]) = two_players_at(false, 0);
    let player_id = world.game.clients[0].guid;
    let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
    let (x, y) = area_pos(&world, 0);
    let act = &mut world.acts[0].as_mut().unwrap().world;
    let obelisk = act.create_object(&mut world.area.st.map, 80, [x + 2, y], room, 3).unwrap();
    act.interact.resize(2, None);
    act.interact[0] = Some(obelisk);
    let loot = world.area.st.loot.as_mut().unwrap();
    let gem = carried(loot, *b"gcv ", mode::CURSOR, PAGE_NONE, (0, 0));
    let item_id = gem.guid;
    loot.inventory(0).items.push(gem);
    let id = world.player_unit_id(0).unwrap() as usize;
    let unit = &mut world.area.st.units[id];
    unit.set(STAT_MANA, 2 << 8);
    unit.set(STAT_MAXMANA, 10 << 8);
    let mut expected_seed = unit.seed.clone();
    expected_seed.draw();

    let offer = ClientMessage::AnvilSlot(c2s::AnvilSlot {
        player_id, anvil_id: obelisk, item_id, state: 3, zero_0f: 0,
    }).encode();
    world.apply(owner, &offer);
    let sent = messages(&mut world, owner);
    assert!(matches!(sent.as_slice(), [ClearCursor(clear), UnitActionResult(reply), ..]
        if clear.unit_type == 0 && clear.unit_id == player_id && reply.unit_id as u32 == obelisk
        && (reply.action, reply.success) == (5, 1)));
    assert!(!messages(&mut world, witness).iter().any(|m| matches!(m, ClearCursor(_) | UnitActionResult(_))));
    assert!(world.area.st.loot.as_mut().unwrap().inventory(0).hand_item().is_none());
    assert_eq!(world.act_slot(0).world.interact_info(0), None);
    assert_eq!(world.act_slot(0).world.object(obelisk).unwrap().mode, 1);
    assert_eq!(world.area.st.units[id].seed, expected_seed);
    let vitals = world.game.clients[0].unit.unwrap();
    assert_eq!((vitals.mana, vitals.max_mana), (11 << 8, 11 << 8));
    let saved = world.save_state(owner);
    assert!(saved.stats.contains(&(STAT_MANA, 11 << 8)));
    assert!(saved.stats.contains(&(STAT_MAXMANA, 11 << 8)));

    // A repeat without the cursor item must not consume another roll.
    world.apply(owner, &offer);
    assert_eq!(world.area.st.units[id].seed, expected_seed);
    assert!(messages(&mut world, owner).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn locked_chest_sends_the_owner_an_immediate_sound_and_a_player_update() {
    use super::itemtail_tests::{carried, messages};
    use crate::item::{generate::{mode, stat}, pickup::PAGE_INVENTORY};
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

    let (mut world, [observer, owner]) = two_players();
    let player = world.game.clients[1].guid;
    let room = world.slots[1].as_ref().unwrap().walker.path.room.unwrap();
    let (x, y) = area_pos(&world, 1);
    let chest = world.acts[0].as_mut().unwrap().world.create_object(&mut world.area.st.map, 0x18d, [x + 4, y], room, 0).unwrap();
    world.act_slot_mut(0).world.object_mut(chest).unwrap().shrine = 0x80;
    let operate = |world: &mut LiveWorld| {
        world.with_frame_state(|state, area, game| super::operate_world_object(state, area, game, 1, chest)).unwrap().unwrap();
    };
    let sounds = |packets: &[ServerMessage]| {
        packets.iter().filter_map(|packet| match packet {
            ServerMessage::PlaySound(s) if s.unit_type == 0 && s.unit_id == player => Some(s.sound),
            _ => None,
        }).collect::<Vec<_>>()
    };

    // A failed attempt leaves the chest closed and sends only a deferred refusal.
    operate(&mut world);
    assert_eq!(world.act_slot(0).world.object(chest).unwrap().mode, 0);
    for peer in [owner, observer] {
        assert!(sounds(&messages(&mut world, peer)).is_empty());
    }
    step(&mut world);
    assert_eq!(sounds(&messages(&mut world, owner)), [0x16]);
    assert!(sounds(&messages(&mut world, observer)).is_empty());

    let loot = world.area.st.loot.as_mut().unwrap();
    let mut keys = carried(loot, *b"key ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    keys.set(stat::QUANTITY, 2);
    let key_id = keys.guid;
    loot.inventory(1).items.push(keys);
    operate(&mut world);
    let inventory = world.area.st.loot.as_mut().unwrap().inventory(1);
    assert_eq!(inventory.items.iter().find(|item| item.guid == key_id).unwrap().stat(stat::QUANTITY), 1);
    assert_eq!(sounds(&messages(&mut world, owner)), [0x0b]);
    assert!(sounds(&messages(&mut world, observer)).is_empty());

    step(&mut world);
    for peer in [owner, observer] {
        let packets = messages(&mut world, peer);
        assert!(packets.iter().any(|packet| matches!(packet,
            ServerMessage::Cast(CastPacket::ObjectState { unit_type: 2, unit_id, targetable: false, anim_mode: 1 | 2, .. })
                if *unit_id == chest
        )));
        assert_eq!(sounds(&packets), if peer == owner { vec![0x0b] } else { vec![] });
    }
    step(&mut world);
    for peer in [owner, observer] {
        assert!(sounds(&messages(&mut world, peer)).is_empty());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quest_sounds_use_the_next_player_update_and_its_recipient_filter() {
    use crate::{quest::Request, world::portal::player_sound};

    let (mut world, peers) = two_players();
    let sound = |id, only_self| Request::Sound { client: 0, sound: id, only_self };
    let guid = world.game.clients[0].guid;
    let packet = |id| player_sound(guid, id);
    let (tree, refusal, rescue) = (packet(0x2d), packet(0x13), packet(0x30));
    world.apply_quest_requests(vec![sound(0x2d, false), sound(0x13, true)]).unwrap();
    for peer in peers {
        let bytes = world.flush(peer, false).concat();
        assert!(!has(&bytes, &tree) && !has(&bytes, &refusal));
    }
    step(&mut world);
    for peer in peers {
        let bytes = world.flush(peer, false).concat();
        assert!(!has(&bytes, &tree), "the last sound replaces the earlier one");
        assert_eq!(has(&bytes, &refusal), peer == peers[0]);
    }
    world.apply_quest_requests(vec![sound(0x30, false)]).unwrap();
    step(&mut world);
    for peer in peers {
        let bytes = world.flush(peer, false).concat();
        assert_eq!(bytes.windows(rescue.len()).filter(|w| *w == rescue.as_slice()).count(), 1);
    }
    step(&mut world);
    for peer in peers {
        assert!(!has(&world.flush(peer, false).concat(), &rescue));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_diablo_timer_forwards_progress_and_a_silent_graceful_leave() {
    use crate::{
        multi_peer::LiveDeparture,
        quest::{Request, TimerFn, int, session::take_requests},
        world::act45_live::process_quest_timers,
    };

    let (mut world, peers) = two_players_at(false, 1);
    let quests = world.area.quests_mut().unwrap();
    let index = quests.find(int::TERRORS_END).unwrap();
    let sp = &mut quests.list[index].sp;
    sp.diablo_killed = true;
    sp.need_leave = true;
    sp.kill_tick = 1000;
    quests.add_timer(int::TERRORS_END, TimerFn::QuitAfterDiablo, 1);
    quests.request(Request::SetClientStatus { client: 1, status: 4 });
    quests.request(Request::SetClientStatus { client: 1, status: 2 });
    let act = &mut world.acts[0].as_mut().unwrap().world;
    for _ in 0..2 {
        process_quest_timers(act, &mut world.area, &mut world.game, 96_001);
    }
    let requests = take_requests(world.area.quests_mut().unwrap());
    world.apply_quest_requests(requests).unwrap();
    assert_eq!(world.save_state(peers[0]).progression, 0);
    assert_eq!(world.save_state(peers[1]).progression, 8);
    assert_eq!(world.take_quest_leave(None), Some(peers[1]));
    assert_eq!(world.take_quest_leave(None), None);
    world.apply_quest_requests(vec![Request::LeaveServer]).unwrap();
    assert_eq!(world.take_quest_leave(Some(peers[0].connection)), Some(peers[0]));
    world.depart(peers[1], LiveDeparture::Quest);
    let bytes = world.flush(peers[0], false).concat();
    assert!(has(&bytes, &[0x5c, 2, 0, 0, 0]));
    assert!(!has(&bytes, &[0x5a, 3, 4]));
    assert_eq!(world.save_state(peers[1]).progression, 8);
}

fn nightmare_baal_party_credit(world: &mut LiveWorld, hero: &LivePlayer) -> Peer {
    use crate::quest::{Request, Target, a5q6, int, session::take_requests, unit};

    let member = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    world.admit(member, hero.client.clone(), hero, &[], None, &|_, _, _| Ok(())).unwrap();
    world.set_open_host(true);

    // Supply quest locations at the kill and forward the save requests without spawning loot or FX.
    let q = world.area.quests_mut().unwrap();
    for (client, level) in [109, a5q6::WORLDSTONE_CHAMBER, 109].into_iter().enumerate() {
        q.players[client].level = Some(level);
        q.players[client].room = Some(level as u32);
    }
    q.players[1].party = 4;
    q.players[2].party = 4;
    let baal = Target { guid: 0x45, class: 0x220, unit_type: unit::MONSTER, room: q.players[1].room, ..Target::default() };
    assert!(q.attach(baal.guid, int::EVE));
    q.on_monster_killed(baal, Some(1), None, &mut Vec::new());
    let mut requests = take_requests(q);
    requests.retain(|r| matches!(r, Request::SetClientStatus { .. } | Request::SaveBaal { .. }));
    world.apply_quest_requests(requests).unwrap();
    assert_eq!(world.take_save_file_request().unwrap().len(), 3);
    member
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nightmare_baal_keeps_the_party_title_and_quest_record_through_departure() {
    use crate::{multi_peer::LiveDeparture, quest::{get, qs, real}};

    let (mut world, [observer, witness]) = two_players_at(true, 1);
    let mut hero = player(3, b"Member", 0);
    hero.difficulty = 1;
    let member = nightmare_baal_party_credit(&mut world, &hero);
    assert_eq!(world.save_state(observer).progression, 0);
    assert_eq!(world.save_state(witness).progression, 10);
    assert_eq!(world.save_state(member).progression, 10);
    world.depart(member, LiveDeparture::Left);
    let saved = world.save_state(member);
    assert_eq!(saved.progression, 10);
    let (difficulty, record) = saved.quests.unwrap();
    assert_eq!(difficulty, 1);
    assert!(get(&record, real::EVE, qs::COMPLETED));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nightmare_baal_party_titles_and_completion_survive_serialized_rejoin() {
    use std::{num::NonZeroU32, path::PathBuf};

    use d2_save::{save_header::{SaveHeader, checksum}, save_sections::read_quests};

    use crate::{
        character::{CharacterAdmission, PreparedCharacterTables},
        data_source::DataSource,
        multi_peer::LiveDeparture,
        quest::{qs, real},
        save_transfer::UploadGameSpec,
        session::ApplicationLoad,
        world::generated::COMMITTED_MAP_SEED,
    };

    let data = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let load = |name, bytes: &[u8], guid, difficulty| {
        let spec = UploadGameSpec { char_name: name, expansion: true, hardcore: false, difficulty, ladder: false, is_bnet: false };
        let mut admission = CharacterAdmission::from_network_save(bytes, &spec, &tables).unwrap().unwrap();
        let id = NonZeroU32::new(guid).unwrap();
        if let ApplicationLoad::Refused(error) = admission.load_for_peer(id).unwrap() {
            panic!("{name} refused on difficulty {difficulty}: {error:?}");
        }
        let hero = admission.live_player(id).unwrap();
        (admission, hero)
    };
    let prepare = |name, guid, title| {
        let empty = tables.empty_save(name, 0, true).unwrap();
        let stats = [(super::STAT_HITPOINTS, 50 << 8), (super::STAT_MAXHP, 50 << 8)];
        let mut bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
        bytes[0x25] = title;
        let sum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
        load(name, &bytes, guid, 1)
    };

    // The chamber witness already has a higher title. Only the party member advances.
    let (mut veteran, witness) = prepare("Veteran", 2, 0x4f);
    let (mut member, hero) = prepare("Member", 3, 0xe5);
    let mut observer = player(1, b"Observer", 0);
    observer.difficulty = 1;
    let (mut world, [_, witness_peer]) = admit_pair(observer, witness, COMMITTED_MAP_SEED);
    let member_peer = nightmare_baal_party_credit(&mut world, &hero);
    let eve = usize::from(real::EVE);
    let completed = 1u16 << qs::COMPLETED;
    let mut depart = |peer, admission: &mut CharacterAdmission, title: u8| {
        world.depart(peer, LiveDeparture::Left);
        let save = world.save_state(peer);
        assert_eq!(save.progression, 10);
        admission.set_live_save(save);
        let bytes = admission.network_save().unwrap().unwrap();
        assert_eq!(bytes[0x25], title);
        assert_eq!(SaveHeader::parse(&bytes).unwrap().progression, title & 0x1f);
        let banks = read_quests(&bytes).unwrap();
        assert_eq!(banks.map(|bank| bank[eve]), [0, completed | (1 << qs::JUST_COMPLETED), 0]);
        bytes
    };
    let member_bytes = depart(member_peer, &mut member, 0xea);
    let veteran_bytes = depart(witness_peer, &mut veteran, 0x4f);
    drop(world);

    // A fresh load clears session flags. Starting or joining the next game acknowledges Baal.
    let (_, hell) = load("Member", &member_bytes, 1, 2);
    assert_eq!(hell.quest_record[eve], 0);
    let (member, hero) = load("Member", &member_bytes, 1, 1);
    let (veteran, witness) = load("Veteran", &veteran_bytes, 2, 1);
    assert_eq!(hero.quest_record[eve], completed);
    assert_eq!(witness.quest_record[eve], completed);
    let (mut world, [first, second]) = admit_pair(hero, witness, COMMITTED_MAP_SEED);
    // Only the starting player gets the status request again.
    for (peer, mut admission, progress, title) in [(first, member, 10, 0xea), (second, veteran, 0, 0x4f)] {
        let save = world.save_state(peer);
        assert_eq!(save.progression, progress);
        admission.set_live_save(save);
        let bytes = admission.network_save().unwrap().unwrap();
        assert_eq!(bytes[0x25], title);
        assert_eq!(read_quests(&bytes).unwrap()[1][eve], completed | (1 << qs::STEP10));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn baal_kill_and_two_portals_save_each_players_word_before_departure() {
    use std::{num::NonZeroU32, path::PathBuf};
    use d2_gs::d2gs_messages::{ServerMessage, s2c};
    use d2_save::{save_header::SaveHeader, save_sections::read_quests};
    use crate::{
        character::{CharacterAdmission, PreparedCharacterTables},
        data_source::DataSource,
        multi_peer::LiveDeparture,
        quest::{ObjectOperate, Request, Target, a5q6, int, qs, real, session::take_requests, unit},
        save_transfer::UploadGameSpec,
        world::generated::COMMITTED_MAP_SEED,
    };

    let data = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let prepare = |name, guid| {
        let empty = tables.empty_save(name, 0, true).unwrap();
        let stats = [(super::STAT_HITPOINTS, 50 << 8), (super::STAT_MAXHP, 50 << 8)];
        let bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
        let spec = UploadGameSpec { char_name: name, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
        let mut admission = CharacterAdmission::from_network_save(&bytes, &spec, &tables).unwrap().unwrap();
        let id = NonZeroU32::new(guid).unwrap();
        admission.load_for_peer(id).unwrap();
        let mut hero = admission.live_player(id).unwrap();
        hero.act = 4;
        (admission, hero)
    };
    let (first, hero) = prepare("Hero", 1);
    let (second, ally) = prepare("Ally", 2);
    let (third, observer) = prepare("Observer", 3);
    let (mut world, [one, two]) = admit_pair(hero, ally, COMMITTED_MAP_SEED);
    let three = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    world.admit(three, observer.client.clone(), &observer, &[], None, &|_, _, _| Ok(())).unwrap();
    world.set_open_host(true);

    // Supply the kill locations and run both portal callbacks before the host handles any saves.
    let q = world.area.quests_mut().unwrap();
    let eve = usize::from(real::EVE);
    for (player, level) in [a5q6::WORLDSTONE_CHAMBER, a5q6::WORLDSTONE_CHAMBER, 109].into_iter().enumerate() {
        q.players[player].level = Some(level);
        q.players[player].room = Some(level as u32);
        q.players[player].record[eve] = [0, 0x20, 0x40][player];
    }
    let baal = Target { guid: 0x45, class: 0x220, unit_type: unit::MONSTER, room: q.players[0].room, ..Target::default() };
    assert!(q.attach(baal.guid, int::EVE));
    q.on_monster_killed(baal, Some(0), None, &mut Vec::new());
    q.requests.retain(|r| matches!(r, Request::SetClientStatus { .. } | Request::SaveBaal { .. }));
    q.drain();
    // The second player spoke to Tyrael after the kill. The first save must not include it.
    q.qset(1, real::EVE, qs::STEP7);
    let index = q.find(int::EVE).unwrap();
    q.list[index].sp.a5q6.last_portal_mode = 2;
    for player in [0, 1] {
        a5q6::tyrael_portal_to_end(q, &ObjectOperate { player, ..Default::default() });
        assert!(q.qget(player, real::EVE, qs::STEP10));
        assert_eq!(q.drain(), [(player, ServerMessage::Cinematic(s2c::Cinematic { cinematic: 7 }).encode())]);
    }
    let requests = take_requests(q);
    world.apply_quest_requests(requests).unwrap();

    let mut admissions = BTreeMap::from([(one, first), (two, second), (three, third)]);
    let mut check = |peer, save, expected| {
        let admission = admissions.get_mut(&peer).unwrap();
        admission.set_live_save(save);
        let bytes = admission.network_save().unwrap().unwrap();
        assert_eq!(SaveHeader::parse(&bytes).unwrap().progression, if peer == three { 0 } else { 5 });
        assert_eq!(read_quests(&bytes).unwrap().map(|bank| bank[eve]), [expected, 0, 0], "{peer:?}");
    };
    for expected in [
        [0x2001, 0x2021, 0x4040], // kill
        [0x2001, 0x20a1, 0x4040], // first portal
        [0x2401, 0x20a1, 0x4040], // second portal
    ] {
        let saves = world.take_save_file_request().unwrap();
        assert_eq!(saves.len(), 3);
        let mut saves = saves.into_iter().collect::<BTreeMap<_, _>>();
        for (peer, word) in [one, two, three].into_iter().zip(expected) {
            check(peer, saves.remove(&peer).unwrap(), word);
        }
    }
    assert!(world.take_save_file_request().is_none());
    for (peer, word) in [(one, 0x2401), (two, 0x24a1), (three, 0x4040)] {
        world.depart(peer, LiveDeparture::Left);
        check(peer, world.save_state(peer), word);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn realm_worldstone_portal_sets_step10_without_a_client_save() {
    use crate::quest::{ObjectOperate, a5q6, int, qs, real, session::take_requests};

    let mut hero = player(1, b"Hero", 0);
    hero.act = 4;
    let (mut world, [peer, _]) = admit_pair(hero, player(2, b"Observer", 0), crate::world::generated::COMMITTED_MAP_SEED);
    let q = world.area.quests_mut().unwrap();
    let index = q.find(int::EVE).unwrap();
    q.list[index].sp.a5q6.last_portal_mode = 2;
    q.qset(0, real::EVE, qs::JUST_COMPLETED);
    a5q6::tyrael_portal_to_end(q, &ObjectOperate { player: 0, ..Default::default() });
    let requests = take_requests(q);
    world.apply_quest_requests(requests).unwrap();
    assert!(world.take_save_file_request().is_none());
    assert!(world.is_cutscene_pending(0));
    assert!(crate::quest::get(&world.save_state(peer).quests.unwrap().1, real::EVE, qs::STEP10));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mephisto_credit_follows_durance_entry_and_exit_before_client_room_updates() {
    use crate::{
        quest::{int, qs, real},
        world::generated::{COMMITTED_MAP_SEED, KURAST_DOCKTOWN},
    };

    let mut killer = player(1, b"Hunter", 0);
    let mut entrant = player(2, b"Arriving", 0);
    let mut leaver = player(3, b"Leaving", 0);
    killer.act = 2;
    entrant.act = 2;
    leaver.act = 2;
    let (mut world, _) = admit_pair(killer, entrant, COMMITTED_MAP_SEED);
    let peer = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    world.admit(peer, leaver.client.clone(), &leaver, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;

    let map = &mut world.acts[2].as_mut().unwrap().world;
    world.area.map_mut().with_act_slice(map.room_base, map.rooms.len(), 2, |collision| {
        for room in 0..map.rooms.len() {
            if map.rooms[room].level == 102 {
                map.init_room_ex(collision, room).unwrap();
            }
        }
    });
    world.with_frame_state(super::prepare).unwrap().unwrap();
    let boss = world.area.st.units.iter().find(|u| u.class_id == 0xf2).expect("Mephisto");
    let (guid, room, (x, y)) = (boss.guid, boss.room.unwrap() as usize, boss.pos);
    assert_eq!(world.room_level(room), Some(102));
    let enter = |world: &mut LiveWorld, client| {
        world.with_frame_state(|state, area, game| super::relocate(state, area, game, client, room, [x, y])).unwrap().unwrap();
    };
    for client in [0, 2] {
        enter(&mut world, client);
        world.with_frame_state(|state, area, game| super::room_change(state, area, game, client)).unwrap().unwrap();
    }
    world.area.sync_players_in(&world.game);
    let visible = |world: &LiveWorld| {
        [1, 2].map(|i| {
            let client = &world.game.clients[i];
            (client.room.unwrap(), client.adjacent_rooms.clone())
        })
    };
    let before = visible(&world);
    assert_eq!(before.each_ref().map(|(r, _)| world.room_level(*r as usize)), [Some(KURAST_DOCKTOWN), Some(102)]);

    // Both unpartied bystanders cross after the quest snapshot and before the kill.
    enter(&mut world, 1);
    world.warp_to_start(2).unwrap();
    for (client, level) in [(1, 102), (2, KURAST_DOCKTOWN)] {
        let landed = world.slots[client].as_ref().unwrap().walker.path.room.unwrap();
        assert_eq!(world.room_level(landed), Some(level));
        assert_eq!(world.game.clients[client].unit_room, Some(landed as u32));
    }
    assert!(world.area.kill_scripted(guid, 0));
    assert_eq!(visible(&world), before);
    let q = world.area.quests().unwrap();
    assert_eq!(q.players[1].level, Some(102));
    assert_eq!(q.players[2].level, Some(KURAST_DOCKTOWN));
    assert!(q.qget(1, real::GUARDIAN, qs::COMPLETED));
    assert!(!q.qget(1, real::GUARDIAN, qs::CANNOT_COMPLETE));
    assert!(!q.qget(2, real::GUARDIAN, qs::COMPLETED));
    assert!(q.qget(2, real::GUARDIAN, qs::CANNOT_COMPLETE));
    assert_eq!(q.quest(int::GUARDIAN).sp.a3q6.player_count, 2);
}

/// Run the quest operations after their approach checks. The player starts away from the
/// object so only the object's global room can select the right warp.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quest_stairs_use_the_sewer_and_summit_doors_own_warps() {
    use crate::{
        quest::{Request, a5q5::ARREAT_SUMMIT, int, qs, real},
        world::{generated::COMMITTED_MAP_SEED, object_ops::operate, warp_tile::WorldWarp},
    };

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    for (act, level) in [(2, 92), (4, ARREAT_SUMMIT)] {
        let mut hero = player(1, b"Walker", 0);
        hero.act = act;
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &hero, COMMITTED_MAP_SEED).unwrap();
        world.admit(peer, hero.client.clone(), &hero, &[], None, &|_, _, _| Ok(())).unwrap();
        let map = &mut world.acts[usize::from(act)].as_mut().unwrap().world;
        world.area.map_mut().with_act_slice(map.room_base, map.rooms.len(), act, |collision| {
            for room in 0..map.rooms.len() {
                if map.rooms[room].level == level && map.rooms[room].flags & 0xff0 != 0 {
                    map.init_room_ex(collision, room).unwrap();
                }
            }
        });
        world.with_frame_state(super::prepare).unwrap().unwrap();

        let doors: &[(u8, u8, i32)] = if act == 2 {
            &[(operate::SEWER_STAIRS, 2, 93)]
        } else {
            let quests = world.area.quests_mut().unwrap();
            let rite = quests.find(int::RITE).unwrap();
            quests.list[rite].sp.a5q5.ancients_defeated = true;
            quests.qset(0, real::RITE, qs::COMPLETED);
            &[(operate::WORLDSTONE_PORTAL, 2, 128), (operate::WORLDSTONE_STAIR, 0, 118)]
        };
        for &(operation, mode, destination) in doors {
            let map = &mut world.act_slot_mut(act).world;
            let door = map.objects.iter().find(|o| o.shape.operate == operation).expect("quest door");
            let (guid, room) = (door.guid, door.room);
            let global = map.global_room(room) as u32;
            if operation == operate::SEWER_STAIRS {
                // An unlinked warp at the head of the room list must not hide the real exit.
                let exit = map.room_warps(room)[0];
                map.warps.push(WorldWarp { guid: u32::MAX, class: i32::MAX, ..exit });
            }
            if operation == operate::WORLDSTONE_PORTAL {
                map.portal_hold[room] = false;
                map.change_object_mode(guid, 0);
                world.with_frame_state(|state, area, game| super::operate_world_object(state, area, game, 0, guid)).unwrap().unwrap();
                assert!(world.act_slot(act).world.portal_hold[room]);
            }
            world.act_slot_mut(act).world.change_object_mode(guid, mode);
            // Earlier requests, even for this same stair, must stay in order for the frame pass.
            let pending = [
                Request::TakeRoomStairs { client: 0, room: Some(global) },
                Request::EnableWaypoint { client: 0, level },
            ];
            world.area.quests_mut().unwrap().requests.extend_from_slice(&pending);
            world.with_frame_state(|state, area, game| super::operate_world_object(state, area, game, 0, guid)).unwrap().unwrap();
            assert!(world.area.quests().unwrap().requests.ends_with(&pending));
            let landed = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
            assert_eq!(world.room_level(landed), Some(destination), "operation {operation}");
            assert_eq!(world.game.clients[0].unit_room, Some(landed as u32));
            if operation == operate::WORLDSTONE_PORTAL {
                assert!(!world.act_slot(act).world.portal_hold[room]);
            }
        }
    }
}

/// A new 50 gold pile next to `seat`'s player; returns its GUID.
fn gold_pile(world: &mut LiveWorld, seat: usize) -> u32 {
    let (_, pos, room, _) = world.area.npc_player(seat).expect("the player in the area");
    let room = room.expect("the player's room");
    let before: Vec<u32> = world.area.st.loot.as_ref().unwrap().items.iter().map(|g| g.item.guid).collect();
    let st = &mut world.area.st;
    assert_eq!(st.loot.as_mut().unwrap().spawn_gold_piles(&mut st.map, pos, room, true, 50), vec![50]);
    let loot = world.area.st.loot.as_ref().unwrap();
    let pile = loot.items.iter().find(|g| !before.contains(&g.item.guid)).expect("the new pile");
    assert!((pile.item.pos.0 - pos.0).abs() <= 3 && (pile.item.pos.1 - pos.1).abs() <= 3, "pile {:?}, player {pos:?}", pile.item.pos);
    pile.item.guid
}

/// 0x03 toward the first open goal 14 subtiles from `seat`'s player (a Walk without stamina);
/// returns the goal.
fn start_run(world: &mut LiveWorld, peer: Peer, seat: usize) -> (i32, i32) {
    let start = area_pos(world, seat);
    for (dx, dy) in [(14, 0), (-14, 0), (0, 14), (0, -14), (10, 10), (-10, -10), (10, -10), (-10, 10)] {
        let goal = (start.0 + dx, start.1 + dy);
        let mut run = vec![0x03];
        run.extend_from_slice(&(goal.0 as u16).to_le_bytes());
        run.extend_from_slice(&(goal.1 as u16).to_le_bytes());
        world.apply(peer, &run);
        if moving(world, seat).is_some() {
            return goal;
        }
    }
    panic!("no run path around {start:?}");
}

fn gold(world: &mut LiveWorld, seat: usize) -> i32 {
    world.area.st.loot.as_mut().unwrap().inventory(seat).gold
}

fn on_ground(world: &LiveWorld, guid: u32) -> bool {
    world.area.st.loot.as_ref().unwrap().items.iter().any(|g| g.item.guid == guid)
}

/// Leave a reachable spot behind the player for a distant interaction.
fn leave_start(world: &mut LiveWorld, peer: Peer) -> ([i32; 2], usize, u32) {
    let player = world.area.st.units.iter().find(|u| u.client == Some(1)).unwrap();
    let (at, room, id) = (player.pos, player.room.unwrap() as usize, player.id);
    start_run(world, peer, 1);
    for _ in 0..200 {
        step(world);
        let pos = area_pos(world, 1);
        if pos.0.abs_diff(at.0).max(pos.1.abs_diff(at.1)) >= 8 {
            return ([at.0, at.1], room, id);
        }
    }
    panic!("the player did not leave the start");
}

fn schedule_end(world: &mut LiveWorld, unit: u32) -> i32 {
    let now = world.area.st.frame as i32;
    let timer = UnitTimer { family: TimerFamily::Player, unit, kind: EVENT_END_ANIM, arg1: 0, arg2: 0, callback: None };
    world.area.timers.schedule(now, now + 1, timer).unwrap()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn telekinesis_links_the_object_before_a_same_room_monster_timer() {
    use super::itemtail_tests::messages;
    use crate::monster::{ai::mode, anim::EVENT_MODE_CHANGE};
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::{CastCommand, CastHand, CastPacket, CastRepeat, CastTarget}};

    let mut sorceress = player(1, b"Caster", 0);
    sorceress.client.class = 1;
    sorceress.client.level = 20;
    sorceress.skills.push((43, 1));
    let vitals = sorceress.client.unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    let (mut world, [owner, _]) = admit_pair(sorceress, player(2, b"Viewer", 0), crate::world::generated::COMMITTED_MAP_SEED);
    world.host_init_level(0, 3, 0).unwrap();
    step(&mut world);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let guid = world.spawn_quest_monster(5, room, x, y).unwrap();
    let monster = world.area.with_ctx(|ctx| ctx.find_monster(guid)).unwrap();
    assert_eq!(world.area.st.units[monster as usize].room, room);
    world.area.timers.remove_unit(TimerFamily::Monster, &monster);
    let room = room.unwrap() as usize;
    let grid = &world.area.st.map.rooms[room];
    let at = if grid.contains(x + 4, y) { [x + 4, y] } else { [x - 4, y] };
    let act = &mut world.acts[0].as_mut().unwrap().world;
    // An unlocked chest without a trap keeps the two updates independent.
    *act.population.control_seed() = crate::seed::Seed::from_words(0, 98);
    let chest = act.create_object(&mut world.area.st.map, 5, at, room, 0).unwrap();
    step(&mut world);
    let caster = world.player_unit_id(0).unwrap();
    world.area.select_skill(0, 43, false);
    let cast = CastCommand {
        hand: CastHand::Right,
        repeat: CastRepeat::Press,
        target: CastTarget::Unit { unit_type: 2, unit_id: chest },
        stand: false,
    };
    world.apply(owner, &ClientMessage::Cast(cast).encode());
    let marker = world.area.timers.pending_frame(TimerFamily::Player, &caster, EVENT_MODE_CHANGE);
    assert!(marker > world.game.frame as i32);
    while (world.game.frame as i32) + 1 < marker {
        step(&mut world);
    }
    assert_eq!(world.act_slot(0).world.object(chest).unwrap().mode, 0);
    world.flush(owner, false);

    // The zombie finishes hit recovery on the cast marker. Its later link goes
    // to the front of the same room's update list.
    world.area.st.units[monster as usize].mode = mode::GET_HIT;
    let timer = UnitTimer { family: TimerFamily::Monster, unit: monster, kind: EVENT_END_ANIM, arg1: 0, arg2: 0, callback: None };
    world.area.timers.schedule(marker - 1, marker, timer).unwrap();
    step(&mut world);
    let order: Vec<_> = messages(&mut world, owner).into_iter().filter_map(|message| match message {
        ServerMessage::NpcStop(stop) if stop.unit_id == guid => Some("stop"),
        ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode, .. }) if unit_id == chest && anim_mode != 0 => Some("open"),
        _ => None,
    }).collect();
    assert_eq!(order, ["stop", "open"]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn teleport_stops_the_interrupted_run_on_the_cast_marker_and_keeps_speed() {
    use crate::monster::anim::EVENT_MODE_CHANGE;
    use d2_gs::skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget};

    let mut sorceress = player(1, b"Caster", 0);
    sorceress.client.class = 1;
    sorceress.client.level = 20;
    sorceress.skills.push((54, 1));
    let vitals = sorceress.client.unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    vitals.stamina = 100 << 8;
    vitals.max_stamina = vitals.stamina;
    let (mut world, [owner, _]) = admit_pair(sorceress, player(2, b"Viewer", 0), crate::world::generated::COMMITTED_MAP_SEED);
    world.host_init_level(0, 3, 0).unwrap();
    step(&mut world);
    let player = world.player_unit_id(0).unwrap();
    world.area.select_skill(0, 54, false);
    let (x, y) = area_pos(&world, 0);
    let target = [x as u16, y as u16];
    start_run(&mut world, owner, 0);
    step(&mut world);
    step(&mut world);
    assert_eq!(moving(&world, 0), Some(pmode::RUN));
    let before = world.slots[0].as_ref().unwrap().walker.path.clone();
    assert_ne!(before.subtile(), target);
    assert!(before.points > 0);
    assert_ne!(before.flags & crate::path::FLAG_ACTIVE, 0);

    let cast = CastCommand {
        hand: CastHand::Right,
        repeat: CastRepeat::Press,
        target: CastTarget::Point { x: target[0], y: target[1] },
        stand: false,
    };
    world.apply(owner, &ClientMessage::Cast(cast).encode());
    assert_eq!(world.area.st.units[player as usize].mode, pmode::CAST);
    let marker = world.area.timers.pending_frame(TimerFamily::Player, &player, EVENT_MODE_CHANGE);
    assert_eq!(marker, world.game.frame as i32 + 7);
    while (world.game.frame as i32) + 1 < marker {
        step(&mut world);
        let path = &world.slots[0].as_ref().unwrap().walker.path;
        assert_eq!((path.fixed, path.points), (before.fixed, before.points));
    }
    step(&mut world);
    let landed = area_pos(&world, 0);
    assert_ne!(landed, (i32::from(before.subtile()[0]), i32::from(before.subtile()[1])));
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.fixed, [landed.0, landed.1].map(|v| ((v as u32) << 16) + 0x8000));
    assert_eq!(path.flags & crate::path::FLAG_ACTIVE, 0);
    assert_eq!((path.points, path.point_index, path.velocity_xy), (0, 0, [0, 0]));
    assert_eq!((path.velocity, path.max_velocity), (before.velocity, before.max_velocity));
    assert_eq!(path.target, target);
    assert_eq!(path.room.map(|room| room as u32), world.game.clients[0].current_unit_room());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn throw_interrupts_the_run_but_keeps_its_waypoints_until_the_next_order() {
    use super::itemtail_tests::carried;
    use crate::item::{equip::body, generate::{PAGE_NONE, flag, mode, stat}, walk::WalkRequest};
    use crate::monster::live::combat::item_bridge;
    use d2_gs::skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget};

    let (mut world, [owner, _]) = two_players_at(false, 0);
    for seat in 0..2 {
        world.host_init_level(seat, 3, 0).unwrap();
    }
    step(&mut world);
    let player = world.player_unit_id(0).unwrap();
    let loot = world.area.st.loot.as_mut().unwrap();
    let mut stack = carried(loot, *b"jav ", mode::EQUIPMENT, PAGE_NONE, (0, 0));
    stack.body_loc = body::RIGHT_ARM;
    stack.flags |= flag::IDENTIFIED;
    stack.set(stat::QUANTITY, 5);
    loot.inventory(0).primary_weapon = Some(stack.guid);
    loot.inventory(0).items.push(stack);
    item_bridge::sync_arms(&mut world.area.st, player);
    world.area.select_skill(0, skill::THROW, true);

    let unit_id = world.game.clients[1].guid;
    let (x, y) = area_pos(&world, 1);
    for target in [CastTarget::Unit { unit_type: 0, unit_id }, CastTarget::Point { x: x as u16, y: y as u16 }] {
        let vitals = world.game.clients[0].unit.as_mut().unwrap();
        vitals.max_stamina = 100 << 8;
        vitals.stamina = vitals.max_stamina;
        start_run(&mut world, owner, 0);
        step(&mut world);
        assert_eq!(moving(&world, 0), Some(pmode::RUN));
        let mut expected = world.slots[0].as_ref().unwrap().walker.path.clone();
        assert!(expected.point_index < expected.points);
        assert_ne!(expected.flags & 0x20, 0);
        let pending = WalkRequest::interact(0, 0, unit_id, false);
        world.area.st.pending_interacts.insert(0, pending);
        let cast = CastCommand { hand: CastHand::Left, repeat: CastRepeat::Press, target, stand: false };
        world.apply(owner, &ClientMessage::Cast(cast).encode());
        assert_eq!(world.area.st.units[player as usize].mode, pmode::THROW);
        if let CastTarget::Point { x, y } = target {
            expected.set_sp1(x, y);
            assert_eq!(world.area.st.pending_interacts.get(&0), Some(&pending));
        } else {
            assert!(!world.area.st.pending_interacts.contains_key(&0));
        }
        assert_eq!(moving(&world, 0), None);
        assert_eq!(world.slots[0].as_ref().unwrap().walker.path, expected);

        for _ in 0..50 {
            step(&mut world);
            if world.area.st.units[player as usize].mode == pmode::NEUTRAL {
                break;
            }
        }
        assert_eq!(world.area.st.units[player as usize].mode, pmode::NEUTRAL);
        assert_eq!(world.slots[0].as_ref().unwrap().walker.path, expected);
        assert_eq!(world.area.st.pending_interacts.contains_key(&0), matches!(target, CastTarget::Point { .. }));

        // A new order to the occupied cell computes an empty route.
        let [x, y] = expected.subtile();
        world.apply(owner, &MoveCommand::Walk(Position { x, y }).encode());
        let path = &world.slots[0].as_ref().unwrap().walker.path;
        assert_eq!((path.points, path.flags & 0x20), (0, 0));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn melee_click_follows_the_entity_and_starts_attack_once_on_arrival() {
    check_melee_after_approach(false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn melee_click_in_town_approaches_the_entity_but_cancels_the_attack() {
    check_melee_after_approach(true);
}

fn check_melee_after_approach(in_town: bool) {
    use crate::item::walk::WalkAction;
    use crate::monster::live::combat::cstat;

    let (mut world, peers) = two_players();
    if !in_town {
        // Use the Cold Plains waypoint so the approach ends in an actual field room.
        for seat in 0..2 {
            world.host_init_level(seat, 3, 0).unwrap();
        }
        step(&mut world);
    }
    let (_, _, player) = leave_start(&mut world, peers[1]);
    let guid = world.game.clients[0].guid;
    let mut order = interact(0, guid);
    order[0] = 0x06;
    let before = world.area.st.units[player as usize].stat(cstat::PIERCE_IDX);
    world.apply(peers[1], &order);
    assert_eq!(world.slots[1].as_ref().unwrap().walker.entity_target, Some((0, guid)));
    assert_eq!(world.area.st.pending_interacts[&1].action, WalkAction::Skill { id: skill::ATTACK, left: true });
    assert!(!world.area.st.combat.current_skill.contains_key(&player));
    for _ in 0..200 {
        step(&mut world);
        if moving(&world, 1).is_none() {
            break;
        }
        assert!(!world.area.st.combat.current_skill.contains_key(&player));
    }
    let unit = &world.area.st.units[player as usize];
    assert_eq!(world.area.st.map.room_in_town(unit.room.map(|room| room as usize)), in_town);
    if in_town {
        assert_eq!(unit.mode, pmode::TOWN_NEUTRAL);
        assert!(!world.area.st.combat.current_skill.contains_key(&player));
    } else {
        assert_eq!(unit.mode, pmode::ATTACK1);
        assert_eq!(world.area.st.combat.current_skill[&player], skill::ATTACK);
    }
    assert!(crate::monster::live::distance_between((unit.pos, 2), (area_pos(&world, 0), 2)) <= 1);
    assert_eq!(unit.stat(cstat::PIERCE_IDX), before + 1);
    assert!(!world.area.st.pending_interacts.contains_key(&1));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cold_walk_velocity_changes_on_the_same_path_and_recovers_after_expiry() {
    let (mut world, peers) = two_players();
    let ([x, y], _, unit) = leave_start(&mut world, peers[1]);
    let point = Position { x: x as u16, y: y as u16 };
    let order = MoveCommand::Walk(point).encode();
    world.apply(peers[1], &order);
    let target = world.slots[1].as_ref().unwrap().walker.path.target;
    let path = |world: &LiveWorld| {
        let walker = &world.slots[1].as_ref().unwrap().walker;
        assert_eq!(walker.moving, Some(pmode::TOWN_WALK));
        assert_eq!(walker.path.velocity, walker.path.max_velocity);
        (walker.path.velocity, walker.path.fixed)
    };
    let (speed, start) = path(&world);
    assert_eq!(speed, 1536);
    world.area.with_ctx(|ctx| ctx.apply_cold(unit, 2, unit));
    step(&mut world);
    let (speed, chilled) = path(&world);
    assert_eq!(speed, 768);
    assert_ne!(chilled, start);
    // Reapplication extends the timeout without another speed penalty.
    world.area.with_ctx(|ctx| ctx.apply_cold(unit, 2, unit));
    step(&mut world);
    assert_eq!(path(&world).0, 768);
    assert_eq!(world.area.st.units[unit as usize].stat(crate::monster::live::stat::VELOCITYPERCENT), 50);
    step(&mut world);
    assert_eq!(world.area.st.units[unit as usize].stat(crate::monster::live::stat::VELOCITYPERCENT), 100);
    let before = path(&world).1;
    step(&mut world);
    let (speed, recovered) = path(&world);
    assert_eq!(speed, 1536);
    assert_ne!(recovered, before);
    assert_eq!(world.slots[1].as_ref().unwrap().walker.path.target, target);

    world.area.with_ctx(|ctx| ctx.apply_cold(unit, 3, unit));
    world.apply(peers[1], &order);
    assert_eq!(path(&world).0, 768, "a walk ordered while cold starts at the reduced speed");
    world.game.clients[1].unit.as_mut().unwrap().stamina = 10 << 8;
    world.apply(peers[1], &[0x53]);
    assert_eq!(path(&world).0, 768);
    world.apply(peers[1], &MoveCommand::Run(point).encode());
    assert_eq!(moving(&world, 1), Some(pmode::RUN));
    world.apply(peers[1], &[0x54]);
    let walker = &world.slots[1].as_ref().unwrap().walker;
    assert_eq!(walker.moving, Some(pmode::WALK));
    assert_eq!((walker.path.velocity, walker.path.max_velocity), (768, 768), "switching back to walking uses the current speed");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cold_run_velocity_changes_before_movement_and_recovers_after_the_expiry_step() {
    let (mut world, [owner, _]) = two_players();
    let (_, point) = sync_lane(&mut world);
    let unit = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    let vitals = world.game.clients[0].unit.as_mut().unwrap();
    vitals.max_stamina = 10 << 8;
    vitals.stamina = vitals.max_stamina;
    let order = MoveCommand::Run(point).encode();
    world.apply(owner, &order);
    let position = |world: &LiveWorld, speed| {
        let walker = &world.slots[0].as_ref().unwrap().walker;
        assert_eq!(walker.moving, Some(pmode::RUN));
        assert_eq!((walker.path.velocity, walker.path.max_velocity), (speed, speed));
        assert_eq!(walker.path.target, [point.x, point.y]);
        walker.path.fixed
    };
    let [x, y] = position(&world, 2304);
    world.area.with_ctx(|ctx| ctx.apply_cold(unit, 2, unit));
    step(&mut world);
    assert_eq!(position(&world, 1536), [x + 24576, y]);
    step(&mut world);
    assert_eq!(position(&world, 2304), [x + 2 * 24576, y]);
    step(&mut world);
    assert_eq!(position(&world, 2304), [x + 2 * 24576 + 36864, y]);

    world.area.with_ctx(|ctx| ctx.apply_cold(unit, 3, unit));
    world.apply(owner, &order);
    let at = position(&world, 1536);
    world.apply(owner, &[0x54]);
    assert_eq!(world.slots[0].as_ref().unwrap().walker.path.velocity, 768);
    world.apply(owner, &[0x53]);
    assert_eq!(position(&world, 1536), at);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cold_walk_velocity_recovers_while_approaching_an_item() {
    let (mut world, peers) = two_players();
    let ([x, y], room, unit) = leave_start(&mut world, peers[1]);
    let st = &mut world.area.st;
    let guid = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", (x, y), room as u32, true, None).unwrap();
    world.game.clients[1].unit.as_mut().unwrap().stamina = 0;
    world.area.with_ctx(|ctx| ctx.apply_cold(unit, 2, unit));
    world.apply(peers[1], &interact(4, guid));
    let velocity = |world: &LiveWorld| {
        let st = &world.area.st;
        assert_eq!(st.units[unit as usize].mode, pmode::TOWN_WALK);
        assert_eq!(st.pending_interacts[&1].guid, guid);
        world.slots[1].as_ref().unwrap().walker.path.velocity
    };
    assert_eq!(velocity(&world), 768);
    step(&mut world);
    assert_eq!(velocity(&world), 768);
    step(&mut world);
    step(&mut world);
    assert_eq!(velocity(&world), 1536);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn distant_item_checks_the_attack_timer_before_replacing_the_path() {
    let (mut world, peers) = two_players();
    let ([x, y], room, unit) = leave_start(&mut world, peers[1]);
    let st = &mut world.area.st;
    let guid = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", (x, y), room as u32, true, None).unwrap();
    let pick = interact_ex(4, guid, 1);
    st.units[unit as usize].mode = pmode::ATTACK1;
    st.combat.current_skill.insert(unit, skill::ATTACK);
    assert!(st.frame > 5);
    let before = moving(&world, 1);
    world.apply(peers[1], &pick);
    assert_eq!(moving(&world, 1), before);
    assert_eq!(world.area.st.units[unit as usize].mode, pmode::ATTACK1);
    assert_eq!(world.area.st.combat.current_skill.get(&unit), Some(&skill::ATTACK));
    assert!(move_target(&world, 1).is_none());
    let pending = world.area.st.pending_interacts[&1];
    assert_eq!((pending.unit_type, pending.guid, pending.to_cursor()), (4, guid, true));

    schedule_end(&mut world, unit);
    world.apply(peers[1], &pick);
    assert_eq!(moving(&world, 1), Some(world.area.st.units[unit as usize].mode));
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM), 0);
    assert!(!world.area.st.combat.current_skill.contains_key(&unit));
    assert!(matches!(world.area.st.units[unit as usize].mode, pmode::TOWN_WALK | pmode::RUN));
    assert_eq!(move_target(&world, 1), Some((4, guid, room as u32)));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn opening_chests_advances_the_seed_from_object_initialization() {
    use crate::seed::Seed;

    let (mut world, _) = two_players();
    let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
    let (x, y) = area_pos(&world, 0);
    for (class, init, at) in [(5, 3, [x + 4, y]), (0x18d, 57, [x, y + 4])] {
        let act = &mut world.acts[0].as_mut().unwrap().world;
        let mut game = act.population.game_seed.read();
        let initial = game.fork();
        // The first two rolls avoid traps and locks. The third seeds the chest.
        let mut control = Seed::from_words(0, 98);
        *act.population.control_seed() = control.clone();
        control.draw();
        control.draw();
        let mut loot = Seed::from_initial(control.draw() % 0xfffe + 1);
        let index = act.population.units.len();
        let guid = act.create_object(&mut world.area.st.map, class, at, room, 0).unwrap();
        assert_eq!(act.object(guid).unwrap().shape.init, init);
        let unit = &act.population.units[index];
        assert_ne!(initial, loot);
        assert_eq!(unit.initial_seed, initial);
        assert_eq!(unit.seed, loot);
        assert_eq!(act.population.game_seed.read(), game);
        assert_eq!(act.population.control.read(), control);
        let digest = unit.words();
        assert!(digest.ends_with(&[loot.low(), 666]));

        world.with_frame_state(|state, area, game| super::operate_world_object(state, area, game, 0, guid)).unwrap().unwrap();
        let act = &world.act_slot(0).world;
        let unit = &act.population.units[index];
        assert_ne!(act.object(guid).unwrap().mode, 0);
        assert_eq!(unit.initial_seed, initial);
        assert_eq!(unit.words(), digest);
        control.draw();
        if init == 3 {
            // All four Act 1 Chest A picks are no-drops, with no nested or quality rolls.
            for _ in 0..4 {
                assert!(loot.draw_below(142) < 100);
            }
            assert_eq!(unit.seed, loot);
            assert_eq!(act.population.game_seed.read(), game);
        } else {
            // The sparkly chest rolls quality and branch on control, then treasure on the unit.
            control.draw();
            assert_ne!(unit.seed, loot);
        }
        assert_eq!(act.population.control.read(), control);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn object_approach_lifts_the_active_footprint_only_while_planning() {
    use crate::path::{CollisionMap, DynamicPath, FLAG_REMOVE_TARGET_COLLISION, PathEnv, RoomGrid, TargetRef, UnitKind};

    let (mut world, _) = two_players();
    let act = &mut world.acts[0].as_mut().unwrap().world;
    // Isolate the seal's collision from terrain and other occupants.
    let mut map = CollisionMap::default();
    let room = map.add_room(RoomGrid::new(80, 80, 40, 40, false));
    let guid = act.create_object(&mut map, 0x18a, [100, 100], room, 0).unwrap();
    let object = act.object(guid).unwrap();
    let target = super::object_target(act, object);
    assert_eq!(target.room, Some(room));
    assert!(target.removable.is_some());
    for lift in [false, true] {
        let mut path = DynamicPath::new_player(110, 100, Some(room), 2);
        path.set_target(Some(TargetRef { kind: UnitKind::Object, id: guid }));
        if !lift {
            path.flags &= !FLAG_REMOVE_TARGET_COLLISION;
        }
        path.add_unit_collision(&mut map);
        let before = map.rooms[room].cells.clone();
        let mut env = PathEnv {
            map: &mut map, target: Some(target), owner_collision_removable: true, can_be_in_town: true, seed: None,
        };
        assert!(path.calculate_path(&mut env, false) > 0);
        assert_eq!(path.saved_target == target.pos, lift);
        assert_eq!(map.rooms[room].cells, before);
    }

    // A previous placement stamp must not restore collision in a nonblocking mode.
    let mut open = object.clone();
    open.shape.has_collision[open.mode as usize] = 0;
    assert!(super::object_target(act, &open).removable.is_none());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn distant_object_checks_skill_cancellation_before_approaching() {
    let (mut world, peers) = two_players();
    let (at, room, unit) = leave_start(&mut world, peers[1]);
    let chest = world.acts[0].as_mut().unwrap().world.create_object(&mut world.area.st.map, 0x18d, at, room, 0).unwrap();
    let click = interact(2, chest);
    let end = schedule_end(&mut world, unit);
    let st = &mut world.area.st;
    st.units[unit as usize].mode = pmode::CAST;
    let skills = &st.combat.rules.as_ref().unwrap().skills;
    let protected = skills.iter().position(|row| row.flags & (1 << 31) == 0).unwrap() as i32;
    st.combat.current_skill.insert(unit, protected);
    world.apply(peers[1], &click);
    assert_eq!(world.slots[1].as_ref().unwrap().walker.target, None);
    let pending = world.area.st.pending_interacts[&1];
    assert_eq!((pending.unit_type, pending.guid, pending.to_cursor()), (2, chest, false));
    assert_eq!(world.area.st.units[unit as usize].mode, pmode::CAST);
    assert_eq!(world.area.st.combat.current_skill.get(&unit), Some(&protected));
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM), end);

    world.area.st.combat.current_skill.remove(&unit);
    world.apply(peers[1], &click);
    assert_eq!(world.slots[1].as_ref().unwrap().walker.target, Some(chest));
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM), 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn refused_pickup_waits_for_movement_completion_and_keeps_the_cursor_choice() {
    let (mut world, peers) = two_players();
    let ([x, y], room, unit) = leave_start(&mut world, peers[1]);
    let st = &mut world.area.st;
    let guid = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", (x, y), room as u32, true, None).unwrap();
    st.units[unit as usize].mode = pmode::ATTACK1;
    world.apply(peers[1], &interact_ex(4, guid, 1));
    step(&mut world);
    assert_eq!(moving(&world, 1), None);
    world.area.st.units[unit as usize].mode = pmode::NEUTRAL;
    let stopped = area_pos(&world, 1);
    for _ in 0..8 {
        step(&mut world);
    }
    assert_eq!(area_pos(&world, 1), stopped);
    assert!(world.area.st.loot.as_ref().unwrap().walks.is_empty());
    assert_eq!(world.area.st.pending_interacts[&1].guid, guid);

    world.apply(peers[1], &MoveCommand::Walk(Position { x: x as u16, y: y as u16 }).encode());
    assert!(moving(&world, 1).is_some());
    for _ in 0..200 {
        step(&mut world);
        if moving(&world, 1).is_none() {
            break;
        }
        assert!(on_ground(&world, guid));
    }
    assert!(!world.area.st.pending_interacts.contains_key(&1));
    let inv = world.area.st.loot.as_mut().unwrap().inventory(1);
    assert_eq!(inv.items[inv.hand_item().unwrap()].guid, guid);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn refused_pickup_is_consumed_even_when_the_retry_needs_another_path() {
    let (mut world, peers) = two_players();
    let ([x, y], room, unit) = leave_start(&mut world, peers[1]);
    let st = &mut world.area.st;
    let guid = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", (x, y), room as u32, true, None).unwrap();
    st.units[unit as usize].mode = pmode::ATTACK1;
    world.apply(peers[1], &interact(4, guid));
    world.area.st.units[unit as usize].mode = pmode::NEUTRAL;
    world.apply(peers[1], &MoveCommand::Walk(Position { x: x as u16, y: y as u16 }).encode());
    assert!(moving(&world, 1).is_some());
    // End the coordinate walk while the item is still out of reach.
    let stopped = area_pos(&world, 1);
    world.slots[1].as_mut().unwrap().walker.path.zero_path_points_size();
    step(&mut world);
    assert_eq!(move_target(&world, 1), Some((4, guid, room as u32)));
    assert!(!world.area.st.pending_interacts.contains_key(&1));
    assert_eq!(moving(&world, 1), None);
    assert_eq!(world.area.st.units[unit as usize].mode, pmode::TOWN_NEUTRAL);
    step(&mut world);
    assert_eq!(area_pos(&world, 1), stopped);
    assert!(crate::monster::live::distance_between((stopped, 2), ((x, y), 1)) > 4);
    assert!(on_ground(&world, guid));
    // A fresh click can start the approach again.
    world.apply(peers[1], &interact(4, guid));
    assert!(moving(&world, 1).is_some());
    assert_eq!(world.area.st.pending_interacts[&1].guid, guid);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn refused_object_replaces_the_pickup_but_preserves_the_item_path() {
    let (mut world, peers) = two_players();
    let ([x, y], room, unit) = leave_start(&mut world, peers[1]);
    let st = &mut world.area.st;
    let guid = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", (x, y), room as u32, true, None).unwrap();
    world.apply(peers[1], &interact(4, guid));
    let path = &world.slots[1].as_ref().unwrap().walker.path;
    let before = (path.fixed, path.target, path.target_unit);
    assert_eq!(move_target(&world, 1), Some((4, guid, room as u32)));
    let chest = world.acts[0].as_mut().unwrap().world.create_object(&mut world.area.st.map, 0x18d, [x, y], room, 0).unwrap();
    world.act_slot_mut(0).world.object_mut(chest).unwrap().shrine &= 0x7f;
    let skills = &world.area.st.combat.rules.as_ref().unwrap().skills;
    let protected = skills.iter().position(|row| row.flags & (1 << 31) == 0).unwrap() as i32;
    world.area.st.combat.current_skill.insert(unit, protected);
    world.apply(peers[1], &interact_ex(2, chest, 1));
    world.area.st.combat.current_skill.remove(&unit);
    let path = &world.slots[1].as_ref().unwrap().walker.path;
    assert_eq!((path.fixed, path.target, path.target_unit), before);
    assert!(moving(&world, 1).is_some());
    let pending = world.area.st.pending_interacts[&1];
    assert_eq!((pending.unit_type, pending.guid, pending.to_cursor()), (2, chest, true));
    for _ in 0..200 {
        step(&mut world);
        if !world.area.st.pending_interacts.contains_key(&1) {
            break;
        }
    }
    assert!(!world.area.st.pending_interacts.contains_key(&1));
    assert!(on_ground(&world, guid));
    assert_ne!(world.act_slot(0).world.object(chest).unwrap().mode, 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn movement_orders_check_the_cursor_before_replacing_a_path_in_town() {
    let (mut world, peers) = two_players();
    let ([x, y], room, unit) = leave_start(&mut world, peers[1]);
    let st = &mut world.area.st;
    let loot = st.loot.as_mut().unwrap();
    let guid = loot.place(&mut st.map, *b"gcv ", (x, y), room as u32, true, None).unwrap();
    let player = &st.units[unit as usize];
    let held = loot.place(&mut st.map, *b"gcv ", player.pos, player.room.unwrap(), true, None).unwrap();
    world.apply(peers[1], &interact_ex(4, held, 1));
    world.apply(peers[1], &interact(4, guid));
    let pending = world.area.st.pending_interacts[&1];
    let end = schedule_end(&mut world, unit);
    let before = moving(&world, 1);
    let sp1 = world.slots[1].as_ref().unwrap().walker.path.target;
    let point = Position { x: x as u16, y: y as u16 };
    let orders = [
        (MoveCommand::Walk(point), pmode::TOWN_NEUTRAL, None),
        (MoveCommand::Run(point), pmode::TOWN_WALK, None),
        (MoveCommand::WalkToUnit { unit_type: 4, unit_id: guid }, pmode::TOWN_NEUTRAL, Some((4, guid))),
        (MoveCommand::RunToUnit { unit_type: 4, unit_id: guid }, pmode::TOWN_WALK, Some((4, guid))),
    ];
    for mode in [pmode::NEUTRAL, pmode::WALK, pmode::RUN, pmode::TOWN_NEUTRAL, pmode::TOWN_WALK, pmode::ATTACK1] {
        world.area.st.units[unit as usize].mode = mode;
        for (order, _, _) in orders {
            world.apply(peers[1], &order.encode());
            let walker = &world.slots[1].as_ref().unwrap().walker;
            assert_eq!(world.area.st.units[unit as usize].mode, mode, "{order:?}");
            assert_eq!((walker.moving, walker.path.target, walker.entity_target), (before, sp1, None));
            assert_eq!(world.area.st.pending_interacts[&1], pending);
            assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM), end);
        }
    }

    let inv = world.area.st.loot.as_mut().unwrap().inventory(1);
    let hand = inv.hand_item().unwrap();
    inv.items.remove(hand);
    for (order, mode, entity) in orders {
        world.area.st.units[unit as usize].mode = mode;
        world.area.st.pending_interacts.insert(1, pending);
        world.apply(peers[1], &order.encode());
        let walker = &world.slots[1].as_ref().unwrap().walker;
        assert!(walker.moving.is_some(), "{order:?}");
        assert_eq!(walker.entity_target, entity);
        assert_eq!(world.area.st.pending_interacts.contains_key(&1), entity.is_none());
        assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM), 0);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn entity_movement_checks_attack_timing_and_skill_cancellation_before_clearing_interactions() {
    let (mut world, peers) = two_players();
    let (at, room, unit) = leave_start(&mut world, peers[1]);
    let chest = world.acts[0].as_mut().unwrap().world.create_object(&mut world.area.st.map, 0x18d, at, room, 0).unwrap();
    world.area.st.units[unit as usize].mode = pmode::ATTACK1;
    world.area.st.combat.current_skill.insert(unit, skill::ATTACK);
    assert!(world.area.st.frame > 5);
    world.apply(peers[1], &interact(2, chest));
    let pending = world.area.st.pending_interacts[&1];
    let run = MoveCommand::RunToUnit { unit_type: 2, unit_id: chest }.encode();
    world.apply(peers[1], &run);
    assert_eq!(world.area.st.units[unit as usize].mode, pmode::ATTACK1);
    assert_eq!(world.area.st.combat.current_skill[&unit], skill::ATTACK);
    assert_eq!(world.area.st.pending_interacts[&1], pending);

    let end = schedule_end(&mut world, unit);
    let skills = &world.area.st.combat.rules.as_ref().unwrap().skills;
    let protected = skills.iter().position(|row| row.flags & (1 << 31) == 0).unwrap() as i32;
    world.area.st.combat.current_skill.insert(unit, protected);
    world.apply(peers[1], &run);
    assert_eq!(world.area.st.combat.current_skill[&unit], protected);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM), end);
    assert_eq!(world.area.st.pending_interacts[&1], pending);

    world.area.st.combat.current_skill.insert(unit, skill::ATTACK);
    world.area.st.frame = end as u32 + 5;
    world.apply(peers[1], &run);
    assert_eq!(world.slots[1].as_ref().unwrap().walker.entity_target, Some((2, chest)));
    assert!(!world.area.st.combat.current_skill.contains_key(&unit));
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM), 0);
    assert!(!world.area.st.pending_interacts.contains_key(&1));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn accepted_entity_walk_clears_a_refused_object_interaction() {
    let (mut world, peers) = two_players();
    let (at, room, unit) = leave_start(&mut world, peers[1]);
    let chest = world.acts[0].as_mut().unwrap().world.create_object(&mut world.area.st.map, 0x18d, at, room, 0).unwrap();
    world.area.st.units[unit as usize].mode = pmode::ATTACK1;
    world.apply(peers[1], &interact(2, chest));
    assert_eq!(world.area.st.pending_interacts[&1].guid, chest);
    world.area.st.units[unit as usize].mode = pmode::NEUTRAL;
    world.apply(peers[1], &MoveCommand::WalkToUnit { unit_type: 2, unit_id: chest }.encode());
    assert_eq!(world.slots[1].as_ref().unwrap().walker.entity_target, Some((2, chest)));
    assert!(!world.area.st.pending_interacts.contains_key(&1));
    for _ in 0..200 {
        step(&mut world);
        if moving(&world, 1).is_none() {
            break;
        }
    }
    assert_eq!(moving(&world, 1), None);
    assert_eq!(world.act_slot(0).world.object(chest).unwrap().mode, 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn distant_item_allows_town_modes_only_with_an_empty_cursor() {
    let (mut world, peers) = two_players();
    let ([x, y], room, unit) = leave_start(&mut world, peers[1]);
    let st = &mut world.area.st;
    let loot = st.loot.as_mut().unwrap();
    let guid = loot.place(&mut st.map, *b"gcv ", (x, y), room as u32, true, None).unwrap();
    let player = &st.units[unit as usize];
    let held = loot.place(&mut st.map, *b"gcv ", player.pos, player.room.unwrap(), true, None).unwrap();
    world.apply(peers[1], &interact_ex(4, held, 1));
    let inv = world.area.st.loot.as_mut().unwrap().inventory(1);
    let hand = inv.hand_item().unwrap();
    assert_eq!(inv.items[hand].guid, held);

    let pick = interact(4, guid);
    world.area.st.units[unit as usize].mode = pmode::TOWN_NEUTRAL;
    world.apply(peers[1], &pick);
    assert_eq!(world.area.st.units[unit as usize].mode, pmode::TOWN_NEUTRAL);
    assert!(world.area.st.loot.as_ref().unwrap().walks.is_empty());
    let pending = world.area.st.pending_interacts[&1];
    assert_eq!((pending.unit_type, pending.guid, pending.to_cursor()), (4, guid, false));
    world.area.st.loot.as_mut().unwrap().inventory(1).items.remove(hand);
    for mode in [pmode::TOWN_NEUTRAL, pmode::TOWN_WALK] {
        world.area.st.units[unit as usize].mode = mode;
        world.apply(peers[1], &pick);
        assert!(matches!(world.area.st.units[unit as usize].mode, pmode::TOWN_WALK | pmode::RUN));
    }
}

/// 0x16 and 0x13 on ground items within reach pick them while the player runs: the run keeps
/// its path and the player goes on toward its goal.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_running_player_picks_items_within_reach_and_runs_on() {
    let (mut world, peers) = two_players();
    let (first, second) = (gold_pile(&mut world, 1), gold_pile(&mut world, 1));
    let start = walk_pos(&world, 1);
    start_run(&mut world, peers[1], 1);
    let (mode, path_target) = (moving(&world, 1), world.slots[1].as_ref().unwrap().walker.path.target);

    world.apply(peers[1], &interact_ex(4, first, 0));
    world.apply(peers[1], &interact(4, second));
    assert!(!on_ground(&world, first) && !on_ground(&world, second), "both piles left the ground");
    assert_eq!(gold(&mut world, 1), 100);
    assert_eq!(moving(&world, 1), mode, "the run goes on");
    assert_eq!(world.slots[1].as_ref().unwrap().walker.path.target, path_target);

    for _ in 0..10 {
        step(&mut world);
    }
    assert_ne!(walk_pos(&world, 1), start, "the player walked on");
    for _ in 0..200 {
        if moving(&world, 1).is_none() {
            break;
        }
        step(&mut world);
    }
    let end = walk_pos(&world, 1);
    let ran = end.0.abs_diff(start.0).max(end.1.abs_diff(start.1));
    assert!(ran >= 8, "the run ended at {end:?}, {ran} from {start:?}");
}

/// 0x16 on a ground item out of reach while the player runs: the walk to the item replaces the
/// run and picks the item up on arrival.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_running_player_turns_to_a_far_item_and_picks_it_on_arrival() {
    let (mut world, peers) = two_players();
    let pile = gold_pile(&mut world, 1);
    let pile_at = world.area.st.loot.as_ref().unwrap().items.iter().find(|g| g.item.guid == pile).unwrap().item.pos;
    start_run(&mut world, peers[1], 1);
    let mut far = false;
    for _ in 0..40 {
        step(&mut world);
        let at = area_pos(&world, 1);
        if crate::monster::live::distance_between((at, 2), (pile_at, 1)) > 4 {
            far = true;
            break;
        }
    }
    assert!(far && moving(&world, 1).is_some(), "the player runs beyond reach of the pile");

    world.apply(peers[1], &interact_ex(4, pile, 0));
    assert!(on_ground(&world, pile), "no pickup out of reach");
    assert_eq!(world.slots[1].as_ref().unwrap().walker.entity_target, Some((4, pile)));
    assert!(moving(&world, 1).is_some());
    let mut picked = false;
    for _ in 0..60 {
        step(&mut world);
        if !on_ground(&world, pile) {
            picked = true;
            break;
        }
    }
    assert!(picked, "the pile is still on the ground; the player is at {:?}", area_pos(&world, 1));
    assert_eq!(gold(&mut world, 1), 50);
}

/// 0x16 on another player within reach while the player runs: the trade request goes out and
/// the run goes on.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_running_player_requests_a_trade_within_reach_and_runs_on() {
    let (mut world, peers) = two_players();
    start_run(&mut world, peers[0], 0);
    let mode = moving(&world, 0);
    world.apply(peers[0], &interact_ex(0, 2, 0));
    assert!(has(&world.flush(peers[0], false).concat(), &[0x77, 0]));
    assert!(has(&world.flush(peers[1], false).concat(), &[0x77, 1]));
    assert_eq!(moving(&world, 0), mode, "the run goes on");
    let start = walk_pos(&world, 0);
    for _ in 0..10 {
        step(&mut world);
    }
    assert_ne!(walk_pos(&world, 0), start, "the player walked on");
    assert_eq!(moving(&world, 0), mode);
}
