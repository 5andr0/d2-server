//! Check the TCP streams and frame report from `serve-egress` through shutdown.
//! Clients join with 0x68 and 0x6B, then idle while the host advances the fixture.
//!
//! The idle player regenerates life every frame starting one frame after placement.
//! With no queued updates after the join, the host checks vitals every 20 ticks
//! and sends 0x95 only when whole life changes. The packet packs three 15-bit
//! vitals, two 16-bit coordinates and two velocity bytes, least significant bit first.
//!
//! After the first inventory refresh (0x48), clearing the update flags with
//! `&= !0x211800` resets bit 21. The join sends a second refresh after 0x04.
//! A player cannot target itself, so the staged 0xAB never reaches the idle client.
//! Shutdown sends 0xB0 and 0x06, then broadcasts a final raw 0xB0 before closing.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use d2_server::egress::{
    frame::{ArenaTxt, Client, Combatant},
    host::{FrameHost, FrameReport, HostClient, HostEvent},
    vitals::PlayerVitals,
};
use d2_gs::{d2gs_compression::{CLIENT_INFLATE_LIMIT, Codebook, frame_size}, d2gs_messages::{ClientMessage, c2s}};

const FRAMES: u32 = 250;
const HP0: i32 = (0x455 << 8) | 0x80;
/// At 25 frames per second, 12 units of Q8 regeneration restore about 1.2 life per second.
const HP_REGEN: i32 = 12;
const MAX_LIFE: i32 = 0x600 << 8;
const MANA: u16 = 0x39f;
const STAMINA: u16 = 0x230;
const X: u16 = 0x12ff;
const Y: u16 = 0x1615;
/// Hireling entry sent after the player's roster entry.
const PET: &str = "8107520101000000010000009b42187902040000";

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// Pack the 0x95 vitals update least significant bit first.
fn pack95(life: u16, mana: u16, stamina: u16, x: u16, y: u16, dx: u8, dy: u8) -> Vec<u8> {
    let fields = [
        (0x95u128, 8),
        (life.into(), 15),
        (mana.into(), 15),
        (stamina.into(), 15),
        (x.into(), 16),
        (y.into(), 16),
        (dx.into(), 8),
        (dy.into(), 8),
    ];
    let mut value = 0u128;
    let mut pos: usize = 0;
    for (field, width) in fields {
        value |= (field & ((1 << width) - 1)) << pos;
        pos += width;
    }
    value.to_le_bytes()[..pos.div_ceil(8)].to_vec()
}

fn padded(text: &[u8], width: usize) -> Vec<u8> {
    let mut out = text.to_vec();
    out.resize(width, 0);
    out
}

/// The 0x24-byte roster entry (0x5B) includes the GUID, class, 16-byte name,
/// level, party and eight trailing zeros.
fn player_join(guid: u32, class: u8, name: &[u8], level: u16, party: u16) -> Vec<u8> {
    let mut out = vec![0x5B, 0x24, 0x00];
    out.extend(guid.to_le_bytes());
    out.push(class);
    out.extend(padded(name, 16));
    out.extend(level.to_le_bytes());
    out.extend(party.to_le_bytes());
    out.extend([0; 8]);
    out
}

/// Player join event (0x5A).
fn joined(name: &[u8], account: &[u8]) -> Vec<u8> {
    let mut out = hex("5a02040000000000");
    out.extend(padded(name, 16));
    out.extend(padded(account, 16));
    out
}

/// Inventory requirements refresh (0x48).
fn requirements(guid: u32) -> Vec<u8> {
    let mut out = vec![0x48, 0x00, 0x00];
    out.extend(guid.to_le_bytes());
    out.extend([0; 4]);
    out
}

/// Score update (0x65) with a GUID and a 16-bit score.
fn score(guid: u32, value: u16) -> Vec<u8> {
    let mut out = vec![0x65];
    out.extend(guid.to_le_bytes());
    out.extend(value.to_le_bytes());
    out
}

/// Party assignment (0x8D) with a GUID and party ID.
fn party(guid: u32, party: u16) -> Vec<u8> {
    let mut out = vec![0x8D];
    out.extend(guid.to_le_bytes());
    out.extend(party.to_le_bytes());
    out
}

/// Relationship status (0x8B) with a GUID and party membership flag.
fn relationship(guid: u32, partied: u8) -> Vec<u8> {
    let mut out = vec![0x8B];
    out.extend(guid.to_le_bytes());
    out.push(partied);
    out
}

