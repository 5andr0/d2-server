//! Plan Blood Moor rooms from the completed outdoor grids. Roll level substitutions and prepare DS1
//! anchors that require scanning or population.

use super::{PrimaryBorder, unsupported};
use crate::{
    ds1_header::Ds1Plane,
    preset_resources::{
        DeclarationSource, LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER, DataSource,
        MemberDeclaration, PRESET_DEF_OFFSET, PRESET_FILE_OFFSET, PRESET_FILES_OFFSET,
        PRESET_MASK_OFFSET, PRESET_OUTDOORS_OFFSET, PRESET_POPS_OFFSET, PRESET_POPULATE_OFFSET,
        PRESET_SCAN_OFFSET, PRESET_SIZE_X_OFFSET, PRESET_SIZE_Y_OFFSET,
        act1_town::{LEVEL_DEF_RECORD_SIZE, LEVEL_DEFS_MEMBER, rooms::units},
        compiled_rows, invalid_data, read_collision_source, read_table, word,
        outdoor_grid::{
            self, OutdoorCell, OutdoorGrid, OutdoorPreset, OutdoorRoomPlan, OutdoorSubstitution,
            PresetScan,
        },
    },
};
use std::io;

const LEVEL_SUB_MEMBER: &str = r"data\global\excel\lvlsub.bin";
const LEVEL_SUB_RECORD_SIZE: usize = 0x15c;
const SUB_DT1_MASK_OFFSET: usize = 0x48;
const SUB_PROBABILITY_OFFSET: usize = 0x11c;
const LEVEL_TYPE_OFFSET: usize = 0x34;
const SUB_TYPE_OFFSET: usize = 0x38;
const SUB_THEME_OFFSET: usize = 0x3c;
const FILE_SLOT_SIZE: usize = 60;
const PRESET_ANCHOR: u32 = 0x200;
const CHUNK: usize = 8;

/// Validated data for a scanned or populated preset anchor.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct PresetScanInputs {
    pub(crate) cell: [usize; 2],
    pub(crate) def: i32,
    pub(crate) slot: usize,
    pub(crate) level_draws: usize,
    pub(crate) waypoint_chunks: Vec<[usize; 2]>,
    pub(crate) chunk_vis_flags: Vec<([usize; 2], u32)>,
    /// Preset-local `[tile x, tile y, spawn type]` from wall styles 30 through 33.
    pub(crate) spawn_points: Vec<[i32; 3]>,
}

#[derive(Debug)]
pub struct MoorRooms {
    pub(crate) open_vis_flags: u32,
    pub(crate) outdoor_dt1_mask: u32,
    pub(crate) substitutions: Vec<OutdoorSubstitution>,
    pub(crate) scans: Vec<PresetScanInputs>,
    pub plan: OutdoorRoomPlan,
    /// Spawn points from scanned presets as `[world tile x, world tile y, spawn type]`.
    pub spawn_points: Vec<[i32; 3]>,
}

struct PresetRow {
    files: u8,
    size: [i32; 2],
    dt1_mask: u32,
    outdoors: bool,
    populate: bool,
    scan: bool,
    pops: i32,
}

