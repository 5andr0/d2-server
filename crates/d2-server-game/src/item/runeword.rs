//! Match socketed runes against `runes.bin` rows of size 0x120. Resolve names using the
//! selected data source. Unknown names map to zero.

use super::generate::{Item, flag, stat};
use super::tables::{ItemTables, Property, c_str, i16_at, i32_at};
use crate::data_source::strings::StringIds;

/// Compiled rune recipe stride.
pub(crate) const RUNES_STRIDE: usize = 0x120;
pub(crate) const RUNES_MEMBER: &str = r"data\global\excel\runes.bin";
pub(super) const RUNES_EXT: &str = r"data\global\excel\runes_ext.bin";
/// State for the runeword stat list.
pub(crate) const STATE_RUNEWORD: u16 = 171;

/// Rune recipe with its resolved string ID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RuneRow {
    pub(crate) name: Vec<u8>,
    /// `rune_name` (0x40..0x80): display name column.
    pub(crate) rune_name: Vec<u8>,
    /// `complete` (0x80).
    pub(crate) complete: bool,
    /// Server-only flag (0x81). Skip these recipes in single-player games.
    pub(crate) server: bool,
    native: Option<Crafting>,
    /// Resolved string ID at offset 0x82.
    pub(crate) string_id: u16,
    /// `itype1..6` (0x86) and `etype1..3` (0x92).
    pub(crate) itypes: [i16; 6],
    pub(crate) etypes: [i16; 3],
    /// `rune1..6` (0x98): the rune item class ids.
    pub(crate) runes: [i32; 6],
    /// Seven modifier entries at 0xB0..0x120 with code, parameter, minimum and maximum.
    pub(crate) props: [Property; 7],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Crafting {
    first_season: i32,
    last_season: i32,
    disallow_ladder: bool,
    disallow_non_ladder: bool,
}

/// Active D2R ladder season used by online realms for `firstLadderSeason` / `lastLadderSeason`.
pub(crate) const DEFAULT_LADDER_SEASON: i32 = 16;

impl RuneRow {
    /// Host and ladder restrictions apply at creation only. A matching saved
    /// roll keeps its original modifiers even if crafting is now unavailable.
    ///
    /// Native D2R uses three distinct crafting modes:
    /// - Offline (`open_host == true`): ignores all four ladder-season columns;
    ///   only `complete == 1` (and non-Classic) in the active edition applies.
    /// - Online Ladder (`!open_host && ladder`): requires `!disallow_ladder`
    ///   and, when `first_season > 0`, `season >= first_season`.
    /// - Online Non-Ladder (`!open_host && !ladder`): requires `!disallow_non_ladder`
    ///   and, when `first_season > 0`, that `last_season > 0 && season > last_season`.
    pub(super) fn craftable_in_season(&self, ladder: bool, open_host: bool, season: i32) -> bool {
        let Some(rule) = &self.native else { return !self.server || ladder };
        if open_host {
            return true;
        }
        if ladder {
            !rule.disallow_ladder && (rule.first_season <= 0 || season >= rule.first_season)
        } else {
            !rule.disallow_non_ladder
                && (rule.first_season <= 0 || (rule.last_season > 0 && season > rule.last_season))
        }
    }

    pub(super) fn craftable(&self, ladder: bool, open_host: bool) -> bool {
        self.craftable_in_season(ladder, open_host, DEFAULT_LADDER_SEASON)
    }
}

pub(super) fn load_native_crafting(rows: &mut [RuneRow], bytes: &[u8]) -> std::io::Result<()> {
    let (count, records) = crate::preset_resources::table_records(bytes, RUNES_EXT, 12)?;
    if count as usize != rows.len() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "native runeword rule count mismatch"));
    }
    for (recipe, r) in rows.iter_mut().zip(records.chunks_exact(12)) {
        recipe.native = Some(Crafting {
            first_season: i32_at(r, 0),
            last_season: i32_at(r, 4),
            disallow_ladder: r[8] != 0,
            disallow_non_ladder: r[9] != 0,
        });
    }
    Ok(())
}

