//! The Diablo Clone event: a unique Stone of Jordan sold to a vendor, the notices to every
//! player, the next SuperUnique replaced by the clone and the clone's drop table.

use std::collections::BTreeMap;

use super::{LivePlayer, LiveWorld};
use crate::{
    diablo_clone::CloneState,
    egress::{
        frame::{Client, STATE_IN_GAME, STATE_JOINING},
        vitals::PlayerVitals,
    },
    item::{
        drop::{VictimKind, select_treasure_class},
        generate::{GenContext, Item, create_item_instance, flag, mode, stat},
        tc::TC_UNIQUE,
    },
    live_handoff::{ClassTables, LiveGame},
    multi_peer::{ConnectionId, LiveDeparture, Peer, PeerIdentity},
    npc::packets::result,
    preset_resources::act1_town::moor_border::room_population::DIABLO_CLONE,
    seed::streams::{GameRng, HostClock, UnitType},
};
use d2_gs::{
    d2gs_events::GameEvent,
    d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c_frame_len},
};

const HELL: u8 = 2;
const UNIQUE: i32 = 7;
const UNIT_MONSTER: u8 = 1;
/// The Rogue Encampment vendors: Gheed, Akara, Charsi.
const VENDORS: [i32; 3] = [147, 148, 154];
const TRANSACTION: u8 = 0x2A;
const EVENT: u8 = 0x5A;

fn data() -> std::path::PathBuf {
    std::env::var_os("D2_SERVER_TEST_DATA").map(std::path::PathBuf::from).expect("set D2_SERVER_TEST_DATA")
}

pub(super) fn player(guid: u32, name: &[u8], class: u8, difficulty: u8) -> (Client, LivePlayer) {
    let client = Client {
        guid,
        class,
        char_name: name.to_vec(),
        level: 80,
        unit: Some(PlayerVitals {
            hitpoints: 800 << 8,
            max_life: 800 << 8,
            mana: 100 << 8,
            max_mana: 100 << 8,
            stamina: 90 << 8,
            max_stamina: 90 << 8,
            ..PlayerVitals::default()
        }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    let player = LivePlayer {
        native_items: None,
        client: client.clone(),
        strength: 40,
        dexterity: 25,
        vitality: 25,
        energy: 25,
        armor_class: 5,
        stat_points: 0,
        new_skills: 0,
        gold_bank: 0,
        saved_stats: Vec::new(),
        spoken: 0,
        intro2: 0,
        items: None,
        gold: 0,
        expansion: true,
        difficulty,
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
    };
    (client, player)
}

/// A game of `difficulty` with two players in the Rogue Encampment.
fn two_players(difficulty: u8) -> (LiveWorld, [Peer; 2]) {
    let (c1, mut p1) = player(1, b"Seller", 0, difficulty);
    let (c2, mut p2) = player(2, b"Watcher", 3, difficulty);
    for hero in [&mut p1, &mut p2] {
        hero.items = Some((Vec::new(), b"JM\0\0".to_vec()));
    }
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data()), &p1, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    world.admit(peers[0], c1, &p1, &[], None, &|_, _, _| Ok(())).unwrap();
    world.admit(peers[1], c2, &p2, &[], None, &|_, _, _| Ok(())).unwrap();
    for client in &mut world.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    world.frame(1, BTreeMap::new()).unwrap();
    for peer in peers {
        world.flush(peer, false);
    }
    (world, peers)
}

fn frames(world: &mut LiveWorld, peer: Peer) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for node in world.flush(peer, false) {
        let mut rest = node.as_slice();
        while !rest.is_empty() {
            match s2c_frame_len(rest) {
                FrameLen::Complete(n) => {
                    out.push(rest[..n].to_vec());
                    rest = &rest[n..];
                }
                other => panic!("unexpected S2C frame {other:?} in {rest:02x?}"),
            }
        }
    }
    out
}

/// The UniqueItems row of `name`.
fn unique_row(world: &LiveWorld, name: &[u8]) -> usize {
    let tables = &world.area.st.loot.as_ref().unwrap().data.tables;
    tables
        .uniques
        .iter()
        .position(|u| u.name.split(|&b| b == 0).next() == Some(name))
        .unwrap_or_else(|| panic!("UniqueItems row {}", String::from_utf8_lossy(name)))
}

