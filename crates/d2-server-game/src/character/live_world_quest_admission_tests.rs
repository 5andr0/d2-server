//! The first quest record sent to a loaded player already reflects the placed inventory.

use std::{num::NonZeroU32, path::PathBuf};

use super::{LivePlayer, LiveWorld, STAT_HITPOINTS, STAT_MAXHP, itemtail_tests::messages, restored_quest_items};
use crate::{
    character::{CharacterAdmission, PreparedCharacterTables},
    data_source::DataRoot,
    item::{
        affix::ModList,
        generate::{PAGE_NONE, mode, stat},
        ground::Loot,
        item_save_replenish_tests::{installed, make_item},
        pickup::{Inventory, PAGE_INVENTORY},
        trade::PAGE_TRADE_PARTNER,
    },
    multi_peer::{ConnectionId, LiveDeparture, Peer, PeerIdentity},
    quest::{QuestItem, code, int, qs, real, set},
    save_transfer::UploadGameSpec,
};
use d2_gs::d2gs_messages::ServerMessage;

#[path = "akara_meshif_live_tests.rs"]
mod akara_meshif_live_tests;

pub(super) fn save(tables: &PreparedCharacterTables, name: &str, list: &[u8]) -> Vec<u8> {
    let empty = tables.empty_save(name, 0, true).unwrap();
    let stats = [(STAT_HITPOINTS, 50 << 8), (STAT_MAXHP, 50 << 8)];
    tables.write_with_carried_and_stats(&empty, true, list, &stats).unwrap()
}

pub(super) fn load(tables: &PreparedCharacterTables, name: &str, bytes: &[u8], guid: u32) -> (CharacterAdmission, LivePlayer) {
    load_at(tables, name, bytes, guid, 0)
}

