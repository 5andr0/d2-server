use super::*;
use d2_gs::movement::UnitUpdate;

const OWNER: CharacterFixture = CharacterFixture {
    name: "LootStrike",
    class_id: 0,
    strength: None,
    ranks: &[(4, 3)],
};
const OBSERVER: CharacterFixture = CharacterFixture {
    name: "LootClaim",
    ranks: &[(7, 6)],
    ..OWNER
};
const TARGET: u32 = 37;
const LOOT: u32 = 0x5566_7788;
const GROUND: [u8; 22] = [
    0x9c, 0x00, 0x16, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0,
    0x00, 0x65, 0x0c, 0x0b, 0xa0, 0x0e, 0x00, 0x2f, 0x4e, 0x0f, 0x04,
];
const BAG_ROOT: &[u8] = b"JM\x10\x00\xa0\x00\x65\x00\x24\x82\x17\xa7\x07\x02";

fn loot_archives() -> tempfile::TempDir {
    let data = authored_four_room_character_archives();
    let mut grid = vec![0; 4 + 32 * 0xf0];
    grid[..4].copy_from_slice(&32_u32.to_le_bytes());
    grid[0x14..0x16].copy_from_slice(&[4, 3]);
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
    data
}

fn expect_bag_root(peer: &mut impl Read, id: u32) {
    let ServerMessage::ItemWorld(item) = receive(peer) else {
        panic!("expected the owner's stored reward");
    };
    assert_eq!((item.action, item.component, item.item_id), (4, 16, id));
    assert_eq!(item.bits.as_slice(), &BAG_ROOT[2..]);
    let decoded = decode_item_bits(&item.bits);
    assert_eq!(decoded.format, Some(101));
    assert_eq!(decoded.base, Some(ItemBase::Code(ItemCode(*b"xqz "))));
    assert_eq!(decoded.mode, Some(ItemMode::Stored));
    assert_eq!(
        decoded.location,
        Some(ItemLocation::Stored {
            body_loc: BodyLoc::None,
            x: 2,
            y: 1,
            page: Some(InvPage::Inventory),
        })
    );
}

fn target_assignment() -> ServerMessage {
    ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: TARGET,
        class_id: 2,
        x: 88,
        y: 117,
        life: 128,
        bits: vec![1],
    })
}

