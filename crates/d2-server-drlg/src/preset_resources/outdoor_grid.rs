//! Construct logical rooms from prepared outdoor grids. Coordinates are in tiles.

use crate::seed::Seed;

use super::{PRESET_FILE_SLOTS, invalid_data, io};

const CHUNK_SIZE: i32 = 8;
const PRESET_ANCHOR: u32 = 0x200;
const SUPPRESS_OUTDOOR_ROOM: u32 = 0x100;
const LEVEL_ROOM_FLAG: u32 = 0x10;
const INHERITED_ROOM_FLAG: u32 = 0x40000;
const OUTDOOR_ROOM_FLAG: u32 = 0x80000;
const NO_POPULATE_FLAG: u32 = 0x800000;
const OPEN_VIS_FLAGS: u32 = 0x0ff0;
const WAYPOINT_ROOM_FLAGS: u32 = 0x30000;
const PRESET_GRID_CELLS: usize = 1024;
const PRESET_GRID_ROWS: usize = 256;

#[derive(Debug)]
pub struct OutdoorGrid<'a> {
    pub level_id: i32,
    pub origin: [i32; 2],
    pub size: [i32; 2],
    pub level_flags: u32,
    /// All-room flag mask for preset chunks from the effective Vis and Warp arrays.
    pub preset_open_vis_flags: u32,
    pub outdoor_dt1_mask: u32,
    /// Ordered rows for the selected substitution type and theme. Empty if disabled.
    pub substitutions: &'a [OutdoorSubstitution],
    /// Row-major grid with each dimension equal to the corresponding tile size divided by 8.
    pub cells: &'a [OutdoorCell<'a>],
}

