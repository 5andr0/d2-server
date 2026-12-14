//! Socketing an inventory item updates only its owner. Completing Stealth with
//! Tal and Eth in worn Quilted Armor sends 0x9D actions 0x15 and 0x13 to both
//! players and applies the runeword stats.
//!
//! The test also fills a tome, rejects nesting a cube inside itself and swaps
//! items between cursor, belt, grid and equipment. Partial stack merges leave
//! the remainder on the cursor. Only a full merge sends 0x42.

use d2_items::item_codec::{Extended, MODE_SOCKETED, NormalData, Quality};
use d2_items::items::{InvPage, ItemBase};

use super::*;

const ACTOR: CharacterFixture = CharacterFixture {
    name: "SocketActor",
    ..PRIMARY_CHARACTER
};
const WATCHER: CharacterFixture = CharacterFixture {
    name: "SocketWatcher",
    ..SECONDARY_CHARACTER
};

/// Level 20 character with 60 strength so Stealth (`Tal` level req 17) and `mbl ` (Belt, str 25)
/// meet all equip/socketing requirements.
const ACTOR_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 25),
    (2, 35),
    (3, 30),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 120 << 8),
    (9, 120 << 8),
    (10, 120 << 8),
    (11, 120 << 8),
    (12, 20),
];

const F_SOCKETED: u32 = 1 << 11;
const F_RUNEWORD: u32 = 1 << 26;

const TORSO: u8 = 3;
const RIGHT_RING: u8 = 6;
const BELT: u8 = 8;

const ACTION_PUT_IN_CONTAINER: u8 = 0x04;
const ACTION_REMOVE_FROM_CONTAINER: u8 = 0x05;
const ACTION_SWAP_BODY_ITEM: u8 = 0x09;
const ACTION_ADD_QUANTITY: u8 = 0x0A;
const ACTION_SWAP_IN_CONTAINER: u8 = 0x0D;
const ACTION_PUT_IN_BELT: u8 = 0x0E;
const ACTION_REMOVE_FROM_BELT: u8 = 0x0F;
const ACTION_SWAP_IN_BELT: u8 = 0x10;
const ACTION_ITEM_IN_SOCKET: u8 = 0x13;
const ACTION_UPDATE_STATS: u8 = 0x15;

const STEP_BUDGET: u32 = 250;
const QUIET_EXCHANGES: u32 = 6;

fn compact_stored(code: &[u8; 4], x: u32, y: u32) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | F_COMPACT,
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x,
        y,
        page: 1,
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    }
}

