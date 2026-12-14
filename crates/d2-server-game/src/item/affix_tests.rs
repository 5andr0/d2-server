//! Compare seeded affix rolls with expected results on installed tables. Decode the generated items
//! independently in both save and network formats.

use std::env;
use std::path::PathBuf;

use super::affix::ModList;
use super::affix_vectors::{MEMBERS_FNV, VECTORS};
use super::generate::{GenContext, Item, ItemUnits, apply_quality_and_affixes, flag};
use super::ground::LootData;
use super::serialize::serialize_item_save;
use super::tables as tbl;
use crate::seed::Seed;

/// The table members the vectors depend on, in checksum order.
const MEMBERS: [&str; 17] = [
    tbl::WEAPONS_MEMBER,
    tbl::ARMOR_MEMBER,
    tbl::MISC_MEMBER,
    tbl::ITEMTYPES_MEMBER,
    tbl::MAGICSUFFIX_MEMBER,
    tbl::MAGICPREFIX_MEMBER,
    tbl::AUTOMAGIC_MEMBER,
    tbl::RARESUFFIX_MEMBER,
    tbl::RAREPREFIX_MEMBER,
    tbl::PROPERTIES_MEMBER,
    tbl::QUALITYITEMS_MEMBER,
    tbl::LOWQUALITYITEMS_MEMBER,
    tbl::BOOKS_MEMBER,
    tbl::SKILLS_MEMBER,
    tbl::ITEMSTATCOST_MEMBER,
    tbl::UNIQUEITEMS_MEMBER,
    tbl::SETITEMS_MEMBER,
];

pub(super) struct AffixList {
    pub(super) state: u16,
    pub(super) flags: u32,
    pub(super) stats: &'static [(u32, i32)],
}

pub(super) struct AffixVector {
    pub(super) name: &'static str,
    pub(super) code: [u8; 4],
    pub(super) quality: i32,
    pub(super) file_index: i32,
    pub(super) ctx_flags: u32,
    pub(super) item_level: i32,
    pub(super) difficulty: u8,
    pub(super) item_seed: (u32, u32),
    pub(super) mod_seed: u32,
    /// Base stats before the call, `(stat << 16 | layer, value)`.
    pub(super) base: &'static [(u32, i32)],
    /// Unique-spawn words set before the call, `(index, bits)`.
    pub(super) spawned: &'static [(usize, u32)],
    pub(super) ret: i32,
    pub(super) out_quality: i32,
    pub(super) out_file_index: i32,
    pub(super) out_flags: u32,
    pub(super) prefixes: [u16; 3],
    pub(super) suffixes: [u16; 3],
    pub(super) rare: (u16, u16),
    pub(super) auto_magic: u16,
    pub(super) item_seed_after: (u32, u32),
    pub(super) mod_seed_after: u32,
    pub(super) base_after: &'static [(u32, i32)],
    pub(super) lists: &'static [AffixList],
    pub(super) spawned_after: &'static [(usize, u32)],
}

fn archives() -> Option<crate::data_source::DataSource> {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA")?);
    Some(crate::data_source::DataSource::open_legacy(&root, true).expect("open the installed archives"))
}

fn member(archives: &mut crate::data_source::DataSource, name: &str) -> Vec<u8> {
    archives.read(name).expect(name).expect(name).bytes
}

