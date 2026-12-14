//! An NPC interaction starts within six subtiles and blocks unequipping until
//! 0x2F advances the dialogue. Akara restores only missing vitals and plays
//! sound 10 for nearby players. Cancelling the dialogue frees the interaction.
//!
//! Using a portal scroll, tome or healing potion on an item affects the player.
//! The host queues a 34-byte buffer for 0x3E, but byte 1 counts only the body
//! plus two. Padding therefore reads as one-byte 0x00 frames.
//!
//! A pickup request for a corpse 9..=0x32 subtiles away starts a walk visible
//! to the observer as 0x10. On arrival, 0x8E unassigns the body.

use d2_items::item_codec::{Extended, NormalData, Quality};

use super::*;

/// A fragile caster below its maxima: the healer has something to restore and the Blood Moor
/// can kill it.
const CASTER: CharacterFixture = CharacterFixture {
    name: "NpcCaster",
    ..PRIMARY_CHARACTER
};
const WATCHER: CharacterFixture = CharacterFixture {
    name: "NpcWatcher",
    ..SECONDARY_CHARACTER
};
const LIFE: u32 = 6;
const MANA: u32 = 8;
const STAMINA: u32 = 10;
const MAX_LIFE: u32 = 40 << 8;
const MAX_MANA: u32 = 90 << 8;
const MAX_STAMINA: u32 = 90 << 8;
const CASTER_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (LIFE, 5 << 8),
    (7, MAX_LIFE),
    (MANA, 10 << 8),
    (9, MAX_MANA),
    (STAMINA, 10 << 8),
    (11, MAX_STAMINA),
    (12, 1),
];
/// Akara's monster class (0x94).
const AKARA: u16 = 0x94;
/// Event sound attached to the healer.
const SOUND_AIRESET: u16 = 10;
/// Right arm slot.
pub(super) const RIGHT_ARM: u8 = 4;
const TOME_CHARGES: u32 = 5;
const STEP_BUDGET: u32 = 250;
const DEATH_BUDGET: u32 = 6000;

