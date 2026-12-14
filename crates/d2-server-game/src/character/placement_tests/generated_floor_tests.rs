use super::*;
use crate::preset_resources::fixtures::authored_weighted_floor_archives;

const ENTRIES: [[u16; 2]; 2] = [[93, 123], [103, 123]];
const ACT: PreparedActSpec = PreparedActSpec {
    map_seed: 0x8123_4567,
    object_seed: 0xfedc_ba98,
    environment_cycle: 3,
    environment_ticks: 61,
    eclipse: true,
};

fn specification() -> PreparedRoomSpec {
    PreparedRoomSpec {
        variant: PreparedPresetVariant::Seeded(AuthoredPresetStartSeed(2)),
        crop: [0..5, 0..3],
        tile_origin: [17, 23],
        entry: ENTRIES[0].map(i64::from),
        blocking_mask: 0x80,
        act: Some(ACT),
        single_room_neighborhood: true,
        encounter: None,
    }
}

struct FloorFixture {
    archives: tempfile::TempDir,
    saves: tempfile::TempDir,
    originals: [Vec<u8>; 2],
}

impl FloorFixture {
    fn new() -> Self {
        let fixture = Self {
            archives: authored_weighted_floor_archives(1),
            saves: tempfile::tempdir().unwrap(),
            originals: [saved_character(NAME), saved_character(PEER_NAME)],
        };
        for (path, image) in fixture.paths().iter().zip(&fixture.originals) {
            assert_eq!(image[36] & 0x20, 0);
            fs::write(path, image).unwrap();
        }
        fixture
    }

    fn paths(&self) -> [std::path::PathBuf; 2] {
        ["first.d2s", "second.d2s"].map(|file| self.saves.path().join(file))
    }

    fn open(
        &self,
        spec: PreparedRoomSpec,
        entry: [i64; 2],
    ) -> io::Result<([AuthorizedPeer; 2], PairedCharacterAdmission)> {
        let paths = self.paths();
        let mut archives = DataSource::open_legacy(self.archives.path(), false).unwrap();
        PairedCharacterAdmission::open_with_generated_floor(
            paths.each_ref().map(|p| p.as_path()),
            HASH,
            TOKEN,
            &mut archives,
            spec,
            entry,
        )
    }

    fn pair(&self) -> ([AuthorizedPeer; 2], PairedCharacterAdmission) {
        self.open(specification(), ENTRIES[1].map(i64::from))
            .unwrap()
    }

    fn check_files(&self) {
        assert_eq!(fs::read_dir(self.saves.path()).unwrap().count(), 2);
        for (path, image) in self.paths().iter().zip(&self.originals) {
            assert_eq!(&fs::read(path).unwrap(), image);
        }
    }
}

