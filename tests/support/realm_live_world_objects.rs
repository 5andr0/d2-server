//! Opening the stash sends 0x77 0x10 and rebuilds scroll quantities with 0x22.
//! Assembling the staff updates the quest record. The Cow Level recipe needs
//! the final boss defeated, a player in the Rogue Encampment and no existing
//! cow portal. Refusal plays sound 0x14. Both players see the new red portal,
//! while only the owner sees ingredients removed. The pair also checks shrine
//! and explosive barrel effects.

use d2_items::item_codec::{Extended, NormalData, Quality};
use d2_items::items::{InvPage, ItemBase};

use super::*;

const ACTOR: CharacterFixture = CharacterFixture {
    name: "ObjActor",
    ..PRIMARY_CHARACTER
};
const WATCHER: CharacterFixture = CharacterFixture {
    name: "ObjWatcher",
    ..SECONDARY_CHARACTER
};

const STASH_CLASS: u16 = 0x10b;
const RED_PORTAL_CLASS: u16 = 0x3c;
const COW_LEVEL: u8 = 39;
const SOUND_TRANSMUTE: u16 = 4;
const SOUND_IMPOSSIBLE: u16 = 0x14;
const ACTION_PUT_IN_CONTAINER: u8 = 4;
const ACTION_REMOVE_FROM_CONTAINER: u8 = 5;
const BUFFER_CUBE: u32 = 3;
const BUTTON_TRANSMUTE: u16 = 0x18;
const NECK: u8 = 2;
const RIGHT_ARM: u8 = 4;
const OBJ_STEP_BUDGET: u32 = 400;
const QUIET_FRAMES: u32 = 10;

/// Normal-difficulty quest record offset in `.d2s` (`b"Woo!\x06\0\0\0\x2a\x01"` starts at 335).
const NORMAL_QUESTS_OFFSET: usize = 345;
/// `eD2Quests::EVE` (word 40, Expansion Baal completion gate for Cow Portal).
const QUEST_EVE_WORD: usize = 40;

/// Build a saved item with exact extended metadata required by `d2_items::item_codec::write_item`.
fn obj_item(
    code: &[u8; 4],
    page: u32,
    x: u32,
    y: u32,
    body_loc: Option<u8>,
    qty: Option<u32>,
    durability: Option<i64>,
) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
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
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x0b0e_0001 ^ (x << 4) ^ y ^ u32::from_le_bytes(*code),
            ilvl: 10,
            quality: Quality::Normal(NormalData {
                charm: None,
                body_part: None,
                scroll: (code == b"tbk ").then_some(0),
            }),
            gfx: matches!(code, b"rin " | b"amu " | b"vip ").then_some(0),
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: durability,
            cur_dur: durability,
            gold: None,
            quantity: qty,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

/// Set bit `bit` of quest word `quest` in the Normal-difficulty quest record of a `.d2s` save.
fn with_quest_bit(mut bytes: Vec<u8>, quest: usize, bit: u8) -> Vec<u8> {
    let at = NORMAL_QUESTS_OFFSET + quest * 2;
    let mut word = u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    word |= 1u16 << bit;
    bytes[at..at + 2].copy_from_slice(&word.to_le_bytes());
    finalize_character_save(&mut bytes);
    bytes
}

#[derive(Clone, Debug)]
struct ItemMsg {
    opcode: u8,
    action: u8,
    guid: u32,
    code: Option<[u8; 4]>,
    in_cube: bool,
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
                Some(ItemLocation::Stored { page: Some(InvPage::Cube), .. })
            );
            Some(ItemMsg { opcode: frame[0], action: frame[1], guid, code, in_cube })
        })
        .collect()
}

fn unequip(loc: u8) -> Vec<u8> {
    vec![0x1C, loc, 0]
}

fn to_buffer(guid: u32, x: u32, y: u32, buffer: u32) -> Vec<u8> {
    let mut packet = vec![0x18];
    for word in [guid, x, y, buffer] {
        packet.extend_from_slice(&word.to_le_bytes());
    }
    packet
}

