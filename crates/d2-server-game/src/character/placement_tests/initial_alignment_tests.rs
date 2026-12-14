use super::*;

#[path = "../../../../../tests/support/initial_alignment_fixture.rs"]
mod fixture;

use fixture::{
    HIDDEN, WIDTH_2, WIDTH_3, alignment_stat_cost, write_alignment_tables,
    write_alignment_tables_with_stat_cost,
};

#[test]
fn prepared_initial_alignment_is_active_until_release_even_when_hidden() {
    let data = authored_character_archives();
    let path = data.path().join("authored.d2s");
    let original = save();
    fs::write(&path, &original).unwrap();
    for (width, nosend, enabled, wire) in [
        (2, true, false, WIDTH_2),
        (2, false, true, WIDTH_2),
        (3, false, true, WIDTH_3),
        (3, true, true, HIDDEN),
    ] {
        write_alignment_tables(data.path(), width, nosend);
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let (_, mut app) = CharacterAdmission::open_with_prepared_room(
            &path,
            None,
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        if enabled {
            app.configure_prepared_owner_alignment_state(&mut archives)
                .unwrap();
        }
        assert_released(&app);

        // A second load proves the alignment record follows each admission
        // after normal retirement of the previous occupant.
        for _ in 0..2 {
            let ApplicationLoad::ReadyGrouped(bootstrap) = app.load().unwrap() else {
                panic!("expected a prepared owner bootstrap");
            };
            assert_eq!(bootstrap[0].opcode(), 0x59);
            assert_eq!(bootstrap[1].encode(), wire);
            assert_eq!(bootstrap[2].opcode(), 0x76);
            assert_eq!(
                bootstrap
                    .iter()
                    .filter(|message| message.opcode() == 0xaa)
                    .count(),
                1
            );
            let owner = placed_owner(&app);
            let record = owner.owner_alignment.as_ref();
            assert_eq!(
                record.map(|alignment| (
                    alignment.state,
                    alignment.base_stat.stat,
                    alignment.base_stat.param,
                    alignment.base_stat.value,
                )),
                enabled.then_some((105, 172, 0, 2)),
                "active state with nosend={nosend}"
            );
            app.save().unwrap();
            assert_released(&app);
        }
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    // Keep the valid profile's header but mark the trailing sections as fresh.
    let mut invalid = original;
    invalid[36] |= NEW_CHARACTER_STATUS;
    update_checksum(&mut invalid);
    fs::write(&path, &invalid).unwrap();
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    let (_, mut refused) = CharacterAdmission::open_with_prepared_room(
        &path,
        None,
        HASH,
        TOKEN,
        &mut archives,
        COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
    )
    .unwrap();
    refused
        .configure_prepared_owner_alignment_state(&mut archives)
        .unwrap();
    let ApplicationLoad::Refused(error) = refused.load().unwrap() else {
        panic!("expected refusal before placing an owner");
    };
    assert_eq!(error.error_code, 9);
    assert_released(&refused);
    assert_eq!(fs::read(&path).unwrap(), invalid);
}

#[test]
fn prepared_initial_alignment_refuses_ambiguous_or_malformed_wire_layout() {
    let data = authored_character_archives();
    let path = data.path().join("metadata.d2s");
    let original = save();
    fs::write(&path, &original).unwrap();
    // Signed 2 used to be interpreted as true. Width 3 keeps value 2 in
    // range that way, so rejection requires validation of Signed itself.
    let valid = alignment_stat_cost(3);
    let mut lines = valid.lines();
    let header = lines.next().unwrap();
    let level = lines.next().unwrap();
    let alignment = lines.next().unwrap();
    assert!(lines.next().is_none());

    let refuse = |case: &str, stat_cost: &str| {
        write_alignment_tables_with_stat_cost(data.path(), stat_cost, false);
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let startup = CharacterAdmission::open_with_prepared_room(
            &path,
            None,
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        );
        let error = match startup {
            Ok((_, mut app)) => {
                let error = app
                    .configure_prepared_owner_alignment_state(&mut archives)
                    .expect_err(case);
                assert_released(&app);
                let message = error.to_string().to_ascii_lowercase();
                assert!(
                    message.contains("itemstatcost") && message.contains("alignment"),
                    "{case}: {error}"
                );
                error
            }
            // The legacy encoder detects a blank Send Bits as width zero
            // before the opt-in qualifier sees it.
            Err(error) => {
                let message = error.to_string().to_ascii_lowercase();
                assert!(
                    message.contains("itemstatcost")
                        || message == "stat 172 has no known send width",
                    "{case}: {error}"
                );
                error
            }
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{case}: {error}");
        assert_eq!(fs::read(&path).unwrap(), original, "{case}");
    };

    let duplicate = alignment.replacen("\talignment\t", "\tsecond_alignment\t", 1);
    refuse("duplicate ID 172", &format!("{valid}{duplicate}\n"));
    for column in ["ID", "Send Bits", "Send Param Bits", "Signed"] {
        let duplicate = column.to_ascii_lowercase();
        refuse(
            &format!("duplicate {column} header with different capitalization"),
            &format!("{header}\t{duplicate}\n{level}\t0\n{alignment}\t0\n"),
        );
    }

    let cells: Vec<_> = alignment.split('\t').collect();
    for (column, bad) in [
        ("Send Bits", ""),
        ("Send Bits", "nan"),
        ("Send Param Bits", ""),
        ("Send Param Bits", "nan"),
        ("Signed", ""),
        ("Signed", "nan"),
        ("Signed", "2"),
    ] {
        let index = header.split('\t').position(|name| name == column).unwrap();
        let mut damaged = cells.clone();
        damaged[index] = bad;
        let row = damaged.join("\t");
        refuse(
            &format!("{column} cell {bad:?}"),
            &format!("{header}\n{level}\n{row}\n"),
        );
    }

    assert_eq!(header.split('\t').next_back(), Some("Signed"));
    let (truncated, _) = alignment.rsplit_once('\t').unwrap();
    refuse(
        "missing trailing Signed cell",
        &format!("{header}\n{level}\n{truncated}\n"),
    );
}

#[test]
fn prepared_initial_alignment_sizes_visible_and_hidden_partition_bootstraps() {
    let data = authored_partition_archives([2, 66]);
    let primary_path = data.path().join("primary.d2s");
    let secondary_path = data.path().join("secondary.d2s");
    let saves = [NAME, PEER_NAME].map(|name| {
        let mut bytes = saved_character(name);
        let first = STATS_OFFSET + encode_stats(&[], |_| None).unwrap().len() + b"if".len();
        // Keep the existing 512-byte 66-room fixture's first skill and
        // hotkey. A second learned skill adds three bytes to the 0x94.
        bytes[first..first + 2].copy_from_slice(&[1, 1]);
        bytes[0x3c..0x40].copy_from_slice(&[1, 0, 0, 0]);
        update_checksum(&mut bytes);
        bytes
    });
    let paths = [primary_path.as_path(), secondary_path.as_path()];
    for (path, bytes) in paths.into_iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }

    // The full-height left room sees all of the right-hand rooms.
    let mut partition = vec![[0..1, 0..66], [1..2, 0..2]];
    partition.extend((2..66).map(|y| [1..2, y..y + 1]));
    let room = || PreparedRoomSpec {
        crop: [0..2, 0..66],
        entry: [87, 117],
        ..FIRST_ROOM.spec(Some(AUTHORED_ACT))
    };
    let scalar = |archives: &mut DataSource| {
        CharacterAdmission::open_with_prepared_partition_and_owner_alignment(
            paths[0],
            None,
            HASH,
            TOKEN,
            archives,
            room(),
            &partition,
        )
    };
    let paired = |archives: &mut DataSource| {
        PairedCharacterAdmission::open_prepared_with_owner_alignment(
            paths,
            HASH,
            TOKEN,
            archives,
            room(),
            [87, 118],
            Some(&partition),
            None,
            None,
        )
    };

    write_alignment_tables(data.path(), 2, false);
    {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        for error in [
            scalar(&mut archives).err().expect("visible scalar started"),
            paired(&mut archives).err().expect("visible pair started"),
        ] {
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                error.to_string(),
                "initial prepared room bootstrap is 515 decoded bytes and exceeds one 512-byte group"
            );
        }
    }

    write_alignment_tables(data.path(), 2, true);
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    let (_, mut scalar) = scalar(&mut archives).unwrap();
    assert_hidden_boundary(scalar.load().unwrap(), 1);
    assert!(scalar.owner_ready_for_load_complete());
    assert!(placed_owner(&scalar).owner_alignment.is_some());
    scalar.save().unwrap();
    assert_released(&scalar);

    let (_, mut paired) = paired(&mut archives).unwrap();
    let peers = [
        Peer {
            identity: PRIMARY_CHARACTER,
            connection: ConnectionId(1),
        },
        Peer {
            identity: SECONDARY_CHARACTER,
            connection: ConnectionId(2),
        },
    ];
    for (index, peer) in peers.into_iter().enumerate() {
        assert_hidden_boundary(paired.load(peer).unwrap(), u32::from(peer.identity.0));
        assert!(paired.owner_ready_for_load_complete(peer));
        assert!(paired_owner(&paired, index).owner_alignment.is_some());
    }
    for peer in peers {
        paired.save(peer).unwrap();
    }
    assert_eq!(paired_positions(&paired), [None, None]);
    for (path, bytes) in paths.into_iter().zip(&saves) {
        assert_eq!(&fs::read(path).unwrap(), bytes);
    }
}

#[track_caller]
fn assert_hidden_boundary(load: ApplicationLoad, unit_id: u32) {
    let ApplicationLoad::ReadyGrouped(bootstrap) = load else {
        panic!("expected a grouped 511-byte hidden bootstrap");
    };
    let mut hidden = HIDDEN.to_vec();
    hidden[2..6].copy_from_slice(&unit_id.to_le_bytes());
    assert_eq!(bootstrap[0].opcode(), 0x59);
    assert_eq!(bootstrap[1].encode(), hidden);
    assert_eq!(bootstrap[2].opcode(), 0x76);
    assert_eq!(
        bootstrap
            .iter()
            .filter(|message| message.opcode() == 0x07)
            .count(),
        66
    );
    assert_eq!(
        bootstrap
            .iter()
            .map(|message| message.encode().len())
            .sum::<usize>(),
        511
    );
}
