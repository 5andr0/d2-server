use super::*;
use d2_save::layout::{
    char_stats::{CharStat, CharStats},
    d2r_head::{HeaderLadder, LadderV104, QuestRecord, SkillKey, SkillSelection, WaypointRecord},
    d2r_item_lists::{Demon, DemonSection, ExpansionTail, MercenarySection},
};
use d2_tables::table::Table;

fn game() -> UploadGameSpec<'static> {
    UploadGameSpec {
        char_name: "RúnE",
        expansion: true,
        hardcore: true,
        difficulty: 1,
        ladder: false,
        is_bnet: false,
    }
}

fn tables() -> NativeTables {
    let mut text = String::from("ID\tSaved\tCSvBits\tCSvParam\tCSvSigned\tSend Bits\tSend Param Bits\tSigned\n");
    for id in 0..16 {
        text.push_str(&format!("{id}\t1\t32\t0\t0\t32\t0\t0\n"));
    }
    text.push_str("172\t0\t0\t0\t0\t3\t0\t1\n255\t1\t8\t0\t0\t8\t0\t0\n370\t1\t12\t0\t0\t12\t0\t0\n");
    let costs = Table::parse("itemstatcost.txt", text.as_bytes());
    let empty = Table::parse("empty", b"");
    let save = TxtSaveTables::from_tables(&costs, &empty, [&empty; 3]);
    let classes = (0..8u16)
        .map(|class| {
            let ranked = std::array::from_fn(|i| 100 + 40 * class + i as u16);
            Arc::new(CharacterBootstrap::from_skill_ids(420, vec![0], ranked, None, &costs, || Ok(99)).unwrap())
        })
        .collect();
    NativeTables {
        stash_supported: false,
        save: Arc::new(save),
        schema: SavedStatSchema::from_table(&costs).unwrap(),
        classes,
        level_cap: 99,
        portal_flags: 2,
    }
}

fn word(id: u16, value: u32) -> CharStat {
    CharStat {
        id,
        param: Some(0),
        value: Some(u64::from(value)),
    }
}

/// A v105 character with an empty inventory and two ranked class skills.
pub(in crate::character) fn initialized_warlock() -> D2rSave {
    let mut save = D2rSave::default();
    let head = &mut save.head;
    let h = &mut head.header;
    h.version = 105;
    h.class = 7;
    h.stats = 16;
    h.skills = 30;
    h.level = 60;
    h.progression = 5;
    h.status = HARDCORE_STATUS;
    h.ladder = HeaderLadder::LadderV104(LadderV104 {
        game_version: 3,
        save_times: vec![0; 6],
        experiences: vec![0; 6],
        ..Default::default()
    });
    h.component = vec![0; 16];
    h.comp_color = vec![0; 16];
    h.preview_items.resize(4, Default::default());
    h.preview_name = "Rúne\0".as_bytes().to_vec();
    h.preview_name.resize(96, 0);
    h.town = vec![0x80, 0, 0];
    h.skill_keys = vec![SkillKey { skill: 0xffff, key: 0 }; 16];
    h.selected_skills.resize(4, Default::default());
    head.quests.version = 6;
    head.quests.size = 298;
    head.waypoints.unk_02 = 1;
    head.waypoints.size = 80;
    head.intro.size = 52;
    head.quests.records = vec![QuestRecord { words: vec![0; 48] }; 3];
    head.intro.quest_intro = vec![vec![0; 8]; 3];
    head.intro.npc_intro = vec![vec![0; 8]; 3];
    head.waypoints.records = vec![
        WaypointRecord {
            history: vec![0; 8],
            ..Default::default()
        };
        3
    ];
    save.skills.ranks = vec![0; 30];
    save.skills.ranks[1] = 3;
    save.skills.ranks[29] = 8;
    save.stats.stats = vec![
        word(0, 40),
        word(1, 25),
        word(2, 20),
        word(3, 100),
        word(4, 2),
        word(5, 4),
        word(6, 0),
        word(7, 0x8201),
        word(8, 1),
        word(9, 0x4902),
        word(10, 4),
        word(11, 0x6803),
        word(12, 60),
        word(13, 130_000_000),
        word(14, 0),
        word(15, 2_500_000),
        CharStat {
            id: 511,
            ..Default::default()
        },
    ];
    save.items.tail = Some(ExpansionTail {
        demon: Some(DemonSection {
            section_version: 1,
            ..Default::default()
        }),
        ..Default::default()
    });
    save
}

