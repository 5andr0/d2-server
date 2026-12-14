use std::{collections::HashSet, io, str};

use d2_tables::table::Table;
use crate::data_source::DataSource;

const BIN_MEMBER: &str = r"data\global\excel\itemstatcost.bin";
const TXT_MEMBER: &str = r"data\global\excel\itemstatcost.txt";
// Compiled stat tables contain at most 0x1ff records of 0x144 bytes each.
const RECORD_BYTES: usize = 0x144;
const MAX_RECORDS: usize = 0x1ff;
const MAX_BIN_BYTES: u32 = (4 + MAX_RECORDS * RECORD_BYTES) as u32;
const STAT_NAME_COLUMN: usize = 1;
pub(super) const ROSTER_LEVEL_STAT: u32 = 12;
pub(super) const EXPERIENCE_STAT: u32 = 13;
pub(super) const GOLD_STAT: u32 = 14;
pub(super) const FIRST_VITAL_STAT: u32 = 6;
pub(super) const VITAL_STAT_COUNT: usize = 6;
const STRENGTH_STAT: u32 = 0;
const MAX_AUTHORED_STRENGTH_SAVE_BITS: u8 = 31;
const MAX_AUTHORED_EXPERIENCE_SAVE_BITS: u8 = 32;
const MAX_AUTHORED_GOLD_SAVE_BITS: u8 = 31;
const LEVEL_SAVE_BITS: u8 = 7;
const VITAL_SAVE_BITS: u8 = 21;
const VITAL_VAL_SHIFT: u8 = 8;
const FMIN: u32 = 1 << 10;
const FCALLBACK: u32 = 1 << 11;
const SAVED: u32 = 1 << 12;
const CSV_SIGNED: u32 = 1 << 13;

#[derive(Default)]
pub(super) struct AdmissionStatEncodings {
    pub(super) roster_level: Option<RosterLevelEncoding>,
    pub(super) saved_vitals: Option<SavedVitalsEncoding>,
    pub(super) authored_strength: Option<AuthoredStrengthEncoding>,
    pub(super) authored_stat_points: bool,
    pub(super) authored_experience: bool,
    pub(super) authored_gold: bool,
}

pub(super) struct RosterLevelEncoding(());
pub(super) struct SavedVitalsEncoding(());
pub(super) struct AuthoredStrengthEncoding(());

pub(super) fn read(archives: &mut DataSource) -> io::Result<Table> {
    read_for_admission(archives).map(|(table, _)| table)
}

pub(super) fn read_for_admission(
    archives: &mut DataSource,
) -> io::Result<(Table, AdmissionStatEncodings)> {
    let native = archives.is_native_d2r();
    let Some(binary) = archives
        .read_gameplay_bounded(BIN_MEMBER, MAX_BIN_BYTES)
        .map_err(io::Error::other)?
    else {
        if native {
            return Err(io::Error::new(io::ErrorKind::NotFound, BIN_MEMBER));
        }
        let table = super::read_excel(archives, "itemstatcost.txt")?;
        let encodings = AdmissionStatEncodings {
            roster_level: text_roster_level(&table),
            saved_vitals: text_saved_vitals(&table),
            authored_strength: text_authored_strength(&table),
            authored_stat_points: text_authored_base_stat(
                &table,
                super::strength_allocation::STAT_POINTS,
                "statpts",
                31,
            )
            .is_some(),
            authored_experience: text_authored_base_stat(
                &table,
                EXPERIENCE_STAT,
                "experience",
                MAX_AUTHORED_EXPERIENCE_SAVE_BITS,
            )
            .is_some(),
            authored_gold: text_authored_base_stat(
                &table,
                GOLD_STAT,
                "gold",
                MAX_AUTHORED_GOLD_SAVE_BITS,
            )
            .is_some(),
        };
        return Ok((table, encodings));
    };
    let mut fields = decode_compiled(&binary.bytes, native).map_err(|detail| {
        invalid_data(format!("{BIN_MEMBER} from {}: {detail}", binary.archive))
    })?;

    // The saved-item codec resolves grouped properties by name. Native records
    // take their identity from their position, legacy records require matching IDs.
    let names = archives
        .read(TXT_MEMBER)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, TXT_MEMBER))?;
    if native {
        attach_native_stats(&mut fields, &names.bytes).and_then(|()| check_native_layout(&fields))
    } else {
        attach_names(&mut fields, &names.bytes)
    }
    .map_err(|detail| invalid_data(format!("{TXT_MEMBER} from {}: {detail}", names.archive)))?;
    let encodings = AdmissionStatEncodings {
        roster_level: compiled_roster_level(&binary.bytes),
        saved_vitals: compiled_saved_vitals(&binary.bytes),
        authored_strength: compiled_authored_strength(&binary.bytes, &fields),
        authored_stat_points: compiled_authored_base_stat(
            &binary.bytes,
            &fields,
            super::strength_allocation::STAT_POINTS,
            "statpts",
            31,
        )
        .is_some(),
        authored_experience: compiled_authored_base_stat(
            &binary.bytes,
            &fields,
            EXPERIENCE_STAT,
            "experience",
            MAX_AUTHORED_EXPERIENCE_SAVE_BITS,
        )
        .is_some(),
        authored_gold: compiled_authored_base_stat(
            &binary.bytes,
            &fields,
            GOLD_STAT,
            "gold",
            MAX_AUTHORED_GOLD_SAVE_BITS,
        )
        .is_some(),
    };
    Ok((fields, encodings))
}

fn compiled_saved_vitals(bytes: &[u8]) -> Option<SavedVitalsEncoding> {
    let start = 4 + FIRST_VITAL_STAT as usize * RECORD_BYTES;
    let end = start + VITAL_STAT_COUNT * RECORD_BYTES;
    let rows = bytes.get(start..end)?;
    // These unsigned save rows already decode to Q8 words.
    rows.chunks_exact(RECORD_BYTES)
        .all(|row| {
            let flags = u32::from_le_bytes(row[0x04..0x08].try_into().unwrap());
            flags & CSV_SIGNED == 0
                && row[0x0a] == VITAL_SAVE_BITS
                && row[0x0b] == 0
                && row[0x18] == VITAL_VAL_SHIFT
        })
        .then_some(SavedVitalsEncoding(()))
}

fn text_saved_vitals(table: &Table) -> Option<SavedVitalsEncoding> {
    (FIRST_VITAL_STAT..FIRST_VITAL_STAT + VITAL_STAT_COUNT as u32)
        .all(|id| {
            text_stat(table, id).is_some_and(|row| {
                decimal_text_field(table, row, "CSvBits", VITAL_SAVE_BITS)
                    && zero_text_field(table, row, "CSvParam")
                    && zero_text_field(table, row, "CSvSigned")
                    && decimal_text_field(table, row, "ValShift", VITAL_VAL_SHIFT)
            })
        })
        .then_some(SavedVitalsEncoding(()))
}