fn fnv(members: &[Vec<u8>]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for m in members {
        for &b in m {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    }
    h
}

/// Writes the vectors' input table members to `D2_AFFIX_DUMP`, for regenerating the vectors.
#[test]
#[ignore = "table dump: set D2_SERVER_TEST_DATA and D2_AFFIX_DUMP"]
fn dump_affix_table_members() {
    let Some(dir) = env::var_os("D2_AFFIX_DUMP") else { return };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut archives = archives().expect("D2_SERVER_TEST_DATA");
    for name in MEMBERS.iter().chain(&[tbl::ITEMSCODE_MEMBER, tbl::STATES_MEMBER, tbl::CHARSTATS_MEMBER]) {
        let file = name.rsplit('\\').next().unwrap();
        std::fs::write(dir.join(file), member(&mut archives, name)).unwrap();
    }
}

struct Units(Vec<u32>);

impl ItemUnits for Units {
    fn create_item_unit(&mut self) -> (u32, Seed, Seed) {
        unreachable!()
    }
    fn unique_spawn(&mut self) -> Option<&mut [u32]> {
        Some(&mut self.0)
    }
}

fn nonzero(stats: impl Iterator<Item = (u32, i32)>) -> Vec<(u32, i32)> {
    let mut v: Vec<(u32, i32)> = stats.filter(|e| e.1 != 0).collect();
    v.sort_unstable();
    v
}

fn item_for(data: &LootData, v: &AffixVector) -> Item {
    let tables = &data.tables;
    let class = (0..tables.items.len())
        .find(|&c| tables.items[c].code_bytes() == v.code)
        .unwrap_or_else(|| panic!("{}: no item {:?}", v.name, v.code)) as i32;
    let row = tables.item(class).unwrap();
    let mut stats = std::collections::BTreeMap::new();
    for &(k, value) in v.base {
        assert_eq!(k & 0xFFFF, 0, "{}: layered base stat", v.name);
        stats.insert(k >> 16, value);
    }
    Item {
        guid: 1,
        class_id: class,
        code: row.code(),
        item_type: row.item_type(),
        quality: 0,
        file_index: 0,
        item_level: v.item_level,
        version: 0x65,
        flags: flag::IDENTIFIED | flag::SERVER | flag::NEW,
        mode: 3,
        page: 0xFF,
        previous_page: 0,
        body_loc: 0,
        pos: (0, 0),
        seed: Seed::from_words(0x1111, 0x2222),
        item_seed: Seed::from_words(v.item_seed.0, v.item_seed.1),
        init_seed: 0x1111,
        mod_seed: v.mod_seed,
        stats,
        variant: 0,
        prefixes: [0; 3],
        suffixes: [0; 3],
        rare_prefix: 0,
        rare_suffix: 0,
        auto_magic: 0,
        mods: Vec::new(),
        action_stamp: 0,
        unported: Vec::new(),
        socketed: Vec::new(),
        native: None,
        named: Default::default(),
    }
}

fn spawn_words(words: &[(usize, u32)]) -> Vec<u32> {
    let mut bits = vec![0u32; 0x81];
    for &(i, w) in words {
        bits[i] = w;
    }
    bits
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_quality_and_affixes_match_the_recorded_vectors() {
    let mut archives = archives().expect("set D2_SERVER_TEST_DATA");
    let members: Vec<Vec<u8>> = MEMBERS.iter().map(|m| member(&mut archives, m)).collect();
    assert_eq!(fnv(&members), MEMBERS_FNV, "the installed tables differ from the recorded ones: regenerate affix_vectors.rs");
    let data = LootData::load(&mut archives).unwrap();
    let save_tables = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let mut failures = Vec::new();
    let mut decoded = 0;
    for v in VECTORS {
        let mut item = item_for(&data, v);
        let ctx = GenContext {
            class_id: item.class_id,
            quality: v.quality,
            file_index: v.file_index,
            flags: v.ctx_flags,
            item_level: v.item_level,
            pos: (0, 0),
            item_format: 0x65,
            expansion: true,
            difficulty: v.difficulty,
            closed_non_ladder: false,
            source_class: None,
            source_is_player: false,
        };
        let mut units = Units(spawn_words(v.spawned));
        let ret = apply_quality_and_affixes(&data.tables, &mut item, &ctx, &mut units);
        let lists: Vec<ModList> = item.mods.iter().map(|l| ModList { state: l.state, flags: l.flags, stats: nonzero(l.stats.iter().copied()) }).collect();
        let expected_lists: Vec<ModList> =
            v.lists.iter().map(|l| ModList { state: l.state, flags: l.flags, stats: nonzero(l.stats.iter().copied()) }).collect();
        let base = nonzero(item.stats.iter().map(|(&k, &value)| (k << 16, value)));
        let expected_base = nonzero(v.base_after.iter().copied());
        let mut diffs = Vec::new();
        let mut check = |what: &str, ok: bool, got: String, want: String| {
            if !ok {
                diffs.push(format!("{what}: {got} vs {want}"));
            }
        };
        check("ret", i32::from(ret) == v.ret, format!("{ret}"), format!("{}", v.ret));
        check("quality", item.quality == v.out_quality, format!("{}", item.quality), format!("{}", v.out_quality));
        check("file index", item.file_index == v.out_file_index, format!("{}", item.file_index), format!("{}", v.out_file_index));
        check("flags", item.flags == v.out_flags, format!("{:#x}", item.flags), format!("{:#x}", v.out_flags));
        check("prefixes", item.prefixes == v.prefixes, format!("{:?}", item.prefixes), format!("{:?}", v.prefixes));
        check("suffixes", item.suffixes == v.suffixes, format!("{:?}", item.suffixes), format!("{:?}", v.suffixes));
        check(
            "rare",
            (item.rare_prefix, item.rare_suffix) == v.rare,
            format!("{:?}", (item.rare_prefix, item.rare_suffix)),
            format!("{:?}", v.rare),
        );
        check("auto", item.auto_magic == v.auto_magic, format!("{}", item.auto_magic), format!("{}", v.auto_magic));
        check("item seed", item.item_seed.words() == v.item_seed_after, format!("{:x?}", item.item_seed.words()), format!("{:x?}", v.item_seed_after));
        check("mod seed", item.mod_seed == v.mod_seed_after, format!("{:#x}", item.mod_seed), format!("{:#x}", v.mod_seed_after));
        check("base", base == expected_base, format!("{base:?}"), format!("{expected_base:?}"));
        check("lists", lists == expected_lists, format!("{lists:?}"), format!("{expected_lists:?}"));
        let spawned = units.0;
        let want = spawn_words(v.spawned_after);
        check("unique spawn", spawned == want, String::new(), String::new());
        if ret && item.unported.is_empty() {
            match check_save_form(&data, save_tables.item_save_tables(), &item) {
                Ok(()) => decoded += 1,
                Err(e) => diffs.push(format!("save form: {e}")),
            }
        }
        if !diffs.is_empty() {
            failures.push(format!("{} (unported {:?}):\n  {}", v.name, item.unported, diffs.join("\n  ")));
        }
    }
    assert!(failures.is_empty(), "{} of {} vectors differ:\n{}", failures.len(), VECTORS.len(), failures.join("\n"));
    assert!(decoded * 10 >= VECTORS.len() * 9, "only {decoded} of {} items reached the save-form decode", VECTORS.len());
}

/// Compare the decoded save header, quality fields and modifier lists with the generated item.
fn check_save_form(data: &LootData, save_tables: &d2_save::item_save::ItemSaveTables, item: &Item) -> Result<(), String> {
    use d2_items::item_codec::{Quality, read_item};
    let tables = &data.tables;
    let bytes = serialize_item_save(tables, item).ok_or("not serialized")?;
    let mut pos = 0;
    let decoded = read_item(&bytes, &mut pos, save_tables)?;
    if pos != bytes.len() {
        return Err(format!("{pos} of {} bytes read", bytes.len()));
    }
    let want_flags = item.flags & 0xFFF7_FFFF | flag::SAVED;
    if decoded.flags & !flag::COMPACT != want_flags {
        return Err(format!("flags {:#x} vs {want_flags:#x}", decoded.flags));
    }
    let compact = tables.item(item.class_id).is_some_and(|r| r.compact_save());
    let Some(ext) = decoded.ext else {
        // Compact items carry no quality or stat data.
        return if compact { Ok(()) } else { Err("no complex data".into()) };
    };
    if compact {
        return Err("complex data on a compact item".into());
    }
    if ext.quality.number() != item.quality as u32 || ext.ilvl != item.item_level.clamp(1, 99) as u32 {
        return Err(format!("header {:?} ilvl {}", ext.quality, ext.ilvl));
    }
    let affix = &tables.affix;
    let rel = |id: u16, start: usize| if i32::from(id) > start as i32 { u32::from(id) - start as u32 } else { u32::from(id) };
    let quality_ok = match &ext.quality {
        Quality::Magic { prefix, suffix } => *prefix == rel(item.prefixes[0], affix.prefix_start) && *suffix == u32::from(item.suffixes[0]),
        Quality::Rare { name1, name2, affixes } => {
            let want: Vec<Option<u32>> = (0..3)
                .flat_map(|k| {
                    [
                        (item.prefixes[k] != 0).then(|| rel(item.prefixes[k], affix.prefix_start)),
                        (item.suffixes[k] != 0).then(|| u32::from(item.suffixes[k])),
                    ]
                })
                .collect();
            *name1 == u32::from(item.rare_prefix) && *name2 == u32::from(item.rare_suffix) && affixes.as_slice() == want.as_slice()
        }
        Quality::Set(index) | Quality::Unique(index) => *index == (item.file_index as u32 & 0xFFF),
        Quality::Low(index) | Quality::Superior(index) => *index == (item.file_index as u32 & 7),
        _ => true,
    };
    if !quality_ok {
        return Err(format!(
            "quality {:?} vs prefixes {:?} suffixes {:?} rare {:?} file {}",
            ext.quality,
            item.prefixes,
            item.suffixes,
            (item.rare_prefix, item.rare_suffix),
            item.file_index
        ));
    }
    let auto = (item.auto_magic != 0).then(|| rel(item.auto_magic, affix.automagic_start));
    if ext.auto_affix != auto {
        return Err(format!("auto {:?} vs {auto:?}", ext.auto_affix));
    }
    // The first list is the item's own modifier list (state 0, flags 0x40); set lists follow.
    let own = item.mods.iter().find(|l| l.state == 0 && l.flags & 0x2000 == 0);
    let Some(got) = ext.lists.first() else {
        return Err("no stat list".into());
    };
    let mut got_map = std::collections::BTreeMap::new();
    for st in got {
        if st.value != 0 {
            got_map.insert((st.id << 16) | st.param, st.value);
        }
    }
    let mut want_map = std::collections::BTreeMap::new();
    for &(key, value) in own.map_or(&[][..], |l| l.stats.as_slice()) {
        let id = key >> 16;
        let Some(save) = tables.stat_save.get(id as usize) else { continue };
        // Shift values by ValShift. Stat 326 writes only its ID.
        let v = value >> (save.val_shift & 31);
        if save.save_bits == 0 || id == 326 || v == 0 {
            continue;
        }
        let param = if save.save_param_bits > 0 { key & 0xFFFF } else { 0 };
        want_map.insert((id << 16) | param, i64::from(v));
    }
    if got_map != want_map {
        return Err(format!("list {got_map:x?} vs {want_map:x?}"));
    }
    Ok(())
}

/// Keep generated items that completed all quality and affix steps.
pub(crate) fn generated_items(data: &LootData) -> Vec<Item> {
    let mut out = Vec::new();
    for v in VECTORS {
        let mut item = item_for(data, v);
        let ctx = GenContext {
            class_id: item.class_id,
            quality: v.quality,
            file_index: v.file_index,
            flags: v.ctx_flags,
            item_level: v.item_level,
            pos: (0, 0),
            item_format: 0x65,
            expansion: true,
            difficulty: v.difficulty,
            closed_non_ladder: false,
            source_class: None,
            source_is_player: false,
        };
        let mut units = Units(spawn_words(v.spawned));
        if apply_quality_and_affixes(&data.tables, &mut item, &ctx, &mut units) && item.unported.is_empty() {
            item.flags &= !flag::NEW;
            out.push(item);
        }
    }
    out
}

/// Place every generated quality across storage, equipment and the cursor in save order. Include a
/// socketed item with a chipped amethyst.
pub(crate) fn every_placement_fixture(data: &LootData) -> Vec<Item> {
    use super::generate::mode;
    use super::tables::item_type;

    let tables = &data.tables;
    let size = |item: &Item| {
        let row = tables.item(item.class_id).unwrap();
        (i32::from(row.inv_width()), i32::from(row.inv_height()))
    };
    let mut pool = generated_items(&data);
    let mut take = |pick: &dyn Fn(&Item) -> bool| -> Item {
        let k = pool.iter().position(|i| pick(i)).expect("a matching generated item");
        pool.remove(k)
    };
    let quality_of = |q: i32| move |i: &Item| i.quality == q && size(i).0 <= 2;
    let weapon = |i: &Item| tables.is_a(i.class_id, item_type::WEAPON) && tables.item(i.class_id).is_some_and(|r| !r.two_handed());
    let mut placed: Vec<Item> = Vec::new();
    let mut place = |mut item: Item, mode: u8, page: u8, body_loc: u8, pos: (i32, i32)| {
        item.mode = mode;
        item.page = page;
        item.body_loc = body_loc;
        item.pos = pos;
        placed.push(item);
    };
    // Inventory: one item per quality the vectors produce, left to right.
    let mut x = 0;
    for q in [2, 3, 4, 6] {
        let item = take(&quality_of(q));
        let w = size(&item).0;
        place(item, mode::CONTAINER, 0, 0, (x, 0));
        x += w;
    }
    // Stash and cube.
    place(take(&quality_of(7)), mode::CONTAINER, 4, 0, (0, 0));
    place(take(&quality_of(5)), mode::CONTAINER, 4, 0, (2, 0));
    place(take(&|i: &Item| size(i).0 <= 3 && size(i).1 <= 4), mode::CONTAINER, 3, 0, (0, 0));
    // Equipped: the right-arm weapon, a left-arm shield, a swap weapon and a torso armor.
    place(take(&weapon), mode::EQUIPMENT, 0xFF, 4, (4, 0));
    place(take(&|i: &Item| tables.is_a(i.class_id, item_type::ANY_SHIELD)), mode::EQUIPMENT, 0xFF, 5, (5, 0));
    place(take(&weapon), mode::EQUIPMENT, 0xFF, 11, (11, 0));
    place(take(&|i: &Item| tables.item_type_row(i.item_type).is_some_and(|t| t.body().1 == 3)), mode::EQUIPMENT, 0xFF, 3, (3, 0));
    // A socketed item with a chipped amethyst filler, then the cursor item.
    let mut parent = take(&|i: &Item| i.flags & flag::SOCKETED != 0 && i.stat(super::generate::stat::ITEM_NUMSOCKETS) > 0 && size(i).0 <= 2);
    let gem_class = (0..tables.items.len()).find(|&c| tables.items[c].code_bytes() == *b"gcv ").unwrap() as i32;
    let gem_row = tables.item(gem_class).unwrap();
    let mut gem = parent.clone();
    gem.class_id = gem_class;
    gem.code = gem_row.code();
    gem.item_type = gem_row.item_type();
    gem.quality = 2;
    gem.flags = flag::IDENTIFIED;
    gem.mods.clear();
    gem.stats.clear();
    gem.mode = mode::SOCKETED;
    gem.page = 0xFF;
    gem.pos = (0, 0);
    parent.socketed.push(gem);
    place(parent, mode::CONTAINER, 0, 0, (x, 0));
    place(take(&|_| true), mode::CURSOR, 0xFF, 0, (0, 0));
    placed
}

/// Check that each restored item returns to its saved location with its first update action and
/// that saving again reproduces the inventory byte for byte.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_carried_items_round_trip_every_save_placement() {
    use super::generate::mode;
    use super::ground::Loot;
    use super::pickup::{UPDATE_EQUIPPED, UPDATE_PUT_IN_BELT, UPDATE_PUT_IN_CONTAINER, Update};
    use super::serialize::action;
    use std::sync::Arc;

    let mut archives = archives().expect("set D2_SERVER_TEST_DATA");
    let data = Arc::new(LootData::load(&mut archives).unwrap());
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let placed = every_placement_fixture(&data);

    let mut loot = Loot::new(Arc::clone(&data), 1);
    loot.inventory(0).items = placed.clone();
    let list = loot.carried_item_list(0);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let roots = placed.len() as u16;
    assert_eq!(&list[..4], &[b'J', b'M', roots as u8, (roots >> 8) as u8]);
    let base = character.empty_save("Roundtrip", 1, true).unwrap();
    let d2s = character.write_with_carried(&base, true, &list, 1234, 0).unwrap();
    let (range, records) = character.player_items(&d2s).unwrap();
    assert_eq!(&d2s[range], &list[..]);
    // The reader lists the socket filler as its own record after the parent.
    assert_eq!(records.len(), placed.len() + 1);
    let fillers: Vec<usize> = (0..records.len()).filter(|&k| records[k].mode == d2_items::item_codec::MODE_SOCKETED).collect();
    assert_eq!(fillers.len(), 1);
    assert_eq!(records[fillers[0]].code, *b"gcv ");

    let mut restored = Loot::new(Arc::clone(&data), 2);
    restored.restore_carried(0, &records, 1234);
    assert!(restored.unported.is_empty(), "{:?}", restored.unported);
    // Restore applies the socketed gem's gems.txt modifiers.
    let socketed_parent = restored.inventory(0).items.iter().find(|i| !i.socketed.is_empty()).expect("socketed parent");
    assert!(!socketed_parent.socketed[0].mods.is_empty(), "restored gem filler should apply gems.txt stats");
    // Save after the restore frame clears update flags, including reload on the parent.
    let updates_before = restored.inventory(0).updates.clone();
    restored.end_frame();
    let again = restored.carried_item_list(0);
    assert_eq!(again, list, "the restored inventory writes the same player list");
    let inventory = restored.inventory(0);
    assert_eq!(inventory.gold, 1234);
    // The saved order: the list items, then the arms (weapon first), then the cursor.
    let roots = records.iter().filter(|r| r.mode != d2_items::item_codec::MODE_SOCKETED);
    for (record, item) in roots.zip(&inventory.items) {
        assert_eq!(u32::from_le_bytes(record.code), item.code);
        let update = updates_before.iter().find(|u| u.0 == item.guid).map(|u| u.1);
        let want = match item.mode {
            mode::CONTAINER => UPDATE_PUT_IN_CONTAINER,
            mode::EQUIPMENT => UPDATE_EQUIPPED,
            mode::BELT => UPDATE_PUT_IN_BELT,
            _ => Update::Ex(action::TO_CURSOR),
        };
        assert_eq!(update, Some(want), "{}", record.code_str());
    }
    let by_code = |items: &[Item]| {
        let mut v: Vec<(u32, u8, u8, u8, (i32, i32), i32, [u16; 3], [u16; 3], usize)> = items
            .iter()
            .map(|i| (i.code, i.mode, i.page, i.body_loc, i.pos, i.quality, i.prefixes, i.suffixes, i.socketed.len()))
            .collect();
        v.sort();
        v
    };
    assert_eq!(by_code(&inventory.items), by_code(&placed));
}

/// Round-trip an ear with realm data, a personalized weapon and a runeword with its runes and stat
/// list. Check the runeword string ID and the restored inventory bytes.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_ear_personalized_and_runeword_records_round_trip() {
    use super::generate::{mode, stat};
    use super::ground::Loot;
    use super::runeword::{STATE_RUNEWORD, calculate_runeword};
    use super::tables::item_type;
    use std::sync::Arc;

    let mut archives = archives().expect("set D2_SERVER_TEST_DATA");
    let data = Arc::new(LootData::load(&mut archives).unwrap());
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let tables = &data.tables;
    assert!(tables.runes.len() > 100, "runes.bin rows: {}", tables.runes.len());
    let class_of = |code: &[u8; 4]| (0..tables.items.len()).find(|&c| tables.items[c].code_bytes() == *code).unwrap() as i32;
    let mut pool = generated_items(&data);
    let blank = |template: &Item, class_id: i32| {
        let row = tables.item(class_id).unwrap();
        let mut item = template.clone();
        item.class_id = class_id;
        item.code = row.code();
        item.item_type = row.item_type();
        item.quality = 2;
        item.flags = flag::IDENTIFIED;
        item.mods.clear();
        item.stats.clear();
        item.socketed.clear();
        item.prefixes = [0; 3];
        item.suffixes = [0; 3];
        item.auto_magic = 0;
        item.file_index = 0;
        item
    };

    // An ear: the victim class 3 (paladin), level 42, its name, and realm data.
    let template = pool[0].clone();
    let mut ear = blank(&template, class_of(b"ear "));
    ear.flags = flag::IDENTIFIED | flag::BODYPART;
    ear.file_index = 3;
    ear.named.ear_level = 42;
    ear.named.name = b"Victim".to_vec();
    ear.named.realm = (0x1234_5678, 0x9ABC_DEF0);
    ear.mode = mode::CONTAINER;
    ear.page = 0;
    ear.pos = (0, 0);

    // A personalized magic weapon.
    let k = pool.iter().position(|i| i.quality == 4 && tables.is_a(i.class_id, item_type::WEAPON)).unwrap();
    let mut named = pool.remove(k);
    named.flags |= flag::PLAYERNAME;
    named.named.name = b"Owner".to_vec();
    named.mode = mode::CONTAINER;
    named.page = 4;
    named.pos = (0, 0);

    // Find the first normal base and completed recipe that accepts its socketed runes.
    let mut runeword = None;
    'search: for base in pool.iter().filter(|i| i.quality == 2 && tables.item(i.class_id).is_some_and(|r| !r.quest() && r.has_inv())) {
        for row in tables.runes.iter().filter(|r| r.complete) {
            let runes: Vec<i32> = row.runes.iter().copied().take_while(|&r| r > 0).collect();
            if runes.is_empty() {
                continue;
            }
            let mut item = blank(base, base.class_id);
            item.stats = base.stats.clone();
            item.flags = flag::IDENTIFIED | flag::SOCKETED | flag::RUNEWORD;
            item.set(stat::ITEM_NUMSOCKETS, runes.len() as i32);
            for &rune in &runes {
                let mut filler = blank(base, rune);
                filler.place_in_socket(item.socketed.len());
                item.socketed.push(filler);
            }
            if calculate_runeword(tables, &item).is_some_and(|found| found == row) {
                runeword = Some((item, row.clone()));
                break 'search;
            }
        }
    }
    let (mut rw, row) = runeword.expect("a runeword base among the generated items");
    for &rune in row.runes.iter().take_while(|&&r| r > 0) {
        assert_eq!(tables.item(rune).unwrap().code_bytes()[0], b'r', "runes.bin rune columns hold item class ids");
    }
    assert!(row.string_id != 0, "the row name {:?} resolves in the string tables", String::from_utf8_lossy(&row.name));
    let mut list = ModList { state: STATE_RUNEWORD, flags: 0x40, stats: Vec::new() };
    list.add(0, 0, 6);
    list.add(2, 0, 6);
    list.add(96, 0, 25);
    list.add(105, 0, 25);
    rw.mods.push(list);
    let body_loc = if tables.is_a(rw.class_id, item_type::WEAPON) { 4 } else { 3 };
    rw.place_on_body(body_loc);

    let placed = vec![ear, named, rw];
    let mut loot = Loot::new(Arc::clone(&data), 1);
    loot.inventory(0).items = placed.clone();
    let saved = loot.carried_item_list(0);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let base = character.empty_save("Roundtrip", 1, true).unwrap();
    let d2s = character.write_with_carried(&base, true, &saved, 0, 0).unwrap();
    let (_, records) = character.player_items(&d2s).unwrap();
    let ear_record = records.iter().find(|r| r.ear.is_some()).expect("ear record");
    let ear_fields = ear_record.ear.as_ref().unwrap();
    assert_eq!((ear_fields.class, ear_fields.level, ear_fields.name.as_slice()), (3, 42, &b"Victim"[..]));
    assert_eq!(ear_record.realm, Some([0x1234_5678, 0x9ABC_DEF0, 0]));
    let named_record = records.iter().find(|r| r.name.is_some()).expect("personalized record");
    assert_eq!(named_record.name.as_deref(), Some(&b"Owner"[..]));
    assert_eq!(named_record.realm, None);
    let rw_record = records.iter().find(|r| r.ext.as_ref().is_some_and(|e| e.runeword.is_some())).expect("runeword record");
    assert_eq!(rw_record.mode, d2_items::item_codec::MODE_EQUIP);
    assert_eq!((rw_record.body_loc, rw_record.x, rw_record.y, rw_record.page), (u32::from(body_loc), u32::from(body_loc), 0, 0));
    let ext = rw_record.ext.as_ref().unwrap();
    assert_eq!(ext.runeword, Some(u32::from(row.string_id)));
    let rw_list: Vec<(u32, i64)> = ext.lists.last().unwrap().iter().map(|s| (s.id, s.value)).collect();
    assert_eq!(rw_list, vec![(0, 6), (2, 6), (96, 25), (105, 25)]);
    assert_eq!(records.iter().filter(|r| r.mode == d2_items::item_codec::MODE_SOCKETED).count(), placed[2].socketed.len());

    let mut restored = Loot::new(Arc::clone(&data), 2);
    restored.restore_carried(0, &records, 0);
    assert!(
        !restored.unported.iter().any(|u| u.1.contains("ear, personalized or runeword")),
        "{:?}",
        restored.unported
    );
    restored.end_frame();
    let again = restored.carried_item_list(0);
    assert_eq!(again, saved, "the restored inventory writes the same player list");
    let items = &restored.inventory(0).items;
    let ear = items.iter().find(|i| i.flags & flag::BODYPART != 0).unwrap();
    assert_eq!((ear.file_index, ear.named.ear_level, ear.named.name.as_slice()), (3, 42, &b"Victim"[..]));
    assert_eq!(ear.named.realm, (0x1234_5678, 0x9ABC_DEF0));
    let named = items.iter().find(|i| i.flags & flag::PLAYERNAME != 0).unwrap();
    assert_eq!(named.named.name, b"Owner");
    let rw = items.iter().find(|i| i.flags & flag::RUNEWORD != 0).unwrap();
    assert_eq!(rw.prefixes[0], row.string_id, "the runeword field lands in wMagicPrefix[0]");
    let list = rw.mods.iter().find(|l| l.state == STATE_RUNEWORD).expect("the runeword stat list");
    assert_eq!((list.flags, list.get(96, 0), list.get(105, 0)), (0x40, 25, 25));
    assert_eq!(rw.socketed.len(), placed[2].socketed.len());
}

