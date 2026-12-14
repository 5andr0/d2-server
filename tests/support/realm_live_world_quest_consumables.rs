//! Restore a socketed axe with a Chipped Ruby, wait for equipped armor to
//! regenerate durability (0x3E) and equip a ring that grants Shout (0x21).
//! Drop and pick up Wirt's Leg before checking consumable effects on disk.
//!
//! The Book of Skill adds one point, the Potion of Life adds 20 maximum life
//! and the Scroll of Resistance adds 10 to each resistance. The Token of
//! Absolution resets stats and skills without spending Akara's respec reward.

use d2_items::item_codec::{Extended, MODE_SOCKETED, NormalData, Quality, Stat as SavedStat};
use d2_save::save_sections::CountedCharacterSections;

use super::*;

const HERO: CharacterFixture = CharacterFixture {
    name: "QuestHero",
    class_id: 1, // Sorceress
    strength: None,
    // Ice Bolt (skill 39) starts at rank 1 in class slot 3 to check the token reset.
    ranks: &[(3, 1)],
};
const WATCHER: CharacterFixture = CharacterFixture {
    name: "QuestWatch",
    ..SECONDARY_CHARACTER
};
const LEVEL: u32 = 12;
/// Sorceress base stats from charstats.bin: str 10, int 35, dex 25, vit 10; life/vit 4 (1.0).
const SORC_STR_BASE: u32 = 10;
const SORC_INT_BASE: u32 = 35;
const SORC_DEX_BASE: u32 = 25;
const SORC_VIT_BASE: u32 = 10;
const INIT_MAX_LIFE: u32 = 200 << 8;
const INIT_NEWSKILLS: u32 = 2;
const INIT_STATPTS: u32 = 5;

const HERO_STATS: &[(u32, u32)] = &[
    (0, SORC_STR_BASE + 2),
    (1, SORC_INT_BASE + 2),
    (2, SORC_DEX_BASE + 2),
    (3, SORC_VIT_BASE + 2),
    (4, INIT_STATPTS),
    (5, INIT_NEWSKILLS),
    (6, 100 << 8),
    (7, INIT_MAX_LIFE),
    (8, 60 << 8),
    (9, 60 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
    (14, 1_000),
];

const QUEST_RECORD: usize = 345;
const QUEST_RADAMENTS_LAIR: usize = 9;
const QUEST_THE_GOLDEN_BIRD: usize = 20;
const QUEST_PRISON_OF_ICE: usize = 37;
const QUEST_RESPEC: usize = 41;

const TORSO: u8 = 3;
const RIGHT_ARM: u8 = 4;
const RIGHT_RING: u8 = 6;
const F_SOCKETED: u32 = 1 << 11;

const SKILL_ICE_BOLT: u16 = 39;
const SKILL_SHOUT: u16 = 138;
const SOUND_RESPEC: u16 = 2;
const ACTION_REMOVE_FROM_CONTAINER: u8 = 0x05;
const STEP_BUDGET: u32 = 260;

fn packet_u32s(opcode: u8, words: &[u32]) -> Vec<u8> {
    let mut p = Vec::with_capacity(1 + words.len() * 4);
    p.push(opcode);
    for &w in words {
        p.extend_from_slice(&w.to_le_bytes());
    }
    p
}

fn compact_item(code: &[u8; 4], mode: u32, x: u32, y: u32) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | F_COMPACT,
        format: 101,
        mode,
        ground: None,
        body_loc: 0,
        x,
        y,
        page: if mode == MODE_STORED { 1 } else { 0 },
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    }
}

fn extended_item(
    code: &[u8; 4],
    body_loc: Option<u8>,
    x: u32,
    y: u32,
    quality: Quality,
    defense: Option<i64>,
    dur: Option<(i64, i64)>,
    sockets: Option<u32>,
    stats: Vec<SavedStat>,
    socketed: Vec<Item>,
    seed: u32,
) -> Item {
    let mut flags = F_IDENTIFIED | F_JUSTSAVED;
    if sockets.is_some() {
        flags |= F_SOCKETED;
    }
    Item {
        flags,
        format: 101,
        mode: if body_loc.is_some() { MODE_EQUIP } else { MODE_STORED },
        ground: None,
        body_loc: body_loc.map_or(0, u32::from),
        x: if body_loc.is_some() { 0 } else { x },
        y: if body_loc.is_some() { 0 } else { y },
        page: if body_loc.is_some() { 0 } else { 1 },
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: socketed.len() as u32,
            seed,
            ilvl: 10,
            quality,
            gfx: matches!(code, b"rin " | b"amu ").then_some(0),
            auto_affix: None,
            runeword: None,
            defense,
            max_dur: dur.map(|(_, m)| m),
            cur_dur: dur.map(|(c, _)| c),
            gold: None,
            quantity: None,
            sockets,
            set_mask: None,
            lists: vec![stats],
        }),
        socketed,
    }
}

