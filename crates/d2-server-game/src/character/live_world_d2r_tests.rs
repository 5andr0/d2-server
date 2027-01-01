//! Compare converted tables and classic archives under identical seeds. Check layouts, population,
//! waypoint travel, loot, store stock, gambling and hire lists in every difficulty.
//!
//! Comparisons require both `D2_SERVER_TEST_DATA_D2R` and `D2_SERVER_TEST_DATA`. Override the
//! seeds with the comma-separated `D2_SERVER_TEST_D2R_SEEDS`. Native tests run independently
//! for each extraction or installation in `D2_SERVER_TEST_DATA_D2R` and `D2_SERVER_TEST_DATA_D2R_INSTALL`.

use std::{collections::BTreeMap, sync::Arc};

use crate::{
    data_source::{DataKind, DataRoot, DataSource},
    egress::{
        frame::{Client, STATE_IN_GAME},
        vitals::PlayerVitals,
    },
    item::{
        drop::VictimKind,
        drop_spot::open_area,
        ground::{DropGame, Killer, Loot, Victim},
    },
    live_handoff::LiveGame,
    monster::{ai::UNIT_MONSTER, tables::{AnimData, MonClassTable}},
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    npc::{HIRE_CLASSES, NpcTables, rolls, store},
    preset_resources::act1_town::moor_border::room_population::PopulationStart,
    quest::act_of_level,
    seed::{Seed, streams::UnitType},
    world::{
        generated::{World, WorldSource},
        object_ops::WaypointTravel,
    },
};

use super::{
    super::{LiveData, LivePlayer, LiveWorld},
    TravelStep,
};

const SEEDS: [u32; 3] = [1, 0x1234_5678, 0xdead_beef];
const DIFFICULTIES: [u8; 3] = [0, 1, 2];

/// The waypoint levels of the five acts, in tour order.
const WAYPOINT_TOUR: [i32; 38] = [
    3, 4, 5, 6, 27, 29, 32, 35, // Act I
    40, 48, 42, 57, 43, 44, 52, 74, 46, // Act II
    75, 76, 78, 79, 80, 81, 83, 101, // Act III
    103, 106, 107, // Act IV
    109, 111, 112, 113, 115, 123, 117, 118, 129, // Act V
    1, // back to the Rogue Encampment
];
/// Levels that use waypoint spawn type 0x0D.
const KIND_D_LEVELS: [i32; 11] = [1, 40, 75, 103, 109, 46, 74, 133, 134, 135, 136];
/// Frames between two arrivals.
const DWELL: u32 = 12;

#[path = "live_world_monster_status_tests.rs"]
mod monster_status;
#[path = "live_world_mosaic_tests.rs"]
mod mosaic;
#[path = "live_world_bound_demon_tests.rs"]
mod bound_demon;

/// Compare each converted build separately with the same classic archives.
fn for_each_converted_build(check: impl Fn(&DataRoot, &DataRoot)) {
    let (Some(later), Some(classic)) = (std::env::var_os("D2_SERVER_TEST_DATA_D2R"), std::env::var_os("D2_SERVER_TEST_DATA")) else {
        eprintln!("skipped: D2_SERVER_TEST_DATA_D2R and D2_SERVER_TEST_DATA are not both set");
        return;
    };
    let classic = DataRoot::legacy(classic);
    for path in std::env::split_paths(&later).filter(|path| !path.as_os_str().is_empty()) {
        eprintln!("comparing converted data from {}", path.display());
        check(&DataRoot::new(DataKind::D2r, path), &classic);
    }
}

fn native_roots() -> impl Iterator<Item = DataRoot> {
    let paths: Vec<_> = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    if paths.is_empty() {
        eprintln!("skipped: no native D2R extraction or installation configured");
    }
    paths.into_iter().map(|path| {
        eprintln!("loading native data from {}", path.display());
        let root = DataRoot::native_d2r(path);
        root.share_reads();
        root
    })
}

#[test]
fn native_d2r_character_startup_loads_levels_starters_and_appearance() {
    for root in native_roots() {
        let mut archives = root.open(true).unwrap();
        let tables = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
        let validation = &tables.validation;
        validation.starter.as_ref().expect("installed starter tables");
        assert!(validation.derived.is_some(), "missing appearance and stamina tables");
        let town = validation.levels.starting_town(&[0; d2_save::save_header::HEADER_LEN], 0).unwrap();
        assert_eq!((town.act, town.level_id), (0, 1));
    }
}

