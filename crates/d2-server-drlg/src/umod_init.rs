//! The unique-modifier init records the room population hands to the live monsters.

/// Monster flags for possessed and ghostly variants.
pub const MONTYPE_POSSESSED: u16 = 0x20;
pub const MONTYPE_GHOSTLY: u16 = 0x40;

/// Whether a unique modifier has an initializer.
pub const fn has_init(umod: u8) -> bool {
    matches!(umod, 1 | 2 | 4 | 5 | 6 | 8 | 9 | 16 | 17 | 18 | 23 | 25 | 26 | 27 | 28 | 30 | 36 | 37 | 38 | 39 | 41)
}

/// Record each modifier, its apply flag and the monster's name seed and boss
/// number in initialization order. Aura enchantment reads both values before
/// the spawn process assigns their final values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UmodInit {
    pub umod: u8,
    pub apply: bool,
    pub name_seed: u16,
    pub boss_no: i16,
    /// GUID of the last monster present when population applied Aura Enchanted.
    pub aura_last_monster: Option<u32>,
}
