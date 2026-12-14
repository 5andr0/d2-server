//! Two clients check stat and skill allocation, emotes, position correction
//! and gold drops. Selling the selected portal tome resets the right-hand
//! skill and clears its quantity. Akara refunds spent points only once.
//!
//! Cain identifies carried, cubed and equipped items but skips the stash.
//! Completing his rescue waives the 100 gold per item. Charsi's sales test
//! belt contents, cursor removal, resale inventory, price caps and overflow
//! gold visible to both players.

use d2_items::item_codec::{Extended, NormalData, Quality};
use d2_items::items::{ItemBase, ItemFlags, ItemMode, decode_item_bits};

use super::*;

const TRADER: CharacterFixture = CharacterFixture {
    name: "CainTrader",
    class_id: 1, // Sorceress
    strength: None,
    ranks: &[],
};
const OBSERVER: CharacterFixture = CharacterFixture {
    name: "CainWatch",
    class_id: 3, // Paladin
    strength: None,
    ranks: &[],
};
const LEVEL: u32 = 12;
const GOLD_LIMIT: u32 = LEVEL * 10_000;
/// Sorceress base stats from charstats.bin: str 10, dex 25, int 35, vit 10;
/// life/vit 4 (1.0), stam/vit 4 (1.0), mana/int 8 (2.0).
const SORC_STR_BASE: u32 = 10;
const SORC_INT_BASE: u32 = 35;
const SORC_DEX_BASE: u32 = 25;
const SORC_VIT_BASE: u32 = 10;
/// Start with +2 invested in each attribute (8 above base) + 10 unspent statpts + 5 newskills.
const TRADER_INIT_GOLD: u32 = 119_600;
const TRADER_STATS: &[(u32, u32)] = &[
    (0, SORC_STR_BASE + 2),
    (1, SORC_INT_BASE + 2),
    (2, SORC_DEX_BASE + 2),
    (3, SORC_VIT_BASE + 2),
    (4, 10),
    (5, 5),
    (6, 200 << 8),
    (7, 200 << 8),
    (8, 60 << 8),
    (9, 60 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
    (14, TRADER_INIT_GOLD),
];
/// Observer starts with 150 gold (cannot afford 200g Cain identify until picking up 100g drop).
const OBSERVER_INIT_GOLD: u32 = 150;
const OBSERVER_STATS: &[(u32, u32)] = &[
    (0, 25),
    (1, 15),
    (2, 20),
    (3, 25),
    (6, 200 << 8),
    (7, 200 << 8),
    (8, 30 << 8),
    (9, 30 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
    (14, OBSERVER_INIT_GOLD),
];
/// MonStats rows: Akara, Charsi, Deckard Cain (Act I town).
pub(super) const AKARA: u16 = 0x94;
const CHARSI: u16 = 0x9a;
const CAIN_TOWN: u16 = 0x109;
/// Quest indices and save record offset (normal difficulty).
const QUEST_RECORD: usize = 345;
const QUEST_DEN: usize = 1;
const QUEST_CAIN: usize = 4;
const QUEST_RESPEC: usize = 41;
/// Equipment slots.
const RIGHT_ARM: u8 = 4;
const BELT_LOC: u8 = 8;
/// Skills used in allocation / respec / scroll sell.
const SKILL_ATTACK: u16 = 0;
const SKILL_AMAZON_MAGIC_ARROW: u16 = 6;
const SKILL_WARMTH: u16 = 37; // Sorceress passive (reqlevel 1)
const SKILL_ICE_BOLT: u16 = 39; // Sorceress reqlevel 1
const SKILL_ICE_BLAST: u16 = 45; // Sorceress reqlevel 6, prereq Ice Bolt (39)
const SKILL_BLIZZARD: u16 = 59; // Sorceress reqlevel 24 (> LEVEL 12)
const SKILL_TOWN_PORTAL: u16 = 220;
/// Event sounds and states.
const SOUND_RESPEC: u16 = 2;
const SOUND_FREE_HOVER: u16 = 6;
const EMOTE_HELP: u16 = 0x19;
const STATE_SYNC_WARPED: u8 = 108;
const MENU_TRADE: u32 = 1;
const STEP_BUDGET: u32 = 250;

fn unit_command(opcode: u8, unit_type: u32, guid: u32) -> Vec<u8> {
    let mut p = vec![opcode];
    p.extend_from_slice(&unit_type.to_le_bytes());
    p.extend_from_slice(&guid.to_le_bytes());
    p
}

fn trade_command(opcode: u8, npc: u32, item: u32, a: u32, b: u32) -> Vec<u8> {
    let mut p = vec![opcode];
    for word in [npc, item, a, b] {
        p.extend_from_slice(&word.to_le_bytes());
    }
    p
}

fn menu_command(menu: u32, npc: u32, param: u32) -> Vec<u8> {
    let mut p = vec![0x38];
    for word in [menu, npc, param] {
        p.extend_from_slice(&word.to_le_bytes());
    }
    p
}

fn alloc_stat_cmd(stat: u8, count_minus_1: u8) -> Vec<u8> {
    vec![0x3A, stat, count_minus_1]
}

fn alloc_skill_cmd(skill: u16) -> Vec<u8> {
    let mut p = vec![0x3B];
    p.extend_from_slice(&skill.to_le_bytes());
    p
}

fn cain_identify_cmd(npc_guid: u32) -> Vec<u8> {
    let mut p = vec![0x34];
    p.extend_from_slice(&npc_guid.to_le_bytes());
    p
}

fn emote_cmd(emote: u16) -> Vec<u8> {
    let mut p = vec![0x3F];
    p.extend_from_slice(&emote.to_le_bytes());
    p
}

fn drop_gold_cmd(unit_guid: u32, amount: u32) -> Vec<u8> {
    let mut p = vec![0x50];
    p.extend_from_slice(&unit_guid.to_le_bytes());
    p.extend_from_slice(&amount.to_le_bytes());
    p
}

fn sync_pos_cmd(x: u16, y: u16) -> Vec<u8> {
    d2_gs::movement::MoveCommand::UpdatePlayerPos(d2_gs::d2gs::Position { x, y }).encode()
}

fn select_skill_cmd(skill: u16, left: bool) -> Vec<u8> {
    let mut p = vec![0x3C];
    p.extend_from_slice(&skill.to_le_bytes());
    p.push(0);
    p.push(if left { 0x80 } else { 0x00 });
    p.extend_from_slice(&u32::MAX.to_le_bytes());
    p
}

fn pickup_to_cursor_cmd(item_guid: u32) -> Vec<u8> {
    let mut p = vec![0x19];
    p.extend_from_slice(&item_guid.to_le_bytes());
    p
}

fn make_tome(x: u32, y: u32, qty: u32) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x,
        y,
        page: 1,
        ear: None,
        code: *b"tbk ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x2222_3333,
            ilvl: 3,
            quality: Quality::Normal(NormalData { scroll: Some(0), ..NormalData::default() }),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: None,
            cur_dur: None,
            gold: None,
            quantity: Some(qty),
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn make_stored_item(
    code: &[u8; 4],
    page: u32,
    x: u32,
    y: u32,
    identified: bool,
    quality: Quality,
    defense: Option<i64>,
    dur: Option<(u32, u32)>,
    seed: u32,
) -> Item {
    Item {
        flags: F_JUSTSAVED | if identified { F_IDENTIFIED } else { 0 },
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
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
            ilvl: 5,
            quality,
            gfx: matches!(code, b"rin " | b"amu ").then_some(0),
            auto_affix: None,
            runeword: None,
            defense,
            max_dur: dur.map(|(_, m)| i64::from(m)),
            cur_dur: dur.map(|(c, _)| i64::from(c)),
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn make_equipped_item(
    code: &[u8; 4],
    body_loc: u8,
    identified: bool,
    quality: Quality,
    defense: Option<i64>,
    dur: (u32, u32),
    seed: u32,
) -> Item {
    Item {
        flags: F_JUSTSAVED | if identified { F_IDENTIFIED } else { 0 },
        format: 101,
        mode: MODE_EQUIP,
        ground: None,
        body_loc: u32::from(body_loc),
        x: 0,
        y: 0,
        page: 0,
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed,
            ilvl: 5,
            quality,
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense,
            max_dur: Some(i64::from(dur.1)),
            cur_dur: Some(i64::from(dur.0)),
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn last_attr(seat: &Seat, stat: u8) -> Option<u32> {
    seat.attributes.iter().rev().find(|&&(id, _)| id == stat).map(|&(_, v)| v)
}

pub(super) fn settle(trader: &mut Seat, observer: &mut Seat, exchanges: u32) {
    for _ in 0..exchanges {
        if let Some(at) = trader.position() {
            observer.approach(at, 4);
        }
        exchange(&mut [&mut *trader, &mut *observer]);
    }
}

pub(super) fn until(trader: &mut Seat, observer: &mut Seat, what: &str, mut done: impl FnMut(&Seat) -> bool) {
    for _ in 0..STEP_BUDGET {
        if done(trader) {
            return;
        }
        if let Some(at) = trader.position() {
            observer.approach(at, 4);
        }
        exchange(&mut [&mut *trader, &mut *observer]);
    }
    panic!(
        "{what}: attrs {:?}, skills {:?}, tx {:?}, sounds {:?}: {}",
        &trader.attributes[trader.attributes.len().saturating_sub(12)..],
        trader.skill_updates,
        trader.transactions,
        trader.sounds,
        trader.summary()
    );
}

fn until_observer(trader: &mut Seat, observer: &mut Seat, what: &str, mut done: impl FnMut(&Seat) -> bool) {
    for _ in 0..STEP_BUDGET {
        if done(observer) {
            return;
        }
        exchange(&mut [&mut *trader, &mut *observer]);
    }
    panic!("{what}: observer tx {:?}, sounds {:?}: {}", observer.transactions, observer.sounds, observer.summary());
}

/// Walks `trader` until `class` is in view and within 5 subtiles; `observer` follows.
pub(super) fn find_npc(trader: &mut Seat, observer: &mut Seat, class: u16) -> u32 {
    const STEP: i32 = 8;
    const DIRECTIONS: [[i32; 2]; 8] = [[-1, 0], [0, -1], [1, 0], [0, 1], [-1, -1], [1, -1], [1, 1], [-1, 1]];
    let in_town = |at: [i32; 2]| {
        let [x0, y0, x1, y1] = LIVE_TOWN_BOX;
        (x0..x1).contains(&at[0]) && (y0..y1).contains(&at[1])
    };
    let found = |seat: &Seat| seat.monsters.iter().find(|(_, m)| m.class == class && m.alive).map(|(&guid, m)| (guid, m.at));
    let walk = |trader: &mut Seat, observer: &mut Seat, to: [i32; 2], budget: u32, until_seen: bool| {
        for _ in 0..budget {
            if trader.approach(to, 2) {
                return true;
            }
            if until_seen && found(trader).is_some() {
                return false;
            }
            if let Some(at) = trader.position() {
                observer.approach(at, 4);
            }
            exchange(&mut [&mut *trader, &mut *observer]);
        }
        false
    };
    let reach = |trader: &mut Seat, observer: &mut Seat, guid: u32, budget: u32| {
        for _ in 0..budget {
            let Some(at) = trader.monsters.get(&guid).map(|m| m.at) else { return false };
            if trader.approach(at, 5) {
                return true;
            }
            if let Some(pos) = trader.position() {
                observer.approach(pos, 4);
            }
            exchange(&mut [&mut *trader, &mut *observer]);
        }
        false
    };
    if class == CHARSI {
        for &waypoint in &[[4488, 4627], [4473, 4628], [4456, 4628], [4446, 4634], [4440, 4624]] {
            walk(trader, observer, waypoint, 60, false);
        }
        if let Some((guid, _)) = found(trader)
            && reach(trader, observer, guid, 90)
        {
            return guid;
        }
    } else if let Some((guid, _)) = found(trader)
        && reach(trader, observer, guid, 120)
    {
        return guid;
    }
    if class == AKARA {
        for &point in &LIVE_ROUTE[..7] {
            if found(trader).is_some() {
                break;
            }
            walk(trader, observer, cell(point), 90, false);
        }
        walk(trader, observer, [4532, 4612], 90, false);
        if let Some((guid, _)) = found(trader)
            && reach(trader, observer, guid, 120)
        {
            return guid;
        }
    } else if trader.position().is_some_and(|p| p[0] > 4500) {
        walk(trader, observer, [4528, 4627], 90, false);
        for &point in LIVE_ROUTE[..7].iter().rev() {
            if found(trader).is_some() {
                break;
            }
            walk(trader, observer, cell(point), 90, true);
        }
        if let Some((guid, _)) = found(trader)
            && reach(trader, observer, guid, 120)
        {
            return guid;
        }
    }
    let start = trader.position().expect("placed");
    let grid = |[i, j]: [i32; 2]| [start[0] + i * STEP, start[1] + j * STEP];
    let mut stack = vec![[0, 0]];
    let mut seen = BTreeSet::from([[0, 0]]);
    let mut failed = BTreeSet::new();
    let mut tried = BTreeSet::new();
    for _ in 0..400 {
        let Some(&top) = stack.last() else { break };
        let target = found(trader);
        if let Some((guid, at)) = target
            && distance(grid(top), at) <= 24
            && tried.insert(top)
            && reach(trader, observer, guid, 90)
        {
            return guid;
        }
        let mut next: Vec<[i32; 2]> = DIRECTIONS
            .iter()
            .map(|[di, dj]| [top[0] + di, top[1] + dj])
            .filter(|c| !seen.contains(c) && !failed.contains(&(top, *c)) && in_town(grid(*c)))
            .collect();
        if let Some((_, at)) = target {
            next.sort_by_key(|c| distance(grid(*c), at));
        }
        match next.first() {
            Some(&c) => {
                if walk(trader, observer, grid(c), 60, target.is_none()) {
                    seen.insert(c);
                    stack.push(c);
                } else {
                    if target.is_some() || found(trader).is_none() {
                        failed.insert((top, c));
                    }
                    if trader.position().is_some_and(|here| distance(here, grid(top)) > 3) {
                        walk(trader, observer, grid(top), 60, false);
                    }
                }
            }
            None => {
                stack.pop();
                if let Some(&back) = stack.last() {
                    walk(trader, observer, grid(back), 60, false);
                }
            }
        }
    }
    panic!(
        "could not find NPC class {class:#x} from {:?}; seen: {:?}",
        trader.position(),
        trader.monsters.values().map(|m| (m.class, m.at)).collect::<Vec<_>>()
    );
}

pub(super) fn greet(actor: &mut Seat, other: &mut Seat, npc: u32) {
    let before = actor.npc_infos.len();
    for attempt in 0..STEP_BUDGET {
        if actor.npc_infos[before..].iter().any(|&(_, g, _)| g == npc) {
            break;
        }
        assert!(attempt + 1 < STEP_BUDGET, "no 0x27 from {npc}: {}", actor.summary());
        if attempt % 12 == 0 {
            if let Some(at) = actor.monsters.get(&npc).map(|m| m.at) {
                actor.approach(at, 5);
            }
            actor.send(&unit_command(0x13, UNIT_MONSTER, npc));
        }
        exchange(&mut [&mut *actor, &mut *other]);
    }
    actor.send(&unit_command(0x2F, UNIT_MONSTER, npc));
    for _ in 0..2 {
        exchange(&mut [&mut *actor, &mut *other]);
    }
}

pub(super) fn part(actor: &mut Seat, other: &mut Seat, npc: u32) {
    actor.send(&unit_command(0x30, UNIT_MONSTER, npc));
    for _ in 0..3 {
        exchange(&mut [&mut *actor, &mut *other]);
    }
}

fn decode_item_frame(frame: &[u8]) -> Option<(u8, u8, u32, [u8; 4], bool, bool)> {
    let (action, guid, bits) = match ServerMessage::decode(frame).ok()? {
        ServerMessage::ItemWorld(item) => (item.action, item.item_id, item.bits),
        ServerMessage::ItemOwned(item) => (item.action, item.item_id, item.bits),
        _ => return None,
    };
    let decoded = decode_item_bits(&bits);
    let ItemBase::Code(code) = decoded.base? else { return None };
    let flags = decoded.flags?;
    Some((frame[0], action, guid, code.0, flags.identified(), flags.has(ItemFlags::NEW_ITEM)))
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_npc_points_respec_cain_sales_and_standalone_packets() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let trader_path = dir.path().join("CainTrader.d2s");
    let observer_path = dir.path().join("CainWatch.d2s");

    // Trader items:
    // - Portal tome at (0,0) for the skill reset on sale to Akara.
    // - Move the 2x2 buckler at (1,0) to the cursor (0x19) and sell in mode 4 (0x42).
    // - spl (2x3) at (3,0) inv: unidentified magic Splint Mail (damaged dur 20/30) -> Cain free
    //   identify, then sell at Charsi for resale clone (0x9C 0x0B) + gold overflow pile.
    // - rin (1x1) at (0,0) cube (save page 4): unidentified magic ring -> Cain identifies cube.
    // - Unidentified magic short sword in the right hand for Cain to identify.
    // - lbt (2x2) at (0,0) stash (save page 5): unidentified magic boots -> Cain skips stash.
    // - lbl (2x1) equipped BELT (body_loc 8) + 5 hp1 belt potions (slots 0..=4):
    //   belt potion sell (mode 2) refused; equipped belt sell (mode 1) relocates slot 4 potion.
    let trader_items = [
        make_tome(0, 0, 5),
        make_stored_item(b"buc ", 1, 1, 0, true, Quality::Normal(NormalData::default()), Some(6), Some((12, 12)), 0x1111_0001),
        make_stored_item(b"spl ", 1, 3, 0, false, Quality::Magic { prefix: 0, suffix: 0 }, Some(95), Some((20, 30)), 0x1111_0002),
        make_stored_item(b"rin ", 4, 0, 0, false, Quality::Magic { prefix: 0, suffix: 0 }, None, None, 0x1111_0003),
        make_stored_item(b"lbt ", 5, 0, 0, false, Quality::Magic { prefix: 0, suffix: 0 }, Some(3), Some((12, 12)), 0x1111_0005),
        make_equipped_item(b"lbl ", BELT_LOC, true, Quality::Normal(NormalData::default()), Some(5), (12, 12), 0x1111_0006),
        belt_potion(0),
        belt_potion(1),
        belt_potion(2),
        belt_potion(3),
        belt_potion(4),
        // Save equipped arm items last.
        make_equipped_item(b"ssd ", RIGHT_ARM, false, Quality::Magic { prefix: 0, suffix: 0 }, None, (24, 24), 0x1111_0004),
    ];
    let mut trader_save = live_save(TRADER, TRADER_STATS, &trader_items, &tables);
    trader_save[0x2b] = LEVEL as u8;
    // Den of Evil completed, Search for Cain completed (spawns town Cain + free identify),
    // Akara's respec reward is pending.
    trader_save[QUEST_RECORD + 2 * QUEST_DEN] |= 1;
    trader_save[QUEST_RECORD + 2 * QUEST_CAIN] |= 1;
    trader_save[QUEST_RECORD + 2 * QUEST_RESPEC] |= 1 << 1;
    finalize_character_save(&mut trader_save);
    fs::write(&trader_path, trader_save).unwrap();

    // Observer: CAIN incomplete, 150 gold, 2 unidentified magic rings (200g to identify).
    let observer_items = [
        make_stored_item(b"rin ", 1, 0, 0, false, Quality::Magic { prefix: 0, suffix: 0 }, None, None, 0x2222_0001),
        make_stored_item(b"rin ", 1, 1, 0, false, Quality::Magic { prefix: 0, suffix: 0 }, None, None, 0x2222_0002),
    ];
    let mut observer_save = live_save(OBSERVER, OBSERVER_STATS, &observer_items, &tables);
    observer_save[0x2b] = LEVEL as u8;
    finalize_character_save(&mut observer_save);
    fs::write(&observer_path, observer_save).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&trader_path)
        .arg("--peer-save")
        .arg(&observer_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let mut trader = Seat::new(TRADER.name, ready_saved_character(address, false, false, TRADER));
    send_join_act(&mut trader.wire);
    until_ready(&mut [&mut trader]);
    let mut observer = Seat::new(OBSERVER.name, ready_saved_character(address, false, false, OBSERVER));
    send_join_act(&mut observer.wire);
    until_ready(&mut [&mut trader, &mut observer]);
    settle(&mut trader, &mut observer, 6);

    let trader_guid = trader.guid.expect("trader guid");
    let observer_guid = observer.guid.expect("observer guid");

    // Locate Trader's initial owned item GUIDs by code.
    let find_owned = |seat: &Seat, code: &[u8; 4]| -> u32 {
        seat.owned
            .iter()
            .find(|(_, (c, _))| c == code)
            .map(|(&g, _)| g)
            .unwrap_or_else(|| panic!("missing owned {:?} in {:?}", String::from_utf8_lossy(code), seat.owned))
    };
    let tome_guid = find_owned(&trader, b"tbk ");
    let observer_ring = find_owned(&observer, b"rin ");
    let buckler_guid = find_owned(&trader, b"buc ");
    let splint_guid = find_owned(&trader, b"spl ");
    let cube_ring_guid = find_owned(&trader, b"rin ");
    let sword_guid = find_owned(&trader, b"ssd ");
    let stash_boots_guid = find_owned(&trader, b"lbt ");
    let belt_guid = find_owned(&trader, b"lbl ");
    let belt_potions: Vec<u32> = trader.owned.iter().filter(|(_, (c, m))| c == b"hp1 " && *m == ItemMode::InBelt).map(|(&g, _)| g).collect();
    assert_eq!(belt_potions.len(), 5, "expected 5 belt potions, got {:?}", belt_potions);

    // =========================================================================
    // Phase 1 allocates stat and skill points (0x3A and 0x3B).
    // =========================================================================
    // Allocate: +1 Str, +2 Dex, +2 Ene, +2 Vit, then +20 Str (clamped to remaining 3 statpts).
    trader.send(&alloc_stat_cmd(0, 0));
    trader.send(&alloc_stat_cmd(2, 1));
    trader.send(&alloc_stat_cmd(1, 1));
    trader.send(&alloc_stat_cmd(3, 1));
    trader.send(&alloc_stat_cmd(0, 19));
    until(&mut trader, &mut observer, "stat allocations flushed", |s| last_attr(s, 4) == Some(0));
    assert_eq!(last_attr(&trader, 0), Some(SORC_STR_BASE + 2 + 4), "strength after +1 and clamped +3");
    assert_eq!(last_attr(&trader, 2), Some(SORC_DEX_BASE + 2 + 2), "dexterity after +2");
    assert_eq!(last_attr(&trader, 1), Some(SORC_INT_BASE + 2 + 2), "energy after +2");
    assert_eq!(last_attr(&trader, 3), Some(SORC_VIT_BASE + 2 + 2), "vitality after +2");
    // Sorceress: +2 Ene -> +4 mana (4 << 8 = 1024), +2 Vit -> +4 life (4 << 8) & +2 stamina (2 << 8).
    assert_eq!(last_attr(&trader, 7), Some(204 << 8), "maxhp after +2 vit");
    assert_eq!(last_attr(&trader, 9), Some(64 << 8), "maxmana after +2 ene");
    assert_eq!(last_attr(&trader, 11), Some(92 << 8), "maxstamina after +2 vit");
    assert_eq!(last_attr(&trader, 4), Some(0), "statpts clamped to 0");

    // Allocate skill points with 0x3B.
    // 1. Out-of-range skill -> 0x21(Attack, 1, remove=0).
    let sk_before = trader.skill_updates.len();
    trader.send(&alloc_skill_cmd(9999));
    until(&mut trader, &mut observer, "out-of-range 0x21 Attack", |s| s.skill_updates.len() > sk_before);
    assert_eq!(trader.skill_updates[sk_before], (0, 0, trader_guid, SKILL_ATTACK, 1, 0));

    // 2. Wrong class (Amazon), missing prereq (Ice Blast before Ice Bolt), level too high (Blizzard).
    let sk_refuse = trader.skill_updates.len();
    trader.send(&alloc_skill_cmd(SKILL_AMAZON_MAGIC_ARROW));
    trader.send(&alloc_skill_cmd(SKILL_ICE_BLAST));
    trader.send(&alloc_skill_cmd(SKILL_BLIZZARD));
    settle(&mut trader, &mut observer, 4);
    assert_eq!(trader.skill_updates.len(), sk_refuse, "refused skills must not emit 0x21");

    // 3. Allocate Ice Bolt x2 (39), then Ice Blast x1 (45, prereq now met), then Warmth x1 (37, passive).
    trader.send(&alloc_skill_cmd(SKILL_ICE_BOLT));
    trader.send(&alloc_skill_cmd(SKILL_ICE_BOLT));
    trader.send(&alloc_skill_cmd(SKILL_ICE_BLAST));
    trader.send(&alloc_skill_cmd(SKILL_WARMTH));
    until(&mut trader, &mut observer, "4 skill point allocations", |s| s.skill_updates.len() >= sk_refuse + 4);
    let added = &trader.skill_updates[sk_refuse..];
    assert_eq!(added[0], (0, 0, trader_guid, SKILL_ICE_BOLT, 1, 0));
    assert_eq!(added[1], (0, 0, trader_guid, SKILL_ICE_BOLT, 2, 0));
    assert_eq!(added[2], (0, 0, trader_guid, SKILL_ICE_BLAST, 1, 0));
    assert_eq!(added[3], (0, 0, trader_guid, SKILL_WARMTH, 1, 0));
    until(&mut trader, &mut observer, "newskills updated to 1", |s| last_attr(s, 5) == Some(1));
    assert_eq!(last_attr(&trader, 5), Some(1), "newskills: 5 - 4 = 1");

    // =========================================================================
    // Phase 2: Standalone packets (0x3F PlayEmote, 0x5F SyncPosition)
    // =========================================================================
    let t_sounds = trader.sounds.len();
    let o_sounds = observer.sounds.len();
    // Out-of-range emote ignored.
    trader.send(&emote_cmd(0x18));
    settle(&mut trader, &mut observer, 3);
    assert!(!trader.sounds[t_sounds..].iter().any(|&(_, s)| s == 0x18), "out-of-range emote must be ignored");
    // Valid emote 0x19 broadcasts 0x2C to both speaker and nearby observer.
    trader.send(&emote_cmd(EMOTE_HELP));
    until(&mut trader, &mut observer, "emote sound on trader", |s| {
        s.sounds[t_sounds..].iter().any(|&(g, snd)| g == trader_guid && snd == EMOTE_HELP)
    });
    until_observer(&mut trader, &mut observer, "emote sound on observer", |s| {
        s.sounds[o_sounds..].iter().any(|&(g, snd)| g == trader_guid && snd == EMOTE_HELP)
    });

    // SyncPosition (0x5F):
    // 1. Unreachable point in 15..=45 band (40 subtiles north, outside town rooms) -> owner 0x15
    //    with reassign = 0 at the server position and no temporary warp state.
    let start_pos = trader.position().expect("trader position");
    let r_before = trader.reassigns.len();
    let observer_before = observer.reassigns.len();
    let st_before = trader.states.len();
    let unreach_pt = [start_pos[0] as u16, (start_pos[1] - 40) as u16];
    trader.send(&sync_pos_cmd(unreach_pt[0], unreach_pt[1]));
    until(&mut trader, &mut observer, "unreachable 0x5F reassign", |s| s.reassigns.len() > r_before);
    let (r_guid, r_at, r_flag) = trader.reassigns[r_before];
    assert_eq!(r_guid, trader_guid);
    assert_eq!(r_flag, 0, "SendReassignPlayer uses reassign = 0");
    assert_eq!(r_at, start_pos, "unreachable 0x5F snaps to authoritative server position");
    assert!(!observer.reassigns[observer_before..].iter().any(|&(g, _, _)| g == trader_guid));
    assert!(!trader.states[st_before..].iter().any(|&(_, g, st)| g == trader_guid && st == STATE_SYNC_WARPED));

    // 2. Reachable point on open road LIVE_ROUTE[2] = [4496, 4627] (dist ~23 from [4473, 4628]) ->
    // sends 0x15 to observers. The owner gets the temporary state and normal vitals.
    let r_warp_before = trader.reassigns.len();
    let warp_target = LIVE_ROUTE[2];
    trader.send(&sync_pos_cmd(warp_target[0], warp_target[1]));
    until_observer(&mut trader, &mut observer, "reachable 0x5F sync-warp", |s| {
        s.reassigns[observer_before..].iter().any(|&(g, at, f)| g == trader_guid && f == 0 && distance(at, cell(warp_target)) <= 2)
    });
    until(&mut trader, &mut observer, "STATE_sync_warped (108) and owner position", |s| {
        s.states[st_before..].iter().any(|&(_, g, st)| g == trader_guid && st == STATE_SYNC_WARPED)
            && s.position().is_some_and(|at| distance(at, cell(warp_target)) <= 2)
    });
    assert!(!trader.reassigns[r_warp_before..].iter().any(|&(g, _, _)| g == trader_guid));

    // =========================================================================
    // Phase 3 sells the tome and claims Akara's respec.
    // =========================================================================
    let akara = find_npc(&mut trader, &mut observer, AKARA);
    greet(&mut trader, &mut observer, akara);
    let shop_before = trader.shop.len();
    trader.send(&menu_command(MENU_TRADE, akara, 0));
    until(&mut trader, &mut observer, "Akara trade open", |s| s.shop.len() > shop_before);
    settle(&mut trader, &mut observer, 3);

    // Sell the selected Tome of Town Portal (220). The right hand returns
    // to Attack (0x23) and the portal quantity drops to zero (0x22).
    let ss_before = trader.set_skills.len();
    trader.send(&select_skill_cmd(SKILL_TOWN_PORTAL, false));
    until(&mut trader, &mut observer, "select TP right hand", |s| {
        s.set_skills[ss_before..].iter().any(|&(_, g, left, sk, _)| g == trader_guid && !left && sk == SKILL_TOWN_PORTAL)
    });
    let ss_after_select = trader.set_skills.len();
    let if_before = trader.item_frames.len();
    let tx_before = trader.transactions.len();
    trader.send(&trade_command(0x33, akara, tome_guid, 0, 0));
    until(&mut trader, &mut observer, "tome sell 0x2A", |s| s.transactions.len() > tx_before);
    assert_eq!(trader.transactions[tx_before].1, 1, "tome sold");
    assert!(
        trader.set_skills[ss_after_select..].iter().any(|&(_, g, left, sk, _)| g == trader_guid && !left && sk == SKILL_ATTACK),
        "ApplyScrollSkill must reset right hand to Attack (0x23), got {:?}",
        &trader.set_skills[ss_after_select..]
    );
    assert!(
        trader.item_frames[if_before..].iter().any(|f| {
            f.len() == 12
                && f[0] == 0x22
                && u16::from_le_bytes([f[7], f[8]]) == SKILL_TOWN_PORTAL
                && f[9] == 0
        }),
        "ApplyScrollSkill must send 0x22 qty=0 for TP skill, got {:?}",
        &trader.item_frames[if_before..]
    );

    // Both retries of the deleted tome are silent. A live item checks the NPC before
    // possession, then the mode. The replies also confirm the trader kept the sale proceeds.
    let gold = trader.transactions[tx_before].3;
    let tx = trader.transactions.len();
    let shop = trader.shop.len();
    trader.send(&trade_command(0x33, akara, tome_guid, 0, 0));
    trader.send(&trade_command(0x33, u32::MAX, tome_guid, 0, 0));
    trader.send(&trade_command(0x33, u32::MAX, observer_ring, 0, 0));
    trader.send(&trade_command(0x33, akara, observer_ring, 0, 0));
    trader.send(&trade_command(0x33, akara, buckler_guid, 4, 0));
    until(&mut trader, &mut observer, "sale refusals at Akara", |s| s.transactions.len() >= tx + 3);
    settle(&mut trader, &mut observer, 2);
    assert_eq!(
        &trader.transactions[tx..],
        &[(0, 9, u32::MAX, gold), (0, 0x0B, u32::MAX, gold), (0, 9, u32::MAX, gold)]
    );
    assert_eq!(trader.shop.len(), shop, "rejected sales leave stock unchanged");

    // Akara's menu 0 refunds all four skill points and 18 stat points.
    let sk_respec = trader.skill_updates.len();
    let t_snd_respec = trader.sounds.len();
    let o_snd_respec = observer.sounds.len();
    trader.send(&menu_command(0, akara, 0));
    until(&mut trader, &mut observer, "Akara respec 0x21 removals", |s| {
        s.skill_updates[sk_respec..].iter().filter(|&&(_, rem, _, _, _, _)| rem == 1).count() >= 3
    });
    settle(&mut trader, &mut observer, 4);
    let removed_skills: BTreeSet<u16> = trader.skill_updates[sk_respec..]
        .iter()
        .filter(|&&(_, rem, g, _, lvl, _)| rem == 1 && g == trader_guid && lvl == 0)
        .map(|&(_, _, _, sk, _, _)| sk)
        .collect();
    assert!(removed_skills.contains(&SKILL_WARMTH), "Warmth cleared: {removed_skills:?}");
    assert!(removed_skills.contains(&SKILL_ICE_BOLT), "Ice Bolt cleared: {removed_skills:?}");
    assert!(removed_skills.contains(&SKILL_ICE_BLAST), "Ice Blast cleared: {removed_skills:?}");
    assert_eq!(last_attr(&trader, 5), Some(5), "newskills refunded back to 5");
    assert_eq!(last_attr(&trader, 0), Some(SORC_STR_BASE), "str reset to class base");
    assert_eq!(last_attr(&trader, 1), Some(SORC_INT_BASE), "ene reset to class base");
    assert_eq!(last_attr(&trader, 2), Some(SORC_DEX_BASE), "dex reset to class base");
    assert_eq!(last_attr(&trader, 3), Some(SORC_VIT_BASE), "vit reset to class base");
    // 8 pre-invested + 10 allocated = 18 statpts refunded.
    assert_eq!(last_attr(&trader, 4), Some(18), "statpts refunded to 18");
    // Max vitals reduced for the 2 vitality and 2 energy points removed below initial save:
    // 200 - 4 = 196 life, 60 - 4 = 56 mana, 90 - 2 = 88 stamina.
    assert_eq!(last_attr(&trader, 7), Some(196 << 8), "maxhp reset after ClearStats");
    assert_eq!(last_attr(&trader, 9), Some(56 << 8), "maxmana reset after ClearStats");
    assert_eq!(last_attr(&trader, 11), Some(88 << 8), "maxstamina reset after ClearStats");
    assert!(
        trader.sounds[t_snd_respec..].iter().any(|&(g, snd)| g == trader_guid && snd == SOUND_RESPEC),
        "respec sound 2 to owner"
    );
    assert!(
        !observer.sounds[o_snd_respec..].iter().any(|&(g, snd)| g == trader_guid && snd == SOUND_RESPEC),
        "respec sound 2 must be owner-only"
    );

    // The first respec spent the reward, so a second request has no effect.
    let t_snd_second = trader.sounds.len();
    trader.send(&menu_command(0, akara, 0));
    settle(&mut trader, &mut observer, 4);
    assert!(
        !trader.sounds[t_snd_second..].iter().any(|&(g, snd)| g == trader_guid && snd == SOUND_RESPEC),
        "second respec must be deactivated"
    );
    part(&mut trader, &mut observer, akara);

    // =========================================================================
    // Phase 4 checks Cain's identification service (0x34) and dropping gold (0x50).
    // =========================================================================
    let cain = find_npc(&mut trader, &mut observer, CAIN_TOWN);
    greet(&mut trader, &mut observer, cain);
    let tx_cain = trader.transactions.len();
    let msg_cain = trader.item_messages.len();
    let snd_cain = trader.sounds.len();
    let gold_before_cain = trader.transactions.last().map(|t| t.3).unwrap_or(TRADER_INIT_GOLD);
    trader.send(&cain_identify_cmd(cain));
    until(&mut trader, &mut observer, "Trader free Cain identify", |s| s.transactions.len() > tx_cain);
    settle(&mut trader, &mut observer, 3);
    assert_eq!(trader.transactions[tx_cain].1, 3, "Cain identify result = 3 (IDENTIFIED)");
    assert_eq!(trader.transactions[tx_cain].3, gold_before_cain, "Cain identify must be FREE when CAIN quest is completed");
    let identified_guids: BTreeSet<u32> = trader.item_messages[msg_cain..]
        .iter()
        .filter_map(|f| decode_item_frame(f))
        .filter(|&(op, act, _, _, id, _)| op == 0x9D && act == 0x15 && id)
        .inspect(|&(_, _, guid, _, _, reload)| assert!(reload, "missing reload on Cain update for item {guid}"))
        .map(|(_, _, g, _, _, _)| g)
        .collect();
    assert!(identified_guids.contains(&splint_guid), "inventory spl identified: {identified_guids:?}");
    assert!(identified_guids.contains(&cube_ring_guid), "cube rin identified: {identified_guids:?}");
    assert!(identified_guids.contains(&sword_guid), "equipped ssd identified: {identified_guids:?}");
    assert!(!identified_guids.contains(&stash_boots_guid), "stash lbt must NOT be identified: {identified_guids:?}");
    assert!(
        trader.sounds[snd_cain..].iter().any(|&(g, snd)| g == trader_guid && snd == SOUND_FREE_HOVER),
        "Cain identify plays sound 6"
    );
    // Cain returns result 9 when no unidentified items remain.
    let tx_cain2 = trader.transactions.len();
    trader.send(&cain_identify_cmd(cain));
    until(&mut trader, &mut observer, "Cain nothing to identify", |s| s.transactions.len() > tx_cain2);
    assert_eq!(trader.transactions[tx_cain2].1, 9, "0 unidentified items returns result 9");
    part(&mut trader, &mut observer, cain);

    // Observer (CAIN quest incomplete) asks Cain with 150 gold for 2 rings (cost 200) -> 0x2A(0xC).
    let cain_at = observer.monsters.get(&cain).map(|m| m.at).expect("observer sees Cain");
    for _ in 0..STEP_BUDGET {
        if observer.approach(cain_at, 4) {
            break;
        }
        exchange(&mut [&mut trader, &mut observer]);
    }
    greet(&mut observer, &mut trader, cain);
    let o_tx = observer.transactions.len();
    observer.send(&cain_identify_cmd(cain));
    until_observer(&mut trader, &mut observer, "Observer Cain NO_GOLD", |s| s.transactions.len() > o_tx);
    assert_eq!(observer.transactions[o_tx].1, 0xC, "insufficient gold returns result 0xC");
    assert_eq!(observer.transactions[o_tx].3, OBSERVER_INIT_GOLD);
    part(&mut observer, &mut trader, cain);

    // Trader drops 100 gold via 0x50 DropGold (after verifying invalid GUID & over-balance refused).
    let g_before_drop = trader.ground.len();
    trader.send(&drop_gold_cmd(observer_guid, 100)); // wrong GUID
    trader.send(&drop_gold_cmd(trader_guid, GOLD_LIMIT + 50)); // over limit
    settle(&mut trader, &mut observer, 3);
    assert_eq!(trader.ground.len(), g_before_drop, "invalid DropGold must not spawn ground gold");

    trader.send(&drop_gold_cmd(trader_guid, 100));
    until(&mut trader, &mut observer, "Trader sees dropped gold pile", |s| {
        s.ground.values().any(|&(code, _)| &code == b"gld ")
    });
    until_observer(&mut trader, &mut observer, "Observer sees dropped gold pile", |s| {
        s.ground.values().any(|&(code, _)| &code == b"gld ")
    });
    // The carried gold arrives with the next vitals pass.
    until(&mut trader, &mut observer, "DropGold deducts 100 gold", |s| last_attr(s, 14) == Some(gold_before_cain - 100));
    let (&gold_pile_guid, &(_, gold_pile_at)) = observer.ground.iter().find(|(_, (c, _))| c == b"gld ").unwrap();

    // Observer picks up the 100 gold pile (now 250g) and pays Cain 200g -> 50g left, result 3.
    for _ in 0..STEP_BUDGET {
        if observer.approach(gold_pile_at, 3) {
            break;
        }
        exchange(&mut [&mut trader, &mut observer]);
    }
    let mut pick = vec![0x16];
    pick.extend_from_slice(&UNIT_ITEM.to_le_bytes());
    pick.extend_from_slice(&gold_pile_guid.to_le_bytes());
    pick.extend_from_slice(&0u32.to_le_bytes());
    observer.send(&pick);
    until_observer(&mut trader, &mut observer, "Observer gold 250", |s| last_attr(s, 14) == Some(250));

    for _ in 0..STEP_BUDGET {
        if observer.approach(cain_at, 4) {
            break;
        }
        exchange(&mut [&mut trader, &mut observer]);
    }
    greet(&mut observer, &mut trader, cain);
    let o_tx2 = observer.transactions.len();
    let o_msg2 = observer.item_messages.len();
    observer.send(&cain_identify_cmd(cain));
    until_observer(&mut trader, &mut observer, "Observer paid Cain identify", |s| s.transactions.len() > o_tx2);
    settle(&mut trader, &mut observer, 3);
    assert_eq!(observer.transactions[o_tx2].1, 3, "paid Cain identify result = 3");
    assert_eq!(observer.transactions[o_tx2].3, 50, "250 - 200 = 50 gold remaining");
    let obs_id_count = observer.item_messages[o_msg2..]
        .iter()
        .filter_map(|f| decode_item_frame(f))
        .filter(|&(op, act, _, code, id, _)| op == 0x9D && act == 0x15 && &code == b"rin " && id)
        .inspect(|&(_, _, guid, _, _, reload)| assert!(reload, "missing reload on Cain update for item {guid}"))
        .count();
    assert_eq!(obs_id_count, 2, "both Observer rings identified");
    part(&mut observer, &mut trader, cain);

    // =========================================================================
    // Phase 5: Remaining NPC sale behaviors at Charsi (0x9A)
    // =========================================================================
    let charsi = find_npc(&mut trader, &mut observer, CHARSI);
    greet(&mut trader, &mut observer, charsi);
    let shop_c = trader.shop.len();
    trader.send(&menu_command(MENU_TRADE, charsi, 0));
    until(&mut trader, &mut observer, "Charsi trade open", |s| s.shop.len() > shop_c);
    settle(&mut trader, &mut observer, 3);

    // 5a. Belt potion sale (mode 2) refused cleanly: no 0x2A, no gold change, still owned.
    let tx_bp = trader.transactions.len();
    let shop_bp = trader.shop.len();
    trader.send(&trade_command(0x33, charsi, belt_potions[0], 2, 0));
    settle(&mut trader, &mut observer, 4);
    assert_eq!(trader.transactions.len(), tx_bp, "belt potion sale (mode 2) must not send 0x2A");
    assert_eq!(trader.shop.len(), shop_bp, "refused belt potion must not leak resale clone");
    assert!(trader.owned.contains_key(&belt_potions[0]), "belt potion still owned");

    // 5b. Selling the equipped belt sends 0x9D action 8 and moves the second-row
    // potion to inventory (0x9C action 4) before the sale reply (0x2A).
    let tx_belt = trader.transactions.len();
    let msg_belt = trader.item_messages.len();
    trader.send(&trade_command(0x33, charsi, belt_guid, 1, 0));
    until(&mut trader, &mut observer, "equipped belt sold", |s| s.transactions.len() > tx_belt);
    settle(&mut trader, &mut observer, 3);
    assert_eq!(trader.transactions[tx_belt].1, 1, "equipped belt sold (result 1)");
    assert!(
        trader.item_messages[msg_belt..]
            .iter()
            .filter_map(|f| decode_item_frame(f))
            .any(|(op, act, g, _, _, _)| op == 0x9D && act == 8 && g == belt_guid),
        "equipped belt sale sends 0x9D action 8 (UNEQUIP)"
    );
    assert!(
        trader.item_messages[msg_belt..]
            .iter()
            .filter_map(|f| decode_item_frame(f))
            .any(|(op, act, _, code, _, _)| op == 0x9C && act == 4 && &code == b"hp1 "),
        "selling equipped belt relocates row-2 belt potion to inventory"
    );

    // 5c. Cursor sale (mode 4): pick buckler to cursor (0x19), sell with mode 4 -> 0x42 + 0x2A.
    trader.send(&pickup_to_cursor_cmd(buckler_guid));
    settle(&mut trader, &mut observer, 3);
    let tx_cur = trader.transactions.len();
    let clr_cur = trader.cursor_clears.len();
    trader.send(&trade_command(0x33, charsi, buckler_guid, 4, 0));
    until(&mut trader, &mut observer, "cursor item sold", |s| s.transactions.len() > tx_cur);
    assert_eq!(trader.transactions[tx_cur].1, 1, "cursor item sold");
    assert!(
        trader.cursor_clears[clr_cur..].iter().any(|&(ut, g)| ut == 0 && g == trader_guid),
        "cursor sale sends 0x42 DESTROYHANDITEM"
    );

    // 5d. Check resale copies, price limits and gold overflow by selling damaged
    // magic Splint Mail (20/30) and an equipped magic short sword near the 120,000 cap.
    let tx_spl = trader.transactions.len();
    let shop_spl = trader.shop.len();
    let gld_before_spl: BTreeSet<u32> = trader.ground.iter().filter(|(_, (c, _))| c == b"gld ").map(|(&g, _)| g).collect();
    trader.send(&trade_command(0x33, charsi, splint_guid, 0, 0));
    until(&mut trader, &mut observer, "splint mail sold", |s| s.transactions.len() > tx_spl);
    settle(&mut trader, &mut observer, 4);
    assert_eq!(trader.transactions[tx_spl].1, 1, "splint mail sold");
    assert_eq!(trader.transactions[tx_spl].3, GOLD_LIMIT, "carried gold capped at level * 10000");
    // Overflow gold pile spawned on ground visible to BOTH Trader and Observer!
    let overflow = trader
        .ground
        .iter()
        .find_map(|(&g, &(code, _))| (&code == b"gld " && !gld_before_spl.contains(&g)).then_some(g))
        .expect("Trader must see ItemGiveGoldOrDrop overflow gold pile");
    until_observer(&mut trader, &mut observer, "Observer sees overflow gold pile", |s| {
        s.ground.iter().any(|(&g, &(code, _))| &code == b"gld " && !gld_before_spl.contains(&g))
    });

    // Sell equipped magic Short Sword (mode 1) and verify an identified resale clone (0x9C 0x0B)
    // is added to Charsi's shop (or from spl/lbl/buc/ssd).
    let tx_ssd = trader.transactions.len();
    trader.send(&trade_command(0x33, charsi, sword_guid, 1, 0));
    until(&mut trader, &mut observer, "equipped magic ssd sold", |s| s.transactions.len() > tx_ssd);
    settle(&mut trader, &mut observer, 4);
    assert_eq!(trader.transactions[tx_ssd].1, 1, "equipped magic ssd sold");
    let resales: Vec<_> = trader.shop[shop_spl..]
        .iter()
        .filter_map(|f| decode_item_frame(f))
        .collect();
    let (original, resale, mode) = resales
        .iter()
        .find_map(|&(op, act, g, code, id, _)| match (op, act, &code, id) {
            (0x9C, 0x0B, b"spl ", true) if g != splint_guid => Some((splint_guid, g, 0)),
            (0x9C, 0x0B, b"ssd ", true) if g != sword_guid => Some((sword_guid, g, 1)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing identified resale copy of spl/ssd in Charsi's shop: {resales:?}"));

    // Only the copy and the overflow pile are still live. Neither belongs to the seller.
    let tx = trader.transactions.len();
    let shop = trader.shop.len();
    trader.send(&trade_command(0x33, charsi, original, mode, 0));
    trader.send(&trade_command(0x33, charsi, resale, 0, 0));
    trader.send(&trade_command(0x33, charsi, overflow, 0, 0));
    // A different result from the last command confirms all earlier requests were processed.
    trader.send(&trade_command(0x33, akara, resale, 0, 0));
    until(&mut trader, &mut observer, "wrong vendor for resale copy", |s| s.transactions[tx..].iter().any(|t| t.1 == 9));
    assert_eq!(
        &trader.transactions[tx..],
        &[(0, 0x0B, u32::MAX, GOLD_LIMIT), (0, 0x0B, u32::MAX, GOLD_LIMIT), (0, 9, u32::MAX, GOLD_LIMIT)]
    );
    assert_eq!(trader.shop.len(), shop, "retries must not create another resale copy");
    part(&mut trader, &mut observer, charsi);

    leave(&mut observer);
    leave(&mut trader);
    stop(server, "npc_respec_cain live world");
}
