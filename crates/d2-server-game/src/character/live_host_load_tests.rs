//! Check live party readmission, inventory admission, checkpoint recovery and the 0x204 send
//! limit during a heavy JoinAct load. The level-99 character in the send limit test carries 100
//! items. A cube and 36 small items fill the inventory, 48 fill the stash, 12 fill the cube and
//! three jewelry pieces are worn.
//!
//! Load the save through `CharacterAdmission` and append the first frame's join sequence. Each
//! node packs whole packets up to 512 bytes and forms one send. Check that requeueing preserves
//! the chain, raw and Huffman sends fit their limits, and the client decodes each node from the
//! 1032-byte compression buffer.

use std::{path::Path, sync::Arc};

use d2_gs::{
    d2gs_compression::{Codebook, SERVER_DEFLATE_LIMIT, frame_size},
    d2gs_messages::{ClientMessage, FrameLen, c2s, s2c_frame_len},
};
use d2_items::items::{ItemBase, ItemCode, ItemLocation, ItemMode, decode_item_packet};

use crate::{
    data_source::DataSource,
    egress::{
        direct::{MAX_DIRECT_BYTES, Mode, frame_direct},
        queue::PacketQueue,
    },
    multi_peer::{ConnectionId, LiveDeparture, MultiPeerApplication, PERIODIC_SAVE_FRAMES, Peer, PeerInput},
    seed::streams::{GameRng, HostClock},
    session::{ApplicationLoad, queue_load_into},
};

use super::LiveCharacters;
use crate::{
    character::{PRIMARY_CHARACTER, PreparedCharacterTables},
    item::{
        equip::body,
        generate::{GenContext, Item, PAGE_NONE, create_item_instance, flag, mode},
        ground::{Loot, LootData},
    },
};

const NODE_BYTES: usize = 0x200;
const INVENTORY: u8 = 0;
const CUBE: u8 = 3;
const STASH: u8 = 4;
/// Amulet slot.
const NECK: u8 = 2;
const MAGIC: i32 = 4;
const RARE: i32 = 6;

fn code(text: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*text)
}

/// Generate level-99 magic and rare items, skipping unsupported results.
struct Maker<'a> {
    data: &'a LootData,
    rng: GameRng,
    made: usize,
}

impl Maker<'_> {
    fn make(&mut self, item_code: &[u8; 4], quality: i32) -> Item {
        let class_id = self.data.tables.class_from_code(code(item_code)).expect("installed item code");
        loop {
            let ctx = GenContext {
                class_id,
                quality,
                file_index: 0,
                flags: 0,
                item_level: 99,
                pos: (0, 0),
                item_format: 0x65,
                expansion: true,
                difficulty: 2,
                closed_non_ladder: false,
                source_class: None,
                source_is_player: false,
            };
            let Some(mut item) = create_item_instance(&self.data.tables, &mut self.rng, &ctx) else { continue };
            if !item.unported.is_empty() {
                continue;
            }
            item.flags = (item.flags | flag::IDENTIFIED) & !flag::NEW;
            self.made += 1;
            return item;
        }
    }

    /// The next small item: rings, amulets, jewels and small charms in turn, alternating
    /// magic and rare (charms are magic only).
    fn small(&mut self) -> Item {
        let at = self.made;
        let (item_code, quality) = match at % 4 {
            0 => (b"rin ", if at % 8 < 4 { MAGIC } else { RARE }),
            1 => (b"amu ", if at % 8 < 4 { RARE } else { MAGIC }),
            2 => (b"jew ", if at % 8 < 4 { MAGIC } else { RARE }),
            _ => (b"cm1 ", MAGIC),
        };
        self.make(item_code, quality)
    }
}

fn stored(mut item: Item, page: u8, x: i32, y: i32) -> Item {
    item.mode = mode::CONTAINER;
    item.page = page;
    item.body_loc = 0;
    item.pos = (x, y);
    item
}

