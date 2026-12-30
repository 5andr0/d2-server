//! Apply direct monster properties once during live stat initialization.

use crate::item::statlist::unit_type;
use crate::preset_resources::monstats::MonProps;
use crate::seed::Seed;

use super::states::{StatList, StateRules, UnitStates};

pub(crate) fn apply(props: &MonProps, difficulty: usize, guid: u32, seed: &mut Seed, states: &mut UnitStates, rules: &StateRules) {
    props.roll(difficulty, seed, |stat, set, value| {
        let Some(cost) = rules.stats.get(usize::from(stat)) else { return };
        if value == 0 {
            return;
        }
        // Property application looks up the active list by flags. Allocate it only
        // when the first property contributes a value.
        let index = states.lists.iter().rposition(StatList::is_active_property).unwrap_or_else(|| {
            states.attach(StatList::new(0x40, 0, u32::from(unit_type::ITEM), guid));
            states.lists.len() - 1
        });
        let list = &mut states.lists[index];
        let stat = u32::from(stat);
        let base = if set { 0 } else { list.base(stat) };
        list.set_stat(stat, base.wrapping_add(value.wrapping_shl(u32::from(cost.val_shift))), 0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monster::states::StatSend;
    use crate::preset_resources::monstats::MONPROP_STRIDE;
    use crate::properties::PROPERTIES_STRIDE;

    #[test]
    fn monprop_chance_range_and_stop_use_the_monster_seed() {
        let mut properties = vec![0; 4 + PROPERTIES_STRIDE];
        properties[..4].copy_from_slice(&1i32.to_le_bytes());
        properties[4 + 0x18] = 1;
        properties[4 + 0x20] = 1;
        let mut table = vec![0; 4 + MONPROP_STRIDE];
        table[..4].copy_from_slice(&1i32.to_le_bytes());
        let row = &mut table[4..];
        for (i, (chance, min, max)) in [(50, 20i32, 25i32), (0, 3, 3), (100, 8, 4), (0, 0, 0), (100, 9, 9)].into_iter().enumerate() {
            let at = 4 + i * 16;
            row[at + 8..at + 12].copy_from_slice(&min.to_le_bytes());
            row[at + 12..at + 16].copy_from_slice(&max.to_le_bytes());
            row[0x124 + i] = chance;
        }
        row[52..56].copy_from_slice(&(-1i32).to_le_bytes());
        let props = MonProps::parse(&table, &properties).unwrap();
        let rules = StateRules { flags: vec![], stats: vec![StatSend::default(), StatSend { val_shift: 1, ..Default::default() }], ..Default::default() };
        let mut states = UnitStates::default();
        let mut seed = Seed::from_words(0, 50);
        let mut expected = seed.clone();
        assert_eq!(expected.draw() % 100, 50); // Equality fails the first chance check.
        expected.draw(); // 100% still consumes a draw.
        let rolled = 4 + (expected.draw() % 5) as i32;
        apply(&props[0], 0, 7, &mut seed, &mut states, &rules);
        assert_eq!(seed, expected);
        assert_eq!(states.lists.len(), 1);
        assert_eq!(states.monster_properties().unwrap().base(1), (3 + rolled) << 1);
    }
}
