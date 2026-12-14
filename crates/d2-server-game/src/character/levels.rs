use std::io;

use d2_save::save_header::{SAVED_ACT_BANK_COUNT, SAVED_ACT_BANK_OFFSET};
use crate::data_source::DataSource;

use crate::preset_resources::{
    CompiledPresetCatalog, LEVEL_PRESETS_MEMBER, LEVEL_TYPES_MEMBER, LevelPresetLookup,
    ValidatedLevelPreset, table_records,
};

const LEVELS_MEMBER: &str = r"data\global\excel\levels.bin";
const LEVEL_DEFS_MEMBER: &str = r"data\global\excel\leveldefs.bin";
// Field offsets in compiled level records.
const LEVEL_RECORD_SIZE: usize = 0x220;
const LEVEL_COUNT_LIMIT: i32 = 0x400;
const LEVEL_MEMBER_MAX_BYTES: u32 = 4 + (LEVEL_COUNT_LIMIT as u32 - 1) * LEVEL_RECORD_SIZE as u32;
const LEVEL_ACT_OFFSET: usize = 0x03;
const LEVEL_WAYPOINT_OFFSET: usize = 0xe4;
const NO_WAYPOINT: u8 = 0xff;
// Level definitions supply the generator kind and signed tile-type ordinal.
const LEVEL_DEF_RECORD_SIZE: usize = 0x9c;
const DRLG_TYPE_OFFSET: usize = 0x30;
const LEVEL_TYPE_OFFSET: usize = 0x34;
const LEVEL_PORTAL_OFFSET: usize = 0x8c;

// Choose the starting town by act before loading its level geometry.
const ROGUE_ENCAMPMENT_LEVEL: u16 = 1;
const TOWN_LEVELS: [u16; 5] = [ROGUE_ENCAMPMENT_LEVEL, 40, 75, 103, 109];

#[derive(Debug)]
pub(super) struct LevelTable {
    rows: Vec<LevelMetadata>,
    preset_lookup: LevelPresetLookup,
    initial_owner_portal_flags: u32,
}

