//! Store, gambling, repair and hireling transactions with a second player
//! present. Menus 1 and 2 send store or gamble items to the interacting player.
//! After the last player leaves town, an idle vendor refreshes its inventory
//! on the next visit. Menu 3 sends 0x4F followed by one 0x4E per hireling.
//!
//! Compute prices from the installed tables for a level-one character without
//! discounts. Sisters' Burial Grounds is complete, allowing the character to
//! hire a Rogue Scout below level 8. Check the gold balance and item updates
//! for each transaction and verify that the hireling survives a reload.

use d2_items::items::{ItemQuality, decode_item_bits};

use super::*;

const TRADER: CharacterFixture = CharacterFixture {
    name: "NpcTrader",
    ..PRIMARY_CHARACTER
};
const COMPANION: CharacterFixture = CharacterFixture {
    name: "NpcCompanion",
    ..SECONDARY_CHARACTER
};
const GOLD: u32 = 9000;
const TRADER_STATS: &[(u32, u32)] = &[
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
    (14, GOLD),
];
/// MonStats rows: Akara, Charsi, Gheed, Kashya.
const AKARA: u16 = 0x94;
const CHARSI: u16 = 0x9a;
const GHEED: u16 = 0x93;
const KASHYA: u16 = 0x96;
/// Sisters' Burial Grounds and the normal quest block after the signature, version and size.
const QUEST_SISTERS: usize = 2;
const QUEST_RECORD: usize = 345;
const RIGHT_ARM: u8 = 4;
const AXE_DURABILITY: u32 = 12;
const AXE_MAX_DURABILITY: u32 = 24;
const STAT_DURABILITY: u8 = 0x48;
const STEP_BUDGET: u32 = 250;
const MENU_TRADE: u32 = 1;
const MENU_GAMBLE: u32 = 2;
const MENU_HIRE: u32 = 3;

/// A hand axe: page 1 at `(x, y)` or in the right arm, at `durability` of 24.
fn axe(x: u32, y: u32, worn: bool, durability: u32) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: if worn { MODE_EQUIP } else { MODE_STORED },
        ground: None,
        body_loc: if worn { u32::from(RIGHT_ARM) } else { 0 },
        x: if worn { 0 } else { x },
        y: if worn { 0 } else { y },
        page: if worn { 0 } else { 1 },
        ear: None,
        code: *b"hax ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(d2_items::item_codec::Extended {
            n_socketed: 0,
            seed: 0x1357_9bdf ^ x ^ u32::from(worn),
            ilvl: 3,
            quality: d2_items::item_codec::Quality::Normal(d2_items::item_codec::NormalData::default()),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: Some(i64::from(AXE_MAX_DURABILITY)),
            cur_dur: Some(i64::from(durability)),
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

/// The installed tables the expected values come from.
struct Excel {
    weapons: Table,
    armor: Table,
    misc: Table,
    item_types: Table,
    npc: Table,
    monstats: Table,
    hireling: Table,
}

impl Excel {
    fn load(data: &Path) -> Self {
        let mut archives = LegacyArchives::open(data, true).unwrap();
        let mut read = |name: &str| {
            let path = format!(r"data\global\excel\{name}.txt");
            Table::parse(name, &archives.read(&path).unwrap().unwrap_or_else(|| panic!("{path}")).bytes)
        };
        Self {
            weapons: read("weapons"),
            armor: read("armor"),
            misc: read("misc"),
            item_types: read("itemtypes"),
            npc: read("npc"),
            monstats: read("monstats"),
            hireling: read("hireling"),
        }
    }

    /// The items.txt row of `code` (weapons, armor, misc) and its table.
    fn item(&self, code: &[u8; 4]) -> Option<(&Table, &Vec<String>)> {
        let code = String::from_utf8_lossy(code).trim_end().to_string();
        [&self.weapons, &self.armor, &self.misc]
            .into_iter()
            .find_map(|table| table.records().into_iter().find(|row| table.get(row, "code") == code).map(|row| (table, row)))
    }

    fn int(&self, code: &[u8; 4], column: &str) -> i32 {
        let (table, row) = self.item(code).unwrap_or_else(|| panic!("no items.txt row {:?}", String::from_utf8_lossy(code)));
        table.int(row, column) as i32
    }

    fn item_type<'a>(&'a self, code: &[u8; 4]) -> &'a Vec<String> {
        let (table, row) = self.item(code).unwrap();
        let kind = table.get(row, "type");
        self.item_types.records().into_iter().find(|r| self.item_types.get(r, "Code") == kind).expect("itemtypes row")
    }

    /// An item type is class-specific when its class index is below 7.
    fn class_specific(&self, code: &[u8; 4]) -> bool {
        !self.item_types.get(self.item_type(code), "Class").trim().is_empty()
    }

    /// Match the monster class ID to its npc.txt row.
    fn npc_row(&self, class: u16) -> &Vec<String> {
        let id = self
            .monstats
            .records()
            .into_iter()
            .find(|row| self.monstats.int(row, "hcIdx") == i64::from(class))
            .map(|row| self.monstats.get(row, "Id").to_ascii_lowercase())
            .expect("monstats row");
        self.npc.records().into_iter().find(|row| self.npc.get(row, "npc").to_ascii_lowercase() == id).unwrap_or_else(|| {
            panic!("no npc.txt row {id}: {:?}", self.npc.records().iter().map(|r| r[0].clone()).collect::<Vec<_>>())
        })
    }

    fn npc_int(&self, class: u16, column: &str) -> i32 {
        let row = self.npc_row(class);
        assert!(self.npc.col(column).is_some(), "npc.txt has no {column}: {:?}", self.npc.header);
        self.npc.int(row, column) as i32
    }
}