fn warlock() -> D2rSave {
    let mut save = initialized_warlock();
    let head = &mut save.head;
    let h = &mut head.header;
    h.town = vec![0, 0x84, 3];
    h.weapon_switch = 3;
    h.skill_keys[0] = SkillKey {
        skill: 0x8000 | 381,
        key: 0,
    };
    h.skill_keys[15] = SkillKey { skill: 0xb123, key: 2 };
    h.selected_skills = [(381, 0), (0x123, 2), (0xffff, 0), (409, 1)]
        .map(|(skill, item_index)| SkillSelection { skill, item_index })
        .to_vec();
    h.merc.seed = 123;
    h.merc.flags = 1 << 16;
    head.quests.records[0].words[37] = 0x80;
    head.quests.records[1].words[2] = 0x6002;
    head.quests.records[1].words[47] = 0xaaaa;
    head.intro.quest_intro[1][7] = 0x81;
    head.intro.npc_intro[1][0] = 0xaa;
    head.waypoints.records[1].history = vec![0x102, 2, 3, 4, 5, 6, 7, 0x8000];
    // Exercise projection of unusual saved values and a duplicate strength entry.
    save.stats.stats[2] = word(2, 13);
    save.stats.stats[13] = word(13, 0xf000_0001);
    save.stats.stats[14] = word(14, 600_001);
    save.stats.stats.insert(0, word(0, 5));
    save.items.tail.as_mut().unwrap().mercenary = MercenarySection {
        items: Some(Default::default()),
    };
    save
}

#[test]
fn native_projection_and_bootstrap_keep_save_identity_and_difficulty_banks() {
    let save = warlock();
    let mut admission = NativeAdmission::prepare(save.clone(), &game(), 3, &tables()).unwrap();
    let id = NonZeroU32::new(73).unwrap();
    let ApplicationLoad::ReadyGrouped(messages) = admission.load_for_peer(id).unwrap() else {
        panic!()
    };
    assert_eq!(admission.load_priming_at(), Some(messages.len()));
    assert!(matches!(&messages[0], ServerMessage::CreatePlayer(row)
        if row.class_id == 7 && row.unit_id == 73 && row.name == "Rúne".as_bytes()));
    assert!(matches!(&messages[3], ServerMessage::BaseSkillLevels(row)
        if row.skills.iter().map(|s| (s.skill, s.level)).collect::<Vec<_>>() == [(0, 1), (381, 3), (409, 8)]));
    assert!(matches!(&messages[4..], [
        ServerMessage::WeaponSwitch(_), ServerMessage::GameHandshake(_),
        ServerMessage::PortalFlags(flags), ServerMessage::SkillHotkey(key)
    ] if flags.flags == 2 && key.skill == 381 && key.hand == 8));

    let player = admission.live_player(id).unwrap();
    assert_eq!((player.act, player.difficulty), (4, 1));
    assert_eq!(player.client.char_name, "Rúne".as_bytes());
    assert!(player.client.hardcore && player.expansion && !player.created);
    assert_eq!(
        (player.client.class, player.client.level, player.client.guid),
        (7, 60, 73)
    );
    assert_eq!(player.skills, [(0, 1), (381, 3), (409, 8)]);
    assert_eq!(
        (player.strength, player.dexterity, player.vitality, player.energy),
        (40, 13, 100, 25)
    );
    assert_eq!((player.stat_points, player.new_skills), (2, 4));
    let unit = player.client.unit.unwrap();
    assert_eq!((unit.hitpoints, unit.mana, unit.stamina), (0x8201, 0x4902, 0x6803));
    assert_eq!(unit.experience, 0xf000_0001);
    assert_eq!((unit.gold, player.gold, player.gold_bank), (0, 0, 2_500_000));
    assert_eq!((player.spoken, player.intro2), (0x8100_0000_0000_0000, 0xaa));
    assert_eq!(player.quest_record.as_slice(), save.head.quests.records[1].words);
    assert_eq!(player.client.other_scroll_bonus, 10);
    assert_eq!(player.waypoints, [0x102, 3, 3, 4, 5, 6, 7, 0x8000]);
    assert!(player.native_items.is_some() && player.items.is_none() && player.corpse.is_none());
    assert!(player.hireling.unwrap().dead);
    assert_eq!(&player.hotkeys.unwrap().0[60..], &[0x23, 0xb1, 2, 0]);
    let hands = player.hands.unwrap().resolve(&[5, 9]);
    assert!(hands.weapon_swapped);
    assert_eq!((hands.left_data.skill, hands.right_data.owner), (381, 9));
    assert_eq!((hands.switch_left.skill, hands.switch_right.owner), (-1, 5));
    assert_eq!(admission.save(), &save);
}

