//! Check v96 load normalization, save section layout, inventory ordering and header appearance.
//! The belt fixtures use two identified compact potions.

use d2_save::{save_header::checksum, save_sections::{CharStat, CountedCharacterSections, STATS_OFFSET, encode_stats}};
use d2_tables::table::Table;

use super::*;

/// Two-belt records: identified hp1 compact records in belt cells 1 and 0.
const BELT_CELL_1: [u8; 14] = [
    0x4a, 0x4d, 0x10, 0x00, 0xa0, 0x00, 0x02, 0x08, 0x02, 0x80, 0x06, 0x17, 0x03, 0x02,
];
const BELT_CELL_0: [u8; 14] = [
    0x4a, 0x4d, 0x10, 0x00, 0xa0, 0x00, 0x02, 0x08, 0x00, 0x80, 0x06, 0x17, 0x03, 0x02,
];
const STAT_COST: &[u8] = b"ID\tStat\tSave Bits\tCSvBits\tCSvParam\tCSvSigned\tSaved\n\
0\tstrength\t0\t10\t\t\t1\n\
7\tmaxhp\t0\t21\t\t\t1\n\
10\tstamina\t0\t21\t\t\t1\n\
11\tmaxstamina\t0\t21\t\t\t1\n\
12\tlevel\t0\t7\t\t\t1\n\
14\tgold\t0\t25\t\t\t1\n\
15\tgoldbank\t0\t25\t\t\t1\n\
30\tsignedprobe\t0\t6\t2\t1\t1\n\
31\tunsaved\t0\t0\t\t\t0\n";

struct Fixture {
    stats: SavedStatSchema,
    items: ItemSaveTables,
}

impl Fixture {
    fn new() -> Self {
        let stat_cost = Table::parse("itemstatcost.txt", STAT_COST);
        let types = Table::parse(
            "itemtypes.txt",
            b"Code\tEquiv1\tEquiv2\nhpot\tpoti\t\npoti\t\t\n",
        );
        let empty = Table::parse("unused items", b"code\ttype\n");
        let misc = Table::parse(
            "misc.txt",
            b"code\ttype\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\tquestdiffcheck\nhp1\thpot\t1\t1\t1\t0\t0\t0\n",
        );
        Self {
            stats: SavedStatSchema::from_table(&stat_cost).unwrap(),
            items: ItemSaveTables::from_tables(&stat_cost, &types, &empty, &empty, &misc)
                .unwrap(),
        }
    }

    fn tables(&self) -> SaveFileTables<'_> {
        SaveFileTables {
            stats: &self.stats,
            skill_cap: 99,
            items: &self.items,
            derived: None,
        }
    }

    fn widths(&self) -> impl Fn(u32) -> Option<(u32, u32)> + '_ {
        |id| self.stats.widths(id)
    }
}

const GAME: GameSaveFacts = GameSaveFacts {
    active_states: [0; 8],
    expansion: true,
    ladder: false,
    difficulty: 0,
    init_seed: None,
    new_character: false,
};

fn stat(id: u32, value: u32) -> CharStat {
    CharStat {
        id,
        param: 0,
        value,
    }
}

fn seal(bytes: &mut [u8]) {
    let length = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&length.to_le_bytes());
    bytes[12..16].fill(0);
    let sum = checksum(bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
}

