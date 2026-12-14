use std::fs;

use d2_save::{item_save::read_validated_player_items, save_header::{HEADER_LEN, MAGIC, VERSION, checksum}, save_sections::{SKILL_COUNT, initialize_empty_v96_save, read_quests}};
use crate::session::{Application, ApplicationLoad};
use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

use crate::preset_resources::fixtures::authored_character_archives;

use super::super::{CharacterAdmission, PreparedCharacterTables};
use super::*;
use crate::data_source::DataSource;
use crate::item::inventory_grid::Layout;
use d2_tables::table::Table;

#[path = "../../../../../tests/support/make_save_file_rules.rs"]
mod make_save_file_rules;

// Independently packed JM records with synthetic item codes.
const TALL: &[u8] = &[
    0x4a, 0x4d, 0x10, 0x60, 0x80, 0, 0x65, 0, 2, 0x12, 0x37, 0x77, 7, 2, 0x3c, 0x2b,
    0x1a, 0x89, 0x81, 0, 0x63, 0xc2, 0x7f,
];
const EQUIPPED: &[u8] = &[
    0x4a, 0x4d, 0x10, 0, 0x80, 0, 0x65, 0x84, 0, 0x10, 0x37, 0x77, 7, 2, 0x3c, 0x2b,
    0x1a, 0x89, 0x81, 0, 0x63, 0xc2, 0x7f,
];
const OVERLAP: &[u8] = &[0x4a, 0x4d, 0x10, 0, 0xa0, 0, 0x65, 0, 0x42, 0x12, 7, 0x47, 7, 2];
const TRANSIENT: &[u8] = &[0x4a, 0x4d, 0x10, 0x60, 0x20, 0, 0x65, 0, 0x40, 0x12, 7, 0x47, 7, 2];
const EDGE: &[u8] = &[0x4a, 0x4d, 0x10, 0, 0xa0, 0, 0x65, 0, 0x46, 0x12, 7, 0x47, 7, 2];
const OUTSIDE: &[u8] = &[0x4a, 0x4d, 0x10, 0, 0xa0, 0, 0x65, 0, 8, 0x12, 7, 0x47, 7, 2];
const RECORDS: &[&[u8]] = &[EQUIPPED, TALL, OVERLAP, TRANSIENT, OUTSIDE, EDGE];

const STATS: &[u8] = b"ID\tStat\tSave Bits\tSave Add\tSave Param Bits\tCSvBits\tSend Bits\tSend Param Bits\tSigned\n72\tdurability\t9\t0\t0\t0\t0\t0\t0\n73\tmaxdurability\t8\t0\t0\t0\t0\t0\t0\n172\talignment\t0\t0\t0\t0\t2\t0\t0\n";
const TYPES: &[u8] = b"Code\tEquiv1\tEquiv2\nqsw\tweap\t\nweap\t\t\nqpt\t\t\n";
const WEAPONS: &[u8] = b"code\ttype\tinvwidth\tinvheight\nqsw\tqsw\t1\t3\n";
const MISC: &[u8] = b"code\ttype\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\tquestdiffcheck\tcomponent\nqpt\tqpt\t1\t1\t1\t0\t0\t0\t16\n";

fn item_tables() -> ItemSaveTables {
    ItemSaveTables::from_tables(
        &Table::parse("itemstatcost.txt", STATS),
        &Table::parse("itemtypes.txt", TYPES),
        &Table::parse("weapons.txt", WEAPONS),
        &Table::parse("armor.txt", b"code\ttype\n"),
        &Table::parse("misc.txt", MISC),
    )
    .unwrap()
}

fn item_list(records: &[&[u8]]) -> Vec<u8> {
    let mut list = b"JM".to_vec();
    list.extend((records.len() as u16).to_le_bytes());
    for record in records {
        list.extend_from_slice(record);
    }
    list.extend_from_slice(b"JM\0\0");
    list
}

