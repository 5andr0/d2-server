use super::{
    companion_tests::{
        CompanionWire, NAME_INDEX, SEED, check_tcp_generations, companion_generation_archives,
        save_with_companion,
    },
    *,
};

const HEADER: &str = "version\tid\tclass\tlevel\n";
const HIRELINGS: &str = concat!(
    "version\tid\tclass\tlevel\n",
    "0\t42\t4659\t1\n",
    "100\t42\t4660\t7\n",
    "100\t42\t4661\t12\n",
);
const HIRELING_ID: u16 = 42;
const POINT: [i32; 2] = [89, 118];
const EXPANSION_WIRE: CompanionWire = CompanionWire {
    class: [0x34, 0x12],
    string: [0x7c, 0x0d],
};
const CLASSIC_WIRE: CompanionWire = CompanionWire {
    class: [0x33, 0x12],
    string: [0x7c, 0x0d],
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SavedIdentity {
    Alive,
    MissingRow,
    OutOfRange,
    Dead,
    Empty,
}

fn table_save(name: &str, identity: SavedIdentity, pack: bool, expansion: bool) -> Vec<u8> {
    let (seed, name_index, experience) = if identity == SavedIdentity::Empty {
        (0, 0, 0)
    } else {
        (SEED, NAME_INDEX, 0x4433_2211)
    };
    let mut bytes = save_with_companion(name, [seed, experience], name_index, pack);
    let saved_id = match identity {
        SavedIdentity::MissingRow => 43_u16,
        SavedIdentity::OutOfRange => 0x0210,
        _ => HIRELING_ID,
    };
    let flags = u32::from(identity == SavedIdentity::Dead) << 16;
    bytes[0xaf..0xb3].copy_from_slice(&flags.to_le_bytes());
    bytes[0xb9..0xbb].copy_from_slice(&saved_id.to_le_bytes());
    if !expansion {
        assert!(bytes.ends_with(b"jfJM\0\0kf\0"));
        bytes.truncate(bytes.len() - b"jfJM\0\0kf\0".len());
        bytes[36] &= !EXPANSION_STATUS;
        let len = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
    }
    update_checksum(&mut bytes);
    bytes
}

fn open_pair(dir: &Path, saves: &[Vec<u8>; 2]) -> ([AuthorizedPeer; 2], PairedCharacterAdmission) {
    let paths = [dir.join("owner.d2s"), dir.join("sibling.d2s")];
    for (path, image) in paths.iter().zip(saves) {
        fs::write(path, image).unwrap();
    }
    let mut archives = DataSource::open_legacy(dir, true).unwrap();
    let room = AuthoredRoom {
        single_room_neighborhood: true,
        ..FIRST_ROOM
    };
    PairedCharacterAdmission::open_with_prepared_room(
        paths.each_ref().map(|path| path.as_path()),
        HASH,
        TOKEN,
        &mut archives,
        room.spec(Some(AUTHORED_ACT)),
        PEER_ROOM.entry.map(i64::from),
    )
    .unwrap()
}

fn assert_saves(dir: &Path, saves: &[Vec<u8>; 2]) {
    for (name, image) in ["owner.d2s", "sibling.d2s"].into_iter().zip(saves) {
        assert_eq!(&fs::read(dir.join(name)).unwrap(), image);
    }
}

#[test]
fn paired_saved_companion_table_tcp_is_private_and_generation_scoped() {
    let data = companion_generation_archives();
    let sibling = table_save(PEER_NAME, SavedIdentity::Alive, false, true);
    for compression in [Compression::Raw, Compression::Huffman] {
        for identity in [
            SavedIdentity::Alive,
            SavedIdentity::MissingRow,
            SavedIdentity::OutOfRange,
            SavedIdentity::Dead,
            SavedIdentity::Empty,
        ] {
            let saves = [table_save(NAME, identity, true, true), sibling.clone()];
            let (authorized, mut app) = open_pair(data.path(), &saves);
            app.configure_prepared_saved_companion(PRIMARY_CHARACTER, POINT, HIRELINGS)
                .unwrap();
            // Both saved players have the same valid identity in the positive
            // case. The configured seat alone can get the live monster pair.
            check_tcp_generations(
                compression,
                (identity == SavedIdentity::Alive).then_some(EXPANSION_WIRE),
                &authorized,
                &mut app,
            );
            assert_saves(data.path(), &saves);
        }
    }
}

fn owner(connection: u64) -> Peer {
    Peer {
        identity: PRIMARY_CHARACTER,
        connection: ConnectionId(connection),
    }
}

fn observe(
    app: &mut PairedCharacterAdmission,
    frame: u32,
    peer: Peer,
    available: usize,
) -> Vec<(ConnectionId, Vec<u8>)> {
    app.observe_ready_peers_with_budget(frame, &mut std::iter::once(peer), &|recipient| {
        assert_eq!(recipient, peer.connection);
        available
    })
    .into_iter()
    .map(|reply| (reply.to, reply.message.encode()))
    .collect()
}

#[test]
fn paired_saved_companion_table_selects_version_and_reserves_two_slots() {
    let data = companion_generation_archives();
    for (expansion, wire) in [(true, EXPANSION_WIRE), (false, CLASSIC_WIRE)] {
        let saves = [
            table_save(NAME, SavedIdentity::Alive, false, expansion),
            table_save(PEER_NAME, SavedIdentity::Alive, false, expansion),
        ];
        let (_, mut app) = open_pair(data.path(), &saves);
        app.configure_prepared_saved_companion(PRIMARY_CHARACTER, POINT, HIRELINGS)
            .unwrap();
        let first = owner(7);
        assert!(observe(&mut app, 1, first, 2).is_empty());
        assert!(matches!(
            app.load(first).unwrap(),
            ApplicationLoad::ReadyGrouped(_)
        ));
        assert!(observe(&mut app, 2, first, 1).is_empty());
        let (assignment, info) = wire.packet_bytes(1);
        assert_eq!(
            observe(&mut app, 3, first, 2),
            [
                (first.connection, assignment.to_vec()),
                (first.connection, info.to_vec())
            ],
        );
        assert!(observe(&mut app, 4, first, 2).is_empty());

        app.save(first).unwrap();
        let replacement = owner(8);
        assert!(matches!(
            app.load(replacement).unwrap(),
            ApplicationLoad::ReadyGrouped(_)
        ));
        assert!(observe(&mut app, 5, first, 2).is_empty());
        let (assignment, info) = wire.packet_bytes(2);
        assert_eq!(
            observe(&mut app, 6, replacement, 2),
            [
                (replacement.connection, assignment.to_vec()),
                (replacement.connection, info.to_vec()),
            ],
        );
        app.save(first).unwrap();
        assert!(observe(&mut app, 7, replacement, 2).is_empty());
        app.save(replacement).unwrap();
        assert_saves(data.path(), &saves);
    }
}

#[test]
fn paired_saved_companion_table_rejects_ambiguous_rows_and_waits_for_admission() {
    let data = companion_generation_archives();
    let mut owner_save = table_save(NAME, SavedIdentity::Alive, false, true);
    // Keep the header and checksum readable while invalidating the stats section.
    owner_save[STATS_OFFSET] = b'x';
    update_checksum(&mut owner_save);
    let saves = [
        owner_save,
        table_save(PEER_NAME, SavedIdentity::Alive, false, true),
    ];
    let (_, mut app) = open_pair(data.path(), &saves);
    for body in [
        "100\t42\t4660\t7\n100\t42\t4661\t7\n",
        "100\t42\t4661\t12\n100\t42\t4660\t7\n",
        "101\t42\t4660\t7\n",
    ] {
        let invalid = format!("{HEADER}{body}");
        assert!(
            app.configure_prepared_saved_companion(PRIMARY_CHARACTER, POINT, &invalid)
                .is_err(),
            "accepted malformed hireling table {invalid:?}",
        );
    }
    app.configure_prepared_saved_companion(PRIMARY_CHARACTER, POINT, HIRELINGS)
        .unwrap();
    let rejected = owner(7);
    assert!(matches!(
        app.load(rejected).unwrap(),
        ApplicationLoad::Refused(s2c::SystemError { error_code: 4 })
    ));
    assert!(!app.owner_ready_for_load_complete(rejected));
    assert!(observe(&mut app, 1, rejected, 2).is_empty());
    assert_saves(data.path(), &saves);
}