/// A loaded v96 file with values the loader and writer change.
fn loaded(fixture: &Fixture, stats: &[CharStat], items: &[&[u8]], tail: &[u8]) -> Vec<u8> {
    let mut b = vec![0; STATS_OFFSET];
    b[0..4].copy_from_slice(&SAVE_MAGIC.to_le_bytes());
    b[4..8].copy_from_slice(&SAVE_VERSION.to_le_bytes());
    b[0x10] = 0x03; // Weapon swapped plus a stale bit.
    b[0x14..0x19].copy_from_slice(b"Probe");
    b[0x24..0x28].copy_from_slice(&[0x20, 0x03, 0x44, 0x55]);
    b[0x28] = 1;
    b[0x29] = 0x10;
    b[0x2a] = 30;
    b[0x2b] = 99; // Stale; the writer reads the live level stat.
    b[0x2c..0x30].copy_from_slice(&0x1122_3344_u32.to_le_bytes());
    b[0x30..0x34].copy_from_slice(&5_u32.to_le_bytes());
    for slot in b[0x38..0x78].chunks_exact_mut(4) {
        slot.copy_from_slice(&[0xff, 0xff, 0x07, 0x00]);
    }
    b[0x38..0x3c].copy_from_slice(&[54, 0x80, 2, 0]); // Left hand, carried item 2.
    b[0x3c..0x40].copy_from_slice(&[7, 0, 9, 0]); // Item 9 is past the carried list.
    b[0x40..0x44].copy_from_slice(&[0x36, 0x70, 0, 0]); // Bits 12..14 are not the skill.
    b[0x78..0x7c].copy_from_slice(&[0, 0, 0, 0]);
    b[0x7c..0x80].copy_from_slice(&[0x36, 0x00, 1, 0]);
    b[0x80..0x84].copy_from_slice(&[0xff, 0xff, 3, 0]);
    b[0x84..0x88].copy_from_slice(&[0x02, 0x00, 0, 0]);
    for (index, byte) in b[0x88..0xa8].iter_mut().enumerate() {
        *byte = index as u8;
    }
    b[0xa8..0xab].copy_from_slice(&[0x82, 0x81, 0x80]);
    b[0xab..0xaf].copy_from_slice(&0xdead_beef_u32.to_le_bytes());
    b[0xbf..0xcf].fill(0x77); // Reserved merc words.
    b[0xcf] = 3;
    b[0xd0..0xd3].copy_from_slice(&[5, 6, 7]);
    b[0xd3..HEADER_LEN].fill(0x66);

    b[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
    let normal = 345;
    b[normal..normal + 2].copy_from_slice(&0x6002_u16.to_le_bytes());
    b[normal + 82..normal + 84].copy_from_slice(&0x4000_u16.to_le_bytes());
    b[normal + 84..normal + 86].copy_from_slice(&0x6000_u16.to_le_bytes());
    let hell = normal + 2 * QUEST_RECORD_LEN;
    b[hell + 10..hell + 12].copy_from_slice(&0x0012_u16.to_le_bytes());

    b[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
    b[641..643].copy_from_slice(&WAYPOINT_SIGNATURE.to_le_bytes());
    b[643] = 0x02;
    b[650] = 0x80;
    b[657..665].fill(0x99); // Entry padding.
    b[665..667].copy_from_slice(&0x0101_u16.to_le_bytes());
    b[667..681].fill(0x5a);
    b[689..691].copy_from_slice(&0_u16.to_le_bytes());
    b[691..705].fill(0x5a);

    b[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
    for (index, byte) in b[717..765].iter_mut().enumerate() {
        *byte = 0x30 + index as u8;
    }

    b.extend_from_slice(&encode_stats(stats, fixture.widths()).unwrap());
    b.extend_from_slice(b"if");
    b.extend((0..30).map(|rank| rank as u8 % 4));
    b.extend_from_slice(b"JM");
    b.extend_from_slice(&(items.len() as u16).to_le_bytes());
    for item in items {
        b.extend_from_slice(item);
    }
    b.extend_from_slice(tail);
    seal(&mut b);
    b
}

#[test]
fn make_save_file_writes_the_loaded_state_with_loader_normalizations() {
    let fixture = Fixture::new();
    let stats = [
        stat(0, 25),
        stat(10, 7 << 8),
        stat(11, 92 << 8),
        stat(12, 2),
        // Above the carried gold limit (`level * 10000`).
        stat(14, 20_001),
        stat(15, 2_500_000),
    ];
    let source = loaded(
        &fixture,
        &stats,
        &[&BELT_CELL_1, &BELT_CELL_0],
        b"JM\0\0jfkf\0",
    );

    let written = rewrite_save(&source, &fixture.tables(), &GAME, 0x6501_0203).unwrap();

    let expected_stats = [
        stat(0, 25),
        stat(10, 92 << 8), // Stamina restored to max stamina.
        stat(11, 92 << 8),
        stat(12, 2),
        stat(15, 2_500_000), // The removed gold stat is not written.
    ];
    let mut expected = loaded(
        &fixture,
        &expected_stats,
        &[&BELT_CELL_1, &BELT_CELL_0],
        b"JM\0\0jfkf\0",
    );
    expected[0x10] = 0x01;
    expected[0x24..0x28].copy_from_slice(&[0x20, 0x03, 0, 0]);
    expected[0x2b] = 2;
    expected[0x30..0x34].copy_from_slice(&0x6501_0203_u32.to_le_bytes());
    expected[0x34..0x38].fill(0xff);
    for slot in expected[0x38..0x78].chunks_exact_mut(4) {
        slot.copy_from_slice(&[0xff, 0xff, 0, 0]);
    }
    expected[0x38..0x3c].copy_from_slice(&[54, 0x80, 2, 0]);
    expected[0x3c..0x40].copy_from_slice(&[7, 0, 0, 0]);
    expected[0x40..0x44].copy_from_slice(&[0x36, 0, 0, 0]);
    expected[0x80..0x84].copy_from_slice(&[0xff, 0xff, 0, 0]);
    expected[0x88..0xa8].fill(0xff); // No equipped item changes the appearance.
    expected[0xa8..0xab].copy_from_slice(&[0x82, 0, 0]);
    expected[0xbf..HEADER_LEN].fill(0);
    expected[0xcf] = 3;
    let normal = 345;
    expected[normal..normal + 2].copy_from_slice(&0x8002_u16.to_le_bytes());
    expected[normal + 82..normal + 84].fill(0);
    let hell = normal + 2 * QUEST_RECORD_LEN;
    expected[hell + 10..hell + 12].copy_from_slice(&0x8012_u16.to_le_bytes());
    expected[643] = 0x03;
    expected[657..665].fill(0);
    expected[665..667].copy_from_slice(&WAYPOINT_SIGNATURE.to_le_bytes());
    expected[667..689].fill(0);
    expected[667] = 0x01;
    expected[689..691].copy_from_slice(&WAYPOINT_SIGNATURE.to_le_bytes());
    expected[691..713].fill(0);
    expected[691] = 0x01;
    seal(&mut expected);
    assert_eq!(written, expected);
}

#[test]
fn new_character_base_stats_follow_player_init_base_stats() {
    // An authored 0xc4-byte charstats.bin record: str 20, dex 25, int 15, vit 20,
    // stamina 0x84 (a signed char read as unsigned), hpadd 30.
    let mut record = vec![0; 0xc4];
    record[0x30..0x36].copy_from_slice(&[20, 25, 15, 20, 0x84, 30]);
    let base = CharStatsBase::from_record(&record).unwrap();
    assert_eq!(
        base.act_one_stats(),
        [
            (0, 0, 20),
            (1, 0, 15),
            (2, 0, 25),
            (3, 0, 20),
            (6, 0, 50 << 8),
            (7, 0, 50 << 8),
            (8, 0, 15 << 8),
            (9, 0, 15 << 8),
            (10, 0, 0x84 << 8),
            (11, 0, 0x84 << 8),
            (12, 0, 1),
        ]
    );
    assert_eq!(CharStatsBase::from_record(&record[..0x35]), None);
}

#[test]
fn hand_owners_follow_save_order_and_resolve_to_new_item_ids() {
    let fixture = Fixture::new();
    let mut draft = loaded(&fixture, &[stat(12, 2)], &[&BELT_CELL_1, &BELT_CELL_0], b"JM\0\0jfkf\0");
    let hands = Hands {
        left: Hand { skill: 36, owner: 200 },
        right: Hand { skill: 38, owner: OWN },
        switch_left: Hand { skill: 39, owner: 100 },
        switch_right: Hand { skill: 40, owner: 300 },
        ..Hands::default()
    };
    SavedHands::capture(&hands, &[100, 200]).write_to_draft(&mut draft);
    seal(&mut draft);
    let written = rewrite_save(&draft, &fixture.tables(), &GAME, 1).unwrap();
    let header = SaveHeader::parse(&written).unwrap();
    assert_eq!(header.selected_skills.map(|s| s.item_index), [2, 0, 1, 0]);
    let restored = SavedHands::read(&written).resolve(&[400, 500]);
    assert!(!restored.weapon_swapped);
    assert_eq!(restored.left_data, Hand { skill: 36, owner: 500 });
    assert_eq!(restored.right_data, hands.right);
    assert_eq!(restored.switch_left, Hand { skill: 39, owner: 400 });
    assert_eq!(restored.switch_right, Hand { skill: 40, owner: OWN });

    SavedHands::capture(&hands, &[]).write_to_draft(&mut draft);
    seal(&mut draft);
    let header = SaveHeader::parse(&draft).unwrap();
    assert_eq!(header.selected_skills.map(|s| (s.skill_word, s.item_index)), [(36, 0), (38, 0), (39, 0), (40, 0)]);
}

#[test]
fn a_session_save_writes_live_gold_without_the_load_clamp() {
    let fixture = Fixture::new();
    let stats = [
        stat(11, 9 << 8),
        stat(12, 2),
        stat(14, 20_001),
        stat(15, 2_500_001),
    ];
    let source = loaded(&fixture, &stats, &[], b"JM\0\0jfkf\0");
    let session = write_session_save(&source, &fixture.tables(), &GAME, 1, &[], None, None, None, None, None, None, None, None).unwrap();
    let loaded_file = rewrite_save(&source, &fixture.tables(), &GAME, 1).unwrap();
    let saved = |bytes: &[u8]| {
        CountedCharacterSections::parse(bytes, fixture.widths())
            .unwrap()
            .stats
    };
    assert_eq!(
        saved(&session),
        [
            stat(10, 9 << 8),
            stat(11, 9 << 8),
            stat(12, 2),
            stat(14, 20_001),
            stat(15, 2_500_001)
        ]
    );
    assert_eq!(
        saved(&loaded_file),
        [stat(10, 9 << 8), stat(11, 9 << 8), stat(12, 2)]
    );
}

#[test]
fn a_session_save_writes_the_live_quest_record_and_intro_banks_of_its_difficulty() {
    // Replace quest and introduction buffers for the active difficulty only.
    let fixture = Fixture::new();
    let source = loaded(&fixture, &[stat(11, 1 << 8), stat(12, 1)], &[], b"JM\0\0jfkf\0");
    let mut record = [0_u16; 48];
    record[1] = 0x1001;
    record[47] = 0xBEEF;
    let intro = NpcIntroBanks { difficulty: 1, spoken: 0x0102_0304_0506_0708, intro2: 0x2A };
    let session =
        write_session_save(&source, &fixture.tables(), &GAME, 1, &[], None, Some((1, &record)), Some(intro), None, None, None, None, None).unwrap();
    // The other difficulties retain their loaded state after normalization.
    let plain = rewrite_save(&source, &fixture.tables(), &GAME, 1).unwrap();
    let before = d2_save::save_sections::read_npc_introductions(&plain).unwrap();
    let after = d2_save::save_sections::read_npc_introductions(&session).unwrap();
    assert_eq!(after.primary[1], intro.spoken.to_le_bytes());
    assert_eq!(after.secondary[1], intro.intro2.to_le_bytes());
    for other in [0, 2] {
        assert_eq!((after.primary[other], after.secondary[other]), (before.primary[other], before.secondary[other]));
    }
    let quests = d2_save::save_sections::read_quests(&session).unwrap();
    assert_eq!(quests[1][1], 0x1001);
    assert_eq!(quests[1][47], 0xBEEF);
    assert_eq!(quests[0], d2_save::save_sections::read_quests(&plain).unwrap()[0]);
}

#[test]
fn the_written_file_is_a_fixed_point_of_the_loader_and_writer() {
    let fixture = Fixture::new();
    let source = loaded(
        &fixture,
        &[stat(11, 1 << 8), stat(12, 1)],
        &[&BELT_CELL_0],
        b"JM\0\0jfkf\0",
    );
    let first = rewrite_save(&source, &fixture.tables(), &GAME, 10).unwrap();
    let second = rewrite_save(&first, &fixture.tables(), &GAME, 10).unwrap();
    assert_eq!(first, second);
}

#[test]
fn the_header_reads_the_game_difficulty_ladder_and_init_seed() {
    let fixture = Fixture::new();
    let mut source = loaded(&fixture, &[stat(12, 1)], &[], b"JM\0\0jfkf\0");
    source[0xa8..0xab].copy_from_slice(&[0x81, 0x87, 0x83]);
    seal(&mut source);
    let game = GameSaveFacts {
        expansion: true,
        ladder: true,
        difficulty: 1,
        init_seed: Some(0x0102_0304),
        new_character: false,
        active_states: Default::default(),
    };
    let written = rewrite_save(&source, &fixture.tables(), &game, 1).unwrap();
    // Act 7 is out of range and loads as Act I.
    assert_eq!(&written[0xa8..0xab], &[0, 0x80, 0]);
    assert_eq!(&written[0x24..0x28], &[0x60, 0x03, 0, 0]);
    assert_eq!(&written[0xab..0xaf], &0x0102_0304_u32.to_le_bytes());
}

#[test]
fn stats_follow_the_save_stats_order_removal_and_csv_clamps() {
    let fixture = Fixture::new();
    let source = loaded(&fixture, &[stat(12, 1)], &[], b"JM\0\0jfkf\0");
    let mut state = PlayerSaveState::from_loaded(&source, &fixture.tables(), &GAME).unwrap();
    state.set_stat(30, 1, -40); // Signed six bits clamp to -32.
    state.set_stat(30, 0xffff, 40); // Parameter -1 sorts after 1; clamps to 31.
    state.set_stat(0, 0, 5000); // Unsigned ten bits clamp to 1023.
    state.set_stat(31, 0, 9); // CSvBits zero is not written.
    state.set_stat(15, 0, 1);
    state.set_stat(15, 0, 0); // A zero value removes the entry.
    let written = state.write(&fixture.tables(), &GAME, 0, 1).unwrap();

    let sections = CountedCharacterSections::parse(&written, fixture.widths()).unwrap();
    let records: Vec<_> = sections
        .stats
        .iter()
        .map(|stat| (stat.id, stat.param, stat.value))
        .collect();
    // Stamina follows the zero max stamina and is removed with it.
    assert_eq!(
        records,
        [
            (0, 0, 1023),
            (12, 0, 1),
            (30, 1, (-32_i32 as u32) & 0x3f),
            (30, 3, 31),
        ]
    );
}

fn image(tag: u8, mode: u32, body_loc: u32, weapon: bool) -> ItemImage {
    let mut bytes = vec![b'J', b'M', 0x10, 0x00, 0x08, 0x00, tag];
    bytes.push(tag);
    ItemImage {
        bytes,
        records: vec![0],
        mode,
        body_loc,
        primary_candidate: weapon,
        shapes_appearance: false,
        code: *b"test",
        appearance_data: ItemAppearanceData::default(),
        max_stamina: 0,
    }
}

fn written_tags(inventory: &InventoryImage) -> (u16, Vec<u8>, Vec<u32>) {
    let mut out = Vec::new();
    inventory.write(&mut out, false);
    let count = u16::from_le_bytes([out[2], out[3]]);
    let records = out[4..].chunks_exact(8);
    let tags = records.clone().map(|record| record[6]).collect();
    let flags = records
        .map(|record| u32::from_le_bytes(record[2..6].try_into().unwrap()))
        .collect();
    (count, tags, flags)
}

#[test]
fn arms_follow_the_primary_weapon_and_the_cursor_item_comes_last() {
    let shield = image(1, MODE_EQUIP, BODY_RIGHT_ARM, false);
    let stored = image(2, 0, 0, false);
    let weapon = image(3, MODE_EQUIP, BODY_LEFT_ARM, true);
    let belt = image(4, 2, 0, false);
    let cursor = image(5, ITEM_MODE_CURSOR, 0, false);
    let inventory = InventoryImage {
        carried: vec![shield.clone(), stored.clone(), weapon.clone(), belt.clone()],
        cursor: Some(cursor),
    };
    let (count, tags, flags) = written_tags(&inventory);
    assert_eq!(count, 5);
    // Carried non-arm items in list order, then the left-arm primary weapon first.
    assert_eq!(tags, [2, 4, 3, 1, 5]);
    // Apply `(flags & 0xfff7ffff) | 0x800000` to every record.
    assert!(flags.iter().all(|&flags| flags == 0x0080_0010));

    let without_weapon = InventoryImage {
        carried: vec![image(1, MODE_EQUIP, BODY_LEFT_ARM, false), stored, belt],
        cursor: None,
    };
    let (count, tags, _) = written_tags(&without_weapon);
    assert_eq!(count, 3);
    assert_eq!(tags, [2, 4, 1]);
    let _ = (shield, weapon);
}

#[test]
fn belt_records_keep_the_carried_list_insertion_order() {
    let fixture = Fixture::new();
    for order in [[BELT_CELL_1, BELT_CELL_0], [BELT_CELL_0, BELT_CELL_1]] {
        let source = loaded(&fixture, &[stat(12, 1)], &[&order[0], &order[1]], b"JM\0\0");
        let game = GameSaveFacts {
            expansion: false,
            ..GAME
        };
        let written = rewrite_save(&source, &fixture.tables(), &game, 1).unwrap();
        let mut section = b"JM\x02\0".to_vec();
        section.extend_from_slice(&order[0]);
        section.extend_from_slice(&order[1]);
        section.extend_from_slice(b"JM\0\0");
        assert!(written.ends_with(&section));
    }
}

#[test]
fn corpse_merc_and_golem_lists_follow_the_expansion_writer() {
    let fixture = Fixture::new();
    let mut corpse = b"JM\x01\0".to_vec();
    corpse.extend_from_slice(&0x1234_5678_u32.to_le_bytes());
    corpse.extend_from_slice(&100_u32.to_le_bytes());
    corpse.extend_from_slice(&200_u32.to_le_bytes());
    corpse.extend_from_slice(b"JM\x01\0");
    corpse.extend_from_slice(&BELT_CELL_0);
    let mut tail = corpse.clone();
    tail.extend_from_slice(b"jfJM\0\0kf\0");
    let mut source = loaded(&fixture, &[stat(12, 1)], &[], &tail);
    source[0xaf..0xb3].copy_from_slice(&0x0001_0000_u32.to_le_bytes());
    source[0xb3..0xb7].copy_from_slice(&7_u32.to_le_bytes());
    source[0xb9..0xbb].copy_from_slice(&3_u16.to_le_bytes());
    seal(&mut source);
    let written = rewrite_save(&source, &fixture.tables(), &GAME, 1).unwrap();
    assert_eq!(&written[0xaf..0xbf], &source[0xaf..0xbf]);
    assert!(written.ends_with(&tail));

    // An empty corpse is not written; a missing merc has no list.
    let mut empty_corpse = b"JM\x01\0".to_vec();
    empty_corpse.extend_from_slice(&[0; 12]);
    empty_corpse.extend_from_slice(b"JM\0\0jfkf\0");
    let source = loaded(&fixture, &[stat(12, 1)], &[], &empty_corpse);
    let written = rewrite_save(&source, &fixture.tables(), &GAME, 1).unwrap();
    assert!(written.ends_with(b"JM\0\0JM\0\0jfkf\0"));
}

#[test]
fn a_session_save_writes_the_live_corpse_list_and_keeps_the_loaded_one_without_it() {
    // Write JM, count 1, the 12-byte corpse record (first word, X, Y) and the corpse's item list.
    let fixture = Fixture::new();
    let mut loaded_corpse = b"JM\x01\0".to_vec();
    loaded_corpse.extend_from_slice(&0x1234_5678_u32.to_le_bytes());
    loaded_corpse.extend_from_slice(&7_u32.to_le_bytes());
    loaded_corpse.extend_from_slice(&9_u32.to_le_bytes());
    loaded_corpse.extend_from_slice(b"JM\x01\0");
    loaded_corpse.extend_from_slice(&BELT_CELL_0);
    let mut tail = loaded_corpse.clone();
    tail.extend_from_slice(b"jfkf\0");
    let source = loaded(&fixture, &[stat(12, 1)], &[], &tail);
    let mut body = b"JM\x01\0".to_vec();
    body.extend_from_slice(&BELT_CELL_0);
    let session =
        write_session_save(&source, &fixture.tables(), &GAME, 1, &[], None, None, None, None, None, None, None, Some(Some((4_600, 4_700, &body)))).unwrap();
    let mut expected = b"JM\x01\0".to_vec();
    expected.extend_from_slice(&0_u32.to_le_bytes());
    expected.extend_from_slice(&4_600_u32.to_le_bytes());
    expected.extend_from_slice(&4_700_u32.to_le_bytes());
    expected.extend_from_slice(&body);
    expected.extend_from_slice(b"jfkf\0");
    assert!(session.ends_with(&expected), "the live body replaces the loaded corpse block");
    assert_eq!(rewrite_save(&session, &fixture.tables(), &GAME, 1).unwrap(), session);
    // A live corpse list without a body: "JM" and a count of 0.
    let emptied = write_session_save(&source, &fixture.tables(), &GAME, 1, &[], None, None, None, None, None, None, None, Some(None)).unwrap();
    assert!(emptied.ends_with(b"JM\0\0jfkf\0"), "the picked-up body leaves an empty corpse list");
    assert_eq!(emptied.len(), source.len() - (loaded_corpse.len() - 4));
    assert_eq!(rewrite_save(&emptied, &fixture.tables(), &GAME, 1).unwrap(), emptied);
    // Without a live corpse list the loaded block stays.
    let kept = write_session_save(&source, &fixture.tables(), &GAME, 1, &[], None, None, None, None, None, None, None, None).unwrap();
    assert!(kept.ends_with(&tail));
}

#[test]
fn a_session_save_writes_the_live_hireling_record_and_items() {
    // The hireling record at 0xaf..0xbf holds the death flag 0x10000, seed, name ID relative to
    // `NameFirst`, Hireling.txt ID and experience. Only a present hireling has a list after `jf`.
    let fixture = Fixture::new();
    let with_hireling = |tail: &[u8]| {
        let mut source = loaded(&fixture, &[stat(12, 1)], &[], tail);
        source[0xaf..0xb3].copy_from_slice(&0x0001_0000_u32.to_le_bytes());
        source[0xb3..0xb7].copy_from_slice(&7_u32.to_le_bytes());
        source[0xb9..0xbb].copy_from_slice(&3_u16.to_le_bytes());
        seal(&mut source);
        source
    };
    // A saved hireling identity needs its item list after "jf": a save without it is refused.
    assert!(rewrite_save(&with_hireling(b"JM\0\0jfkf\0"), &fixture.tables(), &GAME, 1).is_err());
    let source = rewrite_save(&with_hireling(b"JM\0\0jfJM\0\0kf\0"), &fixture.tables(), &GAME, 1).unwrap();
    assert!(source.ends_with(b"jfJM\0\0kf\0"), "the loaded hireling's empty list");

    let header = MercHeader { seed: 0x1234_5678, name_index: 5, hireling_id: 2, experience: 9_001, dead: false };
    let mut list = b"JM\x01\0".to_vec();
    list.extend_from_slice(&BELT_CELL_0);
    let pets = SessionPets { merc: Some((header, list.clone())), golem: None };
    let hired = write_session_save(&source, &fixture.tables(), &GAME, 1, &[], None, None, None, Some(&pets), None, None, None, None).unwrap();
    assert_eq!(&hired[0xaf..0xb3], &0_u32.to_le_bytes());
    assert_eq!(&hired[0xb3..0xb7], &0x1234_5678_u32.to_le_bytes());
    assert_eq!(&hired[0xb7..0xb9], &5_u16.to_le_bytes());
    assert_eq!(&hired[0xb9..0xbb], &2_u16.to_le_bytes());
    assert_eq!(&hired[0xbb..0xbf], &9_001_u32.to_le_bytes());
    let mut tail = b"jf".to_vec();
    tail.extend_from_slice(&list);
    tail.extend_from_slice(b"kf\0");
    assert!(hired.ends_with(&tail));
    // Reloading the written file restores the same hireling.
    assert_eq!(rewrite_save(&hired, &fixture.tables(), &GAME, 1).unwrap(), hired);

    let dead = MercHeader { dead: true, ..header };
    let pets = SessionPets { merc: Some((dead, b"JM\0\0".to_vec())), golem: None };
    let fallen = write_session_save(&hired, &fixture.tables(), &GAME, 1, &[], None, None, None, Some(&pets), None, None, None, None).unwrap();
    assert_eq!(&fallen[0xaf..0xb3], &0x0001_0000_u32.to_le_bytes());
    assert!(fallen.ends_with(b"jfJM\0\0kf\0"));

    // No live hireling: the header record stays zero and no list follows "jf".
    let none = write_session_save(&hired, &fixture.tables(), &GAME, 1, &[], None, None, None, Some(&SessionPets::default()), None, None, None, None).unwrap();
    assert_eq!(&none[0xaf..0xbf], &[0; 16]);
    assert!(none.ends_with(b"jfkf\0"));
    // `None` keeps the loaded hireling.
    let kept = write_session_save(&hired, &fixture.tables(), &GAME, 1, &[], None, None, None, None, None, None, None, None).unwrap();
    assert_eq!(&kept[0xaf..0xbf], &hired[0xaf..0xbf]);
    assert!(kept.ends_with(&tail));
}

#[test]
fn session_golem_replaces_or_clears_the_loaded_record_only_with_a_live_snapshot() {
    let fixture = Fixture::new();
    let source = loaded(&fixture, &[stat(12, 1)], &[], b"JM\0\0jfkf\0");
    let save = |bytes: &[u8], pets: Option<&SessionPets>| {
        write_session_save(bytes, &fixture.tables(), &GAME, 1, &[], None, None, None, pets, None, None, None, None).unwrap()
    };
    // Use distinct compact records to check framing independently of summon eligibility.
    let staged = |record: &[u8]| {
        let mut list = b"JM\x01\0".to_vec();
        list.extend_from_slice(record);
        SessionPets { merc: None, golem: Some(list) }
    };
    let first = save(&source, Some(&staged(&BELT_CELL_0)));
    let tail = [b"jfkf\x01".as_slice(), &BELT_CELL_0].concat();
    assert!(first.ends_with(&tail));
    assert!(save(&first, None).ends_with(&tail));
    let second = save(&first, Some(&staged(&BELT_CELL_1)));
    assert!(second.ends_with(&[b"jfkf\x01".as_slice(), &BELT_CELL_1].concat()));
    let empty = SessionPets { merc: None, golem: Some(b"JM\0\0".to_vec()) };
    for snapshot in [empty, SessionPets::default()] {
        let cleared = save(&second, Some(&snapshot));
        assert!(cleared.ends_with(b"jfkf\0"));
        assert!(PlayerSaveState::from_loaded(&cleared, &fixture.tables(), &GAME).unwrap().golem.is_none());
    }
}

fn synthetic_item_types() -> Table {
    // Provide 76 rows with the item type indices used by `AppearanceTable`. These include armo 3,
    // gem 20, bow 27, xbow 35, helm 37, weap 45, anyarmo 50, anyshld 51, circ 75 and concrete
    // subtypes for quivers, swords, shields and runes.
    let mut text = String::from("Code\tEquiv1\tEquiv2\tMaxSock1\tMaxSock25\tMaxSock40\n");
    for idx in 0..=80 {
        let row = match idx {
            3 => "armo\tanyarmo\t\t2\t3\t4",
            5 => "bowq\t\t\t0\t0\t0",
            6 => "xboq\t\t\t0\t0\t0",
            20 => "gem\t\t\t0\t0\t0",
            27 => "bow\tweap\t\t3\t4\t6",
            30 => "swor\tweap\t\t2\t3\t4",
            35 => "xbow\tweap\t\t3\t4\t6",
            37 => "helm\tanyarmo\t\t2\t2\t3",
            45 => "weap\t\t\t0\t0\t0",
            50 => "anyarmo\t\t\t0\t0\t0",
            51 => "anyshld\tanyarmo\t\t2\t3\t4",
            74 => "rune\t\t\t0\t0\t0",
            75 => "circ\thelm\t\t1\t2\t2",
            _ => "\t\t\t0\t0\t0",
        };
        text.push_str(row);
        text.push('\n');
    }
    Table::parse("itemtypes.txt", text.as_bytes())
}

fn appearance_item(code: [u8; 4], mode: u32, body_loc: u32, weapon: bool, data: ItemAppearanceData) -> ItemImage {
    ItemImage {
        bytes: Vec::new(),
        records: vec![0],
        mode,
        body_loc,
        primary_candidate: weapon,
        shapes_appearance: mode == MODE_EQUIP && matches!(body_loc, BODY_HEAD | BODY_TORSO | BODY_RIGHT_ARM | BODY_LEFT_ARM),
        code,
        appearance_data: data,
        max_stamina: 0,
    }
}

#[test]
fn appearance_state_overrides_use_matching_types_and_the_existing_color_byte() {
    use super::super::appearance::ColorTables;
    use crate::monster::states::STATES_STRIDE;

    let mut states = 35_i32.to_le_bytes().to_vec();
    states.resize(4 + 35 * STATES_STRIDE, 0);
    for (state, kind, color) in [(1, 45_i16, 21), (2, 37, 0), (33, 45, 20), (34, 3, 10)] {
        let start = 4 + state * STATES_STRIDE;
        states[start + 0x2a..start + 0x2c].copy_from_slice(&kind.to_le_bytes());
        states[start + 0x2c] = color;
    }
    let weapons = Table::parse("weapons.txt", b"code\ttype\tcomponent\twclass\tTransform\nssd\tswor\t5\t1hs\t5\n");
    let armor = Table::parse(
        "armor.txt",
        b"code\ttype\ttype2\tcomponent\tTransform\ncap\thelm\tswor\t0\t2\nbad\thelm\t\t0\t3\nqui\tarmo\t\t16\t1\n",
    );
    let colors = Table::parse("colors.txt", b"Transform Color\tCode\nRed\tred\n");
    let uniques = Table::parse("uniqueitems.txt", b"index\tchrtransform\none\tred\n");
    let table = AppearanceTable::from_tables_with_colors(
        &synthetic_item_types(), &weapons, &armor, &Table::parse("misc.txt", b"code\ttype\n"),
        &ColorTables {
            states_bin: Some(&states),
            colors: Some(&colors),
            unique_items: Some(&uniques),
            ..Default::default()
        },
    ).unwrap();
    let unique = ItemAppearanceData {
        quality: d2_items::item_codec::Q_UNIQUE,
        file_index: Some(0),
        ..Default::default()
    };
    let mut items = InventoryImage {
        carried: vec![
            appearance_item(*b"ssd ", MODE_EQUIP, BODY_RIGHT_ARM, true, unique.clone()),
            appearance_item(*b"cap ", MODE_EQUIP, BODY_HEAD, false, unique.clone()),
            appearance_item(*b"qui ", MODE_EQUIP, BODY_TORSO, false, unique.clone()),
        ],
        cursor: None,
    };
    let mut active = GAME.active_states;
    active[0] = 1 << 1;
    let plain = appearance(&items, 0, &table, &active);
    assert_eq!((plain[21], plain[16], plain[17]), (0xa1, 0x41, 0x21), "invalid state color leaves unique colors intact");
    active[1] = 1 << 1;
    let weapon = appearance(&items, 0, &table, &active);
    assert_eq!((weapon[21], weapon[16], weapon[17]), (0, 0, 0x21), "weapon matches primary and secondary types");
    active[1] = 1 << 2;
    let torso = appearance(&items, 0, &table, &active);
    for part in [1, 2, 3, 4, 8, 9] {
        assert_eq!(torso[16 + part], 0);
    }
    active[0] = 1 << 2;
    items.carried[1].code = *b"bad ";
    assert_eq!(appearance(&items, 0, &table, &active)[16], 0xff, "unsupported palette");
    // Two writes to the same component increment the previous byte each time.
    items.carried[1].code = *b"cap ";
    items.carried.push(appearance_item(*b"cap ", MODE_EQUIP, BODY_HEAD, false, unique));
    assert_eq!(appearance(&items, 0, &table, &active)[16], 1);
}

/// Check torso components, weapon graphics and color selection with synthetic item tables.
#[test]
fn appearance_torso_bow_crossbow_and_item_colors_match_expected_results() {
    use d2_items::item_codec::{F_SOCKETED, Q_CRAFTED, Q_MAGIC, Q_NORMAL, Q_RARE, Q_SET, Q_UNIQUE};

    use super::super::appearance::{AppearanceTable, ColorTables};

    let appearance = |items: &InventoryImage, class_id, table: &AppearanceTable| {
        super::appearance(items, class_id, table, &GAME.active_states)
    };
    let item_types = synthetic_item_types();
    let weapons = Table::parse(
        "weapons.txt",
        b"code\talternategfx\ttype\tcomponent\twclass\t2handedwclass\t2handed\t1or2handed\tTransform\thasinv\tgemsockets\n\
          sbw\tsbw\tbow\t6\tbow\tbow\t1\t0\t5\t1\t3\n\
          lxb\tlxb\txbow\t5\txbw\txbw\t1\t0\t6\t1\t3\n\
          ssd\tssd\tswor\t5\t1hs\t1hs\t0\t0\t8\t1\t2\n",
    );
    let armor = Table::parse(
        "armor.txt",
        b"code\talternategfx\ttype\tcomponent\trArm\tlArm\tTorso\tLegs\trSPad\tlSPad\tTransform\thasinv\tgemsockets\n\
          qui\tqui\tarmo\t16\t0\t0\t0\t0\t0\t0\t1\t1\t2\n\
          rng\trng\tarmo\t16\t1\t1\t1\t0\t1\t1\t5\t1\t3\n\
          ful\tful\tarmo\t16\t2\t2\t2\t2\t2\t2\t7\t1\t4\n\
          cap\tcap\thelm\t0\t0\t0\t0\t0\t0\t0\t2\t1\t2\n\
          buc\tbuc\tanyshld\t7\t0\t0\t0\t0\t0\t0\t3\t1\t1\n\
          ci0\tci0\tcirc\t0\t0\t0\t0\t0\t0\t0\t5\t1\t2\n",
    );
    let misc = Table::parse(
        "misc.txt",
        b"code\talternategfx\ttype\tcomponent\tTransform\thasinv\tgemsockets\n\
          aqv\t\tbowq\t16\t0\t0\t0\n\
          cqv\t\txboq\t16\t0\t0\t0\n\
          gcg\t\tgem\t16\t0\t0\t0\n\
          gcv\t\tgem\t16\t0\t0\t0\n\
          r01\t\trune\t16\t0\t0\t0\n",
    );
    let colors = Table::parse(
        "colors.txt",
        b"Transform Color\tCode\n\
          White\twhit\n\
          Light Grey\tlgry\n\
          Dark Grey\tdgry\n\
          Black\tblac\n\
          Light Blue\tlblu\n\
          Dark Blue\tdblu\n\
          Crystal Blue\tcblu\n\
          Light Red\tlred\n\
          Dark Red\tdred\n\
          Crystal Red\tcred\n\
          Light Green\tlgrn\n\
          Dark Green\tdgrn\n",
    );
    // Row indices (1-based in .d2s):
    // magicsuffix: 1=plain, 2=dblu (5)
    // magicprefix: 1=dgrn (11), 2=whit (0)
    // automagic:   1=dred (8)
    let magic_suffix = Table::parse(
        "magicsuffix.txt",
        b"Name\ttransformcolor\nPlainSuf\t\nBlueSuf\tdblu\n",
    );
    let magic_prefix = Table::parse(
        "magicprefix.txt",
        b"Name\ttransformcolor\nGreenPre\tdgrn\nWhitePre\twhit\n",
    );
    let auto_magic = Table::parse(
        "automagic.txt",
        b"Name\ttransformcolor\nRedAuto\tdred\n",
    );
    // uniqueitems (0-based): 0=blac (3), 1=none (-1)
    let unique_items = Table::parse(
        "uniqueitems.txt",
        b"index\tchrtransform\nUniqueDark\tblac\nUniquePlain\t\n",
    );
    // setitems (0-based): 0=lgrn (10), 1=none (-1)
    let set_items = Table::parse(
        "setitems.txt",
        b"index\tchrtransform\nSetGreen\tlgrn\nSetPlain\t\n",
    );
    let gems = Table::parse(
        "gems.txt",
        b"name\tcode\ttransform\nChipped Emerald\tgcg\t11\nChipped Amethyst\tgcv\t0\nEl\tr01\t5\n",
    );

    let table = AppearanceTable::from_tables_with_colors(
        &item_types,
        &weapons,
        &armor,
        &misc,
        &ColorTables {
            colors: Some(&colors),
            magic_suffix: Some(&magic_suffix),
            magic_prefix: Some(&magic_prefix),
            auto_magic: Some(&auto_magic),
            unique_items: Some(&unique_items),
            set_items: Some(&set_items),
            gems: Some(&gems),
            ..ColorTables::default()
        },
    )
    .unwrap();

    // 1. Torso armor: light (`qui`, all 0 -> "lit " = 1), mixed (`rng`, [1,1,1,0,1,1] -> TR/RA/LA/S1/S2=2, LG=1),
    //    heavy (`ful`, all 2 -> "hvy " = 3), and unequipping back to naked (`[0xff; 32]`).
    let inv = |carried: Vec<ItemImage>| InventoryImage { carried, cursor: None };
    let qui = appearance(&inv(vec![appearance_item(*b"qui ", MODE_EQUIP, BODY_TORSO, false, ItemAppearanceData::default())]), 0, &table);
    let mut expected_qui = [0xff; 32];
    for idx in [1, 2, 3, 4, 8, 9] {
        expected_qui[idx] = 1;
    }
    assert_eq!(qui, expected_qui, "light torso armor fills components 1,2,3,4,8,9 with lit=1");

    let rng = appearance(&inv(vec![appearance_item(*b"rng ", MODE_EQUIP, BODY_TORSO, false, ItemAppearanceData::default())]), 0, &table);
    let mut expected_rng = [0xff; 32];
    for (idx, val) in [(1, 2), (2, 1), (3, 2), (4, 2), (8, 2), (9, 2)] {
        expected_rng[idx] = val;
    }
    assert_eq!(rng, expected_rng, "mixed torso armor maps rArm/lArm/torso/legs/rSPad/lSPad via CompositeGetBodyPartTransform");

    let ful = appearance(&inv(vec![appearance_item(*b"ful ", MODE_EQUIP, BODY_TORSO, false, ItemAppearanceData::default())]), 0, &table);
    let mut expected_ful = [0xff; 32];
    for idx in [1, 2, 3, 4, 8, 9] {
        expected_ful[idx] = 3;
    }
    assert_eq!(ful, expected_ful, "heavy torso armor fills components 1,2,3,4,8,9 with hvy=3");

    let naked = appearance(&inv(vec![]), 0, &table);
    assert_eq!(naked, [0xff; 32], "unequipping armor clears all 32 bytes back to 0xff");

    // 2. Amazon bow (`sbw` component 6) + arrows (`aqv` component 16), in either arm slot.
    let bow_r = appearance(
        &inv(vec![
            appearance_item(*b"sbw ", MODE_EQUIP, BODY_RIGHT_ARM, true, ItemAppearanceData::default()),
            appearance_item(*b"aqv ", MODE_EQUIP, BODY_LEFT_ARM, false, ItemAppearanceData::default()),
        ]),
        0,
        &table,
    );
    let bow_l = appearance(
        &inv(vec![
            appearance_item(*b"aqv ", MODE_EQUIP, BODY_RIGHT_ARM, false, ItemAppearanceData::default()),
            appearance_item(*b"sbw ", MODE_EQUIP, BODY_LEFT_ARM, true, ItemAppearanceData::default()),
        ]),
        0,
        &table,
    );
    assert_ne!(bow_r[6], 0xff, "bow sets LH component 6");
    assert_eq!(bow_r[5], 0xff, "bow leaves RH 5 at 0xff when 'lit ' is not an Items.txt code");
    assert_eq!(bow_r[16 + 6], 0xff, "plain bow has no color");
    assert_eq!(bow_r, bow_l, "bow in right or left arm yields identical appearance");

    // 3. A crossbow (`lxb`, class xbw) mirrors its graphic from component 5 to 6. Only component 5
    // keeps the color.
    let xbw = appearance(
        &inv(vec![
            appearance_item(
                *b"lxb ",
                MODE_EQUIP,
                BODY_RIGHT_ARM,
                true,
                ItemAppearanceData { quality: Q_UNIQUE, file_index: Some(0), ..ItemAppearanceData::default() },
            ),
            appearance_item(*b"cqv ", MODE_EQUIP, BODY_LEFT_ARM, false, ItemAppearanceData::default()),
        ]),
        0,
        &table,
    );
    assert_ne!(xbw[5], 0xff);
    assert_eq!(xbw[6], xbw[5], "crossbow copies gfx_index into LH component 6");
    // lxb Transform=6, unique 0 chrtransform=3 (blac) -> (6<<5) + 3 + 1 = 0xC4.
    assert_eq!(xbw[16 + 5], ((6_u8 << 5) + 3) + 1);
    assert_eq!(xbw[16 + 6], 0xff, "InventoryUpdateCompositeWeaponGfx does not set color[6]");

    // A broken crossbow (flag 0x100) still draws on component 5 but no longer mirrors to 6.
    let broken_xbw = appearance(
        &inv(vec![appearance_item(
            *b"lxb ",
            MODE_EQUIP,
            BODY_RIGHT_ARM,
            true,
            ItemAppearanceData { flags: 0x100, ..ItemAppearanceData::default() },
        )]),
        0,
        &table,
    );
    assert_eq!(broken_xbw[5], xbw[5]);
    assert_eq!(broken_xbw[6], 0xff);

    // 4. Circlet (`ci0`) is skipped; weapon-swap slots (11, 12) are ignored; helm + sword + shield.
    let kit = appearance(
        &inv(vec![
            appearance_item(*b"ci0 ", MODE_EQUIP, BODY_HEAD, false, ItemAppearanceData::default()),
            appearance_item(*b"ssd ", MODE_EQUIP, BODY_RIGHT_ARM, true, ItemAppearanceData::default()),
            appearance_item(*b"buc ", MODE_EQUIP, BODY_LEFT_ARM, false, ItemAppearanceData::default()),
            appearance_item(*b"sbw ", MODE_EQUIP, 11, true, ItemAppearanceData::default()),
        ]),
        2,
        &table,
    );
    assert_eq!(kit[0], 0xff, "circlet does not write head slot 0");
    assert_ne!(kit[5], 0xff, "sword writes RH slot 5");
    assert_eq!(kit[6], 0xff, "inactive weapon-swap bow (loc 11) does not write LH slot 6");
    assert_ne!(kit[7], 0xff, "shield writes SH slot 7");

    // 5a. A magic suffix (dblu=5) outranks the prefix (dgrn=11). For `cap` with Transform=2 the
    // stored color is `(2 << 5) + 5 + 1 = 0x46`.
    let magic_suf_wins = appearance(
        &inv(vec![appearance_item(
            *b"cap ",
            MODE_EQUIP,
            BODY_HEAD,
            false,
            ItemAppearanceData {
                quality: Q_MAGIC,
                magic_prefixes: [1, 0, 0],
                magic_suffixes: [2, 0, 0],
                auto_magic: 1,
                ..ItemAppearanceData::default()
            },
        )]),
        0,
        &table,
    );
    assert_eq!(magic_suf_wins[16], ((2_u8 << 5) + 5) + 1);

    // 5b. Magic with plain suffix (1 -> 0xff) falls through to prefix (1 -> dgrn=11).
    let magic_pre = appearance(
        &inv(vec![appearance_item(
            *b"cap ",
            MODE_EQUIP,
            BODY_HEAD,
            false,
            ItemAppearanceData {
                quality: Q_MAGIC,
                magic_prefixes: [1, 0, 0],
                magic_suffixes: [1, 0, 0],
                ..ItemAppearanceData::default()
            },
        )]),
        0,
        &table,
    );
    assert_eq!(magic_pre[16], ((2_u8 << 5) + 11) + 1);

    // 5c. Rare: suffix[1] (2 -> dblu=5) beats prefix[0] (1 -> dgrn=11); no colored prefix/suffix
    //     falls through to automagic (1 -> dred=8).
    let rare_suf1 = appearance(
        &inv(vec![appearance_item(
            *b"qui ",
            MODE_EQUIP,
            BODY_TORSO,
            false,
            ItemAppearanceData {
                quality: Q_RARE,
                magic_prefixes: [1, 0, 0],
                magic_suffixes: [0, 2, 0],
                auto_magic: 1,
                ..ItemAppearanceData::default()
            },
        )]),
        0,
        &table,
    );
    for idx in [1, 2, 3, 4, 8, 9] {
        assert_eq!(rare_suf1[16 + idx], ((1_u8 << 5) + 5) + 1);
    }
    let rare_auto = appearance(
        &inv(vec![appearance_item(
            *b"qui ",
            MODE_EQUIP,
            BODY_TORSO,
            false,
            ItemAppearanceData {
                quality: Q_RARE,
                magic_prefixes: [0, 0, 0],
                magic_suffixes: [1, 0, 0],
                auto_magic: 1,
                ..ItemAppearanceData::default()
            },
        )]),
        0,
        &table,
    );
    for idx in [1, 2, 3, 4, 8, 9] {
        assert_eq!(rare_auto[16 + idx], ((1_u8 << 5) + 8) + 1);
    }

    // 5d. Set item: chrtransform=10 (lgrn) on `ful` (Transform=7) -> (7<<5) + 10 + 1 = 0xEB;
    //     set item 1 has chrtransform=-1 -> 0xff.
    let set_colored = appearance(
        &inv(vec![appearance_item(
            *b"ful ",
            MODE_EQUIP,
            BODY_TORSO,
            false,
            ItemAppearanceData { quality: Q_SET, file_index: Some(0), ..ItemAppearanceData::default() },
        )]),
        0,
        &table,
    );
    for idx in [1, 2, 3, 4, 8, 9] {
        assert_eq!(set_colored[16 + idx], ((7_u8 << 5) + 10) + 1);
    }
    let set_plain = appearance(
        &inv(vec![appearance_item(
            *b"ful ",
            MODE_EQUIP,
            BODY_TORSO,
            false,
            ItemAppearanceData { quality: Q_SET, file_index: Some(1), ..ItemAppearanceData::default() },
        )]),
        0,
        &table,
    );
    assert_eq!(set_plain[16 + 1], 0xff);

    // 5e. A socketed gem (`gcg`, transform 11) can color normal items. A rune (`r01`) cannot.
    // Transform 8 wraps the high bits to zero, so white stores as 1. Unsupported transform 3
    // (`buc`) yields 0xff.
    let sock_gem = appearance(
        &inv(vec![appearance_item(
            *b"ssd ",
            MODE_EQUIP,
            BODY_RIGHT_ARM,
            true,
            ItemAppearanceData {
                flags: F_SOCKETED,
                ilvl: 10,
                quality: Q_NORMAL,
                first_socket: Some(*b"gcv "), // transform 0 on ssd Transform=8 -> (0x00) + 1 = 0x01
                ..ItemAppearanceData::default()
            },
        )]),
        0,
        &table,
    );
    assert_eq!(sock_gem[16 + 5], 0x01, "bTransform=8, color=0 wraps to 0x00 then +1 = 0x01");

    let sock_rune = appearance(
        &inv(vec![appearance_item(
            *b"ssd ",
            MODE_EQUIP,
            BODY_RIGHT_ARM,
            true,
            ItemAppearanceData {
                flags: F_SOCKETED,
                ilvl: 10,
                quality: Q_NORMAL,
                first_socket: Some(*b"r01 "),
                ..ItemAppearanceData::default()
            },
        )]),
        0,
        &table,
    );
    assert_eq!(sock_rune[16 + 5], 0xff, "socketed rune is not ItemTypeGem so gives no gem color");

    let invalid_palette = appearance(
        &inv(vec![appearance_item(
            *b"buc ",
            MODE_EQUIP,
            BODY_LEFT_ARM,
            false,
            ItemAppearanceData { quality: Q_UNIQUE, file_index: Some(0), ..ItemAppearanceData::default() },
        )]),
        0,
        &table,
    );
    assert_eq!(invalid_palette[16 + 7], 0xff, "PaletteGetItemPalette rejects bTransform=3");

    // 5f. Crafted quality (8) takes its color from the socketed gem and skips magic affixes.
    let crafted_sock = appearance(
        &inv(vec![appearance_item(
            *b"qui ",
            MODE_EQUIP,
            BODY_TORSO,
            false,
            ItemAppearanceData {
                flags: F_SOCKETED,
                ilvl: 30,
                quality: Q_CRAFTED,
                magic_suffixes: [2, 0, 0],
                first_socket: Some(*b"gcg "), // transform=11 on qui Transform=1 -> 0x20 + 11 + 1 = 0x2C
                ..ItemAppearanceData::default()
            },
        )]),
        0,
        &table,
    );
    assert_eq!(crafted_sock[16 + 1], ((1_u8 << 5) + 11) + 1);
}

/// Check an Amazon's bow, quiver, armor components and item colors against installed tables.
/// Unequipping must clear stale appearance bytes on save.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_appearance_recomputes_torso_bow_colors_and_unequip_cleanly() {
    use std::path::PathBuf;

    use d2_items::item_codec::{
        Extended, F_IDENTIFIED, F_JUSTSAVED, F_SOCKETED, Item, NormalData, Quality, write_item,
    };
    use crate::data_source::DataSource;

    use crate::character::PreparedCharacterTables;

    let root = PathBuf::from(
        std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"),
    );
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let prepared = PreparedCharacterTables::read(&mut archives).unwrap();
    let item_tables = &prepared.validation.item_tables;

    let encode_list = |items: &[Item]| -> Vec<u8> {
        let mut out = b"JM".to_vec();
        out.extend_from_slice(&(items.len() as u16).to_le_bytes());
        for item in items {
            write_item(&mut out, item, item_tables).unwrap();
        }
        out
    };
    let make_item = |code: [u8; 4], body_loc: u32, flags: u32, quality: Quality, socketed: Vec<Item>| -> Item {
        let code_str = String::from_utf8_lossy(&code).trim_end().to_owned();
        let is_armor = item_tables.item_is(&code_str, "armo");
        let is_weapon = item_tables.item_is(&code_str, "weap");
        let is_quiver = item_tables.item_is(&code_str, "bowq") || item_tables.item_is(&code_str, "xboq");
        let set_mask = matches!(quality, Quality::Set(_)).then_some(0);
        Item {
            flags: flags | F_IDENTIFIED | F_JUSTSAVED,
            format: 0x65,
            mode: MODE_EQUIP,
            ground: None,
            body_loc,
            x: body_loc,
            y: 0,
            page: 0,
            ear: None,
            code,
            gold: None,
            quest_diff: None,
            name: None,
            realm: None,
            ext: Some(Extended {
                n_socketed: socketed.len() as u32,
                seed: 0x1234_5678,
                ilvl: 50,
                quality,
                gfx: None,
                auto_affix: None,
                runeword: None,
                defense: is_armor.then_some(10),
                max_dur: (is_armor || is_weapon).then_some(20),
                cur_dur: (is_armor || is_weapon).then_some(20),
                gold: None,
                quantity: is_quiver.then_some(250),
                sockets: (flags & F_SOCKETED != 0).then_some(2),
                set_mask,
                lists: vec![Vec::new()],
            }),
            socketed,
        }
    };
    let make_gem = |code: [u8; 4]| -> Item {
        Item {
            flags: F_IDENTIFIED | F_JUSTSAVED | d2_items::item_codec::F_COMPACT,
            format: 0x65,
            mode: d2_items::item_codec::MODE_SOCKETED,
            ground: None,
            body_loc: 0,
            x: 0,
            y: 0,
            page: 0,
            ear: None,
            code,
            gold: None,
            quest_diff: None,
            name: None,
            realm: None,
            ext: None,
            socketed: Vec::new(),
        }
    };

    // Start from an empty Amazon save (class 0); `empty_save` leaves 0x88..0xa8 zeroed,
    // so writing with an empty carried list must rebuild it cleanly to `[0xff; 32]`.
    let base = prepared.empty_save("AmaLook", 0, true).unwrap();
    let naked_init = prepared.write_with_carried(&base, true, &encode_list(&[]), 0, 50).unwrap();
    assert_eq!(&naked_init[0x88..0xa8], &[0xff; 32]);

    // 1. Equip Short Bow (`sbw `) + Arrows (`aqv `) + Full Plate Mail (`ful `, heavy all-2 -> 3).
    let bow = make_item(*b"sbw ", BODY_RIGHT_ARM, 0, Quality::Normal(NormalData::default()), vec![]);
    let arrows = make_item(*b"aqv ", BODY_LEFT_ARM, 0, Quality::Normal(NormalData::default()), vec![]);
    let plate = make_item(*b"ful ", BODY_TORSO, 0, Quality::Normal(NormalData::default()), vec![]);
    let armed = prepared
        .write_with_carried(&base, true, &encode_list(&[bow.clone(), arrows.clone(), plate]), 0, 100)
        .unwrap();
    let app = &armed[0x88..0xa8];
    for idx in [1, 2, 3, 4, 8, 9] {
        assert_eq!(app[idx], 3, "Full Plate Mail sets body part {idx} to hvy=3");
        assert_eq!(app[16 + idx], 0xff, "plain plate has no color on {idx}");
    }
    assert_ne!(app[6], 0xff, "Short Bow sets LH component 6");
    assert_eq!(app[0], 0xff, "no helm");
    assert_eq!(app[7], 0xff, "no shield");

    // 2. Swap Full Plate Mail (`ful`) -> socketed Quilted Armor (`qui`) with Chipped Emerald (`gcg`),
    //    starting from `armed` (so stale `hvy=3` bytes were in the input header!).
    let gem_qui = make_item(
        *b"qui ",
        BODY_TORSO,
        F_SOCKETED,
        Quality::Normal(NormalData::default()),
        vec![make_gem(*b"gcg ")],
    );
    // Derive expected color byte from installed armor.txt (`qui` Transform) + gems.bin (`gcg` transform).
    let armor_txt = Table::parse(
        "armor.txt",
        &archives.read(r"data\global\excel\armor.txt").unwrap().unwrap().bytes,
    );
    let qui_row = armor_txt.records().into_iter().find(|r| armor_txt.get(r, "code").trim() == "qui").unwrap();
    let qui_transform = armor_txt.int(qui_row, "Transform") as u8;
    let qui_parts: [(usize, u8); 6] = [
        (1, armor_txt.int(qui_row, "Torso") as u8 + 1),
        (2, armor_txt.int(qui_row, "Legs") as u8 + 1),
        (3, armor_txt.int(qui_row, "rArm") as u8 + 1),
        (4, armor_txt.int(qui_row, "lArm") as u8 + 1),
        (8, armor_txt.int(qui_row, "rSPad") as u8 + 1),
        (9, armor_txt.int(qui_row, "lSPad") as u8 + 1),
    ];
    let gems_txt = Table::parse(
        "gems.txt",
        &archives.read(r"data\global\excel\gems.txt").unwrap().unwrap().bytes,
    );
    let gcg_row = gems_txt.records().into_iter().find(|r| gems_txt.get(r, "code").trim() == "gcg").unwrap();
    let gcg_transform = gems_txt.int(gcg_row, "transform") as u8;
    let expected_gem_color = ((qui_transform << 5).wrapping_add(gcg_transform & 0x1f)).wrapping_add(1);

    let swapped = prepared
        .write_with_carried(&armed, true, &encode_list(&[bow.clone(), arrows.clone(), gem_qui]), 0, 200)
        .unwrap();
    let app2 = &swapped[0x88..0xa8];
    for (idx, expected_part) in qui_parts {
        assert_eq!(app2[idx], expected_part, "swapped Quilted Armor replaces stale hvy=3 on part {idx}");
        assert_eq!(app2[16 + idx], expected_gem_color, "Chipped Emerald colors Quilted Armor part {idx}");
    }
    assert_eq!(app2[6], app[6], "Short Bow gfx stays set");

    // 3. Unique armor (first uniqueitems.bin row with valid chrtransform >= 0 on a torso armor).
    let uniques_bin = archives.read(r"data\global\excel\uniqueitems.bin").unwrap().unwrap().bytes;
    let (_, unique_data) = crate::preset_resources::table_records(&uniques_bin, "uniqueitems.bin", 0x14C).unwrap();
    let (unique_idx, unique_code, unique_color) = unique_data
        .chunks_exact(0x14C)
        .enumerate()
        .find_map(|(idx, row)| {
            let color = row[0x38] as i8;
            let code: [u8; 4] = row[0x28..0x2C].try_into().unwrap();
            let code_str = String::from_utf8_lossy(&code).trim_end().to_owned();
            if color >= 0 && item_tables.item_is(&code_str, "tors") {
                let row_txt = armor_txt.records().into_iter().find(|r| armor_txt.get(r, "code").trim() == code_str)?;
                let tr = armor_txt.int(row_txt, "Transform") as u8;
                if matches!(tr, 1 | 2 | 5 | 6 | 7 | 8) {
                    return Some((idx as u32, code, ((tr << 5).wrapping_add((color as u8) & 0x1f)).wrapping_add(1)));
                }
            }
            None
        })
        .expect("installed uniqueitems.bin has a colored torso armor");
    let unique_armor = make_item(unique_code, BODY_TORSO, 0, Quality::Unique(unique_idx), vec![]);
    let with_unique = prepared
        .write_with_carried(&swapped, true, &encode_list(&[unique_armor]), 0, 250)
        .unwrap();
    for idx in [1, 2, 3, 4, 8, 9] {
        assert_eq!(with_unique[0x88 + 16 + idx], unique_color, "unique armor chrtransform on part {idx}");
    }
    assert_eq!(with_unique[0x88 + 6], 0xff, "removed bow is cleared");

    // 4. Unequip everything and save from `with_unique`: all 32 bytes must clear cleanly to 0xff!
    let unequipped = prepared
        .write_with_carried(&with_unique, true, &encode_list(&[]), 0, 300)
        .unwrap();
    assert_eq!(
        &unequipped[0x88..0xa8],
        &[0xff; 32],
        "unequipping all gear must clear stale prior armor/color bytes to 0xff"
    );
}

/// The installed character tables, when `D2_SERVER_TEST_DATA` names an installation.
fn installed_character_tables() -> Option<super::super::PreparedCharacterTables> {
    let data = std::env::var_os("D2_SERVER_TEST_DATA")?;
    let mut archives =
        crate::data_source::DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
    Some(super::super::PreparedCharacterTables::read(&mut archives).unwrap())
}

/// Every save of `D2_SERVER_TEST_SAVES`: the item sections encode back to the save bytes and
/// the loader reads the save.
#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and a directory of v96 saves in D2_SERVER_TEST_SAVES"]
fn test_saves_read_through_the_item_section_records() {
    use d2_items::item_codec::save_tables;
    use d2_save::item_save::item_section_params;

    let (Some(character), Some(saves)) =
        (installed_character_tables(), std::env::var_os("D2_SERVER_TEST_SAVES"))
    else {
        eprintln!("skipped: D2_SERVER_TEST_DATA and D2_SERVER_TEST_SAVES are not both set");
        return;
    };
    let validation = &character.validation;
    let tables = &validation.item_tables;
    let file_tables = validation.save_file_tables().unwrap();
    let mut paths: Vec<_> = std::fs::read_dir(&saves)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "d2s"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no .d2s in D2_SERVER_TEST_SAVES");
    for path in &paths {
        let name = path.display();
        let bytes = std::fs::read(path).unwrap();
        let pos = CountedCharacterSections::parse(&bytes, |id| validation.stat_schema.widths(id))
            .unwrap_or_else(|error| panic!("{name}: {error}"))
            .items_offset;
        let params = item_section_params(&bytes).unwrap();
        let records = read_item_section_records(&bytes, pos, &params, tables)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(records.layout.encode(&save_tables(tables)).unwrap(), &bytes[pos..], "{name}");
        let game = GameSaveFacts {
            expansion: params.expansion,
            ..GAME
        };
        PlayerSaveState::from_loaded(&bytes, &file_tables, &game)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
    }
}

/// The header-only save of a new character.
fn fresh_header(name: &str, class: u8, expansion: bool) -> Vec<u8> {
    let mut header = vec![0; HEADER_LEN];
    header[0..4].copy_from_slice(&SAVE_MAGIC.to_le_bytes());
    header[4..8].copy_from_slice(&SAVE_VERSION.to_le_bytes());
    header[0x14..0x14 + name.len()].copy_from_slice(name.as_bytes());
    header[0x24] = (STATUS_NEW_CHARACTER | if expansion { STATUS_EXPANSION } else { 0 }) as u8;
    header[0x28] = class;
    header[0x2b] = 1;
    seal(&mut header);
    header
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn guild_rank_is_restored_only_from_a_full_save() {
    use crate::{character::CharacterAdmission, save_transfer::UploadGameSpec};
    use std::num::NonZeroU32;

    let tables = installed_character_tables().expect("set D2_SERVER_TEST_DATA");
    let spec = UploadGameSpec {
        char_name: "Guild",
        expansion: true,
        hardcore: false,
        difficulty: 0,
        ladder: false,
        is_bnet: false,
    };
    let save_with_rank = |mut bytes: Vec<u8>| {
        bytes[0xcf] = 3;
        seal(&mut bytes);
        let mut admission = CharacterAdmission::from_network_save(&bytes, &spec, &tables)
            .unwrap()
            .expect("accepted character");
        admission.load_for_peer(NonZeroU32::new(1).unwrap()).unwrap();
        admission.network_save().unwrap().expect("saved character")
    };
    let first = save_with_rank(fresh_header(spec.char_name, 0, true));
    assert_eq!(first[0xcf], 0);
    let rejoined = save_with_rank(first);
    assert_eq!(rejoined[0xcf], 3);
}

/// New characters of the five classes of a classic game, and expansion characters beside
/// them: the first save holds the starter items in the game's item format, a classic save
/// ends after the corpse block, and the item-section records read the save whole and encode
/// it back byte for byte.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn new_classic_characters_read_through_the_item_section_records() {
    use crate::seed::streams::{FORCED_SEED_SENTINEL, GameRng, HostClock, UnitType};
    use d2_items::item_codec::save_tables;
    use d2_save::item_save::item_section_params;

    let character = installed_character_tables().expect("set D2_SERVER_TEST_DATA");
    let validation = &character.validation;
    let starter = validation.starter.as_ref().expect("the starter tables");
    let file_tables = validation.save_file_tables().unwrap();
    let cases = (0..5).map(|class| (class, false)).chain((0..7).map(|class| (class, true)));
    for (class, expansion) in cases {
        let what = format!("class {class}, expansion {expansion}");
        let fresh = fresh_header("Format", class, expansion);
        let mut rng = GameRng::create(FORCED_SEED_SENTINEL, &mut HostClock);
        let player = rng.create_unit(UnitType::Player);
        rng.link_player(player.guid);
        let state = super::super::new_character::create(
            super::super::new_character::NewCharacter {
                fresh: &fresh,
                tables: starter,
                items: &validation.item_tables,
            },
            &mut rng,
        )
        .unwrap_or_else(|error| panic!("{what}: {error}"));
        let map_seed = rng.map_seed();
        let game = GameSaveFacts {
            expansion,
            ladder: false,
            difficulty: 0,
            init_seed: Some(map_seed),
            new_character: true,
            active_states: Default::default(),
        };
        let bytes = state.write(&file_tables, &game, map_seed, 0).unwrap();

        let pos = CountedCharacterSections::parse(&bytes, |id| validation.stat_schema.widths(id))
            .unwrap()
            .items_offset;
        let params = item_section_params(&bytes).unwrap();
        assert_eq!(params.expansion, expansion, "{what}");
        let tables = &validation.item_tables;
        let records = read_item_section_records(&bytes, pos, &params, tables)
            .unwrap_or_else(|error| panic!("{what}: {error}"));
        assert_eq!(records.layout.encode(&save_tables(tables)).unwrap(), &bytes[pos..], "{what}");
        assert_eq!(records.layout.tail.is_some(), expansion, "{what}");
        assert!(records.layout.trailing.is_empty(), "{what}");
        assert_eq!(records.end, bytes.len(), "{what}");
        assert!(records.corpses.is_empty() && records.golem.is_none(), "{what}");
        let roots = &records.player.roots;
        assert!(!roots.is_empty(), "{what}: starter items");
        let format = if expansion { 0x65 } else { 2 };
        for record in roots.iter().flat_map(ItemRecordTree::records) {
            assert_eq!(record.item.format, format, "{what}: {}", record.item.code_str());
        }
        // The loader reads the first save as an ordinary one.
        let mut loaded = bytes.clone();
        loaded[0x24] &= !(STATUS_NEW_CHARACTER as u8);
        seal(&mut loaded);
        let game = GameSaveFacts { new_character: false, init_seed: None, ..game };
        let state = PlayerSaveState::from_loaded(&loaded, &file_tables, &game)
            .unwrap_or_else(|error| panic!("{what}: {error}"));
        assert_eq!(state.items.count() as usize, roots.len(), "{what}");
    }
}
