//! Approach an NPC from 7–8 subtiles and check refusal while holding an item.
//! Test single and bulk purchases into tomes, stacks and belts, then Akara's
//! respec. Repair-all restores charges and durability but skips ethereal items.
//!
//! Charsi returns an invalid imbue target to the ground. A valid target becomes
//! an identified rare four levels above the player and spends the reward.
//! Check store removals and owner-only gamble identification against prices
//! calculated from the installed tables.

use d2_items::item_codec::{Extended, F_ETHEREAL, NormalData, Quality, Stat};
use d2_items::items::{ItemFlags, ItemQuality, decode_item_bits};

use super::*;

const TRADER: CharacterFixture = CharacterFixture {
    name: "GambleTrader",
    ..PRIMARY_CHARACTER
};
const OBSERVER: CharacterFixture = CharacterFixture {
    name: "GambleWatch",
    ..SECONDARY_CHARACTER
};
const LEVEL: u32 = 12;
const GOLD: u32 = 100_000;
const TRADER_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 20),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 30 << 8),
    (9, 30 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
    (14, GOLD),
];
/// MonStats rows: Akara, Charsi, Gheed.
const AKARA: u16 = 0x94;
const CHARSI: u16 = 0x9a;
const GHEED: u16 = 0x93;
/// Quest indices and save record offset (normal difficulty).
const QUEST_RECORD: usize = 345;
const QUEST_SISTERS: usize = 2;
const QUEST_TOOLS: usize = 3;
/// Equipment slots.
const HEAD: u8 = 1;
const TORSO: u8 = 3;
const RIGHT_ARM: u8 = 4;
const FEET: u8 = 9;
/// Item stats and sounds.
const STAT_QUANTITY: u32 = 0x46;
const STAT_DURABILITY: u32 = 0x48;
const STAT_CHARGED_SKILL: u32 = 204;
const SOUND_FREE_HOVER: u16 = 6;
/// Teleport skill 54, level 1, 2/10 charges (6 skill bits, mask 0x3F).
const TELEPORT_SKILL: u32 = 54;
const TELEPORT_LEVEL: u32 = 1;
const TELEPORT_LAYER: u32 = (TELEPORT_SKILL << 6) | TELEPORT_LEVEL;
const TELEPORT_CUR: u32 = 2;
const TELEPORT_MAX: u32 = 10;
const AXE_DUR: u32 = 12;
const AXE_MAX_DUR: u32 = 24;
const CAP_DUR: u32 = 6;
const CAP_MAX_DUR: u32 = 12;
const QUI_DUR: u32 = 20;
const LBT_DUR: u32 = 4;
const LBT_MAX_DUR: u32 = 7;
const TOME_INIT_QTY: u32 = 3;
const KEY_INIT_QTY: u32 = 2;
const STEP_BUDGET: u32 = 250;
const MENU_TRADE: u32 = 1;
const MENU_GAMBLE: u32 = 2;
const SHIFT_BUY: u32 = 0x8000_0000;

/// Installed tables for calculating expected transaction amounts independently.
struct Excel {
    weapons: Table,
    armor: Table,
    misc: Table,
    npc: Table,
    monstats: Table,
    skills: Table,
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
            npc: read("npc"),
            monstats: read("monstats"),
            skills: read("skills"),
        }
    }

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

    fn npc_row(&self, class: u16) -> &Vec<String> {
        let id = self
            .monstats
            .records()
            .into_iter()
            .find(|row| self.monstats.int(row, "hcIdx") == i64::from(class))
            .map(|row| self.monstats.get(row, "Id").to_ascii_lowercase())
            .expect("monstats row");
        self.npc
            .records()
            .into_iter()
            .find(|row| self.npc.get(row, "npc").to_ascii_lowercase() == id)
            .unwrap_or_else(|| panic!("no npc.txt row {id}"))
    }

    fn npc_int(&self, class: u16, column: &str) -> i32 {
        self.npc.int(self.npc_row(class), column) as i32
    }

    fn skill_cost(&self, skill_id: usize) -> (i32, i32, i32) {
        let row = &self.skills.records()[skill_id];
        (
            self.skills.int(row, "cost mult") as i32,
            self.skills.int(row, "cost add") as i32,
            self.skills.int(row, "reqlevel") as i32,
        )
    }
}

fn scale(v: i32, m: i32, wide: bool) -> i32 {
    if !wide || m == 0 { m.wrapping_mul(v) / 1024 } else { v / 1024 * m }
}

/// Price modifiers for completed Sisters' Burial Grounds and pending or completed Tools of the Trade.
fn quest_scale(x: &Excel, class: u16, prefix: &str, mut v: i32, active: &[usize]) -> i32 {
    for k in ["A", "B", "C"] {
        let quest = x.npc_int(class, &format!("questflag {k}"));
        if quest != 0 && active.contains(&(quest as usize)) {
            let m = x.npc_int(class, &format!("{prefix} {k}"));
            v = scale(v, m, v > 0xFFFF);
        }
    }
    v
}

/// Purchase price of one scroll, potion, key or other normal miscellaneous item.
fn unit_buy_price(x: &Excel, npc: u16, code: &[u8; 4], active: &[usize]) -> i32 {
    let cost = x.int(code, "cost");
    let sell = scale(cost, x.npc_int(npc, "sell mult"), cost > 0xFFFF);
    quest_scale(x, npc, "questsellmult", sell, active).max(1)
}

/// Repair price of an unmodified magic cap with maximum defense.
fn cap_repair_price(x: &Excel, npc: u16, dur: i32, max: i32, active: &[usize]) -> i32 {
    let cost = x.int(b"cap ", "cost");
    let repair = (max - dur).wrapping_mul(cost) / max;
    let rep = scale(repair, x.npc_int(npc, "rep mult"), repair > 0xFFFF);
    quest_scale(x, npc, "questrepmult", rep, active).max(1)
}

