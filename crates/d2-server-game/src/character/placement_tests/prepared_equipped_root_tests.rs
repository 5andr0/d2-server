use d2_items::items::BodyLoc;

use super::*;

#[path = "../../../../../tests/support/prepared_equipped_fixture.rs"]
mod fixture;

use fixture::*;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn paired_admission_accepts_life_neutral_passives_but_leaves_auras_unknown() {
    use crate::item::{
        affix::ModList,
        generate::{PAGE_NONE, flag, mode},
        ground::{Loot, LootData},
        serialize::serialize_item_save,
    };
    use crate::monster::live::stat;

    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let data = std::sync::Arc::new(LootData::load(&mut archives).unwrap());
    let mut loot = Loot::new(data.clone(), 1);
    let mut map = crate::path::CollisionMap::default();
    let guid = loot.place(&mut map, *b"cap ", (100, 100), 1, false, None).unwrap();
    let index = loot.find(guid).unwrap();
    let mut cap = loot.take_from_ground(&mut map, index);
    cap.mode = mode::EQUIPMENT;
    cap.body_loc = 1;
    cap.page = PAGE_NONE;
    cap.pos = (0, 0);
    cap.flags = flag::IDENTIFIED;
    let mut bonus = ModList { flags: 0x40, ..Default::default() };
    bonus.add(stat::MAXHP, 0, 10 << 8);
    cap.mods = vec![bonus];
    let record = serialize_item_save(&data.tables, &cap).unwrap();
    let schema = &tables.validation.stat_schema;
    let word = |id, value| d2_save::save_sections::CharStat { id, param: 0, value };
    let stats = encode_stats(
        &[
            word(stat::STRENGTH, 40), word(stat::DEXTERITY, 40), word(stat::LEVEL, 20),
            word(stat::HITPOINTS, 30 << 8), word(stat::MAXHP, 40 << 8),
        ],
        |id| schema.widths(id),
    ).unwrap();
    // Amazon Critical Strike and Paladin Might, with the same equipment and life.
    let slots = [(NAME, 0, 3_usize), (PEER_NAME, 3, 2)].map(|(name, class, rank)| {
        let mut bytes = saved_character(name);
        bytes[0x28] = class;
        bytes[0x2b] = 20;
        bytes[STATS_OFFSET + 4 + 2 + rank] = 1;
        bytes.splice(STATS_OFFSET..STATS_OFFSET + 4, stats.iter().copied());
        let at = bytes.len() - 4;
        bytes[at - 2..at].copy_from_slice(&1_u16.to_le_bytes());
        bytes.splice(at..at, record.iter().copied());
        let size = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&size.to_le_bytes());
        update_checksum(&mut bytes);
        let (_, save) = CharacterSave::parse(bytes, HASH, TOKEN).unwrap();
        tables.slot(save).unwrap()
    });
    let mut automap = party_automap::PartyAutomap::default();
    automap.prepare_items(&mut archives, &slots, &tables.validation);
    let life = slots.each_ref().map(|slot| {
        let load = slot.validate_load(&tables.validation, NORMAL_DIFFICULTY, None, true)
            .unwrap_or_else(|error| panic!("{}", error.detail));
        let player = slot.unplaced_player(
            NonZeroU32::MIN, None, load.sections.skill_ranks, load.quest_records,
        ).unwrap();
        assert!(!slot.bootstrap.held_skills_are_plain(&player.base_skills));
        automap.admission_life(slot, &player, schema, &load.sections, load.items.as_ref().unwrap())
    });
    assert_eq!(life, [Some(60), None]);
}