#[derive(Debug)]
struct LevelMetadata {
    id: u16,
    act: u8,
    waypoint: u8,
    drlg_type: u32,
    level_type: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct StartingTown {
    pub(super) act: u8,
    pub(super) level_id: u16,
    pub(super) waypoint: Option<u8>,
    pub(super) preset: Option<ValidatedLevelPreset>,
}

impl LevelTable {
    pub(super) fn read(archives: &mut DataSource) -> io::Result<Self> {
        let member = LEVELS_MEMBER;
        let levels = archives
            .read_gameplay_bounded(member, LEVEL_MEMBER_MAX_BYTES)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing legacy levels.bin"))?;
        let definitions = archives
            .read_gameplay(LEVEL_DEFS_MEMBER)
            .map_err(io::Error::other)?
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "missing legacy leveldefs.bin")
            })?;
        let types = archives
            .read_gameplay(LEVEL_TYPES_MEMBER)
            .map_err(io::Error::other)?
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "missing legacy lvltypes.bin")
            })?;
        let presets = archives
            .read_gameplay(LEVEL_PRESETS_MEMBER)
            .map_err(io::Error::other)?
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "missing legacy lvlprest.bin")
            })?;
        let table = Self::parse(
            &levels.bytes,
            &definitions.bytes,
            &types.bytes,
            &presets.bytes,
        )?;
        println!(
            "loaded {member} from {} ({} bytes)",
            levels.archive,
            levels.bytes.len()
        );
        Ok(table)
    }

    fn parse(levels: &[u8], definitions: &[u8], types: &[u8], presets: &[u8]) -> io::Result<Self> {
        let (level_count, levels) = table_records(levels, "levels.bin", LEVEL_RECORD_SIZE)?;
        if level_count >= LEVEL_COUNT_LIMIT {
            return Err(invalid_data(format!(
                "invalid legacy levels.bin record count {level_count}"
            )));
        }
        let (definition_count, definitions) =
            table_records(definitions, "leveldefs.bin", LEVEL_DEF_RECORD_SIZE)?;
        // Bound the definition scan by the level table's record count.
        if definition_count < level_count {
            return Err(invalid_data(format!(
                "legacy leveldefs.bin has {definition_count} records for {level_count} levels"
            )));
        }
        let preset_lookup =
            CompiledPresetCatalog::parse(types, presets)?.level_lookup(level_count as usize);

        // Index both tables by level ordinal.
        let rows = levels
            .chunks_exact(LEVEL_RECORD_SIZE)
            .zip(definitions.chunks_exact(LEVEL_DEF_RECORD_SIZE))
            .map(|(row, definition)| LevelMetadata {
                id: u16::from_le_bytes([row[0], row[1]]),
                act: row[LEVEL_ACT_OFFSET],
                waypoint: row[LEVEL_WAYPOINT_OFFSET],
                drlg_type: u32::from_le_bytes(
                    definition[DRLG_TYPE_OFFSET..DRLG_TYPE_OFFSET + 4]
                        .try_into()
                        .unwrap(),
                ),
                level_type: i32::from_le_bytes(
                    definition[LEVEL_TYPE_OFFSET..LEVEL_TYPE_OFFSET + 4]
                        .try_into()
                        .unwrap(),
                ),
            })
            .collect();
        Ok(Self {
            rows,
            preset_lookup,
            // New players start with the Act I town flag set.
            initial_owner_portal_flags: portal_flag_for_level(
                definitions,
                level_count as usize,
                ROGUE_ENCAMPMENT_LEVEL,
            ),
        })
    }

    pub(super) fn initial_owner_portal_flags(&self) -> u32 {
        self.initial_owner_portal_flags
    }

    pub(super) fn prepared_act_one_preset(
        &self,
        level_id: u16,
    ) -> io::Result<ValidatedLevelPreset> {
        let row = self
            .rows
            .get(usize::from(level_id))
            .filter(|row| row.id == level_id && row.act == 0)
            .ok_or_else(|| invalid_data(format!("missing prepared Act I level {level_id}")))?;
        self.preset_lookup
            .checked_town_preset(level_id, row.drlg_type, row.level_type)?
            .ok_or_else(|| invalid_data(format!("prepared level {level_id} does not use a preset")))
    }

    pub(super) fn starting_town(
        &self,
        save_bytes: &[u8],
        difficulty: u8,
    ) -> io::Result<StartingTown> {
        let bank = usize::from(difficulty);
        if bank >= SAVED_ACT_BANK_COUNT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid difficulty {difficulty} for saved act selection"),
            ));
        }
        let saved_act = *save_bytes
            .get(SAVED_ACT_BANK_OFFSET + bank)
            .ok_or_else(|| {
                invalid_data(format!(
                    "legacy save is missing its difficulty {difficulty} act byte"
                ))
            })?
            & 0x7f;
        let (act, level_id) = match TOWN_LEVELS.get(usize::from(saved_act)) {
            Some(&level_id) => (saved_act, level_id),
            None => (0, TOWN_LEVELS[0]),
        };
        let row = self.rows.get(usize::from(level_id)).ok_or_else(|| {
            invalid_data(format!(
                "legacy levels.bin is missing town level {level_id}"
            ))
        })?;
        if row.id != level_id || row.act != act {
            return Err(invalid_data(format!(
                "legacy levels.bin town row {level_id} for act {act} has Id {} and Act {}",
                row.id, row.act
            )));
        }
        let preset =
            self.preset_lookup
                .checked_town_preset(level_id, row.drlg_type, row.level_type)?;
        Ok(StartingTown {
            act,
            level_id,
            waypoint: (row.waypoint != NO_WAYPOINT).then_some(row.waypoint),
            preset,
        })
    }
}

/// Native admission only needs the starting portal bit. The live world loads town geometry.
pub(super) fn native_owner_portal_flags(archives: &mut DataSource) -> io::Result<u32> {
    let member = archives
        .read_gameplay(LEVEL_DEFS_MEMBER)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, LEVEL_DEFS_MEMBER))?;
    let (count, rows) = table_records(&member.bytes, "leveldefs.bin", LEVEL_DEF_RECORD_SIZE)?;
    Ok(portal_flag_for_level(rows, count as usize, ROGUE_ENCAMPMENT_LEVEL))
}

