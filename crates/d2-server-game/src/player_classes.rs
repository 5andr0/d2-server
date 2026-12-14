//! Player ordinals belong to the selected table bank. Converted data retains the legacy roster.

use crate::data_source::DataSource;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PlayerClasses {
    #[default]
    Legacy,
    RotW,
}

impl PlayerClasses {
    pub(crate) fn for_source(source: &DataSource) -> Self {
        if source.is_native_d2r() { Self::RotW } else { Self::Legacy }
    }

    pub(crate) const fn count(self) -> usize {
        match self {
            Self::Legacy => 7,
            Self::RotW => 8,
        }
    }

    pub(crate) fn codes(self) -> &'static [&'static str] {
        const CODES: [&str; 8] = ["ama", "sor", "nec", "pal", "bar", "dru", "ass", "war"];
        &CODES[..self.count()]
    }

    pub(crate) fn tokens(self) -> &'static [&'static str] {
        const TOKENS: [&str; 8] = ["AM", "SO", "NE", "PA", "BA", "DZ", "AI", "WK"];
        &TOKENS[..self.count()]
    }

    /// One threshold per class followed by ExpRatio.
    pub(crate) const fn experience_stride(self) -> usize {
        (self.count() + 1) * 4
    }
}

#[cfg(test)]
mod tests {
    use super::PlayerClasses::{Legacy, RotW};
    use crate::monster::{
        anim::player_frame_bonus,
        experience::{apply_level_exp_ratio, player_update_experience},
        live::combat::{Vitals, level_up_vitals, tables::class_levels},
        tables::ExperienceTable,
    };

    #[test]
    fn native_d2r_progression_separates_warlock_thresholds_and_ratios() {
        let mut bytes = 4_i32.to_le_bytes().to_vec();
        for (amazon, warlock, ratio) in [(2_u32, 3_u32, 10_u32), (0, 0, 1024), (300, 500, 512), (600, 900, 256)] {
            bytes.extend(amazon.to_le_bytes().repeat(7));
            bytes.extend(warlock.to_le_bytes());
            bytes.extend(ratio.to_le_bytes());
        }
        assert!(ExperienceTable::parse_for(&bytes, Legacy).is_err());
        let xp = ExperienceTable::parse_for(&bytes, RotW).unwrap();
        assert_eq!((xp.max_level(0), xp.max_level(7)), (2, 3));
        assert_eq!(xp.level_from_experience(7, 499), 1);
        assert_eq!(xp.level_from_experience(7, 500), 2);
        assert_eq!(apply_level_exp_ratio(&xp, 1, 200), 100);
        assert_eq!(player_update_experience(&xp, 7, 2, 500, 600).experience, 900);
        let legacy = ExperienceTable::from_rows(vec![[2, 2, 2, 2, 2, 2, 2, 10], [0; 8]]);
        assert_eq!((legacy.max_level(7), legacy.exp_ratio(0)), (2, 10));
    }

    #[test]
    fn native_d2r_progression_item_class_seven_is_only_restricted_in_rotw() {
        use crate::item::tables::{AffixTables, ItemTables, ItemTypeRow, SkillRow, ITEMTYPES_STRIDE};

        let mut row = vec![0; ITEMTYPES_STRIDE];
        row[0x21] = 7;
        let mut tables = ItemTables::synthetic(vec![], vec![ItemTypeRow(row)], vec![]);
        for roster in [Legacy, RotW] {
            let skills = vec![SkillRow { class: 7, ..Default::default() }];
            tables.affix = AffixTables::assemble(
                vec![], 0, 0, vec![], 0, vec![], vec![], 0, vec![], skills, 6, roster,
            );
            if roster == Legacy {
                assert_eq!(tables.restricted_class(0), None);
                assert!(tables.affix.class_skills.get(7).is_none());
            } else {
                assert_eq!(tables.restricted_class(0), Some(7));
                assert_eq!(tables.affix.class_skills[7], [0]);
            }
        }
    }

    #[test]
    fn native_d2r_progression_uses_class_awards_and_no_adjacent_frame_bonus() {
        let mut bytes = 8_i32.to_le_bytes().to_vec();
        bytes.resize(4 + 8 * 0xc4, 0);
        bytes[4 + 7 * 0xc4 + 0x36] = 3;
        assert!(class_levels(&bytes, Legacy).is_err());
        let warlock = class_levels(&bytes, RotW).unwrap()[7];
        assert_eq!(level_up_vitals(Vitals::default(), &warlock, 2).newskills, 6);
        bytes.truncate(4 + 7 * 0xc4);
        bytes[..4].copy_from_slice(&7_i32.to_le_bytes());
        bytes[4 + 0x36] = 25;
        let amazon = class_levels(&bytes, Legacy).unwrap()[0];
        assert_eq!(level_up_vitals(Vitals::default(), &amazon, 2).newskills, 2);
        assert_eq!(Legacy.tokens().get(7), None);
        assert_eq!(RotW.tokens()[7], "WK");
        assert_eq!(player_frame_bonus(7, 1), 0);
        assert_eq!(player_frame_bonus(0, 2), 2);
    }
}