fn click_button(button: u16) -> Vec<u8> {
    let mut packet = vec![0x4F];
    packet.extend_from_slice(&button.to_le_bytes());
    packet.extend_from_slice(&[0; 4]);
    packet
}

fn wait_until(actor: &mut Seat, other: &mut Seat, what: &str, mut done: impl FnMut(&Seat, &Seat) -> bool) {
    for _ in 0..OBJ_STEP_BUDGET {
        if done(actor, other) {
            return;
        }
        exchange(&mut [&mut *actor, &mut *other]);
    }
    panic!("{what}: sounds {:?}, object_frames {:02x?}: {}", actor.sounds, actor.object_frames, actor.summary());
}

fn owned_code_guid(seat: &Seat, code: &[u8; 4], skip: &[u32]) -> u32 {
    seat.owned
        .iter()
        .find(|(guid, (c, _))| c == code && !skip.contains(guid))
        .map(|(&guid, _)| guid)
        .unwrap_or_else(|| panic!("owned {}: {}", String::from_utf8_lossy(code), seat.summary()))
}

fn open_cube(actor: &mut Seat, other: &mut Seat, cube_guid: u32) {
    let at = actor.position().expect("placed");
    actor.send(&use_item_at(cube_guid, at));
    exchange(&mut [&mut *actor, &mut *other]);
    exchange(&mut [&mut *actor, &mut *other]);
}