/// Relationship flags (0x8C) for an ordered pair of units, stored in 16 bits.
fn flags(unit: u32, other: u32, value: u16) -> Vec<u8> {
    let mut out = vec![0x8C];
    out.extend(unit.to_le_bytes());
    out.extend(other.to_le_bytes());
    out.extend(value.to_le_bytes());
    out
}

/// Corpse assignment (0x8E) with assignment flag 1, owner and corpse IDs.
fn corpse(owner: u32, guid: u32) -> Vec<u8> {
    let mut out = vec![0x8E, 0x01];
    out.extend(owner.to_le_bytes());
    out.extend(guid.to_le_bytes());
    out
}

/// Player hover text (0x26) uses type 5, a language byte, player subtype 0,
/// the GUID, two zero color bytes, an empty name and the message.
fn hover(language: u8, guid: u32, message: &[u8]) -> Vec<u8> {
    let mut out = vec![0x26, 0x05, language, 0x00];
    out.extend(guid.to_le_bytes());
    out.extend([0, 0, 0]);
    out.extend(message);
    out.push(0);
    out
}

/// Clear the player's hover text (0x76).
fn hover_clear(guid: u32) -> Vec<u8> {
    let mut out = vec![0x76, 0x00];
    out.extend(guid.to_le_bytes());
    out
}

fn unit() -> PlayerVitals {
    PlayerVitals {
        hitpoints: HP0,
        max_life: MAX_LIFE,
        mana: i32::from(MANA) << 8,
        max_mana: i32::from(MANA) << 8,
        stamina: i32::from(STAMINA) << 8,
        max_stamina: i32::from(STAMINA) << 8,
        gold: 0x0f1b30,
        experience: 0xe4bf4009,
        hpregen: HP_REGEN,
        last_sent_hp_pct: ((HP0 >> 8) * 128 / (MAX_LIFE >> 8)) as u8,
        position: (u32::from(X), u32::from(Y)),
        // With a zero path origin the velocity bytes are the low coordinate bytes (0xff, 0x15).
        path_sp1: Some((0, 0)),
        ..PlayerVitals::default()
    }
}

// Run the host and collect each client's stream.

struct Served {
    streams: Vec<Vec<u8>>,
    report: FrameReport,
}

/// Run `serve-egress` on `fixture`; `scripts[i]` are the bytes client `i` sends after
/// connecting (connections are made in client order, which is the accept order).
fn serve(fixture: &FrameHost, scripts: Vec<Vec<u8>>) -> Served {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(fixture.to_text().as_bytes()).unwrap();
    file.flush().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-server"))
        .arg("serve-egress")
        .arg("--fixture")
        .arg(file.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let address: SocketAddr = line
        .trim()
        .strip_prefix("listening ")
        .unwrap_or_else(|| panic!("unexpected first line {line:?}"))
        .parse()
        .unwrap();
    let readers: Vec<_> = scripts
        .into_iter()
        .map(|script| {
            let mut wire = TcpStream::connect(address).unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(60)))
                .unwrap();
            wire.write_all(&script).unwrap();
            thread::spawn(move || {
                let mut received = Vec::new();
                wire.read_to_end(&mut received).unwrap();
                received
            })
        })
        .collect();
    let streams = readers
        .into_iter()
        .map(|reader| reader.join().unwrap())
        .collect();
    let mut rest = String::new();
    stdout.read_to_string(&mut rest).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "serve-egress failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Served {
        streams,
        report: FrameReport::parse(&rest).unwrap(),
    }
}

fn logon(name: &[u8], class_id: u8) -> Vec<u8> {
    let mut out = ClientMessage::JoinGame(c2s::JoinGame {
        token: 0x1234,
        game_id: 1,
        class_id,
        version: 0x0e,
        product_constant: 0xED5DCC50,
        join_constant: 0x91A519B6,
        locale: 0,
        client_name: name.to_vec(),
    })
    .encode();
    out.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
    out
}

fn overhead(language: u8, message: &[u8]) -> Vec<u8> {
    ClientMessage::OverheadMessage(c2s::OverheadMessage {
        chat_type: 0,
        language,
        message: message.to_vec(),
        target: Vec::new(),
        extra: Vec::new(),
    })
    .encode()
}

