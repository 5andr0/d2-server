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

impl RuneRow {
    /// Host and ladder restrictions apply at creation only. A matching saved
    /// roll keeps its original modifiers even if crafting is now unavailable.
    pub(super) fn craftable(&self, ladder: bool, open_host: bool) -> bool {
        let Some(rule) = &self.native else { return !self.server || ladder };
        let disallowed = if ladder { rule.disallow_ladder } else { rule.disallow_non_ladder };
        let seasonal = rule.first_season != 0 && rule.last_season >= 0;
        !disallowed && (open_host || !seasonal || (ladder && rule.first_season < 0))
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
fn native_crafting_uses_host_seasons_and_both_ladder_exclusions() {
    let mut recipe = RuneRow { server: true, ..Default::default() };
    assert!(!recipe.craftable(false, true));
    assert!(recipe.craftable(true, false));
    let mut bytes = vec![0; 16];
    bytes[..4].copy_from_slice(&1u32.to_le_bytes());
    assert!(load_native_crafting(&mut [], &bytes).is_err());
    for (first, last, closed) in [(0i32, 0i32, [true, true]), (3, 12, [false, false]), (-1, 0, [false, true]), (3, -1, [true, true])] {
        bytes[4..8].copy_from_slice(&first.to_le_bytes());
        bytes[8..12].copy_from_slice(&last.to_le_bytes());
        load_native_crafting(std::slice::from_mut(&mut recipe), &bytes).unwrap();
        assert_eq!([false, true].map(|ladder| recipe.craftable(ladder, false)), closed);
        assert!([false, true].into_iter().all(|ladder| recipe.craftable(ladder, true)));
    }
    for ladder in [false, true] {
        bytes[12] = u8::from(ladder);
        bytes[13] = u8::from(!ladder);
        load_native_crafting(std::slice::from_mut(&mut recipe), &bytes).unwrap();
        assert!(!recipe.craftable(ladder, true));
        assert!(recipe.craftable(!ladder, true));
    }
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