#[test]
fn native_d2r_colossal_summit_generates_portal_landing_and_solid_presets() {
    use crate::preset_resources::act45::COLOSSAL_SUMMIT;

    for root in native_roots() {
        let mut data = root.open(true).unwrap();
        let seed = SEEDS[0];
        let game = LiveGame { difficulty: 2, expansion: true, multiplayer: true };
        let (source, stage) = WorldSource::generate_act5_for_difficulty(&mut data, seed, game.difficulty).unwrap();
        let (points, _) = source.level_spawn_points.get(&COLOSSAL_SUMMIT)
            .unwrap_or_else(|| panic!("missing Summit marker, generation errors: {:?}", source.plains_error));
        assert_eq!(points.as_slice(), &[[5010, 2025, 11]]);

        let mut world = World::new(&source, stage, population_start(seed), game).unwrap();
        let mut map = world.map.take().unwrap();
        // Use the portal's size-three probe before any Summit room is active.
        let (landing, [x, y]) = world.init_level(&mut map, COLOSSAL_SUMMIT, 11, 3).unwrap().unwrap();
        assert_eq!(world.rooms[landing].level, COLOSSAL_SUMMIT);
        assert_eq!([x, y], [25053, 10128]);
        assert_eq!(map.block_all_width(Some(landing), x, y, 3, 0xbe11), 0);

        for room in 0..world.rooms.len() {
            if world.rooms[room].level == COLOSSAL_SUMMIT {
                world.init_room_ex(&mut map, room).unwrap();
            }
        }
        // Check terrain before population adds any object footprints.
        assert!(world.rooms.iter().enumerate().any(|(room, info)| {
            info.level == COLOSSAL_SUMMIT && map.rooms[room].cells.iter().any(|cell| cell & 1 != 0)
        }));
        world.init_new_rooms(&mut map).unwrap();
        let mut objects: Vec<_> = world.objects.iter()
            .filter(|object| world.rooms[object.room].level == COLOSSAL_SUMMIT)
            .collect();
        objects.sort_by_key(|object| object.class);
        let expected = [
            (583, [25048, 10078]),
            (584, [25037, 10077]),
            (585, [25048, 10067]),
            (586, [25058, 10077]),
        ];
        assert_eq!(objects.len(), expected.len());
        for (object, (class, [x, y])) in objects.into_iter().zip(expected) {
            assert_eq!((object.class, object.position, object.mode), (class, [x, y], 0));
            let radius = if class == 583 {
                assert_eq!(object.shape.operate, 74);
                0
            } else {
                assert_eq!(object.shape.init, 80);
                assert_eq!((object.shape.has_collision[3], object.shape.has_collision[4]), (1, 0));
                1
            };
            assert_eq!(object.shape.size, [2 * radius + 1; 2]);
            for dx in -radius..=radius {
                for dy in -radius..=radius {
                    let cell = map.cell(Some(object.room), x + dx, y + dy).unwrap();
                    assert_ne!(cell & 0x400, 0, "missing collision for class {class} at offset {dx},{dy}");
                }
            }
        }
    }
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_and_converted_combat_keep_distinct_skill_and_missile_callbacks() {
    let mut roots = native_roots().peekable();
    assert!(roots.peek().is_some(), "set a D2R data path");
    for native in roots {
        // Use the same files for both rule sets. A slot can mean a different
        // skill in the two layouts, so the conversion must stay row-specific.
        let converted = DataRoot::new(DataKind::D2r, &native.dir);
        for (root, is_native) in [(&converted, false), (&native, true)] {
            let mut source = root.open(true).unwrap();
            let (rules, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
            let callbacks = |id: usize| {
                let row = &rules.skills[id];
                (row.srvstfunc, row.srvdofunc, row.srvstopfunc)
            };
            for (id, classic, later) in [
                (19, (7, 2, 0), (7, 2, 0)),
                (133, (0, 70, 0), (68, 70, 0)),
                (147, (0, 9, 0), (67, 9, 0)),
                (151, (38, 76, 0), (38, 76, 1)),
                (215, (64, 109, 0), (67, 9, 0)),
                (328, (37, 109, 0), (67, 9, 0)),
            ] {
                assert_eq!(callbacks(id), if is_native { later } else { classic }, "skill {id}, native {is_native}");
            }
            assert_eq!(rules.skills[19].always_hit, is_native);
            assert!(!rules.skills[10].always_hit);
            if is_native {
                assert_eq!(rules.skills[19].param[8], 30);
                assert_eq!(callbacks(382), (64, 158, 0)); // Bind Demon
                assert_eq!(callbacks(410), (38, 168, 1)); // Talic
                assert_eq!(callbacks(411), (0, 109, 0)); // Itemless Town Portal
            }
            for id in [55, 234] {
                let bolt = &rules.missiles[id];
                assert_eq!((bolt.srv_do_func, bolt.srv_hit_func), (1, 7));
                assert_eq!((bolt.srv_dmg_func, bolt.hit_par2), if is_native { (15, 3) } else { (0, 1) });
                if is_native {
                    assert_eq!((bolt.hit_par1, bolt.hit_par3, bolt.d_param[0]), (1, 0, 0));
                }
            }
        }
    }
}

#[test]
fn live_cache_identity_keeps_native_and_converted_worlds_separate() {
    fn check(root: &DataRoot, preload: &LiveData, classes: usize, reused: bool) {
        let world = LiveWorld::create_game(Some(preload.clone()), root, true, 0, false, SEEDS[0]).unwrap();
        let loot = &world.area.st.loot.as_ref().unwrap().data;
        assert_eq!(world.act_slot(0).world.combat.classes.len(), classes);
        assert_eq!(world.tohit_factors.len(), classes);
        assert_eq!(world.npc.tables.as_ref().unwrap().char_stats.len(), classes);
        assert_eq!(loot.charstats.len(), classes * super::super::CHARSTATS_ROW);
        assert_eq!(Arc::ptr_eq(loot, &preload.loot), reused);
    }

    for native in native_roots() {
        // Same files and mode, but the converted layout keeps the seven classic classes.
        let converted = DataRoot::new(DataKind::D2r, &native.dir);
        converted.share_reads();
        let classic = LiveData::load(&converted, true, 0).unwrap();
        check(&native, &classic, 8, false);

        let live = LiveData::load(&native, true, 0).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| check(&converted, &live, 7, false));
            check(&native, &live, 8, true);
        });
        let mut source = converted.open(true).unwrap();
        let tables = crate::character::PreparedCharacterTables::read(&mut source)
            .unwrap()
            .with_carried_items(&mut source)
            .unwrap();
        assert_eq!(tables.loot_data.unwrap().charstats, classic.loot.charstats);
    }
}

#[test]
fn games_of_one_root_share_their_tables_and_other_roots_do_not() {
    for native in native_roots() {
        let converted = DataRoot::new(DataKind::D2r, &native.dir);
        converted.share_reads();
        let first = LiveData::shared(&native, true, 0).unwrap();
        let second = LiveData::shared(&native, true, 2).unwrap();
        assert!(Arc::ptr_eq(&first.loot, &second.loot));
        let world = LiveWorld::create_game(Some(second), &native, true, 2, false, SEEDS[0]).unwrap();
        assert!(Arc::ptr_eq(&world.area.st.loot.as_ref().unwrap().data, &first.loot));

        let other = LiveData::shared(&converted, true, 0).unwrap();
        assert!(!Arc::ptr_eq(&first.loot, &other.loot));
    }
}

#[test]
fn native_d2r_warlock_anya_rewards_match_the_installed_class_upgrades() {
    use crate::quest::{a5q3::class_rewards, code};

    for root in native_roots() {
        let data = LiveData::load(&root, true, 0).unwrap();
        let tables = &data.loot.tables;
        let tiers = [0, 1, 2].map(|tier| class_rewards(tier, 7));
        assert!(tiers.iter().all(|row| row.len() == 5));
        for slot in 0..5 {
            let codes = tiers.map(|row| code(row[slot]));
            for item in codes {
                let base = tables.item(tables.class_from_code(item).unwrap()).unwrap();
                assert_eq!(tables.restricted_class(base.item_type()), Some(7));
                assert_eq!([base.norm_code(), base.uber_code(), base.ultra_code()], codes);
            }
        }
    }
}

#[test]
fn native_d2r_world_startup_admits_a_player_in_the_rogue_encampment() {
    for root in native_roots() {
        let data = LiveData::load(&root, true, 0).unwrap();
        assert_eq!(data.npc_tables.char_stats.len(), 8);
        assert!(data.npc_tables.skill_alloc.iter().any(|skill| skill.charclass == 7));
        assert!(!data.superuniques.is_empty());

        let (client, player) = tour_player(0);
        let mut world = LiveWorld::create_from(Some(data), &root, &player, SEEDS[0]).unwrap();
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.frame(1, BTreeMap::new()).unwrap();
        let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
        assert_eq!(world.room_level(room), Some(1));
        assert!(world.act_slot(0).world.rooms.iter().any(|room| room.level == 2));
    }
}

