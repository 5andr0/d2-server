use d2_items::{item_codec::{Extended, F_JUSTSAVED, F_SOCKETED, MODE_EQUIP, MODE_SOCKETED, Quality}};
use d2_save::{item_save::{ItemInventoryFootprint, read_validated_player_items}, save_header::SavedSkillSelection};
use d2_items::items::ItemStop;

use super::*;

#[path = "prepared_equipped_fixture.rs"]
mod fixture;

use fixture::*;

const CHARACTER: CharacterFixture = CharacterFixture {
    name: "EquipWitness",
    class_id: 0,
    strength: None,
    ranks: &[(4, 3)],
};
const SKILL: u16 = 5;
const PLAYER_ID: u32 = 1;
const PLACEMENT: [u8; 39] = [
    0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I seeds.
    0x53, 3, 0, 0, 0, 61, 0, 0, 0, 1, // Timer and eclipse.
    0x07, 17, 0, 23, 0, 1, // Room at tile (17, 23).
    0x15, 0, 1, 0, 0, 0, 87, 0, 118, 0, 1, // Player 1 at subtile (87, 118).
];

fn item_tables(item_types: &[u8]) -> ItemSaveTables {
    ItemSaveTables::from_tables(
        &Table::parse("itemstatcost", STAT_COST),
        &Table::parse("itemtypes", item_types),
        &Table::parse("weapons", b"code\ttype\n"),
        &Table::parse("armor", b"code\ttype\n"),
        &Table::parse("misc", MISC),
    )
    .unwrap()
}

fn equipped(body: BodyLoc, code: [u8; 4]) -> Item {
    Item {
        flags: F_COMPACT | F_IDENTIFIED | F_JUSTSAVED,
        format: FORMAT,
        mode: MODE_EQUIP,
        ground: None,
        body_loc: u32::from(body.raw()),
        x: 0,
        y: 0,
        page: 0,
        ear: None,
        code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    }
}

fn socket_graph() -> Item {
    let mut child = equipped(BodyLoc::None, NON_BODY_CODE);
    child.mode = MODE_SOCKETED;
    let mut root = equipped(BodyLoc::Head, EQUIPPED_CODE);
    root.flags = F_IDENTIFIED | F_SOCKETED;
    root.socketed.push(child);
    root.ext = Some(Extended {
        n_socketed: 1,
        seed: 1,
        ilvl: 1,
        quality: Quality::Superior(0),
        gfx: None,
        auto_affix: None,
        runeword: None,
        defense: None,
        max_dur: None,
        cur_dur: None,
        gold: None,
        quantity: None,
        sockets: Some(1),
        set_mask: None,
        lists: vec![Vec::new()],
    });
    root
}

fn authored_save(records: &[Item], right_ordinal: u16) -> (Vec<u8>, usize) {
    let mut save = CHARACTER.realm_save(1);
    save[0x24] = 0;
    assert!(save.ends_with(b"JM\0\0JM\0\0jfkf\0"));
    let inventory = save.len() - b"JM\0\0JM\0\0jfkf\0".len();
    save.truncate(inventory + 2);
    save.extend(u16::try_from(records.len()).unwrap().to_le_bytes());
    let tables = item_tables(ITEM_TYPES);
    for record in records {
        write_item(&mut save, record, &tables).unwrap();
    }
    save.extend_from_slice(b"JM\0\0");

    for slot in 0..HOTKEY_SLOTS {
        set_fixture_hotkey(&mut save, slot, [0xff, 0xff, 0, 0]);
    }
    set_fixture_hotkey(&mut save, 0, [0, 0x80, 0, 0]);
    for hand in save[0x78..0x88].chunks_exact_mut(4) {
        hand.copy_from_slice(&[0xff, 0xff, 0, 0]);
    }
    save[0x78..0x7a].copy_from_slice(&SKILL.to_le_bytes()); // Left has no item ordinal.
    save[0x7c..0x7e].copy_from_slice(&SKILL.to_le_bytes());
    save[0x7e..0x80].copy_from_slice(&right_ordinal.to_le_bytes());
    finalize_character_save(&mut save);
    (save, inventory)
}