fn until(seat: &mut Seat, what: &str, mut done: impl FnMut(&Seat) -> bool) {
    for _ in 0..STEP_BUDGET {
        if done(seat) {
            return;
        }
        exchange(&mut [&mut *seat]);
    }
    panic!(
        "{what}: attrs={:?}, skills={:?}, sounds={:?}, item_frames={:?}, owned={:?}, ground={:?}: {}",
        seat.attributes,
        seat.skill_updates,
        seat.sounds,
        seat.item_frames.iter().map(|f| f[0]).collect::<Vec<_>>(),
        seat.owned,
        seat.ground,
        seat.summary()
    );
}

fn owned_guid(seat: &Seat, code: &[u8; 4]) -> u32 {
    seat.owned
        .iter()
        .find(|(_, (c, _))| c == code)
        .map(|(&g, _)| g)
        .unwrap_or_else(|| panic!("missing carried {}: {}", String::from_utf8_lossy(code), seat.summary()))
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_save_fillers_quest_consumables_replenish_and_0x21() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let hero_path = dir.path().join("QuestHero.d2s");
    let watcher_path = dir.path().join("QuestWatch.d2s");

    // 1. Equipped 1-socket Hand Axe (`hax `) containing Chipped Ruby (`gcr `).
    let socketed_axe = extended_item(
        b"hax ",
        Some(RIGHT_ARM),
        0,
        0,
        Quality::Normal(NormalData::default()),
        None,
        Some((28, 28)),
        Some(1),
        Vec::new(),
        vec![compact_item(b"gcr ", MODE_SOCKETED, 0, 0)],
        0x1111_0001,
    );
    // 2. Equipped Quilted Armor (`qui `) at 18/20 durability with `item_replenish_durability` = 50
    //    (initial timer: 2500 / 50 + 1 = 51 frames -> emits 0x3E over TCP).
    let regen_armor = extended_item(
        b"qui ",
        Some(TORSO),
        0,
        0,
        Quality::Magic { prefix: 0, suffix: 0 },
        Some(11),
        Some((18, 20)),
        None,
        vec![SavedStat { id: 252, param: 0, value: 50 }],
        Vec::new(),
        0x1111_0002,
    );
    // 3. Stored magic ring (`rin `) granting +1 Shout (`item_nonclassskill` id 97, param 138).
    let oskill_ring = extended_item(
        b"rin ",
        None,
        0,
        0,
        Quality::Magic { prefix: 0, suffix: 0 },
        None,
        None,
        None,
        vec![SavedStat { id: 97, param: u32::from(SKILL_SHOUT), value: 1 }],
        Vec::new(),
        0x1111_0003,
    );
    // 4. Quest consumables: `ass ` (2x2), `xyz ` (1x1), `tr2 ` (2x2), `toa ` (1x1), and `leg ` (1x3).
    let items = [
        oskill_ring,
        compact_item(b"ass ", MODE_STORED, 1, 0),
        compact_item(b"xyz ", MODE_STORED, 3, 0),
        compact_item(b"tr2 ", MODE_STORED, 4, 0),
        compact_item(b"toa ", MODE_STORED, 6, 0),
        extended_item(
            b"leg ",
            None,
            8,
            0,
            Quality::Normal(NormalData::default()),
            None,
            Some((66, 66)),
            None,
            Vec::new(),
            Vec::new(),
            0x1111_0004,
        ),
        regen_armor,
        socketed_axe,
    ];

    let mut save_bytes = live_save(HERO, HERO_STATS, &items, &tables);
    save_bytes[0x2b] = LEVEL as u8;
    // Set quest gates for Book of Skill (`ass `), Potion of Life (`xyz `), and Scroll of Resistance (`tr2 `).
    // Keep quest 41 clear to verify the token leaves Akara's respec unchanged.
    let set_qword = |buf: &mut [u8], quest: usize, val: u16| {
        let off = QUEST_RECORD + 2 * quest;
        buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
    };
    set_qword(&mut save_bytes, QUEST_RADAMENTS_LAIR, 1 << 5);
    set_qword(&mut save_bytes, QUEST_THE_GOLDEN_BIRD, 1 << 5);
    set_qword(&mut save_bytes, QUEST_PRISON_OF_ICE, 1 << 8);
    set_qword(&mut save_bytes, QUEST_RESPEC, 0);
    finalize_character_save(&mut save_bytes);
    fs::write(&hero_path, save_bytes).unwrap();
    fs::write(&watcher_path, live_save(WATCHER, ALPHA_STATS, &[], &tables)).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&hero_path)
        .arg("--peer-save")
        .arg(&watcher_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);

    let mut hero = Seat::new(HERO.name, ready_saved_character(address, false, false, HERO));
    send_join_act(&mut hero.wire);
    until(&mut hero, "hero enters game with carried items", |s| {
        s.ready && s.guid.is_some() && s.owned.len() >= 8
    });
    let player_guid = hero.guid.expect("player guid");
    assert!(hero.owned.values().any(|(c, m)| c == b"hax " && *m == ItemMode::Equip), "socketed axe restored equipped");

    // Phase 1 waits about 51 frames for a durability update (0x3E).
    until(&mut hero, "0x3E durability replenish packet from equipped armor", |s| {
        s.item_frames.iter().any(|f| f[0] == 0x3E)
    });

    // Phase 2 equips the ring on the right hand and checks the skill update (0x21).
    let ring_guid = owned_guid(&hero, b"rin ");
    let before_skills = hero.skill_updates.len();
    hero.send(&packet_u32s(0x19, &[ring_guid]));
    until(&mut hero, "0x19 pick ring to cursor", |s| {
        s.item_messages.iter().any(|f| f[0] == 0x9D && f[1] == ACTION_REMOVE_FROM_CONTAINER && u32::from_le_bytes(f[4..8].try_into().unwrap()) == ring_guid)
    });
    hero.send(&packet_u32s(0x1A, &[ring_guid, u32::from(RIGHT_RING)]));
    until(&mut hero, "0x21 SETSKILLLEVEL for newly granted oskill Shout (138)", |s| {
        s.skill_updates[before_skills..]
            .iter()
            .any(|&(ut, rm, gid, sk, base, bonus)| ut == 0 && rm == 0 && gid == player_guid && sk == SKILL_SHOUT && base == 0 && bonus == 1)
    });

    // Phase 3: Quest item drop & pickup (`0x19` -> `0x17` -> `0x16`).
    let leg_guid = owned_guid(&hero, b"leg ");
    hero.send(&packet_u32s(0x19, &[leg_guid]));
    until(&mut hero, "0x19 pick Wirt's Leg to cursor", |s| {
        s.item_messages.iter().any(|f| f[0] == 0x9D && f[1] == ACTION_REMOVE_FROM_CONTAINER && u32::from_le_bytes(f[4..8].try_into().unwrap()) == leg_guid)
    });
    hero.send(&packet_u32s(0x17, &[leg_guid]));
    until(&mut hero, "0x17 drop Wirt's Leg onto ground", |s| s.ground.contains_key(&leg_guid));
    hero.send(&packet_u32s(0x16, &[UNIT_ITEM, leg_guid, 0]));
    until(&mut hero, "0x16 pick Wirt's Leg back up", |s| s.owned.contains_key(&leg_guid) && !s.ground.contains_key(&leg_guid));

    // Phase 4 uses the four quest consumables with 0x20.
    let pos = hero.position().unwrap_or([0, 0]);
    let use_cmd = |guid: u32| packet_u32s(0x20, &[guid, pos[0] as u32, pos[1] as u32]);

    // 4a. Book of Skill (`ass `): +1 newskills (2 -> 3).
    let ass_guid = owned_guid(&hero, b"ass ");
    let before_attrs = hero.attributes.len();
    hero.send(&use_cmd(ass_guid));
    until(&mut hero, "ass Book of Skill +1 newskills", |s| {
        s.attributes[before_attrs..].iter().any(|&(id, v)| id == 5 && v == INIT_NEWSKILLS + 1)
    });

    // 4b. Potion of Life (`xyz `): +20 maxhp (`200 << 8` -> `220 << 8`).
    let xyz_guid = owned_guid(&hero, b"xyz ");
    let before_attrs = hero.attributes.len();
    hero.send(&use_cmd(xyz_guid));
    until(&mut hero, "xyz Potion of Life +20 maxhp", |s| {
        s.attributes[before_attrs..].iter().any(|&(id, v)| id == 7 && v == INIT_MAX_LIFE + (20 << 8))
    });

    // 4c. Scroll of Resistance (`tr2 `): 4x `0x1D` resist +10 (`0x27, 0x29, 0x2B, 0x2D`).
    let tr2_guid = owned_guid(&hero, b"tr2 ");
    let before_attrs = hero.attributes.len();
    hero.send(&use_cmd(tr2_guid));
    until(&mut hero, "tr2 Scroll of Resistance 4x +10 res", |s| {
        [0x27u8, 0x29, 0x2B, 0x2D]
            .iter()
            .all(|&st| s.attributes[before_attrs..].iter().any(|&(id, v)| id == st && v == 10))
    });

    // The token removes Ice Bolt (0x21), resets stats and plays sound 2.
    let toa_guid = owned_guid(&hero, b"toa ");
    let before_skills = hero.skill_updates.len();
    let before_sounds = hero.sounds.len();
    hero.send(&use_cmd(toa_guid));
    until(&mut hero, "toa Token of Absolution respec packets", |s| {
        s.sounds[before_sounds..].iter().any(|&(gid, snd)| gid == player_guid && snd == SOUND_RESPEC)
            && s.skill_updates[before_skills..]
                .iter()
                .any(|&(ut, rm, gid, sk, base, _)| ut == 0 && rm == 1 && gid == player_guid && sk == SKILL_ICE_BOLT && base == 0)
    });

    // Clean disconnect so `LiveWorld` writes the persisted `.d2s` save.
    leave(&mut hero);
    stop(server, "quest_consumables live world");

    // Phase 5: Inspect persisted `.d2s` on disk.
    let persisted = fs::read(&hero_path).expect("read persisted save");
    let qword = |quest: usize| -> u16 {
        let off = QUEST_RECORD + 2 * quest;
        u16::from_le_bytes([persisted[off], persisted[off + 1]])
    };
    assert_eq!(qword(QUEST_RADAMENTS_LAIR) & (1 << 5), 0, "RADAMENTS_LAIR bit 5 cleared in .d2s");
    assert_eq!(qword(QUEST_THE_GOLDEN_BIRD) & (1 << 5), 0, "THE_GOLDEN_BIRD bit 5 cleared in .d2s");
    assert_ne!(qword(QUEST_PRISON_OF_ICE) & (1 << 7), 0, "PRISON_OF_ICE bit 7 set in .d2s");
    assert_eq!(qword(QUEST_RESPEC), 0, "Token of Absolution must NOT set Akara's QUEST_RESPEC bit");

    let sections = CountedCharacterSections::parse(&persisted, make_save_file_rules::vanilla_stat_width)
        .expect("parse persisted sections");
    let stat_val = |id: u32| sections.stats.iter().find(|s| s.param == 0 && s.id == id).map(|s| s.value);
    assert_eq!(stat_val(0), Some(SORC_STR_BASE), "str reset to Sorceress base");
    assert_eq!(stat_val(1), Some(SORC_INT_BASE), "int reset to Sorceress base");
    assert_eq!(stat_val(2), Some(SORC_DEX_BASE), "dex reset to Sorceress base");
    assert_eq!(stat_val(3), Some(SORC_VIT_BASE), "vit reset to Sorceress base");
    // Initial 5 + 8 refunded from (+2 str/int/dex/vit) = 13.
    assert_eq!(stat_val(4), Some(INIT_STATPTS + 8), "statpts refunded by toa respec");
    // Initial 2 + 1 from Book of Skill + 1 refunded from Ice Bolt = 4.
    assert_eq!(stat_val(5), Some(INIT_NEWSKILLS + 2), "newskills includes Book of Skill + respec refund");
    // Initial 200<<8 + 20<<8 from Potion of Life - 4<<8 from 2 refunded vit points (Sorceress 2 life/vit) = 216<<8.
    assert_eq!(stat_val(7), Some(INIT_MAX_LIFE + (20 << 8) - (4 << 8)), "maxhp preserves Potion of Life bonus across respec");
    // Ice Bolt (class skill index 3) cleared to 0 in persisted skills section.
    assert_eq!(sections.skill_ranks[3], 0, "Ice Bolt rank cleared to 0 in persisted .d2s");

    let mut at = sections.items_offset;
    let saved_items = read_item_list(&persisted, &mut at, &tables).expect("decode persisted items");
    for consumed in [b"ass ", b"xyz ", b"tr2 ", b"toa "] {
        assert!(
            !saved_items.iter().any(|i| &i.code == consumed),
            "consumed quest item {} must not remain in persisted .d2s",
            String::from_utf8_lossy(consumed)
        );
    }
    assert!(saved_items.iter().any(|i| &i.code == b"leg "), "picked-up Wirt's Leg persisted");
    assert!(
        saved_items.iter().any(|i| &i.code == b"hax " && i.socketed.len() == 1 && &i.socketed[0].code == b"gcr "),
        "socketed axe with Chipped Ruby persisted"
    );
}
