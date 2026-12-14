//! Validation and explicit-slot callbacks for the qualified outdoor substitutions.

use super::{secondary_border::BorderTemplate, unsupported};
use crate::{
    ds1_header::{Ds1Grid, Ds1Plane, Ds1SubstitutionGroup},
    preset_resources::{
        DeclarationSource, FILE_SLOT_SIZE, LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER,
        DataSource, MemberDeclaration, PRESET_DEF_OFFSET, PRESET_EXPANSION_OFFSET,
        PRESET_FILE_OFFSET, PRESET_SIZE_X_OFFSET, PRESET_SIZE_Y_OFFSET, compiled_rows,
        invalid_data, read_table, word,
    },
};
use std::io;

pub(super) fn first_rejection(
    pass: BorderTemplate,
    cell_at: impl Fn(u32, u32) -> [u32; 2],
    template: &Ds1Grid<'_>,
    group: Ds1SubstitutionGroup,
    [x, y]: [u32; 2],
) -> io::Result<Option<[u32; 7]>> {
    for dy in 0..group.size[1] {
        for dx in 0..group.size[0] {
            let (wall, floor) = plane_words(template, group.origin[0] + dx, group.origin[1] + dy)?;
            if pass == BorderTemplate::Middle && (wall & 1 != 0 || floor & 2 == 0) {
                return Err(unsupported("unqualified BorderMiddle validation predicate"));
            }
            let [preset, outdoor] = cell_at(x + dx as u32, y + dy as u32);
            let failure = if wall & 1 != 0 {
                let subindex = (wall >> 8) & 255;
                let required = 3 + subindex;
                // Local ID 62 (encoded 63) keeps the previous border.
                if subindex != 63 && preset != required {
                    Some([1, required, preset])
                } else if outdoor & 0x400 != 0 {
                    Some([2, 0, outdoor])
                } else {
                    None
                }
            } else if floor & 2 != 0 && outdoor & 0x1b81 != 0 {
                Some([3, 0, outdoor])
            } else {
                None
            };
            if let Some([reason, expected, actual]) = failure {
                return Ok(Some([x, y, reason, dx as u32, dy as u32, expected, actual]));
            }
        }
    }
    Ok(None)
}

pub(super) fn apply_callbacks<'a>(
    width: usize,
    preset: &mut [u32],
    outdoor: &mut [u32],
    writes: &mut Vec<[u32; 4]>,
    callbacks: impl IntoIterator<Item = &'a [u32; 6]>,
) {
    for &[x, y, old_preset, old_outdoor, new_preset, new_outdoor] in callbacks {
        if (new_preset, new_outdoor) != (old_preset, old_outdoor) {
            let cell = y as usize * width + x as usize;
            if new_preset == 0 {
                // Both the clear and blank callbacks clear the preset first.
                preset[cell] = 0;
                outdoor[cell] = new_outdoor;
            } else {
                outdoor[cell] = new_outdoor;
                preset[cell] = new_preset;
            }
        }
        // Spawn calls remain observable even when their grid words already match.
        if new_preset != 0 {
            writes.push([x, y, new_preset, 0]);
        }
    }
}

