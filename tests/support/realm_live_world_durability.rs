//! `serve-character --live-world`: a walker in worn-out armour among Blood Moor monsters, over
//! TCP.
//!
//! The walker wears a quilted armour at durability 1 of 20 and stands at [4813, 4726] on game
//! seed 3 (the stand of `realm_live_world_aggro.rs`), where the Fallen pack closes in and hits
//! it. Every landed melee hit picks the armour (the only armour piece worn) and wears it at a
//! roll below 10 of the walker's seed; the first wear takes it to 0, which breaks it:
//! - an item stat update (0x3E, equipped) of the armour's durability stat (72) with value 0;
//! - the owner's 0x7D naming the walker and the armour with the broken flag (0x100) set.

use d2_items::item_codec::{Extended, NormalData, Quality};

use super::*;
use std::path::PathBuf;

const WORN_WALKER: CharacterFixture = CharacterFixture { name: "WornWalk", ..PRIMARY_CHARACTER };
const WORN_PEER: CharacterFixture = CharacterFixture { name: "WornPeer", ..SECONDARY_CHARACTER };
const WORN_SEED: u32 = 3;
const WORN_TOKEN: u16 = 1;
/// `ALPHA_STATS` with 800 stamina.
const WORN_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 800 << 8),
    (11, 800 << 8),
    (12, 1),
];
const WORN_STAND: [u16; 2] = [4813, 4726];
const LEG_BUDGET: u32 = 400;
const STAND_BUDGET: u32 = 1500;
const TORSO: u32 = 3;
const STAT_DURABILITY: u32 = 72;
const BROKEN: u32 = 0x100;

/// An equipped normal armour piece at `durability` of `max`.
fn armour(code: &[u8; 4], body_loc: u32, defense: i64, durability: i64, max: i64) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: MODE_EQUIP,
        ground: None,
        body_loc,
        x: 0,
        y: 0,
        page: 0,
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x1357_9bdf,
            ilvl: 3,
            quality: Quality::Normal(NormalData::default()),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: Some(defense),
            max_dur: Some(max),
            cur_dur: Some(durability),
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

/// Reads `count` bits, least significant first, from `bytes` at bit `at`.
fn bits(bytes: &[u8], at: &mut usize, count: usize) -> u32 {
    let mut value = 0;
    for k in 0..count {
        let bit = (bytes[(*at + k) / 8] >> ((*at + k) % 8)) & 1;
        value |= u32::from(bit) << k;
    }
    *at += count;
    value
}

/// A value of the item stat update: 8 bits after a clear bit, 16 after bits 1 and 0, 32 after
/// bits 1 and 1.
fn sized(bytes: &[u8], at: &mut usize) -> u32 {
    if bits(bytes, at, 1) == 0 {
        bits(bytes, at, 8)
    } else if bits(bytes, at, 1) == 0 {
        bits(bytes, at, 16)
    } else {
        bits(bytes, at, 32)
    }
}

/// The (guid, equipped, stat, value) of an item stat update (0x3E).
fn item_stat(frame: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let Ok(ServerMessage::ItemStats(message)) = ServerMessage::decode(frame) else { return None };
    let body = &message.data;
    let mut at = 0;
    let guid = sized(body, &mut at);
    let equipped = bits(body, &mut at, 1);
    let stat = bits(body, &mut at, 9);
    let value = sized(body, &mut at);
    Some((guid, equipped, stat, value))
}