#[test]
fn native_d2r_warlock_den_respec_and_training_survive_rejoin() {
    use std::num::NonZeroU32;
    use d2_gs::d2gs_messages::{ClientMessage, c2s};
    use crate::{
        character::{
            native_load::{NativeAdmission, NativeTables, tests::initialized_warlock},
            native_write::write_native,
        },
        multi_peer::LiveDeparture,
        quest::{get, qs, real},
        save_transfer::UploadGameSpec,
        session::{ApplicationLoad, queue_load_into},
    };

    let mut save = initialized_warlock();
    // One point above each starting attribute, with room for the reduction in vitals.
    for (row, value) in save.stats.stats.iter_mut().zip([16, 21, 21, 26]) {
        row.value = Some(value);
    }
    save.head.quests.records[0].words[usize::from(real::DEN)] = 1 << qs::REWARD_AWAITS;
    let name = save.name();
    let spec = UploadGameSpec { char_name: &name, expansion: true, hardcore: true, difficulty: 0, ladder: false, is_bnet: false };
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    for root in native_roots() {
        let tables = NativeTables::read(&mut root.open(true).unwrap()).unwrap();
        let mut bytes = save.encode_native(tables.save_tables()).unwrap();
        for rejoin in [false, true] {
            let mut admission = NativeAdmission::from_network_save(&bytes, &spec, 3, &tables).unwrap().unwrap();
            let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(NonZeroU32::MIN).unwrap() else {
                panic!("expected native character bootstrap");
            };
            let player = admission.live_player(NonZeroU32::MIN).unwrap();
            let mut world = LiveWorld::create(&root, &player, SEEDS[0]).unwrap();
            world.admit(peer, player.client.clone(), &player, &load, admission.load_priming_at(), &queue_load_into).unwrap();
            assert!((1..=25).any(|frame| world.frame(frame, Default::default()).unwrap().contains(&peer)));
            let original = world.save_state(peer);
            let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
            let unit_id = world.spawn_quest_monster(0x94, room, x + 3, y).unwrap();
            let reset = ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id: unit_id, item_id: 0 }).encode();
            if rejoin {
                assert_eq!((player.strength, player.energy, player.dexterity, player.vitality), (15, 20, 20, 25));
                assert_eq!((player.stat_points, player.new_skills), (6, 12));
                for quest in [real::DEN, real::RESPEC] {
                    assert!(get(&player.quest_record, quest, qs::COMPLETED));
                    assert!(!get(&player.quest_record, quest, qs::REWARD_AWAITS));
                }
                world.apply(peer, &reset);
                let unit = world.player_unit_id(0).unwrap();
                let learned = &world.area.st.combat.skill_levels[&unit];
                assert!(!learned.contains_key(&374));
                for id in [395, 399, 397, 402] {
                    assert_eq!(learned.get(&id), Some(&1));
                }
                continue;
            }
            world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id }).encode());
            world.apply(peer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id }).encode());
            world.apply(peer, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id: unit_id, message: 0x4c }).encode());
            assert!(world.save_state(peer).stats.contains(&(5, 5)));
            world.apply(peer, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: 1, unit_id }).encode());
            world.apply(peer, &reset);
            let refunded = world.save_state(peer);
            assert!(refunded.stats.contains(&(5, 16)));
            assert_eq!(refunded.skills.as_deref(), Some([0u8; 30].as_slice()));

            // Refuse a foreign skill and a locked Abyss, then learn the full prerequisite chain.
            for skill in [36, 402, 395, 399, 397, 402] {
                world.apply(peer, &ClientMessage::SkillPoint(c2s::SkillPoint { skill }).encode());
            }
            world.depart(peer, LiveDeparture::Left);
            bytes = write_native(admission.save(), &original, &world.save_state(peer), 0, tables.save_tables()).unwrap();
        }
    }
}

#[test]
fn native_d2r_warlock_tours_towns_and_waypoints_in_all_five_acts() {
    use std::num::NonZeroU32;

    use crate::{
        character::native_load::{NativeAdmission, NativeTables, tests::initialized_warlock},
        quest::{qs, real},
        save_transfer::UploadGameSpec,
        session::{ApplicationLoad, queue_load_into},
        world::object_ops::{enable_waypoint, new_waypoints, operate},
    };

    // Act index, level and saved waypoint bit. Keep the expected locations independent
    // of both the generated rooms and the game's level-to-act lookup.
    const STOPS: [(u8, i32, u8); 10] = [
        (0, 3, 1),
        (1, 40, 9), (1, 48, 10),
        (2, 75, 18), (2, 76, 19),
        (3, 103, 27), (3, 106, 28),
        (4, 109, 30), (4, 111, 31),
        (0, 1, 0),
    ];

    fn arrive(world: &mut LiveWorld, peer: Peer, act: u8, level: i32) {
        world.wait_for_act_builds();
        for _ in 0..100 {
            world.frame(world.game.frame + 1, BTreeMap::new()).unwrap();
            world.flush(peer, false);
            let client = &world.game.clients[0];
            if client.connection_state == STATE_IN_GAME && client.near_rooms_active && !world.travel_pending(0) {
                break;
            }
        }
        let client = &world.game.clients[0];
        assert!(!world.travel_pending(0) && client.near_rooms_active, "level {level} never became ready");
        assert_eq!(client.connection_state, STATE_IN_GAME, "level {level}");
        assert_eq!((world.client_act(0), client.act), (act, Some(act)), "level {level}");
        let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
        assert_eq!(client.room, Some(room as u32), "level {level}");
        // Admission shares the client's room until a relocation sets a separate unit room.
        assert_eq!(client.current_unit_room(), Some(room as u32), "level {level}");
        assert_eq!(world.act_of_global_room(room), Some(act), "level {level}");
        assert_eq!(world.room_level(room), Some(level));
        let unit = &world.area.st.units[world.player_unit_id(0).unwrap() as usize];
        assert_eq!((unit.class_id, unit.room), (7, client.room), "level {level}");
        let quests = world.area.quests().unwrap();
        let owner = &quests.players[quests.player_by_client(0).unwrap()];
        assert_eq!(quests.room_level(client.room), Some(level));
        assert_eq!((owner.client_act, owner.room, owner.level), (act, client.room, Some(level)));
    }

    let mut history = new_waypoints();
    for (_, _, bit) in STOPS {
        enable_waypoint(&mut history, bit);
    }
    let mut save = initialized_warlock();
    save.head.waypoints.records[0].history = history.to_vec();
    for access in [real::ABLE_ACT2, real::ABLE_ACT3, real::ABLE_ACT4, real::ABLE_ACT5] {
        save.head.quests.records[0].words[usize::from(access)] = 1 << qs::COMPLETED;
    }
    let name = save.name();
    let spec = UploadGameSpec { char_name: &name, expansion: true, hardcore: true, difficulty: 0, ladder: false, is_bnet: false };
    for root in native_roots() {
        let tables = NativeTables::read(&mut root.open(true).unwrap()).unwrap();
        let bytes = save.encode_native(tables.save_tables()).unwrap();
        let mut admission = NativeAdmission::from_network_save(&bytes, &spec, d2_save::d2r::game_version::WARLOCK, &tables)
            .unwrap()
            .unwrap();
        let ApplicationLoad::ReadyGrouped(bootstrap) = admission.load_for_peer(NonZeroU32::MIN).unwrap() else {
            panic!("expected native character bootstrap");
        };
        let player = admission.live_player(NonZeroU32::MIN).unwrap();
        assert_eq!(player.waypoints, history);
        assert!(player.skills.contains(&(374, 3)));
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        let mut world = LiveWorld::create(&root, &player, SEEDS[0]).unwrap();
        world.admit(peer, player.client.clone(), &player, &bootstrap, admission.load_priming_at(), &queue_load_into).unwrap();
        arrive(&mut world, peer, 0, 1);
        assert_eq!(world.game.clients[0].class, 7);

        // Admission uses a town start. Use the comparison tour's placement for the
        // first stop, then depart from each actual waypoint object.
        let mut waypoint = None;
        for (act, level, bit) in STOPS {
            if let Some(guid) = waypoint {
                let needs_build = !world.act_resident_or_building(act);
                world.take_waypoint(0, guid, level as u16).unwrap();
                assert_eq!(world.travel_pending(0), needs_build, "travel to level {level}");
            } else {
                take_waypoint(&mut world, level).unwrap();
            }
            arrive(&mut world, peer, act, level);
            let map = &world.act_slot(act).world;
            assert_eq!(map.combat.classes.len(), 8, "level {level}");
            assert_eq!(map.waypoint_id(level), Some(bit), "level {level}");
            assert_eq!(map.waypoints(0), Some(&history), "level {level}");
            let object = map
                .objects
                .iter()
                .find(|object| object.shape.operate == operate::WAYPOINT && map.rooms[object.room].level == level)
                .unwrap_or_else(|| panic!("missing waypoint at level {level}"));
            waypoint = Some(object.guid);
        }
        assert_eq!(world.act_builds.loop_holds, 0);
    }
}