impl PrimaryBorder {
    /// Build rooms using the level stream left by preset placement.
    pub fn plan_rooms(&self, archives: &mut DataSource) -> io::Result<MoorRooms> {
        if self.level_presets.is_none() {
            return Err(unsupported("Blood Moor rooms require the level presets"));
        }
        let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
        let rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
        let row = rows
            .get(self.placement.level as usize)
            .ok_or_else(|| unsupported("leveldefs.bin has no wilderness level row"))?;
        let field = |offset| i32::from_le_bytes(word(row, offset));
        // Outdoor styles by level type. Type 2 uses 0x44103, types 0x10, 0x16, 0x1b and 0x1c use 1,
        // type 0x15 uses 4 and types 0x1e and 0x1f use 0x11.
        let outdoor_dt1_mask = match field(LEVEL_TYPE_OFFSET) {
            2 => 0x44103,
            0x10 | 0x16 | 0x1b | 0x1c => 1,
            0x15 => 4,
            0x1e | 0x1f => 0x11,
            _ => return Err(unsupported("unqualified outdoor LevelType")),
        };
        let substitutions =
            substitutions(archives, field(SUB_TYPE_OFFSET), field(SUB_THEME_OFFSET))?;

        let mut open_vis_flags = 0;
        for (index, (&level, &warp)) in self.placement.vis.iter().zip(&self.placement.warp).enumerate() {
            if level != 0 && warp == -1 {
                open_vis_flags |= 0x10 << index;
            }
        }

        let presets = read_table(archives, LEVEL_PRESETS_MEMBER)?;
        if !archives.is_shipped(&presets.archive, "Patch_D2.mpq") {
            return Err(unsupported("unqualified Blood Moor LvlPrest winner"));
        }
        let preset_rows =
            compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&presets.bytes, LEVEL_PRESETS_MEMBER)?;
        let [cols, rows_count] = self.dimensions;
        let mut decoded = Vec::with_capacity(cols * rows_count);
        let mut scans = Vec::new();
        for y in 0..rows_count {
            for x in 0..cols {
                let cell = self.index(x as u32, y as u32);
                let def = self.preset[cell];
                if self.outdoor[cell] & PRESET_ANCHOR == 0 || def == 0 {
                    decoded.push(None);
                    continue;
                }
                let raw = preset_rows
                    .get(def as usize)
                    .ok_or_else(|| unsupported("missing Blood Moor preset row"))?;
                let value = |offset| i32::from_le_bytes(word(raw, offset));
                if value(PRESET_DEF_OFFSET) != def as i32 {
                    return Err(unsupported("unqualified Blood Moor preset row"));
                }
                let files = u8::try_from(value(PRESET_FILES_OFFSET))
                    .map_err(|_| unsupported("unqualified Blood Moor preset Files"))?;
                let preset = PresetRow {
                    files,
                    size: [value(PRESET_SIZE_X_OFFSET), value(PRESET_SIZE_Y_OFFSET)],
                    dt1_mask: value(PRESET_MASK_OFFSET) as u32,
                    outdoors: value(PRESET_OUTDOORS_OFFSET) != 0,
                    populate: value(PRESET_POPULATE_OFFSET) != 0,
                    scan: value(PRESET_SCAN_OFFSET) != 0,
                    pops: value(PRESET_POPS_OFFSET),
                };
                if preset.scan || preset.pops != 0 {
                    let slot = ((self.outdoor[cell] >> 16) & 0xf) as usize;
                    scans.push(scan_preset(
                        archives,
                        raw,
                        &presets.archive,
                        [x, y],
                        def as i32,
                        slot,
                        &preset,
                    )?);
                }
                decoded.push(Some(preset));
            }
        }

        let cells: Vec<OutdoorCell<'_>> = decoded
            .iter()
            .enumerate()
            .map(|(cell, preset)| {
                let [x, y] = [cell % cols, cell / cols];
                OutdoorCell {
                    link_flags: self.link[cell],
                    outdoor_flags: self.outdoor[cell],
                    misc_flags: self.misc[cell],
                    preset: preset.as_ref().map(|row| OutdoorPreset {
                        def: self.preset[cell] as i32,
                        files: row.files,
                        size: row.size,
                        dt1_mask: row.dt1_mask,
                        outdoors: row.outdoors,
                        populate: row.populate,
                        scan: scans
                            .iter()
                            .find(|scan| scan.cell == [x, y])
                            .map_or(PresetScan::Lazy, |scan| PresetScan::Prepared {
                                level_draws: scan.level_draws,
                                waypoint_chunks: &scan.waypoint_chunks,
                                chunk_vis_flags: &scan.chunk_vis_flags,
                            }),
                    }),
                }
            })
            .collect();
        let origin = self.placement.moor.origin;
        let size = self.placement.moor.size;
        let grid = OutdoorGrid {
            level_id: self.placement.level,
            origin: [origin[0] as i32, origin[1] as i32],
            size: [size[0] as i32, size[1] as i32],
            // The server allocates the act without the client-side DRLG flag.
            level_flags: 0,
            preset_open_vis_flags: open_vis_flags,
            outdoor_dt1_mask,
            substitutions: &substitutions,
            cells: &cells,
        };
        let plan = outdoor_grid::plan(&grid, self.level_seed.clone())?;
        drop(cells);
        let mut spawn_points = Vec::new();
        for scan in &scans {
            let ox = origin[0] as i32 + (scan.cell[0] * CHUNK) as i32;
            let oy = origin[1] as i32 + (scan.cell[1] * CHUNK) as i32;
            for &[lx, ly, kind] in &scan.spawn_points {
                spawn_points.push([ox + lx, oy + ly, kind]);
            }
        }
        Ok(MoorRooms {
            open_vis_flags,
            outdoor_dt1_mask,
            substitutions,
            scans,
            plan,
            spawn_points,
        })
    }
}