#[test]
fn prepared_pair_reports_life_with_plain_equipped_gear_on_the_first_poll() {
    let data = authored_character_archives();
    let mut stats = authored_roster_stats(true);
    stats.extend_from_slice(b"194\titem_numsockets\t0\t0\t0\t4\t0\t0\t\t\t\t0\t0\t0\t0\n");
    crate::preset_resources::fixtures::write_archive(
        data.path().join("d2exp.mpq"),
        &[
            (r"data\global\excel\itemtypes.txt", ITEM_TYPES),
            (r"data\global\excel\misc.txt", MISC),
            (r"data\global\excel\itemstatcost.txt", &stats),
        ],
    );
    let paths = ["first.d2s", "second.d2s"].map(|name| data.path().join(name));
    for (seat, name) in [NAME, PEER_NAME].into_iter().enumerate() {
        let mut bytes = saved_character(name);
        if seat == 0 {
            let at = bytes.len() - 4;
            bytes[at - 2..at].copy_from_slice(&1_u16.to_le_bytes());
            bytes.splice(at..at, SAVE_RECORD);
        }
        let stat = |id, value| d2_save::save_sections::CharStat { id, param: 0, value };
        let life = if seat == 0 { (30 << 8) + 255 } else { 40 << 8 };
        let gf = encode_stats(
            &[stat(6, life), stat(7, 40 << 8), stat(12, 7)],
            |id| Some((if id == 12 { 7 } else { 21 }, 0)),
        ).unwrap();
        bytes.splice(STATS_OFFSET..STATS_OFFSET + 4, gf);
        let len = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
        update_checksum(&mut bytes);
        fs::write(&paths[seat], bytes).unwrap();
    }
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    let room = AuthoredRoom { single_room_neighborhood: true, ..FIRST_ROOM };
    let (_, mut app) = PairedCharacterAdmission::open_with_prepared_room(
        [&paths[0], &paths[1]], HASH, TOKEN, &mut archives,
        room.spec(Some(AUTHORED_ACT)), PEER_ROOM.entry.map(i64::from),
    ).unwrap();
    let peers = [
        Peer { identity: PRIMARY_CHARACTER, connection: ConnectionId(41) },
        Peer { identity: SECONDARY_CHARACTER, connection: ConnectionId(79) },
    ];
    for peer in peers {
        assert!(matches!(app.load(peer).unwrap(), ApplicationLoad::ReadyGrouped(_)));
    }
    let mut updates = Vec::new();
    for frame in 1..=281 {
        let inputs = match frame {
            3 => vec![PeerInput::sent(peers[0], ClientMessage::Party(c2s::Party {
                action: PartyAction::Invite.code(), player_id: 2,
            }), true)],
            4 => vec![PeerInput::sent(peers[1], ClientMessage::Party(c2s::Party {
                action: PartyAction::Accept.code(), player_id: 1,
            }), true)],
            _ => Vec::new(),
        };
        app.advance(frame, &inputs).unwrap();
        for reply in app.observe_ready_peers(frame, &mut peers.into_iter()) {
            if let ServerMessage::AllyPartyInfo(info) = reply.message {
                updates.push((frame, reply.to, info.unit_id, info.life_percent, info.area));
            }
        }
    }
    assert_eq!(updates, [
        (251, peers[0].connection, 2, 100, 1),
        (251, peers[1].connection, 1, 75, 1),
    ]);
}

