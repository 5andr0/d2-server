//! Register the empty treasure class at index zero, then add level-banded item types before parsing
//! explicit treasure class rows. Duplicate names and item codes resolve to their first entry.

use std::io;

use super::tables::{ItemTables, TreasureClassExRow, c_str};
use crate::preset_resources::table_records;

pub(crate) mod native;

pub(super) const NATIVE_TC_MEMBER: &str = r"data\global\excel\treasureclassex_ext.bin";
const NATIVE_TC_STRIDE: usize = 0x154;
const NATIVE_NAME_BYTES: usize = 64;

pub(crate) const TC_UNIQUE_FLAG: u8 = 0x01;
pub(crate) const TC_SET_FLAG: u8 = 0x02;
pub(crate) const TC_MONSTER: u8 = 0x04;
pub(crate) const TC_EXPANSION: u8 = 0x10;
pub(crate) const TC_UNIQUE: u8 = 0x11;
pub(crate) const TC_SET: u8 = 0x12;

/// One parsed treasure class entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TcEntry {
    pub(crate) cumulative_classic: i32,
    pub(crate) cumulative_expansion: i32,
    pub(crate) item_class_id: i16,
    pub(crate) item_link_node_id: i16,
    pub(crate) flags: u8,
    /// Modifiers in unique, set, rare, magic, 0x30 and 0x32 order.
    pub(crate) mods: [i16; 6],
}

impl TcEntry {
    pub(crate) const UNIQUE_MOD: usize = 0;
    pub(crate) const SET_MOD: usize = 1;
    pub(crate) const RARE_MOD: usize = 2;
    pub(crate) const MAGIC_MOD: usize = 3;
    pub(crate) const MOD_0X30: usize = 4;
    pub(crate) const MOD_0X32: usize = 5;
}

/// A parsed treasure class with weighted entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParsedTc {
    pub(crate) rule: native::Rule,
    pub(crate) group: i16,
    pub(crate) level: i16,
    pub(crate) total_classic: i32,
    pub(crate) total_expansion: i32,
    /// Number of picks.
    pub(crate) picks: i32,
    pub(crate) nodrop: i32,
    /// Modifiers in magic, rare, set, unique, 0x30 and 0x32 order.
    pub(crate) chances: [i16; 6],
    pub(crate) entries: Vec<TcEntry>,
}

impl ParsedTc {
    pub(crate) const MAGIC: usize = 0;
    pub(crate) const RARE: usize = 1;
    pub(crate) const SET: usize = 2;
    pub(crate) const UNIQUE: usize = 3;

    /// Append a parsed treasure class entry.
    fn add_entry(&mut self) -> usize {
        self.entries.push(TcEntry {
            cumulative_classic: self.total_classic,
            cumulative_expansion: self.total_expansion,
            ..TcEntry::default()
        });
        self.entries.len() - 1
    }

    /// Adjust rarity weights.
    fn adjust_rarities(&mut self, index: usize, rarity: i32, expansion_only: bool) {
        let last = index + 1 == self.entries.len();
        let next_exp = if last { self.total_expansion } else { self.entries[index + 1].cumulative_expansion };
        let current = next_exp.wrapping_sub(self.entries[index].cumulative_expansion);
        if current != rarity {
            let delta = rarity.wrapping_sub(current);
            self.total_expansion = self.total_expansion.wrapping_add(delta);
            for entry in &mut self.entries[index + 1..] {
                entry.cumulative_expansion = entry.cumulative_expansion.wrapping_add(delta);
            }
        }
        if expansion_only {
            return;
        }
        let next_classic = if last { self.total_classic } else { self.entries[index + 1].cumulative_classic };
        let current = next_classic.wrapping_sub(self.entries[index].cumulative_classic);
        if current == rarity {
            return;
        }
        let delta = rarity.wrapping_sub(current);
        self.total_classic = self.total_classic.wrapping_add(delta);
        for entry in &mut self.entries[index + 1..] {
            entry.cumulative_classic = entry.cumulative_classic.wrapping_add(delta);
        }
    }
}

