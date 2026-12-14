//! Two players check repairs, hirelings, ground items and quest rewards. Both
//! see the broken axe restored. With insufficient gold, Charsi spends the
//! remaining balance and restores only the affordable durability, using Q10
//! division for the cost per point.
//!
//! After both clients leave the Blood Moor for more than 132 frames, the room
//! restores dropped gold at its old coordinates under a fresh GUID. Opening a
//! locked chest consumes one key. Only the opener hears the unlock sound.
//! Both players see the mode change and any loot.
//!
//! Hirelings spawn near the seller and follow their owner across acts. Check
//! belt potion use, recovery after damage, death and resurrection in another
//! act. In Harrogath, Larzuk and Anya each grant their item reward only once.

use d2_items::item_codec::{Extended, F_PERSONALIZED, F_SOCKETED, NormalData, Quality};
use d2_items::items::{ItemBase, ItemMode, decode_item_bits};

use super::act45_quests::{SKILL_TELEPORT, SORC_TELEPORT_INDEX, cast_right_at, select_right_skill};
use super::*;

const HERO: CharacterFixture = CharacterFixture {
    name: "PolishHero",
    class_id: 1, // Sorceress
    strength: None,
    ranks: &[(SORC_TELEPORT_INDEX, 1)],
};
const WATCHER: CharacterFixture = CharacterFixture {
    name: "PolishWatch",
    class_id: 3, // Paladin
    strength: None,
    ranks: &[],
};

/// Keep hirelings low enough for the potion and resurrection checks. Give the
/// hero enough life to survive the Act IV pack while the mercenary fights.
const LEVEL: u32 = 6;
const INIT_GOLD: u32 = 55_000;
const HERO_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 25),
    (2, 30),
    (3, 35),
    (6, 8000 << 8),
    (7, 8000 << 8),
    (8, 50 << 8),
    (9, 50 << 8),
    (10, 120 << 8),
    (11, 120 << 8),
    (12, LEVEL),
    (14, INIT_GOLD),
];
const WATCHER_STATS: &[(u32, u32)] = &[
    (0, 40),
    (1, 20),
    (2, 25),
    (3, 30),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 30 << 8),
    (9, 30 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
    (14, 1_000),
];

/// The fixed routes require map seed 3. Chest locks use the same random stream
/// as object timers, so frame timing can still change which chests lock. Search
/// beyond waypoint landings when needed and clear monsters blocking a waypoint.
const POLISH_GAME_SEED: u32 = 3;

/// Normal quest record offset in `.d2s` (after "Woo!", version, size).
const QUEST_RECORD: usize = 345;
const QUEST_SISTERS_BURIAL_GROUNDS: usize = 2;
const QUEST_SISTERS_SLAUGHTER: usize = 6;
const QUEST_SEVEN_TOMBS: usize = 14;
const QUEST_SIEGE_HARROGATH: usize = 35;
const QUEST_RESCUE_ARREAT: usize = 36;
const QUEST_PRISON_OF_ICE: usize = 37;
const QUEST_BETRAYAL_HARROGATH: usize = 38;

/// Waypoint section ("WS" at 633) and Normal difficulty bitset at 643..657.
const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
const WAYPOINT_NORMAL_BITS: usize = 643;

/// Level IDs.
const ROGUE_ENCAMPMENT: u8 = 0x01;
const LUT_GHOLEIN: u8 = 0x28;
const DRY_HILLS: u8 = 0x2a;
const KURAST_DOCKTOWN: u8 = 0x4b;
const CITY_OF_THE_DAMNED: u8 = 0x6a;
const HARROGATH: u8 = 0x6d;

/// NPC MonStats classes.
const KASHYA: u16 = 0x96;
const CHARSI: u16 = 0x9a;
const GREIZ: u16 = 0xc6;
const ASHEARA: u16 = 0xfc;
const LARZUK: u16 = 0x1ff;
const ANYA: u16 = 0x200;
const QUAL_KEHK: u16 = 0x203;

/// Hireling MonStats classes (Acts I, II, III, V).
const MERC_ROGUE: u16 = 271;
const MERC_DESERT: u16 = 338;
const MERC_IRON_WOLF: u16 = 359;
const MERC_BARBARIAN: u16 = 561;

/// Item flags, stats, body locations, menus, sounds, and states.
const FLAG_BROKEN: u32 = 0x100;
const FLAG_RESTORED: u32 = 0x200;
const STAT_QUANTITY: u32 = 0x46;
const STAT_DURABILITY: u32 = 0x48;
const TORSO: u8 = 3;
const RIGHT_ARM: u8 = 4;
const MENU_HIRE: u32 = 3;
const SOUND_UNLOCKED: u16 = 0x0b;
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
const STATE_HEALTHPOT: u8 = 100;
const ACTION_REMOVE_FROM_BELT: u8 = 0x0f;

const STEP_BUDGET: u32 = 300;
const IDLE_ROOM_CLEANUP_FRAMES: u32 = 160;

/// Act I same-act waypoints scanned in Phase 4 for a nearby locked chest (`interact_type & 0x80`).
const ACT1_SCAN_WAYPOINTS: &[u8] = &[0x04, 0x05, 0x06, 0x03, 0x1d, 0x23, 0x1b, 0x20];

/// Verified open-cell routes on `COMMITTED_MAP_SEED` (checked by `act45_tests`).
const CHARSI_FROM_START: &[[u16; 2]] = &[
    [4473, 4628], [4456, 4628], [4446, 4634], [4440, 4624],
];
const LUT_GHOLEIN_WP_TO_GREIZ: &[[i32; 2]] = &[
    [5069, 5084], [5061, 5084], [5053, 5084], [5045, 5084], [5037, 5084], [5030, 5084],
    [5030, 5078], [5030, 5070], [5030, 5062], [5030, 5054], [5030, 5050],
];
const KURAST_DOCKS_WP_TO_ASHEARA: &[[i32; 2]] = &[
    [5150, 5048], [5142, 5048], [5134, 5048], [5126, 5048], [5118, 5048], [5110, 5048],
    [5102, 5048], [5094, 5048], [5088, 5050], [5081, 5051], [5081, 5059], [5081, 5067],
    [5081, 5075], [5081, 5083], [5081, 5091], [5073, 5091], [5065, 5091], [5057, 5091],
    [5051, 5093], [5043, 5093], [5037, 5093],
];
const HARROGATH_WP_TO_QUAL_KEHK: &[[i32; 2]] = &[
    [5110, 5073], [5103, 5074], [5095, 5074], [5087, 5074], [5079, 5074], [5071, 5074],
    [5063, 5074], [5062, 5077],
];
const HARROGATH_WP_TO_LARZUK: &[[i32; 2]] = &[
    [5121, 5068], [5124, 5063], [5132, 5063], [5135, 5058], [5135, 5050], [5140, 5047],
    [5140, 5039], [5140, 5032],
];
const HARROGATH_WP_TO_ANYA: &[[i32; 2]] = &[
    [5110, 5073], [5103, 5074], [5095, 5074], [5093, 5080], [5093, 5088], [5093, 5096],
    [5093, 5104], [5093, 5112], [5097, 5116], [5103, 5116],
];

fn with_quest_bit(mut bytes: Vec<u8>, quest: usize, bit: u8) -> Vec<u8> {
    let at = QUEST_RECORD + quest * 2;
    let mut word = u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    word |= 1u16 << bit;
    bytes[at..at + 2].copy_from_slice(&word.to_le_bytes());
    finalize_character_save(&mut bytes);
    bytes
}