/// Apply `m * v / 1024` through 0xFFFF or with a zero multiplier.
/// For larger values, divide before multiplying.
fn scale(v: i32, m: i32, wide: bool) -> i32 {
    if !wide || m == 0 { m.wrapping_mul(v) / 1024 } else { v / 1024 * m }
}

/// The quest multipliers (`questflag` A-C) of `class` for kind `prefix` ("questsellmult",
/// "questbuymult", "questrepmult"): the fixture completed Sisters' Burial Grounds only.
fn quest_scale(x: &Excel, class: u16, prefix: &str, mut v: i32) -> i32 {
    for k in ["A", "B", "C"] {
        let quest = x.npc_int(class, &format!("questflag {k}"));
        if quest != 0 && quest as usize == QUEST_SISTERS {
            let m = x.npc_int(class, &format!("{prefix} {k}"));
            v = scale(v, m, v > 0xFFFF);
        }
    }
    v
}

/// Purchase price of a normal identified weapon without modifiers or a stack.
/// Apply the vendor's sell multiplier, then quest multipliers.
fn store_price(x: &Excel, npc: u16, code: &[u8; 4]) -> i32 {
    let cost = x.int(code, "cost");
    let sell = scale(cost, x.npc_int(npc, "sell mult"), cost > 0xFFFF);
    quest_scale(x, npc, "questsellmult", sell).max(1)
}

/// Sale price of the identified hand axe. Quarter the cost for class items,
/// apply the buy and quest multipliers, then cap at `max buy`. The sell
/// multiplier selects the wide calculation.
fn sale_price(x: &Excel, npc: u16, code: &[u8; 4]) -> i32 {
    let mut v3 = x.int(code, "cost");
    if x.class_specific(code) {
        v3 /= 4;
    }
    let sell_mult = x.npc_int(npc, "sell mult");
    let buy = if v3 <= 0xFFFF || sell_mult == 0 {
        x.npc_int(npc, "buy mult").wrapping_mul(v3) / 1024
    } else {
        v3 / 1024 * x.npc_int(npc, "buy mult")
    };
    let buy = quest_scale(x, npc, "questbuymult", buy);
    buy.min(x.npc_int(npc, "max buy")).max(1)
}

/// Price the missing fraction of hand axe durability with repair and quest multipliers.
fn repair_price(x: &Excel, npc: u16, code: &[u8; 4], durability: i32, max: i32) -> i32 {
    let repair = (max - durability).wrapping_mul(x.int(code, "cost")) / max;
    let rep = scale(repair, x.npc_int(npc, "rep mult"), repair > 0xFFFF);
    quest_scale(x, npc, "questrepmult", rep).max(1)
}

/// Gamble price with separate signed and unsigned arithmetic steps.
fn gamble_price(x: &Excel, level: i32, code: &[u8; 4]) -> i32 {
    let norm = {
        let (table, row) = x.item(code).unwrap_or_else(|| panic!("no items.txt row {:?}", String::from_utf8_lossy(code)));
        // Fall back to the item code when normcode is empty.
        let norm = match table.get(row, "normcode").trim() {
            "" => table.get(row, "code"),
            norm => norm,
        };
        let mut c = [b' '; 4];
        c[..norm.len()].copy_from_slice(norm.as_bytes());
        c
    };
    let (table, row) = x.item(&norm).unwrap_or_else(|| panic!("no normcode row {:?}", String::from_utf8_lossy(&norm)));
    if &norm == b"rin " || &norm == b"amu " {
        return table.int(row, "gamble cost") as i32;
    }
    let avg = ((table.int(row, "maxstack") + table.int(row, "minstack")) / 2).max(1) as i32;
    let base_cost = table.int(row, "cost") as i32;
    let base_level = table.int(row, "level") as i32;
    let tier = |column: &str, div: i32| -> (i32, i32) {
        let code = table.get(row, column);
        if code.is_empty() || code == "0" {
            return (0, 0);
        }
        let mut c = [b' '; 4];
        c[..code.len()].copy_from_slice(code.as_bytes());
        let Some((t, r)) = x.item(&c) else { return (0, 0) };
        let weight = (((level as u32).wrapping_sub(t.int(r, "level") as u32).wrapping_mul(100)) as i32 / div + 1).max(0);
        (weight, t.int(r, "cost") as i32)
    };
    let (uber_weight, uber_cost) = tier("ubercode", 2);
    let (ultra_weight, ultra_cost) = tier("ultracode", 4);
    let level = level.max(5);
    let weighted = (base_level as u32).wrapping_sub(0x2d);
    let weighted = if (weighted as i32) < 0 { 0 } else { weighted };
    let left = (weighted.wrapping_sub((base_level / 2) as u32).wrapping_add(level as u32).wrapping_mul(0xfa) as i32) / 3;
    let right = ((10000 - ultra_weight - uber_weight) * base_cost * avg + ultra_cost * ultra_weight + uber_cost * uber_weight) / 10000;
    (left + right) * ((level * 2 + 1) / 3 + 0x14) / 0xf
}

/// Cost and level of a hireling offered to a level-one buyer. One seeded
/// draw selects among version 100, act 1, difficulty 1 rows matching the
/// first row's level.
fn merc_roll(x: &Excel, seed: u32) -> (i32, i32) {
    let t = &x.hireling;
    let rows: Vec<&Vec<String>> = t.records().into_iter().filter(|r| t.int(r, "Version") == 100 && t.int(r, "Act") == 1 && t.int(r, "Difficulty") == 1).collect();
    let first_level = t.int(rows[0], "Level");
    let list: Vec<&Vec<String>> = rows.into_iter().filter(|r| t.int(r, "Level") == first_level).collect();
    let (mut low, mut high) = (seed, 666_u32);
    let roll = u64::from(low) * 0x6ac6_90c5 + u64::from(high);
    (low, high) = (roll as u32, (roll >> 32) as u32);
    let n = list.len() as u32;
    let pick = if n & (n - 1) != 0 { low % n } else { low & (n - 1) };
    let row = list[pick as usize];
    let spread = low.wrapping_mul(0x6ac6_90c5).wrapping_add(high) % 5;
    let level = ((spread as i32) + (1 - 5)).max(2);
    let diff = level - t.int(row, "Level") as i32;
    let gold = t.int(row, "Gold") as i32;
    let cost = ((diff * 15 + 100) * gold / 100).max(gold);
    (cost, t.int(row, "Level") as i32 + diff)
}