#[test]
fn native_crafting_separates_offline_online_ladder_and_online_non_ladder() {
    let mut recipe = RuneRow { server: true, ..Default::default() };
    // Legacy 1.14d tables (no native rules): server-only recipes require ladder.
    assert!(!recipe.craftable(false, true));
    assert!(recipe.craftable(true, false));

    let mut bytes = vec![0; 16];
    bytes[..4].copy_from_slice(&1u32.to_le_bytes());
    assert!(load_native_crafting(&mut [], &bytes).is_err());

    let load = |recipe: &mut RuneRow, first: i32, last: i32, dis_l: bool, dis_nl: bool| {
        let mut buf = vec![0; 16];
        buf[..4].copy_from_slice(&1u32.to_le_bytes());
        buf[4..8].copy_from_slice(&first.to_le_bytes());
        buf[8..12].copy_from_slice(&last.to_le_bytes());
        buf[12] = u8::from(dis_l);
        buf[13] = u8::from(dis_nl);
        load_native_crafting(std::slice::from_mut(recipe), &buf).unwrap();
    };

    // Offline (open_host == true) ignores all four ladder/season columns regardless of ladder flag.
    for (first, last, dis_l, dis_nl) in [
        (0, 0, false, false),
        (1, 2, false, false),
        (3, 0, false, false),
        (3, 12, true, false),
        (3, 14, false, true),
        (16, 16, true, true),
    ] {
        load(&mut recipe, first, last, dis_l, dis_nl);
        assert!(recipe.craftable_in_season(false, true, 16));
        assert!(recipe.craftable_in_season(true, true, 16));
        assert!(recipe.craftable_in_season(false, true, 1));
    }

    // Online Ladder vs Online Non-Ladder across seasons:
    // Unrestricted (0, 0): both modes allowed.
    load(&mut recipe, 0, 0, false, false);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 16)), [true, true]);

    // Ended ladder-exclusivity window (Flickering Flame: 1..=2) at season 16: both allowed;
    // during season 2: ladder only.
    load(&mut recipe, 1, 2, false, false);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 2)), [false, true]);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 16)), [true, true]);

    // Indefinite ladder-only (base Cure/Bulwark: first=3, last=0): ladder only from season 3+, never before.
    load(&mut recipe, 3, 0, false, false);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 2)), [false, false]);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 16)), [false, true]);

    // Mosaic (first=3, last=12, disallowCraftingInLadder=1):
    // Season 16 online: blocked in ladder, allowed in non-ladder; offline: allowed.
    load(&mut recipe, 3, 12, true, false);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 16)), [true, false]);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 12)), [false, false]);
    assert!(recipe.craftable_in_season(true, true, 16));

    // Current-season exclusive (Eternity: first=16, last=16):
    // Season 16: ladder only; season 17: both; offline: allowed.
    load(&mut recipe, 16, 16, false, false);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 16)), [false, true]);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 17)), [true, true]);
    assert!(recipe.craftable_in_season(false, true, 16));

    // Explicit disallowCraftingInNonLadder blocks non-ladder even without season bounds.
    load(&mut recipe, 0, 0, false, true);
    assert_eq!([false, true].map(|l| recipe.craftable_in_season(l, false, 16)), [false, true]);
    assert!(recipe.craftable_in_season(false, true, 16));
}

#[test]
fn installed_native_runeword_modes_match_rotw_and_base_tables() {
    let Some(path) = std::env::var_os("D2_SERVER_TEST_DATA_D2R").or_else(|| std::env::var_os("D2_SERVER_TEST_DATA")) else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    let rotw_root = crate::data_source::DataRoot::native_d2r(path.clone());
    if !rotw_root.open(true).is_ok_and(|mut s| s.data_build().ok().flatten() == Some(95032)) {
        return;
    }
    let load_runes = |edition: u8| {
        let root = crate::data_source::DataRoot::native_d2r(path.clone()).for_native_edition(edition);
        let mut source = root.open(true).unwrap();
        crate::item::ground::LootData::load(&mut source).unwrap().tables.runes.clone()
    };
    fn find<'a>(rows: &'a [RuneRow], name: &[u8]) -> &'a RuneRow {
        rows.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("missing {:?}", String::from_utf8_lossy(name)))
    }

    let rotw = load_runes(3);
    let base = load_runes(2);

    // Mosaic (Runeword173): complete in both editions; craftable offline & online NL, blocked online Ladder.
    for rows in [&rotw, &base] {
        let mosaic = find(rows, b"Runeword173");
        assert!(mosaic.complete);
        assert!(mosaic.craftable(false, true));
        assert!(mosaic.craftable(true, true));
        assert!(mosaic.craftable(false, false));
        assert!(!mosaic.craftable(true, false));
    }

    // Cure (Runeword178) & Bulwark (Runeword179): in base (Edition 2) still Ladder-only online (last=0),
    // always craftable offline; in RotW (Edition 3) last=14 < 16 so craftable online NL too.
    for name in [b"Runeword178".as_slice(), b"Runeword179".as_slice()] {
        let base_row = find(&base, name);
        assert!(base_row.complete);
        assert!(base_row.craftable(false, true));
        assert!(base_row.craftable(true, false));
        assert!(!base_row.craftable(false, false));

        let rotw_row = find(&rotw, name);
        assert!(rotw_row.complete);
        assert!(rotw_row.craftable(false, true));
        assert!(rotw_row.craftable(true, false));
        assert!(rotw_row.craftable(false, false));
    }

    // Flickering Flame (Runeword40, 1..=2): craftable in all three modes in both editions.
    for rows in [&rotw, &base] {
        let ff = find(rows, b"Runeword40");
        assert!(ff.complete);
        assert!(ff.craftable(false, true));
        assert!(ff.craftable(true, false));
        assert!(ff.craftable(false, false));
    }

    // Eternity (Runeword36): RotW has season 16..=16 (offline & ladder in S16, not NL),
    // while base has no season restriction (all three modes).
    let rotw_eternity = find(&rotw, b"Runeword36");
    assert!(rotw_eternity.complete);
    assert!(rotw_eternity.craftable(false, true));
    assert!(rotw_eternity.craftable(true, false));
    assert!(!rotw_eternity.craftable(false, false));
    let base_eternity = find(&base, b"Runeword36");
    assert!(base_eternity.complete);
    assert!(base_eternity.craftable(false, true));
    assert!(base_eternity.craftable(true, false));
    assert!(base_eternity.craftable(false, false));

    // RotW-only runeword Authority (Runeword3): complete only in Edition 3, incomplete in Edition 2 base.
    assert!(find(&rotw, b"Runeword3").complete);
    assert!(!find(&base, b"Runeword3").complete);
}