/// Roll substitutions over the last contiguous run of the requested type.
fn substitutions(
    archives: &mut DataSource,
    sub_type: i32,
    sub_theme: i32,
) -> io::Result<Vec<OutdoorSubstitution>> {
    if sub_type == -1 || sub_theme == -1 {
        return Ok(Vec::new());
    }
    if !(0..5).contains(&sub_theme) || sub_type < 0 {
        return Err(unsupported("unqualified Blood Moor substitution theme"));
    }
    let source = read_table(archives, LEVEL_SUB_MEMBER)?;
    let rows = compiled_rows::<LEVEL_SUB_RECORD_SIZE>(&source.bytes, LEVEL_SUB_MEMBER)?;
    let row_type = |row: &[u8; LEVEL_SUB_RECORD_SIZE]| i32::from_le_bytes(word(row, 0));
    let start = (0..rows.len())
        .rev()
        .find(|&i| row_type(&rows[i]) == sub_type && (i == 0 || row_type(&rows[i - 1]) != sub_type))
        .ok_or_else(|| unsupported("LvlSub has no Blood Moor substitution type"))?;
    let run: Vec<_> = rows[start..]
        .iter()
        .take_while(|row| row_type(row) == sub_type)
        .collect();
    // The next row terminates the run.
    if start + run.len() == rows.len() {
        return Err(unsupported("Blood Moor substitution run ends the LvlSub table"));
    }
    Ok(run
        .into_iter()
        .map(|row| OutdoorSubstitution {
            probability: i32::from_le_bytes(word(
                row,
                SUB_PROBABILITY_OFFSET + 4 * sub_theme as usize,
            )),
            dt1_mask: u32::from_le_bytes(word(row, SUB_DT1_MASK_OFFSET)),
        })
        .collect())
}

/// Decode a spawn marker from a scanned preset wall.
pub(crate) fn preset_spawn_type(style: u32, sub: u32) -> Option<i32> {
    match style {
        30 => Some(sub as i32),
        31 => Some(sub as i32 + 5),
        32 => Some(10),
        33 => Some(11),
        _ => None,
    }
}

/// Prepare one anchor's level draws, scanned Vis markers and waypoint locations in padded
/// preset-local chunks.
fn scan_preset(
    archives: &mut DataSource,
    raw: &[u8; LEVEL_PRESET_RECORD_SIZE],
    archive: &str,
    cell: [usize; 2],
    def: i32,
    slot: usize,
    preset: &PresetRow,
) -> io::Result<PresetScanInputs> {
    if slot >= 6 || preset.size.iter().any(|&axis| axis <= 0) {
        return Err(unsupported("unqualified scanned Blood Moor preset"));
    }
    let start = PRESET_FILE_OFFSET + slot * FILE_SLOT_SIZE;
    let declaration = MemberDeclaration::from_slot(
        &raw[start..start + FILE_SLOT_SIZE],
        DeclarationSource::TableSlot {
            table: LEVEL_PRESETS_MEMBER,
            archive: archive.to_owned(),
            ordinal: def,
            slot,
        },
        true,
    )?;
    let (member, grid) = read_collision_source(archives, declaration)?;
    let [width, height] = preset.size.map(|axis| axis as usize);
    if grid.bounds() != [0..width + 1, 0..height + 1] {
        return Err(invalid_data(format!(
            "{}: DS1 extent differs from LvlPrest",
            member.name
        )));
    }
    let decoded = units::read(archives, &grid)?;
    let level_draws = decoded.iter().filter(|unit| unit.draws_level_seed()).count();
    let grid_size = [width / CHUNK + 1, height / CHUNK + 1];
    let mut flags = vec![0_u32; grid_size[0] * grid_size[1]];
    let mut spawn_points = Vec::new();
    if preset.scan {
        for wall in 0..grid.wall_layers() {
            for y in 0..height {
                for x in 0..width {
                    if !matches!(grid.orientation(wall, x, y).map_err(invalid_data)?, 10 | 11) {
                        continue;
                    }
                    let packed = grid
                        .cell(Ds1Plane::Wall(wall), x, y)
                        .map_err(invalid_data)?;
                    let style = (packed >> 20) & 0x3f;
                    let sub = (packed >> 8) & 0xff;
                    if style <= 7 && (sub == 0 || sub == 4 || packed >> 31 != 0) {
                        flags[(y / CHUNK) * grid_size[0] + x / CHUNK] |= 0x10 << style;
                    }
                    if let Some(spawn_type) = preset_spawn_type(style, sub) {
                        spawn_points.push([x as i32, y as i32, spawn_type]);
                    }
                }
            }
        }
        units::mark_object_cells(archives, &decoded, grid_size, &mut flags)?;
    }
    let mut waypoint_chunks = Vec::new();
    let mut chunk_vis_flags = Vec::new();
    for (index, &value) in flags.iter().enumerate() {
        let chunk = [index % grid_size[0], index / grid_size[0]];
        if value & 0x30000 != 0 {
            waypoint_chunks.push(chunk);
        }
        if value & 0x0ff0 != 0 {
            chunk_vis_flags.push((chunk, value & 0x0ff0));
        }
    }
    Ok(PresetScanInputs {
        cell,
        def,
        slot,
        level_draws,
        waypoint_chunks,
        chunk_vis_flags,
        spawn_points,
    })
}