/// After loading `initialized_save(RECORDS)`, write carried items in insertion order with the
/// equipped right arm (`EQUIPPED`) last. Loading clears NEW (0x2000) on all records. Saving sets
/// 0x800000 on `TRANSIENT`. The missing level stat leaves level zero and the equipped arm retains
/// the loaded appearance arrays.
fn make_save_file_image(loaded: &[u8], stamp: &[u8]) -> Vec<u8> {
    let items = item_list(RECORDS);
    let [tall, overlap, mut transient, outside, edge, equipped] =
        [TALL, OVERLAP, TRANSIENT, OUTSIDE, EDGE, EQUIPPED].map(|record| {
            let mut record = record.to_vec();
            record[3] &= !0x20;
            record
        });
    transient[4] |= 0x80;
    let mut expected = loaded[..loaded.len() - items.len()].to_vec();
    expected.extend(item_list(&[&tall, &overlap, &transient, &outside, &edge, &equipped]));
    expected[0x30..0x34].copy_from_slice(stamp);
    make_save_file_rules::apply_make_save_file_rules(
        &mut expected,
        make_save_file_rules::LiveHeader {
            keep_appearance: true,
            ..make_save_file_rules::LiveHeader::normal(0)
        },
    );
    seal(&mut expected);
    expected
}

fn initialized_save(records: &[&[u8]]) -> Vec<u8> {
    let mut header = [0; HEADER_LEN];
    header[..4].copy_from_slice(&MAGIC);
    header[4..8].copy_from_slice(&VERSION.to_le_bytes());
    header[20..27].copy_from_slice(b"Storage");
    header[36] = 1;
    header[43] = 1;
    seal(&mut header);
    let mut save = initialize_empty_v96_save(&header, &[], &[0; SKILL_COUNT], |_| None).unwrap();
    assert_eq!(&save[save.len() - 8..], b"JM\0\0JM\0\0");
    save.truncate(save.len() - 8);
    save.extend(item_list(records));
    seal(&mut save);
    save
}

fn seal(bytes: &mut [u8]) {
    let length = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&length.to_le_bytes());
    let sum = checksum(bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
}

fn authored_archives(geometry: Option<&[u8]>) -> tempfile::TempDir {
    let dir = authored_character_archives();
    let patch = dir.path().join("Patch_D2.mpq");
    fs::remove_file(&patch).unwrap();
    let mut archive = MpqArchive::create(patch, CreateOptions::default()).unwrap();
    let mut members = vec![
        (r"data\global\excel\itemstatcost.txt", STATS),
        (r"data\global\excel\itemtypes.txt", TYPES),
        (r"data\global\excel\weapons.txt", WEAPONS),
        (r"data\global\excel\misc.txt", MISC),
    ];
    if let Some(geometry) = geometry {
        members.push((r"data\global\excel\inventory.bin", geometry));
    }
    for (name, bytes) in members {
        archive
            .add_file_from_bytes(name, bytes, AddFileOptions::default())
            .unwrap();
    }
    dir
}

fn inventory_bin() -> Vec<u8> {
    let mut binary = vec![0; 4 + 32 * 0xf0];
    binary[..4].copy_from_slice(&32u32.to_le_bytes());
    for row in 0..32 {
        let at = 0x14 + row * 0xf0;
        binary[at..at + 2].copy_from_slice(&[row as u8 + 1, 4]);
    }
    binary
}

#[test]
fn inventory_grid_respects_class_rows_and_binary_bounds() {
    let mut binary = inventory_bin();
    let mut text = String::from("class\tgridX\tgridY\n");
    for row in 0..32 {
        text.push_str(&format!("row{row}\t{}\t4\n", row + 1));
    }
    let grids = [
        BackpackGrids::from_bin(&binary, Layout::Legacy).unwrap(),
        BackpackGrids::from_table(&Table::parse("inventory.txt", text.as_bytes()), Layout::Legacy),
    ];
    for grid in grids {
        assert_eq!(
            [0, 1, 2, 3, 4, 5, 6].map(|class| grid.for_class(class)),
            [1, 2, 3, 4, 5, 15, 16].map(|width| Some([width, 4]))
        );
        assert_eq!(grid.for_class(7), None);
    }
    assert!(BackpackGrids::from_bin(&binary[..7683], Layout::Legacy).is_err());
    binary.push(0);
    assert!(BackpackGrids::from_bin(&binary, Layout::Legacy).is_err());
    binary.pop();
    binary[0] = 31;
    assert!(BackpackGrids::from_bin(&binary, Layout::Legacy).is_err());
    binary[0] = 32;
    binary[0x15] = 0;
    assert_eq!(BackpackGrids::from_bin(&binary, Layout::Legacy).unwrap().for_class(0), None);
    assert_eq!(
        BackpackGrids::from_table(&Table::parse("inventory.txt", b"gridX\tgridY\n10\t4\n"), Layout::Legacy)
            .for_class(0),
        None
    );
}