#[test]
fn generated_floor_slab_population_and_generation_identity() {
    let fixture = FloorFixture::new();
    let (_, mut first) = fixture.pair();
    let (_, mut other) = fixture.pair();
    let peers = [
        Peer {
            identity: PRIMARY_CHARACTER,
            connection: ConnectionId(41),
        },
        Peer {
            identity: SECONDARY_CHARACTER,
            connection: ConnectionId(42),
        },
    ];
    let replacement = Peer {
        connection: ConnectionId(51),
        ..peers[0]
    };
    for app in [&mut first, &mut other] {
        let rooms = app.owner_rooms.as_ref().unwrap();
        assert!(Arc::ptr_eq(&rooms[0].prepared, &rooms[1].prepared));
        let slab = &rooms[0].prepared.collision;
        assert_eq!(slab.rows().len(), 15);
        assert!(slab.rows().all(|row| row.len() == 25));
        // Seeded town 1, start 2. Weighted ranks are 0, 0, 2 at x=1,2,3.
        // The reverse-order weight-two DT1 marks only the first tile's top left.
        for y in 114..=130 {
            for x in 84..=110 {
                let inside = (85..110).contains(&x) && (115..130).contains(&y);
                let expected = inside.then_some(if [x, y] == [90, 120] { 0x80 } else { 0 });
                assert_eq!(
                    slab.mask_at_world_subtile([x, y]),
                    expected,
                    "world cell ({x},{y})"
                );
            }
        }

        assert!(!app.owner_ready_for_load_complete(peers[0]));
        let load = |app: &mut PairedCharacterAdmission, peer| {
            let ApplicationLoad::ReadyGrouped(packets) = app.load(peer).unwrap() else {
                panic!("expected owner bootstrap")
            };
            assert!(packets.iter().all(|packet| packet.opcode() != 0x04));
        };
        load(app, peers[0]);
        assert!(
            !app.owner_ready_for_load_complete(peers[0]),
            "committing placement must precede population"
        );
        assert!(app.advance(1, &[]).unwrap().is_empty());
        assert!(app.owner_ready_for_load_complete(peers[0]));
        assert!(!app.owner_ready_for_load_complete(peers[1]));
        load(app, peers[1]);
        assert!(
            app.owner_ready_for_load_complete(peers[1]),
            "late owner must see the same populated room"
        );
        assert_eq!(
            paired_positions(app),
            [
                Some((peers[0], 1, ENTRIES[0])),
                Some((peers[1], 2, ENTRIES[1]))
            ]
        );
    }

    // The two worlds have identical room IDs, coordinates, units, and peer generations.
    // Replace only the prepared geometry with the other generation's genuine geometry.
    let other_room = Arc::clone(&other.owner_rooms.as_ref().unwrap()[0].prepared);
    let slot = &mut first.owner_rooms.as_mut().unwrap()[0].prepared;
    assert!(!Arc::ptr_eq(slot, &other_room));
    let original = std::mem::replace(slot, other_room);
    assert!(!first.owner_ready_for_load_complete(peers[0]));
    assert!(first.owner_ready_for_load_complete(peers[1]));
    first.owner_rooms.as_mut().unwrap()[0].prepared = original;
    assert!(first.owner_ready_for_load_complete(peers[0]));

    let player = first.slots[0].player.as_mut().unwrap();
    let actual_id = std::mem::replace(&mut player.unit_id, NonZeroU32::new(2).unwrap());
    assert!(!first.owner_ready_for_load_complete(peers[0]));
    assert!(first.owner_ready_for_load_complete(peers[1]));
    first.slots[0].player.as_mut().unwrap().unit_id = actual_id;

    first.save(peers[0]).unwrap();
    first.fixed_peer_unlinked(peers[0]);
    assert!(!first.owner_ready_for_load_complete(peers[0]));
    assert!(!first.owner_ready_for_load_complete(replacement));
    assert!(matches!(
        first.load(replacement).unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    first.save(peers[0]).unwrap();
    assert!(!first.owner_ready_for_load_complete(peers[0]));
    assert!(first.owner_ready_for_load_complete(replacement));
    assert!(first.owner_ready_for_load_complete(peers[1]));
    for (app, live) in [(&mut first, [replacement, peers[1]]), (&mut other, peers)] {
        for peer in live {
            app.save(peer).unwrap();
            app.fixed_peer_unlinked(peer);
        }
        assert_eq!(paired_positions(app), [None, None]);
    }
    fixture.check_files();
}

#[test]
fn generated_floor_refuses_partial_or_invalid_placement_before_admission() {
    let fixture = FloorFixture::new();
    let mut partial = specification();
    partial.crop[0] = 0..4;
    let mut explicit = specification();
    explicit.variant = PreparedPresetVariant::Explicit(0);
    for (room, entry, reason) in [
        (partial, [103, 123], "complete direct-tile preset"),
        (explicit, [103, 123], "requires a seeded preset"),
        (
            specification(),
            [102, 123],
            "entries must be marker centers",
        ),
        (
            specification(),
            [113, 123],
            "marker tile is outside its original room",
        ),
        (specification(), [93, 123], "require distinct entries"),
    ] {
        let error = fixture
            .open(room, entry)
            .err()
            .expect("invalid placement admitted");
        assert!(error.to_string().contains(reason), "{error}");
        fixture.check_files();
    }
}

#[path = "generated_floor_writer.rs"]
mod writer;

#[test]
fn generated_floor_refused_classic_save_leaves_its_seat_unbound() {
    let mut fixture = FloorFixture::new();
    // Keep a valid v96 envelope and town header. Break only the quest signature to isolate the
    // loader's quest rejection.
    let image = &mut fixture.originals[1];
    image[335] = 0;
    image[12..16].fill(0);
    let sum = checksum(image);
    image[12..16].copy_from_slice(&sum.to_le_bytes());
    fs::write(fixture.paths()[1].as_path(), &fixture.originals[1]).unwrap();
    let (_, mut app) = fixture.pair();
    let owner = Peer {
        identity: PRIMARY_CHARACTER,
        connection: ConnectionId(5),
    };
    let refused = Peer {
        identity: SECONDARY_CHARACTER,
        connection: ConnectionId(8),
    };
    assert!(matches!(
        app.load(owner).unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(app.advance(1, &[]).unwrap().is_empty());
    let ApplicationLoad::Refused(error) = app.load(refused).unwrap() else {
        panic!("expected quest refusal")
    };
    assert_eq!(error.error_code, 2);
    assert_eq!(paired_positions(&app), [Some((owner, 1, ENTRIES[0])), None]);
    assert!(app.owner_ready_for_load_complete(owner));
    assert!(!app.owner_ready_for_load_complete(refused));
    app.save(refused).unwrap();
    app.save(owner).unwrap();
    assert_eq!(paired_positions(&app), [None, None]);
    fixture.check_files();
}

#[path = "ordinary_floor_walk_tests.rs"]
mod ordinary_floor_walk_tests;
