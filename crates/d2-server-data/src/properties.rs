//! Compiled property slots and definitions shared by items and monsters.

pub const PROPERTIES_MEMBER: &str = r"data\global\excel\properties.bin";
/// Property row size.
pub const PROPERTIES_STRIDE: usize = 0x2E;
pub const PROPERTY_GROUPS_MEMBER: &str = r"data\global\excel\propertygroups.bin";
/// Linked group ID and pick mode, then eight property, parameter, value and weight tuples.
pub const PROPERTY_GROUP_STRIDE: usize = 8 + 8 * 24;

/// Property code, parameter, minimum and maximum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Property {
    pub code: i32,
    pub param: i32,
    pub min: i32,
    pub max: i32,
}

impl Property {
    pub fn at(row: &[u8], at: usize) -> Self {
        let field = |i: usize| i32::from_le_bytes(row[i..i + 4].try_into().unwrap());
        Self { code: field(at), param: field(at + 4), min: field(at + 8), max: field(at + 12) }
    }
}

/// Property row (0x2E) with seven slots each for set (0x02), value (0x0A), function (0x18) and stat
/// (0x20).
#[derive(Clone, Debug)]
pub struct PropertyRow(pub Vec<u8>);

impl PropertyRow {
    pub fn set(&self, k: usize) -> u8 {
        self.0[0x02 + k]
    }
    pub fn val(&self, k: usize) -> u16 {
        let at = 0x0A + 2 * k;
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }
    pub fn func(&self, k: usize) -> u8 {
        self.0[0x18 + k]
    }
    pub fn stat(&self, k: usize) -> u16 {
        let at = 0x20 + 2 * k;
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }
}
