//! `serve-character --live-world` over TCP: Akara's respec as the client sends it. The client shows
//! the row from the 0x28 NPC record (Den of Evil flag 0; the respec record without flag 0, with
//! flag 1 or in Hell), and on the confirmation's OK writes the interaction's 0x30
//! (`npc_menu::NpcCommand::Cancel`), then 0x38 action 0, the NPC GUID and item 0 (`c2s::NpcTrade`).
//! 1. Normal, Den of Evil granted and the respec reward pending: the 0x38 after the 0x30 clears
//!    the learned skills (0x21 at level 0) and resets the attributes to the class base with the
//!    stat and skill points refunded, plays sound 2 to its player only, and sends no 0x58, 0x2A or
//!    0x28. The next interaction's record has the respec granted (no row); another 0x38 does
//!    nothing. The peer has Den of Evil granted and the respec record clear: no row in Normal, and
//!    its 0x38 changes nothing.
//! 2. Hell, Den of Evil granted and the respec record clear: the row is offered, and the 0x38
//!    grants the respec and runs it. The peer without Den of Evil: no row, nothing happens.
//!
//! The interaction and reward checks use Akara's class (0x94) and menu 0.

use d2_gs::d2gs_messages::{ClientMessage, c2s};
use d2_gs::npc_menu::NpcCommand;
use d2_gs::quest_record::{QuestInfo, QuestRecord};

use super::npc_respec_cain::{AKARA, find_npc, greet, part, settle, until};
use super::*;

const HERO: CharacterFixture = CharacterFixture {
    name: "RespecHero",
    class_id: 1, // Sorceress
    strength: None,
    // Fire Bolt 3, Ice Bolt 2.
    ranks: &[(0, 3), (3, 2)],
};
const PEER: CharacterFixture = CharacterFixture {
    name: "RespecPeer",
    class_id: 3, // Paladin
    strength: None,
    ranks: &[],
};
const LEVEL: u32 = 12;
const SKILL_FIRE_BOLT: u16 = 36;
const SKILL_ICE_BOLT: u16 = 39;
/// Sorceress class base (strength, energy, dexterity, vitality: stats 0..=3).
const SORC_BASE: [u32; 4] = [10, 35, 25, 10];
/// Two points above the base in each attribute, 4 unspent stat points, 1 unspent skill point.
const HERO_STATS: &[(u32, u32)] = &[
    (0, 12),
    (1, 37),
    (2, 27),
    (3, 12),
    (4, 4),
    (5, 1),
    (6, 200 << 8),
    (7, 200 << 8),
    (8, 60 << 8),
    (9, 60 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
];
const PEER_STATS: &[(u32, u32)] = &[
    (0, 26),
    (1, 15),
    (2, 20),
    (3, 25),
    (6, 200 << 8),
    (7, 200 << 8),
    (8, 30 << 8),
    (9, 30 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
];
/// Save layout: the three quest banks, the title progression and the three act bytes.
const QUEST_BANKS: usize = 345;
const QUEST_BANK_STRIDE: usize = 96;
const QUEST_DEN: usize = 1;
const QUEST_RESPEC: usize = 41;
const TITLE_PROGRESSION: usize = 0x25;
const ACT_BYTES: usize = 0xa8;
const SOUND_RESPEC: u16 = 2;

fn save(character: CharacterFixture, stats: &[(u32, u32)], difficulty: u8, den: bool, respec_pending: bool, tables: &ItemSaveTables) -> Vec<u8> {
    let mut bytes = live_save(character, stats, &[], tables);
    bytes[0x2b] = LEVEL as u8;
    bytes[TITLE_PROGRESSION] = difficulty * 5;
    for d in 0..3 {
        bytes[ACT_BYTES + d] = 0x80;
    }
    let bank = QUEST_BANKS + usize::from(difficulty) * QUEST_BANK_STRIDE;
    if den {
        bytes[bank + 2 * QUEST_DEN] |= 1;
    }
    if respec_pending {
        bytes[bank + 2 * QUEST_RESPEC] |= 1 << 1;
    }
    finalize_character_save(&mut bytes);
    bytes
}

fn join(address: SocketAddr, character: CharacterFixture, difficulty: u8) -> Inbound<TcpStream> {
    let mut peer = connect(address, false);
    send_character_logon(&mut peer, character.name, character.class_id);
    assert_eq!(
        receive(&mut peer),
        ServerMessage::GameFlags(s2c::GameFlags {
            difficulty,
            arena_flags: 0x0010_0004 | (u32::from(difficulty) << 12),
            expansion: 1,
            ..Default::default()
        }),
    );
    assert!(matches!(receive(&mut peer), ServerMessage::GameLoading(_)));
    assert!(matches!(receive(&mut peer), ServerMessage::LoadSuccessful(_)));
    peer
}

fn logged(seat: &Seat) -> &[Vec<u8>] {
    seat.log.as_deref().expect("logging")
}

/// The last 0x28 NPC record of `npc` in the log.
fn npc_record(seat: &Seat, npc: u32) -> QuestRecord {
    logged(seat)
        .iter()
        .rev()
        .filter_map(|f| QuestInfo::parse(f))
        .find(|q| q.unit_type == 1 && q.unit_guid == npc)
        .expect("0x28 NPC record")
        .record
}

/// Whether the client shows Akara's respec row for this NPC record.
fn row_shown(record: &QuestRecord, hell: bool) -> bool {
    let flag = |quest: usize, flag| record.flag(quest as u8, flag) == Some(true);
    flag(QUEST_DEN, 0) && !flag(QUEST_RESPEC, 0) && (flag(QUEST_RESPEC, 1) || hell)
}

/// The confirmed respec: 0x38 action 0, the NPC GUID, item 0.
fn respec_command(npc: u32) -> Vec<u8> {
    ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id: npc, item_id: 0 }).encode()
}