#[test]
fn v96_fixtures_match_saved_spans_and_equipped_wire_fields() {
    let tables = item_tables(ITEM_TYPES);
    assert_eq!(
        tables.compact_pickup_footprint(EQUIPPED_CODE),
        Some(ItemInventoryFootprint {
            width: 1,
            height: 1
        })
    );
    assert_eq!(
        tables.compact_pickup_footprint(NON_BODY_CODE),
        tables.compact_pickup_footprint(EQUIPPED_CODE)
    );
    assert_eq!(tables.item_component(EQUIPPED_CODE), Some(COMPONENT));
    for ordinal in [1, 2] {
        let item = equipped(BodyLoc::Head, EQUIPPED_CODE);
        let (save, inventory) = authored_save(std::slice::from_ref(&item), ordinal);
        let header = SaveHeader::parse(&save).unwrap();
        assert_eq!(header.status, 0);
        assert_eq!(
            header.selected_skills[..2],
            [
                SavedSkillSelection {
                    skill_word: SKILL,
                    item_index: 0
                },
                SavedSkillSelection {
                    skill_word: SKILL,
                    item_index: ordinal
                },
            ]
        );
        assert_eq!(&save[inventory..inventory + 4], b"JM\x01\0");
        let parsed = read_validated_player_items(&save, inventory, &tables).unwrap();
        let [record] = parsed.records.as_slice() else {
            panic!("expected exactly one saved player record");
        };
        assert_eq!(record.parent, None);
        assert_eq!(record.item, item);
        assert_eq!(record.bytes, inventory + 4..inventory + 18);
        assert_eq!(&save[record.bytes.clone()], &SAVE_RECORD);
        assert_eq!(parsed.inventory, inventory..record.bytes.end);
        assert_eq!(&save[parsed.corpse], b"JM\0\0");
    }

    let (save, inventory) = authored_save(&[socket_graph()], 1);
    let graph = read_validated_player_items(&save, inventory, &tables).unwrap();
    let [root, child] = graph.records.as_slice() else {
        panic!("expected a saved socket parent and one child");
    };
    assert_eq!(&save[inventory..inventory + 4], b"JM\x01\0");
    assert_eq!((root.parent, child.parent), (None, Some(0)));
    assert_eq!(root.bytes.end, child.bytes.start);
    assert_eq!(child.item.mode, MODE_SOCKETED);

    assert_equip(&EQUIP_PACKET, 1);

    let eligible_footprint = tables.compact_pickup_footprint(EQUIPPED_CODE);
    for (reachable, expected_component) in [(true, None), (false, Some(COMPONENT))] {
        let variant = item_tables(&item_types_with_duplicate_aux(reachable));
        assert_eq!(
            variant.compact_pickup_footprint(EQUIPPED_CODE),
            eligible_footprint
        );
        assert_eq!(
            variant.compact_head_component(EQUIPPED_CODE),
            expected_component
        );
    }
}

fn authored_archives(item_types: &[u8]) -> tempfile::TempDir {
    let data = authored_room::authored_character_archives();
    write_item_archive(data.path(), item_types);
    data
}

fn command(data: &Path, save: &Path, huffman: bool, sessions: usize, enabled: bool) -> Command {
    let mut command = Host::character_command(data, save, huffman, sessions);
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
        command.arg("--prepared-equipped-root");
    }
    command
}

#[track_caller]
fn expect_bytes<const N: usize>(peer: &mut Inbound<TcpStream>, expected: &[u8; N]) -> [u8; N] {
    let mut bytes = [0; N];
    peer.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, expected);
    bytes
}