#[test]
fn prepared_equipped_root_maps_exact_saved_ordinal_and_retires_with_owner() {
    let data = authored_character_archives();
    write_item_archive(data.path(), ITEM_TYPES);
    let path = data.path().join("character.d2s");
    let mut baseline = save();
    assert!(baseline.ends_with(b"JM\0\0JM\0\0"));
    let inventory_start = baseline.len() - b"JM\0\0JM\0\0".len();
    let record_start = inventory_start + 4;
    let record_range = record_start..record_start + SAVE_RECORD.len();
    baseline[0x78..0x7c].copy_from_slice(&[0xff, 0xff, 0, 0]);
    baseline[0x7c..0x80].copy_from_slice(&[5, 0, 1, 0]);
    baseline[inventory_start + 2..record_start].copy_from_slice(&1_u16.to_le_bytes());
    baseline.splice(record_start..record_start, SAVE_RECORD);
    let len = u32::try_from(baseline.len()).unwrap();
    baseline[8..12].copy_from_slice(&len.to_le_bytes());
    update_checksum(&mut baseline);
    fs::write(&path, &baseline).unwrap();

    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    let (_, mut admission) = CharacterAdmission::open_with_prepared_room(
        &path,
        None,
        HASH,
        TOKEN,
        &mut archives,
        COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
    )
    .unwrap();
    admission.configure_prepared_equipped_root().unwrap();
    assert_eq!(
        admission
            .validation
            .item_tables
            .compact_head_component(EQUIPPED_CODE),
        Some(COMPONENT)
    );
    assert_eq!(
        admission
            .validation
            .item_tables
            .compact_head_component(NON_BODY_CODE),
        None
    );

    // Retain a codec-valid copy with its record moved by one byte. Its ordinal
    // alone must never suffice to use the admitted owner's association.
    let mut relocated = baseline.clone();
    relocated.insert(inventory_start, 0);
    let relocated_items = read_validated_player_items(
        &relocated,
        inventory_start + 1,
        &admission.validation.item_tables,
    )
    .unwrap();
    assert_released(&admission);

    for expected_id in [1_u32, 2] {
        let ApplicationLoad::ReadyGrouped(bootstrap) = admission.load().unwrap() else {
            panic!("expected prepared scalar admission");
        };
        let owner = admission.ready_owner().unwrap();
        let saved = owner.saved_items.as_ref().unwrap();
        let inventory = owner.inventory.as_ref().unwrap();
        let root = inventory.equipped_root(saved, 1).unwrap();
        assert_eq!(root.item_id, expected_id);
        assert_eq!(root.record_index, 0);
        assert_eq!(root.source_range, record_range);
        let [record] = saved.records.as_slice() else {
            panic!("expected the single carried root");
        };
        assert_eq!(record.parent, None);
        assert_eq!(record.bytes, record_range);
        assert_eq!(record.item.body_loc, u32::from(BodyLoc::Head.raw()));
        assert_eq!(record.item.format, FORMAT);
        assert_eq!(record.item.code, EQUIPPED_CODE);
        let (_, source) = admission.ready_saved_items().unwrap();
        assert_eq!(source, baseline.as_slice());
        assert_eq!(&source[root.source_range.clone()], &SAVE_RECORD);
        assert!(inventory.equipped_root(saved, 0).is_none());
        assert!(inventory.equipped_root(saved, 2).is_none());
        assert!(inventory.equipped_root(&relocated_items, 1).is_none());

        let mut items = bootstrap
            .iter()
            .filter(|packet| matches!(packet.opcode(), 0x9c | 0x9d));
        let mut expected = EQUIP_PACKET;
        expected[4..8].copy_from_slice(&expected_id.to_le_bytes());
        assert_eq!(items.next().unwrap().encode(), expected);
        assert!(items.next().is_none());
        assert!(
            bootstrap
                .iter()
                .all(|packet| !matches!(packet.opcode(), 0x22 | 0x23))
        );

        admission.save().unwrap();
        assert_released(&admission);
        assert!(admission.ready_owner().is_none());
        assert!(admission.ready_saved_items().is_none());
        assert_eq!(fs::read(&path).unwrap(), baseline);
    }

    let ambiguous_data = authored_character_archives();
    write_item_archive(ambiguous_data.path(), &item_types_with_duplicate_aux(true));
    let mut archives = DataSource::open_legacy(ambiguous_data.path(), true).unwrap();
    let (_, mut refused) = CharacterAdmission::open_with_prepared_room(
        &path,
        None,
        HASH,
        TOKEN,
        &mut archives,
        COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
    )
    .unwrap();
    refused.configure_prepared_equipped_root().unwrap();
    assert!(matches!(
        refused.load().unwrap(),
        ApplicationLoad::Refused(s2c::SystemError { error_code: 7 })
    ));
    assert_released(&refused);
    assert!(refused.ready_saved_items().is_none());
    let mut uncommitted_ids = refused.owner_room.as_ref().unwrap().saved_item_ids;
    assert_eq!(uncommitted_ids.allocate(|_| false), 1);
    assert_eq!(fs::read(&path).unwrap(), baseline);
}