/// The opcodes of the log from `from` without the exchange's 0x8F and the zero padding.
fn opcodes(seat: &Seat, from: usize) -> Vec<u8> {
    logged(seat)[from..].iter().map(|f| f[0]).filter(|&op| op != 0x8F && op != 0x00).collect()
}

fn attributes_after(seat: &Seat, from: usize, stat: u8) -> Option<u32> {
    seat.attributes[from..].iter().rev().find(|&&(id, _)| id == stat).map(|&(_, v)| v)
}

fn removed_skills(seat: &Seat, from: usize, guid: u32) -> BTreeSet<u16> {
    seat.skill_updates[from..]
        .iter()
        .filter(|&&(_, remove, g, _, level, _)| remove == 1 && g == guid && level == 0)
        .map(|&(_, _, _, skill, _, _)| skill)
        .collect()
}

/// One game: the hero's respec and the peer's refused one. Returns the hero's opcodes after its
/// 0x30 and 0x38.
fn respec_game(data: &std::ffi::OsStr, tables: &ItemSaveTables, difficulty: u8) -> Vec<u8> {
    let hell = difficulty == 2;
    let dir = tempfile::tempdir().unwrap();
    let hero_path = dir.path().join(format!("{}.d2s", HERO.name));
    let peer_path = dir.path().join(format!("{}.d2s", PEER.name));
    // Normal: the hero's respec is pending, the peer's record clear (Den of Evil granted).
    // Hell: both respec records clear; only the hero has Den of Evil granted.
    fs::write(&hero_path, save(HERO, HERO_STATS, difficulty, true, !hell, tables)).unwrap();
    fs::write(&peer_path, save(PEER, PEER_STATS, difficulty, !hell, false, tables)).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--difficulty"])
        .arg(difficulty.to_string())
        .arg("--data-dir")
        .arg(data)
        .arg("--save")
        .arg(&hero_path)
        .arg("--peer-save")
        .arg(&peer_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let mut hero = Seat::new(HERO.name, join(address, HERO, difficulty));
    send_join_act(&mut hero.wire);
    until_ready(&mut [&mut hero]);
    let mut peer = Seat::new(PEER.name, join(address, PEER, difficulty));
    send_join_act(&mut peer.wire);
    until_ready(&mut [&mut hero, &mut peer]);
    hero.log = Some(Vec::new());
    peer.log = Some(Vec::new());
    settle(&mut hero, &mut peer, 6);
    let hero_guid = hero.guid.expect("hero guid");
    let peer_guid = peer.guid.expect("peer guid");

    let akara = find_npc(&mut hero, &mut peer, AKARA);
    greet(&mut hero, &mut peer, akara);
    let record = npc_record(&hero, akara);
    assert_eq!(record.flag(QUEST_DEN as u8, 0), Some(true), "Den of Evil granted");
    assert_eq!(record.flag(QUEST_RESPEC as u8, 1), Some(!hell), "respec pending in Normal only");
    assert!(row_shown(&record, hell), "the row is shown");
    assert_eq!(row_shown(&record, false), !hell, "Normal needs the pending flag");
    let end = NpcCommand::Cancel { npc: akara };
    let respec = respec_command(akara);
    assert_eq!(respec, [0x38, 0, 0, 0, 0, akara as u8, (akara >> 8) as u8, (akara >> 16) as u8, (akara >> 24) as u8, 0, 0, 0, 0]);

    let (from_log, from_attr, from_skill) = (logged(&hero).len(), hero.attributes.len(), hero.skill_updates.len());
    let (peer_sounds, hero_sounds) = (peer.sounds.len(), hero.sounds.len());
    hero.send(&end.encode());
    hero.send(&respec);
    until(&mut hero, &mut peer, "respec sound", |s| s.sounds[hero_sounds..].contains(&(hero_guid, SOUND_RESPEC)));
    settle(&mut hero, &mut peer, 4);
    let sequence = opcodes(&hero, from_log);
    assert_eq!(removed_skills(&hero, from_skill, hero_guid), BTreeSet::from([SKILL_FIRE_BOLT, SKILL_ICE_BOLT]), "{sequence:02x?}");
    for (stat, base) in SORC_BASE.into_iter().enumerate() {
        assert_eq!(attributes_after(&hero, from_attr, stat as u8), Some(base), "stat {stat} to the class base");
    }
    assert_eq!(attributes_after(&hero, from_attr, 4), Some(4 + 8), "stat points refunded");
    assert_eq!(attributes_after(&hero, from_attr, 5), Some(1 + 5), "skill points refunded");
    assert!(!peer.sounds[peer_sounds..].contains(&(hero_guid, SOUND_RESPEC)), "the sound is the owner's");
    for op in [0x58, 0x2A, 0x28, 0x27] {
        assert!(!sequence.contains(&op), "no {op:#04x} after the respec: {sequence:02x?}");
    }

    // The next interaction's record: granted, no row; another 0x38 does nothing.
    greet(&mut hero, &mut peer, akara);
    let record = npc_record(&hero, akara);
    assert_eq!((record.flag(QUEST_RESPEC as u8, 0), record.flag(QUEST_RESPEC as u8, 1)), (Some(true), Some(false)));
    assert!(!row_shown(&record, true));
    let again = hero.sounds.len();
    hero.send(&NpcCommand::Cancel { npc: akara }.encode());
    hero.send(&respec_command(akara));
    settle(&mut hero, &mut peer, 4);
    assert!(!hero.sounds[again..].contains(&(hero_guid, SOUND_RESPEC)), "the respec is taken");

    // The peer: no row, and its 0x38 changes nothing.
    greet(&mut peer, &mut hero, akara);
    assert!(!row_shown(&npc_record(&peer, akara), hell));
    let (attrs, skills, sounds) = (peer.attributes.len(), peer.skill_updates.len(), peer.sounds.len());
    peer.send(&NpcCommand::Cancel { npc: akara }.encode());
    peer.send(&respec_command(akara));
    settle(&mut peer, &mut hero, 4);
    assert!(!peer.sounds[sounds..].contains(&(peer_guid, SOUND_RESPEC)), "no respec for the peer");
    assert!(removed_skills(&peer, skills, peer_guid).is_empty());
    assert!(peer.attributes[attrs..].iter().all(|&(id, _)| id > 5), "no attribute reset: {:?}", &peer.attributes[attrs..]);

    part(&mut hero, &mut peer, akara);
    leave(&mut peer);
    leave(&mut hero);
    stop(server, "respec live world");
    sequence
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_respec_menu_normal_and_hell() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    for difficulty in [0, 2] {
        let sequence = respec_game(&data, &tables, difficulty);
        eprintln!("respec difficulty {difficulty}: server opcodes after the 0x30 and 0x38: {sequence:02x?}");
    }
}
