//! Check fixed-seed treasure rolls on synthetic tables.

use super::drop::{DropContext, DropHost, roll_item_to_drop};
use super::drop_vectors::VECTORS;
use super::tables::{ItemRatio, ItemRow, ItemTables, ItemTypeRow, item_type};
use super::tc::{ParsedTc, TcEntry, TreasureClasses};
use crate::seed::Seed;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DropCall {
    Create { class: i32, quality: i32, file_index: i32, flags: i32 },
    SetGold { item: usize, gold: i32 },
    /// Quality ratio row excluded from the comparison.
    Ratio { class: i32 },
}

pub(super) struct DropEntry {
    pub(super) item: i16,
    pub(super) link: i16,
    pub(super) flags: u8,
    pub(super) cum_classic: i32,
    pub(super) cum_expansion: i32,
    /// Six modifier slots from offset 0x0E in order of magic, rare, set, unique, 0x30 and 0x32.
    pub(super) mods: [i16; 6],
}

pub(super) struct DropTc {
    pub(super) id: usize,
    pub(super) picks: i32,
    pub(super) nodrop: i32,
    pub(super) chances: [i16; 6],
    pub(super) total_classic: i32,
    pub(super) total_expansion: i32,
    pub(super) entries: &'static [DropEntry],
}

pub(super) struct DropVector {
    pub(super) name: &'static str,
    pub(super) expansion: bool,
    pub(super) seed: (u32, u32),
    pub(super) victim_level: i32,
    pub(super) monster_playercount: i32,
    pub(super) attacker: bool,
    pub(super) owner: bool,
    pub(super) party: i32,
    pub(super) players: i32,
    pub(super) mf: i32,
    pub(super) owner_mf: i32,
    pub(super) gold_bonus: i32,
    pub(super) owner_gold_bonus: i32,
    pub(super) quality: i32,
    pub(super) item_find: bool,
    pub(super) max_items: i32,
    pub(super) ratio: [i32; 16],
    pub(super) gold_amount: i32,
    pub(super) root: usize,
    pub(super) tcs: &'static [DropTc],
    pub(super) calls: &'static [DropCall],
    pub(super) count: u32,
    pub(super) seed_after: (u32, u32),
}

/// The synthetic item rows the vectors run on: `(type, version, level, unique, quest)` per class.
const ITEMS: &[(i32, u16, u8, u8, u8)] = &[(76, 0, 1, 0, 0), (3, 0, 3, 0, 0), (10, 0, 1, 0, 0), (4, 0, 0, 0, 0), (28, 0, 5, 0, 0), (42, 0, 2, 0, 0), (3, 100, 25, 0, 0), (10, 0, 1, 0, 1), (28, 0, 1, 1, 0), (76, 0, 1, 0, 0), (28, 0, 30, 0, 0)];
/// The synthetic item type rows: `(type, normal, magic, rare, throwable)`.
const TYPES: &[(i32, u8, u8, u8, u8)] = &[(3, 0, 0, 1, 0), (4, 1, 0, 0, 0), (10, 0, 1, 1, 0), (28, 0, 0, 1, 0), (42, 0, 0, 1, 1), (76, 1, 0, 0, 0)];
/// The class that stands in for the throwable substitute `lsd `.
const LSD_CLASS: i32 = 9;

fn tables(ratio: &[i32; 16]) -> ItemTables {
    let items = ITEMS
        .iter()
        .enumerate()
        .map(|(class, &(typ, version, level, unique, quest))| {
            let mut row = vec![0u8; super::tables::ITEMS_STRIDE];
            // Distinct codes; the throwable substitute carries `lsd `.
            let code = if class as i32 == LSD_CLASS { 0x2064_736C } else { 0x2030_3061 + class as u32 };
            row[0x80..0x84].copy_from_slice(&code.to_le_bytes());
            row[0xF6..0xF8].copy_from_slice(&version.to_le_bytes());
            row[0xFD] = level;
            row[0x11E..0x120].copy_from_slice(&(typ as i16).to_le_bytes());
            row[0x129] = unique;
            row[0x12A] = quest;
            ItemRow(row)
        })
        .collect();
    let mut types = vec![ItemTypeRow(vec![0u8; super::tables::ITEMTYPES_STRIDE]); 80];
    for &(t, normal, magic, rare, throwable) in TYPES {
        let row = &mut types[t as usize].0;
        row[0x10] = throwable;
        row[0x14] = magic;
        row[0x15] = rare;
        row[0x16] = normal;
    }
    // The vectors use one quality-ratio row; every (class, uber) slot holds it.
    let r = ratio;
    let ratios = (0..4u8)
        .map(|k| ItemRatio {
            unique: [r[0], r[1], r[2]],
            rare: [r[3], r[4], r[5]],
            set: [r[6], r[7], r[8]],
            magic: [r[9], r[10], r[11]],
            hi_quality: [r[12], r[13]],
            normal: [r[14], r[15]],
            version: 0,
            uber: k & 1,
            class_specific: k >> 1,
        })
        .collect();
    ItemTables::synthetic(items, types, ratios)
}