#[test]
fn native_inactive_selection_keeps_the_full_skill_word() {
    use crate::character::{live_world::LiveSave, native_write::write_native};

    let tables = tables();
    let mut save = warlock();
    save.stats.stats.remove(0);
    save.head.header.selected_skills[3] = SkillSelection { skill: 0x817d, item_index: 0 };
    let admission = NativeAdmission::prepare(save, &game(), 3, &tables).unwrap();
    let player = admission.live_player(NonZeroU32::MIN).unwrap();
    let hands = player.hands.unwrap().resolve(&[]);
    assert_eq!(hands.switch_left.skill, -1);
    assert_eq!(hands.switch_right.skill, 0x817d);
    let live = LiveSave { hands: Some(SavedHands::capture(&hands, &[])), ..Default::default() };
    let bytes = write_native(admission.save(), &live, &live, 1, tables.save_tables()).unwrap();
    let rejoined = NativeAdmission::from_network_save(&bytes, &game(), 3, &tables).unwrap().unwrap();
    assert_eq!(rejoined.save().head.header.selected_skills[2..], admission.save().head.header.selected_skills[2..]);
}

#[test]
fn native_bound_demon_survives_admission_and_player_checkpoint() {
    use crate::character::{live_world::LiveSave, native_write::write_native};

    let tables = tables();
    let mut save = warlock();
    // The writer rejects the duplicate strength row used to exercise projection.
    save.stats.stats.remove(0);

    // The monster and player have separate stat lists, even for the same stat ID.
    let stats = CharStats {
        stats: vec![word(6, 0xfedc_ba98), CharStat { id: 511, ..Default::default() }],
        pad_bits: 0x35,
        ..Default::default()
    }
    .encode(tables.save_tables())
    .unwrap();
    save.items.tail.as_mut().unwrap().demon = Some(DemonSection {
        section_version: 1,
        present: 1,
        padding: 0xad,
        demon: Some(Demon {
            record: (0u8..90).map(|i| i ^ 0xa5).collect(),
            stats_size: u16::try_from(stats.len()).unwrap(),
            stats,
        }),
    });
    save.items.trailing = vec![0x47, 0x80, 0xff];
    let bytes = save.encode_native(tables.save_tables()).unwrap();
    let admission = NativeAdmission::from_network_save(&bytes, &game(), 3, &tables)
        .unwrap()
        .unwrap();
    let player = admission.live_player(NonZeroU32::new(73).unwrap()).unwrap();
    assert_eq!(player.client.unit.unwrap().hitpoints, 0x8201);
    let live = LiveSave {
        stats: vec![(6, 0x4321)],
        ..Default::default()
    };
    let checkpoint = write_native(admission.save(), &LiveSave::default(), &live, 1, tables.save_tables()).unwrap();
    let read = D2rSave::parse_native(&checkpoint, tables.save_tables()).unwrap();
    assert!(read.stats.stats.contains(&word(6, 0x4321)));
    assert_eq!(read.items, save.items);
}