fn worn(mut item: Item, body_loc: u8) -> Item {
    item.mode = mode::EQUIPMENT;
    item.page = PAGE_NONE;
    item.body_loc = body_loc;
    item.pos = (0, 0);
    item
}

/// The carried items in save order.
fn carried_items(data: &LootData) -> Vec<Item> {
    let mut maker = Maker { data, rng: GameRng::create(0x5eed_0099, &mut HostClock), made: 0 };
    let mut items = Vec::new();
    // The cube takes the inventory's top-left 2x2 cells.
    items.push(stored(maker.make(b"box ", 2), INVENTORY, 0, 0));
    for y in 0..4 {
        for x in 0..10 {
            if !(x < 2 && y < 2) {
                items.push(stored(maker.small(), INVENTORY, x, y));
            }
        }
    }
    for y in 0..8 {
        for x in 0..6 {
            items.push(stored(maker.small(), STASH, x, y));
        }
    }
    for y in 0..4 {
        for x in 0..3 {
            items.push(stored(maker.small(), CUBE, x, y));
        }
    }
    items.push(worn(maker.make(b"amu ", RARE), NECK));
    items.push(worn(maker.make(b"rin ", RARE), body::RIGHT_RING));
    items.push(worn(maker.make(b"rin ", MAGIC), body::LEFT_RING));
    items
}

/// Strength, energy, dexterity, vitality, the vital maxima (8.8 fixed point), level,
/// experience and both gold amounts of a level-99 character.
const STATS: [(u32, i32); 13] = [
    (0, 156),
    (1, 120),
    (2, 85),
    (3, 410),
    (6, 1_120 << 8),
    (7, 1_120 << 8),
    (8, 640 << 8),
    (9, 640 << 8),
    (10, 520 << 8),
    (11, 520 << 8),
    (12, 99),
    (13, 3_520_485_254_u32 as i32),
    (14, 990_000),
];

fn write_save(character: &PreparedCharacterTables, dir: &Path, name: &str, carried: Option<&[u8]>) -> std::path::PathBuf {
    let empty = character.empty_save(name, 1, true).unwrap();
    let save = match carried {
        Some(list) => {
            let mut stats = STATS.to_vec();
            stats.push((15, 2_500_000));
            character.write_with_carried_and_stats(&empty, true, list, &stats).unwrap()
        }
        None => empty,
    };
    let path = dir.join(format!("{name}.d2s"));
    std::fs::write(&path, save).unwrap();
    path
}

fn split_packets(node: &[u8]) -> Vec<&[u8]> {
    let mut packets = Vec::new();
    let mut rest = node;
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else {
            panic!("node packet does not size: {:02x?}", &rest[..rest.len().min(8)]);
        };
        packets.push(&rest[..size]);
        rest = &rest[size..];
    }
    packets
}

fn place(app: &mut LiveCharacters, peer: Peer) -> u32 {
    let bootstrap = match app.load(peer).unwrap() {
        ApplicationLoad::Ready(packets) | ApplicationLoad::ReadyGrouped(packets) | ApplicationLoad::ReadyQueued(packets) => packets,
        ApplicationLoad::Refused(error) => panic!("load refused: {error:?}"),
    };
    let (client, priming_at) = app.egress_client(peer).expect("the live egress client");
    let guid = client.guid;
    app.live_admit(peer, client, &bootstrap, priming_at, &queue_load_into).unwrap();
    guid
}

fn admit(app: &mut LiveCharacters, peer: Peer) -> Vec<Vec<u8>> {
    place(app, peer);
    app.live_frame(1, Default::default()).unwrap();
    flush(app, peer)
}

