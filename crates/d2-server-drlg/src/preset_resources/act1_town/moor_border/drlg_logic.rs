//! Outdoor rooms and presets without Logicals use one rectangle and reset the level region index to
//! 1. Logical rooms flood-fill cells around walls and doors, group matching indices into rectangles
//! and link the regions across room borders.

use std::io;

use super::unsupported;

/// Region index, node flag and rectangle in world tiles (left, top, right, bottom).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CoordEntry {
    pub(crate) index: i32,
    pub(crate) node: bool,
    pub(crate) rect: [i32; 4],
}

/// Coordinate regions of one room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CoordList {
    /// One entry covers the whole room.
    Single(CoordEntry),
    /// Newest region first, with a zeroed tail entry. Each cell of the (W+1)x(H+1) grid records the
    /// region that claimed it.
    Logical {
        entries: Vec<CoordEntry>,
        cells: Vec<usize>,
        stride: usize,
    },
}

/// A scan starts with direction -1, and orientations 0 and 13 have depth -1. The index `direction +
/// depth * 5` can therefore reach -6. Include those six words so every lookup stays in bounds.
const CELL_TABLE: [u32; 31] = [
    0xffff_ffff, 0, 0, 0xffff_ffff, 0, 0x17, // Indices -6 through -1.
    0x0, 0x5, 0x15, 0x11, 0xf, 0x3, 0x0, 0x9, 0x7, 0x27, 0x0, 0x0, 0x5, 0x3, 0x1f, 0x1f, 0x1f,
    0x1f, 0x1f, 0x1f, 0x1f, 0x1f, 0x1f, 0x1f, 0x0,
];
const CELL_TABLE_BIAS: i32 = 6;
const MAX_DEPTH: [i32; 20] = [-1, 0, 1, 2, 2, 0, 1, 3, 0, 1, 0, 1, 4, -1, 4, 0, 0, 0, 0, 0];
/// Neighbor offsets in traversal order.
const DIRECTIONS: [[i32; 2]; 4] = [[1, 0], [0, 1], [-1, 0], [0, -1]];

impl CoordList {
    /// Cover the room with one region. The caller resets the level counter to 1.
    pub(crate) fn single(origin: [i32; 2], size: [i32; 2]) -> Self {
        Self::Single(CoordEntry {
            index: 1,
            node: false,
            rect: [origin[0], origin[1], origin[0] + size[0], origin[1] + size[1]],
        })
    }

    /// Entries in list order.
    pub(crate) fn entries(&self) -> &[CoordEntry] {
        match self {
            Self::Single(entry) => std::slice::from_ref(entry),
            Self::Logical { entries, .. } => entries,
        }
    }

    pub(crate) fn entry(&self, slot: usize) -> CoordEntry {
        self.entries()[slot]
    }

    /// A single entry applies everywhere. A logical grid returns `None` outside its bounds.
    pub(crate) fn slot_at_cell(&self, [x, y]: [i32; 2]) -> Option<usize> {
        match self {
            Self::Single(_) => Some(0),
            Self::Logical { cells, stride, .. } => {
                if x < 0 || y < 0 || x as usize >= *stride {
                    return None;
                }
                cells.get(y as usize * stride + x as usize).copied()
            }
        }
    }

    /// Convert world subtiles to room-relative tiles before looking up the entry.
    pub(crate) fn slot_at_subtile(&self, origin: [i32; 2], [x, y]: [i32; 2]) -> Option<usize> {
        self.slot_at_cell([x / 5 - origin[0], y / 5 - origin[1]])
    }

    /// Region index, or -1 if the position has no entry.
    pub(crate) fn grid_index(&self, origin: [i32; 2], subtile: [i32; 2]) -> i32 {
        self.slot_at_subtile(origin, subtile).map_or(-1, |slot| self.entry(slot).index)
    }

    /// Rename matching indices in this room's logical list.
    pub(crate) fn rename(&mut self, from: i32, to: i32) -> bool {
        let Self::Logical { entries, .. } = self else {
            return false;
        };
        let mut found = false;
        for entry in entries.iter_mut().filter(|entry| entry.index == from) {
            entry.index = to;
            found = true;
        }
        found
    }

