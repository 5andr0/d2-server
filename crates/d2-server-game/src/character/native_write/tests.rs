use super::*;
use crate::character::save_file::{NpcIntroBanks, SavedHands, SkillBinding};
use d2_items::layout::d2r_item::{CompactBody, CompactCoded, D2rItem, StoredPos};
use d2_save::layout::{
    d2r_head::{HeaderLadder, LadderV104, QuestRecord, WaypointRecord},
    d2r_item_lists::{Demon, DemonSection, ExpansionTail, Record},
};
use d2_tables::{BaseColumns, StatColumns};

struct Tables;

impl SaveTables for Tables {
    fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
        (code == *b"hp1 ").then_some(BaseColumns::default())
    }

    fn stat(&self, id: u16) -> Option<StatColumns> {
        let (csv_bits, csv_param, val_shift) = match id {
            4 => (11, 0, 0),
            6 => (21, 0, 8),
            12 | 77 => (7, 0, 0),
            13 => (32, 0, 0),
            14 => (23, 0, 0),
            42 => (10, 3, 0),
            _ => return None,
        };
        Some(StatColumns { csv_bits, csv_param, val_shift, ..Default::default() })
    }
}

fn row(id: u16, param: u64, value: u64) -> CharStat {
    CharStat { id, param: Some(param), value: Some(value) }
}

fn baseline() -> D2rSave {
    let mut save = D2rSave::default();
    let h = &mut save.head.header;
    h.version = 105;
    h.class = 7;
    h.level = 8;
    h.stats = 16;
    h.skills = 30;
    h.status = 0x60;
    h.progression = 0xe3;
    h.weapon_switch = 0x4010;
    h.skill_keys.resize(16, Default::default());
    h.selected_skills.resize(4, Default::default());
    h.component = vec![0x21; 16];
    h.comp_color = vec![0x42; 16];
    h.town = vec![0x82, 0, 3];
    h.ladder = HeaderLadder::LadderV104(LadderV104 {
        save_times: vec![13; 6],
        experiences: vec![37; 6],
        game_version: 3,
        ..Default::default()
    });
    h.preview_items.resize(4, Default::default());
    h.preview_name = vec![0; 96];
    h.preview_name[..4].copy_from_slice(b"Test");
    h.reserved = 0x1234_5678;
    save.head.quests.version = 6;
    save.head.quests.size = 298;
    save.head.quests.records = vec![QuestRecord { words: vec![7; 48] }; 3];
    save.head.waypoints.unk_02 = 1;
    save.head.waypoints.size = 80;
    save.head.waypoints.records =
        vec![WaypointRecord { history: vec![0x102, 1, 0, 0, 0, 0, 0, 0], unk_18: 73, unk_1c: 98 }; 3];
    save.head.intro.size = 52;
    save.head.intro.quest_intro = vec![vec![0x51; 8]; 3];
    save.head.intro.npc_intro = vec![vec![0x52; 8]; 3];
    save.stats.stats = vec![
        row(42, 3, 40),
        row(13, 0, 20),
        row(6, 0, 0x1202),
        row(12, 0, 8),
        row(42, 0, 4),
        row(14, 0, 250),
        CharStat { id: STAT_END, ..Default::default() },
    ];
    save.stats.pad_bits = 0x0b;
    save.skills.ranks = vec![1; 30];
    save.items.player.count = 1;
    save.items.player.items.push(Record {
        item: D2rItem {
            flags: 0x20_0010,
            format_high: true,
            format: 2,
            stored: Some(StoredPos { page: 1, ..Default::default() }),
            compact: Some(CompactBody {
                coded: Some(CompactCoded { code: u32::from_le_bytes(*b"hp1 "), ..Default::default() }),
                stash_stack: Some(Default::default()),
                ..Default::default()
            }),
            ..Default::default()
        },
        socketed: Vec::new(),
    });
    save.items.tail = Some(ExpansionTail {
        demon: Some(DemonSection {
            section_version: 1,
            present: 1,
            padding: 0x43,
            demon: Some(Demon { record: vec![0x84; 90], stats_size: 4, stats: vec![b'g', b'f', 0xff, 0x81] }),
        }),
        ..Default::default()
    });
    save.items.trailing = vec![0x35, 0xad];
    D2rSave::parse_native(&save.encode_native(&Tables).unwrap(), &Tables).unwrap()
}

fn checkpoint(save: &D2rSave, live: &LiveSave) -> io::Result<Vec<u8>> {
    write_native(save, &LiveSave::default(), live, 1, &Tables)
}