/// A carried item: page 1 at `(x, y)`, or worn at `body_loc`.
pub(super) fn carried(code: &[u8; 4], x: u32, y: u32, body_loc: Option<u8>, quantity: Option<u32>) -> Item {
    let weapon = code == b"hax ";
    let compact = quantity.is_none() && !weapon;
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | if compact { F_COMPACT } else { 0 },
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
        ext: (!compact).then(|| Extended {
            n_socketed: 0,
            seed: 0x2468_ace0 ^ x,
            ilvl: 3,
            // The 5-bit book spell of a tome: 0 Town Portal.
            quality: Quality::Normal(NormalData { scroll: quantity.map(|_| 0), ..NormalData::default() }),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: weapon.then_some(24),
            cur_dur: weapon.then_some(24),
            gold: None,
            quantity,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

/// For two size-2 players more than eight subtiles apart on one axis, subtract
/// the half sizes and add the shorter gap to twice the longer.
fn units_distance(a: [i32; 2], b: [i32; 2]) -> i32 {
    let (dx, dy) = (((a[0] - b[0]).abs() - 2).max(0), ((a[1] - b[1]).abs() - 2).max(0));
    dx.min(dy) + 2 * dx.max(dy)
}

fn owned_guid(seat: &Seat, code: &[u8; 4]) -> u32 {
    seat.owned
        .iter()
        .find(|(_, (owned, _))| owned == code)
        .map(|(&guid, _)| guid)
        .unwrap_or_else(|| panic!("the carried {}: {}", String::from_utf8_lossy(code), seat.summary()))
}

/// `[opcode][u32 unit type][u32 guid]` (0x13, 0x2F, 0x30).
fn unit_command(opcode: u8, unit_type: u32, guid: u32) -> Vec<u8> {
    let mut packet = vec![opcode];
    packet.extend_from_slice(&unit_type.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

/// `Command27UseItemOnItem`: the target, then the scroll, tome or potion.
fn use_item_on_item(target: u32, scroll: u32) -> Vec<u8> {
    unit_command(0x27, target, scroll)
}

/// `Command16`: unit type, guid and the cursor flag.
fn pick(unit_type: u32, guid: u32) -> Vec<u8> {
    let mut packet = unit_command(0x16, unit_type, guid);
    packet.extend_from_slice(&0_u32.to_le_bytes());
    packet
}

/// Both clients exchange until `done` holds, the watcher keeping beside the caster.
fn until(caster: &mut Seat, watcher: &mut Seat, what: &str, mut done: impl FnMut(&Seat, &Seat) -> bool) {
    for _ in 0..STEP_BUDGET {
        if done(caster, watcher) {
            return;
        }
        if let Some(at) = caster.position() {
            watcher.approach(at, 4);
        }
        exchange(&mut [&mut *caster, &mut *watcher]);
    }
    panic!(
        "{what}: attributes {:?}, monster sounds {:?}, events {:?}, casts {:?}, npc infos {:?}: {}",
        caster.attributes,
        caster.monster_sounds,
        caster.item_events,
        caster.item_casts,
        caster.npc_infos,
        caster.summary()
    );
}

/// A few exchanges with the watcher following.
fn settle(caster: &mut Seat, watcher: &mut Seat, exchanges: u32) {
    for _ in 0..exchanges {
        if let Some(at) = caster.position() {
            watcher.approach(at, 4);
        }
        exchange(&mut [&mut *caster, &mut *watcher]);
    }
}

/// The caster searches the encampment for Akara and stands within four subtiles of her, the
/// watcher following. Returns her GUID and the trail of cells that led to her, from the route.
/// The search is a depth-first walk over cells 8 subtiles apart (the spacing of `LIVE_ROUTE`):
/// long 0x03 runs across the camp do not find a path. Once she is in view the caster tries to
/// reach her from each new cell; when the path search does not get around the tents (e.g.
/// Akara at [4532, 4606] seen from [4510, 4611]) the search goes on, nearest cells to her first.
fn find_akara(caster: &mut Seat, watcher: &mut Seat) -> (u32, Vec<[i32; 2]>) {
    const STEP: i32 = 8;
    /// Exchanges without getting nearer before a direct approach gives up.
    const STALL: u32 = 40;
    const DIRECTIONS: [[i32; 2]; 8] = [[-1, 0], [0, -1], [1, 0], [0, 1], [-1, -1], [1, -1], [1, 1], [-1, 1]];
    let akara = |seat: &Seat| seat.monsters.iter().find(|(_, m)| m.class == AKARA && m.alive).map(|(&guid, m)| (guid, m.at));
    // Walks toward `to` until reached or the budget is spent; before Akara was seen, also until
    // she comes into view.
    let walk = |caster: &mut Seat, watcher: &mut Seat, to: [i32; 2], budget: u32, searching: bool| {
        for _ in 0..budget {
            if caster.approach(to, 2) {
                return true;
            }
            if searching && akara(caster).is_some() {
                return false;
            }
            if let Some(at) = caster.position() {
                watcher.approach(at, 4);
            }
            exchange(&mut [&mut *caster, &mut *watcher]);
        }
        false
    };
    // Akara's preset room (Rogue Encampment room 22 of the installed layout) is created when a
    // player comes near it: first follow the route east past the camp centre.
    for &point in &LIVE_ROUTE[..8] {
        if akara(caster).is_some() {
            break;
        }
        walk(caster, watcher, cell(point), 80, true);
    }
    let start = caster.position().expect("placed");
    let mut stack = vec![[0, 0]];
    let mut seen = BTreeSet::from([[0, 0]]);
    let mut tried = BTreeSet::new();
    let mut blocked = 0;
    let mut last_seen = None;
    let grid = |[i, j]: [i32; 2]| [start[0] + i * STEP, start[1] + j * STEP];
    for _ in 0..4000 {
        let Some(&top) = stack.last() else { break };
        if let Some((guid, at)) = akara(caster) {
            last_seen = Some(at);
            if tried.insert(top) {
                let (mut best, mut since) = (i32::MAX, 0);
                for _ in 0..STEP_BUDGET {
                    let target = caster.monsters[&guid].at;
                    if caster.approach(target, 4) {
                        return (guid, stack.iter().map(|&c| grid(c)).collect());
                    }
                    let here = caster.position().expect("placed");
                    if distance(here, target) < best {
                        (best, since) = (distance(here, target), 0);
                    } else {
                        since += 1;
                        if since >= STALL {
                            break;
                        }
                    }
                    watcher.approach(here, 4);
                    exchange(&mut [&mut *caster, &mut *watcher]);
                }
                eprintln!("healer_and_corpse: Akara at {at:?} not reached from cell {:?}, {best} short", grid(top));
                walk(caster, watcher, grid(top), 60, false);
            }
        }
        let mut order = DIRECTIONS.map(|[di, dj]| [top[0] + di, top[1] + dj]);
        if let Some(at) = last_seen {
            order.sort_by_key(|&c| distance(grid(c), at));
        }
        let next = order.into_iter().find(|c| {
            let [x, y] = grid(*c);
            let [x0, y0, x1, y1] = LIVE_TOWN_BOX;
            !seen.contains(c) && (x0..x1).contains(&x) && (y0..y1).contains(&y)
        });
        match next {
            Some(c) => {
                seen.insert(c);
                if walk(caster, watcher, grid(c), 40, last_seen.is_none()) {
                    stack.push(c);
                } else {
                    blocked += 1;
                }
            }
            None => {
                stack.pop();
                if let Some(&back) = stack.last() {
                    walk(caster, watcher, grid(back), 60, last_seen.is_none());
                }
            }
        }
    }
    panic!(
        "Akara not reached in the encampment ({} cells, {blocked} blocked, last seen at {last_seen:?}): classes {:?}: {}",
        seen.len(),
        caster.monsters.values().map(|m| (m.class, m.at)).collect::<Vec<_>>(),
        caster.summary()
    );
}

/// The caster runs back out of the camp along `trail` (the cells [`find_akara`] walked in on,
/// each reachable from the one before), then the route into the Blood Moor up to waypoint `to`
/// from the route point nearest to where the trail starts, the watcher following.
///
/// A straight 0x03 from Akara's tent toward the route does not find a path around the tents,
/// stopping at [4527, 4610] short of [4512, 4627] for the whole budget. A route point a wandering
/// town unit stands on is passed after `STALL` exchanges without progress. Town NPCs draw their
/// seeds from the shared game stream and can block the player's path (mask 0x1c09).
fn walk_route(caster: &mut Seat, watcher: &mut Seat, trail: &[[i32; 2]], to: usize) {
    const STALL: u32 = 150;
    let mut spent = 0;
    let mut step = |caster: &mut Seat, watcher: &mut Seat, point: [i32; 2], what: &str| {
        let mut best = i32::MAX;
        let mut since = 0;
        while !caster.approach(point, 2) {
            let here = caster.position().expect("placed");
            if distance(here, point) < best {
                best = distance(here, point);
                since = 0;
            } else {
                since += 1;
            }
            if since >= STALL {
                let blocker = caster.monsters.values().filter(|m| m.alive && distance(m.at, point) <= 3).map(|m| (m.class, m.at)).next();
                eprintln!("healer_and_corpse: {what} {point:?} passed at {here:?}, {best} short, beside {blocker:?}");
                return;
            }
            watcher.approach(here, 5);
            spent += 1;
            assert!(spent < WAYPOINT_BUDGET * LIVE_ROUTE.len() as u32, "{what} {point:?}: {}", caster.summary());
            exchange(&mut [&mut *caster, &mut *watcher]);
        }
    };
    for &cell_at in trail.iter().rev() {
        step(caster, watcher, cell_at, "trail cell");
    }
    let start = trail.first().copied().unwrap_or_else(|| caster.position().expect("placed"));
    // The nearest route point, the later one on a tie (the route runs east, away from the camp).
    let from = (0..=to).rev().min_by_key(|&i| distance(cell(LIVE_ROUTE[i]), start)).unwrap();
    for &point in &LIVE_ROUTE[from..=to] {
        step(caster, watcher, cell(point), "route point");
    }
    let last = cell(LIVE_ROUTE[to]);
    let here = caster.position().expect("placed");
    assert!(distance(here, last) <= 6, "route ended at {here:?} short of {last:?}: {}", caster.summary());
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_heals_at_akara_uses_items_on_items_and_walks_to_a_far_body() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let caster_path = dir.path().join("NpcCaster.d2s");
    let watcher_path = dir.path().join("NpcWatcher.d2s");
    let items = [
        carried(b"tsc ", 0, 0, None, None),
        carried(b"tbk ", 1, 0, None, Some(TOME_CHARGES)),
        carried(b"hp1 ", 3, 0, None, None),
        carried(b"tsc ", 4, 0, None, None),
        // Arm items follow other items in the save.
        carried(b"hax ", 0, 0, Some(RIGHT_ARM), None),
    ];
    fs::write(&caster_path, live_save(CASTER, CASTER_STATS, &items, &tables)).unwrap();
    fs::write(&watcher_path, live_save(WATCHER, ALPHA_STATS, &[], &tables)).unwrap();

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
    let mut caster = Seat::new(CASTER.name, ready_saved_character(address, false, false, CASTER));
    send_join_act(&mut caster.wire);
    until_ready(&mut [&mut caster]);
    let mut watcher = Seat::new(WATCHER.name, ready_saved_character(address, false, false, WATCHER));
    send_join_act(&mut watcher.wire);
    until_ready(&mut [&mut caster, &mut watcher]);
    let caster_guid = caster.guid.expect("the own 0x59");
    let axe = owned_guid(&caster, b"hax ");
    let tome = owned_guid(&caster, b"tbk ");
    let potion = owned_guid(&caster, b"hp1 ");
    let scrolls: Vec<u32> = caster.owned.iter().filter(|(_, (code, _))| code == b"tsc ").map(|(&guid, _)| guid).collect();
    assert_eq!(scrolls.len(), 2, "the saved scrolls: {:?}", caster.owned);
    let mut fails = Vec::new();

    // 1. Akara: 0x13 begins the interaction (0x27 NpcInfo), the unequip waits for 0x2F.
    let (akara, trail) = find_akara(&mut caster, &mut watcher);
    let infos = caster.npc_infos.len();
    caster.send(&unit_command(0x13, UNIT_MONSTER, akara));
    until(&mut caster, &mut watcher, "Akara's 0x27", |caster, _| caster.npc_infos[infos..].iter().any(|&(_, guid, _)| guid == akara));
    let events = caster.item_events.len();
    caster.send(&[0x1C, RIGHT_ARM, 0]);
    settle(&mut caster, &mut watcher, 6);
    if caster.item_events[events..].iter().any(|&(_, guid)| guid == axe) {
        fails.push(format!("0x1C in NPC state 0 moved the axe: {:?}", &caster.item_events[events..]));
    }
    let attributes = caster.attributes.len();
    let (sounds, watched_sounds) = (caster.monster_sounds.len(), watcher.monster_sounds.len());
    caster.send(&unit_command(0x2F, UNIT_MONSTER, akara));
    until(&mut caster, &mut watcher, "the heal", |caster, watcher| {
        caster.monster_sounds[sounds..].contains(&(akara, SOUND_AIRESET)) && watcher.monster_sounds[watched_sounds..].contains(&(akara, SOUND_AIRESET))
    });
    let healed: Vec<(u8, u32)> = caster.attributes[attributes..].iter().copied().filter(|&(id, _)| matches!(u32::from(id), LIFE | MANA | STAMINA)).collect();
    // Akara updates only depleted stats. Loading fills stamina and walking in
    // town leaves it full, so only life and mana change.
    if healed != [(LIFE as u8, MAX_LIFE), (MANA as u8, MAX_MANA)] {
        fails.push(format!("HealByPlayerByNPC attributes: {healed:?}"));
    }
    let events = caster.item_events.len();
    caster.send(&[0x1C, RIGHT_ARM, 0]);
    until(&mut caster, &mut watcher, "the unequip after 0x2F", |caster, _| caster.item_events[events..].contains(&(0x9D, axe)));
    let events = caster.item_events.len();
    let mut equip = vec![0x1A];
    equip.extend_from_slice(&axe.to_le_bytes());
    equip.extend_from_slice(&u32::from(RIGHT_ARM).to_le_bytes());
    caster.send(&equip);
    until(&mut caster, &mut watcher, "the equip", |caster, _| caster.item_events[events..].contains(&(0x9D, axe)));
    caster.send(&unit_command(0x30, UNIT_MONSTER, akara));
    settle(&mut caster, &mut watcher, 4);

    eprintln!("healer_and_corpse: Akara done after {} exchanges", caster.exchanges);
    // 2. Item spells on an item in the Blood Moor.
    walk_route(&mut caster, &mut watcher, &trail, LIVE_ROUTE_MOOR_FROM + 3);
    let cast_at = caster.position().expect("placed");
    let known: BTreeSet<u32> = caster.objects.keys().copied().collect();
    let portal = |seat: &Seat, known: &BTreeSet<u32>| {
        seat.objects
            .iter()
            .find(|(guid, (class, at))| *class == TOWN_PORTAL && !known.contains(guid) && distance(*at, cast_at) <= 8)
            .map(|(&guid, _)| guid)
    };
    let casts = caster.item_casts.len();
    let events = caster.item_events.len();
    caster.send(&use_item_on_item(axe, scrolls[0]));
    until(&mut caster, &mut watcher, "the scroll's field portal", |caster, _| portal(caster, &known).is_some());
    settle(&mut caster, &mut watcher, 2);
    let field = portal(&caster, &known).unwrap();
    if !watcher.objects.contains_key(&field) {
        fails.push(format!("the watcher sees no field portal {field}"));
    }
    // Consumption sends 0x9D. The client tracks no removal state.
    if !caster.item_events[events..].contains(&(0x9D, scrolls[0])) {
        fails.push(format!("0x27 scroll: not consumed: {:?}", &caster.item_events[events..]));
    }
    if caster.item_casts[casts..] != [scrolls[0]] {
        fails.push(format!("0x27 scroll 0x7C: {:?}", &caster.item_casts[casts..]));
    }

    // The tome on the axe: a second portal replaces the first, one charge less (0x3E), 0x7C.
    let known: BTreeSet<u32> = caster.objects.keys().copied().collect();
    let casts = caster.item_casts.len();
    let paddings = caster.stat_padding.len();
    caster.send(&use_item_on_item(axe, tome));
    until(&mut caster, &mut watcher, "the tome's 0x3E", |caster, _| caster.stat_padding.len() > paddings);
    settle(&mut caster, &mut watcher, 2);
    if caster.item_casts[casts..] != [tome, tome] {
        fails.push(format!("0x27 tome 0x7C: {:?}", &caster.item_casts[casts..]));
    }
    if portal(&caster, &known).is_none() {
        fails.push("0x27 tome: no new field portal".into());
    }
    for &(size, zeros) in &caster.stat_padding[paddings..] {
        if size < 2 || usize::from(size) + zeros != 34 {
            fails.push(format!("0x3E size byte {size} with {zeros} zero frames (34 bytes queued)"));
        }
    }
    // The 34-byte buffer decodes as a charge update followed by one-byte
    // 0x00 padding frames. The next frame header must remain intact.
    if let Some(frame) = caster.item_frames.iter().rev().find(|f| f[0] == 0x3E) {
        use d2_gs::d2gs::{WorldEvent, decode_world};
        use d2_gs::item_commands::UseReply;
        let mut queued = frame.clone();
        queued.resize(34, 0);
        queued.push(0x04);
        let mut rest = &queued[..];
        let mut decoded = Vec::new();
        while let Ok(Some((event, length))) = decode_world(rest) {
            decoded.push((event, length));
            rest = &rest[length..];
            if rest.is_empty() {
                break;
            }
        }
        let stat_ok = matches!(&decoded.first(), Some((WorldEvent::ItemUse(UseReply::Stat(stat)), _))
            if stat.item.0 == tome && stat.stat == 0x46 && stat.value == TOME_CHARGES - 1);
        let zeros_ok = decoded[1..decoded.len().saturating_sub(1)].iter().all(|(event, length)| *length == 1 && matches!(event, WorldEvent::Other(0)));
        let total: usize = decoded.iter().map(|(_, length)| length).sum();
        if !stat_ok || !zeros_ok || total != 35 || decoded.last().map(|(_, length)| *length) != Some(1) {
            fails.push(format!("client decode of the 34-byte 0x3E: {decoded:?}"));
        }
    } else {
        fails.push("no 0x3E frame".into());
    }

    // The potion on the axe: drunk and consumed.
    let events = caster.item_events.len();
    caster.send(&use_item_on_item(axe, potion));
    until(&mut caster, &mut watcher, "the potion's 0x9D", |caster, _| caster.item_events[events..].contains(&(0x9D, potion)));
    if !caster.owned.contains_key(&axe) {
        fails.push(format!("0x27 potion: {:?}", caster.owned));
    }

    eprintln!("healer_and_corpse: item spells done after {} exchanges", caster.exchanges);
    // 3. Die in the Blood Moor (the monsters of `MOOR_WALK`), resurrect, walk back and click
    // the body from afar.
    let mut route = MOOR_WALK_FROM + 3;
    let mut forward = true;
    let mut skip = BTreeSet::new();
    let mut death_at = None;
    for spent in 0.. {
        assert!(spent < DEATH_BUDGET, "no death: {}", caster.summary());
        if caster.dead() {
            death_at = caster.position();
            break;
        }
        match caster.nearest_monster(&skip).filter(|(_, m)| distance(caster.position().unwrap(), m.at) <= 30 && !in_town(m.at)) {
            // Stand beside the monster without attacking until its hits kill the caster.
            Some((guid, m)) => {
                caster.approach(m.at, 1);
                if spent % 600 == 599 {
                    skip.insert(guid);
                }
            }
            None => patrol(&mut caster, &mut route, &mut forward),
        }
        if let Some(at) = caster.position() {
            watcher.approach(at, 6);
        }
        exchange(&mut [&mut caster, &mut watcher]);
    }
    let death_at = death_at.expect("the death position");
    eprintln!("healer_and_corpse: dead at {death_at:?} after {} exchanges", caster.exchanges);
    let mut resurrected = false;
    for spent in 0..STEP_BUDGET * 4 {
        if caster.samples.iter().rev().take(4).any(|s| matches!(s, Sample::Warp(at) if in_town(*at))) {
            resurrected = true;
            break;
        }
        if spent % 20 == 0 {
            caster.send(&[0x41]);
        }
        exchange(&mut [&mut caster, &mut watcher]);
    }
    assert!(resurrected, "no resurrection: {}", caster.summary());
    eprintln!("healer_and_corpse: resurrected after {} exchanges", caster.exchanges);
    // Approach the nearest route point, then head straight for the corpse.
    // Stop 20..=0x32 away, beyond interaction range (6), to trigger a walk.
    let nearest = (0..MOOR_WALK.len()).min_by_key(|&i| units_distance(cell(MOOR_WALK[i]), death_at)).unwrap();
    let mut next = 0;
    let mut spent = 0;
    let body = loop {
        // Corpse assignment (0x8E) carries the owner and corpse IDs.
        let body = caster.corpse_assigns.iter().rev().find(|&&(assign, owner, _)| assign && owner == caster_guid).map(|&(_, _, corpse)| corpse);
        let at = caster.position().expect("placed");
        if let Some(body) = body
            && (20..=0x32).contains(&units_distance(at, death_at))
        {
            break body;
        }
        if next <= nearest {
            if caster.approach(cell(MOOR_WALK[next]), 2) {
                next += 1;
            }
        } else {
            assert!(!caster.approach(death_at, 2), "the body near {death_at:?} not in view: {}", caster.summary());
        }
        if units_distance(at, death_at) < 20 {
            // Too near already: step back toward the town.
            next = next.saturating_sub(2);
        }
        watcher.approach(at, 5);
        spent += 1;
        assert!(spent < WAYPOINT_BUDGET * MOOR_WALK.len() as u32, "back to the body: {}", caster.summary());
        exchange(&mut [&mut caster, &mut watcher]);
    };
    eprintln!("healer_and_corpse: body in range after {} exchanges", caster.exchanges);
    let start = units_distance(caster.position().unwrap(), death_at);
    let corpses = caster.corpses.iter().filter(|&&guid| guid == caster_guid).count();
    let targets = watcher.to_targets.len();
    let picked = |caster: &Seat| caster.corpses.iter().filter(|&&guid| guid == caster_guid).count() > corpses;
    let own_hits = |caster: &Seat| caster.player_hits.iter().filter(|hit| hit.0 == caster_guid).count();
    caster.send(&pick(0, body));
    // The monsters that made the body wander beside it; a hit (0x0D) ends the walk to the body,
    // and the client clicks it again.
    let mut hits = own_hits(&caster);
    for _ in 0..STEP_BUDGET {
        if picked(&caster) {
            break;
        }
        if own_hits(&caster) > hits {
            hits = own_hits(&caster);
            caster.send(&pick(0, body));
        }
        if let Some(at) = caster.position() {
            watcher.approach(at, 4);
        }
        exchange(&mut [&mut caster, &mut watcher]);
    }
    until(&mut caster, &mut watcher, "the body pickup (0x8E unassign)", |caster, _| picked(caster));
    until_observed(&mut caster, &mut watcher, STEP_BUDGET, |w| w.to_targets[targets..].contains(&(caster_guid, body)));
    if !watcher.to_targets[targets..].contains(&(caster_guid, body)) {
        fails.push(format!("the watcher saw no 0x10 toward the body from distance {start}: {:?}", &watcher.to_targets[targets..]));
    }
    eprintln!("healer_and_corpse: body {body} clicked from distance {start}; paddings {:?}", caster.stat_padding);

    leave(&mut watcher);
    leave(&mut caster);
    stop(server, "healer_and_corpse live world");
    assert!(fails.is_empty(), "{fails:#?}");
}