// Idle client with regenerating life.

fn idle_fixture(huffman: bool) -> FrameHost {
    let stats = [
        (0, 0x9c),
        (1, 0x23),
        (2, 0x3c),
        (3, 0x14e),
        (7, 0x31200),
        (9, 0xe700),
        (0xb, 0x1f000),
        (0xc, 0x63),
        (0xf, 0x2625a0),
    ];
    let client = Client {
        client_no: 1,
        guid: 1,
        class: 1,
        char_name: b"Sorcllglfnuv".to_vec(),
        account: b"guest1330".to_vec(),
        level: 99,
        party_id: 0xFFFF,
        pet_list: vec![hex(PET)],
        changed_stats: stats.to_vec(),
        refresh_inventory: true,
        near_rooms_active: true,
        unit: Some(unit()),
        ..Client::default()
    };
    // Prime vitals before placement with zero position and velocity.
    let prime = PlayerVitals {
        position: (0, 0),
        path_sp1: None,
        ..unit()
    };
    FrameHost {
        clients: vec![HostClient {
            client,
            prime: Some(prime),
            join_frame: 0,
            room: 1,
            adjacent_rooms: vec![1],
        }],
        frames: FRAMES,
        huffman,
        ..FrameHost::default()
    }
}

/// Expect one queue node per nonempty dispatch.
fn expected_nodes() -> (Vec<Vec<u8>>, Vec<(usize, u32)>) {
    let prime_life = (HP0 >> 8) as u16;
    let mut prime = pack95(prime_life, MANA, STAMINA, 0, 0, 0, 0);
    prime.extend(hex("1f0e301b0f00")); // Gold
    prime.extend(hex("1c0940bfe4")); // Experience
    let join = hex(concat!(
        "1d009c1d01231d023c1e034e011f07001203001e0900e71f0b00f001001d0c631f0fa0252600", // Stats
        "4800000100000000000000",                                                       // Update bit 21
        "04",                                                                           // Load complete
        "4800000100000000000000",                                                       // Join refresh
        "5b24000100000001536f72636c6c676c666e7576000000006300ffff0000000000000000",     // Roster
        "8107520101000000010000009b42187902040000",                                     // Hireling
        "65010000000000",                                                               // Score
        "8d01000000ffff",                                                               // Party
        "5a02040000000000536f72636c6c676c666e75760000000067756573743133333000000000000000", // Join event
    ));
    let mut nodes = vec![prime, join];
    let mut evaluations = Vec::new();
    let mut ticker = 0;
    let mut cached = prime_life;
    let mut hp = HP0;
    for frame in 1..=FRAMES {
        hp = (hp + HP_REGEN).min(MAX_LIFE);
        ticker += 1;
        if ticker >= 20 {
            ticker = 0;
            evaluations.push((0, frame));
            let life = (hp >> 8) as u16;
            if life != cached {
                nodes.push(pack95(life, MANA, STAMINA, X, Y, 0xff, 0x15));
                cached = life;
            }
        }
    }
    (nodes, evaluations)
}

fn idle(huffman: bool) -> (Vec<u8>, FrameReport) {
    let served = serve(&idle_fixture(huffman), vec![logon(b"Sorcllglfnuv", 1)]);
    let [stream] = <[Vec<u8>; 1]>::try_from(served.streams).unwrap();
    (stream, served.report)
}