fn treasure(v: &DropVector) -> TreasureClasses {
    let len = v.tcs.iter().map(|t| t.id).max().unwrap_or(0) + 1;
    let mut tcs = TreasureClasses { classes: vec![ParsedTc::default(); len], ..TreasureClasses::default() };
    for t in v.tcs {
        tcs.classes[t.id] = ParsedTc {
            rule: Default::default(),
            group: 0,
            level: 0,
            total_classic: t.total_classic,
            total_expansion: t.total_expansion,
            picks: t.picks,
            nodrop: t.nodrop,
            chances: t.chances,
            entries: t
                .entries
                .iter()
                .map(|e| {
                    let mut mods = [0i16; 6];
                    mods[TcEntry::MAGIC_MOD] = e.mods[0];
                    mods[TcEntry::RARE_MOD] = e.mods[1];
                    mods[TcEntry::SET_MOD] = e.mods[2];
                    mods[TcEntry::UNIQUE_MOD] = e.mods[3];
                    mods[TcEntry::MOD_0X30] = e.mods[4];
                    mods[TcEntry::MOD_0X32] = e.mods[5];
                    TcEntry {
                        cumulative_classic: e.cum_classic,
                        cumulative_expansion: e.cum_expansion,
                        item_class_id: e.item,
                        item_link_node_id: e.link,
                        flags: e.flags,
                        mods,
                    }
                })
                .collect(),
        };
    }
    tcs
}

struct Host<'a> {
    seed: Seed,
    gold_amount: i32,
    /// (class, gold) per created item.
    items: Vec<(i32, i32)>,
    calls: Vec<DropCall>,
    tables: &'a ItemTables,
}

impl DropHost for Host<'_> {
    fn seed(&mut self) -> &mut Seed {
        &mut self.seed
    }
    fn create_item(&mut self, class_id: i32, quality: i32, file_index: i32, drop_flags: i32) -> Option<usize> {
        if class_id < 0 {
            return None;
        }
        let n = self.items.len();
        self.items.push((class_id, self.gold_amount + 7 * n as i32));
        self.calls.push(DropCall::Create { class: class_id, quality, file_index, flags: drop_flags });
        Some(n)
    }
    fn item_is_gold(&self, item: usize) -> bool {
        self.item_type(item) == item_type::GOLD
    }
    fn item_type(&self, item: usize) -> i32 {
        self.tables.item(self.items[item].0).map_or(0, ItemRow::item_type)
    }
    fn item_gold(&self, item: usize) -> i32 {
        self.items[item].1
    }
    fn set_item_gold(&mut self, item: usize, gold: i32) {
        self.items[item].1 = gold;
        self.calls.push(DropCall::SetGold { item, gold });
    }
}

#[test]
fn treasure_class_roll_matches_the_recorded_vectors() {
    let mut failures = Vec::new();
    for v in VECTORS {
        let tables = tables(&v.ratio);
        let tcs = treasure(v);
        let nearby = if !v.attacker || v.party <= 1 { 1 } else { v.party.min(8) };
        let ctx = DropContext {
            expansion: v.expansion,
            difficulty: 0,
            nearby_players: nearby,
            player_count: v.players,
            monster_playercount: Some(v.monster_playercount),
            magic_find: if v.attacker { v.mf + if v.owner { v.owner_mf } else { 0 } } else { 0 },
            gold_bonus: v.attacker.then(|| v.gold_bonus + if v.owner { v.owner_gold_bonus } else { 0 }),
            victim_level: v.victim_level,
            conditions: super::drop::DropConditions { item_find: v.item_find, ..Default::default() },
        };
        let mut host = Host {
            seed: Seed::from_words(v.seed.0, v.seed.1),
            gold_amount: v.gold_amount,
            items: Vec::new(),
            calls: Vec::new(),
            tables: &tables,
        };
        let created = roll_item_to_drop(&tables, &tcs, &mut host, &ctx, v.root, v.quality, v.max_items);
        let expected: Vec<DropCall> = v.calls.iter().copied().filter(|c| !matches!(c, DropCall::Ratio { .. })).collect();
        let seed_after = host.seed.words();
        if host.calls != expected || created.len() as u32 != v.count || seed_after != v.seed_after {
            failures.push(format!(
                "{}: calls {:?} vs {:?}; count {} vs {}; seed {:x?} vs {:x?}",
                v.name,
                host.calls,
                expected,
                created.len(),
                v.count,
                seed_after,
                v.seed_after
            ));
        }
    }
    assert!(failures.is_empty(), "{} of {} vectors differ:\n{}", failures.len(), VECTORS.len(), failures.join("\n"));
}