/// Resolve the recipe name for the item's 16-bit runeword field.
pub(crate) fn parse_runes(bytes: &[u8], strings: &StringIds) -> std::io::Result<Vec<RuneRow>> {
    let (_, records) = crate::preset_resources::table_records(bytes, "runes.bin", RUNES_STRIDE)?;
    records
        .chunks_exact(RUNES_STRIDE)
        .map(|r| {
            let name = c_str(r, 0, 0x40).to_vec();
            Ok(RuneRow {
                string_id: strings.resolve(&name).map_err(std::io::Error::other)?,
                name,
                rune_name: c_str(r, 0x40, 0x40).to_vec(),
                complete: r[0x80] != 0,
                server: r[0x81] != 0,
                native: None,
                itypes: std::array::from_fn(|k| i16_at(r, 0x86 + 2 * k)),
                etypes: std::array::from_fn(|k| i16_at(r, 0x92 + 2 * k)),
                runes: std::array::from_fn(|k| i32_at(r, 0x98 + 4 * k)),
                props: std::array::from_fn(|k| Property::at(r, 0xB0 + 16 * k)),
            })
        })
        .collect()
}

/// Check a saved roll after all fillers have been placed. Ladder restrictions
/// apply only to creating a roll, not to keeping one.
pub(super) fn unresolved_saved_runeword(tables: &ItemTables, item: &Item) -> bool {
    item.flags & flag::RUNEWORD != 0 && calculate_runeword(tables, item).is_none()
}

/// Match completed recipes by exact rune order and socket count, rejecting excluded types and
/// requiring an included type.
pub(crate) fn calculate_runeword<'t>(tables: &'t ItemTables, item: &Item) -> Option<&'t RuneRow> {
    // The unsigned range covers magic through tempered.
    if (item.quality.wrapping_sub(super::drop::quality::MAGIC) as u32) <= 5 {
        return None;
    }
    let row = tables.item(item.class_id)?;
    // An empty socket inventory cannot form a runeword.
    if row.quest() || item.socketed.is_empty() {
        return None;
    }
    let fillers: Vec<i32> = item.socketed.iter().map(|f| f.class_id).collect();
    // Only the low byte of the socket count matters.
    let sockets = (item.stat(stat::ITEM_NUMSOCKETS) & 0xFF) as usize;
    if sockets != fillers.len() {
        return None;
    }
    'rows: for rune in tables.runes.iter().filter(|r| r.complete) {
        let mut slot = 0;
        while slot < 6 && rune.runes[slot] > 0 {
            // Reject recipes longer than the filler list to avoid reading beyond its end.
            if fillers.get(slot) != Some(&rune.runes[slot]) {
                continue 'rows;
            }
            slot += 1;
        }
        if sockets > slot {
            continue;
        }
        for &excluded in rune.etypes.iter().take_while(|&&t| t != 0) {
            if tables.is_a(item.class_id, i32::from(excluded)) {
                continue 'rows;
            }
        }
        for &included in rune.itypes.iter().take_while(|&&t| t != 0) {
            if tables.is_a(item.class_id, i32::from(included)) {
                return Some(rune);
            }
        }
    }
    None
}
