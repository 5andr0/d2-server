//! Compare fixed-seed act travel, red portal, gambling and pickup scenarios.
//! Each uses an authored save and a common map seed for all acts. After general
//! packet normalization, [`act_views`] groups messages by waypoint request,
//! transmutation, portal entry, gamble screen, item reveal, healing or corpse pickup.
//!
//! Environment: as the harness (`D2_SERVER_EXPECTED_SERIES`, `D2_SERVER_SERIES_OUT`), plus
//! `D2_SERVER_ACT_SERIES_ONLY` (comma-separated scenario names) to run a subset.

use super::*;
use d2_items::items::{ItemBase, decode_item_bits};

/// Levels.txt ids of the act tour and the red portals.
const LUT_GHOLEIN: u8 = 0x28;
const DRY_HILLS: u8 = 0x2a;
const KURAST_DOCKS: u8 = 0x4b;
const SPIDER_FOREST: u8 = 0x4c;
const COW_LEVEL: u8 = 0x27;

/// Quest records start at byte 345. Each occupies two bytes with bit 0 for completion.
const QUEST_RECORD: usize = 345;
const QUEST_DEN: usize = 1;
const QUEST_ANDARIEL: usize = 6;
const QUEST_SEVEN_TOMBS: usize = 14;
const QUEST_TERRORS_END: usize = 26;
const QUEST_EVE: usize = 40;

const RED_PORTAL: u16 = 0x3c;
const BUTTON_CLOSE_CUBE: u16 = 0x17;
const BUTTON_TRANSMUTE: u16 = 0x18;
const BUFFER_CUBE: u32 = 3;

/// MonStats rows of Gheed and Akara.
const GHEED: u16 = 0x93;
const AKARA: u16 = 0x94;
const MENU_GAMBLE: u32 = 2;
/// Buy mode 2 in the 0x32 flags selects gambling.
const BUY_GAMBLE: u32 = 2;
const RIGHT_ARM: u8 = 4;

const TOURIST: CharacterFixture = CharacterFixture { name: "CapTour", ..PRIMARY_CHARACTER };
const COWHERD: CharacterFixture = CharacterFixture { name: "CapCow", ..PRIMARY_CHARACTER };
const PANDEMONIC: CharacterFixture = CharacterFixture { name: "CapPand", ..PRIMARY_CHARACTER };
const GAMBLER: CharacterFixture = CharacterFixture { name: "CapGamble", ..PRIMARY_CHARACTER };
const MOURNER: CharacterFixture = CharacterFixture { name: "CapBody", ..PRIMARY_CHARACTER };

/// `ALPHA_STATS` at level 1 with 499 experience (500 is level 2, experience.txt) and gold:
/// one Blood Moor kill triggers a level-up and refreshes the gamble screen.
const GAMBLER_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 1),
    (13, 499),
    (14, 10_000),
    (15, 200_000),
];
/// Akara heals the injured caster. Low maximum life makes a corpse available
/// for recovery after a fight in the Blood Moor.
const MOURNER_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 5 << 8),
    (7, 40 << 8),
    (8, 10 << 8),
    (9, 90 << 8),
    (10, 10 << 8),
    (11, 90 << 8),
    (12, 1),
];
/// The uber stats of `realm_live_world_ubers.rs` (Hell, level 99).
const PANDEMONIC_STATS: &[(u32, u32)] = &[
    (0, 150),
    (1, 50),
    (2, 150),
    (3, 100),
    (6, 8000 << 8),
    (7, 8000 << 8),
    (8, 200 << 8),
    (9, 200 << 8),
    (10, 2000 << 8),
    (11, 2000 << 8),
    (12, 99),
];

const STEP: u32 = 300;
const OPERATOR: CharacterFixture = CharacterFixture { name: "CapObjects", ..PRIMARY_CHARACTER };
const JAIL_LEVEL_1: u8 = 0x1d;
/// The fixed seed route from the Jail Level 1 waypoint to its barrel room.
const JAIL_BARREL_STEPS: [[i32; 2]; 2] = [[17782, 5349], [17782, 5338]];
const STASH: u16 = 0x10b;
const EXPLODING_BARREL: u16 = 0xb;
const BUTTON_CLOSE_STASH: u16 = 0x12;
/// `interact_type` bit of a locked chest.
const LOCKED: u8 = 0x80;

/// Scenario difficulty and join timeout. The first Hell join builds all 28 Act V levels.
struct ActScenario {
    base: Scenario,
    difficulty: u8,
    join_timeout: Duration,
}