pub(super) fn load_at(tables: &PreparedCharacterTables, name: &str, bytes: &[u8], guid: u32, difficulty: u8) -> (CharacterAdmission, LivePlayer) {
    let spec = UploadGameSpec { char_name: name, expansion: true, hardcore: false, difficulty, ladder: false, is_bnet: false };
    let mut admission = CharacterAdmission::from_network_save(bytes, &spec, tables).unwrap().unwrap();
    let id = NonZeroU32::new(guid).unwrap();
    if let crate::session::ApplicationLoad::Refused(error) = admission.load_for_peer(id).unwrap() {
        panic!("load refused for {name} with {error:?}");
    }
    let player = admission.live_player(id).unwrap();
    assert!(!player.created && player.items.is_some());
    (admission, player)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn saved_prison_of_ice_holders_check_difficulty_on_start_join_refresh_and_departure() {
    use d2_save::save_header::checksum;

    let (data, tables) = installed();
    let holder = |name: &str, guid, difficulty| {
        let mut loot = Loot::new(data.clone(), 1);
        // The extended potion saves its modifier list. The compact scroll saves a base stat.
        let mut potion = make_item(&data.tables, 500, b"ice ", mode::CONTAINER, PAGE_INVENTORY, 0);
        let mut list = ModList { flags: 0x40, ..ModList::default() };
        list.add(stat::QUESTITEMDIFFICULTY, 0, difficulty);
        potion.mods.push(list);
        let mut scroll = make_item(&data.tables, 501, b"tr2 ", mode::CONTAINER, PAGE_INVENTORY, 0);
        scroll.pos = (2, 0);
        scroll.set(stat::QUESTITEMDIFFICULTY, difficulty);
        loot.inventory(0).items.extend([potion, scroll]);
        let mut bytes = save(&tables, name, &loot.carried_item_list(0));
        bytes[0x25] = 5; // Completed Normal in expansion.
        let sum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
        load_at(&tables, name, &bytes, guid, 1).1
    };
    let current = holder("Current", 1, 1);
    let lower = holder("Lower", 2, 0);
    let check = |world: &LiveWorld, peer, eligible, count| {
        let client = world.index(peer).unwrap();
        let loot = world.area.st.loot.as_ref().unwrap();
        let inv = loot.inventories.iter().find(|inv| inv.client == client).unwrap();
        let q = world.area.quests().unwrap();
        let player = q.player_by_client(client).unwrap();
        for item in [code(b"ice "), code(b"tr2 ")] {
            assert!(inv.items.iter().any(|i| i.code == item), "both items must survive placement");
            assert_eq!(q.has_item(player, item), eligible);
        }
        assert_eq!(q.quest(int::PRISON_OF_ICE).sp.a5q3.potions, count);
    };
    for (first, second, first_valid) in [(&current, &lower, true), (&lower, &current, false)] {
        let mut world = new_world(first);
        let host = admit(&mut world, first);
        let initial = i32::from(first_valid);
        check(&world, host, first_valid, initial);
        let quest = world.area.quests().unwrap().quest(int::PRISON_OF_ICE);
        let started = (quest.state, quest.prev);
        assert_eq!(started == (3, 4), first_valid);
        let guest = admit(&mut world, second);
        check(&world, guest, !first_valid, 1);
        let quest = world.area.quests().unwrap().quest(int::PRISON_OF_ICE);
        assert_eq!((quest.state, quest.prev), started);

        let mut quests = world.area.st.quests.take().unwrap();
        crate::world::object_effects::sync_quest_state(&world.act_slot(0).world, &world.area, &world.game, &mut quests);
        world.area.st.quests = Some(quests);
        check(&world, host, first_valid, 1);
        check(&world, guest, !first_valid, 1);
        let client = world.index(guest).unwrap();
        let player = world.area.quests().unwrap().player_by_client(client).unwrap();
        if first_valid {
            // After the last refresh the guest sees a partner's potion and holds a new scroll.
            let mut offer = make_item(&data.tables, 600, b"ice ", mode::CONTAINER, PAGE_TRADE_PARTNER, 0);
            offer.set(stat::QUESTITEMDIFFICULTY, 1);
            let mut hand = make_item(&data.tables, 601, b"tr2 ", mode::CURSOR, PAGE_NONE, 0);
            hand.set(stat::QUESTITEMDIFFICULTY, 1);
            world.area.st.loot.as_mut().unwrap().inventory(client).items.extend([offer, hand]);
        }
        world.depart(guest, LiveDeparture::Dropped);
        let q = world.area.quests().unwrap();
        assert_eq!(q.has_item(player, code(b"ice ")), !first_valid);
        assert!(q.has_item(player, code(b"tr2 ")));
        check(&world, host, first_valid, initial);
        world.depart(host, LiveDeparture::Left);
        assert_eq!(world.area.quests().unwrap().quest(int::PRISON_OF_ICE).sp.a5q3.potions, 0);
    }
}

fn new_world(player: &LivePlayer) -> LiveWorld {
    let data = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    LiveWorld::create(&DataRoot::legacy(&data), player, 1).unwrap()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_npc_intro_reset_survives_departure_and_cold_town_return() {
    use crate::{character::save_file::NpcIntroBanks, egress::frame::STATE_IN_GAME};
    use d2_gs::d2gs_messages::{ClientMessage, c2s, s2c};
    use d2_save::{save_header::checksum, save_sections::{STATS_OFFSET, read_npc_introductions}};

    let (_, tables) = installed();
    let name = "Sage";
    let empty = tables.empty_save(name, 0, false).unwrap();
    let stats = [(STAT_HITPOINTS, 50 << 8), (STAT_MAXHP, 50 << 8)];
    let mut bytes = tables.write_with_carried_and_stats(&empty, false, b"JM\0\0", &stats).unwrap();
    // Akara is present in both banks. Only her secondary bit should clear.
    let spoken = [0x2cu64, 0x40, 0x08].map(u64::to_le_bytes);
    let mut secondary = [0x14u64, 0x02, 0x20].map(u64::to_le_bytes);
    for (dst, word) in bytes[STATS_OFFSET - 48..STATS_OFFSET].chunks_exact_mut(8).zip(spoken.into_iter().chain(secondary)) {
        dst.copy_from_slice(&word);
    }
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());

    let enter = |bytes: &[u8]| {
        let spec = UploadGameSpec { char_name: name, expansion: false, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
        let mut admission = CharacterAdmission::from_network_save(bytes, &spec, &tables).unwrap().unwrap();
        let id = NonZeroU32::new(1).unwrap();
        if let crate::session::ApplicationLoad::Refused(error) = admission.load_for_peer(id).unwrap() {
            panic!("Classic load refused: {error:?}");
        }
        let player = admission.live_player(id).unwrap();
        assert!(!player.created && !player.expansion);
        let mut world = new_world(&player);
        let peer = admit(&mut world, &player);
        world.game.clients[0].connection_state = STATE_IN_GAME;
        (world, peer, admission)
    };
    let check_entry = |world: &mut LiveWorld, peer, level, expected: &[ServerMessage]| {
        world.frame(world.game.frame + 1, Default::default()).unwrap();
        assert_eq!(world.area.quests().unwrap().players[0].level, Some(level));
        let lists: Vec<_> = messages(world, peer).into_iter().filter(|m| matches!(m, ServerMessage::ActNpcFlags(_))).collect();
        assert_eq!(lists, expected);
    };
    let reset = |monstats| ClientMessage::PlayNpcMessage(c2s::PlayNpcMessage { monstats }).encode();
    let (mut world, peer, mut admission) = enter(&bytes);
    check_entry(&mut world, peer, 1, &[]);
    let before = NpcIntroBanks { difficulty: 0, spoken: 0x2c, intro2: 0x14 };
    assert_eq!(world.save_state(peer).intro, Some(before));
    world.apply(peer, &reset(0x94));
    world.depart(peer, LiveDeparture::Left);
    let departed = world.save_state(peer);
    let after = NpcIntroBanks { intro2: 0x10, ..before };
    assert_eq!(departed.intro, Some(after));
    admission.set_live_save(departed);
    let returned = admission.network_save().unwrap().unwrap();
    drop(world);

    let banks = read_npc_introductions(&returned).unwrap();
    secondary[0] = 0x10u64.to_le_bytes();
    assert_eq!(banks.primary, spoken);
    assert_eq!(banks.secondary, secondary);
    let (mut world, peer, _) = enter(&returned);
    check_entry(&mut world, peer, 1, &[]);
    assert_eq!(world.save_state(peer).intro, Some(after));

    // Return from the Cold Plains once with Kashya remaining and once with an empty list.
    let mut flags = vec![0xffff; 12];
    flags[0] = 0x9b;
    let kashya = ServerMessage::ActNpcFlags(s2c::ActNpcFlags { act: 0, flags });
    for remaining in [true, false] {
        if !remaining {
            world.apply(peer, &reset(0x9b));
        }
        world.host_init_level(0, 3, 0).unwrap();
        check_entry(&mut world, peer, 3, &[]);
        world.host_init_level(0, 1, 0).unwrap();
        check_entry(&mut world, peer, 1, if remaining { std::slice::from_ref(&kashya) } else { &[] });
        let intro2 = if remaining { 0x10 } else { 0 };
        assert_eq!(world.save_state(peer).intro, Some(NpcIntroBanks { intro2, ..before }));
    }
}

pub(super) fn admit(world: &mut LiveWorld, player: &LivePlayer) -> Peer {
    let guid = player.client.guid;
    let peer = Peer { identity: PeerIdentity(guid as u16), connection: ConnectionId(u64::from(guid)) };
    world.admit(peer, player.client.clone(), player, &[], None, &|_, _, _| Ok(())).unwrap();
    assert!(world.area.st.loot.as_ref().unwrap().quest_item_events.is_empty());
    peer
}

fn blade_holder(world: &LiveWorld, peer: Peer, count: i32, started: bool) -> u32 {
    let client = world.index(peer).unwrap();
    let loot = world.area.st.loot.as_ref().unwrap();
    let inventory = loot.inventories.iter().find(|inv| inv.client == client).unwrap();
    let guid = inventory.items.iter().find(|item| item.code == code(b"g33 ")).unwrap().guid;
    let quests = world.area.quests().unwrap();
    let player = quests.player_by_client(client).unwrap();
    let blade = quests.quest(int::BLADE);
    assert_eq!(quests.players[player].items, [QuestItem { guid, code: code(b"g33 "), quest: int::BLADE + 1 }]);
    assert_eq!((blade.sp.a3q3.blade_item_count, blade.state, blade.prev), (count, 4, 4));
    assert_eq!(quests.qget(player, real::BLADE, qs::STEP5), started);
    assert!(!quests.qget(player, real::BLADE, qs::STEP9), "only a pickup sets the sound latch");
    guid
}

#[test]
fn a_saved_gidbinn_joining_an_empty_handed_creator_only_increments_the_count() {
    use crate::quest::{Quests, session::{JoiningPlayer, player_join_game_with_waypoints}};
    use crate::seed::Seed;

    let mut quests = Quests::new(1, true, 0);
    let mut seed = Seed::from_words(1, 666);
    let player = |client| JoiningPlayer { client, guid: client as u32 + 1, class: 0, party: u16::MAX, record: [0; 48], spoken: 0, intro2: 0 };
    player_join_game_with_waypoints(&mut quests, player(0), Vec::new(), &mut seed, |_| true);
    let blade = quests.quest(int::BLADE);
    let before = (blade.state, blade.prev);
    let items = vec![QuestItem { guid: 500, code: code(b"g33 "), quest: int::BLADE + 1 }];
    let joined = player_join_game_with_waypoints(&mut quests, player(1), items, &mut seed, |_| true);
    let blade = quests.quest(int::BLADE);
    assert_eq!((blade.state, blade.prev), before);
    assert_eq!(blade.sp.a3q3.blade_item_count, 1);
    assert_eq!(quests.players[joined.player].record[usize::from(real::BLADE)], 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn saved_gidbinn_holders_start_join_disconnect_and_return_before_the_first_frame() {
    let (data, tables) = installed();
    let mut loot = Loot::new(data.clone(), 1);
    loot.inventory(0).items.push(make_item(&data.tables, 500, b"g33 ", mode::CONTAINER, PAGE_INVENTORY, 0));
    let list = loot.carried_item_list(0);
    let (_, first) = load(&tables, "First", &save(&tables, "First", &list), 1);
    let mut world = new_world(&first);
    let host = admit(&mut world, &first);
    let first_item = blade_holder(&world, host, 1, true);
    let record = messages(&mut world, host)
        .into_iter()
        .find_map(|message| match message {
            ServerMessage::QuestInfo(info) if info.unit_type == 6 => Some(info.data),
            _ => None,
        })
        .unwrap();
    let offset = usize::from(real::BLADE) * 2;
    assert_eq!(u16::from_le_bytes([record[offset], record[offset + 1]]), 1 << qs::STEP5);

    // Joining counts another holder without replaying the starting player's state updates.
    let (mut admission, second) = load(&tables, "Second", &save(&tables, "Second", &list), 2);
    let guest = admit(&mut world, &second);
    let second_item = blade_holder(&world, guest, 2, false);
    assert_ne!(first_item, second_item);
    world.depart(guest, LiveDeparture::Dropped);
    assert_eq!(blade_holder(&world, host, 1, true), first_item);
    admission.set_live_save(world.save_state(guest));
    let bytes = admission.network_save().unwrap().unwrap();
    let (_, returning) = load(&tables, "Second", &bytes, 3);
    let guest = admit(&mut world, &returning);
    assert_ne!(blade_holder(&world, guest, 2, false), second_item);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn departure_visits_both_weapon_sets_but_only_searches_the_cursor_for_player_left() {
    use crate::item::equip::body;

    let (data, tables) = installed();
    let holder = |name: &str, guid, arms: &[([u8; 4], u8)], cursor: Option<[u8; 4]>| {
        let mut loot = Loot::new(data.clone(), 1);
        for &(item_code, loc) in arms {
            let mut item = make_item(&data.tables, 500 + u32::from(loc), &item_code, mode::EQUIPMENT, PAGE_NONE, loc);
            item.place_on_body(loc);
            loot.inventory(0).items.push(item);
        }
        if let Some(item_code) = cursor {
            loot.inventory(0).items.push(make_item(&data.tables, 520, &item_code, mode::CURSOR, PAGE_NONE, 0));
        }
        let bytes = save(&tables, name, &loot.carried_item_list(0));
        load(&tables, name, &bytes, guid).1
    };
    let first = holder("First", 1, &[(*b"hst ", body::RIGHT_ARM), (*b"qf1 ", body::SWAP_RIGHT)], None);
    let second = holder("Second", 2, &[(*b"qf2 ", body::RIGHT_ARM), (*b"hst ", body::SWAP_RIGHT)], Some(*b"ice "));
    let third = holder("Third", 3, &[], Some(*b"hst "));
    let mut world = new_world(&first);
    let host = admit(&mut world, &first);
    let guest = admit(&mut world, &second);
    let hand = admit(&mut world, &third);
    let counts = |world: &LiveWorld| {
        let q = world.area.quests().unwrap();
        (q.quest(int::STAFF).sp.a2q2.hst_count, q.quest(int::PRISON_OF_ICE).sp.a5q3.potions)
    };
    assert_eq!(counts(&world), (3, 1));

    // Admission finds the cursor staff, but its departure never runs the staff item callback.
    world.depart(hand, LiveDeparture::Dropped);
    assert_eq!(counts(&world), (3, 1));
    let q = world.area.quests().unwrap();
    assert!(q.player_by_guid(3).is_none());
    let inventories = &world.area.st.loot.as_ref().unwrap().inventories;
    for (peer, loc, flail) in [(host, body::RIGHT_ARM, b"qf1 "), (guest, body::SWAP_RIGHT, b"qf2 ")] {
        let client = world.index(peer).unwrap();
        let inventory = inventories.iter().find(|inv| inv.client == client).unwrap();
        assert_eq!(inventory.items[inventory.at_body_loc(loc).unwrap()].code, code(b"hst "));
        let player = q.player_by_client(client).unwrap();
        assert!(q.has_item(player, code(b"hst ")));
        assert!(q.has_item(player, code(flail)));
    }

    // The potion uses the player-left lookup, so the cursor counts for that callback.
    world.depart(guest, LiveDeparture::Left);
    assert_eq!(counts(&world), (2, 0));
    world.depart(host, LiveDeparture::Left);
    assert_eq!(counts(&world), (1, 0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn restored_staff_pieces_and_forge_items_drive_start_handlers_only_after_placement() {
    let (data, tables) = installed();
    let mut loot = Loot::new(data.clone(), 1);
    for (x, code) in [(0, b"msf "), (2, b"box "), (4, b"vip "), (5, b"hfh "), (8, b"mss "), (0, b"g33 ")] {
        let mut item = make_item(&data.tables, 500 + loot.inventory(0).items.len() as u32, code, mode::CONTAINER, PAGE_INVENTORY, 0);
        item.pos = (x, 0);
        loot.inventory(0).items.push(item);
    }
    // The last saved root overlaps the staff and will be freed on load.
    let bytes = save(&tables, "Smith", &loot.carried_item_list(0));
    let (_, mut player) = load(&tables, "Smith", &bytes, 1);
    for step in [qs::STEP4, qs::STEP5, qs::STEP6] {
        set(&mut player.quest_record, real::STAFF, step);
    }
    set(&mut player.quest_record, real::FORGE, qs::STEP5);
    let mut world = new_world(&player);
    admit(&mut world, &player);
    let quests = world.area.quests().unwrap();
    let staff = &quests.quest(int::STAFF).sp.a2q2;
    assert_eq!((staff.msf_count, staff.box_count, staff.vip_count, staff.hst_count), (1, 1, 1, 0));
    for step in [qs::STEP4, qs::STEP5, qs::STEP6] {
        assert!(quests.qget(0, real::STAFF, step));
    }
    let forge = quests.quest(int::FORGE);
    assert_eq!((forge.sp.a4q3.hammer_drops, forge.state, forge.prev), (1, 2, 4));
    assert!(forge.sp.a4q3.got_hammer);
    assert_eq!(quests.quest(int::BLADE).sp.a3q3.blade_item_count, 0);
    assert!(!quests.has_item(0, code(b"g33 ")));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn admission_checks_cursor_difficulty_even_for_exempt_carried_items_and_skips_partner_offers() {
    let (data, _) = installed();
    let tables = &data.tables;
    let quest_code = |restricted| {
        tables.items.iter().find(|row| row.quest() && row.quest_diff_check() == restricted).unwrap().code().to_le_bytes()
    };
    let exempt = quest_code(false);
    let checked = quest_code(true);
    let mut inventory = Inventory::default();
    inventory.items.push(make_item(tables, 1, &exempt, mode::CONTAINER, PAGE_INVENTORY, 0));
    inventory.items.push(make_item(tables, 2, &exempt, mode::CONTAINER, PAGE_TRADE_PARTNER, 0));
    inventory.items.push(make_item(tables, 3, &checked, mode::CONTAINER, PAGE_INVENTORY, 0));
    inventory.items.push(make_item(tables, 4, &exempt, mode::CURSOR, PAGE_NONE, 0));
    let visible = |inv: &Inventory| restored_quest_items(tables, inv, 1).into_iter().map(|item| item.guid).collect::<Vec<_>>();
    assert_eq!(visible(&inventory), [1]);
    // Extended item records restore a stat list. Compact records restore the base stat.
    let mut list = ModList { flags: 0x40, ..ModList::default() };
    list.add(stat::QUESTITEMDIFFICULTY, 0, 2);
    inventory.items[2].mods.push(list);
    inventory.items[3].set(stat::QUESTITEMDIFFICULTY, 1);
    assert_eq!(visible(&inventory), [4, 1, 3]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn departing_quest_item_carrier_preserves_pre_disconnect_save_while_notifying_remaining_players() {
    use crate::egress::frame::STATE_IN_GAME;
    use d2_save::save_sections::read_quests;

    let (data, tables) = installed();

    // Case 1: Act 1 Search for Cain — disconnect resets the Inifuss tree, sends 0x5D to remaining
    // players and syncs step 3 across live quest players. The departing carrier's saved quest
    // record must keep its pre-disconnect state rather than taking the post-disconnect mutation.
    {
        let mut loot = Loot::new(data.clone(), 1);
        let scroll = make_item(&data.tables, 500, b"bks ", mode::CONTAINER, PAGE_INVENTORY, 0);
        loot.inventory(0).items.push(scroll);
        let leaver_bytes = save(&tables, "Carrier", &loot.carried_item_list(0));
        let stayer_bytes = save(&tables, "Witness", b"JM\0\0");
        let (mut leaver_admission, leaver_player) = load(&tables, "Carrier", &leaver_bytes, 1);
        let (_, stayer_player) = load(&tables, "Witness", &stayer_bytes, 2);

        let mut world = new_world(&leaver_player);
        let leaver = admit(&mut world, &leaver_player);
        let stayer = admit(&mut world, &stayer_player);
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.game.clients[1].connection_state = STATE_IN_GAME;
        let _ = messages(&mut world, leaver);
        let _ = messages(&mut world, stayer);

        let quests = world.area.quests_mut().unwrap();
        let cain = quests.find(int::CAIN).unwrap();
        quests.list[cain].state = 4;
        quests.list[cain].sp.a1q4.reward_retry_count = 1;
        quests.list[cain].sp.a1q4.tree_saved = true;
        quests.list[cain].sp.a1q4.stone_sequence_complete = false;
        assert_eq!(quests.players[0].record[usize::from(real::CAIN)], 0);
        assert_eq!(quests.players[1].record[usize::from(real::CAIN)], 0);

        world.depart(leaver, LiveDeparture::Left);

        let quests = world.area.quests().unwrap();
        let cain_quest = quests.quest(int::CAIN);
        assert_eq!((cain_quest.state, cain_quest.sp.a1q4.reward_retry_count), (3, 0));
        // The disconnect handler synced step 3 onto both in-memory records before marking leaver left.
        assert_eq!(quests.players[0].record[usize::from(real::CAIN)], 1 << qs::STEP3);
        assert_eq!(quests.players[1].record[usize::from(real::CAIN)], 1 << qs::STEP3);

        // The departing player's saved record must still reflect pre-disconnect bits (no step 3 leak).
        let leaver_save = world.save_state(leaver);
        assert_eq!(leaver_save.quests.unwrap().1[usize::from(real::CAIN)], 0);
        leaver_admission.set_live_save(leaver_save);
        let written = leaver_admission.network_save().unwrap().unwrap();
        assert_eq!(read_quests(&written).unwrap()[0][usize::from(real::CAIN)], 0);

        // Remaining player receives both the 0x5D disconnect notification and the step 3 update.
        let stayer_save = world.save_state(stayer);
        assert_eq!(stayer_save.quests.unwrap().1[usize::from(real::CAIN)], 1 << qs::STEP3);
        let sent = messages(&mut world, stayer);
        assert!(
            sent.iter().any(|m| matches!(
                m,
                ServerMessage::QuestItemState(s) if s.quest == int::CAIN && s.flags == 0 && s.state == 1
            )),
            "expected Cain disconnect 0x5D update for remaining player, got: {sent:?}",
        );
    }

    // Case 2: Act 3 Lam Esen's Tome — disconnect triggers notify_with(8) for remaining Act 3
    // players while leaving the departing carrier's saved quest record untouched.
    {
        let mut loot = Loot::new(data.clone(), 1);
        let tome = make_item(&data.tables, 501, b"bbb ", mode::CONTAINER, PAGE_INVENTORY, 0);
        loot.inventory(0).items.push(tome);
        let leaver_bytes = save(&tables, "TomeRun", &loot.carried_item_list(0));
        let stayer_bytes = save(&tables, "Kurast", b"JM\0\0");
        let (mut leaver_admission, mut leaver_player) = load(&tables, "TomeRun", &leaver_bytes, 1);
        let (_, mut stayer_player) = load(&tables, "Kurast", &stayer_bytes, 2);

        leaver_player.act = 2;
        stayer_player.act = 2;
        set(&mut leaver_player.quest_record, real::ABLE_ACT3, qs::COMPLETED);
        set(&mut stayer_player.quest_record, real::ABLE_ACT3, qs::COMPLETED);
        set(&mut leaver_player.quest_record, real::LAM_ESEN, qs::STEP2);

        let mut world = new_world(&leaver_player);
        let leaver = admit(&mut world, &leaver_player);
        let stayer = admit(&mut world, &stayer_player);
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.game.clients[1].connection_state = STATE_IN_GAME;
        let _ = messages(&mut world, leaver);
        let _ = messages(&mut world, stayer);

        let quests = world.area.quests_mut().unwrap();
        let lam_esen = quests.find(int::LAM_ESEN).unwrap();
        quests.list[lam_esen].state = 3;
        quests.list[lam_esen].sp.a3q1.players_in_area = 1;
        quests.list[lam_esen].sp.a3q1.notified_players = true;
        let pre_disconnect = quests.players[0].record;

        world.depart(leaver, LiveDeparture::Left);

        let quests = world.area.quests().unwrap();
        let lam_esen_quest = quests.quest(int::LAM_ESEN);
        assert_eq!(lam_esen_quest.sp.a3q1.players_in_area, 0);
        assert!(lam_esen_quest.sp.a3q1.all_players_left);

        let leaver_save = world.save_state(leaver);
        assert_eq!(leaver_save.quests.unwrap().1, pre_disconnect);
        leaver_admission.set_live_save(leaver_save);
        let written = leaver_admission.network_save().unwrap().unwrap();
        assert_eq!(read_quests(&written).unwrap()[0][usize::from(real::LAM_ESEN)], 1 << qs::STEP2);

        let sent = messages(&mut world, stayer);
        assert!(
            sent.iter().any(|m| matches!(
                m,
                ServerMessage::QuestItemState(s) if s.quest == int::LAM_ESEN && s.flags == 0 && s.state == 9
            )),
            "expected Lam Esen disconnect 0x5D update for remaining Act 3 player, got: {sent:?}",
        );
    }
}
