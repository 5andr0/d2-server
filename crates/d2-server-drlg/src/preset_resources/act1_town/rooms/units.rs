use std::io;

use crate::data_source::DataSource;

use crate::{
    ds1_header::Ds1Grid,
    preset_resources::{compiled_rows, invalid_data, read_table, table_records, word},
    seed::Seed,
};

use super::{PresetUnit, PresetUnitKind, ROOM_SIZE};

const OBJECTS_MEMBER: &str = r"data\global\excel\objects.bin";
const OBJECT_PRESET_MEMBER: &str = r"data\global\excel\objpreset.bin";
const MON_PRESET_MEMBER: &str = r"data\global\excel\monpreset.bin";
const MON_STATS_MEMBER: &str = r"data\global\excel\monstats.bin";
const SUPER_UNIQUES_MEMBER: &str = r"data\global\excel\superuniques.bin";
const OBJECTS_RECORD_SIZE: usize = 0x1c0;
const OBJECT_SUBCLASS_OFFSET: usize = 0x167;
const OBJECT_PRESET_COUNT: i32 = 150;
const OBJECT_SCAN_CLASS_LIMIT: i32 = 0x23d;

// Map 150 DS1 object preset indices per act to object classes.
pub(crate) const OBJECT_PRESETS: [[i32; OBJECT_PRESET_COUNT as usize]; 5] = [
    [
        12, 37, 39, 35, 36, 5, 17, 18, 19, 20, 21, 22, 30, 70, 70, 69, 69, 29, 31, 33, 34, 37, 61,
        65, 66, 8, 26, 28, 82, 2, 81, 84, 83, 78, 61, 103, 108, 119, 580, 130, 159, 163, 169, 160,
        161, 162, 104, 105, 106, 107, 179, 180, 119, 157, 247, 248, 155, 174, 175, 139, 140, 141,
        144, 6, 240, 241, 242, 54, 55, 56, 57, 58, 171, 178, 239, 245, 250, 111, 138, 132, 164, 165,
        77, 85, 86, 262, 263, 264, 265, 50, 51, 79, 53, 1, 3, 7, 46, 38, 256, 257, 258, 129, 267,
        268, 269, 581, 351, 352, 353, 374, 385, 397, 321, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        74, 37, 192, 304, 305, 306, 101, 102, 78, 103, 156, 580, 132, 129, 357, 153, 121, 122, 229,
        230, 196, 267, 261, 149, 269, 4, 9, 52, 94, 95, 142, 143, 5, 6, 87, 88, 146, 146, 147, 148,
        240, 241, 242, 243, 176, 177, 198, 246, 29, 160, 161, 162, 273, 283, 85, 86, 109, 116, 134,
        135, 136, 150, 151, 172, 173, 279, 280, 281, 282, 166, 167, 113, 137, 89, 104, 105, 106,
        107, 154, 171, 178, 270, 271, 272, 266, 274, 244, 284, 288, 298, 289, 296, 297, 287, 286,
        285, 290, 291, 292, 293, 294, 295, 133, 303, 299, 300, 301, 302, 581, 354, 582, 314, 315,
        316, 317, 323, 322, 110, 112, 114, 355, 356, 357, 351, 352, 353, 152, 374, 387, 389, 390,
        391, 388, 397, 402, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        117, 237, 580, 130, 102, 37, 160, 161, 162, 104, 105, 106, 107, 194, 195, 193, 207, 211,
        210, 234, 214, 215, 213, 228, 216, 227, 217, 235, 218, 219, 220, 221, 223, 224, 267, 269,
        581, 170, 325, 184, 190, 191, 197, 199, 200, 201, 202, 206, 278, 120, 130, 326, 158, 271,
        272, 327, 328, 329, 330, 331, 332, 333, 334, 335, 336, 5, 6, 176, 240, 241, 181, 183, 246,
        185, 186, 187, 188, 203, 204, 205, 208, 209, 169, 323, 324, 196, 212, 225, 244, 351, 352,
        353, 360, 361, 362, 365, 251, 252, 208, 283, 367, 366, 368, 341, 342, 343, 344, 374, 370,
        378, 379, 386, 397, 405, 407, 406, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        238, 580, 267, 269, 581, 573, 573, 573, 345, 346, 347, 348, 349, 350, 351, 352, 353, 358,
        359, 363, 259, 373, 372, 374, 236, 249, 226, 231, 232, 93, 97, 123, 124, 96, 225, 233, 222,
        125, 126, 127, 128, 375, 376, 254, 253, 342, 255, 392, 393, 394, 395, 396, 398, 397, 399,
        401, 400, 380, 383, 384, 296, 297, 403, 102, 408, 409, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        452, 453, 338, 337, 267, 374, 482, 39, 35, 36, 33, 34, 38, 102, 411, 438, 412, 435, 436,
        440, 441, 441, 442, 429, 420, 431, 430, 413, 432, 433, 418, 419, 424, 425, 416, 414, 415,
        427, 428, 421, 422, 423, 426, 451, 267, 443, 444, 445, 446, 447, 448, 450, 451, 459, 460,
        461, 462, 482, 473, 455, 456, 457, 458, 463, 464, 465, 466, 467, 468, 469, 470, 471, 472,
        477, 479, 480, 481, 483, 484, 485, 486, 487, 454, 437, 508, 488, 493, 493, 495, 497, 499,
        503, 509, 512, 489, 490, 514, 515, 493, 498, 513, 494, 496, 511, 500, 501, 502, 504, 505,
        506, 507, 510, 160, 161, 162, 269, 523, 434, 496, 496, 496, 527, 528, 538, 539, 542, 543,
        546, 547, 548, 549, 550, 551, 552, 555, 553, 554, 557, 541, 544, 559, 560, 564, 567, 568,
        536, 537, 563, 570, 397,
    ],
];