fn unit_command(opcode: u8, unit_type: u32, guid: u32) -> Vec<u8> {
    let mut packet = vec![opcode];
    packet.extend_from_slice(&unit_type.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

fn words(opcode: u8, words: &[u32]) -> Vec<u8> {
    let mut packet = vec![opcode];
    for word in words {
        packet.extend_from_slice(&word.to_le_bytes());
    }
    packet
}

fn click(button: u16) -> Vec<u8> {
    let mut packet = vec![0x4F];
    packet.extend_from_slice(&button.to_le_bytes());
    packet.extend_from_slice(&[0; 4]);
    packet
}

fn idle(seat: &mut Seat, frames: u32) {
    for _ in 0..frames {
        exchange_one(seat);
    }
}

fn set_quest(save: &mut [u8], quest: usize) {
    save[QUEST_RECORD + 2 * quest] |= 1;
}

fn set_waypoints(save: &mut [u8], data: &Path, levels: &[u8]) {
    assert_eq!(&save[WAYPOINT_NORMAL_BITS - 2..WAYPOINT_NORMAL_BITS], &[0x02, 0x01]);
    for &level in levels {
        let id = waypoint_id(data, usize::from(level));
        assert_ne!(id, 0xff, "level {level:#x} has no waypoint");
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
}

/// Distance between two size-2 units.
fn unit_distance(a: [i32; 2], b: [i32; 2]) -> i32 {
    const GRID: [i8; 64] = [
        -1, 0, 1, 2, 3, 4, 5, 6, 0, 0, 1, 2, 3, 4, 5, 6, 1, 1, 1, 2, 3, 4, 5, 6, 2, 2, 2, 3, 4, 5, 6, 7, 3, 3, 3, 4, 5, 6, 7, 8, 4, 4, 4, 5, 6, 7,
        8, 9, 5, 5, 5, 6, 7, 8, 9, 10, 6, 6, 6, 7, 8, 9, 10, 11,
    ];
    let dx = (a[0] - b[0]).abs();
    let dy = (a[1] - b[1]).abs();
    if dx < 8 && dy < 8 {
        return i32::from(GRID[(dx + dy * 8) as usize]).max(0);
    }
    let (ex, ey) = ((dx - 2).max(0), (dy - 2).max(0));
    if ex > ey { ey + ex * 2 } else { ex + ey * 2 }
}

fn owned(seat: &Seat, code: &[u8; 4]) -> Option<u32> {
    seat.owned.iter().find(|(_, (owned, _))| owned == code).map(|(&guid, _)| guid)
}

/// The waypoint nearest the seat; 0x13 on it every 10 exchanges until a new 0x63 arrives. Its
/// GUID. A waypoint arrival stands on the destination's waypoint, so no walk is scripted.
fn open_waypoint_here(seat: &mut Seat, classes: &BTreeSet<u16>, steps: &mut Vec<String>) -> Option<u32> {
    let menus = seat.waypoint_menus.len();
    let mut attempt = 0;
    let opened = until(seat, STEP, |seat| {
        if seat.waypoint_menus.len() > menus {
            return true;
        }
        let at = seat.position().unwrap();
        if attempt % 10 == 0
            && let Some(guid) = seat.objects.iter().filter(|(_, (class, _))| classes.contains(class)).min_by_key(|(_, (_, wp))| distance(at, *wp)).map(|(&g, _)| g)
        {
            seat.send(&interact_object(guid));
        }
        attempt += 1;
        false
    });
    if !opened {
        steps.push(format!("STOP: no waypoint menu at {:?}: {}", seat.position(), seat.summary()));
        return None;
    }
    let guid = *seat.waypoint_menus.last().unwrap();
    steps.push(format!("waypoint {guid} menu at {:?}", seat.position()));
    Some(guid)
}

/// Take waypoints from the Rogue Encampment through Lut Gholein and Dry Hills
/// to Kurast Docks, then visit the Spider Forest and return.
fn act_tour_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}, join ops {:02x?}", seat.position(), seat.join_ops));
    idle(seat, 10);
    let classes = waypoint_classes(data);
    let Some(waypoint) = open_town_waypoint(seat, data, steps) else { return };
    if !take_waypoint(seat, waypoint, LUT_GHOLEIN) {
        return steps.push(format!("STOP: the Rogue waypoint did not take the tourist to Lut Gholein: {}", seat.summary()));
    }
    idle(seat, 40);
    steps.push(format!("Lut Gholein at {:?}, areas {:?}, {} objects, {} monsters", seat.position(), seat.areas, seat.objects.len(), seat.monsters.len()));
    for level in [DRY_HILLS, KURAST_DOCKS, SPIDER_FOREST, KURAST_DOCKS] {
        let Some(waypoint) = open_waypoint_here(seat, &classes, steps) else { return };
        if !take_waypoint(seat, waypoint, level) {
            return steps.push(format!("STOP: the waypoint {waypoint} did not take the tourist to {level:#x}: {}", seat.summary()));
        }
        idle(seat, 40);
        steps.push(format!("level {level:#x} at {:?}, areas {:?}, {} objects, {} monsters", seat.position(), seat.areas, seat.objects.len(), seat.monsters.len()));
    }
}

/// Opens the cube at the own position and transmutes; the new red portal's GUID and place.
fn transmute_red_portal(seat: &mut Seat, cube: u32, steps: &mut Vec<String>) -> Option<(u32, [i32; 2])> {
    let known: BTreeSet<u32> = seat.objects.iter().filter(|(_, (class, _))| *class == RED_PORTAL).map(|(&g, _)| g).collect();
    let at = seat.position().unwrap();
    seat.send(&use_item_at(cube, at));
    idle(seat, 4);
    seat.send(&click(BUTTON_TRANSMUTE));
    let mut portal = None;
    until(seat, STEP, |seat| {
        portal = seat.objects.iter().find(|(guid, (class, _))| *class == RED_PORTAL && !known.contains(guid)).map(|(&g, &(_, at))| (g, at));
        portal.is_some()
    });
    idle(seat, 6);
    seat.send(&click(BUTTON_CLOSE_CUBE));
    idle(seat, 6);
    match portal {
        Some(portal) => steps.push(format!("transmute at {at:?}: red portal {portal:?}")),
        None => steps.push(format!("STOP: no red portal after the transmute: {}", seat.summary())),
    }
    portal
}

/// Through the red portal (0x13 every 10 exchanges) until the seat warps into `level`.
fn enter_red_portal(seat: &mut Seat, (guid, at): (u32, [i32; 2]), level: u8, steps: &mut Vec<String>) -> bool {
    let before = warps(seat);
    let mut attempt = 0;
    let entered = until(seat, STEP, |seat| {
        if warps(seat) > before && seat.areas.contains(&level) {
            return true;
        }
        if seat.approach(at, 4) && attempt % 10 == 0 {
            seat.send(&interact_object(guid));
        }
        attempt += 1;
        false
    });
    idle(seat, 30);
    steps.push(format!(
        "red portal {guid} into {level:#x}: {entered}, at {:?}, areas {:?}, red portals {:?}",
        seat.position(),
        seat.areas,
        seat.objects.iter().filter(|(_, (c, _))| *c == RED_PORTAL).collect::<Vec<_>>()
    ));
    entered
}

/// Combine Wirt's Leg and a Tome of Town Portal at the join spot. Wait for
/// 0x51, 0x60 and 0x0E to link the Cow Level portal before the round trip.
fn cow_script(seat: &mut Seat, _data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}", seat.position()));
    idle(seat, 10);
    let Some(cube) = owned(seat, b"box ") else { return steps.push(format!("STOP: no cube: {}", seat.summary())) };
    let Some(portal) = transmute_red_portal(seat, cube, steps) else { return };
    idle(seat, 20);
    if !enter_red_portal(seat, portal, COW_LEVEL, steps) {
        return;
    }
    let back = seat.objects.iter().find(|(guid, (class, _))| *class == RED_PORTAL && **guid != portal.0).map(|(&g, &(_, at))| (g, at));
    let Some(back) = back else { return steps.push(format!("STOP: no Cow Level red portal: {:?}", seat.objects)) };
    enter_red_portal(seat, back, 1, steps);
}

/// In Hell Harrogath, three keys open a random unopened mini-Uber level.
/// Move aside and combine three organs to open Uber Tristram.
fn pandemonium_script(seat: &mut Seat, _data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}, areas {:?}", seat.position(), seat.areas));
    idle(seat, 10);
    let Some(cube) = owned(seat, b"box ") else { return steps.push(format!("STOP: no cube: {}", seat.summary())) };
    let Some(mini) = transmute_red_portal(seat, cube, steps) else { return };
    steps.push(format!("mini-Uber portal {mini:?}"));
    // A few steps aside, so the next portal finds free room.
    let at = seat.position().unwrap();
    let aside = [at[0] + 6, at[1]];
    until(seat, STEP, |seat| seat.approach(aside, 1));
    idle(seat, 6);
    let at = seat.position().unwrap();
    seat.send(&use_item_at(cube, at));
    idle(seat, 4);
    for (index, code) in [b"dhn ", b"bey ", b"mbr "].into_iter().enumerate() {
        let Some(organ) = owned(seat, code) else { return steps.push(format!("STOP: no organ {code:?}")) };
        seat.send(&[0x19].into_iter().chain(organ.to_le_bytes()).collect::<Vec<_>>());
        idle(seat, 4);
        seat.send(&words(0x18, &[organ, index as u32, 0, BUFFER_CUBE]));
        idle(seat, 4);
    }
    seat.send(&click(BUTTON_CLOSE_CUBE));
    idle(seat, 4);
    let Some(finale) = transmute_red_portal(seat, cube, steps) else { return };
    steps.push(format!("Uber Tristram portal {finale:?}"));
    idle(seat, 20);
}