/// Revival costs `level * level / 2 * 15`, capped at 50,000.
fn revive_cost(level: i32) -> u32 {
    ((level * level / 2 * 15) as u32).min(50000)
}

fn unit_command(opcode: u8, unit_type: u32, guid: u32) -> Vec<u8> {
    let mut packet = vec![opcode];
    packet.extend_from_slice(&unit_type.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

/// 0x32, 0x33, 0x35: `[npc][item][dword][dword]`.
fn trade_command(opcode: u8, npc: u32, item: u32, a: u32, b: u32) -> Vec<u8> {
    let mut packet = vec![opcode];
    for word in [npc, item, a, b] {
        packet.extend_from_slice(&word.to_le_bytes());
    }
    packet
}

/// 0x38 `[menu][npc][params]`.
fn menu(menu: u32, npc: u32) -> Vec<u8> {
    let mut packet = vec![0x38];
    for word in [menu, npc, 0] {
        packet.extend_from_slice(&word.to_le_bytes());
    }
    packet
}

/// Decode a 0x3E body least significant bit first. The size includes the two
/// header bytes. Prefix bits select 8, 16 or 32 bits for the GUID and value.
/// The equipped flag takes one bit and the stat ID takes nine.
fn item_stat_update(frame: &[u8]) -> Option<(u32, bool, u32, u32)> {
    if frame.first() != Some(&0x3E) || frame.len() < 3 {
        return None;
    }
    let body = &frame[2..];
    let mut at = 0usize;
    let mut bits = |n: usize| -> Option<u32> {
        let mut value = 0u32;
        for i in 0..n {
            let bit = (body.get((at + i) / 8)? >> ((at + i) % 8)) & 1;
            value |= u32::from(bit) << i;
        }
        at += n;
        Some(value)
    };
    let by_size = |bits: &mut dyn FnMut(usize) -> Option<u32>| -> Option<u32> {
        if bits(1)? == 0 {
            bits(8)
        } else if bits(1)? == 0 {
            bits(16)
        } else {
            bits(32)
        }
    };
    let guid = by_size(&mut bits)?;
    let equipped = bits(1)? != 0;
    let stat = bits(9)?;
    let value = by_size(&mut bits)?;
    Some((guid, equipped, stat, value))
}

/// One shop row of a 0x9C action 0x0B: GUID, code, quality, identified, crude, auto affix.
struct ShopItem {
    guid: u32,
    code: [u8; 4],
    quality: Option<ItemQuality>,
    identified: bool,
    auto_affix: bool,
}

fn shop_item(frame: &[u8]) -> ShopItem {
    let Ok(ServerMessage::ItemWorld(item)) = ServerMessage::decode(frame) else { panic!("0x9C {frame:02x?}") };
    let bits = decode_item_bits(&item.bits);
    let Some(ItemBase::Code(code)) = bits.base else { panic!("shop base {frame:02x?}") };
    let flags = bits.flags.expect("flags");
    ShopItem {
        guid: item.item_id,
        code: code.0,
        quality: bits.complete.as_ref().map(|c| c.quality),
        identified: flags.identified(),
        auto_affix: bits.complete.as_ref().is_some_and(|c| c.auto_affix.is_some()),
    }
}

/// Exchanges until `done`, the companion keeping within `follow` of the trader.
fn until(trader: &mut Seat, companion: &mut Seat, what: &str, mut done: impl FnMut(&Seat) -> bool) {
    for _ in 0..STEP_BUDGET {
        if done(trader) {
            return;
        }
        if let Some(at) = trader.position() {
            companion.approach(at, 4);
        }
        exchange(&mut [&mut *trader, &mut *companion]);
    }
    panic!("{what}: transactions {:?}, hire rows {:?}, shop {}, npc infos {:?}: {}", trader.transactions, trader.hire_rows, trader.shop.len(), trader.npc_infos, trader.summary());
}

fn settle(trader: &mut Seat, companion: &mut Seat, exchanges: u32) {
    for _ in 0..exchanges {
        if let Some(at) = trader.position() {
            companion.approach(at, 4);
        }
        exchange(&mut [&mut *trader, &mut *companion]);
    }
}

/// Walks `trader` toward `to` (with `companion` following). In town life, mana and stamina are
/// constant, so the owner receives 0x96 position reports every 40..80 frames
/// (`skip_tick > 3` at 10 or 20 room ticks); callers pass a budget of at least 90 so an open step
/// always sees its `0x96`.
fn walk_step(trader: &mut Seat, companion: &mut Seat, to: [i32; 2], budget: u32, mut stop_when: impl FnMut(&Seat) -> bool) -> bool {
    for _ in 0..budget {
        if trader.approach(to, 2) {
            return true;
        }
        if stop_when(trader) {
            return false;
        }
        if let Some(at) = trader.position() {
            companion.approach(at, 4);
        }
        exchange(&mut [&mut *trader, &mut *companion]);
    }
    false
}

/// Walks `trader` back along coarse waypoints of `trader.trail[from..]` to `goal` and truncates
/// the trail to `from`.
fn retrace_trail(trader: &mut Seat, companion: &mut Seat, from: usize, goal: [i32; 2]) {
    if trader.position().is_some_and(|here| distance(here, goal) <= 3) {
        trader.trail.truncate(from);
        return;
    }
    let mut coarse: Vec<[i32; 2]> = Vec::new();
    for &point in trader.trail[from..].iter().rev() {
        if distance(point, goal) <= 6 {
            break;
        }
        if coarse.last().is_none_or(|&prev| distance(prev, point) >= 14) {
            coarse.push(point);
        }
    }
    for point in coarse {
        if trader.position().is_some_and(|here| distance(here, goal) <= 3) {
            break;
        }
        walk_step(trader, companion, point, 120, |_| false);
    }
    if trader.position().is_some_and(|here| distance(here, goal) > 3) {
        walk_step(trader, companion, goal, 120, |_| false);
    }
    trader.trail.truncate(from);
}

/// The trader searches the encampment for the NPC of `class` and stands within five subtiles (the 0x13 interaction starts within six)
/// of it, the companion following: the route east first (the rooms of the camp's far NPCs are
/// created near them), then a depth-first walk over cells 8 subtiles apart. Once the NPC is in
/// view the walk takes the cells nearest to it first and tries a direct run from each new cell
/// (a tent or a wall can block the straight line).
fn find_npc(trader: &mut Seat, companion: &mut Seat, class: u16, known: &mut BTreeMap<u16, [i32; 2]>) -> u32 {
    const STEP: i32 = 8;
    const DIRECTIONS: [[i32; 2]; 8] = [[-1, 0], [0, -1], [1, 0], [0, 1], [-1, -1], [1, -1], [1, 1], [-1, 1]];
    let record_known = |seat: &Seat, known: &mut BTreeMap<u16, [i32; 2]>| {
        for m in seat.monsters.values() {
            if m.alive {
                known.insert(m.class, m.at);
            }
        }
    };
    record_known(trader, known);
    let found = |seat: &Seat| seat.monsters.iter().find(|(_, m)| m.class == class && m.alive).map(|(&guid, m)| (guid, m.at));
    // A direct run to the NPC: true within five subtiles, false when it stalls.
    let reach = |trader: &mut Seat, companion: &mut Seat, guid: u32, budget: u32| {
        let mut best = i32::MAX;
        let mut stalled = 0;
        for _ in 0..budget {
            let Some(npc) = trader.monsters.get(&guid) else { return false };
            let at = npc.at;
            if trader.approach(at, 5) {
                return true;
            }
            if let Some(here) = trader.position() {
                let d = distance(here, at);
                if d < best {
                    (best, stalled) = (d, 0);
                } else {
                    stalled += 1;
                    if stalled > 120 {
                        return false;
                    }
                }
                companion.approach(here, 4);
            }
            exchange(&mut [&mut *trader, &mut *companion]);
        }
        false
    };
    // Deterministic open Rogue Encampment waypoints for Charsi so we never rely on blind DFS
    // across camp tents/fences under heavy host load.
    if class == CHARSI {
        if trader.position().is_some_and(|p| p[0] > 4500) {
            walk_step(trader, companion, [4528, 4627], 120, |_| false);
            for &point in LIVE_ROUTE[..7].iter().rev() {
                walk_step(trader, companion, cell(point), 120, |_| false);
            }
        }
        for &waypoint in &[[4488, 4627], [4473, 4628], [4456, 4628], [4446, 4634], [4440, 4624]] {
            walk_step(trader, companion, waypoint, 120, |_| false);
            record_known(trader, known);
        }
        if let Some((guid, _)) = found(trader)
            && reach(trader, companion, guid, STEP_BUDGET)
        {
            record_known(trader, known);
            return guid;
        }
    } else if let Some((guid, _)) = found(trader) {
        let mark = trader.trail.len();
        let before = trader.position().expect("placed");
        if reach(trader, companion, guid, STEP_BUDGET) {
            record_known(trader, known);
            return guid;
        }
        retrace_trail(trader, companion, mark, before);
    }
    if found(trader).is_none() && !known.contains_key(&class) {
        for &point in &LIVE_ROUTE[..8] {
            if found(trader).is_some() {
                break;
            }
            walk_step(trader, companion, cell(point), 120, |seat| found(seat).is_some());
            record_known(trader, known);
        }
    }
    let start = trader.position().expect("placed");
    let grid = |[i, j]: [i32; 2]| [start[0] + i * STEP, start[1] + j * STEP];
    let mut stack = vec![[0, 0]];
    let mut marks = vec![trader.trail.len()];
    let mut seen = BTreeSet::from([[0, 0]]);
    // Blocked steps: a cell stays open from its other neighbours.
    let mut failed = BTreeSet::new();
    let mut tried = BTreeSet::new();
    for _ in 0..6000 {
        let Some(&top) = stack.last() else { break };
        record_known(trader, known);
        let target = found(trader);
        if let Some((guid, at)) = target
            && distance(grid(top), at) <= 24
            && tried.insert(top)
        {
            let mark = trader.trail.len();
            if reach(trader, companion, guid, STEP_BUDGET) {
                record_known(trader, known);
                return guid;
            }
            retrace_trail(trader, companion, mark, grid(top));
        }
        let mut next: Vec<[i32; 2]> = DIRECTIONS
            .iter()
            .map(|[di, dj]| [top[0] + di, top[1] + dj])
            .filter(|c| !seen.contains(c) && !failed.contains(&(top, *c)) && in_town(grid(*c)))
            .collect();
        if let Some(guide) = target.map(|(_, at)| at).or_else(|| known.get(&class).copied()) {
            next.sort_by_key(|c| distance(grid(*c), guide));
        }
        match next.first() {
            Some(&c) => {
                let mark = trader.trail.len();
                if walk_step(trader, companion, grid(c), 120, |_| false) {
                    seen.insert(c);
                    stack.push(c);
                    marks.push(mark);
                } else {
                    failed.insert((top, c));
                    retrace_trail(trader, companion, mark, grid(top));
                }
            }
            None => {
                stack.pop();
                let mark = marks.pop().unwrap_or(0);
                if let Some(&back) = stack.last() {
                    retrace_trail(trader, companion, mark, grid(back));
                }
            }
        }
    }
    panic!(
        "NPC {class:#x} not reached (in view at {:?}): {:?}: {}",
        found(trader),
        trader.monsters.values().map(|m| (m.class, m.at)).collect::<Vec<_>>(),
        trader.summary()
    );
}

/// 0x13 until the NPC's 0x27 (the NPC may walk off between the search and the click), then
/// 0x2F to advance the dialogue.
fn talk(trader: &mut Seat, companion: &mut Seat, npc: u32) {
    let infos = trader.npc_infos.len();
    for attempt in 0..STEP_BUDGET {
        if trader.npc_infos[infos..].iter().any(|&(_, guid, _)| guid == npc) {
            break;
        }
        assert!(attempt + 1 < STEP_BUDGET, "no 0x27 from {npc}: {}", trader.summary());
        if attempt % 12 == 0 {
            if let Some(at) = trader.monsters.get(&npc).map(|m| m.at) {
                trader.approach(at, 5);
            }
            trader.send(&unit_command(0x13, UNIT_MONSTER, npc));
        }
        settle(trader, companion, 1);
    }
    trader.send(&unit_command(0x2F, UNIT_MONSTER, npc));
    settle(trader, companion, 2);
}

/// Close the NPC dialogue (0x30).
fn part(trader: &mut Seat, companion: &mut Seat, npc: u32) {
    trader.send(&unit_command(0x30, UNIT_MONSTER, npc));
    settle(trader, companion, 3);
}

/// A trade or gamble menu: the 0x9C rows of the frame's update pass.
fn open_shop(trader: &mut Seat, companion: &mut Seat, npc: u32, which: u32) -> Vec<ShopItem> {
    let shop = trader.shop.len();
    trader.send(&menu(which, npc));
    until(trader, companion, "the shop rows", |seat| seat.shop.len() > shop);
    settle(trader, companion, 3);
    trader.shop[shop..].iter().map(|frame| shop_item(frame)).collect()
}

/// The next 0x2A after `from`.
fn transaction(trader: &mut Seat, companion: &mut Seat, what: &str, from: usize) -> (u8, u8, u32, u32) {
    until(trader, companion, what, |seat| seat.transactions.len() > from);
    trader.transactions[from]
}

/// The trader runs the route into the Blood Moor and back, the companion following: the last
/// player out of the encampment resets its stores.
fn leave_town_and_return(trader: &mut Seat, companion: &mut Seat) {
    let here = trader.position().expect("placed");
    let from = (0..LIVE_ROUTE.len()).min_by_key(|&i| distance(cell(LIVE_ROUTE[i]), here)).unwrap();
    let out: Vec<[u16; 2]> = LIVE_ROUTE[from.min(LIVE_ROUTE_MOOR_FROM)..=LIVE_ROUTE_MOOR_FROM + 3].to_vec();
    let back: Vec<[u16; 2]> = LIVE_ROUTE[..=LIVE_ROUTE_MOOR_FROM + 3].iter().rev().copied().collect();
    for (leg, points) in [("out", out), ("back", back)] {
        for point in points {
            let mut spent = 0;
            while !trader.approach(cell(point), 2) {
                if let Some(at) = trader.position() {
                    companion.approach(at, 3);
                }
                spent += 1;
                assert!(spent < WAYPOINT_BUDGET, "route {leg} to {point:?}: {}", trader.summary());
                exchange(&mut [&mut *trader, &mut *companion]);
            }
        }
        if leg == "out" {
            // Both players stand in the Blood Moor for a few frames.
            for _ in 0..WAYPOINT_BUDGET {
                let companion_out = companion.position().is_some_and(|at| !in_town(at));
                if companion_out {
                    break;
                }
                if let Some(at) = trader.position() {
                    companion.approach(at, 1);
                }
                exchange(&mut [&mut *trader, &mut *companion]);
            }
            settle(trader, companion, 4);
        }
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_trades_repairs_gambles_and_hires_at_town_npcs() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let x = Excel::load(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let trader_path = dir.path().join("NpcTrader.d2s");
    let companion_path = dir.path().join("NpcCompanion.d2s");
    // Arm items follow other items in the save.
    let items = [axe(0, 0, false, AXE_MAX_DURABILITY), axe(0, 0, true, AXE_DURABILITY)];
    let mut save = live_save(TRADER, TRADER_STATS, &items, &tables);
    save[QUEST_RECORD + 2 * QUEST_SISTERS] |= 1;
    finalize_character_save(&mut save);
    fs::write(&trader_path, save).unwrap();
    fs::write(&companion_path, live_save(COMPANION, ALPHA_STATS, &[], &tables)).unwrap();

    let (server, address) = Host::spawn(npc_command(&data, &trader_path, &companion_path));
    let mut trader = Seat::new(TRADER.name, ready_saved_character(address, false, false, TRADER));
    send_join_act(&mut trader.wire);
    until_ready(&mut [&mut trader]);
    let mut companion = Seat::new(COMPANION.name, ready_saved_character(address, false, false, COMPANION));
    send_join_act(&mut companion.wire);
    until_ready(&mut [&mut trader, &mut companion]);
    let carried: Vec<u32> = trader.owned.iter().filter(|(_, (code, _))| code == b"hax ").map(|(&guid, _)| guid).collect();
    assert_eq!(carried.len(), 2, "the saved axes: {:?}", trader.owned);
    let worn = *carried.iter().find(|guid| trader.owned[guid].1 == ItemMode::Equip).expect("the worn axe");
    let stored = *carried.iter().find(|&&guid| guid != worn).unwrap();
    let mut gold = GOLD;
    let mut fails = Vec::new();
    let mut known = BTreeMap::new();
    let hub = trader.position().expect("placed");
    trader.trail.clear();

    // 1. Akara's store, twice without leaving: the same rows.
    let akara = find_npc(&mut trader, &mut companion, AKARA, &mut known);
    talk(&mut trader, &mut companion, akara);
    let first: BTreeSet<u32> = open_shop(&mut trader, &mut companion, akara, MENU_TRADE).iter().map(|i| i.guid).collect();
    part(&mut trader, &mut companion, akara);
    talk(&mut trader, &mut companion, akara);
    let again: BTreeSet<u32> = open_shop(&mut trader, &mut companion, akara, MENU_TRADE).iter().map(|i| i.guid).collect();
    part(&mut trader, &mut companion, akara);
    if first != again {
        fails.push(format!("Akara's store changed without a refresh: {first:?} then {again:?}"));
    }
    eprintln!("npc: Akara {} rows after {} exchanges", first.len(), trader.exchanges);
    retrace_trail(&mut trader, &mut companion, 0, hub);

    // 2. Charsi: buy a normal weapon, sell the stored axe, repair the worn one.
    let charsi = find_npc(&mut trader, &mut companion, CHARSI, &mut known);
    talk(&mut trader, &mut companion, charsi);
    let store = open_shop(&mut trader, &mut companion, charsi, MENU_TRADE);
    if store.iter().any(|i| !i.identified) {
        fails.push("Charsi's store sent an unidentified row".into());
    }
    let pick = store
        .iter()
        .filter(|i| {
            i.quality == Some(ItemQuality::Normal)
                && !i.auto_affix
                && x.weapons.records().iter().any(|r| x.weapons.get(r, "code") == String::from_utf8_lossy(&i.code).trim_end())
                && x.int(&i.code, "stackable") == 0
                && x.item_types.get(x.item_type(&i.code), "StaffMods").trim().is_empty()
        })
        .min_by_key(|i| x.int(&i.code, "cost"))
        .unwrap_or_else(|| panic!("no plain weapon in Charsi's store: {:?}", store.iter().map(|i| (String::from_utf8_lossy(&i.code).into_owned(), i.quality)).collect::<Vec<_>>()));
    let price = store_price(&x, CHARSI, &pick.code) as u32;
    let at = trader.transactions.len();
    trader.send(&trade_command(0x32, charsi, pick.guid, 0, price));
    let (kind, result, unit, after) = transaction(&mut trader, &mut companion, "the buy", at);
    if (kind, result, after) != (4, 0, gold - price) || unit == pick.guid {
        fails.push(format!("0x32 {}: 0x2A {:?}, expected type 4, result 0, gold {} (price {price}) and a new GUID", String::from_utf8_lossy(&pick.code), (kind, result, unit, after), gold - price));
    }
    gold = after;
    until(&mut trader, &mut companion, "the bought item", |seat| seat.owned.contains_key(&unit));
    let sale = sale_price(&x, CHARSI, b"hax ") as u32;
    let at = trader.transactions.len();
    let events = trader.item_events.len();
    trader.send(&trade_command(0x33, charsi, stored, 0, sale));
    let (kind, result, unit, after) = transaction(&mut trader, &mut companion, "the sale", at);
    if (kind, result, unit, after) != (3, 1, stored, gold + sale) {
        fails.push(format!("0x33: 0x2A {:?}, expected (3, 1, {stored}, {})", (kind, result, unit, after), gold + sale));
    }
    if !trader.item_events[events..].contains(&(0x9D, stored)) {
        fails.push(format!("0x33: no 0x9D for the sold axe: {:?}", &trader.item_events[events..]));
    }
    gold = after;
    let repair = repair_price(&x, CHARSI, b"hax ", AXE_DURABILITY as i32, AXE_MAX_DURABILITY as i32) as u32;
    let at = trader.transactions.len();
    let frames = trader.item_frames.len();
    trader.send(&trade_command(0x35, charsi, worn, 0, 0));
    let (kind, result, unit, after) = transaction(&mut trader, &mut companion, "the repair", at);
    if (kind, result, unit, after) != (1, 2, u32::MAX, gold - repair) {
        fails.push(format!("0x35: 0x2A {:?}, expected (1, 2, -1, {}) (price {repair})", (kind, result, unit, after), gold - repair));
    }
    let restored = trader.item_frames[frames..].iter().filter_map(|f| item_stat_update(f)).any(|u| u == (worn, true, STAT_DURABILITY.into(), AXE_MAX_DURABILITY));
    if !restored {
        fails.push(format!("0x35: no 0x3E (stat {STAT_DURABILITY:#x}) for the worn axe: {:02x?}", &trader.item_frames[frames..]));
    }
    gold = after;
    part(&mut trader, &mut companion, charsi);
    eprintln!("npc: Charsi done after {} exchanges", trader.exchanges);
    retrace_trail(&mut trader, &mut companion, 0, hub);

    // 3. Gheed: the gamble screen (unidentified rows) and the cheapest roll.
    let gheed = find_npc(&mut trader, &mut companion, GHEED, &mut known);
    talk(&mut trader, &mut companion, gheed);
    let rolls = open_shop(&mut trader, &mut companion, gheed, MENU_GAMBLE);
    if rolls.iter().any(|i| i.identified) {
        fails.push("Gheed's gamble screen sent an identified row".into());
    }
    let pick = rolls.iter().min_by_key(|i| gamble_price(&x, 1, &i.code)).expect("gamble rows");
    let price = gamble_price(&x, 1, &pick.code) as u32;
    let at = trader.transactions.len();
    trader.send(&trade_command(0x32, gheed, pick.guid, 2, price));
    let (kind, result, unit, after) = transaction(&mut trader, &mut companion, "the gamble", at);
    if (kind, result, after) != (4, 0, gold - price) || unit == pick.guid {
        fails.push(format!("0x32 gamble {}: 0x2A {:?}, expected (4, 0, new, {}) (price {price})", String::from_utf8_lossy(&pick.code), (kind, result, unit, after), gold - price));
    }
    gold = after;
    until(&mut trader, &mut companion, "the gambled item", |seat| seat.owned.contains_key(&unit));
    part(&mut trader, &mut companion, gheed);
    eprintln!("npc: Gheed {} rows, {} bought for {price}", rolls.len(), String::from_utf8_lossy(&pick.code));
    retrace_trail(&mut trader, &mut companion, 0, hub);

    // 4. Kashya: missing hireling, first hire, paid dismissal and a new hire for the save.
    let kashya = find_npc(&mut trader, &mut companion, KASHYA, &mut known);
    talk(&mut trader, &mut companion, kashya);
    let at = trader.transactions.len();
    trader.send(&unit_command(0x62, kashya, 0)[..5]);
    let (kind, result, unit, after) = transaction(&mut trader, &mut companion, "the resurrect without a hireling", at);
    if (kind, result, unit, after) != (0, 9, u32::MAX, gold) {
        fails.push(format!("0x62 without a hireling: 0x2A {:?}", (kind, result, unit, after)));
    }
    let rows = trader.hire_rows.len();
    trader.send(&menu(MENU_HIRE, kashya));
    until(&mut trader, &mut companion, "the hire list", |seat| seat.hire_rows.len() > rows + 1);
    settle(&mut trader, &mut companion, 2);
    let list = trader.hire_rows[rows..].to_vec();
    if list.first() != Some(&None) {
        fails.push(format!("the hire list does not start with 0x4F: {list:?}"));
    }
    let (name, seed) = list.iter().flatten().next().copied().expect("a hire row");
    let (cost, merc_level) = merc_roll(&x, seed);
    let at = trader.transactions.len();
    let (pets, rows) = (trader.pet_params.len(), trader.hire_rows.len());
    let mut hire = vec![0x36];
    hire.extend_from_slice(&kashya.to_le_bytes());
    hire.extend_from_slice(&u32::from(name).to_le_bytes());
    trader.send(&hire);
    let (kind, result, merc, after) = transaction(&mut trader, &mut companion, "the hire", at);
    if (kind, result, after) != (0, 5, gold - cost as u32) {
        fails.push(format!("0x36 {name}: 0x2A {:?}, expected (0, 5, hireling, {}) (cost {cost})", (kind, result, merc, after), gold - cost as u32));
    }
    gold = after;
    settle(&mut trader, &mut companion, 2);
    let hired: Vec<u32> = trader.pet_params[pets..].iter().map(|p| u32::from_le_bytes(p[8..12].try_into().unwrap())).collect();
    if !hired.contains(&merc) {
        fails.push(format!("0x36: the 0x2A hireling {merc} is not the 0x81 one {hired:?}"));
    }
    let relist = trader.hire_rows[rows..].to_vec();
    if relist.first() != Some(&None) || relist.iter().flatten().any(|&(n, _)| n == name) {
        fails.push(format!("0x36: the list after the hire {relist:?} (hired {name})"));
    }
    let at = trader.transactions.len();
    let costs = trader.revive_costs.len();
    trader.send(&unit_command(0x62, kashya, 0)[..5]);
    let (kind, result, unit, after) = transaction(&mut trader, &mut companion, "the resurrect", at);
    let revive = revive_cost(merc_level);
    if (kind, result, unit, after) != (0, 5, u32::MAX, gold - revive) || trader.revive_costs[costs..] != [(0xFFFF, 0)] {
        fails.push(format!("0x62: 0x2A {:?}, 0x9B {:?}, expected (0, 5, -1, {}) and (0xFFFF, 0)", (kind, result, unit, after), &trader.revive_costs[costs..], gold - revive));
    }
    gold = after;
    let (name, seed) = relist.iter().flatten().next().copied().expect("another hire row");
    let (cost, merc_level) = merc_roll(&x, seed);
    let (at, pets) = (trader.transactions.len(), trader.pet_params.len());
    trader.send(&ClientMessage::Hire(c2s::Hire { npc_id: kashya, hireling_id: u32::from(name) }).encode());
    let (kind, result, new_merc, after) = transaction(&mut trader, &mut companion, "the second hire", at);
    if (kind, result, after) != (0, 5, gold - cost as u32) || new_merc == merc {
        fails.push(format!("0x36 {name}: expected a new hireling after dismissal, got {:?}", (kind, result, new_merc, after)));
    }
    let hired_params = trader.pet_params[pets..].iter().find(|p| p[8..12] == new_merc.to_le_bytes()).cloned();
    part(&mut trader, &mut companion, kashya);
    eprintln!("npc: Kashya hired {name} (level {merc_level}) for {cost} after {} exchanges", trader.exchanges);
    retrace_trail(&mut trader, &mut companion, 0, hub);

    // 5. Both players leave the encampment: Akara's next store is a new fill.
    leave_town_and_return(&mut trader, &mut companion);
    let akara = find_npc(&mut trader, &mut companion, AKARA, &mut known);
    talk(&mut trader, &mut companion, akara);
    let refreshed: BTreeSet<u32> = open_shop(&mut trader, &mut companion, akara, MENU_TRADE).iter().map(|i| i.guid).collect();
    if !refreshed.is_disjoint(&first) || refreshed.is_empty() {
        fails.push(format!("Akara's store after the town emptied: {refreshed:?} (first {first:?})"));
    }
    eprintln!("npc: refreshed after {} exchanges", trader.exchanges);

    leave(&mut companion);
    leave(&mut trader);
    stop(server, "npc live world");

    // 6. The next join's 0x81 must repeat the saved hireling class, seed and name ID.
    let Some(params) = hired_params else {
        fails.push("0x36: no 0x81 for the hired unit".into());
        panic!("{fails:#?}");
    };
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let (class, seed, name_id) = (u16::from_le_bytes([params[2], params[3]]), u32_at(&params, 12), u32_at(&params, 16));
    let written = fs::read(&trader_path).unwrap();
    let hireling_id = i64::from(u16::from_le_bytes([written[0xb9], written[0xba]]));
    let act1_row = x
        .hireling
        .records()
        .into_iter()
        .any(|r| x.hireling.int(r, "Version") == 100 && x.hireling.int(r, "Act") == 1 && x.hireling.int(r, "Difficulty") == 1 && x.hireling.int(r, "Id") == hireling_id);
    let record = (u32_at(&written, 0xaf), u32_at(&written, 0xb3), u16::from_le_bytes([written[0xb7], written[0xb8]]));
    if record.0 != 0 || record.1 != seed || !act1_row {
        fails.push(format!("the saved hireling record (flags, seed, name index) {record:?}, id {hireling_id} (act1 row {act1_row}): expected (0, {seed}, _) with an Act I row"));
    }
    if !written.windows(6).any(|w| w == b"jfJM\0\0") {
        fails.push("the save has no empty hireling list after 'jf'".into());
    }
    let (server, address) = Host::spawn(npc_command(&data, &trader_path, &companion_path));
    let mut trader = Seat::new(TRADER.name, ready_saved_character(address, false, false, TRADER));
    send_join_act(&mut trader.wire);
    until_ready(&mut [&mut trader]);
    let reloaded: Vec<(u16, u32, u32)> = trader.pet_params.iter().map(|p| (u16::from_le_bytes([p[2], p[3]]), u32_at(p, 12), u32_at(p, 16))).collect();
    if !reloaded.contains(&(class, seed, name_id)) {
        fails.push(format!("the rejoin's 0x81 {reloaded:?}, expected the hired {:?}", (class, seed, name_id)));
    }
    eprintln!("npc: the hireling (class {class}, seed {seed:#x}, name {name_id}) reloads after the save");
    leave(&mut trader);
    stop(server, "npc live world rejoin");
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_gamble_removes_stock_before_stash_and_carried_gold() {
    const STASH: u32 = 200_000;
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let x = Excel::load(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let trader_path = dir.path().join("NpcTrader.d2s");
    let companion_path = dir.path().join("NpcCompanion.d2s");
    let mut stats = TRADER_STATS.to_vec();
    stats.push((15, STASH));
    fs::write(&trader_path, live_save(TRADER, &stats, &[], &tables)).unwrap();
    fs::write(&companion_path, live_save(COMPANION, ALPHA_STATS, &[], &tables)).unwrap();
    let (server, address) = Host::spawn(npc_command(&data, &trader_path, &companion_path));
    let mut trader = Seat::new(TRADER.name, ready_saved_character(address, false, false, TRADER));
    send_join_act(&mut trader.wire);
    until_ready(&mut [&mut trader]);
    let mut companion = Seat::new(COMPANION.name, ready_saved_character(address, false, false, COMPANION));
    send_join_act(&mut companion.wire);
    until_ready(&mut [&mut trader, &mut companion]);

    let gheed = find_npc(&mut trader, &mut companion, GHEED, &mut BTreeMap::new());
    talk(&mut trader, &mut companion, gheed);
    let rows = open_shop(&mut trader, &mut companion, gheed, MENU_GAMBLE);
    let ring = rows.iter().find(|row| &row.code == b"rin ").expect("gamble ring");
    let cost = gamble_price(&x, 1, &ring.code) as u32;
    assert!(cost > GOLD && cost < STASH + GOLD - u32::from(u16::MAX));
    let balance = STASH + GOLD - cost;
    let start = trader.attributes.len();
    trader.log = Some(Vec::new());
    let buy = ClientMessage::NpcBuy(c2s::NpcBuy {
        npc_id: gheed,
        item_id: ring.guid,
        transaction_type: 2,
        item_mode: 0,
        multibuy: false,
        cost,
    });
    trader.send(&buy.encode());
    until(&mut trader, &mut companion, "gamble removal and both gold balances", |seat| {
        seat.shop_removals.contains(&ring.guid)
            && seat.attributes[start..].contains(&(15, balance))
            && seat.attributes[start..].contains(&(14, 0))
    });
    let log = trader.log.take().unwrap();
    let order: Vec<_> = log
        .iter()
        .filter_map(|frame| match ServerMessage::decode(frame).ok()? {
            ServerMessage::ItemWorld(item) if item.action == 0x0C && item.item_id == ring.guid => Some("removal"),
            ServerMessage::StatDword(stat) if stat.stat == 15 && stat.value == balance as i32 => Some("stash"),
            ServerMessage::StatByte(stat) if stat.stat == 14 && stat.value == 0 => Some("carried"),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["removal", "stash", "carried"]);
    assert!(!companion.shop_removals.contains(&ring.guid));
    leave(&mut companion);
    leave(&mut trader);
    stop(server, "gamble gold order");
}

fn npc_command(data: &std::ffi::OsStr, save: &Path, peer: &Path) -> Command {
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
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    command
}