fn with_waypoints(mut bytes: Vec<u8>, wp_ids: &[u8]) -> Vec<u8> {
    assert_eq!(&bytes[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&bytes[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    for &id in wp_ids {
        bytes[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1u8 << (id % 8);
    }
    finalize_character_save(&mut bytes);
    bytes
}

fn make_item(
    code: &[u8; 4],
    mode: u32,
    body_loc: u32,
    page: u32,
    x: u32,
    y: u32,
    extra_flags: u32,
    defense: Option<i64>,
    dur: Option<(i64, i64)>,
    qty: Option<u32>,
    seed: u32,
) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | extra_flags,
        format: 101,
        mode,
        ground: None,
        body_loc,
        x,
        y,
        page,
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed,
            ilvl: 10,
            quality: Quality::Normal(NormalData::default()),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense,
            max_dur: dur.map(|(m, _)| m),
            cur_dur: dur.map(|(_, c)| c),
            gold: None,
            quantity: qty,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn make_belt_potion(code: &[u8; 4], slot: u32) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | d2_items::item_codec::F_COMPACT,
        format: 101,
        mode: MODE_BELT,
        ground: None,
        body_loc: 0,
        x: slot,
        y: 0,
        page: 0,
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

fn wp_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let mut wp_ids = BTreeMap::new();
    for level in [
        ROGUE_ENCAMPMENT,
        0x03,
        0x04,
        0x05,
        0x06,
        0x1b,
        0x1d,
        0x20,
        0x23,
        LUT_GHOLEIN,
        DRY_HILLS,
        KURAST_DOCKTOWN,
        CITY_OF_THE_DAMNED,
        HARROGATH,
    ] {
        let id = levels_bytes[4 + usize::from(level) * 0x220 + 0xe4];
        assert_ne!(id, 0xff, "level {level:#x} missing waypoint");
        wp_ids.insert(level, id);
    }
    let objects_bytes = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let obj_count = u32::from_le_bytes(objects_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_classes = BTreeSet::new();
    let mut chest_classes = BTreeSet::new();
    for class in 0..obj_count {
        match objects_bytes[4 + class * 0x1c0 + 0x1b3] {
            23 => {
                wp_classes.insert(class as u16);
            }
            4 => {
                chest_classes.insert(class as u16);
            }
            _ => {}
        }
    }
    (wp_ids, wp_classes, chest_classes)
}

fn npc_cmd(opcode: u8, guid: u32) -> Vec<u8> {
    let mut p = vec![opcode];
    p.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
    p.extend_from_slice(&guid.to_le_bytes());
    p
}

fn menu_cmd(menu: u32, npc: u32, param: u32) -> Vec<u8> {
    let mut p = vec![0x38];
    for w in [menu, npc, param] {
        p.extend_from_slice(&w.to_le_bytes());
    }
    p
}

fn repair_cmd(npc: u32, item: u32, all: bool) -> Vec<u8> {
    let mut p = vec![0x35];
    for w in [npc, item, 0, if all { 0x8000_0000 } else { 0 }] {
        p.extend_from_slice(&w.to_le_bytes());
    }
    p
}

fn hire_cmd(npc: u32, seed: u32) -> Vec<u8> {
    let mut p = vec![0x36];
    p.extend_from_slice(&npc.to_le_bytes());
    p.extend_from_slice(&seed.to_le_bytes());
    p
}

fn resurrect_merc_cmd(npc: u32) -> Vec<u8> {
    let mut p = vec![0x62];
    p.extend_from_slice(&npc.to_le_bytes());
    p
}

fn use_belt_cmd(item: u32, use_merc: bool) -> Vec<u8> {
    let mut p = vec![0x26];
    p.extend_from_slice(&item.to_le_bytes());
    p.extend_from_slice(&u32::from(use_merc).to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p
}

fn drop_gold_cmd(player_guid: u32, amount: u32) -> Vec<u8> {
    let mut p = vec![0x50];
    p.extend_from_slice(&player_guid.to_le_bytes());
    p.extend_from_slice(&amount.to_le_bytes());
    p
}

fn pickup_ground_cmd(item_guid: u32) -> Vec<u8> {
    let mut p = vec![0x16];
    p.extend_from_slice(&UNIT_ITEM.to_le_bytes());
    p.extend_from_slice(&item_guid.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p
}

fn pickup_to_cursor_cmd(item_guid: u32) -> Vec<u8> {
    let mut p = vec![0x19];
    p.extend_from_slice(&item_guid.to_le_bytes());
    p
}

fn interact_object_cmd(guid: u32) -> Vec<u8> {
    ClientMessage::Interact(c2s::Interact { unit_type: UNIT_OBJECT, unit_id: guid }).encode()
}

fn logged_exchange(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
    seat.ping_sent = Instant::now();
    seat.send(&ADMISSION_PING);
    let before = seat.position();
    loop {
        let frame = next_frame(&mut seat.wire)
            .unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
        log.push(frame.clone());
        if seat.handle(&frame) {
            break;
        }
    }
    seat.exchanges += 1;
    if seat.position() == before {
        seat.idle += 1;
    }
    seat.note_trail();
}

fn logged_pair_exchange(
    a: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    b: &mut Seat,
    b_log: &mut Vec<Vec<u8>>,
) {
    a.ping_sent = Instant::now();
    b.ping_sent = Instant::now();
    a.send(&ADMISSION_PING);
    b.send(&ADMISSION_PING);
    for (seat, log) in [(a, a_log), (b, b_log)] {
        let before = seat.position();
        loop {
            let frame = next_frame(&mut seat.wire)
                .unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
            log.push(frame.clone());
            if seat.handle(&frame) {
                break;
            }
        }
        seat.exchanges += 1;
        if seat.position() == before {
            seat.idle += 1;
        }
        seat.note_trail();
    }
}

fn walk_route_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, route: &[[i32; 2]]) {
    for (idx, &target) in route.iter().enumerate() {
        let is_last = idx + 1 == route.len();
        let tol = if is_last { 4 } else { 7 };
        let mut reached = false;
        for step in 0..STEP_BUDGET {
            if seat.approach(target, tol) {
                reached = true;
                break;
            }
            if !is_last
                && let Some(pos) = seat.position()
                && (distance(pos, route[idx + 1]) <= 9 || (step >= 70 && distance(pos, target) <= 11))
            {
                reached = true;
                break;
            }
            if step > 0 && step % 30 == 0 && seat.idle >= 8
                && let Some(pos) = seat.position()
            {
                let sign = if (step / 30) % 2 == 0 { 8 } else { -8 };
                let dodge = if (target[0] - pos[0]).abs() >= (target[1] - pos[1]).abs() {
                    [pos[0], pos[1] + sign]
                } else {
                    [pos[0] + sign, pos[1]]
                };
                seat.run_to(dodge);
                for _ in 0..10 {
                    logged_exchange(seat, log);
                }
                continue;
            }
            logged_exchange(seat, log);
        }
        assert!(reached, "solo route leg {idx} {target:?} not reached: {}", seat.summary());
    }
}

fn walk_route_pair_i32(
    lead: &mut Seat,
    l_log: &mut Vec<Vec<u8>>,
    follow: &mut Seat,
    f_log: &mut Vec<Vec<u8>>,
    route: &[[i32; 2]],
) {
    let mut next = [0usize; 2];
    let mut spent = [0u32; 2];
    while next.iter().any(|&i| i < route.len()) {
        for (idx, seat) in [&mut *lead, &mut *follow].into_iter().enumerate() {
            if next[idx] >= route.len() {
                continue;
            }
            if idx == 1 && next[1] + 2 > next[0] && next[0] < route.len() {
                continue;
            }
            let target = route[next[idx]];
            let tol = if next[idx] + 1 == route.len() { 3 } else { 5 };
            spent[idx] += 1;
            if seat.approach(target, tol) {
                next[idx] += 1;
                spent[idx] = 0;
            } else if spent[idx] > 0 && spent[idx] % 35 == 0 && seat.idle >= 10
                && let Some(pos) = seat.position()
            {
                let sign = if (spent[idx] / 35) % 2 == 0 { 6 } else { -6 };
                let dodge = if (target[0] - pos[0]).abs() >= (target[1] - pos[1]).abs() {
                    [pos[0], pos[1] + sign]
                } else {
                    [pos[0] + sign, pos[1]]
                };
                seat.run_to(dodge);
            }
            assert!(spent[idx] < STEP_BUDGET, "pair route leg {} {target:?}: {}", next[idx], seat.summary());
        }
        logged_pair_exchange(lead, l_log, follow, f_log);
    }
}

fn walk_one_while_idle(
    walker: &mut Seat,
    w_log: &mut Vec<Vec<u8>>,
    idle: &mut Seat,
    i_log: &mut Vec<Vec<u8>>,
    route: &[[i32; 2]],
) {
    for (idx, &target) in route.iter().enumerate() {
        let is_last = idx + 1 == route.len();
        let tol = if is_last { 4 } else { 7 };
        let mut reached = false;
        for step in 0..STEP_BUDGET {
            if walker.approach(target, tol) {
                reached = true;
                break;
            }
            if !is_last
                && let Some(pos) = walker.position()
                && (distance(pos, route[idx + 1]) <= 9 || (step >= 70 && distance(pos, target) <= 11))
            {
                reached = true;
                break;
            }
            if step > 0 && step % 30 == 0 && walker.idle >= 8
                && let Some(pos) = walker.position()
            {
                let sign = if (step / 30) % 2 == 0 { 8 } else { -8 };
                let dodge = if (target[0] - pos[0]).abs() >= (target[1] - pos[1]).abs() {
                    [pos[0], pos[1] + sign]
                } else {
                    [pos[0] + sign, pos[1]]
                };
                walker.run_to(dodge);
                for _ in 0..10 {
                    logged_pair_exchange(walker, w_log, idle, i_log);
                }
                continue;
            }
            logged_pair_exchange(walker, w_log, idle, i_log);
        }
        // A leg the direct runs and dodges did not finish (a town NPC standing in the way) gets
        // the obstacle-tolerant walker: steps aside, hops at other angles, its own trail back.
        let mut around = Walker::default();
        for _ in 0..STEP_BUDGET {
            if reached {
                break;
            }
            reached = around.step(walker, target, tol);
            if !reached {
                logged_pair_exchange(walker, w_log, idle, i_log);
            }
        }
        assert!(reached, "walker leg {idx} {target:?} not reached: {}", walker.summary());
    }
}

fn reach_npc_pair(
    actor: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    watch: &mut Seat,
    w_log: &mut Vec<Vec<u8>>,
    class: u16,
) -> (u32, [i32; 2]) {
    for _ in 0..STEP_BUDGET {
        let found = actor
            .monsters
            .iter()
            .find(|(_, m)| m.class == class && m.alive)
            .map(|(&g, m)| (g, m.at));
        if let Some((guid, at)) = found
            && actor.approach(at, 4)
        {
            return (guid, at);
        }
        logged_pair_exchange(actor, a_log, watch, w_log);
    }
    panic!("NPC {class:#x} not reached (pair): {}", actor.summary());
}

fn reach_npc_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, class: u16) -> (u32, [i32; 2]) {
    for _ in 0..STEP_BUDGET {
        let found = seat
            .monsters
            .iter()
            .find(|(_, m)| m.class == class && m.alive)
            .map(|(&g, m)| (g, m.at));
        if let Some((guid, at)) = found
            && seat.approach(at, 4)
        {
            return (guid, at);
        }
        logged_exchange(seat, log);
    }
    panic!("NPC {class:#x} not reached (solo): {}", seat.summary());
}

fn talk_pair(actor: &mut Seat, a_log: &mut Vec<Vec<u8>>, watch: &mut Seat, w_log: &mut Vec<Vec<u8>>, npc: u32) {
    let infos = actor.npc_infos.len();
    for attempt in 0..STEP_BUDGET {
        if actor.npc_infos[infos..].iter().any(|&(_, g, _)| g == npc) {
            actor.send(&npc_cmd(0x2F, npc));
            logged_pair_exchange(actor, a_log, watch, w_log);
            return;
        }
        if attempt % 12 == 0 {
            if let Some(at) = actor.monsters.get(&npc).map(|m| m.at) {
                actor.approach(at, 3);
            }
            actor.send(&npc_cmd(0x13, npc));
        }
        logged_pair_exchange(actor, a_log, watch, w_log);
    }
    panic!("no 0x27 from NPC {npc} (pair): {}", actor.summary());
}

fn talk_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, npc: u32) {
    let infos = seat.npc_infos.len();
    for attempt in 0..STEP_BUDGET {
        if seat.npc_infos[infos..].iter().any(|&(_, g, _)| g == npc) {
            seat.send(&npc_cmd(0x2F, npc));
            logged_exchange(seat, log);
            return;
        }
        if attempt % 12 == 0 {
            if let Some(at) = seat.monsters.get(&npc).map(|m| m.at) {
                seat.approach(at, 3);
            }
            seat.send(&npc_cmd(0x13, npc));
        }
        logged_exchange(seat, log);
    }
    panic!("no 0x27 from NPC {npc} (solo): {}", seat.summary());
}

fn leave_npc_pair(actor: &mut Seat, a_log: &mut Vec<Vec<u8>>, watch: &mut Seat, w_log: &mut Vec<Vec<u8>>, npc: u32) {
    actor.send(&npc_cmd(0x30, npc));
    logged_pair_exchange(actor, a_log, watch, w_log);
}

fn leave_npc_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, npc: u32) {
    seat.send(&npc_cmd(0x30, npc));
    logged_exchange(seat, log);
}

fn open_waypoint_pair(
    actor: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    idle: &mut Seat,
    i_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> u32 {
    let from = a_log.len();
    for attempt in 0..STEP_BUDGET {
        if let Some(menu) = a_log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            return u32::from_le_bytes(menu[1..5].try_into().unwrap());
        }
        let pos = actor.position().expect("placed");
        let wp = actor
            .objects
            .iter()
            .filter(|(_, (class, _))| wp_classes.contains(class))
            .min_by_key(|(_, (_, at))| distance(pos, *at))
            .map(|(&g, &(_, at))| (g, at));
        if let Some((guid, at)) = wp
            && actor.approach(at, 4)
            && attempt % 10 == 0
        {
            actor.send(&interact_object_cmd(guid));
        }
        logged_pair_exchange(actor, a_log, idle, i_log);
    }
    panic!("no 0x63 waypoint menu (pair): {}", actor.summary());
}

fn warp_waypoint_same_act_pair(
    actor: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    idle: &mut Seat,
    i_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) {
    let wp_guid = open_waypoint_pair(actor, a_log, idle, i_log, wp_classes);
    let reassigns_before = actor.reassigns.len();
    let actor_guid = actor.guid.expect("actor guid");
    let mut cmd = vec![0x49];
    cmd.extend_from_slice(&wp_guid.to_le_bytes());
    cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
    actor.send(&cmd);
    let mut warped = false;
    for _ in 0..STEP_BUDGET {
        logged_pair_exchange(actor, a_log, idle, i_log);
        if actor.reassigns[reassigns_before..]
            .iter()
            .any(|&(g, _, r)| g == actor_guid && r != 0)
        {
            warped = true;
            break;
        }
    }
    assert!(warped, "same-act waypoint warp to {dest:#x} did not emit 0x15 reassign: {}", actor.summary());
    for _ in 0..10 {
        logged_pair_exchange(actor, a_log, idle, i_log);
    }
}

// Movement, attacks and object interactions are ignored after death. Check
// each exchange, including the combat loop nested inside the menu retries.
fn waypoint_exchange(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
    logged_exchange(seat, log);
    assert!(!seat.dead(), "hero died during waypoint travel: {}", seat.summary());
}

fn open_waypoint_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, wp_classes: &BTreeSet<u16>) -> u32 {
    let from = log.len();
    let mut dodges = 0usize;
    let mut dodge_until = 0u32;
    let mut retraced = false;
    let mut way_back: Vec<[i32; 2]> = Vec::new();
    for attempt in 0..STEP_BUDGET {
        if let Some(menu) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            return u32::from_le_bytes(menu[1..5].try_into().unwrap());
        }
        if let Some(&leg) = way_back.last() {
            if seat.approach(leg, 2) {
                way_back.pop();
                seat.order = None;
            }
            waypoint_exchange(seat, log);
            continue;
        }
        let pos = seat.position().expect("placed");
        let wp = seat
            .objects
            .iter()
            .filter(|(_, (class, _))| wp_classes.contains(class))
            .min_by_key(|(_, (_, at))| distance(pos, *at))
            .map(|(&g, &(_, at))| (g, at));
        if let Some((guid, at)) = wp {
            if dodges >= 2 && seat.idle >= 10 && seat.exchanges >= dodge_until && clear_waypoint(seat, log, at, from) {
                // A monster pack stood on the waypoint: the hero fought it off.
                dodges = 0;
            } else if dodges >= 2 && !retraced && distance(pos, at) > 8 {
                // Stalled away from the waypoint (terrain between): walk the own trail back.
                way_back = trail_back(seat, at);
                eprintln!("polish: {} stalled at {pos:?}, {} cells back along the trail to {at:?}", seat.name, way_back.len());
                retraced = true;
                seat.order = None;
            } else if distance(pos, at) <= 32 && attempt % 10 == 0 && seat.exchanges >= dodge_until {
                seat.send(&interact_object_cmd(guid));
            } else if seat.exchanges >= dodge_until {
                if seat.idle >= 10 {
                    let delta = match dodges % 4 {
                        0 => [0, 5],
                        1 => [0, -5],
                        2 => [5, 0],
                        _ => [-5, 0],
                    };
                    seat.run_to([pos[0] + delta[0], pos[1] + delta[1]]);
                    dodges += 1;
                    dodge_until = seat.exchanges + 8;
                    seat.idle = 0;
                } else {
                    seat.approach(at, 2);
                }
            }
        }
        waypoint_exchange(seat, log);
    }
    let pos = seat.position().unwrap_or([0, 0]);
    let wps: Vec<_> = seat
        .objects
        .iter()
        .filter(|(_, (class, _))| wp_classes.contains(class))
        .map(|(&g, &(c, at))| (g, c, at, distance(pos, at)))
        .collect();
    panic!("no 0x63 waypoint menu (solo) wps={wps:?}: {}", seat.summary());
}

