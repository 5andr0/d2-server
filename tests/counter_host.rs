use std::{
    borrow::Borrow,
    env, fs,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use d2_server::archives::LegacyArchives;
use d2_gs::{d2gs::{GameLogon, Position}, d2gs_compression::Inbound, d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c, s2c_frame_len}, movement::{MoveCommand, ServerMotion}, skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget}, skill_hotkeys::HOTKEY_SLOTS};
use d2_items::{items::{BodyLoc, InvPage, ItemBase, ItemCode, ItemLocation, ItemMode, decode_item_bits}};
use d2_realm::{control::{ControlPacket, Dialect, GsControl, Strings, decode_gs_control}};

use d2_items::{item_codec::{F_COMPACT, F_IDENTIFIED, Item, ItemSaveData, MODE_STORED, write_item}};
use d2_save::{item_save::ItemSaveTables, save_header::{HEADER_LEN, MAGIC, SaveHeader, VERSION, checksum}, save_sections::{CharStat, SKILL_COUNT, STATS_OFFSET, encode_stats}};
use d2_tables::table::Table;

#[path = "../src/realm/store/test_store.rs"]
#[allow(dead_code)]
mod test_store;

#[path = "support/authored_hosted_world.rs"]
mod authored_hosted_world;
#[path = "support/save_transfer.rs"]
mod save_transfer;

#[path = "support/authored_idle_experience.rs"]
mod authored_idle_experience;

#[path = "support/make_save_file_rules.rs"]
mod make_save_file_rules;

#[path = "support/authored_idle_experience_cold.rs"]
mod authored_idle_experience_cold;

#[path = "support/authored_ignored_commands.rs"]
mod authored_ignored_commands;

#[path = "support/in_game_dispatch_states.rs"]
mod in_game_dispatch_states;

#[path = "support/authored_level_entry.rs"]
mod authored_level_entry;

#[path = "support/authored_overhead_idle.rs"]
mod authored_overhead_idle;

#[path = "support/authored_quest_bootstrap.rs"]
mod authored_quest_bootstrap;

#[path = "support/authored_recurring_owner_life.rs"]
mod authored_recurring_owner_life;

#[path = "support/egress_frames_idle.rs"]
mod egress_frames_idle;

#[path = "support/quest_timers.rs"]
mod quest_timers;

#[path = "support/egress_load.rs"]
mod egress_load;
use egress_load::{
    clear_egress_load, egress_load_expected, expect_egress_load, read_egress_join,
    read_egress_load_tail, read_egress_stat_pass,
};

#[path = "support/authored_room.rs"]
mod authored_room;

#[path = "support/authored_owner_journey.rs"]
mod authored_owner_journey;

#[path = "support/prepared_equipped_root.rs"]
mod prepared_equipped_root;

#[path = "support/initial_alignment.rs"]
mod initial_alignment;

#[path = "support/realm_save_lookup.rs"]
mod realm_save_lookup;
#[path = "support/realm_carried_items.rs"]
mod realm_carried_items;

#[path = "support/realm_live_world.rs"]
mod realm_live_world;
#[path = "support/native_realm.rs"]
mod native_realm;
#[path = "support/fresh_character_creation.rs"]
mod fresh_character_creation;

const GAME_HASH: u32 = 52_521;
const GAME_TOKEN: u16 = 61;
const PROFILE: &str = "TestCounter";
const PEER_PROFILE: &str = "TestPeer";
const PAIRED_GAME: &str = "PairedCounter";
const CHARACTER_GAME: &str = "PairedChars";
const PRIMARY_CHARACTER: CharacterFixture = CharacterFixture {
    name: "PairedAlpha",
    class_id: 1,
    strength: Some(41),
    ranks: &[(4, 3), (12, 7)],
};
const SECONDARY_CHARACTER: CharacterFixture = CharacterFixture {
    name: "PairedBeta",
    class_id: 3,
    strength: None,
    ranks: &[(7, 9)],
};
const CLASSIC_CHARACTER: CharacterFixture = CharacterFixture {
    name: "ClassicProbe",
    ranks: &[(4, 3), (29, 99)],
    ..PRIMARY_CHARACTER
};
// Installed archives are read before the TCP listener is announced.
const HOST_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);
/// `realm/store.rs` REPLY_HORIZON, the heartbeat record's expiry.
const STORE_REPLY_HORIZON: Duration = Duration::from_secs(90);
/// One 25 Hz host frame.
const FRAME: Duration = Duration::from_millis(40);

/// Allow `frames` game frames plus the ordinary socket timeout. The frame gate
/// drops missed ticks after a scheduling gap, so even a 100-frame event (4 s)
/// can exceed the 5 s socket timeout on a busy host.
fn read_scheduled(peer: &mut Inbound<TcpStream>, bytes: &mut [u8], frames: u32) {
    peer.get_mut()
        .set_read_timeout(Some(SOCKET_TIMEOUT + FRAME * frames))
        .unwrap();
    peer.read_exact(bytes).unwrap();
    peer.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
}
const CHARACTER_READY: [u8; 10] = [0x01, 0x00, 0x04, 0x00, 0x10, 0x00, 0x01, 0x00, 0x00, 0x02];
const ADMISSION_PING: [u8; 13] = [0x6d, 234, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const SAVED_SKILL_COUNT_OFFSET: usize = 0x2a;

/// The serve modes take the above-normal priority class on Windows (`main.rs` `frame_pacing`):
/// a starved host loses 25 Hz frames for good, which made frame-counted reads time out
/// under parallel load.
#[cfg(windows)]
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn serve_modes_run_above_normal_priority_on_windows() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("counter.save");
    let (server, address) = Host::start(Path::new(&data), &save, false, 1);
    let query = format!("(Get-Process -Id {}).PriorityClass", server.child.id());
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &query])
        .output()
        .expect("query the server priority class");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "AboveNormal");
    drop(connect(address, false));
    server.finish();
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn admit_tick_persist_disconnect_and_rejoin() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("counter.save");
    let (server, address) = Host::start(Path::new(&data), &save, false, 5);

    let mut wrong_hash = connect(address, false);
    wrong_hash.write_all(&logon(1)).unwrap();
    assert_eq!(wrong_hash.read(&mut [0]).unwrap(), 0);
    assert!(!save.exists());

    let mut wrong_version = connect(address, false);
    let ClientMessage::JoinGame(mut join) = ClientMessage::decode(&logon(GAME_HASH)).unwrap() else {
        panic!("shared logon encoder did not produce JoinGame");
    };
    join.version -= 1;
    wrong_version
        .write_all(&ClientMessage::JoinGame(join).encode())
        .unwrap();
    assert_eq!(wrong_version.read(&mut [0]).unwrap(), 0);
    assert!(!save.exists());

    // An in-game id before JoinAct is not a reason to close the connection.
    let mut early_command = ready(address, false);
    early_command.write_all(&command(b"increment")).unwrap();
    assert_quiet(&mut early_command, "early in-game command");
    early_command.get_ref().shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(early_command.read(&mut [0]).unwrap(), 0);
    assert!(!save.exists());

    let mut first = admitted(address, false, 0);
    let ping = MoveCommand::Ping { tick: 234, delay: 0 };
    first.write_all(&ping.encode()).unwrap();
    assert_eq!(
        receive(&mut first),
        ServerMessage::Motion(ServerMotion::Pong { module: 0 })
    );
    let increment = command(b"increment");
    first.write_all(&[increment.clone(), increment.clone()].concat()).unwrap();
    let first_frame = counter_reply(&mut first, 1);
    let second_frame = counter_reply(&mut first, 2);
    assert!(first_frame > 0 && second_frame >= first_frame);
    drop(first);

    let mut rejoined = admitted(address, false, 2);
    assert_eq!(fs::read_to_string(&save).unwrap(), "d2r-counter-v1\n2\n");
    let scale = env::var("D2_SERVER_TIME_SCALE")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(1);
    thread::sleep(Duration::from_millis((160 / scale).max(12)));
    rejoined.write_all(&command(b"status")).unwrap();
    assert!(counter_reply(&mut rejoined, 2) >= 2);
    finish_session(&mut rejoined, 3);
    server.finish();
    assert_eq!(fs::read_to_string(&save).unwrap(), "d2r-counter-v1\n3\n");

    let (restarted, address) = Host::start(Path::new(&data), &save, true, 2);
    let mut wrong_hash = connect(address, true);
    wrong_hash.write_all(&logon(1)).unwrap();
    assert_eq!(wrong_hash.read(&mut [0]).unwrap(), 0);
    let mut restored = admitted(address, true, 3);
    finish_session(&mut restored, 4);
    restarted.finish();
    assert_eq!(fs::read_to_string(&save).unwrap(), "d2r-counter-v1\n4\n");
}

#[test]
fn paired_counter_requires_both_options_and_distinct_profiles() {
    for (options, error) in [
        (
            &["--peer-profile", PEER_PROFILE][..],
            "--peer-profile and --peer-save are required together",
        ),
        (
            &["--peer-save", "peer.save"][..],
            "--peer-profile and --peer-save are required together",
        ),
        (
            &["--peer-profile", "testcounter", "--peer-save", "peer.save"][..],
            "paired counter profiles must be distinct",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_d2-server"))
            .args(["serve-counter", "--profile", PROFILE])
            .args(options)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), error);
    }
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn paired_counter_shares_frames_and_saves_profiles_independently() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("primary.save");
    let peer_save = directory.path().join("peer.save");
    for huffman in [false, true] {
        fs::write(&primary_save, "d2r-counter-v1\n7\n").unwrap();
        fs::write(&peer_save, "d2r-counter-v1\n40\n").unwrap();
        let (server, address) =
            Host::start_pair(Path::new(&data), &primary_save, &peer_save, huffman);

        let mut primary = admitted(address, huffman, 7);
        primary.write_all(&command(b"increment")).unwrap();
        let first = counter_reply(&mut primary, 8);
        primary.write_all(&command(b"increment")).unwrap();
        let before_peer = counter_reply(&mut primary, 9);
        assert!(first > 0 && before_peer > first);

        let mut peer = ready_profile(address, huffman, PEER_PROFILE);
        join_counter(&mut peer, 40);
        assert_catalogue(&mut peer, PAIRED_GAME, 2);
        primary.write_all(&command(b"status")).unwrap();
        peer.write_all(&command(b"increment")).unwrap();
        // Both commands follow the last primary reply. A per-connection frame
        // clock would restart when the second profile joins.
        assert!(counter_reply(&mut primary, 9) > before_peer);
        let peer_frame = counter_reply(&mut peer, 41);
        assert!(peer_frame > before_peer);

        finish_session(&mut primary, 10);
        assert_eq!(
            fs::read_to_string(&primary_save).unwrap(),
            "d2r-counter-v1\n10\n"
        );
        assert_eq!(
            fs::read_to_string(&peer_save).unwrap(),
            "d2r-counter-v1\n40\n"
        );
        assert_catalogue(&mut peer, PAIRED_GAME, 1);
        peer.write_all(&command(b"increment")).unwrap();
        let after_leave = counter_reply(&mut peer, 42);
        assert!(after_leave > peer_frame);

        let mut rejoined = admitted(address, huffman, 10);
        assert_catalogue(&mut rejoined, PAIRED_GAME, 2);
        rejoined.write_all(&command(b"status")).unwrap();
        assert!(counter_reply(&mut rejoined, 10) > after_leave);
        finish_session(&mut rejoined, 11);
        finish_session(&mut peer, 43);
        server.finish();
        assert_eq!(
            fs::read_to_string(&primary_save).unwrap(),
            "d2r-counter-v1\n11\n"
        );
        assert_eq!(
            fs::read_to_string(&peer_save).unwrap(),
            "d2r-counter-v1\n43\n"
        );
    }
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn send_character_bootstrap_after_join_act() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("TestHero.d2s");
    let (canonical, _) = character_save();
    let mut noncanonical_size = canonical.clone();
    noncanonical_size[715..717].copy_from_slice(&0xa501_u16.to_le_bytes());
    noncanonical_size[717] = 0x80;
    noncanonical_size[764] = 0x01;
    let sum = checksum(&noncanonical_size);
    noncanonical_size[12..16].copy_from_slice(&sum.to_le_bytes());

    // Expected prefix for the test identity and synthetic ranks in slots 4 and 29.
    let mut assignment = [0_u8; 26];
    assignment[..6].copy_from_slice(&[0x59, 0x01, 0x00, 0x00, 0x00, 0x01]);
    assignment[6..14].copy_from_slice(b"TestHero");
    let mut expected = assignment.to_vec();
    expected.extend_from_slice(&[0xaa, 0, 1, 0, 0, 0, 12, 105, 0x59, 0xf9, 0xff, 0x1f]);
    expected.extend_from_slice(&[0x76, 0, 1, 0, 0, 0]);
    expected.extend_from_slice(&[0x94, 10, 1, 0, 0, 0]);
    for (skill, level) in [
        (0_u16, 1), (2, 1), (1, 1), (217, 1), (218, 1),
        (219, 1), (220, 1), (3, 1), (40, 3), (65, 99),
    ] {
        expected.extend_from_slice(&skill.to_le_bytes());
        expected.push(level);
    }
    expected.extend_from_slice(&[0x0b, 0, 1, 0, 0, 0]);
    expected.push(0x5f);
    expected.extend_from_slice(&installed_owner_portal_flags().to_le_bytes());
    let hotkeys = (0..HOTKEY_SLOTS as u8)
        .flat_map(|slot| [0x7b, slot, 0, 0, 0xff, 0xff, 0xff, 0xff])
        .collect::<Vec<_>>();
    let prefix = expected;

    for (huffman, bytes) in [(false, canonical), (true, noncanonical_size)] {
        fs::write(&save, &bytes).unwrap();
        let (server, address) = Host::start_character(Path::new(&data), &save, huffman);
        // An egress load adds the changed stats after 0x5F and again after the hotkeys, then
        // the priming (no output without maximum life).
        let expected = match egress_load::expected() {
            Some(load) => [&prefix, load.stats(), &hotkeys, load.stats(), load.priming()].concat(),
            None => [prefix.as_slice(), &hotkeys].concat(),
        };

        let mut wrong_class = connect(address, huffman);
        let mut wrong_logon = character_logon();
        wrong_logon[7] = 0;
        wrong_class.write_all(&wrong_logon).unwrap();
        assert_eq!(wrong_class.read(&mut [0]).unwrap(), 0);

        let mut peer = connect(address, huffman);
        peer.write_all(&ADMISSION_PING).unwrap();
        assert_quiet(&mut peer, "pre-logon ping must leave the connection open and silent");
        request_character(&mut peer);
        assert_setup_disconnect_is_ignored(&mut peer);

        peer.write_all(&ADMISSION_PING).unwrap();
        let mut pong = [0; 33];
        peer.read_exact(&mut pong).unwrap();
        assert_eq!(pong[0], 0x8f);
        assert_eq!(pong[1..], [0; 32]);
        assert_quiet(&mut peer, "server advanced before JoinAct");
        peer.write_all(&[0x6b]).unwrap();
        let before_bootstrap = peer.frames();
        let mut observed = vec![0; expected.len()];
        peer.read_exact(&mut observed).unwrap();
        assert_eq!(observed, expected);
        assert_eq!(peer.frames() - before_bootstrap, usize::from(huffman));
        receive_ordinary_act_one(&mut peer);
        assert_quiet(&mut peer, "unexpected output after the initial act pair");
        let before_active_pong = peer.frames();
        expect_character_pong(&mut peer);
        assert_eq!(peer.frames() - before_active_pong, usize::from(huffman));
        if huffman {
            drop(peer);
        } else {
            bind_hotkeys(
                &mut peer,
                &[c2s::BindHotkey {
                    skill: 40,
                    left: false,
                    hotkey: 2,
                    item_id: u32::MAX,
                }],
            );
            leave_character(&mut peer);
        }
        server.finish();
        assert_eq!(fs::read(&save).unwrap(), bytes);
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "default character host created an output file"
        );
    }
}

#[test]
fn character_executable_places_a_prepared_owner_and_readmits_after_leave() {
    const NAME: &str = "RoomWitness";
    const SKILL: u16 = 5;
    const SLOT: u8 = 5;
    let data = authored_room::authored_character_archives();
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("RoomWitness.d2s");
    let snapshot = dir.path().join("room-snapshot.d2s");
    let (mut original, _) = CharacterFixture {
        name: NAME,
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    }
    .save(false);
    original[0x24] = 0;
    original[0x2b] = 1;
    assert!(original.ends_with(b"jfkf\0"));
    original.truncate(original.len() - b"jfkf\0".len());
    for slot in 0..HOTKEY_SLOTS {
        set_fixture_hotkey(&mut original, slot, [0xff, 0xff, 0, 0]);
    }
    set_fixture_hotkey(&mut original, 0, [0, 0x80, 0, 0]);
    finalize_character_save(&mut original);
    fs::write(&save, &original).unwrap();

    let start = |input: &Path, huffman, entry_x, entry_y| {
        let mut command = Host::character_command(data.path(), input, huffman, 2);
        command
            .arg("--prepared-room")
            .args(["4", "0", "0", "1", "1", "17", "23", entry_x, entry_y, "128"]);
        command
    };
    let mut assignment = [0_u8; 26];
    assignment[..6].copy_from_slice(&[0x59, 1, 0, 0, 0, 0]);
    assignment[6..6 + NAME.len()].copy_from_slice(NAME.as_bytes());
    let placement = [
        0x07, 17, 0, 23, 0, 1, // Room at tile (17, 23) in area 1.
        0x15, 0, 1, 0, 0, 0, 87, 0, 118, 0, 1, // The assigned owner at subtile (87, 118).
    ];
    let writer_act = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I, town 1.
        0x53, 3, 0, 0, 0, 61, 0, 0, 0, 1, // Cycle 3, tick 61, eclipse on.
    ];
    let reader_act = [
        0x03, 0, 0x10, 0x32, 0x54, 0x76, 1, 0, 0xef, 0xcd, 0xab, 0x89, // Act I, town 1.
        0x53, 4, 0, 0, 0, 93, 0, 0, 0, 0, // Cycle 4, tick 93, eclipse off.
    ];
    let join = |address, huffman, restored, act_packets: &[u8; 22]| {
        let mut peer = connect(address, huffman);
        send_character_logon(&mut peer, NAME, 0);
        expect_classic_ready(&mut peer, false);
        let before_bootstrap = peer.frames();
        peer.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
            .unwrap();
        let mut observed = [0; 26];
        peer.read_exact(&mut observed).unwrap();
        assert_eq!(observed, assignment);
        for opcode in [0xaa, 0x76] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        assert_eq!(
            receive(&mut peer),
            ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
                unit_id: 1,
                skills: vec![
                    s2c::SkillLevel { skill: 0, level: 1 },
                    s2c::SkillLevel {
                        skill: SKILL,
                        level: 3,
                    },
                ],
            })
        );
        for opcode in [0x0b, 0x5f] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        assert_eq!(
            receive(&mut peer),
            ServerMessage::SkillHotkey(s2c::SkillHotkey {
                slot: 0,
                skill: 0,
                hand: 8,
                item_id: u32::MAX,
            })
        );
        if restored {
            assert_eq!(
                receive(&mut peer),
                ServerMessage::SkillHotkey(s2c::SkillHotkey {
                    slot: SLOT,
                    skill: SKILL,
                    hand: 0,
                    item_id: u32::MAX,
                })
            );
        }
        let mut observed = [0; 22];
        peer.read_exact(&mut observed).unwrap();
        assert_eq!(&observed, act_packets);
        let mut observed = [0; 17];
        peer.read_exact(&mut observed).unwrap();
        assert_eq!(observed, placement);
        assert_eq!(peer.frames() - before_bootstrap, usize::from(huffman));
        let before_ready = peer.frames();
        expect_load_complete(&mut peer, before_ready, huffman);
        peer
    };

    let mut command = start(&save, true, "87", "118");
    command
        .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
        .args(["--prepared-neighborhood", "single-room"])
        .arg("--save-out")
        .arg(&snapshot);
    let before = SystemTime::now();
    let (writer, address) = Host::spawn(command);
    let mut peer = join(address, true, false, &writer_act);
    peer.write_all(
        &ClientMessage::BindHotkey(c2s::BindHotkey {
            skill: SKILL,
            left: false,
            hotkey: u16::from(SLOT),
            item_id: u32::MAX,
        })
        .encode(),
    )
    .unwrap();
    // The active frame applies the bind before it emits this Pong.
    expect_character_pong(&mut peer);
    assert!(!snapshot.exists());
    peer.get_mut().shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(peer.read(&mut [0]).unwrap(), 0, "unexpected data after FIN");
    drop(peer);
    let written = fs::read(&snapshot).unwrap();
    assert_terminal_snapshot(
        &written,
        &original,
        &[(usize::from(SLOT), [5, 0, 0, 0])],
        before,
        SystemTime::now(),
    );

    let mut peer = join(address, true, false, &writer_act);
    expect_character_pong(&mut peer);
    leave_character(&mut peer);
    let ends: Vec<_> = writer
        .finish_with_output()
        .into_iter()
        .filter(|line| line.starts_with("session ended: "))
        .collect();
    assert_eq!(ends, ["session ended: Disconnected", "session ended: Left"]);
    assert_eq!(fs::read(&snapshot).unwrap(), written);
    assert_eq!(fs::read(&save).unwrap(), original);

    let files_before_readmission = fs::read_dir(dir.path()).unwrap().count();
    let mut command = start(&snapshot, false, "87", "118");
    command
        .args(["--prepared-act", "1985229328", "2309737967", "4", "93", "0"])
        .args(["--prepared-neighborhood", "single-room"]);
    let (reader, address) = Host::spawn(command);
    for _ in 0..2 {
        let mut peer = join(address, false, true, &reader_act);
        expect_character_pong(&mut peer);
        leave_character(&mut peer);
    }
    reader.finish();
    assert_eq!(fs::read(&snapshot).unwrap(), written);
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        files_before_readmission
    );

    let blocked_output = dir.path().join("blocked.d2s");
    let mut blocked = start(&save, false, "85", "115");
    blocked.arg("--save-out").arg(&blocked_output);
    assert_host_startup_rejected(blocked, "prepared entry is blocked");
    assert!(!blocked_output.exists());
    assert!(!blocked_output.with_added_extension("lock").exists());
    assert_eq!(fs::read(&save).unwrap(), original);
}

#[test]
fn character_executable_initializes_authored_fresh_save_and_rejoins() {
    const EMPTY_ITEMS: &[u8] = b"JM\0\0JM\0\0jfkf\0";
    const CARRIED_ITEM: &[u8] = b"JM\x10\x00\x20\x00\x65\x00\x24\x82\x17\xa7\x07\x02";
    // Strength 42 takes ten value bits. Experience takes 32 value bits.
    const TEMPLATE_STATS: &[u8] = b"gf\x00\x54\x68\x20\x4d\x00\x00\xf0\x1f";
    const INITIAL_STATS: &[u8] = b"gf\x00\x54\x68\x00\x00\x00\x00\xf0\x1f";

    let data = authored_room::authored_character_archives_with_loot(true);
    let stat_cost = b"ID\tStat\tSave Bits\tCSvBits\tSend Bits\tSend Param Bits\tSigned\tCSvParam\n\
        0\tstrength\t0\t10\t0\t0\t0\t0\n\
        13\texperience\t0\t32\t0\t0\t0\t0\n\
        172\talignment\t0\t0\t2\t0\t0\t0\n";
    authored_room::write_archive(
        data.path().join("d2exp.mpq"),
        &[(r"data\global\excel\itemstatcost.txt", stat_cost)],
    );
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("fresh.d2s");
    let template_path = directory.path().join("template.d2s");
    let output = directory.path().join("initialized.d2s");
    let character = CharacterFixture {
        name: "FreshWitness",
        class_id: 0,
        strength: Some(42),
        ranks: &[(4, 3), (7, 6)],
    };
    let mut fresh = vec![0; HEADER_LEN];
    fresh[..4].copy_from_slice(&MAGIC);
    fresh[4..8].copy_from_slice(&VERSION.to_le_bytes());
    fresh[20..20 + character.name.len()].copy_from_slice(character.name.as_bytes());
    fresh[0x24] = 0x21;
    fresh[0x2b] = 1;
    fresh[0x34..0x38].copy_from_slice(&0x7341_025b_u32.to_le_bytes());
    fresh[0xab..0xaf].copy_from_slice(&0x115e_eda3_u32.to_le_bytes());
    finalize_character_save(&mut fresh);
    fs::write(&input, &fresh).unwrap();

    let mut template = CharacterFixture {
        name: "SeedProfile",
        ..character
    }
    .realm_save(1);
    template[0x25] = 3;
    template[345] = 1;
    template[643] = 2;
    template[717] = 4;
    assert_eq!(
        &template[STATS_OFFSET..STATS_OFFSET + 6],
        b"gf\x00\x54\xf8\x0f"
    );
    template.splice(
        STATS_OFFSET..STATS_OFFSET + 6,
        TEMPLATE_STATS.iter().copied(),
    );
    assert!(template.ends_with(EMPTY_ITEMS));
    template.truncate(template.len() - EMPTY_ITEMS.len());
    template.extend_from_slice(b"JM\x01\x00");
    template.extend_from_slice(CARRIED_ITEM);
    template.extend_from_slice(b"JM\0\0jfkf\0");
    finalize_character_save(&mut template);
    fs::write(&template_path, &template).unwrap();

    let command = |input: &Path, huffman| {
        let mut command = Host::character_command(data.path(), input, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"]);
        command
    };
    let join = |mut peer: Inbound<TcpStream>, huffman| {
        send_join_act(&mut peer);
        let unbound: [ExpectedHotkey; HOTKEY_SLOTS] =
            std::array::from_fn(|slot| (slot as u8, None));
        assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &unbound, 0);
        let in_bootstrap = peer.frames();
        assert_eq!(
            receive(&mut peer),
            ServerMessage::LoadAct(s2c::LoadAct {
                act: 0,
                game_seed: 0x8123_4567,
                town_area: 1,
                object_seed: 0xfedc_ba98,
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::ActTimer(s2c::ActTimer {
                index: 3,
                ticks: 61,
                eclipse: 1
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::RoomAdd(s2c::RoomAdd {
                x: 19,
                y: 29,
                area: 1
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::Reassign(s2c::Reassign {
                unit_type: 0,
                unit_id: 1,
                x: 99,
                y: 145,
                reassign: 1
            })
        );
        assert_eq!(peer.frames(), in_bootstrap);
        expect_load_complete(&mut peer, in_bootstrap, huffman);
        peer
    };

    let mut initialize = command(&input, false);
    initialize
        .arg("--initialize-fresh")
        .arg(&template_path)
        .arg("--save-out")
        .arg(&output);
    let (writer, address) = Host::spawn(initialize);
    assert!(!output.exists());
    let peer = ready_saved_character(address, false, false, character);
    assert!(!output.exists(), "fresh logon published before JoinAct");
    let mut peer = join(peer, false);
    expect_character_pong(&mut peer);
    assert!(
        !output.exists(),
        "active fresh character published before leave"
    );
    let before = SystemTime::now();
    leave_character(&mut peer);
    writer.finish();

    let mut expected = fresh.clone();
    expected[0x24] = 0x20;
    expected[0x2a] = 30;
    expected[0xa8] = 0x80;
    for record in expected[0x38..0x88].chunks_exact_mut(4) {
        record.copy_from_slice(&[0xff, 0xff, 0, 0]);
    }
    expected.resize(STATS_OFFSET, 0);
    expected[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
    expected[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
    for offset in [641, 665, 689] {
        expected[offset..offset + 2].copy_from_slice(b"\x02\x01");
    }
    expected[713..717].copy_from_slice(b"\x01\x77\x34\x00");
    // The saved stat list omits zero experience.
    expected.extend_from_slice(&make_save_file_rules::make_save_file_stats(
        INITIAL_STATS,
        fixture_stat_width,
    ));
    expected.extend_from_slice(b"if");
    let mut ranks = [0; 30];
    ranks[4] = 3;
    ranks[7] = 6;
    expected.extend_from_slice(&ranks);
    expected.extend_from_slice(EMPTY_ITEMS);
    finalize_character_save(&mut expected);
    let initialized = fs::read(&output).unwrap();
    assert_terminal_snapshot(&initialized, &expected, &[], before, SystemTime::now());

    let (reader, address) = Host::spawn(command(&output, true));
    let restored = ready_saved_character(address, true, false, character);
    let mut restored = join(restored, true);
    expect_character_pong(&mut restored);
    leave_character(&mut restored);
    reader.finish();
    assert_eq!(fs::read(&input).unwrap(), fresh);
    assert_eq!(fs::read(&template_path).unwrap(), template);
    assert_eq!(fs::read(&output).unwrap(), initialized);
    let mut paths: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            input,
            output,
            directory.path().join("initialized.d2s.lock"),
            template_path,
        ]
    );
}

#[test]
fn fresh_classic_executable_selects_unbound_left_hand_and_cold_restores_it() {
    const NAME: &str = "LeftWitness";
    const SELECT_LEFT: [u8; 9] = [0x3c, 7, 0, 0, 0x80, 0xff, 0xff, 0xff, 0xff];
    const LEFT_SELECTED: [u8; 13] = [0x23, 0, 1, 0, 0, 0, 1, 7, 0, 0xff, 0xff, 0xff, 0xff];
    const RIGHT_SELECTED: [u8; 13] = [0x23, 0, 1, 0, 0, 0, 0, 6, 0, 0xff, 0xff, 0xff, 0xff];
    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, 0x53, 3, 0, 0, 0, 61, 0, 0,
        0, 1, 0x07, 19, 0, 29, 0, 1, 0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1,
    ];

    let data = authored_vitals_archives();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("fresh.d2s");
    let template_path = directory.path().join("template.d2s");
    let output = directory.path().join("selected.d2s");
    let template_character = CharacterFixture {
        name: "LeftPreset",
        class_id: 0,
        strength: None,
        ranks: &[(5, 2), (6, 3)],
    };
    let mut template = template_character.realm_save(1);
    template[0x24] = 0;
    assert!(template.ends_with(b"JM\0\0JM\0\0jfkf\0"));
    template.truncate(template.len() - b"jfkf\0".len());
    assert_eq!(&template[STATS_OFFSET..STATS_OFFSET + 4], b"gf\xff\x01");
    finalize_character_save(&mut template);
    fs::write(&template_path, &template).unwrap();

    let mut fresh = vec![0; HEADER_LEN];
    fresh[..4].copy_from_slice(&MAGIC);
    fresh[4..8].copy_from_slice(&VERSION.to_le_bytes());
    fresh[20..20 + NAME.len()].copy_from_slice(NAME.as_bytes());
    fresh[0x24] = 1;
    fresh[0x2b] = 1;
    fresh[0x34..0x38].copy_from_slice(&0x3551_820d_u32.to_le_bytes());
    for record in fresh[0x38..0x88].chunks_exact_mut(4) {
        record.copy_from_slice(&[0xff, 0xff, 0, 0]);
    }
    finalize_character_save(&mut fresh);
    fs::write(&input, &fresh).unwrap();

    let command = |input: &Path, huffman| {
        let mut command = Host::character_command(data.path(), input, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"]);
        command
    };
    let expect_selection = |peer: &mut Inbound<TcpStream>, expected: [u8; 13]| {
        let mut packet = [0; 13];
        peer.read_exact(&mut packet).unwrap();
        assert_eq!(packet, expected);
    };
    let join = |address, huffman, restore_selections| {
        let mut peer = connect(address, huffman);
        send_character_logon(&mut peer, NAME, 0);
        expect_classic_ready(&mut peer, false);
        let before_bootstrap = peer.frames();
        send_join_act(&mut peer);
        let mut name = vec![0; 16];
        name[..NAME.len()].copy_from_slice(NAME.as_bytes());
        assert_eq!(
            receive(&mut peer),
            ServerMessage::CreatePlayer(s2c::CreatePlayer {
                unit_id: 1,
                class_id: 0,
                name,
                x: 0,
                y: 0
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::AddState(s2c::AddState {
                unit_type: 0,
                unit_id: 1,
                stats: vec![0x69, 0x59, 0xf9, 0xff, 0x1f],
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
                unit_type: 0,
                unit_id: 1
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
                unit_id: 1,
                skills: vec![
                    s2c::SkillLevel { skill: 0, level: 1 },
                    s2c::SkillLevel { skill: 6, level: 2 },
                    s2c::SkillLevel { skill: 7, level: 3 }
                ],
            })
        );
        if restore_selections {
            expect_selection(&mut peer, LEFT_SELECTED);
            expect_selection(&mut peer, RIGHT_SELECTED);
        }
        assert_eq!(
            receive(&mut peer),
            ServerMessage::GameHandshake(s2c::GameHandshake {
                unit_type: 0,
                unit_id: 1
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::PortalFlags(s2c::PortalFlags { flags: 0 })
        );
        if restore_selections {
            expect_selection(&mut peer, LEFT_SELECTED);
            expect_selection(&mut peer, RIGHT_SELECTED);
        }
        // Exact placement rejects any extra selection (including a default for either unbound hand).
        let mut placement = [0; PLACEMENT.len()];
        peer.read_exact(&mut placement).unwrap();
        assert_eq!(placement, PLACEMENT);
        assert_eq!(peer.frames() - before_bootstrap, usize::from(huffman));
        expect_load_complete_unframed(&mut peer);
        assert_eq!(peer.frames() - before_bootstrap, 2 * usize::from(huffman));
        peer
    };

    let mut fresh_command = command(&input, false);
    fresh_command
        .arg("--initialize-fresh")
        .arg(&template_path)
        .arg("--save-out")
        .arg(&output);
    let (writer, address) = Host::spawn(fresh_command);
    let mut peer = join(address, false, false);
    expect_character_pong(&mut peer);
    assert!(!output.exists());
    peer.write_all(&SELECT_LEFT).unwrap();
    expect_selection(&mut peer, LEFT_SELECTED);
    expect_character_pong(&mut peer);

    let select = |skill, hand, source| {
        ClientMessage::SelectSkill(c2s::SelectSkill {
            skill,
            hand,
            source,
        })
        .encode()
    };
    let select_right = select(6, 0, u32::MAX);
    assert_eq!(select_right, [0x3c, 6, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
    for _ in 0..2 {
        peer.write_all(&select_right).unwrap();
        expect_selection(&mut peer, RIGHT_SELECTED);
    }
    for invalid in [
        select(7, 0x8001, u32::MAX),
        select(7, 0, 1),
        select(8, 0, u32::MAX),
    ] {
        peer.write_all(&invalid).unwrap();
    }
    // A second Pong fences application replies queued after the first Pong.
    expect_character_pong(&mut peer);
    expect_character_pong(&mut peer);
    assert!(!output.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    writer.finish();

    let mut expected = template.clone();
    expected[..HEADER_LEN].copy_from_slice(&fresh);
    expected[0x24] = 0;
    expected[0x2a] = 30;
    expected[0xa8] = 0x80;
    expected[0x78..0x7c].copy_from_slice(&[7, 0, 0, 0]);
    expected[0x7c..0x80].copy_from_slice(&[6, 0, 0, 0]);
    finalize_character_save(&mut expected);
    let written = fs::read(&output).unwrap();
    assert_terminal_snapshot(&written, &expected, &[], before, SystemTime::now());

    let (reader, address) = Host::spawn(command(&output, true));
    let mut restored = join(address, true, true);
    expect_character_pong(&mut restored);
    leave_character(&mut restored);
    reader.finish();
    assert_eq!(fs::read(&input).unwrap(), fresh);
    assert_eq!(fs::read(&template_path).unwrap(), template);
    assert_eq!(fs::read(&output).unwrap(), written);
}

#[test]
fn scalar_character_executable_opens_waypoint_and_cold_restores_history() {
    const WAYPOINT_ID: u32 = 0x1122_3344;
    const TARGET_ID: u32 = 0x2233_4455;
    const TARGET_CLASS: u16 = 0x1235;
    const UNCHANGED_STRENGTH: &[u8] = b"gf\x00\x54\xf8\x0f";
    const ASSIGNMENT: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 0x62, 0, 0x91, 0, 2, 0,
    ];
    const ORIGINAL_NORMAL: [u16; 8] = [
        0x0102, 0x0004, 0x0008, 0xa580, 0x55aa, 0x0f0f, 0x8001, 0xbeef,
    ];
    const FIRST_MENU: [u8; 21] = [
        0x63, 0x44, 0x33, 0x22, 0x11, 0x02, 0x01, 0x25, 0, 0x08, 0, 0x80, 0xa5, 0xaa, 0x55, 0x0f,
        0x0f, 0x01, 0x80, 0xef, 0xbe,
    ];
    const COLD_MENU: [u8; 21] = [
        0x63, 0x44, 0x33, 0x22, 0x11, 0x02, 0x01, 0x25, 0, 0x48, 0, 0x80, 0xa5, 0xaa, 0x55, 0x0f,
        0x0f, 0x01, 0x80, 0xef, 0xbe,
    ];
    let data_for = |slot| {
        let data = authored_room::authored_character_archives();
        let mut levels = vec![0; 4 + 2 * 0x220];
        levels[..4].copy_from_slice(&2_u32.to_le_bytes());
        let town = 4 + 0x220;
        levels[town..town + 2].copy_from_slice(&1_u16.to_le_bytes());
        levels[town + 0xe4] = slot;
        let stat_cost = b"ID\tStat\tCSvBits\tCSvParam\tSaved\tCSvSigned\tSave Bits\tSave Add\tSave Param Bits\tSend Bits\tSend Param Bits\tSigned\tValShift\tfMin\tfCallback\top\top stat1\top stat2\top stat3\n\
             0\tstrength\t10\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t\t\t\n\
             172\talignment\t0\t0\t0\t0\t0\t0\t0\t2\t0\t0\t0\t0\t0\t0\t\t\t\n";
        authored_room::write_archive(
            data.path().join("d2exp.mpq"),
            &[
                (r"data\global\excel\levels.bin", &levels),
                (r"data\global\excel\itemstatcost.txt", stat_cost),
            ],
        );
        data
    };
    let writer_data = data_for(5);
    let reader_data = data_for(22);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("Waypoint.d2s");
    let output = directory.path().join("waypoint-snapshot.d2s");
    let character = CharacterFixture {
        name: "WayWitness",
        class_id: 0,
        strength: Some(42),
        ranks: &[(4, 3)],
    };
    let mut original = character.realm_save(1);
    let strength = STATS_OFFSET..STATS_OFFSET + UNCHANGED_STRENGTH.len();
    assert_eq!(&original[strength.clone()], UNCHANGED_STRENGTH);
    for (bytes, word) in original[641..657].chunks_exact_mut(2).zip(ORIGINAL_NORMAL) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    original[667..672].copy_from_slice(&[0x91, 0x37, 0x55, 0x01, 0x18]);
    original[691..696].copy_from_slice(&[0x52, 0xb4, 0x63, 0xfe, 0x21]);
    original.extend_from_slice(b"\xd3\x0a\x57\xe2");
    finalize_character_save(&mut original);
    fs::write(&input, &original).unwrap();

    let command = |data: &Path, save: &Path, huffman| {
        let mut command = Host::character_command(data, save, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "146",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"])
            .args(["--prepared-waypoint", "98", "145", "287454020", "4660", "1"]);
        command
    };
    let join = |address, huffman| {
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
        let before_ready = peer.frames();
        for opcode in [0x03, 0x53] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        assert_eq!(
            receive(&mut peer),
            ServerMessage::RoomAdd(s2c::RoomAdd {
                x: 19,
                y: 29,
                area: 1
            })
        );
        let mut assignment = [0; ASSIGNMENT.len()];
        peer.read_exact(&mut assignment).unwrap();
        assert_eq!(assignment, ASSIGNMENT);
        assert_eq!(
            receive(&mut peer),
            ServerMessage::Reassign(s2c::Reassign {
                unit_type: 0,
                unit_id: 1,
                x: 99,
                y: 146,
                reassign: 1
            })
        );
        assert_eq!(peer.frames(), before_ready);
        expect_load_complete(&mut peer, before_ready, huffman);
        peer
    };
    let interact = |unit_id| {
        ClientMessage::Interact(c2s::Interact {
            unit_type: 2,
            unit_id,
        })
        .encode()
    };
    let close = |waypoint_id| {
        ClientMessage::Waypoint(c2s::Waypoint {
            waypoint_id,
            area: 0x9a6f_0000,
        })
        .encode()
    };
    let open = interact(WAYPOINT_ID);
    let close_current = close(WAYPOINT_ID);
    assert_eq!(open, [0x13, 2, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
    assert_eq!(
        close_current,
        [0x49, 0x44, 0x33, 0x22, 0x11, 0, 0, 0x6f, 0x9a]
    );
    let fence = |peer: &mut Inbound<TcpStream>| {
        // The second reply follows the owner work that comes after the first.
        expect_character_pong(peer);
        expect_character_pong(peer);
    };
    let approach = |peer: &mut Inbound<TcpStream>| {
        peer.write_all(&[0x01, 0x63, 0, 0x91, 0]).unwrap();
        fence(peer);
    };
    let expect_menu = |peer: &mut Inbound<TcpStream>, expected: &[u8; 21]| {
        let mut actual = [0; 21];
        peer.read_exact(&mut actual).unwrap();
        assert_eq!(&actual, expected);
        let expected_words = expected[5..]
            .chunks_exact(2)
            .map(|word| u16::from_le_bytes([word[0], word[1]]))
            .collect();
        assert_eq!(
            ServerMessage::decode(&actual).unwrap(),
            ServerMessage::WaypointMenu(s2c::WaypointMenu {
                unit_id: WAYPOINT_ID,
                data: expected_words
            })
        );
    };

    let mut write = command(writer_data.path(), &input, false);
    write
        .arg("--save-out")
        .arg(&output)
        .args([
            "--prepared-encounter",
            "98",
            "146",
            "4",
            "256",
            "4096",
            "1500",
            "0",
            "0",
        ])
        .arg("--prepared-target")
        .arg(TARGET_ID.to_string())
        .arg(TARGET_CLASS.to_string())
        .args(["4", "1", "3"])
        .args(["--prepared-target-reward", "0", "77"]);
    let (writer, address) = Host::spawn(write);
    assert!(!output.exists());
    let mut peer = join(address, false);
    assert_eq!(
        receive(&mut peer),
        ServerMessage::AssignNpc(s2c::AssignNpc {
            unit_id: TARGET_ID,
            class_id: TARGET_CLASS,
            x: 98,
            y: 146,
            life: 128,
            bits: vec![1],
        })
    );
    assert_eq!(
        receive(&mut peer),
        ServerMessage::StatWord(s2c::StatWord {
            stat: 6,
            value: 256
        })
    );
    peer.write_all(&open).unwrap();
    fence(&mut peer); // The diagonal entry point is outside reach one.
    approach(&mut peer);
    for ignored in [interact(WAYPOINT_ID + 1), close_current.clone()] {
        peer.write_all(&ignored).unwrap();
        fence(&mut peer);
    }
    peer.write_all(&open).unwrap();
    expect_menu(&mut peer, &FIRST_MENU);
    assert!(!output.exists());
    peer.write_all(&open).unwrap();
    fence(&mut peer);
    peer.write_all(&close(WAYPOINT_ID + 1)).unwrap();
    peer.write_all(&open).unwrap();
    fence(&mut peer);

    // Low 16 bits zero close the current menu. The stale repeat stays silent.
    peer.write_all(&close_current).unwrap();
    fence(&mut peer);
    peer.write_all(&close_current).unwrap();
    fence(&mut peer);
    peer.write_all(&open).unwrap();
    expect_menu(&mut peer, &FIRST_MENU);
    peer.write_all(&close_current).unwrap();
    fence(&mut peer);
    assert!(!output.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    writer.finish();

    let mut expected = original.clone();
    expected[643..648].copy_from_slice(&[0x25, 0, 0x08, 0, 0x80]);
    // Loading stops after the golem section, so the next save drops the suffix.
    expected.truncate(expected.len() - 4);
    finalize_character_save(&mut expected);
    let written = fs::read(&output).unwrap();
    assert_eq!(&written[strength], UNCHANGED_STRENGTH);
    assert_terminal_snapshot(&written, &expected, &[], before, SystemTime::now());

    let (reader, address) = Host::spawn(command(reader_data.path(), &output, true));
    let mut restored = join(address, true);
    approach(&mut restored);
    restored.write_all(&open).unwrap();
    expect_menu(&mut restored, &COLD_MENU);
    restored.write_all(&close_current).unwrap();
    fence(&mut restored);
    leave_character(&mut restored);
    reader.finish();
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read(&output).unwrap(), written);
}

#[test]
fn scalar_character_executable_crosses_prepared_rooms_and_readmits() {
    const WIDTH: usize = 24;
    // Original version-zero DS1 with one row and a floor on each cell.
    let mut ds1 = vec![0; 12 + 5 * WIDTH * 4];
    ds1[4..8].copy_from_slice(&((WIDTH - 1) as u32).to_le_bytes());
    let floor = 12 + WIDTH * 4..12 + 2 * WIDTH * 4;
    for cell in ds1[floor.clone()].chunks_exact_mut(4) {
        cell.copy_from_slice(&0x0050_0002_u32.to_le_bytes());
    }
    let data = authored_room::authored_character_archives_with_ds1(&ds1);
    let mut clear_ds1 = ds1.clone();
    for cell in clear_ds1[floor].chunks_exact_mut(4) {
        cell.copy_from_slice(&0x0090_0002_u32.to_le_bytes());
    }
    let seeded_data = authored_room::authored_character_archives_with_seeded_ds1(&ds1, &clear_ds1);
    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("RoomCross.d2s");
    let character = CharacterFixture {
        name: "RoomCross",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let original = character.realm_save(1);
    fs::write(&save, &original).unwrap();

    let room_add = |[x, y]: [u16; 2]| ServerMessage::RoomAdd(s2c::RoomAdd { x, y, area: 1 });
    let join = |address, huffman| {
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
        let placement_frame = peer.frames();
        assert_eq!(
            receive(&mut peer),
            ServerMessage::LoadAct(s2c::LoadAct {
                act: 0,
                game_seed: 0x8123_4567,
                town_area: 1,
                object_seed: 0xfedc_ba98,
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::ActTimer(s2c::ActTimer {
                index: 3,
                ticks: 61,
                eclipse: 1,
            })
        );
        for tile in [[17, 23], [23, 23], [29, 23]] {
            assert_eq!(receive(&mut peer), room_add(tile));
        }
        assert_eq!(
            receive(&mut peer),
            ServerMessage::Reassign(s2c::Reassign {
                unit_type: 0,
                unit_id: 1,
                x: 143,
                y: 115,
                reassign: 1,
            })
        );
        assert_eq!(peer.frames(), placement_frame);
        expect_load_complete(&mut peer, placement_frame, huffman);
        peer
    };
    let walk = |peer: &mut Inbound<TcpStream>, x, y| {
        peer.write_all(&ClientMessage::Move(MoveCommand::Walk(Position { x, y })).encode())
            .unwrap();
    };

    let start = |archive_path: &Path, huffman: bool, sessions: usize, selector: &[&str]| {
        let mut command = Host::character_command(archive_path, &save, huffman, sessions);
        command
            .arg("--prepared-room")
            .args(selector)
            .args(["0", "0", "24", "1", "17", "23", "143", "115", "128"])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"]);
        for x in ["0", "6", "12", "18"] {
            command.args(["--prepared-room-rect", x, "0", "6", "1"]);
        }
        command
    };

    // The explicit Raw and Huffman hosts each admit two peers in sequence.
    // The seeded Raw startup draws physical slot 2 from the resolved Files=3.
    for (archive_path, huffman, sessions, selector) in [
        (data.path(), false, 2, &["4"][..]),
        (data.path(), true, 2, &["4"][..]),
        (seeded_data.path(), false, 1, &["seeded", "3"][..]),
    ] {
        let command = start(archive_path, huffman, sessions, selector);
        let (host, address) = Host::spawn(command);
        let mut peer = join(address, huffman);

        // The target tile is free, but the path crosses the blocked subtile
        // (145, 115). Each Pong is sent before that frame's room advance.
        // Four separate replies fence the three steps of a mistaken route.
        walk(&mut peer, 146, 115);
        for _ in 0..4 {
            expect_character_pong(&mut peer);
        }

        // First walk to the clear row while staying in room B. Its two steps
        // have completed by the third reply, without any visibility changes.
        walk(&mut peer, 143, 117);
        for _ in 0..3 {
            expect_character_pong(&mut peer);
        }

        let before_crossing = peer.frames();
        walk(&mut peer, 145, 117);
        assert_eq!(receive(&mut peer), room_add([35, 23]));
        assert_eq!(
            receive(&mut peer),
            ServerMessage::RoomRemove(s2c::RoomRemove {
                x: 17,
                y: 23,
                area: 1,
            })
        );
        assert_eq!(peer.frames() - before_crossing, usize::from(huffman));
        expect_character_pong(&mut peer);
        leave_character(&mut peer);

        if sessions == 2 {
            let mut rejoined = join(address, huffman);
            expect_character_pong(&mut rejoined);
            leave_character(&mut rejoined);
        }
        host.finish();
        assert_eq!(fs::read(&save).unwrap(), original);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    // This seed selects empty slot 1. Both neighboring slots can open the same
    // entry, so a fallback would reach the listener instead of refusing startup.
    let refused_save = directory.path().join("seeded-refused.d2s");
    let mut refused = start(seeded_data.path(), false, 1, &["seeded", "4"]);
    refused.arg("--save-out").arg(&refused_save);
    assert_host_startup_rejected(
        refused,
        r"data\global\excel\lvlprest.bin from d2data.mpq, ordinal 2, slot 1 is empty",
    );
    assert!(!refused_save.exists());
    assert!(!refused_save.with_added_extension("lock").exists());
    assert_eq!(fs::read(&save).unwrap(), original);
}

#[test]
fn scalar_character_executable_encounter_updates_owner_without_input() {
    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I, town 1.
        0x53, 3, 0, 0, 0, 61, 0, 0, 0, 1, // Cycle 3, tick 61, eclipse on.
        0x07, 19, 0, 29, 0, 1, // Single complete room at tile (19, 29).
        0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1, // Owner at subtile (99, 145).
    ];
    let character = CharacterFixture {
        name: "RoomEncounter",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let run = |data: &Path, save: &Path, huffman: bool, confirmed_vitals: bool| {
        let initial_life_q8: u16 = match (confirmed_vitals, huffman) {
            (true, _) => 0x0700,
            (false, true) => 0x0100,
            (false, false) => 0x0200,
        };
        let owner_life_q8 = initial_life_q8.to_string();
        let mut command = Host::character_command(data, save, huffman, 2);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"])
            .args([
                "--prepared-encounter",
                "98",
                "145",
                "4",
                &owner_life_q8,
                "3",
                "3",
                "1",
                "0",
            ]);
        let (host, address) = Host::spawn(command);
        for _ in 0..2 {
            let mut peer = if confirmed_vitals {
                let mut peer = connect(address, huffman);
                send_character_logon(&mut peer, character.name, character.class_id);
                expect_classic_ready(&mut peer, false);
                peer
            } else {
                ready_saved_character(address, huffman, false, character)
            };
            send_join_act(&mut peer);
            assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
            let bootstrap_frame = peer.frames();
            let mut placement = [0; PLACEMENT.len()];
            peer.read_exact(&mut placement).unwrap();
            assert_eq!(placement, PLACEMENT);
            assert_eq!(peer.frames(), bootstrap_frame);
            expect_load_complete(&mut peer, bootstrap_frame, huffman);

            // No client command follows JoinAct until all life changes are received.
            let frame = peer.frames();
            assert_eq!(
                receive(&mut peer),
                ServerMessage::StatWord(s2c::StatWord {
                    stat: 6,
                    value: initial_life_q8,
                })
            );
            assert_eq!(peer.frames() - frame, usize::from(huffman));
            if confirmed_vitals {
                for life in [6, 5, 3, 2, 1] {
                    let expected = [
                        0x95, life, 0x80, 0x08, 0xc0, 0x05, 0x60, 0x0c, 0x20, 0x12, 0, 0, 0,
                    ];
                    let frame = peer.frames();
                    let mut wire = [0; 13];
                    peer.read_exact(&mut wire).unwrap();
                    assert_eq!(wire, expected);
                    assert_eq!(peer.frames() - frame, usize::from(huffman));
                    assert_eq!(
                        ServerMessage::decode(&wire).unwrap(),
                        ServerMessage::Vitals(s2c::Vitals {
                            life: u16::from(life),
                            mana: 17,
                            stamina: 23,
                            x: 99,
                            y: 145,
                            offset_x: 0,
                            offset_y: 0,
                            padding: 0,
                        })
                    );
                }
            } else if !huffman {
                // The unqualified owner keeps absolute stat6 for a positive hit.
                let mut wire = [0; 4];
                peer.read_exact(&mut wire).unwrap();
                assert_eq!(wire, [0x1e, 6, 0, 1]);
            }
            let frame = peer.frames();
            assert_eq!(
                receive(&mut peer),
                ServerMessage::StatByte(s2c::StatByte { stat: 6, value: 0 })
            );
            assert_eq!(peer.frames() - frame, usize::from(huffman));
            if confirmed_vitals {
                let frame = peer.frames();
                expect_character_pong(&mut peer);
                assert_eq!(peer.frames() - frame, usize::from(huffman));
            }
            leave_character(&mut peer);
        }
        host.finish();
    };

    let data = authored_room::authored_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("RoomEncounter.d2s");
    let original = character.realm_save(1);
    fs::write(&save, &original).unwrap();
    for huffman in [false, true] {
        run(data.path(), &save, huffman, false);
        assert_eq!(fs::read(&save).unwrap(), original);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    let data = authored_vitals_archives();
    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("RoomEncounter.d2s");
    let mut classic = original;
    let expansion_tail = b"jfkf\0";
    assert!(classic.ends_with(b"JM\0\0JM\0\0jfkf\0"));
    classic.truncate(classic.len() - expansion_tail.len());
    classic[36] &= !0x20;
    // The maxima load before the currents. Current stamina 2 is deliberately
    // different from the restored effective maximum 23.
    let stats = [(7, 8), (9, 20), (11, 23), (6, 7), (8, 17), (10, 2)].map(|(id, whole)| CharStat {
        id,
        param: 0,
        value: whole << 8,
    });
    let encoded = encode_stats(&stats, |id| (6..=11).contains(&id).then_some((21, 0))).unwrap();
    let empty = b"gf\xff\x01";
    let stats_end = STATS_OFFSET + empty.len();
    assert_eq!(&classic[STATS_OFFSET..stats_end], empty);
    classic.splice(STATS_OFFSET..stats_end, encoded);
    finalize_character_save(&mut classic);
    fs::write(&save, &classic).unwrap();
    for huffman in [false, true] {
        run(data.path(), &save, huffman, true);
        assert_eq!(fs::read(&save).unwrap(), classic);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

fn authored_vitals_archives() -> tempfile::TempDir {
    authored_vitals_archives_with_stat_cost(None)
}

/// `stat_cost` replaces the authored ItemStatCost table.
fn authored_vitals_archives_with_stat_cost(stat_cost: Option<&[u8]>) -> tempfile::TempDir {
    const CLASS_COUNT: usize = 7;
    const SKILL_BYTES: usize = 0x23c;
    const CHARSTAT_BYTES: usize = 0xc4;
    let count = 1 + CLASS_COUNT * SKILL_COUNT;
    let mut skills = vec![0; 4 + count * SKILL_BYTES];
    skills[..4].copy_from_slice(&(count as u32).to_le_bytes());
    for (id, row) in skills[4..].chunks_exact_mut(SKILL_BYTES).enumerate() {
        row[..2].copy_from_slice(&(id as u16).to_le_bytes());
        row[0x0c] = id
            .checked_sub(1)
            .map_or(0xff, |rank| (rank / SKILL_COUNT) as u8);
    }

    let mut classes = vec![0; 4 + CLASS_COUNT * CHARSTAT_BYTES];
    classes[..4].copy_from_slice(&(CLASS_COUNT as u32).to_le_bytes());
    for row in classes[4..].chunks_exact_mut(CHARSTAT_BYTES) {
        row[0xae..0xc2].fill(0xff);
    }

    let stats = b"ID\tStat\tSave Bits\tCSvBits\tCSvParam\tCSvSigned\tValShift\tSend Bits\tSend Param Bits\tSigned\top\tfMin\tfCallback\n\
        6\thitpoints\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        7\tmaxhp\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        8\tmana\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        9\tmaxmana\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        10\tstamina\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        11\tmaxstamina\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
        172\talignment\t0\t0\t0\t0\t0\t2\t0\t0\t0\t0\t0\n";
    let directory = authored_room::authored_character_archives();
    authored_room::write_archive(
        directory.path().join("d2exp.mpq"),
        &[
            (r"data\global\excel\itemstatcost.txt", stat_cost.unwrap_or(stats)),
            (r"data\global\excel\skills.bin", &skills),
            (r"data\global\excel\charstats.bin", &classes),
        ],
    );
    directory
}

#[test]
fn scalar_character_executable_saves_fractional_owner_life_and_cold_restores_it() {
    const CLI_LIFE: &str = "1024";
    const INITIAL_GF: &[u8] = b"gf\x07\x00\x10\x40\x02\x00\x0a\xb0\x00\xe0\x02\x18\x00\x3c\x00\x08\x00\x22\x80\x02\x00\x01\xf0\x1f";
    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, 0x53, 3, 0, 0, 0, 61, 0, 0,
        0, 1, 0x07, 19, 0, 29, 0, 1, 0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1,
    ];
    let data = authored_vitals_archives();
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("SavedLife.d2s");
    let output = directory.path().join("after-hit.d2s");
    let character = CharacterFixture {
        name: "SavedLife",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let mut original = character.realm_save(1);
    assert!(original.ends_with(b"JM\0\0JM\0\0jfkf\0"));
    original.truncate(original.len() - b"jfkf\0".len());
    original[0x24] &= !0x20;
    let empty = b"gf\xff\x01";
    let stats_end = STATS_OFFSET + empty.len();
    assert_eq!(&original[STATS_OFFSET..stats_end], empty);
    original.splice(STATS_OFFSET..stats_end, INITIAL_GF.iter().copied());
    original[0x34..0x38].copy_from_slice(&0x5ca7_8b21_u32.to_le_bytes());
    finalize_character_save(&mut original);
    fs::write(&source, &original).unwrap();

    let command = |input: &Path, huffman, delay| {
        let mut command = Host::character_command(data.path(), input, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"])
            .args([
                "--prepared-encounter",
                "98",
                "145",
                "4",
                CLI_LIFE,
                delay,
                "4096",
                "1",
                "0",
            ])
            .arg("--prepared-owner-life-from-save");
        command
    };
    let join = |address, huffman| {
        let mut peer = connect(address, huffman);
        send_character_logon(&mut peer, character.name, character.class_id);
        expect_classic_ready(&mut peer, false);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
        let before_ready = peer.frames();
        let mut placement = [0; PLACEMENT.len()];
        peer.read_exact(&mut placement).unwrap();
        assert_eq!(placement, PLACEMENT);
        assert_eq!(peer.frames(), before_ready);
        expect_load_complete(&mut peer, before_ready, huffman);
        peer
    };
    let expect_life = |peer: &mut Inbound<TcpStream>, expected, value| {
        let before = peer.frames();
        let mut wire = [0; 4];
        peer.read_exact(&mut wire).unwrap();
        assert_eq!(wire, expected);
        assert_eq!(
            ServerMessage::decode(&wire).unwrap(),
            ServerMessage::StatWord(s2c::StatWord { stat: 6, value })
        );
        assert_eq!(peer.frames() - before, usize::from(peer.is_compressed()));
    };

    let mut write = command(&source, false, "3");
    write.arg("--save-out").arg(&output);
    let (writer, address) = Host::spawn(write);
    assert!(!output.exists());
    let mut peer = join(address, false);
    // No gameplay input is needed for either the initial life or the scheduled hit.
    expect_life(&mut peer, [0x1e, 6, 0x80, 0x07], 0x0780);
    expect_life(&mut peer, [0x1e, 6, 0x80, 0x06], 0x0680);
    expect_character_pong(&mut peer);
    assert!(!output.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    writer.finish();

    let mut expected = original.clone();
    // The save lists live stats in order. Life fell by 0x100 (one point), and loading
    // restored stamina to its maximum.
    let stat = |id, value| CharStat { id, param: 0, value };
    let stats = d2_save::save_sections::encode_stats(
        &[
            stat(6, 0x680),
            stat(7, 0x800),
            stat(8, 0x1100),
            stat(9, 0x1400),
            stat(10, 0x1700),
            stat(11, 0x1700),
        ],
        fixture_stat_width,
    )
    .unwrap();
    assert_eq!(stats.len(), INITIAL_GF.len());
    expected.splice(STATS_OFFSET..STATS_OFFSET + INITIAL_GF.len(), stats);
    finalize_character_save(&mut expected);
    let written = fs::read(&output).unwrap();
    assert_terminal_snapshot(&written, &expected, &[], before, SystemTime::now());

    // The first hit is far outside the existing socket deadlines in this read-only run.
    let (reader, address) = Host::spawn(command(&output, true, "4096"));
    let mut restored = join(address, true);
    expect_life(&mut restored, [0x1e, 6, 0x80, 0x06], 0x0680);
    expect_character_pong(&mut restored);
    leave_character(&mut restored);
    reader.finish();
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&output).unwrap(), written);
}

#[test]
fn scalar_character_executable_reports_idle_owner_position_and_stamina() {
    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I, town 1.
        0x53, 3, 0, 0, 0, 61, 0, 0, 0, 1, // Cycle 3, tick 61, eclipse on.
        0x07, 19, 0, 29, 0, 1, // Single complete room at tile (19, 29).
        0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1, // Owner at subtile (99, 145).
    ];
    let data = authored_vitals_archives();
    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("IdleStatus.d2s");
    let character = CharacterFixture {
        name: "IdleStatus",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let mut original = character.realm_save(1);
    let expansion_tail = b"jfkf\0";
    assert!(original.ends_with(b"JM\0\0JM\0\0jfkf\0"));
    original.truncate(original.len() - expansion_tail.len());
    original[36] &= !0x20;
    // The maxima load before the currents. The saved stamina differs from the restored 23.
    let stats = [(7, 8), (9, 20), (11, 23), (6, 7), (8, 17), (10, 2)].map(|(id, whole)| CharStat {
        id,
        param: 0,
        value: whole << 8,
    });
    let encoded = encode_stats(&stats, |id| (6..=11).contains(&id).then_some((21, 0))).unwrap();
    let empty = b"gf\xff\x01";
    let stats_end = STATS_OFFSET + empty.len();
    assert_eq!(&original[STATS_OFFSET..stats_end], empty);
    original.splice(STATS_OFFSET..stats_end, encoded);
    finalize_character_save(&mut original);
    fs::write(&save, &original).unwrap();

    let mut command = Host::character_command(data.path(), &save, false, 1);
    command
        .args(["--prepared-room", "4", "0", "0", "1", "1", "19", "29", "99", "145", "128"])
        .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
        .args(["--prepared-neighborhood", "single-room", "--prepared-idle-status", "3"]);
    let (host, address) = Host::spawn(command);
    let mut peer = connect(address, false);
    send_character_logon(&mut peer, character.name, character.class_id);
    expect_classic_ready(&mut peer, false);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
    let mut placement = [0; PLACEMENT.len()];
    peer.read_exact(&mut placement).unwrap();
    assert_eq!(placement, PLACEMENT);
    expect_load_complete_unframed(&mut peer);

    // The timed status is the first post-ready packet, with no intervening input.
    let mut wire = [0; 9];
    peer.read_exact(&mut wire).unwrap();
    assert_eq!(wire, [0x96, 0x17, 0x80, 0x31, 0x80, 0x48, 0, 0, 0]);
    assert_eq!(
        ServerMessage::decode(&wire).unwrap(),
        ServerMessage::WalkVerify(s2c::WalkVerify {
            stamina: 23,
            x: 99,
            y: 145,
            offset_x: 0,
            offset_y: 0,
            padding: false,
        })
    );
    expect_character_pong(&mut peer);
    expect_character_pong(&mut peer);
    leave_character(&mut peer);
    host.finish();
    assert_eq!(fs::read(&save).unwrap(), original);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn scalar_character_executable_grants_idle_experience_and_saves_on_stop() {
    use authored_idle_experience as idle;

    struct ExactBootstrapStream(TcpStream);

    impl Read for ExactBootstrapStream {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            // Inbound can otherwise read ahead into LoadComplete or the reward.
            // Stop at the placement block before switching to literal wire checks.
            let count = output.len().min(1);
            self.0.read(&mut output[..count])
        }
    }

    impl Write for ExactBootstrapStream {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            self.0.write(input)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, 0x53, 3, 0, 0, 0, 61, 0, 0,
        0, 1, 0x07, 19, 0, 29, 0, 1, 0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1,
    ];
    let data = authored_room::authored_character_archives();
    authored_room::write_archive(
        data.path().join("d2exp.mpq"),
        &[(r"data\global\excel\itemstatcost.txt", idle::STAT_COST)],
    );
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("IdleExp.d2s");
    let character = CharacterFixture {
        name: "IdleExp",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let original = idle::with_zero_experience(character.realm_save(1));
    fs::write(&input, &original).unwrap();
    let command = |huffman, output: &Path| {
        let mut command = Host::character_command(data.path(), &input, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"])
            .args(["--prepared-idle-experience", "3", "65535"])
            .arg("--save-out")
            .arg(output)
            .arg("--exit-on-input-end")
            .stdin(Stdio::piped());
        command
    };

    let invalid = directory.path().join("invalid.d2s");
    let rejected = command(false, &invalid)
        .args(["--prepared-idle-status", "1"])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(!String::from_utf8_lossy(&rejected.stdout).contains("listening on "));
    assert_eq!(
        String::from_utf8_lossy(&rejected.stderr).trim_end_matches(['\r', '\n']),
        "--prepared-idle-experience cannot be combined with --initialize-fresh, --prepared-idle-status, --prepared-room-rect, --prepared-encounter, or --prepared-target",
    );
    assert!(!invalid.try_exists().unwrap());
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);

    for huffman in [false, true] {
        let output = directory.path().join(format!("earned-{huffman}.d2s"));
        let (mut host, address) = Host::spawn(command(huffman, &output));
        let stop_input = host.child.stdin.take().unwrap();
        assert!(!output.try_exists().unwrap());
        let mut peer = connect_with_stream(address, huffman, ExactBootstrapStream);
        send_character_logon(&mut peer, character.name, character.class_id);
        expect_saved_character_ready(&mut peer, false);
        send_join_act(&mut peer);

        let bootstrap = peer.frames();
        assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
        let mut placement = [0; PLACEMENT.len()];
        peer.read_exact(&mut placement).unwrap();
        assert_eq!(placement, PLACEMENT);
        let egress = finish_load_block(&mut peer, bootstrap, huffman);
        assert_eq!(peer.dropped_frames(), 0);

        // A one-byte compressed read cannot have consumed the next block.
        // Match every complete on-wire block up to the final raw stop tail.
        let mut wire = peer.into_inner().0;
        if !egress {
            idle::LOAD_COMPLETE.expect(&mut wire, huffman);
        }
        assert!(!output.try_exists().unwrap());
        idle::EXPERIENCE.expect(&mut wire, huffman);
        let before = SystemTime::now();
        assert!(!output.try_exists().unwrap());

        // No client command follows JoinAct. Closing the host's input after the base drift stops
        // it; a wall-clock stop timer could fire before the drift on a loaded machine.
        idle::expect_base_drift(&mut wire, huffman);
        drop(stop_input);
        idle::TERMINATED.expect(&mut wire, huffman);
        idle::EXIT.expect(&mut wire, huffman);
        let after = SystemTime::now();
        let written = fs::read(&output).unwrap();
        idle::expect_shutdown_broadcast(&mut wire);
        let output_lines = host.finish_with_output();
        assert!(
            output_lines
                .iter()
                .any(|line| line == "session ended: HostStopped")
        );

        idle::assert_snapshot(&written, &original, before, after);
        assert_eq!(fs::read(&input).unwrap(), original);
    }
}

#[test]
fn scalar_character_executable_strikes_authored_target_and_readmits() {
    const UNIT_ID: u32 = 0x1122_3344;
    const CLASS_ID: u16 = 0x1234;
    let data = authored_room::authored_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("RoomTarget.d2s");
    let character = CharacterFixture {
        name: "RoomTarget",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let original = character.realm_save(1);
    fs::write(&save, &original).unwrap();
    let left_press = |unit_type, unit_id| {
        ClientMessage::Cast(CastCommand {
            hand: CastHand::Left,
            repeat: CastRepeat::Press,
            stand: false,
            target: CastTarget::Unit { unit_type, unit_id },
        })
        .encode()
    };
    let strike = left_press(1, UNIT_ID);
    assert_eq!(strike, [0x06, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
    let wrong_id = left_press(1, UNIT_ID + 1);
    let wrong_type = left_press(0, UNIT_ID);
    let fence_silent_owner = |peer: &mut Inbound<TcpStream>| {
        // Pong precedes the owner output for its frame. A second requested
        // reply follows the first frame's owner work and any emitted packets.
        expect_character_pong(peer);
        expect_character_pong(peer);
    };

    for huffman in [false, true] {
        let mut command = Host::character_command(data.path(), &save, huffman, 2);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"])
            .args([
                "--prepared-encounter",
                "98",
                "145",
                "4",
                "256",
                "1500",
                "3",
                "1",
                "0",
            ])
            .arg("--prepared-target")
            .arg(UNIT_ID.to_string())
            .arg(CLASS_ID.to_string())
            .args(["4", "1", "3"]);
        let (host, address) = Host::spawn(command);
        for _ in 0..2 {
            let mut peer = ready_saved_character(address, huffman, false, character);
            send_join_act(&mut peer);
            assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
            let bootstrap_frame = peer.frames();
            for opcode in [0x03, 0x53, 0x07, 0x15] {
                assert_eq!(receive(&mut peer).opcode(), opcode);
            }
            assert_eq!(peer.frames(), bootstrap_frame);
            expect_load_complete(&mut peer, bootstrap_frame, huffman);
            let before_baseline = peer.frames();
            assert_eq!(
                receive(&mut peer),
                ServerMessage::AssignNpc(s2c::AssignNpc {
                    unit_id: UNIT_ID,
                    class_id: CLASS_ID,
                    x: 98,
                    y: 145,
                    life: 128,
                    bits: vec![1],
                })
            );
            assert_eq!(
                receive(&mut peer),
                ServerMessage::StatWord(s2c::StatWord {
                    stat: 6,
                    value: 0x0100,
                })
            );
            assert_eq!(peer.frames() - before_baseline, usize::from(huffman));

            peer.write_all(&wrong_id).unwrap();
            peer.write_all(&wrong_type).unwrap();
            fence_silent_owner(&mut peer);

            let before_strike = peer.frames();
            peer.write_all(&strike).unwrap();
            assert_eq!(
                receive(&mut peer),
                ServerMessage::NpcState(s2c::NpcState {
                    unit_id: UNIT_ID,
                    message: 9,
                    x: 98,
                    y: 145,
                    life: 40,
                    hit_class: 0,
                })
            );
            assert_eq!(peer.frames() - before_strike, usize::from(huffman));
            peer.write_all(&strike).unwrap();
            fence_silent_owner(&mut peer);
            leave_character(&mut peer);
        }
        host.finish();
        assert_eq!(fs::read(&save).unwrap(), original);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

fn authored_reward_room_command(
    data: &Path,
    input: &Path,
    huffman: bool,
    sessions: usize,
) -> Command {
    let mut command = Host::character_command(data, input, huffman, sessions);
    command
        .args([
            "--prepared-room",
            "4",
            "0",
            "0",
            "1",
            "1",
            "19",
            "29",
            "99",
            "145",
            "128",
        ])
        .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
        .args(["--prepared-neighborhood", "single-room"]);
    command
}

fn configure_authored_reward(command: &mut Command, stat: u32, value: u32) {
    command
        .args([
            "--prepared-encounter",
            "98",
            "145",
            "4",
            "1024",
            "3",
            "1500",
            "1",
            "0",
        ])
        .arg("--prepared-target")
        .arg("287454020")
        .arg("4660")
        .args(["4", "1", "3"])
        .arg("--prepared-target-reward")
        .arg(stat.to_string())
        .arg(value.to_string());
}

#[test]
fn scalar_character_executable_persists_authored_target_reward_after_defeat() {
    const UNIT_ID: u32 = 0x1122_3344;
    const CLASS_ID: u16 = 0x1234;
    let data = authored_room::authored_character_archives();
    let stat_cost = b"ID\tStat\tCSvBits\tCSvParam\tSaved\tCSvSigned\tSave Bits\tSave Add\tSave Param Bits\tSend Bits\tSend Param Bits\tSigned\tValShift\tfMin\tfCallback\top\top stat1\top stat2\top stat3\n\
        0\tstrength\t10\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t\t\t\n\
        172\talignment\t0\t0\t0\t0\t0\t0\t0\t2\t0\t0\t0\t0\t0\t0\t\t\t\n";
    authored_room::write_archive(
        data.path().join("d2exp.mpq"),
        &[(r"data\global\excel\itemstatcost.txt", stat_cost)],
    );
    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("RoomReward.d2s");
    let reward = directory.path().join("reward.d2s");
    let audit = directory.path().join("audit.d2s");
    let character = CharacterFixture {
        name: "RoomReward",
        class_id: 0,
        strength: Some(42),
        ranks: &[(4, 3)],
    };
    let original = character.realm_save(1);
    fs::write(&save, &original).unwrap();
    assert_eq!(
        &original[STATS_OFFSET..STATS_OFFSET + 6],
        b"gf\x00\x54\xf8\x0f"
    );

    let command = |input: &Path, output: &Path, huffman, sessions| {
        let mut command = authored_reward_room_command(data.path(), input, huffman, sessions);
        command.arg("--save-out").arg(output);
        command
    };
    let join = |address, huffman| {
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
        let bootstrap_frame = peer.frames();
        for opcode in [0x03, 0x53, 0x07, 0x15] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        assert_eq!(peer.frames(), bootstrap_frame);
        expect_load_complete(&mut peer, bootstrap_frame, huffman);
        peer
    };
    let join_and_receive_hit = |address| {
        let mut peer = join(address, false);
        assert_eq!(
            receive(&mut peer),
            ServerMessage::AssignNpc(s2c::AssignNpc {
                unit_id: UNIT_ID,
                class_id: CLASS_ID,
                x: 98,
                y: 145,
                life: 128,
                bits: vec![1],
            })
        );
        for value in [1024, 768] {
            assert_eq!(
                receive(&mut peer),
                ServerMessage::StatWord(s2c::StatWord { stat: 6, value })
            );
        }
        peer
    };

    let mut earn = command(&save, &reward, false, 2);
    configure_authored_reward(&mut earn, 0, 77);
    let (writer, address) = Host::spawn(earn);
    let mut first = join_and_receive_hit(address);
    expect_character_pong(&mut first);
    leave_character(&mut first);

    let mut second = join_and_receive_hit(address);
    assert!(
        !reward.exists(),
        "leaving without defeating the target published a save"
    );
    let strike = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        stand: false,
        target: CastTarget::Unit {
            unit_type: 1,
            unit_id: UNIT_ID,
        },
    })
    .encode();
    assert_eq!(strike, [0x06, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
    second.write_all(&strike).unwrap();
    assert_eq!(
        receive(&mut second),
        ServerMessage::NpcState(s2c::NpcState {
            unit_id: UNIT_ID,
            message: 9,
            x: 98,
            y: 145,
            life: 40,
            hit_class: 0,
        })
    );
    let mut live_strength = [0; 3];
    second.read_exact(&mut live_strength).unwrap();
    assert_eq!(live_strength, [0x1d, 0x00, 0x4d]);
    assert_eq!(
        ServerMessage::decode(&live_strength).unwrap(),
        ServerMessage::StatByte(s2c::StatByte { stat: 0, value: 77 })
    );
    assert!(!reward.exists(), "live strength update published a save");
    second.write_all(&strike).unwrap();
    // The second reply fences the owner work that follows the first Pong.
    expect_character_pong(&mut second);
    expect_character_pong(&mut second);
    assert!(
        !reward.exists(),
        "defeat published a save before terminal capture"
    );
    let before_reward = SystemTime::now();
    leave_character(&mut second);
    writer.finish();

    let assert_saved_strength = |bytes: &[u8]| {
        assert_eq!(
            &bytes[STATS_OFFSET..STATS_OFFSET + 6],
            b"gf\x00\x9a\xf8\x0f"
        );
        let sections = d2_save::save_sections::CountedCharacterSections::parse(bytes, |id| {
            (id == 0).then_some((10, 0))
        })
        .unwrap();
        assert_eq!(
            sections.stats,
            [CharStat {
                id: 0,
                param: 0,
                value: 77
            }]
        );
    };
    let earned = fs::read(&reward).unwrap();
    assert_saved_strength(&earned);
    let expected = CharacterFixture {
        strength: Some(77),
        ..character
    }
    .realm_save(1);
    assert_terminal_snapshot(&earned, &expected, &[], before_reward, SystemTime::now());
    assert_eq!(fs::read(&save).unwrap(), original);

    let (reader, address) = Host::spawn(command(&reward, &audit, true, 1));
    let mut peer = join(address, true);
    expect_character_pong(&mut peer);
    assert!(!audit.exists());
    let before_audit = SystemTime::now();
    leave_character(&mut peer);
    reader.finish();
    let audit_copy = fs::read(&audit).unwrap();
    assert_saved_strength(&audit_copy);
    assert_terminal_snapshot(&audit_copy, &earned, &[], before_audit, SystemTime::now());
    assert_eq!(fs::read(&reward).unwrap(), earned);
    assert_eq!(fs::read(&save).unwrap(), original);
}

#[test]
fn scalar_character_executable_projects_absolute_authored_gold_and_experience_rewards() {
    struct RewardCase {
        stat: u32,
        value: u32,
        bits: u32,
        input_stats: &'static [u8],
        earned_stats: &'static [u8],
        live_packet: &'static [u8],
        huffman: bool,
    }

    let data = authored_room::authored_character_archives();
    let stat_cost = b"ID\tStat\tCSvBits\tCSvParam\tSaved\tCSvSigned\tSave Bits\tSave Add\tSave Param Bits\tSend Bits\tSend Param Bits\tSigned\tValShift\tfMin\tfCallback\top\top stat1\top stat2\top stat3\n\
        13\texperience\t32\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t\t\t\n\
        14\tgold\t16\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t\t\t\n\
        172\talignment\t0\t0\t0\t0\t0\t0\t0\t2\t0\t0\t0\t0\t0\t0\t\t\t\n";
    authored_room::write_archive(
        data.path().join("d2exp.mpq"),
        &[(r"data\global\excel\itemstatcost.txt", stat_cost)],
    );

    let character = CharacterFixture {
        name: "RoomReward",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let join = |address, huffman| {
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
        for opcode in [0x03, 0x53, 0x07, 0x15] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        expect_load_complete_unframed(&mut peer);
        peer
    };
    let strike = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        stand: false,
        target: CastTarget::Unit {
            unit_type: 1,
            unit_id: 0x1122_3344,
        },
    })
    .encode();
    assert_eq!(strike, [0x06, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
    let fence = |peer: &mut Inbound<TcpStream>| {
        expect_character_pong(peer);
        expect_character_pong(peer);
    };

    for case in [
        RewardCase {
            stat: 14,
            value: 255,
            bits: 16,
            input_stats: b"gf\x0e\x00\x00\xfe\x03",
            earned_stats: b"gf\x0e\xfe\x01\xfe\x03",
            live_packet: &[0x1e, 0x0e, 0xff, 0x00],
            huffman: false,
        },
        RewardCase {
            stat: 13,
            value: 65_535,
            bits: 32,
            input_stats: b"gf\x0d\x00\x00\x00\x00\xfe\x03",
            earned_stats: b"gf\x0d\xfe\xff\x01\x00\xfe\x03",
            live_packet: &[0x1c, 0xff, 0xff, 0x00, 0x00],
            huffman: true,
        },
    ] {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("input.d2s");
        let output = directory.path().join("reward.d2s");
        let make_save = |stats: &[u8]| {
            let mut save = character.realm_save(1);
            let section = STATS_OFFSET..STATS_OFFSET + 4;
            assert_eq!(&save[section.clone()], b"gf\xff\x01");
            save.splice(section, stats.iter().copied());
            finalize_character_save(&mut save);
            save
        };
        let original = make_save(case.input_stats);
        fs::write(&input, &original).unwrap();

        let mut command = authored_reward_room_command(data.path(), &input, case.huffman, 1);
        command.arg("--save-out").arg(&output);
        configure_authored_reward(&mut command, case.stat, case.value);
        let (writer, address) = Host::spawn(command);
        let mut peer = join(address, case.huffman);
        assert_eq!(
            receive(&mut peer),
            ServerMessage::AssignNpc(s2c::AssignNpc {
                unit_id: 0x1122_3344,
                class_id: 0x1234,
                x: 98,
                y: 145,
                life: 128,
                bits: vec![1],
            })
        );
        for value in [1024, 768] {
            assert_eq!(
                receive(&mut peer),
                ServerMessage::StatWord(s2c::StatWord { stat: 6, value })
            );
        }
        fence(&mut peer);
        assert!(!output.exists());

        peer.write_all(&strike).unwrap();
        assert_eq!(
            receive(&mut peer),
            ServerMessage::NpcState(s2c::NpcState {
                unit_id: 0x1122_3344,
                message: 9,
                x: 98,
                y: 145,
                life: 40,
                hit_class: 0,
            })
        );
        let mut live = vec![0; case.live_packet.len()];
        peer.read_exact(&mut live).unwrap();
        assert_eq!(live, case.live_packet, "live reward for stat {}", case.stat);
        peer.write_all(&strike).unwrap();
        fence(&mut peer);
        assert!(!output.exists());
        let before = SystemTime::now();
        leave_character(&mut peer);
        writer.finish();

        let earned = fs::read(&output).unwrap();
        let stats = d2_save::save_sections::CountedCharacterSections::parse(&earned, |id| {
            (id == case.stat).then_some((case.bits, 0))
        })
        .unwrap();
        assert_eq!(
            stats.stats,
            [CharStat {
                id: case.stat,
                param: 0,
                value: case.value
            }]
        );
        let expected = make_save(case.earned_stats);
        assert_terminal_snapshot(&earned, &expected, &[], before, SystemTime::now());

        let cold_huffman = !case.huffman;
        let (reader, address) = Host::spawn(authored_reward_room_command(
            data.path(),
            &output,
            cold_huffman,
            1,
        ));
        let mut restored = join(address, cold_huffman);
        fence(&mut restored);
        leave_character(&mut restored);
        reader.finish();

        assert_eq!(fs::read(&input).unwrap(), original);
        assert_eq!(fs::read(&output).unwrap(), earned);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 3);
    }
}

#[test]
fn scalar_character_executable_saves_only_changed_hotkey_with_unearned_reward() {
    const TARGET: u32 = 0x1122_3344;
    const TARGET_CLASS: u16 = 0x1234;
    const SLOT: u8 = 5;
    const SKILL: u16 = 5;
    const STRENGTH: &[u8] = b"gf\x00\x54\xf8\x0f";
    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, 0x53, 3, 0, 0, 0, 61, 0, 0,
        0, 1, 0x07, 19, 0, 29, 0, 1, 0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1,
    ];
    let data = authored_room::authored_character_archives_with_strength(true);
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("BindReward.d2s");
    let output = directory.path().join("changed-binding.d2s");
    let character = CharacterFixture {
        name: "BindReward",
        class_id: 0,
        strength: Some(42),
        ranks: &[(4, 3)],
    };
    let mut original = character.realm_save(1);
    assert!(original.ends_with(b"JM\0\0JM\0\0jfkf\0"));
    original.truncate(original.len() - b"jfkf\0".len());
    original[0x24] &= !0x20;
    set_fixture_hotkey(&mut original, usize::from(SLOT), [0, 0, 0, 0]);
    assert_eq!(
        &original[STATS_OFFSET..STATS_OFFSET + STRENGTH.len()],
        STRENGTH
    );
    finalize_character_save(&mut original);
    fs::write(&source, &original).unwrap();

    let command = |input: &Path, huffman, sessions| {
        let mut command = Host::character_command(data.path(), input, huffman, sessions);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"]);
        command
    };
    let join = |address, huffman, hotkeys: &[ExpectedHotkey]| {
        let mut peer = connect(address, huffman);
        send_character_logon(&mut peer, character.name, character.class_id);
        expect_classic_ready(&mut peer, false);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, hotkeys, 0);
        let before_ready = peer.frames();
        let mut placement = [0; PLACEMENT.len()];
        peer.read_exact(&mut placement).unwrap();
        assert_eq!(placement, PLACEMENT);
        assert_eq!(peer.frames(), before_ready);
        expect_load_complete(&mut peer, before_ready, huffman);
        peer
    };
    let join_writer = |address| {
        let mut peer = join(address, false, &[]);
        assert_eq!(
            receive(&mut peer),
            ServerMessage::AssignNpc(s2c::AssignNpc {
                unit_id: TARGET,
                class_id: TARGET_CLASS,
                x: 98,
                y: 145,
                life: 128,
                bits: vec![1],
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::StatWord(s2c::StatWord {
                stat: 6,
                value: 1024
            })
        );
        peer
    };
    let bind = |skill, left| {
        ClientMessage::BindHotkey(c2s::BindHotkey {
            skill,
            left,
            hotkey: u16::from(SLOT),
            item_id: u32::MAX,
        })
        .encode()
    };
    let changed = bind(SKILL, true);
    let reverted = bind(0, false);
    assert_eq!(changed, [0x51, 5, 0x80, SLOT, 0, 0xff, 0xff, 0xff, 0xff]);
    assert_eq!(reverted, [0x51, 0, 0, SLOT, 0, 0xff, 0xff, 0xff, 0xff]);
    assert_eq!(
        ServerMessage::SkillHotkey(s2c::SkillHotkey {
            slot: SLOT,
            skill: SKILL,
            hand: 8,
            item_id: u32::MAX,
        })
        .encode(),
        [0x7b, SLOT, 5, 0x80, 0xff, 0xff, 0xff, 0xff],
    );
    let send_binding = |peer: &mut Inbound<TcpStream>, request: &[u8]| {
        peer.write_all(request).unwrap();
        // The second reply fences the owner work that follows the first Pong.
        expect_character_pong(peer);
        expect_character_pong(peer);
    };

    let mut writer_command = command(&source, false, 2);
    writer_command
        .arg("--save-out")
        .arg(&output)
        .args([
            "--prepared-encounter",
            "98",
            "145",
            "4",
            "1024",
            "4096",
            "4096",
            "0",
            "0",
        ])
        .arg("--prepared-target")
        .arg(TARGET.to_string())
        .arg(TARGET_CLASS.to_string())
        .args(["4", "1", "3", "--prepared-target-reward", "0", "77"]);
    let (writer, address) = Host::spawn(writer_command);
    assert!(!output.exists());

    let mut peer = join_writer(address);
    send_binding(&mut peer, &changed);
    send_binding(&mut peer, &reverted);
    leave_character(&mut peer);
    assert!(
        !output.exists(),
        "a reverted binding published an unearned reward snapshot"
    );

    let mut peer = join_writer(address);
    send_binding(&mut peer, &changed);
    assert!(!output.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    writer.finish();

    let written = fs::read(&output).unwrap();
    assert_eq!(
        &written[STATS_OFFSET..STATS_OFFSET + STRENGTH.len()],
        STRENGTH
    );
    assert!(written.ends_with(b"JM\0\0JM\0\0"));
    assert_terminal_snapshot(
        &written,
        &original,
        &[(usize::from(SLOT), [5, 0x80, 0, 0])],
        before,
        SystemTime::now(),
    );

    let (reader, address) = Host::spawn(command(&output, true, 1));
    let mut restored = join(address, true, &[(SLOT, Some((SKILL, 8)))]);
    expect_character_pong(&mut restored);
    leave_character(&mut restored);
    reader.finish();
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&output).unwrap(), written);
}

#[test]
fn scalar_character_executable_validates_durable_loot_component_before_listening() {
    let data = authored_room::authored_character_archives_with_loot(true);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("RoomLoot.d2s");
    let output = directory.path().join("loot.d2s");
    let lock = output.with_added_extension("lock");
    let character = CharacterFixture {
        name: "RoomLoot",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let original = character.realm_save(1);
    fs::write(&input, &original).unwrap();
    let command = |component: &str| {
        let mut command = Host::character_command(data.path(), &input, false, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "146",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"])
            .args([
                "--prepared-encounter",
                "98",
                "145",
                "4",
                "256",
                "1500",
                "3",
                "0",
                "0",
            ])
            .args(["--prepared-target", "287454020", "4660", "4", "1", "3"])
            .args([
                "--prepared-target-loot",
                "1432778632",
                "xqz",
                "101",
                component,
                "1",
                "2",
                "1",
            ])
            .arg("--save-out")
            .arg(&output);
        command
    };

    // If the mismatch reaches the listener, keep the unexpected child bounded.
    let rejected = command("17").args(["--exit-after", "1"]).output().unwrap();
    assert!(!rejected.status.success());
    let stdout = String::from_utf8_lossy(&rejected.stdout);
    assert!(
        !stdout.lines().any(|line| line.starts_with("listening on ")),
        "rejected startup announced readiness: {stdout}"
    );
    assert_eq!(
        String::from_utf8_lossy(&rejected.stderr).trim_end_matches(['\r', '\n']),
        "prepared target loot component 17 does not match item table component 16"
    );
    assert!(!output.exists());
    assert!(!lock.exists());
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);

    let (host, address) = Host::spawn(command("16"));
    let peer = ready_saved_character(address, false, false, character);
    assert!(lock.is_file());
    assert!(!output.exists());
    assert_eq!(fs::read(&input).unwrap(), original);

    // Check admission before any terminal save or graceful socket shutdown.
    drop(host);
    drop(peer);
}

#[test]
fn scalar_character_executable_persists_picked_up_authored_loot() {
    verify_authored_loot_cursor_snapshot(false);
}

#[test]
fn scalar_character_executable_preserves_attachment_when_saving_acquired_cursor_item() {
    verify_authored_loot_cursor_snapshot(true);
}

fn verify_authored_loot_cursor_snapshot(has_saved_item_attachment: bool) {
    const ATTACHED_SLOT: u8 = 2;
    const ACTOR_ID: u32 = 0x1122_3344;
    const ACTOR_CLASS: u16 = 0x1234;
    const LOOT_ID: u32 = 0x5566_7788;
    const PRIOR_STORED: &[u8] = b"\x10\x00\xa0\x00\x65\x00\x00\x82\x17\xa7\x07\x02";
    const GROUND: [u8; 22] = [
        0x9c, 0x00, 0x16, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x4c, 0x0c,
        0x20, 0x12, 0x00, 0x2f, 0x4e, 0x0f, 0x04,
    ];
    const STORED: [u8; 20] = [
        0x9c, 0x04, 0x14, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x00, 0x24,
        0x82, 0x17, 0xa7, 0x07, 0x02,
    ];
    const LIFTED: &[u8] = b"\x10\x00\xa0\x00\x65\x10\x24\x82\x17\xa7\x07\x02";
    const MOVED: &[u8] = b"\x10\x00\xa0\x00\x65\x00\x46\x82\x17\xa7\x07\x02";
    const LIFTED_AGAIN: &[u8] = b"\x10\x00\xa0\x00\x65\x10\x46\x82\x17\xa7\x07\x02";
    const DIRECT_HELD_RECORD: &[u8] = b"JM\x10\x00\xa0\x00\x65\x10\x24\x80\x17\xa7\x07\x02";
    const HELD_RECORD: &[u8] = b"JM\x10\x00\xa0\x00\x65\x10\x46\x80\x17\xa7\x07\x02";
    const PLACED_RECORD: &[u8] = b"JM\x10\x00\xa0\x00\x65\x00\x48\x82\x17\xa7\x07\x02";

    let data = authored_room::authored_character_archives_with_loot(true);
    let mut archives = LegacyArchives::open(data.path(), true).unwrap();
    let [stat_cost, item_types, weapons, armor, misc] =
        ["itemstatcost", "itemtypes", "weapons", "armor", "misc"].map(|name| {
            let path = format!(r"data\global\excel\{name}.txt");
            let bytes = archives.read(&path).unwrap().unwrap().bytes;
            Table::parse(name, &bytes)
        });
    let tables =
        ItemSaveTables::from_tables(&stat_cost, &item_types, &weapons, &armor, &misc).unwrap();
    drop(archives);
    let loot_row = misc
        .rows
        .iter()
        .find(|row| misc.get(row, "code") == "xqz")
        .unwrap();
    let component: u8 = misc.get(loot_row, "component").parse().unwrap();
    assert_eq!(component, GROUND[3]);

    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("RoomLoot.d2s");
    let loot = directory.path().join("loot.d2s");
    let audit = directory.path().join("audit.d2s");
    let character = CharacterFixture {
        name: "RoomLoot",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let mut original = character.realm_save(1);
    let inventory_at = d2_save::save_sections::CountedCharacterSections::parse(&original, |_| None)
        .unwrap()
        .items_offset;
    assert_eq!(&original[inventory_at..], b"JM\0\0JM\0\0jfkf\0");
    let prior = Item {
        flags: F_COMPACT | F_IDENTIFIED,
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x: 0,
        y: 0,
        page: 1,
        ear: None,
        code: *b"xqz ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    };
    let mut prior_record = Vec::new();
    write_item(&mut prior_record, &prior, &tables).unwrap();
    let first_item_at = inventory_at + 4;
    original[inventory_at + 2..first_item_at].copy_from_slice(&1_u16.to_le_bytes());
    original.splice(first_item_at..first_item_at, prior_record.iter().copied());
    let corpse_at = first_item_at + prior_record.len();
    let hotkeys: &[ExpectedHotkey] = if has_saved_item_attachment {
        // This saved class skill points to the sole old carried root, ordinal one.
        set_fixture_hotkey(&mut original, usize::from(ATTACHED_SLOT), [5, 0x80, 1, 0]);
        // Bytes after the recognized corpse, mercenary, and golem sections are opaque.
        original.extend_from_slice(b"\x93\x00\x71\xff");
        &[(ATTACHED_SLOT, None)]
    } else {
        &[]
    };
    finalize_character_save(&mut original);
    fs::write(&save, &original).unwrap();

    let command = |input: &Path, output: &Path, huffman, sessions| {
        let mut command = Host::character_command(data.path(), input, huffman, sessions);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "146",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"])
            .arg("--save-out")
            .arg(output);
        command
    };
    let prior_stored = (0x04, [0, 0], PRIOR_STORED);
    let join = |address, huffman, expected_items: &[(u8, [u8; 2], &[u8])]| {
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        let mut item_ids = Vec::new();
        assert_character_bootstrap_with_owner_items(&mut peer, character, 1, hotkeys, 0, |peer| {
            for &(action, [x, y], bits) in expected_items {
                let ServerMessage::ItemWorld(item) = receive(peer) else {
                    panic!("expected owner item action {action:#04x} at [{x}, {y}] in bootstrap");
                };
                assert_eq!((item.action, item.component), (action, component));
                assert!(![0, u32::MAX, LOOT_ID].contains(&item.item_id));
                assert!(!item_ids.contains(&item.item_id));
                item_ids.push(item.item_id);
                assert_eq!(item.bits.as_slice(), bits);
                let decoded = decode_item_bits(&item.bits);
                assert_eq!(decoded.format, Some(101));
                assert_eq!(decoded.base, Some(ItemBase::Code(ItemCode(*b"xqz "))));
                let (mode, page) = if action == 0x12 {
                    (ItemMode::OnCursor, None)
                } else {
                    (ItemMode::Stored, Some(InvPage::Inventory))
                };
                assert_eq!(decoded.mode, Some(mode));
                assert_eq!(
                    decoded.location,
                    Some(ItemLocation::Stored {
                        body_loc: BodyLoc::None,
                        x,
                        y,
                        page,
                    })
                );
            }
        });
        let bootstrap_frame = peer.frames();
        for opcode in [0x03, 0x53, 0x07] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        assert_eq!(
            receive(&mut peer),
            ServerMessage::Reassign(s2c::Reassign {
                unit_type: 0,
                unit_id: 1,
                x: 99,
                y: 146,
                reassign: 1,
            })
        );
        assert_eq!(peer.frames(), bootstrap_frame);
        expect_load_complete(&mut peer, bootstrap_frame, huffman);
        (peer, item_ids)
    };
    let strike = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        stand: false,
        target: CastTarget::Unit {
            unit_type: 1,
            unit_id: ACTOR_ID,
        },
    })
    .encode();
    assert_eq!(strike, [0x06, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
    let drop_packet = ServerMessage::decode(&GROUND).unwrap();
    let stored_packet = ServerMessage::decode(&STORED).unwrap();
    let walk = ClientMessage::Move(MoveCommand::Walk(Position { x: 99, y: 145 })).encode();
    assert_eq!(walk, [0x01, 0x63, 0, 0x91, 0]);
    let fence = |peer: &mut Inbound<TcpStream>| {
        // The second reply follows the owner work that comes after the first Pong.
        expect_character_pong(peer);
        expect_character_pong(peer);
    };
    let join_and_defeat = |address| {
        let (mut peer, item_ids) = join(address, false, &[prior_stored]);
        assert_eq!(
            receive(&mut peer),
            ServerMessage::AssignNpc(s2c::AssignNpc {
                unit_id: ACTOR_ID,
                class_id: ACTOR_CLASS,
                x: 98,
                y: 145,
                life: 128,
                bits: vec![1],
            })
        );
        assert_eq!(
            receive(&mut peer),
            ServerMessage::StatWord(s2c::StatWord {
                stat: 6,
                value: 0x0100
            })
        );
        // Entry is two subtiles from the actor. The same strike succeeds
        // after a single clear step brings the owner within radius one.
        peer.write_all(&strike).unwrap();
        fence(&mut peer);
        peer.write_all(&walk).unwrap();
        fence(&mut peer);
        peer.write_all(&strike).unwrap();
        assert_eq!(
            receive(&mut peer),
            ServerMessage::NpcState(s2c::NpcState {
                unit_id: ACTOR_ID,
                message: 9,
                x: 98,
                y: 145,
                life: 40,
                hit_class: 0,
            })
        );
        assert_eq!(receive(&mut peer), drop_packet);
        (peer, item_ids[0])
    };
    let pickup = |unit_id| {
        ClientMessage::PickupItem(c2s::PickupItem {
            unit_type: 4,
            unit_id,
            to_cursor: 0,
        })
        .encode()
    };
    let expected_pickup = pickup(LOOT_ID);
    assert_eq!(
        expected_pickup,
        [0x16, 4, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0, 0, 0, 0]
    );

    let target_loot_command = |sessions| {
        let mut acquire = command(&save, &loot, false, sessions);
        acquire
            .args([
                "--prepared-encounter",
                "98",
                "145",
                "4",
                "256",
                "1500",
                "3",
                "0", // The actor cannot hit from either owner cell.
                "0",
            ])
            .arg("--prepared-target")
            .arg(ACTOR_ID.to_string())
            .arg(ACTOR_CLASS.to_string())
            .args(["4", "1", "3"])
            .arg("--prepared-target-loot")
            .arg(LOOT_ID.to_string())
            .args(["xqz", "101", "16", "1", "2", "1"]);
        acquire
    };
    if !has_saved_item_attachment {
        let mut expire = target_loot_command(1);
        expire.args(["--prepared-target-loot-lifetime", "4"]);
        let (expiry_host, address) = Host::spawn(expire);
        let (mut owner, _) = join_and_defeat(address);

        // The server removes the ground item while the ready owner is idle.
        let mut removal = [0; 6];
        owner.read_exact(&mut removal).unwrap();
        assert_eq!(removal, [0x0a, 4, 0x88, 0x77, 0x66, 0x55]);
        assert!(!loot.exists());
        owner.write_all(&expected_pickup).unwrap();
        fence(&mut owner);
        leave_character(&mut owner);
        expiry_host.finish();
        assert!(!loot.exists(), "expired ground loot published a save");
        assert_eq!(fs::read(&save).unwrap(), original);
        // Preflight leaves the reusable lock file beside the unchanged source.
        assert!(loot.with_added_extension("lock").is_file());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }

    let sessions = if has_saved_item_attachment { 1 } else { 2 };
    let (writer, address) = Host::spawn(target_loot_command(sessions));

    let unclaimed_item_id = if has_saved_item_attachment {
        None
    } else {
        let (mut unclaimed, item_id) = join_and_defeat(address);
        leave_character(&mut unclaimed);
        Some(item_id)
    };
    let (mut claimed, old_item_id) = join_and_defeat(address);
    if let Some(item_id) = unclaimed_item_id {
        assert_ne!(item_id, old_item_id);
    }
    assert!(!loot.exists(), "unclaimed ground loot published a save");
    assert!(loot.with_added_extension("lock").is_file());

    let lift_item =
        |item_id| ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id }).encode();
    if has_saved_item_attachment {
        // The cursor is empty and this ID names the old root in this connection.
        // Its carried membership must still be protected.
        claimed.write_all(&lift_item(old_item_id)).unwrap();
        fence(&mut claimed);
    }
    claimed.write_all(&pickup(LOOT_ID + 1)).unwrap();
    fence(&mut claimed);
    claimed.write_all(&expected_pickup).unwrap();
    assert_eq!(receive(&mut claimed), stored_packet);
    claimed.write_all(&expected_pickup).unwrap();
    fence(&mut claimed);
    assert!(
        !loot.exists(),
        "pickup published a save before terminal capture"
    );
    let lift = lift_item(LOOT_ID);
    assert_eq!(lift, [0x19, 0x88, 0x77, 0x66, 0x55]);
    let lift_loot = |peer: &mut Inbound<TcpStream>, bits: &[u8]| {
        peer.write_all(&lift).unwrap();
        assert_eq!(
            receive(peer),
            ServerMessage::ItemOwned(s2c::ItemOwned {
                action: 0x05,
                component,
                item_id: LOOT_ID,
                owner_type: 0,
                owner_id: 1,
                bits: bits.to_vec(),
            })
        );
    };
    let place = |item_id, x, y| {
        ClientMessage::ItemToBuffer(c2s::ItemToBuffer {
            item_id,
            x,
            y,
            page: 0,
        })
        .encode()
    };
    let stored_loot = |item_id, bits: &[u8]| {
        ServerMessage::ItemWorld(s2c::ItemWorld {
            action: 0x04,
            component,
            item_id,
            bits: bits.to_vec(),
        })
    };
    lift_loot(&mut claimed, LIFTED);
    let (held_record, held_cell) = if has_saved_item_attachment {
        (DIRECT_HELD_RECORD, [2, 1])
    } else {
        for refused in [place(old_item_id, 3, 2), place(LOOT_ID, 0, 0)] {
            claimed.write_all(&refused).unwrap();
            fence(&mut claimed);
        }
        let put = place(LOOT_ID, 3, 2);
        assert_eq!(
            put,
            [
                0x18, 0x88, 0x77, 0x66, 0x55, 3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        claimed.write_all(&put).unwrap();
        assert_eq!(receive(&mut claimed), stored_loot(LOOT_ID, MOVED));
        lift_loot(&mut claimed, LIFTED_AGAIN);
        (HELD_RECORD, [3, 2])
    };
    assert!(
        !loot.exists(),
        "holding moved loot published a save before terminal capture"
    );
    let before_loot = SystemTime::now();
    leave_character(&mut claimed);
    writer.finish();

    // Loading stops after the golem section, so the next save drops the opaque suffix.
    let kept = original.len() - if has_saved_item_attachment { 4 } else { 0 };
    let assert_saved_loot = |bytes: &[u8], record: &[u8], placement| {
        let saved =
            d2_save::item_save::read_validated_player_items(bytes, inventory_at, &tables).unwrap();
        assert_eq!(&bytes[inventory_at..first_item_at], b"JM\x02\x00");
        assert_eq!(saved.records.len(), 2);
        assert_eq!(saved.records[0].parent, None);
        assert_eq!(saved.records[1].parent, None);
        assert_eq!(
            &bytes[saved.records[0].bytes.clone()],
            make_save_file_rules::disk_record(&prior_record).as_slice()
        );
        assert_eq!(&bytes[saved.records[1].bytes.clone()], record);
        let item = &saved.records[1].item;
        assert_eq!(item.code, *b"xqz ");
        assert_eq!((item.mode, item.page, item.x, item.y), placement);
        assert_eq!(saved.corpse.start, corpse_at + record.len());
        assert_eq!(&bytes[saved.corpse.start..], &original[corpse_at..kept]);
    };
    let mut expected = original[..kept].to_vec();
    expected[inventory_at + 2..first_item_at].copy_from_slice(&2_u16.to_le_bytes());
    expected.splice(corpse_at..corpse_at, held_record.iter().copied());
    finalize_character_save(&mut expected);
    let collected = fs::read(&loot).unwrap();
    let [held_x, held_y] = held_cell;
    let held_placement = (4, 0, u32::from(held_x), u32::from(held_y));
    assert_saved_loot(&collected, held_record, held_placement);
    assert_terminal_snapshot(&collected, &expected, &[], before_loot, SystemTime::now());
    assert_eq!(fs::read(&save).unwrap(), original);

    let (reader, address) = Host::spawn(command(&loot, &audit, true, 1));
    let (mut peer, item_ids) = join(
        address,
        true,
        &[prior_stored, (0x12, held_cell, &held_record[2..])],
    );
    let cold_loot_id = item_ids[1];
    expect_character_pong(&mut peer);
    peer.write_all(&place(cold_loot_id, 4, 2)).unwrap();
    let (audit_record, audit_placement) = if has_saved_item_attachment {
        // This item was acquired by the earlier host, but is now an old root.
        fence(&mut peer);
        (held_record, held_placement)
    } else {
        assert_eq!(
            receive(&mut peer),
            stored_loot(cold_loot_id, &PLACED_RECORD[2..])
        );
        (PLACED_RECORD, (MODE_STORED, 1, 4, 2))
    };
    assert!(!audit.exists());
    let before_audit = SystemTime::now();
    leave_character(&mut peer);
    reader.finish();
    let audit_copy = fs::read(&audit).unwrap();
    assert_saved_loot(&audit_copy, audit_record, audit_placement);
    let mut expected = collected.clone();
    expected[corpse_at..corpse_at + audit_record.len()].copy_from_slice(audit_record);
    finalize_character_save(&mut expected);
    assert_terminal_snapshot(&audit_copy, &expected, &[], before_audit, SystemTime::now());
    assert_eq!(fs::read(&loot).unwrap(), collected);
    assert_eq!(fs::read(&save).unwrap(), original);
}

#[test]
fn scalar_character_executable_picks_ground_loot_directly_to_cursor_with_full_bag() {
    const ACTOR_ID: u32 = 0x1122_3344;
    const ACTOR_CLASS: u16 = 0x1234;
    const LOOT_ID: u32 = 0x5566_7788;
    const BLOCKER_RECORD: &[u8] = b"JM\x10\x00\x20\x00\x66\x00\x00\x22\xc6\xb6\x06\x02";
    const BLOCKER_STORED: &[u8] = b"\x10\x00\xa0\x00\x66\x00\x00\x22\xc6\xb6\x06\x02";
    const BLOCKER_LIFTED: &[u8] = b"\x10\x00\xa0\x00\x66\x10\x00\x22\xc6\xb6\x06\x02";
    const HELD_RECORD: &[u8] = b"JM\x10\x00\xa0\x00\x65\x10\x00\x80\x17\xa7\x07\x02";
    const GROUND: [u8; 22] = [
        0x9c, 0x00, 0x16, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x4c, 0x0c,
        0x20, 0x12, 0x00, 0x2f, 0x4e, 0x0f, 0x04,
    ];
    const DIRECT: [u8; 20] = [
        0x9c, 0x01, 0x14, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x10, 0x00,
        0x80, 0x17, 0xa7, 0x07, 0x02,
    ];

    let data = authored_room::authored_character_archives_with_loot(true);
    // One authored 10-by-4 blocker occupies the entire first-page bag.
    let items = b"code\ttype\ttype2\tcompactsave\tstackable\tquest\tquestdiffcheck\tinvwidth\tinvheight\tcomponent\n\
        xqz\txqt\t\t1\t0\t0\t0\t1\t1\t16\n\
        blk\txqt\t\t1\t0\t0\t0\t10\t4\t17\n";
    authored_room::write_archive(
        data.path().join("d2exp.mpq"),
        &[(r"data\global\excel\misc.txt", items)],
    );
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("FullBag.d2s");
    let output = directory.path().join("held.d2s");
    let character = CharacterFixture {
        name: "FullBag",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let mut original = character.realm_save(1);
    let inventory = d2_save::save_sections::CountedCharacterSections::parse(&original, |_| None)
        .unwrap()
        .items_offset;
    assert_eq!(&original[inventory..], b"JM\0\0JM\0\0jfkf\0");
    let root = inventory + 4;
    original[inventory + 2..root].copy_from_slice(&1_u16.to_le_bytes());
    original.splice(root..root, BLOCKER_RECORD.iter().copied());
    finalize_character_save(&mut original);
    fs::write(&input, &original).unwrap();

    let command = |input: &Path, huffman| {
        let mut command = Host::character_command(data.path(), input, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"]);
        command
    };
    let join = |address, huffman, holding_loot: bool| {
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        let mut old_id = 0;
        assert_character_bootstrap_with_owner_items(&mut peer, character, 1, &[], 0, |peer| {
            let ServerMessage::ItemWorld(blocker) = receive(peer) else {
                panic!("expected the original bag blocker");
            };
            assert_eq!((blocker.action, blocker.component), (0x04, 17));
            assert_eq!(blocker.bits, BLOCKER_STORED);
            assert!(![0, u32::MAX, LOOT_ID].contains(&blocker.item_id));
            old_id = blocker.item_id;
            if holding_loot {
                let ServerMessage::ItemWorld(held) = receive(peer) else {
                    panic!("expected the saved loot on the cursor");
                };
                assert_eq!((held.action, held.component), (0x12, 16));
                assert_eq!(held.bits, DIRECT[8..]);
                assert!(![0, u32::MAX, LOOT_ID, old_id].contains(&held.item_id));
            }
        });
        let before_ready = peer.frames();
        for opcode in [0x03, 0x53, 0x07, 0x15] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        assert_eq!(peer.frames(), before_ready);
        expect_load_complete(&mut peer, before_ready, huffman);
        (peer, old_id)
    };
    let pickup = |unit_type, unit_id, to_cursor| {
        ClientMessage::PickupItem(c2s::PickupItem {
            unit_type,
            unit_id,
            to_cursor,
        })
        .encode()
    };
    let attempt = pickup(4, LOOT_ID, 1);
    assert_eq!(
        attempt,
        [0x16, 4, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 1, 0, 0, 0]
    );
    let fence = |peer: &mut Inbound<TcpStream>| {
        // The second reply follows the owner work that comes after the first.
        expect_character_pong(peer);
        expect_character_pong(peer);
    };

    let mut acquire = command(&input, false);
    acquire
        .arg("--save-out")
        .arg(&output)
        .args([
            "--prepared-encounter",
            "98",
            "145",
            "4",
            "256",
            "1500",
            "3",
            "0",
            "0",
        ])
        .arg("--prepared-target")
        .arg(ACTOR_ID.to_string())
        .arg(ACTOR_CLASS.to_string())
        .args(["4", "1", "3"])
        .arg("--prepared-target-loot")
        .arg(LOOT_ID.to_string())
        .args(["xqz", "101", "16", "1", "2", "1"]);
    let (writer, address) = Host::spawn(acquire);
    let (mut peer, blocker) = join(address, false, false);
    assert_eq!(
        receive(&mut peer),
        ServerMessage::AssignNpc(s2c::AssignNpc {
            unit_id: ACTOR_ID,
            class_id: ACTOR_CLASS,
            x: 98,
            y: 145,
            life: 128,
            bits: vec![1],
        })
    );
    assert_eq!(
        receive(&mut peer),
        ServerMessage::StatWord(s2c::StatWord {
            stat: 6,
            value: 256
        })
    );
    peer.write_all(&attempt).unwrap();
    fence(&mut peer);

    // From one subtile away, this left unit strike publishes the authored drop.
    peer.write_all(&[0x06, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11])
        .unwrap();
    assert_eq!(
        receive(&mut peer),
        ServerMessage::NpcState(s2c::NpcState {
            unit_id: ACTOR_ID,
            message: 9,
            x: 98,
            y: 145,
            life: 40,
            hit_class: 0,
        })
    );
    assert_eq!(receive(&mut peer), ServerMessage::decode(&GROUND).unwrap());
    // The full bag rejects the normal pickup. The other requests name the wrong type or ID.
    for refused in [
        pickup(4, LOOT_ID, 0),
        pickup(1, LOOT_ID, 1),
        pickup(4, LOOT_ID + 1, 1),
    ] {
        peer.write_all(&refused).unwrap();
        fence(&mut peer);
    }

    let lift = ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: blocker }).encode();
    peer.write_all(&lift).unwrap();
    assert_eq!(
        receive(&mut peer),
        ServerMessage::ItemOwned(s2c::ItemOwned {
            action: 0x05,
            component: 17,
            item_id: blocker,
            owner_type: 0,
            owner_id: 1,
            bits: BLOCKER_LIFTED.to_vec(),
        })
    );
    peer.write_all(&attempt).unwrap();
    fence(&mut peer);
    let place = ClientMessage::ItemToBuffer(c2s::ItemToBuffer {
        item_id: blocker,
        x: 0,
        y: 0,
        page: 0,
    })
    .encode();
    peer.write_all(&place).unwrap();
    assert_eq!(
        receive(&mut peer),
        ServerMessage::ItemWorld(s2c::ItemWorld {
            action: 0x04,
            component: 17,
            item_id: blocker,
            bits: BLOCKER_STORED.to_vec(),
        })
    );

    peer.write_all(&attempt).unwrap();
    let mut observed = [0; DIRECT.len()];
    peer.read_exact(&mut observed).unwrap();
    assert_eq!(observed, DIRECT);
    assert_eq!(
        ServerMessage::decode(&observed).unwrap(),
        ServerMessage::ItemWorld(s2c::ItemWorld {
            action: 0x01,
            component: 16,
            item_id: LOOT_ID,
            bits: HELD_RECORD[2..].to_vec(),
        })
    );
    peer.write_all(&attempt).unwrap();
    fence(&mut peer);
    assert!(!output.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    writer.finish();

    let mut expected = original.clone();
    expected[inventory + 2..root].copy_from_slice(&2_u16.to_le_bytes());
    let corpse = root + BLOCKER_RECORD.len();
    expected.splice(corpse..corpse, HELD_RECORD.iter().copied());
    finalize_character_save(&mut expected);
    let written = fs::read(&output).unwrap();
    assert_terminal_snapshot(&written, &expected, &[], before, SystemTime::now());

    let (reader, address) = Host::spawn(command(&output, true));
    let (mut restored, _) = join(address, true, true);
    expect_character_pong(&mut restored);
    leave_character(&mut restored);
    reader.finish();
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read(&output).unwrap(), written);
}

#[test]
fn scalar_character_executable_restores_saved_belt_cells_before_bag_items() {
    // A 1x1 beltable item needs an empty slot at its saved X coordinate (0..=15).
    // Construction precedes placement, so a duplicate slot consumes a GUID
    // without adding an item to the player.
    const BELT_0: &[u8] = b"JM\x10\x00\x20\x00\x65\x08\x00\x80\x17\xa7\x07\x02";
    const BELT_3: &[u8] = b"JM\x10\x00\x20\x00\x65\x08\x06\x80\x17\xa7\x07\x02";
    const BAG: &[u8] = b"JM\x10\x00\x20\x00\x65\x00\x24\x82\x17\xa7\x07\x02";
    const COMPONENT: u8 = 16;

    // Compact `rvl` record for belt cell 0.
    assert_eq!(
        d2_items::items::encode_compact_item_bits(
            ItemCode(*b"rvl "),
            0x65,
            d2_items::items::CompactItemPlacement::Belt { cell: 0 },
        )
        .unwrap(),
        [0x10, 0x00, 0xa0, 0x00, 0x65, 0x08, 0x00, 0x20, 0x67, 0xc7, 0x06, 0x02]
    );

    let data = authored_room::authored_character_archives_with_loot(true);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("BeltRestore.d2s");
    let character = CharacterFixture {
        name: "BeltRestore",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let mut save = character.realm_save(1);
    let items = d2_save::save_sections::CountedCharacterSections::parse(&save, |_| None)
        .unwrap()
        .items_offset;
    assert_eq!(&save[items..], b"JM\0\0JM\0\0jfkf\0");
    let start = items + 4;
    save[items + 2..start].copy_from_slice(&4_u16.to_le_bytes());
    save.splice(start..start, [BELT_0, BELT_0, BELT_3, BAG].concat());
    finalize_character_save(&mut save);
    fs::write(&input, &save).unwrap();

    for huffman in [false, true] {
        let mut command = Host::character_command(data.path(), &input, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"]);
        let (host, address) = Host::spawn(command);
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        let mut received = Vec::new();
        assert_character_bootstrap_with_owner_items(&mut peer, character, 1, &[], 0, |peer| {
            for _ in 0..3 {
                let ServerMessage::ItemWorld(item) = receive(peer) else {
                    panic!("expected an owner belt or bag item in the bootstrap");
                };
                received.push(item);
            }
        });
        let ids: Vec<u32> = received.iter().map(|item| item.item_id).collect();
        assert_eq!([ids[1] - ids[0], ids[2] - ids[1]], [2, 1], "{ids:?}");
        let wire = |action, item_id, record: &[u8]| {
            let mut bits = record[2..].to_vec();
            bits[2] |= 0x80; // Set the saved bit only in the wire copy.
            s2c::ItemWorld {
                action,
                component: COMPONENT,
                item_id,
                bits,
            }
        };
        assert_eq!(
            received,
            [
                wire(0x0e, ids[0], BELT_0),
                wire(0x0e, ids[1], BELT_3),
                wire(0x04, ids[2], BAG)
            ]
        );
        for opcode in [0x03, 0x53, 0x07, 0x15] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        expect_load_complete_unframed(&mut peer);
        leave_character(&mut peer);
        host.finish();
    }
}

#[test]
fn scalar_character_executable_moves_compact_item_through_cold_cursor() {
    const SELECTED: &[u8] = b"JM\x10\x00\x20\x00\x65\x00\x24\x82\x17\xa7\x07\x02";
    const NEIGHBOR: &[u8] = b"JM\x10\x00\x20\x00\x65\x00\x00\x82\x17\xa7\x07\x02";
    const HELD: &[u8] = b"JM\x10\x00\x20\x00\x65\x10\x24\x80\x17\xa7\x07\x02";
    const PLACED: &[u8] = b"JM\x10\x00\x20\x00\x65\x00\x46\x82\x17\xa7\x07\x02";
    const LIFTED_BITS: &[u8] = b"\x10\x00\xa0\x00\x65\x10\x24\x82\x17\xa7\x07\x02";
    const COMPONENT: u8 = 16; // The authored xqz row in misc.txt.

    let data = authored_room::authored_character_archives_with_loot(true);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("BagCursor.d2s");
    let held = directory.path().join("held.d2s");
    let placed = directory.path().join("placed.d2s");
    let character = CharacterFixture {
        name: "BagCursor",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };

    let mut original = character.realm_save(1);
    let items = d2_save::save_sections::CountedCharacterSections::parse(&original, |_| None)
        .unwrap()
        .items_offset;
    assert_eq!(&original[items..], b"JM\0\0JM\0\0jfkf\0");
    let start = items + 4;
    let end = start + SELECTED.len() + NEIGHBOR.len();
    original[items + 2..start].copy_from_slice(&2_u16.to_le_bytes());
    // The selected root starts first and must move to the end of the held save.
    original.splice(start..start, [SELECTED, NEIGHBOR].concat());
    finalize_character_save(&mut original);
    fs::write(&input, &original).unwrap();

    let assert_snapshot = |written: &[u8], source: &[u8], records: [&[u8]; 2], before| {
        let mut expected = source.to_vec();
        expected[start..end].copy_from_slice(&records.concat());
        finalize_character_save(&mut expected);
        assert_terminal_snapshot(written, &expected, &[], before, SystemTime::now());
    };
    let command = |input: &Path, output: Option<&Path>, huffman| {
        let mut command = Host::character_command(data.path(), input, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"]);
        if let Some(output) = output {
            command.arg("--save-out").arg(output);
        }
        command
    };
    let item_world = |action, item_id, record: &[u8]| {
        let mut bits = record[2..].to_vec();
        bits[2] |= 0x80; // Set the saved bit only in the wire copy.
        s2c::ItemWorld {
            action,
            component: COMPONENT,
            item_id,
            bits,
        }
    };
    let join = |address, huffman, expected: [(u8, &[u8]); 2]| {
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        let mut ids = [0; 2];
        assert_character_bootstrap_with_owner_items(&mut peer, character, 1, &[], 0, |peer| {
            for ((action, record), id) in expected.into_iter().zip(&mut ids) {
                let ServerMessage::ItemWorld(item) = receive(peer) else {
                    panic!("expected owner item action {action:#04x} in bootstrap");
                };
                assert!(![0, u32::MAX].contains(&item.item_id));
                *id = item.item_id;
                assert_eq!(item, item_world(action, *id, record));
            }
        });
        assert_ne!(ids[0], ids[1]);
        let bootstrap_frame = peer.frames();
        for opcode in [0x03, 0x53, 0x07, 0x15] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        assert_eq!(peer.frames(), bootstrap_frame);
        expect_load_complete(&mut peer, bootstrap_frame, huffman);
        (peer, ids)
    };

    let (writer, address) = Host::spawn(command(&input, Some(&held), false));
    let (mut peer, [selected_id, _]) = join(address, false, [(0x04, SELECTED), (0x04, NEIGHBOR)]);
    let lift = ClientMessage::PickupBufferItem(c2s::PickupBufferItem {
        item_id: selected_id,
    })
    .encode();
    assert_eq!(lift[0], 0x19);
    assert_eq!(&lift[1..], &selected_id.to_le_bytes());
    peer.write_all(&lift).unwrap();
    assert_eq!(
        receive(&mut peer),
        ServerMessage::ItemOwned(s2c::ItemOwned {
            action: 0x05,
            component: COMPONENT,
            item_id: selected_id,
            owner_type: 0,
            owner_id: 1,
            bits: LIFTED_BITS.to_vec(),
        })
    );
    assert!(!held.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    writer.finish();
    let held_bytes = fs::read(&held).unwrap();
    assert_snapshot(&held_bytes, &original, [NEIGHBOR, HELD], before);

    let (placer, address) = Host::spawn(command(&held, Some(&placed), true));
    let (mut peer, [neighbor_id, held_id]) = join(address, true, [(0x04, NEIGHBOR), (0x12, HELD)]);
    let place = |item_id, x, y| {
        ClientMessage::ItemToBuffer(c2s::ItemToBuffer {
            item_id,
            x,
            y,
            page: 0,
        })
        .encode()
    };
    for refused in [place(neighbor_id, 3, 2), place(held_id, 0, 0)] {
        peer.write_all(&refused).unwrap();
        // The second Pong follows the owner work that comes after the first.
        expect_character_pong(&mut peer);
        expect_character_pong(&mut peer);
    }
    let put = place(held_id, 3, 2);
    assert_eq!(put[0], 0x18);
    assert_eq!(&put[1..5], &held_id.to_le_bytes());
    assert_eq!(&put[5..], &[3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
    peer.write_all(&put).unwrap();
    assert_eq!(
        receive(&mut peer),
        ServerMessage::ItemWorld(item_world(0x04, held_id, PLACED))
    );
    assert!(!placed.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    placer.finish();
    let placed_bytes = fs::read(&placed).unwrap();
    assert_snapshot(&placed_bytes, &held_bytes, [NEIGHBOR, PLACED], before);

    let (reader, address) = Host::spawn(command(&placed, None, false));
    let (mut peer, _) = join(address, false, [(0x04, NEIGHBOR), (0x04, PLACED)]);
    expect_character_pong(&mut peer);
    leave_character(&mut peer);
    reader.finish();
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read(&held).unwrap(), held_bytes);
    assert_eq!(fs::read(&placed).unwrap(), placed_bytes);
}

#[test]
fn scalar_character_executable_exchanges_compact_roots_and_cold_restores_them() {
    // The formats distinguish the two otherwise identical authored compact items.
    const BAG: &[u8] = b"JM\x10\x00\x20\x00\x66\x00\x00\x82\x17\xa7\x07\x02";
    const CURSOR: &[u8] = b"JM\x10\x00\x20\x00\x65\x10\x24\x80\x17\xa7\x07\x02";
    const INCOMING_BAG: &[u8] = b"JM\x10\x00\x20\x00\x65\x00\x00\x82\x17\xa7\x07\x02";
    const DISPLACED_CURSOR: &[u8] = b"JM\x10\x00\x20\x00\x66\x10\x00\x80\x17\xa7\x07\x02";

    let data = authored_room::authored_character_archives_with_loot(true);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("exchange.d2s");
    let output = directory.path().join("exchanged.d2s");
    let character = CharacterFixture {
        name: "BagExchange",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let mut original = character.realm_save(1);
    let items = d2_save::save_sections::CountedCharacterSections::parse(&original, |_| None)
        .unwrap()
        .items_offset;
    assert_eq!(&original[items..], b"JM\0\0JM\0\0jfkf\0");
    let start = items + 4;
    let end = start + BAG.len() + CURSOR.len();
    original[items + 2..start].copy_from_slice(&2_u16.to_le_bytes());
    original.splice(start..start, [BAG, CURSOR].concat());
    finalize_character_save(&mut original);
    fs::write(&input, &original).unwrap();

    let command = |input: &Path, huffman| {
        let mut command = Host::character_command(data.path(), input, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"]);
        command
    };
    let item_wire = |action, id: u32, record: &[u8]| {
        let mut packet = [0; 20];
        packet[..4].copy_from_slice(&[0x9c, action, 20, 16]);
        packet[4..8].copy_from_slice(&id.to_le_bytes());
        packet[8..].copy_from_slice(&record[2..]);
        packet[10] |= 0x80; // Set the saved bit in the wire copy.
        packet
    };
    let join = |address, huffman, records: [&[u8]; 2]| {
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        let mut ids = [0; 2];
        assert_character_bootstrap_with_owner_items(&mut peer, character, 1, &[], 0, |peer| {
            for ((action, record), id) in [0x04, 0x12].into_iter().zip(records).zip(&mut ids) {
                let mut wire = [0; 20];
                peer.read_exact(&mut wire).unwrap();
                *id = u32::from_le_bytes(wire[4..8].try_into().unwrap());
                assert!(![0, u32::MAX].contains(id));
                assert_eq!(wire, item_wire(action, *id, record));
            }
        });
        assert_ne!(ids[0], ids[1]);
        let before_ready = peer.frames();
        for opcode in [0x03, 0x53, 0x07, 0x15] {
            assert_eq!(receive(&mut peer).opcode(), opcode);
        }
        assert_eq!(peer.frames(), before_ready);
        expect_load_complete(&mut peer, before_ready, huffman);
        (peer, ids)
    };
    let exchange = |cursor_item_id, item_id, x, y| {
        ClientMessage::SwitchInventoryItem(c2s::SwitchInventoryItem {
            cursor_item_id,
            item_id,
            x,
            y,
        })
        .encode()
    };
    let fence = |peer: &mut Inbound<TcpStream>| {
        // The second reply follows the owner work that comes after the first.
        expect_character_pong(peer);
        expect_character_pong(peer);
    };

    let mut writer_command = command(&input, false);
    writer_command.arg("--save-out").arg(&output);
    let (writer, address) = Host::spawn(writer_command);
    let (mut peer, [bag, cursor]) = join(address, false, [BAG, CURSOR]);
    for refused in [
        exchange(bag, cursor, 0, 0),
        exchange(cursor, cursor, 0, 0),
        exchange(cursor, 0, 0, 0),
        exchange(cursor, bag, 10, 0),
        exchange(cursor, bag, 0, 4),
    ] {
        peer.write_all(&refused).unwrap();
        fence(&mut peer);
        assert!(!output.exists());
    }

    let swap = exchange(cursor, bag, 0, 0);
    let mut expected = [0; 17];
    expected[0] = 0x1f;
    expected[1..5].copy_from_slice(&cursor.to_le_bytes());
    expected[5..9].copy_from_slice(&bag.to_le_bytes());
    assert_eq!(swap, expected);
    peer.write_all(&swap).unwrap();
    for (id, record) in [(bag, DISPLACED_CURSOR), (cursor, INCOMING_BAG)] {
        let mut wire = [0; 20];
        peer.read_exact(&mut wire).unwrap();
        let expected = item_wire(0x0d, id, record);
        assert_eq!(wire, expected);
        assert_eq!(
            ServerMessage::decode(&wire).unwrap(),
            ServerMessage::ItemWorld(s2c::ItemWorld {
                action: 0x0d,
                component: 16,
                item_id: id,
                bits: expected[8..].to_vec(),
            })
        );
    }
    fence(&mut peer);
    // Replaying the request with its old cursor ID leaves the completed exchange intact.
    peer.write_all(&swap).unwrap();
    fence(&mut peer);
    assert!(!output.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    writer.finish();

    let mut expected = original.clone();
    expected[start..end].copy_from_slice(&[INCOMING_BAG, DISPLACED_CURSOR].concat());
    finalize_character_save(&mut expected);
    let written = fs::read(&output).unwrap();
    assert_terminal_snapshot(&written, &expected, &[], before, SystemTime::now());

    let (reader, address) = Host::spawn(command(&output, true));
    let (mut restored, _) = join(address, true, [INCOMING_BAG, DISPLACED_CURSOR]);
    expect_character_pong(&mut restored);
    leave_character(&mut restored);
    reader.finish();
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read(&output).unwrap(), written);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn classic_character_preserves_and_readmits_a_terminal_snapshot() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data = Path::new(&data);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("classic.d2s");
    let output = directory.path().join("snapshot.d2s");
    let mut source = classic_save(true, 21);
    add_classic_potion(&mut source, data);
    fs::write(&input, &source).unwrap();

    let mut command = Host::character_command(data, &input, false, 1);
    command.arg("--save-out").arg(&output);
    let (server, address) = Host::spawn(command);
    let mut peer = connect(address, false);
    send_character_logon(
        &mut peer,
        CLASSIC_CHARACTER.name,
        CLASSIC_CHARACTER.class_id,
    );
    expect_classic_ready(&mut peer, true);
    send_join_act(&mut peer);
    expect_classic_bootstrap(&mut peer);
    receive_ordinary_act_one(&mut peer);
    expect_character_pong(&mut peer);
    assert!(!output.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    let after = SystemTime::now();
    server.finish();

    let written = fs::read(&output).unwrap();
    assert_terminal_snapshot(&written, &source, &[], before, after);
    assert_eq!(fs::read(&input).unwrap(), source);
    let (server, address) = Host::spawn(Host::character_command(data, &output, true, 1));
    let mut peer = connect(address, true);
    send_character_logon(
        &mut peer,
        CLASSIC_CHARACTER.name,
        CLASSIC_CHARACTER.class_id,
    );
    expect_classic_ready(&mut peer, true);
    send_join_act(&mut peer);
    expect_classic_bootstrap(&mut peer);
    receive_ordinary_act_one(&mut peer);
    leave_character(&mut peer);
    server.finish();
    assert_eq!(fs::read(&output).unwrap(), written);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn refuses_bad_save_sections_and_keeps_listening() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("TestHero.d2s");
    let save_out = dir.path().join("refused.d2s");
    let (valid, skill_start) = character_save();
    let inventory_start = skill_start + 2 + SKILL_COUNT;
    let corpse_start = inventory_start + 4;
    let tail_start = corpse_start + 4;
    let full = valid.as_slice();
    for (case, (template, changes, error_code, huffman)) in [
        // A bad quest block takes precedence over a bad waypoint record.
        (full, &[(335, 0), (641, 3)][..], 2, false),
        (full, &[(342, 1)][..], 2, true),
        (full, &[(641, 3)][..], 3, false),
        (full, &[(641, 3), (713, 0)][..], 3, true),
        (full, &[(714, 0)][..], 0x0b, false),
        // A bad intro block is checked before a bad stats marker.
        (full, &[(713, 0), (STATS_OFFSET, 0)][..], 0x0b, true),
        (&full[..STATS_OFFSET - 1], &[][..], 0x0b, true),
        (full, &[(STATS_OFFSET, 0)][..], 4, false),
        (full, &[(skill_start, 0)][..], 5, true),
        (
            full,
            &[(inventory_start, 0), (corpse_start, 0), (tail_start, 0)][..],
            7,
            false,
        ),
        (&full[..inventory_start + 2], &[][..], 7, true),
        (
            full,
            &[(corpse_start + 2, 2), (tail_start, 0)][..],
            8,
            false,
        ),
        (&full[..corpse_start], &[][..], 8, false),
        (&full[..corpse_start + 2], &[][..], 8, true),
        (full, &[(tail_start, 0)][..], 0x0a, false),
        (&full[..tail_start + 4], &[][..], 0x0a, true),
    ]
    .into_iter()
    .enumerate()
    {
        let mut corrupt = template.to_vec();
        for &(offset, invalid_byte) in changes {
            corrupt[offset] = invalid_byte;
        }
        finalize_character_save(&mut corrupt);
        fs::write(&save, &corrupt).unwrap();
        let mut command = Host::character_command(Path::new(&data), &save, huffman, 2);
        if case == 0 {
            command.arg("--save-out").arg(&save_out);
        }
        let (server, address) = Host::spawn(command);

        // Both connections hit the same configured save. The second proves the listener survived.
        for _ in 0..2 {
            let mut peer = character_ready(address, huffman);
            peer.write_all(&[0x6b]).unwrap();
            let mut packet = [0; 5];
            peer.read_exact(&mut packet).unwrap();
            assert_eq!(packet, [0xb4, error_code, 0, 0, 0]);
            assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        }
        server.finish();
        assert_eq!(fs::read(&save).unwrap(), corrupt);
        assert!(!save_out.exists(), "a refused load published a snapshot");
    }
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn refuses_dead_hardcore_save_before_assignment_or_snapshot() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("dead.d2s");
    let output = directory.path().join("output.d2s");
    let (mut source, _) = PRIMARY_CHARACTER.save(true);
    source[36] |= 0x08;
    finalize_character_save(&mut source);
    fs::write(&save, &source).unwrap();
    let mut command = Host::character_command(Path::new(&data), &save, false, 2);
    command.arg("--save-out").arg(&output);
    let (server, address) = Host::spawn(command);

    for _ in 0..2 {
        let mut peer = ready_saved_character(address, false, true, PRIMARY_CHARACTER);
        send_join_act(&mut peer);
        let mut packet = [0; 5];
        peer.read_exact(&mut packet).unwrap();
        assert_eq!(packet, [0xb4, 0x15, 0, 0, 0]);
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    }

    server.finish();
    assert_eq!(fs::read(&save).unwrap(), source);
    assert!(!output.exists(), "a refused load published a snapshot");
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn character_terminal_snapshot_can_be_admitted_by_a_fresh_host() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data = Path::new(&data);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.d2s");
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let table = archives
        .read(r"data\global\excel\levels.txt")
        .unwrap()
        .unwrap();
    let skills = archives
        .read(r"data\global\excel\skills.txt")
        .unwrap()
        .unwrap();
    let skill_count = u16::try_from(Table::parse("skills", &skills.bytes).records().len()).unwrap();
    assert!((41..0x1000).contains(&skill_count));
    drop(archives);
    let table = String::from_utf8_lossy(&table.bytes);
    let town_one = installed_town_line(&table, "Rogue Encampment", 1, 0);
    let town_two = installed_town_line(&table, "Lut Gholein", 40, 1);
    let character = CharacterFixture {
        ranks: &[(0, 5), (4, 3), (12, 7)],
        ..PRIMARY_CHARACTER
    };
    let raw_edits = [(2, [0x24, 0x80, 0, 0]), (5, [0xff, 0xff, 0, 0])];
    // An item index past the carried list resolves to GUID -1 before the first
    // 0x7B, so slots 7, 9 and 15 arrive as plain skill hotkeys.
    let original_hotkeys = [
        (2, Some((40, 0))),
        (5, Some((40, 8))),
        (7, Some((40, 0))),
        (9, Some((36, 8))),
        (11, None),
        (15, Some((48, 8))),
    ];
    // The save header stores an out-of-range item index as 0, so the binding
    // reloads as a plain skill hotkey.
    let restored_hotkeys = [
        (2, Some((36, 8))),
        (5, None),
        (7, Some((40, 0))),
        (9, Some((36, 8))),
        (11, None),
        (15, Some((48, 8))),
    ];
    let [skill_count_lo, skill_count_hi] = skill_count.to_le_bytes();

    for (huffman, saved_act, output_name, expected_town) in [
        (false, 0x81, "raw.d2s", &town_two),
        (true, 0x85, "huffman.d2s", &town_one),
    ] {
        let output = directory.path().join(output_name);
        let (mut original, _) = character.save(false);
        original[0x30..0x34].copy_from_slice(&946_684_800_u32.to_le_bytes());
        original[0x34..0x38].copy_from_slice(&0x7351_260b_u32.to_le_bytes());
        original[0xa8] = saved_act;
        original[0xa9] = 0x83;
        original[0xaa] = 0x84;
        original[0xab..0xaf].copy_from_slice(&0xc2d3_e4f5_u32.to_le_bytes());
        for (slot, bytes) in [
            (2, [0x28, 0, 0, 0]),
            (5, [0x28, 0x80, 0, 0]),
            (7, [0x28, 0, 0xc3, 0x02]),
            (9, [0x24, 0x80, 0x34, 0x12]),
            (11, [skill_count_lo, skill_count_hi, 0, 0]),
            (15, [0x30, 0x80, 0x56, 0x12]),
        ] {
            set_fixture_hotkey(&mut original, slot, bytes);
        }
        if !huffman {
            // Expansion saves require `jf` after the corpse list. The writer emits
            // only loaded state, so the snapshot has no opaque suffix.
            // A save marked dead is still admissible without the Hardcore flag.
            original[36] |= 0x08;
        }
        finalize_character_save(&mut original);
        fs::write(&input, &original).unwrap();

        let sessions = if huffman { 3 } else { 4 };
        let mut command = Host::character_command(data, &input, huffman, sessions);
        command.arg("--save-out").arg(&output);
        let (server, address) = Host::spawn(command);
        assert!(!output.exists());
        assert_character_rejected(address, huffman, character.name, 0);
        assert!(!output.exists());
        let unopened = ready_saved_character(address, huffman, false, character);
        drop(unopened);

        let mut peer = ready_saved_character(address, huffman, false, character);
        assert!(
            !output.exists(),
            "an unfinished admission published a snapshot"
        );
        send_join_act(&mut peer);
        assert_character_bootstrap_with_hotkeys(&mut peer, character, 1, &original_hotkeys);
        if huffman {
            // A saved Normal act of 5 falls back to Act I.
            receive_ordinary_act_one(&mut peer);
        }
        assert_quiet(&mut peer, "unexpected output after snapshot bootstrap");
        if !huffman {
            bind_hotkeys(
                &mut peer,
                &[
                    c2s::BindHotkey {
                        skill: 36,
                        left: true,
                        hotkey: 2,
                        item_id: u32::MAX,
                    },
                    c2s::BindHotkey {
                        skill: 0x7fff,
                        left: false,
                        hotkey: 5,
                        item_id: u32::MAX,
                    },
                    c2s::BindHotkey {
                        skill: 36,
                        left: true,
                        hotkey: 16,
                        item_id: u32::MAX,
                    },
                    c2s::BindHotkey {
                        skill: 37,
                        left: false,
                        hotkey: 2,
                        item_id: u32::MAX,
                    },
                    c2s::BindHotkey {
                        skill: 36,
                        left: true,
                        hotkey: 7,
                        item_id: 123,
                    },
                    c2s::BindHotkey {
                        skill: skill_count,
                        left: false,
                        hotkey: 9,
                        item_id: u32::MAX,
                    },
                ],
            );
        }
        assert_repeat_join_act_is_ignored(&mut peer);
        expect_character_pong(&mut peer);
        assert!(
            !output.exists(),
            "loaded session published before the terminal hook"
        );
        let before = SystemTime::now();
        leave_character(&mut peer);
        let after = SystemTime::now();
        let first_snapshot = if huffman {
            None
        } else {
            let first = same_file::Handle::from_path(&output).unwrap();
            let mut again = ready_saved_character(address, huffman, false, character);
            send_join_act(&mut again);
            assert_character_bootstrap_with_hotkeys(&mut again, character, 1, &original_hotkeys);
            expect_character_pong(&mut again); // This saved Act II load has no act pair.
            bind_hotkeys(
                &mut again,
                &[c2s::BindHotkey {
                    skill: 40,
                    left: false,
                    hotkey: 2,
                    item_id: u32::MAX,
                }],
            );
            leave_character(&mut again);
            Some(first)
        };
        let lines = server.finish_with_output();
        if let Some(first) = first_snapshot {
            assert_eq!(first, same_file::Handle::from_path(&output).unwrap());
        }
        assert!(lines.contains(expected_town), "{lines:?}");
        assert_eq!(fs::read(&input).unwrap(), original);

        let edits = if huffman {
            &[][..]
        } else {
            raw_edits.as_slice()
        };
        assert_terminal_snapshot(&fs::read(&output).unwrap(), &original, edits, before, after);
    }

    let snapshot = directory.path().join("raw.d2s");
    let written = fs::read(&snapshot).unwrap();
    let output = directory.path().join("roundtrip.d2s");
    let mut command = Host::character_command(data, &snapshot, true, 1);
    command.arg("--save-out").arg(&output);
    let (server, address) = Host::spawn(command);
    let mut peer = ready_saved_character(address, true, false, character);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_hotkeys(&mut peer, character, 1, &restored_hotkeys);
    bind_hotkeys(
        &mut peer,
        &[
            c2s::BindHotkey {
                skill: 40,
                left: false,
                hotkey: 2,
                item_id: 123,
            },
            c2s::BindHotkey {
                skill: 40,
                left: false,
                hotkey: 14,
                item_id: u32::MAX,
            },
        ],
    );
    expect_character_pong(&mut peer);
    assert!(!output.exists());
    let before = SystemTime::now();
    leave_character(&mut peer);
    let after = SystemTime::now();
    assert!(server.finish_with_output().contains(&town_two));
    assert_eq!(fs::read(&snapshot).unwrap(), written);
    assert_terminal_snapshot(
        &fs::read(&output).unwrap(),
        &written,
        &[(14, [0x28, 0, 0, 0])],
        before,
        after,
    );
}

/// Identified hp1 belt records (cells 1 and 0).
const TWO_BELT_CELL_1: [u8; 14] = [
    0x4a, 0x4d, 0x10, 0x00, 0xa0, 0x00, 0x02, 0x08, 0x02, 0x80, 0x06, 0x17, 0x03, 0x02,
];
const TWO_BELT_CELL_0: [u8; 14] = [
    0x4a, 0x4d, 0x10, 0x00, 0xa0, 0x00, 0x02, 0x08, 0x00, 0x80, 0x06, 0x17, 0x03, 0x02,
];

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn persisted_character_survives_every_save_trigger_and_process_restarts() {
    // Each trigger rewrites the local file even if the character is unchanged.
    // Forced and orderly departures save the player, a dropped socket saves
    // during cleanup, and shutdown saves after termination. Each join rereads
    // the file written by the preceding trigger.
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data = Path::new(&data);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("persisted.d2s");
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let table = archives
        .read(r"data\global\excel\levels.txt")
        .unwrap()
        .unwrap();
    drop(archives);
    let table = String::from_utf8_lossy(&table.bytes);
    let town_two = installed_town_line(&table, "Lut Gholein", 40, 1);
    let character = CharacterFixture {
        ranks: &[(0, 5), (4, 3), (12, 7)],
        ..PRIMARY_CHARACTER
    };
    // The level 5 character carries gold within the inventory limit, banked gold
    // and two belt potions in insertion order (cell 1, then cell 0).
    let stat = |id, value| CharStat { id, param: 0, value };
    let (mut original, _) = character.save_with_stats(
        false,
        SKILL_COUNT,
        &[stat(12, 5), stat(14, 30_000), stat(15, 100_000)],
    );
    original[0x2b] = 5;
    let player_list = original.len() - b"JM\0\0JM\0\0jfkf\0".len();
    original.truncate(player_list);
    original.extend_from_slice(b"JM\x02\0");
    original.extend_from_slice(&TWO_BELT_CELL_1);
    original.extend_from_slice(&TWO_BELT_CELL_0);
    original.extend_from_slice(b"JM\0\0jfkf\0");
    original[0x30..0x34].copy_from_slice(&946_684_800_u32.to_le_bytes());
    original[0x34..0x38].copy_from_slice(&0x7351_260b_u32.to_le_bytes());
    original[0xa8] = 0x81;
    original[0xab..0xaf].copy_from_slice(&0xc2d3_e4f5_u32.to_le_bytes());
    finalize_character_save(&mut original);
    fs::write(&input, &original).unwrap();

    let persist = |huffman: bool, sessions: usize| {
        let mut command = Host::character_command(data, &input, huffman, sessions);
        command.arg("--persist");
        command
    };
    let bind = |peer: &mut Inbound<TcpStream>, skill: u16, left: bool, hotkey: u16| {
        bind_hotkeys(
            peer,
            &[c2s::BindHotkey {
                skill,
                left,
                hotkey,
                item_id: u32::MAX,
            }],
        );
        expect_character_pong(peer);
    };
    let wait_for_write = |previous: &[u8]| {
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        loop {
            if let Ok(current) = fs::read(&input)
                && current != previous
            {
                return current;
            }
            assert!(Instant::now() < deadline, "no in-place save was written");
            thread::sleep(Duration::from_millis(10));
        }
    };
    let walk = |peer: &mut Inbound<TcpStream>| {
        peer.write_all(
            &ClientMessage::Move(MoveCommand::Walk(Position { x: 5100, y: 5100 })).encode(),
        )
        .unwrap();
        expect_character_pong(peer);
    };

    let first: &[(usize, [u8; 4])] = &[(2, [0x24, 0x80, 0, 0])];
    let second: &[(usize, [u8; 4])] = &[(2, [0x24, 0x80, 0, 0]), (5, [0x28, 0, 0, 0])];
    let third: &[(usize, [u8; 4])] = &[
        (2, [0x24, 0x80, 0, 0]),
        (5, [0x28, 0, 0, 0]),
        (7, [0x28, 0x80, 0, 0]),
    ];
    let fourth: &[(usize, [u8; 4])] = &[
        (2, [0x24, 0x80, 0, 0]),
        (5, [0x28, 0, 0, 0]),
        (7, [0x28, 0x80, 0, 0]),
        (9, [0xff, 0xff, 0, 0]),
    ];

    // Process A: join, move, bind, then drop the socket without 0x69 and kill
    // the server once the cleanup save is visible.
    let (server, address) = Host::spawn(persist(false, 4));
    let mut peer = ready_saved_character(address, false, false, character);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_hotkeys(&mut peer, character, 1, &[]);
    walk(&mut peer);
    bind(&mut peer, 36, true, 2);
    assert_eq!(
        fs::read(&input).unwrap(),
        original,
        "saved before a trigger"
    );
    let before = SystemTime::now();
    drop(peer);
    let dropped = wait_for_write(&original);
    let after = SystemTime::now();
    assert_terminal_snapshot(&dropped, &original, first, before, after);
    drop(server);

    // Process B: forced disconnect (0x70), then an orderly leave, each
    // re-admitted from the file the previous trigger wrote.
    let (server, address) = Host::spawn(persist(false, 2));
    let mut peer = ready_saved_character(address, false, false, character);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_hotkeys(&mut peer, character, 1, &[(2, Some((36, 8)))]);
    bind(&mut peer, 40, false, 5);
    let before = SystemTime::now();
    peer.write_all(&[0x70]).unwrap();
    let mut terminal = Vec::new();
    peer.read_to_end(&mut terminal).unwrap();
    assert_eq!(terminal, [0xb0]);
    let forced = fs::read(&input).unwrap();
    assert_terminal_snapshot(&forced, &original, second, before, SystemTime::now());

    let mut peer = ready_saved_character(address, false, false, character);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_hotkeys(
        &mut peer,
        character,
        1,
        &[(2, Some((36, 8))), (5, Some((40, 0)))],
    );
    walk(&mut peer);
    bind(&mut peer, 40, true, 7);
    let before = SystemTime::now();
    leave_character(&mut peer);
    let left = fs::read(&input).unwrap();
    assert_terminal_snapshot(&left, &original, third, before, SystemTime::now());
    assert!(server.finish_with_output().contains(&town_two));

    // Process C: host stop saves the loaded session after 0xB0.
    let mut command = persist(false, 1);
    command.arg("--exit-on-input-end").stdin(Stdio::piped());
    let (mut server, address) = Host::spawn(command);
    let stop_input = server.child.stdin.take().unwrap();
    let mut peer = ready_saved_character(address, false, false, character);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_hotkeys(
        &mut peer,
        character,
        1,
        &[(2, Some((36, 8))), (5, Some((40, 0))), (7, Some((40, 8)))],
    );
    bind(&mut peer, 0x7fff, false, 9);
    let before = SystemTime::now();
    // The pong after the binding marks its frame; closing the host's input then stops it.
    drop(stop_input);
    peer.get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut terminal = Vec::new();
    peer.read_to_end(&mut terminal).unwrap();
    assert_eq!(terminal, [0xb0, 0x06, 0xb0]);
    server.finish();
    let stopped = fs::read(&input).unwrap();
    assert_terminal_snapshot(&stopped, &original, fourth, before, SystemTime::now());

    // Process D: a cold Huffman host restores every persisted field. An
    // unchanged session still rewrites the file with a new time.
    let (server, address) = Host::spawn(persist(true, 1));
    let mut peer = ready_saved_character(address, true, false, character);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_hotkeys(
        &mut peer,
        character,
        1,
        &[
            (2, Some((36, 8))),
            (5, Some((40, 0))),
            (7, Some((40, 8))),
            (9, None),
        ],
    );
    expect_character_pong(&mut peer);
    let before = SystemTime::now();
    leave_character(&mut peer);
    let after = SystemTime::now();
    server.finish();
    let cold = fs::read(&input).unwrap();
    assert_terminal_snapshot(&cold, &original, fourth, before, after);
    let header = SaveHeader::parse(&cold).unwrap();
    assert_eq!(header.name, character.name.as_bytes());
    let entries: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 2, "{entries:?}");
}

fn bind_hotkeys(
    peer: &mut Inbound<impl Read + Write + Borrow<TcpStream>>,
    commands: &[c2s::BindHotkey],
) {
    let batch: Vec<u8> = commands
        .iter()
        .cloned()
        .flat_map(|bind| ClientMessage::BindHotkey(bind).encode())
        .collect();
    peer.write_all(&batch).unwrap();
    assert_quiet(peer, "hotkey binding must not emit an immediate reply");
}

fn set_fixture_hotkey(bytes: &mut [u8], slot: usize, record: [u8; 4]) {
    let start = 0x38 + slot * 4;
    bytes[start..start + 4].copy_from_slice(&record);
}

fn assert_terminal_snapshot(
    written: &[u8],
    source: &[u8],
    edits: &[(usize, [u8; 4])],
    before: SystemTime,
    after: SystemTime,
) {
    // Local saves also set the extended timestamp to -1.
    assert_saved_snapshot(written, source, edits, before, after, u32::MAX.to_le_bytes());
}

fn assert_realm_snapshot(
    written: &[u8],
    source: &[u8],
    edits: &[(usize, [u8; 4])],
    before: SystemTime,
    after: SystemTime,
) {
    assert_saved_snapshot(
        written,
        source,
        edits,
        before,
        after,
        u32::MAX.to_le_bytes(),
    );
}

/// The header takes its level from live stat 12. Read it using the default
/// stat widths, returning zero if absent. Fixtures with custom widths omit it.
fn fixture_level(bytes: &[u8]) -> u8 {
    let stats = &bytes[STATS_OFFSET + 2..];
    let bit = |position: usize| u32::from(stats[position / 8] >> (position % 8) & 1);
    let mut reader = 0;
    let mut read = |width: u32| {
        let value = (0..width).fold(0, |acc, shift| acc | bit(reader + shift as usize) << shift);
        reader += width as usize;
        value
    };
    loop {
        let id = read(9);
        let Some((value_bits, param_bits)) = fixture_stat_width(id) else {
            return 0;
        };
        read(param_bits);
        let value = read(value_bits);
        if id == 12 {
            return value as u8;
        }
    }
}

fn fixture_stat_width(id: u32) -> Option<(u32, u32)> {
    make_save_file_rules::vanilla_stat_width(id)
}

fn assert_saved_snapshot(
    written: &[u8],
    source: &[u8],
    edits: &[(usize, [u8; 4])],
    before: SystemTime,
    after: SystemTime,
    time_ex: [u8; 4],
) {
    let timestamp = u32::from_le_bytes(written[0x30..0x34].try_into().unwrap());
    let before = before.duration_since(UNIX_EPOCH).unwrap().as_secs();
    let after = after.duration_since(UNIX_EPOCH).unwrap().as_secs();
    assert!(
        (before..=after).contains(&u64::from(timestamp)),
        "timestamp {timestamp} outside {before}–{after}"
    );
    let mut expected = source.to_vec();
    expected[0x30..0x34].copy_from_slice(&timestamp.to_le_bytes());
    expected[0x34..0x38].copy_from_slice(&time_ex);
    for &(slot, record) in edits {
        set_fixture_hotkey(&mut expected, slot, record);
    }
    // These fixtures have no head, torso or arm equipment to show in the header.
    let level = fixture_level(&expected);
    make_save_file_rules::apply_item_disk_flags(&mut expected);
    let carried_items = make_save_file_rules::carried_item_count(&expected);
    make_save_file_rules::apply_make_save_file_rules(
        &mut expected,
        make_save_file_rules::LiveHeader {
            carried_items,
            ..make_save_file_rules::LiveHeader::normal(level)
        },
    );
    finalize_character_save(&mut expected);
    assert_eq!(
        SaveHeader::parse(written).unwrap(),
        SaveHeader::parse(&expected).unwrap()
    );
    assert_eq!(written.len(), expected.len());
    // Report a content byte before the checksum that covers it.
    for (offset, (&actual, &wanted)) in written.iter().zip(&expected).enumerate() {
        if !(0x0c..0x10).contains(&offset) {
            assert_eq!(
                actual, wanted,
                "unexpected snapshot byte at offset {offset:#06x}"
            );
        }
    }
    assert_eq!(written[0x0c..0x10], expected[0x0c..0x10], "snapshot checksum");
}

fn installed_town_line(table: &str, name: &str, level_id: u8, act: u8) -> String {
    let mut lines = table.lines();
    let columns: Vec<_> = lines.next().unwrap().split('\t').map(str::trim).collect();
    let index = |name| {
        columns
            .iter()
            .position(|column| column.eq_ignore_ascii_case(name))
            .unwrap()
    };
    let [name_col, id_col, act_col, waypoint_col] =
        ["LevelName", "Id", "Act", "Waypoint"].map(index);
    let row = lines
        .map(|line| line.split('\t').map(str::trim).collect::<Vec<_>>())
        .find(|row| row.get(name_col).copied() == Some(name))
        .unwrap_or_else(|| panic!("missing installed levels.txt row for {name}"));
    assert_eq!(row[id_col].parse::<u8>().unwrap(), level_id, "{name}");
    assert_eq!(row[act_col].parse::<u8>().unwrap(), act, "{name}");
    let waypoint = match row[waypoint_col].parse::<u8>().unwrap() {
        255 => "none".to_string(),
        waypoint => waypoint.to_string(),
    };
    format!(
        "selected Normal starting town {level_id} in act {} (waypoint {waypoint})",
        act + 1
    )
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn character_snapshot_rejects_unsafe_or_unavailable_configuration() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data = Path::new(&data);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.d2s");
    let alias = directory.path().join("alias.d2s");
    let occupied = directory.path().join("occupied.d2s");
    let available = directory.path().join("available.d2s");
    let missing = directory.path().join("missing.d2s");
    let peer_input = directory.path().join("peer.d2s");
    let (bytes, _) = PRIMARY_CHARACTER.save(false);
    let (peer_bytes, _) = SECONDARY_CHARACTER.save(false);
    fs::write(&input, &bytes).unwrap();
    fs::write(&peer_input, &peer_bytes).unwrap();
    fs::write(&occupied, b"occupied").unwrap();
    fs::hard_link(&input, &alias).unwrap();

    for (out, diagnostic) in [
        (
            &input,
            "character snapshot path must differ from the source save",
        ),
        (&alias, "character snapshot output already exists"),
        (&occupied, "character snapshot output already exists"),
    ] {
        let mut command = Host::character_command(data, &input, false, 1);
        command.arg("--save-out").arg(out);
        assert_host_startup_rejected(command, diagnostic);
    }

    let mut pair = Host::character_pair_command(data, &input, &peer_input, false, 1);
    pair.arg("--save-out").arg(&available);
    assert_host_startup_rejected(
        pair,
        "--save-out requires single-character admission without --peer-save",
    );

    let mut without_source = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    without_source
        .args(["serve-character", "--data-dir"])
        .arg(data)
        .args(["--listen", "127.0.0.1:0", "--game-hash"])
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .arg("--save-out")
        .arg(&available);
    assert_host_startup_rejected(without_source, "serve-character requires --save PATH");

    let mut absent_source = Host::character_command(data, &missing, false, 1);
    absent_source.arg("--save-out").arg(&available);
    assert_host_startup_rejected(absent_source, "os error 2");

    assert_eq!(fs::read(&input).unwrap(), bytes);
    assert_eq!(fs::read(&alias).unwrap(), bytes);
    assert_eq!(fs::read(&occupied).unwrap(), b"occupied");
    assert_eq!(fs::read(&peer_input).unwrap(), peer_bytes);
    assert!(!missing.exists());
    assert!(!available.exists());
}

fn assert_host_startup_rejected(mut command: Command, diagnostic: &str) {
    // Keep the child bounded if a regression allows it to bind and wait for a peer.
    let output = command.args(["--exit-after", "1"]).output().unwrap();
    assert!(!output.status.success(), "accepted {command:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stdout.contains("listening on "), "{stdout}");
    assert!(
        stderr.contains(diagnostic),
        "expected {diagnostic:?}; got {stderr}"
    );
}

struct FixtureStore {
    stream: BufReader<TcpStream>,
    service: Option<test_store::TestStore>,
}

#[derive(Debug, Eq, PartialEq)]
enum StoreReply {
    Simple(Vec<u8>),
    Number(i64),
    Bulk(Option<Vec<u8>>),
    Array(Vec<Self>),
}

impl FixtureStore {
    /// Start an isolated in-process loopback RESP2 store for this test.
    fn start() -> Self {
        let service = test_store::TestStore::start();
        let mut client = Self::connect_existing(service.address());
        client.service = Some(service);
        client
    }

    fn address(&self) -> SocketAddr {
        self.service
            .as_ref()
            .expect("FixtureStore owns an in-process TestStore")
            .address()
    }

    fn history_len(&self) -> usize {
        self.service
            .as_ref()
            .expect("FixtureStore owns an in-process TestStore")
            .history_len()
    }

    fn history_since(&self, start: usize) -> Vec<test_store::ExecutedCommand> {
        self.service
            .as_ref()
            .expect("FixtureStore owns an in-process TestStore")
            .history_since(start)
    }

    fn wait_history(
        &self,
        start: usize,
        timeout: Duration,
        ready: impl FnMut(&[test_store::ExecutedCommand]) -> bool,
    ) -> Vec<test_store::ExecutedCommand> {
        self.service
            .as_ref()
            .expect("FixtureStore owns an in-process TestStore")
            .wait_history(start, timeout, ready)
    }

    fn connect_existing(address: SocketAddr) -> Self {
        assert!(address.ip().is_loopback(), "use a loopback test store");
        let stream = TcpStream::connect_timeout(&address, SOCKET_TIMEOUT).unwrap();
        stream.set_nodelay(true).unwrap();
        stream.set_read_timeout(Some(STORE_REPLY_HORIZON)).unwrap();
        stream.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        Self {
            stream: BufReader::new(stream),
            service: None,
        }
    }

    fn from_stream(stream: TcpStream) -> Self {
        Self {
            stream: BufReader::new(stream),
            service: None,
        }
    }

    /// `realmd:gsev` entries recorded by this test's isolated store.
    fn events(&mut self) -> Vec<StoreReply> {
        let StoreReply::Array(events) = self.call(&[b"LRANGE", b"realmd:gsev", b"0", b"-1"]) else {
            panic!("expected realm events");
        };
        events
    }

    fn call(&mut self, args: &[&[u8]]) -> StoreReply {
        let mut wire = Vec::new();
        write!(wire, "*{}\r\n", args.len()).unwrap();
        for argument in args {
            write!(wire, "${}\r\n", argument.len()).unwrap();
            wire.extend_from_slice(argument);
            wire.extend_from_slice(b"\r\n");
        }
        self.stream.get_mut().write_all(&wire).unwrap();
        self.reply()
    }

    fn reply(&mut self) -> StoreReply {
        let mut line = Vec::new();
        self.stream.read_until(b'\n', &mut line).unwrap();
        let line = line.strip_suffix(b"\r\n").expect("RESP2 response line");
        let (&kind, body) = line.split_first().expect("RESP2 response marker");
        let number = || std::str::from_utf8(body).unwrap().parse::<i64>().unwrap();
        match kind {
            b'+' => StoreReply::Simple(body.to_vec()),
            b':' => StoreReply::Number(number()),
            b'$' => {
                let len = number();
                if len == -1 {
                    return StoreReply::Bulk(None);
                }
                let mut bytes = vec![0; usize::try_from(len).unwrap()];
                self.stream.read_exact(&mut bytes).unwrap();
                let mut end = [0; 2];
                self.stream.read_exact(&mut end).unwrap();
                assert_eq!(&end, b"\r\n");
                StoreReply::Bulk(Some(bytes))
            }
            b'*' => StoreReply::Array((0..number()).map(|_| self.reply()).collect()),
            _ => panic!(
                "unexpected RESP2 response {:?}",
                String::from_utf8_lossy(line)
            ),
        }
    }

    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let StoreReply::Bulk(value) = self.call(&[b"GET", key.as_bytes()]) else {
            panic!("expected bulk response for {key}");
        };
        value
    }

    fn seed(&mut self, key: &str, bytes: &[u8]) {
        assert!(self.get(key).is_none(), "key {key} already seeded");
        assert_eq!(
            self.call(&[b"SET", key.as_bytes(), bytes]),
            StoreReply::Simple(b"OK".to_vec()),
            "seed {key} on the test store"
        );
    }

    fn replace(&mut self, key: &str, bytes: &[u8]) {
        assert!(self.get(key).is_some(), "key {key} missing before replace");
        assert_eq!(
            self.call(&[b"SET", key.as_bytes(), bytes]),
            StoreReply::Simple(b"OK".to_vec()),
            "replace {key} on the test store"
        );
    }

    fn request(&mut self, queue: &str, kind: u16, sequence: u32, body: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        frame.extend_from_slice(&u16::try_from(8 + body.len()).unwrap().to_le_bytes());
        frame.extend_from_slice(&kind.to_le_bytes());
        frame.extend_from_slice(&sequence.to_le_bytes());
        frame.extend_from_slice(body);
        self.request_frame(queue, sequence, &frame)
    }

    fn request_frame(&mut self, queue: &str, sequence: u32, frame: &[u8]) -> Vec<u8> {
        let reply = format!("realmd:gsreply:{sequence:x}");
        assert!(self.get(&reply).is_none(), "sequence already in use");
        assert!(
            matches!(self.call(&[b"RPUSH", queue.as_bytes(), frame]), StoreReply::Number(n) if n > 0)
        );
        await_realm("control reply", || self.get(&reply))
    }
}

fn await_realm<T>(what: &str, mut observe: impl FnMut() -> Option<T>) -> T {
    let limit = Instant::now() + SOCKET_TIMEOUT;
    loop {
        // Observe once more after the limit: a test process descheduled across the whole
        // window must still see a reply that arrived inside it.
        let expired = Instant::now() >= limit;
        if let Some(value) = observe() {
            return value;
        }
        assert!(!expired, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[track_caller]
fn assert_realm_reply(reply: &[u8], kind: u16, sequence: u32, result: u32, game_id: u16) {
    assert_eq!(reply.len(), 16);
    assert_eq!(&reply[..2], &[16, 0]);
    assert_eq!(&reply[2..4], &kind.to_le_bytes());
    assert_eq!(&reply[4..8], &sequence.to_le_bytes());
    assert_eq!(&reply[8..12], &result.to_le_bytes());
    assert_eq!(&reply[12..16], &u32::from(game_id).to_le_bytes());
}

fn send_realm_logon(peer: &mut impl Write, hash: u32, game_id: u16, class: u8, name: &str) {
    let frame = GameLogon {
        game_hash: hash,
        game_token: game_id,
        character_class: class,
        locale: 0,
        character_name: name,
    }
    .encode()
    .unwrap();
    peer.write_all(&frame).unwrap();
}

fn assert_realm_rejected(address: SocketAddr, hash: u32, game_id: u16, class: u8, name: &str) {
    let mut peer = connect(address, false);
    send_realm_logon(&mut peer, hash, game_id, class, name);
    match peer.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("realm accepted a dial that should close: {other:?}"),
    }
}

fn ready_realm_character(
    address: SocketAddr,
    game_id: u16,
    character: CharacterFixture,
) -> Inbound<TcpStream> {
    let mut peer = connect(address, false);
    send_realm_logon(&mut peer, 0, game_id, character.class_id, character.name);
    expect_realm_ready(&mut peer);
    peer
}

fn expect_realm_ready(peer: &mut impl Read) {
    let mut ready = [0; CHARACTER_READY.len()];
    peer.read_exact(&mut ready).unwrap();
    assert_eq!(ready, CHARACTER_READY);
}

fn assert_realm_catalogue_wire(peer: &mut Inbound<TcpStream>, rows: &[(u16, &str, u16)]) {
    let request = ClientMessage::JoinList(c2s::JoinList {}).encode();
    assert_eq!(request, [0x6a]);
    peer.write_all(&request).unwrap();
    for (id, name, count) in rows.iter().copied().chain([(u16::MAX, "", 0)]) {
        let mut expected = [0; 53];
        expected[0] = 0xb2;
        expected[1..1 + name.len()].copy_from_slice(name.as_bytes());
        expected[49..51].copy_from_slice(&count.to_le_bytes());
        expected[51..53].copy_from_slice(&id.to_le_bytes());
        let mut wire = [0; 53];
        peer.read_exact(&mut wire).unwrap();
        assert_eq!(
            wire, expected,
            "catalogue record ID {id:#06x}, count {count}"
        );
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_admits_one_vouched_saved_character() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let game_id = 1 + ((nonce >> 8) % 59_993) as u16;
    let sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let account = format!("acct{nonce:08x}");
    let game = format!("Rt{nonce:08x}");
    let character = CharacterFixture {
        name: "realmprobe",
        ..PRIMARY_CHARACTER
    };
    let registration = format!("{gsid:x}");
    let server_key = format!("realmd:gs:{registration}");
    let queue = format!("realmd:gsq:{registration}");
    let version_key = format!("realmd:charver:{account}/{}", character.name);
    let save_key = format!("realmd:char:{account}:{}", character.name);
    let save = character.realm_save(17);
    let version = b"37";
    assert!(redis.get(&server_key).is_none());
    redis.seed(&version_key, version);

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_id.to_string())
        .arg("--exit-on-input-end")
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let heartbeat = await_realm("registered game server", || {
        if redis.call(&[b"SISMEMBER", b"realmd:gs", registration.as_bytes()])
            == StoreReply::Number(1)
        {
            redis.get(&server_key)
        } else {
            None
        }
    });
    assert_eq!(heartbeat, realm_heartbeat(address, 0, false));

    assert_realm_rejected(address, 0, game_id, character.class_id, character.name);
    let mut create = vec![0, 1, 3, 0]; // Invalid difficulty
    create.extend_from_slice(game.as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let unsupported = redis.request(&queue, 0x20, sequence, &create);
    assert_realm_reply(&unsupported, 0x20, sequence, 1, 0);
    create[2] = 0; // Normal
    let reply = redis.request(&queue, 0x20, sequence + 1, &create);
    assert_realm_reply(&reply, 0x20, sequence + 1, 0, game_id);

    let mut join = u32::from(game_id).to_le_bytes().to_vec();
    join.extend_from_slice(&u32::from(game_id + 1).to_le_bytes());
    join.extend_from_slice(character.name.as_bytes());
    join.push(0);
    join.extend_from_slice(account.as_bytes());
    join.extend_from_slice(b"\0\0");
    let mismatch = redis.request(&queue, 0x21, sequence + 2, &join);
    assert_realm_reply(&mismatch, 0x21, sequence + 2, 1, game_id);
    join[4..8].copy_from_slice(&u32::from(game_id).to_le_bytes());
    let missing_blob = redis.request(&queue, 0x21, sequence + 3, &join);
    assert_realm_reply(&missing_blob, 0x21, sequence + 3, 1, game_id);
    assert_realm_rejected(address, 0, game_id, character.class_id, character.name);

    let short_blob = [0; 16];
    redis.seed(&save_key, &short_blob);
    let unusable = redis.request(&queue, 0x21, sequence + 4, &join);
    assert_realm_reply(&unusable, 0x21, sequence + 4, 1, game_id);
    assert_realm_rejected(address, 0, game_id, character.class_id, character.name);
    assert_eq!(redis.get(&save_key).as_deref(), Some(short_blob.as_slice()));

    // realmd sends one join notification after create and another on MCP JOIN.
    redis.replace(&save_key, &save);
    let reply = redis.request(&queue, 0x21, sequence + 5, &join);
    assert_realm_reply(&reply, 0x21, sequence + 5, 0, game_id);
    assert_eq!(redis.get(&save_key).as_deref(), Some(save.as_slice()));
    assert_eq!(redis.get(&version_key).as_deref(), Some(version.as_slice()));

    let refreshed = CharacterFixture {
        ranks: &[(4, 5), (12, 9)],
        ..character
    };
    let refreshed_level = 31;
    let refreshed_save = refreshed.realm_save(refreshed_level);
    redis.replace(&save_key, &refreshed_save);
    redis.replace(&version_key, b"38");
    let reply = redis.request(&queue, 0x21, sequence + 6, &join);
    assert_realm_reply(&reply, 0x21, sequence + 6, 0, game_id);
    assert_eq!(
        redis.get(&save_key).as_deref(),
        Some(refreshed_save.as_slice())
    );
    assert_eq!(redis.get(&version_key).as_deref(), Some(b"38".as_slice()));

    let other_account = format!("other{nonce:08x}");
    let other_save_key = format!("realmd:char:{other_account}:{}", character.name);
    let other_version_key = format!("realmd:charver:{other_account}/{}", character.name);
    redis.seed(&other_save_key, &save);
    redis.seed(&other_version_key, b"9");
    let mut conflicting_join = join[..8 + character.name.len() + 1].to_vec();
    conflicting_join.extend_from_slice(other_account.as_bytes());
    conflicting_join.extend_from_slice(b"\0\0");
    let conflict = redis.request(&queue, 0x21, sequence + 7, &conflicting_join);
    assert_realm_reply(&conflict, 0x21, sequence + 7, 1, game_id);

    redis.replace(&save_key, &short_blob);
    redis.replace(&version_key, b"39");
    let unusable_refresh = redis.request(&queue, 0x21, sequence + 8, &join);
    assert_realm_reply(&unusable_refresh, 0x21, sequence + 8, 1, game_id);
    assert_eq!(redis.get(&save_key).as_deref(), Some(short_blob.as_slice()));
    assert_eq!(redis.get(&version_key).as_deref(), Some(b"39".as_slice()));
    // Restore valid storage without notifying the host. The TCP logon should
    // Use the last acknowledged snapshot's level and skill ranks.
    redis.replace(&save_key, &save);

    assert_realm_rejected(
        address,
        GAME_HASH,
        game_id,
        character.class_id,
        character.name,
    );
    assert_realm_rejected(address, 0, game_id, 0, character.name);
    assert!(realm_game_events(&mut redis, game_id).is_empty());

    let member = RealmMember {
        character,
        account: &account,
        level: refreshed_level,
    };
    let changes = [(1, 1, member), (2, 0, member)];
    let mut peer = ready_realm_character(address, game_id, character);
    assert_realm_membership(&mut redis, game_id, &changes[..1], false);
    send_join_act(&mut peer);
    assert_character_bootstrap(&mut peer, refreshed, 1);
    let spent = redis.request(&queue, 0x21, sequence + 9, &join);
    assert_realm_reply(&spent, 0x21, sequence + 9, 1, game_id);
    expect_character_pong(&mut peer);
    leave_character(&mut peer);
    server.finish();

    assert_realm_closed(&mut redis, &server_key, address, game_id, &changes);
    assert_eq!(redis.get(&save_key).as_deref(), Some(save.as_slice()));
    assert_eq!(redis.get(&version_key).as_deref(), Some(b"39".as_slice()));
    assert_eq!(redis.get(&other_save_key).as_deref(), Some(save.as_slice()));
    assert_eq!(
        redis.get(&other_version_key).as_deref(),
        Some(b"9".as_slice())
    );
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_reuses_one_listener_for_two_games() {
    // Reserve 65513 through 65515 for distinct game IDs in this test's event list.
    const EMPTY_GAME_ID: u16 = 65_513;

    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let first_game_id = EMPTY_GAME_ID + 1;
    let game_names = [0, 1].map(|index| format!("Series{index}{nonce:08x}"));
    let first_sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let registration = format!("{gsid:x}");
    let server_key = format!("realmd:gs:{registration}");
    let queue = format!("realmd:gsq:{registration}");
    let account_a = format!("SeriesA{nonce:08x}");
    let account_b = format!("SeriesB{nonce:08x}");
    let games = [
        (PRIMARY_CHARACTER, &account_a, 27, 2_u8, 40_u16, 37_u32),
        (SECONDARY_CHARACTER, &account_b, 38, 7, 103, 52),
    ];
    assert!(redis.get(&server_key).is_none());

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(EMPTY_GAME_ID.to_string())
        .args(["--game-count", "3", "--write-saves"]);
    for (game_id, name) in (first_game_id..=first_game_id + 1).zip(&game_names) {
        command
            .arg("--public-d2gs-game")
            .arg(game_id.to_string())
            .arg(name);
    }
    let (mut server, address) = Host::spawn(command);
    let available = realm_heartbeat(address, 0, false);
    assert_eq!(redis.get(&server_key).unwrap(), available);
    assert_eq!(
        redis.call(&[b"SISMEMBER", b"realmd:gs", registration.as_bytes()]),
        StoreReply::Number(1)
    );

    let create_body = |name: &str| {
        let mut body = vec![0, 1, 0, 0];
        body.extend_from_slice(name.as_bytes());
        body.extend_from_slice(b"\0\0\0");
        body
    };
    let wait_for_available = |redis: &mut FixtureStore| {
        await_realm("available registration after close", || {
            redis
                .get(&server_key)
                .filter(|heartbeat| heartbeat == &available)
        });
    };
    let reserved = realm_heartbeat(address, 1, true);
    let wait_for_reserved = |redis: &mut FixtureStore| {
        await_realm("reserved registration after CREATE", || {
            redis
                .get(&server_key)
                .filter(|heartbeat| heartbeat == &reserved)
        });
    };

    let empty_create = create_body(&format!("Vacant{nonce:08x}"));
    let created_at = Instant::now();
    let reply = redis.request(&queue, 0x20, first_sequence, &empty_create);
    assert_realm_reply(&reply, 0x20, first_sequence, 0, EMPTY_GAME_ID);
    wait_for_reserved(&mut redis);
    // Leave the game unvouched and wait for its ordinary CLOSE on the event queue.
    loop {
        let events = realm_game_events(&mut redis, EMPTY_GAME_ID);
        assert!(events.len() <= 1, "unexpected empty game events: {events:x?}");
        let elapsed = created_at.elapsed();
        assert!(
            elapsed <= Duration::from_secs(85),
            "empty game remained reserved past the expected expiry window: {elapsed:?}"
        );
        if let Some(close) = events.first() {
            assert_realm_close_frame(close, 1, u32::from(EMPTY_GAME_ID));
            assert!(
                elapsed >= Duration::from_secs(56),
                "empty game closed before the expected expiry window: {elapsed:?}"
            );
            break;
        }
        assert!(server.child.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(100));
    }
    wait_for_available(&mut redis);
    assert!(server.child.try_wait().unwrap().is_none());

    let mut snapshots = Vec::with_capacity(games.len());
    for (index, (character, account, level, slot, skill, revision)) in games.into_iter().enumerate()
    {
        let game_id = first_game_id + index as u16;
        let sequence = first_sequence + 1 + 3 * index as u32;
        let event_sequence = 2 + 5 * index as u32;
        let member = RealmMember {
            character,
            account,
            level,
        };
        let save_key = format!("realmd:char:{account}:{}", character.name);
        let version_key = format!("realmd:charver:{account}/{}", character.name);
        let old_revision = revision.to_string();
        let new_revision = (revision + 1).to_string();
        let source = character.realm_save(level);
        redis.seed(&save_key, &source);
        redis.seed(&version_key, old_revision.as_bytes());

        let name = game_names[index].as_str();
        let create = create_body(name);
        let reply = redis.request(&queue, 0x20, sequence, &create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
        wait_for_reserved(&mut redis);

        let join_body = |requested_id: u16| {
            let mut body = u32::from(requested_id).to_le_bytes().repeat(2);
            body.extend_from_slice(character.name.as_bytes());
            body.push(0);
            body.extend_from_slice(account.as_bytes());
            body.extend_from_slice(b"\0\0");
            body
        };
        let mut join_sequence = sequence + 1;
        if index == 0 {
            let stale = redis.request(&queue, 0x21, join_sequence, &join_body(EMPTY_GAME_ID));
            // JOIN replies echo the requested ID, including refusals.
            assert_realm_reply(&stale, 0x21, join_sequence, 1, EMPTY_GAME_ID);
            join_sequence += 1;
        }
        // A pre-logon socket closes ADMISSION_TIMEOUT (5 s) after its accept, so the store round
        // trips and the rejected dial run between two browsing sockets, not inside one.
        assert_realm_catalogue_wire(&mut connect(address, false), &[(game_id, name, 0)]);
        let reply = redis.request(&queue, 0x21, join_sequence, &join_body(game_id));
        assert_realm_reply(&reply, 0x21, join_sequence, 0, game_id);
        if index == 0 {
            // Hold the fresh grant fixed and vary only the token on the D2GS socket.
            assert_realm_rejected(address, 0, EMPTY_GAME_ID, character.class_id, character.name);
            assert!(realm_game_events(&mut redis, game_id).is_empty());
        }
        let mut peer = connect(address, false);
        assert_realm_catalogue_wire(&mut peer, &[(game_id, name, 0)]);

        let changes = [(1, 1, member), (2, 0, member)];
        send_realm_logon(&mut peer, 0, game_id, character.class_id, character.name);
        expect_realm_ready(&mut peer);
        assert_realm_catalogue_wire(&mut peer, &[(game_id, name, 1)]);
        assert_realm_membership_with_sequence(
            &mut redis,
            game_id,
            &changes[..1],
            false,
            event_sequence,
        );
        send_join_act(&mut peer);
        assert_character_bootstrap(&mut peer, character, 1);
        assert_realm_open(&mut redis, &server_key, address, game_id);
        assert_realm_catalogue_wire(&mut peer, &[(game_id, name, 1)]);
        bind_hotkeys(
            &mut peer,
            &[c2s::BindHotkey {
                skill,
                left: false,
                hotkey: u16::from(slot),
                item_id: u32::MAX,
            }],
        );
        expect_character_pong(&mut peer);
        assert_store_snapshot(
            &mut redis,
            &save_key,
            &source,
            &version_key,
            Some(old_revision.as_bytes()),
        );

        let before = SystemTime::now();
        leave_character(&mut peer);
        assert_realm_membership_with_sequence(&mut redis, game_id, &changes, true, event_sequence);
        let snapshot = redis.get(&save_key).unwrap();
        let [lo, hi] = skill.to_le_bytes();
        assert_realm_snapshot(
            &snapshot,
            &source,
            &[(usize::from(slot), [lo, hi, 0, 0])],
            before,
            SystemTime::now(),
        );
        assert_eq!(
            redis.get(&version_key).as_deref(),
            Some(new_revision.as_bytes())
        );
        snapshots.push((save_key, snapshot, version_key, new_revision));

        if index == 0 {
            wait_for_available(&mut redis);
            assert!(server.child.try_wait().unwrap().is_none());
        }
    }

    let output = server.finish_with_output();
    assert_eq!(
        output
            .iter()
            .filter(|line| line.starts_with("listening on "))
            .count(),
        1
    );
    assert_eq!(
        redis.get(&server_key).unwrap(),
        realm_heartbeat(address, 0, true)
    );
    assert_realm_membership(&mut redis, EMPTY_GAME_ID, &[], true);
    for game_id in [first_game_id, first_game_id + 1] {
        assert_eq!(realm_game_events(&mut redis, game_id).len(), 5);
    }
    for (save_key, snapshot, version_key, revision) in snapshots {
        assert_store_snapshot(
            &mut redis,
            &save_key,
            &snapshot,
            &version_key,
            Some(revision.as_bytes()),
        );
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_reuses_two_seats_after_last_departure() {
    struct SavedMember<'a> {
        member: RealmMember<'a>,
        save_key: String,
        version_key: String,
        source: Vec<u8>,
        revision: u32,
    }

    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let first_game_id = 65_531_u16;
    let mut sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let registration = format!("{gsid:x}");
    let server_key = format!("realmd:gs:{registration}");
    let queue = format!("realmd:gsq:{registration}");
    let accounts = [0, 1, 2, 3, 4].map(|index| format!("Shared{index}{nonce:08x}"));
    let pending = CharacterFixture {
        name: "SharedPending",
        ..PRIMARY_CHARACTER
    };
    let next_alpha = CharacterFixture {
        name: "SharedNextAlpha",
        ranks: &[(4, 5), (12, 11)],
        ..PRIMARY_CHARACTER
    };
    let next_beta = CharacterFixture {
        name: "SharedNextBeta",
        ranks: &[(7, 13)],
        ..SECONDARY_CHARACTER
    };
    let fixtures: Vec<_> = [
        (PRIMARY_CHARACTER, 27, 37),
        (SECONDARY_CHARACTER, 38, 52),
        (pending, 19, 74),
        (next_alpha, 31, 81),
        (next_beta, 43, 92),
    ]
    .into_iter()
    .zip(&accounts)
    .map(|((character, level, revision), account)| {
        let member = RealmMember {
            character,
            account,
            level,
        };
        let save_key = format!("realmd:char:{account}:{}", character.name);
        let version_key = format!("realmd:charver:{account}/{}", character.name);
        let source = character.realm_save(level);
        redis.seed(&save_key, &source);
        redis.seed(&version_key, revision.to_string().as_bytes());
        SavedMember {
            member,
            save_key,
            version_key,
            source,
            revision,
        }
    })
    .collect();
    assert!(redis.get(&server_key).is_none());

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(first_game_id.to_string())
        .args(["--seats", "2", "--game-count", "2", "--write-saves"]);
    let (mut server, address) = Host::spawn(command);
    let available = realm_heartbeat(address, 0, false);
    assert_eq!(redis.get(&server_key).unwrap(), available);
    assert_eq!(
        redis.call(&[b"SISMEMBER", b"realmd:gs", registration.as_bytes()]),
        StoreReply::Number(1)
    );

    let offer =
        |redis: &mut FixtureStore, sequence: &mut u32, game_id: u16, member: RealmMember<'_>| {
            let mut join = u32::from(game_id).to_le_bytes().repeat(2);
            join.extend_from_slice(member.character.name.as_bytes());
            join.push(0);
            join.extend_from_slice(member.account.as_bytes());
            join.extend_from_slice(b"\0\0");
            let reply = redis.request(&queue, 0x21, *sequence, &join);
            assert_realm_reply(&reply, 0x21, *sequence, 0, game_id);
            *sequence += 1;
        };
    let enter = |redis: &mut FixtureStore,
                 sequence: &mut u32,
                 game_id,
                 member: RealmMember<'_>,
                 unit_id| {
        offer(redis, sequence, game_id, member);
        let mut peer = ready_realm_character(address, game_id, member.character);
        send_join_act(&mut peer);
        assert_character_bootstrap(&mut peer, member.character, unit_id);
        peer
    };
    let save_and_leave = |redis: &mut FixtureStore,
                          peer: &mut Inbound<TcpStream>,
                          fixture: &SavedMember<'_>,
                          slot: u16,
                          skill: u16| {
        bind_hotkeys(
            peer,
            &[c2s::BindHotkey {
                skill,
                left: false,
                hotkey: slot,
                item_id: u32::MAX,
            }],
        );
        expect_character_pong(peer);
        assert_store_snapshot(
            redis,
            &fixture.save_key,
            &fixture.source,
            &fixture.version_key,
            Some(fixture.revision.to_string().as_bytes()),
        );
        let before = SystemTime::now();
        leave_character(peer);
        let revision = (fixture.revision + 1).to_string();
        let snapshot = await_realm("terminal save revision", || {
            (redis.get(&fixture.version_key).as_deref() == Some(revision.as_bytes()))
                .then(|| redis.get(&fixture.save_key).unwrap())
        });
        let [lo, hi] = skill.to_le_bytes();
        assert_realm_snapshot(
            &snapshot,
            &fixture.source,
            &[(usize::from(slot), [lo, hi, 0, 0])],
            before,
            SystemTime::now(),
        );
        (snapshot, revision)
    };

    let pending = &fixtures[2];
    let mut pending_started: Option<Instant> = None;
    let mut snapshots = Vec::with_capacity(4);
    for (index, (first, second)) in [(&fixtures[0], &fixtures[1]), (&fixtures[3], &fixtures[4])]
        .into_iter()
        .enumerate()
    {
        let game_id = first_game_id + index as u16;
        let event_sequence = 1 + 9 * index as u32;
        let changes = [
            (1, 1, first.member),
            (1, 2, second.member),
            (2, 1, first.member),
            (2, 0, second.member),
        ];
        let mut create = vec![0, 1, 0, 0];
        create.extend_from_slice(format!("Pair{index}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(&queue, 0x20, sequence, &create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
        sequence += 1;

        let mut alpha = enter(&mut redis, &mut sequence, game_id, first.member, 1);
        let mut beta = enter(&mut redis, &mut sequence, game_id, second.member, 2);
        if let Some(started) = pending_started {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "the next game must fill both seats within the old grant's lifetime"
            );
        }
        assert_realm_membership_with_sequence(
            &mut redis,
            game_id,
            &changes[..2],
            false,
            event_sequence,
        );

        snapshots.push((first, save_and_leave(&mut redis, &mut alpha, first, 2, 40)));
        assert_realm_membership_with_sequence(
            &mut redis,
            game_id,
            &changes[..3],
            false,
            event_sequence,
        );
        if index == 0 {
            // Reserve the released seat through an ordinary grant. This member never dials.
            pending_started = Some(Instant::now());
            offer(&mut redis, &mut sequence, game_id, pending.member);
        }
        expect_character_pong(&mut beta);
        assert_realm_open(&mut redis, &server_key, address, game_id);
        snapshots.push((
            second,
            save_and_leave(&mut redis, &mut beta, second, 7, 103),
        ));
        assert_realm_membership_with_sequence(&mut redis, game_id, &changes, true, event_sequence);
        if index == 0 {
            await_realm("available registration after the last peer leaves", || {
                redis
                    .get(&server_key)
                    .filter(|heartbeat| heartbeat == &available)
            });
            assert!(server.child.try_wait().unwrap().is_none());
        }
    }

    let output = server.finish_with_output();
    assert_eq!(
        output
            .iter()
            .filter(|line| line.starts_with("listening on "))
            .count(),
        1
    );
    assert_eq!(
        redis.get(&server_key).unwrap(),
        realm_heartbeat(address, 0, true)
    );
    for game_id in [first_game_id, first_game_id + 1] {
        assert_eq!(realm_game_events(&mut redis, game_id).len(), 9);
    }
    for (fixture, (snapshot, revision)) in snapshots {
        assert_store_snapshot(
            &mut redis,
            &fixture.save_key,
            &snapshot,
            &fixture.version_key,
            Some(revision.as_bytes()),
        );
    }
    assert_store_snapshot(
        &mut redis,
        &pending.save_key,
        &pending.source,
        &pending.version_key,
        Some(pending.revision.to_string().as_bytes()),
    );
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_reuses_a_concurrent_game_slot() {
    struct SavedGame<'a> {
        id: u16,
        member: RealmMember<'a>,
        source: Vec<u8>,
        save_key: String,
        version_key: String,
        revision: u32,
        slot: u16,
        skill: u16,
    }

    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let first_game_id = 65_528_u16;
    let mut sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let registration = format!("{gsid:x}");
    let server_key = format!("realmd:gs:{registration}");
    let queue = format!("realmd:gsq:{registration}");
    let accounts = [0, 1, 2].map(|index| format!("Fleet{index}{nonce:08x}"));
    let third_character = CharacterFixture {
        name: "SlotGamma",
        ranks: &[(4, 6), (12, 8)],
        ..PRIMARY_CHARACTER
    };
    let specs = [
        (PRIMARY_CHARACTER, 27_u8, 37_u32, 2_u16, 40_u16),
        (SECONDARY_CHARACTER, 38, 52, 7, 103),
        (third_character, 42, 81, 11, 40),
    ];
    let [alpha, beta, gamma] = std::array::from_fn(|index| {
        let (character, level, revision, slot, skill) = specs[index];
        let account = &accounts[index];
        let member = RealmMember {
            character,
            account,
            level,
        };
        let save_key = format!("realmd:char:{account}:{}", character.name);
        let version_key = format!("realmd:charver:{account}/{}", character.name);
        let source = character.realm_save(level);
        redis.seed(&save_key, &source);
        redis.seed(&version_key, revision.to_string().as_bytes());
        SavedGame {
            id: first_game_id + index as u16,
            member,
            source,
            save_key,
            version_key,
            revision,
            slot,
            skill,
        }
    });
    let game_ids = [alpha.id, beta.id, gamma.id];
    let game_name = |id| format!("G{id}{nonce:08x}");
    let public_name = game_name(alpha.id);
    let password_game_name = game_name(gamma.id);
    assert!(redis.get(&server_key).is_none());
    assert_eq!(
        redis.call(&[b"SISMEMBER", b"realmd:gs", registration.as_bytes()]),
        StoreReply::Number(0)
    );

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(first_game_id.to_string())
        .args([
            "--game-slots",
            "2",
            "--game-count",
            "3",
            "--seats",
            "1",
            "--write-saves",
        ])
        .arg("--public-d2gs-game")
        .arg(alpha.id.to_string())
        .arg(&public_name)
        .arg("--public-d2gs-game")
        .arg(gamma.id.to_string())
        .arg(&password_game_name);
    let (mut server, address) = Host::spawn(command);
    let announced = Instant::now();

    let expect_heartbeat = |redis: &mut FixtureStore, live, full| {
        let expected = realm_heartbeat_with_capacity(address, 2, live, full);
        await_realm(
            &format!("heartbeat with {live} live games and full={full}"),
            || {
                redis
                    .get(&server_key)
                    .filter(|heartbeat| heartbeat == &expected)
            },
        );
    };
    let expect_events = |redis: &mut FixtureStore, count| {
        await_realm("concurrent realm lifecycle events", || {
            let events = realm_events_for_games(redis, &game_ids);
            assert!(
                events.len() <= count,
                "expected {count} events, got {}",
                events.len()
            );
            (events.len() == count).then_some(events)
        })
    };
    let expect_record = |peer: &mut Inbound<TcpStream>, name: &str, count: u16, id: u16| {
        let mut expected = [0; 53];
        expected[0] = 0xb2;
        expected[1..1 + name.len()].copy_from_slice(name.as_bytes());
        expected[49..51].copy_from_slice(&count.to_le_bytes());
        expected[51..53].copy_from_slice(&id.to_le_bytes());
        let mut wire = [0; 53];
        peer.read_exact(&mut wire).unwrap();
        assert_eq!(wire, expected);
        assert_eq!(
            ServerMessage::decode(&wire).unwrap(),
            ServerMessage::GameListEntry(s2c::GameListEntry {
                game_name: expected[1..49].to_vec(),
                client_count: count,
                game_id: id,
            })
        );
    };
    let expect_catalogue = |peer: &mut Inbound<TcpStream>, public_count: Option<u16>| {
        let request = ClientMessage::JoinList(c2s::JoinList {}).encode();
        assert_eq!(request, [0x6a]);
        peer.write_all(&request).unwrap();
        if let Some(count) = public_count {
            expect_record(peer, &public_name, count, alpha.id);
        }
        expect_record(peer, "", 0, u16::MAX);
    };
    let browse = |public_count| {
        let mut peer = connect(address, false);
        expect_catalogue(&mut peer, public_count);
    };

    let create =
        |redis: &mut FixtureStore, sequence: &mut u32, game: &SavedGame<'_>, password: &str| {
            let mut create = vec![0, 1, 0, 0];
            create.extend_from_slice(game_name(game.id).as_bytes());
            create.push(0);
            create.extend_from_slice(password.as_bytes());
            create.extend_from_slice(b"\0\0");
            let reply = redis.request(&queue, 0x20, *sequence, &create);
            assert_realm_reply(&reply, 0x20, *sequence, 0, game.id);
            *sequence += 1;
        };
    let enter =
        |redis: &mut FixtureStore, sequence: &mut u32, game: &SavedGame<'_>, before, after| {
            let mut join = u32::from(game.id).to_le_bytes().repeat(2);
            join.extend_from_slice(game.member.character.name.as_bytes());
            join.push(0);
            join.extend_from_slice(game.member.account.as_bytes());
            join.extend_from_slice(b"\0\0");
            let reply = redis.request(&queue, 0x21, *sequence, &join);
            assert_realm_reply(&reply, 0x21, *sequence, 0, game.id);
            *sequence += 1;

            let mut peer = connect(address, false);
            expect_catalogue(&mut peer, before);
            send_realm_logon(
                &mut peer,
                0,
                game.id,
                game.member.character.class_id,
                game.member.character.name,
            );
            expect_realm_ready(&mut peer);
            expect_catalogue(&mut peer, after);
            send_join_act(&mut peer);
            assert_character_bootstrap(&mut peer, game.member.character, 1);
            peer
        };
    let expect_seed = |redis: &mut FixtureStore, game: &SavedGame<'_>| {
        assert_store_snapshot(
            redis,
            &game.save_key,
            &game.source,
            &game.version_key,
            Some(game.revision.to_string().as_bytes()),
        );
    };
    let expect_pong =
        |server: &mut Host, peer: &mut Inbound<TcpStream>, game: &SavedGame<'_>, phase: &str| {
            server.with_peer_diagnostics(
                announced,
                format_args!("game {} Pong {phase}", game.id),
                || {
                    expect_character_pong(peer);
                },
            );
        };
    let bind_and_leave = |server: &mut Host,
                          redis: &mut FixtureStore,
                          peer: &mut Inbound<TcpStream>,
                          game: &SavedGame<'_>| {
        bind_hotkeys(
            peer,
            &[c2s::BindHotkey {
                skill: game.skill,
                left: false,
                hotkey: game.slot,
                item_id: u32::MAX,
            }],
        );
        expect_pong(server, peer, game, "after hotkey bind before own leave");
        expect_seed(redis, game);
        let before = SystemTime::now();
        leave_character(peer);
        before
    };
    let saved_snapshot = |redis: &mut FixtureStore, game: &SavedGame<'_>, before| {
        let snapshot = redis.get(&game.save_key).unwrap();
        assert_eq!(
            redis.get(&game.version_key).as_deref(),
            Some((game.revision + 1).to_string().as_bytes())
        );
        let [lo, hi] = game.skill.to_le_bytes();
        assert_realm_snapshot(
            &snapshot,
            &game.source,
            &[(usize::from(game.slot), [lo, hi, 0, 0])],
            before,
            SystemTime::now(),
        );
        snapshot
    };

    expect_heartbeat(&mut redis, 0, false);
    assert_eq!(
        redis.call(&[b"SISMEMBER", b"realmd:gs", registration.as_bytes()]),
        StoreReply::Number(1)
    );
    browse(None);
    create(&mut redis, &mut sequence, &alpha, "");
    expect_heartbeat(&mut redis, 1, false);
    browse(Some(0));
    // The granted socket sees zero before logon, then itself before JoinAct.
    let mut first = enter(&mut redis, &mut sequence, &alpha, Some(0), Some(1));
    expect_events(&mut redis, 2);
    expect_heartbeat(&mut redis, 1, false);

    // A similar passwordless game stays private without an exact allowlist binding.
    create(&mut redis, &mut sequence, &beta, "");
    expect_heartbeat(&mut redis, 2, true);
    let mut second = enter(&mut redis, &mut sequence, &beta, Some(1), Some(1));
    expect_events(&mut redis, 4);
    expect_heartbeat(&mut redis, 2, true);
    expect_pong(&mut server, &mut first, &alpha, "after A and B enter");
    expect_pong(&mut server, &mut second, &beta, "after A and B enter");

    let before = bind_and_leave(&mut server, &mut redis, &mut first, &alpha);
    let events = expect_events(&mut redis, 7);
    assert_realm_close_frame(&events[6], 7, u32::from(alpha.id));
    expect_heartbeat(&mut redis, 1, false);
    let saved_alpha = saved_snapshot(&mut redis, &alpha, before);
    expect_catalogue(&mut second, None);
    expect_pong(&mut server, &mut second, &beta, "after A closes");
    expect_seed(&mut redis, &beta);

    // The recycled slot stays private even with an exact binding when CREATE has a password.
    create(&mut redis, &mut sequence, &gamma, "fixture-secret");
    expect_heartbeat(&mut redis, 2, true);
    let mut third = enter(&mut redis, &mut sequence, &gamma, None, None);
    expect_events(&mut redis, 9);
    expect_heartbeat(&mut redis, 2, true);
    expect_catalogue(&mut second, None);
    expect_pong(&mut server, &mut second, &beta, "after C enters");
    expect_seed(&mut redis, &beta);

    let before = bind_and_leave(&mut server, &mut redis, &mut second, &beta);
    let events = expect_events(&mut redis, 12);
    assert_realm_close_frame(&events[11], 12, u32::from(beta.id));
    expect_heartbeat(&mut redis, 1, true);
    let saved_beta = saved_snapshot(&mut redis, &beta, before);
    expect_pong(&mut server, &mut third, &gamma, "after B closes");

    let before = bind_and_leave(&mut server, &mut redis, &mut third, &gamma);
    let output = server.finish_with_output();
    expect_heartbeat(&mut redis, 0, true);
    let saved_gamma = saved_snapshot(&mut redis, &gamma, before);
    assert_eq!(
        output
            .iter()
            .filter(|line| line.starts_with("listening on "))
            .count(),
        1
    );

    let events = expect_events(&mut redis, 15);
    let assert_change = |at: usize, game: &SavedGame<'_>, flag, players| {
        let sequence = 1 + at as u32;
        let game_id = u32::from(game.id);
        assert_membership_frame(&events[at], sequence, game_id, 0, players, None);
        assert_membership_frame(
            &events[at + 1],
            sequence + 1,
            game_id,
            flag,
            players,
            Some(game.member),
        );
    };
    assert_change(0, &alpha, 1, 1);
    assert_change(2, &beta, 1, 1);
    assert_change(4, &alpha, 2, 0);
    assert_realm_close_frame(&events[6], 7, u32::from(alpha.id));
    assert_change(7, &gamma, 1, 1);
    assert_change(9, &beta, 2, 0);
    assert_realm_close_frame(&events[11], 12, u32::from(beta.id));
    assert_change(12, &gamma, 2, 0);
    assert_realm_close_frame(&events[14], 15, u32::from(gamma.id));
    for (game, snapshot) in [
        (&alpha, saved_alpha),
        (&beta, saved_beta),
        (&gamma, saved_gamma),
    ] {
        assert_store_snapshot(
            &mut redis,
            &game.save_key,
            &snapshot,
            &game.version_key,
            Some((game.revision + 1).to_string().as_bytes()),
        );
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_keeps_two_shared_games_independent() {
    struct SavedMember<'a> {
        member: RealmMember<'a>,
        source: Vec<u8>,
        save_key: String,
        version_key: String,
        revision: u32,
        slot: u16,
        skill: u16,
    }

    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let game_a = 65_526_u16;
    let game_b = game_a + 1;
    // Game names sort opposite their IDs so the wire order distinguishes the two.
    let [name_a, name_b] = ["PoolZ", "PoolA"].map(|prefix| format!("{prefix}{nonce:08x}"));
    assert!(name_a > name_b);
    let games = [(game_a, name_a.as_str()), (game_b, name_b.as_str())];
    let mut sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let registration = format!("{gsid:x}");
    let server_key = format!("realmd:gs:{registration}");
    let queue = format!("realmd:gsq:{registration}");
    assert!(redis.get(&server_key).is_none());

    let next_alpha = CharacterFixture {
        name: "PoolBetaAlpha",
        ranks: &[(4, 6), (12, 11)],
        ..PRIMARY_CHARACTER
    };
    let next_beta = CharacterFixture {
        name: "PoolBetaBeta",
        ranks: &[(7, 13)],
        ..SECONDARY_CHARACTER
    };
    let accounts = [0, 1, 2, 3].map(|index| format!("Pool{index}{nonce:08x}"));
    let specs = [
        (PRIMARY_CHARACTER, 27_u8, 37_u32, 2_u16, 40_u16),
        (SECONDARY_CHARACTER, 38, 52, 7, 103),
        (next_alpha, 31, 81, 11, 40),
        (next_beta, 43, 92, 14, 103),
    ];
    let [a1, a2, b1, b2] = std::array::from_fn(|index| {
        let (character, level, revision, slot, skill) = specs[index];
        let account = &accounts[index];
        let member = RealmMember {
            character,
            account,
            level,
        };
        let save_key = format!("realmd:char:{account}:{}", character.name);
        let version_key = format!("realmd:charver:{account}/{}", character.name);
        let source = character.realm_save(level);
        redis.seed(&save_key, &source);
        redis.seed(&version_key, revision.to_string().as_bytes());
        SavedMember {
            member,
            source,
            save_key,
            version_key,
            revision,
            slot,
            skill,
        }
    });

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_a.to_string())
        .args([
            "--game-slots",
            "2",
            "--game-count",
            "2",
            "--seats",
            "2",
            "--write-saves",
        ]);
    for (game_id, name) in games {
        command
            .arg("--public-d2gs-game")
            .arg(game_id.to_string())
            .arg(name);
    }
    let (mut server, address) = Host::spawn(command);
    let announced = Instant::now();

    let expect_heartbeat = |redis: &mut FixtureStore, live, full| {
        let expected = realm_heartbeat_with_capacity(address, 2, live, full);
        await_realm(
            &format!("heartbeat with {live} live games and full={full}"),
            || {
                redis
                    .get(&server_key)
                    .filter(|heartbeat| heartbeat == &expected)
            },
        );
    };
    let wait_game_events = |redis: &mut FixtureStore, game_id, count| {
        await_realm("shared game lifecycle events", || {
            let events = realm_game_events(redis, game_id);
            assert!(
                events.len() <= count,
                "game {game_id} sent {} events, expected {count}",
                events.len()
            );
            (events.len() == count).then_some(events)
        })
    };
    let expect_counts = |peer: &mut Inbound<TcpStream>, [a, b]: [u16; 2]| {
        assert_realm_catalogue_wire(peer, &[(game_a, &name_a, a), (game_b, &name_b, b)]);
    };
    let enter = |redis: &mut FixtureStore,
                 sequence: &mut u32,
                 game_id,
                 member: RealmMember<'_>,
                 unit_id,
                 before: [u16; 2]| {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(member.character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(member.account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, *sequence, &join);
        assert_realm_reply(&reply, 0x21, *sequence, 0, game_id);
        *sequence += 1;

        let mut peer = connect(address, false);
        expect_counts(&mut peer, before);
        send_realm_logon(
            &mut peer,
            0,
            game_id,
            member.character.class_id,
            member.character.name,
        );
        expect_realm_ready(&mut peer);
        let mut after = before;
        after[usize::from(game_id == game_b)] += 1;
        expect_counts(&mut peer, after);
        send_join_act(&mut peer);
        assert_character_bootstrap(&mut peer, member.character, unit_id);
        peer
    };
    let expect_seed = |redis: &mut FixtureStore, saved: &SavedMember<'_>| {
        assert_store_snapshot(
            redis,
            &saved.save_key,
            &saved.source,
            &saved.version_key,
            Some(saved.revision.to_string().as_bytes()),
        );
    };
    let expect_pong = |server: &mut Host,
                       peer: &mut Inbound<TcpStream>,
                       game_id: u16,
                       saved: &SavedMember<'_>,
                       phase: &str| {
        let name = saved.member.character.name;
        server.with_peer_diagnostics(
            announced,
            format_args!("game {game_id} peer {name} Pong {phase}"),
            || {
                expect_character_pong(peer);
            },
        );
    };
    let bind_and_leave = |server: &mut Host,
                          redis: &mut FixtureStore,
                          peer: &mut Inbound<TcpStream>,
                          game_id: u16,
                          saved: &SavedMember<'_>| {
        bind_hotkeys(
            peer,
            &[c2s::BindHotkey {
                skill: saved.skill,
                left: false,
                hotkey: saved.slot,
                item_id: u32::MAX,
            }],
        );
        expect_pong(
            server,
            peer,
            game_id,
            saved,
            "after hotkey bind before own leave",
        );
        expect_seed(redis, saved);
        let before = SystemTime::now();
        let name = saved.member.character.name;
        server.with_peer_diagnostics(
            announced,
            format_args!("game {game_id} peer {name} terminal EndGame"),
            || {
                leave_character(peer);
            },
        );
        before
    };
    let snapshot = |redis: &mut FixtureStore, saved: &SavedMember<'_>, before| {
        let bytes = redis.get(&saved.save_key).unwrap();
        assert_eq!(
            redis.get(&saved.version_key).as_deref(),
            Some((saved.revision + 1).to_string().as_bytes())
        );
        let [lo, hi] = saved.skill.to_le_bytes();
        assert_realm_snapshot(
            &bytes,
            &saved.source,
            &[(usize::from(saved.slot), [lo, hi, 0, 0])],
            before,
            SystemTime::now(),
        );
        bytes
    };

    expect_heartbeat(&mut redis, 0, false);
    assert_eq!(
        redis.call(&[b"SISMEMBER", b"realmd:gs", registration.as_bytes()]),
        StoreReply::Number(1)
    );
    for (index, (game_id, name)) in games.into_iter().enumerate() {
        let mut create = vec![0, 1, 0, 0];
        create.extend_from_slice(name.as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(&queue, 0x20, sequence, &create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
        sequence += 1;
        expect_heartbeat(&mut redis, index as u32 + 1, index == 1);
    }

    let mut peer_a1 = enter(&mut redis, &mut sequence, game_a, a1.member, 1, [0, 0]);
    let mut peer_b1 = enter(&mut redis, &mut sequence, game_b, b1.member, 1, [1, 0]);
    let mut peer_a2 = enter(&mut redis, &mut sequence, game_a, a2.member, 2, [1, 1]);
    let mut peer_b2 = enter(&mut redis, &mut sequence, game_b, b2.member, 2, [2, 1]);
    for (peer, game_id, saved) in [
        (&mut peer_a1, game_a, &a1),
        (&mut peer_a2, game_a, &a2),
        (&mut peer_b1, game_b, &b1),
        (&mut peer_b2, game_b, &b2),
    ] {
        expect_pong(&mut server, peer, game_id, saved, "after both games fill");
    }

    expect_counts(&mut peer_a1, [2, 2]);

    let before_a1 = bind_and_leave(&mut server, &mut redis, &mut peer_a1, game_a, &a1);
    wait_game_events(&mut redis, game_a, 6);
    expect_heartbeat(&mut redis, 2, true);
    expect_pong(&mut server, &mut peer_a2, game_a, &a2, "after A1 leaves");
    expect_counts(&mut peer_a2, [1, 2]);
    let saved_a1 = snapshot(&mut redis, &a1, before_a1);

    let before_a2 = bind_and_leave(&mut server, &mut redis, &mut peer_a2, game_a, &a2);
    let events_a = wait_game_events(&mut redis, game_a, 9);
    let event_sequence = |event: &[u8]| u32::from_le_bytes(event[4..8].try_into().unwrap());
    assert_realm_close_frame(
        &events_a[8],
        event_sequence(&events_a[8]),
        u32::from(game_a),
    );
    expect_heartbeat(&mut redis, 1, true);
    let saved_a2 = snapshot(&mut redis, &a2, before_a2);
    wait_game_events(&mut redis, game_b, 4);
    expect_pong(
        &mut server,
        &mut peer_b1,
        game_b,
        &b1,
        "after game A closes",
    );
    expect_pong(
        &mut server,
        &mut peer_b2,
        game_b,
        &b2,
        "after game A closes",
    );
    assert_realm_catalogue_wire(&mut peer_b1, &[(game_b, &name_b, 2)]);
    expect_seed(&mut redis, &b1);
    expect_seed(&mut redis, &b2);

    let before_b1 = bind_and_leave(&mut server, &mut redis, &mut peer_b1, game_b, &b1);
    wait_game_events(&mut redis, game_b, 6);
    expect_heartbeat(&mut redis, 1, true);
    expect_pong(&mut server, &mut peer_b2, game_b, &b2, "after B1 leaves");
    assert_realm_catalogue_wire(&mut peer_b2, &[(game_b, &name_b, 1)]);
    let saved_b1 = snapshot(&mut redis, &b1, before_b1);
    let before_b2 = bind_and_leave(&mut server, &mut redis, &mut peer_b2, game_b, &b2);
    let output = server.finish_with_output();
    expect_heartbeat(&mut redis, 0, true);
    let saved_b2 = snapshot(&mut redis, &b2, before_b2);
    assert_eq!(
        output
            .iter()
            .filter(|line| line.starts_with("listening on "))
            .count(),
        1
    );

    // Check the shared sequence first, then each game's own ordered lifecycle.
    let events = realm_events_for_games(&mut redis, &[game_a, game_b]);
    assert_eq!(events.len(), 18);
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event_sequence(event), index as u32 + 1);
    }
    for (game_id, [first, second]) in [
        (game_a, [a1.member, a2.member]),
        (game_b, [b1.member, b2.member]),
    ] {
        let game_id = u32::from(game_id);
        let id = game_id.to_le_bytes();
        let game_events: Vec<_> = events
            .iter()
            .filter(|event| event.get(12..16) == Some(id.as_slice()))
            .collect();
        assert_eq!(game_events.len(), 9);
        let changes = [(1, 1, first), (1, 2, second), (2, 1, first), (2, 0, second)];
        for ((flag, players, member), pair) in
            changes.into_iter().zip(game_events[..8].chunks_exact(2))
        {
            assert_membership_frame(pair[0], event_sequence(pair[0]), game_id, 0, players, None);
            assert_membership_frame(
                pair[1],
                event_sequence(pair[1]),
                game_id,
                flag,
                players,
                Some(member),
            );
        }
        assert_realm_close_frame(game_events[8], event_sequence(game_events[8]), game_id);
    }
    for (saved, bytes) in [
        (&a1, saved_a1),
        (&a2, saved_a2),
        (&b1, saved_b1),
        (&b2, saved_b2),
    ] {
        assert_store_snapshot(
            &mut redis,
            &saved.save_key,
            &bytes,
            &saved.version_key,
            Some((saved.revision + 1).to_string().as_bytes()),
        );
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_stops_a_loaded_game_pool_orderly() {
    for (huffman, first_game_id) in [(false, 65_524), (true, 65_519)] {
        exercise_realm_pool_stop(huffman, first_game_id);
    }
}

fn exercise_realm_pool_stop(huffman: bool, game_a: u16) {
    struct StopStream {
        socket: TcpStream,
        huffman: bool,
    }

    impl Read for StopStream {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            // Inbound otherwise reads ahead. One byte per read leaves the
            // raw stop tail in the socket once a nonempty setup frame ends.
            let len = if self.huffman {
                output.len().min(1)
            } else {
                output.len()
            };
            self.socket.read(&mut output[..len])
        }
    }

    impl Write for StopStream {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            self.socket.write(input)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.socket.flush()
        }
    }

    impl Borrow<TcpStream> for StopStream {
        fn borrow(&self) -> &TcpStream {
            &self.socket
        }
    }

    struct SavedMember<'a> {
        member: RealmMember<'a>,
        source: Vec<u8>,
        save_key: String,
        version_key: String,
        revision: u32,
    }

    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let game_b = game_a + 1;
    let mut sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let server_key = format!("realmd:gs:{gsid:x}");
    let queue = format!("realmd:gsq:{gsid:x}");
    assert!(redis.get(&server_key).is_none());

    let ready_character = CharacterFixture {
        name: "StopPending",
        ..PRIMARY_CHARACTER
    };
    let accounts = [0, 1, 2].map(|index| format!("Stop{index}{nonce:08x}"));
    let specs = [
        (PRIMARY_CHARACTER, 27_u8, 37_u32),
        (SECONDARY_CHARACTER, 38, 52),
        (ready_character, 19, 74),
    ];
    let [alpha, beta, ready] = std::array::from_fn(|index| {
        let (character, level, revision) = specs[index];
        let account = &accounts[index];
        let member = RealmMember {
            character,
            account,
            level,
        };
        let save_key = format!("realmd:char:{account}:{}", character.name);
        let version_key = format!("realmd:charver:{account}/{}", character.name);
        let source = character.realm_save(level);
        redis.seed(&save_key, &source);
        redis.seed(&version_key, revision.to_string().as_bytes());
        SavedMember {
            member,
            source,
            save_key,
            version_key,
            revision,
        }
    });
    let create_bodies = [0, 1].map(|index| {
        let mut create = vec![0, 1, 0, 0];
        create.extend_from_slice(format!("Stop{index}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        create
    });
    let join_bodies = [
        (game_a, alpha.member),
        (game_b, beta.member),
        (game_a, ready.member),
    ]
    .map(|(game_id, member)| {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(member.character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(member.account.as_bytes());
        join.extend_from_slice(b"\0\0");
        join
    });

    // The stop starts when the test closes the host's standard input after the setup,
    // so a slow setup cannot race a wall-clock stop.
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_a.to_string())
        .args([
            "--game-slots",
            "2",
            "--game-count",
            "2",
            "--seats",
            "2",
            "--write-saves",
            "--exit-on-input-end",
        ])
        .stdin(Stdio::piped());
    if huffman {
        command.arg("--huffman");
    }
    let before_save = SystemTime::now();
    let (mut server, address) = Host::spawn(command);
    let stop_input = server.child.stdin.take().unwrap();
    assert_eq!(
        redis.get(&server_key).unwrap(),
        realm_heartbeat_with_capacity(address, 2, 0, false)
    );

    for (game_id, create) in [game_a, game_b].into_iter().zip(&create_bodies) {
        let reply = redis.request(&queue, 0x20, sequence, create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
        sequence += 1;
    }
    let full = realm_heartbeat_with_capacity(address, 2, 2, true);
    await_realm("both game slots occupied", || {
        redis
            .get(&server_key)
            .filter(|heartbeat| heartbeat == &full)
    });

    let connect_peer =
        || connect_with_stream(address, huffman, |socket| StopStream { socket, huffman });
    let mut ready_peer =
        |redis: &mut FixtureStore, game_id, member: RealmMember<'_>, join: &[u8]| {
            let reply = redis.request(&queue, 0x21, sequence, join);
            assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
            sequence += 1;
            let mut peer = connect_peer();
            send_realm_logon(
                &mut peer,
                0,
                game_id,
                member.character.class_id,
                member.character.name,
            );
            expect_realm_ready(&mut peer);
            peer
        };
    let mut peer_a = ready_peer(&mut redis, game_a, alpha.member, &join_bodies[0]);
    send_join_act(&mut peer_a);
    assert_character_bootstrap(&mut peer_a, alpha.member.character, 1);
    let mut peer_b = ready_peer(&mut redis, game_b, beta.member, &join_bodies[1]);
    send_join_act(&mut peer_b);
    assert_character_bootstrap(&mut peer_b, beta.member.character, 1);

    let binds = [(2_u16, 40_u16), (7, 103)];
    for (peer, saved, (hotkey, skill)) in [
        (&mut peer_a, &alpha, binds[0]),
        (&mut peer_b, &beta, binds[1]),
    ] {
        bind_hotkeys(
            peer,
            &[c2s::BindHotkey {
                skill,
                left: false,
                hotkey,
                item_id: u32::MAX,
            }],
        );
        expect_character_pong(peer);
        assert_store_snapshot(
            &mut redis,
            &saved.save_key,
            &saved.source,
            &saved.version_key,
            Some(saved.revision.to_string().as_bytes()),
        );
    }

    let mut pending = ready_peer(&mut redis, game_a, ready.member, &join_bodies[2]);
    let mut greeted = connect_peer();
    let frames_per_group = usize::from(huffman);
    assert_eq!(peer_a.frames(), 3 * frames_per_group);
    assert_eq!(peer_b.frames(), 3 * frames_per_group);
    assert_eq!(pending.frames(), frames_per_group);
    assert_eq!(greeted.frames(), 0);
    drop(stop_input);
    let read_deadline = Instant::now() + SOCKET_TIMEOUT;
    let apply_read_deadline = |peer: &TcpStream| {
        let remaining = read_deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for the pooled stop tail"
        );
        peer.set_read_timeout(Some(remaining)).unwrap();
    };
    let attached_tail: &[u8] = if huffman {
        &[0x03, 0x20, 0x80, 0x02, 0x42, 0xb0]
    } else {
        &[0xb0, 0x06, 0xb0]
    };
    let greeted_tail = [0xb0];
    for (peer, tail) in [
        (&mut pending, attached_tail),
        (&mut greeted, greeted_tail.as_slice()),
        (&mut peer_a, attached_tail),
        (&mut peer_b, attached_tail),
    ] {
        let socket = &mut peer.get_mut().socket;
        apply_read_deadline(socket);
        let mut observed = vec![0; tail.len()];
        socket.read_exact(&mut observed).unwrap();
        assert_eq!(observed.as_slice(), tail);
        apply_read_deadline(socket);
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    }
    let output = server.finish_with_output();
    let after_save = SystemTime::now();
    assert_eq!(
        output
            .iter()
            .filter(|line| line.starts_with("listening on "))
            .count(),
        1
    );
    assert_eq!(
        redis.get(&server_key).unwrap(),
        realm_heartbeat_with_capacity(address, 2, 0, true)
    );

    // The socket tails are independent of the order in which the store commits.
    for (saved, (slot, skill)) in [(&alpha, binds[0]), (&beta, binds[1])] {
        let bytes = redis.get(&saved.save_key).unwrap();
        let [lo, hi] = skill.to_le_bytes();
        assert_realm_snapshot(
            &bytes,
            &saved.source,
            &[(usize::from(slot), [lo, hi, 0, 0])],
            before_save,
            after_save,
        );
        assert_eq!(
            redis.get(&saved.version_key).as_deref(),
            Some((saved.revision + 1).to_string().as_bytes())
        );
    }
    assert_store_snapshot(
        &mut redis,
        &ready.save_key,
        &ready.source,
        &ready.version_key,
        Some(ready.revision.to_string().as_bytes()),
    );

    let events = realm_events_for_games(&mut redis, &[game_a, game_b]);
    assert_eq!(events.len(), 14);
    let event_sequence = |event: &[u8]| u32::from_le_bytes(event[4..8].try_into().unwrap());
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event_sequence(event), index as u32 + 1);
    }
    let game_events = |id: u16| {
        let id = u32::from(id).to_le_bytes();
        events
            .iter()
            .filter(|event| event.get(12..16) == Some(id.as_slice()))
            .map(Vec::as_slice)
            .collect::<Vec<_>>()
    };
    let events_a = game_events(game_a);
    let events_b = game_events(game_b);
    assert_eq!(events_a.len(), 9);
    let ControlPacket {
        body: GsControl::UpdateGameInfo { tail, .. },
        ..
    } = decode_gs_control(events_a[5], false, Dialect::Realmd).unwrap()
    else {
        panic!("expected a member departure from game A");
    };
    let [first, second] = if tail.items[0].as_slice() == alpha.member.character.name.as_bytes() {
        [alpha.member, ready.member]
    } else {
        [ready.member, alpha.member]
    };
    let assert_game_events =
        |events: &[&[u8]], game_id, changes: &[(u32, u32, RealmMember<'_>)]| {
            let game_id = u32::from(game_id);
            assert_eq!(events.len(), 2 * changes.len() + 1);
            for (&(flag, players, member), pair) in changes.iter().zip(events.chunks_exact(2)) {
                assert_membership_frame(
                    pair[0],
                    event_sequence(pair[0]),
                    game_id,
                    0,
                    players,
                    None,
                );
                assert_membership_frame(
                    pair[1],
                    event_sequence(pair[1]),
                    game_id,
                    flag,
                    players,
                    Some(member),
                );
            }
            let close = events.last().unwrap();
            assert_realm_close_frame(close, event_sequence(close), game_id);
        };
    assert_game_events(
        &events_a,
        game_a,
        &[
            (1, 1, alpha.member),
            (1, 2, ready.member),
            (2, 1, first),
            (2, 0, second),
        ],
    );
    assert_game_events(
        &events_b,
        game_b,
        &[(1, 1, beta.member), (2, 0, beta.member)],
    );
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_negotiates_direct_huffman() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let first_gsid = (nonce & 0x7fff_ffff) + 1;
    let first_sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let character = CharacterFixture {
        name: "DirectHuffman",
        ..PRIMARY_CHARACTER
    };
    let source = character.realm_save(27);

    // Scalar, shared one-game, and pooled realm entry points each own a listener.
    for (index, (slots, seats)) in [(1_u32, 1), (1, 2), (2, 1)].into_iter().enumerate() {
        let gsid = first_gsid + index as u32;
        let game_id = 65_521 + index as u16;
        let sequence = first_sequence + 2 * index as u32;
        let account = format!("Hf{index}{nonce:08x}");
        let server_key = format!("realmd:gs:{gsid:x}");
        let queue = format!("realmd:gsq:{gsid:x}");
        let save_key = format!("realmd:char:{account}:{}", character.name);
        let version_key = format!("realmd:charver:{account}/{}", character.name);
        assert!(redis.get(&server_key).is_none());
        redis.seed(&save_key, &source);
        redis.seed(&version_key, b"37");

        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-realm", "--data-dir"])
            .arg(&data)
            .arg("--admission-probe")
            .args(["--listen", "127.0.0.1:0", "--store"])
            .arg(store.to_string())
            .arg("--gsid")
            .arg(gsid.to_string())
            .arg("--game-id")
            .arg(game_id.to_string())
            .arg("--game-slots")
            .arg(slots.to_string())
            .arg("--seats")
            .arg(seats.to_string())
            .args(["--game-count", "1", "--huffman"]);
        let (server, address) = Host::spawn(command);
        assert_eq!(
            redis.get(&server_key).unwrap(),
            realm_heartbeat_with_capacity(address, slots, 0, false)
        );

        let mut create = vec![0, 1, 0, 0];
        create.extend_from_slice(format!("Hf{index}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(&queue, 0x20, sequence, &create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);

        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence + 1, &join);
        assert_realm_reply(&reply, 0x21, sequence + 1, 0, game_id);

        let mut peer = connect(address, true);
        send_realm_logon(&mut peer, 0, game_id, character.class_id, character.name);
        expect_realm_ready(&mut peer);
        assert_eq!(peer.frames(), 1);
        send_join_act(&mut peer);
        assert_character_bootstrap(&mut peer, character, 1);
        expect_character_pong(&mut peer);
        assert_eq!(peer.frames(), 3);

        peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
            .unwrap();
        for (expected, frames) in [
            (ServerMessage::Motion(ServerMotion::Terminated), 4),
            (ServerMessage::UnloadComplete(s2c::UnloadComplete {}), 5),
            (
                ServerMessage::GameExitSuccessful(s2c::GameExitSuccessful {}),
                5,
            ),
        ] {
            assert_eq!(receive(&mut peer), expected);
            assert_eq!(peer.frames(), frames);
        }
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert_eq!(peer.frames(), 5);
        assert_eq!(peer.dropped_frames(), 0);
        server.finish();
        assert_eq!(
            redis.get(&server_key).unwrap(),
            realm_heartbeat_with_capacity(address, slots, 0, true)
        );
        assert_store_snapshot(&mut redis, &save_key, &source, &version_key, Some(b"37"));
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_reloads_raw_hotkey_save_in_huffman() {
    struct WireRecorder {
        socket: TcpStream,
        received: Vec<u8>,
    }

    impl Read for WireRecorder {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            let count = self.socket.read(output)?;
            self.received.extend_from_slice(&output[..count]);
            Ok(count)
        }
    }

    impl Write for WireRecorder {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            self.socket.write(input)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.socket.flush()
        }
    }

    impl Borrow<TcpStream> for WireRecorder {
        fn borrow(&self) -> &TcpStream {
            &self.socket
        }
    }

    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let first_gsid = (nonce & 0x7fff_ffff) + 1;
    let first_sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let account = format!("Rst{nonce:08x}");
    let character = CharacterFixture {
        name: "RealmHotkey",
        ranks: &[(0, 20)], // Sorceress Fire Bolt, skill ID 36.
        ..PRIMARY_CHARACTER
    };
    let member = RealmMember {
        character,
        account: &account,
        level: 27,
    };
    let save_key = format!("realmd:char:{account}:{}", character.name);
    let version_key = format!("realmd:charver:{account}/{}", character.name);
    let mut saved = character.realm_save(member.level);
    for slot in 0..HOTKEY_SLOTS {
        set_fixture_hotkey(&mut saved, slot, [0xff, 0xff, 0, 0]);
    }
    finalize_character_save(&mut saved);
    let mut revision: &[u8] = b"37";
    redis.seed(&save_key, &saved);
    redis.seed(&version_key, revision);

    let portal_flags = installed_owner_portal_flags();
    for (phase, game_id) in [65_533_u16, 65_534].into_iter().enumerate() {
        // The join reports the header level. Saving refreshes it from the live
        // level stat, which is absent here, so the reload reports 0.
        let member = RealmMember {
            level: saved[0x2b],
            ..member
        };
        let changes = [(1, 1, member), (2, 0, member)];
        let huffman = phase == 1;
        let gsid = first_gsid + phase as u32;
        let sequence = first_sequence + 2 * phase as u32;
        let server_key = format!("realmd:gs:{gsid:x}");
        let queue = format!("realmd:gsq:{gsid:x}");
        assert!(redis.get(&server_key).is_none());
        assert!(realm_game_events(&mut redis, game_id).is_empty());

        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-realm", "--data-dir"])
            .arg(&data)
            .arg("--admission-probe")
            .args(["--listen", "127.0.0.1:0", "--store"])
            .arg(store.to_string())
            .arg("--gsid")
            .arg(gsid.to_string())
            .arg("--game-id")
            .arg(game_id.to_string())
            .args(["--game-count", "1"])
            .arg(if huffman {
                "--huffman"
            } else {
                "--write-saves"
            });
        let (server, address) = Host::spawn(command);
        assert_eq!(
            redis.get(&server_key).unwrap(),
            realm_heartbeat(address, 0, false)
        );

        let mut create = vec![0, 1, 0, 0]; // Normal expansion.
        create.extend_from_slice(format!("Rst{phase}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(&queue, 0x20, sequence, &create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence + 1, &join);
        assert_realm_reply(&reply, 0x21, sequence + 1, 0, game_id);

        let mut peer = connect_with_stream(address, huffman, |socket| WireRecorder {
            socket,
            received: Vec::new(),
        });
        send_realm_logon(&mut peer, 0, game_id, character.class_id, character.name);
        expect_realm_ready(&mut peer);
        // Normal expansion readiness in the negotiated wire format.
        let ready_wire: &[u8] = if huffman {
            &[0xaf, 1, 0x06, 0x7a, 0x09, 0xa5, 0xf5, 0xc0]
        } else {
            &[0xaf, 0, 0x01, 0, 4, 0, 0x10, 0, 1, 0, 0, 2]
        };
        assert_eq!(peer.get_ref().received.as_slice(), ready_wire);
        let mut raw_pong = [0; 33];
        raw_pong[0] = 0x8f;
        let pong_wire: &[u8] = if huffman {
            &[0x07, 0x1f, 0x7f, 0xff, 0xff, 0xff, 0xc0]
        } else {
            &raw_pong
        };
        let pong_start = peer.get_ref().received.len();
        expect_character_pong(&mut peer);
        assert_eq!(&peer.get_ref().received[pong_start..], pong_wire);
        assert_eq!(peer.frames(), if huffman { 2 } else { 0 });
        assert_eq!(peer.dropped_frames(), 0);
        assert_realm_membership(&mut redis, game_id, &changes[..1], false);

        peer.write_all(&[0x6b]).unwrap();
        assert_character_owner_bootstrap(&mut peer, character, 1, portal_flags);
        if huffman {
            // The save's only binding restores slot 4 without an item GUID.
            let mut hotkey = [0; 8];
            peer.read_exact(&mut hotkey).unwrap();
            assert_eq!(hotkey, [0x7b, 4, 0x24, 0x80, 0xff, 0xff, 0xff, 0xff]);
        } else {
            peer.write_all(&[0x51, 0x24, 0x80, 4, 0, 0xff, 0xff, 0xff, 0xff])
                .unwrap();
        }
        assert_eq!(peer.frames(), if huffman { 3 } else { 0 });
        let pong_start = peer.get_ref().received.len();
        expect_character_pong(&mut peer);
        assert_eq!(&peer.get_ref().received[pong_start..], pong_wire);
        assert_store_snapshot(&mut redis, &save_key, &saved, &version_key, Some(revision));

        let before_leave = SystemTime::now();
        let leave_start = peer.get_ref().received.len();
        peer.write_all(&[0x69]).unwrap();
        // The entire decoded stream is checked at packet boundaries, including
        // the terminal tail where a LAN/Open B3 save chunk would be unexpected.
        let mut leave = [0; 3];
        peer.read_exact(&mut leave).unwrap();
        assert_eq!(leave, [0xb0, 0x05, 0x06]);
        assert_eq!(peer.read(&mut [0]).unwrap(), 0, "data after graceful leave");
        let after_leave = SystemTime::now();
        let leave_wire: &[u8] = if huffman {
            &[0x03, 0x20, 0x80, 0x03, 0x61, 0x08]
        } else {
            &[0xb0, 0x05, 0x06]
        };
        assert_eq!(&peer.get_ref().received[leave_start..], leave_wire);
        assert_eq!(peer.frames(), if huffman { 6 } else { 0 });
        assert_eq!(peer.dropped_frames(), 0);

        server.finish();
        assert_realm_closed(&mut redis, &server_key, address, game_id, &changes);
        if !huffman {
            let written = redis
                .get(&save_key)
                .expect("committed hotkey save after EOF");
            assert_realm_snapshot(
                &written,
                &saved,
                &[(4, [0x24, 0x80, 0, 0])],
                before_leave,
                after_leave,
            );
            saved = written;
            revision = b"38";
        }
        assert_store_snapshot(&mut redis, &save_key, &saved, &version_key, Some(revision));
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_checkpoints_survivor_of_pre_join_act_disconnect() {
    struct SavedMember<'a> {
        member: RealmMember<'a>,
        source: Vec<u8>,
        save_key: String,
        version_key: String,
        revision: &'static [u8],
    }

    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let game_a = 65_516_u16;
    let game_b = game_a + 1;
    let game_c = game_a + 2;
    let mut sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let server_key = format!("realmd:gs:{gsid:x}");
    let queue = format!("realmd:gsq:{gsid:x}");
    assert!(redis.get(&server_key).is_none());
    let waiting_character = CharacterFixture {
        name: "CheckpointWait",
        ..PRIMARY_CHARACTER
    };
    let armed_survivor = CharacterFixture {
        name: "ArmedSurvivor",
        ..PRIMARY_CHARACTER
    };
    let armed_departing = CharacterFixture {
        name: "ArmedDepart",
        ..SECONDARY_CHARACTER
    };
    let accounts = [0, 1, 2, 3, 4].map(|index| format!("Save{index}{nonce:08x}"));
    let specs = [
        (PRIMARY_CHARACTER, 27, b"37"),
        (SECONDARY_CHARACTER, 38, b"52"),
        (waiting_character, 19, b"74"),
        (armed_survivor, 41, b"81"),
        (armed_departing, 46, b"92"),
    ];
    let [alpha, beta, waiting, gamma, delta] = std::array::from_fn(|index| {
        let (character, level, revision) = specs[index];
        let account = &accounts[index];
        let member = RealmMember {
            character,
            account,
            level,
        };
        let save_key = format!("realmd:char:{account}:{}", character.name);
        let version_key = format!("realmd:charver:{account}/{}", character.name);
        let source = character.realm_save(level);
        redis.seed(&save_key, &source);
        redis.seed(&version_key, revision);
        SavedMember {
            member,
            source,
            save_key,
            version_key,
            revision,
        }
    });

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_a.to_string())
        .args([
            "--game-slots",
            "2",
            "--game-count",
            "3",
            "--seats",
            "2",
            "--write-saves",
            "--huffman",
        ]);
    let (server, address) = Host::spawn(command);
    let announced = Instant::now();
    let create_game = |redis: &mut FixtureStore, sequence: &mut u32, game_id: u16| {
        let mut create = vec![0, 1, 0, 0];
        let index = game_id - game_a;
        create.extend_from_slice(format!("Save{index}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(&queue, 0x20, *sequence, &create);
        assert_realm_reply(&reply, 0x20, *sequence, 0, game_id);
        *sequence += 1;
    };
    for game_id in [game_a, game_b] {
        create_game(&mut redis, &mut sequence, game_id);
    }

    let admit =
        |redis: &mut FixtureStore, sequence: &mut u32, game_id: u16, member: RealmMember<'_>| {
            let mut join = u32::from(game_id).to_le_bytes().repeat(2);
            join.extend_from_slice(member.character.name.as_bytes());
            join.push(0);
            join.extend_from_slice(member.account.as_bytes());
            join.extend_from_slice(b"\0\0");
            let reply = redis.request(&queue, 0x21, *sequence, &join);
            assert_realm_reply(&reply, 0x21, *sequence, 0, game_id);
            *sequence += 1;
            let mut peer = connect(address, true);
            send_realm_logon(
                &mut peer,
                0,
                game_id,
                member.character.class_id,
                member.character.name,
            );
            expect_realm_ready(&mut peer);
            assert_eq!(peer.frames(), 1);
            peer
        };
    let admit_loaded = |redis: &mut FixtureStore,
                        sequence: &mut u32,
                        game_id,
                        member: RealmMember<'_>,
                        unit_id| {
        let mut peer = admit(redis, sequence, game_id, member);
        send_join_act(&mut peer);
        assert_character_bootstrap(&mut peer, member.character, unit_id);
        peer
    };
    let expect_seed = |redis: &mut FixtureStore, saved: &SavedMember<'_>| {
        assert_store_snapshot(
            redis,
            &saved.save_key,
            &saved.source,
            &saved.version_key,
            Some(saved.revision),
        );
    };
    let bind_and_ping = |peer: &mut Inbound<TcpStream>, hotkey, skill| {
        bind_hotkeys(
            peer,
            &[c2s::BindHotkey {
                skill,
                left: false,
                hotkey,
                item_id: u32::MAX,
            }],
        );
        expect_character_pong(peer);
    };
    let request_disconnect = |peer: &mut Inbound<TcpStream>| {
        let frames = peer.frames();
        let before_checkpoint = SystemTime::now();
        peer.write_all(&ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}).encode())
            .unwrap();
        assert_eq!(
            receive(peer),
            ServerMessage::Motion(ServerMotion::Terminated)
        );
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert_eq!(peer.frames() - frames, 1);
        before_checkpoint
    };
    let await_snapshot =
        |redis: &mut FixtureStore, saved: &SavedMember<'_>, revision: &[u8], what: &str| {
            await_realm(what, || {
                (redis.get(&saved.version_key).as_deref() == Some(revision))
                    .then(|| redis.get(&saved.save_key).unwrap())
            })
        };
    let expect_early_checkpoint = || {
        // The pooled periodic checkpoint is due after 8,192 active frames at 25 Hz.
        let elapsed = announced.elapsed();
        assert!(
            elapsed < Duration::from_secs(30),
            "checkpoint observed after {elapsed:?}"
        );
    };
    let await_events = |redis: &mut FixtureStore, game_id: u16, count: usize, what: &str| {
        await_realm(what, || {
            let events = realm_game_events(redis, game_id);
            assert!(events.len() <= count);
            (events.len() == count).then_some(events)
        })
    };
    let expect_closed = |redis: &mut FixtureStore, game_id, what| {
        let events = await_events(redis, game_id, 9, what);
        let closed = &events[8];
        assert_realm_close_frame(
            closed,
            u32::from_le_bytes(closed[4..8].try_into().unwrap()),
            u32::from(game_id),
        );
    };
    let expect_heartbeat = |redis: &mut FixtureStore, live, full, what| {
        let expected = realm_heartbeat_with_capacity(address, 2, live, full);
        await_realm(what, || {
            (redis.get(&server_key).as_deref() == Some(expected.as_slice())).then_some(())
        });
    };

    let mut survivor = admit_loaded(&mut redis, &mut sequence, game_a, alpha.member, 1);
    let mut other_game = admit_loaded(&mut redis, &mut sequence, game_b, beta.member, 1);
    bind_and_ping(&mut survivor, 2, 40);
    bind_and_ping(&mut other_game, 7, 103);
    expect_seed(&mut redis, &alpha);
    expect_seed(&mut redis, &beta);

    let mut waiter = admit(&mut redis, &mut sequence, game_a, waiting.member);
    // Refresh the admitted activity stamp before arming the disconnect.
    expect_character_pong(&mut waiter);
    let before_checkpoint = request_disconnect(&mut waiter);

    let checkpoint = await_snapshot(
        &mut redis,
        &alpha,
        b"38",
        "attached survivor checkpoint after Ready peer expiry",
    );
    expect_early_checkpoint();
    assert_realm_snapshot(
        &checkpoint,
        &alpha.source,
        &[(2, [40, 0, 0, 0])],
        before_checkpoint,
        SystemTime::now(),
    );
    let events = await_events(
        &mut redis,
        game_a,
        6,
        "Ready peer retirement with survivor attached",
    );
    let retired = &events[5];
    let event_sequence = u32::from_le_bytes(retired[4..8].try_into().unwrap());
    assert_membership_frame(
        retired,
        event_sequence,
        u32::from(game_a),
        2,
        1,
        Some(waiting.member),
    );
    assert_eq!(
        redis.get(&server_key).unwrap(),
        realm_heartbeat_with_capacity(address, 2, 2, true)
    );
    expect_character_pong(&mut survivor);
    expect_character_pong(&mut other_game);
    expect_seed(&mut redis, &waiting);
    expect_seed(&mut redis, &beta);

    leave_character(&mut survivor);
    expect_closed(&mut redis, game_a, "game A close");
    expect_heartbeat(
        &mut redis,
        1,
        false,
        "available slot with game B still loaded",
    );

    // Reuse A's slot after its ordinary leave, while B stays loaded and dirty.
    create_game(&mut redis, &mut sequence, game_c);
    let mut active_survivor = admit_loaded(&mut redis, &mut sequence, game_c, gamma.member, 1);
    let mut active_departing = admit_loaded(&mut redis, &mut sequence, game_c, delta.member, 2);
    bind_and_ping(&mut active_survivor, 4, 40);
    bind_and_ping(&mut active_departing, 8, 103);
    expect_seed(&mut redis, &gamma);
    expect_seed(&mut redis, &delta);

    let before_active_expiry = request_disconnect(&mut active_departing);
    let terminal = await_snapshot(&mut redis, &delta, b"93", "loaded peer terminal save");
    let active_checkpoint = await_snapshot(
        &mut redis,
        &gamma,
        b"82",
        "attached survivor checkpoint after loaded peer expiry",
    );
    expect_early_checkpoint();
    let after_active_expiry = SystemTime::now();
    assert_realm_snapshot(
        &terminal,
        &delta.source,
        &[(8, [103, 0, 0, 0])],
        before_active_expiry,
        after_active_expiry,
    );
    assert_realm_snapshot(
        &active_checkpoint,
        &gamma.source,
        &[(4, [40, 0, 0, 0])],
        before_active_expiry,
        after_active_expiry,
    );
    let events = await_events(
        &mut redis,
        game_c,
        6,
        "loaded peer retirement with survivor attached",
    );
    let retired = &events[5];
    assert_membership_frame(
        retired,
        u32::from_le_bytes(retired[4..8].try_into().unwrap()),
        u32::from(game_c),
        2,
        1,
        Some(delta.member),
    );
    expect_character_pong(&mut active_survivor);
    expect_character_pong(&mut other_game);
    expect_seed(&mut redis, &waiting);
    expect_seed(&mut redis, &beta);
    leave_character(&mut active_survivor);
    expect_closed(&mut redis, game_c, "game C close");
    expect_heartbeat(
        &mut redis,
        1,
        true,
        "lifetime exhausted with game B still loaded",
    );

    // B's later edit distinguishes its terminal save from any earlier save
    // of its first dirty image during either watchdog checkpoint.
    bind_and_ping(&mut other_game, 14, 103);
    expect_seed(&mut redis, &beta);
    let before_other_leave = SystemTime::now();
    leave_character(&mut other_game);
    let output = server.finish_with_output();
    assert_eq!(
        output
            .iter()
            .filter(|line| line.contains("saved stat entries and"))
            .count(),
        4
    );
    assert_eq!(
        redis.get(&server_key).unwrap(),
        realm_heartbeat_with_capacity(address, 2, 0, true)
    );
    assert_store_snapshot(
        &mut redis,
        &alpha.save_key,
        &checkpoint,
        &alpha.version_key,
        Some(b"38"),
    );
    assert_store_snapshot(
        &mut redis,
        &gamma.save_key,
        &active_checkpoint,
        &gamma.version_key,
        Some(b"82"),
    );
    assert_store_snapshot(
        &mut redis,
        &delta.save_key,
        &terminal,
        &delta.version_key,
        Some(b"93"),
    );
    assert_realm_snapshot(
        &redis.get(&beta.save_key).unwrap(),
        &beta.source,
        &[(7, [103, 0, 0, 0]), (14, [103, 0, 0, 0])],
        before_other_leave,
        SystemTime::now(),
    );
    assert_eq!(
        redis.get(&beta.version_key).as_deref(),
        Some(b"53".as_slice())
    );
    expect_seed(&mut redis, &waiting);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_classic_refuses_expansion_save_then_admits_classic_save() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let game_id = 60_000;
    let sequence = (nonce.rotate_left(13) & 0xffff_ff00) | 0x40;
    let registration = format!("{gsid:x}");
    let server_key = format!("realmd:gs:{registration}");
    let queue = format!("realmd:gsq:{registration}");
    let account = format!("classic{nonce:08x}");
    let classic = RealmMember {
        character: CLASSIC_CHARACTER,
        account: &account,
        level: 29,
    };
    let expansion = RealmMember {
        character: CharacterFixture {
            name: "ExpansionProbe",
            ..PRIMARY_CHARACTER
        },
        account: &account,
        level: 31,
    };
    let snapshots = [
        (
            expansion,
            expansion.character.realm_save(expansion.level),
            b"71",
        ),
        (classic, classic_save(false, classic.level), b"72"),
    ]
    .map(|(member, bytes, version)| {
        let name = member.character.name;
        let save_key = format!("realmd:char:{account}:{name}");
        let version_key = format!("realmd:charver:{account}/{name}");
        redis.seed(&save_key, &bytes);
        redis.seed(&version_key, version);
        (save_key, bytes, version_key, version)
    });

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_id.to_string())
        .arg("--exit-on-input-end")
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let heartbeat = await_realm("Classic game server registration", || {
        redis.get(&server_key)
    });
    assert_eq!(heartbeat, realm_heartbeat(address, 0, false));
    let mut create = vec![0, 0, 0, 0]; // Normal Classic
    create.extend_from_slice(format!("Classic{nonce:08x}").as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let reply = redis.request(&queue, 0x20, sequence, &create);
    assert_realm_reply(&reply, 0x20, sequence, 0, game_id);

    let join = |member: RealmMember<'_>| {
        let mut body = u32::from(game_id).to_le_bytes().repeat(2);
        body.extend_from_slice(member.character.name.as_bytes());
        body.push(0);
        body.extend_from_slice(member.account.as_bytes());
        body.extend_from_slice(b"\0\0");
        body
    };
    let refused = redis.request(&queue, 0x21, sequence + 1, &join(expansion));
    assert_realm_reply(&refused, 0x21, sequence + 1, 1, game_id);
    assert_realm_rejected(
        address,
        0,
        game_id,
        expansion.character.class_id,
        expansion.character.name,
    );
    assert!(realm_game_events(&mut redis, game_id).is_empty());

    let granted = redis.request(&queue, 0x21, sequence + 2, &join(classic));
    assert_realm_reply(&granted, 0x21, sequence + 2, 0, game_id);
    let mut peer = connect(address, false);
    send_realm_logon(
        &mut peer,
        0,
        game_id,
        CLASSIC_CHARACTER.class_id,
        CLASSIC_CHARACTER.name,
    );
    expect_classic_ready(&mut peer, false);
    send_join_act(&mut peer);
    expect_classic_bootstrap(&mut peer);
    expect_character_pong(&mut peer);
    leave_character(&mut peer);
    server.finish();

    assert_realm_closed(
        &mut redis,
        &server_key,
        address,
        game_id,
        &[(1, 1, classic), (2, 0, classic)],
    );
    for (save_key, bytes, version_key, version) in snapshots {
        assert_eq!(redis.get(&save_key).unwrap(), bytes, "{save_key}");
        assert_eq!(
            redis.get(&version_key).as_deref(),
            Some(version.as_slice()),
            "{version_key}"
        );
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_higher_difficulty_uses_saved_title_and_act() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();

    for (difficulty, expansion, title, reason, expected_ready, expected_town) in [
        (
            1,
            false,
            0xa4,
            0x11,
            [0x01, 0x01, 0x04, 0x10, 0, 0, 0, 0, 0, 0x02],
            "selected Nightmare starting town 40 in act 2 (",
        ),
        (
            2,
            true,
            10,
            0x12,
            [0x01, 0x02, 0x04, 0x20, 0x10, 0, 1, 0, 0, 0x02],
            "selected Hell starting town 75 in act 3 (",
        ),
    ] {
        let gsid = (nonce & 0x7fff_ffff) + u32::from(difficulty);
        // 59998 and 59999 are reserved for these two games.
        let game_id = 59_997 + u16::from(difficulty);
        let sequence =
            (nonce.rotate_left(13) & 0xffff_ff00) | (0x40 + u32::from(difficulty) * 0x10);
        let server_key = format!("realmd:gs:{gsid:x}");
        let queue = format!("realmd:gsq:{gsid:x}");
        let account = format!("diff{difficulty}{nonce:08x}");
        let survivor = RealmMember {
            account: &account,
            character: CharacterFixture {
                name: "ActBankReady",
                ..PRIMARY_CHARACTER
            },
            level: 29,
        };
        let insufficient = RealmMember {
            account: &account,
            character: CharacterFixture {
                name: "TitleTooLow",
                ..SECONDARY_CHARACTER
            },
            level: 43,
        };
        let snapshots = [(survivor, title, b"61"), (insufficient, title - 1, b"62")].map(
            |(member, title_byte, version)| {
                let mut save = member.character.realm_save(member.level);
                if !expansion {
                    assert!(save.ends_with(b"jfkf\0"));
                    save.truncate(save.len() - b"jfkf\0".len());
                    save[0x24] &= !0x20;
                }
                // Nightmare's high title bits and both selected act markers are set.
                save[0x25] = title_byte;
                save[0xa8..=0xaa].copy_from_slice(&[0x80, 0x81, 0x82]);
                finalize_character_save(&mut save);
                let name = member.character.name;
                let save_key = format!("realmd:char:{account}:{name}");
                let version_key = format!("realmd:charver:{account}/{name}");
                redis.seed(&save_key, &save);
                redis.seed(&version_key, version);
                (save_key, save, version_key, version)
            },
        );

        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-realm", "--data-dir"])
            .arg(&data)
            .arg("--admission-probe")
            .args(["--listen", "127.0.0.1:0", "--store"])
            .arg(store.to_string())
            .arg("--gsid")
            .arg(gsid.to_string())
            .arg("--game-id")
            .arg(game_id.to_string())
            .args(["--seats", "2", "--exit-on-input-end"])
            .stdin(Stdio::piped());
        let (server, address) = Host::spawn(command);
        let mut create = vec![0, u8::from(expansion), difficulty, 0];
        create.extend_from_slice(format!("Diff{difficulty}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(&queue, 0x20, sequence, &create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);

        // This direct realm fixture observes backend grant and JoinAct separately.
        let grant_and_ready = |redis: &mut FixtureStore, sequence, member: RealmMember<'_>| {
            let mut join = u32::from(game_id).to_le_bytes().repeat(2);
            join.extend_from_slice(member.character.name.as_bytes());
            join.push(0);
            join.extend_from_slice(member.account.as_bytes());
            join.extend_from_slice(b"\0\0");
            let reply = redis.request(&queue, 0x21, sequence, &join);
            assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
            let mut peer = connect(address, false);
            send_realm_logon(
                &mut peer,
                0,
                game_id,
                member.character.class_id,
                member.character.name,
            );
            let mut observed = [0; 10];
            peer.read_exact(&mut observed).unwrap();
            assert_eq!(observed, expected_ready);
            peer
        };
        let changes = [
            (1, 1, survivor),
            (1, 2, insufficient),
            (2, 1, insufficient),
            (2, 0, survivor),
        ];
        let mut survivor_peer = grant_and_ready(&mut redis, sequence + 1, survivor);
        send_join_act(&mut survivor_peer);
        assert_character_bootstrap(&mut survivor_peer, survivor.character, 1);
        assert_realm_membership(&mut redis, game_id, &changes[..1], false);

        let mut refused_peer = grant_and_ready(&mut redis, sequence + 2, insufficient);
        assert_realm_membership(&mut redis, game_id, &changes[..2], false);
        send_join_act(&mut refused_peer);
        let mut packet = [0; 5];
        refused_peer.read_exact(&mut packet).unwrap();
        assert_eq!(packet, [0xb4, reason, 0, 0, 0]);
        assert_eq!(refused_peer.read(&mut [0]).unwrap(), 0);
        assert_realm_membership(&mut redis, game_id, &changes[..3], false);
        assert_realm_open(&mut redis, &server_key, address, game_id);
        expect_character_pong(&mut survivor_peer);
        leave_character(&mut survivor_peer);
        let lines = server.finish_with_output();
        let towns: Vec<_> = lines
            .iter()
            .filter(|line| line.starts_with("selected "))
            .collect();
        assert_eq!(towns.len(), 1, "{lines:?}");
        assert!(towns[0].starts_with(expected_town), "{towns:?}");
        assert_realm_closed(&mut redis, &server_key, address, game_id, &changes);
        for (save_key, bytes, version_key, version) in snapshots {
            assert_store_snapshot(&mut redis, &save_key, &bytes, &version_key, Some(version));
        }
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_ladder_checks_saved_mode_at_join_act() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();

    for (ladder, ready, reason) in [
        (true, [0x01, 0, 0x04, 0, 0x30, 0, 1, 1, 0, 0x02], 0x19),
        (false, CHARACTER_READY, 0x1a),
    ] {
        let gsid = (nonce & 0x7fff_ffff) + 1 + u32::from(ladder);
        // 59994 and 59995 are reserved for these two games; other realm tests draw
        // their ids from 1..=59993.
        let game_id = 59_994 + u16::from(ladder);
        let sequence = (nonce.rotate_left(13) & 0xffff_ff00) | (0x90 + u32::from(ladder) * 0x10);
        let server_key = format!("realmd:gs:{gsid:x}");
        let queue = format!("realmd:gsq:{gsid:x}");
        let mode = u8::from(ladder);
        let account = format!("ladder{mode}{nonce:08x}");
        let survivor = RealmMember {
            account: &account,
            character: PRIMARY_CHARACTER,
            level: 29,
        };
        let mismatch = RealmMember {
            account: &account,
            character: SECONDARY_CHARACTER,
            level: 43,
        };
        let snapshots = [(survivor, ladder, b"71"), (mismatch, !ladder, b"72")].map(
            |(member, saved_ladder, version)| {
                let mut save = member.character.realm_save(member.level);
                if saved_ladder {
                    save[0x24] |= 0x40;
                    finalize_character_save(&mut save);
                }
                let name = member.character.name;
                let save_key = format!("realmd:char:{account}:{name}");
                let version_key = format!("realmd:charver:{account}/{name}");
                redis.seed(&save_key, &save);
                redis.seed(&version_key, version);
                (save_key, save, version_key, version)
            },
        );

        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-realm", "--data-dir"])
            .arg(&data)
            .arg("--admission-probe")
            .args(["--listen", "127.0.0.1:0", "--store"])
            .arg(store.to_string())
            .arg("--gsid")
            .arg(gsid.to_string())
            .arg("--game-id")
            .arg(game_id.to_string())
            .args(["--seats", "2", "--exit-on-input-end"])
            .stdin(Stdio::piped());
        let (server, address) = Host::spawn(command);
        let mut create = vec![mode, 1, 0, 0];
        create.extend_from_slice(format!("Ladder{mode}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(&queue, 0x20, sequence, &create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);

        // The trusted backend grant precedes the saved-mode check at JoinAct.
        let grant_and_ready = |redis: &mut FixtureStore, sequence, member: RealmMember<'_>| {
            let mut join = u32::from(game_id).to_le_bytes().repeat(2);
            join.extend_from_slice(member.character.name.as_bytes());
            join.push(0);
            join.extend_from_slice(member.account.as_bytes());
            join.extend_from_slice(b"\0\0");
            let reply = redis.request(&queue, 0x21, sequence, &join);
            assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
            let mut peer = connect(address, false);
            send_realm_logon(
                &mut peer,
                0,
                game_id,
                member.character.class_id,
                member.character.name,
            );
            let mut observed = [0; CHARACTER_READY.len()];
            peer.read_exact(&mut observed).unwrap();
            assert_eq!(observed, ready);
            peer
        };
        let changes = [
            (1, 1, survivor),
            (1, 2, mismatch),
            (2, 1, mismatch),
            (2, 0, survivor),
        ];
        let mut survivor_peer = grant_and_ready(&mut redis, sequence + 1, survivor);
        send_join_act(&mut survivor_peer);
        assert_character_bootstrap(&mut survivor_peer, survivor.character, 1);
        assert_realm_membership(&mut redis, game_id, &changes[..1], false);

        let mut refused_peer = grant_and_ready(&mut redis, sequence + 2, mismatch);
        assert_realm_membership(&mut redis, game_id, &changes[..2], false);
        send_join_act(&mut refused_peer);
        let mut packet = [0; 5];
        refused_peer.read_exact(&mut packet).unwrap();
        assert_eq!(packet, [0xb4, reason, 0, 0, 0]);
        assert_eq!(refused_peer.read(&mut [0]).unwrap(), 0);
        assert_realm_membership(&mut redis, game_id, &changes[..3], false);
        assert_realm_open(&mut redis, &server_key, address, game_id);
        expect_character_pong(&mut survivor_peer);
        leave_character(&mut survivor_peer);
        server.finish();
        assert_realm_closed(&mut redis, &server_key, address, game_id, &changes);
        for (save_key, bytes, version_key, version) in snapshots {
            assert_store_snapshot(&mut redis, &save_key, &bytes, &version_key, Some(version));
        }
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_two_seats_re_admits_departed_character_without_closing_game() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    // Reserve a range disjoint from the one-seat fixture so both can share a test run.
    let game_id = 61_000 + ((nonce >> 8) % 3_000) as u16;
    let create_sequence = (nonce.rotate_left(13) & 0xffff_fc00).max(1_024);
    let mut sequence = create_sequence + 1;
    let game = format!("Two{nonce:08x}");
    let registration = format!("{gsid:x}");
    let server_key = format!("realmd:gs:{registration}");
    let queue = format!("realmd:gsq:{registration}");
    let account_a = format!("twoa{nonce:08x}");
    let account_b = format!("twob{nonce:08x}");
    let account_c = format!("twoc{nonce:08x}");
    let other_account = format!("twox{nonce:08x}");
    let third = CharacterFixture {
        name: "RealmThird",
        ranks: &[(7, 5)],
        ..SECONDARY_CHARACTER
    };
    let conflicting = CharacterFixture {
        name: "pairedalpha",
        ranks: &[(4, 11)],
        ..PRIMARY_CHARACTER
    };
    let member_a = RealmMember {
        character: PRIMARY_CHARACTER,
        account: &account_a,
        level: 29,
    };
    let member_b = RealmMember {
        character: SECONDARY_CHARACTER,
        account: &account_b,
        level: 38,
    };
    let fixtures = [
        (member_a, b"41".as_slice()),
        (member_b, b"52".as_slice()),
        (
            RealmMember {
                character: third,
                account: &account_c,
                level: 19,
            },
            b"63".as_slice(),
        ),
        (
            RealmMember {
                character: conflicting,
                account: &other_account,
                level: 47,
            },
            b"74".as_slice(),
        ),
    ];
    let changes = [
        (1, 1, member_a),
        (1, 2, member_b),
        (2, 1, member_a),
        (1, 2, member_a),
        (2, 1, member_b),
        (2, 0, member_a),
    ];
    let mut snapshots = Vec::new();
    assert!(redis.get(&server_key).is_none());
    for (
        RealmMember {
            character,
            account,
            level,
        },
        version,
    ) in fixtures
    {
        let save_key = format!("realmd:char:{account}:{}", character.name);
        let version_key = format!("realmd:charver:{account}/{}", character.name);
        let save = character.realm_save(level);
        redis.seed(&save_key, &save);
        redis.seed(&version_key, version);
        snapshots.push((save_key, save, version_key, version));
    }

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_id.to_string())
        .args(["--seats", "2", "--exit-on-input-end"])
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let heartbeat = await_realm("two-seat game server registration", || {
        if redis.call(&[b"SISMEMBER", b"realmd:gs", registration.as_bytes()])
            == StoreReply::Number(1)
        {
            redis.get(&server_key)
        } else {
            None
        }
    });
    assert_eq!(heartbeat, realm_heartbeat(address, 0, false));
    let mut create = vec![0, 1, 0, 0];
    create.extend_from_slice(game.as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let reply = redis.request(&queue, 0x20, create_sequence, &create);
    assert_realm_reply(&reply, 0x20, create_sequence, 0, game_id);

    let mut offer = |redis: &mut FixtureStore, character: CharacterFixture, account: &str| {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence, &join);
        let status = u32::from_le_bytes(reply[8..12].try_into().unwrap());
        assert!(status <= 1, "unexpected JOIN result {status}");
        assert_realm_reply(&reply, 0x21, sequence, status, game_id);
        sequence += 1;
        status
    };
    assert_eq!(
        offer(&mut redis, PRIMARY_CHARACTER, &account_a),
        0,
        "first peer vouch"
    );
    assert_eq!(
        offer(&mut redis, conflicting, &other_account),
        1,
        "conflicting account must not vouch for the pending character"
    );
    assert_realm_rejected(
        address,
        0,
        game_id,
        SECONDARY_CHARACTER.class_id,
        SECONDARY_CHARACTER.name,
    );
    assert!(realm_game_events(&mut redis, game_id).is_empty());
    let mut first = ready_realm_character(address, game_id, PRIMARY_CHARACTER);
    assert_realm_membership(&mut redis, game_id, &changes[..1], false);
    send_join_act(&mut first);
    assert_character_bootstrap(&mut first, PRIMARY_CHARACTER, 1);
    expect_character_pong(&mut first);
    assert_eq!(
        offer(&mut redis, conflicting, &other_account),
        1,
        "conflicting account must not vouch for the attached character"
    );

    assert_eq!(
        offer(&mut redis, SECONDARY_CHARACTER, &account_b),
        0,
        "late second peer vouch"
    );
    assert_realm_membership(&mut redis, game_id, &changes[..1], false);
    let mut second = ready_realm_character(address, game_id, SECONDARY_CHARACTER);
    assert_realm_membership(&mut redis, game_id, &changes[..2], false);
    send_join_act(&mut second);
    assert_character_bootstrap(&mut second, SECONDARY_CHARACTER, 2);
    assert_quiet(
        &mut first,
        "second peer's bootstrap leaked to the first peer",
    );
    assert_eq!(
        offer(&mut redis, third, &account_c),
        1,
        "both seats already occupied"
    );
    assert_realm_rejected(address, 0, game_id, third.class_id, third.name);

    leave_character(&mut first);
    expect_character_pong(&mut second);
    assert_realm_membership(&mut redis, game_id, &changes[..3], false);
    assert_realm_open(&mut redis, &server_key, address, game_id);
    assert_realm_rejected(
        address,
        0,
        game_id,
        PRIMARY_CHARACTER.class_id,
        PRIMARY_CHARACTER.name,
    );
    await_realm("fresh vouch for the retired first peer", || {
        // The accepted TCP connection can see EOF just before the controller observes retirement.
        (offer(&mut redis, PRIMARY_CHARACTER, &account_a) == 0).then_some(())
    });
    assert_realm_membership(&mut redis, game_id, &changes[..3], false);
    let mut returned = ready_realm_character(address, game_id, PRIMARY_CHARACTER);
    assert_realm_membership(&mut redis, game_id, &changes[..4], false);
    send_join_act(&mut returned);
    assert_character_bootstrap(&mut returned, PRIMARY_CHARACTER, 3);
    assert_quiet(
        &mut second,
        "returning peer's bootstrap leaked to the survivor",
    );

    leave_character(&mut second);
    expect_character_pong(&mut returned);
    assert_realm_membership(&mut redis, game_id, &changes[..5], false);
    assert_realm_open(&mut redis, &server_key, address, game_id);
    leave_character(&mut returned);
    server.finish();
    assert_realm_closed(&mut redis, &server_key, address, game_id, &changes);
    for (save_key, save, version_key, version) in snapshots {
        assert_eq!(
            redis.get(&save_key).as_deref(),
            Some(save.as_slice()),
            "{save_key}"
        );
        assert_eq!(
            redis.get(&version_key).as_deref(),
            Some(version),
            "{version_key}"
        );
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_eight_seats_refuse_a_ninth_peer_and_refill_a_released_seat() {
    const SEATS: usize = 8;
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    // Keep this game's events and control replies separate from other host tests.
    let game_id = 60_001 + (nonce % 999) as u16;
    let create_sequence = (nonce.rotate_left(13) & 0xffff_ff00) | 0x80;
    let registration = format!("{gsid:x}");
    let server_key = format!("realmd:gs:{registration}");
    let queue = format!("realmd:gsq:{registration}");
    let names = [
        "RealmSeatA",
        "RealmSeatB",
        "RealmSeatC",
        "RealmSeatD",
        "RealmSeatE",
        "RealmSeatF",
        "RealmSeatG",
        "RealmSeatH",
        "RealmSeatI",
    ];
    let accounts: [_; SEATS + 1] = std::array::from_fn(|index| format!("eight{nonce:08x}{index}"));
    let members: [_; SEATS + 1] = std::array::from_fn(|index| RealmMember {
        character: CharacterFixture {
            name: names[index],
            ..PRIMARY_CHARACTER
        },
        account: &accounts[index],
        level: 20 + index as u8,
    });
    let mut snapshots = Vec::new();
    for (index, member) in members.iter().enumerate() {
        let character = member.character;
        let account = member.account;
        let name = character.name;
        let save_key = format!("realmd:char:{account}:{name}");
        let version_key = format!("realmd:charver:{account}/{name}");
        let save = character.realm_save(member.level);
        let version = (41 + index).to_string();
        redis.seed(&save_key, &save);
        redis.seed(&version_key, version.as_bytes());
        snapshots.push((save_key, save, version_key, version));
    }

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_id.to_string())
        .args(["--seats", "8", "--exit-on-input-end"])
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let heartbeat = await_realm("eight-seat game server registration", || {
        if redis.call(&[b"SISMEMBER", b"realmd:gs", registration.as_bytes()])
            == StoreReply::Number(1)
        {
            redis.get(&server_key)
        } else {
            None
        }
    });
    assert_eq!(heartbeat, realm_heartbeat(address, 0, false));

    let game = format!("Eight{nonce:08x}");
    let mut create = vec![0, 1, 0, 0];
    create.extend_from_slice(game.as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let reply = redis.request(&queue, 0x20, create_sequence, &create);
    assert_realm_reply(&reply, 0x20, create_sequence, 0, game_id);

    let mut sequence = create_sequence + 1;
    let mut offer = |redis: &mut FixtureStore, member: RealmMember<'_>, expected| {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(member.character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(member.account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence, &join);
        assert_realm_reply(&reply, 0x21, sequence, expected, game_id);
        sequence += 1;
    };
    let ninth = members[SEATS];
    for &member in &members[..SEATS] {
        offer(&mut redis, member, 0);
    }
    offer(&mut redis, ninth, 1);

    // All vouched peers can receive greetings before any sends its logon.
    let mut peers: Vec<_> = (0..SEATS).map(|_| connect(address, false)).collect();
    let mut changes = Vec::new();
    for (index, (&member, peer)) in members.iter().zip(&mut peers).enumerate() {
        let character = member.character;
        send_realm_logon(peer, 0, game_id, character.class_id, character.name);
        expect_realm_ready(peer);
        send_join_act(peer);
        assert_character_bootstrap(peer, character, index as u32 + 1);
        changes.push((1, index as u32 + 1, member));
    }
    assert_realm_membership(&mut redis, game_id, &changes, false);
    assert_realm_open(&mut redis, &server_key, address, game_id);
    offer(&mut redis, ninth, 1);

    let mut eighth = peers.pop().unwrap();
    leave_character(&mut eighth);
    changes.push((2, (SEATS - 1) as u32, members[SEATS - 1]));
    assert_realm_membership(&mut redis, game_id, &changes, false);
    assert_realm_open(&mut redis, &server_key, address, game_id);
    expect_character_pong(&mut peers[0]);
    assert_realm_rejected(
        address,
        0,
        game_id,
        ninth.character.class_id,
        ninth.character.name,
    );

    offer(&mut redis, ninth, 0);
    let mut replacement = ready_realm_character(address, game_id, ninth.character);
    send_join_act(&mut replacement);
    assert_character_bootstrap(&mut replacement, ninth.character, SEATS as u32 + 1);
    changes.push((1, SEATS as u32, ninth));
    assert_realm_membership(&mut redis, game_id, &changes, false);
    expect_character_pong(&mut peers[0]);
    peers.push(replacement);

    let departing = members[..SEATS - 1].iter().copied().chain([ninth]);
    for (index, (member, peer)) in departing.zip(&mut peers).enumerate() {
        leave_character(peer);
        changes.push((2, (SEATS - index - 1) as u32, member));
    }
    server.finish();
    assert_realm_closed(&mut redis, &server_key, address, game_id, &changes);
    for (save_key, save, version_key, version) in snapshots {
        assert_eq!(redis.get(&save_key).unwrap(), save, "{save_key}");
        assert_eq!(
            redis.get(&version_key).unwrap().as_slice(),
            version.as_bytes(),
            "{version_key}"
        );
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_refuses_dead_hardcore_after_grant_and_retires_the_peer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    // Leave 65513 through 65515 to the sequential expiry fixture in the shared event list.
    let game_id = 65_500 + (nonce % 13) as u16;
    let sequence = (nonce.rotate_left(13) & 0xffff_ff00) | 0xc0;
    let server_key = format!("realmd:gs:{gsid:x}");
    let queue = format!("realmd:gsq:{gsid:x}");
    let game = format!("Hard{nonce:08x}");
    let survivor_account = format!("Live{nonce:08x}");
    let dead_account = format!("Dead{nonce:08x}");
    let survivor = RealmMember {
        account: &survivor_account,
        character: PRIMARY_CHARACTER,
        level: 21,
    };
    let dead = RealmMember {
        account: &dead_account,
        character: SECONDARY_CHARACTER,
        level: 32,
    };
    let save_key = |member: RealmMember<'_>| {
        format!("realmd:char:{}:{}", member.account, member.character.name)
    };
    let (mut survivor_save, _) = survivor.character.save(true);
    survivor_save[43] = survivor.level;
    finalize_character_save(&mut survivor_save);
    redis.seed(&save_key(survivor), &survivor_save);

    let (mut dead_save, _) = dead.character.save(true);
    dead_save[36] |= 0x08;
    dead_save[43] = dead.level;
    finalize_character_save(&mut dead_save);
    let dead_save_key = save_key(dead);
    let dead_version_key = format!("realmd:charver:{dead_account}/{}", dead.character.name);
    let dead_version = b"83";
    redis.seed(&dead_save_key, &dead_save);
    redis.seed(&dead_version_key, dead_version);

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_id.to_string())
        .args(["--seats", "2", "--write-saves", "--exit-on-input-end"])
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let mut create = vec![0, 1, 0, 1];
    create.extend_from_slice(game.as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let reply = redis.request(&queue, 0x20, sequence, &create);
    assert_realm_reply(&reply, 0x20, sequence, 0, game_id);

    let grant_and_ready = |redis: &mut FixtureStore, sequence, member: RealmMember<'_>| {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(member.character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(member.account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence, &join);
        assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
        let mut peer = connect(address, false);
        send_realm_logon(
            &mut peer,
            0,
            game_id,
            member.character.class_id,
            member.character.name,
        );
        expect_saved_character_ready(&mut peer, true);
        peer
    };
    let mut survivor_peer = grant_and_ready(&mut redis, sequence + 1, survivor);
    let changes = [
        (1, 1, survivor),
        (1, 2, dead),
        (2, 1, dead),
        (2, 0, survivor),
    ];
    assert_realm_membership(&mut redis, game_id, &changes[..1], false);
    send_join_act(&mut survivor_peer);
    assert_character_bootstrap(&mut survivor_peer, survivor.character, 1);

    assert_realm_rejected(
        address,
        0,
        game_id,
        dead.character.class_id,
        dead.character.name,
    );
    let mut dead_peer = grant_and_ready(&mut redis, sequence + 2, dead);
    assert_realm_membership(&mut redis, game_id, &changes[..2], false);
    send_join_act(&mut dead_peer);
    let mut packet = [0; 5];
    dead_peer.read_exact(&mut packet).unwrap();
    assert_eq!(packet, [0xb4, 0x15, 0, 0, 0]);
    assert_eq!(dead_peer.read(&mut [0]).unwrap(), 0);
    assert_realm_membership(&mut redis, game_id, &changes[..3], false);
    expect_character_pong(&mut survivor_peer);
    assert_realm_open(&mut redis, &server_key, address, game_id);
    leave_character(&mut survivor_peer);
    server.finish();
    assert_realm_closed(&mut redis, &server_key, address, game_id, &changes);

    assert_store_snapshot(
        &mut redis,
        &dead_save_key,
        &dead_save,
        &dead_version_key,
        Some(dead_version),
    );
    let dead_index_key = format!("realmd:chars:{dead_account}");
    let dead_dirty_member = format!("{dead_account}/{}", dead.character.name);
    assert_eq!(
        redis.call(&[b"EXISTS", dead_index_key.as_bytes()]),
        StoreReply::Number(0)
    );
    assert_eq!(
        redis.call(&[b"SISMEMBER", b"realmd:dirty", dead_dirty_member.as_bytes()]),
        StoreReply::Number(0)
    );
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_two_seats_write_fenced_terminal_hotkeys() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let game_id = 64_000 + ((nonce >> 8) % 1_500) as u16;
    let create_sequence = (nonce.rotate_left(13) & 0xffff_fc00).max(1_024);
    let mut sequence = create_sequence + 1;
    let game = format!("Save{nonce:08x}");
    let server_key = format!("realmd:gs:{gsid:x}");
    let queue = format!("realmd:gsq:{gsid:x}");
    let account_a = format!("ExactA{nonce:08x}");
    let account_b = format!("ExactB{nonce:08x}");
    let account_decoy = account_a.to_ascii_lowercase();
    let member_a = RealmMember {
        character: CharacterFixture {
            name: "RealmSaveA",
            ranks: &[(0, 5), (4, 3), (12, 7)],
            ..PRIMARY_CHARACTER
        },
        account: &account_a,
        level: 27,
    };
    let member_b = RealmMember {
        character: SECONDARY_CHARACTER,
        account: &account_b,
        level: 38,
    };
    let decoy = RealmMember {
        character: CharacterFixture {
            name: "realmsavea",
            ..PRIMARY_CHARACTER
        },
        account: &account_decoy,
        level: 19,
    };
    let character_keys = |member: RealmMember<'_>| {
        [
            format!("realmd:char:{}:{}", member.account, member.character.name),
            format!(
                "realmd:charver:{}/{}",
                member.account, member.character.name
            ),
        ]
    };
    let [save_a, version_a] = character_keys(member_a);
    let [save_b, version_b] = character_keys(member_b);
    let [save_decoy, version_decoy] = character_keys(decoy);
    let index_a = format!("realmd:chars:{account_a}");
    let dirty_a = format!("{account_a}/{}", member_a.character.name);
    let mut original_a = member_a.character.realm_save(member_a.level);
    original_a[0x30..0x34].copy_from_slice(&946_684_800_u32.to_le_bytes());
    set_fixture_hotkey(&mut original_a, 2, [0x28, 0, 0, 0]);
    set_fixture_hotkey(&mut original_a, 7, [0x28, 0x80, 0x34, 0x12]);
    finalize_character_save(&mut original_a);
    let mut original_b = member_b.character.realm_save(member_b.level);
    set_fixture_hotkey(&mut original_b, 2, [103, 0, 0, 0]);
    // The survivor's save already matches the writer's output except for the
    // time, so the realm skips the terminal write. The missing live level stat
    // gives a header level of zero.
    original_b[0x34..0x38].fill(0xff);
    let level_b = fixture_level(&original_b);
    make_save_file_rules::apply_make_save_file_rules(
        &mut original_b,
        make_save_file_rules::LiveHeader::normal(level_b),
    );
    finalize_character_save(&mut original_b);
    let member_b = RealmMember {
        level: original_b[0x2b],
        ..member_b
    };
    let original_decoy = decoy.character.realm_save(decoy.level);
    assert!(redis.get(&server_key).is_none());
    for (save_key, bytes, version_key, version) in [
        (&save_a, &original_a, &version_a, b"37"),
        (&save_b, &original_b, &version_b, b"52"),
        (&save_decoy, &original_decoy, &version_decoy, b"74"),
    ] {
        redis.seed(save_key, bytes);
        redis.seed(version_key, version);
    }
    assert_eq!(
        redis.call(&[
            b"SISMEMBER",
            index_a.as_bytes(),
            member_a.character.name.as_bytes()
        ]),
        StoreReply::Number(0)
    );
    assert_eq!(
        redis.call(&[b"SISMEMBER", b"realmd:dirty", dirty_a.as_bytes()]),
        StoreReply::Number(0)
    );

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_id.to_string())
        .args(["--seats", "2", "--write-saves", "--exit-on-input-end"])
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    assert_eq!(
        redis.get(&server_key).unwrap(),
        realm_heartbeat(address, 0, false)
    );
    let mut create = vec![0, 1, 0, 0];
    create.extend_from_slice(game.as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let reply = redis.request(&queue, 0x20, create_sequence, &create);
    assert_realm_reply(&reply, 0x20, create_sequence, 0, game_id);

    let mut offer = |redis: &mut FixtureStore, member: RealmMember<'_>| {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(member.character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(member.account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence, &join);
        assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
        sequence += 1;
    };
    offer(&mut redis, member_b);
    let mut survivor = ready_realm_character(address, game_id, member_b.character);
    let mut changes = vec![(1, 1, member_b)];
    assert_realm_membership(&mut redis, game_id, &changes, false);
    send_join_act(&mut survivor);
    assert_character_bootstrap_with_hotkeys(
        &mut survivor,
        member_b.character,
        1,
        &[(2, Some((103, 0)))],
    );
    // Slot 7 points past the carried list, so its first join uses GUID -1.
    let original_hotkeys = [(2, Some((40, 0))), (7, Some((40, 8)))];
    // Saving replaces the invalid index with 0. The binding then reloads
    // as a plain skill hotkey.
    let restored_hotkeys = [(2, Some((36, 8))), (7, Some((40, 8)))];
    // The join reports the header level. Saving refreshes it from the live
    // level stat, which is absent here, so a rejoin reports 0.
    let level_a = std::cell::Cell::new(member_a.level);
    let mut start_a =
        |redis: &mut FixtureStore, changes: &mut Vec<_>, unit, hotkeys: &[ExpectedHotkey]| {
            level_a.set(redis.get(&save_a).unwrap()[0x2b]);
            offer(redis, member_a);
            let mut peer = ready_realm_character(address, game_id, member_a.character);
            changes.push((
                1,
                2,
                RealmMember {
                    level: level_a.get(),
                    ..member_a
                },
            ));
            assert_realm_membership(redis, game_id, changes, false);
            if let Some(unit_id) = unit {
                send_join_act(&mut peer);
                assert_character_bootstrap_with_hotkeys(
                    &mut peer,
                    member_a.character,
                    unit_id,
                    hotkeys,
                );
            }
            peer
        };
    let mut retired_a = |redis: &mut FixtureStore, changes: &mut Vec<_>| {
        changes.push((
            2,
            1,
            RealmMember {
                level: level_a.get(),
                ..member_a
            },
        ));
        assert_realm_membership(redis, game_id, changes, false);
        expect_character_pong(&mut survivor);
        assert_realm_open(redis, &server_key, address, game_id);
    };
    let left = c2s::BindHotkey {
        skill: 36,
        left: true,
        hotkey: 2,
        item_id: u32::MAX,
    };
    let right = c2s::BindHotkey {
        skill: 40,
        left: false,
        hotkey: 2,
        item_id: u32::MAX,
    };

    let assert_terminal_save =
        |mark: usize, redis: &mut FixtureStore, original: &[u8], committed: bool| {
            let leave = realm_game_events(redis, game_id).pop().unwrap();
            assert_save_before_leave(
                redis,
                mark,
                &save_a,
                &version_a,
                &index_a,
                member_a.character.name,
                &dirty_a,
                original,
                &leave,
                committed,
            );
        };

    let mut peer = start_a(&mut redis, &mut changes, Some(2), &original_hotkeys);
    let history_mark = redis.history_len();
    bind_hotkeys(&mut peer, std::slice::from_ref(&left));
    expect_character_pong(&mut peer);
    assert_store_snapshot(&mut redis, &save_a, &original_a, &version_a, Some(b"37"));
    let before = SystemTime::now();
    leave_character(&mut peer);
    retired_a(&mut redis, &mut changes);
    let first = redis.get(&save_a).unwrap();
    assert_eq!(&original_a[0x34..0x38], &[0; 4]);
    assert_realm_snapshot(
        &first,
        &original_a,
        &[(2, [0x24, 0x80, 0, 0])],
        before,
        SystemTime::now(),
    );
    assert_eq!(redis.get(&version_a).as_deref(), Some(b"38".as_slice()));
    assert_eq!(
        redis.call(&[
            b"SISMEMBER",
            index_a.as_bytes(),
            member_a.character.name.as_bytes()
        ]),
        StoreReply::Number(1)
    );
    assert_eq!(
        redis.call(&[b"SISMEMBER", b"realmd:dirty", dirty_a.as_bytes()]),
        StoreReply::Number(1)
    );
    assert_terminal_save(history_mark, &mut redis, &original_a, true);

    let mut peer = start_a(&mut redis, &mut changes, Some(3), &restored_hotkeys);
    // A fresh vouch loads the saved binding. Repeating it leaves the save and fence intact.
    bind_hotkeys(&mut peer, std::slice::from_ref(&left));
    expect_character_pong(&mut peer);
    leave_character(&mut peer);
    retired_a(&mut redis, &mut changes);
    assert_store_snapshot(&mut redis, &save_a, &first, &version_a, Some(b"38"));

    let mut peer = start_a(&mut redis, &mut changes, Some(4), &restored_hotkeys);
    bind_hotkeys(&mut peer, std::slice::from_ref(&right));
    expect_character_pong(&mut peer);
    redis.replace(&version_a, b"39");
    leave_character(&mut peer);
    retired_a(&mut redis, &mut changes);
    assert_store_snapshot(&mut redis, &save_a, &first, &version_a, Some(b"39"));

    let mut peer = start_a(&mut redis, &mut changes, Some(5), &restored_hotkeys);
    bind_hotkeys(&mut peer, std::slice::from_ref(&right));
    expect_character_pong(&mut peer);
    let mut external = first.clone();
    // The fence remains 39 while the independently changed blob becomes authoritative.
    set_fixture_hotkey(&mut external, 7, [0x28, 0x80, 0x17, 0]);
    finalize_character_save(&mut external);
    redis.replace(&save_a, &external);
    leave_character(&mut peer);
    retired_a(&mut redis, &mut changes);
    assert_store_snapshot(&mut redis, &save_a, &external, &version_a, Some(b"39"));

    let mut not_loaded = start_a(&mut redis, &mut changes, None, &[]);
    bind_hotkeys_before_load(&mut not_loaded, &right);
    retired_a(&mut redis, &mut changes);
    assert_store_snapshot(&mut redis, &save_a, &external, &version_a, Some(b"39"));

    assert_eq!(
        redis.call(&[b"DEL", version_a.as_bytes()]),
        StoreReply::Number(1)
    );
    // The external save again points slot 7 past the carried list.
    // It resolves to GUID -1, so 0x7B sends a plain skill hotkey.
    let external_hotkeys = [(2, Some((36, 8))), (7, Some((40, 8)))];
    let mut peer = start_a(&mut redis, &mut changes, Some(7), &external_hotkeys);
    bind_hotkeys(
        &mut peer,
        &[c2s::BindHotkey {
            hotkey: 14,
            ..right
        }],
    );
    expect_character_pong(&mut peer);
    let before = SystemTime::now();
    leave_character(&mut peer);
    retired_a(&mut redis, &mut changes);
    let recovered = redis.get(&save_a).unwrap();
    assert_realm_snapshot(
        &recovered,
        &external,
        &[(14, [0x28, 0, 0, 0])],
        before,
        SystemTime::now(),
    );
    assert_eq!(redis.get(&version_a).as_deref(), Some(b"1".as_slice()));

    let recovered_hotkeys = [(2, Some((36, 8))), (7, Some((40, 8))), (14, Some((40, 0)))];
    let mut peer = start_a(&mut redis, &mut changes, Some(8), &recovered_hotkeys);
    let history_mark = redis.history_len();
    bind_hotkeys(
        &mut peer,
        &[
            right,
            c2s::BindHotkey {
                skill: 0x7fff,
                left: false,
                hotkey: 14,
                item_id: u32::MAX,
            },
        ],
    );
    // The frame loop applies both hotkey commands before it emits the active Pong.
    expect_character_pong(&mut peer);
    assert_store_snapshot(&mut redis, &save_a, &recovered, &version_a, Some(b"1"));
    let before = SystemTime::now();
    peer.get_mut().shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(peer.read(&mut [0]).unwrap(), 0, "unexpected data after FIN");
    retired_a(&mut redis, &mut changes);

    let after_fin = redis.get(&save_a).unwrap();
    assert_realm_snapshot(
        &after_fin,
        &recovered,
        &[(2, [0x28, 0, 0, 0]), (14, [0xff, 0xff, 0, 0])],
        before,
        SystemTime::now(),
    );
    assert_eq!(redis.get(&version_a).as_deref(), Some(b"2".as_slice()));
    assert_terminal_save(history_mark, &mut redis, &recovered, true);

    let fin_hotkeys = [(2, Some((40, 0))), (7, Some((40, 8))), (14, None)];
    let mut peer = start_a(&mut redis, &mut changes, Some(9), &fin_hotkeys);
    bind_hotkeys(&mut peer, std::slice::from_ref(&left));
    expect_character_pong(&mut peer);
    assert_store_snapshot(&mut redis, &save_a, &after_fin, &version_a, Some(b"2"));

    // Replace only the v96 time words and seed, keeping the admitted revision.
    let mut metadata_edit = after_fin.clone();
    metadata_edit[0x30..0x34].copy_from_slice(&946_684_801_u32.to_le_bytes());
    metadata_edit[0x34..0x38].copy_from_slice(&0x1122_3344_u32.to_le_bytes());
    metadata_edit[0xab..0xaf].copy_from_slice(&0xa1b2_c3d4_u32.to_le_bytes());
    finalize_character_save(&mut metadata_edit);
    assert_eq!(
        SaveHeader::parse(&metadata_edit).unwrap(),
        SaveHeader::parse(&after_fin).unwrap()
    );
    redis.replace(&save_a, &metadata_edit);
    assert_store_snapshot(&mut redis, &save_a, &metadata_edit, &version_a, Some(b"2"));
    let history_mark = redis.history_len();
    leave_character(&mut peer);
    retired_a(&mut redis, &mut changes);
    assert_terminal_save(history_mark, &mut redis, &after_fin, false);
    assert_store_snapshot(&mut redis, &save_a, &metadata_edit, &version_a, Some(b"2"));

    let mut returned = start_a(&mut redis, &mut changes, Some(10), &fin_hotkeys);
    bind_hotkeys(&mut returned, std::slice::from_ref(&left));
    expect_character_pong(&mut returned);
    assert_store_snapshot(&mut redis, &save_a, &metadata_edit, &version_a, Some(b"2"));
    let history_mark = redis.history_len();
    let before = SystemTime::now();
    leave_character(&mut returned);
    retired_a(&mut redis, &mut changes);
    assert_terminal_save(history_mark, &mut redis, &metadata_edit, true);
    let after_rejoin = redis.get(&save_a).unwrap();
    assert_realm_snapshot(
        &after_rejoin,
        &metadata_edit,
        &[(2, [0x24, 0x80, 0, 0])],
        before,
        SystemTime::now(),
    );

    leave_character(&mut survivor);
    changes.push((2, 0, member_b));
    server.finish();
    assert_realm_closed(&mut redis, &server_key, address, game_id, &changes);
    assert_store_snapshot(&mut redis, &save_a, &after_rejoin, &version_a, Some(b"3"));
    assert_store_snapshot(&mut redis, &save_b, &original_b, &version_b, Some(b"52"));
    assert_store_snapshot(
        &mut redis,
        &save_decoy,
        &original_decoy,
        &version_decoy,
        Some(b"74"),
    );
    for member in [member_b, decoy] {
        let index = format!("realmd:chars:{}", member.account);
        let dirty = format!("{}/{}", member.account, member.character.name);
        assert_eq!(
            redis.call(&[
                b"SISMEMBER",
                index.as_bytes(),
                member.character.name.as_bytes()
            ]),
            StoreReply::Number(0)
        );
        assert_eq!(
            redis.call(&[b"SISMEMBER", b"realmd:dirty", dirty.as_bytes()]),
            StoreReply::Number(0)
        );
    }
}

fn bind_hotkeys_before_load(peer: &mut Inbound<TcpStream>, command: &c2s::BindHotkey) {
    peer.write_all(&ClientMessage::BindHotkey(command.clone()).encode())
        .unwrap();
    // Admission queues in-game requests in mode 1. Before JoinAct the frame
    // gate discards them and leaves the connection open.
    assert_quiet(peer, "pre-load hotkey request must not answer or close");
    peer.get_ref().shutdown(std::net::Shutdown::Write).unwrap();
    match peer.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("expected the host to close after client EOF, got {other:?}"),
    }
}

#[track_caller]
fn assert_store_snapshot(
    redis: &mut FixtureStore,
    save_key: &str,
    save: &[u8],
    version_key: &str,
    version: Option<&[u8]>,
) {
    assert_eq!(redis.get(save_key).as_deref(), Some(save));
    assert_eq!(redis.get(version_key).as_deref(), version);
}

#[allow(clippy::too_many_arguments)]
fn assert_save_before_leave(
    store: &FixtureStore,
    since: usize,
    save: &str,
    version: &str,
    index: &str,
    character: &str,
    dirty_member: &str,
    original: &[u8],
    leave: &[u8],
    expected_committed: bool,
) {
    let is_leave = |cmd: &test_store::ExecutedCommand| {
        cmd.args.first().map(Vec::as_slice) == Some(b"RPUSH")
            && cmd.args.get(1).map(Vec::as_slice) == Some(b"realmd:gsev")
            && cmd.args.last().map(Vec::as_slice) == Some(leave)
    };
    let history = store.wait_history(since, SOCKET_TIMEOUT, |h| h.iter().any(is_leave));
    let leave_pos = history
        .iter()
        .position(is_leave)
        .expect("store history must contain the LEAVE event");
    let matched = history[..leave_pos].iter().find(|cmd| {
        cmd.ok
            && cmd.args.len() == 12
            && cmd.args[0] == b"EVAL"
            && cmd.args[1] == test_store::SAVE_CHARACTER_SCRIPT
            && cmd.args[2] == b"4"
            && cmd.args[3] == save.as_bytes()
            && cmd.args[4] == version.as_bytes()
            && cmd.args[5] == index.as_bytes()
            && cmd.args[6] == b"realmd:dirty"
            && cmd.args[8] == character.as_bytes()
            && cmd.args[9] == dirty_member.as_bytes()
            && cmd.args[11] == original
    });
    let cmd = matched.expect("save CAS comparing the original blob must run before LEAVE");
    assert_eq!(
        !cmd.nil_reply, expected_committed,
        "unexpected save CAS outcome before LEAVE"
    );
}

#[derive(Clone, Copy)]
struct RealmMember<'a> {
    character: CharacterFixture,
    account: &'a str,
    level: u8,
}

fn realm_game_events(redis: &mut FixtureStore, game_id: u16) -> Vec<Vec<u8>> {
    realm_events_for_games(redis, &[game_id])
}

fn realm_events_for_games(redis: &mut FixtureStore, game_ids: &[u16]) -> Vec<Vec<u8>> {
    redis
        .events()
        .into_iter()
        .filter_map(|event| match event {
            StoreReply::Bulk(Some(bytes))
                if matches!(bytes.get(2..4), Some([0x22 | 0x23, 0]))
                    && game_ids.iter().any(|&id| {
                        bytes.get(12..16) == Some(u32::from(id).to_le_bytes().as_slice())
                    }) =>
            {
                Some(bytes)
            }
            _ => None,
        })
        .collect()
}

#[track_caller]
fn assert_realm_membership(
    redis: &mut FixtureStore,
    game_id: u16,
    changes: &[(u32, u32, RealmMember<'_>)],
    closed: bool,
) {
    assert_realm_membership_with_sequence(redis, game_id, changes, closed, 1);
}

#[track_caller]
fn assert_realm_membership_with_sequence(
    redis: &mut FixtureStore,
    game_id: u16,
    changes: &[(u32, u32, RealmMember<'_>)],
    closed: bool,
    first_sequence: u32,
) {
    let expected_count = changes.len() * 2 + usize::from(closed);
    let events = await_realm("membership events for this game", || {
        let events = realm_game_events(redis, game_id);
        assert!(
            events.len() <= expected_count,
            "game {game_id} sent {} events, expected {expected_count}",
            events.len()
        );
        (events.len() == expected_count).then_some(events)
    });
    let game_id = u32::from(game_id);
    for (index, &(flag, players, member)) in changes.iter().enumerate() {
        let sequence = first_sequence + 2 * index as u32;
        assert_membership_frame(&events[2 * index], sequence, game_id, 0, players, None);
        assert_membership_frame(
            &events[2 * index + 1],
            sequence + 1,
            game_id,
            flag,
            players,
            Some(member),
        );
    }
    if closed {
        let sequence = first_sequence + u32::try_from(events.len() - 1).unwrap();
        assert_realm_close_frame(events.last().unwrap(), sequence, game_id);
    }
}

#[track_caller]
fn assert_realm_close_frame(frame: &[u8], sequence: u32, game_id: u32) {
    assert_eq!(
        decode_gs_control(frame, false, Dialect::Realmd).unwrap(),
        ControlPacket {
            packet_type: 0x23,
            seqno: sequence,
            body: GsControl::CloseGame {
                reserved: Some(0),
                gameid: game_id
            },
        }
    );
    let mut expected = vec![0x10, 0, 0x23, 0];
    for word in [sequence, 0, game_id] {
        expected.extend_from_slice(&word.to_le_bytes());
    }
    assert_eq!(frame, expected);
}

#[track_caller]
fn assert_membership_frame(
    frame: &[u8],
    sequence: u32,
    game_id: u32,
    flag: u32,
    players: u32,
    member: Option<RealmMember<'_>>,
) {
    let (level, class, names) = match member {
        Some(member) => (
            u32::from(member.level),
            u32::from(member.character.class_id),
            vec![
                member.character.name.as_bytes().to_vec(),
                member.account.as_bytes().to_vec(),
            ],
        ),
        None => (0, 0, vec![Vec::new()]),
    };
    let expected_size =
        u16::try_from(28 + names.iter().map(|name| name.len() + 1).sum::<usize>()).unwrap();
    let mut wire = expected_size.to_le_bytes().to_vec();
    wire.extend_from_slice(&[0x22, 0]);
    for word in [sequence, flag, game_id, players, level, class] {
        wire.extend_from_slice(&word.to_le_bytes());
    }
    for name in &names {
        wire.extend_from_slice(name);
        wire.push(0);
    }
    assert_eq!(frame, wire);
    assert_eq!(
        decode_gs_control(frame, false, Dialect::Realmd).unwrap(),
        ControlPacket {
            packet_type: 0x22,
            seqno: sequence,
            body: GsControl::UpdateGameInfo {
                flag,
                gameid: game_id,
                players: Some(players),
                charlevel: level,
                charclass: class,
                tail: Strings {
                    items: names,
                    terminated: true
                }
            },
        }
    );
}

fn assert_realm_closed(
    redis: &mut FixtureStore,
    server_key: &str,
    address: SocketAddr,
    game_id: u16,
    changes: &[(u32, u32, RealmMember<'_>)],
) {
    assert_realm_membership(redis, game_id, changes, true);
    assert_eq!(
        redis.get(server_key).unwrap(),
        realm_heartbeat(address, 0, true)
    );
}

fn assert_realm_open(
    redis: &mut FixtureStore,
    server_key: &str,
    address: SocketAddr,
    game_id: u16,
) {
    assert!(
        !realm_game_events(redis, game_id)
            .iter()
            .any(|frame| frame[2] == 0x23),
        "game closed with an attached peer"
    );
    assert_eq!(
        redis.get(server_key).unwrap(),
        realm_heartbeat(address, 1, true)
    );
}

fn realm_heartbeat(address: SocketAddr, live_games: u32, full: bool) -> Vec<u8> {
    realm_heartbeat_with_capacity(address, 1, live_games, full)
}

fn realm_heartbeat_with_capacity(
    address: SocketAddr,
    max_games: u32,
    live_games: u32,
    full: bool,
) -> Vec<u8> {
    let SocketAddr::V4(address) = address else {
        panic!("expected an IPv4 game edge");
    };
    let mut expected = address.ip().octets().to_vec();
    expected.extend_from_slice(&address.port().to_le_bytes());
    expected.extend_from_slice(&max_games.to_le_bytes());
    expected.extend_from_slice(&live_games.to_le_bytes());
    expected.push(u8::from(full));
    let labels: &[u8; 42] = include_bytes!("../src/realm/registration-labels.txt");
    expected.extend_from_slice(labels);
    expected
}

#[test]
fn paired_prepared_executable_replays_backpack_only_to_the_joining_owner() {
    // v96 compact roots with explicit flags, format, mode, cell, page and code.
    const FIRST: [u8; 14] = [
        0x4a, 0x4d, 0x10, 0, 0x20, 0, 0x65, 0, 0x22, 0x82, 0x17, 0xa7, 0x07, 0x02,
    ];
    const OVERLAP: [u8; 14] = [
        0x4a, 0x4d, 0x10, 0, 0x20, 0, 0x65, 0, 0x24, 0x82, 0x17, 0x97, 0x07, 0x02,
    ];
    const SECOND: [u8; 14] = [
        0x4a, 0x4d, 0x10, 0x60, 0x20, 0, 0x65, 0, 0x40, 0x82, 0x17, 0x97, 0x07, 0x02,
    ];
    const OFF_GRID: [u8; 14] = [
        0x4a, 0x4d, 0x10, 0, 0x20, 0, 0x65, 0, 0x08, 0x82, 0x17, 0x97, 0x07, 0x02,
    ];
    const STASH: [u8; 14] = [
        0x4a, 0x4d, 0x10, 0, 0x20, 0, 0x65, 0, 0, 0x8a, 0x17, 0x97, 0x07, 0x02,
    ];
    const PEER: [u8; 14] = [
        0x4a, 0x4d, 0x10, 0, 0x20, 0, 0x65, 0, 0x06, 0x82, 0x17, 0x97, 0x07, 0x02,
    ];
    const OWNER_FIRST: [u8; 20] = [
        0x9c, 4, 20, 16, 1, 0, 0, 0, 0x10, 0, 0xa0, 0, 0x65, 0, 0x22, 0x82, 0x17, 0xa7, 0x07, 0x02,
    ];
    const OWNER_SECOND: [u8; 20] = [
        0x9c, 4, 20, 9, 2, 0, 0, 0, 0x10, 0, 0xa0, 0, 0x65, 0, 0x40, 0x82, 0x17, 0x97, 0x07, 0x02,
    ];
    const PEER_FIRST: [u8; 20] = [
        0x9c, 4, 20, 9, 3, 0, 0, 0, 0x10, 0, 0xa0, 0, 0x65, 0, 0x06, 0x82, 0x17, 0x97, 0x07, 0x02,
    ];

    let data = authored_four_room_character_archives();
    let mut grid = vec![0; 4 + 32 * 0xf0];
    grid[..4].copy_from_slice(&32_u32.to_le_bytes());
    grid[0x14..0x16].copy_from_slice(&[4, 3]); // class 0
    fs::remove_file(data.path().join("d2exp.mpq")).unwrap();
    authored_room::write_archive(
        data.path().join("d2exp.mpq"),
        &[
            (r"data\global\excel\inventory.bin", &grid),
            (r"data\global\excel\itemtypes.txt", b"Code\tEquiv1\tEquiv2\nxqt\t\t\n"),
            (
                r"data\global\excel\misc.txt",
                b"code\ttype\tcompactsave\tstackable\tquest\tquestdiffcheck\tinvwidth\tinvheight\tcomponent\n\
                  xqz\txqt\t1\t0\t0\t0\t2\t1\t16\n\
                  xqy\txqt\t1\t0\t0\t0\t1\t1\t9\n",
            ),
        ],
    );
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "PackAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "PackBeta",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let save_with_items = |character: CharacterFixture, roots: &[[u8; 14]]| {
        let (mut bytes, skills) = character.save(false);
        let inventory = skills + 2 + SKILL_COUNT;
        assert_eq!(&bytes[inventory..inventory + 4], b"JM\0\0");
        bytes[inventory + 2..inventory + 4]
            .copy_from_slice(&u16::try_from(roots.len()).unwrap().to_le_bytes());
        bytes.splice(
            inventory + 4..inventory + 4,
            roots.iter().flatten().copied(),
        );
        finalize_character_save(&mut bytes);
        bytes
    };
    let primary_bytes = save_with_items(
        primary_character,
        &[FIRST, OVERLAP, SECOND, OFF_GRID, STASH],
    );
    let secondary_bytes = save_with_items(secondary_character, &[PEER]);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    let join =
        |peer: &mut Inbound<TcpStream>, character, unit_id, rooms: &[u16], items: &[[u8; 20]]| {
            send_join_act(peer);
            assert_character_bootstrap_with_owner_items(peer, character, unit_id, &[], 0, |peer| {
                for expected in items {
                    let mut wire = [0; 20];
                    peer.read_exact(&mut wire).unwrap();
                    assert_eq!(&wire, expected);
                }
            });
            let entry = if unit_id == 1 { [89, 117] } else { [90, 117] };
            assert_prepared_pair_placement(
                peer,
                unit_id,
                entry,
                rooms,
                s2c::ActTimer {
                    index: 3,
                    ticks: 61,
                    eclipse: 1,
                },
            );
        };

    for huffman in [false, true] {
        let (host, address) = Host::spawn(prepared_four_room_pair_command(
            data.path(),
            [&primary_save, &secondary_save],
            huffman,
            3,
            90,
        ));
        let mut primary = ready_saved_character(address, huffman, false, primary_character);
        let mut secondary = ready_saved_character(address, huffman, false, secondary_character);
        join(
            &mut primary,
            primary_character,
            1,
            &[17, 18],
            &[OWNER_FIRST, OWNER_SECOND],
        );
        // The authorized peer is still joining and has its own output stream.
        expect_character_pong(&mut secondary);
        expect_character_pong(&mut primary);
        assert_repeat_join_act_is_ignored(&mut primary);
        expect_character_pong(&mut primary);
        expect_character_pong(&mut secondary);

        join(
            &mut secondary,
            secondary_character,
            2,
            &[17, 18, 19],
            &[PEER_FIRST],
        );
        assert_prepared_foreign_player(&mut primary, secondary_character, 2, [90, 117]);
        assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);
        assert_repeat_join_act_is_ignored(&mut secondary);
        expect_character_pong(&mut primary);
        expect_character_pong(&mut secondary);

        leave_character(&mut primary);
        assert_eq!(
            receive(&mut secondary),
            ServerMessage::RemoveUnit(s2c::RemoveUnit {
                unit_type: 0,
                unit_id: 1
            })
        );
        wait_for_other_character_to_retire(&mut secondary);
        let mut primary = ready_saved_character(address, huffman, false, primary_character);
        let mut first = OWNER_FIRST;
        first[4] = 4;
        let mut second = OWNER_SECOND;
        second[4] = 5;
        join(
            &mut primary,
            primary_character,
            1,
            &[17, 18],
            &[first, second],
        );
        assert_prepared_foreign_player(&mut primary, secondary_character, 2, [90, 117]);
        assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);
        expect_character_pong(&mut primary);
        expect_character_pong(&mut secondary);

        leave_character(&mut primary);
        assert_eq!(
            receive(&mut secondary),
            ServerMessage::RemoveUnit(s2c::RemoveUnit {
                unit_type: 0,
                unit_id: 1
            })
        );
        leave_character(&mut secondary);
        host.finish();
        assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
        assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}

#[test]
fn paired_prepared_executable_persists_only_the_pickup_winner_and_replays_after_restart() {
    use d2_items::item_codec::F_JUSTSAVED;
    use d2_gs::movement::UnitUpdate;

    const TARGET: u32 = 37;
    const LOOT: u32 = 0x5566_7788;
    const COMPONENT: u8 = 16;
    const PRIOR_RECORD: &[u8] = b"JM\x10\x00\x20\x00\x65\x00\x00\x82\x17\xa7\x07\x02";
    const CLAIM_RECORD: &[u8] = b"JM\x10\x00\xa0\x00\x65\x00\x24\x82\x17\xa7\x07\x02";
    const PRIOR_BITS: &[u8] = b"\x10\x00\xa0\x00\x65\x00\x00\x82\x17\xa7\x07\x02";
    const CLAIM_BITS: &[u8] = b"\x10\x00\xa0\x00\x65\x00\x24\x82\x17\xa7\x07\x02";
    const GROUND: [u8; 22] = [
        0x9c, 0x00, 0x16, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x0c, 0x0b,
        0xa0, 0x0e, 0x00, 0x2f, 0x4e, 0x0f, 0x04,
    ];
    const REMOVE: [u8; 6] = [0x0a, 4, 0x88, 0x77, 0x66, 0x55];

    let data = authored_four_room_character_archives();
    let mut grid = vec![0; 4 + 32 * 0xf0];
    grid[..4].copy_from_slice(&32_u32.to_le_bytes());
    grid[0x14..0x16].copy_from_slice(&[4, 3]); // class 0
    let expansion = data.path().join("d2exp.mpq");
    fs::remove_file(&expansion).unwrap();
    authored_room::write_archive(
        expansion,
        &[
            (r"data\global\excel\inventory.bin", &grid),
            (r"data\global\excel\itemtypes.txt", b"Code\tEquiv1\tEquiv2\nxqt\t\t\n"),
            (
                r"data\global\excel\misc.txt",
                b"code\ttype\tcompactsave\tstackable\tquest\tquestdiffcheck\tinvwidth\tinvheight\tcomponent\n\
                  xqz\txqt\t1\t0\t0\t0\t2\t1\t16\n",
            ),
        ],
    );

    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let winner_out = directory.path().join("winner-out.d2s");
    let primary_character = CharacterFixture {
        name: "LootStrike",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "LootClaim",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let mut secondary_bytes = secondary_character.realm_save(1);
    let items = d2_save::save_sections::CountedCharacterSections::parse(&secondary_bytes, |_| None)
        .unwrap()
        .items_offset;
    assert_eq!(&secondary_bytes[items..], b"JM\0\0JM\0\0jfkf\0");
    secondary_bytes[items + 2..items + 4].copy_from_slice(&1_u16.to_le_bytes());
    secondary_bytes.splice(items + 4..items + 4, PRIOR_RECORD.iter().copied());
    secondary_bytes[0x30..0x34].copy_from_slice(&946_684_800_u32.to_le_bytes());
    secondary_bytes[0x34..0x38].copy_from_slice(&0x7351_260b_u32.to_le_bytes());
    finalize_character_save(&mut secondary_bytes);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    let expect_wire = |peer: &mut Inbound<TcpStream>, expected: &[u8]| {
        let mut wire = vec![0; expected.len()];
        peer.read_exact(&mut wire).unwrap();
        assert_eq!(wire.as_slice(), expected);
        ServerMessage::decode(&wire).unwrap()
    };
    let expect_stored = |peer: &mut Inbound<TcpStream>, id: u32, bits: &[u8], [x, y]: [u8; 2]| {
        let mut wire = vec![0x9c, 4, 20, COMPONENT];
        wire.extend_from_slice(&id.to_le_bytes());
        wire.extend_from_slice(bits);
        let ServerMessage::ItemWorld(item) = expect_wire(peer, &wire) else {
            panic!("expected a compact stored item");
        };
        assert_eq!(
            (item.action, item.component, item.item_id),
            (4, COMPONENT, id)
        );
        let decoded = decode_item_bits(&item.bits);
        assert_eq!(decoded.format, Some(101));
        assert_eq!(decoded.base, Some(ItemBase::Code(ItemCode(*b"xqz "))));
        assert_eq!(decoded.mode, Some(ItemMode::Stored));
        assert_eq!(
            decoded.location,
            Some(ItemLocation::Stored {
                body_loc: BodyLoc::None,
                x,
                y,
                page: Some(InvPage::Inventory),
            })
        );
    };
    let join_primary = |address, huffman| {
        let mut peer = ready_saved_character(address, huffman, false, primary_character);
        send_join_act(&mut peer);
        assert_prepared_pair_ready(
            &mut peer,
            primary_character,
            1,
            [89, 117],
            &[17, 18],
            huffman,
        );
        peer
    };
    let join_secondary = |address, huffman, prior_id, claim_id: Option<u32>| {
        let mut peer = ready_saved_character(address, huffman, false, secondary_character);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_owner_items(
            &mut peer,
            secondary_character,
            2,
            &[],
            0,
            |peer| {
                expect_stored(peer, prior_id, PRIOR_BITS, [0, 0]);
                if let Some(id) = claim_id {
                    assert_ne!(id, LOOT);
                    expect_stored(peer, id, CLAIM_BITS, [2, 1]);
                }
            },
        );
        assert_prepared_pair_placement(
            &mut peer,
            2,
            [90, 117],
            &[17, 18, 19],
            s2c::ActTimer {
                index: 3,
                ticks: 61,
                eclipse: 1,
            },
        );
        peer
    };
    let expect_neighbors = |primary: &mut Inbound<TcpStream>,
                            secondary: &mut Inbound<TcpStream>| {
        assert_prepared_foreign_player(primary, secondary_character, 2, [90, 117]);
        assert_prepared_foreign_player(secondary, primary_character, 1, [89, 117]);
    };
    let leave = |peer: &mut Inbound<TcpStream>| {
        let frames = peer.frames();
        leave_character(peer);
        assert_eq!(
            peer.frames() - frames,
            2 * usize::from(peer.is_compressed())
        );
        assert_eq!(peer.dropped_frames(), 0);
    };
    let expect_departure = |peer: &mut Inbound<TcpStream>, unit_id| {
        assert_eq!(
            receive(peer),
            ServerMessage::RemoveUnit(s2c::RemoveUnit {
                unit_type: 0,
                unit_id
            })
        );
        wait_for_other_character_to_retire(peer);
    };

    let mut command = prepared_four_room_pair_command(
        data.path(),
        [&primary_save, &secondary_save],
        false,
        3,
        90,
    );
    command
        .args([
            "--prepared-encounter",
            "88",
            "117",
            "4",
            "1024",
            "4096",
            "64",
            "1",
            "0",
        ])
        .args(["--prepared-target", "37", "2", "4", "1", "3"])
        .arg("--prepared-target-loot")
        .arg(LOOT.to_string())
        .args(["xqz", "101", "16", "3", "2", "1"])
        .args(["--prepared-target-loot-lifetime", "1024"])
        .arg("--paired-save-out")
        .arg(&winner_out);
    let (writer, address) = Host::spawn(command);
    let mut primary = join_primary(address, false);
    let actor = ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: TARGET,
        class_id: 2,
        x: 88,
        y: 117,
        life: 128,
        bits: vec![1],
    });
    assert_eq!(receive(&mut primary), actor);
    assert_eq!(
        receive(&mut primary),
        ServerMessage::StatWord(s2c::StatWord {
            stat: 6,
            value: 1024
        })
    );
    let mut secondary = join_secondary(address, false, 1, None);
    expect_neighbors(&mut primary, &mut secondary);
    assert_eq!(receive(&mut secondary), actor);

    // Both cells are clear in room 17. Return to the strike cell before casting.
    for (position, request, update) in [
        (
            Position { x: 89, y: 118 },
            [0x01, 0x59, 0, 0x76, 0],
            [
                0x16, 0x16, 0, 1, 0, 1, 0, 0, 0, 0x59, 0, 0x76, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
        (
            Position { x: 89, y: 117 },
            [0x01, 0x59, 0, 0x75, 0],
            [
                0x16, 0x16, 0, 1, 0, 1, 0, 0, 0, 0x59, 0, 0x75, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
    ] {
        let walk = ClientMessage::Move(MoveCommand::Walk(position)).encode();
        assert_eq!(walk, request);
        primary.write_all(&walk).unwrap();
        assert_eq!(
            expect_wire(&mut secondary, &update),
            ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                unit_type: 0,
                unit_id: 1,
                position,
            }]))
        );
        // The observer has seen the commit. Neither socket has another update.
        expect_character_pong(&mut primary);
        expect_character_pong(&mut secondary);
    }

    let strike = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        stand: false,
        target: CastTarget::Unit {
            unit_type: 1,
            unit_id: TARGET,
        },
    })
    .encode();
    assert_eq!(strike, [0x06, 1, 0, 0, 0, 37, 0, 0, 0]);
    primary.write_all(&strike).unwrap();
    let defeat = ServerMessage::NpcState(s2c::NpcState {
        unit_id: TARGET,
        message: 9,
        x: 88,
        y: 117,
        life: 40,
        hit_class: 0,
    });
    let ground = ServerMessage::ItemWorld(s2c::ItemWorld {
        action: 0,
        component: COMPONENT,
        item_id: LOOT,
        bits: GROUND[8..].to_vec(),
    });
    for peer in [&mut primary, &mut secondary] {
        assert_eq!(receive(peer), defeat);
        assert_eq!(expect_wire(peer, &GROUND), ground);
    }
    let pickup = ClientMessage::PickupItem(c2s::PickupItem {
        unit_type: 4,
        unit_id: LOOT,
        to_cursor: 0,
    })
    .encode();
    assert_eq!(
        pickup,
        [0x16, 4, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0, 0, 0, 0]
    );
    secondary.write_all(&pickup).unwrap();
    expect_stored(&mut secondary, LOOT, CLAIM_BITS, [2, 1]);
    assert_eq!(
        expect_wire(&mut primary, &REMOVE),
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 4,
            unit_id: LOOT
        })
    );
    primary.write_all(&pickup).unwrap(); // The stale pickup must not change ownership.
    expect_character_pong(&mut primary);
    expect_character_pong(&mut primary);
    expect_character_pong(&mut secondary);
    assert!(!winner_out.exists(), "pickup published before EndGame");

    let before = SystemTime::now();
    leave(&mut secondary);
    let snapshot = fs::read(&winner_out).expect("winner snapshot unavailable after EndGame EOF");
    let winner = SaveHeader::parse(&snapshot).unwrap();
    assert_eq!(winner.name, secondary_character.name.as_bytes());
    assert_eq!(winner.class_id, secondary_character.class_id);
    let mut expected = secondary_bytes.clone();
    expected[items + 2..items + 4].copy_from_slice(&2_u16.to_le_bytes());
    let corpse = items + 4 + PRIOR_RECORD.len();
    expected.splice(corpse..corpse, CLAIM_RECORD.iter().copied());
    finalize_character_save(&mut expected);
    assert_terminal_snapshot(&snapshot, &expected, &[], before, SystemTime::now());
    expect_departure(&mut primary, 2);
    expect_character_pong(&mut primary);

    // The live host still admits the original profile and its one original root.
    let mut secondary = join_secondary(address, false, 2, None);
    expect_neighbors(&mut primary, &mut secondary);
    expect_character_pong(&mut primary);
    expect_character_pong(&mut secondary);
    leave(&mut secondary);
    expect_departure(&mut primary, 2);
    assert_eq!(fs::read(&winner_out).unwrap(), snapshot);
    leave(&mut primary);
    writer.finish();
    assert_eq!(
        fs::read(&winner_out).unwrap(),
        snapshot,
        "the nonowner's EndGame changed the winner's snapshot"
    );
    assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
    assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);

    let mut archives = LegacyArchives::open(data.path(), true).unwrap();
    let [stat_cost, types, weapons, armor, misc] =
        ["itemstatcost", "itemtypes", "weapons", "armor", "misc"].map(|name| {
            let path = format!(r"data\global\excel\{name}.txt");
            Table::parse(name, &archives.read(&path).unwrap().unwrap().bytes)
        });
    drop(archives);
    let tables = ItemSaveTables::from_tables(&stat_cost, &types, &weapons, &armor, &misc).unwrap();
    let saved = d2_save::item_save::read_validated_player_items(&snapshot, items, &tables).unwrap();
    assert_eq!(saved.records.len(), 2);
    // Every item record written to disk carries the saved flag.
    let saved_flags = F_COMPACT | F_IDENTIFIED | F_JUSTSAVED;
    let prior_record = make_save_file_rules::disk_record(PRIOR_RECORD);
    for (record, (bytes, cell, flags)) in saved.records.iter().zip([
        (prior_record.as_slice(), [0, 0], saved_flags),
        (CLAIM_RECORD, [2, 1], saved_flags),
    ]) {
        assert_eq!(record.parent, None);
        assert_eq!(&snapshot[record.bytes.clone()], bytes);
        let item = &record.item;
        assert_eq!(item.flags, flags);
        assert_eq!((item.format, item.mode, item.page), (101, MODE_STORED, 1));
        assert_eq!([item.x, item.y], cell);
        assert_eq!(item.code, *b"xqz ");
    }
    assert_eq!(&snapshot[saved.corpse.start..], &secondary_bytes[corpse..]);

    // A cold paired host uses the snapshot as the winning seat's input. The
    // raw acquisition and Huffman restart exercise both transports in two launches.
    let (reader, address) = Host::spawn(prepared_four_room_pair_command(
        data.path(),
        [&primary_save, &winner_out],
        true,
        2,
        90,
    ));
    let mut primary = join_primary(address, true);
    let mut secondary = join_secondary(address, true, 1, Some(2));
    expect_neighbors(&mut primary, &mut secondary);
    expect_character_pong(&mut secondary);
    expect_character_pong(&mut primary);
    assert_quiet(
        &mut primary,
        "the winner's cold replay reached the nonowner",
    );
    leave(&mut secondary);
    expect_departure(&mut primary, 2);
    leave(&mut primary);
    reader.finish();
    assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
    assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
    assert_eq!(fs::read(&winner_out).unwrap(), snapshot);
}

#[test]
fn paired_prepared_characters_place_and_readmit_independently() {
    use d2_gs::movement::UnitUpdate;

    // The graceful leave's 0x5A type 3 names the configured account, or none.
    let graceful_leave_event = |account: &[u8]| {
        let mut event = [0; 40];
        event[..3].copy_from_slice(&[0x5a, 3, 4]);
        event[8..17].copy_from_slice(b"RoomAlpha");
        event[24..24 + account.len()].copy_from_slice(account);
        event
    };

    let data = authored_four_room_character_archives();
    // The fixture uses admitted stat 12 levels for roster and relation packets.
    authored_room::write_archive(
        data.path().join("d2exp.mpq"),
        &[(
            r"data\global\excel\itemstatcost.txt",
            b"ID\tStat\tCSvBits\tCSvParam\tCSvSigned\tSave Bits\tfMin\top\top stat1\top stat2\top stat3\tSend Bits\tSend Param Bits\tSigned\n\
              12\tlevel\t7\t0\t0\t0\t0\t0\t\t\t\t8\t0\t0\n\
              172\talignment\t0\t0\t0\t0\t0\t0\t\t\t\t2\t0\t0\n",
        )],
    );
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "RoomAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "RoomBeta",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let save_with_roster_level = |character: CharacterFixture, level| {
        let mut bytes = character.realm_save(1);
        let empty_stats = b"gf\xff\x01";
        let stats_end = STATS_OFFSET + empty_stats.len();
        assert_eq!(&bytes[STATS_OFFSET..stats_end], empty_stats);
        let stats = [CharStat {
            id: 12,
            param: 0,
            value: level,
        }];
        let encoded = encode_stats(&stats, |id| (id == 12).then_some((7, 0))).unwrap();
        bytes.splice(STATS_OFFSET..stats_end, encoded);
        finalize_character_save(&mut bytes);
        bytes
    };
    let primary_bytes = save_with_roster_level(primary_character, 37);
    let secondary_bytes = save_with_roster_level(secondary_character, 18);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    let player_joined = |character: CharacterFixture, unit_id, level| {
        let mut name = vec![0; 16];
        name[..character.name.len()].copy_from_slice(character.name.as_bytes());
        ServerMessage::PlayerJoined(s2c::PlayerJoined {
            unit_id,
            class_id: character.class_id,
            name,
            level,
            party_id: u16::MAX,
            zero_1c: 0,
            party_flags: 0,
            guild_flags: 0,
            guild_tag: vec![0, 0],
        })
    };
    let primary_joined = player_joined(primary_character, 1, 37);
    let secondary_joined = player_joined(secondary_character, 2, 18);
    let party = |player_id| {
        ServerMessage::AssignParty(s2c::AssignParty {
            player_id,
            party_id: u16::MAX,
        })
    };
    let neutral =
        |unit_id| ServerMessage::PlayerRelation(s2c::PlayerRelation { unit_id, party: 0 });
    let relation = |player_id, other_id, flags| {
        ServerMessage::RelationUpdate(s2c::RelationUpdate {
            player_id,
            other_id,
            flags,
        })
    };
    let party_info = |unit_id, level, flags| {
        ServerMessage::PartyInfo(s2c::PartyInfo {
            unit_id,
            party_id: u16::MAX,
            level,
            flags,
            party_flags: 0,
        })
    };
    let expect_foreign_level = |peer: &mut Inbound<TcpStream>, unit_id, value| {
        assert_eq!(
            receive(peer),
            ServerMessage::UnitStat(s2c::UnitStat {
                unit_id,
                stat: 0x0c,
                value,
            })
        );
    };
    let enable_relation = |peer: &mut Inbound<TcpStream>, relation, target: u8| {
        let request = ClientMessage::SquelchHostile(c2s::SquelchHostile {
            relation,
            toggle: 1,
            player_id: u32::from(target),
        })
        .encode();
        assert_eq!(request, [0x5d, relation, 1, target, 0, 0, 0]);
        peer.write_all(&request).unwrap();
    };

    let unit_removed = |unit_id| {
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 0,
            unit_id,
        })
    };
    let motion = |unit_id, x| {
        ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
            unit_type: 0,
            unit_id,
            position: Position { x, y: 117 },
        }]))
    };
    let walk = |peer: &mut Inbound<TcpStream>, x| {
        peer.write_all(&ClientMessage::Move(MoveCommand::Walk(Position { x, y: 117 })).encode())
            .unwrap();
    };

    let expect_join_announcement = |peer: &mut Inbound<TcpStream>, name: &str, account: &[u8]| {
        let mut expected = [0; 40];
        expected[..3].copy_from_slice(&[0x5a, 2, 4]);
        expected[8..8 + name.len()].copy_from_slice(name.as_bytes());
        expected[24..24 + account.len()].copy_from_slice(account);
        let mut wire = [0; 40];
        peer.read_exact(&mut wire).unwrap();
        assert_eq!(wire, expected);
    };
    for (huffman, graceful_events) in [(false, false), (true, false), (false, true)] {
        let (primary_account, secondary_account): (&[u8], &[u8]) = if graceful_events {
            (b"AcctAlpha", b"AcctBeta")
        } else {
            (b"", b"")
        };
        let mut command = prepared_four_room_pair_command(
            data.path(),
            [&primary_save, &secondary_save],
            huffman,
            3,
            90,
        );
        if graceful_events {
            command.args(["--prepared-event-accounts", "AcctAlpha", "AcctBeta"]);
        }
        let (host, address) = Host::spawn(command);
        let mut primary = ready_saved_character(address, huffman, false, primary_character);
        let mut secondary = ready_saved_character(address, huffman, false, secondary_character);
        send_join_act(&mut primary);
        assert_prepared_pair_ready(
            &mut primary,
            primary_character,
            1,
            [89, 117],
            &[17, 18],
            huffman,
        );
        assert_eq!(receive(&mut primary), primary_joined);
        assert_eq!(receive(&mut primary), party(1));
        expect_join_announcement(&mut primary, primary_character.name, primary_account);
        // Beta is connected and configured to enter Alpha's view, but is not ready.
        expect_character_pong(&mut primary);

        send_join_act(&mut secondary);
        assert_prepared_pair_ready(
            &mut secondary,
            secondary_character,
            2,
            [90, 117],
            &[17, 18, 19],
            huffman,
        );
        assert_prepared_foreign_player(&mut primary, secondary_character, 2, [90, 117]);
        assert_eq!(receive(&mut primary), party_info(2, 18, 0));
        expect_foreign_level(&mut primary, 2, 18);
        assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);
        assert_eq!(receive(&mut secondary), party_info(1, 37, 0));
        expect_foreign_level(&mut secondary, 1, 37);
        assert_eq!(receive(&mut primary), secondary_joined);
        assert_eq!(receive(&mut primary), neutral(2));
        for expected in [
            primary_joined.clone(),
            secondary_joined.clone(),
            party(1),
            neutral(1),
            relation(1, 2, 0),
            party(2),
            relation(2, 1, 0),
        ] {
            assert_eq!(receive(&mut secondary), expected);
        }
        expect_join_announcement(&mut primary, secondary_character.name, secondary_account);
        expect_join_announcement(&mut secondary, secondary_character.name, secondary_account);
        assert_catalogue(&mut secondary, CHARACTER_GAME, 2);

        // Both directed observations come from the normal ready-peer transport.
        enable_relation(&mut primary, 3, 2);
        for peer in [&mut primary, &mut secondary] {
            assert_eq!(receive(peer), relation(1, 2, 4));
        }
        assert_eq!(receive(&mut primary), party_info(2, 18, 4));
        assert_eq!(receive(&mut secondary), party_info(1, 37, 0));

        enable_relation(&mut secondary, 2, 1);
        for peer in [&mut primary, &mut secondary] {
            assert_eq!(receive(peer), relation(2, 1, 2));
        }
        assert_eq!(receive(&mut primary), party_info(2, 18, 4));
        assert_eq!(receive(&mut secondary), party_info(1, 37, 2));

        // RoomBeta starts adjacent to RoomAlpha. Crossing into the third room
        // removes both foreign players; reaching the fourth has its own delta.
        walk(&mut secondary, 100);
        for x in 91..=94 {
            assert_eq!(receive(&mut primary), motion(2, x));
        }
        assert_eq!(receive(&mut primary), unit_removed(2));
        for message in [
            prepared_pair_room_add(20),
            unit_removed(1),
            prepared_pair_room_remove(17),
            prepared_pair_room_remove(18),
        ] {
            assert_eq!(receive(&mut secondary), message);
        }

        // Reading the fourth room's delta proves the outward walk finished.
        // On return the next packet on Alpha's stream must be Beta's fresh
        // assignment. Any movement published while hidden would precede it.
        walk(&mut secondary, 94);
        assert_eq!(receive(&mut secondary), prepared_pair_room_add(18));
        assert_eq!(receive(&mut secondary), prepared_pair_room_add(17));
        assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);
        assert_eq!(receive(&mut secondary), party_info(1, 37, 2));
        expect_foreign_level(&mut secondary, 1, 37);
        assert_eq!(receive(&mut secondary), prepared_pair_room_remove(20));
        assert_prepared_foreign_player(&mut primary, secondary_character, 2, [94, 117]);
        assert_eq!(receive(&mut primary), party_info(2, 18, 4));
        expect_foreign_level(&mut primary, 2, 18);

        walk(&mut secondary, 93);
        assert_eq!(receive(&mut primary), motion(2, 93));
        walk(&mut primary, 88);
        assert_eq!(receive(&mut secondary), motion(1, 88));
        expect_character_pong(&mut primary);
        expect_character_pong(&mut secondary);

        leave_character(&mut primary);
        assert_eq!(receive(&mut secondary), unit_removed(1));
        let mut wire = [0; 45];
        secondary.read_exact(&mut wire).unwrap();
        assert_eq!(wire[..5], [0x5c, 1, 0, 0, 0]);
        assert_eq!(wire[5..], graceful_leave_event(primary_account));
        wait_for_other_character_to_retire(&mut secondary);
        expect_character_pong(&mut secondary);

        let mut primary = ready_saved_character(address, huffman, false, primary_character);
        send_join_act(&mut primary);
        assert_prepared_pair_ready(
            &mut primary,
            primary_character,
            1,
            [89, 117],
            &[17, 18],
            huffman,
        );
        assert_prepared_foreign_player(&mut primary, secondary_character, 2, [93, 117]);
        assert_eq!(receive(&mut primary), party_info(2, 18, 0));
        expect_foreign_level(&mut primary, 2, 18);
        assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);
        assert_eq!(receive(&mut secondary), party_info(1, 37, 0));
        expect_foreign_level(&mut secondary, 1, 37);
        for expected in [
            secondary_joined.clone(),
            primary_joined.clone(),
            party(1),
            party(2),
            neutral(2),
            relation(2, 1, 0),
        ] {
            assert_eq!(receive(&mut primary), expected);
        }
        assert_eq!(receive(&mut secondary), primary_joined);
        assert_eq!(receive(&mut secondary), neutral(1));
        expect_join_announcement(&mut primary, primary_character.name, primary_account);
        expect_join_announcement(&mut secondary, primary_character.name, primary_account);
        assert_catalogue(&mut primary, CHARACTER_GAME, 2);
        expect_character_pong(&mut secondary);
        if graceful_events {
            primary.get_mut().shutdown(std::net::Shutdown::Write).unwrap();
            assert_eq!(primary.read(&mut [0]).unwrap(), 0);
            // A lost connection's type 0 event names the character and no account, even with
            // accounts configured, ahead of the cleanup's removal and 0x5C.
            let mut event = [0; 40];
            secondary.read_exact(&mut event).unwrap();
            let mut expected = graceful_leave_event(b"");
            expected[1] = 0;
            assert_eq!(event, expected);
        } else {
            leave_character(&mut primary);
        }
        assert_eq!(receive(&mut secondary), unit_removed(1));
        assert_eq!(
            receive(&mut secondary),
            ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: 1 })
        );
        if graceful_events {
            // The FIN retires the roster row; no event follows the 0x5C. The next replies are Pongs.
            expect_character_pong(&mut secondary);
            expect_character_pong(&mut secondary);
        } else {
            let mut event = [0; 40];
            secondary.read_exact(&mut event).unwrap();
            assert_eq!(event, graceful_leave_event(b""));
        }
        leave_character(&mut secondary);
        host.finish();
        assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
        assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}

fn authored_four_room_character_archives() -> tempfile::TempDir {
    const WIDTH: usize = 4;
    // Four original floor cells in a row. The collision fixture blocks each
    // top-left subtile at y=115, leaving the full route at y=117 clear.
    let mut ds1 = vec![0; 12 + 5 * WIDTH * 4];
    ds1[4..8].copy_from_slice(&((WIDTH - 1) as u32).to_le_bytes());
    for cell in ds1[12 + WIDTH * 4..12 + 2 * WIDTH * 4].chunks_exact_mut(4) {
        cell.copy_from_slice(&0x0050_0002_u32.to_le_bytes());
    }
    authored_room::authored_character_archives_with_ds1(&ds1)
}

fn prepared_four_room_pair_command(
    data: &Path,
    [primary, secondary]: [&Path; 2],
    huffman: bool,
    sessions: usize,
    secondary_x: u16,
) -> Command {
    let mut command = Host::character_pair_command(data, primary, secondary, huffman, sessions);
    command
        .arg("--prepared-room")
        .args(["4", "0", "0", "4", "1", "17", "23", "89", "117", "128"])
        .arg("--prepared-peer-entry")
        .arg(secondary_x.to_string())
        .arg("117")
        .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"]);
    for x in ["0", "1", "2", "3"] {
        command.args(["--prepared-room-rect", x, "0", "1", "1"]);
    }
    command
}

fn assert_prepared_pair_ready(
    peer: &mut Inbound<impl Read>,
    character: CharacterFixture,
    unit_id: u32,
    entry: [u16; 2],
    rooms: &[u16],
    huffman: bool,
) {
    assert_prepared_pair_ready_with_timer(
        peer,
        character,
        unit_id,
        entry,
        rooms,
        huffman,
        s2c::ActTimer {
            index: 3,
            ticks: 61,
            eclipse: 1,
        },
    );
}

fn assert_prepared_pair_ready_with_timer(
    peer: &mut Inbound<impl Read>,
    character: CharacterFixture,
    unit_id: u32,
    entry: [u16; 2],
    rooms: &[u16],
    huffman: bool,
    timer: s2c::ActTimer,
) {
    assert_character_bootstrap_with_portal_flags(peer, character, unit_id, &[], 0);
    assert_eq!(peer.is_compressed(), huffman);
    assert_prepared_pair_placement(peer, unit_id, entry, rooms, timer);
}

fn assert_prepared_pair_placement(
    peer: &mut Inbound<impl Read>,
    unit_id: u32,
    [x, y]: [u16; 2],
    rooms: &[u16],
    timer: s2c::ActTimer,
) {
    let in_bootstrap = peer.frames();
    assert_eq!(
        receive(peer),
        ServerMessage::LoadAct(s2c::LoadAct {
            act: 0,
            game_seed: 0x8123_4567,
            town_area: 1,
            object_seed: 0xfedc_ba98,
        })
    );
    assert_eq!(receive(peer), ServerMessage::ActTimer(timer));
    for &room in rooms {
        assert_eq!(receive(peer), prepared_pair_room_add(room));
    }
    assert_eq!(
        receive(peer),
        ServerMessage::Reassign(s2c::Reassign {
            unit_type: 0,
            unit_id,
            x,
            y,
            reassign: 1,
        })
    );
    assert_eq!(peer.frames(), in_bootstrap);
    expect_load_complete_unframed(peer);
    assert_eq!(
        peer.frames() - in_bootstrap,
        usize::from(peer.is_compressed())
    );
}

fn assert_prepared_foreign_player(
    peer: &mut Inbound<impl Read>,
    character: CharacterFixture,
    unit_id: u32,
    [x, y]: [u16; 2],
) {
    let mut name = vec![0; 16];
    name[..character.name.len()].copy_from_slice(character.name.as_bytes());
    assert_eq!(
        receive(peer),
        ServerMessage::CreatePlayer(s2c::CreatePlayer {
            unit_id,
            class_id: character.class_id,
            name,
            x,
            y,
        })
    );
}

fn prepared_pair_room_add(x: u16) -> ServerMessage {
    ServerMessage::RoomAdd(s2c::RoomAdd { x, y: 23, area: 1 })
}

fn prepared_pair_room_remove(x: u16) -> ServerMessage {
    ServerMessage::RoomRemove(s2c::RoomRemove { x, y: 23, area: 1 })
}

#[test]
fn paired_prepared_executable_transitions_act_timer_while_owner_is_idle() {
    const CURRENT_TIMER: [u8; 10] = [0x53, 4, 0, 0, 0, 2, 1, 0, 0, 0];
    const PRIMARY_ENTRY: [u16; 2] = [89, 117];
    const SECONDARY_ENTRY: [u16; 2] = [100, 117];

    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "ActClockAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "ActClockBeta",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let secondary_bytes = secondary_character.realm_save(1);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    for huffman in [false, true] {
        let mut command = prepared_four_room_pair_command(
            data.path(),
            [&primary_save, &secondary_save],
            huffman,
            2,
            SECONDARY_ENTRY[0],
        );
        command.args(["--prepared-act-transition", "1", "4", "258", "0"]);
        let (host, address) = Host::spawn(command);

        // Only the primary sends JoinAct before the transition.
        let mut secondary = ready_saved_character(address, huffman, false, secondary_character);
        let mut primary = ready_saved_character(address, huffman, false, primary_character);
        send_join_act(&mut primary);
        assert_prepared_pair_ready(
            &mut primary,
            primary_character,
            1,
            PRIMARY_ENTRY,
            &[17, 18],
            huffman,
        );
        // No post-JoinAct client input precedes the timer update.
        let mut timer = [0; CURRENT_TIMER.len()];
        primary.read_exact(&mut timer).unwrap();
        assert_eq!(timer, CURRENT_TIMER);

        // Fence the joining socket before permitting its late bootstrap.
        expect_character_pong(&mut secondary);
        expect_character_pong(&mut secondary);
        send_join_act(&mut secondary);
        assert_prepared_pair_ready_with_timer(
            &mut secondary,
            secondary_character,
            2,
            SECONDARY_ENTRY,
            &[19, 20],
            huffman,
            s2c::ActTimer {
                index: 4,
                ticks: 258,
                eclipse: 0,
            },
        );
        for peer in [&mut primary, &mut secondary] {
            expect_character_pong(peer);
            expect_character_pong(peer);
        }

        leave_character(&mut secondary);
        leave_character(&mut primary);
        host.finish();
        assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
        assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}

#[test]
fn paired_seeded_single_room_moves_across_authored_weighted_floors() {
    use d2_gs::movement::UnitUpdate;

    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("probe.d2s");
    let observer_save = directory.path().join("observer.d2s");
    let primary_character = CharacterFixture {
        name: "FloorProbe",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let observer_character = CharacterFixture {
        name: "FloorWatch",
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let observer_bytes = observer_character.realm_save(1);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&observer_save, &observer_bytes).unwrap();

    let walk = |peer: &mut Inbound<TcpStream>, [x, y]: [u16; 2]| {
        peer.write_all(&ClientMessage::Move(MoveCommand::Walk(Position { x, y })).encode())
            .unwrap();
    };
    let expect_step = |observer: &mut Inbound<TcpStream>, [x, y]: [u16; 2]| {
        assert_eq!(
            receive(observer),
            ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                unit_type: 0,
                unit_id: 1,
                position: Position { x, y },
            }]))
        );
    };
    let probe =
        |primary: &mut Inbound<TcpStream>, observer: &mut Inbound<TcpStream>, from_x, clear| {
            walk(primary, [from_x + 1, 120]);
            let x = if clear {
                expect_step(observer, [from_x + 1, 120]);
                from_x + 1
            } else {
                expect_character_pong(primary);
                expect_character_pong(primary);
                from_x
            };
            // The control step confirms the exact X left by the preceding probe.
            walk(primary, [x, 121]);
            expect_step(observer, [x, 121]);
            x
        };

    for (files, first_clear) in [(0, true), (1, false)] {
        let data = authored_room::authored_weighted_floor_archives(files);
        let mut command =
            Host::character_pair_command(data.path(), &primary_save, &observer_save, false, 2);
        command
            .args([
                "--prepared-room",
                "seeded",
                "2",
                "0",
                "0",
                "5",
                "3",
                "17",
                "23",
                "89",
                "120",
                "128",
            ])
            .args(["--prepared-peer-entry", "86", "116"])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"]);
        let (host, address) = Host::spawn(command);
        let join = |character, unit_id, entry| {
            let mut peer = ready_saved_character(address, false, false, character);
            send_join_act(&mut peer);
            assert_prepared_pair_ready(&mut peer, character, unit_id, entry, &[17], false);
            peer
        };
        let mut observer = join(observer_character, 2, [86, 116]);
        expect_character_pong(&mut observer);
        let mut primary = join(primary_character, 1, [89, 120]);
        assert_prepared_foreign_player(&mut primary, observer_character, 2, [86, 116]);
        assert_prepared_foreign_player(&mut observer, primary_character, 1, [89, 120]);

        // Files=0 and Files=1 give first-cell ranks 2 and 0. The singleton
        // consumes the intervening draw, making the later ranks 1 and 2.
        let x = probe(&mut primary, &mut observer, 89, first_clear);
        walk(&mut primary, [99, 121]);
        for x in x + 1..=99 {
            expect_step(&mut observer, [x, 121]);
        }
        walk(&mut primary, [99, 120]);
        expect_step(&mut observer, [99, 120]);
        probe(&mut primary, &mut observer, 99, !first_clear);

        leave_character(&mut primary);
        assert_eq!(
            receive(&mut observer),
            ServerMessage::RemoveUnit(s2c::RemoveUnit {
                unit_type: 0,
                unit_id: 1
            })
        );
        leave_character(&mut observer);
        host.finish();
        assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
        assert_eq!(fs::read(&observer_save).unwrap(), observer_bytes);
    }
}

#[test]
fn paired_prepared_executable_routes_scheduled_target_by_visibility() {
    const ACTOR_ID: u32 = 0x1122_3344;
    const ACTOR_CLASS: u16 = 0x1234;
    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "TimerAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "TimerBeta",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let secondary_bytes = secondary_character.realm_save(1);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    let actor = ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: ACTOR_ID,
        class_id: ACTOR_CLASS,
        x: 88,
        y: 117,
        life: 128,
        bits: vec![1],
    });
    let actor_withdrawal = ServerMessage::RemoveUnit(s2c::RemoveUnit {
        unit_type: 1,
        unit_id: ACTOR_ID,
    });
    let player_removed = |unit_id| {
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 0,
            unit_id,
        })
    };
    let life = |value| ServerMessage::StatWord(s2c::StatWord { stat: 6, value });
    let walk = |peer: &mut Inbound<TcpStream>, x| {
        let request = ClientMessage::Move(MoveCommand::Walk(Position { x, y: 117 }));
        peer.write_all(&request.encode()).unwrap();
    };

    for huffman in [false, true] {
        let mut command = prepared_four_room_pair_command(
            data.path(),
            [&primary_save, &secondary_save],
            huffman,
            4,
            94,
        );
        // Each 64-frame window allows a separate observer transition. Seed 0
        // gives Q8 damage 256, 256, then 512 on the three due frames.
        command
            .args([
                "--prepared-encounter",
                "88",
                "117",
                "4",
                "1024",
                "64",
                "64",
                "1",
                "0",
            ])
            .arg("--prepared-target")
            .arg(ACTOR_ID.to_string())
            .arg(ACTOR_CLASS.to_string())
            .args(["4", "1", "3"]);
        let (host, address) = Host::spawn(command);
        let join = |character, unit_id, entry, rooms: &[u16]| {
            let mut peer = ready_saved_character(address, huffman, false, character);
            send_join_act(&mut peer);
            assert_prepared_pair_ready(&mut peer, character, unit_id, entry, rooms, huffman);
            peer
        };
        let join_primary = || join(primary_character, 1, [89, 117], &[17, 18]);
        let join_secondary = || join(secondary_character, 2, [94, 117], &[17, 18, 19]);
        let expect_primary = |peer: &mut Inbound<TcpStream>| {
            assert_prepared_foreign_player(peer, primary_character, 1, [89, 117]);
        };
        let expect_secondary = |peer: &mut Inbound<TcpStream>| {
            assert_prepared_foreign_player(peer, secondary_character, 2, [94, 117]);
        };

        // The secondary gets a normal Pong before primary admission. Once
        // the primary is ready, the sibling assignment precedes the actor.
        let mut secondary = join_secondary();
        expect_character_pong(&mut secondary);
        let mut primary = join_primary();
        expect_secondary(&mut primary);
        assert_eq!(receive(&mut primary), actor);
        assert_eq!(receive(&mut primary), life(1024));
        expect_primary(&mut secondary);
        assert_eq!(receive(&mut secondary), actor);

        walk(&mut secondary, 95);
        assert_eq!(receive(&mut primary), player_removed(2));
        for message in [
            prepared_pair_room_add(20),
            player_removed(1),
            actor_withdrawal.clone(),
            prepared_pair_room_remove(17),
        ] {
            assert_eq!(receive(&mut secondary), message);
        }

        // First due frame: the hidden peer's next exact Pong follows its
        // withdrawal, without any actor change or private life in between.
        assert_eq!(receive(&mut primary), life(768));
        expect_character_pong(&mut secondary);
        walk(&mut secondary, 94);
        expect_secondary(&mut primary);
        assert_eq!(receive(&mut secondary), prepared_pair_room_add(17));
        expect_primary(&mut secondary);
        assert_eq!(receive(&mut secondary), actor);
        assert_eq!(receive(&mut secondary), prepared_pair_room_remove(20));

        leave_character(&mut secondary);
        assert_eq!(receive(&mut primary), player_removed(2));
        // Second due frame: the previous visible observer has reached EOF.
        assert_eq!(receive(&mut primary), life(512));
        wait_for_other_character_to_retire(&mut primary);

        let mut secondary = join_secondary();
        expect_secondary(&mut primary);
        expect_primary(&mut secondary);
        assert_eq!(receive(&mut secondary), actor);

        // Third due frame: the current observer gets one withdrawal. Only
        // the bound primary receives the zero-life packet before withdrawal.
        assert_eq!(
            receive(&mut primary),
            ServerMessage::StatByte(s2c::StatByte { stat: 6, value: 0 })
        );
        assert_eq!(receive(&mut primary), actor_withdrawal);
        assert_eq!(receive(&mut secondary), actor_withdrawal);
        expect_character_pong(&mut primary);
        expect_character_pong(&mut secondary);

        leave_character(&mut primary);
        assert_eq!(receive(&mut secondary), player_removed(1));
        wait_for_other_character_to_retire(&mut secondary);
        let mut primary = join_primary();
        expect_secondary(&mut primary);
        expect_primary(&mut secondary);
        // A fresh primary generation does not rebind the exhausted actor.
        expect_character_pong(&mut primary);
        expect_character_pong(&mut secondary);
        leave_character(&mut primary);
        assert_eq!(receive(&mut secondary), player_removed(1));
        leave_character(&mut secondary);
        host.finish();
        assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
        assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}

#[path = "support/authored_actor_idle.rs"]
mod authored_actor_idle;

#[test]
fn paired_prepared_executable_emits_timed_actor_step_without_input() {
    const ACTOR_ID: u32 = 37;
    const ACTOR_CLASS: u16 = 2;
    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "StepAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "StepBeta",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let secondary_bytes = secondary_character.realm_save(1);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    let mut command = prepared_four_room_pair_command(
        data.path(),
        [&primary_save, &secondary_save],
        false,
        2,
        94,
    );
    command
        .args(["--prepared-encounter", "88", "117", "4", "1024", "4096", "64", "1", "0"])
        .arg("--prepared-target")
        .arg(ACTOR_ID.to_string())
        .arg(ACTOR_CLASS.to_string())
        .args(["4", "1", "3"])
        .args(["--prepared-actor-step", "16", "88", "118"])
        .args([
            "--prepared-actor-cue",
            "24",
            "4660",
            "7",
            "95",
            "118",
            "287454020",
            "3",
        ]);
    let (host, address) = Host::spawn(command);
    let join = |character, unit_id, entry, rooms: &[u16]| {
        let mut peer = ready_saved_character(address, false, false, character);
        send_join_act(&mut peer);
        assert_prepared_pair_ready(&mut peer, character, unit_id, entry, rooms, false);
        peer
    };

    // Ready the observer before the primary joins and starts the actor timer.
    let mut secondary = join(secondary_character, 2, [94, 117], &[17, 18, 19]);
    expect_character_pong(&mut secondary);
    let mut primary = join(primary_character, 1, [89, 117], &[17, 18]);
    let actor = ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: ACTOR_ID,
        class_id: ACTOR_CLASS,
        x: 88,
        y: 117,
        life: 128,
        bits: vec![1],
    });
    assert_prepared_foreign_player(&mut primary, secondary_character, 2, [94, 117]);
    assert_eq!(receive(&mut primary), actor);
    assert_eq!(
        receive(&mut primary),
        ServerMessage::StatWord(s2c::StatWord { stat: 6, value: 1024 })
    );
    assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);
    assert_eq!(receive(&mut secondary), actor);
    // Only the secondary sees the marker in room 19.
    let mut marker = [0; 14];
    secondary.read_exact(&mut marker).unwrap();
    assert_eq!(
        marker,
        [0xac, 0x44, 0x33, 0x22, 0x11, 3, 0, 0x5f, 0, 0x76, 0, 0x80, 14, 1]
    );

    let step = [0x67, 0x25, 0, 0, 0, 1, 0x58, 0, 0x76, 0, 1, 0, 7, 75, 0, 5];
    for peer in [&mut primary, &mut secondary] {
        let mut wire = [0; 16];
        peer.read_exact(&mut wire).unwrap();
        assert_eq!(wire, step);
    }

    let mut point_cue = [0; 17];
    primary.read_exact(&mut point_cue).unwrap();
    assert_eq!(
        point_cue,
        [0x9a, 1, 0x25, 0, 0, 0, 0x34, 0x12, 0, 0, 7, 0x5f, 0, 0x76, 0, 0, 0]
    );
    let mut target_cue = [0; 16];
    secondary.read_exact(&mut target_cue).unwrap();
    assert_eq!(
        target_cue,
        [0x99, 1, 0x25, 0, 0, 0, 0x34, 0x12, 7, 1, 0x44, 0x33, 0x22, 0x11, 0, 0]
    );
    expect_character_pong(&mut primary);
    expect_character_pong(&mut secondary);

    leave_character(&mut secondary);
    assert_eq!(
        receive(&mut primary),
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 0,
            unit_id: 2,
        })
    );
    leave_character(&mut primary);
    host.finish();
    assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
    assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[test]
fn paired_prepared_executable_admits_authored_room_resident() {
    const RESIDENT_ID: u32 = 0x1122_3344;
    const RESIDENT_CLASS: u16 = 0x1234;
    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "ResidentAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "ResidentBeta",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let secondary_bytes = secondary_character.realm_save(1);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    let resident = ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: RESIDENT_ID,
        class_id: RESIDENT_CLASS,
        x: 88,
        y: 117,
        life: 128,
        bits: vec![1],
    });
    let mut command = prepared_four_room_pair_command(
        data.path(),
        [&primary_save, &secondary_save],
        false,
        2,
        95,
    );
    // The hosted clock test owns the deadline assertions.
    command.args([
        "--prepared-encounter",
        "resident",
        "88",
        "117",
        "287454020",
        "4660",
        "4096",
    ]);
    let (host, address) = Host::spawn(command);
    let mut primary = ready_saved_character(address, false, false, primary_character);
    send_join_act(&mut primary);
    assert_prepared_pair_ready(
        &mut primary,
        primary_character,
        1,
        [89, 117],
        &[17, 18],
        false,
    );
    assert_eq!(receive(&mut primary), resident);

    let mut secondary = ready_saved_character(address, false, false, secondary_character);
    send_join_act(&mut secondary);
    assert_prepared_pair_ready(
        &mut secondary,
        secondary_character,
        2,
        [95, 117],
        &[18, 19, 20],
        false,
    );
    expect_character_pong(&mut secondary);
    secondary
        .write_all(&ClientMessage::Move(MoveCommand::Walk(Position { x: 94, y: 117 })).encode())
        .unwrap();
    assert_eq!(receive(&mut secondary), prepared_pair_room_add(17));
    assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);
    assert_eq!(receive(&mut secondary), resident);
    assert_eq!(receive(&mut secondary), prepared_pair_room_remove(20));
    assert_prepared_foreign_player(&mut primary, secondary_character, 2, [94, 117]);
    expect_character_pong(&mut primary);
    expect_character_pong(&mut secondary);

    let walk_to_resident = [0x02, 0x01, 0, 0, 0, 0x44, 0x33, 0x22, 0x11];
    secondary.write_all(&walk_to_resident).unwrap();
    let mut walk_start = [0; 16];
    primary.read_exact(&mut walk_start).unwrap();
    assert_eq!(
        walk_start,
        [
            0x10, 0, 2, 0, 0, 0, 0, 1, 0x44, 0x33, 0x22, 0x11, 0x5d, 0, 0x75, 0
        ],
    );
    for x in (89_u8..94).rev() {
        let mut update = [0; 22];
        primary.read_exact(&mut update).unwrap();
        // 0x16 carries one player 2 position and a zero-filled padding record.
        let mut expected = [0; 22];
        expected[..13].copy_from_slice(&[0x16, 22, 0, 1, 0, 2, 0, 0, 0, x, 0, 117, 0]);
        assert_eq!(update, expected, "resident approach at x={x}");
    }
    assert_eq!(receive(&mut secondary), prepared_pair_room_remove(19));
    expect_character_pong(&mut secondary);

    leave_character(&mut secondary);
    assert_eq!(
        receive(&mut primary),
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 0,
            unit_id: 2,
        })
    );
    expect_character_pong(&mut primary);
    leave_character(&mut primary);
    host.finish();
    assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
    assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[path = "support/authored_resident_idle.rs"]
mod authored_resident_idle;

#[path = "support/resident_clear_position_wire.rs"]
mod resident_clear_position_wire;

#[test]
fn paired_prepared_executable_clears_timed_resident_state_without_input() {
    verify_timed_resident_state(&[], &[0xa7, 1, 0x44, 0x33, 0x22, 0x11, 42]);
    // Authored stat 172 has two unsigned value bits and no parameter bits.
    verify_timed_resident_state(
        &["--prepared-resident-state-stat", "172", "0", "2"],
        &[0xa8, 1, 0x44, 0x33, 0x22, 0x11, 11, 42, 0xac, 0xfc, 0x0f],
    );
}

fn verify_timed_resident_state(stat_options: &[&str], enabled_packet: &[u8]) {
    const RESIDENT_OFF: [u8; 7] = [0xa9, 1, 0x44, 0x33, 0x22, 0x11, 42];

    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "StateAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "StateBeta",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let secondary_bytes = secondary_character.realm_save(1);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    let mut command = prepared_four_room_pair_command(
        data.path(),
        [&primary_save, &secondary_save],
        false,
        2,
        95,
    );
    command
        .args([
            "--prepared-encounter",
            "resident",
            "88",
            "117",
            "287454020",
            "4660",
            "4096",
        ])
        .args(["--prepared-resident-state", "42", "8", "8"])
        .args(stat_options);
    let (host, address) = Host::spawn(command);
    let join = |character, unit_id, entry, rooms: &[u16]| {
        let mut peer = ready_saved_character(address, false, false, character);
        send_join_act(&mut peer);
        assert_prepared_pair_ready(&mut peer, character, unit_id, entry, rooms, false);
        peer
    };
    let resident = ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: 0x1122_3344,
        class_id: 0x1234,
        x: 88,
        y: 117,
        life: 128,
        bits: vec![1],
    });

    // The secondary is ready before the lease starts, but room 17 is outside its view.
    let mut secondary = join(secondary_character, 2, [95, 117], &[18, 19, 20]);
    expect_character_pong(&mut secondary);
    let mut primary = join(primary_character, 1, [89, 117], &[17, 18]);
    assert_eq!(receive(&mut primary), resident);
    for expected in [enabled_packet, &RESIDENT_OFF] {
        let mut packet = vec![0; expected.len()];
        primary.read_exact(&mut packet).unwrap();
        assert_eq!(packet.as_slice(), expected);
    }
    expect_character_pong(&mut primary);
    expect_character_pong(&mut secondary);

    // Crossing into room 17's view after the clear assigns the resident without a state snapshot.
    secondary
        .write_all(&ClientMessage::Move(MoveCommand::Walk(Position { x: 94, y: 117 })).encode())
        .unwrap();
    assert_eq!(receive(&mut secondary), prepared_pair_room_add(17));
    assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);
    assert_eq!(receive(&mut secondary), resident);
    assert_eq!(receive(&mut secondary), prepared_pair_room_remove(20));
    assert_prepared_foreign_player(&mut primary, secondary_character, 2, [94, 117]);
    expect_character_pong(&mut secondary);

    leave_character(&mut secondary);
    assert_eq!(
        receive(&mut primary),
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 0,
            unit_id: 2,
        })
    );
    expect_character_pong(&mut primary);
    leave_character(&mut primary);
    host.finish();
    assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
    assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[test]
fn paired_prepared_executable_opens_authored_room_latch() {
    const CLOSED: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 0x5d, 0, 0x75, 0, 0, 0,
    ];
    const OPERATING: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 1, 0, 0, 0];
    const OPENED: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 0x5d, 0, 0x75, 0, 2, 0,
    ];
    const STEP: [u8; 22] = [
        0x16, 22, 0, 1, 0, 2, 0, 0, 0, 0x5d, 0, 0x75, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "LatchAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "LatchBeta",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let secondary_bytes = secondary_character.realm_save(1);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    let mut command = prepared_four_room_pair_command(
        data.path(),
        [&primary_save, &secondary_save],
        false,
        2,
        94,
    );
    command.args(["--prepared-latch", "93", "117", "287454020", "4660", "16", "0"]);
    let (host, address) = Host::spawn(command);
    let join = |character, unit_id, entry, rooms: &[u16]| {
        let mut peer = ready_saved_character(address, false, false, character);
        send_join_act(&mut peer);
        assert_prepared_pair_ready(&mut peer, character, unit_id, entry, rooms, false);
        peer
    };
    let expect_wire = |peer: &mut Inbound<TcpStream>, expected: &[u8]| {
        let mut actual = vec![0; expected.len()];
        peer.read_exact(&mut actual).unwrap();
        assert_eq!(actual, expected);
    };

    let mut secondary = join(secondary_character, 2, [94, 117], &[17, 18, 19]);
    expect_wire(&mut secondary, &CLOSED);
    expect_wire(&mut secondary, &OPERATING);

    // Primary admission starts after the Operating write. The next accepted
    // frame completes the zero-frame animation before primary can observe it.
    let mut primary = join(primary_character, 1, [89, 117], &[17, 18]);
    assert_prepared_foreign_player(&mut primary, secondary_character, 2, [94, 117]);
    expect_wire(&mut primary, &OPENED);
    assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);

    secondary.write_all(&[0x01, 0x5d, 0, 0x75, 0]).unwrap();
    expect_wire(&mut primary, &STEP);
    expect_character_pong(&mut primary);
    expect_character_pong(&mut secondary);

    leave_character(&mut secondary);
    assert_eq!(
        receive(&mut primary),
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 0,
            unit_id: 2,
        })
    );
    leave_character(&mut primary);
    host.finish();
    assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
    assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[test]
fn paired_prepared_executable_strike_waits_for_authored_latch_to_open() {
    const TARGET: u32 = 37;
    const CLOSED: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 0x58, 0, 0x75, 0, 0, 0,
    ];
    const OPERATING: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 1, 0, 0, 0];
    const DEFEAT: [u8; 12] = [0x69, 37, 0, 0, 0, 9, 87, 0, 117, 0, 40, 0];

    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "LatchStrike",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "LatchNeighbor",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let secondary_bytes = secondary_character.realm_save(1);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    let mut command = prepared_four_room_pair_command(
        data.path(),
        [&primary_save, &secondary_save],
        false,
        2,
        95,
    );
    command
        .args([
            "--prepared-encounter",
            "87",
            "117",
            "4",
            "1024",
            "4096",
            "64",
            "1",
            "0",
        ])
        .args(["--prepared-target", "37", "2", "4", "2", "8"])
        // The pre-opening input is sent once the first eligible viewer is ready.
        .args([
            "--prepared-latch",
            "88",
            "117",
            "287454020",
            "4660",
            "64",
            "0",
        ]);
    let (host, address) = Host::spawn(command);
    let join = |character, unit_id, entry, rooms: &[u16]| {
        let mut peer = ready_saved_character(address, false, false, character);
        send_join_act(&mut peer);
        assert_prepared_pair_ready(&mut peer, character, unit_id, entry, rooms, false);
        peer
    };
    let expect_wire = |peer: &mut Inbound<TcpStream>, expected: &[u8]| {
        let mut actual = vec![0; expected.len()];
        peer.read_exact(&mut actual).unwrap();
        assert_eq!(actual.as_slice(), expected);
    };

    // The secondary is ready outside room 17's view, so it leaves the latch timer unarmed.
    let mut secondary = join(secondary_character, 2, [95, 117], &[18, 19, 20]);
    expect_character_pong(&mut secondary);
    let mut primary = join(primary_character, 1, [89, 117], &[17, 18]);
    assert_eq!(
        receive(&mut primary),
        ServerMessage::AssignNpc(s2c::AssignNpc {
            unit_id: TARGET,
            class_id: 2,
            x: 87,
            y: 117,
            life: 128,
            bits: vec![1],
        })
    );
    assert_eq!(
        receive(&mut primary),
        ServerMessage::StatWord(s2c::StatWord {
            stat: 6,
            value: 1024
        })
    );
    expect_wire(&mut primary, &CLOSED);

    let strike = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        stand: false,
        target: CastTarget::Unit {
            unit_type: 1,
            unit_id: TARGET,
        },
    })
    .encode();
    assert_eq!(strike, [0x06, 1, 0, 0, 0, 37, 0, 0, 0]);
    primary.write_all(&strike).unwrap();
    // Two accepted replies precede the opening edge on this TCP stream. The latch opens
    // OPEN_AFTER (64) frames after it armed at the primary's readiness, so the edge is a
    // scheduled read: a host that lost frames to a scheduling gap opens it later than 2.56 s.
    expect_character_pong(&mut primary);
    expect_character_pong(&mut primary);
    let mut operating = [0; OPERATING.len()];
    read_scheduled(&mut primary, &mut operating, 64);
    assert_eq!(operating, OPERATING);

    primary.write_all(&strike).unwrap();
    expect_wire(&mut primary, &DEFEAT);
    expect_character_pong(&mut primary);
    expect_character_pong(&mut secondary);

    leave_character(&mut secondary);
    leave_character(&mut primary);
    host.finish();
    assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
    assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn paired_characters_admit_own_bootstrap_and_rejoin_independently() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");

    let primary_hotkeys = [(2, Some((40, 8))), (3, None), (4, Some((37, 0)))];
    // Slot 3 has no carried item at index 1. Its 0x7B uses GUID -1
    // for a plain skill hotkey.
    let secondary_hotkeys = [(2, Some((103, 0))), (3, Some((103, 0)))];
    for (huffman, hardcore) in [(false, false), (true, true)] {
        let (mut primary_bytes, _) = PRIMARY_CHARACTER.save(hardcore);
        // The Huffman save's last declared slot is the secondary's ranked slot 7.
        let secondary_skill_count = if huffman { 8 } else { SKILL_COUNT };
        let (mut secondary_bytes, skill_start) =
            SECONDARY_CHARACTER.save_with_skill_count(hardcore, secondary_skill_count);
        let inventory_start = skill_start + 2 + secondary_skill_count;
        assert_eq!(
            &secondary_bytes[inventory_start..inventory_start + 4],
            b"JM\0\0"
        );
        set_fixture_hotkey(&mut primary_bytes, 2, [40, 0x80, 0, 0]);
        set_fixture_hotkey(&mut primary_bytes, 3, [0xff, 0xff, 0, 0]);
        // A numerically valid saved binding is sent even without a loaded skill rank.
        set_fixture_hotkey(&mut primary_bytes, 4, [37, 0x70, 0, 0]);
        set_fixture_hotkey(&mut secondary_bytes, 2, [103, 0, 0, 0]);
        set_fixture_hotkey(&mut secondary_bytes, 3, [103, 0, 1, 0]);
        finalize_character_save(&mut primary_bytes);
        finalize_character_save(&mut secondary_bytes);
        fs::write(&primary_save, &primary_bytes).unwrap();
        fs::write(&secondary_save, &secondary_bytes).unwrap();
        let (server, address) = Host::start_character_pair(
            Path::new(&data),
            &primary_save,
            &secondary_save,
            huffman,
            6,
        );

        assert_character_rejected(address, huffman, "UnknownHero", PRIMARY_CHARACTER.class_id);
        assert_character_rejected(
            address,
            huffman,
            PRIMARY_CHARACTER.name,
            SECONDARY_CHARACTER.class_id,
        );

        let mut primary = ready_saved_character(address, huffman, hardcore, PRIMARY_CHARACTER);
        assert_catalogue(&mut primary, CHARACTER_GAME, 1);
        let mut secondary = ready_saved_character(address, huffman, hardcore, SECONDARY_CHARACTER);
        assert_catalogue(&mut primary, CHARACTER_GAME, 2);
        assert_catalogue(&mut secondary, CHARACTER_GAME, 2);
        send_join_act(&mut primary);
        send_join_act(&mut secondary);
        assert_character_bootstrap_with_hotkeys(
            &mut primary,
            PRIMARY_CHARACTER,
            1,
            &primary_hotkeys,
        );
        assert_character_bootstrap_with_hotkeys(
            &mut secondary,
            SECONDARY_CHARACTER,
            2,
            &secondary_hotkeys,
        );
        assert_character_rejected(
            address,
            huffman,
            PRIMARY_CHARACTER.name,
            PRIMARY_CHARACTER.class_id,
        );
        assert_catalogue(&mut secondary, CHARACTER_GAME, 2);

        // The heartbeat refreshes the authenticated activity stamp before the
        // deferred disconnect request. Only the addressed connection should close.
        expect_character_pong(&mut primary);
        primary
            .write_all(&ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}).encode())
            .unwrap();
        assert_eq!(
            receive(&mut primary),
            ServerMessage::Motion(ServerMotion::Terminated)
        );
        assert_eq!(primary.read(&mut [0]).unwrap(), 0);
        expect_character_pong(&mut secondary);
        wait_for_other_character_to_retire(&mut secondary);

        let mut rejoined = ready_saved_character(address, huffman, hardcore, PRIMARY_CHARACTER);
        assert_setup_disconnect_is_ignored(&mut rejoined);
        expect_character_pong(&mut rejoined);
        expect_character_pong(&mut secondary);
        send_join_act(&mut rejoined);
        assert_character_bootstrap_with_hotkeys(
            &mut rejoined,
            PRIMARY_CHARACTER,
            1,
            &primary_hotkeys,
        );
        assert_repeat_join_act_is_ignored(&mut rejoined);
        expect_character_pong(&mut rejoined);
        expect_character_pong(&mut secondary);
        assert_catalogue(&mut rejoined, CHARACTER_GAME, 2);
        assert_catalogue(&mut secondary, CHARACTER_GAME, 2);
        leave_character(&mut rejoined);
        leave_character(&mut secondary);

        // Saved stat values are parsed during admission but are not sent as live
        // player stats. The loader diagnostics identify each synthetic input.
        let output = server.finish_with_output();
        let mut loads: Vec<_> = output
            .iter()
            .filter(|line| line.contains("saved stat entries and"))
            .map(String::as_str)
            .collect();
        loads.sort_unstable();
        assert_eq!(
            loads,
            [
                "loaded 0 saved stat entries and 1 ranked skills",
                "loaded 1 saved stat entries and 2 ranked skills",
                "loaded 1 saved stat entries and 2 ranked skills",
            ]
        );
        assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
        assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
    }
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn paired_characters_keep_the_other_peer_after_fresh_save_refusal() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let (primary_bytes, _) = PRIMARY_CHARACTER.save(false);
    let (mut secondary_bytes, _) = SECONDARY_CHARACTER.save(false);
    // The new-character bit with trailing sections is refused before quest parsing.
    secondary_bytes[36] |= 0x01;
    secondary_bytes[SAVED_SKILL_COUNT_OFFSET] = 0;
    secondary_bytes[HEADER_LEN] = 0;
    finalize_character_save(&mut secondary_bytes);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();
    let (server, address) =
        Host::start_character_pair(Path::new(&data), &primary_save, &secondary_save, true, 2);

    let mut primary = ready_saved_character(address, true, false, PRIMARY_CHARACTER);
    send_join_act(&mut primary);
    assert_character_bootstrap(&mut primary, PRIMARY_CHARACTER, 1);
    let mut secondary = ready_saved_character(address, true, false, SECONDARY_CHARACTER);
    assert_catalogue(&mut primary, CHARACTER_GAME, 2);
    send_join_act(&mut secondary);
    assert_eq!(
        receive(&mut secondary),
        ServerMessage::SystemError(s2c::SystemError { error_code: 9 })
    );
    assert_eq!(secondary.read(&mut [0]).unwrap(), 0);
    expect_character_pong(&mut primary);
    wait_for_other_character_to_retire(&mut primary);
    leave_character(&mut primary);

    server.finish();
    assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
    assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn paired_characters_reject_invalid_pairings_before_listening() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let alias_save = directory.path().join("first-alias.d2s");
    let (primary_bytes, _) = PRIMARY_CHARACTER.save(false);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::hard_link(&primary_save, &alias_save).unwrap();

    let (same_name, _) = CharacterFixture {
        name: "pairedalpha",
        ..SECONDARY_CHARACTER
    }
    .save(false);
    let (hardcore, _) = SECONDARY_CHARACTER.save(true);
    for (peer_save, contents, diagnostic) in [
        (
            &alias_save,
            primary_bytes.as_slice(),
            "must be distinct files",
        ),
        (
            &secondary_save,
            same_name.as_slice(),
            "must have distinct names",
        ),
        (
            &secondary_save,
            hardcore.as_slice(),
            "must use the same Hardcore mode",
        ),
    ] {
        if peer_save == &secondary_save {
            fs::write(peer_save, contents).unwrap();
        }
        let output =
            Host::character_pair_command(Path::new(&data), &primary_save, peer_save, false, 1)
                // If setup accidentally accepts the pair, let the process exit without a peer.
                .args(["--exit-after", "1"])
                .output()
                .unwrap();
        assert!(
            !output.status.success(),
            "accepted pairing for {diagnostic}"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stdout.contains("listening on "), "{stdout}");
        assert!(
            stderr.contains(diagnostic),
            "expected {diagnostic:?}; got {stderr}"
        );
        assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
        assert_eq!(fs::read(peer_save).unwrap().as_slice(), contents);
    }
}

#[derive(Clone, Copy)]
struct CharacterFixture {
    name: &'static str,
    class_id: u8,
    strength: Option<u32>,
    ranks: &'static [(usize, u8)],
}

impl CharacterFixture {
    /// A realm save carries the level stat its header level mirrors, as the
    /// writer takes that byte from the live level stat.
    fn realm_save(self, level: u8) -> Vec<u8> {
        let (mut bytes, _) = self.save(false);
        bytes[0x2b] = level;
        finalize_character_save(&mut bytes);
        bytes
    }

    fn save(self, hardcore: bool) -> (Vec<u8>, usize) {
        self.save_with_skill_count(hardcore, SKILL_COUNT)
    }

    fn save_with_skill_count(self, hardcore: bool, skill_count: usize) -> (Vec<u8>, usize) {
        self.save_with_stats(hardcore, skill_count, &[])
    }

    /// Append level (12), gold (14) or gold bank (15) records after strength.
    fn save_with_stats(
        self,
        hardcore: bool,
        skill_count: usize,
        extra: &[CharStat],
    ) -> (Vec<u8>, usize) {
        let mut bytes = vec![0; STATS_OFFSET];
        bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
        bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
        for offset in [641, 665, 689] {
            bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
        }
        // The four-byte intro header follows the waypoint block.
        bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
        let strength = self.strength.map(|value| CharStat {
            id: 0,
            param: 0,
            value,
        });
        let records: Vec<_> = strength
            .into_iter()
            .chain(extra.iter().map(|record| CharStat { ..*record }))
            .collect();
        let stats = encode_stats(&records, |id| match id {
            0 => Some((10, 0)),
            12 => Some((7, 0)),
            14 | 15 => Some((25, 0)),
            _ => None,
        })
        .unwrap();
        bytes.extend_from_slice(&stats);
        let skill_start = bytes.len();
        bytes.extend_from_slice(b"if");
        let mut skills = [0; SKILL_COUNT];
        let skills = &mut skills[..skill_count];
        for &(slot, rank) in self.ranks {
            skills[slot] = rank;
        }
        bytes.extend_from_slice(skills);
        bytes.extend_from_slice(b"JM\0\0");
        bytes.extend_from_slice(b"JM\0\0");
        bytes.extend_from_slice(b"jfkf\0");
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[20..20 + self.name.len()].copy_from_slice(self.name.as_bytes());
        bytes[36] = 0x20 | if hardcore { 0x04 } else { 0 };
        bytes[40] = self.class_id;
        bytes[SAVED_SKILL_COUNT_OFFSET] = u8::try_from(skills.len()).unwrap();
        finalize_character_save(&mut bytes);
        (bytes, skill_start)
    }
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn ordinary_saved_character_first_join_loads_act_one_on_its_own_socket() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let directory = tempfile::tempdir().unwrap();
    let save = directory.path().join("ActWitness.d2s");
    let character = CharacterFixture {
        name: "ActWitness",
        class_id: 1,
        strength: None,
        ranks: &[],
    };
    let mut bytes = character.realm_save(1);
    bytes[0xa8] = 0x80; // Active Normal difficulty, Act I.
    finalize_character_save(&mut bytes);
    fs::write(&save, &bytes).unwrap();

    for huffman in [false, true] {
        let command = Host::character_command(Path::new(&data), &save, huffman, 2);
        let (server, address) = Host::spawn(command);
        let first = {
            let mut peer = ready_saved_character(address, huffman, false, character);
            let act = join_ordinary_act_one(&mut peer, character);
            assert_repeat_join_act_is_ignored(&mut peer);
            expect_character_pong(&mut peer);
            leave_character(&mut peer);
            act
        };

        // A new connection gets its own bootstrap. The world metadata belongs
        // to the host and survives the first character leaving.
        let mut peer = ready_saved_character(address, huffman, false, character);
        let second = join_ordinary_act_one(&mut peer, character);
        assert_eq!(second, first);
        expect_character_pong(&mut peer);
        leave_character(&mut peer);
        server.finish();
    }
}

fn join_ordinary_act_one(
    peer: &mut Inbound<TcpStream>,
    character: CharacterFixture,
) -> s2c::LoadAct {
    assert_quiet(peer, "world entry started before JoinAct");
    send_join_act(peer);

    let ServerMessage::CreatePlayer(owner) = receive(peer) else {
        panic!("expected the save-backed player assignment after JoinAct");
    };
    let mut name = [0; 16];
    name[..character.name.len()].copy_from_slice(character.name.as_bytes());
    assert_eq!(owner.name.as_slice(), name.as_slice());
    assert_eq!(owner.class_id, character.class_id);

    // Consume whole messages: stats and hotkeys vary with the save.
    let mut controlled = false;
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    let act = loop {
        assert!(Instant::now() < deadline, "timed out waiting for LoadAct");
        let message = receive(peer);
        match message {
            ServerMessage::GameHandshake(control) => {
                assert_eq!((control.unit_type, control.unit_id), (0, owner.unit_id));
                controlled = true;
            }
            ServerMessage::LoadAct(act) => break act,
            other => assert!(
                !matches!(other.opcode(), 0x04 | 0x07 | 0x15 | 0x53 | 0xb4),
                "unexpected 0x{:02x} before ordinary LoadAct",
                other.opcode()
            ),
        }
    };
    assert!(controlled, "LoadAct preceded control of the joining player");
    assert_act_one_bootstrap_timer(peer, &act);
    act
}

fn receive_ordinary_act_one(peer: &mut Inbound<TcpStream>) {
    let ServerMessage::LoadAct(act) = receive(peer) else {
        panic!("expected Act I LoadAct after the saved character bootstrap");
    };
    assert_act_one_bootstrap_timer(peer, &act);
}

fn assert_act_one_bootstrap_timer(peer: &mut impl Read, act: &s2c::LoadAct) {
    assert_eq!((act.act, act.town_area), (0, 1));
    // The initial 0x53 timer is independent of the 0x03 act seed.
    let mut timer = [0; 10];
    peer.read_exact(&mut timer)
        .expect("missing Act I bootstrap timer");
    assert_eq!(timer, [0x53, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
}

fn character_save() -> (Vec<u8>, usize) {
    CharacterFixture {
        name: "TestHero",
        class_id: 1,
        strength: Some(41),
        ranks: &[(4, 3), (29, 200)],
    }
    .save(false)
}

fn classic_save(hardcore: bool, level: u8) -> Vec<u8> {
    let (mut bytes, _) = CLASSIC_CHARACTER.save(hardcore);
    let expansion_tail = b"jfkf\0";
    assert!(bytes.ends_with(expansion_tail));
    bytes.truncate(bytes.len() - expansion_tail.len());
    bytes[36] &= !0x20;
    bytes[43] = level;
    finalize_character_save(&mut bytes);
    bytes
}

fn add_classic_potion(save: &mut Vec<u8>, data: &Path) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let [stat_cost, item_types, weapons, armor, misc] =
        ["itemstatcost", "itemtypes", "weapons", "armor", "misc"].map(|name| {
            let path = format!(r"data\global\excel\{name}.txt");
            let bytes = archives.read(&path).unwrap().unwrap().bytes;
            Table::parse(name, &bytes)
        });
    let tables =
        ItemSaveTables::from_tables(&stat_cost, &item_types, &weapons, &armor, &misc).unwrap();
    let layout = tables
        .item_layout("hp1")
        .expect("installed minor healing potion");
    assert!(!layout.quest);
    assert!(save.ends_with(b"JM\0\0JM\0\0"));
    let corpse = save.split_off(save.len() - 4);
    let count = save.len() - 2;
    save[count..].copy_from_slice(&1_u16.to_le_bytes());
    let potion = Item {
        flags: F_COMPACT | F_IDENTIFIED,
        format: 2,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x: 0,
        y: 0,
        page: 1,
        ear: None,
        code: *b"hp1 ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    };
    write_item(save, &potion, &tables).unwrap();
    save.extend_from_slice(&corpse);
    finalize_character_save(save);
}

fn finalize_character_save(bytes: &mut [u8]) {
    let size = u32::try_from(bytes.len()).unwrap();
    bytes[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
}

fn character_logon() -> [u8; 37] {
    let mut logon = [0_u8; 37];
    logon[..21].copy_from_slice(&[
        0x68, 0x29, 0xcd, 0x00, 0x00, 0x3d, 0x00, 0x01, 0x0e, 0x00, 0x00, 0x00, 0x50, 0xcc, 0x5f,
        0xed, 0xb6, 0x19, 0xa5, 0x91, 0x00,
    ]);
    logon[21..29].copy_from_slice(b"TestHero");
    logon
}

fn character_ready(address: SocketAddr, huffman: bool) -> Inbound<TcpStream> {
    let mut peer = connect(address, huffman);
    request_character(&mut peer);
    peer
}

fn request_character(peer: &mut Inbound<TcpStream>) {
    peer.write_all(&character_logon()).unwrap();
    let mut observed = [0; CHARACTER_READY.len()];
    peer.read_exact(&mut observed).unwrap();
    assert_eq!(observed, CHARACTER_READY);
}

fn ready_saved_character(
    address: SocketAddr,
    huffman: bool,
    hardcore: bool,
    character: CharacterFixture,
) -> Inbound<TcpStream> {
    let mut peer = connect(address, huffman);
    send_character_logon(&mut peer, character.name, character.class_id);
    expect_saved_character_ready(&mut peer, hardcore);
    peer
}

fn expect_saved_character_ready(peer: &mut impl Read, hardcore: bool) {
    assert_eq!(
        receive(peer),
        ServerMessage::GameFlags(s2c::GameFlags {
            arena_flags: if hardcore { 0x0010_0804 } else { 0x0010_0004 },
            expansion: 1,
            ..Default::default()
        })
    );
    assert!(matches!(receive(peer), ServerMessage::GameLoading(_)));
    assert!(matches!(receive(peer), ServerMessage::LoadSuccessful(_)));
}

fn expect_classic_ready(peer: &mut Inbound<TcpStream>, hardcore: bool) {
    let mut expected = [0x01, 0, 0x04, 0, 0, 0, 0, 0, 0, 0x02];
    if hardcore {
        expected[3] = 0x08;
    }
    let mut observed = [0; 10];
    peer.read_exact(&mut observed).unwrap();
    assert_eq!(observed, expected);
}

fn installed_owner_portal_flags() -> u32 {
    static FLAGS: OnceLock<u32> = OnceLock::new();
    *FLAGS.get_or_init(|| {
        let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
        let mut archives = LegacyArchives::open(Path::new(&data), true).unwrap();
        let definitions = archives
            .read(r"data\global\excel\leveldefs.bin")
            .unwrap()
            .expect("installed leveldefs.bin");
        let bytes = &definitions.bytes;
        let row_count = u32::from_le_bytes(*bytes.first_chunk().expect("leveldefs.bin row count"));
        assert!(row_count >= 2, "installed Act I needs LevelDefs row 1");

        // The owner starts with ordinal 1. The Portal bit is indexed by the
        // number of marked rows before it, including physical row zero.
        let portal_marked = |ordinal: usize| {
            let offset = 4 + ordinal * 0x9c + 0x8c;
            let field = bytes
                .get(offset..offset + 4)
                .expect("installed LevelDefs Portal field");
            i32::from_le_bytes(field.try_into().unwrap()) != 0
        };
        u32::from(portal_marked(1)) << u32::from(portal_marked(0))
    })
}

fn expect_classic_bootstrap(peer: &mut Inbound<TcpStream>) {
    let mut expected = vec![0; 26];
    expected[..6].copy_from_slice(&[0x59, 1, 0, 0, 0, CLASSIC_CHARACTER.class_id]);
    let name = CLASSIC_CHARACTER.name.as_bytes();
    expected[6..6 + name.len()].copy_from_slice(name);
    expected.extend_from_slice(&[0xaa, 0, 1, 0, 0, 0, 12, 105, 0x59, 0xf9, 0xff, 0x1f]);
    expected.extend_from_slice(&[0x76, 0, 1, 0, 0, 0]);
    expected.extend_from_slice(&[0x94, 10, 1, 0, 0, 0]);
    for (skill, rank) in [
        (0_u16, 1),
        (2, 1),
        (1, 1),
        (217, 1),
        (218, 1),
        (219, 1),
        (220, 1),
        (3, 1),
        (40, 3),
        (65, 99),
    ] {
        expected.extend_from_slice(&skill.to_le_bytes());
        expected.push(rank);
    }
    expected.extend_from_slice(&[0x0b, 0, 1, 0, 0, 0]);
    expected.push(0x5f);
    expected.extend_from_slice(&installed_owner_portal_flags().to_le_bytes());
    let load = egress_load::expected();
    if let Some(load) = &load {
        expected.extend_from_slice(load.stats());
    }
    for slot in 0..HOTKEY_SLOTS as u8 {
        expected.extend_from_slice(&[0x7b, slot, 0, 0, 0xff, 0xff, 0xff, 0xff]);
    }
    // The classic save has no player-data 0x23 replay: the second changed-stat pass and the
    // priming follow the hotkeys.
    if let Some(load) = &load {
        expected.extend_from_slice(load.stats());
        expected.extend_from_slice(load.priming());
    }
    let before = peer.frames();
    let mut observed = vec![0; expected.len()];
    peer.read_exact(&mut observed).unwrap();
    assert_eq!(observed, expected);
    if load.is_some() {
        assert!(peer.frames() - before >= usize::from(peer.is_compressed()));
    } else {
        assert_eq!(peer.frames() - before, usize::from(peer.is_compressed()));
    }
}

fn assert_setup_disconnect_is_ignored(peer: &mut Inbound<TcpStream>) {
    let message = ClientMessage::Disconnect(c2s::Disconnect {}).encode();
    assert_eq!(message, [0x6e]);
    peer.write_all(&message).unwrap();
    assert_quiet(peer, "0x6E must leave the indexed peer open and silent");
}

fn send_join_act(peer: &mut impl Write) {
    peer.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
        .unwrap();
}

fn assert_repeat_join_act_is_ignored(peer: &mut Inbound<TcpStream>) {
    let before = peer.frames();
    send_join_act(peer);
    assert_quiet(peer, "repeat JoinAct must be silent");
    assert_eq!(peer.frames(), before);
}

fn assert_character_bootstrap(
    peer: &mut Inbound<impl Read>,
    character: CharacterFixture,
    unit_id: u32,
) {
    assert_character_bootstrap_with_hotkeys(peer, character, unit_id, &[]);
}

// Slots absent from the overrides come from the zero-filled fixture and bind right-hand Attack.
type ExpectedHotkey = (u8, Option<(u16, u8)>);

fn assert_character_bootstrap_with_hotkeys(
    peer: &mut Inbound<impl Read>,
    character: CharacterFixture,
    unit_id: u32,
    overrides: &[ExpectedHotkey],
) {
    assert_character_bootstrap_with_portal_flags(
        peer,
        character,
        unit_id,
        overrides,
        installed_owner_portal_flags(),
    );
}

fn assert_character_bootstrap_with_portal_flags(
    peer: &mut Inbound<impl Read>,
    character: CharacterFixture,
    unit_id: u32,
    overrides: &[ExpectedHotkey],
    portal_flags: u32,
) {
    assert_character_bootstrap_with_owner_items(
        peer,
        character,
        unit_id,
        overrides,
        portal_flags,
        |_| {},
    );
}

fn assert_character_bootstrap_with_owner_items<R: Read>(
    peer: &mut Inbound<R>,
    character: CharacterFixture,
    unit_id: u32,
    overrides: &[ExpectedHotkey],
    portal_flags: u32,
    read_owner_items: impl FnOnce(&mut Inbound<R>),
) {
    let before_bootstrap = peer.frames();
    assert_character_owner_bootstrap(peer, character, unit_id, portal_flags);
    read_owner_items(peer);
    for slot in 0..HOTKEY_SLOTS as u8 {
        let binding = overrides
            .iter()
            .find(|&&(overridden_slot, _)| overridden_slot == slot)
            .map_or(Some((0, 0)), |&(_, binding)| binding);
        if let Some((skill, hand)) = binding {
            assert_eq!(
                receive(peer),
                ServerMessage::SkillHotkey(s2c::SkillHotkey {
                    slot,
                    skill,
                    hand,
                    item_id: u32::MAX,
                }),
                "saved hotkey slot {slot} for {}",
                character.name,
            );
        }
    }
    read_egress_load_tail(peer);
    let frames = peer.frames() - before_bootstrap;
    if egress_load_expected() {
        // One mode-1 send per 512-byte node of the queued load.
        assert!(frames >= usize::from(peer.is_compressed()), "bootstrap frames for {}", character.name);
    } else {
        assert_eq!(
            frames,
            usize::from(peer.is_compressed()),
            "bootstrap frame count for {}",
            character.name,
        );
    }
}

fn assert_character_owner_bootstrap(
    peer: &mut Inbound<impl Read>,
    character: CharacterFixture,
    unit_id: u32,
    portal_flags: u32,
) {
    assert_ne!(unit_id, 0);
    let mut name = vec![0; 16];
    name[..character.name.len()].copy_from_slice(character.name.as_bytes());
    assert_eq!(
        receive(peer),
        ServerMessage::CreatePlayer(s2c::CreatePlayer {
            unit_id,
            class_id: character.class_id,
            name,
            ..Default::default()
        })
    );
    assert!(matches!(
        receive(peer),
        ServerMessage::AddState(state)
            if state.unit_id == unit_id && state.unit_type == 0 && !state.stats.is_empty()
    ));
    assert_eq!(
        receive(peer),
        ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
            unit_type: 0,
            unit_id,
        })
    );
    let ServerMessage::BaseSkillLevels(levels) = receive(peer) else {
        panic!("expected {name}'s saved skill ranks", name = character.name);
    };
    assert_eq!(levels.unit_id, unit_id);
    let mut ranks: Vec<_> = levels
        .skills
        .iter()
        .map(|skill| skill.level)
        .filter(|&level| level > 1)
        .collect();
    ranks.sort_unstable();
    let mut expected_ranks: Vec<_> = character.ranks.iter().map(|&(_, rank)| rank).collect();
    expected_ranks.sort_unstable();
    assert_eq!(ranks, expected_ranks, "saved ranks for {}", character.name);
    assert_eq!(
        receive(peer),
        ServerMessage::GameHandshake(s2c::GameHandshake {
            unit_type: 0,
            unit_id,
        }),
        "owner control for {}",
        character.name,
    );
    assert_eq!(
        receive(peer),
        ServerMessage::PortalFlags(s2c::PortalFlags {
            flags: portal_flags,
        }),
        "initial portal flags for {}",
        character.name,
    );
    read_egress_stat_pass(peer);
}

/// A scripted load sends LoadComplete in its own frame. An egress load queues
/// the join sequence behind the load in the same node chain, filling the last
/// node or starting another frame.
fn expect_load_complete(peer: &mut Inbound<impl Read>, before: usize, huffman: bool) {
    if egress_load_expected() {
        read_egress_join(peer);
        assert!(peer.frames() - before <= usize::from(huffman));
    } else {
        assert_eq!(
            receive(peer),
            ServerMessage::LoadComplete(s2c::LoadComplete {})
        );
        assert_eq!(peer.frames() - before, usize::from(huffman));
    }
}

/// The end of the load block after the placement: the egress load carries the join sequence in
/// its last node and spans one mode-1 send per 512-byte node, while the scripted bootstrap is
/// one send and its LoadComplete the next. Returns whether the egress load ran.
fn finish_load_block(peer: &mut Inbound<impl Read>, bootstrap: usize, huffman: bool) -> bool {
    if egress_load_expected() {
        read_egress_join(peer);
        assert!(peer.frames() - bootstrap >= usize::from(huffman));
        true
    } else {
        assert_eq!(peer.frames() - bootstrap, usize::from(huffman));
        false
    }
}

fn expect_load_complete_unframed(peer: &mut impl Read) {
    if egress_load_expected() {
        read_egress_join(peer);
    } else {
        assert_eq!(
            receive(peer),
            ServerMessage::LoadComplete(s2c::LoadComplete {})
        );
    }
}

fn assert_character_rejected(address: SocketAddr, huffman: bool, name: &str, class_id: u8) {
    let mut peer = connect(address, huffman);
    send_character_logon(&mut peer, name, class_id);
    match peer.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        outcome => panic!("expected rejection for {name} (class {class_id}), got {outcome:?}"),
    }
}

fn send_character_logon(peer: &mut impl Write, name: &str, class_id: u8) {
    let logon = GameLogon {
        game_hash: GAME_HASH,
        game_token: GAME_TOKEN,
        character_class: class_id,
        locale: 0,
        character_name: name,
    };
    peer.write_all(&logon.encode().unwrap()).unwrap();
}

/// The caller's line names which exchange lost the server (a closed socket reads as EOF).
#[track_caller]
fn expect_character_pong(peer: &mut (impl Read + Write)) {
    peer.write_all(&ADMISSION_PING).unwrap();
    assert_eq!(
        receive(peer),
        ServerMessage::Motion(ServerMotion::Pong { module: 0 })
    );
}

fn leave_character(peer: &mut Inbound<impl Read + Write>) {
    peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
        .unwrap();
    assert_eq!(
        receive(peer),
        ServerMessage::Motion(ServerMotion::Terminated)
    );
    assert!(matches!(receive(peer), ServerMessage::UnloadComplete(_)));
    assert!(matches!(
        receive(peer),
        ServerMessage::GameExitSuccessful(_)
    ));
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
}

fn connect(address: SocketAddr, huffman: bool) -> Inbound<TcpStream> {
    connect_with_stream(address, huffman, |socket| socket)
}

fn connect_with_stream<S: Read>(
    address: SocketAddr,
    huffman: bool,
    wrap: impl FnOnce(TcpStream) -> S,
) -> Inbound<S> {
    let socket = TcpStream::connect_timeout(&address, SOCKET_TIMEOUT).unwrap();
    socket.set_nodelay(true).unwrap();
    socket.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let mut inbound = Inbound::new(wrap(socket));
    let mut greeting = [0; 2];
    inbound.read_exact(&mut greeting).unwrap();
    assert_eq!(greeting, [0xaf, u8::from(huffman)]);
    inbound.apply_compression_info(&greeting, &mut Vec::new());
    inbound
}

fn ready(address: SocketAddr, huffman: bool) -> Inbound<TcpStream> {
    ready_profile(address, huffman, PROFILE)
}

fn ready_profile(address: SocketAddr, huffman: bool, profile: &str) -> Inbound<TcpStream> {
    let mut socket = connect(address, huffman);
    let join = profile_logon(GAME_HASH, profile);
    socket.write_all(&join[..6]).unwrap();
    socket.write_all(&join[6..]).unwrap();
    let flags = receive(&mut socket);
    assert!(matches!(flags, ServerMessage::GameFlags(flags) if flags.expansion == 1));
    assert!(matches!(receive(&mut socket), ServerMessage::GameLoading(_)));
    assert!(matches!(receive(&mut socket), ServerMessage::LoadSuccessful(_)));
    socket
}

fn admitted(address: SocketAddr, huffman: bool, restored: u64) -> Inbound<TcpStream> {
    let mut socket = ready(address, huffman);
    join_counter(&mut socket, restored);
    socket
}

fn join_counter(socket: &mut Inbound<TcpStream>, restored: u64) {
    assert_quiet(socket, "server advanced before JoinAct");
    socket
        .write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
        .unwrap();
    assert!(matches!(receive(socket), ServerMessage::LoadComplete(_)));
    assert_eq!(counter_reply(socket, restored), 0);
}

fn assert_catalogue(socket: &mut Inbound<TcpStream>, game_name: &str, occupied: u16) {
    assert_eq!(catalogue_count(socket, game_name), occupied);
}

fn wait_for_other_character_to_retire(peer: &mut Inbound<TcpStream>) {
    // EOF can arrive before the shared runner has retired the writer.
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    loop {
        let count = catalogue_count(peer, CHARACTER_GAME);
        if count == 1 {
            return;
        }
        assert_eq!(count, 2);
        assert!(Instant::now() < deadline, "peer was not retired");
    }
}

fn catalogue_count(socket: &mut Inbound<TcpStream>, game_name: &str) -> u16 {
    socket
        .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
        .unwrap();
    let mut name = vec![0; 48];
    name[..game_name.len()].copy_from_slice(game_name.as_bytes());
    let ServerMessage::GameListEntry(game) = receive(socket) else {
        panic!("expected catalogue entry for {game_name}");
    };
    assert_eq!(game.game_name, name);
    assert_eq!(game.game_id, GAME_TOKEN);
    assert!(matches!(
        receive(socket),
        ServerMessage::GameListEntry(entry)
            if entry.game_name == [0; 48] && entry.client_count == 0 && entry.game_id == u16::MAX
    ));
    game.client_count
}

fn assert_quiet(socket: &mut Inbound<impl Read + Borrow<TcpStream>>, message: &str) {
    let stream: &TcpStream = socket.get_ref().borrow();
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let mut byte = [0];
    let error = match socket.read(&mut byte) {
        Ok(read) => panic!("{message}: read {read} byte(s) {byte:02x?}"),
        Err(error) => error,
    };
    assert!(matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ));
    let stream: &TcpStream = socket.get_ref().borrow();
    stream.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
}

fn logon(game_hash: u32) -> [u8; 37] {
    profile_logon(game_hash, PROFILE)
}

fn profile_logon(game_hash: u32, profile: &str) -> [u8; 37] {
    GameLogon {
        game_hash,
        game_token: GAME_TOKEN,
        character_class: 0,
        locale: 0,
        character_name: profile,
    }
    .encode()
    .unwrap()
}

fn command(text: &[u8]) -> Vec<u8> {
    ClientMessage::Chat(c2s::Chat {
        message: text.to_vec(),
        ..Default::default()
    })
    .encode()
}

fn finish_session(socket: &mut Inbound<TcpStream>, final_count: u64) {
    let joined = [
        command(b"increment"),
        ClientMessage::EndGame(c2s::EndGame {}).encode(),
    ]
    .concat();
    socket.write_all(&joined).unwrap();
    let reply = match (receive(socket), receive(socket)) {
        (ServerMessage::Motion(ServerMotion::Terminated), reply @ ServerMessage::Chat(_))
        | (reply @ ServerMessage::Chat(_), ServerMessage::Motion(ServerMotion::Terminated)) => {
            reply
        }
        messages => panic!("expected final counter reply and direct termination, got {messages:?}"),
    };
    assert!(parse_counter_reply(reply, final_count) > 0);
    assert!(matches!(receive(socket), ServerMessage::UnloadComplete(_)));
    assert!(matches!(
        receive(socket),
        ServerMessage::GameExitSuccessful(_)
    ));
    assert_eq!(socket.read(&mut [0]).unwrap(), 0);
}

#[track_caller]
fn receive(socket: &mut impl Read) -> ServerMessage {
    let mut buffer = Vec::new();
    loop {
        match s2c_frame_len(&buffer) {
            FrameLen::Complete(size) if buffer.len() == size => {
                return ServerMessage::decode(&buffer).unwrap();
            }
            FrameLen::Unsupported => panic!("unsupported server frame {buffer:x?}"),
            FrameLen::Complete(_) | FrameLen::Incomplete => {}
        }
        assert!(buffer.len() < 1024, "unexpected response width");
        let mut byte = [0];
        if let Err(error) = socket.read_exact(&mut byte) {
            panic!("server response stopped after {buffer:x?}: {error}");
        }
        buffer.push(byte[0]);
    }
}

#[track_caller]
fn counter_reply(socket: &mut Inbound<TcpStream>, count: u64) -> u32 {
    parse_counter_reply(receive(socket), count)
}

#[track_caller]
fn parse_counter_reply(message: ServerMessage, count: u64) -> u32 {
    let ServerMessage::Chat(reply) = message else {
        panic!("expected counter status");
    };
    assert_eq!(reply.name, b"Counter");
    let message = String::from_utf8(reply.message).unwrap();
    let (reported_count, frame) = message.split_once(" frame=").unwrap();
    assert_eq!(reported_count, format!("count={count}"));
    frame.parse().unwrap()
}

struct Host {
    child: Child,
    stdout: mpsc::Receiver<String>,
    realm_stderr: Option<tempfile::NamedTempFile>,
}

impl Host {
    fn start_character(data: &Path, save: &Path, huffman: bool) -> (Self, SocketAddr) {
        Self::spawn(Self::character_command(data, save, huffman, 2))
    }

    fn start_character_pair(
        data: &Path,
        primary: &Path,
        secondary: &Path,
        huffman: bool,
        sessions: usize,
    ) -> (Self, SocketAddr) {
        Self::spawn(Self::character_pair_command(
            data, primary, secondary, huffman, sessions,
        ))
    }

    fn character_pair_command(
        data: &Path,
        primary: &Path,
        secondary: &Path,
        huffman: bool,
        sessions: usize,
    ) -> Command {
        let mut command = Self::character_command(data, primary, huffman, sessions);
        command
            .arg("--peer-save")
            .arg(secondary)
            .args(["--game-name", CHARACTER_GAME]);
        command
    }

    fn character_command(data: &Path, save: &Path, huffman: bool, sessions: usize) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-character", "--data-dir"])
            .arg(data)
            .arg("--save")
            .arg(save)
            .args(["--listen", "127.0.0.1:0", "--game-hash"])
            .arg(GAME_HASH.to_string())
            .arg("--game-token")
            .arg(GAME_TOKEN.to_string())
            .arg("--sessions")
            .arg(sessions.to_string());
        if huffman {
            command.arg("--huffman");
        }
        command
    }

    /// The single host runs a placed owner's output through the egress game. Its changed-stat
    /// set needs the ItemStatCost `Saved` and `CSvSigned` columns, which the installed table has
    /// and most authored fixture tables omit; a load without `--prepared-room` has no placed
    /// owner; the paired host and `--scripted-load-complete` keep the scripted LoadComplete.
    fn expect_spawned_load(command: &Command) {
        let args: Vec<&std::ffi::OsStr> = command.get_args().collect();
        let value = |name: &str| {
            args.iter()
                .position(|arg| *arg == name)
                .and_then(|at| args.get(at + 1))
                .map(Path::new)
        };
        let has = |name: &str| args.iter().any(|arg| *arg == name);
        if args.first().is_some_and(|mode| *mode == "serve-character")
            && has("--prepared-room")
            && !has("--peer-save")
            && !has("--scripted-load-complete")
            && let (Some(data), Some(save)) = (value("--data-dir"), value("--save"))
        {
            Self::expect_character_load(data, save);
        } else {
            clear_egress_load();
        }
    }

    /// Expect the egress load of the next admission of `save` on this thread.
    fn expect_character_load(data: &Path, save: &Path) {
        match (fs::read(save), egress_load::stat_table(data)) {
            (Ok(bytes), Some(table)) => {
                expect_egress_load(&bytes, &table);
            }
            _ => clear_egress_load(),
        }
    }

    fn start(data: &Path, save: &Path, huffman: bool, sessions: usize) -> (Self, SocketAddr) {
        Self::spawn(Self::counter_command(data, save, huffman, sessions))
    }

    fn start_pair(data: &Path, save: &Path, peer_save: &Path, huffman: bool) -> (Self, SocketAddr) {
        let mut command = Self::counter_command(data, save, huffman, 3);
        command
            .args(["--peer-profile", PEER_PROFILE, "--peer-save"])
            .arg(peer_save)
            .args(["--game-name", PAIRED_GAME]);
        Self::spawn(command)
    }

    fn counter_command(data: &Path, save: &Path, huffman: bool, sessions: usize) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-counter", "--data-dir"])
            .arg(data)
            .arg("--save")
            .arg(save)
            .args(["--profile", PROFILE, "--listen", "127.0.0.1:0", "--game-hash"])
            .arg(GAME_HASH.to_string())
            .arg("--game-token")
            .arg(GAME_TOKEN.to_string())
            .arg("--sessions")
            .arg(sessions.to_string());
        if huffman {
            command.arg("--huffman");
        }
        command
    }

    fn isolate_installed_realm_stderr(command: &mut Command) -> Option<tempfile::NamedTempFile> {
        let data = env::var_os("D2_SERVER_TEST_DATA")?;
        let mut args = command.get_args();
        if args.next()? != "serve-realm"
            || args.next()? != "--data-dir"
            || args.next()? != data.as_os_str()
        {
            return None;
        }
        let stderr = tempfile::NamedTempFile::with_prefix("d2-server-realm-stderr-")
            .expect("create temporary realm server stderr");
        // Reopen for an independent cursor so reading a tail cannot move the child's writer.
        let writer = stderr
            .reopen()
            .expect("reopen temporary realm server stderr");
        command.stderr(Stdio::from(writer));
        Some(stderr)
    }

    fn report_realm_stderr(&mut self) {
        const TAIL_BYTES: u64 = 4096;
        // A game's data load writes one pklib header line per decoded MPQ sector; those lines
        // are skipped so the tail keeps the server's own messages.
        const SCAN_BYTES: u64 = 8 << 20;
        const PKLIB: &str = "PKLib MPQ header detected: ";
        let Some(stderr) = self.realm_stderr.as_mut() else {
            return;
        };
        let pid = self.child.id();
        let file = stderr.as_file_mut();
        let result = (|| {
            let length = file.metadata()?.len();
            file.seek(SeekFrom::Start(length.saturating_sub(SCAN_BYTES)))?;
            let mut scan = Vec::new();
            file.take(SCAN_BYTES).read_to_end(&mut scan)?;
            let text = String::from_utf8_lossy(&scan);
            let kept: String = text.lines().filter(|line| !line.starts_with(PKLIB)).flat_map(|line| [line, "\n"]).collect();
            let start = kept.len().saturating_sub(TAIL_BYTES as usize);
            let start = (start..kept.len()).find(|&i| kept.is_char_boundary(i)).unwrap_or(kept.len());
            Ok::<_, io::Error>(kept.as_bytes()[start..].to_vec())
        })();
        let mut output = io::stderr().lock();
        let _ = match result {
            Ok(tail) if tail.is_empty() => {
                writeln!(output, "test server PID {pid} stderr is empty")
            }
            Ok(tail) => writeln!(
                output,
                "test server PID {pid} stderr tail ({} bytes)\n{}",
                tail.len(),
                String::from_utf8_lossy(&tail)
            ),
            Err(error) => writeln!(
                output,
                "test server PID {pid} stderr tail unavailable ({error})"
            ),
        };
    }

    fn spawn(mut command: Command) -> (Self, SocketAddr) {
        // The test process stands in for a remote client whose replies the frame schedule
        // expects within a few frames. The host runs above normal priority, so the client
        // must too; on a host saturated by normal-priority builds it otherwise lags whole
        // seconds and lets periodic frame output (0x53, the idle 0x96) into exact exchanges.
        d2_server::frame_pacing::raise_priority();
        // Each 0x6D/0x8F round trip of a scripted client is one host frame, however long the
        // test thread was descheduled between two of them: a loaded build host otherwise runs
        // extra frames between the client's decisions and changes what the game does next.
        command.env(d2_server::multi_peer::LOCKSTEP_ENV, "1");
        Self::expect_spawned_load(&command);
        command.stdout(Stdio::piped());
        let realm_stderr = Self::isolate_installed_realm_stderr(&mut command);
        let started = Instant::now();
        let mut child = command
            .spawn()
            .unwrap_or_else(|error| panic!("failed to start test server {command:?} ({error})"));
        let (ready, address) = mpsc::channel();
        let (output, received) = mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        let mut host = Self {
            child,
            stdout: received,
            realm_stderr,
        };
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(bound) = line.strip_prefix("listening on ") {
                    let address = bound.parse::<SocketAddr>().map_err(|error| {
                        format!("could not parse listening address {bound:?} ({error})")
                    });
                    let _ = ready.send(address);
                }
                let _ = output.send(line);
            }
        });
        let address = match address.recv_timeout(HOST_STARTUP_TIMEOUT) {
            Ok(Ok(address)) => address,
            Ok(Err(error)) => {
                panic!("test server {command:?} sent invalid readiness output ({error})")
            }
            Err(error) => {
                let status = match host.child.try_wait() {
                    Ok(Some(status)) => status.to_string(),
                    Ok(None) => "still running".to_owned(),
                    Err(status_error) => format!("unavailable ({status_error})"),
                };
                panic!(
                    "test server {command:?} did not announce readiness after {:?} ({error}). Child status was {status}.",
                    started.elapsed()
                );
            }
        };
        (host, address)
    }

    fn finish(self) {
        drop(self.finish_with_output());
    }

    fn with_peer_diagnostics(
        &mut self,
        announced: Instant,
        context: std::fmt::Arguments<'_>,
        check: impl FnOnce(),
    ) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(check));
        if let Err(failure) = result {
            eprintln!(
                "{context} after {:?} from readiness, child status {:?}",
                announced.elapsed(),
                self.child.try_wait()
            );
            for line in self.stdout.try_iter().take(32) {
                eprintln!("test server stdout: {line}");
            }
            std::panic::resume_unwind(failure);
        }
    }

    fn finish_with_output(mut self) -> Vec<String> {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "test server returned {status}");
                return self.stdout.iter().collect();
            }
            if started.elapsed() >= SOCKET_TIMEOUT {
                // The exit takes 10-400 ms on a loaded host; name what the server last printed
                // (the stderr tail follows from `Drop`).
                let output: Vec<String> = self.stdout.try_iter().collect();
                panic!(
                    "server failed to exit after {:?}; its stdout since the last read: {output:#?}",
                    started.elapsed()
                );
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if thread::panicking() {
            self.report_realm_stderr();
        }
    }
}

#[path = "support/authored_strength_allocation.rs"]
mod authored_strength_allocation;

#[path = "support/authored_player_emotes.rs"]
mod authored_player_emotes;

/// Check the saved appearance over TCP and the realm store with `serve-realm --live-world --write-saves`.
///
/// Equip Quilted Armor and a Short Bow (0x19, 0x1A), then leave (0x69). The persisted
/// save header at `0x88..0xa8` and realm statstring must show light armor (1) on
/// components 1, 2, 3, 4, 8 and 9 and the bow on component 6. Rejoin, unequip both
/// items (0x1C, 0x18) and leave again. Both previews must clear those bytes to 0xff.
#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_world_equip_and_unequip_updates_appearance_and_statstring() {
    use d2_items::{item_codec::{ Extended, F_IDENTIFIED, F_JUSTSAVED, Item, MODE_STORED, NormalData, Quality, write_item, }};
    use d2_save::item_save::ItemSaveTables;
    use d2_tables::table::Table;

    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();

    let mut archives = LegacyArchives::open(Path::new(&data), true).unwrap();
    let read_table = |archives: &mut LegacyArchives, name: &str| {
        let path = format!(r"data\global\excel\{name}");
        Table::parse(name, &archives.read(&path).unwrap().expect(name).bytes)
    };
    let stat_cost = read_table(&mut archives, "itemstatcost.txt");
    let item_types = read_table(&mut archives, "itemtypes.txt");
    let weapons = read_table(&mut archives, "weapons.txt");
    let armor = read_table(&mut archives, "armor.txt");
    let misc = read_table(&mut archives, "misc.txt");
    let item_tables =
        ItemSaveTables::from_tables(&stat_cost, &item_types, &weapons, &armor, &misc).unwrap();

    let bag_item = |code: [u8; 4], x: u32, is_armor: bool| Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 0x65,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x,
        y: 0,
        page: 1,
        ear: None,
        code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x1122_3344,
            ilvl: 1,
            quality: Quality::Normal(NormalData::default()),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: is_armor.then_some(11),
            max_dur: Some(20),
            cur_dur: Some(20),
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    };

    let amazon = CharacterFixture {
        name: "AmaAppear",
        class_id: 0,
        strength: Some(20),
        ranks: &[],
    };
    let mut initial_save = {
        let mut bytes = vec![0; STATS_OFFSET];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[20..20 + amazon.name.len()].copy_from_slice(amazon.name.as_bytes());
        bytes[36] = 0x20; // Expansion
        bytes[40] = amazon.class_id;
        bytes[0x29] = 0x10;
        bytes[SAVED_SKILL_COUNT_OFFSET] = SKILL_COUNT as u8;
        bytes[0x2b] = 1;
        bytes[0x88..0xa8].fill(0xff);
        bytes[0xa8] = 0x80; // Normal, Act I
        bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
        bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
        for offset in [641, 665, 689] {
            bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
        }
        bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
        let stats = encode_stats(
            &[
                CharStat { id: 0, param: 0, value: 20 },
                CharStat { id: 1, param: 0, value: 15 },
                CharStat { id: 2, param: 0, value: 25 },
                CharStat { id: 3, param: 0, value: 20 },
                CharStat { id: 6, param: 0, value: 50 << 8 },
                CharStat { id: 7, param: 0, value: 50 << 8 },
                CharStat { id: 8, param: 0, value: 15 << 8 },
                CharStat { id: 9, param: 0, value: 15 << 8 },
                CharStat { id: 10, param: 0, value: 84 << 8 },
                CharStat { id: 11, param: 0, value: 84 << 8 },
                CharStat { id: 12, param: 0, value: 1 },
            ],
            |id| match id {
                0..=3 => Some((10, 0)),
                6..=11 => Some((21, 0)),
                12 => Some((7, 0)),
                _ => None,
            },
        )
        .unwrap();
        bytes.extend_from_slice(&stats);
        bytes.extend_from_slice(b"if");
        bytes.extend_from_slice(&[0; SKILL_COUNT]);
        bytes.extend_from_slice(b"JM\x02\0");
        write_item(&mut bytes, &bag_item(*b"qui ", 0, true), &item_tables).unwrap();
        write_item(&mut bytes, &bag_item(*b"sbw ", 2, false), &item_tables).unwrap();
        bytes.extend_from_slice(b"JM\0\0jfkf\0");
        finalize_character_save(&mut bytes);
        bytes
    };
    let _ = &mut initial_save;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let base_gsid = nonce.max(1);
    let game_id_1 = 62_000 + ((nonce >> 8) % 1_500) as u16;
    let game_id_2 = game_id_1 + 1;
    let create_sequence = (nonce.rotate_left(11) & 0xffff_fc00).max(2_048);
    let mut sequence = create_sequence + 1;
    let account = format!("AmaAcc{nonce:08x}");
    let save_key = format!("realmd:char:{account}:{}", amazon.name);
    let version_key = format!("realmd:charver:{account}/{}", amazon.name);
    redis.seed(&save_key, &initial_save);
    redis.seed(&version_key, b"1");

    let spawn_live_server = |redis: &mut FixtureStore, gsid: u32, game_id: u16| -> (Host, SocketAddr, String) {
        let server_key = format!("realmd:gs:{gsid:x}");
        let queue = format!("realmd:gsq:{gsid:x}");
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-realm", "--data-dir"])
            .arg(&data)
            .args(["--listen", "127.0.0.1:0", "--store"])
            .arg(store.to_string())
            .arg("--gsid")
            .arg(gsid.to_string())
            .arg("--game-id")
            .arg(game_id.to_string())
            .args([
                "--game-count",
                "1",
                "--seats",
                "2",
                "--write-saves",
                "--live-world",
                "--game-seed",
                "1",
                "--exit-on-input-end",
            ])
            .stdin(Stdio::piped());
        let (server, address) = Host::spawn(command);
        let _ = await_realm("live-world game server registration", || redis.get(&server_key));
        (server, address, queue)
    };

    let create_game = |redis: &mut FixtureStore, queue: &str, sequence: &mut u32, game_id: u16, tag: &str| {
        let mut create = vec![0, 1, 0, 0];
        create.extend_from_slice(format!("App{tag}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(queue, 0x20, *sequence, &create);
        assert_realm_reply(&reply, 0x20, *sequence, 0, game_id);
        *sequence += 1;
    };

    let offer = |redis: &mut FixtureStore, queue: &str, sequence: &mut u32, game_id: u16| {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(amazon.name.as_bytes());
        join.push(0);
        join.extend_from_slice(account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(queue, 0x21, *sequence, &join);
        assert_realm_reply(&reply, 0x21, *sequence, 0, game_id);
        *sequence += 1;
    };

    let wait_for_version = |redis: &mut FixtureStore, expected: &[u8]| -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if redis.get(&version_key).as_deref() == Some(expected) {
                return redis.get(&save_key).expect("updated save in store");
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {version_key} == {:?}, saw {:?}",
                String::from_utf8_lossy(expected),
                redis.get(&version_key).map(|v| String::from_utf8_lossy(&v).into_owned()),
            );
            thread::sleep(Duration::from_millis(20));
        }
    };

    let next_raw_frame = |peer: &mut Inbound<TcpStream>| -> Vec<u8> {
        let mut buffer = Vec::new();
        loop {
            match d2_gs::d2gs_messages::s2c_frame_len(&buffer) {
                d2_gs::d2gs_messages::FrameLen::Complete(size)
                    if buffer.len() == size =>
                {
                    return buffer;
                }
                d2_gs::d2gs_messages::FrameLen::Unsupported => {
                    panic!("unsupported server frame {buffer:02x?}");
                }
                _ => {}
            }
            let mut byte = [0];
            peer.read_exact(&mut byte).expect("read server frame byte");
            buffer.push(byte[0]);
        }
    };

    let drain_until = |peer: &mut Inbound<TcpStream>, wait_ready: bool| -> Vec<([u8; 4], u32)> {
        let mut seen_items = Vec::new();
        let mut ready = !wait_ready;
        for _ in 0..200 {
            peer.write_all(&MoveCommand::Ping { tick: 100, delay: 0 }.encode()).unwrap();
            loop {
                let frame = next_raw_frame(peer);
                match frame[0] {
                    0x04 if frame.len() == 1 => ready = true,
                    0x9c | 0x9d => {
                        let decoded = match ServerMessage::decode(&frame) {
                            Ok(ServerMessage::ItemWorld(item)) => Some((item.item_id, item.bits)),
                            Ok(ServerMessage::ItemOwned(item)) => Some((item.item_id, item.bits)),
                            _ => None,
                        };
                        if let Some((guid, bits)) = decoded
                            && let Some(d2_items::items::ItemBase::Code(code)) =
                                d2_items::items::decode_item_bits(&bits).base
                        {
                            seen_items.push((code.0, guid));
                        }
                    }
                    0x8f => break,
                    _ => {}
                }
            }
            if ready {
                return seen_items;
            }
        }
        panic!("timed out waiting for live-world ready/pong");
    };

    // Build the 33-byte realm statstring from the persisted save header.
    let statstring_from_save = |save: &[u8]| -> d2_bnet::statstring::CharacterSummary {
        let mut blob = vec![0xff_u8; 33];
        blob[0] = 0x8e;
        blob[1] = 0x80;
        blob[2..13].copy_from_slice(&save[0x88..0x93]);
        blob[13] = save[0x28] + 1;
        for (dst, &src) in blob[14..25].iter_mut().zip(&save[0x98..0xa3]) {
            *dst = if src == 0 { 0xff } else { src };
        }
        blob[25] = save[0x2b].max(1);
        blob[26] = 0x80 | (save[0x24] & 0x7f);
        blob[27] = 0x80;
        blob[28] = 0x80;
        blob[29] = 0x80;
        blob[30] = 0xff;
        blob[31] = 0xff;
        blob[32] = 0xff;
        d2_bnet::statstring::parse_character(&blob).expect("valid statstring")
    };

    // Session 1: join with Quilted Armor + Short Bow in bag, equip both over TCP, Save & Exit.
    let (mut server1, address1, queue1) = spawn_live_server(&mut redis, base_gsid, game_id_1);
    create_game(&mut redis, &queue1, &mut sequence, game_id_1, "1");
    offer(&mut redis, &queue1, &mut sequence, game_id_1);
    let mut peer = ready_realm_character(address1, game_id_1, amazon);
    send_join_act(&mut peer);
    let bag_items = drain_until(&mut peer, true);
    let qui_id = bag_items
        .iter()
        .find_map(|&(code, id)| (code == *b"qui ").then_some(id))
        .expect("Quilted Armor (`qui `) in initial bag items");
    let sbw_id = bag_items
        .iter()
        .find_map(|&(code, id)| (code == *b"sbw ").then_some(id))
        .expect("Short Bow (`sbw `) in initial bag items");

    let equip_cmd = |guid: u32, body_loc: u32| {
        let mut pkts = Vec::with_capacity(14);
        // Move the item from the inventory to the cursor.
        pkts.push(0x19);
        pkts.extend_from_slice(&guid.to_le_bytes());
        // Equip the cursor item in the requested body slot.
        pkts.push(0x1a);
        pkts.extend_from_slice(&guid.to_le_bytes());
        pkts.extend_from_slice(&body_loc.to_le_bytes());
        pkts
    };
    peer.write_all(&equip_cmd(qui_id, 3)).unwrap(); // Torso
    peer.write_all(&equip_cmd(sbw_id, 4)).unwrap(); // Right arm
    let _ = drain_until(&mut peer, false);
    let _ = drain_until(&mut peer, false);
    peer.write_all(&[0x69]).unwrap();
    while {
        let mut buf = [0_u8; 256];
        matches!(peer.read(&mut buf), Ok(n) if n > 0)
    } {}

    let equipped_save = wait_for_version(&mut redis, b"2");
    drop(server1.child.stdin.take());
    server1.finish();
    let app = &equipped_save[0x88..0xa8];
    let qui_row = armor
        .records()
        .into_iter()
        .find(|row| armor.get(row, "code").trim() == "qui")
        .unwrap();
    let expected_qui_parts: [(usize, u8); 6] = [
        (1, armor.int(qui_row, "Torso") as u8 + 1),
        (2, armor.int(qui_row, "Legs") as u8 + 1),
        (3, armor.int(qui_row, "rArm") as u8 + 1),
        (4, armor.int(qui_row, "lArm") as u8 + 1),
        (8, armor.int(qui_row, "rSPad") as u8 + 1),
        (9, armor.int(qui_row, "lSPad") as u8 + 1),
    ];
    for (idx, expected_part) in expected_qui_parts {
        assert_eq!(
            app[idx], expected_part,
            "equipped Quilted Armor writes armor.txt armtype+1 to component {idx}"
        );
        assert_eq!(app[16 + idx], 0xff, "plain Quilted Armor has no color transform");
    }
    assert_ne!(app[6], 0xff, "equipped Short Bow writes LH component 6");
    assert_eq!(app[0], 0xff);
    assert_eq!(app[5], 0xff);
    assert_eq!(app[7], 0xff);
    let summary_equipped = statstring_from_save(&equipped_save);
    assert_eq!(summary_equipped.class, 0);
    assert_eq!(&summary_equipped.appearance, &equipped_save[0x88..0x93]);
    assert_eq!(summary_equipped.appearance[1], expected_qui_parts[0].1);
    assert_eq!(summary_equipped.appearance[6], app[6]);

    // Session 2: join a fresh game with the persisted save, unequip both back to bag over TCP,
    // Save & Exit, and verify old appearance bytes clear cleanly.
    let (mut server2, address2, queue2) = spawn_live_server(&mut redis, base_gsid.wrapping_add(1).max(1), game_id_2);
    create_game(&mut redis, &queue2, &mut sequence, game_id_2, "2");
    offer(&mut redis, &queue2, &mut sequence, game_id_2);
    let mut peer2 = ready_realm_character(address2, game_id_2, amazon);
    send_join_act(&mut peer2);
    let worn_items = drain_until(&mut peer2, true);
    let qui_id2 = worn_items
        .iter()
        .find_map(|&(code, id)| (code == *b"qui ").then_some(id))
        .expect("equipped Quilted Armor (`qui `) on rejoin");
    let sbw_id2 = worn_items
        .iter()
        .find_map(|&(code, id)| (code == *b"sbw ").then_some(id))
        .expect("equipped Short Bow (`sbw `) on rejoin");

    let unequip_cmd = |guid: u32, body_loc: u16, x: u32| {
        let mut pkts = Vec::with_capacity(20);
        // Pick up the equipped item.
        pkts.push(0x1c);
        pkts.extend_from_slice(&body_loc.to_le_bytes());
        // Place it on inventory page 0.
        pkts.push(0x18);
        pkts.extend_from_slice(&guid.to_le_bytes());
        pkts.extend_from_slice(&x.to_le_bytes());
        pkts.extend_from_slice(&0_u32.to_le_bytes());
        pkts.extend_from_slice(&0_u32.to_le_bytes());
        pkts
    };
    peer2.write_all(&unequip_cmd(qui_id2, 3, 0)).unwrap();
    peer2.write_all(&unequip_cmd(sbw_id2, 4, 2)).unwrap();
    let _ = drain_until(&mut peer2, false);
    let _ = drain_until(&mut peer2, false);
    peer2.write_all(&[0x69]).unwrap();
    while {
        let mut buf = [0_u8; 256];
        matches!(peer2.read(&mut buf), Ok(n) if n > 0)
    } {}

    let naked_save = wait_for_version(&mut redis, b"3");
    assert_eq!(
        &naked_save[0x88..0xa8],
        &[0xff; 32],
        "unequipping armor and bow must clear all stale appearance bytes to 0xff"
    );
    let summary_naked = statstring_from_save(&naked_save);
    assert_eq!(summary_naked.appearance, [0xff; 11]);
    assert_eq!(summary_naked.colors, [0xff; 11]);

    drop(server2.child.stdin.take());
    server2.finish();
}

#[path = "support/native_realm_character.rs"]
mod native_realm_character;