/// Classic lookups reserve a byte for termination in a 32-byte buffer.
#[derive(Clone, Debug, Default)]
pub(crate) struct NameLink {
    names: Vec<Vec<u8>>,
    native: bool,
}

impl NameLink {
    fn key<'a>(&self, name: &'a [u8]) -> &'a [u8] {
        let name = if self.native { name } else { &name[..name.len().min(31)] };
        &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())]
    }

    pub(crate) fn push(&mut self, name: &[u8]) -> i32 {
        self.names.push(self.key(name).to_vec());
        (self.names.len() - 1) as i32
    }

    /// First registered record matching the name, or -1.
    pub(crate) fn find(&self, name: &[u8]) -> i32 {
        let key = self.key(name);
        self.names.iter().position(|n| n.eq_ignore_ascii_case(key)).map_or(-1, |i| i as i32)
    }
}

/// All parsed treasure classes with their name link.
#[derive(Clone, Debug, Default)]
pub(crate) struct TreasureClasses {
    pub(crate) classes: Vec<ParsedTc>,
    pub(crate) link: NameLink,
    /// Number of automatic item type classes.
    pub(crate) auto_type_count: i16,
    pub(crate) native_monsters: Option<native::MonsterTreasure>,
}

/// Pad codes to four characters with spaces.
fn code_dword(code: &[u8]) -> u32 {
    let mut bytes = [b' '; 4];
    for (slot, &b) in bytes.iter_mut().zip(code.iter().take_while(|&&b| b != 0)) {
        *slot = b;
    }
    u32::from_le_bytes(bytes)
}

