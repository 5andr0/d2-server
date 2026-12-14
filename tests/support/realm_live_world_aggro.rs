//! On seed 3 the walker stops at [4813, 4726] beside a Fallen pack. Rooms
//! bordering the encampment have flag 0x800000 and no monsters, so the walk
//! must reach beyond them. Log each frame until monsters approach and hit.
//!
//! Fallen and Quill Rats look for a visible player outside town within their
//! difficulty-specific range (0x23 when zero). Fallen can approach (0x68),
//! attack or taunt. Quill Rats can close in, bite or fire a quill. Targeted
//! attacks use 0x6C with bytes 0x0A, 0x10 or 0x0F. A hit sends the victim
//! 0x0D and a life update (0x18 or 0x95).

use super::*;
use std::path::PathBuf;

const AGGRO_WALKER: CharacterFixture = CharacterFixture { name: "AggroWalk", ..PRIMARY_CHARACTER };
const AGGRO_PEER: CharacterFixture = CharacterFixture { name: "AggroPeer", ..SECONDARY_CHARACTER };
const AGGRO_SEED: u32 = 3;
const AGGRO_TOKEN: u16 = 1;
/// `ALPHA_STATS` with 800 stamina (the series harness' `STAIR_STATS`).
const AGGRO_STATS: &[(u32, u32)] = &[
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
/// The route prefix of `SERIES_START_TO_DEN` through [4813, 4726], where the walker stands.
const AGGRO_STAND: [u16; 2] = [4813, 4726];
const LEG_BUDGET: u32 = 400;
/// The exchanges the walker stands still for.
const STAND_BUDGET: u32 = 500;
const ATTACK_A1: u8 = 0x0A;
const ATTACK_A2: u8 = 0x10;
const ATTACK_S2: u8 = 0x0F;

include!("series_town_route.rs");

/// One host frame for the seat (as `exchange`), keeping every frame read with its exchange.
fn logged_exchange(seat: &mut Seat, log: &mut Vec<(u32, Vec<u8>)>) {
    seat.ping_sent = Instant::now();
    seat.send(&ADMISSION_PING);
    let before = seat.position();
    loop {
        let frame = next_frame(&mut seat.wire).unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
        log.push((seat.exchanges, frame.clone()));
        if seat.handle(&frame) {
            break;
        }
    }
    seat.exchanges += 1;
    if seat.position() == before {
        seat.idle += 1;
    }
}

fn word_at(frame: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(frame[at..at + 4].try_into().unwrap())
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn blood_moor_monsters_attack_an_idle_walker() {
    let data = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let tables = item_tables(&data);
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join(format!("{}.d2s", AGGRO_WALKER.name));
    fs::write(&save, with_npc_intros(live_save(AGGRO_WALKER, AGGRO_STATS, &[], &tables), 0x14)).unwrap();
    let peer = dir.path().join(format!("{}.d2s", AGGRO_PEER.name));
    fs::write(&peer, live_save(AGGRO_PEER, ALPHA_STATS, &[], &tables)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--huffman", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&save)
        .arg("--peer-save")
        .arg(&peer)
        .args(["--game-hash", &GAME_HASH.to_string(), "--game-token", &AGGRO_TOKEN.to_string()])
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed", &AGGRO_SEED.to_string()])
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
        game_token: AGGRO_TOKEN,
        character_class: AGGRO_WALKER.class_id,
        locale: 0,
        character_name: AGGRO_WALKER.name,
    };
    wire.write_all(&logon.encode().unwrap()).unwrap();
    let mut seat = Seat::new(AGGRO_WALKER.name, wire);
    for _ in 0..3 {
        let frame = next_frame(&mut seat.wire).expect("the logon reply");
        seat.handle(&frame);
    }
    send_join_act(&mut seat.wire);
    until_ready(&mut [&mut seat]);
    let me = seat.guid.expect("own guid");

    let mut log = Vec::new();
    let stand = SERIES_START_TO_DEN.iter().position(|&leg| leg == AGGRO_STAND).expect("the stand is on the route");
    for &leg in &SERIES_START_TO_DEN[..=stand] {
        let target = cell(leg);
        let mut reached = false;
        for _ in 0..LEG_BUDGET {
            if seat.approach(target, 3) {
                reached = true;
                break;
            }
            logged_exchange(&mut seat, &mut log);
        }
        assert!(reached, "leg {leg:?} not reached: {}", seat.summary());
    }
    let stand_from = seat.exchanges;
    let life_at_stand = seat.lives.last().map(|l| l.0);
    let hits_before = seat.player_hits.len();
    for _ in 0..STAND_BUDGET {
        logged_exchange(&mut seat, &mut log);
        if seat.dead() {
            break;
        }
    }

    // What the monsters did to the walker while it stood.
    let stand_frames: Vec<&(u32, Vec<u8>)> = log.iter().filter(|(exchange, _)| *exchange >= stand_from).collect();
    let mut walks_to_me = BTreeSet::new();
    let mut attacks: Vec<(u32, u32, u8)> = Vec::new();
    for (exchange, frame) in &stand_frames {
        match frame[0] {
            0x68 if frame.len() == 21 && frame[10] == 0 && word_at(frame, 11) == me => {
                walks_to_me.insert(word_at(frame, 1));
            }
            0x6C if frame.len() == 16 && frame[6] == 0 && word_at(frame, 7) == me => {
                attacks.push((*exchange, word_at(frame, 1), frame[5]));
            }
            _ => {}
        }
    }
    let hits = &seat.player_hits[hits_before..];
    let lowest = seat.lives.iter().filter(|l| l.1 >= stand_from).map(|l| l.0).min();
    for (exchange, guid, attack) in &attacks {
        let class = seat.monsters.get(guid).map(|m| m.class);
        eprintln!("[aggro] exchange {exchange}: monster {guid:#x} class {class:?} 0x6C attack {attack:#04x}");
    }
    for hit in hits {
        eprintln!("[aggro] 0x0D {hit:?}");
    }
    eprintln!(
        "[aggro] stood at {:?} from exchange {stand_from}: {} monsters walked to the walker, {} attacks, {} hits, life {life_at_stand:?} -> lowest {lowest:?}",
        seat.position(),
        walks_to_me.len(),
        attacks.len(),
        hits.len()
    );
    assert!(!walks_to_me.is_empty(), "no 0x68 named the walker: {}", seat.summary());
    assert!(
        attacks.iter().any(|a| a.2 == ATTACK_A1 || a.2 == ATTACK_A2),
        "no A1/A2 0x6C named the walker: {attacks:x?} (S2 is {ATTACK_S2:#04x}): {}",
        seat.summary()
    );
    assert!(
        !hits.is_empty() || lowest.zip(life_at_stand).is_some_and(|(low, start)| low < start),
        "the walker was neither hit nor lost life: {}",
        seat.summary()
    );
}