fn normal_item(
    code: &[u8; 4],
    x: u32,
    y: u32,
    body_loc: Option<u8>,
    sockets: Option<u32>,
    defense: Option<i64>,
    durability: Option<i64>,
    quantity: Option<u32>,
    scroll: Option<u32>,
    gfx: Option<u32>,
) -> Item {
    let mut flags = F_IDENTIFIED | F_JUSTSAVED;
    if sockets.is_some() {
        flags |= F_SOCKETED;
    }
    Item {
        flags,
        format: 101,
        mode: if body_loc.is_some() { MODE_EQUIP } else { MODE_STORED },
        ground: None,
        body_loc: body_loc.map_or(0, u32::from),
        x: if body_loc.is_some() { 0 } else { x },
        y: if body_loc.is_some() { 0 } else { y },
        page: if body_loc.is_some() { 0 } else { 1 },
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x1357_9bdf ^ (x << 4) ^ y ^ u32::from_le_bytes(*code),
            ilvl: 20,
            quality: Quality::Normal(NormalData {
                scroll,
                ..NormalData::default()
            }),
            gfx,
            auto_affix: None,
            runeword: None,
            defense,
            max_dur: durability,
            cur_dur: durability,
            gold: None,
            quantity,
            sockets,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

#[derive(Clone, Debug)]
struct ItemMsg {
    opcode: u8,
    action: u8,
    guid: u32,
    code: Option<[u8; 4]>,
    in_cube: bool,
    belt_slot: Option<u8>,
    flags: u32,
}

fn item_msgs(seat: &Seat, from: usize) -> Vec<ItemMsg> {
    seat.item_messages[from..]
        .iter()
        .filter_map(|frame| {
            let (guid, bits) = match ServerMessage::decode(frame) {
                Ok(ServerMessage::ItemWorld(item)) => (item.item_id, item.bits),
                Ok(ServerMessage::ItemOwned(item)) => (item.item_id, item.bits),
                _ => return None,
            };
            let decoded = decode_item_bits(&bits);
            let code = match decoded.base {
                Some(ItemBase::Code(code)) => Some(code.0),
                _ => None,
            };
            let in_cube = matches!(
                decoded.location,
                Some(ItemLocation::Stored {
                    page: Some(InvPage::Cube),
                    ..
                })
            );
            let belt_slot = match (decoded.mode, decoded.location) {
                (Some(ItemMode::InBelt), Some(ItemLocation::Stored { x, .. })) => Some(x),
                _ => None,
            };
            Some(ItemMsg {
                opcode: frame[0],
                action: frame[1],
                guid,
                code,
                in_cube,
                belt_slot,
                flags: decoded.flags.map_or(0, |f| f.0),
            })
        })
        .collect()
}

fn packet_u32s(opcode: u8, words: &[u32]) -> Vec<u8> {
    let mut p = Vec::with_capacity(1 + words.len() * 4);
    p.push(opcode);
    for &w in words {
        p.extend_from_slice(&w.to_le_bytes());
    }
    p
}

fn until(actor: &mut Seat, watcher: &mut Seat, what: &str, mut done: impl FnMut(&Seat, &Seat) -> bool) {
    for _ in 0..STEP_BUDGET {
        if done(actor, watcher) {
            return;
        }
        exchange(&mut [&mut *actor, &mut *watcher]);
    }
    let recent = item_msgs(actor, actor.item_messages.len().saturating_sub(10));
    panic!(
        "{what}: recent item messages {recent:02x?}, item_frames {:?}, cursor_clears {:?}: {}",
        actor.item_frames.iter().map(|f| f[0]).collect::<Vec<_>>(),
        actor.cursor_clears,
        actor.summary()
    );
}

fn settle(actor: &mut Seat, watcher: &mut Seat, exchanges: u32) {
    for _ in 0..exchanges {
        exchange(&mut [&mut *actor, &mut *watcher]);
    }
}

/// Lift an inventory item onto the cursor (`0x19`) and wait for its `0x9D` removal.
fn pick_to_cursor(actor: &mut Seat, watcher: &mut Seat, guid: u32) {
    let from = actor.item_messages.len();
    actor.send(&packet_u32s(0x19, &[guid]));
    until(actor, watcher, "0x19 pick up to cursor", |a, _| {
        item_msgs(a, from)
            .iter()
            .any(|m| m.guid == guid && m.action == ACTION_REMOVE_FROM_CONTAINER)
    });
}

fn guids_for(seat: &Seat, code: &[u8; 4]) -> Vec<u32> {
    seat.owned
        .iter()
        .filter(|(_, (c, _))| c == code)
        .map(|(&g, _)| g)
        .collect()
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_sockets_runewords_and_inventory_ops_beside_observer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let actor_path = dir.path().join("SocketActor.d2s");
    let watcher_path = dir.path().join("SocketWatcher.d2s");

    // Non-overlapping 10x4 inventory grid + worn torso (2os Quilted Armor), right ring, and 3-row Belt.
    let items = [
        // (0..2, 0..2): 1-socket Cap
        normal_item(b"cap ", 0, 0, None, Some(1), Some(5), Some(12), None, None, None),
        // (2, 0): Chipped Ruby for Cap
        compact_stored(b"gcr ", 2, 0),
        // (3, 0), (4, 0): Tal and Eth for worn Quilted Armor -> Stealth
        compact_stored(b"r07 ", 3, 0),
        compact_stored(b"r05 ", 4, 0),
        // (5, 0..2): Tome of Town Portal (qty 5) + (6, 0) Scroll of Town Portal
        normal_item(b"tbk ", 5, 0, None, None, None, None, Some(5), Some(0), None),
        compact_stored(b"tsc ", 6, 0),
        // (7..9, 0..2): Horadric Cube + (9, 0) Chipped Sapphire for 0x2A
        normal_item(b"box ", 7, 0, None, None, None, None, None, None, None),
        compact_stored(b"gcb ", 9, 0),
        // (0, 2), (1, 2), (2, 2): three stacks of Keys (8, 7, 4) for partial + full 0x21 merge
        normal_item(b"key ", 0, 2, None, None, None, None, Some(8), None, None),
        normal_item(b"key ", 1, 2, None, None, None, None, Some(7), None, None),
        normal_item(b"key ", 2, 2, None, None, None, None, Some(4), None, None),
        // (3, 2), (4, 2), (5, 2): potions for 0x63 / 0x24 / 0x25 / 0x23
        compact_stored(b"hp1 ", 3, 2),
        compact_stored(b"hp1 ", 4, 2),
        compact_stored(b"mp1 ", 5, 2),
        // (6, 2) and (9, 2): potions for 0x1F swap cursor & grid
        compact_stored(b"hp2 ", 6, 2),
        compact_stored(b"mp2 ", 9, 2),
        // (0, 3): spare ring for 0x1D swap body item
        normal_item(b"rin ", 0, 3, None, None, None, None, None, None, Some(0)),
        // Worn equipment: 2-socket Quilted Armor, Right Ring, 3-row Belt
        normal_item(b"qui ", 0, 0, Some(TORSO), Some(2), Some(11), Some(20), None, None, None),
        normal_item(b"rin ", 0, 0, Some(RIGHT_RING), None, None, None, None, None, Some(0)),
        normal_item(b"mbl ", 0, 0, Some(BELT), None, Some(5), Some(16), None, None, None),
    ];

    fs::write(&actor_path, live_save(ACTOR, ACTOR_STATS, &items, &tables)).unwrap();
    fs::write(&watcher_path, live_save(WATCHER, ALPHA_STATS, &[], &tables)).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&actor_path)
        .arg("--peer-save")
        .arg(&watcher_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);

    let mut actor = Seat::new(ACTOR.name, ready_saved_character(address, false, false, ACTOR));
    send_join_act(&mut actor.wire);
    until_ready(&mut [&mut actor]);
    let mut watcher = Seat::new(WATCHER.name, ready_saved_character(address, false, false, WATCHER));
    send_join_act(&mut watcher.wire);
    until_ready(&mut [&mut actor, &mut watcher]);
    settle(&mut actor, &mut watcher, 4);

    let actor_guid = actor.guid.expect("actor 0x59");
    let cap = guids_for(&actor, b"cap ")[0];
    let ruby = guids_for(&actor, b"gcr ")[0];
    let tal = guids_for(&actor, b"r07 ")[0];
    let eth = guids_for(&actor, b"r05 ")[0];
    let armor = guids_for(&actor, b"qui ")[0];
    let tome = guids_for(&actor, b"tbk ")[0];
    let scroll = guids_for(&actor, b"tsc ")[0];
    let cube = guids_for(&actor, b"box ")[0];
    let sapphire = guids_for(&actor, b"gcb ")[0];
    let keys = guids_for(&actor, b"key ");
    assert_eq!(keys.len(), 3, "3 saved key stacks: {:?}", actor.owned);
    // Items load in save order so GUIDs strictly ascend with save order: qty 8, qty 7, qty 4.
    let (key_8, key_7, key_4) = (keys[0], keys[1], keys[2]);
    let hp1s = guids_for(&actor, b"hp1 ");
    assert_eq!(hp1s.len(), 2, "2 saved hp1: {:?}", actor.owned);
    let (hp1_a, hp1_b) = (hp1s[0], hp1s[1]);
    let mp1 = guids_for(&actor, b"mp1 ")[0];
    let hp2 = guids_for(&actor, b"hp2 ")[0];
    let mp2 = guids_for(&actor, b"mp2 ")[0];
    let inv_ring = actor
        .owned
        .iter()
        .find(|(_, (c, mode))| c == b"rin " && *mode == ItemMode::Stored)
        .map(|(&g, _)| g)
        .expect("stored ring");
    let worn_ring = actor
        .owned
        .iter()
        .find(|(_, (c, mode))| c == b"rin " && *mode == ItemMode::Equip)
        .map(|(&g, _)| g)
        .expect("worn ring");

    let mut fails = Vec::new();

    // 1. 0x28 gem into stored 1-socket Cap: owner sees 0x9D 0x15 + 0x13; observer sees nothing.
    pick_to_cursor(&mut actor, &mut watcher, ruby);
    let (a_from, w_from) = (actor.item_messages.len(), watcher.item_messages.len());
    actor.send(&packet_u32s(0x28, &[ruby, cap]));
    until(&mut actor, &mut watcher, "0x28 ruby into cap", |a, _| {
        let msgs = item_msgs(a, a_from);
        msgs.iter().any(|m| m.opcode == 0x9D && m.action == ACTION_UPDATE_STATS && m.guid == cap)
            && msgs.iter().any(|m| m.opcode == 0x9D && m.action == ACTION_ITEM_IN_SOCKET && m.guid == ruby)
    });
    settle(&mut actor, &mut watcher, QUIET_EXCHANGES);
    if !item_msgs(&watcher, w_from).is_empty() {
        fails.push(format!("observer received stored-cap socket messages: {:?}", item_msgs(&watcher, w_from)));
    }

    // 2. 0x28 Stealth (Tal + Eth) into worn 2-socket Quilted Armor: both owner and observer see 0x9D 0x15 + 0x13.
    pick_to_cursor(&mut actor, &mut watcher, tal);
    let (a_from, w_from) = (actor.item_messages.len(), watcher.item_messages.len());
    actor.send(&packet_u32s(0x28, &[tal, armor]));
    until(&mut actor, &mut watcher, "0x28 Tal into worn armor", |a, w| {
        item_msgs(a, a_from).iter().any(|m| m.opcode == 0x9D && m.action == ACTION_ITEM_IN_SOCKET && m.guid == tal)
            && item_msgs(w, w_from).iter().any(|m| m.opcode == 0x9D && m.action == ACTION_UPDATE_STATS && m.guid == armor)
            && item_msgs(w, w_from).iter().any(|m| m.opcode == 0x9D && m.action == ACTION_ITEM_IN_SOCKET && m.guid == tal)
    });
    if item_msgs(&actor, a_from)
        .iter()
        .any(|m| m.guid == armor && m.action == ACTION_UPDATE_STATS && (m.flags & F_RUNEWORD) != 0)
    {
        fails.push("Stealth activated prematurely after only Tal".into());
    }

    pick_to_cursor(&mut actor, &mut watcher, eth);
    let (a_from, w_from) = (actor.item_messages.len(), watcher.item_messages.len());
    actor.send(&packet_u32s(0x28, &[eth, armor]));
    until(&mut actor, &mut watcher, "0x28 Eth completes Stealth", |a, w| {
        let a_msgs = item_msgs(a, a_from);
        let w_msgs = item_msgs(w, w_from);
        a_msgs.iter().any(|m| m.opcode == 0x9D && m.action == ACTION_UPDATE_STATS && m.guid == armor)
            && a_msgs.iter().any(|m| m.opcode == 0x9D && m.action == ACTION_ITEM_IN_SOCKET && m.guid == eth)
            && w_msgs.iter().any(|m| m.opcode == 0x9D && m.action == ACTION_UPDATE_STATS && m.guid == armor)
            && w_msgs.iter().any(|m| m.opcode == 0x9D && m.action == ACTION_ITEM_IN_SOCKET && m.guid == eth)
    });
    let a_rw = item_msgs(&actor, a_from);
    let w_rw = item_msgs(&watcher, w_from);
    if !a_rw.iter().any(|m| m.guid == armor && m.action == ACTION_UPDATE_STATS && (m.flags & F_RUNEWORD) != 0) {
        fails.push(format!("owner Stealth 0x9D missing ITEMFLAG_RUNEWORD: {a_rw:02x?}"));
    }
    if !w_rw.iter().any(|m| m.guid == armor && m.action == ACTION_UPDATE_STATS && (m.flags & F_RUNEWORD) != 0) {
        fails.push(format!("observer Stealth 0x9D missing ITEMFLAG_RUNEWORD: {w_rw:02x?}"));
    }
    if !a_rw.iter().any(|m| m.action == ACTION_ITEM_IN_SOCKET && m.guid == tal && m.code == Some(*b"r07 "))
        || !a_rw.iter().any(|m| m.action == ACTION_ITEM_IN_SOCKET && m.guid == eth && m.code == Some(*b"r05 "))
    {
        fails.push(format!("owner Stealth missing both socketed runes: {a_rw:02x?}"));
    }

    // 3. 0x29 Scroll into Book: TP scroll into TP tome -> 0x42 + 0x3E + 0x22, observer silent.
    pick_to_cursor(&mut actor, &mut watcher, scroll);
    let (clears, frames, w_from) = (actor.cursor_clears.len(), actor.item_frames.len(), watcher.item_messages.len());
    actor.send(&packet_u32s(0x29, &[scroll, tome]));
    until(&mut actor, &mut watcher, "0x29 scroll into tome", |a, _| {
        a.cursor_clears[clears..].contains(&(0, actor_guid))
            && a.item_frames[frames..].iter().any(|f| f[0] == 0x3E)
            && a.item_frames[frames..].iter().any(|f| f[0] == 0x22)
    });
    settle(&mut actor, &mut watcher, QUIET_EXCHANGES);
    if !item_msgs(&watcher, w_from).is_empty() {
        fails.push(format!("observer saw 0x29 scroll-into-book: {:?}", item_msgs(&watcher, w_from)));
    }

    // 4. 0x2A Item to Cube: sapphire into cube -> 0x9C action 4 on InvPage::Cube; refuse cube-in-cube.
    pick_to_cursor(&mut actor, &mut watcher, sapphire);
    let (a_from, w_from) = (actor.item_messages.len(), watcher.item_messages.len());
    actor.send(&packet_u32s(0x2A, &[sapphire, cube]));
    until(&mut actor, &mut watcher, "0x2A sapphire into cube", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.opcode == 0x9C && m.action == ACTION_PUT_IN_CONTAINER && m.guid == sapphire && m.in_cube)
    });
    settle(&mut actor, &mut watcher, QUIET_EXCHANGES);
    if !item_msgs(&watcher, w_from).is_empty() {
        fails.push(format!("observer saw 0x2A item-to-cube: {:?}", item_msgs(&watcher, w_from)));
    }
    // Refuse cube-into-cube: lift cube, send 0x2A(cube, cube), confirm no cube placement, put cube back at (7, 0).
    pick_to_cursor(&mut actor, &mut watcher, cube);
    let a_from = actor.item_messages.len();
    actor.send(&packet_u32s(0x2A, &[cube, cube]));
    settle(&mut actor, &mut watcher, QUIET_EXCHANGES);
    if item_msgs(&actor, a_from).iter().any(|m| m.guid == cube && m.in_cube) {
        fails.push(format!("0x2A nested cube inside itself: {:?}", item_msgs(&actor, a_from)));
    }
    let a_from = actor.item_messages.len();
    actor.send(&packet_u32s(0x18, &[cube, 7, 0, 0]));
    until(&mut actor, &mut watcher, "0x18 cube back to inventory", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.guid == cube && m.action == ACTION_PUT_IN_CONTAINER && !m.in_cube)
    });

    // 5. 0x21 Merge Stackables: partial merge (7 onto 8 -> 12 + 3 on cursor), then full merge (3 onto 4 -> 7 + 0x42).
    pick_to_cursor(&mut actor, &mut watcher, key_7);
    let (a_from, clears, frames) = (actor.item_messages.len(), actor.cursor_clears.len(), actor.item_frames.len());
    actor.send(&packet_u32s(0x21, &[key_7, key_8]));
    until(&mut actor, &mut watcher, "0x21 partial key merge", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.opcode == 0x9C && m.action == ACTION_ADD_QUANTITY && m.guid == key_8)
            && a.item_frames[frames..].iter().filter(|f| f[0] == 0x3E).count() >= 2
    });
    settle(&mut actor, &mut watcher, QUIET_EXCHANGES);
    if actor.cursor_clears[clears..].contains(&(0, actor_guid)) {
        fails.push("0x21 partial merge unexpectedly cleared cursor (0x42)".into());
    }

    let (a_from, clears, frames) = (actor.item_messages.len(), actor.cursor_clears.len(), actor.item_frames.len());
    actor.send(&packet_u32s(0x21, &[key_7, key_4]));
    until(&mut actor, &mut watcher, "0x21 full key merge", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.opcode == 0x9C && m.action == ACTION_ADD_QUANTITY && m.guid == key_4)
            && a.cursor_clears[clears..].contains(&(0, actor_guid))
            && a.item_frames[frames..].iter().any(|f| f[0] == 0x3E)
    });

    // 6. Check auto-placement, removal, swapping and manual placement on the belt.
    let w_from = watcher.item_messages.len();
    for (label, pot, want_slot) in [("hp1_a", hp1_a, 0u8), ("hp1_b", hp1_b, 4u8), ("mp1", mp1, 1u8)] {
        let a_from = actor.item_messages.len();
        actor.send(&packet_u32s(0x63, &[pot]));
        until(&mut actor, &mut watcher, &format!("0x63 auto-belt {label}"), |a, _| {
            let msgs = item_msgs(a, a_from);
            msgs.iter().any(|m| m.opcode == 0x9D && m.action == ACTION_REMOVE_FROM_CONTAINER && m.guid == pot)
                && msgs.iter().any(|m| m.opcode == 0x9C && m.action == ACTION_PUT_IN_BELT && m.guid == pot && m.belt_slot == Some(want_slot))
        });
    }
    // 0x24 removes hp1_a (slot 0) to cursor and shifts hp1_b down to slot 0.
    let a_from = actor.item_messages.len();
    actor.send(&packet_u32s(0x24, &[hp1_a]));
    until(&mut actor, &mut watcher, "0x24 remove hp1_a from belt", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.opcode == 0x9C && m.action == ACTION_REMOVE_FROM_BELT && m.guid == hp1_a)
    });
    // 0x25 swaps cursor hp1_a with belt slot 1 (mp1): mp1 moves to cursor.
    let a_from = actor.item_messages.len();
    actor.send(&packet_u32s(0x25, &[hp1_a, mp1]));
    until(&mut actor, &mut watcher, "0x25 swap belt item", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.opcode == 0x9C && m.action == ACTION_SWAP_IN_BELT && m.guid == hp1_a && m.belt_slot == Some(1))
    });
    // 0x23 places cursor mp1 into belt slot 2.
    let a_from = actor.item_messages.len();
    actor.send(&packet_u32s(0x23, &[mp1, 2]));
    until(&mut actor, &mut watcher, "0x23 put mp1 into belt slot 2", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.opcode == 0x9C && m.action == ACTION_PUT_IN_BELT && m.guid == mp1 && m.belt_slot == Some(2))
    });
    settle(&mut actor, &mut watcher, QUIET_EXCHANGES);
    if !item_msgs(&watcher, w_from).is_empty() {
        fails.push(format!("observer saw private belt ops: {:?}", item_msgs(&watcher, w_from)));
    }

    // 7. Swap the cursor item with a grid item (0x1F) and an equipped item (0x1D).
    pick_to_cursor(&mut actor, &mut watcher, hp2);
    let (a_from, w_from) = (actor.item_messages.len(), watcher.item_messages.len());
    actor.send(&packet_u32s(0x1F, &[hp2, mp2, 9, 2]));
    until(&mut actor, &mut watcher, "0x1F swap cursor and grid", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.opcode == 0x9C && m.action == ACTION_SWAP_IN_CONTAINER && m.guid == hp2)
    });
    let a_from = actor.item_messages.len();
    actor.send(&packet_u32s(0x18, &[mp2, 6, 2, 0]));
    until(&mut actor, &mut watcher, "0x18 put swapped mp2 back in grid", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.guid == mp2 && m.action == ACTION_PUT_IN_CONTAINER)
    });
    settle(&mut actor, &mut watcher, QUIET_EXCHANGES);
    if !item_msgs(&watcher, w_from).is_empty() {
        fails.push(format!("observer saw 0x1F grid swap: {:?}", item_msgs(&watcher, w_from)));
    }

    // 0x1D swap cursor ring with worn right ring: both owner and observer see 0x9D action 0x07.
    pick_to_cursor(&mut actor, &mut watcher, inv_ring);
    let (a_from, w_from) = (actor.item_messages.len(), watcher.item_messages.len());
    actor.send(&packet_u32s(0x1D, &[inv_ring, u32::from(RIGHT_RING)]));
    until(&mut actor, &mut watcher, "0x1D swap body ring", |a, w| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.opcode == 0x9D && m.action == ACTION_SWAP_BODY_ITEM && m.guid == inv_ring)
            && item_msgs(w, w_from)
                .iter()
                .any(|m| m.opcode == 0x9D && m.action == ACTION_SWAP_BODY_ITEM && m.guid == inv_ring)
    });
    let a_from = actor.item_messages.len();
    actor.send(&packet_u32s(0x18, &[worn_ring, 0, 3, 0]));
    until(&mut actor, &mut watcher, "0x18 put old worn ring into inventory", |a, _| {
        item_msgs(a, a_from)
            .iter()
            .any(|m| m.guid == worn_ring && m.action == ACTION_PUT_IN_CONTAINER)
    });

    leave(&mut watcher);
    leave(&mut actor);
    stop(server, "socketing_and_inventory live world");

    // 8. Verify persisted .d2s save carries Stealth runeword + stats, socketed cap, tome qty 6,
    // sapphire in cube, merged key stacks [7, 12], and 3 sorted belt potions at slots 0, 1, 2.
    let saved_bytes = fs::read(&actor_path).unwrap();
    let sections = CountedCharacterSections::parse(&saved_bytes, make_save_file_rules::vanilla_stat_width).unwrap();
    let mut at = sections.items_offset;
    let saved_items = read_item_list(&saved_bytes, &mut at, &tables).unwrap();

    // Check socket fillers nested under the parent or stored as separate socketed records.
    let mut parents: Vec<(&Item, Vec<&Item>)> = Vec::new();
    for item in &saved_items {
        if item.mode == MODE_SOCKETED {
            if let Some((_, fillers)) = parents.last_mut() {
                fillers.push(item);
            }
        } else {
            parents.push((item, item.socketed.iter().collect()));
        }
    }

    if let Some((qui, fillers)) = parents.iter().find(|(i, _)| i.code == *b"qui ") {
        if (qui.flags & F_RUNEWORD) == 0 {
            fails.push(format!("saved Stealth armor missing F_RUNEWORD: flags={:#x}", qui.flags));
        }
        let ext = qui.ext.as_ref().expect("Stealth ext");
        if ext.runeword.is_none() {
            fails.push("saved Stealth armor missing runeword header".into());
        }
        let filler_codes: Vec<[u8; 4]> = fillers.iter().map(|f| f.code).collect();
        if filler_codes != [*b"r07 ", *b"r05 "] {
            fails.push(format!("saved Stealth fillers: {filler_codes:?}"));
        }
        let rw_stats: BTreeMap<u32, i64> = ext
            .lists
            .iter()
            .flat_map(|list| list.iter())
            .map(|s| (s.id, s.value))
            .collect();
        // Stealth (Tal + Eth) grants +25 run/walk (96), hit recovery (99) and cast rate (105),
        // +6 Dex (2), Magic Damage Reduced by 3 (35). (Tal's 30% psn res and Eth's 15% mana regen
        // live on the two socketed rune fillers.)
        for &(stat_id, want) in &[(96u32, 25i64), (99, 25), (105, 25), (2, 6), (35, 3)] {
            if rw_stats.get(&stat_id).copied() != Some(want) {
                fails.push(format!("saved Stealth stat {stat_id} expected Some({want}), got {:?}", rw_stats));
            }
        }
    } else {
        fails.push("saved Stealth armor missing from .d2s".into());
    }

    if let Some((_, fillers)) = parents.iter().find(|(i, _)| i.code == *b"cap ") {
        let codes: Vec<[u8; 4]> = fillers.iter().map(|f| f.code).collect();
        if codes != [*b"gcr "] {
            fails.push(format!("saved cap fillers: {codes:?}"));
        }
    } else {
        fails.push("saved cap missing from .d2s".into());
    }

    if let Some((tbk, _)) = parents.iter().find(|(i, _)| i.code == *b"tbk ") {
        let qty = tbk.ext.as_ref().and_then(|e| e.quantity);
        if qty != Some(6) {
            fails.push(format!("saved tome quantity expected Some(6), got {qty:?}"));
        }
    } else {
        fails.push("saved tome missing from .d2s".into());
    }
    if parents.iter().any(|(i, _)| i.code == *b"tsc ") {
        fails.push("scroll of town portal still in .d2s after 0x29".into());
    }

    if let Some((gcb, _)) = parents.iter().find(|(i, _)| i.code == *b"gcb ") {
        if gcb.mode != MODE_STORED || gcb.page != 4 {
            fails.push(format!("saved sapphire not on cube page 4: mode={} page={}", gcb.mode, gcb.page));
        }
    } else {
        fails.push("saved sapphire missing from .d2s".into());
    }

    let mut key_qtys: Vec<u32> = parents
        .iter()
        .filter(|(i, _)| i.code == *b"key ")
        .filter_map(|(i, _)| i.ext.as_ref().and_then(|e| e.quantity))
        .collect();
    key_qtys.sort_unstable();
    if key_qtys != [7, 12] {
        fails.push(format!("saved key stack quantities expected [7, 12], got {key_qtys:?}"));
    }

    let mut belt_items: Vec<(u32, [u8; 4])> = parents
        .iter()
        .filter(|(i, _)| i.mode == MODE_BELT)
        .map(|(i, _)| (i.x, i.code))
        .collect();
    belt_items.sort_by_key(|&(slot, _)| slot);
    if belt_items != [(0, *b"hp1 "), (1, *b"hp1 "), (2, *b"mp1 ")] {
        fails.push(format!("saved belt slots expected [(0,hp1),(1,hp1),(2,mp1)], got {belt_items:?}"));
    }

    assert!(fails.is_empty(), "{fails:#?}");
}
