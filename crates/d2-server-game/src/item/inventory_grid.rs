//! Inventory records stay in the order of the selected data bank. Each screen
//! layout has its own class, trade, cube, bank and hireling records.

use std::io;

use d2_tables::table::Table;

use super::tables::INVENTORY_MEMBER;
use crate::data_source::DataSource;

const STRIDE: usize = 0xf0;

/// The cells an item covers on a grid page. A client picks the position, so the edges are exact for every `i32`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Footprint {
    x: i64,
    y: i64,
    right: i64,
    bottom: i64,
}

impl Footprint {
    pub(crate) fn new((x, y): (i32, i32), (w, h): (i32, i32)) -> Self {
        let (x, y) = (i64::from(x), i64::from(y));
        Self { x, y, right: x + i64::from(w), bottom: y + i64::from(h) }
    }

    fn is_empty(self) -> bool {
        self.right <= self.x || self.bottom <= self.y
    }

    /// Not empty and wholly inside a grid of `cols` by `rows` cells.
    pub(crate) fn fits(self, (cols, rows): (u8, u8)) -> bool {
        self.inside(Self::new((0, 0), (cols.into(), rows.into())))
    }

    /// Not empty and wholly inside `outer`.
    fn inside(self, outer: Self) -> bool {
        !self.is_empty() && self.x >= outer.x && self.y >= outer.y && self.right <= outer.right && self.bottom <= outer.bottom
    }

    /// The two footprints share at least one cell.
    pub(crate) fn overlaps(self, other: Self) -> bool {
        !self.is_empty() && !other.is_empty() && self.x < other.right && other.x < self.right && self.y < other.bottom && other.y < self.bottom
    }

