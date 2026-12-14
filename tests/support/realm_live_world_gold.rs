//! Room gold generation, pickup and persistence across a restart. A neutral
//! placeholder changes to mode 2 and places 1–9 piles nearby. The item level
//! is the area's monster level minus one, floored at 1. Amounts range from
//! that level through six times the level minus one. The NEW flag is clear.
//!
//! The object enters the room after creating the piles. Prepending to both
//! lists puts it first, followed by piles in descending GUID order. A pile
//! created this frame uses 0x9C action 0, an existing one action 3. Pickup
//! removes the pile (0x0A) and adds to stat 14 up to 10,000 per player level.

use d2_items::items::{ItemBase, ItemLocation, ItemMode as WireMode, decode_item_bits};

use super::act45_quests::{SKILL_TELEPORT, SORC_TELEPORT_INDEX, cast_right_at, select_right_skill};
use super::*;

const HERO: CharacterFixture = CharacterFixture {
    name: "GoldHero",
    class_id: 1,
    strength: None,
    ranks: &[(7, 1), (SORC_TELEPORT_INDEX, 1)], // Telekinesis and Teleport
};
const WATCHER: CharacterFixture = CharacterFixture { name: "GoldWatch", class_id: 3, strength: None, ranks: &[] };
const LEVEL: u32 = 18;
const INIT_GOLD: u32 = 1_234;
const HERO_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 25),
    (2, 30),
    (3, 35),
    (6, 8000 << 8),
    (7, 8000 << 8),
    (8, 150 << 8),
    (9, 150 << 8),
    (10, 120 << 8),
    (11, 120 << 8),
    (12, LEVEL),
    (14, INIT_GOLD),
];
const STAT_GOLD: u8 = 14;
const ITEMFLAG_NEW: u32 = 0x2000;
const ACTION_ADD_TO_GROUND: u8 = 0;
const ACTION_ON_GROUND: u8 = 3;
/// Gold placeholder initialization index in objects.txt.
const INIT_FN_GOLD_PLACEHOLDER: u8 = 28;
/// The Act I wilderness waypoints (Cold Plains, Stony Field, Dark Wood, Black Marsh, Outer
/// Cloister's neighbours) the scan visits.
const SCAN_LEVELS: &[u8] = &[0x03, 0x04, 0x05, 0x06, 0x1b, 0x1d];
const STEP_BUDGET: u32 = 300;
/// Around the Rogue Encampment campfire to the town waypoint (`realm_live_world_barrel`).
const TOWN_WAYPOINT_STEPS: [[i32; 2]; 3] = [[4481, 4628], [4496, 4627], [4498, 4617]];
/// The game seed. `D2_SERVER_TEST_GOLD_SEED` overrides it for a survey. The forced seed is
/// also the map word every act is built from: map seed 3 places room gold in the scanned
/// levels (seeds 1 and 4 place none near their waypoints).
const GOLD_GAME_SEED: u32 = 3;

/// Waypoint section ("WS" at 633) and the Normal bitset at 643.
const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_BITS: usize = 643;

/// Levels.txt facts: waypoint ids, `MonLvlEx` (normal, expansion game) and the waypoint and gold
/// placeholder object classes.
struct GoldTables {
    wp_ids: BTreeMap<u8, u8>,
    monster_level: BTreeMap<u8, i32>,
    wp_classes: BTreeSet<u16>,
    placeholders: BTreeSet<u16>,
}

fn gold_tables(data: &Path) -> GoldTables {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let count = u32::from_le_bytes(levels[..4].try_into().unwrap()) as usize;
    let mut wp_ids = BTreeMap::new();
    let mut monster_level = BTreeMap::new();
    for level in 0..count.min(256) {
        let row = &levels[4 + level * 0x220..][..0x220];
        if row[0xe4] != 0xff {
            wp_ids.insert(level as u8, row[0xe4]);
        }
        // Normal expansion monster level at byte 0x16.
        monster_level.insert(level as u8, i32::from(i16::from_le_bytes([row[0x16], row[0x17]])));
    }
    let objects = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let count = u32::from_le_bytes(objects[..4].try_into().unwrap()) as usize;
    let mut wp_classes = BTreeSet::new();
    let mut placeholders = BTreeSet::new();
    for class in 0..count {
        let row = &objects[4 + class * 0x1c0..][..0x1c0];
        if row[0x1b3] == 23 {
            wp_classes.insert(class as u16);
        }
        if row[0x1b1] == INIT_FN_GOLD_PLACEHOLDER {
            placeholders.insert(class as u16);
        }
    }
    GoldTables { wp_ids, monster_level, wp_classes, placeholders }
}