pub(crate) struct DecodedUnit {
    kind: PresetUnitKind,
    class_id: i32,
    local_position: [i32; 2],
    flags: u32,
    source_index: usize,
    draw: Option<Inclusion>,
    /// NPC path as (action, x, y) in DS1 subtiles.
    map_ai: Option<Vec<(i32, i32, i32)>>,
}

/// Per-class inclusion rule evaluated on one level draw.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Inclusion {
    DivisibleByThree,
    LowBits { mask: u32, accept_zero: bool },
}

impl Inclusion {
    fn accepts(&self, seed: &mut Seed) -> bool {
        self.accepts_low(seed.draw())
    }

    /// The test on an already drawn low word.
    pub(crate) fn accepts_low(&self, low: u32) -> bool {
        match *self {
            Self::DivisibleByThree => low % 3 == 0,
            Self::LowBits { mask, accept_zero } => (low & mask == 0) == accept_zero,
        }
    }

    /// The object rules: classes 0xc4/0x105 on an even draw, 0x245 unless the low two bits are 0.
    pub(crate) fn for_object(class_id: i32) -> Option<Self> {
        match class_id {
            0xc4 | 0x105 => Some(Self::LowBits {
                mask: 1,
                accept_zero: true,
            }),
            0x245 => Some(Self::LowBits {
                mask: 3,
                accept_zero: false,
            }),
            _ => None,
        }
    }
}

impl DecodedUnit {
    pub(super) fn copy_to_map(&self, origin: [i32; 2], seed: &mut Seed) -> Option<PresetUnit> {
        if self.draw.as_ref().is_some_and(|rule| !rule.accepts(seed)) {
            return None;
        }
        let position = std::array::from_fn(|axis| {
            origin[axis]
                .wrapping_mul(5)
                .wrapping_add(self.local_position[axis])
        });
        Some(PresetUnit {
            kind: self.kind,
            class_id: self.class_id,
            mode: i32::from(self.kind == PresetUnitKind::Monster),
            position,
            flags: self.flags,
            source_index: self.source_index,
            // Translate path points by the same world offset as the unit.
            map_ai: self.map_ai.as_ref().map(|points| {
                points
                    .iter()
                    .map(|&(action, x, y)| (action, origin[0].wrapping_mul(5).wrapping_add(x), origin[1].wrapping_mul(5).wrapping_add(y)))
                    .collect()
            }),
        })
    }

    /// Consume one level draw for each conditional record.
    pub(crate) fn draws_level_seed(&self) -> bool {
        self.draw.is_some()
    }

    fn needs_object_flags(&self) -> bool {
        self.kind == PresetUnitKind::Object && self.class_id < OBJECT_SCAN_CLASS_LIMIT
    }
}