fn portal_flag_for_level(definitions: &[u8], level_count: usize, level_id: u16) -> u32 {
    // Collect marked definition ordinals in level-table order.
    definitions
        .chunks_exact(LEVEL_DEF_RECORD_SIZE)
        .take(level_count)
        .enumerate()
        .filter_map(|(ordinal, definition)| {
            let flags = definition[LEVEL_PORTAL_OFFSET..LEVEL_PORTAL_OFFSET + 4]
                .try_into()
                .unwrap();
            (i32::from_le_bytes(flags) != 0).then_some(ordinal)
        })
        .position(|ordinal| ordinal == usize::from(level_id))
        // Only the low five bits of the shift count select a portal flag.
        .map_or(0, |index| 1u32.wrapping_shl(index as u32))
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level_blob(count: u32) -> Vec<u8> {
        let mut bytes = vec![0; 4 + count as usize * 544];
        bytes[..4].copy_from_slice(&count.to_le_bytes());
        bytes
    }

    fn set_level(bytes: &mut [u8], id: u16, act: u8, waypoint: u8) {
        let start = 4 + usize::from(id) * 544;
        bytes[start..start + 2].copy_from_slice(&id.to_le_bytes());
        bytes[start + 3] = act;
        bytes[start + 228] = waypoint;
    }

    fn definition_blob(count: i32) -> Vec<u8> {
        let mut bytes = vec![0; 4 + count as usize * 156];
        bytes[..4].copy_from_slice(&count.to_le_bytes());
        bytes
    }

    fn type_blob(count: i32) -> Vec<u8> {
        let mut bytes = vec![0; 4 + count as usize * 1928];
        bytes[..4].copy_from_slice(&count.to_le_bytes());
        bytes
    }

    fn preset_blob(count: i32) -> Vec<u8> {
        let mut bytes = vec![0; 4 + count as usize * 432];
        bytes[..4].copy_from_slice(&count.to_le_bytes());
        bytes
    }

    fn set_preset(bytes: &mut [u8], ordinal: usize, level_id: u32, def: i32) {
        let start = 4 + ordinal * 432;
        bytes[start..start + 4].copy_from_slice(&def.to_le_bytes());
        bytes[start + 4..start + 8].copy_from_slice(&level_id.to_le_bytes());
    }

    fn parse_with_empty_preset_rows(
        levels: &[u8],
        definitions: &[u8],
        types: &[u8],
    ) -> io::Result<LevelTable> {
        LevelTable::parse(levels, definitions, types, &preset_blob(1))
    }

    fn set_definition(bytes: &mut [u8], id: u16, drlg_type: u32, level_type: i32) {
        let start = 4 + usize::from(id) * 156;
        bytes[start + 48..start + 52].copy_from_slice(&drlg_type.to_le_bytes());
        bytes[start + 52..start + 56].copy_from_slice(&level_type.to_le_bytes());
    }

    fn set_portal(bytes: &mut [u8], ordinal: usize, portal: i32) {
        let offset = 4 + ordinal * 156 + 140;
        bytes[offset..offset + 4].copy_from_slice(&portal.to_le_bytes());
    }

    #[test]
    fn initial_portal_flag_uses_definition_order_independently_of_the_saved_start() {
        let mut levels = level_blob(41);
        set_level(&mut levels, 1, 0, 4);
        set_level(&mut levels, 40, 1, 9);
        // Neither the marked zero ordinal nor this decoy level Id changes table indexing.
        levels[4..6].copy_from_slice(&999u16.to_le_bytes());
        levels[4 + 2 * 544..6 + 2 * 544].copy_from_slice(&1u16.to_le_bytes());

        let mut definitions = definition_blob(41);
        set_definition(&mut definitions, 1, 3, 0);
        set_definition(&mut definitions, 40, 3, 0);
        set_portal(&mut definitions, 1, i32::MIN);
        set_portal(&mut definitions, 2, 1);
        set_portal(&mut definitions, 40, 1);
        let types = type_blob(1);
        let table = parse_with_empty_preset_rows(&levels, &definitions, &types).unwrap();
        assert_eq!(table.initial_owner_portal_flags(), 0b001);

        let (first, rest) = definitions.split_at_mut(4 + 2 * 156);
        first[4..4 + 156].swap_with_slice(&mut rest[..156]);
        let table = parse_with_empty_preset_rows(&levels, &definitions, &types).unwrap();
        assert_eq!(table.initial_owner_portal_flags(), 0b010);

        let mut save = [0; 175];
        save[169] = 0x81;
        for status in [0x00, 0x20] {
            save[36] = status;
            let town = table.starting_town(&save, 1).unwrap();
            assert_eq!((town.act, town.level_id, town.waypoint), (1, 40, Some(9)));
            assert_eq!(table.initial_owner_portal_flags(), 0b010);
        }
    }

    #[test]
    fn portal_flags_preserve_signed_presence_and_the_x86_shift_count() {
        let mut definitions = definition_blob(36);
        for ordinal in 0..36 {
            set_portal(&mut definitions, ordinal, -1);
        }
        let rows = &definitions[4..];
        assert_eq!(portal_flag_for_level(rows, 35, 31), 0x8000_0000);
        assert_eq!(portal_flag_for_level(rows, 35, 32), 1);
        assert_eq!(portal_flag_for_level(rows, 35, 33), 2);
        assert_eq!(portal_flag_for_level(rows, 35, 35), 0);
    }

    #[test]
    fn initial_portal_flag_is_zero_for_an_absent_startup_ordinal() {
        let types = type_blob(1);
        let mut definitions = definition_blob(3);
        set_portal(&mut definitions, 0, 1);
        set_portal(&mut definitions, 2, 1);
        let levels = level_blob(3);
        let table = parse_with_empty_preset_rows(&levels, &definitions, &types).unwrap();
        assert_eq!(table.initial_owner_portal_flags(), 0);

        set_portal(&mut definitions, 1, 1);
        let table = parse_with_empty_preset_rows(&level_blob(1), &definitions, &types).unwrap();
        assert_eq!(table.initial_owner_portal_flags(), 0);
    }

    #[test]
    fn checks_count_and_exact_binary_record_length() {
        let bytes = level_blob(1);
        let definitions = definition_blob(1);
        let types = type_blob(1);
        assert_eq!(
            parse_with_empty_preset_rows(&bytes, &definitions, &types)
                .unwrap()
                .rows
                .len(),
            1
        );
        assert!(parse_with_empty_preset_rows(&bytes[..3], &definitions, &types).is_err());
        assert!(
            parse_with_empty_preset_rows(&bytes[..bytes.len() - 1], &definitions, &types).is_err()
        );
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(parse_with_empty_preset_rows(&extra, &definitions, &types).is_err());
        assert!(parse_with_empty_preset_rows(&0u32.to_le_bytes(), &definitions, &types).is_err());
        assert!(
            parse_with_empty_preset_rows(&level_blob(1024), &definition_blob(1024), &types)
                .is_err()
        );
        assert!(
            parse_with_empty_preset_rows(&u32::MAX.to_le_bytes(), &definitions, &types).is_err()
        );
    }

    #[test]
    fn checks_definition_extent_and_level_ordinal_coverage() {
        let levels = level_blob(2);
        let mut definitions = definition_blob(2);
        let types = type_blob(1);
        assert!(parse_with_empty_preset_rows(&levels, &definitions[..3], &types).is_err());
        let short = &definitions[..definitions.len() - 1];
        assert!(parse_with_empty_preset_rows(&levels, short, &types).is_err());
        definitions.push(0);
        assert!(parse_with_empty_preset_rows(&levels, &definitions, &types).is_err());

        for count in [-1i32, 0, i32::MAX] {
            assert!(parse_with_empty_preset_rows(&levels, &count.to_le_bytes(), &types).is_err());
        }
        assert!(parse_with_empty_preset_rows(&levels, &definition_blob(1), &types).is_err());
        assert_eq!(
            parse_with_empty_preset_rows(&levels, &definition_blob(1024), &types)
                .unwrap()
                .rows
                .len(),
            2
        );
    }

    #[test]
    fn checks_level_type_count_and_record_width() {
        let levels = level_blob(1);
        let definitions = definition_blob(1);
        let mut types = type_blob(1);
        assert!(parse_with_empty_preset_rows(&levels, &definitions, &types[..3]).is_err());
        assert!(
            parse_with_empty_preset_rows(&levels, &definitions, &types[..types.len() - 1]).is_err()
        );
        assert!(parse_with_empty_preset_rows(&levels, &definitions, &types[..4 + 1921]).is_err());
        types.push(0);
        assert!(parse_with_empty_preset_rows(&levels, &definitions, &types).is_err());
        for count in [-1i32, 0, i32::MAX] {
            assert!(
                parse_with_empty_preset_rows(&levels, &definitions, &count.to_le_bytes()).is_err()
            );
        }
        assert_eq!(
            parse_with_empty_preset_rows(&levels, &definitions, &type_blob(1024))
                .unwrap()
                .preset_lookup
                .level_type_count,
            1024
        );
    }

    #[test]
    fn checks_level_preset_count_and_record_width() {
        let levels = level_blob(1);
        let definitions = definition_blob(1);
        let types = type_blob(1);
        let mut presets = preset_blob(1);
        assert!(LevelTable::parse(&levels, &definitions, &types, &presets[..3]).is_err());
        assert!(
            LevelTable::parse(&levels, &definitions, &types, &presets[..presets.len() - 1])
                .is_err()
        );
        presets.push(0);
        assert!(LevelTable::parse(&levels, &definitions, &types, &presets).is_err());
        for count in [i32::MIN, -1, 0, i32::MAX] {
            assert!(
                LevelTable::parse(&levels, &definitions, &types, &count.to_le_bytes()).is_err()
            );
        }
        assert_eq!(
            LevelTable::parse(&levels, &definitions, &types, &preset_blob(1024))
                .unwrap()
                .preset_lookup
                .level_preset_count,
            1024
        );
    }

    #[test]
    fn reads_saved_act_banks_and_town_metadata() {
        let mut bytes = level_blob(110);
        set_level(&mut bytes, 1, 0, 4);
        set_level(&mut bytes, 40, 1, 9);
        set_level(&mut bytes, 75, 2, 255);
        set_level(&mut bytes, 103, 3, 27);
        set_level(&mut bytes, 109, 4, 30);
        let mut definitions = definition_blob(110);
        for (id, drlg_type, level_type) in [
            (1, 3, 0),
            (40, 2, 12),
            (75, 1, 20),
            (103, 2, 26),
            (109, 3, 35),
        ] {
            set_definition(&mut definitions, id, drlg_type, level_type);
        }
        // A row outside the selected town need not have a usable generator or tile type.
        set_definition(&mut definitions, 2, 0, -1);
        let mut presets = preset_blob(3);
        set_preset(&mut presets, 0, 103, 0);
        set_preset(&mut presets, 1, 40, 2);
        // This level uses the wilderness generator and never follows this invalid Def.
        set_preset(&mut presets, 2, 1, -1);
        let table = LevelTable::parse(&bytes, &definitions, &type_blob(36), &presets).unwrap();
        let mut save = [0; 175];
        save[169..171].copy_from_slice(&[0x03, 0x84]);
        save[171..175].copy_from_slice(&0x1234_5678u32.to_le_bytes());

        for (saved_act, act, level_id, waypoint, preset) in [
            (0, 0, 1, Some(4), None),
            (0x81, 1, 40, Some(9), Some((2, 12))),
            (2, 2, 75, None, None),
            (0x83, 3, 103, Some(27), Some((0, 26))),
            (4, 4, 109, Some(30), None),
            (5, 0, 1, Some(4), None),
            (0xff, 0, 1, Some(4), None),
        ] {
            save[168] = saved_act;
            let town = table.starting_town(&save, 0).unwrap();
            assert_eq!(
                (town.act, town.level_id, town.waypoint),
                (act, level_id, waypoint)
            );
            assert_eq!(town.preset.map(ValidatedLevelPreset::ordinals), preset);
        }
        save[168] = 0x81;
        for (difficulty, act, level_id) in [(0, 1, 40), (1, 3, 103), (2, 4, 109)] {
            let town = table.starting_town(&save, difficulty).unwrap();
            assert_eq!((town.act, town.level_id), (act, level_id));
        }
        save[170] = 0x85;
        assert_eq!(table.starting_town(&save, 2).unwrap().level_id, 1);
        assert!(table.starting_town(&save[..168], 0).is_err());
        assert!(table.starting_town(&save[..170], 2).is_err());
        assert_eq!(
            table.starting_town(&save, 3).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn rejects_missing_or_inconsistent_town_rows() {
        let save = [0; 175];
        let mut definitions = definition_blob(2);
        let types = type_blob(2);
        set_definition(&mut definitions, 1, 2, 1);
        let missing = parse_with_empty_preset_rows(&level_blob(1), &definitions, &types).unwrap();
        assert!(missing.starting_town(&save, 0).is_err());

        let mut bytes = level_blob(2);
        set_level(&mut bytes, 1, 1, 0);
        assert!(
            parse_with_empty_preset_rows(&bytes, &definitions, &types)
                .unwrap()
                .starting_town(&save, 0)
                .is_err()
        );

        set_level(&mut bytes, 1, 0, 0);
        bytes[4 + 544 + 1] = 1;
        assert!(
            parse_with_empty_preset_rows(&bytes, &definitions, &types)
                .unwrap()
                .starting_town(&save, 0)
                .is_err()
        );
    }

    #[test]
    fn rejects_unusable_definitions_for_the_selected_town() {
        let save = [0; 175];
        let mut levels = level_blob(2);
        set_level(&mut levels, 1, 0, 0);
        let mut definitions = definition_blob(2);
        let types = type_blob(2);
        for (drlg_type, level_type) in [
            (0, 1),
            (4, 1),
            (u32::MAX, 1),
            (2, -1),
            (2, i32::MIN),
            (2, 2),
            (2, i32::MAX),
        ] {
            set_definition(&mut definitions, 1, drlg_type, level_type);
            let table = parse_with_empty_preset_rows(&levels, &definitions, &types).unwrap();
            let error = table.starting_town(&save, 0).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(
                error
                    .to_string()
                    .contains("legacy leveldefs.bin town row 1")
            );
        }
    }

    #[test]
    fn selected_preset_uses_first_level_id_match_as_an_ordinal() {
        let save = [0; 175];
        let mut levels = level_blob(2);
        let mut definitions = definition_blob(2);
        let types = type_blob(1);
        let mut presets = preset_blob(3);
        set_level(&mut levels, 1, 0, 0);
        set_definition(&mut definitions, 1, 2, 0);
        set_preset(&mut presets, 0, u32::MAX, -1);
        let table = LevelTable::parse(&levels, &definitions, &types, &presets).unwrap();
        let error = table.starting_town(&save, 0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            error.to_string(),
            "legacy lvlprest.bin is missing town level 1"
        );

        // An in-range Def may name another row, including one with a different LevelId.
        set_preset(&mut presets, 2, 1, -1);
        for def in [0, 2] {
            set_preset(&mut presets, 1, 1, def);
            let table = LevelTable::parse(&levels, &definitions, &types, &presets).unwrap();
            assert_eq!(table.preset_lookup.first_def(1), Some(def));
            let town = table.starting_town(&save, 0).unwrap();
            assert_eq!(town.level_id, 1);
            assert_eq!(town.preset.unwrap().ordinals(), (def, 0));
        }

        set_preset(&mut presets, 2, 1, 1);
        for def in [i32::MIN, -1, 3, i32::MAX] {
            set_preset(&mut presets, 1, 1, def);
            let table = LevelTable::parse(&levels, &definitions, &types, &presets).unwrap();
            assert_eq!(table.preset_lookup.first_def(1), Some(def));
            let error = table.starting_town(&save, 0).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(
                error
                    .to_string()
                    .contains(&format!("town level 1 has Def {def}"))
            );
        }
    }

    #[test]
    fn preset_admission_leaves_asset_slots_unresolved() {
        let mut levels = level_blob(2);
        let mut definitions = definition_blob(2);
        let mut presets = preset_blob(1);
        set_level(&mut levels, 1, 0, NO_WAYPOINT);
        set_definition(&mut definitions, 1, 2, 0);
        set_preset(&mut presets, 0, 1, 0);
        // The admitted row has Files=0, no usable DS1 name, and a marked empty DT1 slot.
        presets[4 + 0x44..4 + 0x80].fill(b'x');
        presets[4 + 0x1ac..4 + 0x1b0].copy_from_slice(&0x8000_0000_u32.to_le_bytes());
        let table = LevelTable::parse(&levels, &definitions, &type_blob(1), &presets).unwrap();
        let town = table.starting_town(&[0; 175], 0).unwrap();
        assert_eq!((town.act, town.level_id, town.waypoint), (0, 1, None));
        assert_eq!(town.preset.unwrap().ordinals(), (0, 0));
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II 1.14d install via D2_SERVER_TEST_DATA"]
    fn installed_binary_towns_match_installed_text_fields() {
        let root = std::path::PathBuf::from(
            std::env::var_os("D2_SERVER_TEST_DATA")
                .expect("set D2_SERVER_TEST_DATA to the install directory"),
        );
        let mut archives = DataSource::open_legacy(&root, true).unwrap();
        let levels = LevelTable::read(&mut archives).unwrap();
        let source = archives
            .read(r"data\global\excel\levels.txt")
            .unwrap()
            .expect("installed levels.txt is needed for field comparison");
        let text = d2_tables::table::Table::parse("levels.txt", &source.bytes);
        let text_rows = text.records();
        let source = archives
            .read(r"data\global\excel\lvlprest.txt")
            .unwrap()
            .expect("installed lvlprest.txt is needed for field comparison");
        let presets = d2_tables::table::Table::parse("lvlprest.txt", &source.bytes);
        let preset_rows = presets.records();
        for (act, level_id) in [1, 40, 75, 103, 109].into_iter().enumerate() {
            let row = text_rows
                .iter()
                .copied()
                .find(|row| text.get(row, "Id").trim().parse::<u16>() == Ok(level_id))
                .expect("installed levels.txt must contain the town ID");
            let expected_act = text.get(row, "Act").trim().parse::<u8>().unwrap();
            let expected_waypoint = text.get(row, "Waypoint").trim().parse::<u8>().unwrap();
            let expected_drlg_type = text.get(row, "DrlgType").trim().parse::<u32>().unwrap();
            let expected_level_type = text.get(row, "LevelType").trim().parse::<i32>().unwrap();
            let preset = preset_rows
                .iter()
                .copied()
                .find(|row| presets.get(row, "LevelId").trim().parse::<u16>() == Ok(level_id))
                .expect("installed lvlprest.txt must contain a matching town row");
            let expected_def = presets.get(preset, "Def").trim().parse::<i32>().unwrap();
            assert!(
                (0..levels.preset_lookup.level_type_count).contains(&expected_level_type),
                "installed town {level_id} has no lvltypes.bin row {expected_level_type}"
            );
            let mut save = [0; 175];
            save[168] = 0x80 | act as u8;
            let town = levels.starting_town(&save, 0).unwrap();
            let definition = &levels.rows[usize::from(town.level_id)];
            assert_eq!(town.level_id, level_id);
            assert_eq!(town.act, expected_act);
            assert!((0..levels.preset_lookup.level_preset_count).contains(&expected_def));
            assert_eq!(
                levels.preset_lookup.first_def(level_id),
                Some(expected_def),
                "town {level_id}"
            );
            assert_eq!(definition.drlg_type, expected_drlg_type, "town {level_id}");
            assert_eq!(
                definition.level_type, expected_level_type,
                "town {level_id}"
            );
            assert_eq!(
                town.waypoint,
                (expected_waypoint != 255).then_some(expected_waypoint)
            );
        }
    }
}