#[track_caller]
fn assert_equip(wire: &[u8; 25], item_id: u32) {
    let ServerMessage::ItemOwned(packet) = ServerMessage::decode(wire).unwrap() else {
        panic!("expected an owner item envelope");
    };
    assert_eq!(
        (
            packet.action,
            packet.component,
            packet.item_id,
            packet.owner_type,
            packet.owner_id
        ),
        (0x06, COMPONENT, item_id, 0, PLAYER_ID)
    );
    let bits = decode_item_bits(&packet.bits);
    assert_eq!(bits.format, Some(FORMAT as u16));
    assert_eq!(bits.mode, Some(ItemMode::Equip));
    assert_eq!(
        bits.location,
        Some(ItemLocation::Stored {
            body_loc: BodyLoc::Head,
            x: 0,
            y: 0,
            page: None
        })
    );
    assert_eq!(bits.base, Some(ItemBase::Code(ItemCode(EQUIPPED_CODE))));
    assert_eq!(bits.stop, Some(ItemStop::Tables));
    assert_eq!(bits.tail_bit, 92);
    assert!(bits.complete.is_none());
}

fn begin_load(address: SocketAddr, huffman: bool) -> (Inbound<TcpStream>, usize) {
    let mut peer = connect(address, huffman);
    send_character_logon(&mut peer, CHARACTER.name, CHARACTER.class_id);
    expect_classic_ready(&mut peer, false);
    let before_bootstrap = peer.frames();
    let before_dropped = peer.dropped_frames();
    // Check decoded readiness silence so bytes already in the reader's
    // current frame cannot be mistaken for the first JoinAct response.
    peer.get_mut().set_nonblocking(true).unwrap();
    let quiet = peer.read(&mut [0]);
    peer.get_mut().set_nonblocking(false).unwrap();
    assert!(
        matches!(quiet, Err(error) if error.kind() == io::ErrorKind::WouldBlock),
        "unexpected bootstrap output before JoinAct"
    );
    assert_eq!(peer.frames(), before_bootstrap);
    assert_eq!(peer.dropped_frames(), before_dropped);
    send_join_act(&mut peer);
    (peer, before_bootstrap)
}

#[track_caller]
fn load_equipped(
    address: SocketAddr,
    huffman: bool,
    expected_item_id: Option<u32>,
    placement: &[u8; 39],
) -> Inbound<TcpStream> {
    let (mut peer, before_bootstrap) = begin_load(address, huffman);
    let mut name = vec![0; 16];
    name[..CHARACTER.name.len()].copy_from_slice(CHARACTER.name.as_bytes());
    for expected in [
        ServerMessage::CreatePlayer(s2c::CreatePlayer {
            unit_id: PLAYER_ID,
            class_id: CHARACTER.class_id,
            name,
            x: 0,
            y: 0,
        }),
        ServerMessage::AddState(s2c::AddState {
            unit_type: 0,
            unit_id: PLAYER_ID,
            stats: vec![0x69, 0x59, 0xf9, 0xff, 0x1f],
        }),
        ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
            unit_type: 0,
            unit_id: PLAYER_ID,
        }),
        ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
            unit_id: PLAYER_ID,
            skills: vec![
                s2c::SkillLevel { skill: 0, level: 1 },
                s2c::SkillLevel {
                    skill: SKILL,
                    level: 3,
                },
            ],
        }),
        ServerMessage::GameHandshake(s2c::GameHandshake {
            unit_type: 0,
            unit_id: PLAYER_ID,
        }),
        ServerMessage::PortalFlags(s2c::PortalFlags { flags: 0 }),
    ] {
        assert_eq!(receive(&mut peer), expected);
    }
    if let Some(item_id) = expected_item_id {
        let mut packet = EQUIP_PACKET;
        packet[4..8].copy_from_slice(&item_id.to_le_bytes());
        assert_equip(&expect_bytes(&mut peer, &packet), item_id);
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
    // Both hand replay slots are empty with this equipped save. Exact remaining
    // bytes also exclude extra item, stat and skill-quantity packets.
    expect_bytes(&mut peer, placement);
    assert_eq!(peer.frames() - before_bootstrap, usize::from(huffman));
    expect_bytes(&mut peer, &[0x04]);
    assert_eq!(peer.frames() - before_bootstrap, 2 * usize::from(huffman));
    peer
}