#[test]
fn native_d2r_colossal_summit_cube_opens_one_permanent_pair_per_game() {
    use super::super::itemtail_tests::carried;
    use crate::{
        item::{cube::PAGE_CUBE, generate::mode, pickup::{PAGE_INVENTORY, UNIT_ITEM}},
        world::portal::{RED_PORTAL, UNIT_OBJECT, player_sound},
    };
    use d2_gs::d2gs_messages::{ClientMessage, c2s};

    fn fill(world: &mut LiveWorld, seat: usize) -> Vec<u32> {
        let loot = world.area.st.loot.as_mut().unwrap();
        let mut ids = Vec::new();
        for (i, code) in [*b"ua1 ", *b"ua2 ", *b"ua3 ", *b"ua4 ", *b"ua5 "].into_iter().enumerate() {
            let pos = (i as i32 % 3, 2 * (i as i32 / 3));
            let item = carried(loot, code, mode::CONTAINER, PAGE_CUBE, pos);
            ids.push(item.guid);
            loot.inventory(seat).items.push(item);
        }
        ids
    }

    fn contents(world: &mut LiveWorld, seat: usize) -> Vec<u32> {
        let inventory = world.area.st.loot.as_mut().unwrap().inventory(seat);
        inventory.items.iter().filter(|item| item.page == PAGE_CUBE).map(|item| item.guid).collect()
    }

    fn step(world: &mut LiveWorld) {
        world.frame(world.game.frame + 1, BTreeMap::new()).unwrap();
    }

    fn cross(world: &mut LiveWorld, peer: Peer, unit_id: u32, target: i32) {
        let click = ClientMessage::Interact(c2s::Interact { unit_type: u32::from(UNIT_OBJECT), unit_id });
        world.apply(peer, &click.encode());
        for _ in 0..50 {
            step(world);
            let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
            if world.room_level(room) == Some(target) {
                assert_eq!(world.game.clients[0].room, Some(room as u32));
                return;
            }
        }
        panic!("portal {unit_id} did not reach level {target}");
    }

    let button = |button| ClientMessage::UiButton(c2s::UiButton { button, param_high: 0, param_low: 0 }).encode();
    let heard = |bytes: &[u8], guid, sound| {
        let packet = player_sound(guid, sound);
        bytes.windows(packet.len()).any(|w| w == packet)
    };
    for root in native_roots() {
        let mut world = LiveWorld::create_game(None, &root, true, 2, false, SEEDS[0]).unwrap();
        let [hero, guest] = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
        for (seat, peer) in [hero, guest].into_iter().enumerate() {
            let (_, mut player) = tour_player(2);
            player.act = if seat == 0 { 4 } else { 0 };
            player.client.guid = seat as u32 + 1;
            player.client.char_name = if seat == 0 { b"Summit".to_vec() } else { b"Guest".to_vec() };
            world.admit(peer, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();
            world.game.clients[seat].connection_state = STATE_IN_GAME;
        }
        step(&mut world);
        for (seat, peer) in [hero, guest].into_iter().enumerate() {
            let loot = world.area.st.loot.as_mut().unwrap();
            loot.set_native_inventory_owner(seat, 0, 3).unwrap();
            let cube = carried(loot, *b"box ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
            let item_id = cube.guid;
            loot.inventory(seat).items.push(cube);
            let (x, y) = world.game.clients[seat].unit.unwrap().position;
            world.apply(peer, &ClientMessage::UseItem(c2s::UseItem { item_id, x, y }).encode());
            assert_eq!(world.interaction_target(seat), Some((UNIT_ITEM, item_id)));
            world.flush(peer, false);
        }

        let other_inputs = fill(&mut world, 1);
        world.apply(guest, &button(0x18));
        assert!(heard(&world.flush(guest, false).concat(), 2, 0x15));
        assert_eq!(contents(&mut world, 1), other_inputs);
        assert!(world.area.st.cube_portal_counts.is_empty());

        fill(&mut world, 0);
        world.apply(hero, &button(0x18));
        assert!(contents(&mut world, 0).is_empty());
        step(&mut world);
        assert!(heard(&world.flush(hero, false).concat(), 1, 4));
        let map = &world.act_slot(4).world;
        let near = map.objects.iter().find(|o| o.class == RED_PORTAL && o.shrine == 137).unwrap();
        let far = map.object(near.pair.unwrap()).unwrap();
        let (town, summit) = (near.guid, far.guid);
        assert_eq!((near.mode, far.mode), (1, 2));
        assert!(far.targetable);
        let opening = near.shape.mode_end(1);
        assert_eq!((map.rooms[near.room].level, map.rooms[far.room].level), (109, 137));
        assert_eq!((far.class, far.shrine, far.pair), (RED_PORTAL, 109, Some(town)));
        assert_eq!((near.timer_owner, far.timer_owner), (Some(1), Some(1)));
        assert!(map.portal_hold[near.room] && map.portal_hold[far.room]);
        assert!(map.population.has_preset_spawn(137, 11));
        assert!(map.own_portals(0).is_none());

        // Every town checks the shared limit before the destination's act.
        let retry = fill(&mut world, 0);
        for (seat, peer) in [hero, guest].into_iter().enumerate() {
            world.flush(peer, false);
            world.apply(peer, &button(0x18));
            let sent = world.flush(peer, false).concat();
            assert!(!heard(&sent, seat as u32 + 1, 0x15));
            assert!(!heard(&sent, seat as u32 + 1, 4));
            world.apply(peer, &button(0x17));
        }
        assert_eq!(contents(&mut world, 0), retry);
        assert_eq!(contents(&mut world, 1), other_inputs);
        assert_eq!(world.area.st.cube_portal_counts.values().copied().collect::<Vec<_>>(), [1]);
        for _ in 0..opening {
            step(&mut world);
        }
        let opened = world.act_slot(4).world.object(town).unwrap();
        assert!(opened.mode == 2 && opened.targetable);
        cross(&mut world, hero, town, 137);
        // Outside a town refusal is audible even after the cap has been reached.
        world.flush(hero, false);
        world.cube_transmute(0);
        assert!(heard(&world.flush(hero, false).concat(), 1, 0x15));
        assert_eq!(contents(&mut world, 0), retry);
        world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: u32::from(UNIT_OBJECT), unit_id: summit }).encode());
        step(&mut world);
        assert_eq!(world.room_level(world.slots[0].as_ref().unwrap().walker.path.room.unwrap()), Some(137));
        for _ in 0..75 {
            step(&mut world);
        }
        cross(&mut world, hero, summit, 109);
        assert_eq!(world.act_slot(4).world.object(town).unwrap().pair, Some(summit));
        assert_eq!(world.act_slot(4).world.object(summit).unwrap().pair, Some(town));
    }
}