/// The gamble screen rows of one 0x38 menu 2: (row GUID, item code).
fn gamble_rows(frames: &[Vec<u8>]) -> Vec<(u32, [u8; 4])> {
    frames
        .iter()
        .filter_map(|frame| match ServerMessage::decode(frame) {
            Ok(ServerMessage::ItemWorld(item)) => match decode_item_bits(&item.bits).base {
                Some(ItemBase::Code(code)) => Some((item.item_id, code.0)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Approach within five subtiles and return the NPC's GUID. Search southwest
/// for Gheed and east along the route for Akara.
/// The town start into the Blood Moor and on to its south-east: the first 58 waypoints of
/// the collision-derived Den of Evil walk (`series_town_route.rs`
/// `SERIES_START_TO_DEN`, open 3x3 footprints). The Rust live world
/// populates the moor only past x 4690 on this seed, out of `LIVE_ROUTE`'s reach.
const MOOR_ROUTE: &[[u16; 2]] = &[
    [4481, 4628], [4488, 4627], [4496, 4627], [4504, 4627], [4512, 4627], [4520, 4627],
    [4525, 4630], [4533, 4630], [4541, 4630], [4547, 4632], [4549, 4638], [4553, 4642],
    [4560, 4643], [4568, 4643], [4576, 4643], [4584, 4643], [4592, 4643], [4600, 4643],
    [4608, 4643], [4616, 4643], [4624, 4643], [4632, 4643], [4640, 4643], [4644, 4647],
    [4645, 4654], [4652, 4655], [4660, 4655], [4668, 4655], [4676, 4655], [4684, 4655],
    [4692, 4655], [4700, 4655], [4708, 4655], [4713, 4658], [4721, 4658], [4727, 4660],
    [4727, 4668], [4727, 4676], [4727, 4684], [4727, 4692], [4727, 4700], [4727, 4708],
    [4732, 4711], [4734, 4717], [4742, 4717], [4747, 4720], [4755, 4720], [4763, 4720],
    [4771, 4720], [4779, 4720], [4787, 4720], [4795, 4720], [4803, 4720], [4811, 4720],
    [4813, 4726], [4813, 4734], [4817, 4738],
];
/// The first `MOOR_ROUTE` waypoint inside the Blood Moor.
const MOOR_FROM: usize = 17;

/// Back and forth along the moor part of `MOOR_ROUTE`; off the route (after a chase) it
/// rejoins at the nearest waypoint.
fn moor_patrol(seat: &mut Seat, index: &mut usize, forward: &mut bool) {
    let Some(at) = seat.position() else { return };
    if distance(at, cell(MOOR_ROUTE[*index])) > 12 {
        *index = (MOOR_FROM..MOOR_ROUTE.len()).min_by_key(|&i| distance(cell(MOOR_ROUTE[i]), at)).unwrap();
    }
    if seat.approach(cell(MOOR_ROUTE[*index]), 2) {
        if *forward && *index + 1 == MOOR_ROUTE.len() {
            *forward = false;
        } else if !*forward && *index == MOOR_FROM {
            *forward = true;
        }
        *index = if *forward { *index + 1 } else { *index - 1 };
    }
}

/// The open route from the town start to an NPC's corner of the encampment.
fn town_spokes(class: u16) -> Vec<[i32; 2]> {
    if class == GHEED {
        vec![[4456, 4628], [4473, 4628], [4473, 4656], [4456, 4668], [4444, 4672]]
    } else {
        LIVE_ROUTE[..8].iter().map(|&p| cell(p)).chain([[4532, 4612]]).collect()
    }
}

/// Back out of an NPC's corner along its spokes, up to the one nearest the town start: the
/// straight line from the NPC to the route runs into the fences (a direct path stops
/// there), and Gheed's first spoke lies west of the start, where a town NPC blocked the leg back.
fn leave_town_npc(seat: &mut Seat, class: u16) {
    let spokes = town_spokes(class);
    let start = cell(MOOR_ROUTE[0]);
    let last = (0..spokes.len()).min_by_key(|&i| distance(spokes[i], start)).unwrap();
    for &spoke in spokes[last..].iter().rev() {
        seat.order = None;
        until(seat, 120, |seat| seat.approach(spoke, 2));
    }
}

fn find_town_npc(seat: &mut Seat, class: u16, steps: &mut Vec<String>) -> Option<u32> {
    let found = |seat: &Seat| seat.monsters.iter().find(|(_, m)| m.class == class && m.alive).map(|(&g, _)| g);
    let spokes = town_spokes(class);
    // Both NPCs are in view early, but the straight line to them runs into the camp fences and
    // tents: always walk the whole open route first, then close in.
    for &spoke in &spokes {
        seat.order = None;
        until(seat, 120, |seat| seat.approach(spoke, 2));
    }
    let Some(guid) = found(seat) else {
        steps.push(format!("STOP: NPC {class:#x} not in view: {}", seat.summary()));
        return None;
    };
    let close_in = |seat: &mut Seat| until(seat, STEP, |seat| seat.monsters.get(&guid).is_some_and(|m| m.at != [0, 0]) && seat.approach(seat.monsters[&guid].at, 5));
    let mut reached = close_in(seat);
    if !reached {
        // The NPC wandered behind an obstacle: retrace the spoke nearest to it and retry once.
        let at = seat.monsters.get(&guid).map_or([0, 0], |m| m.at);
        if let Some(&spoke) = spokes.iter().min_by_key(|&&s| unit_distance(s, at)) {
            seat.order = None;
            until(seat, 120, |seat| seat.approach(spoke, 2));
            reached = close_in(seat);
        }
    }
    if !reached {
        steps.push(format!("STOP: NPC {class:#x} ({guid}) out of reach: {}", seat.summary()));
        return None;
    }
    steps.push(format!("NPC {class:#x} ({guid}) at {:?}, seat at {:?}", seat.monsters[&guid].at, seat.position()));
    Some(guid)
}

/// 0x13 every 12 exchanges until the NPC's 0x27, then 0x2F.
fn talk(seat: &mut Seat, npc: u32, steps: &mut Vec<String>) -> bool {
    let infos = seat.npc_infos.len();
    let mut attempt = 0;
    let greeted = until(seat, STEP, |seat| {
        if seat.npc_infos[infos..].iter().any(|&(_, guid, _)| guid == npc) {
            return true;
        }
        if attempt % 12 == 0 {
            seat.send(&unit_command(0x13, UNIT_MONSTER, npc));
        }
        attempt += 1;
        false
    });
    if !greeted {
        steps.push(format!("STOP: no 0x27 from {npc}: {}", seat.summary()));
        return false;
    }
    seat.send(&unit_command(0x2F, UNIT_MONSTER, npc));
    idle(seat, 4);
    true
}

fn open_gamble(seat: &mut Seat, gheed: u32, steps: &mut Vec<String>) -> Vec<(u32, [u8; 4])> {
    let shop = seat.shop.len();
    seat.send(&words(0x38, &[MENU_GAMBLE, gheed, 0]));
    until(seat, STEP, |seat| seat.shop.len() > shop);
    idle(seat, 4);
    let rows = gamble_rows(&seat.shop[shop..]);
    steps.push(format!(
        "gamble screen: {} rows {:?}",
        rows.len(),
        rows.iter().map(|(g, c)| format!("{g}:{}", String::from_utf8_lossy(c).trim_end())).collect::<Vec<_>>()
    ));
    rows
}

/// Rings and amulets use the flat `gamble cost` from misc.txt.
fn ring_gamble_cost(data: &Path, code: &[u8; 4]) -> u32 {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let misc = Table::parse("misc", &archives.read(r"data\global\excel\misc.txt").unwrap().unwrap().bytes);
    let code = String::from_utf8_lossy(code).trim_end().to_owned();
    let row = misc.records().into_iter().find(|row| misc.get(row, "code") == code).expect("misc row");
    misc.int(row, "gamble cost") as u32
}

/// Buy a ring or amulet from Gheed (0x32 mode 2), reveal it (0x37), level up
/// in the Blood Moor and reopen the refreshed gamble screen.
fn gamble_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}", seat.position()));
    idle(seat, 10);
    let Some(gheed) = find_town_npc(seat, GHEED, steps) else { return };
    if !talk(seat, gheed, steps) {
        return;
    }
    let rows = open_gamble(seat, gheed, steps);
    let Some(&(row, code)) = rows.iter().find(|(_, code)| matches!(code, b"rin " | b"amu ")) else {
        return steps.push("STOP: no ring or amulet row".into());
    };
    let cost = ring_gamble_cost(data, &code);
    let deals = seat.transactions.len();
    seat.send(&words(0x32, &[gheed, row, BUY_GAMBLE, cost]));
    until(seat, STEP, |seat| seat.transactions.len() > deals);
    idle(seat, 6);
    let Some(&(kind, result, bought, gold)) = seat.transactions.get(deals) else {
        return steps.push(format!("STOP: no 0x2A for the gamble buy of {row}: {}", seat.summary()));
    };
    steps.push(format!("gamble buy {row} ({}, {cost}): 0x2A {:?}", String::from_utf8_lossy(&code), (kind, result, bought, gold)));
    let frames = seat.item_messages.len();
    seat.send(&words(0x37, &[bought]));
    idle(seat, 10);
    steps.push(format!("0x37 reveal of {bought}: {} item messages", seat.item_messages.len() - frames));
    seat.send(&unit_command(0x30, UNIT_MONSTER, gheed));
    idle(seat, 4);
    // One kill in the Blood Moor: level 2 (0x1D stat 12).
    leave_town_npc(seat, GHEED);
    seat.order = None;
    if !walk(seat, MOOR_ROUTE[..MOOR_FROM + 3].iter().copied()) {
        return steps.push(format!("STOP: the route into the Blood Moor stalled: {}", seat.summary()));
    }
    let levelled = |seat: &Seat| seat.attributes.iter().any(|&(stat, value)| stat == 12 && value == 2);
    let mut skip = BTreeSet::new();
    let mut hunted = None::<(u32, u32)>;
    let (mut route, mut forward) = (MOOR_FROM + 3, true);
    let up = until(seat, 3000, |seat| {
        if levelled(seat) {
            return true;
        }
        // Town NPCs are monsters too: hunt only moor monsters, and only from outside the camp.
        let outside = !in_town(seat.position().unwrap());
        match seat.nearest_monster(&skip).filter(|(_, m)| outside && distance(seat.position().unwrap(), m.at) <= 30 && !in_town(m.at)) {
            Some((guid, m)) => {
                let since = match hunted {
                    Some((g, since)) if g == guid => since,
                    _ => {
                        hunted = Some((guid, seat.exchanges));
                        seat.exchanges
                    }
                };
                if seat.exchanges - since > 400 {
                    skip.insert(guid);
                } else if seat.approach(m.at, 2) && seat.exchanges % 4 == 0 {
                    seat.attack(UNIT_MONSTER, guid);
                }
            }
            None => moor_patrol(seat, &mut route, &mut forward),
        }
        false
    });
    if !up {
        return steps.push(format!("STOP: no level-up: gains {}, attributes {:?}: {}", seat.experience_gains, seat.attributes, seat.summary()));
    }
    idle(seat, 10);
    steps.push(format!("level 2 at {:?} after {} exchanges", seat.position(), seat.exchanges));
    // Back along the route into the encampment, to Gheed: a pack around the seat blocks the
    // walk, so each try first fights every moor monster within 8 subtiles.
    let mut home = false;
    for _ in 0..4 {
        clear_around(seat, 8);
        let here = seat.position().unwrap();
        let from = (0..MOOR_ROUTE.len()).min_by_key(|&i| distance(cell(MOOR_ROUTE[i]), here)).unwrap();
        seat.order = None;
        if walk(seat, MOOR_ROUTE[..=from].iter().rev().copied()) {
            home = true;
            break;
        }
    }
    if !home {
        return steps.push(format!("STOP: the way back stalled: {}", seat.summary()));
    }
    let Some(gheed) = find_town_npc(seat, GHEED, steps) else { return };
    if !talk(seat, gheed, steps) {
        return;
    }
    let again = open_gamble(seat, gheed, steps);
    steps.push(format!("refreshed: {}", again.iter().map(|r| r.0).collect::<BTreeSet<_>>() != rows.iter().map(|r| r.0).collect::<BTreeSet<_>>()));
    seat.send(&unit_command(0x30, UNIT_MONSTER, gheed));
    idle(seat, 4);
}

/// Step to a spot 7 or 8 subtiles from the NPC and return the distance.
/// Fight the moor monsters within `reach` subtiles of the seat until none is left (or the
/// budget runs out).
fn clear_around(seat: &mut Seat, reach: i32) {
    let mut skip = BTreeSet::new();
    let mut hunted = None::<(u32, u32)>;
    until(seat, 1500, |seat| {
        let here = seat.position().unwrap();
        let Some((guid, m)) = seat.nearest_monster(&skip).filter(|(_, m)| distance(here, m.at) <= reach && !in_town(m.at)) else { return true };
        let since = match hunted {
            Some((g, since)) if g == guid => since,
            _ => {
                hunted = Some((guid, seat.exchanges));
                seat.exchanges
            }
        };
        if seat.exchanges - since > 300 {
            skip.insert(guid);
        } else if seat.approach(m.at, 2) && seat.exchanges % 4 == 0 {
            seat.attack(UNIT_MONSTER, guid);
        }
        false
    });
}

fn walk_band(seat: &mut Seat, npc: u32) -> Option<i32> {
    // Every cell 7-8 units from the NPC, nearest to the seat first (the hut walls block some).
    // The NPC may wander between legs, so the goals are rebuilt from its latest position and
    // the band is measured after each walk wherever the seat stopped.
    let band = |seat: &Seat| {
        let distance = unit_distance(seat.position()?, seat.monsters.get(&npc)?.at);
        (7..=8).contains(&distance).then_some(distance)
    };
    let mut tried = BTreeSet::new();
    for _ in 0..24 {
        if let Some(distance) = band(seat) {
            return Some(distance);
        }
        let at = seat.monsters.get(&npc)?.at;
        let here = seat.position()?;
        let goal = (-9..=9)
            .flat_map(|dx| (-9..=9).map(move |dy| [at[0] + dx, at[1] + dy]))
            .filter(|&cell| (7..=8).contains(&unit_distance(cell, at)) && !tried.contains(&cell))
            .min_by_key(|&cell| unit_distance(cell, here))?;
        tried.insert(goal);
        seat.order = None;
        until(seat, 60, |seat| seat.approach(goal, 0) || seat.idle >= 6);
        idle(seat, 2);
    }
    band(seat)
}

/// Approach Akara from 7–8 subtiles to trigger a walk and healing. After dying
/// in the Blood Moor, resurrect and equip the spare axe. Clicking the corpse
/// from 20..=0x32 subtiles away tests the walk and the right-arm slot conflict.
fn body_script(seat: &mut Seat, _data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}", seat.position()));
    idle(seat, 10);
    let own = seat.guid.unwrap();
    let Some(akara) = find_town_npc(seat, AKARA, steps) else { return };
    if !talk(seat, akara, steps) {
        return;
    }
    idle(seat, 10);
    steps.push(format!("healer greeting: attributes {:?}, Akara sounds {:?}", seat.attributes, seat.monster_sounds.iter().filter(|s| s.0 == akara).collect::<Vec<_>>()));
    seat.send(&unit_command(0x30, UNIT_MONSTER, akara));
    idle(seat, 4);
    match walk_band(seat, akara) {
        Some(band) => {
            let infos = seat.npc_infos.len();
            seat.send(&unit_command(0x13, UNIT_MONSTER, akara));
            let greeted = until(seat, STEP, |seat| seat.npc_infos[infos..].iter().any(|&(_, guid, _)| guid == akara));
            steps.push(format!("0x13 from {band} subtiles: greeted {greeted} at {:?}", seat.position()));
            seat.send(&unit_command(0x30, UNIT_MONSTER, akara));
            idle(seat, 4);
        }
        None => {
            steps.push(format!("no 7-8 subtile spot near Akara: {}", seat.summary()));
            // Retrace the town route out of the hut corner to reach interaction range.
            leave_town_npc(seat, AKARA);
        }
    }
    // Die in the Blood Moor beside a monster.
    let here = seat.position().unwrap();
    let from = (0..=MOOR_FROM + 3).min_by_key(|&i| distance(cell(MOOR_ROUTE[i]), here)).unwrap();
    seat.order = None;
    if !walk(seat, MOOR_ROUTE[from..MOOR_FROM + 3].iter().copied()) {
        return steps.push(format!("STOP: the route into the Blood Moor stalled: {}", seat.summary()));
    }
    let (mut route, mut forward) = (MOOR_FROM + 3, true);
    let mut death_at = None;
    let died = until(seat, 4000, |seat| {
        if seat.dead() {
            death_at = seat.position();
            return true;
        }
        // Chase only from outside the camp: a moor monster seen through the palisade stalls the
        // walk at the wall.
        let outside = !in_town(seat.position().unwrap());
        match seat.nearest_monster(&BTreeSet::new()).filter(|(_, m)| outside && distance(seat.position().unwrap(), m.at) <= 30 && !in_town(m.at)) {
            Some((_, m)) => {
                seat.approach(m.at, 1);
            }
            None => moor_patrol(seat, &mut route, &mut forward),
        }
        false
    });
    let Some(death_at) = death_at.filter(|_| died) else { return steps.push(format!("STOP: no death: {}", seat.summary())) };
    steps.push(format!("dead at {death_at:?} after {} exchanges", seat.exchanges));
    let mut attempt = 0;
    let back = until(seat, 1000, |seat| {
        if seat.samples.iter().rev().take(4).any(|s| matches!(s, Sample::Warp(at) if in_town(*at))) {
            return true;
        }
        if attempt % 20 == 0 {
            seat.send(&[0x41]);
        }
        attempt += 1;
        false
    });
    if !back {
        return steps.push(format!("STOP: no resurrection: {}", seat.summary()));
    }
    idle(seat, 10);
    // The spare axe onto the right arm: the body's axe will conflict.
    match owned(seat, b"hax ") {
        Some(spare) => {
            seat.send(&[0x19].into_iter().chain(spare.to_le_bytes()).collect::<Vec<_>>());
            idle(seat, 4);
            seat.send(&words(0x1A, &[spare, u32::from(RIGHT_ARM)]));
            idle(seat, 6);
            steps.push(format!("spare axe {spare} worn"));
        }
        None => steps.push(format!("no spare axe: {:?}", seat.owned)),
    }
    // Back toward the body until it is 20..=0x32 away, then 0x16 on it.
    let body = |seat: &Seat| seat.corpse_assigns.iter().rev().find(|&&(assign, owner, _)| assign && owner == own).map(|&(_, _, corpse)| corpse);
    let far = |a: [i32; 2], b: [i32; 2]| {
        let (dx, dy) = (((a[0] - b[0]).abs() - 2).max(0), ((a[1] - b[1]).abs() - 2).max(0));
        dx.min(dy) + 2 * dx.max(dy)
    };
    let mut next = 0;
    seat.order = None;
    let near = until(seat, 3000, |seat| {
        let at = seat.position().unwrap();
        if body(seat).is_some() && (20..=0x32).contains(&far(at, death_at)) {
            return true;
        }
        if next >= MOOR_ROUTE.len() {
            return false;
        }
        if seat.approach(cell(MOOR_ROUTE[next]), 2) {
            next += 1;
        }
        if far(at, death_at) < 20 {
            next = next.saturating_sub(2);
        }
        false
    });
    let Some(corpse) = body(seat).filter(|_| near) else { return steps.push(format!("STOP: the body near {death_at:?} not in range: {}", seat.summary())) };
    let start = far(seat.position().unwrap(), death_at);
    let corpses = seat.corpses.iter().filter(|&&g| g == own).count();
    seat.send(&words(0x16, &[0, corpse, 0]));
    let picked = until(seat, STEP, |seat| seat.corpses.iter().filter(|&&g| g == own).count() > corpses);
    idle(seat, 20);
    steps.push(format!("body {corpse} clicked from {start}: picked {picked}, owned {:?}", seat.owned.values().map(|(c, m)| (String::from_utf8_lossy(c).into_owned(), *m)).collect::<Vec<_>>()));
}

/// A carried item on page 1 at `(x, y)`, worn at `body_loc`, or stored in the cube (page 4).
/// Walks next to object `guid` and operates it (0x13 every 12 exchanges until its 0x0E or
/// `answered`); false when it was not reached.
fn operate_object(seat: &mut Seat, guid: u32, steps: &mut Vec<String>, answered: impl Fn(&Seat) -> bool) -> bool {
    let Some(&(class, at)) = seat.objects.get(&guid) else { return false };
    seat.order = None;
    if !until(seat, STEP, |seat| seat.approach(at, 2)) {
        steps.push(format!("STOP: object {guid} ({class:#x}) at {at:?} out of reach: {}", seat.summary()));
        return false;
    }
    let states = seat.object_states.len();
    let mut attempt = 0;
    let done = until(seat, STEP, |seat| {
        if seat.object_states[states..].iter().any(|&(g, _)| g == guid) || answered(seat) {
            return true;
        }
        if attempt % 12 == 0 {
            seat.send(&interact_object(guid));
        }
        attempt += 1;
        false
    });
    steps.push(format!("object {guid} ({class:#x}) at {at:?} operated: {done}, states {:?}", &seat.object_states[states..]));
    done
}

/// Open and close the stash, trigger a barrel chain in Jail Level 1, then
/// operate the nearest visible locked chest.
fn objects_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}", seat.position()));
    idle(seat, 10);
    let Some(stash) = seat.objects.iter().find(|(_, (class, _))| *class == STASH).map(|(&g, _)| g) else {
        return steps.push(format!("STOP: no stash: {}", seat.summary()));
    };
    let frames = seat.object_frames.len();
    if operate_object(seat, stash, steps, |seat| seat.object_frames[frames..].iter().any(|f| f.as_slice() == [0x77, 0x10])) {
        idle(seat, 6);
        seat.send(&click(BUTTON_CLOSE_STASH));
        idle(seat, 6);
    }
    seat.order = None;
    until(seat, STEP, |seat| seat.approach(cell(LIVE_TOWN_START), 3));
    let Some(waypoint) = open_town_waypoint(seat, data, steps) else { return };
    if !take_waypoint(seat, waypoint, JAIL_LEVEL_1) {
        return steps.push(format!("STOP: no warp into the Jail: {}", seat.summary()));
    }
    idle(seat, 12);
    for step in JAIL_BARREL_STEPS {
        seat.order = None;
        if !until(seat, STEP, |seat| seat.approach(step, 2)) {
            return steps.push(format!("STOP: Jail route at {step:?}: {}", seat.summary()));
        }
    }
    let at = seat.position().unwrap();
    let barrel = seat
        .objects
        .iter()
        .filter(|(guid, (class, _))| *class == EXPLODING_BARREL && seat.object_modes.get(guid).is_none_or(|&mode| mode == 0))
        .min_by_key(|(_, (_, b))| unit_distance(at, *b))
        .map(|(&g, _)| g);
    match barrel {
        Some(barrel) => {
            operate_object(seat, barrel, steps, |_| false);
            idle(seat, 40);
        }
        None => steps.push(format!("no exploding barrel in view: {:?}", seat.objects)),
    }
    let at = seat.position().unwrap();
    let chest = seat
        .object_interact
        .iter()
        .filter(|&(guid, &interact)| interact & LOCKED != 0 && seat.objects.get(guid).is_some_and(|&(_, c)| unit_distance(at, c) < 40))
        .map(|(&guid, _)| guid)
        .min_by_key(|guid| unit_distance(at, seat.objects[guid].1));
    match chest {
        Some(chest) => {
            operate_object(seat, chest, steps, |_| false);
            idle(seat, 30);
        }
        None => steps.push("no locked chest in view".to_owned()),
    }
}