fn flush(app: &mut LiveCharacters, peer: Peer) -> Vec<Vec<u8>> {
    let mut chain = Vec::new();
    let _ = app.live_flush(peer, true, &mut |bytes| {
        chain.push(bytes.to_vec());
        bytes.len().max(1)
    });
    chain
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_world_rejects_cross_input_locks_in_either_order() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let dir = tempfile::tempdir().unwrap();
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let [save, peer] = ["Leader", "Member"]
        .map(|name| write_save(&tables, dir.path(), name, Some(b"JM\0\0")));
    let lock = save.with_added_extension("lock");
    std::fs::rename(&peer, &lock).unwrap();
    let mut open = |paths: [&Path; 2]| {
        LiveCharacters::open(
            &crate::data_source::DataRoot::legacy(data), paths,
            0x1234_5678, 0x4321, 0, crate::world::generated::COMMITTED_MAP_SEED, &mut archives,
        )
    };
    let (a, b) = (save.as_path(), lock.as_path());
    for paths in [[a, b], [b, a]] {
        let error = open(paths).err().expect("lock aliases peer");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(!lock.with_added_extension("lock").exists());
    }
    std::fs::rename(&lock, &peer).unwrap();
    open([&save, &peer]).unwrap();
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn empty_game_disposal_releases_the_world_and_restarts_player_ids() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let dir = tempfile::tempdir().unwrap();
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let paths = ["Leader", "Member"].map(|name| write_save(&tables, dir.path(), name, Some(b"JM\0\0")));
    let (_, mut app) = LiveCharacters::open(
        &crate::data_source::DataRoot::legacy(data), [&paths[0], &paths[1]],
        0x1234_5678, 0x4321, 0, crate::world::generated::COMMITTED_MAP_SEED, &mut archives,
    ).unwrap();
    let peer = |id| Peer { identity: PRIMARY_CHARACTER, connection: ConnectionId(id) };
    let first = place(&mut app, peer(1));
    app.live_frame(1, Default::default()).unwrap();
    app.live_remove(peer(1), LiveDeparture::Left);
    app.save(peer(1)).unwrap();

    // A return before disposal still belongs to the original game.
    assert_ne!(place(&mut app, peer(2)), first);
    app.live_frame(2, Default::default()).unwrap();
    app.live_remove(peer(2), LiveDeparture::Left);
    app.save(peer(2)).unwrap();
    assert!(app.world.is_some());

    app.dispose_empty_game();
    assert!(app.world.is_none());
    app.game_frame(0);
    assert_eq!(place(&mut app, peer(3)), first);
    assert!(app.world.is_some());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_party_rejoin_keeps_the_survivors_poll_and_starts_a_fresh_recipient() {
    use crate::character::{SECONDARY_CHARACTER, live_world::{DebugCommand, DebugReply, DebugValue}};
    use d2_gs::{d2gs_messages::{ServerMessage, s2c}, party_roster::PartyAction};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let dir = tempfile::tempdir().unwrap();
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let paths = ["Leader", "Member"].map(|name| write_save(&tables, dir.path(), name, Some(b"JM\0\0")));
    let (_, mut app) = LiveCharacters::open(
        &crate::data_source::DataRoot::legacy(data), [&paths[0], &paths[1]],
        0x1234_5678, 0x4321, 0, crate::world::generated::COMMITTED_MAP_SEED, &mut archives,
    ).unwrap();
    let owner = Peer { identity: PRIMARY_CHARACTER, connection: ConnectionId(1) };
    let peer = Peer { identity: SECONDARY_CHARACTER, connection: ConnectionId(2) };
    let replacement = Peer { connection: ConnectionId(3), ..peer };
    let owner_id = place(&mut app, owner);
    let old_id = place(&mut app, peer);
    assert!(app.load(replacement).is_err(), "the original player still owns this seat");
    let command = |from, action: PartyAction, player_id| {
        PeerInput::sent(from, ClientMessage::Party(c2s::Party { action: action.code(), player_id }), true)
    };
    let form_party = |app: &mut LiveCharacters, frame, member, guid| {
        app.advance(frame, &[
            command(owner, PartyAction::Invite, guid),
            command(member, PartyAction::Accept, owner_id),
        ]).unwrap();
    };
    let life = |unit_id: u32, area| ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo {
        is_player: 1, unit_id: unit_id as i32, life_percent: 100, area,
    });
    let poll = |app: &mut LiveCharacters, frames: std::ops::RangeInclusive<u32>| {
        let mut updates = Vec::new();
        for frame in frames {
            app.live_frame(frame, Default::default()).unwrap();
            for recipient in [owner, peer, replacement] {
                let nodes = flush(app, recipient);
                updates.extend(nodes.iter()
                    .flat_map(|node| split_packets(node))
                    .filter(|packet| matches!(packet[0], 0x7F | 0x90))
                    .map(|packet| (frame, recipient, ServerMessage::decode(packet).unwrap())));
            }
        }
        updates
    };

    assert!(poll(&mut app, 1..=2).is_empty());
    form_party(&mut app, 3, peer, old_id);
    assert_eq!(poll(&mut app, 3..=250), [
        (250, owner, life(old_id, 1)),
        (250, peer, life(owner_id, 1)),
    ]);
    // Verify that the party actually dissolves and reforms before checking for
    // silence. Both players keep their life histories across this change.
    let owner_partied = |app: &mut LiveCharacters| {
        flush(app, owner).iter().flat_map(|node| split_packets(node))
            .find_map(|packet| match ServerMessage::decode(packet) {
                Ok(ServerMessage::AssignParty(info)) if info.player_id == owner_id =>
                    Some(info.party_id != crate::egress::frame::NO_PARTY),
                _ => None,
            }).expect("owner party assignment")
    };
    app.advance(251, &[command(peer, PartyAction::Leave, old_id)]).unwrap();
    assert!(!owner_partied(&mut app));
    assert!(poll(&mut app, 251..=280).is_empty());
    form_party(&mut app, 281, peer, old_id);
    assert!(owner_partied(&mut app));
    assert!(poll(&mut app, 281..=310).is_empty());

    app.live_remove(peer, LiveDeparture::Left);
    app.save(peer).unwrap();
    assert!(poll(&mut app, 311..=331).is_empty());
    let new_id = place(&mut app, replacement);
    assert_ne!(new_id, old_id);
    assert!(flush(&mut app, peer).is_empty());
    // The old connection cannot remove the replacement. No party exists at frame 340.
    app.live_remove(peer, LiveDeparture::Dropped);
    assert!(poll(&mut app, 332..=340).is_empty());
    form_party(&mut app, 341, replacement, new_id);
    assert_eq!(poll(&mut app, 341..=608), [
        (370, owner, life(new_id, 1)),
        (581, replacement, life(owner_id, 1)),
    ]);

    // Crossing into the Cold Plains preserves the two schedules, one frame apart.
    let world = app.world.as_mut().unwrap();
    let position = |unit_id, values: DebugReply| {
        let coord = |key: &str| values.iter().find_map(|(name, value)| match value {
            DebugValue::Number(n) if *name == key => Some(*n as u32),
            _ => None,
        }).unwrap();
        ServerMessage::PartyAutomap(s2c::PartyAutomap { unit_id, x: coord("x"), y: coord("y") })
    };
    let town = position(owner_id, world.debug_command(owner, &DebugCommand::Player).unwrap());
    let field = position(new_id, world.debug_command(replacement, &DebugCommand::Warp { level: 3 }).unwrap());
    assert_eq!(poll(&mut app, 609..=611), [
        (610, owner, life(new_id, 3)),
        (610, owner, field),
        (611, replacement, town),
    ]);
}