pub(crate) fn read(
    archives: &mut DataSource,
    grid: &Ds1Grid<'_>,
) -> io::Result<Vec<DecodedUnit>> {
    let count = grid.source_object_count().unwrap_or(0);
    let (version, act) = grid.source_version_and_act();
    let act = act.clamp(0, 4) as usize;
    let mut decoded = Vec::new();
    let mut monsters = None;
    for source_index in 0..count {
        let record = grid.source_object(source_index).map_err(invalid_data)?;
        let (kind, class_id, draw) = match record.kind {
            1 if version <= 4 => continue,
            1 => {
                let tables = match &mut monsters {
                    Some(tables) => tables,
                    empty => empty.insert(MonsterTables::read(archives)?),
                };
                match tables.resolve(act, record.id)? {
                    None => continue,
                    Some(Resolved::Monster(class_id)) => (
                        PresetUnitKind::Monster,
                        class_id,
                        tables.inclusion(class_id),
                    ),
                    Some(Resolved::Object(class_id)) => {
                        (PresetUnitKind::Object, class_id, Inclusion::for_object(class_id))
                    }
                }
            }
            2 => {
                let Some(class_id) = object_class(archives, version, act, record.id)? else {
                    continue;
                };
                (PresetUnitKind::Object, class_id, Inclusion::for_object(class_id))
            }
            _ if record.id < 0 => continue,
            kind => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!(
                        "DS1 record {source_index} has unsupported preset unit type {kind}"
                    ),
                ));
            }
        };
        decoded.push(DecodedUnit {
            kind,
            class_id,
            local_position: [record.x, record.y],
            flags: record.flags.unwrap_or(0) as u32,
            source_index,
            draw,
            map_ai: None,
        });
    }
    // Attach each nonempty path to the first preset at its DS1 position. The last file record is
    // first in the list.
    for (position, points) in grid.npc_paths().map_err(invalid_data)? {
        if points.is_empty() {
            continue;
        }
        if let Some(unit) = decoded.iter_mut().rev().find(|unit| unit.local_position == position) {
            unit.map_ai = Some(points);
        }
    }
    Ok(decoded)
}

/// From DS1 version 6, type-2 units index the act's preset table before direct classes.
pub(crate) fn object_class(archives: &mut DataSource, version: i32, act: usize, id: i32) -> io::Result<Option<i32>> {
    let class = if version >= 6 {
        if id < OBJECT_PRESET_COUNT {
            let class = OBJECT_PRESETS[act.min(4)].get(id as usize).ok_or_else(|| {
                invalid_data(format!("negative DS1 preset object index {id}"))
            })?;
            *class
        } else if act == 4 && (150..=153).contains(&id) && archives.is_native_d2r() {
            // These native indices overlap the start of the classic direct-class range.
            // ObjPreset indices are local to the one-based act and need not be in order.
            let presets = read_table(archives, OBJECT_PRESET_MEMBER)?;
            compiled_rows::<12>(&presets.bytes, OBJECT_PRESET_MEMBER)?
                .iter()
                .find(|row| i32::from_le_bytes(word(*row, 0)) == id && i32::from_le_bytes(word(*row, 4)) == 5)
                .map(|row| i32::from_le_bytes(word(row, 8)))
                .filter(|&class| class >= 0)
                .ok_or_else(|| invalid_data(format!("unresolved Act V object preset {id}")))?
        } else {
            id - OBJECT_PRESET_COUNT
        }
    } else if id == OBJECT_SCAN_CLASS_LIMIT {
        // Older DS1 files do not instantiate this placeholder.
        -1
    } else {
        id
    };
    Ok((class >= 0).then_some(class))
}

pub(crate) fn mark_object_cells(
    archives: &mut DataSource,
    units: &[DecodedUnit],
    [cols, rows]: [usize; 2],
    room_flags: &mut [u32],
) -> io::Result<()> {
    let mut objects = units
        .iter()
        .filter(|unit| unit.needs_object_flags())
        .peekable();
    if objects.peek().is_none() {
        return Ok(());
    }

    let table = read_table(archives, OBJECTS_MEMBER)?;
    let records = compiled_rows::<OBJECTS_RECORD_SIZE>(&table.bytes, OBJECTS_MEMBER)?;
    for unit in objects {
        let row = records.get(unit.class_id as usize).ok_or_else(|| {
            invalid_data(format!(
                "{OBJECTS_MEMBER} has no row for Act I preset class {}",
                unit.class_id
            ))
        })?;
        // Scan the original DS1 list, including classes rejected by the draw.
        if row[OBJECT_SUBCLASS_OFFSET] & 0x40 != 0 {
            let [x, y] = unit
                .local_position
                .map(|pos| (pos / 5 / ROOM_SIZE as i32) as usize);
            if x >= cols || y >= rows {
                return Err(invalid_data(format!(
                    "Act I DS1 object record {} has a scan cell outside BuildArea",
                    unit.source_index
                )));
            }
            room_flags[y * cols + x] |= 0x30000;
        }
    }
    Ok(())
}