#[test]
fn idle_egress_raw_and_huffman_match_the_expected_order() {
    // Check the packer at the origin and after placement before using it for expected output.
    assert_eq!(
        pack95(0x455, 0x373, 0x230, 0, 0, 0, 0),
        hex("955584b9018c00000000000000"),
        "record 127"
    );
    assert_eq!(
        pack95(0x456, 0x38e, 0x230, X, Y, 0xff, 0x15),
        hex("955604c7018ce05fa2c2e2bf02"),
        "record 291"
    );
    assert_eq!(
        pack95(0x465, 0x39f, 0x230, X, Y, 0xff, 0x15),
        hex("956584cf018ce05fa2c2e2bf02"),
        "record 315"
    );
    // Check the join packet helpers against fixed bytes.
    assert_eq!(
        player_join(1, 1, b"Sorcllglfnuv", 99, 0xFFFF),
        hex("5b24000100000001536f72636c6c676c666e7576000000006300ffff0000000000000000")
    );
    assert_eq!(
        joined(b"Sorcllglfnuv", b"guest1330"),
        hex("5a02040000000000536f72636c6c676c666e75760000000067756573743133333000000000000000")
    );
    assert_eq!(requirements(1), hex("4800000100000000000000"));
    assert_eq!(score(1, 0), hex("65010000000000"));
    assert_eq!(party(1, 0xFFFF), hex("8d01000000ffff"));

    let (nodes, evaluations) = expected_nodes();
    assert!(
        nodes.len() > 8,
        "the fixture produces several recurring 0x95"
    );

    // Raw mode sends AF 00, contiguous nodes, B0 and 06, then the final B0 and EOF.
    let (raw, report) = idle(false);
    let mut expected = hex("af00");
    for node in &nodes {
        expected.extend_from_slice(node);
    }
    expected.extend(hex("b006b0"));
    assert_eq!(raw, expected, "raw idle stream");
    assert_eq!(report.frames, FRAMES);
    assert_eq!(report.vitals_evaluations, evaluations);
    assert!(report.flushes.iter().all(|(_, flush)| !flush.disconnect));
    assert_eq!(
        report
            .flushes
            .iter()
            .map(|(_, flush)| flush.sent)
            .sum::<usize>(),
        nodes.len()
    );

    // Huffman mode sends raw AF 01, one frame per node, B0 and 06 frames, then raw B0.
    let (wire, report) = idle(true);
    assert_eq!(&wire[..2], &[0xAF, 0x01]);
    let codebook = Codebook::default();
    let mut frames = Vec::new();
    let mut rest = &wire[2..];
    while rest.len() > 1 {
        let (prefix, total) = frame_size(rest).unwrap().unwrap();
        frames.push(
            codebook
                .inflate(&rest[prefix..total], CLIENT_INFLATE_LIMIT)
                .unwrap(),
        );
        rest = &rest[total..];
    }
    assert_eq!(rest, &[0xB0], "final raw broadcast");
    let mut expected_frames = nodes.clone();
    expected_frames.push(vec![0xB0]);
    expected_frames.push(vec![0x06]);
    assert_eq!(frames, expected_frames, "one Huffman frame per queue node");
    assert_eq!(report.vitals_evaluations, evaluations);
}

// Two clients with separate party, hover text and score updates.

const SORC: &[u8] = b"Sorcllglfnuv";
const SORC_ACCOUNT: &[u8] = b"guest1330";
/// Second player in the shared room.
const BARB: &[u8] = b"Barbtwo";
const BARB_ACCOUNT: &[u8] = b"guest1331";
const PARTY_FRAMES: u32 = 160;
/// Read client 1's 0x6B before frame 4.
const SECOND_JOIN: u32 = 3;
/// Client 0 belongs to party 0. Client 1 has no party.
const SORC_PARTY: u16 = 0;
/// Fixed scoring rules keep the test independent of the installed arena table.
const ARENA: ArenaTxt = ArenaTxt {
    suicide: -1,
    player_kill: 2,
    player_kill_percent: 10,
    monster_kill: 1,
    player_death: -1,
    player_death_percent: -5,
    monster_death: -1,
};

/// Full life and zero regeneration suppress further 0x95 updates after priming.
fn steady_unit() -> PlayerVitals {
    PlayerVitals {
        hitpoints: MAX_LIFE,
        gold: 0,
        experience: 0,
        hpregen: 0,
        last_sent_hp_pct: 0x80,
        ..unit()
    }
}