fn compiled_roster_level(bytes: &[u8]) -> Option<RosterLevelEncoding> {
    let mut records = bytes.get(4..)?.chunks_exact(RECORD_BYTES);
    let level = records.clone().nth(ROSTER_LEVEL_STAT as usize)?;
    let flags = u32::from_le_bytes(level[0x04..0x08].try_into().unwrap());
    // Save widths, direct item width and the current value operation are separate. Item width and
    // the operation must not affect level.
    if flags & (FMIN | CSV_SIGNED) != 0
        || level[0x0a] != LEVEL_SAVE_BITS
        || level[0x0b] != 0
        || level[0x19] != 0
        || level[0x54] != 0
        || records.any(|row| compiled_operation_targets(row, ROSTER_LEVEL_STAT as u16))
    {
        return None;
    }
    Some(RosterLevelEncoding(()))
}

fn compiled_operation_targets(row: &[u8], target: u16) -> bool {
    row[0x54] != 0
        && row[0x58..0x5e]
            .chunks_exact(2)
            .any(|word| u16::from_le_bytes([word[0], word[1]]) == target)
}

fn compiled_authored_strength(bytes: &[u8], table: &Table) -> Option<AuthoredStrengthEncoding> {
    compiled_authored_base_stat(
        bytes,
        table,
        STRENGTH_STAT,
        "strength",
        MAX_AUTHORED_STRENGTH_SAVE_BITS,
    )?;
    Some(AuthoredStrengthEncoding(()))
}

fn text_authored_strength(table: &Table) -> Option<AuthoredStrengthEncoding> {
    text_authored_base_stat(
        table,
        STRENGTH_STAT,
        "strength",
        MAX_AUTHORED_STRENGTH_SAVE_BITS,
    )?;
    Some(AuthoredStrengthEncoding(()))
}

/// Prove that the winning compiled row encodes an unsigned, unscaled layer-zero base word.
fn compiled_authored_base_stat(
    bytes: &[u8],
    table: &Table,
    id: u32,
    stat_name: &str,
    max_save_bits: u8,
) -> Option<()> {
    let mut records = bytes.get(4..)?.chunks_exact(RECORD_BYTES);
    let stat = records.clone().nth(id as usize)?;
    // The admitted names have already been matched to the compiled ID and ordinal.
    let named = text_stat(table, id)?;
    let flags = u32::from_le_bytes(stat[0x04..0x08].try_into().unwrap());
    let matches_name = |name: &str| name.trim().eq_ignore_ascii_case(stat_name);
    (matches_name(table.get(named, "Stat"))
        && table
            .rows
            .iter()
            .filter(|row| matches_name(table.get(row, "Stat")))
            .count()
            == 1
        && flags & (FMIN | FCALLBACK | SAVED | CSV_SIGNED) == SAVED
        && (1..=max_save_bits).contains(&stat[0x0a])
        && stat[0x0b] == 0
        && stat[0x18] == 0
        && stat[0x54] == 0
        && !records.any(|row| compiled_operation_targets(row, id as u16)))
    .then_some(())
}

fn text_authored_base_stat(
    table: &Table,
    id: u32,
    stat_name: &str,
    max_save_bits: u8,
) -> Option<()> {
    let zero_fields = [
        "CSvParam",
        "CSvSigned",
        "ValShift",
        "fMin",
        "fCallback",
        "op",
    ];
    let op_targets = ["op stat1", "op stat2", "op stat3"];
    if ["ID", "Stat", "Saved", "CSvBits"]
        .into_iter()
        .chain(zero_fields)
        .chain(op_targets)
        .any(|field| {
            table
                .header
                .iter()
                .filter(|column| column.eq_ignore_ascii_case(field))
                .count()
                != 1
        })
    {
        return None;
    }

    let stat = text_stat(table, id)?;
    let width = read_decimal_text_field(table, stat, "CSvBits")?;
    let matches_name = |name: &str| name.trim().eq_ignore_ascii_case(stat_name);
    if !matches_name(table.get(stat, "Stat"))
        || !decimal_text_field(table, stat, "Saved", 1)
        || !(1..=max_save_bits).contains(&width)
        || zero_fields
            .iter()
            .any(|field| !zero_text_field(table, stat, field))
        || table
            .rows
            .iter()
            .filter(|row| {
                table.get(row, "ID").trim().parse::<u32>() == Ok(id)
                    || matches_name(table.get(row, "Stat"))
            })
            .count()
            != 1
    {
        return None;
    }

    let no_incoming_op = table.rows.iter().all(|row| {
        zero_text_field(table, row, "op")
            || (read_decimal_text_field(table, row, "op").is_some()
                && op_targets.iter().all(|field| {
                    table
                        .col(field)
                        .and_then(|index| row.get(index))
                        .is_some_and(|cell| {
                            let target = cell.trim();
                            cell.bytes().all(|byte| (b' '..=b'~').contains(&byte))
                                && !matches_name(target)
                                && target.parse::<u32>() != Ok(id)
                        })
                }))
    });
    no_incoming_op.then_some(())
}

fn text_roster_level(table: &Table) -> Option<RosterLevelEncoding> {
    let zero_fields = ["CSvParam", "CSvSigned", "Save Bits", "fMin", "op"];
    let op_targets = ["op stat1", "op stat2", "op stat3"];
    if ["ID", "Stat", "CSvBits"]
        .into_iter()
        .chain(zero_fields)
        .chain(op_targets)
        .any(|column| table.col(column).is_none())
    {
        return None;
    }
    let level = text_stat(table, ROSTER_LEVEL_STAT)?;
    if !table
        .get(level, "Stat")
        .trim()
        .eq_ignore_ascii_case("level")
        || !decimal_text_field(table, level, "CSvBits", LEVEL_SAVE_BITS)
        || zero_fields
            .iter()
            .any(|field| !zero_text_field(table, level, field))
        || table.rows.iter().any(|row| {
            !zero_text_field(table, row, "op")
                && op_targets
                    .iter()
                    .any(|field| table.get(row, field).trim().eq_ignore_ascii_case("level"))
        })
    {
        return None;
    }
    Some(RosterLevelEncoding(()))
}

fn text_stat(table: &Table, id: u32) -> Option<&[String]> {
    table
        .rows
        .iter()
        .rev()
        .find(|row| table.get(row, "ID").trim().parse::<u32>() == Ok(id))
        .map(Vec::as_slice)
}

fn decimal_text_field(table: &Table, row: &[String], field: &str, value: u8) -> bool {
    read_decimal_text_field(table, row, field) == Some(value)
}

fn read_decimal_text_field(table: &Table, row: &[String], field: &str) -> Option<u8> {
    let cell = table.get(row, field).trim();
    if !cell.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    cell.parse().ok()
}

fn zero_text_field(table: &Table, row: &[String], field: &str) -> bool {
    // An explicitly empty cell means zero. A truncated row provides no proof.
    table
        .col(field)
        .and_then(|index| row.get(index))
        .is_some_and(|cell| cell.trim().bytes().all(|byte| byte == b'0'))
}

