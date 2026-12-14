//! Roll monster appearance from per-level champion variants and individual component choices.

use crate::seed::Seed;

/// The MonStats2 inputs of the component code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ComponentRow {
    /// Variant counts per slot (HDv..S8v) at 0x15.
    pub(crate) counts: [u8; 16],
    /// Champion pack shift count at 0x25.
    pub(crate) pack_shift: u8,
    /// `TotalPieces` (0xEC).
    pub(crate) total_pieces: u8,
}

/// Level roster entry holding up to three appearance sets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RegionField {
    pub(crate) class_id: u16,
    pub rarity: u8,
    /// The byte at 0x03: the number of rolled variant sets.
    pub(crate) count: u8,
    pub(crate) variants: [[u8; 16]; 3],
}

/// Up to 13 classes in the region roster.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonsterRegion {
    pub fields: Vec<RegionField>,
}

pub(crate) const REGION_FIELDS: usize = 13;

/// Classes excluded from the roster.
const NO_REGION_CLASSES: [i32; 4] = [0xC3, 0xC4, 0x126, 0x128];

impl MonsterRegion {
    /// Reuse an existing entry. Register and roll a new class only above two pieces. Otherwise use
    /// the next empty entry without registering it. A full roster has no free entry.
    pub(crate) fn initialize_spawn_count(&mut self, class_id: i32, row: &ComponentRow, unit_seed: &mut Seed) -> Option<RegionField> {
        if NO_REGION_CLASSES.contains(&class_id) {
            return None;
        }
        let class = class_id as u16;
        if let Some(field) = self.fields.iter().find(|f| f.class_id == class) {
            return Some(*field);
        }
        if self.fields.len() >= REGION_FIELDS {
            return None;
        }
        let mut field = RegionField::default();
        if row.total_pieces > 2 {
            field.class_id = class;
            roll_champion_pack(unit_seed, &mut field, row, 3);
            self.fields.push(field);
        }
        Some(field)
    }
}

/// Fill up to `champions` additional sets. Roll all variable slots for the first set, then copy it
/// and reroll two variable slots per set. Retry duplicates while attempts remain.
pub(crate) fn roll_champion_pack(seed: &mut Seed, field: &mut RegionField, row: &ComponentRow, champions: i32) {
    let mut existing = i32::from(field.count);
    let free = 1i32.wrapping_shl(u32::from(row.pack_shift)).wrapping_sub(existing);
    let mut champions = champions.min(free);
    if champions <= 0 {
        return;
    }
    if existing + champions > 3 {
        champions = 3 - existing;
    }
    if champions <= 0 {
        return;
    }
    let counts = row.counts;
    if field.count == 0 {
        for (slot, &count) in counts.iter().enumerate() {
            field.variants[0][slot] = if count <= 1 { 0 } else { seed.draw_below(i32::from(count)) as u8 };
        }
        field.count += 1;
        existing += 1;
        champions -= 1;
    }
    if champions == 0 {
        return;
    }
    let eligible: Vec<u8> = (0..16u8).filter(|&slot| counts[usize::from(slot)] > 1).collect();
    let (first, second) = match eligible.len() {
        0 => return,
        1 => (eligible[0], eligible[0]),
        n => {
            let mut pool = eligible.clone();
            let pick = seed.draw_below(n as i32) as usize;
            let first = pool[pick];
            pool[pick] = pool[n - 1];
            let second = pool[seed.draw_below(n as i32 - 1) as usize];
            (first, second)
        }
    };
    let roll = |seed: &mut Seed, slot: u8| -> u8 {
        let count = counts[usize::from(slot)];
        if count == 0 { 0 } else { seed.draw_below(i32::from(count)) as u8 }
    };
    for _ in 0..champions {
        let next = existing as usize;
        let mut set = field.variants[0];
        let mut retries = 3i32;
        loop {
            set[usize::from(first)] = roll(seed, first);
            if first != second {
                set[usize::from(second)] = roll(seed, second);
            }
            let mut duplicate = false;
            if field.count == 0 {
                break;
            }
            for earlier in &field.variants[..usize::from(field.count)] {
                if *earlier == set {
                    retries -= 1;
                    duplicate = true;
                }
            }
            if !duplicate || retries == 0 {
                break;
            }
        }
        field.variants[next] = set;
        field.count += 1;
        existing += 1;
    }
}