/// Repair price of a magic hand axe with no affixes and one charged skill.
fn charged_axe_repair_price(x: &Excel, npc: u16, dur: i32, max_dur: i32, active: &[usize]) -> i32 {
    let base = x.int(b"hax ", "cost");
    let (mult, add, req_level) = x.skill_cost(TELEPORT_SKILL as usize);
    // For stat 204, add the skill multiplier times level divided by 1024, plus the flat bonus.
    let level = TELEPORT_LEVEL as i32;
    let tmp = base.wrapping_mul(level);
    let stat_r = if tmp > 0xFFFF && mult != 0 {
        (tmp / 1024).wrapping_mul(mult).wrapping_add(add)
    } else {
        mult.wrapping_mul(base).wrapping_mul(level) / 1024 + add
    };
    let repair_base = base.wrapping_add(stat_r);
    let repair = (max_dur - dur).wrapping_mul(repair_base) / max_dur;
    let rep = scale(repair, x.npc_int(npc, "rep mult"), repair > 0xFFFF);
    let mut rep = quest_scale(x, npc, "questrepmult", rep, active);
    // Scale the charged skill price adjustment by 10,000.
    let clvl = level + 2 + (req_level / 6 * 2);
    let ctmp = clvl.wrapping_mul(10_000);
    let level_cost = if ctmp <= 0xFFFF || mult == 0 {
        mult.wrapping_mul(clvl).wrapping_mul(10_000) / 1024
    } else {
        (ctmp / 1024).wrapping_mul(mult)
    };
    let missing = (TELEPORT_MAX - TELEPORT_CUR) as i32;
    let charged = (missing.wrapping_mul(level_cost.wrapping_add(add))) / (TELEPORT_MAX as i32);
    rep = rep.wrapping_add(charged);
    rep.max(1)
}

/// Gamble price from the installed tables.
fn gamble_price(x: &Excel, level: i32, code: &[u8; 4]) -> i32 {
    let norm = {
        let (table, row) = x.item(code).unwrap();
        let norm = match table.get(row, "normcode").trim() {
            "" => table.get(row, "code"),
            norm => norm,
        };
        let mut c = [b' '; 4];
        c[..norm.len()].copy_from_slice(norm.as_bytes());
        c
    };
    let (table, row) = x.item(&norm).unwrap();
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

/// Distance between the size-2 player and a size-2 town NPC.
fn unit_distance(a: [i32; 2], b: [i32; 2]) -> i32 {
    const GRID: [i8; 64] = [
        -1, 0, 1, 2, 3, 4, 5, 6, 0, 0, 1, 2, 3, 4, 5, 6, 1, 1, 1, 2, 3, 4, 5, 6, 2, 2, 2, 3, 4, 5, 6, 7, 3, 3, 3, 4, 5, 6, 7, 8, 4, 4, 4, 5, 6, 7, 8, 9, 5, 5, 5, 6, 7, 8, 9, 10, 6, 6, 6, 7, 8, 9, 10, 11,
    ];
    let dx = (a[0] - b[0]).abs();
    let dy = (a[1] - b[1]).abs();
    if dx < 8 && dy < 8 {
        return i32::from(GRID[(dx + dy * 8) as usize]).max(0);
    }
    let ex = (dx - 2).max(0);
    let ey = (dy - 2).max(0);
    if ex > ey { ey + ex * 2 } else { ex + ey * 2 }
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
            seed: 0x2222_1111,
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

fn make_keys(x: u32, y: u32, qty: u32) -> Item {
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
        code: *b"key ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x3333_2222,
            ilvl: 1,
            quality: Quality::Normal(NormalData::default()),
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

fn make_equipped(
    code: &[u8; 4],
    body_loc: u8,
    flags: u32,
    quality: Quality,
    defense: Option<i64>,
    dur: (u32, u32),
    stats: Vec<Stat>,
    seed: u32,
) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | flags,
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
            lists: vec![stats],
        }),
        socketed: Vec::new(),
    }
}

pub(super) fn charged_axe() -> Item {
    make_equipped(
        b"hax ",
        RIGHT_ARM,
        0,
        Quality::Magic { prefix: 0, suffix: 0 },
        None,
        (AXE_DUR, AXE_MAX_DUR),
        vec![Stat {
            id: STAT_CHARGED_SKILL,
            param: TELEPORT_LAYER,
            value: i64::from((TELEPORT_MAX << 8) | TELEPORT_CUR),
        }],
        0x7777_4444,
    )
}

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

fn unequip_command(body_loc: u8) -> Vec<u8> {
    let mut p = vec![0x1C];
    p.extend_from_slice(&u16::from(body_loc).to_le_bytes());
    p
}

fn equip_command(item: u32, body_loc: u8) -> Vec<u8> {
    let mut p = vec![0x1A];
    p.extend_from_slice(&item.to_le_bytes());
    p.extend_from_slice(&u32::from(body_loc).to_le_bytes());
    p
}

fn gamble_confirm(item: u32) -> Vec<u8> {
    let mut p = vec![0x37];
    p.extend_from_slice(&item.to_le_bytes());
    p
}

/// Decode 0x3E as `(guid, equipped, stat, value, layer)`, including the trailing layer.
fn item_stat_update(frame: &[u8]) -> Option<(u32, bool, u32, u32, u16)> {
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
    let layer = if bits(1)? == 0 { bits(8)? } else { bits(16)? } as u16;
    Some((guid, equipped, stat, value, layer))
}

struct ShopRow {
    guid: u32,
    code: [u8; 4],
    identified: bool,
    quality: Option<ItemQuality>,
}

fn decode_shop(frame: &[u8]) -> ShopRow {
    let Ok(ServerMessage::ItemWorld(item)) = ServerMessage::decode(frame) else { panic!("0x9C {frame:02x?}") };
    let bits = decode_item_bits(&item.bits);
    let Some(ItemBase::Code(code)) = bits.base else { panic!("shop base {frame:02x?}") };
    ShopRow {
        guid: item.item_id,
        code: code.0,
        identified: bits.flags.expect("flags").identified(),
        quality: bits.complete.as_ref().map(|c| c.quality),
    }
}