#[test]
fn native_admission_checks_edition_hardcore_progression_and_identity() {
    let mut save = warlock();
    let mut spec = game();
    assert_eq!(check_game(&save, &spec, 2), Err(code::VERSION_MISMATCH));
    save.head.header.ladder = HeaderLadder::LadderV104(LadderV104 {
        game_version: 2,
        ..Default::default()
    });
    assert_eq!(check_game(&save, &spec, 2), Err(code::VERSION_MISMATCH));
    save = warlock();
    spec.expansion = false;
    assert_eq!(check_game(&save, &spec, 3), Err(code::EXPANSION_IN_CLASSIC));
    spec.expansion = true;
    spec.hardcore = false;
    assert_eq!(check_game(&save, &spec, 3), Err(code::HARDCORE_IN_SOFTCORE));
    spec.hardcore = true;
    save.head.header.status |= DEAD_STATUS;
    assert_eq!(check_game(&save, &spec, 3), Err(code::DEAD_HARDCORE));
    save.head.header.status = HARDCORE_STATUS;
    spec.difficulty = 3;
    assert_eq!(check_game(&save, &spec, 3), Err(code::ILLEGAL_JOIN));
    spec.difficulty = 2;
    assert_eq!(check_game(&save, &spec, 3), Err(code::HELL_LOCKED));
    save.head.header.progression = 10;
    assert!(check_game(&save, &spec, 3).is_ok());
    for name in ["", "Rúne\n", "1234567890123456"] {
        spec.char_name = name;
        save.head.header.preview_name = format!("{name}\0").into_bytes();
        assert_eq!(check_game(&save, &spec, 3), Err(code::BAD_CHARACTER));
    }
    save.head.header.preview_name = vec![0xff, 0];
    spec.char_name = "\u{fffd}";
    assert_eq!(check_game(&save, &spec, 3), Err(code::BAD_CHARACTER));
}

#[test]
fn native_classic_edition_uses_four_acts_even_with_old_expansion_bit() {
    let mut save = warlock();
    save.head.header.class = 4;
    save.head.header.status = super::super::EXPANSION_STATUS;
    save.head.header.ladder = HeaderLadder::LadderV104(LadderV104 {
        game_version: 1,
        ..Default::default()
    });
    save.head.header.merc = Default::default();
    save.items.tail = None;
    save.head.header.progression = 3;
    let spec = UploadGameSpec {
        expansion: false,
        hardcore: false,
        ..game()
    };
    assert_eq!(check_game(&save, &spec, 1), Err(code::NIGHTMARE_LOCKED));
    save.head.header.progression = 4;
    let admission = NativeAdmission::prepare(save, &spec, 1, &tables()).unwrap();
    assert_eq!(admission.saved_act(), 0);
    assert_eq!(admission.saved_class_and_level(), (4, 60));
}

#[test]
fn native_admission_refuses_bad_stats_and_non_native_uploads() {
    let tables = tables();
    let mut save = warlock();
    for invalid in [word(12, 0), word(12, 100), word(172, 0)] {
        save.stats.stats.insert(16, invalid);
        assert_eq!(tables.project_stats(&save).unwrap_err(), code::BAD_STATS);
        save.stats.stats.remove(16);
    }
    for bytes in [vec![], vec![0x55, 0xaa, 0x55, 0xaa, 96, 0, 0, 0]] {
        assert!(
            NativeAdmission::from_network_save(&bytes, &game(), 3, &tables)
                .unwrap()
                .is_err()
        );
    }
}

