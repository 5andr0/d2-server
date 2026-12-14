use super::*;

#[path = "initial_alignment_fixture.rs"]
mod fixture;

use fixture::{HIDDEN, WIDTH_2, WIDTH_3, write_alignment_tables};

const PRIMARY: CharacterFixture = CharacterFixture {
    name: "AlignAlpha",
    class_id: 0,
    strength: None,
    ranks: &[(4, 3)],
};
const SECONDARY: CharacterFixture = CharacterFixture {
    name: "AlignBeta",
    ranks: &[(7, 6)],
    ..PRIMARY
};
const PRIMARY_SKILL: [u8; 3] = [5, 0, 3];
const SECONDARY_SKILL: [u8; 3] = [8, 0, 6];
const ORIGINAL_LEVEL: u8 = 1;
const PRIMARY_LEVEL: u8 = 37;
const SECONDARY_LEVEL: u8 = 18;
const PREPARED_ALIGNMENT: &str = "--prepared-owner-alignment-state";

struct OneByteStream(TcpStream);

impl Read for OneByteStream {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        // The compressed reader can otherwise prefetch later transport frames.
        let len = output.len().min(1);
        self.0.read(&mut output[..len])
    }
}

impl Write for OneByteStream {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.0.write(input)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

type AlignmentPeer = Inbound<OneByteStream>;

fn ready(address: SocketAddr, huffman: bool, character: CharacterFixture) -> AlignmentPeer {
    let mut peer = connect_with_stream(address, huffman, OneByteStream);
    send_character_logon(&mut peer, character.name, character.class_id);
    expect_bytes(&mut peer, &CHARACTER_READY);
    expect_character_pong(&mut peer);
    peer
}

#[track_caller]
fn expect_bytes(peer: &mut AlignmentPeer, expected: &[u8]) {
    let mut wire = vec![0; expected.len()];
    peer.read_exact(&mut wire).unwrap();
    assert_eq!(wire, expected);
}

fn name_field(character: CharacterFixture) -> [u8; 16] {
    let mut name = [0; 16];
    name[..character.name.len()].copy_from_slice(character.name.as_bytes());
    name
}

#[track_caller]
fn expect_assignment(
    peer: &mut AlignmentPeer,
    character: CharacterFixture,
    id: u32,
    [x, y]: [u16; 2],
) {
    let mut wire = [0; 26];
    wire[0] = 0x59;
    wire[1..5].copy_from_slice(&id.to_le_bytes());
    wire[5] = character.class_id;
    wire[6..22].copy_from_slice(&name_field(character));
    wire[22..24].copy_from_slice(&x.to_le_bytes());
    wire[24..26].copy_from_slice(&y.to_le_bytes());
    expect_bytes(peer, &wire);
}

#[track_caller]
fn expect_bootstrap(
    peer: &mut AlignmentPeer,
    character: CharacterFixture,
    id: u32,
    alignment: &[u8],
    ranked_skill: [u8; 3],
    [x, y]: [u16; 2],
    room_x: &[u16],
) {
    let before = peer.frames();
    expect_assignment(peer, character, id, [0, 0]);
    let guid = id.to_le_bytes();
    let mut state = alignment.to_vec();
    state[2..6].copy_from_slice(&guid);
    expect_bytes(peer, &state);
    expect_bytes(peer, &[&[0x76, 0][..], &guid].concat());
    expect_bytes(
        peer,
        &[&[0x94, 2][..], &guid, &[0, 0, 1], &ranked_skill].concat(),
    );
    expect_bytes(peer, &[&[0x0b, 0][..], &guid, &[0x5f, 0, 0, 0, 0]].concat());
    for slot in 0..HOTKEY_SLOTS as u8 {
        expect_bytes(peer, &[0x7b, slot, 0, 0, 0xff, 0xff, 0xff, 0xff]);
    }

    expect_bytes(
        peer,
        &[
            0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I seeds.
            0x53, 3, 0, 0, 0, 61, 0, 0, 0, 1, // Timer and eclipse.
        ],
    );
    for &tile in room_x {
        expect_bytes(
            peer,
            &[&[0x07][..], &tile.to_le_bytes(), &[23, 0, 1]].concat(),
        );
    }
    expect_bytes(
        peer,
        &[
            &[0x15, 0][..],
            &guid,
            &x.to_le_bytes(),
            &y.to_le_bytes(),
            &[1],
        ]
        .concat(),
    );
    let compressed = usize::from(peer.is_compressed());
    assert_eq!(peer.frames() - before, compressed, "owner bootstrap group");
    expect_bytes(peer, &[0x04]);
    assert_eq!(
        peer.frames() - before,
        2 * compressed,
        "load-complete group"
    );
    assert_eq!(peer.dropped_frames(), 0);
}

#[track_caller]
fn expect_eof(peer: &mut AlignmentPeer) {
    assert_eq!(peer.read(&mut [0]).unwrap(), 0, "data before EOF");
    assert_eq!(peer.dropped_frames(), 0);
}

#[track_caller]
fn leave(peer: &mut AlignmentPeer) {
    peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
        .unwrap();
    expect_bytes(peer, &[0xb0, 0x05, 0x06]);
    expect_eof(peer);
}

fn fence(peer: &mut AlignmentPeer) {
    expect_character_pong(peer);
    expect_character_pong(peer);
}

fn scalar_command(data: &Path, path: &Path, huffman: bool, enabled: bool) -> Command {
    let mut command = Host::character_command(data, path, huffman, 1);
    command
        .args([
            "--prepared-room",
            "4",
            "0",
            "0",
            "1",
            "1",
            "17",
            "23",
            "87",
            "118",
            "128",
        ])
        .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
        .args(["--prepared-neighborhood", "single-room"]);
    if enabled {
        command.arg(PREPARED_ALIGNMENT);
    }
    command
}

#[test]
fn scalar_initial_alignment_bootstrap_and_refusal_raw_and_huffman() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("authored.d2s");
    let valid = PRIMARY.realm_save(ORIGINAL_LEVEL);
    fs::write(&path, &valid).unwrap();