#[test]
fn native_d2r_town_portal_skill_opens_an_owned_pair_without_a_scroll() {
    const PORTAL: i32 = 411;
    for root in native_roots() {
        let data = LiveData::load(&root, true, 0).unwrap();
        let (client, player) = tour_player(0);
        let mut world = LiveWorld::create_from(Some(data), &root, &player, SEEDS[0]).unwrap();
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.frame(1, BTreeMap::new()).unwrap();

        let rules = world.area.st.combat.rules.as_ref().unwrap();
        assert_eq!(rules.skills[PORTAL as usize].srvdofunc, 109);
        assert!(rules.prevent_town_portal[136] && rules.prevent_town_portal[137]);
        let unit = world.player_unit_id(0).unwrap();
        world.area.st.combat.set_player_skill(unit, PORTAL, 1);
        world.area.select_skill(0, PORTAL, false);
        let cast = |world: &mut LiveWorld| {
            let (x, y) = world.game.clients[0].unit.unwrap().position;
            world.area.player_right_skill_at(&world.game, 0, x as i32, y as i32);
            for _ in 0..30 {
                world.frame(world.game.frame + 1, BTreeMap::new()).unwrap();
            }
        };
        cast(&mut world);
        assert_eq!(world.act_slot(0).world.own_portals(0), None);

        world.host_init_level(0, 3, 0).unwrap();
        world.frame(world.game.frame + 1, BTreeMap::new()).unwrap();
        cast(&mut world);
        let map = &world.act_slot(0).world;
        let (field, Some(town)) = map.own_portals(0).expect("field portal") else { panic!("missing return portal") };
        for (guid, twin, level) in [(field, town, 3), (town, field, 1)] {
            let portal = map.object(guid).unwrap();
            assert_eq!(portal.pair, Some(twin));
            assert_eq!(map.rooms[portal.room].level, level);
            assert_eq!(portal.timer_owner, Some(world.game.clients[0].guid));
        }

        // Resolve the queued action without advancing the frame so the cast sound is observable.
        let recast = |world: &mut LiveWorld| {
            use crate::monster::live::combat::skill_base::WorldSkillUse;
            world.game.clients[0].event_sound = None;
            world.area.st.combat.world_skill_uses.push((0, WorldSkillUse::TownPortal));
            world.with_frame_state(|state, area, game| state.drain_world_skill_uses(area, game)).unwrap().unwrap();
        };
        let (x, y) = world.game.clients[0].unit.unwrap().position;
        let mut blocked = Vec::new();
        let collision = world.area.map_mut();
        for i in x as i32 - 50..=x as i32 + 50 {
            for j in y as i32 - 50..=y as i32 + 50 {
                if let Some(cell) = collision.cell_at_mut(i, j) {
                    blocked.push((i, j, *cell));
                    *cell |= crate::path::COLLIDE_WALL;
                }
            }
        }
        recast(&mut world);
        assert_eq!(world.act_slot(0).world.own_portals(0), Some((field, Some(town))));
        assert!(world.game.clients[0].event_sound.is_none());

        for (i, j, value) in blocked {
            *world.area.map_mut().cell_at_mut(i, j).unwrap() = value;
        }
        recast(&mut world);
        let map = &world.act_slot(0).world;
        assert!(map.object(field).is_none() && map.object(town).is_none());
        let Some((new_field, Some(new_town))) = map.own_portals(0) else { panic!("missing replacement pair") };
        for guid in [new_field, new_town] {
            let portal = map.object(guid).unwrap();
            assert!(map.portal_hold[portal.room]);
            assert_eq!(portal.timer_owner, Some(world.game.clients[0].guid));
        }
        let sound = crate::world::portal::player_sound(world.game.clients[0].guid, 7);
        assert_eq!(world.game.clients[0].event_sound, Some((sound, None)));
    }
}

fn seeds() -> Vec<u32> {
    match std::env::var("D2_SERVER_TEST_D2R_SEEDS") {
        Ok(list) => list
            .split(',')
            .map(|word| {
                let word = word.trim();
                match word.strip_prefix("0x") {
                    Some(hex) => u32::from_str_radix(hex, 16).expect("a hex seed"),
                    None => word.parse().expect("a seed"),
                }
            })
            .collect(),
        Err(_) => SEEDS.to_vec(),
    }
}

/// Lines of one data root's run that must equal the other root's, with a label each.
#[derive(Default)]
struct Trace {
    lines: Vec<(String, String)>,
}

impl Trace {
    fn push(&mut self, label: impl Into<String>, line: impl Into<String>) {
        self.lines.push((label.into(), line.into()));
    }
}

/// The differences of `later` against `classic`: every differing label once, with both lines
/// (cut to 400 characters), at most `limit` of them.
fn compare(name: &str, later: &Trace, classic: &Trace, limit: usize, fails: &mut Vec<String>) {
    let cut = |line: &str| line.chars().take(400).collect::<String>();
    fn group(trace: &Trace) -> BTreeMap<&str, Vec<&str>> {
        let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (label, line) in &trace.lines {
            groups.entry(label).or_default().push(line);
        }
        groups
    }
    let (ours, theirs) = (group(later), group(classic));
    let mut labels: Vec<&str> = ours.keys().chain(theirs.keys()).copied().collect();
    labels.sort_unstable();
    labels.dedup();
    let (mut shown, mut differing) = (0, 0);
    for label in &labels {
        let (a, b) = (ours.get(label).map_or(&[][..], |lines| &lines[..]), theirs.get(label).map_or(&[][..], |lines| &lines[..]));
        let first = a.iter().zip(b).position(|(x, y)| x != y);
        if first.is_none() && a.len() == b.len() {
            continue;
        }
        differing += 1;
        if shown < limit {
            shown += 1;
            let index = first.unwrap_or(a.len().min(b.len()));
            fails.push(format!(
                "{name} {label}: {} lines later, {} classic; line {index}: later {} | classic {}",
                a.len(),
                b.len(),
                a.get(index).map_or("(none)".to_owned(), |line| cut(line)),
                b.get(index).map_or("(none)".to_owned(), |line| cut(line)),
            ));
        }
    }
    eprintln!(
        "{name}: {} groups, {} lines later, {} classic, {differing} groups differ",
        labels.len(),
        later.lines.len(),
        classic.lines.len()
    );
}

fn population_start(seed: u32) -> PopulationStart {
    PopulationStart {
        game_seed: Seed::from_initial(seed),
        region_seed: seed.wrapping_mul(37).wrapping_add(1),
        control_draw: seed.wrapping_mul(101).wrapping_add(7),
        guids: [0; 3],
    }
}