    /// A Logicals list's entry slot per (W+1)x(H+1) cell and the row stride.
    pub(crate) fn cells(&self) -> Option<(&[usize], usize)> {
        match self {
            Self::Single(_) => None,
            Self::Logical { cells, stride, .. } => Some((cells, *stride)),
        }
    }
}

/// Inputs for building the coordinate regions of one room.
pub(crate) struct LogicalRoom<'a> {
    pub origin: [i32; 2],
    pub size: [i32; 2],
    /// Local (W+1)x(H+1) grid with nonzero cells for walls.
    pub(crate) walls: &'a [u32],
    /// Layer-zero orientations, absent when there are no wall layers.
    pub(crate) orientation: Option<&'a [u32]>,
    /// Layer-zero floors.
    pub(crate) floor: &'a [u32],
}

struct Fill<'a> {
    room: &'a LogicalRoom<'a>,
    stride: usize,
    coords: Vec<u32>,
    flags: u32,
}

impl Fill<'_> {
    fn inside(&self, [x, y]: [i32; 2]) -> bool {
        (0..=self.room.size[0]).contains(&x) && (0..=self.room.size[1]).contains(&y)
    }

    fn cell(&self, [x, y]: [i32; 2]) -> usize {
        y as usize * self.stride + x as usize
    }

    /// Claim reachable cells, using wall orientation and entry direction to select exits.
    fn flood(&mut self, mut at: [i32; 2], mut direction: i32) -> io::Result<()> {
        if !self.inside(at) {
            return Ok(());
        }
        loop {
            let cell = self.cell(at);
            if self.coords[cell] & 0x1000_0000 != 0 {
                return Ok(());
            }
            if self.room.walls[cell] == 0 {
                self.coords[cell] |= self.flags;
                for (next, [dx, dy]) in DIRECTIONS.iter().enumerate() {
                    self.flood([at[0] + dx, at[1] + dy], next as i32)?;
                }
                return Ok(());
            }
            let orientation = self.room.orientation.map_or(0, |grid| grid[cell]);
            let depth = *MAX_DEPTH
                .get(orientation as usize)
                .ok_or_else(|| unsupported("coord flood fill past gnDrlgGridMaxDepth"))?;
            let entry = CELL_TABLE[(direction + depth * 5 + CELL_TABLE_BIAS) as usize];
            if entry & 1 != 0 {
                self.coords[cell] |= self.flags;
            }
            let [x, y] = at;
            if entry & 2 != 0 && direction != 2 {
                self.flood([x + 1, y], 0)?;
            }
            if entry & 4 != 0 && direction != 3 {
                self.flood([x, y + 1], 1)?;
            }
            if entry & 8 != 0 && direction != 0 {
                self.flood([x - 1, y], 2)?;
            }
            if entry & 0x10 != 0 && direction != 1 {
                self.flood([x, y - 1], 3)?;
            }
            if entry & 0x20 == 0 {
                return Ok(());
            }
            at = [x + 1, y + 1];
            direction = -1;
            if !self.inside(at) {
                return Ok(());
            }
        }
    }
}

/// Assign regions using the shared level counter. The caller links borders once neighboring rooms
/// are available.
pub(crate) fn build_logical(room: &LogicalRoom<'_>, counter: &mut i32) -> io::Result<CoordList> {
    let [width, height] = room.size;
    let stride = width as usize + 1;
    let count = stride * (height as usize + 1);
    if room.walls.len() != count || room.floor.len() != count || room.orientation.is_some_and(|o| o.len() != count) {
        return Err(unsupported("coord list grids do not cover the room"));
    }
    if *counter == 0 {
        *counter = 1;
    }
    let start = *counter;
    let mut fill = Fill { room, stride, coords: vec![0; count], flags: 0 };
    let mut index = start;
    // Assign a new index to each unclaimed region.
    for y in 0..=height {
        for x in 0..=width {
            let cell = fill.cell([x, y]);
            if fill.coords[cell] & 0x1000_0000 != 0 {
                continue;
            }
            index += 1;
            fill.flags = (index as u32 & 0xfff_ffff) | 0x1000_0000;
            let floor = room.floor[cell];
            if floor & 0x1e0_ff00 == 0x1e0_0000 || floor & 0x8000_0000 != 0 {
                fill.flags |= 0x2000_0000;
            }
            fill.flood([x, y], -1)?;
        }
    }
    let list_size = index - start + 1;
    *counter += list_size;
    Ok(build_regions(room.origin, room.size, &fill.coords))
}

