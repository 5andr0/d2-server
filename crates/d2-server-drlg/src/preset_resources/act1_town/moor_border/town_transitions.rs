//! Place east Blood Moor transitions and caves after diagonal border substitution.

use super::{PrimaryBorder, unsupported};
use crate::preset_resources::{
    DeclarationSource, FILE_SLOT_SIZE, LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER,
    DataSource, MemberDeclaration, PRESET_DEF_OFFSET, PRESET_EXPANSION_OFFSET,
    PRESET_FILE_OFFSET, PRESET_LEVEL_ID_OFFSET, PRESET_SIZE_X_OFFSET, PRESET_SIZE_Y_OFFSET,
    compiled_rows, read_table, word,
};
use std::io;

#[derive(Debug)]
pub(crate) struct TownTransitionResult {
    pub(crate) column_empty: bool,
    pub(crate) crossing_offset: Option<u32>,
    /// Candidate row and whether both approaches and river slots permit the crossing.
    pub(crate) probes: Vec<[u32; 2]>,
    /// Stamps in placement order, including river tiles overwritten by the bridge.
    pub(crate) stamps: Vec<[u32; 4]>,
}

impl PrimaryBorder {
    pub(crate) fn town_transition_result(&self) -> Option<&TownTransitionResult> {
        self.town_transitions.as_ref()
    }

    pub(crate) fn apply_town_transitions(
        &mut self,
        archives: &mut DataSource,
    ) -> io::Result<&TownTransitionResult> {
        if self.town_transitions.is_none() {
            if self.border_diag.is_none() {
                return Err(unsupported(
                    "town transitions require the committed BorderDiag pass",
                ));
            }
            // 0x10 enables the river; 0x04 clear requires both approaches. 0x400
            // places the east-town footprint; 0x40 returns before the wayback search.
            if self.wilderness_flags != 0x450 || self.dimensions != [12, 7] {
                return Err(unsupported(
                    "unqualified east town transition layout or flags",
                ));
            }
            let source = read_table(archives, LEVEL_PRESETS_MEMBER)?;
            if !archives.is_shipped(&source.archive, "Patch_D2.mpq") {
                return Err(unsupported("unqualified town transition LvlPrest winner"));
            }
            let rows =
                compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&source.bytes, LEVEL_PRESETS_MEMBER)?;
            let mut terrain = TransitionTerrain {
                dimensions: self.dimensions,
                preset: self.preset.clone(),
                outdoor: self.outdoor.clone(),
                rows,
                archive: &source.archive,
                stamps: Vec::new(),
            };
            let mut seed = self.level_seed.clone();
            let [width, height] = self.dimensions;
            let column = width / 2 - 1;
            let column_empty = (0..height).all(|y| {
                (terrain.outdoor[y * width + column] | terrain.outdoor[y * width + column + 1]) & 2
                    == 0
            });
            let mut probes = Vec::new();
            let mut crossing_offset = None;
            if column_empty {
                terrain.place_river(column)?;
                let offset = seed.draw_below((height - 2) as i32);
                crossing_offset = Some(offset);
                terrain.place_crossing(column, offset as usize, &mut probes)?;
            }
            terrain.stamp(0, height - 6, 2, 1)?;

            self.preset = terrain.preset;
            self.outdoor = terrain.outdoor;
            self.level_seed = seed;
            self.writes.extend_from_slice(&terrain.stamps);
            self.town_transitions = Some(TownTransitionResult {
                column_empty,
                crossing_offset,
                probes,
                stamps: terrain.stamps,
            });
        }
        Ok(self
            .town_transitions
            .as_ref()
            .expect("town transitions committed"))
    }
}

struct TransitionTerrain<'a> {
    dimensions: [usize; 2],
    preset: Vec<u32>,
    outdoor: Vec<u32>,
    rows: &'a [[u8; LEVEL_PRESET_RECORD_SIZE]],
    archive: &'a str,
    stamps: Vec<[u32; 4]>,
}