fn decode_compiled(bytes: &[u8], native: bool) -> Result<Table, String> {
    let (count, records) = bytes
        .split_first_chunk::<4>()
        .ok_or("missing record count")?;
    let count = u32::from_le_bytes(*count) as usize;
    if !(1..=MAX_RECORDS).contains(&count) {
        return Err(format!("invalid record count {count}"));
    }
    if records.len() != count * RECORD_BYTES {
        return Err(format!(
            "record count {count} does not match the payload length"
        ));
    }

    // Reuse the save and wire constructors with an unambiguous single projection.
    let mut header = String::from(
        "ID\tStat\tCSvBits\tCSvParam\tSaved\tCSvSigned\tSave Bits\tSave Add\tSave Param Bits\tSend Bits\tSend Param Bits\tSigned",
    );
    if native {
        header.push_str("\tValShift");
    }
    let mut fields = Table::parse("itemstatcost.bin", header.as_bytes());
    for (ordinal, row) in records.chunks_exact(RECORD_BYTES).enumerate() {
        let id = u16::from_le_bytes([row[0], row[1]]);
        if usize::from(id) != ordinal {
            return Err(format!("stat ID {id} does not match record {ordinal}"));
        }
        let flags = u32::from_le_bytes(row[0x04..0x08].try_into().unwrap());
        let flag = |bit: u32| ((flags >> bit) & 1_u32).to_string();
        let send_bits = row[0x08];
        let send_param_bits = row[0x09];
        let character_bits = row[0x0a];
        let character_param_bits = row[0x0b];
        let item_bits = row[0x19];
        let item_add = i32::from_le_bytes(row[0x1c..0x20].try_into().unwrap());
        let item_param_bits = u32::from_le_bytes(row[0x24..0x28].try_into().unwrap());
        for (field, width) in [
            ("Send Bits", u32::from(send_bits)),
            ("Send Param Bits", u32::from(send_param_bits)),
            ("CSvBits", u32::from(character_bits)),
            ("CSvParam", u32::from(character_param_bits)),
            ("Save Bits", u32::from(item_bits)),
            ("Save Param Bits", item_param_bits),
        ] {
            if width > u32::BITS {
                return Err(format!("stat {id} has invalid {field} width {width}"));
            }
        }
        let mut entry = vec![
            id.to_string(),
            String::new(),
            character_bits.to_string(),
            character_param_bits.to_string(),
            flag(12),
            flag(13),
            item_bits.to_string(),
            item_add.to_string(),
            item_param_bits.to_string(),
            send_bits.to_string(),
            send_param_bits.to_string(),
            flag(1),
        ];
        if native {
            if row[0x18] >= 32 {
                return Err(format!("stat {id} has invalid ValShift {}", row[0x18]));
            }
            entry.push(row[0x18].to_string());
        }
        fields.rows.push(entry);
    }
    Ok(fields)
}

/// Native gameplay records are compiled from the same text. Reject column loss
/// or narrowing before the save and state readers can disagree on a bit boundary.
fn attach_native_stats(fields: &mut Table, bytes: &[u8]) -> Result<(), String> {
    let text = Table::parse("itemstatcost.txt", bytes);
    if text.col("ID").is_some() {
        return Err("native stats require implicit IDs".into());
    }
    for column in &fields.header[1..] {
        if text
            .header
            .iter()
            .filter(|key| key.eq_ignore_ascii_case(column))
            .count()
            != 1
        {
            return Err(format!("expected one native {column} column"));
        }
    }
    let rows = text.records();
    if rows.len() != fields.rows.len() {
        return Err(format!(
            "{} native records for {} compiled stats",
            rows.len(),
            fields.rows.len()
        ));
    }
    let mut names = HashSet::new();
    for (id, (entry, source)) in fields.rows.iter_mut().zip(rows).enumerate() {
        // *ID is a comment. Even duplicate values have no effect on the ordinal.
        let name = text.get(source, "Stat").trim();
        if source.len() != text.header.len()
            || name.is_empty()
            || name.contains(char::is_control)
            || name.contains(char::REPLACEMENT_CHARACTER)
            || !names.insert(name.to_ascii_lowercase())
        {
            return Err(format!("invalid or duplicate native stat record {id}"));
        }
        entry[STAT_NAME_COLUMN] = name.to_owned();
        for (column, value) in fields.header.iter().zip(entry.iter()).skip(2) {
            let cell = text.get(source, column).trim();
            let number = if cell.is_empty() {
                0
            } else {
                cell.parse::<i32>()
                    .map_err(|_| format!("invalid {column} for native stat {id}"))?
            };
            if value.parse::<i32>() != Ok(number) {
                return Err(format!(
                    "stat {id} {column} is {number} in native text, {value} in gameplay records"
                ));
            }
        }
    }
    Ok(())
}

fn check_native_layout(fields: &Table) -> Result<(), String> {
    if fields.rows.len() < 368 {
        return Err(format!(
            "expected at least 368 native stats, got {}",
            fields.rows.len()
        ));
    }
    // Items store biased resistances. State lists send signed resistances
    // directly. The immunity bonuses are unsigned in both streams.
    for (id, name, bits, add, signed) in [
        (36usize, "damageresist", 9, 200, 1),
        (37, "magicresist", 9, 200, 1),
        (39, "fireresist", 9, 200, 1),
        (41, "lightresist", 9, 200, 1),
        (43, "coldresist", 9, 200, 1),
        (45, "poisonresist", 9, 200, 1),
        (187, "item_pierce_cold_immunity", 10, 0, 0),
        (189, "item_pierce_fire_immunity", 10, 0, 0),
        (190, "item_pierce_light_immunity", 10, 0, 0),
        (191, "item_pierce_poison_immunity", 10, 0, 0),
        (192, "item_pierce_damage_immunity", 10, 0, 0),
        (193, "item_pierce_magic_immunity", 10, 0, 0),
    ] {
        let row = &fields.rows[id];
        if fields.get(row, "Stat") != name
            || fields.int(row, "Save Bits") != bits
            || fields.int(row, "Save Add") != add
            || fields.int(row, "Send Bits") != bits
            || fields.int(row, "Signed") != signed
            || fields.int(row, "ValShift") != 0
            || fields.int(row, "Save Param Bits") != 0
            || fields.int(row, "Send Param Bits") != 0
        {
            return Err(format!("invalid native {name} encoding at stat {id}"));
        }
    }
    // The two mastery rows have the same *ID comment and different effects.
    for (id, name) in [(212, "passive_mastery_gethit_rate"), (213, "passive_mastery_attack_speed")] {
        if fields.get(&fields.rows[id], "Stat") != name {
            return Err(format!("expected {name} at native stat {id}"));
        }
    }
    for id in [
        166usize, 195, 196, 197, 198, 199, 201, 203, 206, 207, 209, 212, 213,
        342, 343, 344, 345, 346, 347, 348, 360,
    ] {
        if fields.int(&fields.rows[id], "Send Param Bits") != 16 {
            return Err(format!("expected 16 Send Param Bits for native stat {id}"));
        }
    }
    // These values occur in the item body or follow a grouped property's
    // leading stat without a separate ID. Losing a width shifts the rest of the item.
    let fixed = [(17usize, 9), (18, 9), (31, 11), (72, 9), (73, 8), (194, 4), (356, 2)];
    let elemental = (48..=59).zip([8, 9, 6, 10, 8, 9, 8, 9, 8, 10, 10, 9]);
    for (id, bits) in fixed.into_iter().chain(elemental) {
        if fields.int(&fields.rows[id], "Save Bits") != bits {
            return Err(format!("expected {bits} Save Bits for native stat {id}"));
        }
    }
    Ok(())
}