struct DecodedOwned {
    opcode: u8,
    action: u8,
    guid: u32,
    code: [u8; 4],
    identified: bool,
    reload: bool,
    quality: Option<ItemQuality>,
    ilvl: Option<u8>,
    mode: Option<ItemMode>,
}

fn decode_owned(frame: &[u8]) -> Option<DecodedOwned> {
    let (action, guid, bits) = match ServerMessage::decode(frame).ok()? {
        ServerMessage::ItemWorld(item) => (item.action, item.item_id, item.bits),
        ServerMessage::ItemOwned(item) => (item.action, item.item_id, item.bits),
        _ => return None,
    };
    let decoded = decode_item_bits(&bits);
    let ItemBase::Code(code) = decoded.base? else { return None };
    Some(DecodedOwned {
        opcode: frame[0],
        action,
        guid,
        code: code.0,
        identified: decoded.flags?.identified(),
        reload: decoded.flags?.has(ItemFlags::NEW_ITEM),
        quality: decoded.complete.as_ref().map(|c| c.quality),
        ilvl: decoded.complete.as_ref().map(|c| c.item_level),
        mode: decoded.mode,
    })
}

fn settle(trader: &mut Seat, observer: &mut Seat, exchanges: u32) {
    for _ in 0..exchanges {
        if let Some(at) = trader.position() {
            observer.approach(at, 4);
        }
        exchange(&mut [&mut *trader, &mut *observer]);
    }
}

fn until(trader: &mut Seat, observer: &mut Seat, what: &str, mut done: impl FnMut(&Seat) -> bool) {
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
        "{what}: transactions {:?}, accepts {:?}, clears {:?}, removals {:?}, npc_infos {:?}: {}",
        trader.transactions,
        trader.item_accepts,
        trader.cursor_clears,
        trader.shop_removals,
        trader.npc_infos,
        trader.summary()
    );
}

/// Walks the encampment until `class` is in view and within 5 subtiles.
fn find_npc(trader: &mut Seat, observer: &mut Seat, class: u16) -> u32 {
    const STEP: i32 = 8;
    const DIRECTIONS: [[i32; 2]; 8] = [[-1, 0], [0, -1], [1, 0], [0, 1], [-1, -1], [1, -1], [1, 1], [-1, 1]];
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
                observer.approach(here, 4);
            }
            exchange(&mut [&mut *trader, &mut *observer]);
        }
        false
    };
    // Deterministic open Rogue Encampment waypoints for Charsi so we enter her clearing before
    // calling `reach` and never stall in blind DFS across tents/fences under heavy host load.
    if class == CHARSI {
        if trader.position().is_some_and(|p| p[0] > 4500) {
            walk(trader, observer, [4528, 4627], 120, false);
            for &point in LIVE_ROUTE[..7].iter().rev() {
                walk(trader, observer, cell(point), 120, false);
            }
        }
        for &waypoint in &[[4488, 4627], [4473, 4628], [4456, 4628], [4446, 4634], [4440, 4624]] {
            walk(trader, observer, waypoint, 120, false);
        }
        if let Some((guid, _)) = found(trader)
            && reach(trader, observer, guid, STEP_BUDGET)
        {
            return guid;
        }
    } else if let Some((guid, _)) = found(trader)
        && reach(trader, observer, guid, STEP_BUDGET)
    {
        return guid;
    }
    if found(trader).is_none() {
        if class == AKARA {
            // Walk the open east road (`LIVE_ROUTE[..7]`) into Akara's clearing.
            for &point in &LIVE_ROUTE[..7] {
                walk(trader, observer, cell(point), 120, false);
            }
            walk(trader, observer, [4532, 4612], 120, false);
        } else {
            // Return to town center `[4481, 4628]` along the open road if east near Akara.
            if trader.position().is_some_and(|p| p[0] > 4500) {
                walk(trader, observer, [4528, 4627], 120, false);
                for &point in LIVE_ROUTE[..7].iter().rev() {
                    walk(trader, observer, cell(point), 120, false);
                }
            }
            // Probe short open spokes from town center (reveal radius is ~50 subtiles) so
            // Charsi (north-west) and Gheed (south-west) enter view without a blind deep DFS.
            let spokes: &[[i32; 2]] = if class == GHEED {
                &[
                    [4456, 4628],
                    [4473, 4628],
                    [4473, 4656],
                    [4456, 4668],
                    [4444, 4672],
                ]
            } else {
                &[
                    [4488, 4627],
                    [4473, 4628],
                    [4456, 4628],
                    [4446, 4634],
                    [4440, 4624],
                ]
            };
            for &spoke in spokes {
                walk(trader, observer, spoke, 120, class == GHEED);
                if class == GHEED && found(trader).is_some() {
                    break;
                }
            }
        }
        if let Some((guid, _)) = found(trader)
            && reach(trader, observer, guid, STEP_BUDGET)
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
    for _ in 0..6000 {
        let Some(&top) = stack.last() else { break };
        let target = found(trader);
        if let Some((guid, at)) = target
            && distance(grid(top), at) <= 24
            && tried.insert(top)
            && reach(trader, observer, guid, STEP_BUDGET)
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
                if walk(trader, observer, grid(c), 120, target.is_none()) {
                    seen.insert(c);
                    stack.push(c);
                } else {
                    if target.is_some() || found(trader).is_none() {
                        failed.insert((top, c));
                    }
                    if trader.position().is_some_and(|here| distance(here, grid(top)) > 3) {
                        walk(trader, observer, grid(top), 120, false);
                    }
                }
            }
            None => {
                stack.pop();
                if let Some(&back) = stack.last() {
                    walk(trader, observer, grid(back), 120, false);
                }
            }
        }
    }
    panic!("NPC {class:#x} not reached (found {:?}, pos {:?}): {}", found(trader), trader.position(), trader.summary());
}

