//! Treasure class selection, reward credit, party size, quality rolls and gold piles.

use super::*;
use crate::item::drop::quality;
use crate::item::ground::Loot;
use crate::item::tc::{ParsedTc, TcEntry};
use std::sync::Arc;

const PLAYER: UnitId = 0;
const HIRELING: UnitId = 1;
const MINION: UnitId = 2;
const VICTIM: UnitId = 3;

#[test]
fn installed_native_colossal_statues_from_hell_act_bosses() {
    use crate::data_source::DataSource;
    use crate::live_handoff::{ClassTables, LiveGame};
    use crate::monster::live::CreationLevel;
    use crate::quest::{Quests, qs, real};
    use crate::terror_zone::Calendar;

    let settings = LiveGame { difficulty: 2, expansion: true, multiplayer: true };
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    game.clients[0].room = Some(0);
    for variable in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"] {
        let Some(paths) = env::var_os(variable) else { continue };
        for path in env::split_paths(&paths).filter(|path| !path.as_os_str().is_empty()) {
            eprintln!("checking Hell act boss statue drops in {}", path.display());
            let mut source = DataSource::open_native_d2r(&path).unwrap();
            let calendar = Calendar::load(&mut source).unwrap();
            assert!(calendar.is_some() || !path.join(".build.info").is_file(), "{}", path.display());
            let classes = ClassTables::read(&mut source).unwrap();
            let data = Arc::new(LootData::load(&mut source).unwrap());
            // The first weighted item roll lands at the end of the ordinary or
            // desecrated range. Duriel first rolls past the town portal scroll.
            for (id, level, quest, code, ordinary, terror) in [
                (156, 37, real::ANDARIEL, *b"ua1 ", 836, 559),
                (211, 73, real::TOMBS, *b"ua2 ", 154, 463),
                (242, 102, real::GUARDIAN, *b"ua3 ", 349, 175),
                (243, 108, real::TERRORS_END, *b"ua4 ", 349, 175),
                (544, 132, real::EVE, *b"ua5 ", 349, 175),
            ] {
                let rules = classes.rules(id, settings).unwrap();
                assert_eq!(rules.class.tc_quest_id, quest as i8);
                assert!(rules.class.cannot_herald && !rules.class.cannot_desecrate);
                let zone = calendar.as_ref().map(|calendar| {
                    (0..512).find_map(|slot| {
                        calendar.active(1_764_892_800 + slot * 1800, "rotw", 2, false)
                            .filter(|zone| zone.levels.contains(&(level as u32)))
                    }).unwrap_or_else(|| panic!("no scheduled zone for level {level} in {}", path.display()))
                });
                let boss = SpawnSpec {
                    guid: 77, x: 108, y: 100, seed: (7, 666), room: 0, class: Some(id),
                    creation_level: Some(CreationLevel { id: level, ..Default::default() }),
                };
                let mut cases = vec![(None, true, ordinary), (None, false, ordinary)];
                if let Some(active) = &zone {
                    cases.push((Some(active), true, terror));
                    cases.push((Some(active), false, if quest == real::ANDARIEL { ordinary } else { terror }));
                }
                for (active, completed, high) in cases {
                    let mut area = Area::new(rules.clone(), &game, &[archer_spec()], &[]);
                    area.set_terror_zone(active, 94);
                    area.add_spawns(&game, &[boss], 1);
                    let mut quests = Quests::new(1, true, 2);
                    let player = quests.add_player(0, ARCHER_GUID, 0, 0xFFFF, [0; 48]);
                    if completed {
                        quests.qset(player, quest, qs::COMPLETED);
                    }
                    area.set_quests(quests);
                    area.st.loot = Some(Loot::new(Arc::clone(&data), 77));
                    let base = i32::from(rules.class.level[2]);
                    let ilvl = if active.is_some() { base.max(96) } else { base };
                    let case = format!("{} boss {id}, terror {}, completed {completed}", path.display(), active.is_some());
                    area.with_ctx(|ctx| {
                        let unit = ctx.find_monster(boss.guid).unwrap();
                        assert_eq!(ctx.u(unit).desecrated(), active.is_some(), "{case}");
                        assert_eq!(ctx.u(unit).stat(stat::LEVEL), ilvl, "{case}");
                        ctx.um(unit).seed = Seed::from_words(0, high);
                        ctx.st.combat.summon.set_flag(unit, summon::uflag::NOXP, true);
                        ctx.kill_monster_by(unit, Some(PLAYER), true);
                    });
                    let drops = &area.st.loot.as_ref().unwrap().items;
                    // Only Andariel shares her ordinary Hell class with the quest drop.
                    if completed || quest == real::ANDARIEL {
                        let item = &drops.first().unwrap_or_else(|| panic!("no drop for {case}")).item;
                        assert_eq!((item.code.to_le_bytes(), item.item_level), (code, ilvl), "{case}");
                    } else {
                        let statue = drops.iter().any(|d| {
                            matches!(d.item.code.to_le_bytes(), [b'u', b'a', b'1'..=b'5', b' '])
                        });
                        assert!(!statue, "{case}");
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn council_quest_drops_use_the_current_level_of_each_member() {
    use crate::quest::{Quests, int};

    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    game.clients[0].room = Some(0);
    let council = [(77, 108), (78, 112)].map(|(guid, x)| SpawnSpec {
        guid, x, y: 100, seed: (guid, 666), room: 0, class: Some(345),
        creation_level: Some(crate::monster::live::CreationLevel { id: 82, ..Default::default() }),
    });
    let mut area = Area::new(mon_skill_tests::installed_rules(345), &game, &[archer_spec()], &[]);
    area.st.combat.rules = Some(installed_combat_rules());
    area.add_spawns(&game, &council, 1);
    area.st.loot = Some(Loot::new(inventory_moves::loot_data(), inventory_moves::LOOT_SEED));
    let mut quests = Quests::new(1, true, 0);
    quests.room_levels.insert(0, 82);
    quests.add_player(0, ARCHER_GUID, 0, u16::MAX, [0; 48]);
    for member in council {
        assert!(quests.attach(member.guid, int::TEMPLE));
    }
    area.set_quests(quests);

    // The flail and Cube come from different kills. The minimum item level is one.
    for (member, level, code) in [(council[0], 47, *b"qf1 "), (council[1], 0, *b"box ")] {
        let id = area.with_ctx(|ctx| ctx.find_monster(member.guid)).unwrap();
        area.st.units[id as usize].set(stat::LEVEL, level);
        area.st.combat.summon.set_flag(id, summon::uflag::NOXP | summon::uflag::NOTC, true);
        assert!(area.kill_scripted(member.guid, 0));
        let drops = &area.st.loot.as_ref().unwrap().items;
        let item = &drops.last().unwrap().item;
        assert_eq!((item.code.to_le_bytes(), item.item_level), (code, level.max(1)));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn radament_books_precede_each_players_own_completion_sound_in_the_same_room() {
    check_quest_reward_order(229, 49, crate::quest::int::RADAMENT, *b"ass ", 0x32, 2);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mephisto_soulstone_precedes_the_completion_sound_in_the_same_room() {
    check_quest_reward_order(242, 102, crate::quest::int::GUARDIAN, *b"mss ", 0x42, 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn baal_gold_precedes_the_completion_sound_in_the_same_room() {
    check_quest_reward_order(544, crate::quest::a5q6::WORLDSTONE_CHAMBER, crate::quest::int::EVE, *b"gld ", 0x53, 1);
}

fn check_quest_reward_order(class: i32, level: i32, quest: u8, reward: [u8; 4], sound: u16, players: usize) {
    use crate::egress::frame;
    use crate::quest::Quests;

    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    if players == 2 {
        game.clients.push(observer_client(u16::MAX).client);
    }
    for client in &mut game.clients {
        client.room = Some(0);
    }
    let boss = SpawnSpec {
        guid: 77, x: 108, y: 100, seed: (7, 666), room: 0, class: Some(class),
        creation_level: Some(crate::monster::live::CreationLevel { id: level, ..Default::default() }),
    };
    let specs = [archer_spec(), observer_spec()];
    let mut area = Area::new(mon_skill_tests::installed_rules(class), &game, &specs[..players], &[]);
    area.st.combat.rules = Some(installed_combat_rules());
    area.add_spawns(&game, &[boss], players);
    area.st.init_mark = area.st.units.len();
    area.clear_update_data();
    let id = area.with_ctx(|ctx| ctx.find_monster(boss.guid)).unwrap();
    area.st.combat.summon.set_flag(id, summon::uflag::NOXP | summon::uflag::NOTC, true);
    area.st.loot = Some(Loot::new(inventory_moves::loot_data(), inventory_moves::LOOT_SEED));
    let mut quests = Quests::new(1, true, 0);
    quests.room_levels.insert(0, level);
    for (index, client) in game.clients.iter().enumerate() {
        quests.add_player(index, client.guid, client.class, client.party_id, [0; 48]);
    }
    assert!(quests.attach(boss.guid, quest));
    area.set_quests(quests);

    let boss_level = area.st.units[id as usize].stat(stat::LEVEL);
    area.with_game_ctx(Some(&mut game), |ctx| {
        ctx.um(id).set(stat::HITPOINTS, 0);
        ctx.kill_monster_by(id, Some(PLAYER), true);
    });
    let mark = frame::link_mark(&game);
    area.link_dirty_units(&mut game);
    let loot = area.st.loot.as_mut().unwrap();
    assert_eq!(loot.items.len(), players);
    assert!(loot.items.iter().all(|drop| drop.item.code == u32::from_le_bytes(reward)));
    // Baal drops gold piles separately from quest item generation.
    if quest != crate::quest::int::EVE {
        assert!(loot.items.iter().all(|drop| drop.item.item_level == boss_level.max(1)));
    }
    let drops: Vec<_> = (0..players).rev().flat_map(|at| loot.item_packets(at)).collect();
    assert_eq!(drops.len(), players);
    for index in 0..players {
        area.send_unit_updates(&mut game, index, mark, &mut |_, _, _, _| Vec::new());
        let client = &game.clients[index];
        let packets = split_packets(&client.queue.chain().concat());
        let order: Vec<_> = packets.into_iter().filter(|p| matches!(p[0], 0x2C | 0x9C)).collect();
        let mut expected = drops.clone();
        expected.push(crate::world::portal::player_sound(client.guid, sound));
        assert_eq!(order, expected, "viewer {index}");
    }
}

fn reward_area() -> Area {
    let game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spawns = [HIRELING, MINION, VICTIM].map(|id| SpawnSpec {
        guid: ZOMBIE_GUID + id,
        x: 100 + 4 * id as i32,
        y: 100,
        seed: (id, 666),
        room: 1,
        class: None,
        creation_level: None,
    });
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &spawns);
    area.st.combat.merc.mercs.insert(HIRELING);
    area.with_ctx(|ctx| {
        ctx.assign_minion_owner(HIRELING, Some(PLAYER), false, false);
        ctx.assign_minion_owner(MINION, Some(PLAYER), false, true);
    });
    area
}

/// The two players share a level across rooms. The victim and pets are on another level.
fn drop_party() -> (Area, Game, UnitId) {
    use crate::monster::live::ai_view::LiveRoom;

    let mut area = reward_area();
    let mut game = Game { clients: vec![archer_client(3, 0).client, observer_client(3).client], ..Default::default() };
    game.clients[0].room = Some(2);
    game.clients[1].room = Some(3);
    let ally = area.add_player(&game, &observer_spec(), &[]);
    let room = |id, level| LiveRoom {
        rect: [80, 80, 80, 40], near: vec![id], seed: Seed::from_words(id, 0), town: false, los_draw: false, level, populated: true,
    };
    area.set_rooms([(1, room(1, 2)), (2, room(2, 3)), (3, room(3, 3))]);
    area.sync_players_in(&game);
    (area, game, ally)
}

#[test]
fn living_drop_count_excludes_bodies_and_departed_slots_without_a_minimum() {
    use crate::monster::live::dead_state::count_living_players;

    let (mut area, _, ally) = drop_party();
    area.st.units[ally as usize].room = None;
    assert_eq!(count_living_players(&area.st), 2);
    area.with_ctx(|ctx| ctx.set_state(ally, 7, true)); // Player body in a living mode.
    assert_eq!(count_living_players(&area.st), 1);
    area.with_ctx(|ctx| ctx.set_state(ally, 7, false));
    area.st.units[PLAYER as usize].mode = pmode::DEATH;
    area.st.combat.summon.set_flag(ally, summon::uflag::ISDEAD, true);
    assert_eq!(count_living_players(&area.st), 0);
    area.st.combat.summon.set_flag(ally, summon::uflag::ISDEAD, false);
    area.st.units[PLAYER as usize].mode = pmode::DEAD;
    assert_eq!(count_living_players(&area.st), 1);
    area.st.units[PLAYER as usize].mode = pmode::NEUTRAL;
    assert_eq!(count_living_players(&area.st), 2);
    area.remove_player(1);
    assert_eq!(count_living_players(&area.st), 1);
}

#[test]
fn nodrop_counts_living_members_on_the_immediate_player_owners_level() {
    let (mut area, _, ally) = drop_party();
    area.with_ctx(|ctx| {
        ctx.um(ally).set(stat::HITPOINTS, 0);
        assert_eq!(ctx.drop_party_in_level(PLAYER), Some(2));
        assert_eq!(ctx.drop_party_in_level(HIRELING), Some(2));
        assert_eq!(ctx.drop_party_in_level(MINION), Some(2));
        ctx.assign_minion_owner(MINION, Some(HIRELING), false, false);
        assert_eq!(ctx.drop_party_in_level(MINION), None);
        ctx.assign_minion_owner(MINION, None, false, false);
        assert_eq!(ctx.drop_party_in_level(MINION), None);

        ctx.um(PLAYER).mode = pmode::DEAD;
        assert_eq!(ctx.drop_party_in_level(HIRELING), Some(1));
        ctx.st.combat.summon.set_flag(ally, summon::uflag::ISDEAD, true);
        assert_eq!(ctx.drop_party_in_level(HIRELING), Some(0));
        ctx.st.combat.summon.set_flag(ally, summon::uflag::ISDEAD, false);
        ctx.um(PLAYER).room = None;
        assert_eq!(ctx.drop_party_in_level(HIRELING), Some(0));
    });
    area.remove_player(0);
    area.with_ctx(|ctx| assert_eq!(ctx.drop_party_in_level(HIRELING), None));
}

fn victim_area(monster_type: u16, boss_no: Option<i16>, treasure: [i16; 3]) -> Area {
    let mut area = reward_area();
    // Reverse the quest indices. Only row zero has treasure.
    let mut bin = [0u8; 4 + 2 * 0x34];
    bin[..4].copy_from_slice(&2u32.to_le_bytes());
    bin[4 + 8..4 + 12].copy_from_slice(&1i32.to_le_bytes());
    for (field, tc) in bin[4 + 0x2c..4 + 0x32].chunks_exact_mut(2).zip(treasure) {
        field.copy_from_slice(&tc.to_le_bytes());
    }
    area.set_super_uniques(&bin);
    area.apply_monster_traits(&[crate::monster::live::MonsterTraits {
        guid: ZOMBIE_GUID + VICTIM,
        monster_type,
        boss_no,
        seed: Some((0, 129)),
        ..Default::default()
    }]);
    area
}

#[test]
fn drop_victim_kind_requires_a_numbered_superunique_before_champion_and_unique() {
    use crate::item::drop::VictimKind::*;

    for (bits, boss, expected) in [
        (0x11, Some(0), Normal),
        (0x08, Some(0), Unique),
        (0x04, None, Champion),
        (0x0c, Some(0), Champion),
        (0x02, None, Normal),
        (0x0e, Some(-1), Champion),
        (0x0e, Some(2), SuperUnique(None)),
        (0x0e, Some(1), SuperUnique(Some(0))),
        (0x02, Some(0), SuperUnique(Some(-2))),
    ] {
        victim_area(bits, boss, [11, 12, -2]).with_ctx(|ctx| {
            assert_eq!(ctx.drop_victim_kind(VICTIM, 2, false).0, expected, "bits {bits:#x}, boss {boss:?}");
            let native = if bits & 2 != 0 && boss.unwrap_or(-1) == -1 { SuperUnique(None) } else { expected };
            assert_eq!(ctx.drop_victim_kind(VICTIM, 2, true).0, native, "bits {bits:#x}, boss {boss:?}");
            assert_eq!(ctx.u(VICTIM).seed.words(), (0, 129));
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trapped_soul_suppresses_treasure_on_its_first_idle_decision() {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut data = LootData::load(&mut archives).unwrap();
    // Guarantee one item so a missed suppression cannot hide behind a NoDrop roll.
    let potion = data.tables.class_from_code(u32::from_le_bytes(*b"hp1 ")).unwrap();
    let tc = data.tcs.classes.len() as i16;
    data.tcs.classes.push(ParsedTc {
        picks: 1,
        total_expansion: 1,
        entries: vec![TcEntry { item_class_id: potion as i16, ..Default::default() }],
        ..Default::default()
    });
    let data = Arc::new(data);
    let mut player = placed_archer();
    player.room = Some(0);
    let game = Game { clients: vec![player], ..Default::default() };
    let spawn = SpawnSpec { guid: 32, x: 110, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    let soul = 1;
    for (awake, drops) in [(false, 1), (true, 0)] {
        let mut rules = mon_skill_tests::installed_rules(404);
        rules.class.treasure[0][0] = tc;
        let mut area = Area::new(rules, &game, &[archer_spec()], &[spawn]);
        let loot = Loot::new(Arc::clone(&data), inventory_moves::LOOT_SEED);
        let mut expected = loot.rng.game();
        // Item creation draws the unit seed and the modifier seed.
        for _ in 0..drops {
            expected.draw();
            expected.draw();
        }
        area.st.loot = Some(loot);
        area.with_ctx(|ctx| {
            if awake {
                ctx.execute_ai(soul);
                assert_eq!(ctx.u(soul).mode, mode::NEUTRAL);
            }
            assert_eq!(ctx.st.combat.summon.has_flag(soul, summon::uflag::NOTC), awake);
            ctx.handle_minion_death(soul);
            assert_eq!(ctx.u(soul).mode, mode::DEATH);
        });
        let loot = area.st.loot.as_ref().unwrap();
        assert_eq!(loot.items.len(), drops);
        assert_eq!(loot.rng.game(), expected);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_death_scales_nodrop_by_party_and_living_players_with_one_draw() {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut data = LootData::load(&mut archives).unwrap();
    let potion = data.tables.class_from_code(u32::from_le_bytes(*b"hp1 ")).unwrap();
    let tc = data.tcs.classes.len() as i16;
    // Equal weights give NoDrop 6, 2 and 0 for one, two and three effective players.
    // The potion's normal quality needs no further draw.
    data.tcs.classes.push(ParsedTc {
        picks: 1,
        nodrop: 6,
        total_expansion: 6,
        entries: vec![TcEntry { item_class_id: potion as i16, ..Default::default() }],
        ..Default::default()
    });
    let data = Arc::new(data);
    let check = |mut area: Area, killer, cap, roll, expected| {
        area.st.rules.class.treasure[0][0] = tc;
        area.st.loot = Some(Loot::new(Arc::clone(&data), inventory_moves::LOOT_SEED));
        area.with_ctx(|ctx| {
            ctx.um(VICTIM).set(stat::MONSTER_PLAYERCOUNT, cap);
            ctx.um(VICTIM).seed = Seed::from_words(0, roll);
            ctx.st.combat.summon.set_flag(VICTIM, summon::uflag::NOXP, true);
            ctx.kill_monster_by(VICTIM, killer, true);
        });
        let drops = &area.st.loot.as_ref().unwrap().items;
        assert_eq!(drops.len(), expected, "killer {killer:?}, cap {cap}, roll {roll}");
        assert!(drops.iter().all(|d| d.item.class_id == potion));
        assert_eq!(area.st.units[VICTIM as usize].seed.words(), (roll, 0));
    };
    for killer in [PLAYER, HIRELING, MINION] {
        check(drop_party().0, Some(killer), 2, 2, 1);
    }
    check(drop_party().0, None, 2, 2, 0);
    check(drop_party().0, Some(PLAYER), 1, 2, 0);
    let (mut area, _, ally) = drop_party();
    area.st.units[ally as usize].room = Some(1);
    check(area, Some(HIRELING), 2, 2, 0);

    // Two additional living players outside the party add one effective player.
    let outsiders = || {
        let (mut area, mut game, _) = drop_party();
        game.clients[0].party_id = NO_PARTY;
        game.clients[1].party_id = NO_PARTY;
        let mut third = observer_client(NO_PARTY).client;
        third.guid = OBSERVER_GUID + 1;
        third.client_no = 3;
        third.unit.as_mut().unwrap().position = (96, 96);
        game.clients.push(third);
        let id = area.add_player(&game, &PlayerSpec { client: 2, ..observer_spec() }, &[]);
        area.sync_players_in(&game);
        (area, id)
    };
    check(outsiders().0, Some(PLAYER), 3, 1, 0);
    check(outsiders().0, Some(PLAYER), 3, 2, 1);
    check(outsiders().0, None, 3, 2, 1);
    let (mut area, third) = outsiders();
    area.st.units[third as usize].mode = pmode::DEATH;
    check(area, Some(PLAYER), 3, 2, 0);
    let (mut area, third) = outsiders();
    area.with_ctx(|ctx| ctx.set_state(third, 7, true)); // Player body
    check(area, Some(PLAYER), 3, 2, 0);
    let (mut area, _) = outsiders();
    area.remove_player(2);
    check(area, Some(PLAYER), 3, 2, 0);
}

#[test]
fn gold_bonus_uses_layer_zero_and_only_the_immediate_ai_owner() {
    reward_area().with_ctx(|ctx| {
        assert_eq!(ctx.drop_gold_bonus(PLAYER), 0);
        let mut list = StatList::new(0, 0, UNIT_PLAYER, ARCHER_GUID);
        list.set_stat(stat::ITEM_GOLDBONUS, 40, 0);
        list.set_stat(stat::ITEM_GOLDBONUS, 90, 1);
        ctx.um(PLAYER).states.attach(list);
        ctx.um(HIRELING).set(stat::ITEM_GOLDBONUS, 15);
        ctx.um(MINION).set(stat::ITEM_GOLDBONUS, -5);
        assert_eq!(ctx.drop_gold_bonus(PLAYER), 40);
        assert_eq!(ctx.drop_gold_bonus(HIRELING), 55);
        assert_eq!(ctx.drop_gold_bonus(MINION), 35);

        ctx.assign_minion_owner(MINION, Some(HIRELING), false, false);
        assert_eq!(ctx.drop_gold_bonus(MINION), 10);
        ctx.st.combat.summon.freed.insert(HIRELING);
        assert_eq!(ctx.drop_gold_bonus(MINION), -5);
        ctx.assign_minion_owner(MINION, Some(MINION), true, false);
        assert_eq!(ctx.drop_gold_bonus(MINION), -10);
        ctx.assign_minion_owner(MINION, Some(PLAYER), false, false);
        ctx.um(MINION).kind = u32::from(skill_sor::UNIT_OBJECT);
        assert_eq!(ctx.drop_gold_bonus(MINION), -5);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_death_scales_gold_before_equipment_and_owner_bonus_without_extra_draws() {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut data = LootData::load(&mut archives).unwrap();
    let gold = data.tables.class_from_code(u32::from_le_bytes(*b"gld ")).unwrap();
    let tc = data.tcs.classes.len() as i16;
    data.tcs.classes.push(ParsedTc {
        picks: -1,
        total_expansion: 1,
        entries: vec![TcEntry { item_class_id: gold as i16, item_link_node_id: 320, ..Default::default() }],
        ..Default::default()
    });
    let data = Arc::new(data);
    // After creating the cap, the level-80 pile rolls 467. Scaling by 320/256 gives
    // 583 before the combined percentage is applied and truncated once.
    for (killer, equipment, expected) in [
        (None, 25, 583),
        (Some(PLAYER), 0, 583),
        (Some(PLAYER), 25, 728),
        (Some(HIRELING), 25, 816),
        (Some(MINION), 25, 0),
    ] {
        let mut area = reward_area();
        area.st.rules.class.treasure[0][0] = tc;
        let mut loot = Loot::new(Arc::clone(&data), inventory_moves::LOOT_SEED);
        inventory_moves::carry(&mut loot, b"cap ", |item| {
            inventory_moves::equipped(1)(item);
            if equipment != 0 {
                item.set(stat::ITEM_GOLDBONUS, equipment);
            }
        });
        let mut game_seed = loot.rng.game();
        let pile_seed = game_seed.draw();
        game_seed.draw(); // Item modifier seed.
        area.st.loot = Some(loot);
        crate::item::stats::sync_player(&mut area.st, PLAYER, 0);
        area.with_ctx(|ctx| {
            assert_eq!(ctx.u(PLAYER).stat(stat::ITEM_GOLDBONUS), equipment);
            ctx.um(HIRELING).set(stat::ITEM_GOLDBONUS, 15);
            ctx.um(MINION).set(stat::ITEM_GOLDBONUS, -150);
            ctx.um(VICTIM).set(stat::LEVEL, 80);
            ctx.um(VICTIM).set(stat::ITEM_GOLDBONUS, 200);
            ctx.um(VICTIM).seed = Seed::from_words(0, 128);
            ctx.st.combat.summon.set_flag(VICTIM, summon::uflag::NOXP, true);
            ctx.kill_monster_by(VICTIM, killer, true);
        });
        let loot = area.st.loot.as_ref().unwrap();
        assert_eq!(loot.items.len(), 1, "killer {killer:?}");
        let pile = &loot.items[0].item;
        assert_eq!(pile.class_id, gold);
        assert_eq!(pile.stat(crate::item::generate::stat::GOLD), expected, "killer {killer:?}, equipment {equipment}");
        assert_eq!(pile.init_seed, pile_seed);
        assert_eq!(loot.rng.game(), game_seed);
        assert_eq!(area.st.units[VICTIM as usize].seed, Seed::from_words(0, 128));
    }
}

fn quest_drop_area() -> (Area, UnitId) {
    use crate::monster::states::flag::{EXP, MON_STAY_DEATH};

    let mut area = reward_area();
    let game = Game {
        clients: vec![archer_client(0xFFFF, 0).client, observer_client(0xFFFF).client],
        ..Default::default()
    };
    let caster = area.add_player(&game, &observer_spec(), &[]);
    let mut quests = crate::quest::Quests::new(1, true, 0);
    quests.add_player(0, ARCHER_GUID, 0, 0xFFFF, [0; 48]);
    quests.add_player(1, OBSERVER_GUID, 4, 0xFFFF, [0; 48]);
    area.set_quests(quests);
    area.st.rules.states.flags[5] = (1 << EXP) | (1 << MON_STAY_DEATH);
    area.st.rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    area.st.rules.class.tc_quest_id = 6;
    area.st.rules.class.tc_quest_cp = 3;
    area.st.rules.class.treasure[0] = [1, 1, 1, 2];

    // Empty picks isolate the class selection. The ordinary class draws once and TC4 twice.
    let mut data = LootData::new(ItemTables::synthetic(vec![], vec![], vec![]));
    for picks in [1, 2] {
        data.tcs.classes.push(ParsedTc {
            picks,
            total_expansion: 1,
            entries: vec![TcEntry { item_class_id: -1, ..Default::default() }],
            ..Default::default()
        });
    }
    area.st.loot = Some(Loot::new(Arc::new(data), inventory_moves::LOOT_SEED));
    (area, caster)
}

fn assert_quest_drop(mut area: Area, attacker: UnitId, quest: bool) {
    let mut seed = Seed::from_words(17, 666);
    area.with_ctx(|ctx| {
        ctx.um(VICTIM).seed = seed.clone();
        ctx.st.combat.summon.set_flag(VICTIM, summon::uflag::NOXP, true);
        ctx.kill_monster_by(VICTIM, Some(attacker), true);
    });
    seed.draw();
    if quest {
        seed.draw();
    }
    assert_eq!(area.st.units[VICTIM as usize].seed, seed);
}

#[test]
fn quest_drop_uses_the_attackers_state_owner_even_without_an_ai_owner() {
    for owner in [Some(PLAYER), None] {
        let (mut area, caster) = quest_drop_area();
        area.quests_mut().unwrap().players[0].record[6] = 1 << 15;
        area.with_ctx(|ctx| ctx.assign_minion_owner(MINION, owner, false, false));
        area.timed_state(caster, MINION, 5, 50);
        area.timed_state(PLAYER, VICTIM, 5, 50);
        assert_quest_drop(area, MINION, true);
    }

    let (mut area, caster) = quest_drop_area();
    area.quests_mut().unwrap().players[1].record[6] = 1 << 3;
    area.timed_state(caster, MINION, 5, 50);
    assert_quest_drop(area, MINION, false);
}

#[test]
fn quest_drop_keeps_ai_credit_only_when_the_state_or_list_is_absent() {
    for (active, list, expected) in [(false, true, true), (true, false, true), (true, true, false)] {
        let (mut area, _) = quest_drop_area();
        area.with_ctx(|ctx| {
            ctx.set_state(MINION, 5, active);
            if list {
                ctx.um(MINION).states.attach(StatList::new(0x800, 0, UNIT_PLAYER, 0xDEAD));
            }
        });
        assert_quest_drop(area, MINION, expected);
    }
    let (mut area, caster) = quest_drop_area();
    area.timed_state(caster, MINION, 5, 50);
    area.remove_player(1);
    assert_quest_drop(area, MINION, false);

    let (mut area, caster) = quest_drop_area();
    // The newest matching list wins, even when its owner is another pet.
    area.timed_state(caster, MINION, 5, 50);
    area.st.rules.states.flags[6] = 1 << crate::monster::states::flag::EXP;
    area.timed_state(HIRELING, MINION, 6, 50);
    assert_quest_drop(area, MINION, false);

    let (mut area, _) = quest_drop_area();
    area.timed_state(HIRELING, PLAYER, 5, 50);
    assert_quest_drop(area, PLAYER, true);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_death_and_find_item_use_victim_treasure_and_preserve_draw_order() {
    use crate::monster::tables::flag;
    use summon::montype::{CHAMPION, SUPERUNIQUE, UNIQUE};

    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut data = LootData::load(&mut archives).unwrap();
    // Each potion takes one draw. Death rolls 129 % 5 = 4, clearing NoDrop.
    // The next roll would miss (2), but Find Item excludes NoDrop.
    let [normal, upgraded, champion, unique, su, su_nm, su_hell] =
        [*b"hp1 ", *b"hp2 ", *b"hp3 ", *b"hp4 ", *b"mp1 ", *b"mp2 ", *b"mp3 "].map(|code| {
            let id = data.tcs.classes.len() as i16;
            let class = data.tables.class_from_code(u32::from_le_bytes(code)).unwrap();
            data.tcs.classes.push(ParsedTc {
                picks: 1,
                nodrop: 4,
                total_classic: 1,
                total_expansion: 1,
                entries: vec![TcEntry { item_class_id: class as i16, ..Default::default() }],
                ..Default::default()
            });
            id
        });
    data.tcs.classes[normal as usize].group = 1;
    data.tcs.classes[upgraded as usize].group = 1;
    data.tcs.classes[upgraded as usize].level = 80;
    let data = Arc::new(data);
    let numbered = SUPERUNIQUE | CHAMPION | UNIQUE;
    for (bits, boss, flags, expansion, difficulty, expected) in [
        (0, None, 0, true, 0, Some(*b"hp1 ")),
        (summon::montype::MINION, Some(0), 0, true, 1, Some(*b"hp2 ")),
        (0, None, 0, false, 2, Some(*b"hp1 ")),
        (0, None, 1u8 << flag::BOSS, true, 2, Some(*b"hp1 ")),
        (0, None, 1 << flag::NO_RATIO, true, 1, Some(*b"hp1 ")),
        (CHAMPION | UNIQUE, None, 0, true, 1, Some(*b"hp3 ")),
        (UNIQUE, None, 1 << flag::BOSS, true, 2, Some(*b"hp4 ")),
        (numbered, Some(-1), 0, true, 0, Some(*b"hp3 ")),
        (numbered, Some(2), 0, true, 1, Some(*b"hp4 ")),
        (numbered, Some(1), 0, true, 2, None),
        (numbered, Some(0), 0, true, 0, Some(*b"mp1 ")),
        (numbered, Some(0), 0, true, 1, Some(*b"mp2 ")),
        (SUPERUNIQUE, Some(0), 1 << flag::BOSS, true, 2, Some(*b"mp3 ")),
    ] {
        let mut area = victim_area(bits, boss, [su, su_nm, su_hell]);
        area.st.rules.expansion = expansion;
        area.st.rules.difficulty = difficulty;
        area.st.rules.class.flags[0] |= flags;
        area.st.rules.class.treasure[difficulty as usize] = [normal, champion, unique, 0];
        area.st.loot = Some(Loot::new(Arc::clone(&data), inventory_moves::LOOT_SEED));
        area.with_ctx(|ctx| {
            ctx.um(VICTIM).set(stat::LEVEL, 80);
            ctx.st.combat.summon.set_flag(VICTIM, summon::uflag::NOXP, true);
            for (attempt, seed) in [(1, (129, 0)), (2, (0xce0e_f345, 53))] {
                if attempt == 1 {
                    ctx.kill_monster_by(VICTIM, Some(PLAYER), true);
                } else {
                    ctx.try_drop_treasure_with(VICTIM, true);
                }
                let case = format!("bits {bits:#x}, boss {boss:?}, flags {flags:#x}, difficulty {difficulty}, attempt {attempt}");
                let drops = &ctx.st.loot.as_ref().unwrap().items;
                if let Some(code) = expected {
                    assert_eq!(drops.len(), attempt, "{case}");
                    assert_eq!(drops[attempt - 1].item.code.to_le_bytes(), code, "{case}");
                    assert_eq!(ctx.u(VICTIM).seed.words(), seed, "{case}");
                } else {
                    assert!(drops.is_empty(), "{case}");
                    assert_eq!(ctx.u(VICTIM).seed.words(), (0, 129), "{case}");
                }
            }
        });
    }
}

#[test]
fn magic_find_counts_only_the_attacker_and_immediate_ai_owner() {
    reward_area().with_ctx(|ctx| {
        ctx.um(PLAYER).set(stat::ITEM_MAGICBONUS, 70);
        ctx.um(HIRELING).set(stat::ITEM_MAGICBONUS, 30);
        ctx.um(MINION).set(stat::ITEM_MAGICBONUS, -5);
        assert_eq!(ctx.drop_magic_find(PLAYER), 70);
        assert_eq!(ctx.drop_magic_find(HIRELING), 100);
        assert_eq!(ctx.drop_magic_find(MINION), 65);

        ctx.assign_minion_owner(MINION, Some(HIRELING), false, false);
        assert_eq!(ctx.drop_magic_find(MINION), 25);
        ctx.st.combat.summon.freed.insert(HIRELING);
        assert_eq!(ctx.drop_magic_find(MINION), -5);
        ctx.assign_minion_owner(MINION, Some(MINION), true, false);
        assert_eq!(ctx.drop_magic_find(MINION), -10);
        ctx.um(MINION).kind = u32::from(skill_sor::UNIT_OBJECT);
        assert_eq!(ctx.drop_magic_find(MINION), 0);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_death_rolls_quality_from_equipment_and_state_without_extra_draws() {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut data = LootData::load(&mut archives).unwrap();
    // A fixed pick skips the class draw. The first draw (128) misses unique at 163 MF
    // (bound 129), hits at 164 (bound 128), and a miss always falls through to set.
    let ring = data.tables.class_from_code(u32::from_le_bytes(*b"rin ")).unwrap();
    let tc = data.tcs.classes.len() as i16;
    data.tcs.classes.push(ParsedTc {
        picks: -1,
        total_expansion: 1,
        entries: vec![TcEntry { item_class_id: ring as i16, ..Default::default() }],
        ..Default::default()
    });
    for ratio in &mut data.tables.ratios {
        ratio.unique = [2, 100, 0];
        ratio.set = [1, 100, 0];
    }
    let data = Arc::new(data);
    for (killer, equipment, expected) in [
        (None, 64, quality::SET),
        (Some(PLAYER), 63, quality::SET),
        (Some(PLAYER), 64, quality::UNIQUE),
        (Some(HIRELING), 34, quality::UNIQUE),
        (Some(MINION), 64, quality::UNIQUE),
    ] {
        let mut area = reward_area();
        area.st.rules.class.treasure[0][0] = tc;
        let mut loot = Loot::new(Arc::clone(&data), inventory_moves::LOOT_SEED);
        inventory_moves::carry(&mut loot, b"cap ", |item| {
            inventory_moves::equipped(1)(item);
            item.set(stat::ITEM_MAGICBONUS, equipment);
        });
        area.st.loot = Some(loot);
        crate::item::stats::sync_player(&mut area.st, PLAYER, 0);
        area.with_ctx(|ctx| {
            let mut list = StatList::new(0, 0, UNIT_PLAYER, ARCHER_GUID);
            list.set_stat(stat::ITEM_MAGICBONUS, 100, 0);
            list.set_stat(stat::ITEM_MAGICBONUS, 50, 1);
            ctx.um(PLAYER).states.attach(list);
            assert_eq!(ctx.u(PLAYER).stat(stat::ITEM_MAGICBONUS), equipment + 100);
            ctx.um(HIRELING).set(stat::ITEM_MAGICBONUS, 30);
            ctx.um(VICTIM).set(stat::LEVEL, 80);
            ctx.um(VICTIM).set(stat::ITEM_MAGICBONUS, 200);
            ctx.um(VICTIM).seed = Seed::from_words(0, 128);
            ctx.st.combat.summon.set_flag(VICTIM, summon::uflag::NOXP, true);
            ctx.kill_monster_by(VICTIM, killer, true);
        });
        let drops = &area.st.loot.as_ref().unwrap().items;
        assert_eq!(drops.len(), 1, "killer {killer:?}");
        assert_eq!(drops[0].item.class_id, ring);
        assert_eq!(drops[0].item.quality, expected, "killer {killer:?}, equipment {equipment}");
        let mut seed = Seed::from_words(0, 128);
        seed.draw();
        if expected == quality::SET {
            seed.draw();
        }
        assert_eq!(area.st.units[VICTIM as usize].seed, seed, "killer {killer:?}");
    }
}