/// The cells the seat walked since it last stood within 6 subtiles of `at`, without the loops
/// (a cell within 3 subtiles of an earlier one cuts the path back to that one), in the order to
/// walk them back: the next leg last.
fn trail_back(seat: &Seat, at: [i32; 2]) -> Vec<[i32; 2]> {
    let Some(start) = seat.trail.iter().rposition(|&cell| distance(cell, at) <= 6) else {
        return Vec::new();
    };
    let mut path: Vec<[i32; 2]> = Vec::new();
    for &cell in &seat.trail[start..] {
        if let Some(index) = path.iter().position(|&kept| distance(kept, cell) < 3) {
            path.truncate(index + 1);
        } else {
            path.push(cell);
        }
    }
    path
}

/// The hireling classes, never attacked while clearing a waypoint.
const MERC_CLASSES: [u16; 4] = [MERC_ROGUE, MERC_DESERT, MERC_IRON_WOLF, MERC_BARBARIAN];

/// Fights off the living monsters within 8 subtiles of a wild waypoint at `at`, and those within
/// 2 subtiles of the hero that hold it on the way there (0x06 on each, nearest
/// first). A monster holds the hero once a 0x6C in `log[from..]` turned it on the hero, so town
/// NPCs next to the hero never count. The live population of a level follows the client's
/// timing, so whether a pack stands on the waypoint or between the hero and it differs between
/// runs; the hero clears it the way a player would. False when no monster stood there.
fn clear_waypoint(seat: &mut Seat, log: &mut Vec<Vec<u8>>, at: [i32; 2], from: usize) -> bool {
    let blocking = |seat: &Seat, log: &[Vec<u8>]| {
        let hero = seat.position();
        let guid = seat.guid;
        let holds = |monster: u32| {
            log[from..].iter().any(|frame| {
                frame.len() == 16
                    && frame[0] == 0x6C
                    && frame[1..5] == monster.to_le_bytes()
                    && frame[6] == 0
                    && guid.is_some_and(|guid| frame[7..11] == guid.to_le_bytes())
            })
        };
        seat.monsters
            .iter()
            .filter(|&(&guid, m)| {
                m.alive
                    && !MERC_CLASSES.contains(&m.class)
                    && (distance(m.at, at) <= 8 || (hero.is_some_and(|p| distance(p, m.at) <= 2) && holds(guid)))
            })
            .min_by_key(|(_, m)| hero.map_or(i32::MAX, |p| distance(p, m.at)))
            .map(|(&guid, _)| guid)
    };
    if blocking(seat, log).is_none() {
        return false;
    }
    for round in 0..STEP_BUDGET {
        let Some(target) = blocking(seat, log) else {
            break;
        };
        if round % 4 == 0 {
            seat.attack(1, target);
        }
        waypoint_exchange(seat, log);
    }
    seat.order = None;
    seat.idle = 0;
    true
}

fn warp_waypoint_same_act_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, wp_classes: &BTreeSet<u16>, dest: u8) {
    let wp_guid = open_waypoint_solo(seat, log, wp_classes);
    let reassigns_before = seat.reassigns.len();
    let guid = seat.guid.expect("actor guid");
    let mut cmd = vec![0x49];
    cmd.extend_from_slice(&wp_guid.to_le_bytes());
    cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
    seat.send(&cmd);
    let mut warped = false;
    for _ in 0..STEP_BUDGET {
        waypoint_exchange(seat, log);
        if seat.reassigns[reassigns_before..].iter().any(|&(g, _, r)| g == guid && r != 0) {
            warped = true;
            break;
        }
    }
    assert!(warped, "same-act waypoint warp (solo) to {dest:#x} did not emit 0x15 reassign: {}", seat.summary());
    for _ in 0..10 {
        waypoint_exchange(seat, log);
    }
}

fn warp_waypoint_cross_act(seat: &mut Seat, log: &mut Vec<Vec<u8>>, wp_classes: &BTreeSet<u16>, dest: u8) {
    for _retry in 0..16 {
        let wp_guid = open_waypoint_solo(seat, log, wp_classes);
        let from = log.len();
        let sounds_before = seat.sounds.len();
        seat.objects.clear();
        seat.object_interact.clear();
        seat.monsters.clear();
        let mut cmd = vec![0x49];
        cmd.extend_from_slice(&wp_guid.to_le_bytes());
        cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
        seat.send(&cmd);
        seat.wire.get_mut().set_read_timeout(Some(Duration::from_secs(120))).unwrap();
        let mut refused = false;
        let mut loaded = false;
        for _ in 0..STEP_BUDGET {
            waypoint_exchange(seat, log);
            if let Some(load) = log[from..].iter().position(|f| f[0] == 0x03).map(|i| from + i)
                && log[load..].iter().any(|f| f.as_slice() == [0x04])
            {
                loaded = true;
                break;
            }
            if seat.sounds[sounds_before..].iter().any(|&(_, s)| s == SOUND_WAYPOINT_REFUSED) {
                refused = true;
                break;
            }
        }
        seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        if loaded {
            return;
        }
        assert!(refused, "cross-act waypoint to {dest:#x} neither loaded nor refused: {}", seat.summary());
        for _ in 0..30 {
            waypoint_exchange(seat, log);
        }
    }
    panic!("cross-act waypoint to {dest:#x} kept being refused");
}

/// Decode `(item_guid, stat_id, value)` from the variable-width fields in 0x3E.
fn decode_0x3e(frame: &[u8]) -> Option<(u32, u32, u32)> {
    let update = d2_gs::item_commands::parse_item_stat(frame)?;
    Some((update.item.0, u32::from(update.stat), update.value))
}

/// Exchanges until `done` holds for `seat`'s carried gold, which arrives with a vitals pass.
fn await_gold(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    watch: &mut Seat,
    w_log: &mut Vec<Vec<u8>>,
    what: &str,
    done: impl Fn(&Seat) -> bool,
) {
    for _ in 0..60 {
        if done(seat) {
            return;
        }
        logged_pair_exchange(seat, log, watch, w_log);
    }
    assert!(done(seat), "{what}: carried gold {}", current_gold(seat, 0));
}

fn current_gold(seat: &Seat, fallback: u32) -> u32 {
    seat.attributes
        .iter()
        .rev()
        .find(|&&(stat, _)| stat == 14)
        .map_or(fallback, |&(_, v)| v)
}

