//! Two clients check public chat, whispers, offline recipients and overhead
//! messages. Squelch blocks incoming messages while mute limits outgoing chat.
//! Hardcore loot permission updates both players' relationship flags.
//!
//! Force position updates for the player and nearby units, activate a town
//! object, read the five Cairn Stone slots, direct a hireling at the other
//! player and check that 0x4C clears the spell icon.

use super::item_spells::stored;
use super::*;

const SOCIAL_ALPHA: CharacterFixture = CharacterFixture {
    name: "PktAlpha",
    class_id: 0, // Amazon (female -> HC loot event codes 2 / 0xB)
    ..PRIMARY_CHARACTER
};
const SOCIAL_BETA: CharacterFixture = CharacterFixture {
    name: "PktBeta",
    class_id: 3, // Paladin (male -> HC loot event codes 1 / 0xA)
    ..SECONDARY_CHARACTER
};
const SOCIAL_ALPHA_STATS: &[(u32, u32)] = &[
    (0, 40),
    (1, 20),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 100 << 8),
    (9, 100 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 12),
];
const SOCIAL_BETA_STATS: &[(u32, u32)] = &[
    (0, 40),
    (1, 20),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 100 << 8),
    (9, 100 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 15),
];

fn logged_pair_exchange(
    a: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    b: &mut Seat,
    b_log: &mut Vec<Vec<u8>>,
) {
    a.ping_sent = Instant::now();
    b.ping_sent = Instant::now();
    a.send(&ADMISSION_PING);
    b.send(&ADMISSION_PING);
    for (seat, log) in [(a, a_log), (b, b_log)] {
        let before = seat.position();
        loop {
            let frame = next_frame(&mut seat.wire)
                .unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
            log.push(frame.clone());
            if seat.handle(&frame) {
                break;
            }
        }
        seat.exchanges += 1;
        if seat.position() == before {
            seat.idle += 1;
        }
    }
}

fn c2s_chat(chat_type: u8, locale: u8, msg: &[u8], target: &[u8]) -> Vec<u8> {
    let mut pkt = vec![0x15, chat_type, locale];
    pkt.extend_from_slice(msg);
    pkt.push(0);
    pkt.extend_from_slice(target);
    pkt.push(0);
    pkt.push(0); // extra len = 0
    pkt
}

fn c2s_overhead(locale: u8, msg: &[u8]) -> Vec<u8> {
    let mut pkt = vec![0x14, 0, locale];
    pkt.extend_from_slice(msg);
    pkt.push(0);
    pkt.push(0); // sender
    pkt.push(0); // extra len
    pkt
}