fn carried(code: &[u8; 4], page: u32, x: u32, y: u32, body_loc: Option<u8>, durability: Option<i64>, quantity: Option<u32>) -> Item {
    use d2_items::item_codec::{Extended, NormalData, Quality};
    let compact = durability.is_none() && quantity.is_none() && !matches!(code, b"box ");
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | if compact { F_COMPACT } else { 0 },
        format: 101,
        mode: if body_loc.is_some() { MODE_EQUIP } else { MODE_STORED },
        ground: None,
        body_loc: body_loc.map_or(0, u32::from),
        x: if body_loc.is_some() { 0 } else { x },
        y: if body_loc.is_some() { 0 } else { y },
        page: if body_loc.is_some() { 0 } else { page },
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: (!compact).then(|| Extended {
            n_socketed: 0,
            seed: 0x0ac7_0000 ^ (page << 12) ^ (x << 4) ^ y ^ u32::from_le_bytes(*code),
            ilvl: 3,
            quality: Quality::Normal(NormalData { scroll: (code == b"tbk ").then_some(0), ..NormalData::default() }),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: durability,
            cur_dur: durability,
            gold: None,
            quantity,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn act_scenarios(data: &Path) -> Vec<ActScenario> {
    let tables = item_tables(data);
    let normal = |base| ActScenario { base, difficulty: 0, join_timeout: Duration::from_secs(20) };

    let mut tour = with_npc_intros(live_save(TOURIST, ALPHA_STATS, &[], &tables), 0x14);
    for quest in [QUEST_DEN, QUEST_ANDARIEL, QUEST_SEVEN_TOMBS] {
        set_quest(&mut tour, quest);
    }
    set_waypoints(&mut tour, data, &[1, LUT_GHOLEIN, DRY_HILLS, KURAST_DOCKS, SPIDER_FOREST]);
    finalize_character_save(&mut tour);

    let cow_items = [carried(b"box ", 1, 0, 0, None, None, None), carried(b"leg ", 4, 0, 0, None, Some(66), None), carried(b"tbk ", 4, 1, 0, None, None, Some(1))];
    let mut cow = with_npc_intros(live_save(COWHERD, ALPHA_STATS, &cow_items, &tables), 0x14);
    set_quest(&mut cow, QUEST_EVE);
    set_quest(&mut cow, QUEST_TERRORS_END);
    finalize_character_save(&mut cow);

    let pand_items = [
        carried(b"box ", 1, 0, 0, None, None, None),
        carried(b"pk1 ", 4, 0, 0, None, None, None),
        carried(b"pk2 ", 4, 1, 0, None, None, None),
        carried(b"pk3 ", 4, 2, 0, None, None, None),
        carried(b"dhn ", 1, 2, 0, None, None, None),
        carried(b"bey ", 1, 3, 0, None, None, None),
        carried(b"mbr ", 1, 4, 0, None, None, None),
    ];
    // Set expansion progression and the saved act to Act V on Hell.
    let mut pand = live_save(PANDEMONIC, PANDEMONIC_STATS, &pand_items, &tables);
    pand[0x25] = 10;
    (pand[0xa8], pand[0xa9], pand[0xaa]) = (0, 0, 0x84);
    finalize_character_save(&mut pand);

    let gamble = with_npc_intros(live_save(GAMBLER, GAMBLER_STATS, &[belt_potion(0)], &tables), 0x14);

    let body_items = [carried(b"hax ", 1, 0, 0, None, Some(24), None), carried(b"hax ", 0, 0, 0, Some(RIGHT_ARM), Some(24), None)];
    let body = with_npc_intros(live_save(MOURNER, MOURNER_STATS, &body_items, &tables), 0x14);

    let mut objects = with_npc_intros(live_save(OPERATOR, ALPHA_STATS, &[], &tables), 0x14);
    set_waypoints(&mut objects, data, &[1, JAIL_LEVEL_1]);
    finalize_character_save(&mut objects);

    vec![
        normal(Scenario { name: "act-tour", character: TOURIST, save: tour, script: act_tour_script }),
        normal(Scenario { name: "cow-portal", character: COWHERD, save: cow, script: cow_script }),
        ActScenario {
            base: Scenario { name: "pandemonium", character: PANDEMONIC, save: pand, script: pandemonium_script },
            difficulty: 2,
            join_timeout: Duration::from_secs(120),
        },
        normal(Scenario { name: "gamble", character: GAMBLER, save: gamble, script: gamble_script }),
        normal(Scenario { name: "body", character: MOURNER, save: body, script: body_script }),
        normal(Scenario { name: "objects", character: OPERATOR, save: objects, script: objects_script }),
    ]
}

/// The harness' `drive` with the scenario's join read timeout.
fn drive_act(scenario: &ActScenario, target: SocketAddr, data: &Path) -> (Vec<Chunk>, Vec<String>) {
    let recorder = record_through(target);
    let mut steps = Vec::new();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let socket = TcpStream::connect_timeout(&recorder.listen, SOCKET_TIMEOUT).unwrap();
        socket.set_nodelay(true).unwrap();
        socket.set_read_timeout(Some(scenario.join_timeout.max(Duration::from_secs(20)))).unwrap();
        socket.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        let mut wire = Inbound::new(socket);
        let mut greeting = [0; 2];
        wire.read_exact(&mut greeting).unwrap();
        wire.apply_compression_info(&greeting, &mut Vec::new());
        steps.push(format!("greeting {greeting:02x?}"));
        logon_with_token(&mut wire, scenario.base.character, SERIES_TOKEN);
        let mut seat = Seat::new(scenario.base.character.name, wire);
        for _ in 0..3 {
            let frame = next_frame(&mut seat.wire).expect("the logon reply");
            steps.push(format!("logon reply {:02x?}", &frame[..frame.len().min(8)]));
            seat.handle(&frame);
        }
        send_join_act(&mut seat.wire);
        (scenario.base.script)(&mut seat, data, &mut steps);
        let tail = leave_quietly(&mut seat);
        steps.push(format!("leave: {tail:02x?}"));
    }));
    if let Err(panic) = outcome {
        let text = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
            .unwrap_or_default();
        steps.push(format!("PANIC: {text}"));
    }
    for step in &steps {
        eprintln!("[{}] {step}", scenario.base.name);
    }
    (recorder.done.join().unwrap(), steps)
}

