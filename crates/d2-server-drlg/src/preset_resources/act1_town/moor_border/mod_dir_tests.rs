//! The Blood Moor under a table override directory. Its compiled tables are then built from the
//! text tables; the loaders take them like the archives' own and still check every row they use.

use super::{
    CommittedTownStart, load,
    fill_tests::{after_border_border, installed},
    room_tiles::room_words,
};
use crate::data_source::DataSource;
use std::{fs, io};
use tempfile::TempDir;

fn fnv1a(words: &[u32]) -> u64 {
    words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

fn text_table(data: &mut DataSource, file: &str) -> Vec<u8> {
    data.read(&format!(r"data\global\excel\{file}"))
        .unwrap()
        .unwrap_or_else(|| panic!("no {file} in the archives"))
        .bytes
}

/// `table` with the `column` field of the first row whose `key` field is `value` set to `new`.
fn edit_field(table: &[u8], key: &str, value: &str, column: &str, new: &str) -> Vec<u8> {
    let split = |line: &[u8]| line.split(|&byte| byte == b'\t').map(<[u8]>::to_vec).collect::<Vec<_>>();
    let mut lines: Vec<Vec<u8>> = table.split(|&byte| byte == b'\n').map(<[u8]>::to_vec).collect();
    let header = split(&lines[0]);
    let index = |name: &str| {
        header
            .iter()
            .position(|field| field.trim_ascii() == name.as_bytes())
            .unwrap_or_else(|| panic!("no column {name}"))
    };
    let (key, column) = (index(key), index(column));
    let row = lines
        .iter_mut()
        .skip(1)
        .find(|line| split(&line[..]).get(key).is_some_and(|field| field.trim_ascii() == value.as_bytes()))
        .unwrap_or_else(|| panic!("no row {value}"));
    let mut fields = split(&row[..]);
    assert_ne!(fields[column].trim_ascii(), new.as_bytes());
    fields[column] = new.as_bytes().to_vec();
    *row = fields.join(&b'\t');
    lines.join(&b'\n')
}

/// The installed data with `files` as its override directory's text tables.
fn with_mods(files: &[(&str, Vec<u8>)]) -> (TempDir, DataSource) {
    let mods = tempfile::tempdir().unwrap();
    let excel = mods.path().join("data/global/excel");
    fs::create_dir_all(&excel).unwrap();
    for (file, bytes) in files {
        fs::write(excel.join(file), bytes).unwrap();
    }
    let data = installed().with_mod_dir(mods.path()).unwrap();
    (mods, data)
}

/// Every Blood Moor room after its tile stage, activated in order: its tile words, its active
/// seed and its collision cells.
fn blood_moor(data: &mut DataSource) -> Vec<(Vec<u32>, Option<((u32, u32), Vec<u16>)>)> {
    let mut border = after_border_border(data);
    border.link_outdoor_room_exits().unwrap();
    border.spawn_level_presets(data).unwrap();
    let rooms = border.plan_rooms(data).unwrap();
    let mut stage = border.room_tile_stage(&rooms, data).unwrap();
    for room in 0..stage.rooms.len() {
        stage.activate(room).unwrap();
    }
    stage
        .rooms
        .iter()
        .map(|room| {
            let active = room.active.as_ref().map(|active| (active.seed.words(), active.cells.clone()));
            (room_words(room, fnv1a), active)
        })
        .collect()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn a_mod_changing_an_unrelated_table_generates_the_same_blood_moor() {
    let mut data = installed();
    let armor = edit_field(&text_table(&mut data, "armor.txt"), "code", "cap", "cost", "1");
    let (_mods, mut modded) = with_mods(&[("armor.txt", armor)]);

    // The changed table is the mod's; the level tables are built from the text tables as well,
    // to the same bytes.
    let member = r"data\global\excel\armor.bin";
    assert_ne!(modded.read(member).unwrap().unwrap().bytes, data.read(member).unwrap().unwrap().bytes);
    for table in ["leveldefs", "lvlprest", "lvltypes", "lvlsub"] {
        let member = format!(r"data\global\excel\{table}.bin");
        let built = modded.read(&member).unwrap().unwrap();
        let shipped = data.read(&member).unwrap().unwrap();
        assert_ne!(built.archive, shipped.archive, "{member}");
        assert!(modded.is_shipped(&built.archive, "Patch_D2.mpq"), "{member}");
        assert_eq!(built.bytes, shipped.bytes, "{member}");
    }

    let expected = blood_moor(&mut data);
    assert_eq!(expected.len(), 83);
    assert_eq!(blood_moor(&mut modded), expected);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn a_mod_breaking_a_row_the_blood_moor_uses_is_refused() {
    let mut data = installed();
    let presets = edit_field(&text_table(&mut data, "lvlprest.txt"), "Def", "4", "SizeX", "9");
    let (_mods, mut modded) = with_mods(&[("lvlprest.txt", presets)]);
    let start = CommittedTownStart {
        direction: 1,
        town_origin: [864, 912],
        moor_origin: Some([920, 904]),
        drlg_start_seed: 0x4053_b4e9,
    };
    let error = load(&mut modded, start, 3, 0).err().expect("a primary border preset of another extent");
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert_eq!(error.to_string(), "unqualified Blood Moor border preset extent or Files");
}
