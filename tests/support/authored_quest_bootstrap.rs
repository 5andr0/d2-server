use super::*;
use d2_save::save_sections::initialize_empty_v96_save;

const OPT_IN: &str = "--authored-quest-bootstrap";
const MARKED: &str = "QuestMarked";
const EMPTY: &str = "QuestEmpty";

fn fresh_header(name: &str) -> [u8; HEADER_LEN] {
    let mut header = [0; HEADER_LEN];
    header[..4].copy_from_slice(&MAGIC);
    header[4..8].copy_from_slice(&VERSION.to_le_bytes());
    header[20..20 + name.len()].copy_from_slice(name.as_bytes());
    header[36] = 1;
    header[43] = 1;
    finalize_character_save(&mut header);
    header
}

fn authored_save(name: &str, word: u16, full_skill_bar: bool) -> Vec<u8> {
    let header = fresh_header(name);
    let ranks = [u8::from(full_skill_bar); SKILL_COUNT];
    let mut save = initialize_empty_v96_save(&header, &[], &ranks, |_| None).unwrap();
    assert!(save.ends_with(b"JM\0\0JM\0\0"));
    // The active Normal bank starts at 345. Word 9 starts eighteen bytes later.
    save[363..365].copy_from_slice(&word.to_le_bytes());
    if full_skill_bar {
        // All 16 slots bind Attack. With 30 saved ranks the bootstrap crosses 512 bytes.
        save[0x38..0x38 + 4 * HOTKEY_SLOTS].fill(0);
    }
    finalize_character_save(&mut save);
    save
}

fn ready(address: SocketAddr, huffman: bool, name: &str) -> Inbound<TcpStream> {
    let mut peer = connect(address, huffman);
    send_character_logon(&mut peer, name, 0);
    expect_classic_ready(&mut peer, false);
    peer
}

#[track_caller]
fn expect_bytes(peer: &mut Inbound<TcpStream>, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    peer.read_exact(&mut actual).unwrap();
    assert_eq!(actual, expected);
}

#[track_caller]
fn join(
    peer: &mut Inbound<TcpStream>,
    name: &str,
    unit_id: u32,
    records: Option<(u16, u16)>,
    full_skill_bar: bool,
) {
    let before = peer.frames();
    send_join_act(peer);
    let ServerMessage::CreatePlayer(owner) = receive(peer) else {
        panic!("missing assignment for {name}");
    };
    let mut name_field = [0; 16];
    name_field[..name.len()].copy_from_slice(name.as_bytes());
    assert_eq!(owner.name.as_slice(), name_field.as_slice());
    assert_eq!(owner.unit_id, unit_id);
    assert_eq!(receive(peer).opcode(), 0xaa);
    assert_eq!(receive(peer).opcode(), 0x76);
    let ServerMessage::BaseSkillLevels(skills) = receive(peer) else {
        panic!("missing saved ranks for {name}");
    };
    assert_eq!(
        skills.skills.len(),
        1 + usize::from(full_skill_bar) * SKILL_COUNT
    );

    if let Some((owner_word, game_word)) = records {
        let mut picks = [1; 37];
        // Extended table row 9 is internal quest 8, saved record 9.
        picks[9] = u8::from(game_word == 0);
        expect_bytes(peer, &[0x5e]);
        expect_bytes(peer, &picks);

        let mut owner_bank = [0; 96];
        owner_bank[18..20].copy_from_slice(&owner_word.to_le_bytes());
        expect_bytes(peer, &[0x28, 6, 0, 0, 0, 0, 0]);
        expect_bytes(peer, &owner_bank);

        let mut game_bank = [0; 96];
        game_bank[18..20].copy_from_slice(&game_word.to_le_bytes());
        expect_bytes(peer, &[0x29]);
        expect_bytes(peer, &game_bank);
    }

    expect_bytes(peer, &[0x0b, 0]);
    expect_bytes(peer, &unit_id.to_le_bytes());
    expect_bytes(peer, &[0x5f, 0, 0, 0, 0]);
    if full_skill_bar {
        for slot in 0..HOTKEY_SLOTS as u8 {
            expect_bytes(peer, &[0x7b, slot, 0, 0, 0xff, 0xff, 0xff, 0xff]);
            // The prefix is 392 bytes. Fifteen hotkeys fit exactly in group one.
            let groups = 1 + usize::from(slot == 15);
            assert_eq!(
                peer.frames() - before,
                groups * usize::from(peer.is_compressed())
            );
        }
    }
    assert_eq!(peer.dropped_frames(), 0);
}

#[test]
fn fresh_initialization_and_authored_quest_bootstrap_are_incompatible() {
    let data = authored_room::authored_character_archives();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("fresh.d2s");
    let template = dir.path().join("template.d2s");
    let output = dir.path().join("result.d2s");
    fs::write(&source, fresh_header(EMPTY)).unwrap();
    fs::write(&template, authored_save(MARKED, 0, false)).unwrap();
    let mut command = Host::character_command(data.path(), &source, false, 1);
    command
        .arg(OPT_IN)
        .arg("--initialize-fresh")
        .arg(&template)
        .arg("--save-out")
        .arg(&output);
    assert_host_startup_rejected(
        command,
        "--authored-quest-bootstrap requires an initialized save",
    );
    assert!(!output.exists());
}