/// Find the item by the placement the client received. A rejoin allocates fresh item IDs.
fn placed_item(chain: &[Vec<u8>], code: [u8; 4], mode: ItemMode, slot: u8) -> u32 {
    chain.iter()
        .flat_map(|node| split_packets(node))
        .filter_map(|packet| decode_item_packet(packet).ok().flatten())
        .find_map(|(packet, _)| {
            let item = packet.item;
            (item.mode == Some(mode)
                && item.base == Some(ItemBase::Code(ItemCode(code)))
                && matches!(item.location, Some(ItemLocation::Stored { x, .. }) if x == slot))
                .then_some(packet.item_id)
        })
        .unwrap_or_else(|| panic!("missing {code:?} in {mode:?} at {slot}"))
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_pickup_and_belt_move_survive_periodic_save_and_rejoin() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let dir = tempfile::tempdir().unwrap();
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let loot = Arc::new(LootData::load(&mut archives).unwrap());
    let mut maker = Maker { data: &loot, rng: GameRng::create(0x5eed_0099, &mut HostClock), made: 0 };
    let health = stored(maker.make(b"hp1 ", 2), INVENTORY, 0, 0);
    let mut mana = maker.make(b"mp1 ", 2);
    mana.mode = mode::BELT;
    mana.page = PAGE_NONE;
    mana.pos = (3, 0);
    let mut owner = Loot::new(loot, 1);
    owner.inventory(0).items.extend([health, mana]);
    let path = write_save(&tables, dir.path(), "Picker", Some(&owner.carried_item_list(0)));
    let other = write_save(&tables, dir.path(), "Second", None);
    let peer = Peer { identity: PRIMARY_CHARACTER, connection: ConnectionId(1) };
    let mut open = || {
        LiveCharacters::open(
            &crate::data_source::DataRoot::legacy(data), [&path, &other],
            0x1234_5678, 0x4321, 0, 0x2468_ace1, &mut archives,
        ).unwrap().1
    };
    let check_save = |expected: &[([u8; 4], u32)]| {
        let bytes = std::fs::read(&path).unwrap();
        let (_, items) = tables.player_items(&bytes).unwrap();
        let mut belt = Vec::new();
        for item in items {
            assert_eq!((item.mode, item.page, item.y), (u32::from(mode::BELT), 0, 0));
            belt.push((item.code, item.x));
        }
        assert_eq!(belt, expected);
    };
    let command = |app: &mut LiveCharacters, frame, message| {
        app.advance(frame, &[PeerInput::sent(peer, message, true)]).unwrap();
        app.live_frame(frame, Default::default()).unwrap();
        flush(app, peer)
    };
    let move_potion = |app: &mut LiveCharacters, frame, item_id, slot| {
        command(app, frame, ClientMessage::RemoveBeltItem(c2s::RemoveBeltItem { item_id }));
        command(app, frame + 1, ClientMessage::ItemToBelt(c2s::ItemToBelt { cursor_item_id: item_id, slot }));
    };
    // Sample the checkpoint gate with one game tick spent waiting for JoinAct.
    // The active frame counter therefore reaches each save boundary one tick late.
    let checkpoint = |app: &mut LiveCharacters, game_frame| {
        app.game_frame(game_frame);
        app.save_frame_checkpoints(game_frame - 1, &mut std::iter::once(peer), &[]).unwrap();
    };

    let mut app = open();
    let load = admit(&mut app, peer);
    let item_id = placed_item(&load, *b"hp1 ", ItemMode::Stored, 0);
    command(&mut app, 2, ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id }));
    command(&mut app, 3, ClientMessage::DropItem(c2s::DropItem { item_id }));
    checkpoint(&mut app, PERIODIC_SAVE_FRAMES);
    check_save(&[(*b"mp1 ", 3)]);

    let pickup = ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id: item_id, to_cursor: 0 });
    let picked = command(&mut app, 4, pickup);
    assert_eq!(placed_item(&picked, *b"hp1 ", ItemMode::InBelt, 0), item_id);
    move_potion(&mut app, 5, item_id, 1);
    checkpoint(&mut app, PERIODIC_SAVE_FRAMES + 1);
    check_save(&[(*b"mp1 ", 3)]);
    checkpoint(&mut app, 2 * PERIODIC_SAVE_FRAMES - 1);
    check_save(&[(*b"mp1 ", 3)]);
    checkpoint(&mut app, 2 * PERIODIC_SAVE_FRAMES);
    check_save(&[(*b"mp1 ", 3), (*b"hp1 ", 1)]);
    drop(app);

    // Reopen the periodic image before any leave can replace it. Move the restored potion
    // once more to distinguish the departure image from the last checkpoint.
    let mut app = open();
    let load = admit(&mut app, peer);
    placed_item(&load, *b"mp1 ", ItemMode::InBelt, 3);
    let item_id = placed_item(&load, *b"hp1 ", ItemMode::InBelt, 1);
    move_potion(&mut app, 2, item_id, 2);
    app.live_remove(peer, LiveDeparture::Left);
    app.save(peer).unwrap();
    check_save(&[(*b"mp1 ", 3), (*b"hp1 ", 2)]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_belt_placement_and_column_compaction_keep_save_and_rejoin_order() {
    use d2_items::items::ItemAction;

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let dir = tempfile::tempdir().unwrap();
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let loot = Arc::new(LootData::load(&mut archives).unwrap());
    let mut maker = Maker { data: &loot, rng: GameRng::create(0x5eed_0099, &mut HostClock), made: 0 };
    let mut owner = Loot::new(Arc::clone(&loot), 1);
    let items = &mut owner.inventory(0).items;
    items.push(worn(maker.make(b"hbl ", 2), body::BELT));
    items.push(stored(maker.make(b"hp1 ", 2), INVENTORY, 0, 0));
    // Load the upper potions in reverse row order with a gap at slot 10.
    for (slot, code) in [(14, b"mp1 "), (2, b"vps "), (6, b"hp2 "), (1, b"rvl ")] {
        let mut item = maker.make(code, 2);
        item.mode = mode::BELT;
        item.page = PAGE_NONE;
        item.pos = (slot, 0);
        items.push(item);
    }
    let path = write_save(&tables, dir.path(), "Drinker", Some(&owner.carried_item_list(0)));
    let other = write_save(&tables, dir.path(), "Second", None);
    let peer = Peer { identity: PRIMARY_CHARACTER, connection: ConnectionId(1) };
    let mut open = || {
        LiveCharacters::open(
            &crate::data_source::DataRoot::legacy(data), [&path, &other],
            0x1234_5678, 0x4321, 0, 0x2468_ace1, &mut archives,
        ).unwrap().1
    };
    let mut app = open();
    let load = admit(&mut app, peer);
    let health = placed_item(&load, *b"hp1 ", ItemMode::Stored, 0);
    let stamina = placed_item(&load, *b"vps ", ItemMode::InBelt, 2);
    let lower = placed_item(&load, *b"hp2 ", ItemMode::InBelt, 6);
    let upper = placed_item(&load, *b"mp1 ", ItemMode::InBelt, 14);
    let mut send = |frame, message| {
        app.advance(frame, &[PeerInput::sent(peer, message, true)]).unwrap();
        app.live_frame(frame, Default::default()).unwrap();
        flush(&mut app, peer)
    };
    let placed = send(2, ClientMessage::ShiftClickToBelt(c2s::ShiftClickToBelt { item_id: health }));
    assert_eq!(placed_item(&placed, *b"hp1 ", ItemMode::InBelt, 0), health);
    let used = send(3, ClientMessage::UseBeltItem(c2s::UseBeltItem { item_id: stamina, on_merc: 0, zero_09: 0 }));
    let updates: Vec<_> = used.iter()
        .flat_map(|node| split_packets(node))
        .filter_map(|packet| decode_item_packet(packet).ok().flatten())
        .filter(|(packet, _)| packet.item.mode == Some(ItemMode::InBelt))
        .map(|(packet, _)| {
            let Some(ItemLocation::Stored { x, .. }) = packet.item.location else { panic!("missing belt slot") };
            (packet.action, packet.item_id, x)
        })
        .collect();
    assert_eq!(updates, [
        (ItemAction::RemoveFromBelt, stamina, 2),
        (ItemAction::UpdateStats, lower, 2),
        (ItemAction::UpdateStats, upper, 6),
    ]);
    app.live_remove(peer, LiveDeparture::Left);
    app.save(peer).unwrap();
    drop(app);

    // The undisturbed column precedes the shift-click, then the two new placements.
    let expected = [(*b"rvl ", 1), (*b"hp1 ", 0), (*b"hp2 ", 2), (*b"mp1 ", 6)];
    let (_, records) = tables.player_items(&std::fs::read(&path).unwrap()).unwrap();
    let saved: Vec<_> = records.iter()
        .filter(|item| item.mode == u32::from(mode::BELT))
        .map(|item| (item.code, item.x))
        .collect();
    assert_eq!(saved, expected);

    let load = admit(&mut open(), peer);
    let replay: Vec<_> = load.iter()
        .flat_map(|node| split_packets(node))
        .filter_map(|packet| decode_item_packet(packet).ok().flatten())
        .filter(|(packet, _)| packet.action == ItemAction::PutInBelt)
        .map(|(packet, _)| {
            let Some(ItemBase::Code(ItemCode(code))) = packet.item.base else { panic!("missing belt item code") };
            let Some(ItemLocation::Stored { x, .. }) = packet.item.location else { panic!("missing belt slot") };
            (code, u32::from(x))
        })
        .collect();
    assert_eq!(replay, expected);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_full_inventory_load_packs_into_nodes_within_the_send_limits() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let dir = tempfile::tempdir().unwrap();

    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let loot = Arc::new(LootData::load(&mut archives).unwrap());
    let mut list_owner = Loot::new(Arc::clone(&loot), 1);
    let items = carried_items(&loot);
    let carried_count = items.len();
    list_owner.inventory(0).items.extend(items);
    let carried = list_owner.carried_item_list(0);
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let paths = [write_save(&tables, dir.path(), "Laden", Some(&carried)), write_save(&tables, dir.path(), "Second", None)];

    let (_, mut app) = LiveCharacters::open(&crate::data_source::DataRoot::legacy(data), [&paths[0], &paths[1]], 0x1234_5678, 0x4321, 0, 0x2468_ace1, &mut archives).unwrap();
    drop(archives);
    let peer = Peer { identity: PRIMARY_CHARACTER, connection: ConnectionId(1) };
    let chain = admit(&mut app, peer);

    let packets: Vec<&[u8]> = chain.iter().flat_map(|node| split_packets(node)).collect();
    let item_packets = packets.iter().filter(|packet| matches!(packet[0], 0x9c | 0x9d)).count();
    let sizes: Vec<usize> = chain.iter().map(Vec::len).collect();
    eprintln!("load nodes {} sizes {sizes:?} total {} item packets {item_packets}", chain.len(), sizes.iter().sum::<usize>());
    assert!(item_packets >= carried_count, "{item_packets} item packets for {carried_count} carried items");
    assert!(packets.iter().any(|packet| packet[0] == 0x5a), "the join event is in the first flush");

    // Each node is full: it ends early only when the next node's first packet would overflow it.
    for (index, node) in chain.iter().enumerate() {
        assert!(node.len() <= NODE_BYTES, "node {index}: {} bytes", node.len());
        if let Some(next) = chain.get(index + 1) {
            let first = split_packets(next)[0].len();
            assert!(node.len() + first > NODE_BYTES, "node {index} had room for {first} more bytes");
        }
    }
    let mut queue = PacketQueue::new();
    for packet in &packets {
        queue.queue(packet);
    }
    assert_eq!(queue.chain(), chain);

    // Every node frames as one mode-1 send, raw and Huffman, and the client inflates it back.
    let codebook = Codebook::default();
    let mut largest_payload = 0;
    for node in &chain {
        assert_eq!(frame_direct(Mode::InGame, node, None).unwrap(), *node);
        let frame = frame_direct(Mode::InGame, node, Some(&codebook)).unwrap();
        let (prefix, total) = frame_size(&frame).unwrap().unwrap();
        assert_eq!(total, frame.len());
        let payload = &frame[prefix..];
        assert!(payload.len() <= SERVER_DEFLATE_LIMIT);
        largest_payload = largest_payload.max(payload.len());
        assert_eq!(codebook.inflate(payload, MAX_DIRECT_BYTES).unwrap(), *node);
    }
    assert!(largest_payload > 0xf0, "the long-prefix path is exercised");
}