fn plane_words(grid: &Ds1Grid<'_>, x: usize, y: usize) -> io::Result<(u32, u32)> {
    let wall = grid.cell(Ds1Plane::Wall(0), x, y).map_err(invalid_data)?;
    let floor = grid.cell(Ds1Plane::Floor(0), x, y).map_err(invalid_data)?;
    Ok((wall, floor))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BorderAction {
    Keep,
    Clear,
    Blank,
    Stamp,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct BorderCallback {
    pub(crate) action: BorderAction,
    /// Destination X/Y, old preset/outdoor, final preset/outdoor.
    pub(crate) words: [u32; 6],
}

// The earlier passes expose the six words and refuse the keep sentinel. Type
// three retains the action too: a keep can preserve an existing nonzero preset.
impl From<BorderCallback> for [u32; 6] {
    fn from(cell: BorderCallback) -> Self {
        cell.words
    }
}

pub(super) fn replacement_callbacks<T: From<BorderCallback>>(
    pass: BorderTemplate,
    cell_at: impl Fn(u32, u32) -> [u32; 2],
    archives: &mut DataSource,
    template: &Ds1Grid<'_>,
    group: Ds1SubstitutionGroup,
    origin: [u32; 2],
    variant: u32,
) -> io::Result<Vec<T>> {
    let label = match pass {
        BorderTemplate::Middle => "BorderMiddle",
        BorderTemplate::Diag => "BorderDiag",
        BorderTemplate::Border => "BorderBorder",
        BorderTemplate::Cliffs => return Err(unsupported("unqualified BorderCliffs replacement")),
    };
    let source = read_table(archives, LEVEL_PRESETS_MEMBER)?;
    if !archives.is_shipped(&source.archive, "Patch_D2.mpq") {
        return Err(role_error(label, "LvlPrest winner"));
    }
    let rows = compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&source.bytes, LEVEL_PRESETS_MEMBER)?;
    let [width, height] = group.size;
    let first_x = group.origin[0] + (width + 1) * (variant as usize + 1);
    let mut callbacks = Vec::with_capacity(width * height);
    for dy in 0..height {
        for dx in 0..width {
            let (wall, floor) = plane_words(template, first_x + dx, group.origin[1] + dy)?;
            let x = origin[0] + dx as u32;
            let y = origin[1] + dy as u32;
            let [old_preset, old] = cell_at(x, y);
            let (action, preset, outdoor) = if wall & 1 != 0 {
                // Stamp Def 4 + subindex - 1 using physical slot 0 and flag 1.
                let subindex = (wall >> 8) & 255;
                if pass == BorderTemplate::Border && subindex == 63 {
                    (BorderAction::Keep, old_preset, old)
                } else {
                    let def = 3 + subindex;
                    qualify_stamp(rows, &source.archive, def, label)?;
                    (BorderAction::Stamp, def, (old & !0xf0000) | 0x201)
                }
            } else if floor & 2 != 0 {
                (BorderAction::Clear, 0, 0)
            } else if pass != BorderTemplate::Middle {
                (BorderAction::Blank, 0, 0x100)
            } else {
                return Err(unsupported("unqualified BorderMiddle blank-cell callback"));
            };
            callbacks.push(T::from(BorderCallback {
                action,
                words: [x, y, old_preset, old, preset, outdoor],
            }));
        }
    }
    Ok(callbacks)
}

fn qualify_stamp(
    rows: &[[u8; LEVEL_PRESET_RECORD_SIZE]],
    archive: &str,
    def: u32,
    label: &str,
) -> io::Result<()> {
    // All supported explicit border stamps set bit 0 and occupy one 8-tile cell.
    if !(4..=15).contains(&def) {
        return Err(role_error(label, "replacement preset"));
    }
    let row = rows.get(def as usize).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!("missing {label} LvlPrest row"),
        )
    })?;
    let field = |offset| u32::from_le_bytes(word(row, offset));
    if field(PRESET_DEF_OFFSET) != def
        || field(PRESET_EXPANSION_OFFSET) != 0
        || [field(PRESET_SIZE_X_OFFSET), field(PRESET_SIZE_Y_OFFSET)] != [8, 8]
    {
        return Err(role_error(label, "replacement footprint or row"));
    }
    // Files governs automatic cycling. This callback names the physical slot itself.
    let declaration = MemberDeclaration::from_slot(
        &row[PRESET_FILE_OFFSET..PRESET_FILE_OFFSET + FILE_SLOT_SIZE],
        DeclarationSource::TableSlot {
            table: LEVEL_PRESETS_MEMBER,
            archive: archive.to_owned(),
            ordinal: def as i32,
            slot: 0,
        },
        true,
    )?;
    if !declaration.name.eq_ignore_ascii_case(&format!(
        r"DATA\GLOBAL\TILES\Act1\Outdoors\Bord{}.ds1",
        def - 3
    )) {
        return Err(role_error(label, "physical slot zero"));
    }
    Ok(())
}

fn role_error(label: &str, detail: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("unqualified {label} {detail}"),
    )
}