/// The harness' `start_rust` with `--difficulty`. The idle peer save sits in the same act and
/// difficulty as the scenario's (the live world needs two saves).
fn start_act_rust(scenario: &ActScenario, data: &Path, dir: &Path) -> (Host, SocketAddr) {
    let cap = dir.join(format!("{}-rust", scenario.base.name));
    fs::create_dir_all(&cap).unwrap();
    let save = cap.join(format!("{}.d2s", scenario.base.character.name));
    fs::write(&save, &scenario.base.save).unwrap();
    let tables = item_tables(data);
    let peer = cap.join(format!("{}.d2s", IDLE_PEER.name));
    let mut peer_save = live_save(IDLE_PEER, ALPHA_STATS, &[], &tables);
    peer_save[0x25] = scenario.base.save[0x25];
    peer_save[0xa8..0xab].copy_from_slice(&scenario.base.save[0xa8..0xab]);
    finalize_character_save(&mut peer_save);
    fs::write(&peer, peer_save).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command.args(["serve-character", "--live-world", "--huffman"]);
    if scenario.difficulty != 0 {
        command.args(["--difficulty", &scenario.difficulty.to_string()]);
    }
    command
        .arg("--data-dir")
        .arg(data)
        .arg("--save")
        .arg(&save)
        .arg("--peer-save")
        .arg(&peer)
        .args(["--game-hash", &GAME_HASH.to_string(), "--game-token", &SERIES_TOKEN.to_string()])
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed", &SERIES_SEED.to_string()])
        .stdin(Stdio::piped());
    Host::spawn(command)
}