fn with_waypoints(mut bytes: Vec<u8>, ids: &[u8]) -> Vec<u8> {
    assert_eq!(&bytes[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    for &id in ids {
        bytes[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1u8 << (id % 8);
    }
    finalize_character_save(&mut bytes);
    bytes
}

fn gold_exchange(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
    seat.ping_sent = Instant::now();
    seat.send(&ADMISSION_PING);
    let before = seat.position();
    loop {
        let frame = next_frame(&mut seat.wire).unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
        log.push(frame.clone());
        if seat.handle(&frame) {
            break;
        }
    }
    seat.exchanges += 1;
    if seat.position() == before {
        seat.idle += 1;
    }
}

fn interact_object(guid: u32) -> Vec<u8> {
    let mut p = vec![0x13];
    p.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
    p.extend_from_slice(&guid.to_le_bytes());
    p
}

fn pickup_ground(guid: u32) -> Vec<u8> {
    let mut p = vec![0x16];
    p.extend_from_slice(&UNIT_ITEM.to_le_bytes());
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p
}

/// Opens the nearest waypoint and takes it to `dest` (same act); false when no menu opened.
fn warp_to(seat: &mut Seat, log: &mut Vec<Vec<u8>>, tables: &GoldTables, dest: u8) -> bool {
    let from = log.len();
    let mut menu = None;
    let mut walker = Walker::default();
    for attempt in 0..3 * STEP_BUDGET {
        if let Some(frame) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            menu = Some(u32::from_le_bytes(frame[1..5].try_into().unwrap()));
            break;
        }
        let Some(pos) = seat.position() else { return false };
        let wp = seat
            .objects
            .iter()
            .filter(|(_, (class, _))| tables.wp_classes.contains(class))
            .min_by_key(|(_, (_, at))| distance(pos, *at))
            .map(|(&guid, &(_, at))| (guid, at));
        if let Some((guid, at)) = wp {
            // Stay well inside the interaction limit of 0x32 (twice the larger axis gap plus the smaller).
            let reach = {
                let (dx, dy) = ((pos[0] - at[0]).abs(), (pos[1] - at[1]).abs());
                2 * dx.max(dy) + dx.min(dy)
            };
            if reach <= 40 {
                if attempt % 10 == 0 {
                    seat.send(&interact_object(guid));
                }
            } else {
                walker.step(seat, at, 4);
            }
        }
        gold_exchange(seat, log);
    }
    let Some(wp_guid) = menu else {
        let pos = seat.position();
        let wps: Vec<_> = seat.objects.iter().filter(|(_, (class, _))| tables.wp_classes.contains(class)).map(|(&g, &(_, at))| (g, at)).collect();
        eprintln!("gold: no waypoint menu for {dest:#x} at {pos:?}, waypoints {wps:?}");
        return false;
    };
    let guid = seat.guid.expect("own guid");
    let reassigns = seat.reassigns.len();
    let mut cmd = vec![0x49];
    cmd.extend_from_slice(&wp_guid.to_le_bytes());
    cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
    seat.send(&cmd);
    for _ in 0..STEP_BUDGET {
        gold_exchange(seat, log);
        if seat.reassigns[reassigns..].iter().any(|&(g, _, r)| g == guid && r != 0) {
            return true;
        }
    }
    eprintln!("gold: waypoint {wp_guid} to {dest:#x} did not warp: {}", seat.summary());
    false
}

/// Walks `budget` exchanges at most toward `goal`; true once within `reach`.
fn walk_to(hero: &mut Seat, log: &mut Vec<Vec<u8>>, goal: [i32; 2], reach: i32, budget: u32) -> bool {
    let mut walker = Walker::default();
    for _ in 0..budget {
        if walker.step(hero, goal, reach) {
            return true;
        }
        gold_exchange(hero, log);
    }
    false
}

/// A short loop around the waypoint: it activates and reveals the rooms beyond the first ring.
fn walk_around(hero: &mut Seat, log: &mut Vec<Vec<u8>>) {
    let Some(start) = hero.position() else { return };
    for delta in [[35, 0], [35, 35], [0, 35], [-35, 35], [-35, 0], [-35, -35], [0, -35], [35, -35]] {
        walk_to(hero, log, [start[0] + delta[0], start[1] + delta[1]], 6, 60);
    }
    // Back to the waypoint for the next warp.
    walk_to(hero, log, start, 6, 2 * STEP_BUDGET);
}

/// One 0x9C of a ground gold pile.
#[derive(Clone, Debug)]
struct PileMessage {
    /// Index in the log.
    at: usize,
    action: u8,
    guid: u32,
    flags: u32,
    gold: u32,
    cell: [i32; 2],
}

fn pile_message(at: usize, frame: &[u8]) -> Option<PileMessage> {
    if frame.first() != Some(&0x9C) {
        return None;
    }
    let Ok(ServerMessage::ItemWorld(item)) = ServerMessage::decode(frame) else { return None };
    let decoded = decode_item_bits(&item.bits);
    let Some(ItemBase::Code(code)) = decoded.base else { return None };
    if code.0 != *b"gld " {
        return None;
    }
    let (Some(WireMode::OnGround | WireMode::Dropping), Some(ItemLocation::Ground { x, y })) = (decoded.mode, decoded.location) else {
        return None;
    };
    Some(PileMessage {
        at,
        action: frame[1],
        guid: item.item_id,
        flags: decoded.flags.map_or(0, |flags| flags.0),
        gold: decoded.compact_gold()?,
        cell: cell([x, y]),
    })
}

/// Every placeholder object (objects.txt `InitFn` 28) the log announced: its cell.
fn placeholder_cells(log: &[Vec<u8>], tables: &GoldTables) -> Vec<[i32; 2]> {
    log.iter()
        .filter(|frame| frame.first() == Some(&0x51))
        .filter_map(|frame| match ServerMessage::decode(frame) {
            Ok(ServerMessage::WorldObject(object)) if tables.placeholders.contains(&object.object) => Some(cell([object.x, object.y])),
            _ => None,
        })
        .collect()
}

/// Identify room gold by proximity and packet order. The initial offset and
/// free-cell search keep piles within 30 subtiles of the placeholder. Exclude
/// monster drops immediately before death packets (0x69, mode 0 or 12) and
/// other NEW drops. Keep NEW gold directly after a placeholder so the per-pile
/// flag assertion can catch it.
fn room_pile(log: &[Vec<u8>], at: usize, placeholders: &[[i32; 2]], tables: &GoldTables) -> Option<PileMessage> {
    let pile = pile_message(at, &log[at])?;
    let after = log[at..].iter().find(|frame| !matches!(frame.first(), Some(0x9C | 0x9D)));
    let death_drop = after.is_some_and(|frame| frame.len() == 12 && frame[0] == 0x69 && matches!(frame[5], 0 | 12));
    let near = placeholders.iter().any(|&object| distance(object, pile.cell) <= 30);
    if !near || death_drop {
        return None;
    }
    if pile.flags & ITEMFLAG_NEW != 0 {
        let mut start = at;
        while start > 0 && pile_message(start - 1, &log[start - 1]).is_some() {
            start -= 1;
        }
        if !placeholder_before(log, start).is_some_and(|(_, class)| tables.placeholders.contains(&class)) {
            eprintln!("gold: NEW ground gold {} ({} at {:?}) is a drop, not room gold", pile.guid, pile.gold, pile.cell);
            return None;
        }
    }
    Some(pile)
}

/// The 0x51 at log index `at`: GUID and class.
fn object_message(frame: &[u8]) -> Option<(u32, u16)> {
    if frame.first() != Some(&0x51) || frame.len() != 14 {
        return None;
    }
    match ServerMessage::decode(frame) {
        Ok(ServerMessage::WorldObject(object)) => Some((object.unit_id, object.object)),
        _ => None,
    }
}

/// The object whose messages end right before log index `at`: its 0x51, then only its own
/// follow-up messages (unit type 2 and GUID at bytes 1..6).
fn placeholder_before(log: &[Vec<u8>], at: usize) -> Option<(u32, u16)> {
    let mut guid = None;
    for index in (at.saturating_sub(6)..at).rev() {
        let frame = &log[index];
        if let Some((object, class)) = object_message(frame) {
            return guid.is_none_or(|guid| guid == object).then_some((object, class));
        }
        if frame.len() < 6 || frame[1] != 2 {
            return None;
        }
        let own = u32::from_le_bytes(frame[2..6].try_into().unwrap());
        if guid.is_some_and(|guid| guid != own) {
            return None;
        }
        guid = Some(own);
    }
    None
}

/// The origin of the revealed outdoor room (8x8 tiles) holding `cell`.
fn room_at(seat: &Seat, cell: [i32; 2]) -> Option<(u8, [u16; 2])> {
    seat.room_origins.iter().copied().find(|&(_, [x, y])| {
        let (x, y) = (i32::from(x) * 5, i32::from(y) * 5);
        cell[0] >= x && cell[0] < x + 40 && cell[1] >= y && cell[1] < y + 40
    })
}

/// The level of the revealed outdoor room (8x8 tiles) holding `cell`.
fn level_at(seat: &Seat, cell: [i32; 2]) -> Option<u8> {
    seat.room_origins.iter().find_map(|&(area, [x, y])| {
        let (x, y) = (i32::from(x) * 5, i32::from(y) * 5);
        (cell[0] >= x && cell[0] < x + 40 && cell[1] >= y && cell[1] < y + 40).then_some(area)
    })
}

fn last_gold(seat: &Seat) -> Option<u32> {
    seat.attributes.iter().rev().find(|&&(stat, _)| stat == STAT_GOLD).map(|&(_, value)| value)
}

/// Starts `serve-character --live-world` for the two saves and seats the hero.
fn start(data: &std::ffi::OsStr, save: &Path, peer: &Path, seed: u32) -> (Host, Seat) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(data)
        .arg("--save")
        .arg(save)
        .arg("--peer-save")
        .arg(peer)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(seed.to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let mut hero = Seat::new(HERO.name, ready_saved_character(address, false, false, HERO));
    hero.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut hero.wire);
    until_ready(&mut [&mut hero]);
    hero.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    (server, hero)
}

/// Validate pile actions, flags, amounts and newest-first ordering. Return the
/// runs immediately following a placeholder.
fn check_piles(hero: &Seat, log: &[Vec<u8>], tables: &GoldTables, piles: &[PileMessage], failures: &mut Vec<String>, label: &str, order: bool) -> usize {
    // Each pile uses action 0 or 3, clears NEW and falls within the level's amount range.
    for pile in piles {
        if pile.action != ACTION_ADD_TO_GROUND && pile.action != ACTION_ON_GROUND {
            failures.push(format!("pile {} action {}", pile.guid, pile.action));
        }
        if pile.flags & ITEMFLAG_NEW != 0 {
            let next: Vec<String> = log[pile.at + 1..].iter().take(4).map(|f| format!("{:02x?}", &f[..f.len().min(8)])).collect();
            failures.push(format!("pile {} flags {:#x} carry ITEMFLAG_NEW (then {next:?})", pile.guid, pile.flags));
        }
        match level_at(&hero, pile.cell).and_then(|level| tables.monster_level.get(&level)) {
            Some(&monster_level) => {
                let lvl = if monster_level > 1 { monster_level - 1 } else { monster_level }.max(1);
                if !(lvl as u32..6 * lvl as u32).contains(&pile.gold) {
                    failures.push(format!("pile {} gold {} outside [{lvl}, {}) of MonLvlEx {monster_level}", pile.guid, pile.gold, 6 * lvl));
                }
            }
            None => failures.push(format!("pile {} at {:?} outside the revealed rooms", pile.guid, pile.cell)),
        }
    }
    if !order {
        eprintln!("gold {label}: {} pile messages, actions {:?}", piles.len(), piles.iter().map(|pile| pile.action).collect::<Vec<_>>());
        return 0;
    }
    // The order: each run of pile messages follows its placeholder object's 0x51 (same room) or
    // the room reveal's own object; piles of one run come newest first.
    let mut runs: Vec<Vec<&PileMessage>> = Vec::new();
    for pile in piles {
        match runs.last_mut() {
            Some(run) if run.last().is_some_and(|last| last.at + 1 == pile.at) => run.push(pile),
            _ => runs.push(vec![pile]),
        }
    }
    let mut after_placeholder = 0usize;
    let mut unattached = Vec::new();
    for run in &runs {
        let guids: Vec<u32> = run.iter().map(|pile| pile.guid).collect();
        if !guids.windows(2).all(|pair| pair[0] > pair[1]) {
            failures.push(format!("pile run {guids:?} not newest first"));
        }
        let before = placeholder_before(log, run[0].at);
        match before {
            Some((object, class)) if tables.placeholders.contains(&class) => {
                after_placeholder += 1;
                let at = hero.objects.get(&object).map(|&(_, at)| at);
                // Each pile starts up to three tiles away on either axis before the free-cell search.
                if let Some(at) = at
                    && run.iter().any(|pile| distance(pile.cell, at) > 30)
                {
                    failures.push(format!("pile run {guids:?} far from placeholder {object} at {at:?}"));
                }
            }
            _ => {
                // A pile whose free-cell search left its placeholder's room heads its own room's
                // list (after the room's newer units): it may follow anything, but no placeholder
                // of its room precedes it there.
                let shared: Vec<u32> = hero
                    .objects
                    .iter()
                    .filter(|(_, (class, at))| tables.placeholders.contains(class) && run.iter().any(|pile| room_at(hero, pile.cell).is_some() && room_at(hero, pile.cell) == room_at(hero, *at)))
                    .map(|(&guid, _)| guid)
                    .collect();
                if !shared.is_empty() {
                    failures.push(format!("{label}: pile run {guids:?} shares a room with placeholders {shared:?} but does not follow one"));
                }
                let ops: Vec<String> = log[run[0].at.saturating_sub(6)..run[0].at].iter().map(|f| format!("{:02x?}", &f[..f.len().min(8)])).collect();
                unattached.push((guids, before, ops));
            }
        }
    }
    eprintln!(
        "gold {label}: {} pile messages in {} runs ({after_placeholder} after their placeholder; others {unattached:?}), actions {:?}",
        piles.len(),
        runs.len(),
        piles.iter().map(|pile| pile.action).collect::<Vec<_>>()
    );
    if after_placeholder == 0 {
        failures.push(format!("{label}: no pile run right after a gold placeholder 0x51: {unattached:?}"));
    }
    after_placeholder
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_room_gold_piles_follow_their_placeholder_and_reach_the_save() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = gold_tables(data_path);
    assert!(!tables.placeholders.is_empty(), "objects.txt rows with InitFn 28");
    let items = item_tables(data_path);
    let seed = env::var("D2_SERVER_TEST_GOLD_SEED").ok().map_or(GOLD_GAME_SEED, |seed| seed.parse().expect("a u32 seed"));
    let temp = tempfile::tempdir().unwrap();
    let save_path = temp.path().join("GoldHero.d2s");
    let peer_path = temp.path().join("GoldWatch.d2s");
    let wp_bits: Vec<u8> = tables.wp_ids.iter().filter(|&(&level, _)| level <= 0x27).map(|(_, &id)| id).collect();
    let axe = super::healer_and_corpse::carried(b"hax ", 0, 0, Some(super::healer_and_corpse::RIGHT_ARM), None);
    let mut hero_save = live_save(HERO, HERO_STATS, &[axe], &items);
    hero_save[0x2b] = LEVEL as u8;
    let hero_save = with_waypoints(hero_save, &wp_bits);
    fs::write(&save_path, &hero_save).unwrap();
    fs::write(&peer_path, live_save(WATCHER, HERO_STATS, &[], &items)).unwrap();

    let (mut server, mut hero) = start(&data, &save_path, &peer_path, seed);
    let mut log: Vec<Vec<u8>> = Vec::new();
    for _ in 0..10 {
        gold_exchange(&mut hero, &mut log);
    }
    let joined_gold = last_gold(&hero);
    assert_eq!(joined_gold, Some(INIT_GOLD), "the join's gold stat: {:?}", hero.attributes);

    // Around the Rogue Encampment campfire to the town waypoint (as `realm_live_world_barrel`).
    // The steps are cells of map seed 3's encampment; on another map `warp_to` walks to the
    // waypoint object itself.
    let on_map3 = hero.position().is_some_and(|at| distance(at, TOWN_WAYPOINT_STEPS[0]) <= 16);
    for step in TOWN_WAYPOINT_STEPS.into_iter().filter(|_| on_map3) {
        for _ in 0..STEP_BUDGET {
            if hero.approach(step, 3) {
                break;
            }
            gold_exchange(&mut hero, &mut log);
        }
    }
    // Scan the wilderness waypoints until gold placeholder objects with piles were revealed.
    let mut visited = Vec::new();
    let mut piles: Vec<PileMessage> = Vec::new();
    let mut found_at = None;
    for &dest in SCAN_LEVELS {
        if !tables.wp_ids.contains_key(&dest) {
            continue;
        }
        let warped = warp_to(&mut hero, &mut log, &tables, dest);
        visited.push((dest, warped));
        if !warped {
            continue;
        }
        for _ in 0..60 {
            gold_exchange(&mut hero, &mut log);
        }
        walk_around(&mut hero, &mut log);
        let placeholders = placeholder_cells(&log, &tables);
        piles = log.iter().enumerate().filter_map(|(at, _)| room_pile(&log, at, &placeholders, &tables)).collect();
        if !piles.is_empty() && found_at.is_none() {
            found_at = Some(dest);
        }
        // A second level gives the return trip somewhere else to warp to.
        if found_at.is_some_and(|found| found != dest) {
            break;
        }
    }
    eprintln!("gold: visited {visited:02x?}, areas {:?}", hero.areas);
    assert!(!piles.is_empty(), "no room gold near the waypoints {visited:02x?} on --game-seed {seed}: {}", hero.summary());

    let mut failures = Vec::new();
    check_piles(&hero, &log, &tables, &piles, &mut failures, "first visit", true);
    assert!(failures.is_empty(), "{failures:#?}");

    // Leave and return. Active rooms reveal piles under the same GUID (action 3).
    // Restored rooms recreate each pile at the same cell and amount with a new
    // GUID (action 0).
    // The placeholder object itself is restored in mode 2 and places nothing again.
    let found_at = found_at.expect("the level of the first piles");
    let other = visited.iter().find(|&&(dest, warped)| warped && dest != found_at).map(|&(dest, _)| dest);
    let current = visited.iter().rev().find(|&&(_, warped)| warped).map(|&(dest, _)| dest);
    if current == Some(found_at) {
        let other = other.expect("a second waypoint level");
        assert!(warp_to(&mut hero, &mut log, &tables, other), "warp away to {other:#x}");
        for _ in 0..30 {
            gold_exchange(&mut hero, &mut log);
        }
    }
    let mark = log.len();
    assert!(warp_to(&mut hero, &mut log, &tables, found_at), "warp back to {found_at:#x}");
    for _ in 0..60 {
        gold_exchange(&mut hero, &mut log);
    }
    walk_around(&mut hero, &mut log);
    let placeholders = placeholder_cells(&log, &tables);
    let again: Vec<PileMessage> = log.iter().enumerate().skip(mark).filter_map(|(at, _)| room_pile(&log, at, &placeholders, &tables)).collect();
    let known: BTreeSet<u32> = piles.iter().map(|pile| pile.guid).collect();
    let newest_known = known.iter().copied().max().unwrap_or(0);
    let mut failures = Vec::new();
    let mut kept = 0usize;
    let mut restored = 0usize;
    let mut revealed = 0usize;
    // Log index of each GUID's latest pile message in this visit.
    let mut seen: BTreeMap<u32, usize> = BTreeMap::new();
    for pile in &again {
        // A pile can leave view and reappear with action 3 during a walk. Only the
        // first message for its GUID on each visit distinguishes retained from restored.
        if let Some(previous) = seen.insert(pile.guid, pile.at) {
            revealed += 1;
            let removed = log[previous..pile.at].iter().any(|frame| frame.len() == 6 && frame[0] == 0x0A && u32::from(frame[1]) == UNIT_ITEM && frame[2..6] == pile.guid.to_le_bytes());
            if !removed {
                failures.push(format!("pile {} sent again (action {}) without a 0x0A since its last message", pile.guid, pile.action));
            }
            if pile.action != ACTION_ON_GROUND {
                failures.push(format!("pile {} revealed again with action {} (SendDropItemPacket: 3)", pile.guid, pile.action));
            }
            continue;
        }
        if known.contains(&pile.guid) {
            kept += 1;
            if pile.action != ACTION_ON_GROUND {
                failures.push(format!("kept pile {} action {} (SendDropItemPacket: 3)", pile.guid, pile.action));
            }
        } else if let Some(first) = piles.iter().find(|first| first.cell == pile.cell && first.gold == pile.gold) {
            restored += 1;
            if pile.guid <= newest_known {
                failures.push(format!("restored pile {} (was {}) did not take a new item GUID", pile.guid, first.guid));
            }
            if pile.action != ACTION_ADD_TO_GROUND {
                failures.push(format!("restored pile {} action {} (CreateUnit sets UNITFLAG_INITSEEDSET: 0)", pile.guid, pile.action));
            }
        }
    }
    eprintln!("gold second visit: {kept} kept, {restored} restored of {} known piles, {revealed} revealed again", known.len());
    if kept + restored == 0 {
        failures.push(format!("no known pile revealed again at {found_at:#x}: {again:?}"));
    }
    // Restoration can reorder piles relative to their placeholder, so check each pile separately.
    check_piles(&hero, &log, &tables, &again, &mut failures, "second visit", false);
    // The first visit's GUIDs of restored piles are gone; pick from what the second visit showed.
    let current_piles = again.len();
    piles.extend(again);
    assert!(failures.is_empty(), "{failures:#?}");

    // Pick up a pile the second visit showed. The walk around may have taken its room
    // out of view (0x0A), so walk back to its cell until it is on the client's ground again; the
    // pickup's 0x0A must follow the 0x16.
    let gold_before = last_gold(&hero).expect("the gold stat");
    let candidates: Vec<(u32, u32, [i32; 2])> = piles.iter().rev().take(current_piles).map(|pile| (pile.guid, pile.gold, pile.cell)).collect();
    assert!(!candidates.is_empty(), "a pile of the second visit");
    // Piles a pickup was sent for: GUID, amount and the item event index at the first 0x16.
    let mut sent: Vec<(u32, u32, usize)> = Vec::new();
    // Every 0x16 sent: GUID, amount and the item event index at that 0x16.
    let mut orders: Vec<(u32, u32, usize)> = Vec::new();
    hero.send(&select_right_skill(SKILL_TELEPORT));
    gold_exchange(&mut hero, &mut log);
    let mut casts = 0u32;
    let mut casting_until = 0;
    let mut tries: BTreeMap<u32, u32> = BTreeMap::new();
    let mut current: Option<(u32, u32, [i32; 2])> = None;
    let mut since = 0u32;
    let mut gold_changed = false;
    for attempt in 0..4 * STEP_BUDGET {
        if last_gold(&hero) != Some(gold_before) {
            gold_changed = true;
            break;
        }
        if attempt < casting_until {
            gold_exchange(&mut hero, &mut log);
            continue;
        }
        let pos = hero.position().expect("own position after returning to the waypoint");
        // Prefer visible piles with a clear approach, rotating to another pile on a long stall.
        if current.is_none() || since >= 150 {
            let crowd = |cell: [i32; 2]| hero.monsters.values().filter(|monster| monster.alive && distance(monster.at, cell) <= 6).count();
            current = candidates
                .iter()
                .copied()
                .min_by_key(|&(guid, _, cell)| (tries.get(&guid).copied().unwrap_or(0), !hero.ground.contains_key(&guid), crowd(cell), distance(pos, cell)));
            *tries.entry(current.unwrap().0).or_default() += 1;
            since = 0;
        }
        since += 1;
        let (target, amount, at) = current.unwrap();
        // A nearby monster need not block the walk or a direct pickup. Give the
        // server's item approach time to run before trying to cross a pack.
        let (dx, dy) = ((pos[0] - at[0]).abs(), (pos[1] - at[1]).abs());
        let can_order = 2 * dx.max(dy) + dx.min(dy) <= 40 && hero.ground.contains_key(&target);
        if can_order && attempt % 12 == 0 {
            if !sent.iter().any(|&(guid, _, _)| guid == target) {
                sent.push((target, amount, hero.item_events.len()));
            }
            orders.push((target, amount, hero.item_events.len()));
            hero.send(&pickup_ground(target));
        } else if since.min(hero.idle) >= 35 && distance(pos, at) > 1 {
            // Use short hops toward the observed cell and let the cast finish
            // before sending a new order. Killing blockers can add unrelated gold.
            let leg = [0, 1].map(|axis| pos[axis] + (at[axis] - pos[axis]).clamp(-15, 15));
            hero.send(&cast_right_at(leg));
            casts += 1;
            casting_until = attempt + 13;
        } else if !can_order {
            hero.approach(at, 1);
        }
        gold_exchange(&mut hero, &mut log);
    }
    for _ in 0..5 {
        gold_exchange(&mut hero, &mut log);
    }
    assert!(!orders.is_empty(), "never reached pickup range (tries {tries:?}, {casts} Teleport casts): {}", hero.summary());
    assert!(gold_changed, "no pile picked up (pickups sent for {sent:?}, tries {tries:?}, {casts} Teleport casts): {}", hero.summary());
    // A later 0x16 replaces an earlier walk. Leaving view also sends 0x0A, so
    // match the latest pickup order with both removal and the credited amount.
    let gold_after = last_gold(&hero).expect("the gold stat");
    let removed: Vec<(u32, u32)> = orders.iter().filter(|&&(guid, _, from)| hero.item_events[from..].contains(&(0x0A, guid))).map(|&(guid, amount, _)| (guid, amount)).collect();
    let credited = |amount: u32| (gold_before + amount).min(LEVEL * 10_000);
    let Some(&(target, amount)) = removed.iter().rev().find(|&&(_, amount)| credited(amount) == gold_after) else {
        panic!("PickingGold: {gold_before} -> {gold_after}, no 0x0A'd pile a pickup was sent for holds that amount: {removed:?} of orders {orders:?}, {}", hero.summary());
    };
    eprintln!("gold: picked pile {target} ({amount} gold) after tries {tries:?}, {casts} Teleport casts");
    let expected = credited(amount);
    assert_eq!(gold_after, expected, "PickingGold: {gold_before} + {amount}");

    // The departure save carries the gold; the restarted process loads it.
    hero.send(&[0x69]);
    hero.drain_to_end();
    drop(hero);
    drop(server.child.stdin.take());
    server.finish();
    let written = fs::read(&save_path).unwrap();
    let (stats, _) = saved_state(&written, &items);
    assert_eq!(stats.get(&u32::from(STAT_GOLD)).copied(), Some(expected), "the saved gold");

    let (mut server, mut hero) = start(&data, &save_path, &peer_path, seed);
    for _ in 0..10 {
        gold_exchange(&mut hero, &mut log);
    }
    assert_eq!(last_gold(&hero), Some(expected), "the rejoin's gold stat");
    hero.send(&[0x69]);
    hero.drain_to_end();
    drop(hero);
    drop(server.child.stdin.take());
    server.finish();
}