/// A ring of UniqueItems row `file_index` in the seller's inventory.
fn carried_ring(world: &mut LiveWorld, guid: u32, file_index: i32) -> Item {
    let data = std::sync::Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
    let class_id = data.tables.class_from_code(u32::from_le_bytes(*b"rin ")).unwrap();
    let mut rng = GameRng::create(0x5eed_0333, &mut HostClock);
    let mut item = loop {
        let ctx = GenContext {
            class_id,
            quality: UNIQUE,
            file_index,
            flags: 0,
            item_level: 99,
            pos: (0, 0),
            item_format: 0x65,
            expansion: true,
            difficulty: HELL,
            closed_non_ladder: false,
            source_class: None,
            source_is_player: false,
        };
        if let Some(item) = create_item_instance(&data.tables, &mut rng, &ctx) {
            break item;
        }
    };
    item.guid = guid;
    item.quality = UNIQUE;
    item.file_index = file_index;
    item.flags = (item.flags | flag::IDENTIFIED) & !flag::NEW;
    item.mode = mode::CONTAINER;
    item.page = 0;
    item.body_loc = 0;
    item.pos = (0, 0);
    item
}

/// Give a player the item and start a trade with a town vendor.
fn offer(world: &mut LiveWorld, index: usize, item: Item) -> c2s::NpcSell {
    let vendor = world
        .area
        .st
        .units
        .iter()
        .find(|u| u64::from(u.kind) == u64::from(UNIT_MONSTER) && VENDORS.contains(&u.class_id))
        .map(|u| u.guid)
        .expect("a Rogue Encampment vendor");
    assert!(world.area.npc_view(vendor).is_some());
    let item_guid = item.guid;
    let inventory = world.area.st.loot.as_mut().unwrap().inventory(index);
    inventory.interact = Some((UNIT_MONSTER, vendor));
    inventory.items.push(item);
    c2s::NpcSell { npc_id: vendor, item_id: item_guid, item_mode: u16::from(mode::CONTAINER), zero_0b: 0, cost: 0 }
}

/// Sell the first player's item to a town vendor (0x33) and collect both players' frames.
fn sell(world: &mut LiveWorld, peers: [Peer; 2], item: Item, frame: u32) -> [Vec<Vec<u8>>; 2] {
    let item_guid = item.guid;
    let packet = ClientMessage::NpcSell(offer(world, 0, item)).encode();
    world.apply(peers[0], &packet);
    world.frame(frame, BTreeMap::new()).unwrap();
    let seller = frames(world, peers[0]);
    let watcher = frames(world, peers[1]);
    assert!(transactions(&seller).contains(&(result::SOLD, item_guid)), "the vendor buys the ring: {seller:02x?}");
    assert!(!world.area.st.loot.as_mut().unwrap().inventory(0).items.iter().any(|i| i.guid == item_guid));
    [seller, watcher]
}

/// The item flags of the seller's 0x9D removal (action 5) of `guid`.
fn removal_flags(frames: &[Vec<u8>], guid: u32) -> Option<u32> {
    frames
        .iter()
        .find(|f| f.len() >= 17 && f[0] == 0x9D && f[1] == 5 && f[4..8] == guid.to_le_bytes())
        .map(|f| u32::from_le_bytes(f[13..17].try_into().unwrap()))
}

/// The 0x5A event messages among `frames`: `(type, color, argument)`.
fn events(frames: &[Vec<u8>]) -> Vec<(u8, u8, u32)> {
    frames
        .iter()
        .filter(|f| f[0] == EVENT)
        .map(|f| {
            let ServerMessage::GameEvent(event) = ServerMessage::decode(f).unwrap() else { unreachable!() };
            let GameEvent::Text { event_type, color, param, .. } = GameEvent::parse(&event) else { panic!("unexpected event {event:?}") };
            (event_type, color, param)
        })
        .collect()
}

fn transactions(frames: &[Vec<u8>]) -> Vec<(u8, u32)> {
    frames
        .iter()
        .filter(|f| f[0] == TRANSACTION)
        .map(|f| {
            let ServerMessage::NpcTransaction(reply) = ServerMessage::decode(f).unwrap() else { unreachable!() };
            (reply.result, reply.unit_id)
        })
        .collect()
}

/// The clone units in all loaded acts.
fn clones(world: &LiveWorld) -> usize {
    world.acts.iter().flatten().flat_map(|slot| &slot.world.population.units).filter(|u| u.class == DIABLO_CLONE).count()
}

/// A quest SuperUnique of `hc_idx` at the first player's position: `(boss guid, new units)`.
fn spawn_super_unique(world: &mut LiveWorld, hc_idx: i32) -> (Option<u32>, usize) {
    let (x, y) = world.game.clients[0].unit.unwrap().position;
    spawn_super_unique_at(world, 0, [x as i32, y as i32], hc_idx)
}

