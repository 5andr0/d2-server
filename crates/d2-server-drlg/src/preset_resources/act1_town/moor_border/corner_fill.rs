//! Place the first cave entrance while filling Blood Moor corners.

use super::{PrimaryBorder, unsupported};
use crate::preset_resources::{
    DeclarationSource, FILE_SLOT_SIZE, LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER,
    DataSource, MemberDeclaration, PRESET_DEF_OFFSET, PRESET_EXPANSION_OFFSET,
    PRESET_FILE_OFFSET, PRESET_FILES_OFFSET, PRESET_LEVEL_ID_OFFSET, PRESET_SIZE_X_OFFSET,
    PRESET_SIZE_Y_OFFSET, compiled_rows, read_table, word,
};
use std::io;

const DEN_ENTRANCE: u32 = 52;

impl PrimaryBorder {
    pub(crate) fn first_corner_fill(
        &mut self,
        archives: &mut DataSource,
    ) -> io::Result<[u32; 4]> {
        if let Some(stamp) = self.corner_fill {
            return Ok(stamp);
        }
        if !self.border_cliffs.as_ref().is_some_and(|p| p.is_complete()) {
            return Err(unsupported(
                "corner fill requires the completed BorderCliffs pass",
            ));
        }
        let flags = self.wilderness_flags;
        // The committed east placement skips the earlier column and corner
        // searches and reaches the level-2 cave entrance with bit 0x40 clear.
        if flags != 0x410 {
            return Err(unsupported("unqualified Blood Moor corner-fill flags"));
        }
        let files = cave_files(archives)?;
        let [width, height] = self.dimensions.map(|v| v as u32);
        let roll = self.level_seed.draw();
        let x = if roll & 1 != 0 {
            3
        } else {
            width - (4 | (!(flags >> 4) & 1))
        };
        let y = if roll & 2 != 0 { 3 } else { height - 4 };
        let stamp = self.spawn_one_cell(x, y, DEN_ENTRANCE, files);
        self.wilderness_flags |= 0x40;
        self.corner_fill = Some(stamp);
        Ok(stamp)
    }
}

fn cave_files(archives: &mut DataSource) -> io::Result<u32> {
    let source = read_table(archives, LEVEL_PRESETS_MEMBER)?;
    let rows = compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&source.bytes, LEVEL_PRESETS_MEMBER)?;
    let row = rows
        .get(DEN_ENTRANCE as usize)
        .ok_or_else(|| unsupported("missing cave entrance LvlPrest row"))?;
    let field = |offset| u32::from_le_bytes(word(row, offset));
    let files = field(PRESET_FILES_OFFSET);
    if !archives.is_shipped(&source.archive, "Patch_D2.mpq")
        || field(PRESET_DEF_OFFSET) != DEN_ENTRANCE
        || field(PRESET_LEVEL_ID_OFFSET) != 0
        || field(PRESET_EXPANSION_OFFSET) != 0
        || [field(PRESET_SIZE_X_OFFSET), field(PRESET_SIZE_Y_OFFSET)] != [8, 8]
        || files != 2
    {
        return Err(unsupported("unqualified Blood Moor cave entrance preset"));
    }
    let declaration = MemberDeclaration::from_slot(
        &row[PRESET_FILE_OFFSET..PRESET_FILE_OFFSET + FILE_SLOT_SIZE],
        DeclarationSource::TableSlot {
            table: LEVEL_PRESETS_MEMBER,
            archive: source.archive,
            ordinal: DEN_ENTRANCE as i32,
            slot: 0,
        },
        true,
    )?;
    if !declaration
        .name
        .eq_ignore_ascii_case(r"DATA\GLOBAL\TILES\Act1\Caves\DenEnt.ds1")
    {
        return Err(unsupported(
            "unqualified Blood Moor cave entrance declaration",
        ));
    }
    Ok(files)
}