#[track_caller]
fn accepted(address: SocketAddr, huffman: bool, expected_item_id: Option<u32>) {
    let mut peer = load_equipped(address, huffman, expected_item_id, &PLACEMENT);
    if let Some(source) = expected_item_id {
        peer.write_all(
            &ClientMessage::SelectSkill(c2s::SelectSkill {
                skill: SKILL,
                hand: 0,
                source,
            })
            .encode(),
        )
        .unwrap();
        // Two Pongs fence any reply from trying to select this ranked skill
        // through the equipped item's GUID.
        expect_character_pong(&mut peer);
    }
    expect_character_pong(&mut peer);
    leave_character(&mut peer);
}

#[track_caller]
fn refused(address: SocketAddr, huffman: bool) {
    let (mut peer, before_bootstrap) = begin_load(address, huffman);
    let bytes = expect_bytes(&mut peer, &[0xb4, 7, 0, 0, 0]);
    assert_eq!(
        ServerMessage::decode(&bytes).unwrap(),
        ServerMessage::SystemError(s2c::SystemError { error_code: 7 })
    );
    assert_eq!(
        peer.read(&mut [0]).unwrap(),
        0,
        "data after JoinAct refusal"
    );
    assert_eq!(peer.frames() - before_bootstrap, usize::from(huffman));
    assert_eq!(peer.dropped_frames(), 0);
}