#[test]
fn backpack_keeps_first_occupant_and_only_in_bounds_root_records() {
    let tables = item_tables();
    let bytes = item_list(RECORDS);
    let saved = read_validated_player_items(&bytes, 0, &tables).unwrap();
    assert_eq!(saved.records[0].item.body_loc, 4);
    let roots = restore_backpack(saved, &tables, [4, 3]).unwrap();
    let fields = roots
        .iter()
        .map(|root| (root.item.x, root.item.y, root.bytes.clone()));
    assert!(fields.eq([(1, 0, 27..50), (0, 2, 64..78), (3, 2, 92..106)]));
    for (root, original) in roots.iter().zip([TALL, TRANSIENT, EDGE]) {
        assert_eq!(&bytes[root.bytes.clone()], original);
    }
    assert_eq!(roots[0].item.flags, 0x0080_6010);
    assert_eq!(roots[1].item.flags, 0x0020_6010);
    let ext = roots[0].item.ext.as_ref().unwrap();
    assert_eq!(
        (ext.seed, ext.cur_dur, ext.max_dur),
        (0x1234_5678, Some(19), Some(24))
    );

    let bytes = item_list(&[OVERLAP, TALL, EDGE]);
    let saved = read_validated_player_items(&bytes, 0, &tables).unwrap();
    let roots = restore_backpack(saved, &tables, [4, 3]).unwrap();
    assert!(
        roots
            .iter()
            .map(|root| root.bytes.clone())
            .eq([4..18, 41..55])
    );
    let saved = read_validated_player_items(&bytes, 0, &tables).unwrap();
    assert!(restore_backpack(saved, &tables, [4, 2]).unwrap().is_empty());
}

#[test]
fn backpack_leaves_uncertain_geometry_or_root_state_unresolved() {
    let tables = item_tables();
    let bytes = item_list(&[TALL, EDGE]);
    for update in [false, true] {
        let mut saved = read_validated_player_items(&bytes, 0, &tables).unwrap();
        if update {
            saved.records[1].item.flags &= !F_IDENTIFIED;
        } else {
            saved.records[1].item.code = *b"zzz ";
        }
        assert!(restore_backpack(saved, &tables, [4, 3]).is_none());
    }
    let bytes = item_list(&[OUTSIDE]);
    let saved = read_validated_player_items(&bytes, 0, &tables).unwrap();
    assert!(restore_backpack(saved, &tables, [4, 3]).unwrap().is_empty());
}

#[test]
fn quest_records_restore_three_banks_and_preserve_the_reserved_boundary() {
    let mut save = vec![0; 633];
    // The existing reader advances by the fixed format width even when size is zero.
    save[335..345].copy_from_slice(b"Woo!\x06\0\0\0\0\0");
    let cases = [
        (345, [0x00, 0x60], 0, 0, 0x0000),
        (347, [0x95, 0xd1], 0, 1, 0x9195),
        (523, [0x27, 0x72], 1, 41, 0x9227),
        (525, [0x02, 0x60], 1, 42, 0x6002),
        (537, [0x01, 0x20], 2, 0, 0x0001),
        (539, [0x02, 0x00], 2, 1, 0x8002),
        (631, [0x7b, 0xe6], 2, 47, 0xe67b),
    ];
    let mut expected = [[0; 48]; 3];
    for (offset, input, difficulty, word, output) in cases {
        save[offset..offset + 2].copy_from_slice(&input);
        expected[difficulty][word] = output;
    }
    let raw = read_quests(&save).unwrap();
    assert_eq!(restore_quest_records(raw), expected);
    assert_eq!(raw[1][41], 0x7227);
    assert_eq!(&save[523..525], &[0x27, 0x72]);
    assert!(read_quests(&save[..632]).is_err());
    save[339] = 7;
    assert!(read_quests(&save).is_err());
}