fn hire_from_seller_solo(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    seller_class: u16,
    expected_merc_class: u16,
    label: &str,
) -> (u32, [i32; 2]) {
    let (npc_guid, npc_at) = reach_npc_solo(seat, log, seller_class);
    talk_solo(seat, log, npc_guid);
    let rows_before = seat.hire_rows.len();
    seat.send(&menu_cmd(MENU_HIRE, npc_guid, 0));
    for _ in 0..80 {
        logged_exchange(seat, log);
        if seat.hire_rows[rows_before..].iter().any(|r| r.is_some()) {
            break;
        }
    }
    assert!(
        seat.hire_rows[rows_before..].iter().any(|r| r.is_none()),
        "{label}: expected 0x4F MercForHireListStart"
    );
    let name_id = seat.hire_rows[rows_before..]
        .iter()
        .find_map(|r| r.map(|(n, _)| u32::from(n)))
        .unwrap_or_else(|| panic!("{label}: no 0x4E MercForHire rows"));

    let pets_before = seat.pet_params.len();
    let tx_before = seat.transactions.len();
    let assigns_before = seat.monster_assigns.len();
    seat.send(&hire_cmd(npc_guid, name_id));
    let mut hired = None;
    for _ in 0..80 {
        logged_exchange(seat, log);
        if hired.is_none()
            && let Some(pet) = seat.pet_params[pets_before..].iter().find(|p| p[1] == 7)
        {
            let class = u16::from_le_bytes([pet[2], pet[3]]);
            let guid = u32::from_le_bytes(pet[8..12].try_into().unwrap());
            hired = Some((guid, class));
        }
        if let Some((guid, _)) = hired
            && seat.monster_assigns[assigns_before..].iter().any(|&(g, _, _)| g == guid)
        {
            break;
        }
    }
    let (merc_guid, merc_class) = hired.unwrap_or_else(|| panic!("{label}: no 0x81 after 0x36 hire"));
    assert_eq!(merc_class, expected_merc_class, "{label}: hireling class mismatch");
    assert!(
        seat.transactions[tx_before..].iter().any(|&(t, r, _, _)| t == 0 && r == 5),
        "{label}: expected 0x2A (trade_type=0, result=5) after hire: {:?}",
        &seat.transactions[tx_before..]
    );
    let assign = seat.monster_assigns[assigns_before..]
        .iter()
        .find(|&&(g, _, _)| g == merc_guid)
        .copied()
        .unwrap_or_else(|| panic!("{label}: no 0xAC for hired merc {merc_guid}"));
    let dx = (assign.2[0] - npc_at[0]).abs();
    let dy = (assign.2[1] - npc_at[1]).abs();
    assert!(
        dx <= 16 && dy <= 16,
        "{label}: merc spawned at {:?}, expected ring near NPC {npc_at:?}",
        assign.2
    );
    leave_npc_solo(seat, log, npc_guid);
    (merc_guid, assign.2)
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_polish_hirelings_npc_ground_items_and_locked_chest() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let (wp_ids, wp_classes, chest_classes) = wp_tables(data_path);
    let tables = item_tables(data_path);
    let temp = tempfile::tempdir().unwrap();
    let save_path = temp.path().join("PolishHero.d2s");
    let peer_path = temp.path().join("PolishWatch.d2s");

    // Build HERO save with:
    // - broken equipped Hand Axe (right arm, cur 0/24, F_BROKEN)
    // - damaged equipped Quilted Armor (torso, cur 1/20)
    // - belt potions hp1 and hp3 (slots 0, 1)
    // - 2 keys (`key `, qty 2) in inventory
    // - unsocketed Quilted Armor (`qui `) in inventory for Larzuk
    // - nameable Cap (`cap `) in inventory for Anya
    // - Quest bits: Andariel + Seven Tombs (act travel), Rescue on Mount Arreat (Qual-Kehk),
    //   Prison of Ice Completed (Anya in Harrogath), Siege RewardAwaits (Larzuk socket),
    //   Betrayal RewardAwaits (Anya personalize).
    // - Waypoints: Rogue Encampment, Lut Gholein, Kurast Docks, Harrogath, Frigid Highlands.
    let hero_items = vec![
        make_item(b"qui ", MODE_EQUIP, u32::from(TORSO), 0, 0, 0, 0, Some(10), Some((20, 1)), None, 0x1111_0002),
        make_belt_potion(b"hp1 ", 0),
        make_belt_potion(b"hp3 ", 1),
        make_item(b"key ", MODE_STORED, 0, 1, 0, 0, 0, None, None, Some(2), 0x1111_0003),
        make_item(b"qui ", MODE_STORED, 0, 1, 2, 0, 0, Some(9), Some((20, 20)), None, 0x1111_0004),
        make_item(b"cap ", MODE_STORED, 0, 1, 5, 0, 0, Some(4), Some((12, 12)), None, 0x1111_0005),
        // Save right- and left-arm equipment last.
        make_item(b"hax ", MODE_EQUIP, u32::from(RIGHT_ARM), 0, 0, 0, FLAG_BROKEN, None, Some((24, 0)), None, 0x1111_0001),
    ];
    let mut hero_save = live_save(HERO, HERO_STATS, &hero_items, &tables);
    hero_save[0x2b] = LEVEL as u8;
    hero_save = with_quest_bit(hero_save, QUEST_SISTERS_BURIAL_GROUNDS, 0);
    hero_save = with_quest_bit(hero_save, QUEST_SISTERS_SLAUGHTER, 0);
    hero_save = with_quest_bit(hero_save, QUEST_SEVEN_TOMBS, 0);
    hero_save = with_quest_bit(hero_save, QUEST_SIEGE_HARROGATH, 1);
    hero_save = with_quest_bit(hero_save, QUEST_RESCUE_ARREAT, 0);
    hero_save = with_quest_bit(hero_save, QUEST_PRISON_OF_ICE, 0);
    hero_save = with_quest_bit(hero_save, QUEST_BETRAYAL_HARROGATH, 1);
    let enabled_wps: Vec<u8> = wp_ids.values().copied().collect();
    hero_save = with_waypoints(hero_save, &enabled_wps);
    fs::write(&save_path, &hero_save).unwrap();

    let mut watcher_save = live_save(WATCHER, WATCHER_STATS, &[], &tables);
    watcher_save[0x2b] = LEVEL as u8;
    watcher_save = with_quest_bit(watcher_save, QUEST_PRISON_OF_ICE, 0);
    watcher_save = with_waypoints(watcher_save, &enabled_wps);
    fs::write(&peer_path, &watcher_save).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&save_path)
        .arg("--peer-save")
        .arg(&peer_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(POLISH_GAME_SEED.to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);

    let mut hero = Seat::new(HERO.name, ready_saved_character(address, false, false, HERO));
    hero.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut hero.wire);
    until_ready(&mut [&mut hero]);
    hero.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();

    let mut watch = Seat::new(WATCHER.name, ready_saved_character(address, false, false, WATCHER));
    watch.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut watch.wire);
    let mut h_log = Vec::new();
    let mut w_log = Vec::new();
    for _ in 0..200 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
        if watch.ready && watch.position().is_some() {
            break;
        }
    }
    watch.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    assert!(hero.ready && watch.ready, "both clients must reach ready state");
    let hero_guid = hero.guid.expect("hero guid");

    // Identify carried items by code & mode.
    let broken_axe_guid = hero
        .owned
        .iter()
        .find(|&(_, &(code, mode))| code == *b"hax " && mode == ItemMode::Equip)
        .map(|(&g, _)| g)
        .unwrap_or_else(|| panic!("broken equipped hax missing; owned={:?}, item_msgs={}", hero.owned, hero.item_messages.len()));
    let damaged_armor_guid = hero
        .owned
        .iter()
        .find(|&(_, &(code, mode))| code == *b"qui " && mode == ItemMode::Equip)
        .map(|(&g, _)| g)
        .expect("damaged equipped qui ");
    let key_guid = hero
        .owned
        .iter()
        .find(|&(_, &(code, _))| code == *b"key ")
        .map(|(&g, _)| g)
        .expect("carried key stack");
    let larzuk_armor_guid = hero
        .owned
        .iter()
        .find(|&(_, &(code, mode))| code == *b"qui " && mode == ItemMode::Stored)
        .map(|(&g, _)| g)
        .expect("stored qui for Larzuk");
    let anya_cap_guid = hero
        .owned
        .iter()
        .find(|&(_, &(code, mode))| code == *b"cap " && mode == ItemMode::Stored)
        .map(|(&g, _)| g)
        .expect("stored cap for Anya");
    let belt_pot_1 = hero
        .owned
        .iter()
        .find(|&(_, &(code, mode))| code == *b"hp1 " && mode == ItemMode::InBelt)
        .map(|(&g, _)| g)
        .expect("belt hp1 slot 0");
    let belt_pot_2 = hero
        .owned
        .iter()
        .find(|&(_, &(code, mode))| code == *b"hp3 " && mode == ItemMode::InBelt)
        .map(|(&g, _)| g)
        .expect("belt hp3 slot 1");

    // =========================================================================
    // 1. Restore a broken item and check partial repair at Charsi.
    // =========================================================================
    let charsi_route: Vec<[i32; 2]> = CHARSI_FROM_START.iter().map(|&p| cell(p)).collect();
    walk_one_while_idle(&mut hero, &mut h_log, &mut watch, &mut w_log, &charsi_route);
    let (charsi_guid, _) = reach_npc_pair(&mut hero, &mut h_log, &mut watch, &mut w_log, CHARSI);
    talk_pair(&mut hero, &mut h_log, &mut watch, &mut w_log, charsi_guid);

    // 1a. Both players see the axe restored (0x7D, flag 0x200).
    let h_items_before = hero.item_frames.len();
    let w_items_before = watch.item_frames.len();
    let tx_before = hero.transactions.len();
    hero.send(&repair_cmd(charsi_guid, broken_axe_guid, false));
    for _ in 0..40 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
        if hero.transactions.len() > tx_before {
            break;
        }
    }
    // The broken item update (0x7D) flushes with inventory updates just after 0x2A.
    for _ in 0..4 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
    }
    assert!(
        hero.transactions[tx_before..].iter().any(|&(t, r, _, _)| t == 1 && r == 2),
        "expected 0x2A repair success (1, 2) for broken Hand Axe: {:?}",
        &hero.transactions[tx_before..]
    );
    let restored = ServerMessage::SetItemState(s2c::SetItemState {
        unit_type: 0,
        unit_id: hero_guid,
        item_id: broken_axe_guid,
        flag: FLAG_RESTORED,
        set: FLAG_RESTORED,
    }).encode();
    for (audience, frames) in [("owner", &hero.item_frames[h_items_before..]), ("observer", &watch.item_frames[w_items_before..])] {
        assert!(frames.contains(&restored), "{audience} expected 0x7D restoring axe {broken_axe_guid}; frames={frames:02x?}");
    }
    let axe_dur_3e = hero.item_frames[h_items_before..]
        .iter()
        .filter_map(|f| decode_0x3e(f))
        .find(|&(g, s, _)| g == broken_axe_guid && s == STAT_DURABILITY);
    assert_eq!(axe_dur_3e.map(|(_, _, v)| v), Some(24), "broken Hand Axe durability restored to 24");

    // 1b. Partial-gold durability repair on damaged Quilted Armor (cur 1 / max 20):
    // Drop enough gold so carried gold is 5g (strictly less than full repair cost of 19 missing
    // durability points, enough to restore a strict subset of durability and drain gold to 0).
    leave_npc_pair(&mut hero, &mut h_log, &mut watch, &mut w_log, charsi_guid);
    // The repair's 0x2A carries the gold left; the vitals pass sends it a little later.
    let gold_now = hero.transactions.last().map_or(INIT_GOLD, |t| t.3);
    await_gold(&mut hero, &mut h_log, &mut watch, &mut w_log, "the repaired gold", |seat| current_gold(seat, INIT_GOLD) == gold_now);
    let keep_gold = 5u32;
    let drop_amt = gold_now - keep_gold;
    let g_before: BTreeSet<u32> = hero.ground.keys().copied().collect();
    hero.send(&drop_gold_cmd(hero_guid, drop_amt));
    let mut dropped_gold_guid = None;
    for _ in 0..40 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
        if let Some(&g) = hero.ground.keys().find(|g| !g_before.contains(g) && hero.ground[g].0 == *b"gld ") {
            dropped_gold_guid = Some(g);
            break;
        }
    }
    let dropped_gold_guid = dropped_gold_guid.expect("dropped gold pile for partial repair");
    await_gold(&mut hero, &mut h_log, &mut watch, &mut w_log, "carried gold reduced", |seat| current_gold(seat, INIT_GOLD) == keep_gold);

    talk_pair(&mut hero, &mut h_log, &mut watch, &mut w_log, charsi_guid);
    let h_items_before = hero.item_frames.len();
    let tx_before = hero.transactions.len();
    hero.send(&repair_cmd(charsi_guid, damaged_armor_guid, false));
    for _ in 0..40 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
        if hero.transactions.len() > tx_before {
            break;
        }
    }
    let partial_tx = hero.transactions[tx_before..]
        .iter()
        .find(|&&(t, r, _, _)| t == 1 && r == 2)
        .copied()
        .unwrap_or_else(|| panic!("expected partial repair 0x2A(1,2): {:?}", &hero.transactions[tx_before..]));
    assert_eq!(partial_tx.3, 0, "partial-gold repair drains carried gold to 0");
    let partial_dur = hero.item_frames[h_items_before..]
        .iter()
        .filter_map(|f| decode_0x3e(f))
        .find(|&(g, s, _)| g == damaged_armor_guid && s == STAT_DURABILITY)
        .map(|(_, _, v)| v)
        .expect("partial-gold repair sends 0x3E durability update");
    assert!(
        partial_dur > 1 && partial_dur < 20,
        "partial-gold repair expected durability strictly in (1, 20), got {partial_dur}"
    );
    leave_npc_pair(&mut hero, &mut h_log, &mut watch, &mut w_log, charsi_guid);

    // Pick dropped gold pile back up so HERO has full bankroll for hiring/resurrecting.
    for attempt in 0..80 {
        if !hero.ground.contains_key(&dropped_gold_guid) {
            break;
        }
        if let Some(&(_, at)) = hero.ground.get(&dropped_gold_guid)
            && hero.approach(at, 4)
            && attempt % 6 == 0
        {
            hero.send(&pickup_ground_cmd(dropped_gold_guid));
        }
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
    }
    await_gold(&mut hero, &mut h_log, &mut watch, &mut w_log, "re-picked dropped gold pile", |seat| current_gold(seat, 0) >= 40_000);

    // =========================================================================
    // 2. Hire Act I Rogue Scout at Kashya (ring spawn) + real hireling belt drink
    // =========================================================================
    // Back over the cells the hero walked in on (`CHARSI_FROM_START` reversed): the town NPCs
    // stand where the game seed puts them, so only the way just walked is known to be open.
    let back_to_kashya: Vec<[i32; 2]> =
        CHARSI_FROM_START.iter().rev().skip(1).map(|&[x, y]| [i32::from(x), i32::from(y)]).collect();
    walk_one_while_idle(&mut hero, &mut h_log, &mut watch, &mut w_log, &back_to_kashya);
    let (kashya_guid, kashya_at) = reach_npc_pair(&mut hero, &mut h_log, &mut watch, &mut w_log, KASHYA);
    talk_pair(&mut hero, &mut h_log, &mut watch, &mut w_log, kashya_guid);
    let rows_before = hero.hire_rows.len();
    hero.send(&menu_cmd(MENU_HIRE, kashya_guid, 0));
    for _ in 0..60 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
        if hero.hire_rows[rows_before..].iter().any(|r| r.is_some()) {
            break;
        }
    }
    let rogue_name_id = hero.hire_rows[rows_before..]
        .iter()
        .find_map(|r| r.map(|(n, _)| u32::from(n)))
        .expect("Kashya 0x4E hireling row");
    let pets_before = hero.pet_params.len();
    let assigns_before = hero.monster_assigns.len();
    hero.send(&hire_cmd(kashya_guid, rogue_name_id));
    let mut rogue_guid = None;
    for _ in 0..80 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
        if rogue_guid.is_none()
            && let Some(pet) = hero.pet_params[pets_before..].iter().find(|p| p[1] == 7)
        {
            assert_eq!(u16::from_le_bytes([pet[2], pet[3]]), MERC_ROGUE, "Act I hireling is Rogue Scout (271)");
            rogue_guid = Some(u32::from_le_bytes(pet[8..12].try_into().unwrap()));
        }
        if let Some(g) = rogue_guid
            && hero.monster_assigns[assigns_before..].iter().any(|&(ag, _, _)| ag == g)
        {
            break;
        }
    }
    let rogue_guid = rogue_guid.unwrap_or_else(|| {
        panic!(
            "0x81 for hired Rogue Scout missing; tx={:?}, pets={:?}",
            hero.transactions, hero.pet_params
        )
    });
    let rogue_assign = hero.monster_assigns[assigns_before..]
        .iter()
        .find(|&&(g, _, _)| g == rogue_guid)
        .copied()
        .expect("0xAC for hired Rogue Scout");
    assert!(
        (rogue_assign.2[0] - kashya_at[0]).abs() <= 16
            && (rogue_assign.2[1] - kashya_at[1]).abs() <= 16
            && rogue_assign.2 != kashya_at,
        "Rogue Scout ring spawn near Kashya {kashya_at:?}, got {:?}",
        rogue_assign.2
    );
    leave_npc_pair(&mut hero, &mut h_log, &mut watch, &mut w_log, kashya_guid);

    // Walk HERO + WATCHER into Blood Moor along LIVE_ROUTE.
    let moor_walk: Vec<[i32; 2]> = LIVE_ROUTE.iter().map(|&p| cell(p)).collect();
    walk_route_pair_i32(&mut hero, &mut h_log, &mut watch, &mut w_log, &moor_walk);
    for _ in 0..40 {
        if hero.monsters.contains_key(&rogue_guid) {
            break;
        }
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
    }
    assert!(
        hero.monsters.contains_key(&rogue_guid),
        "hired Rogue Scout {rogue_guid} must follow HERO into Blood Moor"
    );

    // Give the Rogue Scout a belt potion and check belt removal (0x9C) and
    // the healing state (0xA8). The later damage test checks recovery via 0x7F.
    let msgs_before = hero.item_messages.len();
    let mstates_before = hero.monster_states.len();
    hero.send(&use_belt_cmd(belt_pot_1, true));
    let mut saw_belt_remove = false;
    let mut saw_healthpot_state = false;
    for _ in 0..80 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
        if hero.item_messages[msgs_before..]
            .iter()
            .any(|f| f[0] == 0x9C && f.len() > 8 && f[1] == ACTION_REMOVE_FROM_BELT && u32::from_le_bytes(f[4..8].try_into().unwrap()) == belt_pot_1)
        {
            saw_belt_remove = true;
        }
        if hero.monster_states[mstates_before..]
            .iter()
            .any(|&(op, g, st)| op == 0xA8 && g == rogue_guid && st == STATE_HEALTHPOT)
        {
            saw_healthpot_state = true;
        }
        if saw_belt_remove && saw_healthpot_state {
            break;
        }
    }
    assert!(saw_belt_remove, "0x26 use_merc expected 0x9C action 0x0F remove from belt");
    assert!(
        saw_healthpot_state,
        "0x26 use_merc expected 0xA8 STATE_HEALTHPOT on merc {rogue_guid}: mstates={:?}, pstates={:?}, merc={:?}, hero={:?}, watch_mstates={:?}",
        &hero.monster_states[mstates_before..],
        &hero.states,
        hero.monsters.get(&rogue_guid),
        hero.position(),
        &watch.monster_states
    );
    eprintln!("polish: phase 1 (repair/restore) + phase 2a (Kashya hire + belt drink 0x9C/0xA8) ok");

    // =========================================================================
    // 3. Check ground-item restoration at the end of the Blood Moor route.
    // =========================================================================
    walk_route_pair_i32(&mut hero, &mut h_log, &mut watch, &mut w_log, &[cell(*LIVE_ROUTE.last().unwrap())]);
    let g_before: BTreeSet<u32> = hero.ground.keys().copied().collect();
    hero.send(&drop_gold_cmd(hero_guid, 321));
    let mut dropped_moor_gold = None;
    for _ in 0..60 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
        if let Some(&g) = hero.ground.keys().find(|g| !g_before.contains(g) && hero.ground[g].0 == *b"gld ") {
            if watch.ground.contains_key(&g) {
                dropped_moor_gold = Some((g, hero.ground[&g].1));
                break;
            }
        }
    }
    let (old_gold_guid, gold_drop_pos) = dropped_moor_gold.expect("dropped 321g visible to both hero and watcher");

    // Walk BOTH clients back to Rogue Encampment start so the Blood Moor room hides (0x0A) and frees!
    let moor_back: Vec<[i32; 2]> = LIVE_ROUTE.iter().rev().map(|&p| cell(p)).collect();
    let h_ev_before = hero.item_events.len();
    let w_ev_before = watch.item_events.len();
    walk_route_pair_i32(&mut hero, &mut h_log, &mut watch, &mut w_log, &moor_back);
    assert!(
        hero.item_events[h_ev_before..].contains(&(0x0A, old_gold_guid))
            && watch.item_events[w_ev_before..].contains(&(0x0A, old_gold_guid)),
        "both clients must receive 0x0A UNIT_ITEM for {old_gold_guid} when leaving Blood Moor room"
    );
    // Idle for more than 132 frames so the room unloads and saves the item.
    for _ in 0..IDLE_ROOM_CLEANUP_FRAMES {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
    }

    // Walk HERO back to the Blood Moor drop room -> assert `gld ` restored at exact drop pos with new GUID!
    let h_msgs_before = hero.item_messages.len();
    walk_one_while_idle(&mut hero, &mut h_log, &mut watch, &mut w_log, &moor_walk);
    let restored = hero
        .ground
        .iter()
        .find(|&(&g, &(code, at))| code == *b"gld " && at == gold_drop_pos && g != old_gold_guid)
        .map(|(&g, _)| g)
        .unwrap_or_else(|| {
            panic!(
                "expected freed-room ground gold restored at {gold_drop_pos:?} with fresh GUID != {old_gold_guid}; ground={:?}",
                hero.ground
            )
        });
    assert!(
        hero.item_messages[h_msgs_before..].iter().any(|f| {
            f[0] == 0x9C
                && f.len() > 8
                && f[1] == 0x00
                && u32::from_le_bytes(f[4..8].try_into().unwrap()) == restored
        }),
        "restored ground item {restored} should arrive via 0x9C action 0 (add to ground)"
    );

    eprintln!("polish: phase 3 (freed-room ground-item restore: old {old_gold_guid} -> new {restored}) ok");

    // =========================================================================
    // 4. Locked chest with key via fast Act I same-act waypoint hop beside WATCHER
    // =========================================================================
    // Return HERO from `[4629, 4748]` straight to Rogue Encampment WP `[4504, 4627]`.
    let back_to_wp: Vec<[i32; 2]> = LIVE_ROUTE[3..].iter().rev().map(|&p| cell(p)).collect();
    walk_one_while_idle(&mut hero, &mut h_log, &mut watch, &mut w_log, &back_to_wp);
    let mut seen_chests: BTreeMap<u32, (u8, u16, [i32; 2], u8)> = BTreeMap::new();
    let mut locked_chest: Option<(u8, u32, [i32; 2])> = None;
    // The lock roll (`seed % 100 < MonLvl/2 + 8`) reads the object-control stream, whose
    // position at a room's population follows the client's timing (object timers draw from
    // it every few frames). The first pass looks at the chests the waypoint landings reveal;
    // only when none is locked does a second pass walk out from each landing to reveal more.
    'scan: for explore in [false, true] {
        for &dest in ACT1_SCAN_WAYPOINTS {
            warp_waypoint_same_act_pair(&mut hero, &mut h_log, &mut watch, &mut w_log, &wp_classes, dest);
            let landing = hero.position().expect("placed");
            let mut visited = BTreeSet::new();
            for hop in 0..=3 {
                for (&g, &(c, at)) in &hero.objects {
                    if chest_classes.contains(&c) {
                        let it = hero.object_interact.get(&g).copied().unwrap_or(0);
                        seen_chests.insert(g, (dest, c, at, it));
                        if it & 0x80 != 0 && locked_chest.is_none() {
                            locked_chest = Some((dest, g, at));
                        }
                    }
                }
                if locked_chest.is_some() {
                    break 'scan;
                }
                if !explore || hop == 3 {
                    break;
                }
                // The farthest object seen within 60 subtiles of the landing: objects stand on
                // open cells, and walking toward one reveals the rooms beyond.
                let Some((guid, at)) = hero
                    .objects
                    .iter()
                    .filter(|(g, (_, at))| !visited.contains(*g) && distance(landing, *at) <= 60)
                    .max_by_key(|(_, (_, at))| distance(landing, *at))
                    .map(|(&g, &(_, at))| (g, at))
                else {
                    break;
                };
                visited.insert(guid);
                hero.order = None;
                for _ in 0..120 {
                    if hero.approach(at, 6) || hero.idle >= 20 {
                        break;
                    }
                    logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
                }
            }
        }
    }
    let (chest_level, chest_guid, chest_at) = locked_chest.unwrap_or_else(|| {
        panic!(
            "no locked Act I chest near scanned waypoints on --game-seed {POLISH_GAME_SEED}; all_seen_chests={:?}",
            seen_chests
        )
    });
    // Bring WATCHER into view of the chest before HERO opens it.
    let watch_to_wp = vec![cell([4485, 4627]), cell([4496, 4627]), cell([4504, 4627])];
    walk_one_while_idle(&mut watch, &mut w_log, &mut hero, &mut h_log, &watch_to_wp);
    warp_waypoint_same_act_pair(&mut watch, &mut w_log, &mut hero, &mut h_log, &wp_classes, chest_level);
    let h_before = h_log.len();
    let w_before = w_log.len();
    let h_obj_before = hero.object_states.len();
    let h_ground_before: BTreeSet<u32> = hero.ground.keys().copied().collect();
    let mut chest_dodges = 0usize;
    let mut chest_dodge_until = 0u32;
    for attempt in 0..200 {
        if hero.object_states[h_obj_before..].iter().any(|&(g, _)| g == chest_guid) {
            break;
        }
        let pos = hero.position().unwrap();
        // A chest found by walking out from the landing may lie beyond WATCHER's rooms.
        let visible = watch.objects.contains_key(&chest_guid);
        if !visible || watch.position().is_some_and(|at| distance(at, chest_at) > 20) {
            watch.approach(pos, 6);
        }
        if visible && distance(pos, chest_at) <= 28 && attempt % 10 == 0 && hero.exchanges >= chest_dodge_until {
            hero.send(&interact_object_cmd(chest_guid));
        } else if hero.exchanges >= chest_dodge_until {
            if hero.idle >= 10 {
                let sign = if chest_dodges % 2 == 0 { 6 } else { -6 };
                let side = if (chest_at[0] - pos[0]).abs() >= (chest_at[1] - pos[1]).abs() {
                    [pos[0], pos[1] + sign]
                } else {
                    [pos[0] + sign, pos[1]]
                };
                hero.run_to(side);
                chest_dodges += 1;
                chest_dodge_until = hero.exchanges + 8;
                hero.idle = 0;
            } else {
                hero.approach(chest_at, 4);
            }
        }
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
    }
    for _ in 0..10 {
        logged_pair_exchange(&mut hero, &mut h_log, &mut watch, &mut w_log);
    }
    let owner = &h_log[h_before..];
    let observer = &w_log[w_before..];
    let key_updates = |frames: &[Vec<u8>]| {
        frames.iter().enumerate().filter_map(|(i, frame)| {
            let (guid, stat, value) = decode_0x3e(frame)?;
            (guid == key_guid && stat == STAT_QUANTITY).then_some((i, value))
        }).collect::<Vec<_>>()
    };
    let updates = key_updates(owner);
    let &[(key_at, 1)] = updates.as_slice() else { panic!("expected one key decrement from 2 to 1, got {updates:?}") };
    assert!(key_updates(observer).is_empty());
    let unlock = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 0, unit_id: hero_guid, sound: SOUND_UNLOCKED }).encode();
    let sounds: Vec<_> = owner.iter().enumerate().filter_map(|(i, frame)| (frame == &unlock).then_some(i)).collect();
    assert_eq!(sounds.len(), 2, "immediate unlock and player update");
    assert!(!observer.contains(&unlock), "the unlock sound is private to the opener");
    let opening = |frames: &[Vec<u8>]| {
        frames.iter().enumerate().find_map(|(i, frame)| match ServerMessage::decode(frame) {
            Ok(ServerMessage::Cast(d2_gs::skill_casts::CastPacket::ObjectState {
                unit_type: 2, unit_id, targetable: false, anim_mode: mode @ (1 | 2), ..
            })) if unit_id == chest_guid => Some((i, mode)),
            _ => None,
        }).expect("locked chest becomes untargetable and starts opening or opens")
    };
    let (open_at, mode) = opening(owner);
    assert!(key_at < sounds[0] && sounds[0] < open_at, "the owner hears the unlock after key use and before the chest update");
    assert_eq!(opening(observer).1, mode, "both clients see the same opening mode");
    // Both treasure rolls can be empty. Compare any new items near the chest.
    for (&guid, item) in &hero.ground {
        if !h_ground_before.contains(&guid) && distance(item.1, chest_at) <= 5 {
            assert_eq!(watch.ground.get(&guid), Some(item), "observer sees chest loot {guid}");
        }
    }

    eprintln!("polish: phase 4 (locked chest {chest_guid} on level {chest_level:#x} with key) ok");

    // =========================================================================
    // 5a. Cross-act living Rogue Scout (`Act I -> Act II Lut Gholein`) +
    //     Act II Greiz (`0xc6`) melee Desert Mercenary hire (`class 338`)
    // =========================================================================
    // Disconnect WATCHER for single-act warps.
    leave(&mut watch);
    for _ in 0..20 {
        logged_exchange(&mut hero, &mut h_log);
    }
    warp_waypoint_cross_act(&mut hero, &mut h_log, &wp_classes, LUT_GHOLEIN);
    assert!(
        hero.monsters.contains_key(&rogue_guid),
        "living Rogue Scout {rogue_guid} must survive cross-act warp into Act II Lut Gholein"
    );
    walk_route_solo(&mut hero, &mut h_log, LUT_GHOLEIN_WP_TO_GREIZ);
    let (desert_merc, _) = hire_from_seller_solo(&mut hero, &mut h_log, GREIZ, MERC_DESERT, "Act II Greiz");
    let greiz_to_wp: Vec<[i32; 2]> = LUT_GHOLEIN_WP_TO_GREIZ.iter().rev().copied().collect();
    walk_route_solo(&mut hero, &mut h_log, &greiz_to_wp);
    eprintln!("polish: phase 5a (cross-act living Rogue Scout + Act II Greiz hire {desert_merc}) ok");

    // =========================================================================
    // 5b. Damaged melee Desert Mercenary belt potion drink (`0x26 use_merc = true`,
    //     `hp3 `) -> `0x9C` action `0x0F` + `0x7F` HP recovery on Act II Dry Hills (`0x2a`)
    // =========================================================================
    warp_waypoint_same_act_solo(&mut hero, &mut h_log, &wp_classes, DRY_HILLS);
    assert!(
        hero.monsters.contains_key(&desert_merc),
        "living Desert Mercenary {desert_merc} must teleport to Dry Hills via same-act waypoint"
    );
    let hero_pos0 = hero.position().unwrap();
    let mut nearby0: Vec<(u32, u16, [i32; 2], i32)> = hero
        .monsters
        .iter()
        .filter(|&(&g, m)| g != desert_merc && m.alive && distance(hero_pos0, m.at) < 300)
        .map(|(&g, m)| (g, m.class, m.at, distance(hero_pos0, m.at)))
        .collect();
    nearby0.sort_by_key(|x| x.3);
    eprintln!(
        "polish: phase 5b start hero={:?} merc={:?} nearby_monsters={:?}",
        hero_pos0,
        hero.monsters.get(&desert_merc),
        &nearby0[..nearby0.len().min(8)]
    );
    let hits_before = hero.monster_hits.len();
    let health_before = hero.unit_health.len();
    let revives_5b = hero.revive_costs.len();
    // Pet life is reported to the owner in whole percentages. Wait for a damaged
    // sample before drinking so recovery can change the owner's cached value.
    let mut merc_life = Vec::new();
    let mut damaged_life = None;
    let mut states_before_drink = hero.monster_states.len();
    let mut belt_removed = false;
    let mut saw_recovery = false;
    let mut dodges_5b = 0usize;
    for step in 0..450 {
        if damaged_life.is_none()
            && let Some(&life) = merc_life.last()
            && (1..=118 * 100 / 128).contains(&life)
        {
            damaged_life = Some(life);
            states_before_drink = hero.monster_states.len();
            hero.send(&use_belt_cmd(belt_pot_2, true));
        }
        if step % 10 == 0 {
            let hero_pos = hero.position().unwrap();
            let merc_pos = hero.monsters.get(&desert_merc).map(|m| m.at);
            if let Some((_, mon)) = hero
                .monsters
                .iter()
                .filter(|&(&g, m)| g != desert_merc && m.alive && distance(hero_pos, m.at) < 250)
                .min_by_key(|(_, m)| distance(hero_pos, m.at))
                .map(|(&g, m)| (g, *m))
            {
                if hero.idle >= 10 {
                    let sign = if dodges_5b % 2 == 0 { 8 } else { -8 };
                    dodges_5b += 1;
                    hero.run_to([hero_pos[0] + sign, hero_pos[1] - sign]);
                    hero.idle = 0;
                } else if let Some(mp) = merc_pos {
                    // Pull the melee Desert Mercenary into melee range (`<= 8`) of the monsters,
                    // then step ~10 subtiles behind him so he stays in combat while being strictly
                    // closer to the monsters than HERO.
                    if distance(mp, mon.at) > 8 {
                        hero.approach(mon.at, 8);
                    } else {
                        let dx = (mp[0] - mon.at[0]).clamp(-8, 8);
                        let dy = (mp[1] - mon.at[1]).clamp(-8, 8);
                        let (sx, sy) = if dx == 0 && dy == 0 { (0, 10) } else { (dx * 2, dy * 2) };
                        let (sx, sy) = (sx.clamp(-10, 10), sy.clamp(-10, 10));
                        hero.approach([mp[0] + sx, mp[1] + sy], 3);
                    }
                } else {
                    hero.approach(mon.at, 6);
                }
            } else {
                let dir = match (step / 45) % 4 {
                    0 => [20, 0],
                    1 => [0, 20],
                    2 => [-20, 0],
                    _ => [0, -20],
                };
                hero.run_to([hero_pos[0] + dir[0], hero_pos[1] + dir[1]]);
            }
        }
        let before = h_log.len();
        logged_exchange(&mut hero, &mut h_log);
        for frame in &h_log[before..] {
            match ServerMessage::decode(frame) {
                Ok(ServerMessage::ItemWorld(item))
                    if damaged_life.is_some() && item.action == ACTION_REMOVE_FROM_BELT && item.item_id == belt_pot_2 =>
                {
                    belt_removed = true;
                }
                Ok(ServerMessage::AllyPartyInfo(info))
                    if info.is_player == 0 && info.unit_id == desert_merc as i32 && info.area == u16::from(DRY_HILLS) =>
                {
                    merc_life.push(info.life_percent);
                    saw_recovery |= belt_removed && damaged_life.is_some_and(|hp| info.life_percent > hp);
                }
                _ => {}
            }
        }
        if saw_recovery && hero.monster_states[states_before_drink..].contains(&(0xA8, desert_merc, STATE_HEALTHPOT)) {
            break;
        }
    }
    assert!(
        !hero.unit_health[health_before..].iter().any(|&(ut, g, _)| u32::from(ut) == UNIT_MONSTER && g == desert_merc),
        "owner received ineligible 0xAB for merc {desert_merc}: {:?}",
        &hero.unit_health[health_before..]
    );
    assert!(
        damaged_life.is_some(),
        "expected damaged merc 0x7F on Dry Hills (merc={:?}, hero={:?}, hits={:?}, life={merc_life:?})",
        hero.monsters.get(&desert_merc),
        hero.position(),
        &hero.monster_hits[hits_before..]
    );
    assert!(
        belt_removed,
        "damaged merc belt drink must consume hp3 belt potion {belt_pot_2} (0x9C action 0x0F)"
    );
    assert!(
        hero.monster_states[states_before_drink..].contains(&(0xA8, desert_merc, STATE_HEALTHPOT)),
        "expected hp3 healing state on merc {desert_merc}: {:?}",
        &hero.monster_states[states_before_drink..]
    );
    assert!(saw_recovery, "expected 0x7F life increase for merc {desert_merc} after hp3: {merc_life:?}");
    eprintln!("polish: phase 5b (Desert Mercenary {desert_merc} 0x26 hp3 -> 0x7F life {merc_life:?}) ok");

    // 5b leaves the melee Desert Mercenary fighting the Dry Hills pack, and that fight can still
    // kill him on the way to the waypoint. A dead hireling cannot follow the act change.
    // Return to Lut Gholein first so 5c always starts its cross-act warp from a town with a
    // living hireling; a merc that fell after 5b is resurrected at Greiz (`0x62`) beforehand.
    warp_waypoint_same_act_solo(&mut hero, &mut h_log, &wp_classes, LUT_GHOLEIN);
    for _ in 0..20 {
        logged_exchange(&mut hero, &mut h_log);
    }
    let fell_after_5b = hero.revive_costs[revives_5b..].iter().any(|&(_, cost)| cost > 0)
        || !hero.monsters.get(&desert_merc).is_some_and(|m| m.alive);
    if fell_after_5b {
        walk_route_solo(&mut hero, &mut h_log, LUT_GHOLEIN_WP_TO_GREIZ);
        let (greiz_guid, _) = reach_npc_solo(&mut hero, &mut h_log, GREIZ);
        talk_solo(&mut hero, &mut h_log, greiz_guid);
        let assigns_before = hero.monster_assigns.len();
        hero.send(&resurrect_merc_cmd(greiz_guid));
        for _ in 0..80 {
            logged_exchange(&mut hero, &mut h_log);
            if hero.monster_assigns[assigns_before..].iter().any(|&(g, _, _)| g == desert_merc) {
                break;
            }
        }
        assert!(
            hero.monster_assigns[assigns_before..].iter().any(|&(g, _, _)| g == desert_merc),
            "Greiz 0x62 resurrect expected a fresh 0xAC for Desert Mercenary {desert_merc} (revives={:?})",
            &hero.revive_costs[revives_5b..]
        );
        leave_npc_solo(&mut hero, &mut h_log, greiz_guid);
        walk_route_solo(&mut hero, &mut h_log, &greiz_to_wp);
        eprintln!("polish: Desert Mercenary {desert_merc} fell after phase 5b; resurrected at Greiz before 5c");
    }

    // =========================================================================
    // 5c. Cross-act living Desert Mercenary -> fast death in Act IV City of the Damned (`0x9B`) ->
    //     cross-act resurrect at Act III Kurast Docks Asheara (`0xfc`)
    // =========================================================================
    warp_waypoint_cross_act(&mut hero, &mut h_log, &wp_classes, CITY_OF_THE_DAMNED);
    assert!(
        hero.monsters.contains_key(&desert_merc),
        "living Desert Mercenary {desert_merc} must survive cross-act warp into Act IV City of the Damned"
    );
    let act4_start = hero.position().unwrap();
    let mut act4_mons: Vec<(u32, u16, [i32; 2], i32)> = hero
        .monsters
        .iter()
        .filter(|&(&g, m)| g != desert_merc && m.alive)
        .map(|(&g, m)| (g, m.class, m.at, distance(act4_start, m.at)))
        .collect();
    act4_mons.sort_by_key(|x| x.3);
    eprintln!(
        "polish: phase 5c start hero={:?} merc={:?} nearby_monsters={:?}",
        act4_start,
        hero.monsters.get(&desert_merc),
        &act4_mons[..act4_mons.len().min(8)]
    );

    // Allow time for Act IV monsters to kill the mercenary and trigger a revive
    // cost (0x9B). Each attack or hit reaction delays the next decision by `aidel` frames.
    let revives_before = hero.revive_costs.len();
    let log_5c = h_log.len();
    let hits_5c = hero.monster_hits.len();
    // The room's first client wakes its monsters, so
    // the Act IV pack comes to the waypoint. The hero stays on a leash around it, widened over
    // time, and falls back to it when hurt: after the merc's death the hero warps out at once.
    let lives_5c = hero.lives.len();
    let mut dodges_5c = 0usize;
    for step in 0..1200 {
        if hero.revive_costs[revives_before..].iter().any(|&(_, cost)| cost > 0) || hero.dead() {
            break;
        }
        if step % 15 == 0 {
            let hero_pos = hero.position().unwrap();
            let merc_pos = hero.monsters.get(&desert_merc).map(|m| m.at);
            let leash = (12 + 8 * (step / 150) as i32).min(48);
            let full = hero.lives[..lives_5c].last().map_or(0, |&(life, _)| life);
            let hurt = hero.lives[lives_5c..].last().is_some_and(|&(life, _)| life * 2 < full);
            let clamp = |goal: [i32; 2]| {
                [
                    goal[0].clamp(act4_start[0] - leash, act4_start[0] + leash),
                    goal[1].clamp(act4_start[1] - leash, act4_start[1] + leash),
                ]
            };
            if hurt {
                hero.approach(act4_start, 2);
            } else if let Some((_, mon)) = hero
                .monsters
                .iter()
                .filter(|&(&g, m)| g != desert_merc && m.alive)
                .min_by_key(|(_, m)| distance(hero_pos, m.at))
                .map(|(&g, m)| (g, *m))
            {
                if hero.idle >= 10 {
                    let sign = if dodges_5c % 2 == 0 { 8 } else { -8 };
                    dodges_5c += 1;
                    hero.run_to(clamp([hero_pos[0] + sign, hero_pos[1] - sign]));
                    hero.idle = 0;
                } else if let Some(mp) = merc_pos {
                    if distance(mp, mon.at) > 8 {
                        hero.approach(clamp(mon.at), 8);
                    } else {
                        let dx = (mp[0] - mon.at[0]).clamp(-8, 8);
                        let dy = (mp[1] - mon.at[1]).clamp(-8, 8);
                        let (sx, sy) = if dx == 0 && dy == 0 { (0, 10) } else { (dx * 2, dy * 2) };
                        let (sx, sy) = (sx.clamp(-10, 10), sy.clamp(-10, 10));
                        hero.approach(clamp([mp[0] + sx, mp[1] + sy]), 3);
                    }
                } else {
                    hero.approach(clamp(mon.at), 6);
                }
            } else {
                let dir = match (step / 45) % 4 {
                    0 => [20, 0],
                    1 => [0, 20],
                    2 => [-20, 0],
                    _ => [0, -20],
                };
                hero.run_to(clamp([hero_pos[0] + dir[0], hero_pos[1] + dir[1]]));
            }
        }
        logged_exchange(&mut hero, &mut h_log);
    }
    // In 0x6C the attacker GUID starts at 1, mode at 5, target type at 6 and target GUID at 7.
    let mut attacks_5c: std::collections::BTreeMap<(u16, u8, u32), usize> = std::collections::BTreeMap::new();
    for frame in &h_log[log_5c..] {
        if frame.len() == 16 && frame[0] == 0x6C {
            let at = |i: usize| u32::from_le_bytes([frame[i], frame[i + 1], frame[i + 2], frame[i + 3]]);
            let class = hero.monsters.get(&at(1)).map_or(0xFFFF, |m| m.class);
            *attacks_5c.entry((class, frame[6], at(7))).or_default() += 1;
        }
    }
    let merc_hits_5c = hero.monster_hits[hits_5c..].iter().filter(|&&(g, _)| g == desert_merc).count();
    eprintln!(
        "polish: phase 5c attacks (class, target type, target) -> count = {attacks_5c:?}; merc 0x0C hits {merc_hits_5c}; merc={:?}; hero at {:?}, life {:?} of {:?}",
        hero.monsters.get(&desert_merc),
        hero.position(),
        hero.lives[lives_5c..].last(),
        hero.lives[..lives_5c].last()
    );
    assert!(!hero.dead(), "the hero must outlive the Desert Mercenary in City of the Damned: {}", hero.summary());
    assert!(
        hero.revive_costs[revives_before..].iter().any(|&(_, cost)| cost > 0),
        "expected 0x9B revive cost > 0 after Desert Mercenary dies in City of the Damned (hero={:?}, merc={:?}, revives={:?}, hits={:?})",
        hero.position(),
        hero.monsters.get(&desert_merc),
        &hero.revive_costs[revives_before..],
        hero.monster_hits.iter().rev().take(12).collect::<Vec<_>>()
    );
    eprintln!("polish: phase 5c (City of the Damned cross-act living merc + death 0x9B) ok");

    // The pack can surround the hero before the mercenary falls. Teleport back
    // to the arrival cell, then use the normal waypoint approach and menu.
    // Allow a second cast if a hit interrupts the first.
    if distance(hero.position().unwrap(), act4_start) > 4 {
        hero.send(&select_right_skill(SKILL_TELEPORT));
        waypoint_exchange(&mut hero, &mut h_log);
        for step in 0..40 {
            if distance(hero.position().unwrap(), act4_start) <= 4 {
                break;
            }
            if step % 20 == 0 {
                hero.send(&cast_right_at(act4_start));
            }
            waypoint_exchange(&mut hero, &mut h_log);
        }
    }

    // Warp cross-act from City of the Damned (`0x6a`) -> Kurast Docks (`0x4b`) and resurrect at Asheara!
    warp_waypoint_cross_act(&mut hero, &mut h_log, &wp_classes, KURAST_DOCKTOWN);
    walk_route_solo(&mut hero, &mut h_log, KURAST_DOCKS_WP_TO_ASHEARA);
    let (asheara_guid, _) = reach_npc_solo(&mut hero, &mut h_log, ASHEARA);
    talk_solo(&mut hero, &mut h_log, asheara_guid);
    let pets_before = hero.pet_params.len();
    let revives_before = hero.revive_costs.len();
    let tx_before = hero.transactions.len();
    let assigns_before = hero.monster_assigns.len();
    hero.send(&resurrect_merc_cmd(asheara_guid));
    for _ in 0..80 {
        logged_exchange(&mut hero, &mut h_log);
        if hero.pet_params.len() > pets_before && hero.monster_assigns[assigns_before..].iter().any(|&(g, _, _)| g == desert_merc) {
            break;
        }
    }
    assert!(
        hero.pet_params[pets_before..].iter().any(|p| u32::from_le_bytes(p[8..12].try_into().unwrap()) == desert_merc),
        "cross-act 0x62 resurrect expected 0x81 for Desert Mercenary {desert_merc}"
    );
    assert!(
        hero.revive_costs[revives_before..].contains(&(0xFFFF, 0)),
        "cross-act 0x62 resurrect expected 0x9B(0xFFFF, 0)"
    );
    assert!(
        hero.transactions[tx_before..].iter().any(|&(t, r, _, _)| t == 0 && r == 5),
        "cross-act 0x62 resurrect expected 0x2A (0, 5): {:?}",
        &hero.transactions[tx_before..]
    );
    assert!(
        hero.monster_assigns[assigns_before..].iter().any(|&(g, _, _)| g == desert_merc),
        "cross-act 0x62 resurrect expected fresh 0xAC for Desert Mercenary {desert_merc} in Kurast Docks"
    );
    leave_npc_solo(&mut hero, &mut h_log, asheara_guid);
    eprintln!("polish: phase 5d (Kurast Docks Asheara cross-act 0x62 resurrect of {desert_merc}) ok");

    // =========================================================================
    // 6. Act III (Asheara) and Act V (Qual-Kehk) hireling sellers (Act II Greiz hired in 5a)
    // =========================================================================
    let (_iron_wolf, _) = hire_from_seller_solo(&mut hero, &mut h_log, ASHEARA, MERC_IRON_WOLF, "Act III Asheara");

    let asheara_to_wp: Vec<[i32; 2]> = KURAST_DOCKS_WP_TO_ASHEARA.iter().rev().copied().collect();
    walk_route_solo(&mut hero, &mut h_log, &asheara_to_wp);
    warp_waypoint_cross_act(&mut hero, &mut h_log, &wp_classes, HARROGATH);
    walk_route_solo(&mut hero, &mut h_log, HARROGATH_WP_TO_QUAL_KEHK);
    let (_barb_merc, _) = hire_from_seller_solo(&mut hero, &mut h_log, QUAL_KEHK, MERC_BARBARIAN, "Act V Qual-Kehk");
    eprintln!("polish: phase 6 (Asheara + Qual-Kehk hireling sellers) ok");

    // =========================================================================
    // 7. Harrogath Larzuk (`0x1ff`) socket menu & Anya (`0x200`) personalize menu
    // =========================================================================
    let qual_to_wp: Vec<[i32; 2]> = HARROGATH_WP_TO_QUAL_KEHK.iter().rev().copied().collect();
    walk_route_solo(&mut hero, &mut h_log, &qual_to_wp);

    // 7a. Larzuk (`0x1ff`) socket menu on carried normal Quilted Armor (`qui `)
    walk_route_solo(&mut hero, &mut h_log, HARROGATH_WP_TO_LARZUK);
    let (larzuk_guid, _) = reach_npc_solo(&mut hero, &mut h_log, LARZUK);
    talk_solo(&mut hero, &mut h_log, larzuk_guid);

    hero.send(&pickup_to_cursor_cmd(larzuk_armor_guid));
    for _ in 0..10 {
        logged_exchange(&mut hero, &mut h_log);
    }
    let clears_before = hero.cursor_clears.len();
    let accepts_before = hero.item_accepts.len();
    let msgs_before = hero.item_messages.len();
    hero.send(&menu_cmd(0, larzuk_guid, larzuk_armor_guid));
    for _ in 0..40 {
        logged_exchange(&mut hero, &mut h_log);
        if hero.item_accepts.len() > accepts_before {
            break;
        }
    }
    for _ in 0..4 {
        logged_exchange(&mut hero, &mut h_log);
    }
    assert!(
        hero.cursor_clears[clears_before..].iter().any(|&(ut, g)| ut == 0 && g == hero_guid),
        "Larzuk socket expected 0x42 DESTROYHANDITEM"
    );
    assert!(
        hero.item_accepts[accepts_before..].contains(&(larzuk_guid, 6)),
        "Larzuk socket expected 0x58 type 6 accept: {:?}",
        &hero.item_accepts[accepts_before..]
    );
    let socketed_qui = hero.item_messages[msgs_before..]
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::ItemWorld(it)) => Some((it.item_id, decode_item_bits(&it.bits))),
            Ok(ServerMessage::ItemOwned(it)) => Some((it.item_id, decode_item_bits(&it.bits))),
            _ => None,
        })
        .find(|(_, d)| {
            matches!(d.base, Some(ItemBase::Code(c)) if c.0 == *b"qui ")
                && d.flags.is_some_and(|fl| fl.0 & F_SOCKETED != 0)
        });
    let (socketed_qui_guid, _) = socketed_qui.expect("Larzuk socketed Quilted Armor with F_SOCKETED");

    // Second Larzuk attempt (reward already claimed) -> 0x58 type 7 refusal!
    hero.send(&pickup_to_cursor_cmd(socketed_qui_guid));
    for _ in 0..10 {
        logged_exchange(&mut hero, &mut h_log);
    }
    let accepts_before = hero.item_accepts.len();
    hero.send(&menu_cmd(0, larzuk_guid, socketed_qui_guid));
    for _ in 0..40 {
        logged_exchange(&mut hero, &mut h_log);
        if hero.item_accepts.len() > accepts_before {
            break;
        }
    }
    assert!(
        hero.item_accepts[accepts_before..].contains(&(larzuk_guid, 7)),
        "post-claim Larzuk socket must refuse with 0x58 type 7"
    );
    leave_npc_solo(&mut hero, &mut h_log, larzuk_guid);
    eprintln!("polish: phase 7a (Harrogath Larzuk 0x1ff socket + refusal) ok");

    // 7b. Anya (`0x200`) personalize menu on carried normal Cap (`cap `)
    let larzuk_to_wp: Vec<[i32; 2]> = HARROGATH_WP_TO_LARZUK.iter().rev().copied().collect();
    walk_route_solo(&mut hero, &mut h_log, &larzuk_to_wp);
    walk_route_solo(&mut hero, &mut h_log, HARROGATH_WP_TO_ANYA);
    let (anya_guid, _) = reach_npc_solo(&mut hero, &mut h_log, ANYA);
    talk_solo(&mut hero, &mut h_log, anya_guid);

    hero.send(&pickup_to_cursor_cmd(anya_cap_guid));
    for _ in 0..10 {
        logged_exchange(&mut hero, &mut h_log);
    }
    let clears_before = hero.cursor_clears.len();
    let accepts_before = hero.item_accepts.len();
    let msgs_before = hero.item_messages.len();
    hero.send(&menu_cmd(0, anya_guid, anya_cap_guid));
    for _ in 0..40 {
        logged_exchange(&mut hero, &mut h_log);
        if hero.item_accepts.len() > accepts_before {
            break;
        }
    }
    for _ in 0..4 {
        logged_exchange(&mut hero, &mut h_log);
    }
    assert!(
        hero.cursor_clears[clears_before..].iter().any(|&(ut, g)| ut == 0 && g == hero_guid),
        "Anya personalize expected 0x42 DESTROYHANDITEM"
    );
    assert!(
        hero.item_accepts[accepts_before..].contains(&(anya_guid, 6)),
        "Anya personalize expected 0x58 type 6 accept: {:?}",
        &hero.item_accepts[accepts_before..]
    );
    let named_cap = hero.item_messages[msgs_before..]
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::ItemWorld(it)) => Some((it.item_id, decode_item_bits(&it.bits))),
            Ok(ServerMessage::ItemOwned(it)) => Some((it.item_id, decode_item_bits(&it.bits))),
            _ => None,
        })
        .find(|(_, d)| {
            matches!(d.base, Some(ItemBase::Code(c)) if c.0 == *b"cap ")
                && d.flags.is_some_and(|fl| fl.0 & F_PERSONALIZED != 0)
        });
    let (named_cap_guid, _) = named_cap.expect("Anya personalized Cap with F_PERSONALIZED");

    // Second Anya attempt (reward already claimed) -> 0x58 type 7 refusal!
    hero.send(&pickup_to_cursor_cmd(named_cap_guid));
    for _ in 0..10 {
        logged_exchange(&mut hero, &mut h_log);
    }
    let accepts_before = hero.item_accepts.len();
    hero.send(&menu_cmd(0, anya_guid, named_cap_guid));
    for _ in 0..40 {
        logged_exchange(&mut hero, &mut h_log);
        if hero.item_accepts.len() > accepts_before {
            break;
        }
    }
    assert!(
        hero.item_accepts[accepts_before..].contains(&(anya_guid, 7)),
        "post-claim Anya personalize must refuse with 0x58 type 7"
    );
    leave_npc_solo(&mut hero, &mut h_log, anya_guid);
    eprintln!("polish: phase 7b (Harrogath Anya 0x200 personalize + refusal) ok");

    hero.assert_no_jumps("polish");
    leave(&mut hero);
    stop(server, "polish live world");
}