#[test]
fn owner_walks_defeats_claims_and_cold_rejoins_with_own_reward() {
    let data = loot_archives();
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("original.d2s");
    let witness = directory.path().join("observer.d2s");
    let output = directory.path().join("earned.d2s");
    let cold_output = directory.path().join("cold.d2s");
    let original = OWNER.realm_save(1);
    let observer_save = OBSERVER.realm_save(1);
    fs::write(&source, &original).unwrap();
    fs::write(&witness, &observer_save).unwrap();

    let command = |input: &Path, snapshot: &Path, huffman, sessions| {
        let mut command =
            prepared_four_room_pair_command(data.path(), [input, &witness], huffman, sessions, 90);
        command
            .arg("--prepared-encounter")
            .args(["88", "117", "4", "1024", "4096", "64", "1", "0"])
            .args(["--prepared-target", "37", "2", "4", "1", "3"])
            .arg("--prepared-target-loot")
            .args(["1432778632", "xqz", "101", "16", "3", "2", "1"])
            .args(["--prepared-target-loot-lifetime", "1024", "--paired-save-out"])
            .arg(snapshot);
        command
    };
    let (writer, address) = Host::spawn(command(&source, &output, false, 2));
    let mut owner = ready_saved_character(address, false, false, OWNER);
    send_join_act(&mut owner);
    assert_prepared_pair_ready(&mut owner, OWNER, 1, [89, 117], &[17, 18], false);
    assert_eq!(receive(&mut owner), target_assignment());
    let owner_life = ServerMessage::StatWord(s2c::StatWord {
        stat: 6,
        value: 1024,
    });
    assert_eq!(receive(&mut owner), owner_life);

    let mut observer = ready_saved_character(address, false, false, OBSERVER);
    send_join_act(&mut observer);
    assert_prepared_pair_ready(&mut observer, OBSERVER, 2, [90, 117], &[17, 18, 19], false);
    assert_prepared_foreign_player(&mut owner, OBSERVER, 2, [90, 117]);
    assert_prepared_foreign_player(&mut observer, OWNER, 1, [89, 117]);
    assert_eq!(receive(&mut observer), target_assignment());

    for y in [118_u8, 117] {
        let position = Position { x: 89, y: y.into() };
        let walk = ClientMessage::Move(MoveCommand::Walk(position)).encode();
        assert_eq!(walk, [1, 89, 0, y, 0]);
        owner.write_all(&walk).unwrap();
        let mut wire = [0; 22];
        observer.read_exact(&mut wire).unwrap();
        assert_eq!(
            wire,
            [0x16, 22, 0, 1, 0, 1, 0, 0, 0, 89, 0, y, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            ServerMessage::decode(&wire).unwrap(),
            ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                unit_type: 0,
                unit_id: 1,
                position,
            }]))
        );
        expect_character_pong(&mut owner);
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
    owner.write_all(&strike).unwrap();
    for peer in [&mut owner, &mut observer] {
        assert_eq!(
            receive(peer),
            ServerMessage::NpcState(s2c::NpcState {
                unit_id: TARGET,
                message: 9,
                x: 88,
                y: 117,
                life: 40,
                hit_class: 0,
            })
        );
        let mut ground = [0; 22];
        peer.read_exact(&mut ground).unwrap();
        assert_eq!(ground, GROUND);
    }
    let claim = ClientMessage::PickupItem(c2s::PickupItem {
        unit_type: 4,
        unit_id: LOOT,
        to_cursor: 0,
    })
    .encode();
    assert_eq!(
        claim,
        [0x16, 4, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0, 0, 0, 0]
    );
    owner.write_all(&claim).unwrap();
    expect_bag_root(&mut owner, LOOT);
    assert_eq!(
        receive(&mut observer),
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 4,
            unit_id: LOOT,
        })
    );
    leave_character(&mut observer);
    assert_eq!(
        receive(&mut owner),
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 0,
            unit_id: 2,
        })
    );
    wait_for_other_character_to_retire(&mut owner);
    assert!(!output.try_exists().unwrap());
    let before = SystemTime::now();
    leave_character(&mut owner);
    writer.finish();

    let saved = fs::read(&output).unwrap();
    let sections =
        d2_save::save_sections::CountedCharacterSections::parse(&original, |_| None).unwrap();
    let items = sections.items_offset;
    assert_eq!(&original[items..], b"JM\0\0JM\0\0jfkf\0");
    let mut expected = original.clone();
    expected[items + 2..items + 4].copy_from_slice(&1_u16.to_le_bytes());
    expected.splice(items + 4..items + 4, BAG_ROOT.iter().copied());
    finalize_character_save(&mut expected);
    assert_terminal_snapshot(&saved, &expected, &[], before, SystemTime::now());

    let (reader, address) = Host::spawn(command(&output, &cold_output, true, 1));
    let mut restored = ready_saved_character(address, true, false, OWNER);
    send_join_act(&mut restored);
    // The new process allocates saved root 1 during bootstrap, before the new encounter acts.
    assert_character_bootstrap_with_owner_items(&mut restored, OWNER, 1, &[], 0, |peer| {
        expect_bag_root(peer, 1);
    });
    assert_prepared_pair_placement(
        &mut restored,
        1,
        [89, 117],
        &[17, 18],
        s2c::ActTimer {
            index: 3,
            ticks: 61,
            eclipse: 1,
        },
    );
    assert_eq!(receive(&mut restored), target_assignment());
    assert_eq!(receive(&mut restored), owner_life);
    expect_character_pong(&mut restored);
    leave_character(&mut restored);
    reader.finish();
    assert!(!cold_output.try_exists().unwrap());
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&witness).unwrap(), observer_save);
    assert_eq!(fs::read(&output).unwrap(), saved);
}