#[test]
fn scalar_prepared_equipped_root_admission_raw_and_huffman() {
    let data = authored_archives(ITEM_TYPES);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("authored.d2s");
    let head = || equipped(BodyLoc::Head, EQUIPPED_CODE);
    let (matching, _) = authored_save(&[head()], 1);
    let (wrong_ordinal, _) = authored_save(&[head()], 2);
    let wrong_body = authored_save(&[equipped(BodyLoc::Torso, EQUIPPED_CODE)], 1);
    let wrong_type = authored_save(&[equipped(BodyLoc::Head, NON_BODY_CODE)], 1);
    let ambiguous = authored_save(&[head(), head()], 1);
    let socketed = authored_save(&[socket_graph()], 1);
    let missing_root = authored_save(&[], 1);

    // Each process pins one input and one transport at startup. Reuse the
    // matching input for default-off, flagged Raw, and a fresh Huffman process.
    fs::write(&input, &matching).unwrap();
    for (huffman, enabled, ids) in [
        (false, false, &[None][..]),
        (false, true, &[Some(1), Some(2)][..]),
        (true, true, &[Some(1), Some(2)][..]),
    ] {
        let (host, address) =
            Host::spawn(command(data.path(), &input, huffman, ids.len(), enabled));
        for &id in ids {
            accepted(address, huffman, id);
            assert_eq!(fs::read(&input).unwrap(), matching);
        }
        host.finish();
        assert_eq!(fs::read(&input).unwrap(), matching);
    }

    // A wrong saved right-hand ordinal stays unresolved. It has no bearing
    // on publication of the actual carried root at ordinal 1.
    fs::write(&input, &wrong_ordinal).unwrap();
    let (host, address) = Host::spawn(command(data.path(), &input, true, 1, true));
    accepted(address, true, Some(1));
    host.finish();
    assert_eq!(fs::read(&input).unwrap(), wrong_ordinal);

    let tables = item_tables(ITEM_TYPES);
    for (case, (fixture, inventory), huffman) in [
        ("wrong body slot", wrong_body, false),
        ("non-body type", wrong_type, true),
        ("duplicate roots in one slot", ambiguous, true),
        ("socket parent and child", socketed, false),
        ("missing carried root", missing_root, true),
    ] {
        read_validated_player_items(&fixture, inventory, &tables)
            .unwrap_or_else(|error| panic!("{case}: expected a structurally valid save: {error}"));
        fs::write(&input, &fixture).unwrap();
        let (host, address) = Host::spawn(command(data.path(), &input, huffman, 1, true));
        refused(address, huffman);
        host.finish();
        assert_eq!(fs::read(&input).unwrap(), fixture, "{case}");
    }

    // Keep the accepted save identical and change only the inherited type metadata.
    let ambiguous_data = authored_archives(&item_types_with_duplicate_aux(true));
    fs::write(&input, &matching).unwrap();
    let (host, address) = Host::spawn(command(ambiguous_data.path(), &input, true, 1, true));
    refused(address, true);
    host.finish();
    assert_eq!(fs::read(&input).unwrap(), matching);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

fn equipped_level_archives() -> tempfile::TempDir {
    let data = authored_level_entry::authored_archives();
    let names = [
        r"data\global\excel\levels.bin",
        r"data\global\excel\leveldefs.bin",
        r"data\global\excel\lvlprest.bin",
        r"DATA\GLOBAL\TILES\generated\level-entry-outside.ds1",
    ];
    let geometry = {
        let mut archives = LegacyArchives::open(data.path(), true).unwrap();
        names.map(|name| archives.read(name).unwrap().unwrap().bytes)
    };
    // Both individual fixtures populate d2exp.mpq. Keep the four generated
    // geometry members alongside the three generated item table overlays.
    let mut members: Vec<_> = names
        .into_iter()
        .zip(geometry.iter().map(Vec::as_slice))
        .collect();
    members.extend([
        (r"data\global\excel\itemtypes.txt", ITEM_TYPES),
        (r"data\global\excel\misc.txt", MISC),
        (r"data\global\excel\itemstatcost.txt", STAT_COST),
    ]);
    authored_room::write_archive(data.path().join("d2exp.mpq"), &members);
    data
}

#[track_caller]
fn equipped_level_move(peer: &mut Inbound<TcpStream>, x: u16, expected: &[u8]) {
    let before = peer.frames();
    peer.write_all(&ClientMessage::Move(MoveCommand::Walk(Position { x, y: 145 })).encode())
        .unwrap();
    let mut actual = [0; 38];
    let actual = &mut actual[..expected.len()];
    peer.read_exact(actual).unwrap();
    assert_eq!(&*actual, expected);
    assert_eq!(peer.frames() - before, usize::from(peer.is_compressed()));
    // Catch any trailing packet in this decoded group or a following group.
    for _ in 0..2 {
        expect_character_pong(peer);
    }
}

#[test]
fn scalar_equipped_root_and_level_link_share_one_admission() {
    const TOWN_PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, 0x53, 3, 0, 0, 0, 61, 0, 0,
        0, 1, 0x07, 20, 0, 29, 0, 1, 0x15, 0, 1, 0, 0, 0, 100, 0, 145, 0, 1,
    ];
    let data = equipped_level_archives();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("joint-equipped-level.d2s");
    let head = equipped(BodyLoc::Head, EQUIPPED_CODE);
    let (mut original, inventory) = authored_save(&[head], 1);
    assert_eq!(&original[713..717], &[0x01, 0x77, 0x34, 0x00]);
    original[741] = 0x62; // Normal difficulty, secondary NPC introduction bank.
    finalize_character_save(&mut original);
    assert_eq!(&original[inventory + 4..inventory + 18], &SAVE_RECORD);
    fs::write(&input, &original).unwrap();

    for huffman in [false, true] {
        let mut command = Host::character_command(data.path(), &input, huffman, 2);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "20",
                "29",
                "100",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"])
            .arg("--prepared-equipped-root")
            .args([
                "--prepared-level-link",
                "2",
                "0",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "128",
                "100",
                "145",
                "99",
                "145",
            ]);
        let (host, address) = Host::spawn(command);
        for item_id in [1, 2] {
            let mut peer = load_equipped(address, huffman, Some(item_id), &TOWN_PLACEMENT);
            expect_character_pong(&mut peer);
            equipped_level_move(&mut peer, 99, authored_level_entry::LEAVE_TOWN.0);
            equipped_level_move(&mut peer, 100, authored_level_entry::ENTER_TOWN.0);
            leave_character(&mut peer);
            assert_eq!(peer.dropped_frames(), 0);
            assert_eq!(fs::read(&input).unwrap(), original);
        }
        host.finish();
        assert_eq!(fs::read(&input).unwrap(), original);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