/// Some monster indices in acts 2 and 4 resolve to objects.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Resolved {
    Monster(i32),
    Object(i32),
}

/// Monster preset records by DS1 act with offsets for the supported class ranges.
pub(crate) struct MonsterTables {
    /// Group monpreset.bin rows by the Act column (1 through 5).
    presets: [Vec<[u8; 4]>; 5],
    normal: i32,
    extras_begin: i32,
}

impl MonsterTables {
    pub(crate) fn read(archives: &mut DataSource) -> io::Result<Self> {
        let presets = read_table(archives, MON_PRESET_MEMBER)?;
        let rows = compiled_rows::<4>(&presets.bytes, MON_PRESET_MEMBER)?;
        let mut last_act = 1;
        for &[act, ..] in rows {
            if act < last_act || act > 5 {
                return Err(invalid_data(
                    "monpreset.bin act groups must be ordered in 1..=5",
                ));
            }
            last_act = act;
        }

        let stats = read_table(archives, MON_STATS_MEMBER)?;
        let (normal, _) = table_records(&stats.bytes, MON_STATS_MEMBER, 0x1a8)?;
        let uniques = read_table(archives, SUPER_UNIQUES_MEMBER)?;
        let (unique, _) = table_records(&uniques.bytes, SUPER_UNIQUES_MEMBER, 0x34)?;
        let extras_begin = normal
            .checked_add(unique.min(0x200))
            .ok_or_else(|| invalid_data("legacy monster class range overflow"))?;
        let presets = std::array::from_fn(|act| {
            rows.iter()
                .filter(|row| usize::from(row[0]) == act + 1)
                .copied()
                .collect()
        });
        Ok(Self {
            presets,
            normal,
            extras_begin,
        })
    }

    /// Resolve a type-1 unit's monster preset index for a zero-based DS1 act. Return `None` for
    /// discarded MonPreset types.
    pub(crate) fn resolve(&self, act: usize, id: i32) -> io::Result<Option<Resolved>> {
        if id < 0 {
            return Err(invalid_data(format!(
                "negative DS1 monster preset index {id}"
            )));
        }
        let class = match self.presets[act.min(4)].get(id as usize) {
            None => id,
            Some(&[_, kind, low, high]) => {
                let place = i32::from(u16::from_le_bytes([low, high]));
                let base = match kind {
                    0 => self.extras_begin,
                    1 if place < self.normal => 0,
                    2 if place < self.extras_begin - self.normal => self.normal,
                    1 | 2 => {
                        return Err(invalid_data(format!(
                            "monpreset.bin act {} index {id} has out-of-range Place {place} for type {kind}",
                            act + 1
                        )));
                    }
                    _ => return Ok(None),
                };
                base.checked_add(place)
                    .ok_or_else(|| invalid_data("preset monster class overflow"))?
            }
        };
        // The act index 2 and 4 remaps turn some monster presets into object presets.
        let object = match act {
            2 if class == self.checked(0x129) => Some(0x17e),
            2 if class == self.checked(0x16e) => Some(0x194),
            4 if (0..self.normal).contains(&class) => match class {
                0x202 => Some(0x1cd),
                0x219..=0x21b => Some(0x3f5 - class),
                _ => None,
            },
            _ => None,
        };
        Ok(Some(object.map_or(Resolved::Monster(class), Resolved::Object)))
    }

    /// Keep the ID when monstats.bin contains the row, otherwise return -1.
    fn checked(&self, id: i32) -> i32 {
        if (0..self.normal).contains(&id) { id } else { -1 }
    }

    /// This class requires a level draw for inclusion.
    pub(crate) fn is_conditional(&self, class_id: i32) -> bool {
        self.inclusion(class_id).is_some()
    }

    pub(crate) fn inclusion(&self, class_id: i32) -> Option<Inclusion> {
        if class_id < self.normal {
            return matches!(class_id, 0xcc | 0xcd | 0x173 | 0x174)
                .then_some(Inclusion::DivisibleByThree);
        }

        match class_id - self.extras_begin {
            0x21 => Some(Inclusion::LowBits {
                mask: 3,
                accept_zero: false,
            }),
            0x22 => Some(Inclusion::LowBits {
                mask: 1,
                accept_zero: false,
            }),
            0x23 => Some(Inclusion::LowBits {
                mask: 3,
                accept_zero: true,
            }),
            _ => None,
        }
    }
}
