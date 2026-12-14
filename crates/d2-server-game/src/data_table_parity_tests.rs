//! Compiles every table from the installed text files and compares each output with the shipped
//! compiled file.

use std::{env, path::PathBuf};

use crate::archives::LegacyArchives;
use crate::data_tables::{self, TABLES};

use crate::data_source::strings::{STRING_MEMBERS, StringTable, lookup_string};

const EXCEL: &str = r"data\global\excel\";

/// Differences the shipped files are known to hold: `(file, byte offset, ours, shipped)`.
/// The shipped monster table stores the not-found string id for one name key that the shipped
/// string tables do contain, so compiling against those tables resolves it.
const KNOWN: &[(&str, usize, u8, u8)] = &[
    ("monstats.bin", 4 + 707 * 0x1a8 + 6, 0x92, 0x06),
    ("monstats.bin", 4 + 707 * 0x1a8 + 7, 0x2b, 0x15),
];

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn compiled_tables_match_the_shipped_files() {
    let root = PathBuf::from(
        env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA to the install directory"),
    );
    let mut reader = LegacyArchives::open(&root, true).unwrap();
    let strings: Vec<Option<Vec<u8>>> =
        STRING_MEMBERS.iter().map(|member| reader.read(member).unwrap().map(|m| m.bytes)).collect();
    let tables: [Option<StringTable<'_>>; 3] =
        std::array::from_fn(|i| strings[i].as_deref().and_then(StringTable::new));
    let lookup = |key: &[u8]| lookup_string(&tables, key);
    let mut source = |file: &str| reader.read(&format!("{EXCEL}{file}")).unwrap().map(|m| m.bytes);
    let compiled = data_tables::compile_all(&mut source, &lookup);
    if let Some(error) = &compiled.error {
        panic!("compile stopped: {error}");
    }

    let mut reader = LegacyArchives::open(&root, true).unwrap();
    let mut failures = Vec::new();
    println!("| output | shipped from | bytes | rows | differing bytes | first difference |");
    println!("|---|---|---:|---:|---:|---|");
    for name in TABLES {
        let file = format!("{name}.bin");
        let shipped = reader.read(&format!("{EXCEL}{file}")).unwrap();
        let ours = compiled.bins.get(&file);
        let (Some(shipped), Some(ours)) = (shipped, ours) else {
            println!("| {file} | - | - | - | - | missing (shipped/compiled) |");
            failures.push(file);
            continue;
        };
        let is_code = name.ends_with("code") && *name != "compcode";
        let rows = if ours.len() >= 4 && !is_code { u32::from_le_bytes(ours[..4].try_into().unwrap()) } else { 0 };
        let known = |at: usize| KNOWN.contains(&(file.as_str(), at, ours[at], shipped.bytes[at]));
        let known_count = (0..ours.len().min(shipped.bytes.len())).filter(|&at| known(at)).count();
        let differing = shipped.bytes.iter().zip(ours.iter()).enumerate().filter(|(at, (a, b))| a != b && !known(*at)).count()
            + shipped.bytes.len().abs_diff(ours.len());
        let first = shipped.bytes.iter().zip(ours.iter()).enumerate().position(|(at, (a, b))| a != b && !known(at));
        let detail = match first {
            None if shipped.bytes.len() == ours.len() && known_count > 0 => {
                format!("identical apart from {known_count} known bytes")
            }
            None if shipped.bytes.len() == ours.len() => "identical".to_owned(),
            None => format!("length {} vs shipped {}", ours.len(), shipped.bytes.len()),
            Some(at) => {
                let stride = (ours.len().saturating_sub(4)).checked_div(rows as usize).unwrap_or(0);
                if at >= 4 && stride > 0 && !is_code {
                    let (row, offset) = ((at - 4) / stride, (at - 4) % stride);
                    format!(
                        "row {row} offset {offset:#x} {:?}: {:#04x} vs shipped {:#04x}",
                        data_tables::columns_at(name, offset),
                        ours[at],
                        shipped.bytes[at]
                    )
                } else {
                    format!("byte {at:#x}: {:#04x} vs shipped {:#04x}", ours[at], shipped.bytes[at])
                }
            }
        };
        let rows = if is_code { "-".to_owned() } else { rows.to_string() };
        println!("| {file} | {} | {} | {rows} | {differing} | {detail} |", shipped.archive, ours.len());
        if differing != 0 {
            failures.push(file);
        }
    }
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for note in &compiled.notes {
        let kind = format!("{:?}", note.note);
        let kind = kind.split([' ', '{', '(']).next().unwrap_or_default().to_owned();
        *counts.entry(format!("{} {kind}", note.at.file)).or_default() += 1;
    }
    println!("notes by file and kind:");
    for (key, count) in &counts {
        println!("  {key}: {count}");
    }
    for note in compiled.notes.iter().filter(|n| {
        !matches!(n.note, data_tables::Note::IgnoredColumn | data_tables::Note::DefaultedField { .. } | data_tables::Note::ExpansionRow)
    }) {
        println!("  {note}");
    }
    assert!(failures.is_empty(), "outputs differing from the shipped files: {failures:?}");
}