#[test]
fn scalar_first_owner_and_default_output() {
    let data = authored_room::authored_character_archives();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("solo.d2s");
    for huffman in [false, true] {
        for (word, records) in [(0, Some((0, 0))), (1, Some((1, 0xa000))), (0x6001, None)] {
            let save = authored_save(MARKED, word, false);
            fs::write(&path, &save).unwrap();
            let mut command = Host::character_command(data.path(), &path, huffman, 1);
            if records.is_some() {
                command.arg(OPT_IN);
            }
            let (server, address) = Host::spawn(command);
            let mut peer = ready(address, huffman, MARKED);
            join(&mut peer, MARKED, 1, records, false);
            receive_ordinary_act_one(&mut peer);
            assert_repeat_join_act_is_ignored(&mut peer);
            expect_character_pong(&mut peer);
            leave_character(&mut peer);
            server.finish();
            assert_eq!(fs::read(&path).unwrap(), save);
        }
    }
}

#[test]
fn paired_late_owner_and_rejoin_keep_private_and_game_records() {
    let data = authored_room::authored_character_archives();
    let dir = tempfile::tempdir().unwrap();
    let primary = dir.path().join("empty.d2s");
    let secondary = dir.path().join("marked.d2s");
    let empty_save = authored_save(EMPTY, 0, false);
    let marked_save = authored_save(MARKED, 0x6001, true);
    fs::write(&primary, &empty_save).unwrap();
    fs::write(&secondary, &marked_save).unwrap();
    for huffman in [false, true] {
        let empty = (EMPTY, 1, 0, false);
        let marked = (MARKED, 2, 1, true);
        for (first, later, game_word) in [(marked, empty, 0xa000), (empty, marked, 0)] {
            let mut command =
                Host::character_pair_command(data.path(), &primary, &secondary, huffman, 3);
            command.arg(OPT_IN);
            let (server, address) = Host::spawn(command);
            let (first_name, first_id, first_word, first_full) = first;
            let (late_name, late_id, late_word, late_full) = later;
            // Authenticate the late owner first. Only the first successful JoinAct can pick.
            let mut late_peer = ready(address, huffman, late_name);
            let mut founder = ready(address, huffman, first_name);
            join(
                &mut founder,
                first_name,
                first_id,
                Some((first_word, game_word)),
                first_full,
            );
            expect_character_pong(&mut late_peer);
            join(
                &mut late_peer,
                late_name,
                late_id,
                Some((late_word, game_word)),
                late_full,
            );
            expect_character_pong(&mut founder);
            leave_character(&mut late_peer);
            wait_for_other_character_to_retire(&mut founder);
            let mut rejoined = ready(address, huffman, late_name);
            join(
                &mut rejoined,
                late_name,
                late_id,
                Some((late_word, game_word)),
                late_full,
            );
            assert_repeat_join_act_is_ignored(&mut rejoined);
            expect_character_pong(&mut founder);
            leave_character(&mut rejoined);
            leave_character(&mut founder);
            server.finish();
            assert_eq!(fs::read(&primary).unwrap(), empty_save);
            assert_eq!(fs::read(&secondary).unwrap(), marked_save);
        }
    }
}

#[test]
fn refused_and_admitted_unsupported_owner_have_distinct_game_effects() {
    let data = authored_room::authored_character_archives();
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.d2s");
    let second = dir.path().join("second.d2s");
    fs::write(&second, authored_save(MARKED, 0x6001, false)).unwrap();
    for huffman in [false, true] {
        for corrupt in [false, true] {
            // 0x2001 restores to 1, but its raw input is outside the authored domain.
            let mut save = authored_save(EMPTY, 0x2001, false);
            if corrupt {
                save[335] = 0;
                finalize_character_save(&mut save);
            }
            fs::write(&first, &save).unwrap();
            let mut command =
                Host::character_pair_command(data.path(), &first, &second, huffman, 2);
            command.arg(OPT_IN);
            let (server, address) = Host::spawn(command);
            let mut marked = ready(address, huffman, MARKED);
            let mut other = ready(address, huffman, EMPTY);
            if corrupt {
                send_join_act(&mut other);
                expect_bytes(&mut other, &[0xb4, 2, 0, 0, 0]);
                assert_eq!(other.read(&mut [0]).unwrap(), 0);
            } else {
                join(&mut other, EMPTY, 1, None, false);
                expect_character_pong(&mut other);
            }
            expect_character_pong(&mut marked);
            join(
                &mut marked,
                MARKED,
                2,
                corrupt.then_some((1, 0xa000)),
                false,
            );
            if !corrupt {
                expect_character_pong(&mut other);
                leave_character(&mut other);
            }
            leave_character(&mut marked);
            server.finish();
        }

        fs::write(&first, authored_save(EMPTY, 0x2001, false)).unwrap();
        let mut command = Host::character_pair_command(data.path(), &first, &second, huffman, 3);
        command.arg(OPT_IN);
        let (server, address) = Host::spawn(command);
        let mut founder = ready(address, huffman, MARKED);
        let mut other = ready(address, huffman, EMPTY);
        join(&mut founder, MARKED, 2, Some((1, 0xa000)), false);
        expect_character_pong(&mut other);

        // Quest publication stops when the game admits this unsupported owner.
        join(&mut other, EMPTY, 1, None, false);
        expect_character_pong(&mut other);
        expect_character_pong(&mut founder);
        leave_character(&mut founder);
        wait_for_other_character_to_retire(&mut other);

        let mut rejoined = ready(address, huffman, MARKED);
        join(&mut rejoined, MARKED, 2, None, false);
        expect_character_pong(&mut rejoined);
        expect_character_pong(&mut other);
        leave_character(&mut rejoined);
        leave_character(&mut other);
        server.finish();
    }
}