/// `atoi` on the leading part of a modifier value.
fn atoi(text: &[u8]) -> i32 {
    let mut i = 0;
    while i < text.len() && matches!(text[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C) {
        i += 1;
    }
    let mut negative = false;
    if i < text.len() && (text[i] == b'-' || text[i] == b'+') {
        negative = text[i] == b'-';
        i += 1;
    }
    let mut value: i32 = 0;
    while i < text.len() && text[i].is_ascii_digit() {
        value = value.wrapping_mul(10).wrapping_add(i32::from(text[i] - b'0'));
        i += 1;
    }
    if negative { value.wrapping_neg() } else { value }
}

impl TreasureClasses {
    pub(crate) fn build(tables: &ItemTables) -> Self {
        Self::build_with_link(tables, NameLink::default())
    }

    /// The main records retain their classic layout. Restore the full names
    /// before parsing any entries so nested references use the same keys as
    /// the monster and superunique tables.
    pub(super) fn build_native(tables: &mut ItemTables, extension: &[u8]) -> io::Result<Self> {
        let (count, records) = table_records(extension, NATIVE_TC_MEMBER, NATIVE_TC_STRIDE)?;
        if count as usize != tables.treasure_ex.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{NATIVE_TC_MEMBER} has {count} rows for {} treasure classes", tables.treasure_ex.len()),
            ));
        }
        // ID zero is reserved. Every eligible item type adds 32 classes,
        // followed by the explicit classes, all referenced through i16 IDs.
        let auto = tables.types.iter().filter(|row| row.treasure_class()).count();
        let last = auto.checked_mul(32).and_then(|n| n.checked_add(tables.treasure_ex.len()));
        if last.is_none_or(|id| id > i16::MAX as usize) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "native treasure class ID exceeds i16"));
        }
        let extensions = records.chunks_exact(NATIVE_TC_STRIDE);
        for (index, (row, ext)) in tables.treasure_ex.iter_mut().zip(extensions.clone()).enumerate() {
            let name = c_str(ext, 0, NATIVE_NAME_BYTES);
            if name.len() == NATIVE_NAME_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{NATIVE_TC_MEMBER} row {index} has an unterminated name"),
                ));
            }
            row.name = name.to_vec();
        }
        let mut tcs = Self::build_with_link(tables, NameLink { native: true, ..NameLink::default() });
        for (tc, ext) in tcs.classes[1 + auto * 32..].iter_mut().zip(extensions) {
            tc.rule = native::Rule::parse(ext);
        }
        Ok(tcs)
    }

    fn build_with_link(tables: &ItemTables, link: NameLink) -> Self {
        let mut tcs = Self { link, ..Self::default() };
        tcs.generate_auto_item_type_classes(tables);
        for row in &tables.treasure_ex {
            // Native lookups allocate an ID for every row, even an unnamed one.
            if !tcs.link.native && row.name.is_empty() {
                break;
            }
            tcs.add_treasure_class_ex(tables, row);
        }
        tcs
    }

    fn extend(&mut self, name: &[u8]) -> usize {
        self.link.push(name);
        self.classes.push(ParsedTc::default());
        self.classes.len() - 1
    }

    /// Generate level-banded treasure classes for eligible item types.
    fn generate_auto_item_type_classes(&mut self, tables: &ItemTables) {
        self.extend(b"");
        for (record, row) in tables.types.iter().enumerate() {
            if !row.treasure_class() {
                continue;
            }
            self.auto_type_count = self.auto_type_count.wrapping_add(1);
            // Spaces terminate the type code during lookup.
            let code = row.code();
            let mut code_text = Vec::new();
            for b in code {
                if b == b' ' || b == 0 {
                    break;
                }
                code_text.push(b);
            }
            for level in (3..=0x60).step_by(3) {
                let mut name = code_text.clone();
                name.extend_from_slice(level.to_string().as_bytes());
                let tc = self.extend(&name);
                let class = &mut self.classes[tc];
                class.picks = 1;
                class.group = 0;
                class.level = (level - 3) as i16;
                for (index, item) in tables.items.iter().enumerate() {
                    if item.quest() || !item.spawnable() || (self.link.native && item.native_rarity() == 0) {
                        continue;
                    }
                    let class_id = index as i32;
                    if !tables.class_is(class_id, record as i32) {
                        continue;
                    }
                    if record != 38 && tables.class_is(class_id, super::tables::item_type::MISSILE_POTION) {
                        continue;
                    }
                    let lvl = i32::from(item.level());
                    if !(lvl > level - 3 && lvl <= level) {
                        continue;
                    }
                    let Some(type_row) = tables.item_type_row(item.item_type()) else { continue };
                    let rarity = if type_row.rarity() > 1 { i32::from(type_row.rarity()) } else { 1 };
                    let class = &mut self.classes[tc];
                    let entry = class.add_entry();
                    class.entries[entry].item_class_id = index as i16;
                    let expansion = item.version() >= 100;
                    if expansion {
                        class.entries[entry].flags |= TC_EXPANSION;
                    }
                    class.adjust_rarities(entry, rarity, expansion);
                }
            }
        }
    }

    /// Parse one extended treasure class row.
    fn add_treasure_class_ex(&mut self, tables: &ItemTables, row: &TreasureClassExRow) {
        let tc = self.extend(&row.name);
        let auto = self.auto_type_count;
        let class = &mut self.classes[tc];
        if row.group != 0 {
            class.group = row.group.wrapping_add(auto);
        }
        class.level = row.level;
        class.picks = if row.picks == 0 { 1 } else { row.picks };
        class.nodrop = row.nodrop;
        class.chances = row.chances;
        for (item, prob) in &row.items {
            if item.is_empty() {
                break;
            }
            self.parse_entry(tables, tc, *prob, item);
        }
    }

    /// Resolve one treasure class entry.
    fn parse_entry(&mut self, tables: &ItemTables, tc: usize, prob: i32, text: &[u8]) {
        if prob <= 0 {
            return;
        }
        let mut text = text;
        if text.first() == Some(&b'"') {
            text = &text[1..];
        }
        // Every quote becomes a terminator.
        let end = text.iter().position(|&b| b == b'"').unwrap_or(text.len());
        let text = &text[..end];
        let (code, mut rest) = match text.iter().position(|&b| b == b',') {
            Some(comma) => (&text[..comma], Some(&text[comma + 1..])),
            None => (text, None),
        };

        let mut resolved: Option<(usize, bool)> = None;
        if code.len() <= 4 {
            if let Some(class_id) = tables.class_from_code(code_dword(code)) {
                let item = tables.item(class_id).expect("item row");
                let class = &mut self.classes[tc];
                let entry = class.add_entry();
                class.entries[entry].item_class_id = class_id as i16;
                let expansion = item.version() >= 100;
                if expansion {
                    class.entries[entry].flags |= TC_EXPANSION;
                }
                resolved = Some((entry, expansion));
            }
        }
        if resolved.is_none() {
            let node = self.link.find(code);
            if node > 0 {
                let classic_total = self.classes[node as usize].total_classic;
                let class = &mut self.classes[tc];
                let entry = class.add_entry();
                class.entries[entry].flags |= TC_MONSTER;
                class.entries[entry].item_class_id = node as i16;
                if classic_total == 0 {
                    class.entries[entry].flags |= TC_EXPANSION;
                }
                resolved = Some((entry, classic_total == 0));
            } else {
                let key = self.link.key(code);
                let matches = |name: &[u8]| self.link.key(name).eq_ignore_ascii_case(key);
                let unique = tables.uniques.iter().position(|u| matches(&u.name));
                let (node, flags, item_code) = match unique {
                    Some(node) if node > 0 || self.link.native => (node, TC_UNIQUE, tables.uniques[node].code),
                    _ => {
                        let Some(node) = tables.sets.iter().position(|s| matches(&s.name)) else {
                            return;
                        };
                        (node, TC_SET, tables.sets[node].code)
                    }
                };
                // Unknown item codes map to zero.
                let class_id = tables.class_from_code(item_code).unwrap_or(0);
                let class = &mut self.classes[tc];
                let entry = class.add_entry();
                class.entries[entry].flags |= flags;
                class.entries[entry].item_link_node_id = node as i16;
                class.entries[entry].item_class_id = class_id as i16;
                resolved = Some((entry, true));
            }
        }
        let Some((entry, expansion_only)) = resolved else { return };
        let class = &mut self.classes[tc];
        class.adjust_rarities(entry, prob, expansion_only);

        // Trailing `key=value` modifiers, comma separated.
        while let Some(cursor) = rest {
            let Some(eq) = cursor.iter().position(|&b| b == b'=') else { return };
            let key = &cursor[..eq];
            let value_and_rest = &cursor[eq + 1..];
            let (value, next) = match value_and_rest.iter().position(|&b| b == b',') {
                Some(comma) => (&value_and_rest[..comma], Some(&value_and_rest[comma + 1..])),
                None => (value_and_rest, None),
            };
            let value = atoi(value) as i16;
            let entry = &mut class.entries[entry];
            match key {
                b"mul" | b"ma" | b"mg" => entry.item_link_node_id = value,
                b"cu" => entry.mods[TcEntry::UNIQUE_MOD] = value,
                b"cs" => entry.mods[TcEntry::SET_MOD] = value,
                b"cr" => entry.mods[TcEntry::RARE_MOD] = value,
                b"cm" => entry.mods[TcEntry::MAGIC_MOD] = value,
                b"ce" => entry.mods[TcEntry::MOD_0X30] = value,
                b"cg" => entry.mods[TcEntry::MOD_0X32] = value,
                _ => return,
            }
            rest = next;
        }
    }

    /// Choose the appropriate treasure class for the level.
    pub(crate) fn by_level(&self, id: u16, level: i32) -> Option<usize> {
        let id = usize::from(id);
        if id == 0 || id >= self.classes.len() {
            return None;
        }
        let mut best = id;
        let group = self.classes[id].group;
        if level > 0 && group != 0 {
            let mut next = id + 1;
            while next < self.classes.len() && self.classes[next].group == group {
                if i32::from(self.classes[next].level) > level {
                    break;
                }
                best = next;
                next += 1;
            }
        }
        Some(best)
    }

    pub(crate) fn find(&self, name: &str) -> Option<usize> {
        usize::try_from(self.link.find(name.as_bytes())).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::tables::{ITEMS_STRIDE, ITEMTYPES_STRIDE, ItemRow, ItemTypeRow, NamedItem, UNIQUEITEMS_STRIDE};

    fn row(name: &str) -> TreasureClassExRow {
        TreasureClassExRow {
            name: name.as_bytes().iter().take(31).copied().collect(),
            picks: 1,
            group: 0,
            level: 0,
            chances: [0; 6],
            nodrop: 0,
            items: Vec::new(),
        }
    }

    fn extension(names: &[&str]) -> Vec<u8> {
        let mut bytes = (names.len() as u32).to_le_bytes().to_vec();
        for name in names {
            let mut record = [0; NATIVE_TC_STRIDE];
            record[..name.len()].copy_from_slice(name.as_bytes());
            bytes.extend_from_slice(&record);
        }
        bytes
    }

    #[test]
    fn native_auto_classes_use_base_rarity_as_a_gate_and_type_rarity_as_weight() {
        let empty = ItemTypeRow(vec![0; ITEMTYPES_STRIDE]);
        let mut ty = empty.clone();
        ty.0[..4].copy_from_slice(b"test");
        ty.0[0x1D] = 1;
        ty.0[0x1E] = 5;
        let mut item = ItemRow(vec![0; ITEMS_STRIDE]);
        item.0[0xFD] = 1;
        item.0[0x11E] = 1;
        item.0[0x133] = 1;
        let mut tables = ItemTables::synthetic(vec![item; 3], vec![empty, ty], vec![]);
        tables.items[1].0[0x1A6..].copy_from_slice(&256u16.to_le_bytes());
        tables.items[2].0[0x1A6] = 1;
        tables.items[2].0[0x133] = 0;
        tables.uniques.push(NamedItem { name: b"first unique".to_vec(), code: 0, row: vec![0; UNIQUEITEMS_STRIDE] });
        let mut named = row("named");
        named.items.push((b"first unique".to_vec(), 1));
        tables.treasure_ex.push(named);
        let legacy = TreasureClasses::build(&tables);
        assert_eq!(legacy.classes[legacy.find("test3").unwrap()].entries.len(), 2);
        let native = TreasureClasses::build_native(&mut tables, &extension(&["named"])).unwrap();
        let auto = &native.classes[native.find("test3").unwrap()];
        assert_eq!((auto.entries.len(), auto.entries[0].item_class_id, auto.total_expansion), (1, 1, 5));
        let entry = native.classes[native.find("named").unwrap()].entries[0];
        assert_eq!((entry.flags, entry.item_link_node_id), (TC_UNIQUE, 0));
    }

    #[test]
    fn native_treasure_rejected_children_skip_draws_and_preserve_siblings() {
        use crate::item::drop::{DropConditions, VictimKind};
        use crate::item::ground::{DropGame, Loot, LootData, Victim};
        use crate::seed::Seed;
        use std::sync::Arc;

        let mut tables = ItemTables::synthetic(vec![], vec![], vec![]);
        let mut parent = row("parent");
        parent.picks = -2;
        parent.items = vec![(b"child".to_vec(), 1), (b"sibling".to_vec(), 1)];
        tables.treasure_ex = vec![row("child"), row("sibling"), parent];
        let mut ext = extension(&["child", "sibling", "parent"]);
        let predicate = b"cond('Desecrated')";
        ext[4 + 0x40..4 + 0x40 + predicate.len()].copy_from_slice(predicate);
        let mut tcs = TreasureClasses::build_native(&mut tables, &ext).unwrap();
        for tc in &mut tcs.classes[1..3] {
            tc.total_expansion = 1;
            tc.entries.push(TcEntry { item_class_id: -1, ..Default::default() });
        }
        let mut data = LootData::new(tables);
        data.tcs = tcs;
        let mut loot = Loot::new(Arc::new(data), 77);
        let mut map = crate::item::drop_spot::open_area(1, (0, 0), 40);
        let game = DropGame { expansion: true, difficulty: 2, player_count: 1, party_in_level: 1, closed_non_ladder: false };
        let mut victim = Victim {
            class_id: 0, level: 50, pos: (20, 20), room: Some(1), monstats_flags: [0; 4],
            treasure: [[3, 0, 0, 0]; 3], tc_quest_id: 0, tc_quest_cp: 0, kind: VictimKind::Normal,
            playercount: Some(1), object: false,
        };
        for (root, desecrated, draws) in [(1, false, 0), (3, false, 1), (3, true, 2)] {
            victim.treasure[2][0] = root;
            let conditions = DropConditions { item_find: true, desecrated, ..Default::default() };
            let mut seed = Seed::from_words(0, 129);
            let mut expected = seed.clone();
            for _ in 0..draws {
                expected.draw();
            }
            loot.decide_drops_with(&mut map, &game, &victim, None, &mut seed, conditions);
            assert_eq!(seed.words(), expected.words());
        }
    }

    #[test]
    fn native_treasure_suffixes_select_distinct_nested_classes() {
        let prefix = "A".repeat(31);
        let first = format!("{prefix} alpha");
        let second = format!("{prefix} bravo");
        let mut tables = ItemTables::synthetic(vec![], vec![], vec![]);
        let mut parent = row("parent");
        parent.items = vec![(first.as_bytes().to_vec(), 2), (second.to_ascii_lowercase().into_bytes(), 3)];
        tables.treasure_ex = vec![row(&first), row(&second), parent];

        let classic = TreasureClasses::build(&tables);
        assert_eq!(classic.find(&second), Some(1));
        assert_eq!(classic.classes[3].entries[1].item_class_id, 1);

        let names = extension(&[&first, &second, "parent"]);
        let native = TreasureClasses::build_native(&mut tables, &names).unwrap();
        assert_eq!(native.find(&prefix), None);
        assert_eq!(native.find(&first), Some(1));
        assert_eq!(native.find(&second.to_ascii_uppercase()), Some(2));
        let entries = &native.classes[3].entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].item_class_id, 1);
        assert_eq!(entries[1].item_class_id, 2);
        assert_ne!(entries[1].flags & TC_MONSTER, 0);
    }

    #[test]
    fn native_treasure_rows_keep_ids_across_empty_names_and_validate_extensions() {
        let mut tables = ItemTables::synthetic(vec![], vec![], vec![]);
        tables.treasure_ex = vec![row(""), row("next")];
        assert_eq!(TreasureClasses::build(&tables).find("next"), None);
        let short = extension(&["next"]);
        let error = TreasureClasses::build_native(&mut tables, &short).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let unterminated = extension(&[&"a".repeat(NATIVE_NAME_BYTES), "next"]);
        let error = TreasureClasses::build_native(&mut tables, &unterminated).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let native = TreasureClasses::build_native(&mut tables, &extension(&["", "next"])).unwrap();
        assert_eq!(native.find("next"), Some(2));
    }

    #[test]
    fn native_treasure_id_limit_includes_generated_classes() {
        let mut tables = ItemTables::synthetic(vec![], vec![], vec![]);
        let mut ty = ItemTypeRow(vec![0; 0xe4]);
        ty.0[0x1d] = 1;
        tables.types = vec![ty; 1024];
        tables.treasure_ex = vec![row("next")];
        let error = TreasureClasses::build_native(&mut tables, &extension(&["next"])).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