fn spawn_super_unique_at(world: &mut LiveWorld, act: usize, at: [i32; 2], hc_idx: i32) -> (Option<u32>, usize) {
    let LiveWorld { acts, area, .. } = world;
    let slot = acts[act].as_mut().unwrap();
    let room = slot.world.room_at(at).expect("the spawn room");
    let (base, count, act) = (slot.room_base, slot.world.rooms.len(), slot.act);
    let (boss, spawns) = area.map_mut().with_act_slice(base, count, act, |map| slot.world.spawn_quest_super_unique(map, room, at, hc_idx)).unwrap();
    (boss, spawns.len())
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_event_follows_the_stone_of_jordan_sale() {
    // Hell, a game outside the realm.
    let (mut world, peers) = two_players(HELL);
    let soj = unique_row(&world, b"The Stone of Jordan") as i32;
    let other = unique_row(&world, b"Nagelring") as i32;
    assert_eq!(world.diablo_clone_state(), CloneState::Idle);

    // Another unique ring counts for nothing.
    let ring = carried_ring(&mut world, 0x7000_0001, other);
    let [seller, watcher] = sell(&mut world, peers, ring, 2);
    assert_eq!(events(&seller), []);
    assert_eq!(events(&watcher), []);
    assert_eq!(world.diablo_clone_state(), CloneState::Idle);

    // The first Stone of Jordan: the count and "Diablo walks the earth" to every player, after
    // the seller's 0x2A.
    let ring = carried_ring(&mut world, 0x7000_0002, soj);
    let [seller, watcher] = sell(&mut world, peers, ring, 3);
    // The vendor marks the sold ring when creating a resale copy.
    let flags = removal_flags(&seller, 0x7000_0002).expect("the ring's 0x9D removal");
    assert_ne!(flags & crate::item::cube::FLAG_MAGICAL, 0, "{flags:#x}");
    assert_eq!(events(&seller), [(0x11, 4, 1), (0x12, 4, 0)]);
    assert_eq!(events(&watcher), [(0x11, 4, 1), (0x12, 4, 0)]);
    let sold_at = seller.iter().position(|f| f[0] == TRANSACTION).unwrap();
    let event_at = seller.iter().position(|f| f[0] == EVENT).unwrap();
    assert!(sold_at < event_at, "the 0x2A reply goes first");
    let event = seller.iter().find(|f| f[0] == EVENT).unwrap();
    assert_eq!(event.len(), 40);
    assert_eq!(world.diablo_clone_state(), CloneState::Armed);

    // A second Stone of Jordan: the count only; the event is armed once.
    let ring = carried_ring(&mut world, 0x7000_0003, soj);
    let [seller, watcher] = sell(&mut world, peers, ring, 4);
    assert_eq!(events(&seller), [(0x11, 4, 2)]);
    assert_eq!(events(&watcher), [(0x11, 4, 2)]);
    assert_eq!(world.diablo_clone_state(), CloneState::Armed);

    // The next SuperUnique is the clone, and the clone is no quest boss.
    assert_eq!(clones(&world), 0);
    let (boss, spawned) = spawn_super_unique(&mut world, 0);
    assert_eq!(boss, None);
    assert_eq!(spawned, 1, "the clone comes alone");
    assert_eq!(clones(&world), 1);
    assert_eq!(world.diablo_clone_state(), CloneState::Spawned);

    // Only one clone per game.
    let _ = spawn_super_unique(&mut world, 1);
    assert_eq!(clones(&world), 1);
    assert_eq!(world.diablo_clone_state(), CloneState::Spawned);

    // Its drop: the MonStats row's Hell TreasureClass, whose only item is Annihilus.
    let mut archives = crate::data_source::DataSource::open_legacy(&data(), true).unwrap();
    let rules = ClassTables::read(&mut archives).unwrap().rules(DIABLO_CLONE, LiveGame { difficulty: HELL, expansion: true, multiplayer: true }).unwrap();
    let data = &world.area.st.loot.as_ref().unwrap().data;
    let selected = select_treasure_class(&rules.class.treasure, HELL, VictimKind::Normal, false);
    assert_eq!(data.tcs.find("ROP (H)"), Some(usize::from(selected)));
    let annihilus = unique_row(&world, b"Annihilus");
    let entries = &data.tcs.classes[usize::from(selected)].entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].flags & TC_UNIQUE, TC_UNIQUE);
    assert_eq!(entries[0].item_link_node_id as usize, annihilus);
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_event_outside_hell_and_in_realm_games() {
    // Normal: the count goes out, the event does not arm and SuperUniques stay themselves.
    let (mut world, peers) = two_players(0);
    let soj = unique_row(&world, b"The Stone of Jordan") as i32;
    let ring = carried_ring(&mut world, 0x7000_0011, soj);
    let [seller, watcher] = sell(&mut world, peers, ring, 2);
    assert_eq!(events(&seller), [(0x11, 4, 1)]);
    assert_eq!(events(&watcher), [(0x11, 4, 1)]);
    assert_eq!(world.diablo_clone_state(), CloneState::Idle);
    let _ = spawn_super_unique(&mut world, 0);
    assert_eq!(clones(&world), 0);

    // A realm game in Hell: the sale is an ordinary sale.
    let (mut world, peers) = two_players(HELL);
    world.set_diablo_clone_trigger(false);
    let ring = carried_ring(&mut world, 0x7000_0012, soj);
    let [seller, watcher] = sell(&mut world, peers, ring, 2);
    assert_eq!(events(&seller), []);
    assert_eq!(events(&watcher), []);
    assert_eq!(world.diablo_clone_state(), CloneState::Idle);
    let _ = spawn_super_unique(&mut world, 0);
    assert_eq!(clones(&world), 0);
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_realm_sales_follow_confirmed_vendor_transactions() {
    let (mut world, peers) = two_players(HELL);
    world.enable_realm_diablo_clone();
    let soj = unique_row(&world, b"The Stone of Jordan") as i32;
    let other = unique_row(&world, b"Nagelring") as i32;
    let ring = carried_ring(&mut world, 0x7000_0020, other);
    let _ = sell(&mut world, peers, ring, 2);
    assert!(world.take_realm_soj_sales().is_empty());

    // Both players can contribute in the same frame. A wrong mode, a retry of the original
    // GUID and a purchase of the withdrawn resale copy contribute nothing.
    for (index, peer) in peers.into_iter().enumerate() {
        let guid = 0x7000_0021 + index as u32;
        let ring = carried_ring(&mut world, guid, soj);
        let sale = offer(&mut world, index, ring);
        let bad = c2s::NpcSell { item_mode: u16::from(mode::CURSOR), ..sale.clone() };
        world.apply(peer, &ClientMessage::NpcSell(bad).encode());
        assert_eq!(transactions(&frames(&mut world, peer)), [(result::BAD_NPC, u32::MAX)]);
        assert!(world.area.st.loot.as_mut().unwrap().inventory(index).items.iter().any(|i| i.guid == guid));

        let vendor = sale.npc_id;
        let packet = ClientMessage::NpcSell(sale).encode();
        let before = world.shared_guids.last(UnitType::Item);
        world.apply(peer, &packet);
        let resale = world.shared_guids.last(UnitType::Item);
        assert_ne!(before, resale);
        assert!(!world.area.st.loot.as_mut().unwrap().inventory(index).items.iter().any(|i| i.guid == guid));
        assert!(!world.npc.control.npcs.iter().any(|npc| npc.items.iter().any(|i| i.guid == resale)));
        world.apply(peer, &packet);
        let buy = c2s::NpcBuy { npc_id: vendor, item_id: resale, ..Default::default() };
        world.apply(peer, &ClientMessage::NpcBuy(buy).encode());
        let replies = frames(&mut world, peer);
        assert_eq!(transactions(&replies), [(result::SOLD, guid), (result::ITEM_GONE, resale)]);
        assert!(events(&replies).is_empty());
    }
    assert_eq!(world.take_realm_soj_sales(), [1, 2]);
    assert!(world.take_realm_soj_sales().is_empty());
    assert_eq!(world.diablo_clone_state(), CloneState::Idle);
    world.enable_realm_diablo_clone();
    let ring = carried_ring(&mut world, 0x7000_0023, soj);
    let [seller, watcher] = sell(&mut world, peers, ring, 3);
    assert!(events(&seller).is_empty() && events(&watcher).is_empty());
    assert_eq!(world.take_realm_soj_sales(), [3]);
    assert_eq!(world.diablo_clone_state(), CloneState::Idle);
}

fn ground_gold(world: &LiveWorld) -> i32 {
    world.area.st.loot.as_ref().unwrap().items.iter().map(|ground| ground.item.stat(stat::GOLD)).sum()
}

/// Submit a stone and check the irreversible item removal, but no public or spendable proceeds.
fn pending_sale(world: &mut LiveWorld, peer: Peer, guid: u32) -> i32 {
    let index = world.index(peer).unwrap();
    let before = world.area.st.loot.as_mut().unwrap().inventory(index).gold;
    let ground = ground_gold(world);
    let soj = unique_row(world, b"The Stone of Jordan") as i32;
    let ring = carried_ring(world, guid, soj);
    let packet = ClientMessage::NpcSell(offer(world, index, ring)).encode();
    world.apply(peer, &packet);
    let resale = world.shared_guids.last(UnitType::Item);
    assert!(!world.npc.control.npcs.iter().any(|npc| npc.items.iter().any(|item| item.guid == resale)));
    let replies = frames(world, peer);
    assert_ne!(removal_flags(&replies, guid).unwrap() & crate::item::cube::FLAG_MAGICAL, 0);
    assert!(transactions(&replies).is_empty());
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(index).gold, before);
    assert_eq!(ground_gold(world), ground);
    let (items, balance) = world.realm_sale_snapshot(peer).unwrap().carried.unwrap();
    assert_eq!(items.as_slice(), b"JM\0\0");
    balance
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_realm_sale_only_releases_gold_and_sold_on_confirmation() {
    let (mut world, [seller, watcher]) = two_players(HELL);
    world.enable_confirmed_realm_sales();
    let guid = 0x7000_0040;
    let balance = pending_sale(&mut world, seller, guid);
    assert!(balance > 0);
    assert_eq!(world.take_realm_soj_sales(), [1]);
    let ground = ground_gold(&world);
    let drop = ClientMessage::DropGold(c2s::DropGold { unit_id: world.game.clients[0].guid, gold: 1 }).encode();
    world.apply(seller, &drop);
    world.frame(2, BTreeMap::new()).unwrap();
    assert_eq!(ground_gold(&world), ground);
    assert_eq!(world.save_state(seller).carried.unwrap().1, balance);
    assert_eq!(world.save_state(watcher).carried.unwrap().1, 0);
    world.finish_realm_sale(watcher, true);
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).gold, 0);
    assert!(transactions(&frames(&mut world, seller)).is_empty());

    world.finish_realm_sale(seller, true);
    world.finish_realm_sale(seller, true);
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).gold, balance);
    assert_eq!(world.save_state(seller).carried.unwrap().1, balance);
    assert!(world.apply_realm_soj_notice(1, 1, false));
    let replies = frames(&mut world, seller);
    assert_eq!(transactions(&replies), [(result::SOLD, guid)]);
    let sold = replies.iter().position(|f| f[0] == TRANSACTION).unwrap();
    assert!(sold < replies.iter().position(|f| f[0] == EVENT).unwrap());
    let ServerMessage::NpcTransaction(reply) = ServerMessage::decode(&replies[sold]).unwrap() else { unreachable!() };
    assert_eq!((reply.transaction_type, reply.gold), (3, balance as u32));
    assert!(transactions(&frames(&mut world, watcher)).is_empty());
    world.apply(seller, &drop);
    assert_eq!(ground_gold(&world), ground + 1);
    assert_eq!(world.save_state(seller).carried.unwrap().1, balance - 1);

    // Other vendor sales still pay immediately in a participating game.
    let row = unique_row(&world, b"Nagelring") as i32;
    let ring = carried_ring(&mut world, guid + 1, row);
    sell(&mut world, [seller, watcher], ring, 3);
    assert!(world.take_realm_soj_sales().is_empty());
}