fn party_fixture() -> FrameHost {
    let sorc = Client {
        client_no: 1,
        guid: 1,
        class: 1,
        char_name: SORC.to_vec(),
        account: SORC_ACCOUNT.to_vec(),
        level: 99,
        party_id: SORC_PARTY,
        pet_list: vec![hex(PET)],
        score: 100,
        corpses: vec![0x20],
        refresh_inventory: true,
        near_rooms_active: true,
        unit: Some(steady_unit()),
        ..Client::default()
    };
    let barb = Client {
        client_no: 2,
        guid: 2,
        class: 4,
        char_name: BARB.to_vec(),
        account: BARB_ACCOUNT.to_vec(),
        level: 30,
        party_id: 0xFFFF,
        score: 50,
        // Skip the -1 corpse sentinel in the join broadcast.
        corpses: vec![0x30, u32::MAX],
        refresh_inventory: true,
        near_rooms_active: true,
        unit: Some(steady_unit()),
        ..Client::default()
    };
    let host = |client, join_frame| HostClient {
        client,
        prime: None,
        join_frame,
        room: 1,
        adjacent_rooms: vec![1],
    };
    FrameHost {
        clients: vec![host(sorc, 0), host(barb, SECOND_JOIN)],
        frames: PARTY_FRAMES,
        huffman: false,
        player_pos: false,
        arena: ARENA,
        events: vec![
            // Hide client 0's hover text from client 1.
            (
                5,
                HostEvent::Relation {
                    client: 1,
                    other: 0,
                    flags: 4,
                },
            ),
            (6, HostEvent::Overhead { client: 0 }),
            (7, HostEvent::Overhead { client: 1 }),
            (8, HostEvent::Dead { client: 1, dead: true }),
            (
                8,
                HostEvent::Kill {
                    killer: Combatant::Player(0),
                    victim: Combatant::Player(1),
                },
            ),
            (
                9,
                HostEvent::Kill {
                    killer: Combatant::Player(1),
                    victim: Combatant::Monster,
                },
            ),
        ],
    }
}

#[test]
fn two_clients_party_seed_hover_and_arena_score() {
    let served = serve(
        &party_fixture(),
        vec![
            [logon(SORC, 1), overhead(0, b"hi")].concat(),
            [logon(BARB, 4), overhead(1, b"yo")].concat(),
        ],
    );
    let prime = pack95(0x600, MANA, STAMINA, X, Y, 0xff, 0x15);
    let sorc_join = player_join(1, 1, SORC, 99, SORC_PARTY);
    let barb_join = player_join(2, 4, BARB, 30, 0xFFFF);

    // Client 0 joins on frame 1. Its bit-21 refresh precedes 0x04 and the join refresh.
    // Client 1 already has a control unit from logon, so both clients receive roster
    // entries even before client 1 is placed. Client 0's hireling follows its entry.
    // Only client 0 is in game and receives its score and the join event.
    //
    // Visit GUIDs 1 and 2 in order. Client 0 first receives its own party ID, then
    // client 1's. Both relationship statuses are zero because client 1 has no party
    // and its entry for client 0 was reset. The final flags describe that entry.
    let mut to_sorc = [
        hex("af00"),
        prime.clone(),
        requirements(1),
        vec![0x04],
        requirements(1),
        barb_join.clone(),
        corpse(2, 0x30),
        sorc_join.clone(),
        hex(PET),
        score(1, 100),
        party(1, SORC_PARTY),
        party(2, 0xFFFF),
        relationship(2, 0),
        flags(2, 1, 0),
        joined(SORC, SORC_ACCOUNT),
    ]
    .concat();
    let mut to_barb = [
        hex("af00"),
        prime.clone(),
        sorc_join.clone(),
        hex(PET),
        relationship(1, 0),
    ]
    .concat();

    // Client 1 joins on frame 4. Client 0 has no staged updates. Client 1 receives
    // the other player's roster, hireling and corpse before its own roster entry,
    // then both scores in player order.
    //
    // Client 0 belongs to a party, so client 1 sees status 1. The reverse entry
    // resets to 0. Client 1 receives both sets of flags in GUID order, and both
    // clients receive the join event.
    to_sorc.extend(
        [
            barb_join.clone(),
            relationship(2, 0),
            joined(BARB, BARB_ACCOUNT),
        ]
        .concat(),
    );
    to_barb.extend(
        [
            requirements(2),
            vec![0x04],
            requirements(2),
            sorc_join.clone(),
            hex(PET),
            corpse(1, 0x20),
            barb_join.clone(),
            score(1, 100),
            score(2, 50),
            party(1, SORC_PARTY),
            relationship(1, 1),
            flags(1, 2, 0),
            party(2, 0xFFFF),
            flags(2, 1, 0),
            joined(BARB, BARB_ACCOUNT),
        ]
        .concat(),
    );

    // On frame 6 client 0 sends "hi" (0x14) and sees its own text.
    // Flag 4 on client 1's entry for client 0 hides it from client 1.
    to_sorc.extend(hover(0, 1, b"hi"));
    // On frame 7 client 0 sees client 1's "yo" first, then client 1 sees it.
    // Only flag 2 on the sender's entry would block delivery in this direction.
    to_sorc.extend(hover(1, 2, b"yo"));
    to_barb.extend(hover(1, 2, b"yo"));
    // On frame 8 client 0 kills client 1. The killer scores 100 + 2 + 10 * 50 / 100 = 107.
    // The victim's penalty uses that updated score, giving 50 - 1 + (-5 * 107) / 100 = 44.
    // Both receive their own score. The dead player also receives the killer's changed score.
    to_sorc.extend(score(1, 107));
    to_barb.extend([score(2, 44), score(1, 107)].concat());
    // On frame 9 client 1 gains a point for a monster kill (44 to 45).
    // Client 0's score is unchanged, so client 1 receives only its own update.
    to_barb.extend(score(2, 45));
    // Client 0's text expires on frame 147 (6 + 2 * 8 + 0x7D). Both clients get
    // the 0x76 clear because relationship flags filter only visible text.
    to_sorc.extend(hover_clear(1));
    to_barb.extend(hover_clear(1));
    // Client 1's text expires on frame 148 (7 + 2 * 8 + 0x7D).
    to_sorc.extend(hover_clear(2));
    to_barb.extend(hover_clear(2));
    // Shutdown.
    to_sorc.extend(hex("b006b0"));
    to_barb.extend(hex("b006b0"));

    let [sorc, barb] = <[Vec<u8>; 2]>::try_from(served.streams).unwrap();
    assert_eq!(hexdump(&sorc), hexdump(&to_sorc), "client 0 stream");
    assert_eq!(hexdump(&barb), hexdump(&to_barb), "client 1 stream");
    assert_eq!(served.report.frames, PARTY_FRAMES);
    assert_eq!(served.report.scores, vec![107, 45]);
    assert!(served.report.flushes.iter().all(|(_, flush)| !flush.disconnect));
}

