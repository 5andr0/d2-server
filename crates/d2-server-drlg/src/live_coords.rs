//! A room's coordinate list as the room population builds it and the live AI reads it.

/// Coordinate regions available to the room's AI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveCoords {
    /// The room origin in world tiles.
    pub origin: [i32; 2],
    /// Region indices and subtile bounds (left, top, right, bottom) in list order.
    pub entries: Vec<(i32, [i32; 4])>,
    /// Entry slots for the padded tile grid, in rows of `stride` cells.
    /// A single region needs no grid.
    pub cells: Vec<usize>,
    pub stride: usize,
}

impl LiveCoords {
    /// Look up the region slot for a world subtile.
    pub fn slot_at(&self, x: i32, y: i32) -> Option<usize> {
        if self.cells.is_empty() {
            return (!self.entries.is_empty()).then_some(0);
        }
        let (cx, cy) = (x / 5 - self.origin[0], y / 5 - self.origin[1]);
        if cx < 0 || cy < 0 || cx as usize >= self.stride {
            return None;
        }
        self.cells.get(cy as usize * self.stride + cx as usize).copied()
    }
}
