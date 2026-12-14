//! Installed LvlSub dispatch and the candidate shuffle used by the cold outdoor passes.

use crate::{
    ds1_header::{Ds1Grid, Ds1SubstitutionGroup},
    preset_resources::{
        DeclarationSource, DataSource, MemberDeclaration, compiled_rows, invalid_data,
        read_collision_source, read_table, word,
    },
    seed::Seed,
};
use std::io;

const LEVEL_SUB_MEMBER: &str = r"data\global\excel\lvlsub.bin";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BorderTemplate {
    Cliffs,
    Middle,
    Diag,
    Border,
}

impl BorderTemplate {
    /// The LvlSub `Type` (row) of the template.
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Cliffs => 0,
            Self::Middle => 1,
            Self::Diag => 2,
            Self::Border => 3,
        }
    }

    /// The installed LvlSub `BordType` that [`Self::load`] qualifies.
    pub(crate) fn bord_type(self) -> i32 {
        match self {
            Self::Cliffs | Self::Diag => 1,
            Self::Middle => 0,
            Self::Border => 2,
        }
    }

    pub(crate) fn load(
        self,
        archives: &mut DataSource,
    ) -> io::Result<(Ds1Grid<'static>, Vec<Ds1SubstitutionGroup>)> {
        let (index, bord_type, extent, name, selector) = match self {
            Self::Cliffs => (0, 1, [47, 74], "BorderCliffs", "type-zero"),
            Self::Middle => (1, 0, [90, 55], "BorderMiddle", "type-one"),
            Self::Diag => (2, 1, [14, 35], "BorderCorner", "type-two"),
            Self::Border => (3, 2, [65, 103], "BorderBorder", "type-three"),
        };
        let source = read_table(archives, LEVEL_SUB_MEMBER)?;
        let rows = compiled_rows::<0x15c>(&source.bytes, LEVEL_SUB_MEMBER)?;
        // The type index points to its last contiguous run. This pass has one row followed by a
        // different type.
        let row_type = |row: &[u8; 0x15c]| i32::from_le_bytes(word(row, 0));
        if !archives.is_shipped(&source.archive, "Patch_D2.mpq")
            || rows.len() != 34
            || (0..=index + 1).any(|i| row_type(&rows[i]) != i as i32)
            || rows[index + 1..]
                .iter()
                .any(|r| row_type(r) <= index as i32)
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unqualified installed LvlSub {selector} dispatch"),
            ));
        }
        let row = &rows[index];
        let field = |offset| i32::from_le_bytes(word(row, offset));
        if [
            field(0x40),
            field(0x44),
            field(0x48),
            field(0x4c),
            field(0x158),
        ] != [0, bord_type, 0, 1, 0]
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unqualified LvlSub {selector} border settings"),
            ));
        }
        let declaration = MemberDeclaration::from_slot(
            &row[4..0x40],
            DeclarationSource::TableSlot {
                table: LEVEL_SUB_MEMBER,
                archive: source.archive,
                ordinal: index as i32,
                slot: 0,
            },
            true,
        )?;
        if !declaration
            .name
            .eq_ignore_ascii_case(&format!(r"DATA\GLOBAL\TILES\Act1\Outdoors\{name}.ds1"))
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unqualified {selector} {name} declaration"),
            ));
        }
        let (member, grid) = read_collision_source(archives, declaration)?;
        if !archives.is_shipped(&member.archive, "d2data.mpq")
            || grid.source_version_and_act() != (17, 0)
            || grid.source_tag_and_dependency_count() != (Some(2), 1)
            || grid.bounds() != [0..extent[0], 0..extent[1]]
            || grid.wall_layers() != 1
            || grid.floor_layers() != 1
            || grid.source_object_count() != Some(0)
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unqualified installed {name} DS1 layout"),
            ));
        }
        let groups = grid.v17_substitution_groups().map_err(invalid_data)?;
        Ok((grid, groups))
    }
}

/// Enumerate origins with X varying fastest. Swap two random indices per origin, completing the
/// shuffle before validation.
pub(crate) fn shuffled_origins(width: usize, height: usize, seed: &mut Seed) -> Vec<[u32; 2]> {
    let mut origins: Vec<_> = (0..height)
        .flat_map(|y| (0..width).map(move |x| [x as u32, y as u32]))
        .collect();
    let count = origins.len() as i32;
    for _ in 0..count {
        let a = seed.draw_below(count) as usize;
        let b = seed.draw_below(count) as usize;
        origins.swap(a, b);
    }
    origins
}