#[test]
fn nearby_positions_use_adjacent_room_players_at_ticker_ten() {
    let player = |guid: u32, name: &[u8], x: u16, room, join_frame| {
        let mut unit = steady_unit();
        unit.position.0 = u32::from(x);
        HostClient {
            client: Client {
                client_no: guid as i32,
                guid,
                class: 1,
                char_name: name.to_vec(),
                account: name.to_vec(),
                level: 20,
                party_id: u16::MAX,
                near_rooms_active: true,
                unit: Some(unit),
                ..Client::default()
            },
            room,
            adjacent_rooms: if room == 3 { vec![3] } else { vec![1, 2] },
            join_frame,
            prime: None,
        }
    };
    let fixture = FrameHost {
        clients: vec![
            player(1, b"Viewer", X, 1, 0),
            player(2, b"Later", X + 4, 2, 3),
            player(3, b"Earlier", X - 4, 2, 0),
            player(4, b"Outside", X + 1, 3, 0),
        ],
        player_pos: true,
        frames: 10,
        events: vec![(9, HostEvent::Overhead { client: 0 }), (10, HostEvent::Overhead { client: 0 })],
        ..FrameHost::default()
    };
    let mut scripts: Vec<_> = fixture.clients.iter().map(|c| logon(&c.client.char_name, 1)).collect();
    scripts[0].extend(overhead(0, b"first"));
    scripts[0].extend(overhead(0, b"second"));
    let served = serve(&fixture, scripts);

    // Both frames have a dispatch head. Only the second reaches ticker ten. Room 2
    // visits the later arrival first, so the equal-distance insertion puts GUID 3
    // ahead of GUID 2. The last entry is skipped. Room 3 is outside the near list.
    let messages = [hover(0, 1, b"first"), hover(0, 1, b"second")].concat();
    let mut expected = messages.clone();
    expected.extend(hex("161f0002"));
    for (guid, x) in [(1u32, X), (3, X - 4)] {
        expected.push(0);
        expected.extend(guid.to_le_bytes());
        expected.extend(x.to_le_bytes());
        expected.extend(Y.to_le_bytes());
    }
    expected.extend([0; 9]);
    expected.extend(hex("b006b0"));
    assert!(served.streams[0].ends_with(&expected), "viewer stream {}", hexdump(&served.streams[0]));
    assert!(served.report.vitals_evaluations.contains(&(0, 10)));
    // The later arrival saw both messages but has only seven room ticks.
    assert!(served.streams[1].ends_with(&[messages, hex("b006b0")].concat()));
}

fn hexdump(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