#[test]
fn unchanged_native_save_is_byte_exact() {
    let save = baseline();
    let bytes = save.encode_native(&Tables).unwrap();
    let live = LiveSave { stats: vec![(4, 0)], ..Default::default() };
    assert_eq!(checkpoint(&save, &live).unwrap(), bytes);
}

#[test]
fn native_bound_demon_checkpoint_refuses_inconsistent_lengths() {
    let live = LiveSave { stats: vec![(6, 0x2345)], ..Default::default() };
    for (record_len, stats_size) in [(89, 4), (91, 4), (90, 3), (90, 5)] {
        let mut save = baseline();
        let section = save.items.tail.as_mut().unwrap().demon.as_mut().unwrap();
        let demon = section.demon.as_mut().unwrap();
        demon.record.resize(record_len, 0x84);
        demon.stats_size = stats_size;
        // A bad length must not consume trailing bytes or leave part of the demon there.
        assert_eq!(checkpoint(&save, &live).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}

#[test]
fn stat_edits_keep_layers_order_padding_fractional_life_and_unsigned_xp() {
    let save = baseline();
    let live = LiveSave {
        stats: vec![(6, 0x2345), (42, 71), (14, 0), (12, 90), (13, 3_000_000_000u32 as i32), (77, 9)],
        skills: Some((0..30).collect()),
        ..Default::default()
    };
    let bytes = checkpoint(&save, &live).unwrap();
    let read = D2rSave::parse_native(&bytes, &Tables).unwrap();
    assert_eq!(
        read.stats.stats,
        [
            row(42, 3, 40),
            row(13, 0, 3_000_000_000),
            row(6, 0, 0x2345),
            row(12, 0, 90),
            row(42, 0, 71),
            row(14, 0, 0),
            row(77, 0, 9),
            CharStat { id: STAT_END, ..Default::default() },
        ]
    );
    assert_eq!(read.level(), 90);
    assert_eq!(read.stats.pad_bits, save.stats.pad_bits);
    assert_eq!(read.skills.ranks, live.skills.unwrap());
    assert_eq!(read.items, save.items);
    assert_eq!(read.head.header.size, save.head.header.size + 2);
    assert_eq!(save.level(), 8);
}

#[test]
fn checkpoint_updates_only_owned_bits_and_current_banks() {
    let save = baseline();
    let mut keys = [0; 64];
    keys[..4].copy_from_slice(&[0x34, 0x92, 1, 0]);
    keys[60..].copy_from_slice(&[0xff, 0xff, 0, 0]);
    let hand = |skill, item| SkillBinding { skill, left: false, item };
    let words = [0x102, 3, 4, 5, 6, 7, 8, 0xabcd];
    let live = LiveSave {
        quests: Some((1, [0x4321; 48])),
        waypoints: Some((1, words)),
        intro: Some(NpcIntroBanks { difficulty: 1, spoken: 0x1234, intro2: 1 << 63 }),
        progression: 6,
        died: true,
        act: Some(4),
        init_seed: Some(0x8910_7654),
        hands: Some(SavedHands {
            swapped: true,
            selections: [hand(0, None), hand(300, Some(1)), SkillBinding::UNASSIGNED, hand(500, None)],
        }),
        hotkeys: Some(keys),
        ..Default::default()
    };
    let read = D2rSave::parse_native(&checkpoint(&save, &live).unwrap(), &Tables).unwrap();
    let h = &read.head.header;
    assert_eq!((h.status, h.progression, h.weapon_switch), (0x68, 0xe6, 0x4011));
    assert_eq!(h.map_seed, 0x8910_7654);
    assert_eq!(h.town, [2, 0x84, 3]);
    assert_eq!((h.skill_keys[0].skill, h.skill_keys[0].key), (0x9234, 1));
    assert_eq!(h.skill_keys[15].skill, 0xffff);
    assert_eq!(
        h.selected_skills.iter().map(|s| (s.skill, s.item_index)).collect::<Vec<_>>(),
        [(0, 0), (300, 1), (0xffff, 0), (500, 0)]
    );
    assert_eq!(h.reserved, save.head.header.reserved);
    assert_eq!(h.ladder, save.head.header.ladder);
    assert_eq!(read.head.quests.records[1].words, [0x4321; 48]);
    assert_eq!(read.head.waypoints.records[1].history, words);
    assert_eq!(read.head.waypoints.records[1].unk_18, 73);
    assert_eq!(read.head.waypoints.records[1].unk_1c, 98);
    assert_eq!(read.head.intro.quest_intro[1], 0x1234u64.to_le_bytes());
    assert_eq!(read.head.intro.npc_intro[1], (1u64 << 63).to_le_bytes());
    for i in [0, 2] {
        assert_eq!(read.head.quests.records[i], save.head.quests.records[i]);
        assert_eq!(read.head.waypoints.records[i], save.head.waypoints.records[i]);
        assert_eq!(read.head.intro.quest_intro[i], save.head.intro.quest_intro[i]);
        assert_eq!(read.head.intro.npc_intro[i], save.head.intro.npc_intro[i]);
    }
    assert_eq!(read.items, save.items);
    assert_eq!(read.stats, save.stats);
}

#[test]
fn refuses_lossy_changes_and_ambiguous_records() {
    let mut save = baseline();
    let idle = LiveSave::default();
    assert!(write_native(&save, &idle, &idle, 3, &Tables).is_err());
    for stats in [
        vec![(6, -1)],
        vec![(6, 1 << 21)],
        vec![(12, 0)],
        vec![(42, 1), (42, 3)],
        vec![(511, 1)],
        vec![(65542, 1)],
        vec![(78, 1)],
        // Adding a 20-bit record would discard the nonzero padding.
        vec![(4, 1)],
    ] {
        let live = LiveSave { stats, ..Default::default() };
        assert_eq!(checkpoint(&save, &live).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
    let mut keys = [0; 64];
    keys[2] = 2;
    for live in [
        LiveSave { skills: Some(vec![1; 29]), ..Default::default() },
        LiveSave { act: Some(5), ..Default::default() },
        LiveSave { progression: 32, ..Default::default() },
        LiveSave { quests: Some((0, [0; 48])), ..Default::default() },
        LiveSave { waypoints: Some((1, [0; 8])), ..Default::default() },
        LiveSave { intro: Some(NpcIntroBanks::default()), ..Default::default() },
        LiveSave { hotkeys: Some(keys), ..Default::default() },
    ] {
        assert!(checkpoint(&save, &live).is_err());
    }
    save.stats.stats.insert(0, row(42, 0, 8));
    assert!(checkpoint(&save, &idle).is_err());
    save.stats.stats.remove(0);
    save.stats.stats.pop();
    assert!(checkpoint(&save, &idle).is_err());
}

#[test]
fn native_binding_indices_follow_the_emitted_arm_order_on_rejoin() {
    use crate::item::skill_select::{Hand, Hands};

    let mut save = baseline();
    let template = save.items.player.items[0].clone();
    // Number only carried roots. A switched arm between the active arms
    // keeps its position whether the original or the reordered list wins.
    save.items.player.items = [
        (item_mode::EQUIPMENT, 5),
        (item_mode::CURSOR, 0),
        (item_mode::EQUIPMENT, 11),
        (item_mode::EQUIPMENT, 4),
    ]
    .map(|(mode, body_loc)| {
        let mut root = template.clone();
        root.item.mode = mode;
        root.item.stored = Some(StoredPos { body_loc, ..Default::default() });
        root
    })
    .to_vec();
    save.items.player.count = 4;
    let hands = Hands {
        left: Hand { skill: 36, owner: 40 },
        right: Hand { skill: 37, owner: 50 },
        switch_left: Hand { skill: 38, owner: 110 },
        switch_right: Hand { skill: 39, owner: 40 },
        weapon_swapped: true,
        ..Default::default()
    };
    let mut keys = [0; 64];
    keys[..12].copy_from_slice(&[36, 0x80, 1, 0, 37, 0, 3, 0, 38, 0, 2, 0]);
    let live = LiveSave {
        hands: Some(SavedHands::capture(&hands, &[40, 110, 50])),
        native_first_arm: Some(4),
        hotkeys: Some(keys),
        ..Default::default()
    };
    for (owners, expected) in [([501, 111, 401], [3, 1, 2]), ([401, 111, 501], [1, 3, 2])] {
        let read = D2rSave::parse_native(&checkpoint(&save, &live).unwrap(), &Tables).unwrap();
        let header = &read.head.header;
        assert_eq!(header.weapon_switch, 0x4011);
        assert_eq!(header.skill_keys[..3].iter().map(|k| k.key).collect::<Vec<_>>(), expected);
        let restored = SavedHands::from_selections(true, std::array::from_fn(|i| {
            let slot = &header.selected_skills[i];
            (slot.skill, slot.item_index)
        })).resolve(&owners);
        assert_eq!([restored.left_data, restored.right_data, restored.switch_left, restored.switch_right]
            .map(|hand| (hand.skill, hand.owner)), [(36, 401), (37, 501), (38, 111), (39, 401)]);
        save.items.player.items.swap(0, 3);
    }
}

#[test]
fn hand_indices_exclude_the_cursor_and_skill_ids_cannot_wrap() {
    let mut save = baseline();
    save.items.player.items[0].item.mode = item_mode::CURSOR;
    for (skill, item) in [(300, Some(1)), (65535, None), (65536, None), (-2, None)] {
        let binding = SkillBinding { skill, left: false, item };
        let live =
            LiveSave { hands: Some(SavedHands { swapped: false, selections: [binding; 4] }), ..Default::default() };
        assert!(checkpoint(&save, &live).is_err());
    }
}

#[test]
fn bound_demon_write_updates_clears_and_preserves_across_editions() {
    use crate::monster::live::combat::bound_demon::{BoundDemonOrigin, BoundDemonSave, DEMON_TYPE_STANDARD};

    struct DemonTables;
    impl SaveTables for DemonTables {
        fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
            Tables.base(code)
        }
        fn stat(&self, id: u16) -> Option<StatColumns> {
            match id {
                7 | 351 => Some(StatColumns { csv_bits: 32, ..Default::default() }),
                _ => Tables.stat(id),
            }
        }
    }

    let sample_demon = BoundDemonSave {
        demon_type: DEMON_TYPE_STANDARD,
        class_id: 20,
        name_seed: 0x4567,
        mon_flags: 0x08,
        origin: BoundDemonOrigin { num_stats: 16, difficulty: 1, game_version: 3, game_type: 3, level_id: 2, monster_level: 25, player_count: 1, ..Default::default() },
        components: [0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        mon_umod: [5, 6, 27, 30, 0, 0, 0, 0, 0],
        stats: vec![(6, 0, 120 << 8), (7, 0, 200 << 8), (12, 0, 25), (13, 0, 5000), (351, 0, 14)],
    };

    let base = baseline();
    let written = write_native(&base, &LiveSave::default(), &LiveSave { bound_demon: Some(Some(sample_demon.clone())), ..Default::default() }, 1, &DemonTables).unwrap();
    let parsed = D2rSave::parse_native(&written, &DemonTables).unwrap();
    let section = parsed.items.tail.as_ref().unwrap().demon.as_ref().unwrap();
    assert_eq!((section.section_version, section.present), (1, 1));
    let decoded = BoundDemonSave::from_d2s(section.demon.as_ref().unwrap(), &DemonTables).unwrap();
    assert_eq!(decoded, sample_demon);

    // Partial/offline LiveSave (bound_demon: None) preserves the saved DemonSection verbatim.
    let kept = write_native(&parsed, &LiveSave::default(), &LiveSave { stats: vec![(4, 0)], ..Default::default() }, 1, &DemonTables).unwrap();
    assert_eq!(kept, written);

    // Authoritative empty snapshot (bound_demon: Some(None)) clears DemonSection.
    let cleared = write_native(&parsed, &LiveSave::default(), &LiveSave { bound_demon: Some(None), ..Default::default() }, 1, &DemonTables).unwrap();
    let parsed_cleared = D2rSave::parse_native(&cleared, &DemonTables).unwrap();
    let cleared_sec = parsed_cleared.items.tail.as_ref().unwrap().demon.as_ref().unwrap();
    assert_eq!((cleared_sec.section_version, cleared_sec.present, &cleared_sec.demon), (1, 0, &None));

    // Non-Warlock / Edition-2 saves remain untouched on Some(None) and refuse Some(Some(_)).
    let mut ed2 = unencoded_baseline();
    ed2.head.header.class = 1;
    ed2.head.header.ladder = HeaderLadder::LadderV104(LadderV104 {
        save_times: vec![13; 6],
        experiences: vec![37; 6],
        game_version: 2,
        ..Default::default()
    });
    ed2.items.tail.as_mut().unwrap().demon = None;
    let ed2_bytes = ed2.encode_native(&Tables).unwrap();
    let ed2 = D2rSave::parse_native(&ed2_bytes, &Tables).unwrap();
    assert_eq!(
        write_native(&ed2, &LiveSave::default(), &LiveSave { bound_demon: Some(None), ..Default::default() }, 1, &Tables).unwrap(),
        ed2_bytes
    );
    assert_eq!(
        write_native(&ed2, &LiveSave::default(), &LiveSave { bound_demon: Some(Some(sample_demon)), ..Default::default() }, 1, &Tables)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}
