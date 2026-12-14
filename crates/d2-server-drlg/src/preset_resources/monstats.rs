//! Monster stat selection shared by population and live initialization.

use std::{io, sync::Arc};

use super::{DataSource, compiled_rows, read_table};
use crate::properties::{PROPERTIES_MEMBER, PROPERTIES_STRIDE, Property, PropertyRow};
use crate::seed::Seed;

/// Map hireling classes to types 1 through 4 for Acts I, II, III and V. Both Act V classes share
/// type 4. Other classes return zero.
pub fn merc_type(class_id: i32) -> i32 {
    match class_id {
        271 => 1,
        338 => 2,
        359 => 3,
        560 | 561 => 4,
        _ => 0,
    }
}

/// Hirelings always use the Normal stat columns.
pub fn init_difficulty(class: i32, difficulty: u8) -> usize {
    if merc_type(class) != 0 { 0 } else { usize::from(difficulty.min(2)) }
}

/// Some monsters require a second, small collision footprint. Return its center and mask.
/// Creation allows the special case that an AI check at an existing unit must still test.
pub fn spawn_clearance(base: i32, count: i32, [x, y]: [i32; 2], allow_special: bool) -> Option<([i32; 2], u16)> {
    if !(0..count).contains(&base) {
        return None;
    }
    match base {
        0xCE => Some(([x, y + 3], 0x3C01)),
        0xE4 => Some(([x, y + 2], 0x3C01)),
        0x12A if !allow_special => Some(([x, y], 0x3C01)),
        0x14E => Some(([x - 2, y - 2], 0x1C0)),
        0x210 => Some(([x + 2, y + 4], 0x3C01)),
        _ => None,
    }
}

const MONPROP_MEMBER: &str = r"data\global\excel\monprop.bin";
pub const MONPROP_STRIDE: usize = 0x138;

#[derive(Debug)]
struct Entry {
    chance: u8,
    stat: u16,
    set: bool,
    min: i32,
    max: i32,
}

#[derive(Debug)]
pub struct MonProps {
    entries: [Vec<Entry>; 3],
}

impl MonProps {
    /// Look up the signed MonProp link in a MonStats row.
    pub fn for_class(row: &[u8], props: &[Arc<Self>]) -> Option<Arc<Self>> {
        let id = i16::from_le_bytes([row[0x1a], row[0x1b]]);
        props.get(usize::try_from(id).ok()?).cloned()
    }

    pub fn read(archives: &mut DataSource) -> io::Result<Vec<Arc<Self>>> {
        Self::parse(
            &read_table(archives, MONPROP_MEMBER)?.bytes,
            &read_table(archives, PROPERTIES_MEMBER)?.bytes,
        )
    }

    pub fn parse(monprop: &[u8], properties: &[u8]) -> io::Result<Vec<Arc<Self>>> {
        let rows = compiled_rows::<MONPROP_STRIDE>(monprop, "monprop.bin")?;
        let props = compiled_rows::<PROPERTIES_STRIDE>(properties, "properties.bin")?;
        let props: Vec<_> = props.iter().map(|p| PropertyRow(p.to_vec())).collect();
        Ok(rows.iter().map(|row| {
            let entries = std::array::from_fn(|difficulty| {
                let mut entries = Vec::new();
                for slot in 0..6 {
                    let index = 6 * difficulty + slot;
                    let prop = Property::at(row, 4 + 16 * index);
                    if prop.code < 0 {
                        break;
                    }
                    let Some(def) = props.get(prop.code as usize) else { continue };
                    // Legacy MonProp uses single-stat properties. Functions 1 and 8 roll the
                    // range on the monster. Function 17 prefers a nonzero parameter for fade.
                    let (min, max) = match def.func(0) {
                        17 if prop.param != 0 => (prop.param, prop.param),
                        1 | 8 | 17 => (prop.min.min(prop.max), prop.min.max(prop.max)),
                        _ => continue,
                    };
                    entries.push(Entry { chance: row[0x124 + index], stat: def.stat(0), set: def.set(0) != 0, min, max });
                }
                entries
            });
            Arc::new(Self { entries })
        }).collect())
    }

    /// Run all chance and value rolls in slot order. Placement only needs the resulting
    /// seed. Live initialization also applies each selected stat to the monster.
    pub fn roll(&self, difficulty: usize, seed: &mut Seed, mut selected: impl FnMut(u16, bool, i32)) {
        for entry in &self.entries[difficulty] {
            if entry.chance != 0 && seed.draw() % 100 >= u32::from(entry.chance) {
                continue;
            }
            selected(entry.stat, entry.set, seed.roll_range_inclusive(entry.min, entry.max));
        }
    }
}