#[test]
fn ordinary_local_snapshot_reloads_retained_records_from_unchanged_sections() {
    let mut binary = inventory_bin();
    binary[0x14..0x16].copy_from_slice(&[4, 3]);
    let dir = authored_archives(Some(&binary));
    let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
    let source = dir.path().join("source.d2s");
    let snapshot = dir.path().join("snapshot.d2s");
    let mut save = initialized_save(RECORDS);
    save[345..347].copy_from_slice(&[0x02, 0x60]);
    save[525..527].copy_from_slice(&[0x02, 0x60]);
    seal(&mut save);
    fs::write(&source, &save).unwrap();
    let (_, mut admission) =
        CharacterAdmission::open_with_snapshot(&source, &snapshot, 1, 1, &mut archives).unwrap();
    assert!(matches!(
        admission.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    let player = admission.slot.player.as_ref().unwrap();
    assert_eq!(player.quest_records[0][0], 0x8002);
    assert_eq!(player.quest_records[1][42], 0x6002);
    let before = player.saved_backpack.as_ref().unwrap();
    assert!(
        before
            .iter()
            .map(|root| root.item.code)
            .eq([*b"qsw ", *b"qpt ", *b"qpt "])
    );
    let before: Vec<_> = before
        .iter()
        .map(|root| (root.bytes.clone(), root.item.clone()))
        .collect();
    admission.save().unwrap();
    assert!(admission.slot.player.is_none());
    assert_eq!(fs::read(&source).unwrap(), save);
    let written = fs::read(&snapshot).unwrap();
    assert_eq!(written, make_save_file_image(&save, &written[0x30..0x34]));
    let (_, mut reloaded) = CharacterAdmission::open(&snapshot, 1, 1, &mut archives).unwrap();
    assert!(matches!(
        reloaded.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    let player = reloaded.slot.player.as_ref().unwrap();
    assert_eq!(player.quest_records[0][0], 0x8002);
    assert_eq!(player.quest_records[1][42], 0x6002);
    let after = player.saved_backpack.as_ref().unwrap();
    // Loading clears NEW (0x2000). Saving applies `(flags & 0xfff7ffff) | 0x800000` and moves the
    // equipped arm record after the carried list.
    let written_back: Vec<_> = before
        .into_iter()
        .map(|(range, mut item)| {
            let mut bytes = save[range].to_vec();
            bytes[3] &= !0x20;
            bytes[4] = bytes[4] & !0x08 | 0x80;
            item.flags = item.flags & 0xfff7_dfff | 0x0080_0000;
            (bytes, item)
        })
        .collect();
    let reloaded: Vec<_> = after
        .iter()
        .map(|root| (written[root.bytes.clone()].to_vec(), root.item.clone()))
        .collect();
    assert_eq!(reloaded, written_back);
}

#[test]
fn missing_or_bad_optional_grid_preserves_normal_save_validation() {
    let bad_grid = [31, 0, 0, 0];
    let good_grid = inventory_bin();
    for geometry in [None, Some(bad_grid.as_slice()), Some(good_grid.as_slice())] {
        let dir = authored_archives(geometry);
        let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
        let source = dir.path().join("source.d2s");
        let save = initialized_save(&[]);
        fs::write(&source, &save).unwrap();
        let (_, mut admission) = CharacterAdmission::open(&source, 1, 1, &mut archives).unwrap();
        assert!(matches!(
        admission.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
        let backpack = &admission.slot.player.as_ref().unwrap().saved_backpack;
        assert_eq!(
            backpack.as_ref().map(Vec::len),
            (geometry == Some(good_grid.as_slice())).then_some(0)
        );

        for (offset, error_code) in [(335, 2), (save.len() - 8, 7)] {
            let mut invalid = save.clone();
            invalid[offset] = 0;
            seal(&mut invalid);
            fs::write(&source, invalid).unwrap();
            let (_, mut refused) = CharacterAdmission::open(&source, 1, 1, &mut archives).unwrap();
            let ApplicationLoad::Refused(error) = refused.load().unwrap() else {
                panic!("expected a load refusal at byte {offset}");
            };
            assert_eq!(error.error_code, error_code);
            assert!(refused.slot.player.is_none());
        }
    }
}

#[test]
fn realm_admission_retains_all_banks_again_on_reload() {
    let dir = authored_character_archives();
    let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let mut save = initialized_save(&[]);
    save[37] = 8; // This Classic title admits the Hell load.
    save[345..347].copy_from_slice(&[0x00, 0x60]);
    save[441..443].copy_from_slice(&[0x02, 0x00]);
    save[537..539].copy_from_slice(&[0x4a, 0x61]);
    seal(&mut save);
    let (_, mut admission) = CharacterAdmission::from_realm_mode_save(
        save.clone(), 1, "Storage", false, false, 2, false, &tables,
    )
    .unwrap();
    for _ in 0..2 {
        assert!(matches!(
        admission.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
        let player = admission.slot.player.as_ref().unwrap();
        assert_eq!(player.quest_records.map(|bank| bank[0]), [0, 0x8002, 0x814a]);
        assert!(player.saved_backpack.is_none());
        assert_eq!(admission.slot.save.bytes, save);
        admission.save().unwrap();
        assert!(admission.slot.player.is_none());
    }
}

#[test]
fn authored_quest_bootstrap_uses_the_admitted_difficulty_bank() {
    use d2_gs::d2gs_messages::ServerMessage;

    let dir = authored_character_archives();
    let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    for (difficulty, raw, owner_word, game_word) in
        [(1u8, 0x6001u16, 1u16, 0xa000u16), (2, 0, 0, 0)]
    {
        let mut bytes = initialized_save(&[]);
        bytes[37] = 4 * difficulty;
        bytes[0xa8..0xab].fill(0);
        bytes[0xa8 + usize::from(difficulty)] = 0x80;
        let inactive_word = if raw == 0 { 0x6001u16 } else { 0 };
        for (bank, offset) in [363, 459, 555].into_iter().enumerate() {
            let word = if bank == usize::from(difficulty) {
                raw
            } else {
                inactive_word
            };
            bytes[offset..offset + 2].copy_from_slice(&word.to_le_bytes());
        }
        seal(&mut bytes);
        let (_, save) = crate::character::CharacterSave::parse(bytes, 1, 1).unwrap();
        let mut admission =
            CharacterAdmission::from_tables(save, &tables, difficulty, None).unwrap();
        admission.enable_authored_quest_bootstrap().unwrap();
        let packets = match admission.load().unwrap() {
            ApplicationLoad::ReadyGrouped(packets) | ApplicationLoad::ReadyQueued(packets) => {
                packets
            }
            _ => panic!("missing grouped owner bootstrap on difficulty {difficulty}"),
        };
        let trios: Vec<_> = packets
            .windows(3)
            .filter(|trio| trio[0].opcode() == 0x5e)
            .collect();
        assert_eq!(trios.len(), 1);
        let [
            ServerMessage::QuestIntroFlags(_),
            ServerMessage::QuestInfo(owner),
            ServerMessage::GameQuestInfo(game),
        ] = trios[0]
        else {
            panic!("incomplete quest records on difficulty {difficulty}");
        };
        let mut expected_owner = [0; 96];
        expected_owner[18..20].copy_from_slice(&owner_word.to_le_bytes());
        let mut expected_game = [0; 96];
        expected_game[18..20].copy_from_slice(&game_word.to_le_bytes());
        assert_eq!(owner.data.as_slice(), expected_owner);
        assert_eq!(game.data.as_slice(), expected_game);
    }
}

#[test]
fn persisted_admission_rewrites_the_source_on_a_periodic_save_while_the_player_stays() {
    use d2_gs::d2gs_messages::{ClientMessage, c2s};
    let dir = authored_archives(Some(&inventory_bin()));
    let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
    let source = dir.path().join("source.d2s");
    let mut save = initialized_save(RECORDS);
    seal(&mut save);
    fs::write(&source, &save).unwrap();
    let (_, mut admission) = CharacterAdmission::open(&source, 1, 1, &mut archives).unwrap();
    admission.persist_in_place(&source).unwrap();
    assert!(admission.persist_in_place(&source).is_err());
    // Without a loaded player the periodic trigger has nothing to save.
    admission.save_periodic().unwrap();
    assert_eq!(fs::read(&source).unwrap(), save);
    assert!(matches!(
        admission.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    admission.apply_command(&ClientMessage::BindHotkey(c2s::BindHotkey {
        skill: 0,
        left: true,
        hotkey: 1,
        item_id: u32::MAX,
    }));
    admission.save_periodic().unwrap();
    assert!(admission.slot.player.is_some());
    let periodic = fs::read(&source).unwrap();
    assert_eq!(&periodic[0x3c..0x40], &[0, 0x80, 0, 0]);
    // Rewrite the loaded image with the new hotkey binding.
    let mut bound = save.clone();
    bound[0x3c..0x40].copy_from_slice(&[0, 0x80, 0, 0]);
    assert_eq!(periodic, make_save_file_image(&bound, &periodic[0x30..0x34]));
    // A second periodic save keeps the player and rewrites the same file.
    admission.save_periodic().unwrap();
    assert!(admission.slot.player.is_some());
    admission.save().unwrap();
    assert!(admission.slot.player.is_none());
    let terminal = fs::read(&source).unwrap();
    assert_eq!(&terminal[0x34..], &periodic[0x34..]);
    // The next admission on the same host loads the persisted binding.
    assert!(matches!(
        admission.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    let player = admission.slot.player.as_ref().unwrap();
    assert_eq!(&player.bindings.image()[4..8], &[0, 0x80, 0, 0]);
}