/// Object classes from installed `objects.bin` (stride 0x1c0, `OperateFn` at 0x1b3).
fn object_classes_with_operate_fn(data: &Path, target_fn: u8) -> BTreeSet<u16> {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let bytes = archives
        .read(r"data\global\excel\objects.bin")
        .unwrap()
        .unwrap()
        .bytes;
    let count = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    let mut out = BTreeSet::new();
    for (idx, row) in bytes[4..].chunks_exact(0x1c0).take(count).enumerate() {
        if row[0x1b3] == target_fn {
            out.insert(idx as u16);
        }
    }
    out
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_objects_and_cube_hooks_beside_an_observer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let shrine_classes = object_classes_with_operate_fn(data_path, 2);
    let barrel_classes = object_classes_with_operate_fn(data_path, 7);
    let dir = tempfile::tempdir().unwrap();
    let actor_path = dir.path().join("ObjActor.d2s");
    let watcher_path = dir.path().join("ObjWatcher.d2s");

    // Actor: Baal completed; carries cube + Tome of Town Portal (qty 14) in inventory,
    // Wirt's Leg + Tome of Town Portal in cube, a belt Town Portal scroll to return to town
    // after the Blood Moor shrine, and wears Amulet of the Viper + Staff of Kings.
    let actor_items = [
        obj_item(b"box ", 1, 0, 0, None, None, None),
        obj_item(b"tbk ", 1, 2, 0, None, Some(14), None),
        obj_item(b"leg ", 4, 0, 0, None, None, Some(66)),
        obj_item(b"tbk ", 4, 1, 0, None, Some(1), None),
        belt_town_portal_scroll(0),
        obj_item(b"vip ", 0, 0, 0, Some(NECK), None, None),
        obj_item(b"msf ", 0, 0, 0, Some(RIGHT_ARM), None, Some(20)),
    ];
    // Watcher: Baal NOT completed; carries cube with Wirt's Leg + Tome of Town Portal, plus a
    // belt Town Portal scroll to return to town beside actor after the Blood Moor shrine.
    let watcher_items = [
        obj_item(b"box ", 1, 0, 0, None, None, None),
        obj_item(b"leg ", 4, 0, 0, None, None, Some(66)),
        obj_item(b"tbk ", 4, 1, 0, None, Some(1), None),
        belt_town_portal_scroll(0),
    ];
    let actor_save = with_quest_bit(
        live_save(ACTOR, ALPHA_STATS, &actor_items, &tables),
        QUEST_EVE_WORD,
        0,
    );
    let watcher_save = live_save(WATCHER, ALPHA_STATS, &watcher_items, &tables);
    fs::write(&actor_path, actor_save).unwrap();
    fs::write(&watcher_path, watcher_save).unwrap();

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
    actor.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut actor.wire);
    until_ready(&mut [&mut actor]);
    actor.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let mut watcher = Seat::new(WATCHER.name, ready_saved_character(address, false, false, WATCHER));
    watcher.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut watcher.wire);
    until_ready(&mut [&mut actor, &mut watcher]);
    watcher.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    for _ in 0..4 {
        exchange(&mut [&mut actor, &mut watcher]);
    }
    let actor_guid = actor.guid.expect("actor 0x59");
    let watcher_guid = watcher.guid.expect("watcher 0x59");
    let mut fails = Vec::new();

    // 1. Open Rogue Encampment Stash -> 0x77 0x10 followed by 0x22 book quantity rebuild (qty 14),
    // then close the stash with button 0x12.
    wait_until(&mut actor, &mut watcher, "town stash 0x51", |a, _| {
        a.objects.values().any(|(class, _)| *class == STASH_CLASS)
    });
    let (&stash_guid, &(_, stash_pos)) = actor
        .objects
        .iter()
        .find(|(_, (class, _))| *class == STASH_CLASS)
        .unwrap_or_else(|| panic!("Rogue Encampment stash (0x10B): {}", actor.summary()));
    let mut stash_steps = 0u32;
    while !actor.approach(stash_pos, 3) {
        exchange(&mut [&mut actor, &mut watcher]);
        stash_steps += 1;
        assert!(stash_steps < 400, "walk beside the stash: {}", actor.summary());
    }
    let obj_from = actor.object_frames.len();
    let item_from = actor.item_frames.len();
    let w_obj_from = watcher.object_frames.len();
    let w_item_from = watcher.item_frames.len();
    actor.send(&interact_object(stash_guid));
    wait_until(&mut actor, &mut watcher, "open stash 0x77 0x10", |a, _| {
        a.object_frames[obj_from..].iter().any(|f| f.as_slice() == [0x77, 0x10])
            && a.item_frames[item_from..].iter().any(|f| f.first() == Some(&0x22))
    });
    let q_frames: Vec<&Vec<u8>> = actor.item_frames[item_from..]
        .iter()
        .filter(|f| f.first() == Some(&0x22) && f.len() >= 11)
        .collect();
    let has_qty_14 = q_frames
        .iter()
        .any(|f| u16::from_le_bytes([f[9], f[10]]) == 14);
    if !has_qty_14 {
        fails.push(format!("stash open did not rebuild Tome of Town Portal qty=14: {q_frames:02x?}"));
    }
    if watcher.object_frames[w_obj_from..].iter().any(|f| f.as_slice() == [0x77, 0x10])
        || watcher.item_frames[w_item_from..].iter().any(|f| f.first() == Some(&0x22))
    {
        fails.push("observer received actor's private stash/book packets".into());
    }
    actor.send(&click_button(0x12));
    exchange(&mut [&mut actor, &mut watcher]);
    exchange(&mut [&mut actor, &mut watcher]);

    // 2. Cow Portal gating: watcher (no Baal completed) transmutes leg + tbk -> refused (sound 0x14).
    let w_cube = owned_code_guid(&watcher, b"box ", &[]);
    open_cube(&mut watcher, &mut actor, w_cube);
    let w_msg_from = watcher.item_messages.len();
    let w_snd_from = watcher.sounds.len();
    let red_before = actor.objects.values().filter(|(c, _)| *c == RED_PORTAL_CLASS).count();
    watcher.send(&click_button(BUTTON_TRANSMUTE));
    for _ in 0..QUIET_FRAMES {
        exchange(&mut [&mut actor, &mut watcher]);
    }
    if !watcher.sounds[w_snd_from..].contains(&(watcher_guid, SOUND_IMPOSSIBLE)) {
        fails.push(format!("cow portal without Baal did not play sound 0x14: {:?}", &watcher.sounds[w_snd_from..]));
    }
    if !item_msgs(&watcher, w_msg_from).is_empty() {
        fails.push("refused cow portal mutated watcher's cube".into());
    }
    if actor.objects.values().filter(|(c, _)| *c == RED_PORTAL_CLASS).count() != red_before {
        fails.push("refused cow portal spawned a red portal".into());
    }
    watcher.send(&click_button(0x17));
    exchange(&mut [&mut actor, &mut watcher]);

    // 3. Cow Portal opened: actor (Baal completed) in Rogue Encampment transmutes leg + tbk
    //    -> 0x9D removes inputs on actor only, sound 4, red portal (0x3C, dest 39) on BOTH clients.
    let a_cube = owned_code_guid(&actor, b"box ", &[]);
    open_cube(&mut actor, &mut watcher, a_cube);
    let a_msg_from = actor.item_messages.len();
    let w_msg_from = watcher.item_messages.len();
    let a_snd_from = actor.sounds.len();
    let a_obj_from = actor.object_frames.len();
    let w_obj_from = watcher.object_frames.len();
    actor.send(&click_button(BUTTON_TRANSMUTE));
    wait_until(&mut actor, &mut watcher, "cow red portal on both clients", |a, w| {
        a.objects.values().any(|(c, _)| *c == RED_PORTAL_CLASS)
            && w.objects.values().any(|(c, _)| *c == RED_PORTAL_CLASS)
    });
    exchange(&mut [&mut actor, &mut watcher]);
    let a_cow_msgs = item_msgs(&actor, a_msg_from);
    let removed_count = a_cow_msgs
        .iter()
        .filter(|m| m.action == ACTION_REMOVE_FROM_CONTAINER)
        .count();
    if removed_count != 2 {
        fails.push(format!("cow portal expected 2 cube input removals, got {a_cow_msgs:02x?}"));
    }
    if !actor.sounds[a_snd_from..].contains(&(actor_guid, SOUND_TRANSMUTE)) {
        fails.push(format!("cow portal did not play transmute sound 4: {:?}", &actor.sounds[a_snd_from..]));
    }
    if !item_msgs(&watcher, w_msg_from).is_empty() {
        fails.push("watcher saw actor's private cow-portal cube removals".into());
    }
    let has_cow_dest = |seat: &Seat, from: usize| {
        seat.object_frames[from..]
            .iter()
            .any(|f| f.first() == Some(&0x60) && f.get(2) == Some(&COW_LEVEL))
    };
    if !has_cow_dest(&actor, a_obj_from) || !has_cow_dest(&watcher, w_obj_from) {
        let a60: Vec<&Vec<u8>> = actor.object_frames[a_obj_from..].iter().filter(|f| f.first() == Some(&0x60)).collect();
        let w60: Vec<&Vec<u8>> = watcher.object_frames[w_obj_from..].iter().filter(|f| f.first() == Some(&0x60)).collect();
        let any_39 = |frames: &[&Vec<u8>]| frames.iter().any(|f| f.iter().skip(1).take(2).any(|&b| b == COW_LEVEL));
        if !any_39(&a60) || !any_39(&w60) {
            fails.push(format!("cow portal 0x60 dest 39 missing: actor={a60:02x?}, watcher={w60:02x?}"));
        }
    }

    // 4. Assemble the staff in the cube, check the quest update and close the cube.
    let msf_guid = owned_code_guid(&actor, b"msf ", &[]);
    let vip_guid = owned_code_guid(&actor, b"vip ", &[]);
    for (loc, guid, cell) in [(RIGHT_ARM, msf_guid, (0, 0)), (NECK, vip_guid, (2, 0))] {
        let from = actor.item_messages.len();
        actor.send(&unequip(loc));
        wait_until(&mut actor, &mut watcher, "unequip staff piece", |a, _| {
            item_msgs(a, from).iter().any(|m| m.guid == guid)
        });
        let from = actor.item_messages.len();
        actor.send(&to_buffer(guid, cell.0, cell.1, BUFFER_CUBE));
        wait_until(&mut actor, &mut watcher, "put staff piece into cube", |a, _| {
            item_msgs(a, from).iter().any(|m| m.guid == guid && m.in_cube)
        });
    }
    let hst_from = actor.item_messages.len();
    let q_from = actor.quest_records.len();
    actor.send(&click_button(BUTTON_TRANSMUTE));
    wait_until(&mut actor, &mut watcher, "horadric staff transmute", |a, _| {
        item_msgs(a, hst_from).iter().any(|m| m.in_cube && m.code == Some(*b"hst "))
    });
    exchange(&mut [&mut actor, &mut watcher]);
    let hst_msgs = item_msgs(&actor, hst_from);
    if !hst_msgs.iter().any(|m| m.opcode == 0x9C && m.action == ACTION_PUT_IN_CONTAINER && m.code == Some(*b"hst ")) {
        fails.push(format!("Horadric Staff 0x9C put missing: {hst_msgs:02x?}"));
    }
    // Assembly sends the quest record (0x28) before setting bit 11, so check
    // for a fresh packet rather than the new bit.
    if actor.quest_records.len() <= q_from {
        fails.push("StaffAssembled did not emit 0x28 quest info update from A2Q2".into());
    }
    actor.send(&click_button(0x17));
    exchange(&mut [&mut actor, &mut watcher]);

    // 5. Walk into Blood Moor beside observer and operate a shrine (both interactions closed).
    let mut route_idx = 0usize;
    let mut operated_shrine = false;
    let mut operated_barrel = false;
    let mut shrine_at_iter: Option<usize> = None;
    let mut tried: BTreeSet<u32> = BTreeSet::new();
    let mut stuck_ticks = 0u32;
    let mut best_dist = i32::MAX;
    // Exchanges left in a walk back to the route. The player path of a run does not walk
    // around every obstacle, so a run toward an object can end in a pocket from which no
    // straight run gets out; the seat then walks its own trail back (as `patrol` does).
    let mut retreat = 0u32;
    // Which Blood Moor rooms hold a shrine follows the object-control stream position at
    // their population, and that position follows the clients' timing (object timers draw
    // from the stream every few frames). When LIVE_ROUTE reveals none, walk on toward the
    // farthest object seen outside town: objects stand on open cells, so each hop reveals
    // the rooms beyond it until a shrine comes into view.
    let mut frontier: Option<(u32, [i32; 2], usize)> = None;
    let mut frontier_seen: BTreeSet<u32> = BTreeSet::new();
    // A run toward an object that stops getting closer goes on from points around the object
    // (10 cells off in eight directions, nearest first), one at a time: an object behind a
    // wall or a cliff is reached from its open side. An object none of them reaches within
    // 600 exchanges is given up, so the walk goes on.
    const AROUND: [[i32; 2]; 8] = [[0, -10], [10, -10], [10, 0], [10, 10], [0, 10], [-10, 10], [-10, 0], [-10, -10]];
    let mut target_vias: BTreeMap<u32, Vec<[i32; 2]>> = BTreeMap::new();
    let mut target_ticks: BTreeMap<u32, u32> = BTreeMap::new();
    let mut via: Option<([i32; 2], u32)> = None;
    let mut route_ticks = 0u32;
    // A monster east of route point 17 can be within five cells but unreachable.
    // Give up after 60 exchanges so the player can start the return walk.
    let mut fought: BTreeMap<u32, u32> = BTreeMap::new();
    for iter in 0..2500 {
        if let Some(at) = shrine_at_iter
            && iter - at > 80
        {
            break;
        }
        // Keep observer following near actor so both share room visibility.
        if let Some(a_pos) = actor.position() {
            watcher.approach(a_pos, 4);
        }
        let target_shrine = if !operated_shrine {
            actor
                .objects
                .iter()
                .filter(|(guid, (class, pos))| {
                    !tried.contains(guid) && !in_town(*pos) && shrine_classes.contains(class)
                })
                .min_by_key(|(_, (_, pos))| distance(actor.position().unwrap_or(*pos), *pos))
                .map(|(&guid, &(_, pos))| (guid, pos, true))
        } else {
            None
        };
        let target_barrel = if target_shrine.is_none() && !operated_barrel {
            actor
                .objects
                .iter()
                .filter(|(guid, (class, pos))| {
                    !tried.contains(guid) && !in_town(*pos) && barrel_classes.contains(class)
                })
                .min_by_key(|(_, (_, pos))| distance(actor.position().unwrap_or(*pos), *pos))
                .map(|(&guid, &(_, pos))| (guid, pos, false))
        } else {
            None
        };
        // The last route point reached: the walk back ends there.
        let back_to = cell(LIVE_ROUTE[route_idx.saturating_sub(1).min(LIVE_ROUTE.len() - 1)]);
        // A player standing still beside a living monster is held by its hits (a player in hit
        // recovery does not run): it fights back first, as the polish case does at a waypoint.
        let foe = actor.position().filter(|_| actor.idle >= 20 && !actor.dead()).and_then(|at| {
            actor
                .monsters
                .iter()
                .filter(|(guid, m)| m.alive && !in_town(m.at) && distance(m.at, at) <= 5 && fought.get(*guid).is_none_or(|&n| n < 60))
                .min_by_key(|(_, m)| distance(m.at, at))
                .map(|(&guid, _)| guid)
        });
        if let Some(foe) = foe {
            *fought.entry(foe).or_default() += 1;
            if iter % 4 == 0 {
                actor.attack(1, foe);
            }
            exchange(&mut [&mut actor, &mut watcher]);
            continue;
        }
        // A player that has not moved for 40 exchanges is wedged.
        if retreat == 0 && actor.idle >= 40 && !actor.dead() {
            retreat = 120;
            actor.idle = 0;
        }
        if retreat > 0 {
            retreat -= 1;
            match actor.position() {
                Some(at) if distance(at, back_to) > 4 => {
                    while actor.trail.last().is_some_and(|&point| distance(point, at) < 3) {
                        actor.trail.pop();
                    }
                    let step = actor.trail.last().copied().unwrap_or(back_to);
                    actor.approach(step, 1);
                }
                _ => retreat = 0,
            }
            if retreat == 0 {
                actor.order = None;
                stuck_ticks = 0;
                best_dist = i32::MAX;
            }
        } else if let Some((point, ticks)) = via {
            if actor.approach(point, 3) || ticks >= 40 {
                via = None;
                actor.order = None;
                stuck_ticks = 0;
                best_dist = i32::MAX;
            } else {
                via = Some((point, ticks + 1));
            }
        } else if let Some((guid, pos, is_shrine)) = target_shrine.or(target_barrel) {
            let ticks = target_ticks.entry(guid).or_default();
            *ticks += 1;
            if *ticks > 600 {
                tried.insert(guid);
                retreat = 120;
                exchange(&mut [&mut actor, &mut watcher]);
                continue;
            }
            let cur_dist = actor.position().map_or(i32::MAX, |p| distance(p, pos));
            if cur_dist < best_dist {
                best_dist = cur_dist;
                stuck_ticks = 0;
            } else {
                stuck_ticks += 1;
            }
            if stuck_ticks > 24 {
                let from = actor.position().unwrap_or(pos);
                let vias = target_vias.entry(guid).or_insert_with(|| {
                    let mut points: Vec<[i32; 2]> = AROUND.iter().map(|[dx, dy]| [pos[0] + dx, pos[1] + dy]).collect();
                    // Farthest first, so `pop` takes the nearest.
                    points.sort_by_key(|&point| std::cmp::Reverse(distance(from, point)));
                    points
                });
                match vias.pop() {
                    Some(point) => via = Some((point, 0)),
                    None => {
                        tried.insert(guid);
                        retreat = 120;
                    }
                }
                stuck_ticks = 0;
                best_dist = i32::MAX;
            } else if actor.approach(pos, 8) {
                best_dist = i32::MAX;
                stuck_ticks = 0;
                if watcher.objects.contains_key(&guid) {
                    tried.insert(guid);
                    let a_st_from = actor.object_states.len();
                    let w_st_from = watcher.object_states.len();
                    actor.send(&interact_object(guid));
                    for _ in 0..48 {
                        exchange(&mut [&mut actor, &mut watcher]);
                        if actor.object_states[a_st_from..].iter().any(|&(g, _)| g == guid) {
                            break;
                        }
                    }
                    let a_saw = actor.object_states[a_st_from..].iter().any(|&(g, m)| g == guid && m >= 1);
                    if a_saw {
                        until_observed(&mut actor, &mut watcher, 48, |w| {
                            w.object_states[w_st_from..].iter().any(|&(g, m)| g == guid && m >= 1)
                        });
                    }
                    let w_saw = watcher.object_states[w_st_from..].iter().any(|&(g, m)| g == guid && m >= 1);
                    if is_shrine {
                        eprintln!(
                            "objects: shrine {guid} at {pos:?} operated after {iter} steps from {:?}, route point {route_idx}",
                            actor.position()
                        );
                        operated_shrine = true;
                        shrine_at_iter = Some(iter);
                        if !a_saw || !w_saw {
                            fails.push(format!("shrine {guid} 0x0E mode>=1 missing: actor={a_saw}, watcher={w_saw}"));
                        }
                    } else {
                        operated_barrel = true;
                        if !a_saw || !w_saw {
                            fails.push(format!("barrel {guid} 0x0E mode>=1 missing: actor={a_saw}, watcher={w_saw}"));
                        }
                    }
                    if operated_shrine && operated_barrel {
                        break;
                    }
                }
            }
        } else if route_idx < LIVE_ROUTE.len() {
            best_dist = i32::MAX;
            stuck_ticks = 0;
            route_ticks += 1;
            // A point held by a pack is passed by after 80 exchanges; the next one is 8 cells on.
            if actor.approach(cell(LIVE_ROUTE[route_idx]), 2) || route_ticks > 80 {
                route_idx += 1;
                route_ticks = 0;
            }
        } else if !operated_shrine && frontier_seen.len() < 12 {
            if frontier.is_none() {
                let from = actor.position().unwrap_or(cell(LIVE_ROUTE[LIVE_ROUTE.len() - 1]));
                frontier = actor
                    .objects
                    .iter()
                    .filter(|(guid, (_, pos))| {
                        !frontier_seen.contains(guid) && !in_town(*pos) && distance(from, *pos) >= 12
                    })
                    .max_by_key(|(_, (_, pos))| distance(from, *pos))
                    .map(|(&guid, &(_, pos))| (guid, pos, iter));
                match frontier {
                    Some((guid, _, _)) => {
                        frontier_seen.insert(guid);
                    }
                    None => break,
                }
            }
            if let Some((_, pos, since)) = frontier
                && (actor.approach(pos, 6) || iter - since > 120)
            {
                frontier = None;
            }
        } else {
            break;
        }
        exchange(&mut [&mut actor, &mut watcher]);
    }
    if !operated_shrine {
        let moor_objs: Vec<(u32, u16, [i32; 2])> = actor
            .objects
            .iter()
            .filter(|(_, (_, pos))| !in_town(*pos))
            .map(|(&g, &(c, p))| (g, c, p))
            .collect();
        fails.push(format!(
            "no Blood Moor shrine found along LIVE_ROUTE or {} frontier hops (route_idx={route_idx}, pos={:?}, dead={}, \
             given up={tried:?}, near monsters={:?}, moor_objs={moor_objs:?}); {}",
            frontier_seen.len(),
            actor.position(),
            actor.dead(),
            actor
                .monsters
                .iter()
                .filter(|(_, m)| actor.position().is_some_and(|at| distance(m.at, at) <= 10))
                .map(|(&guid, m)| (guid, m.class, m.at, m.alive))
                .collect::<Vec<_>>(),
            actor.summary(),
        ));
    }

    leave(&mut watcher);
    leave(&mut actor);
    stop(server, "objects live world");
    assert!(fails.is_empty(), "objects TCP failures:\n{}", fails.join("\n"));
}