    for (huffman, width, nosend, enabled, expected) in [
        (false, 2, false, true, WIDTH_2),
        (true, 3, false, true, WIDTH_3),
        (false, 3, true, true, HIDDEN),
        (true, 3, true, true, HIDDEN),
        (false, 2, true, false, WIDTH_2),
        (true, 2, true, false, WIDTH_2),
    ] {
        let data = authored_room::authored_character_archives();
        write_alignment_tables(data.path(), width, nosend);
        let (host, address) = Host::spawn(scalar_command(data.path(), &path, huffman, enabled));
        let mut peer = ready(address, huffman, PRIMARY);
        send_join_act(&mut peer);
        expect_bootstrap(
            &mut peer,
            PRIMARY,
            1,
            expected,
            PRIMARY_SKILL,
            [87, 118],
            &[17],
        );
        fence(&mut peer);
        leave(&mut peer);
        host.finish();
        assert_eq!(fs::read(&path).unwrap(), valid);
    }

    // The full save is well formed, but a fresh flag with trailing sections
    // refuses JoinAct before a player can be published.
    let mut refused = valid.clone();
    refused[36] |= 1;
    finalize_character_save(&mut refused);
    fs::write(&path, &refused).unwrap();
    let data = authored_room::authored_character_archives();
    write_alignment_tables(data.path(), 3, false);
    for huffman in [false, true] {
        let (host, address) = Host::spawn(scalar_command(data.path(), &path, huffman, true));
        let mut peer = ready(address, huffman, PRIMARY);
        let before = peer.frames();
        send_join_act(&mut peer);
        expect_bytes(&mut peer, &[0xb4, 9, 0, 0, 0]);
        assert_eq!(peer.frames() - before, usize::from(huffman));
        expect_eof(&mut peer);
        host.finish();
        assert_eq!(fs::read(&path).unwrap(), refused);
    }
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

fn save_with_roster_level(character: CharacterFixture, level: u8) -> Vec<u8> {
    let mut save = character.realm_save(ORIGINAL_LEVEL);
    let end = STATS_OFFSET + 4;
    assert_eq!(&save[STATS_OFFSET..end], b"gf\xff\x01");
    let stat = CharStat {
        id: 12,
        param: 0,
        value: u32::from(level),
    };
    let encoded = encode_stats(&[stat], |id| (id == 12).then_some((7, 0))).unwrap();
    save.splice(STATS_OFFSET..end, encoded);
    finalize_character_save(&mut save);
    save
}

fn joined(character: CharacterFixture, unit_id: u32, level: u8) -> ServerMessage {
    ServerMessage::PlayerJoined(s2c::PlayerJoined {
        unit_id,
        class_id: character.class_id,
        name: name_field(character).to_vec(),
        level: u16::from(level),
        party_id: u16::MAX,
        zero_1c: 0,
        party_flags: 0,
        guild_flags: 0,
        guild_tag: vec![0, 0],
    })
}

fn party(player_id: u32) -> ServerMessage {
    ServerMessage::AssignParty(s2c::AssignParty {
        player_id,
        party_id: u16::MAX,
    })
}

fn neutral(unit_id: u32) -> ServerMessage {
    ServerMessage::PlayerRelation(s2c::PlayerRelation { unit_id, party: 0 })
}

fn relation(player_id: u32, other_id: u32) -> ServerMessage {
    ServerMessage::RelationUpdate(s2c::RelationUpdate {
        player_id,
        other_id,
        flags: 0,
    })
}

fn party_info(unit_id: u32, level: u8) -> ServerMessage {
    ServerMessage::PartyInfo(s2c::PartyInfo {
        unit_id,
        party_id: u16::MAX,
        level: u16::from(level),
        flags: 0,
        party_flags: 0,
    })
}

#[track_caller]
fn expect_player_event(peer: &mut AlignmentPeer, event_type: u8, character: CharacterFixture) {
    let mut wire = [0; 40];
    wire[..3].copy_from_slice(&[0x5a, event_type, 4]);
    wire[8..24].copy_from_slice(&name_field(character));
    expect_bytes(peer, &wire);
}

#[track_caller]
fn expect_join_event(peer: &mut AlignmentPeer, character: CharacterFixture) {
    expect_player_event(peer, 2, character);
}

#[test]
fn paired_initial_alignment_bootstrap_is_owner_only_raw_and_huffman() {
    let directory = tempfile::tempdir().unwrap();
    let primary_path = directory.path().join("primary.d2s");
    let secondary_path = directory.path().join("secondary.d2s");
    let primary_save = save_with_roster_level(PRIMARY, PRIMARY_LEVEL);
    let secondary_save = save_with_roster_level(SECONDARY, SECONDARY_LEVEL);
    fs::write(&primary_path, &primary_save).unwrap();
    fs::write(&secondary_path, &secondary_save).unwrap();

    for (huffman, width, nosend, expected) in [
        (false, 3, false, WIDTH_3),
        (true, 2, false, WIDTH_2),
        (false, 3, true, HIDDEN),
        (true, 3, true, HIDDEN),
    ] {
        let data = authored_four_room_character_archives();
        write_alignment_tables(data.path(), width, nosend);
        let mut command = prepared_four_room_pair_command(
            data.path(),
            [&primary_path, &secondary_path],
            huffman,
            2,
            90,
        );
        command.arg(PREPARED_ALIGNMENT);
        let (host, address) = Host::spawn(command);
        let mut primary = ready(address, huffman, PRIMARY);
        let mut secondary = ready(address, huffman, SECONDARY);

        send_join_act(&mut primary);
        expect_bootstrap(
            &mut primary,
            PRIMARY,
            1,
            expected,
            PRIMARY_SKILL,
            [89, 117],
            &[17, 18],
        );
        assert_eq!(receive(&mut primary), joined(PRIMARY, 1, PRIMARY_LEVEL));
        assert_eq!(receive(&mut primary), party(1));
        expect_join_event(&mut primary, PRIMARY);
        fence(&mut primary);
        // A setup-stage ping also rejects leakage to the connected sibling
        // before it asks to load a player.
        fence(&mut secondary);

        send_join_act(&mut secondary);
        expect_bootstrap(
            &mut secondary,
            SECONDARY,
            2,
            expected,
            SECONDARY_SKILL,
            [90, 117],
            &[17, 18, 19],
        );
        expect_assignment(&mut primary, SECONDARY, 2, [90, 117]);
        assert_eq!(receive(&mut primary), party_info(2, SECONDARY_LEVEL));
        expect_bytes(&mut primary, &[0x20, 2, 0, 0, 0, 0x0c, 0x12, 0, 0, 0]);
        expect_assignment(&mut secondary, PRIMARY, 1, [89, 117]);
        assert_eq!(receive(&mut secondary), party_info(1, PRIMARY_LEVEL));
        expect_bytes(&mut secondary, &[0x20, 1, 0, 0, 0, 0x0c, 0x25, 0, 0, 0]);
        assert_eq!(receive(&mut primary), joined(SECONDARY, 2, SECONDARY_LEVEL));
        assert_eq!(receive(&mut primary), neutral(2));
        for expected in [
            joined(PRIMARY, 1, PRIMARY_LEVEL),
            joined(SECONDARY, 2, SECONDARY_LEVEL),
            party(1),
            neutral(1),
            relation(1, 2),
            party(2),
            relation(2, 1),
        ] {
            assert_eq!(receive(&mut secondary), expected);
        }
        expect_join_event(&mut primary, SECONDARY);
        expect_join_event(&mut secondary, SECONDARY);
        // Read every expected foreign-reveal and roster packet before the
        // Pongs. No skipped packets can hide an extra owner snapshot.
        fence(&mut primary);
        fence(&mut secondary);

        leave(&mut primary);
        expect_bytes(&mut secondary, &[0x0a, 0, 1, 0, 0, 0, 0x5c, 1, 0, 0, 0]);
        // The leave event follows the roster removal, with no account.
        expect_player_event(&mut secondary, 3, PRIMARY);
        fence(&mut secondary);
        leave(&mut secondary);
        host.finish();
        assert_eq!(fs::read(&primary_path).unwrap(), primary_save);
        assert_eq!(fs::read(&secondary_path).unwrap(), secondary_save);
    }
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}