/// Server messages from each client message `start` accepts through the next own 0x04 (or the
/// next client message `start` accepts), kept when `keep` accepts them.
fn each_window(messages: &[Msg], start: impl Fn(&Msg) -> bool, keep: impl Fn(&Msg) -> bool) -> Vec<Msg> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = messages[from..].iter().position(&start).map(|at| from + at) {
        let to = messages[at + 1..].iter().position(|m| (!m.c2s && m.bytes == [0x04]) || start(m)).map_or(messages.len(), |end| at + 1 + end + 1);
        out.extend(messages[at..to].iter().filter(|m| keep(m)).cloned());
        from = to.max(at + 1);
    }
    out
}

/// Server messages from each client message `start` accepts through `span` messages after it.
fn each_span(messages: &[Msg], start: impl Fn(&Msg) -> bool, span: usize, keep: impl Fn(&Msg) -> bool) -> Vec<Msg> {
    let mut out = Vec::new();
    for (at, _) in messages.iter().enumerate().filter(|(_, m)| start(m)) {
        out.extend(messages[at..(at + span).min(messages.len())].iter().filter(|m| keep(m)).cloned());
    }
    out
}

/// The object messages that name a red portal (0x51 class `RED_PORTAL`), over the whole stream:
/// the portal objects alone, without the town units that move around them.
fn red_portal_messages(messages: &[Msg]) -> Vec<Msg> {
    let portals: BTreeSet<[u8; 4]> = messages
        .iter()
        .filter(|m| !m.c2s && m.bytes[0] == 0x51 && m.bytes.len() >= 8 && u16::from_le_bytes([m.bytes[6], m.bytes[7]]) == RED_PORTAL)
        .map(|m| [m.bytes[2], m.bytes[3], m.bytes[4], m.bytes[5]])
        .collect();
    messages
        .iter()
        .filter(|m| !m.c2s && matches!(m.bytes[0], 0x51 | 0x0e | 0x0a | 0x60 | 0x82) && m.bytes.windows(4).skip(1).any(|w| portals.contains(w)))
        .cloned()
        .collect()
}