/// Generate rooms for one act, seed and difficulty. Allocate each room in turn and record what
/// spawns.
fn act_trace(data: &mut DataSource, act: u8, map_seed: u32, difficulty: u8, trace: &mut Trace) {
    let label = format!("d{difficulty} seed {map_seed:#x} act {}", act + 1);
    let generated = match act {
        0 => WorldSource::generate_for_difficulty(data, map_seed, difficulty),
        1 => WorldSource::generate_act2_for_difficulty(data, map_seed, difficulty),
        2 => WorldSource::generate_act3_for_difficulty(data, map_seed, difficulty),
        3 => WorldSource::generate_act4_for_difficulty(data, map_seed, difficulty),
        _ => WorldSource::generate_act5_for_difficulty(data, map_seed, difficulty),
    };
    let (source, stage) = match generated {
        Ok(generated) => generated,
        Err(error) => {
            trace.push(&label, format!("not generated: {error}"));
            return;
        }
    };
    trace.push(format!("{label} skipped levels"), format!("{:?}", source.plains_error));
    let game = LiveGame { difficulty, expansion: true, multiplayer: true };
    let mut world = match World::new(&source, stage, population_start(map_seed), game) {
        Ok(world) => world,
        Err(error) => {
            trace.push(&label, format!("no world: {error}"));
            return;
        }
    };
    for (index, room) in world.rooms.iter().enumerate() {
        trace.push(format!("{label} room {index}"), format!("{} {:?} {:?} {:#x}", room.level, room.origin, room.size, room.flags));
    }
    let Some(mut map) = world.map.take() else {
        trace.push(&label, "no collision map");
        return;
    };
    let mut previous = None;
    for room in 0..world.rooms.len() {
        if let Err(error) = world.swap_active(&mut map, previous, Some(room)) {
            trace.push(format!("{label} room {room}"), format!("not allocated: {error}"));
            return;
        }
        match world.init_new_rooms(&mut map) {
            Ok(spawns) => {
                for spawn in spawns {
                    trace.push(format!("{label} room {room} monster"), format!("{spawn:?}"));
                }
                for traits in std::mem::take(&mut world.spawn_traits) {
                    trace.push(format!("{label} room {room} traits"), format!("{traits:?}"));
                }
            }
            Err(error) => {
                trace.push(format!("{label} room {room}"), format!("not populated: {error}"));
                return;
            }
        }
        previous = Some(room);
    }
    for object in &world.objects {
        trace.push(
            format!("{label} object {}", object.guid),
            format!("{} {:?} room {} shrine {} {}", object.class, object.position, object.room, object.shrine, object.shrine_code),
        );
    }
    let mut exits: BTreeMap<usize, Vec<_>> = BTreeMap::new();
    for warp in &world.warps {
        trace.push(format!("{label} warp"), format!("{} room {} class {} {:?}", warp.guid, warp.room, warp.class, warp.position));
        exits.entry(warp.room).or_default().push((warp.room_link, UnitType::Tile, warp.guid));
    }
    for object in &world.objects {
        if let Some(links) = exits.get_mut(&object.room) {
            links.push((object.room_link, UnitType::Object, object.guid));
        }
    }
    for (room, links) in exits {
        trace.push(format!("{label} room {room} warp reveal"), format!("{:?}", warp_reveal_order(links)));
    }
    trace.push(format!("{label} counts"), format!("{} rooms, {} objects, {} warps", world.rooms.len(), world.objects.len(), world.warps.len()));
}

/// Room links come from a process-wide counter shared by independent generators.
/// Compare the order in which the room reveals its objects and exits.
fn warp_reveal_order(mut links: Vec<(u64, UnitType, u32)>) -> Vec<(UnitType, u32)> {
    links.sort_by_key(|&(stamp, _, _)| std::cmp::Reverse(stamp));
    assert!(links.iter().all(|link| link.0 != 0));
    assert!(links.windows(2).all(|pair| pair[0].0 != pair[1].0));
    links.into_iter().map(|(_, kind, guid)| (kind, guid)).collect()
}

#[test]
fn warp_reveal_compares_relative_order_across_generators() {
    let order = |object, tile| warp_reveal_order(vec![(object, UnitType::Object, 1), (tile, UnitType::Tile, 1)]);
    assert_eq!(order(1, 2), [(UnitType::Tile, 1), (UnitType::Object, 1)]);
    assert_eq!(order(1, 2), order(40, 73));
    assert_ne!(order(1, 2), order(73, 40));
}

/// Compare generated levels and room populations across data roots for every seed and difficulty.
#[test]
#[ignore = "requires the later build via D2_SERVER_TEST_DATA_D2R and the classic archives via D2_SERVER_TEST_DATA"]
fn the_later_build_generates_and_populates_every_act_as_the_classic_data() {
    for_each_converted_build(compare_acts);
}

fn compare_acts(later: &DataRoot, classic: &DataRoot) {
    let seeds = seeds();
    let run = |root: &DataRoot| -> Trace {
        let jobs: Vec<(u8, u32)> = DIFFICULTIES.iter().flat_map(|&d| seeds.iter().map(move |&s| (d, s))).collect();
        let parts: Vec<Trace> = std::thread::scope(|scope| {
            let chunks: Vec<Vec<(u8, u32)>> = jobs.chunks(jobs.len().div_ceil(3)).map(<[(u8, u32)]>::to_vec).collect();
            let handles: Vec<_> = chunks
                .into_iter()
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut data = root.open(true).expect("the data opens");
                        let mut trace = Trace::default();
                        for (difficulty, seed) in chunk {
                            for act in 0..5 {
                                act_trace(&mut data, act, seed, difficulty, &mut trace);
                            }
                        }
                        trace
                    })
                })
                .collect();
            handles.into_iter().map(|handle| handle.join().expect("no panic")).collect()
        });
        let mut trace = Trace::default();
        for part in parts {
            trace.lines.extend(part.lines);
        }
        trace
    };
    let ours = run(later);
    let theirs = run(classic);
    let mut fails = Vec::new();
    for (label, line) in ours.lines.iter().chain(&theirs.lines) {
        if line.starts_with("not ") || line.starts_with("no ") || (label.ends_with("skipped levels") && line != "None") {
            fails.push(format!("{label}: {line}"));
        }
    }
    compare("world", &ours, &theirs, 40, &mut fails);
    assert!(fails.is_empty(), "{} problems:\n{}", fails.len(), fails.join("\n"));
}