/// Roll components and apply class overrides for 0x137 and 0x138.
pub(crate) fn roll_component_appearance(field: Option<&RegionField>, row: &ComponentRow, class_id: i32, seed: &mut Seed) -> [u8; 16] {
    let mut components = [0u8; 16];
    match field {
        Some(field) if field.count > 0 => {
            let pick = seed.draw_below(i32::from(field.count)) as usize;
            components = field.variants[pick];
        }
        _ => {
            for (slot, &count) in row.counts.iter().enumerate() {
                components[slot] = if count == 0 { 0 } else { seed.draw_below(i32::from(count)) as u8 };
            }
        }
    }
    match class_id {
        0x137 => components[10] = seed.draw_below(4) as u8,
        0x138 => {
            let value = seed.draw_below(4) as u8;
            components[10] = value;
            components[11] = value;
        }
        _ => {}
    }
    components
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(counts: [u8; 16], pack_shift: u8, total_pieces: u8) -> ComponentRow {
        ComponentRow { counts, pack_shift, total_pieces }
    }

    // Check the variant choices and seed advancement together.
    #[test]
    fn per_slot_roll_draws_once_per_nonzero_slot() {
        let counts = [1, 2, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut seed = Seed::from_words(2, u32::MAX);
        let mut reference = seed.clone();
        let components = roll_component_appearance(None, &row(counts, 0, 0), 5, &mut seed);
        let a = reference.draw() & 0;
        let b = reference.draw() & 1;
        let c = reference.draw() % 3;
        assert_eq!(components[..3], [a as u8, b as u8, c as u8]);
        assert_eq!(seed, reference);
    }

    #[test]
    fn region_field_selects_one_set() {
        let mut field = RegionField { class_id: 5, count: 3, ..RegionField::default() };
        field.variants[2][0] = 7;
        let mut seed = Seed::from_words(2, u32::MAX);
        let mut reference = seed.clone();
        let pick = reference.draw() % 3;
        let components = roll_component_appearance(Some(&field), &row([0; 16], 0, 0), 5, &mut seed);
        assert_eq!(components, field.variants[pick as usize]);
        assert_eq!(seed, reference);
    }

    #[test]
    fn first_cold_plains_fallen_rolls_the_sets_before_selecting_one() {
        // Only the right hand, shield and first special component vary for Fallen.
        let mut counts = [0; 16];
        counts[5] = 3;
        counts[7] = 4;
        counts[8] = 2;
        let fallen = row(counts, 2, 6);
        let mut region = MonsterRegion::default();
        let mut seed = Seed::from_initial(0x4e8c_307c);
        let mut expected = seed.clone();
        let field = region.initialize_spawn_count(19, &fallen, &mut seed).unwrap();
        let pieces = |set: [u8; 16]| [set[5], set[7], set[8]];
        assert_eq!(field.count, 3);
        assert_eq!(field.variants.map(pieces), [[1, 2, 1], [1, 3, 1], [1, 1, 1]]);
        assert_eq!(pieces(roll_component_appearance(Some(&field), &fallen, 19, &mut seed)), [1, 3, 1]);
        // Three base rolls, two slot choices, two pairs of rerolls and one selection.
        for _ in 0..10 {
            expected.draw();
        }
        assert_eq!(seed, expected);

        let mut next = Seed::from_initial(0x7768_2538);
        let mut expected = next.clone();
        let reused = region.initialize_spawn_count(19, &fallen, &mut next).unwrap();
        assert_eq!(reused, field);
        assert_eq!(pieces(roll_component_appearance(Some(&reused), &fallen, 19, &mut next)), [1, 2, 1]);
        expected.draw();
        assert_eq!(next, expected);
    }

    #[test]
    fn champion_pack_shift_limits_sets() {
        // A shift of zero allows one set: the first-set pass only.
        let counts = [2, 1, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut field = RegionField::default();
        let mut seed = Seed::from_words(9, 666);
        let mut reference = seed.clone();
        roll_champion_pack(&mut seed, &mut field, &row(counts, 0, 3), 3);
        assert_eq!(field.count, 1);
        assert_eq!(field.variants[0][0], (reference.draw() & 1) as u8);
        assert_eq!(field.variants[0][2], (reference.draw() & 3) as u8);
        assert_eq!(seed, reference);
    }

    #[test]
    fn region_lookup_registers_multi_piece_classes_only() {
        let mut region = MonsterRegion::default();
        let mut seed = Seed::from_words(9, 666);
        let two = row([2; 16], 2, 2);
        assert_eq!(region.initialize_spawn_count(5, &two, &mut seed).map(|f| f.count), Some(0));
        assert!(region.fields.is_empty());
        let three = row([2; 16], 2, 3);
        let field = region.initialize_spawn_count(5, &three, &mut seed).expect("field");
        assert_eq!((field.class_id, field.count), (5, 3));
        assert_eq!(region.fields.len(), 1);
        assert_eq!(region.initialize_spawn_count(0xC3, &three, &mut seed), None);
    }

    #[test]
    fn bit_widths() {
        assert_eq!([0, 1, 2, 3, 4, 5, 8, 9].map(d2_gs::monsters::component_bits), [1, 1, 1, 2, 2, 3, 3, 4]);
    }
}
