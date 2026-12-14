//! A body refresh belongs to the room, while item stat changes follow the owner.

use super::super::{amazon_summons::take_packets, inventory_moves::check_body_reveal};
use super::*;
use crate::item::{affix::ModList, generate::stat as item_stat, replenish::STAT_REPLENISH_QUANTITY};
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, item_commands::parse_item_stat};

fn stack(item: &mut Item) {
    equipped(4)(item);
    item.page = PAGE_NONE;
    item.quality = 4;
    item.flags |= flag::IDENTIFIED;
    item.set(item_stat::QUANTITY, 1);
    item.set(item_stat::MAXDURABILITY, 10);
    item.set(item_stat::DURABILITY, 10);
    let mut list = ModList { flags: 0x40, ..Default::default() };
    list.add(STAT_REPLENISH_QUANTITY, 0, 10);
    item.mods.push(list);
}

fn body_messages(packets: &[Vec<u8>], body: u32) -> Vec<ServerMessage> {
    packets.iter().filter(|p| matches!(p[0], 0x47 | 0x48 | 0x7D | 0x9D))
        .map(|p| ServerMessage::decode(p).unwrap())
        .filter(|m| match m {
            ServerMessage::Relator1(u) => u.unit_id == body,
            ServerMessage::Relator2(u) => u.unit_id == body,
            ServerMessage::SetItemState(u) => u.unit_id == body,
            ServerMessage::ItemOwned(i) => i.owner_id == body,
            _ => false,
        }).collect()
}

fn direct_stats(packets: &[Vec<u8>]) -> Vec<(u32, u16, u32)> {
    packets.iter().filter(|p| p[0] == 0x3E).map(|p| {
        let stat = parse_item_stat(p).unwrap();
        (stat.item.0, stat.stat, stat.value)
    }).collect()
}

fn body_updates(packets: &[Vec<u8>], body: u32) -> Vec<&[u8]> {
    packets.iter().map(Vec::as_slice).filter(|p| {
        matches!(p[0], 0x0D | 0x76 | 0xA7..=0xAA) && p[1] == 0 && p[2..6] == body.to_le_bytes()
    }).collect()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fresh_body_follows_owner_inventory_and_dead_for_each_viewer() {
    let (mut area, mut game) = area_with_two_observers(0);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let original = carry(&mut loot, b"cap ", equipped(1));
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area.sync_players_in(&game);
    area.player_death(0);
    area.sync_players_out(&mut game);
    let body = area.st.combat.corpses[0].guid;
    area.game_loop(&mut game).unwrap();
    for viewer in 0..3 {
        let packets = take_packets(&mut game, viewer);
        let assign = packets.iter().position(|p| p[0] == 0x8E).unwrap();
        let updates = body_updates(&packets, body);
        if viewer == 2 {
            assert!(updates.is_empty());
            assert!(!packets.iter().any(|p| p[0] == 0x74));
            continue;
        }
        check_body_reveal(&packets, body, true);
        let take = packets.iter().position(|p| matches!(ServerMessage::decode(p),
            Ok(ServerMessage::ItemOwned(i)) if i.owner_id == ARCHER_GUID && i.item_id == original && i.action == action::UNEQUIP
        )).unwrap();
        let dead = packets.iter().position(|p| p[0] == 0x0D && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6] == 9).unwrap();
        let create = packets.iter().position(|p| p[0] == 0x59 && p[1..5] == body.to_le_bytes()).unwrap();
        assert!(assign < take && take < dead && dead < create);
        assert_eq!(packets[take..=dead].iter().map(|p| p[0]).collect::<Vec<_>>(), [0x9D, 0x47, 0x48, 0x0D]);
        assert_eq!(updates.iter().map(|p| p[0]).collect::<Vec<_>>(), [0xAA, 0x0D, 0x76, 0x0D, 0xA7, 0xA8]);
        assert_eq!(updates[1], updates[3]);
        assert_eq!((updates[1][6], updates[4][6], updates[5][7]), (9, 7, 105));
    }
    assert!(!area.st.combat.corpses[0].states.has_changes());
    game.clients[2].adjacent_rooms.push(1);
    area.game_loop(&mut game).unwrap();
    for viewer in 0..3 {
        let packets = take_packets(&mut game, viewer);
        let updates = body_updates(&packets, body);
        if viewer == 2 {
            check_body_reveal(&packets, body, false);
            assert_eq!(updates.iter().map(|p| p[0]).collect::<Vec<_>>(), [0xAA, 0x0D, 0x76]);
        } else {
            assert!(updates.is_empty());
        }
    }
}