fn tour_player(difficulty: u8) -> (Client, LivePlayer) {
    let client = Client {
        guid: 1,
        level: 70,
        char_name: b"LaterTour".to_vec(),
        unit: Some(PlayerVitals { hitpoints: 40000 << 8, max_life: 40000 << 8, ..PlayerVitals::default() }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    let mut waypoints = crate::world::object_ops::new_waypoints();
    for word in &mut waypoints[1..] {
        *word = 0xffff;
    }
    let player = LivePlayer {
        native_items: None,
        client: client.clone(),
        strength: 100,
        dexterity: 100,
        vitality: 100,
        energy: 50,
        armor_class: 500,
        stat_points: 0,
        new_skills: 0,
        gold_bank: 0,
        saved_stats: Vec::new(),
        spoken: 0,
        intro2: 0,
        items: None,
        gold: 0,
        expansion: true,
        difficulty,
        ladder: false,
        quest_record: [0; 48],
        hireling: None,
        act: 0,
        skills: Vec::new(),
        golem: None,
        hands: None,
        hotkeys: None,
        hireling_items: Vec::new(),
        waypoints,
        created: false,
        corpse: None,
    };
    (client, player)
}

/// Run waypoint travel after interaction checks, building all acts synchronously.
fn take_waypoint(world: &mut LiveWorld, level: i32) -> Result<(), String> {
    let travel = WaypointTravel { level, spawn_kind: if KIND_D_LEVELS.contains(&level) { 0xd } else { 0 } };
    let dest = act_of_level(level);
    if dest != world.client_act(0) && !world.act_ready(dest) {
        world.park_travel(0, dest, TravelStep::Waypoint(travel));
        return Err(format!("the travel to level {level} parked"));
    }
    world.finish_waypoint(0, travel).map_err(|error| format!("0x49 to level {level}: {error}"))
}

/// The objects and live monsters of `level` and the game's streams after an arrival.
fn arrival_trace(world: &LiveWorld, level: i32, label: &str, trace: &mut Trace) {
    let act = act_of_level(level);
    let slot = world.act_slot(act);
    for object in &slot.world.objects {
        if slot.world.rooms.get(object.room).is_some_and(|room| room.level == level) {
            trace.push(format!("{label} object {}", object.guid), format!("{} {:?} shrine {} {}", object.class, object.position, object.shrine, object.shrine_code));
        }
    }
    for unit in &world.area.st.units {
        if unit.kind != UNIT_MONSTER || unit.room.and_then(|room| world.room_level(room as usize)) != Some(level) {
            continue;
        }
        let stats: Vec<i32> = (0..=45).map(|id| unit.stat(id)).collect();
        trace.push(
            format!("{label} monster {}", unit.guid),
            format!("class {} at {:?} mode {} components {:?} stats {stats:?}", unit.class_id, unit.pos, unit.mode, unit.components),
        );
    }
    let streams: Vec<_> = world
        .acts
        .iter()
        .flatten()
        .map(|slot| (slot.act, slot.world.population.game_seed.words(), slot.world.population.control.words()))
        .collect();
    trace.push(format!("{label} streams"), format!("{streams:x?}"));
    trace.push(
        format!("{label} guids"),
        format!("{} {}", world.shared_guids.last(UnitType::Monster), world.shared_guids.last(UnitType::Object)),
    );
}

/// One game of `seed` in `difficulty` on `root`: the waypoint tour through the five acts.
fn tour(root: &DataRoot, seed: u32, difficulty: u8, trace: &mut Trace) {
    let label = format!("d{difficulty} seed {seed:#x}");
    let (client, player) = tour_player(difficulty);
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut world = match LiveWorld::create(root, &player, seed) {
        Ok(world) => world,
        Err(error) => {
            trace.push(&label, format!("no game: {error}"));
            return;
        }
    };
    world.act_builds.in_loop = true;
    if let Err(error) = world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())) {
        trace.push(&label, format!("not admitted: {error:?}"));
        return;
    }
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let mut frame = 1u32;
    let step = |world: &mut LiveWorld, frame: &mut u32| -> Result<(), String> {
        world.frame(*frame, BTreeMap::new()).map_err(|error| format!("frame {frame}: {error}"))?;
        world.flush(peer, false);
        *frame += 1;
        Ok(())
    };
    for _ in 0..40 {
        if let Err(error) = step(&mut world, &mut frame) {
            trace.push(&label, format!("no frame: {error}"));
            return;
        }
    }
    arrival_trace(&world, 1, &format!("{label} level 1"), trace);
    for level in WAYPOINT_TOUR {
        let arrival = format!("{label} level {level}");
        if let Err(error) = take_waypoint(&mut world, level) {
            trace.push(&arrival, format!("no travel: {error}"));
            return;
        }
        for _ in 0..DWELL {
            if let Err(error) = step(&mut world, &mut frame) {
                trace.push(&arrival, format!("no frame: {error}"));
                return;
            }
        }
        let reached = world.slots[0].as_ref().and_then(|slot| slot.walker.path.room).and_then(|room| world.room_level(room));
        trace.push(format!("{arrival} reached"), format!("{reached:?}"));
        arrival_trace(&world, level, &arrival, trace);
    }
}

/// Compare live monsters and objects at every waypoint in every difficulty.
#[test]
#[ignore = "requires the later build via D2_SERVER_TEST_DATA_D2R and the classic archives via D2_SERVER_TEST_DATA"]
fn a_later_build_game_tours_every_waypoint_as_the_classic_data() {
    for_each_converted_build(compare_waypoints);
}

fn compare_waypoints(later: &DataRoot, classic: &DataRoot) {
    let seeds = seeds();
    let mut fails = Vec::new();
    let (mut ours, mut theirs) = (Trace::default(), Trace::default());
    for difficulty in DIFFICULTIES {
        for &seed in &seeds {
            tour(later, seed, difficulty, &mut ours);
            tour(classic, seed, difficulty, &mut theirs);
        }
    }
    for (label, line) in ours.lines.iter().chain(&theirs.lines) {
        if line.starts_with("no ") || line.starts_with("not ") {
            fails.push(format!("{label}: {line}"));
        }
        if label.ends_with("reached") {
            let level: i32 = label.rsplit(' ').nth(1).and_then(|word| word.parse().ok()).unwrap_or(-1);
            if line != &format!("Some({level})") {
                fails.push(format!("{label}: {line}"));
            }
        }
    }
    let monsters = ours.lines.iter().filter(|(label, _)| label.contains(" monster ")).count();
    let objects = ours.lines.iter().filter(|(label, _)| label.contains(" object ")).count();
    eprintln!("tour on the later build: {monsters} monster arrivals, {objects} object arrivals");
    compare("tour", &ours, &theirs, 40, &mut fails);
    assert!(fails.is_empty(), "{} problems:\n{}", fails.len(), fails.join("\n"));
}

/// Populate a store from empty NPC state.
struct Stock<'a> {
    loot: &'a mut Loot,
    control: &'a mut Seed,
    npc: &'a mut crate::npc::store::GameNpc,
    tables: &'a NpcTables,
    difficulty: u8,
}

impl rolls::StoreHost for Stock<'_> {
    fn control(&mut self) -> &mut Seed {
        self.control
    }

    fn generate(&mut self, code: u32, quality: i32, item_level: i32, player_level: i32) -> Option<u32> {
        let data = Arc::clone(&self.loot.data);
        let t = &data.tables;
        let target = rolls::store_upgrade(self.control, t, code, self.difficulty, true, item_level, player_level);
        let class = t.class_from_code(target)?;
        let mut quality = quality;
        for _ in 0..2 {
            let mut accepted = None;
            for _ in 0..5 {
                let ctx = store::template_context(class, quality, item_level, true, self.difficulty, self.npc.class);
                let item = store::create_from_template(self.loot, t, &ctx)?;
                if !store::cracked(self.tables, &item) {
                    accepted = Some(item);
                    break;
                }
            }
            let item = accepted?;
            if t.item(item.class_id).map(|row| row.code()) != Some(target) {
                quality = store::RETRY_QUALITY;
                continue;
            }
            return store::stock_item(t, self.npc, item);
        }
        None
    }

    fn fill_quantity(&mut self, guid: u32) {
        let t = &self.loot.data.tables;
        if let Some(item) = self.npc.items.iter_mut().find(|item| item.guid == guid)
            && let Some(row) = t.item(item.class_id)
        {
            item.set(crate::item::generate::stat::QUANTITY, row.max_stack());
        }
    }
}