impl TransitionTerrain<'_> {
    fn place_river(&mut self, column: usize) -> io::Result<()> {
        let [width, height] = self.dimensions;
        for y in 0..height {
            for side in 0..2 {
                let x = column + side;
                let cell = y * width + x;
                let slot = river_slot(self.preset[cell], self.outdoor[cell], side)?;
                self.stamp(x, y, 26 + side as u32, slot)?;
            }
        }
        Ok(())
    }

    fn place_crossing(
        &mut self,
        column: usize,
        offset: usize,
        probes: &mut Vec<[u32; 2]>,
    ) -> io::Result<()> {
        let [width, height] = self.dimensions;
        let usable = height - 2;
        for i in 0..usable {
            let y = (offset + i) % usable + 1;
            let cell = y * width + column;
            let eligible = self.outdoor[cell - 1] & 0x1b81 == 0
                && self.outdoor[cell + 2] & 0x1b81 == 0
                && self.outdoor[cell] & 0xf0000 == 0x30000
                && self.outdoor[cell + 1] & 0xf0000 == 0x30000;
            probes.push([y as u32, u32::from(eligible)]);
            if eligible {
                self.stamp(column, y, 28, 1)?;
                self.stamp(column + 1, y, 28, 2)?;
                break;
            }
        }
        Ok(())
    }

    fn stamp(&mut self, x: usize, y: usize, def: u32, slot: u32) -> io::Result<()> {
        let [w, h] = self.qualified_footprint(def, slot)?;
        let [width, height] = self.dimensions;
        if x + w > width || y + h > height {
            return Err(unsupported(
                "town transition footprint leaves the Blood Moor grid",
            ));
        }
        // Replace the physical file nibble over the rectangle. Only the first cell retains the Def.
        for dy in 0..h {
            for dx in 0..w {
                let cell = (y + dy) * width + x + dx;
                self.outdoor[cell] = (self.outdoor[cell] & !0xf0000) | 0x200 | (slot << 16);
                self.preset[cell] = 0;
            }
        }
        self.preset[y * width + x] = def;
        self.stamps.push([x as u32, y as u32, def, slot]);
        Ok(())
    }

    fn qualified_footprint(&self, def: u32, slot: u32) -> io::Result<[usize; 2]> {
        let row = self
            .rows
            .get(def as usize)
            .ok_or_else(|| unsupported("missing town transition LvlPrest row"))?;
        let field = |offset| u32::from_le_bytes(word(row, offset));
        let size = [field(PRESET_SIZE_X_OFFSET), field(PRESET_SIZE_Y_OFFSET)];
        let expected = physical_member(def, slot)?;
        if field(PRESET_DEF_OFFSET) != def
            || field(PRESET_LEVEL_ID_OFFSET) != 0
            || field(PRESET_EXPANSION_OFFSET) != 0
            || size != if def == 2 { [8, 40] } else { [8, 8] }
        {
            return Err(unsupported(
                "unqualified town transition preset or footprint",
            ));
        }
        // Files controls the random tracker. These calls always provide a physical slot.
        let start = PRESET_FILE_OFFSET + slot as usize * FILE_SLOT_SIZE;
        let declaration = MemberDeclaration::from_slot(
            &row[start..start + FILE_SLOT_SIZE],
            DeclarationSource::TableSlot {
                table: LEVEL_PRESETS_MEMBER,
                archive: self.archive.to_owned(),
                ordinal: def as i32,
                slot: slot as usize,
            },
            true,
        )?;
        if !declaration
            .name
            .eq_ignore_ascii_case(&format!(r"DATA\GLOBAL\TILES\{expected}"))
        {
            return Err(unsupported("unqualified town transition physical slot"));
        }
        Ok(size.map(|v| (v / 8) as usize))
    }
}

// Variant pairs start at preset 4. Each column reads its own word from the pair selected by the
// anchor before stamping.
fn river_slot(preset: u32, outdoor: u32, side: usize) -> io::Result<u32> {
    const VARIANTS: [[u32; 2]; 12] = [
        [2, 2],
        [0, 3],
        [1, 1],
        [3, 0],
        [0, 2],
        [0, 1],
        [1, 0],
        [2, 0],
        [2, 3],
        [1, 3],
        [3, 1],
        [3, 2],
    ];
    match preset {
        0 => Ok(if outdoor & 0x100 != 0 { 0 } else { 3 }),
        7 if outdoor & 0xf0000 == 0x30000 => Ok(3),
        4..=15 => Ok(VARIANTS[(preset - 4) as usize][side]),
        _ => Err(unsupported("unqualified river column preset")),
    }
}

fn physical_member(def: u32, slot: u32) -> io::Result<&'static str> {
    match (def, slot) {
        (26, 0) => Ok(r"Act1\Outdoors\URiverC.ds1"),
        (26, 1) => Ok(r"Act1\Outdoors\URiverN.ds1"),
        (26, 2) => Ok(r"Act1\Outdoors\URiverS.ds1"),
        (26, 3) => Ok(r"Act1\Outdoors\URiver.ds1"),
        (27, 0) => Ok(r"Act1\Outdoors\LRiverC.ds1"),
        (27, 1) => Ok(r"Act1\Outdoors\LRiverN.ds1"),
        (27, 2) => Ok(r"Act1\Outdoors\LRiverS.ds1"),
        (27, 3) => Ok(r"Act1\Outdoors\LRiver.ds1"),
        (28, 1) => Ok(r"Act1\Outdoors\BridgeU.ds1"),
        (28, 2) => Ok(r"Act1\Outdoors\BridgeL.ds1"),
        (2, 1) => Ok(r"Act1\Town\TownETrans.ds1"),
        _ => Err(unsupported(
            "unqualified town transition Def or physical slot",
        )),
    }
}