fn placement(area: &mut Area, game: &mut Game, fresh: bool) -> u32 {
    let body = area.st.combat.corpses[0].guid;
    area.game_loop(game).unwrap();
    for viewer in 0..3 {
        let packets = take_packets(game, viewer);
        if game.clients[viewer].adjacent_rooms.contains(&1) {
            check_body_reveal(&packets, body, fresh);
        } else {
            assert!(!packets.iter().any(|p| p[0] == 0x74));
        }
        assert!(body_messages(&packets, body).is_empty());
    }
    body
}

fn check_refill(area: &mut Area, game: &mut Game, body: u32, away: Option<usize>) {
    let loot = area.st.loot.as_ref().unwrap();
    let stack = &loot.corpses[0].inventory.items[0];
    let guid = stack.guid;
    let equipped = stack.mode == imode::EQUIPMENT;
    assert_ne!(stack.flags & flag::BROKEN, 0);
    assert_eq!(loot.replenish_timers[&guid], 251);
    for client in &mut game.clients {
        client.act = Some(0);
        client.level_act = Some(0);
    }
    if away == Some(0) {
        // The body must wake its own act while the owner is in a different one.
        game.clients[0].room = Some(4);
        game.clients[0].adjacent_rooms = vec![4];
        game.clients[0].act = Some(1);
        game.clients[0].level_act = Some(1);
    } else if away == Some(1) {
        // The watcher's unit has reached the body, but the client still holds only room 2.
        game.clients[1].adjacent_rooms = vec![2];
        game.clients[1].unit_room = Some(1);
    }
    // The second watcher acquires the body on the very frame it refreshes.
    game.clients[2].adjacent_rooms.push(1);
    game.frame = 250;
    area.game_loop(game).unwrap();
    let mut refresh = Vec::new();
    if equipped {
        refresh.push(ServerMessage::SetItemState(s2c::SetItemState {
            unit_type: 0, unit_id: body, item_id: guid, flag: 0x200, set: 0x200,
        }));
    }
    refresh.push(ServerMessage::Relator1(s2c::Relator1 { unit_id: body, ..Default::default() }));
    refresh.push(ServerMessage::Relator2(s2c::Relator2 { unit_id: body, ..Default::default() }));
    for viewer in 0..3 {
        let packets = take_packets(game, viewer);
        if viewer == 2 {
            check_body_reveal(&packets, body, false);
            assert_eq!(body_updates(&packets, body).len(), 3);
        } else {
            assert!(body_updates(&packets, body).is_empty());
        }
        let expected: &[_] = if viewer == 2 || away == Some(viewer) { &[] } else { &refresh };
        assert_eq!(body_messages(&packets, body), expected, "viewer {viewer}");
        assert!(body_messages(&packets, ARCHER_GUID).is_empty());
        if viewer == 0 {
            assert_eq!(direct_stats(&packets), [(guid, 70, 1), (guid, 72, 10)]);
        } else {
            assert!(direct_stats(&packets).is_empty());
        }
    }
    let inv = &area.st.loot.as_ref().unwrap().corpses[0].inventory;
    assert!(!inv.refresh && inv.updates.is_empty());
    assert_eq!(inv.items[0].flags & (flag::BROKEN | flag::RESTORED), 0);

    // Neither the idle frame nor an ordinary increment replays the restoration.
    for frame in [252, 502] {
        game.frame = frame - 1;
        area.game_loop(game).unwrap();
        for viewer in 0..3 {
            let packets = take_packets(game, viewer);
            assert!(body_messages(&packets, body).is_empty());
            if frame == 502 && viewer == 0 {
                assert_eq!(direct_stats(&packets), [(guid, 70, 2)]);
            } else {
                assert!(direct_stats(&packets).is_empty());
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn depleted_stack_on_fresh_body_refreshes_previous_viewers_once() {
    for away in [None, Some(0), Some(1)] {
        let (mut area, mut game) = area_with_two_observers(0);
        let mut loot = Loot::new(loot_data(), LOOT_SEED);
        let original = carry(&mut loot, b"jav ", stack);
        area.st.loot = Some(loot);
        install_arms(&mut area);
        area.sync_players_in(&game);
        area.with_ctx(|ctx| ctx.bow_decrease_quantity(0, false));
        assert_ne!(item(&area, original).flags & flag::BROKEN, 0);
        area.player_death(0);
        area.sync_players_out(&mut game);
        let body = placement(&mut area, &mut game, true);
        let clone = &area.st.loot.as_ref().unwrap().corpses[0].inventory.items[0];
        assert_ne!(clone.guid, original);
        assert_eq!(clone.mode, imode::EQUIPMENT);
        check_refill(&mut area, &mut game, body, away);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn loaded_body_refreshes_but_only_equipment_sends_item_state() {
    for equipped in [true, false] {
        let (mut area, mut game) = area_with_two_observers(0);
        let body = area.loaded_body_guid(ARCHER_GUID);
        let mut saved = Loot::new(loot_data(), LOOT_SEED);
        carry(&mut saved, b"jav ", |item| {
            stack(item);
            item.flags |= flag::BROKEN;
            item.set(item_stat::QUANTITY, 0);
            item.set(item_stat::DURABILITY, 0);
            if !equipped {
                stored(0, 0, None)(item);
                item.body_loc = 0;
            }
        });
        let list = saved.carried_item_list(0);
        let records = d2_save::item_save::read_item_list(&list, &mut 0, saved.data.item_save.as_ref().unwrap()).unwrap();
        let mut loot = Loot::new(loot_data(), LOOT_SEED);
        loot.load_corpse_items(0, 0, body, &records, &list, false).unwrap();
        assert_eq!(loot.corpses[0].inventory.items[0].mode == imode::EQUIPMENT, equipped);
        area.st.loot = Some(loot);
        install_arms(&mut area);
        game.clients[0].corpses.push(body);
        area.place_loaded_body(0, body, (104, 104), Some(1));
        game.clients[2].adjacent_rooms.push(1);
        placement(&mut area, &mut game, false);
        area.clear_corpses(&mut game, 2, 1);
        game.clients[2].adjacent_rooms = vec![3];
        check_refill(&mut area, &mut game, body, None);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn recovered_equipment_preserves_partial_resources_only_when_worn() {
    for occupied in [false, true] {
        let (mut area, mut game) = area_with_two_observers(0);
        let body = area.loaded_body_guid(ARCHER_GUID);
        let mut saved = Loot::new(loot_data(), LOOT_SEED);
        carry(&mut saved, b"cap ", |i| {
            equipped(1)(i);
            i.page = PAGE_NONE;
        });
        let list = saved.carried_item_list(0);
        let records = d2_save::item_save::read_item_list(&list, &mut 0, saved.data.item_save.as_ref().unwrap()).unwrap();
        let mut loot = Loot::new(loot_data(), LOOT_SEED);
        if occupied {
            carry(&mut loot, b"cap ", equipped(1));
        }
        loot.load_corpse_items(0, 0, body, &records, &list, false).unwrap();
        let cap = &mut loot.corpses[0].inventory.items[0];
        let guid = cap.guid;
        cap.set(stat::MAXHP, 20 << 8);
        cap.set(cstat::MAXMANA, 24 << 8);
        cap.set(cstat::MAXSTAMINA, 32 << 8);
        area.st.loot = Some(loot);
        install_arms(&mut area);
        game.clients[0].corpses.push(body);
        area.place_loaded_body(0, body, (104, 104), Some(1));
        placement(&mut area, &mut game, false);
        strong(&mut area);
        let player = &mut area.st.units[0];
        player.set(stat::MAXHP, 80 << 8);
        player.set(stat::HITPOINTS, 40 << 8);
        player.set(cstat::MAXMANA, 96 << 8);
        player.set(cstat::MANA, 24 << 8);
        player.set(cstat::MAXSTAMINA, 96 << 8);
        player.set(cstat::STAMINA, 72 << 8);
        area.sync_players_out(&mut game);

        assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, body, false), Some(Status::Ok));
        assert_eq!(item(&area, guid).mode, if occupied { imode::CONTAINER } else { imode::EQUIPMENT });
        let vitals = game.clients[0].unit.unwrap();
        let (life, mana, stamina) = if occupied { (80, 96, 96) } else { (100, 120, 128) };
        assert_eq!((vitals.max_life, vitals.max_mana, vitals.max_stamina), (life << 8, mana << 8, stamina << 8));
        assert_eq!((vitals.hitpoints, vitals.mana, vitals.stamina), (life << 7, mana << 6, 3 * stamina << 6));
        area.sync_players_in(&game);
        let base = area.st.units[0].base_stats();
        assert_eq!((base[&stat::MAXHP], base[&cstat::MAXMANA], base[&cstat::MAXSTAMINA]), (80 << 8, 96 << 8, 96 << 8));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn recovered_body_equipment_keeps_disabled_only_in_the_backpack() {
    let (mut area, mut game) = area_with_two_observers(0);
    let body = area.loaded_body_guid(ARCHER_GUID);
    let mut saved = Loot::new(loot_data(), LOOT_SEED);
    for (code, loc) in [(b"cap ", 1), (b"hax ", 4)] {
        carry(&mut saved, code, |i| {
            equipped(loc)(i);
            i.page = PAGE_NONE;
        });
    }
    let list = saved.carried_item_list(0);
    let records = d2_save::item_save::read_item_list(&list, &mut 0, saved.data.item_save.as_ref().unwrap()).unwrap();
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    carry(&mut loot, b"cap ", equipped(1));
    loot.load_corpse_items(0, 0, body, &records, &list, false).unwrap();
    let held = &loot.corpses[0].inventory.items;
    let (cap, axe) = (held[0].guid, held[1].guid);
    assert!(held.iter().all(|i| i.flags & flag::DISABLED != 0));
    area.st.loot = Some(loot);
    install_arms(&mut area);
    game.clients[0].corpses.push(body);
    area.place_loaded_body(0, body, (104, 104), Some(1));
    placement(&mut area, &mut game, false);
    strong(&mut area);
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, body, false), Some(Status::Ok));
    assert_eq!(item(&area, cap).mode, imode::CONTAINER);
    assert_eq!(item(&area, axe).mode, imode::EQUIPMENT);
    area.game_loop(&mut game).unwrap();
    let packets = item_packets(&take_packets(&mut game, 0));
    let stored = of(&packets, cap);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].action, ItemAction::PutInContainer);
    assert_ne!(stored[0].flags & flag::DISABLED, 0);
    assert_eq!(of(&packets, axe)[0].flags & flag::DISABLED, 0);
    assert!(of(&item_packets(&take_packets(&mut game, 1)), cap).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn partial_pickup_refreshes_only_the_picker() {
    let (mut area, mut game) = area_with_two_observers(0);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    carry(&mut loot, b"cap ", equipped(1));
    carry(&mut loot, b"qui ", equipped(3));
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area.sync_players_in(&game);
    area.player_death(0);
    area.sync_players_out(&mut game);
    let body = placement(&mut area, &mut game, true);
    assert!(area.resurrect(&mut game, 0, 1));
    strong(&mut area);
    let loot = area.st.loot.as_mut().unwrap();
    carry(loot, b"qui ", equipped(3));
    for cell in 0..40 {
        carry(loot, b"hp1 ", stored(cell % 10, cell / 10, None));
    }
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, body, false), Some(Status::Ok));
    let remaining = &area.st.loot.as_ref().unwrap().corpses[0].inventory.items;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].body_loc, 3);
    area.st.units[0].queue.push(QueuedMsg::Precache { class_id: 62 });
    area.game_loop(&mut game).unwrap();
    for viewer in 0..2 {
        let packets = take_packets(&mut game, viewer);
        assert!(body_messages(&packets, body).is_empty());
        assert!(body_updates(&packets, body).is_empty());
        assert!(body_messages(&packets, ARCHER_GUID).iter().any(|m| matches!(m, ServerMessage::Relator1(_))));
        let refresh = packets.iter().position(|p| matches!(ServerMessage::decode(p),
            Ok(ServerMessage::Relator2(u)) if u.unit_id == ARCHER_GUID
        )).unwrap();
        let queued = packets.iter().position(|p| p[0] == 0xA4).unwrap();
        let sound = packets.iter().position(|p| matches!(ServerMessage::decode(p),
            Ok(ServerMessage::PlaySound(s)) if s.unit_id == ARCHER_GUID && s.sound == 0x17
        ));
        assert!(refresh < queued);
        assert_eq!(sound.is_some(), viewer == 0);
        if let Some(sound) = sound {
            assert!(queued < sound);
        }
    }
}