fn c2s_party_toggle(action: u8, state: u8, target_guid: u32) -> Vec<u8> {
    let mut pkt = vec![0x5D, action, state];
    pkt.extend_from_slice(&target_guid.to_le_bytes());
    pkt
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_social_chat_party_and_control_packets() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let alpha_path = dir.path().join("PktAlpha.d2s");
    let beta_path = dir.path().join("PktBeta.d2s");

    // Alpha carries translated Scroll of Inifuss ("bkd ") at (0,0) and a hired Act I merc.
    // Both characters are Hardcore (status |= 0x04) so action 1 corpse loot permission is active.
    let bkd_item = stored(b"bkd ", 0, 0, None, true);
    let mut alpha_save = live_save(SOCIAL_ALPHA, SOCIAL_ALPHA_STATS, &[bkd_item], &tables);
    alpha_save[0x24] |= 0x04; // Hardcore
    alpha_save[0x2b] = 12; // Matches saved level 12.
    alpha_save[0xaf..0xbf].copy_from_slice(&HIRELING_RECORD);
    // The saved hireling needs an item list after `jf`. Without it the join fails
    // with 0xB4 reason 0x0A.
    let jf = alpha_save.windows(4).rposition(|window| window == b"jfkf").expect("the expansion tail") + 2;
    alpha_save.splice(jf..jf, *b"JM\0\0");
    finalize_character_save(&mut alpha_save);
    fs::write(&alpha_path, &alpha_save).unwrap();

    let mut beta_save = live_save(SOCIAL_BETA, SOCIAL_BETA_STATS, &[], &tables);
    beta_save[0x24] |= 0x04; // Hardcore
    beta_save[0x2b] = 15; // Matches saved level 15.
    finalize_character_save(&mut beta_save);
    fs::write(&beta_path, &beta_save).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&alpha_path)
        .arg("--peer-save")
        .arg(&beta_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);

    let mut a_log: Vec<Vec<u8>> = Vec::new();
    let mut b_log: Vec<Vec<u8>> = Vec::new();
    let mut alpha = Seat::new(SOCIAL_ALPHA.name, ready_saved_character(address, false, true, SOCIAL_ALPHA));
    send_join_act(&mut alpha.wire);
    until_ready(&mut [&mut alpha]);
    let mut beta = Seat::new(SOCIAL_BETA.name, ready_saved_character(address, false, true, SOCIAL_BETA));
    send_join_act(&mut beta.wire);
    until_ready(&mut [&mut alpha, &mut beta]);
    for _ in 0..4 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }

    let alpha_guid = alpha.guid.expect("Alpha player GUID");
    let beta_guid = beta.guid.expect("Beta player GUID");

    // Read Alpha's hireling GUID from the 0x81 received during JoinAct.
    let merc_guid = alpha
        .hirelings()
        .into_iter()
        .next()
        .or_else(|| {
            alpha
                .monsters
                .iter()
                .find(|(_, m)| m.class == 0x10f)
                .map(|(&g, _)| g)
        })
        .expect("Alpha has a hired merc");

    let bkd_guid = alpha
        .owned
        .iter()
        .find(|(_, (code, _))| *code == *b"bkd ")
        .map(|(&g, _)| g)
        .expect("Alpha carries bkd ");

    // 1. Public messages, whispered messages, echoes and offline recipients.
    let (a0, b0) = (a_log.len(), b_log.len());
    alpha.send(&c2s_chat(1, 0, b"hello town", b""));
    alpha.send(&c2s_chat(2, 0, b"whisper hi", b"pktbeta"));
    alpha.send(&c2s_chat(2, 0, b"are you there", b"OfflineGuy"));
    for _ in 0..3 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    // Public broadcast 0x26 type 1 received by both Alpha and Beta with Alpha's level (12).
    assert!(
        a_log[a0..].iter().any(|p| p.len() > 10 && p[0] == 0x26 && p[1] == 1 && p[9] == 12 && p[10..].starts_with(b"PktAlpha\0hello town\0")),
        "Alpha must receive public 0x26 type 1; got 0x26={:?} all_ops={:02x?}",
        a_log[a0..].iter().filter(|p| p[0] == 0x26).collect::<Vec<_>>(),
        a_log[a0..].iter().map(|p| p[0]).collect::<Vec<_>>(),
    );
    assert!(
        b_log[b0..].iter().any(|p| p.len() > 10 && p[0] == 0x26 && p[1] == 1 && p[9] == 12 && p[10..].starts_with(b"PktAlpha\0hello town\0")),
        "Beta must receive public 0x26 type 1"
    );
    // Whisper 0x26 type 2 received by Beta + 0x26 type 6 echo received by Alpha.
    assert!(
        b_log[b0..].iter().any(|p| p.len() > 10 && p[0] == 0x26 && p[1] == 2 && p[10..].starts_with(b"PktAlpha\0whisper hi\0")),
        "Beta must receive whisper 0x26 type 2"
    );
    assert!(
        a_log[a0..].iter().any(|p| p.len() > 10 && p[0] == 0x26 && p[1] == 6 && p[10..].starts_with(b"pktbeta\0whisper hi\0")),
        "Alpha must receive whisper echo 0x26 type 6"
    );
    // Offline whisper -> 0x5A type 4 to Alpha.
    assert!(
        a_log[a0..].iter().any(|p| p.len() == 40 && p[0] == 0x5A && p[1] == 4 && p[8..24].starts_with(b"OfflineGuy\0")),
        "Alpha must receive 0x5A type 4 for offline whisper"
    );

    // === 2. PartyScreen Action 3 (Squelch): suppresses 0x15 chat, whisper (0x5A 0x0D), and 0x14 overhead ===
    let b0 = b_log.len();
    beta.send(&c2s_party_toggle(3, 1, alpha_guid));
    for _ in 0..3 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    assert!(
        b_log[b0..].iter().any(|p| p.len() == 11 && p[0] == 0x8C && p[1..5] == beta_guid.to_le_bytes() && p[5..9] == alpha_guid.to_le_bytes() && p[9..11] == 4u16.to_le_bytes()),
        "squelch must emit 0x8C flag 4"
    );
    assert!(
        b_log[b0..].iter().any(|p| p.len() == 13 && p[0] == 0x75 && p[1..5] == alpha_guid.to_le_bytes() && p[9..11] == 4u16.to_le_bytes()),
        "squelch must emit 0x75 roster update with flag 4"
    );

    let (a0, b0) = (a_log.len(), b_log.len());
    alpha.send(&c2s_chat(1, 0, b"squelched public", b""));
    alpha.send(&c2s_chat(2, 0, b"squelched whisper", b"PktBeta"));
    alpha.send(&c2s_overhead(0, b"squelched overhead"));
    for _ in 0..4 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    assert!(
        a_log[a0..].iter().any(|p| p[0] == 0x26 && p[1] == 1 && p[10..].starts_with(b"PktAlpha\0squelched public\0")),
        "Alpha still receives own public chat"
    );
    assert!(
        !b_log[b0..].iter().any(|p| p[0] == 0x26 && matches!(p[1], 1 | 2 | 5)),
        "Beta must NOT receive squelched public chat, whisper, or overhead: {:?}",
        b_log[b0..].iter().filter(|p| p[0] == 0x26).collect::<Vec<_>>()
    );
    assert!(
        a_log[a0..].iter().any(|p| p.len() == 40 && p[0] == 0x5A && p[1] == 0x0D),
        "Alpha must receive 0x5A type 0x0D when whispering squelched Beta"
    );
    assert!(
        a_log[a0..].iter().any(|p| p[0] == 0x26 && p[1] == 5),
        "Alpha still receives own overhead 0x26 type 5"
    );

    // Unsquelch restores public chat & overhead.
    beta.send(&c2s_party_toggle(3, 0, alpha_guid));
    for _ in 0..2 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    let b0 = b_log.len();
    alpha.send(&c2s_chat(1, 0, b"unsquelched public", b""));
    alpha.send(&c2s_overhead(0, b"unsquelched over"));
    for _ in 0..4 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    assert!(
        b_log[b0..].iter().any(|p| p[0] == 0x26 && p[1] == 1 && p[10..].starts_with(b"PktAlpha\0unsquelched public\0")),
        "unsquelch must restore public chat"
    );
    assert!(
        b_log[b0..].iter().any(|p| p[0] == 0x26 && p[1] == 5),
        "unsquelch must restore overhead text"
    );

    // === 3. PartyScreen Action 2 (Mute) & Action 1 (Hardcore corpse loot permission) ===
    let a0 = a_log.len();
    alpha.send(&c2s_party_toggle(2, 1, beta_guid));
    for _ in 0..3 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    assert!(
        a_log[a0..].iter().any(|p| p.len() == 11 && p[0] == 0x8C && p[1..5] == alpha_guid.to_le_bytes() && p[5..9] == beta_guid.to_le_bytes() && p[9..11] == 2u16.to_le_bytes()),
        "mute must emit 0x8C flag 2"
    );
    let b1 = b_log.len();
    alpha.send(&c2s_chat(1, 0, b"muted public", b""));
    for _ in 0..3 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    assert!(
        !b_log[b1..].iter().any(|p| p[0] == 0x26 && p[1] == 1),
        "Beta must not hear Alpha while Alpha muted Beta"
    );
    alpha.send(&c2s_party_toggle(2, 0, beta_guid));
    for _ in 0..2 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }

    // Hardcore corpse loot permission (action 1): Amazon (class 0 -> code 2 grant / 0xB revoke),
    // Paladin (class 3 -> code 1 grant / 0xA revoke).
    let (a0, b0) = (a_log.len(), b_log.len());
    alpha.send(&c2s_party_toggle(1, 1, beta_guid));
    beta.send(&c2s_party_toggle(1, 1, alpha_guid));
    for _ in 0..3 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    assert!(
        b_log[b0..].iter().any(|p| p.len() == 11 && p[0] == 0x8C && p[1..5] == alpha_guid.to_le_bytes() && p[5..9] == beta_guid.to_le_bytes() && p[9..11] == 1u16.to_le_bytes()),
        "HC loot permission must emit 0x8C flag 1"
    );
    assert!(
        b_log[b0..].iter().any(|p| p.len() == 40 && p[0] == 0x5A && p[1] == 7 && p[2] == 4 && p[7] == 2),
        "female HC loot grant must emit 0x5A event 2"
    );
    assert!(
        a_log[a0..].iter().any(|p| p.len() == 40 && p[0] == 0x5A && p[1] == 7 && p[2] == 4 && p[7] == 1),
        "male HC loot grant must emit 0x5A event 1"
    );

    // 4. Force a position update for the player and a nearby monster or NPC.
    let (a0, b0) = (a_log.len(), b_log.len());
    let mut req_self = vec![0x4B];
    req_self.extend_from_slice(&0u32.to_le_bytes()); // Player.
    req_self.extend_from_slice(&alpha_guid.to_le_bytes());
    alpha.send(&req_self);
    let town_npc_guid = alpha.monsters.keys().next().copied().expect("visible town monster/NPC");
    let mut req_mon = vec![0x4B];
    req_mon.extend_from_slice(&1u32.to_le_bytes()); // Monster.
    req_mon.extend_from_slice(&town_npc_guid.to_le_bytes());
    alpha.send(&req_mon);
    for _ in 0..3 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    assert!(
        a_log[a0..].iter().any(|p| p.len() == 11 && p[0] == 0x15 && p[1] == 0 && p[2..6] == alpha_guid.to_le_bytes() && p[10] == 1),
        "0x4B self must emit 0x15 Reassign (type 0, reassign 1) to Alpha"
    );
    assert!(
        b_log[b0..].iter().any(|p| p.len() == 11 && p[0] == 0x15 && p[1] == 0 && p[2..6] == alpha_guid.to_le_bytes() && p[10] == 1),
        "0x4B self must emit 0x15 Reassign (type 0, reassign 1) to nearby Beta"
    );
    assert!(
        a_log[a0..].iter().any(|p| p.len() == 11 && p[0] == 0x15 && p[1] == 1 && p[2..6] == town_npc_guid.to_le_bytes() && p[10] == 1),
        "0x4B monster must emit 0x15 Reassign (type 1, reassign 1)"
    );

    // 5. Activate an object, read a quest item, direct the hireling and clear the spell icon.
    let a0 = a_log.len();
    // 0x3D on any visible town object (e.g. stash/waypoint/campfire within range or known object).
    if let Some(&obj_guid) = alpha.objects.keys().next() {
        let mut p3d = vec![0x3D];
        p3d.extend_from_slice(&obj_guid.to_le_bytes());
        alpha.send(&p3d);
    }
    // 0x3E on carried bkd -> 0x50 QuestSpecial type 4.
    let mut p3e = vec![0x3E];
    p3e.extend_from_slice(&bkd_guid.to_le_bytes());
    alpha.send(&p3e);
    // Direct Alpha's hireling at Beta (type 0) to play sound 15.
    let mut p46 = vec![0x46];
    p46.extend_from_slice(&merc_guid.to_le_bytes());
    p46.extend_from_slice(&beta_guid.to_le_bytes());
    p46.extend_from_slice(&0u32.to_le_bytes());
    alpha.send(&p46);
    // 0x4C with 0xFFFFFFFF -> 0x3F spell-icon clear.
    alpha.send(&[0x4C, 0xFF, 0xFF, 0xFF, 0xFF]);

    for _ in 0..4 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }

    assert!(
        a_log[a0..].iter().any(|p| p.len() == 15 && p[0] == 0x50 && p[1] == 4 && p[2] == 0),
        "0x3E on bkd must emit 0x50 QuestSpecial type 4 (Cairn Stone order)"
    );
    assert!(
        a_log[a0..].iter().any(|p| p.len() == 8 && p[0] == 0x2C && p[1] == 1 && p[2..6] == merc_guid.to_le_bytes() && p[6..8] == 15u16.to_le_bytes()),
        "0x46 on hireling must emit 0x2C sound 15 on merc {merc_guid}"
    );
    assert!(
        a_log[a0..].iter().any(|p| p == &[0x3F, 0xFF, 0, 0, 0, 0, 0xFF, 0xFF]),
        "0x4C TransmogrifyItem2 must emit 0x3F spell-icon clear"
    );

    // Clean leave & shutdown.
    leave(&mut alpha);
    leave(&mut beta);
    stop(server, "live-world social_packets");
}