#[derive(Clone, Copy, Debug)]
pub struct OutdoorSubstitution {
    pub(crate) probability: i32,
    pub(crate) dt1_mask: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct OutdoorCell<'a> {
    pub link_flags: u32,
    pub outdoor_flags: u32,
    pub misc_flags: u32,
    /// At a preset anchor, None represents an authoritative zero preset grid entry.
    pub preset: Option<OutdoorPreset<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct OutdoorPreset<'a> {
    pub(crate) def: i32,
    /// LvlPrest.Files, independent of the physical slot encoded in the outdoor flags.
    pub(crate) files: u8,
    pub(crate) size: [i32; 2],
    pub(crate) dt1_mask: u32,
    pub(crate) outdoors: bool,
    pub(crate) populate: bool,
    pub(crate) scan: PresetScan<'a>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PresetScan<'a> {
    /// LvlPrest.Scan and Pops are both zero.
    Lazy,
    /// Logical effects of the committed member's checked scan or pop preparation.
    Prepared {
        /// Number of level draws from preset-unit processing before allocating rooms.
        level_draws: usize,
        /// Preset-local chunk coordinates flagged by the scan's waypoint objects.
        waypoint_chunks: &'a [[usize; 2]],
        /// Preset-local padded chunk coordinates and Vis masks set by scanned walls.
        chunk_vis_flags: &'a [([usize; 2], u32)],
    },
}

#[derive(Debug, Eq, PartialEq)]
pub struct OutdoorRoomPlan {
    /// Logical room order, newest allocation first.
    pub rooms: Vec<OutdoorRoom>,
    pub post_room_seed: Seed,
    /// Low words of the level draws used to select preset units at each scanned
    /// anchor, grouped by source cell in draw order.
    pub(crate) preset_draws: Vec<([usize; 2], Vec<u32>)>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct OutdoorRoom {
    pub level_id: i32,
    /// Zero-based ordinal at allocation, scoped to this level.
    pub allocation_index: usize,
    pub origin: [i32; 2],
    pub size: [i32; 2],
    pub flags: u32,
    pub(crate) dt1_mask: u32,
    pub(crate) initial_seed: u32,
    pub(crate) seed: Seed,
    pub(crate) source_cell: [usize; 2],
    pub(crate) kind: OutdoorRoomKind,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum OutdoorRoomKind {
    Outdoor {
        outdoor_flags: u32,
        misc_flags: u32,
        substitution_mask: u32,
    },
    Preset {
        def: i32,
        preliminary_slot: u8,
        committed_slot: u8,
        chunk: [usize; 2],
    },
}

/// `level_seed` is the game-owned level stream after the caller has prepared the grid.
/// Archive lookup, grid placement, Vis lookup, and room realization are separate operations.
pub fn plan(grid: &OutdoorGrid<'_>, mut level_seed: Seed) -> io::Result<OutdoorRoomPlan> {
    validate_extent(grid.origin, grid.size)?;
    let [cols, rows] = grid.size.map(|size| (size / CHUNK_SIZE) as usize);
    if cols.checked_mul(rows) != Some(grid.cells.len()) {
        return Err(invalid_data(
            "outdoor grid dimensions do not match its cells",
        ));
    }
    if grid.preset_open_vis_flags & !OPEN_VIS_FLAGS != 0 {
        return Err(invalid_data(
            "outdoor preset Vis mask contains non-Vis flags",
        ));
    }

    let inherited_flags = if grid.level_flags & LEVEL_ROOM_FLAG != 0 {
        INHERITED_ROOM_FLAG
    } else {
        0
    };
    let mut rooms = Vec::new();
    let mut preset_draws = Vec::new();
    for (index, cell) in grid.cells.iter().enumerate() {
        let source_cell = [index % cols, index / cols];
        let origin = chunk_origin(grid.origin, source_cell);
        let flags = inherited_flags | cell.link_flags;
        if cell.outdoor_flags & PRESET_ANCHOR != 0 {
            if let Some(preset) = cell.preset {
                add_preset_rooms(
                    &mut rooms,
                    &mut preset_draws,
                    &mut level_seed,
                    PresetAnchor {
                        level_id: grid.level_id,
                        origin,
                        source_cell,
                        flags: flags | grid.preset_open_vis_flags,
                        committed_slot: ((cell.outdoor_flags >> 16) & 0x0f) as u8,
                    },
                    preset,
                )?;
            }
        } else if cell.outdoor_flags & SUPPRESS_OUTDOOR_ROOM == 0 {
            rooms.try_reserve(1).map_err(io::Error::other)?;
            let (initial_seed, mut seed) = fork_room_seed(&mut level_seed);
            let mut substitution_mask = 0_u32;
            let mut dt1_mask = grid.outdoor_dt1_mask;
            for (index, row) in grid.substitutions.iter().enumerate() {
                if (seed.draw_below(100) as i32) < row.probability {
                    substitution_mask |= 1_u32.wrapping_shl(index as u32);
                    dt1_mask |= row.dt1_mask;
                }
            }

            rooms.push(OutdoorRoom {
                level_id: grid.level_id,
                allocation_index: rooms.len(),
                origin,
                size: [CHUNK_SIZE; 2],
                flags: flags | OUTDOOR_ROOM_FLAG,
                dt1_mask,
                initial_seed,
                seed,
                source_cell,
                kind: OutdoorRoomKind::Outdoor {
                    outdoor_flags: cell.outdoor_flags,
                    misc_flags: cell.misc_flags,
                    substitution_mask,
                },
            });
        }
    }

    rooms.reverse();
    Ok(OutdoorRoomPlan {
        rooms,
        post_room_seed: level_seed,
        preset_draws,
    })
}

struct PresetAnchor {
    level_id: i32,
    origin: [i32; 2],
    source_cell: [usize; 2],
    flags: u32,
    committed_slot: u8,
}

fn add_preset_rooms(
    rooms: &mut Vec<OutdoorRoom>,
    preset_draws: &mut Vec<([usize; 2], Vec<u32>)>,
    level_seed: &mut Seed,
    anchor: PresetAnchor,
    preset: OutdoorPreset<'_>,
) -> io::Result<()> {
    if preset.def <= 0
        || usize::from(preset.files) > PRESET_FILE_SLOTS
        || usize::from(anchor.committed_slot) >= PRESET_FILE_SLOTS
    {
        return Err(invalid_data(
            "outdoor preset has an invalid definition or file slot",
        ));
    }
    if preset.size.iter().any(|&axis| axis < 0) {
        return Err(invalid_data("outdoor preset has a negative dimension"));
    }

    // Outdoor anchors pass zero fallback dimensions to map allocation.
    let size = if preset.size.contains(&0) {
        [0; 2]
    } else {
        preset.size
    };
    let [width, height] = size.map(|size| size as usize);
    let stride = width / CHUNK_SIZE as usize + 1;
    let padded_rows = height / CHUNK_SIZE as usize + 1;
    if padded_rows > PRESET_GRID_ROWS
        || stride
            .checked_mul(padded_rows)
            .is_none_or(|count| count > PRESET_GRID_CELLS)
    {
        return Err(invalid_data(
            "outdoor preset exceeds BuildArea grid capacity",
        ));
    }

    let chunk_cols = width.div_ceil(CHUNK_SIZE as usize);
    let chunk_rows = height.div_ceil(CHUNK_SIZE as usize);
    // Advance a full chunk even after emitting a clipped edge.
    validate_extent(
        anchor.origin,
        [
            chunk_cols as i32 * CHUNK_SIZE,
            chunk_rows as i32 * CHUNK_SIZE,
        ],
    )?;
    let preliminary_slot = level_seed.draw_below(i32::from(preset.files)) as u8;
    let mut scan_flags = [0; PRESET_GRID_CELLS];
    if let PresetScan::Prepared {
        level_draws,
        waypoint_chunks,
        chunk_vis_flags,
    } = preset.scan
    {
        for &[x, y] in waypoint_chunks {
            if x >= stride || y >= padded_rows {
                return Err(invalid_data(
                    "outdoor preset waypoint is outside its padded grid",
                ));
            }
            scan_flags[y * stride + x] |= WAYPOINT_ROOM_FLAGS;
        }
        for &([x, y], vis_flags) in chunk_vis_flags {
            if x >= stride || y >= padded_rows {
                return Err(invalid_data(
                    "outdoor preset Vis marker is outside its padded grid",
                ));
            }
            if vis_flags & !OPEN_VIS_FLAGS != 0 {
                return Err(invalid_data(
                    "outdoor preset chunk Vis mask contains non-Vis flags",
                ));
            }
            scan_flags[y * stride + x] |= vis_flags;
        }
        let draws: Vec<u32> = (0..level_draws).map(|_| level_seed.draw()).collect();
        preset_draws.push((anchor.source_cell, draws));
    }
    rooms
        .try_reserve(chunk_cols * chunk_rows)
        .map_err(io::Error::other)?;

    let mut flags = anchor.flags;
    if preset.outdoors {
        flags |= OUTDOOR_ROOM_FLAG;
    }
    if !preset.populate {
        flags |= NO_POPULATE_FLAG;
    }

    for y in 0..chunk_rows {
        for x in 0..chunk_cols {
            let chunk = [x, y];
            let room_flags = flags | scan_flags[y * stride + x];
            let (initial_seed, seed) = fork_room_seed(level_seed);
            rooms.push(OutdoorRoom {
                level_id: anchor.level_id,
                allocation_index: rooms.len(),
                origin: chunk_origin(anchor.origin, chunk),
                size: [
                    (size[0] - x as i32 * CHUNK_SIZE).min(CHUNK_SIZE),
                    (size[1] - y as i32 * CHUNK_SIZE).min(CHUNK_SIZE),
                ],
                flags: room_flags,
                dt1_mask: preset.dt1_mask,
                initial_seed,
                seed,
                source_cell: anchor.source_cell,
                kind: OutdoorRoomKind::Preset {
                    def: preset.def,
                    preliminary_slot,
                    committed_slot: anchor.committed_slot,
                    chunk,
                },
            });
        }
    }
    Ok(())
}

fn fork_room_seed(level_seed: &mut Seed) -> (u32, Seed) {
    let mut seed = Seed::from_words(level_seed.draw(), 666);
    (seed.draw(), seed)
}

fn chunk_origin(origin: [i32; 2], [x, y]: [usize; 2]) -> [i32; 2] {
    [
        origin[0] + x as i32 * CHUNK_SIZE,
        origin[1] + y as i32 * CHUNK_SIZE,
    ]
}

fn validate_extent(origin: [i32; 2], size: [i32; 2]) -> io::Result<()> {
    if origin
        .into_iter()
        .zip(size)
        .any(|(start, size)| size < 0 || start.checked_add(size).is_none())
    {
        return Err(invalid_data(
            "outdoor room grid has an invalid world extent",
        ));
    }
    Ok(())
}