/// Generate classic items in format 2. Check save records, client stat list boundaries and the
/// absence of expansion sections in a classic save.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_classic_items_round_trip_in_the_save_and_client_forms() {
    use d2_items::item_codec::save_tables;
    use d2_items::item_stats::{decode_item_stats, parse_itemstatcost};
    use d2_items::items::{NormalTypes, SaveWidth, TailLayout, decode_item_packet};
    use super::generate::stat;
    use super::tables::item_type;
    use d2_save::item_save::{ItemRecordTree, item_section_params, read_item_section_records};
    use super::serialize::{action, item_packet};

    let mut archives = archives().expect("set D2_SERVER_TEST_DATA");
    let data = LootData::load(&mut archives).unwrap();
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let stat_text = member(&mut archives, r"data\global\excel\itemstatcost.txt");
    let defs = parse_itemstatcost(&String::from_utf8_lossy(&stat_text)).unwrap();
    let tables = &data.tables;
    let item_tables = character.item_save_tables();

    let mut items = Vec::new();
    for v in VECTORS {
        let mut item = item_for(&data, v);
        if tables.item(item.class_id).unwrap().version() >= 100 {
            continue;
        }
        item.version = 2;
        let ctx = GenContext {
            class_id: item.class_id,
            quality: v.quality,
            file_index: v.file_index,
            flags: v.ctx_flags,
            item_level: v.item_level,
            pos: (0, 0),
            item_format: 2,
            expansion: false,
            difficulty: v.difficulty,
            closed_non_ladder: false,
            source_class: None,
            source_is_player: false,
        };
        let mut units = Units(spawn_words(v.spawned));
        if apply_quality_and_affixes(tables, &mut item, &ctx, &mut units) && item.unported.is_empty() {
            item.flags &= !flag::NEW;
            items.push(item);
        }
    }
    let mut qualities: Vec<i32> = items.iter().map(|item| item.quality).collect();
    qualities.sort_unstable();
    qualities.dedup();
    eprintln!("{} classic items, qualities {qualities:?}", items.len());
    assert!(qualities.len() >= 4, "classic items of qualities {qualities:?}");

    let (mut identified, mut unidentified) = (0, 0);
    let mut list = Vec::from(*b"JM");
    list.extend_from_slice(&(items.len() as u16).to_le_bytes());
    for item in &items {
        let name = format!("{:?} quality {}", item.code.to_le_bytes(), item.quality);
        // Save form.
        check_save_form(&data, item_tables, item).unwrap_or_else(|error| panic!("{name}: {error}"));
        let mut stored = item.clone();
        stored.mode = super::generate::mode::CONTAINER;
        stored.page = 4;
        let saved = serialize_item_save(tables, &stored).unwrap();
        let mut pos = 0;
        let decoded = d2_items::item_codec::read_item(&saved, &mut pos, item_tables).unwrap();
        assert_eq!((decoded.format, pos), (2, saved.len()), "{name}");
        list.extend_from_slice(&saved);
        // Client form.
        let packet = item_packet(tables, item, action::ADD_TO_GROUND, 0).unwrap();
        let (wire, len) = decode_item_packet(&packet).unwrap().expect("a whole packet");
        assert_eq!((wire.item.format, len), (Some(2), packet.len()), "{name}");
        let row = tables.item(item.class_id).unwrap();
        if row.compact_save() {
            continue;
        }
        let types = NormalTypes {
            charm: tables.is_a(item.class_id, item_type::CHARM),
            monster_body_part: tables.is_a(item.class_id, item_type::BODY_PART)
                && !tables.is_a(item.class_id, item_type::PLAYER_BODY_PART),
            scroll_or_book: tables.is_a(item.class_id, item_type::SCROLL) || tables.is_a(item.class_id, item_type::BOOK),
        };
        let width = |id: u32| {
            let save = &tables.stat_save[id as usize];
            SaveWidth { bits: save.save_bits, add: save.save_add as u32 }
        };
        let armor = tables.is_a(item.class_id, item_type::ANY_ARMOR);
        let layout = TailLayout {
            armor,
            weapon: !armor && tables.is_a(item.class_id, item_type::WEAPON),
            gold: !armor && tables.is_a(item.class_id, item_type::GOLD),
            stackable: row.stackable(),
            armor_class: width(stat::ARMORCLASS),
            max_durability: width(stat::MAXDURABILITY),
            durability: width(stat::DURABILITY),
            sockets: SaveWidth { bits: width(stat::ITEM_NUMSOCKETS).bits, add: 0 },
        };
        let full = wire.item.continue_tail(Some(types), layout);
        assert_eq!(full.tail.as_ref().and_then(|tail| tail.stop), None, "{name}");
        let stats = decode_item_stats(&full, &defs);
        if item.flags & flag::IDENTIFIED == 0 {
            // The client form of an unidentified item carries no stat lists.
            assert_eq!(stats.stop, Some(d2_items::item_stats::StatStop::NoStatLists), "{name}");
            unidentified += 1;
            continue;
        }
        assert_eq!(stats.stop, None, "{name}: {stats:?}");
        identified += 1;
        assert_eq!(stats.end_bit.map(|end| end.div_ceil(8)), Some(full.bitstream_len), "{name}");
    }

    eprintln!("client form: {identified} identified items with stat lists, {unidentified} unidentified");
    assert!(identified > 0 && unidentified > 0);

    // A classic save holding the items.
    let base = character.empty_save("Classic", 1, false).unwrap();
    let d2s = character.write_with_carried(&base, false, &list, 0, 0).unwrap();
    let (range, records) = character.player_items(&d2s).unwrap();
    assert_eq!(&d2s[range.clone()], &list[..]);
    assert_eq!(records.len(), items.len());
    let params = item_section_params(&d2s).unwrap();
    assert!(!params.expansion);
    let sections = read_item_section_records(&d2s, range.start, &params, item_tables).unwrap();
    assert_eq!(sections.layout.encode(&save_tables(item_tables)).unwrap(), &d2s[range.start..]);
    assert!(sections.layout.tail.is_none() && sections.layout.trailing.is_empty());
    assert_eq!((sections.player.bytes.clone(), sections.end), (range, d2s.len()));
    let roots: Vec<_> = sections.player.roots.iter().map(ItemRecordTree::tree).collect();
    assert_eq!(roots.len(), items.len());
    for (root, record) in roots.iter().zip(&records) {
        assert_eq!(root.format, 2);
        assert_eq!(root.code, record.code);
    }
}