/// The loot of one data root in one difficulty: treasure classes, monster drops, store stock,
/// gamble stock and hire lists.
fn loot_trace(root: &DataRoot, difficulty: u8, seeds: &[u32], trace: &mut Trace) {
    let label = format!("d{difficulty}");
    let data = match LiveData::load(root, true, difficulty) {
        Ok(data) => data,
        Err(error) => {
            trace.push(&label, format!("no live data: {error}"));
            return;
        }
    };
    let loot_data = Arc::clone(&data.loot);
    let game = DropGame { expansion: true, difficulty, player_count: 1, party_in_level: 1, closed_non_ladder: false };
    let killer = Killer { is_player: true, magic_find: 300, gold_bonus: 100, quest_record: Some([0; 48]) };
    let roll = |victim: &Victim, seed: u32| -> Vec<String> {
        let mut loot = Loot::new(Arc::clone(&loot_data), seed);
        let mut map = open_area(1, (0, 0), 1000);
        let mut draw = Seed::from_words(seed ^ 0x5a5a_5a5a, 0x1234_5678);
        loot.decide_drops(&mut map, &game, victim, Some(&killer), &mut draw);
        let mut lines: Vec<String> = loot.items.iter().map(|ground| format!("{:?}", ground.item)).collect();
        if !loot.unported.is_empty() {
            lines.push(format!("unported {:?}", loot.unported));
        }
        lines
    };
    // Every treasure class at three monster levels.
    let mut tc = 1u16;
    while loot_data.tcs.by_level(tc, 0).is_some() {
        for level in [5, 45, 85] {
            let victim = Victim {
                class_id: 0,
                level,
                pos: (20, 20),
                room: Some(1),
                monstats_flags: [0; 4],
                treasure: [[tc as i16; 4]; 3],
                tc_quest_id: 0,
                tc_quest_cp: 0,
                kind: VictimKind::Normal,
                playercount: Some(1),
                object: false,
            };
            for &seed in seeds {
                for line in roll(&victim, seed) {
                    trace.push(format!("{label} tc {tc} level {level} seed {seed:#x}"), line);
                }
            }
        }
        tc += 1;
    }
    trace.push(format!("{label} treasure classes"), format!("{}", tc - 1));
    // Every monster class as a normal, champion and unique victim.
    let mut archives = match root.open(true) {
        Ok(archives) => archives,
        Err(error) => {
            trace.push(&label, format!("no data: {error}"));
            return;
        }
    };
    let mut read = |member: &str| archives.read(member).ok().flatten().map(|found| found.bytes).unwrap_or_default();
    let monstats = read(r"data\global\excel\monstats.bin");
    let monstats2 = read(r"data\global\excel\monstats2.bin");
    let anim = AnimData::parse(&read(r"data\global\AnimData.d2")).expect("the animation data parses");
    let classes = MonClassTable::parse(&monstats, &monstats2, &anim).expect("the monster tables parse");
    let mut class_id = 0;
    while let Some(class) = classes.class(class_id) {
        for kind in [VictimKind::Normal, VictimKind::Champion, VictimKind::Unique] {
            let victim = Victim {
                class_id,
                level: 30 + 25 * i32::from(difficulty),
                pos: (20, 20),
                room: Some(1),
                monstats_flags: class.flags,
                treasure: class.treasure,
                tc_quest_id: class.tc_quest_id,
                tc_quest_cp: class.tc_quest_cp,
                kind,
                playercount: Some(1),
                object: false,
            };
            for line in roll(&victim, seeds[0]) {
                trace.push(format!("{label} class {class_id} {kind:?}"), line);
            }
        }
        class_id += 1;
    }
    trace.push(format!("{label} monster classes"), format!("{class_id}"));
    // Every store at four player levels, the gamble stock and the hire lists.
    let tables = &data.npc_tables;
    for &seed in seeds {
        for player_level in [1, 20, 40, 75] {
            let mut control = crate::npc::store::NpcControl::new();
            let mut loot = Loot::new(Arc::clone(&loot_data), seed);
            let mut npc_seed = Seed::from_words(seed, 0x0bad_cafe);
            for npc in &mut control.npcs {
                let Some(found) = npc.store else { continue };
                let Some(vendor) = tables.vendors.get(found.vendor) else {
                    trace.push(format!("{label} store {:#x}", npc.class), "no vendor row");
                    continue;
                };
                let act = npc.act;
                let store_level = rolls::act_capped_level(difficulty, Some(act), player_level + 5);
                let mut host = Stock { loot: &mut loot, control: &mut npc_seed, npc, tables, difficulty };
                rolls::fill_store(&mut host, &loot_data.tables, vendor, store_level, player_level, 0x65);
                for item in &npc.items {
                    trace.push(format!("{label} seed {seed:#x} level {player_level} store {:#x}", npc.class), format!("{item:?}"));
                }
                trace.push(format!("{label} seed {seed:#x} level {player_level} store {:#x} overflow", npc.class), format!("{}", npc.overflow.len()));
            }
            let mut proxy = Vec::new();
            let t = &loot_data.tables;
            let mut place = |_: &mut Seed, roll: rolls::GambleRoll| -> bool {
                let ctx = store::template_context(roll.class, roll.quality, roll.level, true, difficulty, 0x93);
                let Some(mut item) = store::create_from_template(&mut loot, t, &ctx) else { return true };
                item.page = crate::item::pickup::PAGE_INVENTORY;
                store::repair_item(t, &mut item);
                store::place_in_grid(t, &mut proxy, item, crate::item::pickup::PAGE_INVENTORY).is_ok()
            };
            rolls::gamble_inventory(&mut npc_seed, t, tables, difficulty, true, player_level, &mut place);
            for item in &proxy {
                trace.push(format!("{label} seed {seed:#x} level {player_level} gamble"), format!("{item:?}"));
            }
        }
        for class in HIRE_CLASSES {
            let mut hire_seed = Seed::from_words(seed, 0x0dd_ba11);
            match rolls::hire_names(&tables.hirelings, true, class) {
                Some((first, last)) => {
                    let slots = rolls::init_hire_slots(&mut hire_seed, first, last);
                    trace.push(format!("{label} seed {seed:#x} hire {class:#x}"), format!("{slots:?}"));
                }
                None => trace.push(format!("{label} seed {seed:#x} hire {class:#x}"), "no hire names"),
            }
        }
    }
}

/// Compare treasure, monster drops, store and gamble inventory and hire lists for each difficulty.
#[test]
#[ignore = "requires the later build via D2_SERVER_TEST_DATA_D2R and the classic archives via D2_SERVER_TEST_DATA"]
fn the_later_build_rolls_treasure_stock_and_hirelings_as_the_classic_data() {
    for_each_converted_build(compare_loot);
}

fn compare_loot(later: &DataRoot, classic: &DataRoot) {
    let seeds = seeds();
    let mut fails = Vec::new();
    for difficulty in DIFFICULTIES {
        let (mut ours, mut theirs) = (Trace::default(), Trace::default());
        loot_trace(later, difficulty, &seeds, &mut ours);
        loot_trace(classic, difficulty, &seeds, &mut theirs);
        for (label, line) in ours.lines.iter().chain(&theirs.lines) {
            if line.starts_with("no ") || line.starts_with("unported") {
                fails.push(format!("{label}: {line}"));
            }
        }
        let items = ours.lines.iter().filter(|(label, _)| label.contains(" tc ") || label.contains(" class ")).count();
        eprintln!("difficulty {difficulty}: {items} dropped items on the later build");
        compare(&format!("loot d{difficulty}"), &ours, &theirs, 20, &mut fails);
    }
    assert!(fails.is_empty(), "{} problems:\n{}", fails.len(), fails.join("\n"));
}