/// The item state message (0x7D) of `frame`.
fn item_state(frame: &[u8]) -> Option<s2c::SetItemState> {
    match ServerMessage::decode(frame) {
        Ok(ServerMessage::SetItemState(message)) => Some(message),
        _ => None,
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn worn_out_armour_breaks_under_monster_hits() {
    let data = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let tables = item_tables(&data);
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join(format!("{}.d2s", WORN_WALKER.name));
    let worn = [armour(b"qui ", TORSO, 8, 1, 20)];
    fs::write(&save, with_npc_intros(live_save(WORN_WALKER, WORN_STATS, &worn, &tables), 0x14)).unwrap();
    let peer = dir.path().join(format!("{}.d2s", WORN_PEER.name));
    fs::write(&peer, live_save(WORN_PEER, ALPHA_STATS, &[], &tables)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--huffman", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&save)
        .arg("--peer-save")
        .arg(&peer)
        .args(["--game-hash", &GAME_HASH.to_string(), "--game-token", &WORN_TOKEN.to_string()])
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed", &WORN_SEED.to_string()])
        .stdin(Stdio::piped());
    let (_host, address) = Host::spawn(command);

    let socket = TcpStream::connect_timeout(&address, SOCKET_TIMEOUT).unwrap();
    socket.set_nodelay(true).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    socket.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let mut wire = Inbound::new(socket);
    let mut greeting = [0; 2];
    wire.read_exact(&mut greeting).unwrap();
    wire.apply_compression_info(&greeting, &mut Vec::new());
    let logon = GameLogon {
        game_hash: GAME_HASH,
        game_token: WORN_TOKEN,
        character_class: WORN_WALKER.class_id,
        locale: 0,
        character_name: WORN_WALKER.name,
    };
    wire.write_all(&logon.encode().unwrap()).unwrap();
    let mut seat = Seat::new(WORN_WALKER.name, wire);
    for _ in 0..3 {
        let frame = next_frame(&mut seat.wire).expect("the logon reply");
        seat.handle(&frame);
    }
    send_join_act(&mut seat.wire);
    until_ready(&mut [&mut seat]);
    let me = seat.guid.expect("own guid");
    let quilted = seat
        .owned
        .iter()
        .find(|(_, (code, _))| code == b"qui ")
        .map(|(&guid, _)| guid)
        .unwrap_or_else(|| panic!("the quilted armour is not carried: {}", seat.summary()));

    let stand = SERIES_START_TO_DEN.iter().position(|&leg| leg == WORN_STAND).expect("the stand is on the route");
    for &leg in &SERIES_START_TO_DEN[..=stand] {
        let target = cell(leg);
        let mut reached = false;
        for _ in 0..LEG_BUDGET {
            if seat.approach(target, 3) {
                reached = true;
                break;
            }
            exchange(&mut [&mut seat]);
        }
        assert!(reached, "leg {leg:?} not reached: {}", seat.summary());
    }
    let frames_from = seat.item_frames.len();
    let hits_from = seat.player_hits.len();
    let broken = |seat: &Seat| {
        seat.item_frames[frames_from..].iter().filter_map(|f| item_state(f)).any(|m| m.item_id == quilted && m.flag == BROKEN)
    };
    for _ in 0..STAND_BUDGET {
        if broken(&seat) || seat.dead() {
            break;
        }
        exchange(&mut [&mut seat]);
    }
    let hits = seat.player_hits.len() - hits_from;
    let frames = &seat.item_frames[frames_from..];
    eprintln!("[durability] {hits} hits while standing; item frames {:02x?}", frames.iter().map(|f| f[0]).collect::<Vec<_>>());
    assert!(hits > 0, "the walker was not hit: {}", seat.summary());
    let worn_out = frames.iter().any(|f| item_stat(f) == Some((quilted, 1, STAT_DURABILITY, 0)));
    let state = frames
        .iter()
        .filter_map(|f| item_state(f))
        .find(|m| m.item_id == quilted && m.flag == BROKEN)
        .unwrap_or_else(|| panic!("no 0x7D broke the armour after {hits} hits: {frames:02x?}: {}", seat.summary()));
    assert_eq!(state, s2c::SetItemState { unit_type: 0, unit_id: me, item_id: quilted, flag: BROKEN, set: BROKEN });
    assert!(worn_out, "no 0x3E durability 0 of the armour: {frames:02x?}");
    // No other item stat update of the armour: it was at 1, so the first wear broke it.
    let updates: Vec<_> = frames.iter().filter_map(|f| item_stat(f)).filter(|u| u.0 == quilted).collect();
    assert_eq!(updates, vec![(quilted, 1, STAT_DURABILITY, 0)]);
}
