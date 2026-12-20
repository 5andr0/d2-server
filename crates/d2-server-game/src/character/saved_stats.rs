use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
};

use d2_save::{save_sections::{CharStat, CountedCharacterSections}};
use d2_tables::table::Table;

use super::stat_cost_bin::{
    AdmissionStatEncodings, EXPERIENCE_STAT, FIRST_VITAL_STAT, GOLD_STAT, ROSTER_LEVEL_STAT,
    VITAL_STAT_COUNT,
};

type StatKey = (u32, u16);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SavedStat {
    pub id: u32,
    pub layer: u16,
    /// Raw base word, preserving all bits of full-width unsigned values.
    pub value: i32,
}

/// Base words and ordered changed keys immediately after restoring character stats.
#[derive(Debug, Default)]
pub struct SavedStats {
    base: BTreeMap<StatKey, i32>,
    changed: BTreeSet<StatKey>,
}

impl SavedStats {
    pub fn base_entries(&self) -> impl Iterator<Item = SavedStat> + '_ {
        self.base
            .iter()
            .map(|(&(id, layer), &value)| SavedStat { id, layer, value })
    }

    pub fn changed_entries(&self) -> impl Iterator<Item = SavedStat> + '_ {
        self.changed.iter().map(|&(id, layer)| SavedStat {
            id,
            layer,
            value: self.base.get(&(id, layer)).copied().unwrap_or_default(),
        })
    }

    /// Keep restored stats past `last` without the status update that cannot carry their IDs.
    pub(super) fn untrack_past(&mut self, last: u32) {
        self.changed.retain(|&(id, _)| id <= last);
    }

    fn set(&mut self, key: StatKey, value: i32, track: bool) {
        if self.base.get(&key).copied().unwrap_or_default() == value {
            return;
        }
        if value == 0 {
            self.base.remove(&key);
        } else {
            self.base.insert(key, value);
        }
        if track {
            self.changed.insert(key);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct SavedQ8Word {
    pub(super) value: u32,
    /// Position of this last write in the original admitted stat stream.
    pub(super) record_index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct SavedResourceWords {
    pub(super) current_q8: Option<SavedQ8Word>,
    pub(super) base_max_q8: Option<SavedQ8Word>,
}

/// Raw saved Q8 words, before effective maxima, effects, and load fixups.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct SavedVitalsWords {
    pub(super) life: SavedResourceWords,
    pub(super) mana: SavedResourceWords,
    pub(super) stamina: SavedResourceWords,
}

struct SavedStatEncoding {
    value_bits: u32,
    parameter_bits: u32,
    flags: Option<SavedStatFlags>,
}

struct SavedStatFlags {
    signed_value: bool,
    track_change: bool,
}

/// The ItemStatCost schema shared by admission and read-only inspection.
pub(super) struct SavedStatSchema {
    rows: HashMap<u32, SavedStatEncoding>,
    has_inspection_columns: bool,
    encodings: AdmissionStatEncodings,
}

impl SavedStatSchema {
    pub(super) fn from_table(table: &Table) -> io::Result<Self> {
        if table.col("ID").is_none() || table.col("CSvBits").is_none() {
            return Err(invalid_data("itemstatcost.txt is missing ID or CSvBits"));
        }
        let has_inspection_columns =
            table.col("Saved").is_some() && table.col("CSvSigned").is_some();
        let mut rows = HashMap::new();
        for row in &table.rows {
            let Ok(id) = table.get(row, "ID").trim().parse() else {
                continue;
            };
            // Keep admission's width parsing and last-row precedence.
            let value_bits = u32::try_from(table.int(row, "CSvBits"));
            let parameter_bits = u32::try_from(table.int(row, "CSvParam"));
            let (Ok(value_bits), Ok(parameter_bits)) = (value_bits, parameter_bits) else {
                return Err(invalid_data(format!(
                    "negative character save width for stat {id}"
                )));
            };
            rows.insert(
                id,
                SavedStatEncoding {
                    value_bits,
                    parameter_bits,
                    flags: read_flags(table, row, id),
                },
            );
        }
        Ok(Self {
            rows,
            has_inspection_columns,
            encodings: AdmissionStatEncodings::default(),
        })
    }

    pub(super) fn from_admission_table(
        table: &Table,
        encodings: AdmissionStatEncodings,
    ) -> io::Result<Self> {
        let mut schema = Self::from_table(table)?;
        schema.encodings = encodings;
        Ok(schema)
    }

    pub(super) fn can_project_authored_strength(&self) -> bool {
        self.encodings.authored_strength.is_some()
    }

    pub(super) fn can_allocate_authored_strength(&self) -> bool {
        self.can_project_authored_strength() && self.encodings.authored_stat_points
    }

    pub(super) fn can_project_authored_gold_or_experience(&self, id: u32) -> bool {
        match id {
            EXPERIENCE_STAT => self.encodings.authored_experience,
            GOLD_STAT => self.encodings.authored_gold,
            _ => false,
        }
    }

    pub(super) fn has_roster_level(&self) -> bool {
        self.encodings.roster_level.is_some()
    }

    pub(super) fn roster_level(&self, records: &[CharStat]) -> Option<u16> {
        self.encodings.roster_level.as_ref()?;
        // The proven encoding is unsigned, unscaled and parameterless. A
        // missing key reads as zero, including after a saved zero removes it.
        Some(
            records
                .iter()
                .rfind(|word| word.id == ROSTER_LEVEL_STAT && word.param == 0)
                .map_or(0, |word| word.value as u16),
        )
    }

    /// Return the raw layer-zero words when all six table encodings are known.
    /// Each missing word stays absent, even when another resource was saved.
    pub(super) fn saved_vitals(&self, records: &[CharStat]) -> Option<SavedVitalsWords> {
        self.encodings.saved_vitals.as_ref()?;
        let mut words = [None; VITAL_STAT_COUNT];
        for (record_index, word) in records.iter().enumerate() {
            if word.param == 0
                && let Some(offset) = word.id.checked_sub(FIRST_VITAL_STAT)
                && let Some(slot) = words.get_mut(offset as usize)
            {
                *slot = Some(SavedQ8Word {
                    value: word.value,
                    record_index,
                });
            }
        }
        let [life, max_life, mana, max_mana, stamina, max_stamina] = words;
        Some(SavedVitalsWords {
            life: SavedResourceWords {
                current_q8: life,
                base_max_q8: max_life,
            },
            mana: SavedResourceWords {
                current_q8: mana,
                base_max_q8: max_mana,
            },
            stamina: SavedResourceWords {
                current_q8: stamina,
                base_max_q8: max_stamina,
            },
        })
    }

    /// Compute life percentage from saved layer-zero words when no modifier affects the maximum.
    /// Missing words count as zero.
    pub(super) fn life_percent(&self, records: &[CharStat]) -> Option<i32> {
        let life = self.saved_vitals(records)?.life;
        let words = [life.current_q8, life.base_max_q8].map(|word| word.map_or(0, |word| word.value as i32 >> 8));
        let [current, max] = words;
        Some(if max != 0 { current.wrapping_mul(100) / max } else { 0 })
    }

    pub(super) fn widths(&self, id: u32) -> Option<(u32, u32)> {
        self.rows
            .get(&id)
            .map(|row| (row.value_bits, row.parameter_bits))
    }

    /// CSvBits, CSvParam and CSvSigned define the saved stat layout. A missing CSvSigned column
    /// defaults to zero.
    pub(super) fn csv_encoding(&self, id: u32) -> Option<(u32, u32, bool)> {
        let row = self.rows.get(&id)?;
        let signed = row.flags.as_ref().is_some_and(|flags| flags.signed_value);
        Some((row.value_bits, row.parameter_bits, signed))
    }

    pub(super) fn inspect(&self, bytes: &[u8]) -> io::Result<SavedStats> {
        if !self.has_inspection_columns {
            return Err(invalid_data(
                "itemstatcost.txt is missing Saved or CSvSigned",
            ));
        }
        let sections =
            CountedCharacterSections::parse(bytes, |id| self.widths(id)).map_err(invalid_data)?;
        self.project(&sections.stats)
    }

    fn project(&self, records: &[CharStat]) -> io::Result<SavedStats> {
        self.project_words(records.iter().map(|record| (record.id, record.param, record.value)))
    }

    pub(super) fn project_words(
        &self,
        records: impl IntoIterator<Item = (u32, u32, u32)>,
    ) -> io::Result<SavedStats> {
        let mut stats = SavedStats::default();
        for (id, param, value) in records {
            let row = self.rows.get(&id).ok_or_else(|| invalid_data(format!("unknown stat {id}")))?;
            let flags = row.flags.as_ref().ok_or_else(|| {
                invalid_data(format!("invalid character save metadata for stat {id}"))
            })?;
            let layer = if row.parameter_bits == 0 {
                0
            } else {
                sign_extend(param, row.parameter_bits) as u16
            };
            let value = if flags.signed_value && row.value_bits < 32 {
                sign_extend(value, row.value_bits)
            } else {
                value as i32
            };
            stats.set((id, layer), value, flags.track_change);
        }
        Ok(stats)
    }
}

fn read_flags(table: &Table, row: &[String], id: u32) -> Option<SavedStatFlags> {
    let optional_integer = |name| match table.get(row, name).trim() {
        "" => Some(0),
        text => text.parse::<i64>().ok(),
    };
    optional_integer("CSvParam")?;
    let signed_value = optional_integer("CSvSigned")? != 0;
    let saved = optional_integer("Saved")? != 0;
    // The status update reads these five current values.
    let track_change = saved && !matches!(id, 6 | 8 | 10 | 13 | 14);
    Some(SavedStatFlags {
        signed_value,
        track_change,
    })
}

fn sign_extend(raw: u32, bits: u32) -> i32 {
    let shift = u32::BITS - bits;
    ((raw << shift) as i32) >> shift
}

fn invalid_data(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use d2_save::save_sections::{STATS_OFFSET, encode_stats};

    use super::*;

    fn schema(rows: &str) -> SavedStatSchema {
        let text = format!("ID\tSaved\tCSvBits\tCSvParam\tCSvSigned\n{rows}");
        SavedStatSchema::from_table(&Table::parse("itemstatcost.txt", text.as_bytes())).unwrap()
    }

    fn raw(id: u32, param: u32, value: u32) -> CharStat {
        CharStat { id, param, value }
    }

    fn entry(id: u32, layer: u16, value: i32) -> SavedStat {
        SavedStat { id, layer, value }
    }

    fn inspect(schema: &SavedStatSchema, records: &[CharStat]) -> SavedStats {
        let mut bytes = vec![0; STATS_OFFSET];
        bytes.extend(encode_stats(records, |id| schema.widths(id)).unwrap());
        bytes.extend_from_slice(b"ifJM\0\0");
        schema.inspect(&bytes).unwrap()
    }

    #[test]
    fn saved_counters_past_stash_gold_reach_the_joining_player() {
        let schema = schema("4\t1\t11\t\t0\n15\t1\t25\t\t0\n200\t1\t12\t\t0");
        let stats = inspect(&schema, &[raw(4, 0, 3), raw(15, 0, 10), raw(200, 0, 501)]);
        assert_eq!(super::super::admitted_saved_stats(&stats), [(200, 501)]);
    }

    #[test]
    fn interprets_signed_fields_and_orders_by_stat_then_packed_layer() {
        let schema = schema("42\t1\t5\t3\t1\n12\t1\t7\t\t0\n43\t1\t5\t3\t0");
        let records = [
            raw(42, 5, 21),
            raw(43, 5, 21),
            raw(42, 1, 3),
            raw(12, 0, 37),
        ];
        let stats = inspect(&schema, &records);
        let expected = [
            entry(12, 0, 37),
            entry(42, 1, 3),
            entry(42, 0xfffd, -11),
            entry(43, 0xfffd, 21),
        ];
        assert_eq!(stats.base_entries().collect::<Vec<_>>(), expected);
        assert_eq!(stats.changed_entries().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn retains_full_width_bits_and_ignores_fixed_point_scaling() {
        let schema = schema("7\t1\t21\t\t0\n13\t1\t32\t\t0\n42\t1\t32\t32\t1");
        let records = [
            raw(42, 1, 7),
            raw(42, 0x8000_0001, 0x8000_0000),
            raw(13, 0, 0x8848_e5a4),
            raw(7, 0, 283_956),
        ];
        let stats = inspect(&schema, &records);
        assert_eq!(
            stats.base_entries().collect::<Vec<_>>(),
            [
                entry(7, 0, 283_956),
                entry(13, 0, 0x8848_e5a4_u32 as i32),
                entry(42, 1, i32::MIN)
            ]
        );
        assert_eq!(
            stats.changed_entries().collect::<Vec<_>>(),
            [entry(7, 0, 283_956), entry(42, 1, i32::MIN)]
        );
    }

    #[test]
    fn returns_the_live_value_or_tracked_deletion_without_draining() {
        let schema = schema("0\t1\t10\t\t0\n1\t1\t10\t\t0\n12\t1\t7\t\t0");
        let records = [
            raw(12, 0, 37),
            raw(0, 0, 41),
            raw(12, 0, 37),
            raw(0, 0, 0),
            raw(12, 0, 42),
            raw(0, 0, 0),
            raw(12, 0, 37),
            raw(1, 0, 0),
        ];
        let stats = inspect(&schema, &records);
        assert_eq!(stats.base_entries().collect::<Vec<_>>(), [entry(12, 0, 37)]);
        let changed = [entry(0, 0, 0), entry(12, 0, 37)];
        assert_eq!(stats.changed_entries().collect::<Vec<_>>(), changed);
        assert_eq!(stats.changed_entries().collect::<Vec<_>>(), changed);

        let other_owner = inspect(&schema, &[raw(12, 0, 29)]);
        assert_eq!(
            other_owner.changed_entries().collect::<Vec<_>>(),
            [entry(12, 0, 29)]
        );
        assert_eq!(stats.changed_entries().collect::<Vec<_>>(), changed);
    }

    #[test]
    fn saved_flag_and_status_exclusions_control_tracking_only() {
        let schema = schema(
            "0\t0\t10\t\t0\n6\t1\t21\t\t0\n8\t1\t21\t\t0\n10\t1\t21\t\t0\n13\t1\t32\t\t0\n14\t1\t25\t\t0\n15\t2\t25\t\t0",
        );
        let records = [0, 6, 8, 10, 13, 14, 15].map(|id| raw(id, 0, 30));
        let stats = inspect(&schema, &records);
        assert_eq!(stats.base_entries().count(), 7);
        assert_eq!(
            stats.changed_entries().collect::<Vec<_>>(),
            [entry(15, 0, 30)]
        );
    }

    #[test]
    fn admission_widths_remain_usable_without_inspection_columns() {
        let table = Table::parse("itemstatcost.txt", b"ID\tCSvBits\n12\t6\n12\t7\n42\t0\n");
        let schema = SavedStatSchema::from_table(&table).unwrap();
        assert_eq!(schema.widths(12), Some((7, 0)));
        assert_eq!(schema.widths(42), Some((0, 0)));
        assert_eq!(
            schema.inspect(&[]).unwrap_err().to_string(),
            "itemstatcost.txt is missing Saved or CSvSigned"
        );
    }

    #[test]
    fn invalid_inspection_metadata_does_not_change_admission_widths() {
        let schema = schema("12\t1\t7\tbogus\t0");
        assert_eq!(schema.widths(12), Some((7, 0)));
        let mut bytes = vec![0; STATS_OFFSET];
        bytes.extend(encode_stats(&[raw(12, 0, 37)], |id| schema.widths(id)).unwrap());
        bytes.extend_from_slice(b"if");
        assert_eq!(
            schema.inspect(&bytes).unwrap_err().to_string(),
            "invalid character save metadata for stat 12"
        );
    }

    #[test]
    fn keeps_original_raw_words_and_nonzero_padding() {
        const STATS: &[u8] = b"gf\x07\x5a\xff\xf3";
        let schema = schema("7\t1\t5\t3\t1");
        let mut bytes = vec![0; STATS_OFFSET];
        bytes.extend_from_slice(STATS);
        bytes.extend_from_slice(b"ifJM\0\0");
        let sections = CountedCharacterSections::parse(&bytes, |id| schema.widths(id)).unwrap();

        let stats = schema.inspect(&bytes).unwrap();
        assert_eq!(
            stats.changed_entries().collect::<Vec<_>>(),
            [entry(7, 0xfffd, -11)]
        );
        assert_eq!(sections.stats, [raw(7, 5, 21)]);
        assert_eq!(&bytes[STATS_OFFSET..sections.items_offset - 2], STATS);
    }
}
