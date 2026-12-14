//! Two players each open a cube (0x20), unequip items (0x1C) and move them
//! into buffer 3 (0x18) while the other watches. The transmute button (0x18)
//! leaves unmatched ingredients alone. A match removes the inputs for the
//! owner only (0x9D action 5), plays sound 4 and adds the output (action 4).
//!
//! Recipes 13, 14 and 123 exercise taking outputs to the cursor (0x19),
//! equipping or storing them, then closing the cube.

use d2_items::item_codec::{Extended, NormalData, Quality};
use d2_items::items::{InvPage, ItemBase, ItemFlags};

use super::*;

const CUBER: CharacterFixture = CharacterFixture {
    name: "CubeCaster",
    ..PRIMARY_CHARACTER
};
const PARTNER: CharacterFixture = CharacterFixture {
    name: "CubeWatcher",
    ..SECONDARY_CHARACTER
};
/// Event sound for a successful transmutation.
const SOUND_TRANSMUTE: u16 = 4;
/// Container removal and insertion actions in 0x9C and 0x9D.
const ACTION_PUT_IN_CONTAINER: u8 = 4;
const ACTION_REMOVE_FROM_CONTAINER: u8 = 5;
const ACTION_EQUIP: u8 = 6;
const BUFFER_INVENTORY: u32 = 0;
const BUFFER_CUBE: u32 = 3;
const BUTTON_CLOSE_CUBE: u16 = 0x17;
const BUTTON_TRANSMUTE: u16 = 0x18;
const NECK: u8 = 2;
const TORSO: u8 = 3;
const RIGHT_RING: u8 = 6;
const LEFT_RING: u8 = 7;
const STEP_BUDGET: u32 = 250;
/// Exchanges a refused transmute gets to show (a recipe answers within one frame).
const QUIET_EXCHANGES: u32 = 8;