/// Grow rectangles of equal low 28 bits, clamp them to the room in world tiles and prepend them to
/// the zeroed tail entry.
fn build_regions(origin: [i32; 2], [width, height]: [i32; 2], coords: &[u32]) -> CoordList {
    let (grid_w, grid_h) = (width + 1, height + 1);
    let stride = grid_w as usize;
    let at = |x: i32, y: i32| y as usize * stride + x as usize;
    let mut cells: Vec<Option<usize>> = vec![None; coords.len()];
    // Creation order; the list is newest first with the array element last.
    let mut created: Vec<CoordEntry> = Vec::new();
    for y in 0..grid_h {
        for x in 0..grid_w {
            if cells[at(x, y)].is_some() {
                continue;
            }
            let flags = coords[at(x, y)];
            let low = flags & 0xfff_ffff;
            let slot = created.len();
            let mut right = x;
            while right < grid_w && coords[at(right, y)] & 0xfff_ffff == low && cells[at(right, y)].is_none() {
                right += 1;
            }
            let mut bottom = y;
            'rows: while bottom < grid_h {
                for scan in x..right {
                    if coords[at(scan, bottom)] & 0xfff_ffff != low || cells[at(scan, bottom)].is_some() {
                        break 'rows;
                    }
                }
                bottom += 1;
            }
            for row in y..bottom {
                for col in x..right {
                    cells[at(col, row)] = Some(slot);
                }
            }
            let mut rect = [origin[0] + x, origin[1] + y, origin[0] + right, origin[1] + bottom];
            rect[2] = rect[2].min(origin[0] + width);
            rect[3] = rect[3].min(origin[1] + height);
            if rect[0] >= origin[0] + width || rect[1] >= origin[1] + height {
                rect = [0; 4];
            }
            created.push(CoordEntry {
                index: low as i32,
                node: flags & 0x2000_0000 != 0,
                rect,
            });
        }
    }
    let last = created.len();
    let mut entries: Vec<CoordEntry> = created.into_iter().rev().collect();
    entries.push(CoordEntry { index: 0, node: false, rect: [0; 4] });
    let cells = cells.into_iter().map(|slot| last - 1 - slot.expect("every cell is claimed")).collect();
    CoordList::Logical { entries, cells, stride }
}

/// Include the far edge in the point test.
pub(crate) fn point_inside(origin: [i32; 2], size: [i32; 2], [x, y]: [i32; 2]) -> bool {
    x >= origin[0] && y >= origin[1] && x <= origin[0] + size[0] && y <= origin[1] + size[1]
}

/// Both gaps must be less than one tile.
pub(crate) fn touching(a: ([i32; 2], [i32; 2]), b: ([i32; 2], [i32; 2])) -> bool {
    let (([ax, ay], [aw, ah]), ([bx, by], [bw, bh])) = (a, b);
    let gap_x = if ax < bx { bx - aw - ax } else { ax - bw - bx };
    let gap_y = if ay < by { by - ah - ay } else { ay - bh - by };
    gap_x < 1 && gap_y < 1
}