/// [`warlock`] with the fixed fields a checkpoint writes and one record per stat.
fn checkpoint_warlock() -> D2rSave {
    let mut save = warlock();
    let h = &mut save.head.header;
    h.stats = 16;
    h.skills = 30;
    h.component.resize(16, 0);
    h.comp_color.resize(16, 0);
    h.preview_items.resize(4, Default::default());
    h.preview_name.resize(96, 0);
    let HeaderLadder::LadderV104(ladder) = &mut h.ladder else { unreachable!() };
    ladder.save_times.resize(6, 0);
    ladder.experiences.resize(6, 0);
    save.head.quests.version = 6;
    save.head.quests.size = 298;
    save.head.waypoints.unk_02 = 1;
    save.head.waypoints.size = 80;
    save.head.intro.size = 52;
    save.stats.stats.remove(0);
    save
}

#[test]
fn native_saved_stats_past_the_attribute_ids_load_and_checkpoint_untracked() {
    use crate::character::{live_world::LiveSave, native_write::write_native};

    let tables = tables();
    let mut save = checkpoint_warlock();
    save.stats.stats.insert(16, word(255, 1));
    save.stats.stats.insert(17, word(370, 501));
    let stats = tables.project_stats(&save).unwrap();
    assert!(stats.changed_entries().all(|stat| stat.id <= LAST_SENT_STAT));
    assert!(stats.changed_entries().any(|stat| stat.id == 12));
    assert_eq!(admitted_saved_stats(&stats), [(255, 1), (370, 501)]);

    let bytes = save.encode_native(tables.save_tables()).unwrap();
    let admitted = NativeAdmission::from_network_save(&bytes, &game(), 3, &tables).unwrap().unwrap();
    let live = LiveSave { stats: vec![(370, 502)], ..LiveSave::default() };
    let checkpoint = write_native(admitted.save(), &live, &live, 1, tables.save_tables()).unwrap();
    let reloaded = NativeAdmission::from_network_save(&checkpoint, &game(), 3, &tables).unwrap().unwrap();
    let stats = tables.project_stats(reloaded.save()).unwrap();
    assert_eq!(admitted_saved_stats(&stats), [(255, 1), (370, 502)]);
}