#[test]
fn diablo_clone_realm_sale_native_snapshot_holds_payment_until_confirmation() {
    use std::num::NonZeroU32;
    use crate::{
        character::{
            native_load::{NativeAdmission, NativeTables, tests::{initialized_warlock, native_paths}},
            native_write::write_native,
        },
        data_source::DataRoot,
        save_transfer::UploadGameSpec,
        session::{ApplicationLoad, queue_load_into},
    };

    let save = initialized_warlock();
    let name = save.name();
    let spec = UploadGameSpec { char_name: &name, expansion: true, hardcore: true, difficulty: 0, ladder: false, is_bnet: false };
    let seller = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    for path in native_paths() {
        let root = DataRoot::native_d2r(path);
        root.share_reads();
        let tables = NativeTables::read(&mut root.open(true).unwrap()).unwrap();
        let bytes = save.encode_native(tables.save_tables()).unwrap();
        let mut admission = NativeAdmission::from_network_save(&bytes, &spec, 3, &tables).unwrap().unwrap();
        let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(NonZeroU32::MIN).unwrap() else {
            panic!("expected native character bootstrap");
        };
        let player = admission.live_player(NonZeroU32::MIN).unwrap();
        let mut world = LiveWorld::create(&root, &player, 1).unwrap();
        world.enable_confirmed_realm_sales();
        assert!(world.realm_sale_snapshot(seller).is_err());
        world.admit(seller, player.client.clone(), &player, &load, admission.load_priming_at(), &queue_load_into).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.frame(1, BTreeMap::new()).unwrap();
        let original = world.save_state(seller);
        assert!(matches!(original.native_items, Some(Ok(_))));

        let guid = 0x7000_0041;
        let soj = unique_row(&world, b"The Stone of Jordan") as i32;
        let ring = carried_ring(&mut world, guid, soj);
        let packet = ClientMessage::NpcSell(offer(&mut world, 0, ring)).encode();
        world.apply(seller, &packet);
        assert_eq!(world.take_realm_soj_sales(), [1]);
        let inventory = world.area.st.loot.as_mut().unwrap().inventory(0);
        assert!(inventory.items.iter().all(|item| item.guid != guid));
        assert_eq!(inventory.gold, 0);

        inventory.trade.native_restore_failed = true;
        assert!(world.realm_sale_snapshot(seller).is_err());
        world.area.st.loot.as_mut().unwrap().inventory(0).trade.native_restore_failed = false;
        let pending = world.realm_sale_snapshot(seller).unwrap();
        assert!(pending.carried.is_none());
        assert_eq!(pending.native_items, original.native_items);
        let balance = pending.stats.iter().find(|&&(id, _)| id == super::STAT_GOLD).unwrap().1;
        assert!(balance > 0);
        write_native(&save, &original, &pending, 0, tables.save_tables()).unwrap();
        world.finish_realm_sale(seller, true);
        assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).gold, balance);
    }
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_realm_sale_at_cap_matches_the_pre_acquisition_save() {
    use crate::character::{CharacterAdmission, PreparedCharacterTables};
    use std::{
        num::NonZeroU32,
        time::{Duration, UNIX_EPOCH},
    };

    let (mut world, [seller, _]) = two_players(0);
    world.enable_confirmed_realm_sales();
    let cap = world.area.picker(&world.game, 0).unwrap().1.level * 10_000;
    world.area.st.loot.as_mut().unwrap().inventory(0).gold = cap;

    // Take a real realm checkpoint with a full purse and no ring.
    let mut archives = crate::data_source::DataSource::open_legacy(&data(), true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let initial = tables.empty_save("Seller", 0, true).unwrap();
    let (_, mut admission) = CharacterAdmission::from_realm_mode_save(
        initial.clone(), 1, "Seller", true, false, 0, false, &tables,
    ).unwrap();
    admission.load_for_peer(NonZeroU32::MIN).unwrap();
    admission.set_live_save(world.save_state(seller));
    let before = admission.realm_save_image().unwrap();
    let loaded = before.seal_against(&initial, UNIX_EPOCH).unwrap().unwrap();
    // The empty fixture lacked the live player's maximum stamina. The next rewrite
    // restores current stamina from that maximum before applying the live fields.
    let checkpoint = before.seal_against(&loaded, UNIX_EPOCH).unwrap().unwrap_or(loaded);

    // Acquire and sell between checkpoints. All proceeds are pending ground gold.
    let ground = ground_gold(&world);
    let guid = 0x7000_0053;
    assert_eq!(pending_sale(&mut world, seller, guid), cap);
    assert_eq!(world.take_realm_soj_sales(), [1]);
    admission.set_live_save(world.realm_sale_snapshot(seller).unwrap());
    let image = admission.realm_save_image().unwrap();
    assert!(image.seal_against(&checkpoint, UNIX_EPOCH + Duration::from_secs(1)).unwrap().is_none());
    assert_eq!(ground_gold(&world), ground);
    world.finish_realm_sale(seller, true);
    assert!(ground_gold(&world) > ground);
    assert_eq!(transactions(&frames(&mut world, seller)), [(result::SOLD, guid)]);
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_realm_sale_holds_excess_and_discards_failed_payment() {
    let (mut world, peers @ [seller, other]) = two_players(HELL);
    // Measure the immediate vendor payment for the same item and seller.
    world.enable_realm_diablo_clone();
    let row = unique_row(&world, b"The Stone of Jordan") as i32;
    let ring = carried_ring(&mut world, 0x7000_0050, row);
    sell(&mut world, peers, ring, 2);
    let price = world.save_state(seller).carried.unwrap().1;
    assert!(price > 1);
    assert_eq!(world.take_realm_soj_sales(), [1]);

    world.enable_confirmed_realm_sales();
    let cap = world.area.picker(&world.game, 0).unwrap().1.level * 10_000;
    for index in 0..2 {
        world.area.st.loot.as_mut().unwrap().inventory(index).gold = cap - 1;
    }
    let ground = ground_gold(&world);
    assert_eq!(pending_sale(&mut world, seller, 0x7000_0051), cap);
    assert_eq!(pending_sale(&mut world, other, 0x7000_0052), cap);
    assert_eq!(world.take_realm_soj_sales(), [2, 3]);
    world.finish_realm_sale(other, false);
    world.finish_realm_sale(other, true);
    assert_eq!(world.save_state(other).carried.unwrap().1, cap - 1);
    assert!(transactions(&frames(&mut world, other)).is_empty());
    assert_eq!(ground_gold(&world), ground);
    assert_eq!(world.save_state(seller).carried.unwrap().1, cap);
    world.finish_realm_sale(seller, true);
    world.finish_realm_sale(seller, true);
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).gold, cap);
    assert_eq!(ground_gold(&world), ground + price - 1);
    assert_eq!(transactions(&frames(&mut world, seller)), [(result::SOLD, 0x7000_0051)]);
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_realm_sale_disconnect_drops_the_terminal_image_in_either_order() {
    let (mut world, [seller, other]) = two_players(HELL);
    world.enable_confirmed_realm_sales();
    let balance = world.save_state(seller).carried.unwrap().1;
    assert!(pending_sale(&mut world, seller, 0x7000_0062) > balance);
    assert_eq!(world.take_realm_soj_sales(), [1]);
    world.finish_realm_sale(seller, false);

    // A rejected receipt takes the save before removing the client from the game.
    let captured = world.save_state(seller);
    assert_eq!(captured.carried.unwrap().1, balance);
    world.forget(seller);
    world.depart(seller, LiveDeparture::Disconnected(crate::multi_peer::DISCONNECT_TIMED_OUT));
    assert!(!world.departed.contains_key(&seller));
    assert!(world.save_state(seller).carried.is_none());

    // A normal leave can remove the player before the host captures the final image.
    let other_gold = world.save_state(other).carried.unwrap().1;
    world.depart(other, LiveDeparture::Left);
    assert_eq!(world.save_state(other).carried.unwrap().1, other_gold);
    world.forget(other);
    assert!(world.departed.is_empty());
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_realm_sale_departure_saves_gold_without_paying_a_reused_identity() {
    let (mut world, [seller, _]) = two_players(HELL);
    world.enable_confirmed_realm_sales();
    let cap = world.area.picker(&world.game, 0).unwrap().1.level * 10_000;
    world.area.st.loot.as_mut().unwrap().inventory(0).gold = cap - 1;
    let ground = ground_gold(&world);
    assert_eq!(pending_sale(&mut world, seller, 0x7000_0060), cap);
    assert_eq!(world.take_realm_soj_sales(), [1]);
    world.depart(seller, LiveDeparture::Left);
    assert_eq!(world.save_state(seller).carried.unwrap().1, cap);

    let replacement = Peer { connection: ConnectionId(3), ..seller };
    let (client, mut hero) = player(3, b"NewSeller", 0, HELL);
    hero.items = Some((Vec::new(), b"JM\0\0".to_vec()));
    world.admit(replacement, client, &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    let index = world.index(replacement).unwrap();
    world.game.clients[index].connection_state = STATE_IN_GAME;
    world.frame(2, BTreeMap::new()).unwrap();
    world.flush(replacement, false);
    let balance = pending_sale(&mut world, replacement, 0x7000_0061);
    assert!(balance > 0);
    assert_eq!(world.take_realm_soj_sales(), [2]);
    world.finish_realm_sale(seller, true);
    world.forget(seller);
    world.finish_realm_sale(seller, true);
    assert!(world.save_state(seller).carried.is_none());
    assert_eq!(ground_gold(&world), ground);
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(index).gold, 0);
    assert!(transactions(&frames(&mut world, replacement)).is_empty());
    world.finish_realm_sale(replacement, true);
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(index).gold, balance);
    assert_eq!(transactions(&frames(&mut world, replacement)), [(result::SOLD, 0x7000_0061)]);
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_realm_notices_reach_every_live_game_once() {
    let (mut origin, peers) = two_players(HELL);
    let (mut remote, others) = two_players(HELL);
    origin.enable_realm_diablo_clone();
    remote.enable_realm_diablo_clone();
    let soj = unique_row(&origin, b"The Stone of Jordan") as i32;
    let ring = carried_ring(&mut origin, 0x7000_0030, soj);
    let packet = ClientMessage::NpcSell(offer(&mut origin, 0, ring)).encode();
    origin.apply(peers[0], &packet);
    assert_eq!(origin.take_realm_soj_sales(), [1]);
    assert!(remote.take_realm_soj_sales().is_empty());
    for (world, clients, seller) in [(&mut origin, peers, Some(peers[0])), (&mut remote, others, None)] {
        assert!(world.apply_realm_soj_notice(90, 90, false));
        assert!(!world.apply_realm_soj_notice(90, 90, true));
        assert!(!world.apply_realm_soj_notice(89, 89, true));
        assert_eq!(world.diablo_clone_state(), CloneState::Idle);
        assert!(world.apply_realm_soj_notice(91, 91, true));
        assert!(!world.apply_realm_soj_notice(91, 91, true));
        assert!(world.apply_realm_soj_notice(92, 1, true));
        assert_eq!(world.diablo_clone_state(), CloneState::Armed);
        assert!(world.take_realm_soj_sales().is_empty(), "notices never become sales");
        for peer in clients {
            let replies = frames(world, peer);
            assert_eq!(events(&replies), [(0x11, 4, 90), (0x11, 4, 91), (0x12, 4, 0), (0x11, 4, 1)]);
            if Some(peer) == seller {
                assert_eq!(transactions(&replies), [(result::SOLD, 0x7000_0030)]);
                let sold = replies.iter().position(|f| f[0] == TRANSACTION).unwrap();
                assert!(sold < replies.iter().position(|f| f[0] == EVENT).unwrap());
            } else {
                assert!(transactions(&replies).is_empty());
            }
        }
    }

    // A later act inherits the walk. An invalid SuperUnique cannot claim it.
    origin.ensure_act(1).unwrap();
    let (_, at) = origin.join_spawn(1).unwrap();
    assert_eq!(spawn_super_unique_at(&mut origin, 1, at, -1), (None, 0));
    assert_eq!(origin.diablo_clone_state(), CloneState::Armed);
    assert_eq!(spawn_super_unique_at(&mut origin, 1, at, 0), (None, 1));
    assert_eq!(origin.diablo_clone_state(), CloneState::Spawned);
    assert!(origin.apply_realm_soj_notice(93, 2, true));
    assert_eq!(events(&frames(&mut origin, peers[0])), [(0x11, 4, 2)]);
    let _ = spawn_super_unique(&mut origin, 1);
    assert_eq!(clones(&origin), 1);
    assert_eq!(remote.diablo_clone_state(), CloneState::Armed);
    assert_eq!(spawn_super_unique(&mut remote, 0), (None, 1));
    assert_eq!(clones(&remote), 1);
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn diablo_clone_realm_notices_require_participation_and_live_expansion_hell_to_arm() {
    let (mut world, peers) = two_players(HELL);
    assert!(!world.apply_realm_soj_notice(1, 1, true));
    world.set_diablo_clone_trigger(false);
    assert!(!world.apply_realm_soj_notice(1, 1, true));
    world.enable_realm_diablo_clone();
    for client in &mut world.game.clients {
        client.connection_state = STATE_JOINING;
    }
    assert!(!world.apply_realm_soj_notice(1, 1, true));
    world.game.clients[0].connection_state = STATE_IN_GAME;
    assert!(!world.apply_realm_soj_notice(1, 1, true));
    assert!(world.apply_realm_soj_notice(2, 2, false));
    assert_eq!(events(&frames(&mut world, peers[0])), [(0x11, 4, 2)]);
    assert!(events(&frames(&mut world, peers[1])).is_empty());
    assert_eq!(world.diablo_clone_state(), CloneState::Idle);

    for (difficulty, expansion) in [(0, true), (1, true), (HELL, false)] {
        world.difficulty = difficulty;
        world.expansion = expansion;
        let count = u32::from(difficulty) + 3;
        assert!(world.apply_realm_soj_notice(u64::from(count), count, true));
        assert_eq!(events(&frames(&mut world, peers[0])), [(0x11, 4, count)]);
        assert_eq!(world.diablo_clone_state(), CloneState::Idle);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_missing_object_cannot_grant_item_access_or_leave_an_interaction_open() {
    let (mut world, [owner, _]) = two_players(HELL);
    let row = unique_row(&world, b"Nagelring");
    let mut ring = carried_ring(&mut world, 19, row as i32);
    ring.page = 4;
    world.area.st.loot.as_mut().unwrap().inventory(0).items.push(ring);
    let act = &mut world.act_slot_mut(0).world;
    act.interact.resize(2, None);
    act.interact[0] = Some(u32::MAX);
    let take = ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: 19 }).encode();
    world.apply(owner, &take);
    assert_eq!(world.act_slot(0).world.interact_info(0), None);
    let inventory = world.area.st.loot.as_mut().unwrap().inventory(0);
    assert!(inventory.hand_item().is_none());
    assert_eq!(inventory.items.iter().find(|i| i.guid == 19).unwrap().page, 4);
}

#[test]
#[ignore = "requires installed Diablo II data via D2_SERVER_TEST_DATA"]
fn classic_hell_soj_sale_does_not_trigger_standalone_diablo_clone() {
    let (c1, mut p1) = player(1, b"ClassicSeller", 0, HELL);
    let (c2, mut p2) = player(2, b"ClassicWatcher", 3, HELL);
    for hero in [&mut p1, &mut p2] {
        hero.expansion = false;
        hero.items = Some((Vec::new(), b"JM\0\0".to_vec()));
    }
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data()), &p1, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    world.admit(peers[0], c1, &p1, &[], None, &|_, _, _| Ok(())).unwrap();
    world.admit(peers[1], c2, &p2, &[], None, &|_, _, _| Ok(())).unwrap();
    for client in &mut world.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    world.frame(1, BTreeMap::new()).unwrap();
    for peer in peers {
        world.flush(peer, false);
    }

    let soj = unique_row(&world, b"The Stone of Jordan") as i32;
    let mut ring = carried_ring(&mut world, 0x7000_0099, soj);
    ring.version = 2;
    let [seller, watcher] = sell(&mut world, peers, ring, 2);
    assert_eq!(events(&seller), [(0x11, 4, 1)]);
    assert_eq!(events(&watcher), [(0x11, 4, 1)]);
    assert_eq!(world.diablo_clone_state(), CloneState::Idle);
    let _ = spawn_super_unique(&mut world, 0);
    assert_eq!(clones(&world), 0);
}