/// Packet groups for act travel and interaction comparisons.
fn act_views(messages: &[Msg]) -> Vec<(&'static str, Vec<Msg>)> {
    let server = |m: &Msg| !m.c2s;
    let op = |ops: &'static [u8]| move |m: &Msg| !m.c2s && ops.contains(&m.bytes[0]);
    vec![
        (
            "act: each 0x49 through the next own 0x04, all server messages",
            each_window(messages, |m| m.c2s && m.bytes[0] == 0x49, server),
        ),
        (
            "act: every 0x03 / 0x05 / 0x08 / 0x53 / 0x63 (act load, unload, waypoint menus)",
            messages.iter().filter(|m| op(&[0x03, 0x05, 0x08, 0x53, 0x63])(m)).cloned().collect(),
        ),
        (
            "quest: every 0x28 / 0x29 / 0x5D / 0x5E / 0x4C / 0x91 / 0x27 / 0x89",
            messages.iter().filter(|m| op(&[0x28, 0x29, 0x5d, 0x5e, 0x4c, 0x91, 0x27, 0x89])(m)).cloned().collect(),
        ),
        (
            "red portal: each transmute (0x4F 0x18) and its next 120 messages: 0x51/0x60/0x0E/0x82/0x0A/0x2C/0x9C/0x9D",
            each_span(messages, |m| m.c2s && m.bytes[0] == 0x4f && m.bytes.get(1) == Some(&0x18), 120, op(&[0x51, 0x60, 0x0e, 0x82, 0x0a, 0x2c, 0x9c, 0x9d])),
        ),
        (
            "red portal: each object 0x13 through the next own 0x04, all server messages",
            each_window(messages, |m| m.c2s && m.bytes.len() == 9 && m.bytes[0] == 0x13 && m.bytes[1] == 2, server),
        ),
        (
            "red portal: every 0x51 / 0x0E / 0x0A / 0x60 / 0x82 that names a red portal, whole stream",
            red_portal_messages(messages),
        ),
        (
            "gamble: every 0x9C action 0x0B / 0x0C (screen rows, removals)",
            messages.iter().filter(|m| !m.c2s && m.bytes[0] == 0x9c && matches!(m.bytes.get(1), Some(0x0b | 0x0c))).cloned().collect(),
        ),
        (
            "gamble: each 0x32 / 0x37 and its next 40 messages: 0x2A/0x9C/0x9D/0x2C/0x1D-0x1F",
            each_span(messages, |m| m.c2s && matches!(m.bytes[0], 0x32 | 0x37), 40, op(&[0x2a, 0x9c, 0x9d, 0x2c, 0x1d, 0x1e, 0x1f])),
        ),
        (
            "npc: each 0x2F and its next 40 messages: 0x1D-0x1F / 0x2C / 0x27 (healer greeting)",
            each_span(messages, |m| m.c2s && m.bytes[0] == 0x2f, 40, op(&[0x1d, 0x1e, 0x1f, 0x2c, 0x27])),
        ),
        (
            "npc: each monster 0x13 and its next 80 messages: 0x0F/0x10/0x0D/0x27 (the walk to the NPC)",
            each_span(messages, |m| m.c2s && m.bytes.len() == 9 && m.bytes[0] == 0x13 && m.bytes[1] == 1, 80, op(&[0x0f, 0x10, 0x0d, 0x27])),
        ),
        (
            "body: each 0x16 and its next 200 messages: 0x0F/0x10/0x0D/0x8E/0x9C/0x9D/0x22/0x23",
            each_span(messages, |m| m.c2s && m.bytes[0] == 0x16, 200, op(&[0x0f, 0x10, 0x0d, 0x8e, 0x9c, 0x9d, 0x22, 0x23])),
        ),
        (
            "objects: each object 0x13 and its next 60 messages: 0x0E/0x77/0x22/0x0C/0x0D/0x2C/0x51/0x0A/0x9C/0x5A",
            each_span(messages, |m| m.c2s && m.bytes.len() == 9 && m.bytes[0] == 0x13 && m.bytes[1] == 2, 60, op(&[0x0e, 0x77, 0x22, 0x0c, 0x0d, 0x2c, 0x51, 0x0a, 0x9c, 0x5a])),
        ),
        (
            "objects: every object 0x0E (object, mode)",
            messages.iter().filter(|m| !m.c2s && m.bytes[0] == 0x0e && m.bytes.get(1) == Some(&2)).cloned().collect(),
        ),
        (
            "body: every 0x8E / 0x41 resurrect answer (0x8E, 0x15)",
            messages.iter().filter(|m| op(&[0x8e])(m)).cloned().collect(),
        ),
    ]
}