#[test]
fn native_admission_and_checkpoint_preserve_the_largest_negotiated_save() {
    use crate::character::{live_world::LiveSave, native_write::write_native};
    use d2_gs::open_game::D2R_UPLOAD_LIMIT;

    let tables = tables();
    let mut save = checkpoint_warlock();

    let limit = D2R_UPLOAD_LIMIT as usize;
    let base = save.encode_native(tables.save_tables()).unwrap().len();
    save.items.trailing.resize(limit - 1 - base, 0xa5);
    let bytes = save.encode_native(tables.save_tables()).unwrap();
    assert_eq!(bytes.len(), limit - 1);
    let admitted = NativeAdmission::from_network_save(&bytes, &game(), 3, &tables).unwrap().unwrap();
    let live = LiveSave::default();
    assert_eq!(write_native(admitted.save(), &live, &live, 1, tables.save_tables()).unwrap(), bytes);

    save.items.trailing.push(0x5a);
    let oversized = save.encode_native(tables.save_tables()).unwrap();
    assert_eq!(oversized.len(), limit);
    assert!(matches!(
        NativeAdmission::from_network_save(&oversized, &game(), 3, &tables).unwrap(),
        Err(code::BAD_FILE)
    ));
    let error = write_native(&save, &live, &live, 1, tables.save_tables()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn loaded_life_leaves_the_first_health_link_to_regeneration() {
    use crate::egress::frame;

    let mut save = initialized_warlock();
    save.stats.stats[6] = word(6, 128 << 8);
    save.stats.stats[7] = word(7, 128 << 8);
    let admission = NativeAdmission::prepare(save, &game(), 3, &tables()).unwrap();
    let player = admission.live_player(NonZeroU32::MIN).unwrap();
    let mut game = frame::Game { clients: vec![player.client], ..Default::default() };
    frame::place_player(&mut game, 0, 1, vec![1]);
    game.frame += 1;
    frame::dispatch_player_timers(&mut game);
    assert!(game.update_list.is_empty());
    assert_eq!(game.clients[0].unit.unwrap().last_sent_hp_pct, 0);

    // The first drain queues health even at nearly full life. Subsequent
    // ticks need a change of more than four from the last queued value.
    game.clients[0].unit.as_mut().unwrap().hpregen = -256;
    for hp in (122..=127).rev() {
        game.frame += 1;
        frame::dispatch_player_timers(&mut game);
        let client = &game.clients[0];
        if hp == 127 || hp == 122 {
            assert_eq!(game.update_list, [0]);
            assert_eq!(client.staged_health.len(), 1);
            assert_eq!(client.staged_health[0].hp_pct128, hp);
        } else {
            assert!(game.update_list.is_empty());
            assert!(client.staged_health.is_empty());
        }
        frame::process_unit_update_flags(&mut game);
    }
}

#[test]
fn native_resource_caps_include_equipment_without_changing_base_maxima() {
    let mut unit = crate::egress::vitals::PlayerVitals {
        hitpoints: 601,
        max_life: 300,
        last_sent_hp_pct: 64,
        mana: 100,
        max_mana: 200,
        ..Default::default()
    };
    restore_resources(&mut unit, 600, 400);
    assert_eq!((unit.hitpoints, unit.mana), (600, 100));
    unit.hitpoints = 0;
    restore_resources(&mut unit, 600, 400);
    assert_eq!(
        (unit.hitpoints, unit.mana, unit.max_life, unit.max_mana),
        (600, 400, 300, 200)
    );
    assert_eq!(unit.last_sent_hp_pct, 64);
}

pub(in crate::character) fn native_paths() -> Vec<std::path::PathBuf> {
    let paths: Vec<_> = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    if paths.is_empty() {
        eprintln!("skipped: no native D2R extraction or installation configured");
    }
    paths
}

#[test]
fn native_installation_supplies_all_eight_bootstraps_and_save_tables() {
    for path in native_paths() {
        let mut source = DataSource::open_native_d2r(&path).unwrap();
        let tables = NativeTables::read(&mut source).unwrap();
        assert_eq!(tables.classes.len(), 8);
        assert!(tables.save_tables().stat(13).is_some());
        let admission = NativeAdmission::prepare(warlock(), &game(), 3, &tables).unwrap();
        let player = admission.live_player(NonZeroU32::MIN).unwrap();
        assert!(player.skills.contains(&(374, 3)));
        assert!(player.skills.contains(&(402, 8)));
    }
}

#[test]
fn native_weapon_switch_and_hotkeys_survive_leave_rejoin_and_switch_back() {
    use crate::{
        character::{live_world::LiveWorld, native_write::write_native},
        data_source::DataRoot,
        multi_peer::{ConnectionId, LiveDeparture, Peer, PeerIdentity},
        session::egress_frames::queue_load_into,
    };
    use d2_gs::d2gs_messages::{ClientMessage, c2s};

    for path in native_paths() {
        let root = DataRoot::native_d2r(path);
        root.share_reads();
        let tables = NativeTables::read(&mut root.open(true).unwrap()).unwrap();
        let spec = UploadGameSpec { char_name: "Switch", difficulty: 0, ..game() };
        let mut save = warlock();
        let h = &mut save.head.header;
        h.preview_name.fill(0);
        h.preview_name[..6].copy_from_slice(b"Switch");
        h.class = 1;
        h.merc = Default::default();
        save.items.tail.as_mut().unwrap().mercenary.items = None;
        h.town = vec![0x80, 0, 0];
        h.weapon_switch = 0x4000;
        h.skill_keys.fill(SkillKey { skill: u16::MAX, key: 0 });
        h.skill_keys[15].skill = 0xb024;
        h.selected_skills = [0, 38, 39, 40].map(|skill| SkillSelection { skill, item_index: 0 }).to_vec();
        save.skills.ranks.fill(0);
        for i in [0, 2, 3, 4] {
            save.skills.ranks[i] = 1;
        }
        save.stats.stats.remove(0);
        let mut bytes = save.encode_native(tables.save_tables()).unwrap();
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        for rejoin in [false, true] {
            let mut admission = NativeAdmission::from_network_save(&bytes, &spec, 3, &tables).unwrap().unwrap();
            let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(NonZeroU32::MIN).unwrap() else {
                panic!("expected native load")
            };
            let player = admission.live_player(NonZeroU32::MIN).unwrap();
            let mut world = LiveWorld::create(&root, &player, 1).unwrap();
            world.admit(peer, player.client.clone(), &player, &load, admission.load_priming_at(), &queue_load_into).unwrap();
            let sent = world.queued_join_messages(peer);
            assert_eq!(sent.iter().filter(|m| matches!(m, ServerMessage::WeaponSwitch(_))).count(), usize::from(rejoin));
            if rejoin {
                let switch = sent.iter().position(|m| matches!(m, ServerMessage::WeaponSwitch(_))).unwrap();
                let quests = sent.iter().position(|m| matches!(m, ServerMessage::QuestIntroFlags(_))).unwrap();
                assert!(switch < quests);
            }
            let keys: Vec<_> = sent.iter().filter_map(|m| match m {
                ServerMessage::SkillHotkey(k) => Some((k.slot, k.skill, k.hand)),
                _ => None,
            }).collect();
            assert_eq!(keys, if rejoin { vec![(3, 36, 8)] } else { vec![] });
            let control = sent.iter().position(|m| matches!(m, ServerMessage::GameHandshake(_))).unwrap();
            let selected: Vec<_> = sent[control..].iter().filter_map(|m| match m {
                ServerMessage::SetSkill(s) => Some((s.hand, s.skill)),
                _ => None,
            }).collect();
            assert_eq!(selected, if rejoin { [(1, 39), (0, 40)] } else { [(1, 0), (0, 38)] });
            let original = world.save_state(peer);
            assert!((1..=25).any(|frame| world.frame(frame, Default::default()).unwrap().contains(&peer)));
            if !rejoin {
                world.apply(peer, &ClientMessage::SelectSkill(c2s::SelectSkill {
                    skill: 36, hand: 0x8000, source: u32::MAX,
                }).encode());
                world.apply(peer, &ClientMessage::BindHotkey(c2s::BindHotkey {
                    skill: 36, left: true, hotkey: 3, item_id: u32::MAX,
                }).encode());
            }
            world.apply(peer, &ClientMessage::SwitchEquip(c2s::SwitchEquip {}).encode());
            world.depart(peer, LiveDeparture::Left);
            bytes = write_native(admission.save(), &original, &world.save_state(peer), 0, tables.save_tables()).unwrap();
            let read = D2rSave::parse_native(&bytes, tables.save_tables()).unwrap();
            let header = &read.head.header;
            assert_eq!(header.weapon_switch, if rejoin { 0x4000 } else { 0x4001 });
            assert_eq!(header.skill_keys[3], SkillKey { skill: 0x8024, key: 0 });
            assert_eq!(header.skill_keys[15], save.head.header.skill_keys[15]);
            let expected = if rejoin { [36, 38, 39, 40] } else { [39, 40, 36, 38] };
            assert_eq!(header.selected_skills, expected.map(|skill| SkillSelection { skill, item_index: 0 }));
        }
    }
}