fn talk(trader: &mut Seat, observer: &mut Seat, npc: u32) {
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
        settle(trader, observer, 1);
    }
    trader.send(&unit_command(0x2F, UNIT_MONSTER, npc));
    settle(trader, observer, 2);
}

fn part(trader: &mut Seat, observer: &mut Seat, npc: u32) {
    trader.send(&unit_command(0x30, UNIT_MONSTER, npc));
    settle(trader, observer, 3);
}

fn open_shop(trader: &mut Seat, observer: &mut Seat, npc: u32, which: u32) -> Vec<ShopRow> {
    let shop = trader.shop.len();
    trader.send(&menu_command(which, npc, 0));
    until(trader, observer, "shop rows", |seat| seat.shop.len() > shop);
    settle(trader, observer, 3);
    trader.shop[shop..].iter().map(|f| decode_shop(f)).collect()
}

fn next_tx(trader: &mut Seat, observer: &mut Seat, what: &str, from: usize) -> (u8, u8, u32, u32) {
    until(trader, observer, what, |seat| seat.transactions.len() > from);
    trader.transactions[from]
}

/// Steps around `npc` until `unit_distance(trader, npc)` is 7 or 8 (beyond the 6-subtile
/// immediate interaction limit, close enough to trigger a walk).
fn stand_at_walk_band(trader: &mut Seat, observer: &mut Seat, npc: u32) -> i32 {
    // If standing inside a tent nook on the east side of the NPC, step west into the open
    // clearing first so direct runs to south-west band offsets do not hit the tent wall.
    if let (Some(here), Some(npc_at)) = (trader.position(), trader.monsters.get(&npc).map(|m| m.at))
        && here[0] >= npc_at[0] - 1
    {
        for step in [[npc_at[0], npc_at[1] + 5], [npc_at[0] - 4, npc_at[1] + 5], [npc_at[0] - 7, npc_at[1] + 10]] {
            for _ in 0..90 {
                if trader.approach(step, 2) {
                    break;
                }
                if let Some(at) = trader.position() {
                    observer.approach(at, 4);
                }
                exchange(&mut [&mut *trader, &mut *observer]);
            }
        }
    }
    let offsets: &[[i32; 2]] = &[
        [-4, 6],
        [-5, 5],
        [-3, 7],
        [-6, 4],
        [-5, 6],
        [-2, 7],
        [0, 7],
        [-1, 7],
        [1, 7],
        [4, 6],
        [5, 5],
        [6, 4],
        [-7, 0],
        [7, 0],
        [-7, 1],
        [7, 1],
        [-7, -1],
        [7, -1],
        [0, -7],
        [-6, -4],
        [6, -4],
    ];
    for &[dx, dy] in offsets {
        let Some(npc_at) = trader.monsters.get(&npc).map(|m| m.at) else { continue };
        let goal = [npc_at[0] + dx, npc_at[1] + dy];
        if !in_town(goal) {
            continue;
        }
        for _ in 0..90 {
            let arrived = trader.approach(goal, 0);
            if let Some(at) = trader.position() {
                observer.approach(at, 4);
            }
            exchange(&mut [&mut *trader, &mut *observer]);
            if (arrived || trader.idle >= 2)
                && let (Some(here), Some(at)) = (trader.position(), trader.monsters.get(&npc).map(|m| m.at))
                && (7..=8).contains(&unit_distance(here, at))
            {
                settle(trader, observer, 2);
                if let (Some(h2), Some(a2)) = (trader.position(), trader.monsters.get(&npc).map(|m| m.at))
                    && (7..=8).contains(&unit_distance(h2, a2))
                {
                    return unit_distance(h2, a2);
                }
            }
        }
    }
    panic!("could not position trader at 7-8 subtiles from NPC {npc}: {}", trader.summary());
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_npc_gamble_reveal_stack_buy_recharge_imbue_and_walk() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let x = Excel::load(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let trader_path = dir.path().join("GambleTrader.d2s");
    let observer_path = dir.path().join("GambleWatch.d2s");

    let cap_max_ac = i64::from(x.int(b"cap ", "maxac"));
    let qui_max_ac = i64::from(x.int(b"qui ", "maxac"));
    let lbt_max_ac = i64::from(x.int(b"lbt ", "maxac"));
    let items = [
        make_tome(0, 0, TOME_INIT_QTY),
        make_keys(1, 0, KEY_INIT_QTY),
        make_equipped(
            b"cap ",
            HEAD,
            0,
            Quality::Magic { prefix: 0, suffix: 0 },
            Some(cap_max_ac),
            (CAP_DUR, CAP_MAX_DUR),
            Vec::new(),
            0x4444_1111,
        ),
        make_equipped(
            b"qui ",
            TORSO,
            0,
            Quality::Normal(NormalData::default()),
            Some(qui_max_ac),
            (QUI_DUR, QUI_DUR),
            Vec::new(),
            0x5555_2222,
        ),
        make_equipped(
            b"lbt ",
            FEET,
            F_ETHEREAL,
            Quality::Normal(NormalData::default()),
            Some(lbt_max_ac),
            (LBT_DUR, LBT_MAX_DUR),
            Vec::new(),
            0x6666_3333,
        ),
        charged_axe(),
    ];
    let mut save = live_save(TRADER, TRADER_STATS, &items, &tables);
    save[0x2b] = LEVEL as u8;
    // Sisters' Burial Grounds completed (bit 0); Tools of the Trade RewardAwaits (bit 1).
    save[QUEST_RECORD + 2 * QUEST_SISTERS] |= 1;
    save[QUEST_RECORD + 2 * QUEST_TOOLS] |= 1 << 1;
    finalize_character_save(&mut save);
    fs::write(&trader_path, save).unwrap();
    fs::write(&observer_path, live_save(OBSERVER, ALPHA_STATS, &[], &tables)).unwrap();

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

    let trader_guid = trader.guid.expect("trader guid");
    let find_owned = |seat: &Seat, code: &[u8; 4]| {
        seat.owned
            .iter()
            .find(|(_, (c, _))| c == code)
            .map(|(&g, _)| g)
            .unwrap_or_else(|| panic!("owned {:?} missing: {:?}", String::from_utf8_lossy(code), seat.owned))
    };
    let tome_guid = find_owned(&trader, b"tbk ");
    let key_guid = find_owned(&trader, b"key ");
    let cap_guid = find_owned(&trader, b"cap ");
    let qui_guid = find_owned(&trader, b"qui ");
    let lbt_guid = find_owned(&trader, b"lbt ");
    let axe_guid = find_owned(&trader, b"hax ");
    let active_quests = [QUEST_SISTERS, QUEST_TOOLS];
    let mut gold = GOLD;
    let mut fails = Vec::new();

    // 1. Approach Akara from 7–8 subtiles and check the busy trade response.
    // A wandering NPC's 0x67 reports its walk destination before it arrives; if the first 0x13
    // catches Akara mid-stride beyond 8 subtiles, it stops her (0x6D) so
    // the next attempt starts from her exact stationary cell.
    let akara = find_npc(&mut trader, &mut observer, AKARA);
    let mut d_walk = 0;
    let mut obs_targets = 0;
    let mut walked_in = false;
    for attempt in 0..3 {
        d_walk = stand_at_walk_band(&mut trader, &mut observer, akara);
        let infos = trader.npc_infos.len();
        obs_targets = observer.to_targets.len();
        trader.send(&unit_command(0x13, UNIT_MONSTER, akara));
        walked_in = false;
        for _ in 0..40 {
            if trader.npc_infos[infos..].iter().any(|&(_, g, _)| g == akara) {
                walked_in = true;
                break;
            }
            settle(&mut trader, &mut observer, 1);
        }
        if walked_in {
            if observer.to_targets[obs_targets..].contains(&(trader_guid, akara)) || attempt == 2 {
                break;
            }
            // Akara stepped into immediate interact range (<= 6 subtiles) mid-stride so 0x13
            // greeted without a 0x10 walk; close the greeting and retry from her stationary cell.
            part(&mut trader, &mut observer, akara);
        }
    }
    assert!(walked_in, "7-8 subtile NPC walk arrival 0x27: {}", trader.summary());
    if !observer.to_targets[obs_targets..].contains(&(trader_guid, akara)) {
        fails.push(format!("observer missed 0x10 path target ({trader_guid}, {akara}) during {d_walk}-subtile NPC walk: {:?}", &observer.to_targets[obs_targets..]));
    }
    part(&mut trader, &mut observer, akara);

    // Trade-busy check: holding the cap on cursor refuses 0x13 within 6 subtiles.
    let ev = trader.item_events.len();
    trader.send(&unequip_command(HEAD));
    until(&mut trader, &mut observer, "unequip cap to cursor", |seat| {
        seat.item_events[ev..].contains(&(0x9D, cap_guid))
    });
    if let Some(at) = trader.monsters.get(&akara).map(|m| m.at) {
        for _ in 0..40 {
            if trader.approach(at, 5) {
                break;
            }
            settle(&mut trader, &mut observer, 1);
        }
    }
    let infos_busy = trader.npc_infos.len();
    trader.send(&unit_command(0x13, UNIT_MONSTER, akara));
    settle(&mut trader, &mut observer, 6);
    if trader.npc_infos[infos_busy..].iter().any(|&(_, g, _)| g == akara) {
        fails.push("0x13 succeeded while holding an item on cursor (GetPlayerTradeTickOrBusy)".into());
    }
    // Put the cap back on head, then talk normally.
    let ev = trader.item_events.len();
    trader.send(&equip_command(cap_guid, HEAD));
    until(&mut trader, &mut observer, "re-equip cap", |seat| {
        seat.item_events[ev..].contains(&(0x9D, cap_guid))
    });
    talk(&mut trader, &mut observer, akara);

    // 2. Akara: scroll-to-tome (single & shift), autostack shift-buy (key), auto-belt shift-buy (hp1), respec menu.
    let store = open_shop(&mut trader, &mut observer, akara, MENU_TRADE);
    let tsc = store.iter().find(|i| &i.code == b"tsc ").expect("Akara sells tsc");
    let key_shop = store.iter().find(|i| &i.code == b"key ").expect("Akara sells key");
    let hp1 = store.iter().find(|i| &i.code == b"hp1 ").expect("Akara sells hp1");

    // 2a. Single scroll-to-tome buy (3 -> 4).
    let tsc_price = unit_buy_price(&x, AKARA, b"tsc ", &active_quests) as u32;
    let tx = trader.transactions.len();
    let fr = trader.item_frames.len();
    trader.send(&trade_command(0x32, akara, tsc.guid, 0, tsc_price));
    let (kind, result, unit, after) = next_tx(&mut trader, &mut observer, "scroll-to-tome single buy", tx);
    if (kind, result, unit, after) != (5, 0, tome_guid, gold - tsc_price) {
        fails.push(format!("scroll-to-tome single: 0x2A {:?}, expected (5, 0, {tome_guid}, {})", (kind, result, unit, after), gold - tsc_price));
    }
    gold = after;
    let got_qty4 = trader.item_frames[fr..].iter().filter_map(|f| item_stat_update(f)).any(|u| u == (tome_guid, true, STAT_QUANTITY, TOME_INIT_QTY + 1, 0));
    let got_skill22 = trader.item_frames[fr..].iter().any(|f| f.first() == Some(&0x22));
    if !got_qty4 || !got_skill22 {
        fails.push(format!("scroll-to-tome single: 0x3E qty4={got_qty4}, 0x22={got_skill22}"));
    }

    // 2b. Shift-buy scroll-to-tome (4 -> 20, space = 16).
    let space = 20 - (TOME_INIT_QTY + 1);
    let tx = trader.transactions.len();
    let fr = trader.item_frames.len();
    trader.send(&trade_command(0x32, akara, tsc.guid, SHIFT_BUY, tsc_price));
    let (kind, result, unit, after) = next_tx(&mut trader, &mut observer, "scroll-to-tome shift buy", tx);
    let want_gold = gold - space * tsc_price;
    if (kind, result, unit, after) != (5, 0, tome_guid, want_gold) {
        fails.push(format!("scroll-to-tome shift: 0x2A {:?}, expected (5, 0, {tome_guid}, {want_gold})", (kind, result, unit, after)));
    }
    gold = after;
    let got_qty20 = trader.item_frames[fr..].iter().filter_map(|f| item_stat_update(f)).any(|u| u == (tome_guid, true, STAT_QUANTITY, 20, 0));
    if !got_qty20 {
        fails.push("scroll-to-tome shift: missing 0x3E stat 0x46 = 20".into());
    }

    // 2c. Autostack shift-buy on keys (2 -> 12, space = 10).
    let key_max = x.int(b"key ", "maxstack") as u32;
    let key_one = unit_buy_price(&x, AKARA, b"key ", &active_quests) as u32;
    let key_space = key_max - KEY_INIT_QTY;
    let tx = trader.transactions.len();
    let fr = trader.item_frames.len();
    trader.send(&trade_command(0x32, akara, key_shop.guid, SHIFT_BUY, key_one));
    let (kind, result, unit, after) = next_tx(&mut trader, &mut observer, "autostack key shift buy", tx);
    let want_gold = gold - key_space * key_one;
    if (kind, result, unit, after) != (5, 0, key_guid, want_gold) {
        fails.push(format!("autostack key shift: 0x2A {:?}, expected (5, 0, {key_guid}, {want_gold})", (kind, result, unit, after)));
    }
    gold = after;
    let got_keys = trader.item_frames[fr..].iter().filter_map(|f| item_stat_update(f)).any(|u| u == (key_guid, true, STAT_QUANTITY, key_max, 0));
    if !got_keys {
        fails.push(format!("autostack key shift: missing 0x3E stat 0x46 = {key_max}"));
    }

    // 2d. Auto-belt shift-buy on hp1 (fills the 4 default belt slots, then stops cleanly).
    let hp1_price = unit_buy_price(&x, AKARA, b"hp1 ", &active_quests) as u32;
    let tx = trader.transactions.len();
    trader.send(&trade_command(0x32, akara, hp1.guid, SHIFT_BUY, hp1_price));
    until(&mut trader, &mut observer, "auto-belt 4 potions", |seat| seat.transactions.len() >= tx + 4);
    settle(&mut trader, &mut observer, 3);
    let belt_txs = &trader.transactions[tx..];
    if belt_txs.len() != 4 || belt_txs.iter().any(|&(k, r, _, _)| (k, r) != (4, 0)) {
        fails.push(format!("auto-belt shift buy: unexpected 0x2A list {belt_txs:?}"));
    } else {
        let want_gold = gold - 4 * hp1_price;
        if belt_txs[3].3 != want_gold {
            fails.push(format!("auto-belt shift buy: gold {}, expected {want_gold}", belt_txs[3].3));
        }
        gold = belt_txs[3].3;
        for &(_, _, guid, _) in belt_txs {
            if trader.owned.get(&guid) != Some(&(*b"hp1 ", ItemMode::InBelt)) {
                fails.push(format!("auto-belt item {guid} not in belt: {:?}", trader.owned.get(&guid)));
            }
        }
    }

    // 2e. Akara respec menu (0x38 menu 0) handled without error.
    let accepts_before = trader.item_accepts.len();
    trader.send(&menu_command(0, akara, 0));
    settle(&mut trader, &mut observer, 2);
    if trader.item_accepts.len() != accepts_before {
        fails.push("Akara respec menu sent an unexpected 0x58".into());
    }
    part(&mut trader, &mut observer, akara);
    eprintln!("npc_gamble_imbue: Akara done after {} exchanges (walk d={d_walk})", trader.exchanges);

    // 3. Charsi: store removal 0x9C 0x0C, repair-all with charged skill + ethereal skip, imbue refusal + success + post-claim refusal.
    let charsi = find_npc(&mut trader, &mut observer, CHARSI);
    talk(&mut trader, &mut observer, charsi);
    let charsi_store = open_shop(&mut trader, &mut observer, charsi, MENU_TRADE);

    // Buy a non-permanent magic item from Charsi to exercise store removal (0x9C action 0x0C).
    if let Some(magic_row) = charsi_store.iter().find(|i| i.quality == Some(ItemQuality::Magic)) {
        let rem = trader.shop_removals.len();
        let obs_rem = observer.shop_removals.len();
        let tx = trader.transactions.len();
        trader.send(&trade_command(0x32, charsi, magic_row.guid, 0, 0));
        let (kind, result, _, after) = next_tx(&mut trader, &mut observer, "buy non-permanent store item", tx);
        if (kind, result) == (4, 0) {
            gold = after;
            until(&mut trader, &mut observer, "store 0x9C 0x0C removal", |seat| {
                seat.shop_removals[rem..].contains(&magic_row.guid)
            });
            if observer.shop_removals[obs_rem..].contains(&magic_row.guid) {
                fails.push("non-trading observer received Charsi store 0x9C 0x0C".into());
            }
        } else {
            fails.push(format!("buy magic store item failed: 0x2A {:?}", (kind, result, after)));
        }
    }

    // 3a. Repair-all: damaged magic cap + damaged charged magic hand axe; ethereal boots skipped.
    let cap_rep = cap_repair_price(&x, CHARSI, CAP_DUR as i32, CAP_MAX_DUR as i32, &active_quests);
    let axe_rep = charged_axe_repair_price(&x, CHARSI, AXE_DUR as i32, AXE_MAX_DUR as i32, &active_quests);
    let total_rep = (cap_rep + axe_rep) as u32;
    let tx = trader.transactions.len();
    let fr = trader.item_frames.len();
    trader.send(&trade_command(0x35, charsi, 0, 0, SHIFT_BUY));
    let (kind, result, unit, after) = next_tx(&mut trader, &mut observer, "repair-all with charges", tx);
    if (kind, result, unit, after) != (1, 2, u32::MAX, gold - total_rep) {
        fails.push(format!(
            "repair-all: 0x2A {:?}, expected (1, 2, -1, {}) (cap {cap_rep} + charged axe {axe_rep} = {total_rep})",
            (kind, result, unit, after),
            gold - total_rep
        ));
    }
    gold = after;
    let updates: Vec<_> = trader.item_frames[fr..].iter().filter_map(|f| item_stat_update(f)).collect();
    let want_charge = (axe_guid, true, STAT_CHARGED_SKILL, (TELEPORT_MAX << 8) | TELEPORT_MAX, TELEPORT_LAYER as u16);
    let want_axe_dur = (axe_guid, true, STAT_DURABILITY, AXE_MAX_DUR, 0);
    let want_cap_dur = (cap_guid, true, STAT_DURABILITY, CAP_MAX_DUR, 0);
    // The cap was re-equipped after the axe. Head still precedes right arm on repair-all.
    let repairs: Vec<_> = updates.iter().copied().filter(|u| u.0 == cap_guid || u.0 == axe_guid).collect();
    let expected = [want_cap_dur, want_charge, want_axe_dur];
    if repairs != expected {
        fails.push(format!("repair-all: expected 0x3E updates in body order {expected:?}, got {repairs:?}"));
    }
    if updates.iter().any(|u| u.0 == lbt_guid) {
        fails.push(format!("repair-all repaired ethereal boots {lbt_guid}: {updates:?}"));
    }

    // 3b. Charsi imbue refusal on magic cap (quality 4): 0x58 type 7 + drop to ground.
    let ev = trader.item_events.len();
    trader.send(&unequip_command(HEAD));
    until(&mut trader, &mut observer, "unequip cap for imbue refusal", |seat| {
        seat.item_events[ev..].contains(&(0x9D, cap_guid))
    });
    let acc = trader.item_accepts.len();
    trader.send(&menu_command(0, charsi, cap_guid));
    until(&mut trader, &mut observer, "imbue refusal 0x58", |seat| seat.item_accepts.len() > acc);
    if trader.item_accepts[acc] != (charsi, 7) {
        fails.push(format!("imbue refusal: 0x58 {:?}, expected ({charsi}, 7)", trader.item_accepts[acc]));
    }
    until(&mut trader, &mut observer, "refused cap on ground", |seat| seat.ground.contains_key(&cap_guid));
    if !observer.ground.contains_key(&cap_guid) {
        settle(&mut trader, &mut observer, 2);
        if !observer.ground.contains_key(&cap_guid) {
            fails.push(format!("observer did not see refused cap {cap_guid} drop to ground"));
        }
    }

    // 3c. Charsi imbue success on normal quilted armor: 0x42, rare identified ilvl 10 in inventory, 0x58 type 6.
    let ev = trader.item_events.len();
    trader.send(&unequip_command(TORSO));
    until(&mut trader, &mut observer, "unequip qui for imbue", |seat| {
        seat.item_events[ev..].contains(&(0x9D, qui_guid))
    });
    let acc = trader.item_accepts.len();
    let obs_acc = observer.item_accepts.len();
    let cl = trader.cursor_clears.len();
    let obs_cl = observer.cursor_clears.len();
    let pkts = trader.item_messages.len();
    trader.send(&menu_command(0, charsi, qui_guid));
    until(&mut trader, &mut observer, "imbue accept 0x58", |seat| seat.item_accepts.len() > acc);
    settle(&mut trader, &mut observer, 3);
    if trader.item_accepts[acc] != (charsi, 6) {
        fails.push(format!("imbue success: 0x58 {:?}, expected ({charsi}, 6)", trader.item_accepts[acc]));
    }
    if !trader.cursor_clears[cl..].contains(&(0, trader_guid)) {
        fails.push(format!("imbue success: missing 0x42 (0, {trader_guid}): {:?}", &trader.cursor_clears[cl..]));
    }
    if observer.item_accepts.len() != obs_acc || observer.cursor_clears.len() != obs_cl {
        fails.push("observer received owner-only 0x58 or 0x42 from Charsi imbue".into());
    }
    let imbued = trader.item_messages[pkts..].iter().filter_map(|f| decode_owned(f)).find(|d| {
        &d.code == b"qui " && d.guid != qui_guid && d.mode == Some(ItemMode::Stored)
    });
    match imbued {
        Some(item) => {
            if item.quality != Some(ItemQuality::Rare) || !item.identified || item.ilvl != Some((LEVEL + 4) as u8) {
                fails.push(format!(
                    "imbued qui: quality={:?}, identified={}, ilvl={:?}, expected Rare, true, {}",
                    item.quality,
                    item.identified,
                    item.ilvl,
                    LEVEL + 4
                ));
            }
        }
        None => fails.push("imbue success: no new stored rare qui item packet arrived".into()),
    }

    // Post-claim imbue attempt (unequip ethereal boots) must be refused (0x58 type 7).
    let ev = trader.item_events.len();
    trader.send(&unequip_command(FEET));
    until(&mut trader, &mut observer, "unequip lbt for post-claim imbue", |seat| {
        seat.item_events[ev..].contains(&(0x9D, lbt_guid))
    });
    let acc = trader.item_accepts.len();
    trader.send(&menu_command(0, charsi, lbt_guid));
    until(&mut trader, &mut observer, "post-claim imbue refusal 0x58", |seat| seat.item_accepts.len() > acc);
    if trader.item_accepts[acc] != (charsi, 7) {
        fails.push(format!("post-claim imbue: 0x58 {:?}, expected ({charsi}, 7)", trader.item_accepts[acc]));
    }
    part(&mut trader, &mut observer, charsi);
    eprintln!("npc_gamble_imbue: Charsi done after {} exchanges", trader.exchanges);

    // 4. Gheed: gamble screen removal (0x9C 0x0C) + 0x37 gamble reveal (0x9D identified + sound 6, owner only).
    let gheed = find_npc(&mut trader, &mut observer, GHEED);
    talk(&mut trader, &mut observer, gheed);
    let rolls = open_shop(&mut trader, &mut observer, gheed, MENU_GAMBLE);
    if rolls.len() != 14 || rolls.iter().any(|r| r.identified) || &rolls[0].code != b"rin " || &rolls[1].code != b"amu " {
        fails.push(format!("Gheed gamble rows: len={}, any_id={}, first two={:?}", rolls.len(), rolls.iter().any(|r| r.identified), rolls.iter().take(2).map(|r| String::from_utf8_lossy(&r.code).into_owned()).collect::<Vec<_>>()));
    }
    let pick = rolls.iter().min_by_key(|r| gamble_price(&x, LEVEL as i32, &r.code)).expect("gamble rows");
    let gprice = gamble_price(&x, LEVEL as i32, &pick.code) as u32;
    let tx = trader.transactions.len();
    let rem = trader.shop_removals.len();
    let obs_rem = observer.shop_removals.len();
    let pkts = trader.item_messages.len();
    trader.send(&trade_command(0x32, gheed, pick.guid, 2, gprice));
    let (kind, result, bought_guid, after) = next_tx(&mut trader, &mut observer, "gamble buy", tx);
    if (kind, result, after) != (4, 0, gold - gprice) || bought_guid == pick.guid {
        fails.push(format!("gamble buy: 0x2A {:?}, expected (4, 0, new, {}) (price {gprice})", (kind, result, bought_guid, after), gold - gprice));
    }
    until(&mut trader, &mut observer, "gamble item + proxy removal", |seat| {
        seat.owned.contains_key(&bought_guid) && seat.shop_removals[rem..].contains(&pick.guid)
    });
    if observer.shop_removals[obs_rem..].contains(&pick.guid) {
        fails.push("observer received player's private gamble 0x9C 0x0C removal".into());
    }
    let initial = trader.item_messages[pkts..].iter().filter_map(|f| decode_owned(f)).find(|d| d.guid == bought_guid);
    if initial.as_ref().is_none_or(|d| d.identified) {
        fails.push(format!("gambled item {bought_guid} arrived already identified"));
    }

    // Wrong GUID in 0x37 does nothing.
    let pkts_wrong = trader.item_messages.len();
    let snd_wrong = trader.sounds.len();
    trader.send(&gamble_confirm(pick.guid));
    settle(&mut trader, &mut observer, 3);
    if trader.item_messages[pkts_wrong..].iter().filter_map(|f| decode_owned(f)).any(|d| d.guid == bought_guid)
        || trader.sounds[snd_wrong..].contains(&(trader_guid, SOUND_FREE_HOVER))
    {
        fails.push("0x37 with wrong GUID revealed item or played sound 6".into());
    }

    // A matching GUID in 0x37 identifies the item for the owner only (0x9D and sound 6).
    let pkts_id = trader.item_messages.len();
    let snd_id = trader.sounds.len();
    let obs_pkts = observer.item_messages.len();
    let obs_snd = observer.sounds.len();
    trader.send(&gamble_confirm(bought_guid));
    until(&mut trader, &mut observer, "0x37 gamble reveal 0x9D", |seat| {
        seat.item_messages[pkts_id..].iter().filter_map(|f| decode_owned(f)).any(|d| d.guid == bought_guid && d.identified)
    });
    let revealed = trader.item_messages[pkts_id..]
        .iter()
        .filter_map(|f| decode_owned(f))
        .find(|d| d.guid == bought_guid && d.identified)
        .unwrap();
    if revealed.opcode != 0x9D || revealed.action != 0x15 {
        fails.push(format!("0x37 reveal packet: opcode {:#x} action {:#x}, expected 0x9D 0x15", revealed.opcode, revealed.action));
    }
    if !revealed.reload {
        fails.push(format!("0x37 reveal omitted the reload flag for item {bought_guid}"));
    }
    if !trader.sounds[snd_id..].contains(&(trader_guid, SOUND_FREE_HOVER)) {
        fails.push(format!("0x37 reveal: missing sound {SOUND_FREE_HOVER}: {:?}", &trader.sounds[snd_id..]));
    }
    if observer.item_messages[obs_pkts..].iter().filter_map(|f| decode_owned(f)).any(|d| d.guid == bought_guid)
        || observer.sounds[obs_snd..].contains(&(trader_guid, SOUND_FREE_HOVER))
    {
        fails.push("observer received owner-only 0x37 reveal packet or sound".into());
    }

    // Repeating 0x37 on an already-identified item does nothing.
    let pkts_again = trader.item_messages.len();
    let snd_again = trader.sounds.len();
    trader.send(&gamble_confirm(bought_guid));
    settle(&mut trader, &mut observer, 3);
    if trader.item_messages[pkts_again..].iter().filter_map(|f| decode_owned(f)).any(|d| d.guid == bought_guid)
        || trader.sounds[snd_again..].contains(&(trader_guid, SOUND_FREE_HOVER))
    {
        fails.push("second 0x37 on already-identified item sent another update or sound".into());
    }
    part(&mut trader, &mut observer, gheed);
    eprintln!("npc_gamble_imbue: Gheed reveal done after {} exchanges", trader.exchanges);

    leave(&mut observer);
    leave(&mut trader);
    stop(server, "npc_gamble_imbue live world");
    assert!(fails.is_empty(), "{fails:#?}");
}