/// Compare opcodes and action bytes without GUIDs or positions so differences
/// in room population order cannot obscure packet ordering.
fn shape(messages: &[Msg]) -> Vec<Msg> {
    messages
        .iter()
        .map(|m| {
            let mut bytes = vec![m.bytes[0]];
            if matches!((m.c2s, m.bytes[0]), (false, 0x9c | 0x9d | 0x1d | 0x1e | 0x1f | 0x2a) | (true, 0x4f)) {
                bytes.extend(m.bytes.get(1).copied());
            }
            Msg { c2s: m.c2s, bytes }
        })
        .collect()
}

/// First differing message as (index, expected, actual).
fn first_divergence(expected: &[Msg], rust: &[Msg]) -> Option<(usize, String, String)> {
    let at = expected.iter().zip(rust).position(|(a, b)| a != b).or((expected.len() != rust.len()).then(|| expected.len().min(rust.len())))?;
    let show = |list: &[Msg]| list.get(at).map_or("(none)".to_owned(), |m| format!("{} {}", if m.c2s { "C>S" } else { "S>C" }, hex(&m.bytes, 48)));
    Some((at, show(expected), show(rust)))
}

#[test]
#[ignore = "requires installed Legacy Diablo II data and the expected series (D2_SERVER_EXPECTED_SERIES)"]
fn act_streams_match_the_expected_series() {
    let Some(data) = env::var_os("D2_SERVER_TEST_DATA") else {
        eprintln!("act series: D2_SERVER_TEST_DATA unset, skipped");
        return;
    };
    let data = PathBuf::from(data);
    let Some(expected_dir) = env::var_os("D2_SERVER_EXPECTED_SERIES").map(PathBuf::from) else {
        eprintln!("act series: D2_SERVER_EXPECTED_SERIES unset, skipped");
        return;
    };
    let only: Option<BTreeSet<String>> = env::var("D2_SERVER_ACT_SERIES_ONLY").ok().map(|list| list.split(',').map(|s| s.trim().to_owned()).collect());
    let out = env::var_os("D2_SERVER_SERIES_OUT").map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join(format!("act-series-{}", std::process::id())));
    fs::create_dir_all(&out).unwrap();
    let mut report = format!(
        "# act series comparison

seed {SERIES_SEED}, token {SERIES_TOKEN}; normalisation N1 (0x6D/0x8F dropped), N2 (0x22 bytes 2, 10), N3 (count-1 0x27 bytes 7, 9, 12..40), N4 (0x82 name bytes after the NUL)

"
    );
    let mut summary = String::from("## first divergences

");
    let mut failures = Vec::new();
    for scenario in act_scenarios(&data) {
        let name = scenario.base.name;
        if only.as_ref().is_some_and(|only| !only.contains(name)) {
            continue;
        }
        fs::write(out.join(format!("{name}.d2s")), &scenario.base.save).unwrap();
        let expected_path = expected_dir.join(format!("{name}.expected.d2series"));
        let (server, address) = start_act_rust(&scenario, &data, &out);
        let (chunks, rust_steps) = drive_act(&scenario, address, &data);
        stop(server, name);
        let rust_path = out.join(format!("{name}.rust.d2series"));
        write_series(&rust_path, &chunks);

        let expected = messages(&read_series(&expected_path));
        let rust = messages(&read_series(&rust_path));
        dump(&out.join(format!("{name}.expected.txt")), &expected);
        dump(&out.join(format!("{name}.rust.txt")), &rust);
        let _ = writeln!(report, "expected series ({name}): {}", expected_path.display());
        let _ = writeln!(report, "rust steps ({name}):");
        for step in &rust_steps {
            let _ = writeln!(report, "  {step}");
        }
        let mut verdicts = compare(&mut report, name, &expected, &rust);
        let (a, b) = (normalise(&expected), normalise(&rust));
        let _ = writeln!(report, "act row views ({name}):");
        let _ = writeln!(summary, "### {name}\n");
        for ((title, va), (_, vb)) in act_views(&a).into_iter().zip(act_views(&b)) {
            let equal = compare_lists(&mut report, title, &va, &vb, 6);
            verdicts.insert(title.to_owned(), equal);
            let (sa, sb) = (shape(&va), shape(&vb));
            let shape_equal = compare_lists(&mut report, &format!("{title} [shape]"), &sa, &sb, 4);
            match first_divergence(&va, &vb) {
                None => {
                    let _ = writeln!(summary, "- {title}: EQUAL ({} msgs)", va.len());
                }
                Some((at, x, y)) => {
                    let shape_note = match first_divergence(&sa, &sb) {
                        None => "shape EQUAL".to_owned(),
                        Some((at, x, y)) => format!("shape first differs at {at}: expected {x} / rust {y}"),
                    };
                    let _ = writeln!(
                        summary,
                        "- {title}: DIFFERENT ({} / {} msgs), {shape_note}; first byte difference at {at}:\n  - expected {x}\n  - rust     {y}",
                        va.len(),
                        vb.len()
                    );
                }
            }
            let _ = shape_equal;
        }
        let _ = writeln!(report);
        let _ = writeln!(summary);
        for (view, equal) in verdicts {
            if !equal {
                failures.push(format!("{name}: {view}"));
            }
        }
    }
    let report = format!("{report}\n{summary}");
    fs::write(out.join("report.md"), &report).unwrap();
    eprintln!("{summary}");
    eprintln!("act series output: {}", out.display());
    eprintln!("act series differing views: {failures:#?}");
}

#[path = "realm_live_world_session_series.rs"]
mod session_series;
#[path = "realm_live_world_ranged.rs"]
mod ranged;