    /// The covered cells that lie on a grid of `width` by `height` cells.
    pub(crate) fn cells(self, width: usize, height: usize) -> impl Iterator<Item = (usize, usize)> {
        let clip = |from: i64, to: i64, len: usize| from.clamp(0, len as i64) as usize..to.clamp(0, len as i64) as usize;
        let columns = clip(self.x, self.right, width);
        clip(self.y, self.bottom, height).flat_map(move |y| columns.clone().map(move |x| (x, y)))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Layout {
    #[default]
    Legacy,
    Native,
}

impl Layout {
    pub(crate) fn for_data(native: bool) -> Self {
        if native { Self::Native } else { Self::Legacy }
    }

    fn screen_rows(self) -> usize {
        match self {
            Self::Legacy => 16,
            Self::Native => 15,
        }
    }

    fn bin_bytes(self) -> usize {
        4 + 2 * self.screen_rows() * STRIDE
    }

    pub(crate) fn class_row(self, class: i32, rotw: bool, second_screen: bool) -> Option<usize> {
        let rows: &[usize] = match self {
            Self::Legacy => &[0, 1, 2, 3, 4, 14, 15],
            Self::Native => &[0, 1, 2, 3, 4, 12, 13, 14],
        };
        if class == 7 && !rotw {
            return None;
        }
        let row = *rows.get(usize::try_from(class).ok()?)?;
        Some(row + usize::from(second_screen) * self.screen_rows())
    }

    fn expansion_stash(self) -> usize {
        match self {
            Self::Legacy => 12,
            Self::Native => 10,
        }
    }

    pub(crate) fn hireling_row(self, second_screen: bool) -> usize {
        self.expansion_stash() + 1 + usize::from(second_screen) * self.screen_rows()
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct InventoryGrids {
    layout: Layout,
    rows: Vec<(u8, u8)>,
}

impl InventoryGrids {
    /// Character preparation also supports installations with only the text table.
    pub(crate) fn read(archives: &mut DataSource) -> io::Result<Self> {
        let layout = Layout::for_data(archives.is_native_d2r());
        let binary = archives
            .read_gameplay_bounded(INVENTORY_MEMBER, layout.bin_bytes() as u32)
            .map_err(io::Error::other)?;
        if let Some(member) = binary {
            return Self::from_bin(&member.bytes, layout);
        }
        let text = archives.read(r"data\global\excel\inventory.txt").map_err(io::Error::other)?;
        Ok(text.map_or_else(Self::default, |member| {
            Self::from_table(&Table::parse("inventory.txt", &member.bytes), layout)
        }))
    }

    pub(crate) fn from_bin(bytes: &[u8], layout: Layout) -> io::Result<Self> {
        let count = 2 * layout.screen_rows();
        if bytes.len() != layout.bin_bytes() || bytes[..4] != (count as u32).to_le_bytes() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid inventory.bin count or stride"));
        }
        let rows = bytes[4..].chunks_exact(STRIDE).map(|row| (row[0x10], row[0x11])).collect();
        Ok(Self { layout, rows })
    }

    pub(crate) fn from_table(table: &Table, layout: Layout) -> Self {
        let records = table.records();
        if records.len() != 2 * layout.screen_rows() {
            return Self::default();
        }
        let rows = records.into_iter().map(|row| {
            let dimension = |name| table.get(row, name).trim().parse::<u8>().unwrap_or(0);
            (dimension("gridX"), dimension("gridY"))
        }).collect();
        Self { layout, rows }
    }

    pub(crate) fn is_native(&self) -> bool {
        self.layout == Layout::Native
    }

    pub(crate) fn dimensions(&self, record: usize) -> Option<(u8, u8)> {
        // The second hireling record uses -1 for both dimensions.
        if record % self.layout.screen_rows() == self.layout.hireling_row(false) {
            return None;
        }
        let &(w, h) = self.rows.get(record)?;
        (w != 0 && h != 0).then_some((w, h))
    }

    /// The v96 loader admits only its seven classes, even with native tables.
    pub(crate) fn for_class(&self, class: u8) -> Option<[u8; 2]> {
        let row = self.layout.class_row(i32::from(class), false, false)?;
        self.dimensions(row).map(|(w, h)| [w, h])
    }

    /// Use the edition of the admitted native character. Both table banks
    /// contain a Warlock row, but only edition 3 may use it.
    pub(crate) fn native_backpack(&self, class: u8, edition: u8) -> Option<[u8; 2]> {
        if !self.is_native() || !matches!(edition, 1..=3) {
            return None;
        }
        self.page(i32::from(class), 0, edition != 1, edition == 3).map(|(w, h)| [w, h])
    }

    pub(crate) fn page(&self, class: i32, page: u8, expansion: bool, rotw: bool) -> Option<(u8, u8)> {
        let backpack = self.layout.class_row(class, expansion && rotw, false);
        // Legacy cube operations may run before the owner class is assigned.
        if backpack.is_none() && (self.is_native() || class != -1) {
            return None;
        }
        if self.is_native() && !expansion && class > 4 {
            return None;
        }
        let row = match page {
            1 => 6,
            2 => 7,
            3 => 9,
            4 if expansion => self.layout.expansion_stash(),
            4 => 8,
            _ => backpack?,
        };
        // A zero-size legacy page rejects every placement. An absent legacy
        // record has different semantics when restoring an unbound inventory.
        if self.is_native() {
            self.dimensions(row)
        } else {
            self.rows.get(row).copied()
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod footprint_tests {
    use super::Footprint;

    const FAR_CELLS: [(i32, i32); 6] =
        [(i32::MAX, 0), (0, i32::MAX), (i32::MAX, i32::MAX), (i32::MAX - 1, 0), (0, i32::MAX - 1), (i32::MAX - 1, i32::MAX - 1)];

    #[test]
    fn far_cells_never_fit_overlap_or_enumerate_grid_cells() {
        let origin = Footprint::new((0, 0), (2, 2));
        for at in FAR_CELLS {
            let far = Footprint::new(at, (2, 2));
            assert!(!far.fits((10, 4)), "{at:?}");
            assert!(!far.overlaps(origin), "{at:?}");
            assert_eq!(far.cells(10, 4).count(), 0, "{at:?}");
        }
    }
}