/// Visit the top and bottom for each x, then the left and right for each y. Border linking depends
/// on this order.
pub(crate) fn border_points(origin: [i32; 2], [width, height]: [i32; 2]) -> Vec<[i32; 2]> {
    let mut out = Vec::new();
    for x in origin[0]..=origin[0] + width {
        out.push([x, origin[1]]);
        out.push([x, origin[1] + height]);
    }
    for y in origin[1]..=origin[1] + height {
        out.push([origin[0], y]);
        out.push([origin[0] + width, y]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room<'a>(size: [i32; 2], walls: &'a [u32], orientation: Option<&'a [u32]>, floor: &'a [u32]) -> LogicalRoom<'a> {
        LogicalRoom { origin: [10, 20], size, walls, orientation, floor }
    }

    /// Without walls, the fill from (0, 0) claims the whole grid with index start + 1. Its
    /// rectangle is clamped to the room.
    #[test]
    fn open_room_is_one_region_clamped_to_the_room() {
        let walls = vec![0; 9];
        let floor = vec![0; 9];
        let mut counter = 0;
        let list = build_logical(&room([2, 2], &walls, None, &floor), &mut counter).unwrap();
        // Counter 0 -> 1, one region (index 2), list size 2 -> 3.
        assert_eq!(counter, 3);
        assert_eq!(
            list.entries(),
            &[
                CoordEntry { index: 2, node: false, rect: [10, 20, 12, 22] },
                CoordEntry { index: 0, node: false, rect: [0; 4] },
            ]
        );
        assert_eq!(list.grid_index([10, 20], [50, 100]), 2);
        assert_eq!(list.grid_index([10, 20], [64, 114]), 2);
    }

    /// A blank floor at the scan start (`(f & 0x1e0ff00) == 0x1e00000`) marks the region as a node.
    #[test]
    fn blank_floor_start_marks_node() {
        let walls = vec![0; 4];
        let mut floor = vec![0; 4];
        floor[0] = 0x1e0_0000;
        let mut counter = 5;
        let list = build_logical(&room([1, 1], &walls, None, &floor), &mut counter).unwrap();
        assert_eq!(counter, 7);
        assert!(list.entries()[0].node);
        assert_eq!(list.entries()[0].index, 6);
    }

    /// A full wall column of left walls (orientation 1, depth 0) at x = 1 of a 3x2 room.
    /// Scan start (0,0) floods the open cells x = 0; entering (1, y) moving +x reads table
    /// entry dir 0 + 0 = 0 (blocked). Next scan start (1, 0): wall, dir -1 reads the word
    /// before the table (0x17: claim, +x, +y, -y) and claims column 1 and the open cells
    /// right of it with the same index.
    #[test]
    fn left_wall_column_splits_regions() {
        let (w, h) = (3usize, 2usize);
        let stride = w + 1;
        let mut walls = vec![0; stride * (h + 1)];
        let mut orientation = vec![0; stride * (h + 1)];
        for y in 0..=h {
            walls[y * stride + 1] = 1;
            orientation[y * stride + 1] = 1;
        }
        let floor = vec![0; stride * (h + 1)];
        let mut counter = 1;
        let list = build_logical(&room([3, 2], &walls, Some(&orientation), &floor), &mut counter).unwrap();
        // Start 1: region 2 = column 0, region 3 = columns 1..=3.
        assert_eq!(counter, 4);
        assert_eq!(
            list.entries(),
            &[
                CoordEntry { index: 3, node: false, rect: [11, 20, 13, 22] },
                CoordEntry { index: 2, node: false, rect: [10, 20, 11, 22] },
                CoordEntry { index: 0, node: false, rect: [0; 4] },
            ]
        );
        assert_eq!(list.slot_at_cell([0, 2]), Some(1));
        assert_eq!(list.slot_at_cell([3, 2]), Some(0));
    }

    #[test]
    fn border_points_follow_the_call_order() {
        assert_eq!(
            border_points([0, 0], [1, 1]),
            vec![[0, 0], [0, 1], [1, 0], [1, 1], [0, 0], [1, 0], [0, 1], [1, 1]]
        );
        assert!(touching(([0, 0], [8, 8]), ([8, 8], [8, 8])));
        assert!(!touching(([0, 0], [8, 8]), ([9, 0], [8, 8])));
    }
}