/// A saved item: stored on `page` (1 inventory, 4 cube) or worn on `body_loc`.
fn saved(code: &[u8; 4], page: u32, x: u32, y: u32, body_loc: Option<u8>, quality: Option<Quality>) -> Item {
    let compact = quality.is_none();
    let armor = code == b"qui ";
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | if compact { F_COMPACT } else { 0 },
        format: 101,
        mode: if body_loc.is_some() { MODE_EQUIP } else { MODE_STORED },
        ground: None,
        body_loc: body_loc.map_or(0, u32::from),
        x,
        y,
        page: if body_loc.is_some() { 0 } else { page },
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: quality.map(|quality| Extended {
            n_socketed: 0,
            seed: 0x0c0b_e000 ^ (x << 4) ^ y ^ u32::from_le_bytes(*code),
            ilvl: 3,
            quality,
            // Rings and amulets carry their inventory graphic variant.
            gfx: matches!(code, b"rin " | b"amu ").then_some(0),
            auto_affix: None,
            runeword: None,
            defense: armor.then_some(18),
            max_dur: armor.then_some(20),
            cur_dur: armor.then_some(20),
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn normal() -> Option<Quality> {
    Some(Quality::Normal(NormalData::default()))
}

fn magic() -> Option<Quality> {
    Some(Quality::Magic { prefix: 0, suffix: 0 })
}

/// One decoded 0x9C / 0x9D: action, item GUID, code, stored page, equipped body loc, flags.
#[derive(Clone, Debug)]
struct Message {
    opcode: u8,
    action: u8,
    guid: u32,
    code: Option<[u8; 4]>,
    in_cube: bool,
    in_inventory: bool,
    body_loc: Option<BodyLoc>,
    flags: u32,
}

fn messages(seat: &Seat, from: usize) -> Vec<Message> {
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
            let in_cube = matches!(decoded.location, Some(ItemLocation::Stored { page: Some(InvPage::Cube), .. }));
            let in_inventory = matches!(decoded.location, Some(ItemLocation::Stored { page: Some(InvPage::Inventory), .. }));
            let body_loc = match decoded.location {
                Some(ItemLocation::Stored { body_loc, .. }) if body_loc != BodyLoc::None => Some(body_loc),
                _ => None,
            };
            Some(Message {
                opcode: frame[0],
                action: frame[1],
                guid,
                code,
                in_cube,
                in_inventory,
                body_loc,
                flags: decoded.flags.map_or(0, |f| f.0),
            })
        })
        .collect()
}

fn owned_guid(seat: &Seat, code: &[u8; 4], skip: &[u32]) -> u32 {
    seat.owned
        .iter()
        .find(|(guid, (owned, _))| owned == code && !skip.contains(guid))
        .map(|(&guid, _)| guid)
        .unwrap_or_else(|| panic!("the carried {}: {}", String::from_utf8_lossy(code), seat.summary()))
}

/// Move the stored item to the cursor by GUID (0x19).
fn pick_to_cursor(guid: u32) -> Vec<u8> {
    let mut packet = vec![0x19];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

/// Equip the cursor item using a 32-bit body location (0x1A).
fn equip_item(guid: u32, loc: u8) -> Vec<u8> {
    let mut packet = vec![0x1A];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet.extend_from_slice(&u32::from(loc).to_le_bytes());
    packet
}

/// Unequip to the cursor using a 16-bit body location (0x1C).
fn unequip(loc: u8) -> Vec<u8> {
    vec![0x1C, loc, 0]
}

/// Store the cursor item at the given cell and buffer (0x18).
fn to_buffer(guid: u32, x: u32, y: u32, buffer: u32) -> Vec<u8> {
    let mut packet = vec![0x18];
    for word in [guid, x, y, buffer] {
        packet.extend_from_slice(&word.to_le_bytes());
    }
    packet
}

/// Send the button and both halves of the gold amount (0x4F).
fn click(button: u16) -> Vec<u8> {
    let mut packet = vec![0x4F];
    packet.extend_from_slice(&button.to_le_bytes());
    packet.extend_from_slice(&[0; 4]);
    packet
}

fn until(actor: &mut Seat, other: &mut Seat, what: &str, mut done: impl FnMut(&Seat, &Seat) -> bool) {
    for _ in 0..STEP_BUDGET {
        if done(actor, other) {
            return;
        }
        exchange(&mut [&mut *actor, &mut *other]);
    }
    let recent = messages(actor, actor.item_messages.len().saturating_sub(8));
    panic!("{what}: recent item messages {recent:02x?}, sounds {:?}: {}", actor.sounds, actor.summary());
}

/// The actor opens its cube (0x20 on the cube item at its own position); the cube answers with
/// no frame, so the next command's result shows it.
fn open_cube(actor: &mut Seat, other: &mut Seat, cube: u32) {
    let at = actor.position().expect("placed");
    actor.send(&use_item_at(cube, at));
    exchange(&mut [&mut *actor, &mut *other]);
    exchange(&mut [&mut *actor, &mut *other]);
}

/// Unequip `loc` and drop the item into the cube at `cell`; returns its GUID.
fn wear_into_cube(actor: &mut Seat, other: &mut Seat, loc: u8, code: &[u8; 4], cell: (u32, u32), skip: &[u32], fails: &mut Vec<String>) -> u32 {
    let guid = owned_guid(actor, code, skip);
    let from = actor.item_messages.len();
    actor.send(&unequip(loc));
    until(actor, other, "the unequip to the cursor", |actor, _| messages(actor, from).iter().any(|m| m.guid == guid));
    let from = actor.item_messages.len();
    actor.send(&to_buffer(guid, cell.0, cell.1, BUFFER_CUBE));
    until(actor, other, "the put into the cube", |actor, _| messages(actor, from).iter().any(|m| m.guid == guid && m.in_cube));
    let put = messages(actor, from);
    if !put.iter().any(|m| m.guid == guid && m.in_cube && m.action == ACTION_PUT_IN_CONTAINER) {
        fails.push(format!("{}: no put-in-container action into the cube: {put:02x?}", String::from_utf8_lossy(code)));
    }
    guid
}

/// One transmute that matches a recipe: every input leaves with action 5 (owner only), the
/// sound plays, one `output` code lands in the cube. Returns the output's GUID.
fn transmute(actor: &mut Seat, other: &mut Seat, inputs: &[u32], output: &[u8; 4], fails: &mut Vec<String>) -> Option<u32> {
    let guid = actor.guid.expect("the own 0x59");
    let (from, seen) = (actor.item_messages.len(), other.item_messages.len());
    let sounds = actor.sounds.iter().filter(|&&s| s == (guid, SOUND_TRANSMUTE)).count();
    actor.send(&click(BUTTON_TRANSMUTE));
    until(actor, other, "the transmute output", |actor, _| {
        messages(actor, from).iter().any(|m| m.in_cube && m.code == Some(*output) && !inputs.contains(&m.guid))
    });
    exchange(&mut [&mut *actor, &mut *other]);
    let new = messages(actor, from);
    let label = String::from_utf8_lossy(output).trim_end().to_string();
    let removed: Vec<u32> = new.iter().filter(|m| m.action == ACTION_REMOVE_FROM_CONTAINER).map(|m| m.guid).collect();
    let mut want = inputs.to_vec();
    want.sort_unstable();
    let mut got = removed.clone();
    got.sort_unstable();
    if got != want {
        fails.push(format!("{label}: the 0x9D removals {removed:?}, want the inputs {inputs:?}"));
    }
    let outputs: Vec<&Message> = new.iter().filter(|m| m.in_cube && !inputs.contains(&m.guid)).collect();
    if outputs.len() != 1 || outputs[0].action != ACTION_PUT_IN_CONTAINER || outputs[0].opcode != 0x9C {
        fails.push(format!("{label}: one 0x9C put into the cube, got {outputs:02x?}"));
    }
    if actor.sounds.iter().filter(|&&s| s == (guid, SOUND_TRANSMUTE)).count() != sounds + 1 {
        fails.push(format!("{label}: no transmute sound: {:?}", actor.sounds));
    }
    let watched = messages(other, seen);
    if watched.iter().any(|m| inputs.contains(&m.guid) || outputs.iter().any(|o| o.guid == m.guid)) {
        fails.push(format!("{label}: the watcher saw cube items: {watched:02x?}"));
    }
    outputs.first().map(|m| m.guid)
}

/// A transmute without a recipe: no item message, no sound.
fn refused(actor: &mut Seat, other: &mut Seat, what: &str, fails: &mut Vec<String>) {
    let guid = actor.guid.expect("the own 0x59");
    let from = actor.item_messages.len();
    let sounds = actor.sounds.iter().filter(|&&s| s == (guid, SOUND_TRANSMUTE)).count();
    actor.send(&click(BUTTON_TRANSMUTE));
    for _ in 0..QUIET_EXCHANGES {
        exchange(&mut [&mut *actor, &mut *other]);
    }
    let new = messages(actor, from);
    if !new.is_empty() || actor.sounds.iter().filter(|&&s| s == (guid, SOUND_TRANSMUTE)).count() != sounds {
        fails.push(format!("{what}: a refused transmute changed the cube: {new:02x?}"));
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_transmutes_cube_recipes_beside_an_observer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let caster_path = dir.path().join("CubeCaster.d2s");
    let watcher_path = dir.path().join("CubeWatcher.d2s");
    // The caster: two magic amulets in the cube, a magic amulet and two magic rings worn.
    let caster_items = [
        saved(b"box ", 1, 0, 0, None, normal()),
        saved(b"amu ", 4, 0, 0, None, magic()),
        saved(b"amu ", 4, 1, 0, None, magic()),
        saved(b"amu ", 0, 0, 0, Some(NECK), magic()),
        saved(b"rin ", 0, 0, 0, Some(RIGHT_RING), magic()),
        saved(b"rin ", 0, 0, 0, Some(LEFT_RING), magic()),
    ];
    // The watcher: Tal, Thul and a perfect topaz in the cube, a quilted armor worn.
    let watcher_items = [
        saved(b"box ", 1, 0, 0, None, normal()),
        saved(b"r07 ", 4, 0, 0, None, None),
        saved(b"r10 ", 4, 1, 0, None, None),
        saved(b"gpy ", 4, 2, 0, None, None),
        saved(b"qui ", 0, 0, 0, Some(TORSO), normal()),
    ];
    fs::write(&caster_path, live_save(CUBER, ALPHA_STATS, &caster_items, &tables)).unwrap();
    fs::write(&watcher_path, live_save(PARTNER, ALPHA_STATS, &watcher_items, &tables)).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&caster_path)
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
    let mut caster = Seat::new(CUBER.name, ready_saved_character(address, false, false, CUBER));
    send_join_act(&mut caster.wire);
    until_ready(&mut [&mut caster]);
    let mut watcher = Seat::new(PARTNER.name, ready_saved_character(address, false, false, PARTNER));
    send_join_act(&mut watcher.wire);
    until_ready(&mut [&mut caster, &mut watcher]);
    for _ in 0..4 {
        exchange(&mut [&mut caster, &mut watcher]);
    }
    let mut fails = Vec::new();
    let mut codes: Vec<[u8; 4]> = caster.owned.values().map(|&(code, _)| code).collect();
    codes.sort();
    assert_eq!(codes, [*b"amu ", *b"amu ", *b"amu ", *b"box ", *b"rin ", *b"rin "], "the caster's saved items: {}", caster.summary());

    // The caster: two amulets refuse, three make a ring, the ring and two worn rings an amulet.
    let cube = owned_guid(&caster, b"box ", &[]);
    let worn_amulet_and_rings: Vec<u32> = caster
        .owned
        .iter()
        .filter(|(_, (_, mode))| *mode == ItemMode::Equip)
        .map(|(&guid, _)| guid)
        .collect();
    let stored_amulets: Vec<u32> = caster
        .owned
        .iter()
        .filter(|(guid, (code, _))| code == b"amu " && !worn_amulet_and_rings.contains(guid))
        .map(|(&guid, _)| guid)
        .collect();
    assert_eq!(stored_amulets.len(), 2, "{}", caster.summary());
    open_cube(&mut caster, &mut watcher, cube);
    refused(&mut caster, &mut watcher, "two magic amulets", &mut fails);
    let neck = wear_into_cube(&mut caster, &mut watcher, NECK, b"amu ", (2, 0), &stored_amulets, &mut fails);
    let amulets = [stored_amulets[0], stored_amulets[1], neck];
    let ring = transmute(&mut caster, &mut watcher, &amulets, b"rin ", &mut fails);
    if let Some(ring) = ring {
        let right = wear_into_cube(&mut caster, &mut watcher, RIGHT_RING, b"rin ", (1, 1), &[ring], &mut fails);
        let left = wear_into_cube(&mut caster, &mut watcher, LEFT_RING, b"rin ", (2, 1), &[ring, right], &mut fails);
        if let Some(amulet) = transmute(&mut caster, &mut watcher, &[ring, right, left], b"amu ", &mut fails) {
            // Take the transmuted amulet back out of the cube with 0x19 and wear it on NECK (0x1A).
            let (from, seen) = (caster.item_messages.len(), watcher.item_messages.len());
            caster.send(&pick_to_cursor(amulet));
            until(&mut caster, &mut watcher, "0x19 take amulet from cube", |actor, _| {
                messages(actor, from).iter().any(|m| m.guid == amulet && m.action == ACTION_REMOVE_FROM_CONTAINER)
            });
            if messages(&watcher, seen).iter().any(|m| m.guid == amulet) {
                fails.push("0x19 amulet pick from cube leaked to watcher".into());
            }
            let from = caster.item_messages.len();
            caster.send(&equip_item(amulet, NECK));
            until(&mut caster, &mut watcher, "0x1A equip transmuted amulet on neck", |actor, _| {
                messages(actor, from).iter().any(|m| m.guid == amulet && m.action == ACTION_EQUIP && m.body_loc == Some(BodyLoc::Neck))
            });
        }
    }
    caster.send(&click(BUTTON_CLOSE_CUBE));
    exchange(&mut [&mut caster, &mut watcher]);

    // The watcher: the worn quilted armor joins the runes and the topaz; the socket recipe
    // returns it socketed, then 0x19 picks it out of the cube into inventory (0x18 buffer 0).
    let cube = owned_guid(&watcher, b"box ", &[]);
    let stored: Vec<u32> = [b"r07 ", b"r10 ", b"gpy "].iter().map(|code| owned_guid(&watcher, code, &[])).collect();
    open_cube(&mut watcher, &mut caster, cube);
    let armor = wear_into_cube(&mut watcher, &mut caster, TORSO, b"qui ", (0, 1), &[], &mut fails);
    let inputs = [stored[0], stored[1], stored[2], armor];
    let from = watcher.item_messages.len();
    if let Some(socketed) = transmute(&mut watcher, &mut caster, &inputs, b"qui ", &mut fails) {
        let flags = messages(&watcher, from).iter().find(|m| m.guid == socketed).map_or(0, |m| m.flags);
        if flags & ItemFlags::SOCKETED == 0 {
            fails.push(format!("socket recipe: the output's flags {flags:#x} lack SOCKETED"));
        }
        let (from, seen) = (watcher.item_messages.len(), caster.item_messages.len());
        watcher.send(&pick_to_cursor(socketed));
        until(&mut watcher, &mut caster, "0x19 take socketed armor from cube", |actor, _| {
            messages(actor, from).iter().any(|m| m.guid == socketed && m.action == ACTION_REMOVE_FROM_CONTAINER)
        });
        let from = watcher.item_messages.len();
        watcher.send(&to_buffer(socketed, 2, 0, BUFFER_INVENTORY));
        until(&mut watcher, &mut caster, "0x18 put socketed armor into inventory", |actor, _| {
            messages(actor, from).iter().any(|m| m.guid == socketed && m.action == ACTION_PUT_IN_CONTAINER && m.in_inventory)
        });
        let inv_flags = messages(&watcher, from)
            .iter()
            .find(|m| m.guid == socketed && m.in_inventory)
            .map_or(0, |m| m.flags);
        if inv_flags & ItemFlags::SOCKETED == 0 {
            fails.push(format!("socketed armor in inventory lost SOCKETED flag: {inv_flags:#x}"));
        }
        if messages(&caster, seen).iter().any(|m| m.guid == socketed) {
            fails.push("0x19/0x18 socketed armor move from cube to inventory leaked to caster".into());
        }
    }
    watcher.send(&click(BUTTON_CLOSE_CUBE));
    exchange(&mut [&mut caster, &mut watcher]);

    leave(&mut watcher);
    leave(&mut caster);
    stop(server, "cube live world");
    assert!(fails.is_empty(), "{fails:#?}");
}