fn attach_names(fields: &mut Table, bytes: &[u8]) -> Result<(), String> {
    let mut lines = bytes
        .split(|&byte| byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let header: Vec<_> = lines
        .next()
        .unwrap_or_default()
        .split(|&byte| byte == b'\t')
        .collect();
    let required_column = |name: &str| {
        let mut matches = header
            .iter()
            .enumerate()
            .filter(|(_, key)| key.eq_ignore_ascii_case(name.as_bytes()));
        let (index, _) = matches
            .next()
            .ok_or_else(|| format!("missing {name} column for compiled stat names"))?;
        if matches.next().is_some() {
            return Err(format!("duplicate {name} column for compiled stat names"));
        }
        Ok(index)
    };
    let id_column = required_column("ID")?;
    let name_column = required_column("Stat")?;
    let names: Vec<_> = lines.filter(|line| !line.is_empty()).collect();
    if names.len() != fields.rows.len() {
        return Err(format!(
            "{} name records for {} compiled stats",
            names.len(),
            fields.rows.len(),
        ));
    }

    let mut seen_names = HashSet::new();
    for (id, (entry, source)) in fields.rows.iter_mut().zip(names).enumerate() {
        let cells: Vec<_> = source.split(|&byte| byte == b'\t').collect();
        if cells
            .get(id_column)
            .and_then(|cell| str::from_utf8(cell).ok())
            .and_then(|cell| cell.trim().parse::<usize>().ok())
            != Some(id)
        {
            return Err(format!("stat name record {id} is missing its matching ID"));
        }
        let name = cells
            .get(name_column)
            .ok_or_else(|| format!("missing name for stat {id}"))?;
        let name =
            str::from_utf8(name).map_err(|_| format!("invalid encoding for stat {id} name"))?;
        if name.trim().is_empty() || name.chars().any(char::is_control) {
            return Err(format!("invalid name for stat {id}"));
        }
        if !seen_names.insert(name.to_ascii_lowercase()) {
            return Err(format!("duplicate name for stat {id}"));
        }
        entry[STAT_NAME_COLUMN] = name.to_owned();
    }
    Ok(())
}

fn invalid_data(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod native_tests;

#[cfg(test)]
mod tests {
    use std::{env, fmt::Write, path::Path};

    use d2_items::item_codec::ItemSaveData;
    use d2_save::{item_save::ItemSaveTables, save_sections::{CountedCharacterSections, SKILL_COUNT, STATS_OFFSET}};
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    use super::*;
    use crate::character::{
        bootstrap::CharacterBootstrap,
        saved_stats::{SavedQ8Word, SavedResourceWords, SavedStatSchema, SavedVitalsWords},
    };

    fn decode(bytes: &[u8]) -> Result<Table, String> {
        decode_compiled(bytes, false)
    }

    fn compiled_rows(count: u16) -> Vec<u8> {
        let mut bytes = vec![0; 4 + usize::from(count) * RECORD_BYTES];
        bytes[..4].copy_from_slice(&u32::from(count).to_le_bytes());
        for id in 0..count {
            record(&mut bytes, usize::from(id))[..2].copy_from_slice(&id.to_le_bytes());
        }
        bytes
    }

    fn record(bytes: &mut [u8], id: usize) -> &mut [u8] {
        let start = 4 + id * RECORD_BYTES;
        &mut bytes[start..start + RECORD_BYTES]
    }

    #[test]
    fn native_d2r_stats_ignore_comment_ids_and_reject_mismatched_gameplay_fields() {
        let mut bytes = compiled_rows(2);
        record(&mut bytes, 1)[0x09] = 16;
        record(&mut bytes, 1)[0x18] = 8;
        let mut fields = decode_compiled(&bytes, true).unwrap();
        let source = concat!(
            "Stat\t*ID\tCSvBits\tCSvParam\tSaved\tCSvSigned\tSave Bits\tSave Add\tSave Param Bits\tSend Bits\tSend Param Bits\tSigned\tValShift\n",
            "first\t1\t\t\t\t\t\t\t\t\t\t\t\nExpansion\n",
            "second\t1\t\t\t\t\t\t\t\t\t16\t\t8\n",
        );
        attach_native_stats(&mut fields, source.as_bytes()).unwrap();
        assert_eq!(fields.get(&fields.rows[0], "ID"), "0");
        assert_eq!(fields.get(&fields.rows[1], "Stat"), "second");
        assert!(check_native_layout(&fields).is_err());
        for (old, new) in [
            ("*ID", "ID"),
            ("second", "FIRST"),
            ("16", "8"),
            ("16", "272"),
            ("16", "bad"),
            ("\t8\n", "\t0\n"),
            ("\t8\n", "\n"),
        ] {
            assert!(attach_native_stats(&mut fields, source.replace(old, new).as_bytes()).is_err());
        }
        record(&mut bytes, 1)[0x18] = 32;
        assert!(decode_compiled(&bytes, true).is_err());
    }

    fn write_archive(dir: &Path, name: &str, members: &[(&str, &[u8])]) {
        let mut archive = MpqArchive::create(dir.join(name), CreateOptions::default()).unwrap();
        for (member, bytes) in members {
            archive
                .add_file_from_bytes(member, bytes, AddFileOptions::default())
                .unwrap();
        }
    }

    #[test]
    fn uses_winning_compiled_encodings_and_ignores_stale_text_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let base = compiled_rows(173);
        let mut names = b"Stat\tID\tCSvBits\tSave Add\r\nstat_zero\t0\t\xff\t47\r\n".to_vec();
        for id in 1..=172 {
            names.extend_from_slice(format!("stat_{id}\t{id}\r\n").as_bytes());
        }
        write_archive(
            dir.path(),
            "d2data.mpq",
            &[(BIN_MEMBER, &base), (TXT_MEMBER, &names)],
        );
        let mut patch = compiled_rows(173);
        let row = record(&mut patch, 0);
        row[4..8].copy_from_slice(&(1_u32 << 12 | 1_u32 << 13 | 1_u32 << 27).to_le_bytes());
        row[8..12].copy_from_slice(&[32, 0, 7, 5]);
        row[0x19] = 24;
        row[0x1c..0x20].copy_from_slice(&(-7_i32).to_le_bytes());
        row[0x24..0x28].copy_from_slice(&32_u32.to_le_bytes());
        record(&mut patch, 172)[0x08] = 2;
        write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, &patch)]);

        let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
        let fields = read(&mut archives).unwrap();
        let row = &fields.rows[0];
        let cells: Vec<&str> = row.iter().map(String::as_str).collect();
        assert_eq!(
            cells,
            [
                "0",
                "stat_zero",
                "7",
                "5",
                "1",
                "1",
                "24",
                "-7",
                "32",
                "32",
                "0",
                "0"
            ]
        );
        let saved = SavedStatSchema::from_table(&fields).unwrap();
        assert_eq!(saved.widths(0), Some((7, 5)));
        let types = Table::parse("itemtypes.txt", b"Code");
        let bases = Table::parse("items", b"code\ttype");
        let items = ItemSaveTables::from_tables(&fields, &types, &bases, &bases, &bases).unwrap();
        assert_eq!(items.stat_id("STAT_ZERO"), Some(0));
        let item = items.stat_encoding(0).unwrap();
        assert_eq!(
            (
                item.name,
                item.save_bits,
                item.save_add,
                item.save_param_bits
            ),
            ("stat_zero", 24, -7, 32)
        );

        let mut skills = String::from("skill\tId\tcharclass\nAttack\t0\t\n");
        for id in 1..=SKILL_COUNT {
            writeln!(skills, "Skill{id}\t{id}\tama").unwrap();
        }
        let skills = Table::parse("skills.txt", skills.as_bytes());
        let classes = Table::parse("charstats.txt", b"class\tSkill 1\tSkill 2\tSkill 3\tSkill 4\tSkill 5\tSkill 6\tSkill 7\tSkill 8\tSkill 9\tSkill 10\nAmazon");
        let experience = Table::parse("experience.txt", b"Level\tAmazon\nMaxLvl\t99");
        // The constructor validates the alignment packet using stat 172's Send layout.
        CharacterBootstrap::from_tables(&skills, &classes, &experience, &fields, 0).unwrap();
    }

    #[test]
    fn absent_binary_preserves_text_only_admission() {
        let dir = tempfile::tempdir().unwrap();
        let minimal = b"ID\tCSvBits\n12\t6\n12\t7\n42\t0\n";
        write_archive(dir.path(), "d2data.mpq", &[(TXT_MEMBER, minimal)]);
        let fields = read(&mut DataSource::open_legacy(dir.path(), false).unwrap()).unwrap();
        let old_fields = Table::parse("itemstatcost.txt", minimal);
        assert_eq!(fields.header, old_fields.header);
        assert_eq!(fields.rows, old_fields.rows);
        assert_eq!(
            SavedStatSchema::from_table(&fields).unwrap().widths(12),
            Some((7, 0))
        );
    }

    #[test]
    fn invalid_winning_binary_never_uses_lower_binary_or_text() {
        let good = compiled_rows(1);
        let text = b"ID\tStat\tCSvBits\n0\tstat_zero\t7\n";
        let oversized = vec![0; MAX_BIN_BYTES as usize + 1];
        for (bad, expected) in [
            (&good[..good.len() - 1], "payload length"),
            (oversized.as_slice(), "read limit"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            write_archive(
                dir.path(),
                "d2data.mpq",
                &[(BIN_MEMBER, &good), (TXT_MEMBER, text)],
            );
            write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, bad)]);
            let error = read(&mut DataSource::open_legacy(dir.path(), false).unwrap())
                .err()
                .expect("the winning binary should fail");
            let detail = error.to_string();
            assert!(
                detail.contains("itemstatcost.bin")
                    && detail.contains("Patch_D2.mpq")
                    && detail.contains(expected),
                "{detail}"
            );
        }
    }

    #[test]
    fn requires_exact_extent_and_positional_ids() {
        let good = compiled_rows(2);
        let excessive_count = (MAX_RECORDS as u32 + 1).to_le_bytes();
        let mut trailing = good.clone();
        trailing.push(0);
        for (bytes, expected) in [
            (&good[..3], "missing record count"),
            (&[0; 4][..], "invalid record count 0"),
            (excessive_count.as_slice(), "invalid record count 512"),
            (&good[..good.len() - 1], "payload length"),
            (&trailing, "payload length"),
        ] {
            assert!(
                decode(bytes).err().unwrap().contains(expected),
                "{expected}"
            );
        }
        let mut duplicate_id = good;
        record(&mut duplicate_id, 1)[0] = 0;
        assert_eq!(
            decode(&duplicate_id).err().as_deref(),
            Some("stat ID 0 does not match record 1")
        );
        let max = compiled_rows(MAX_RECORDS as u16);
        assert_eq!(max.len(), MAX_BIN_BYTES as usize);
        assert_eq!(decode(&max).unwrap().rows.len(), MAX_RECORDS);
    }

    #[test]
    fn distinguishes_unused_widths_and_checks_each_field_boundary() {
        for (offset, column) in [
            (0x08, "Send Bits"),
            (0x09, "Send Param Bits"),
            (0x0a, "CSvBits"),
            (0x0b, "CSvParam"),
            (0x19, "Save Bits"),
            (0x24, "Save Param Bits"),
        ] {
            let mut input = compiled_rows(1);
            for value in [0_u8, 32] {
                record(&mut input, 0)[offset] = value;
                let fields = decode(&input).unwrap();
                assert_eq!(fields.int(&fields.rows[0], column), i64::from(value));
            }
            record(&mut input, 0)[offset] = 33;
            assert_eq!(
                decode(&input).err(),
                Some(format!("stat 0 has invalid {column} width 33"))
            );
        }
        let mut wide = compiled_rows(1);
        record(&mut wide, 0)[0x25] = 1;
        assert_eq!(
            decode(&wide).err().as_deref(),
            Some("stat 0 has invalid Save Param Bits width 256")
        );
    }

    #[test]
    fn rejects_names_with_missing_or_ambiguous_identity() {
        let mut fields = decode(&compiled_rows(2)).unwrap();
        for (text, expected) in [
            (&b"*ID\tStat\n0\talpha\n1\tbeta"[..], "missing ID"),
            (
                b"ID\tStat\tstat\n0\talpha\talpha\n1\tbeta\tbeta",
                "duplicate Stat column",
            ),
            (b"ID\tStat\n0\talpha", "1 name records for 2"),
            (
                b"ID\tStat\n1\talpha\n0\tbeta",
                "record 0 is missing its matching ID",
            ),
            (
                b"ID\tStat\n0\talpha\n0\tbeta",
                "record 1 is missing its matching ID",
            ),
            (b"ID\tStat\n0\talpha\n1", "missing name for stat 1"),
            (b"ID\tStat\n0\talpha\n1\t", "invalid name for stat 1"),
            (b"ID\tStat\n0\talpha\n1\tALPHA", "duplicate name for stat 1"),
            (b"ID\tStat\n0\talpha\n1\t\xff", "invalid encoding"),
        ] {
            assert!(
                attach_names(&mut fields, text)
                    .unwrap_err()
                    .contains(expected),
                "{expected}"
            );
        }
        attach_names(&mut fields, b"ID\tStat\r\n0\talpha\r\n1\tbeta\r\n").unwrap();
        assert_eq!(fields.get(&fields.rows[1], "Stat"), "beta");
    }

    const ROSTER_STAT_COLUMNS: &str = "ID\tStat\tCSvBits\tCSvParam\tCSvSigned\tSave Bits\tfMin\top\top stat1\top stat2\top stat3\tValShift";

    #[test]
    fn roster_level_uses_admitted_last_write_and_zero_when_absent() {
        let stat_cost = Table::parse(
            "itemstatcost.txt",
            format!("{ROSTER_STAT_COLUMNS}\n12\tlevel\t7\t0\t0\t0\t0\t0").as_bytes(),
        );
        let roster_level = text_roster_level(&stat_cost);
        assert!(roster_level.is_some());
        // Ordinary admission does not require the diagnostic 'Saved' column.
        let encodings = AdmissionStatEncodings {
            roster_level,
            ..Default::default()
        };
        let schema = SavedStatSchema::from_admission_table(&stat_cost, encodings).unwrap();
        for (gf, expected) in [
            (&b"gf\xff\x01"[..], 0),
            (&b"gf\x0c\x4a\xff\x01"[..], 37),
            (&b"gf\x0c\x18\x0c\x4a\x0c\x4a\xff\x01"[..], 37),
            (&b"gf\x0c\x4a\x0c\x00\xff\x01"[..], 0),
        ] {
            let mut save = vec![0; STATS_OFFSET];
            save[43] = 29;
            save.extend_from_slice(gf);
            save.extend_from_slice(b"if");
            let sections = CountedCharacterSections::parse(&save, |id| schema.widths(id)).unwrap();
            assert_eq!(schema.roster_level(&sections.stats), Some(expected));
            assert!(schema.inspect(&save).is_err());
        }
    }

    #[test]
    fn roster_level_requires_proven_metadata_from_the_winning_member() {
        for (row, expected) in [
            ("12\tlevel\t7", None),
            ("12\tlevel\t7\t\t\t\t", None),
            ("12\tlevel\t7\t\t\t\t\t", Some(0)),
        ] {
            let text = format!("{ROSTER_STAT_COLUMNS}\n{row}");
            let table = Table::parse("itemstatcost.txt", text.as_bytes());
            let encodings = AdmissionStatEncodings {
                roster_level: text_roster_level(&table),
                ..Default::default()
            };
            let schema = SavedStatSchema::from_admission_table(&table, encodings).unwrap();
            assert_eq!(schema.widths(12), Some((7, 0)));
            assert_eq!(schema.roster_level(&[]), expected);
        }

        let dir = tempfile::tempdir().unwrap();
        let mut text = format!("{ROSTER_STAT_COLUMNS}\n");
        for id in 0..FIRST_VITAL_STAT {
            writeln!(text, "{id}\tstat_{id}").unwrap();
        }
        for id in FIRST_VITAL_STAT..FIRST_VITAL_STAT + VITAL_STAT_COUNT as u32 {
            writeln!(text, "{id}\tstat_{id}\t21\t\t0\t0\t0\t0\t\t\t\t8").unwrap();
        }
        text.push_str("12\tlevel\t7\t0\t0\t0\t0\t0\n");
        write_archive(dir.path(), "d2data.mpq", &[(TXT_MEMBER, text.as_bytes())]);
        let read_schema = || {
            let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
            let (table, encoding) = read_for_admission(&mut archives).unwrap();
            SavedStatSchema::from_admission_table(&table, encoding).unwrap()
        };
        let text_schema = read_schema();
        assert_eq!(text_schema.roster_level(&[]), Some(0));

        // Authored layer-zero writes in this order: life 0x100, maximum life
        // 0x1fffff, mana 0x380, life 0x180, maximum mana 0x1000, stamina 0.
        let mut save = vec![0; STATS_OFFSET];
        save.extend_from_slice(b"gf\x06\x00\x02\xc0\x81\xff\xff\x8f\x00\x70\x00\x18\x00\x0c\x00\x09\x00\x20\x80\x02\x00\x00\xf0\x1fif");
        let records = CountedCharacterSections::parse(&save, |id| text_schema.widths(id))
            .unwrap()
            .stats;
        let saved_word = |value, record_index| {
            Some(SavedQ8Word {
                value,
                record_index,
            })
        };
        let expected = SavedVitalsWords {
            life: SavedResourceWords {
                current_q8: saved_word(0x180, 3),
                base_max_q8: saved_word(0x1f_ffff, 1),
            },
            mana: SavedResourceWords {
                current_q8: saved_word(0x380, 2),
                base_max_q8: saved_word(0x1000, 4),
            },
            stamina: SavedResourceWords {
                current_q8: saved_word(0, 5),
                base_max_q8: None,
            },
        };
        assert_eq!(text_schema.saved_vitals(&records), Some(expected));

        let mut plain = compiled_rows(13);
        for id in FIRST_VITAL_STAT as usize..FIRST_VITAL_STAT as usize + VITAL_STAT_COUNT {
            let resource = record(&mut plain, id);
            resource[0x0a] = 21;
            resource[0x18] = 8;
        }
        record(&mut plain, 12)[0x0a] = 7;
        write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, &plain)]);
        let compiled_schema = read_schema();
        assert_eq!(compiled_schema.roster_level(&[]), Some(0));
        assert_eq!(compiled_schema.saved_vitals(&records), Some(expected));

        let mut bad_shift = plain.clone();
        record(&mut bad_shift, 6)[0x18] = 7;
        write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, &bad_shift)]);
        let schema = read_schema();
        assert_eq!(schema.widths(6), Some((21, 0)));
        assert_eq!(schema.saved_vitals(&records), None);
        for (offset, value) in [(0x05, 0x20), (0x0a, 20), (0x0b, 1)] {
            let mut unsupported = plain.clone();
            record(&mut unsupported, 6)[offset] = value;
            assert!(compiled_saved_vitals(&unsupported).is_none());
        }

        let short_last_row = Table::parse(
            "itemstatcost.txt",
            format!("{text}6\tstat_6\t21\n").as_bytes(),
        );
        assert!(text_saved_vitals(&short_last_row).is_none());
        assert_eq!(
            SavedStatSchema::from_table(&short_last_row)
                .unwrap()
                .widths(6),
            Some((21, 0))
        );

        for (offset, value) in [
            (0x05, 0x04), // fMin
            (0x05, 0x20), // CSvSigned
            (0x0a, 8),
            (0x0b, 1),
            (0x19, 7),
            (0x54, 2),
        ] {
            let mut unsupported = plain.clone();
            record(&mut unsupported, 12)[offset] = value;
            assert!(compiled_roster_level(&unsupported).is_none());
        }

        // A winning compiled source for a different stat can still affect level.
        let source = record(&mut plain, 0);
        source[0x54] = 2;
        source[0x5c..0x5e].copy_from_slice(&12_u16.to_le_bytes());
        write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, &plain)]);
        let schema = read_schema();
        assert_eq!(schema.widths(12), Some((7, 0)));
        assert_eq!(schema.roster_level(&[]), None);

        let inbound_target = Table::parse(
            "itemstatcost.txt",
            format!("{text}13\tmodifier\t0\t0\t0\t0\t0\t2\t\tlevel\n").as_bytes(),
        );
        assert!(text_roster_level(&inbound_target).is_none());
        let widths_only = Table::parse("itemstatcost.txt", b"ID\tCSvBits\n12\t7");
        assert!(text_roster_level(&widths_only).is_none());
    }

    const STRENGTH_COLUMNS: &str = "ID\tStat\tSaved\tCSvBits\tCSvParam\tCSvSigned\tValShift\tfMin\tfCallback\top\top stat1\top stat2\top stat3";
    const STRENGTH_ROW: &str = "0\tstrength\t1\t10\t0\t0\t0\t0\t0\t0\t\t\t";
    const OTHER_STAT_ROW: &str = "1\tother\t0\t0\t0\t0\t0\t0\t0\t0\t\t\t";

    fn strength_text() -> String {
        format!("{STRENGTH_COLUMNS}\n{STRENGTH_ROW}\n{OTHER_STAT_ROW}\n")
    }

    #[test]
    fn text_strength_requires_explicit_neutral_metadata() {
        let baseline = strength_text();
        let table = || Table::parse("itemstatcost.txt", baseline.as_bytes());
        let schema = |table: &Table| {
            SavedStatSchema::from_admission_table(
                table,
                AdmissionStatEncodings {
                    authored_strength: text_authored_strength(table),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let plain = table();
        assert!(schema(&plain).can_project_authored_strength());
        assert!(
            !SavedStatSchema::from_table(&plain)
                .unwrap()
                .can_project_authored_strength()
        );
        for (field, invalid) in [
            ("Stat", "other"),
            ("Saved", "0"),
            ("Saved", "yes"),
            ("CSvSigned", "1"),
            ("CSvSigned", "unknown"),
            ("CSvParam", "1"),
            ("CSvBits", "0"),
            ("CSvBits", "32"),
            ("CSvBits", "-1"),
            ("ValShift", "8"),
            ("fMin", "1"),
            ("fCallback", "1"),
            ("op", "2"),
        ] {
            let mut unsupported = table();
            let index = unsupported.col(field).unwrap();
            unsupported.rows[0][index] = invalid.to_owned();
            assert!(
                text_authored_strength(&unsupported).is_none(),
                "{field}={invalid}"
            );
            if field != "CSvBits" && field != "CSvParam" {
                assert_eq!(schema(&unsupported).widths(0), Some((10, 0)));
            }
        }

        let mut op = table();
        let operation = op.col("op").unwrap();
        let target = op.col("op stat2").unwrap();
        op.rows[1][operation] = "2".to_owned();
        op.rows[1][target] = "other".to_owned();
        assert!(text_authored_strength(&op).is_some());
        for incoming in ["STRENGTH", "0", "strength\0suffix"] {
            op.rows[1][target] = incoming.to_owned();
            assert!(text_authored_strength(&op).is_none());
        }
        op.rows[1].truncate(target);
        assert!(text_authored_strength(&op).is_none());

        // Width-only, truncated, ambiguously named and duplicate-column data can
        // still describe persisted saves without authorizing live projection.
        for unsupported in [
            "ID\tCSvBits\n0\t10".to_owned(),
            baseline.replace("\tfCallback", ""),
            format!("{STRENGTH_COLUMNS}\n0\tstrength\t1\t10"),
            format!("{STRENGTH_COLUMNS}\n{STRENGTH_ROW}\n{STRENGTH_ROW}"),
            format!("{STRENGTH_COLUMNS}\tOp\n{STRENGTH_ROW}\t0"),
            format!("{STRENGTH_COLUMNS}\n{STRENGTH_ROW}\n1\tstrength\t0\t0\t0\t0\t0\t0\t0\t0"),
        ] {
            let unsupported = Table::parse("itemstatcost.txt", unsupported.as_bytes());
            assert!(!schema(&unsupported).can_project_authored_strength());
            assert_eq!(schema(&unsupported).widths(0), Some((10, 0)));
        }
        let mut blanks = table();
        for field in [
            "CSvParam",
            "CSvSigned",
            "ValShift",
            "fMin",
            "fCallback",
            "op",
        ] {
            let index = blanks.col(field).unwrap();
            blanks.rows[0][index].clear();
        }
        assert!(schema(&blanks).can_project_authored_strength());
    }

    #[test]
    fn compiled_strength_proof_uses_winning_flags_and_ignores_item_widths() {
        let dir = tempfile::tempdir().unwrap();
        let names = strength_text();
        write_archive(dir.path(), "d2data.mpq", &[(TXT_MEMBER, names.as_bytes())]);
        let read_schema = || {
            let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
            let (table, encoding) = read_for_admission(&mut archives).unwrap();
            SavedStatSchema::from_admission_table(&table, encoding).unwrap()
        };
        assert!(read_schema().can_project_authored_strength());

        let mut plain = compiled_rows(2);
        let strength = record(&mut plain, 0);
        strength[4..8].copy_from_slice(&(SAVED | (1 << 1)).to_le_bytes());
        strength[0x08] = 9;
        strength[0x09] = 3;
        strength[0x0a] = 10;
        strength[0x19] = 8;
        strength[0x1c..0x20].copy_from_slice(&7_i32.to_le_bytes());
        strength[0x24..0x28].copy_from_slice(&2_u32.to_le_bytes());
        write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, &plain)]);
        assert!(read_schema().can_project_authored_strength());
        let mut compiled = decode(&plain).unwrap();
        attach_names(&mut compiled, names.as_bytes()).unwrap();
        let mut ambiguous_names = decode(&plain).unwrap();
        attach_names(
            &mut ambiguous_names,
            b"ID\tStat\n0\tstrength\n1\tStrength \n",
        )
        .unwrap();
        assert!(compiled_authored_strength(&plain, &ambiguous_names).is_none());
        for (offset, value) in [
            (0x05, 0x00), // Saved cleared
            (0x05, 0x14), // fMin
            (0x05, 0x18), // fCallback
            (0x05, 0x30), // CSvSigned
            (0x0a, 0),
            (0x0a, 32),
            (0x0b, 1),
            (0x18, 8),
            (0x54, 2),
        ] {
            let mut unsupported = plain.clone();
            record(&mut unsupported, 0)[offset] = value;
            assert!(
                compiled_authored_strength(&unsupported, &compiled).is_none(),
                "{offset:#x}={value}"
            );
        }

        let mut source = plain.clone();
        let other = record(&mut source, 1);
        other[0x54] = 2;
        other[0x58..0x5e].fill(u8::MAX);
        assert!(compiled_authored_strength(&source, &compiled).is_some());
        for offset in [0x58, 0x5a, 0x5c] {
            let mut incoming = source.clone();
            record(&mut incoming, 1)[offset..offset + 2].copy_from_slice(&0_u16.to_le_bytes());
            assert!(compiled_authored_strength(&incoming, &compiled).is_none());
        }

        // Qualified text cannot supply the flags for a winning compiled row.
        let mut callback = plain.clone();
        record(&mut callback, 0)[0x05] |= 0x08;
        write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, &callback)]);
        let persisted = read_schema();
        assert!(!persisted.can_project_authored_strength());
        assert_eq!(persisted.widths(0), Some((10, 0)));
    }

    #[test]
    fn authored_gold_and_experience_require_qualified_winning_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut text = strength_text();
        for id in 2..EXPERIENCE_STAT {
            writeln!(text, "{id}\tstat_{id}\t0\t0\t0\t0\t0\t0\t0\t0\t\t\t").unwrap();
        }
        let xp = EXPERIENCE_STAT as usize;
        let gold = GOLD_STAT as usize;
        writeln!(text, "{xp}\texperience\t1\t32\t0\t0\t0\t0\t0\t0\t\t\t").unwrap();
        writeln!(text, "{gold}\tgold\t1\t31\t0\t0\t0\t0\t0\t0\t\t\t").unwrap();
        write_archive(dir.path(), "d2data.mpq", &[(TXT_MEMBER, text.as_bytes())]);

        let schema = || {
            let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
            let (table, encoding) = read_for_admission(&mut archives).unwrap();
            SavedStatSchema::from_admission_table(&table, encoding).unwrap()
        };
        let assert_projection = |schema: &SavedStatSchema, experience, gold| {
            assert_eq!(
                schema.can_project_authored_gold_or_experience(EXPERIENCE_STAT),
                experience
            );
            assert_eq!(
                schema.can_project_authored_gold_or_experience(GOLD_STAT),
                gold
            );
            assert!(!schema.can_project_authored_gold_or_experience(STRENGTH_STAT));
            assert!(!schema.can_project_authored_gold_or_experience(15));
        };
        let qualified_text = schema();
        assert_projection(&qualified_text, true, true);
        assert!(qualified_text.can_project_authored_strength());
        let table = || Table::parse("itemstatcost.txt", text.as_bytes());
        assert_projection(
            &SavedStatSchema::from_table(&table()).unwrap(),
            false,
            false,
        );

        let qualifies_text = |table: &Table| {
            [
                text_authored_base_stat(
                    table,
                    EXPERIENCE_STAT,
                    "experience",
                    MAX_AUTHORED_EXPERIENCE_SAVE_BITS,
                )
                .is_some(),
                text_authored_base_stat(table, GOLD_STAT, "gold", MAX_AUTHORED_GOLD_SAVE_BITS)
                    .is_some(),
            ]
        };
        for (row, column, value, expected) in [
            (xp, "CSvBits", "33", [false, true]),
            (gold, "CSvBits", "32", [true, false]),
            (gold, "CSvBits", "1", [true, true]),
            (xp, "CSvBits", "1", [true, true]),
            (xp, "op", "1", [false, true]),
            (gold, "CSvSigned", "1", [true, false]),
            (gold, "CSvParam", "1", [true, false]),
            (xp, "ValShift", "8", [false, true]),
            (xp, "Stat", "other", [false, true]),
        ] {
            let mut unknown = table();
            let column_index = unknown.col(column).unwrap();
            unknown.rows[row][column_index] = value.to_owned();
            assert_eq!(qualifies_text(&unknown), expected, "{row} {column}={value}");
        }
        for (column, duplicate, expected) in [
            ("ID", "13", [false, true]),
            ("Stat", " GOLD ", [true, false]),
        ] {
            let mut ambiguous = table();
            let column_index = ambiguous.col(column).unwrap();
            ambiguous.rows[1][column_index] = duplicate.to_owned();
            assert_eq!(qualifies_text(&ambiguous), expected);
        }
        for (target, expected) in [("13", [false, true]), (" GOLD ", [true, false])] {
            let mut incoming = table();
            let op_index = incoming.col("op").unwrap();
            let target_index = incoming.col("op stat2").unwrap();
            incoming.rows[1][op_index] = "2".to_owned();
            incoming.rows[1][target_index] = target.to_owned();
            assert_eq!(qualifies_text(&incoming), expected);
        }

        let mut compiled = compiled_rows((GOLD_STAT + 1) as u16);
        for (id, width) in [(0, 10), (xp, 32), (gold, 31)] {
            let row = record(&mut compiled, id);
            row[0x04..0x08].copy_from_slice(&SAVED.to_le_bytes());
            row[0x0a] = width;
        }
        write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, &compiled)]);
        assert_projection(&schema(), true, true);

        // A winning BIN refuses the affected stat even though its TXT row qualifies.
        for (id, offset, value, expected) in [
            (xp, 0x05, 0x30, [false, true]),
            (gold, 0x05, 0x18, [true, false]),
            (xp, 0x0a, 0, [false, true]),
            (gold, 0x0a, 32, [true, false]),
            (xp, 0x0b, 1, [false, true]),
            (gold, 0x18, 8, [true, false]),
        ] {
            let mut unknown = compiled.clone();
            record(&mut unknown, id)[offset] = value;
            write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, &unknown)]);
            let winning = schema();
            assert_projection(&winning, expected[0], expected[1]);
            assert!(winning.can_project_authored_strength());
        }
        let row = record(&mut compiled, 1);
        row[0x54] = 2;
        row[0x58..0x5e].fill(u8::MAX);
        row[0x58..0x5a].copy_from_slice(&(GOLD_STAT as u16).to_le_bytes());
        write_archive(dir.path(), "Patch_D2.mpq", &[(BIN_MEMBER, &compiled)]);
        assert_projection(&schema(), true, false);
    }

    #[test]
    #[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
    fn installed_compiled_projection_matches_all_legacy_text_fields() {
        let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
        let mut archives = DataSource::open_legacy(Path::new(&data), true).unwrap();
        for (member, expected) in [(BIN_MEMBER, 116_320), (TXT_MEMBER, 40_109)] {
            let asset = archives.read(member).unwrap().unwrap();
            assert!(asset.archive.eq_ignore_ascii_case("Patch_D2.mpq"));
            assert_eq!(asset.bytes.len(), expected);
        }
        let (compiled, encoding) = read_for_admission(&mut archives).unwrap();
        let text = super::super::read_excel(&mut archives, "itemstatcost.txt").unwrap();
        assert!(encoding.roster_level.is_some());
        assert!(encoding.saved_vitals.is_some());
        assert!(text_roster_level(&text).is_some());
        assert!(text_saved_vitals(&text).is_some());
        assert_eq!(compiled.rows.len(), 359);
        assert_eq!(compiled.rows.len(), text.rows.len());
        assert_eq!(compiled.header.len(), 12);
        for (id, (decoded, source)) in compiled.rows.iter().zip(&text.rows).enumerate() {
            assert_eq!(compiled.get(decoded, "ID"), text.get(source, "ID"));
            assert_eq!(compiled.get(decoded, "Stat"), text.get(source, "Stat"));
            for field in &compiled.header[2..] {
                assert!(text.col(field).is_some(), "missing expected column {field}");
                let source = text.get(source, field).trim();
                let expected = if source.is_empty() {
                    0
                } else {
                    source.parse::<i64>().unwrap()
                };
                assert_eq!(compiled.int(decoded, field), expected, "stat {id} {field}");
            }
        }
    }
}
