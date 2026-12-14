//! Difficulty-dependent monster selection, modifiers, stats and resistance penalties, plus Act I
//! quest objects and well healing.

use std::path::PathBuf;

use crate::data_source::DataSource;
use crate::egress::{
    frame::{Client, Game},
    vitals::PlayerVitals,
};

use crate::live_handoff::{ClassTables, LiveGame};
use crate::{
    monster::{
        defense::{self, DefenseHost},
        live::{Area, PlayerSpec, SpawnSpec, stat},
        states::{DIFFICULTYLEVELS_MEMBER, resist_penalty, monster_cold_divisor},
    },
    preset_resources::act1_town::moor_border::{
        room_population::{MONSTER, MONTYPE_CHAMPION, MONTYPE_SUPERUNIQUE, MONTYPE_UNIQUE, PopulationStart},
    },
    quest::{Quests, int},
    seed::Seed,
    world::{
        generated::{COMMITTED_MAP_SEED, MOOR_LEVEL, TOWN_LEVEL, World, WorldSource},
        object_ops::{OperateContext, WellHealing, operate},
    },
};

fn installed_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"))
}

fn installed_archives(expansion: bool) -> DataSource {
    DataSource::open_legacy(&installed_dir(), expansion).expect("installed MPQ archives")
}

fn pop_start(seed: u32) -> PopulationStart {
    PopulationStart {
        game_seed: Seed::from_initial(seed),
        region_seed: seed.wrapping_mul(37).wrapping_add(1),
        control_draw: seed.wrapping_mul(101).wrapping_add(7),
        guids: [0; 3],
    }
}

/// Read `levels.bin` row `level`: returns `(mon, nmon, MonDen[3], MonUMin[3], MonUMax[3], MonLvlEx[3])`.
fn read_level_bin(archives: &mut DataSource, level: usize) -> (Vec<i32>, Vec<i32>, [i32; 3], [i32; 3], [i32; 3], [i32; 3]) {
    let bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let row = &bytes[4 + level * 0x220..4 + (level + 1) * 0x220];
    let i16_at = |off: usize| i32::from(i16::from_le_bytes([row[off], row[off + 1]]));
    let i32_at = |off: usize| i32::from_le_bytes(row[off..off + 4].try_into().unwrap());
    let mon: Vec<i32> = (0..25).map(|k| i16_at(0x36 + 2 * k)).take_while(|&c| c >= 0).collect();
    let nmon: Vec<i32> = (0..25).map(|k| i16_at(0x68 + 2 * k)).take_while(|&c| c >= 0).collect();
    let den = std::array::from_fn(|k| i32_at(0x1c + 4 * k));
    let umin = std::array::from_fn(|k| i32::from(row[0x28 + k]));
    let umax = std::array::from_fn(|k| i32::from(row[0x2b + k]));
    let mlvl_ex = std::array::from_fn(|k| i16_at(0x16 + 2 * k));
    (mon, nmon, den, umin, umax, mlvl_ex)
}

/// Check the installed difficulty columns and the live resistance penalties for expansion
/// (-40/-100) and Classic (-20/-50) players.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn difficulty_levels_combat_rules_and_resist_penalty() {
    let mut archives = installed_archives(true);
    let diff_bytes = archives.read(DIFFICULTYLEVELS_MEMBER).unwrap().unwrap().bytes;

    // Across difficulties the resistance penalty falls from 0 to -40 to -100, while the monster
    // cold divisor doubles from 1 to 2 to 4.
    assert_eq!(resist_penalty(&diff_bytes, 0).unwrap(), 0);
    assert_eq!(resist_penalty(&diff_bytes, 1).unwrap(), -40);
    assert_eq!(resist_penalty(&diff_bytes, 2).unwrap(), -100);
    assert_eq!(monster_cold_divisor(&diff_bytes, 0).unwrap(), 1);
    assert_eq!(monster_cold_divisor(&diff_bytes, 1).unwrap(), 2);
    assert_eq!(monster_cold_divisor(&diff_bytes, 2).unwrap(), 4);

    // WorldSource builds difficulty-accurate CombatRules and resist_penalty.
    let (src0, _) = WorldSource::generate_for_difficulty(&mut archives, COMMITTED_MAP_SEED, 0).unwrap();
    let (src1, _) = WorldSource::generate_for_difficulty(&mut archives, COMMITTED_MAP_SEED, 1).unwrap();
    let (src2, _) = WorldSource::generate_for_difficulty(&mut archives, COMMITTED_MAP_SEED, 2).unwrap();

    assert_eq!((src0.difficulty, src0.resist_penalty, src0.combat.death_exp_penalty, src0.combat.steal_divisor, src0.combat.sorc.static_field_min), (0, 0, 0, (1, 1), 0));
    assert_eq!((src1.difficulty, src1.resist_penalty, src1.combat.death_exp_penalty, src1.combat.steal_divisor, src1.combat.sorc.static_field_min), (1, -40, 5, (2, 2), 33));
    assert_eq!((src2.difficulty, src2.resist_penalty, src2.combat.death_exp_penalty, src2.combat.steal_divisor, src2.combat.sorc.static_field_min), (2, -100, 10, (3, 3), 50));

    // Verify DefenseHost::resist_penalty inside live Area matches LoD (-40/-100) and Classic (-20/-50).
    let tables = ClassTables::read(&mut archives).unwrap();
    for (expansion, difficulty, penalty, raw_fire, expected) in [
        (true, 0u8, 0, 50, 50),
        (true, 1, -40, 50, 10),
        (true, 2, -100, 50, -50),
        (true, 2, -100, 0, -100),
        (false, 1, -40, 50, 30), // Classic NM: hardcoded -20 regardless of difficultylevels
        (false, 2, -100, 50, 0), // Classic Hell: hardcoded -50
    ] {
        let rules = tables.rules(0, LiveGame { difficulty, expansion, multiplayer: true }).unwrap();
        let game = Game {
            clients: vec![Client {
                guid: 1,
                class: 0,
                level: 10,
                unit: Some(PlayerVitals { hitpoints: 100 << 8, max_life: 100 << 8, ..PlayerVitals::default() }),
                ..Client::default()
            }],
            ..Game::default()
        };
        let player = PlayerSpec {
            client: 0,
            strength: 20,
            dexterity: 20,
            armor_class: 10,
            tohit: 100,
            tohit_factor: 10,
            seed: (1, 666),
            vitality: 20,
            energy: 20,
            stats: &[(defense::stat::FIRERESIST, 0)],
        };
        let mut area = Area::new(rules, &game, &[player], &[]);
        area.set_resist_penalty(penalty);
        area.st.units[0].set(defense::stat::FIRERESIST, raw_fire);
        let eff = area.with_ctx(|ctx| {
            assert_eq!(ctx.resist_penalty(), penalty);
            defense::calculate_resistance(
                ctx,
                0,
                0,
                false,
                Some(defense::stat::FIRERESIST),
                Some(defense::stat::MAXFIRERESIST),
                None,
            )
        });
        assert_eq!(eff, expected, "exp={expansion} diff={difficulty} raw={raw_fire}");
    }
}

/// Check default Normal generation, higher-difficulty monster pools and density, extra modifiers
/// and minion scaling.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn moor_population_normal_nm_hell_pools_and_umods() {
    let mut archives = installed_archives(true);
    let (mon, nmon, den, umin, umax, _) = read_level_bin(&mut archives, MOOR_LEVEL as usize);
    assert!(!mon.is_empty() && !nmon.is_empty());

    // Default generation must match explicit Normal difficulty exactly.
    let (src_norm_a, stage_norm_a) = WorldSource::generate(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let (src_norm_b, stage_norm_b) = WorldSource::generate_for_difficulty(&mut archives, COMMITTED_MAP_SEED, 0).unwrap();
    let mut world_a = World::new(&src_norm_a, stage_norm_a, pop_start(42), LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap();
    let mut world_b = World::new(&src_norm_b, stage_norm_b, pop_start(42), LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap();
    let mut map_a = world_a.map.take().unwrap();
    let mut map_b = world_b.map.take().unwrap();
    for room in 0..world_a.rooms.len() {
        if world_a.rooms[room].level == MOOR_LEVEL {
            world_a.swap_active(&mut map_a, None, Some(room)).unwrap();
            world_b.swap_active(&mut map_b, None, Some(room)).unwrap();
        }
    }
    world_a.init_new_rooms(&mut map_a).unwrap();
    world_b.init_new_rooms(&mut map_b).unwrap();
    let digest = |w: &World<'_>| -> Vec<Vec<u32>> { w.population.units.iter().map(|u| u.words()).collect() };
    assert_eq!(digest(&world_a), digest(&world_b), "Normal population must stay bit-for-bit identical");

    // Nightmare & Hell population across Blood Moor + Cold Plains + Burial Grounds + Tower Cellar 5.
    for diff in [0u8, 1, 2] {
        let (src, stage) = WorldSource::generate_for_difficulty(&mut archives, COMMITTED_MAP_SEED, diff).unwrap();
        let mut world = World::new(&src, stage, pop_start(77), LiveGame { difficulty: diff, expansion: true, multiplayer: true }).unwrap();
        let mut map = world.map.take().unwrap();

        // Check Blood Moor MonsterRegion density, boss_min, boss_max, and roster pool.
        let moor_wild = world.population.wild.iter().find(|w| w.id == MOOR_LEVEL).unwrap();
        let d = usize::from(diff);
        assert_eq!(moor_wild.region.density, den[d], "diff {diff} MonDen");
        assert_eq!(moor_wild.region.boss_min, umin[d], "diff {diff} MonUMin");
        assert_eq!(moor_wild.region.boss_max, umax[d], "diff {diff} MonUMax");
        let expected_pool = if diff == 0 { &mon } else { &nmon };
        for field in &moor_wild.region.fields {
            assert!(
                expected_pool.contains(&field.class),
                "diff {diff}: Blood Moor roster class {} not in {}",
                field.class,
                if diff == 0 { "mon" } else { "nmon" },
            );
        }

        // Populate Blood Moor, Cold Plains (3), Stony Field (4), Dark Wood (5), Barracks (28),
        // Tower Cellar 5 (25), and Tristram (38) to exercise random uniques, SuperUniques, and
        // Act I quest object InitFn 7/15/47.
        for room in 0..world.rooms.len() {
            if matches!(world.rooms[room].level, 2 | 3 | 4 | 5 | 25 | 28 | 38) {
                world.swap_active(&mut map, None, Some(room)).unwrap();
            }
        }
        world.init_new_rooms(&mut map).unwrap();

        // Random uniques roll 1 + difficulty modifiers beyond innate ones. Fallen Shamans (base
        // 0x18) already have 0x0d. Exclude preset bosses.
        let innate = |id: u8| matches!(id, 0x0b | 0x0d | 0x0e | 0x0f | 10 | 0x14 | 0x16 | 0x21..=0x23);
        let mut random_uniques = 0usize;
        let mut super_uniques = 0usize;
        for u in &world.population.units {
            if u.kind != MONSTER {
                continue;
            }
            let Some(m) = u.monster.as_ref() else { continue };
            let active_umods: Vec<u8> = m.umods.iter().copied().take_while(|&id| id != 0).collect();
            if m.monster_type & MONTYPE_SUPERUNIQUE != 0 {
                super_uniques += 1;
                // SuperUniques in NM/Hell roll `diff` extra umods on top of their table mods.
                if diff > 0 {
                    assert!(
                        active_umods.len() >= usize::from(diff),
                        "diff {diff} superunique {} had only {} umods",
                        m.super_unique,
                        active_umods.len(),
                    );
                }
            } else if m.monster_type & MONTYPE_UNIQUE != 0
                && m.monster_type & MONTYPE_CHAMPION == 0
                && m.source != crate::preset_resources::act1_town::moor_border::room_population::SpawnSource::Preset
            {
                let rolled_count = active_umods.iter().filter(|&&id| !innate(id)).count();
                random_uniques += 1;
                assert_eq!(
                    rolled_count,
                    1 + usize::from(diff),
                    "diff {diff} random unique guid {} (class {}) expected {} rolled umods, got {:?}",
                    u.guid,
                    u.class,
                    1 + usize::from(diff),
                    active_umods,
                );
            }
        }
        assert!(random_uniques > 0, "diff {diff}: expected at least one random unique across Act I");
        assert!(super_uniques > 0, "diff {diff}: expected at least one SuperUnique (e.g. Rakanishu/Bishibosh/Countess/Smith)");

        // Every Act I quest object must have an initializer.
        assert!(
            world.population.unported.is_empty(),
            "diff {diff}: Act I must have zero unported init records, got {:?}",
            world.population.unported,
        );
    }
}

/// Check expansion area levels, scaled life, armor, experience and resistances against the tables,
/// plus Classic difficulty scaling.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_init_stats_monlvl_and_resists_by_difficulty() {
    let mut archives = installed_archives(true);
    let (_, _, _, _, _, moor_mlvl_ex) = read_level_bin(&mut archives, MOOR_LEVEL as usize);
    // Blood Moor area levels are 1, 36 and 67 in increasing difficulty order.
    assert_eq!(moor_mlvl_ex, [1, 36, 67]);

    // The zombie has no cold resistance on Normal or Nightmare and becomes immune on Hell.
    let zombie_class = 5i32; // zombie1 (MonStats id 5, Level[0]=1, Hell ResCo=120)
    let mut expansion_stats = Vec::new();
    for diff in [0u8, 1, 2] {
        let (src, stage) = WorldSource::generate_for_difficulty(&mut archives, COMMITTED_MAP_SEED, diff).unwrap();
        let mut world = World::new(&src, stage, pop_start(5), LiveGame { difficulty: diff, expansion: true, multiplayer: true }).unwrap();
        let moor_room = world.rooms.iter().position(|r| r.level == MOOR_LEVEL).unwrap();
        let mut map = world.map.take().unwrap();
        world.swap_active(&mut map, None, Some(moor_room)).unwrap();
        let (rules, classes) = world.roster_rules().unwrap();
        let mut area = Area::with_map(rules, classes, &Game::default(), &[], &[], world.region(), map);
        area.st.combat.rules = Some((*world.combat).clone());
        area.st.resist_penalty = world.resist_penalty;
        world.push_rooms(&mut area);
        if let Some(extra) = world.rules_for_new_class(zombie_class).unwrap() {
            area.add_class(extra);
        }
        let r = world.rooms[moor_room];
        let spec = SpawnSpec {
            guid: 5000 + u32::from(diff),
            x: r.origin[0] * 5 + 5,
            y: r.origin[1] * 5 + 5,
            seed: (12345, 666),
            room: moor_room as u32,
            class: Some(zombie_class),
            creation_level: None,
        };
        let uid = area.st.units.len();
        area.add_spawns(&crate::egress::frame::Game::default(), &[spec], 1);
        let u = &area.st.units[uid];
        let lvl = u.stat(stat::LEVEL);
        let max_hp = u.stat(stat::MAXHP) >> 8;
        let xp = u.stat(stat::EXPERIENCE);
        let cold_res = u.stat(defense::stat::COLDRESIST);
        expansion_stats.push((lvl, max_hp, xp, cold_res));
    }
    // Expansion levels: Normal=MonStats.Level[0] (1), NM=MonLvlEx[1] (36), Hell=MonLvlEx[2] (67).
    assert_eq!(expansion_stats[0].0, 1);
    assert_eq!(expansion_stats[1].0, 36);
    assert_eq!(expansion_stats[2].0, 67);
    // HP and XP strictly increase Normal < Nightmare < Hell.
    assert!(expansion_stats[0].1 < expansion_stats[1].1 && expansion_stats[1].1 < expansion_stats[2].1, "HP scaling: {expansion_stats:?}");
    assert!(expansion_stats[0].2 < expansion_stats[1].2 && expansion_stats[1].2 < expansion_stats[2].2, "XP scaling: {expansion_stats:?}");
    // Zombie gains Cold Immunity (>= 100) in Hell.
    assert!(expansion_stats[0].3 < 100 && expansion_stats[2].3 >= 100, "Zombie Hell cold immunity: {expansion_stats:?}");

    // Classic adds 25 levels per difficulty to the Normal level.
    let tables = ClassTables::read(&mut archives).unwrap();
    let classic_nm = tables.rules(zombie_class, LiveGame { difficulty: 1, expansion: false, multiplayer: true }).unwrap();
    let classic_hell = tables.rules(zombie_class, LiveGame { difficulty: 2, expansion: false, multiplayer: true }).unwrap();
    let spawn = SpawnSpec { guid: 9001, x: 10, y: 10, seed: (12345, 666), room: 0, class: Some(zombie_class), creation_level: None };
    let area_nm = Area::new(classic_nm, &Game::default(), &[], &[spawn]);
    let area_hell = Area::new(classic_hell, &Game::default(), &[], &[spawn]);
    assert_eq!(area_nm.st.units[0].stat(stat::LEVEL), 1 + 25);
    assert_eq!(area_hell.st.units[0].stat(stat::LEVEL), 1 + 50);
    assert!(area_nm.st.units[0].stat(stat::HITPOINTS) <= area_nm.st.units[0].stat(stat::MAXHP));
}

/// 4. Verify Act I quest object InitFn `7` (Cain Gibbet), `15` (Malus), and `47` (Countess Chest)
/// leave zero unported records across Act I seeds `0..4`, and wire cleanly through
/// `live_quest_view::pull` and `push`.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn act1_quest_object_inits_7_15_47_across_seeds() {
    let mut archives = installed_archives(true);
    let mut saw_gibbet = false;
    let mut saw_malus = false;
    let mut saw_countess_chest = false;

    for seed in 0..4u32 {
        let (src, stage) = WorldSource::generate(&mut archives, seed).unwrap();
        let mut world = World::new(&src, stage, pop_start(seed + 1), LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap();
        let mut map = world.map.take().unwrap();
        let mut quests = Quests::new(seed + 10, true, 0);

        // Activate Tristram (38 = Cain Gibbet InitFn 7), Barracks (28 = Malus InitFn 15),
        // Tower Cellar 5 (25 = Countess Chest InitFn 47), Stony Field (4), Dark Wood (5), Black Marsh (6).
        for room in 0..world.rooms.len() {
            if matches!(world.rooms[room].level, 4 | 5 | 6 | 25 | 28 | 38) {
                world.swap_active(&mut map, None, Some(room)).unwrap();
            }
        }
        crate::character::live_world::live_quest_view::pull(&mut world.population.quest_view, &quests);
        world.init_new_rooms(&mut map).unwrap();
        crate::character::live_world::live_quest_view::push(&mut world.population.quest_view, &mut quests);

        assert!(
            world.population.unported.is_empty(),
            "seed {seed}: expected zero unported Act I object init records, got {:?}",
            world.population.unported,
        );
        if let Some(idx) = quests.find(int::CAIN) && quests.list[idx].sp.a1q4.gibbet_saved {
            saw_gibbet = true;
            let guid = quests.list[idx].sp.a1q4.gibbet_object;
            assert_ne!(guid, 0);
            let cage = world.population.units.iter().find(|u| u.class == 0x1a && u.guid as u32 == guid && u.object.is_some()).unwrap();
            assert_eq!(cage.mode, 0);
            assert!(cage.object.as_ref().unwrap().do_update, "the closed cage still sends its state");
        }
        if let Some(idx) = quests.find(int::TOOLS) && quests.list[idx].sp.a1q3.malus_taken == 1 {
            saw_malus = true;
            assert_ne!(quests.list[idx].sp.a1q3.malus_guid, 0);
        }
        if let Some(idx) = quests.find(int::TOWER) && !quests.list[idx].sp.a1q5.chests.is_empty() {
            saw_countess_chest = true;
        }
    }
    assert!(saw_gibbet, "expected InitFn 7 (Cain Gibbet) across seeds 0..4");
    assert!(saw_malus, "expected InitFn 15 (Malus) across seeds 0..4");
    assert!(saw_countess_chest, "expected InitFn 47 (Countess Chest) across seeds 0..4");
}

/// A well restores life, mana and stamina, clears poison, freeze and Amplify Damage, consumes a
/// charge, schedules refill event 2 and sends attribute updates.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn well_healing_refills_vitals_and_cures_poison_and_curses() {
    let mut archives = installed_archives(true);
    let (src, stage) = WorldSource::load(&mut archives).unwrap();
    let mut world = World::new(&src, stage, pop_start(1), LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap();
    let mut map = world.map.take().unwrap();
    for room in 0..world.rooms.len() {
        if matches!(world.rooms[room].level, 2 | 3 | 4 | 5 | 6) {
            world.swap_active(&mut map, None, Some(room)).unwrap();
        }
    }
    world.init_new_rooms(&mut map).unwrap();
    let well = world
        .objects
        .iter()
        .find(|o| o.shape.operate == operate::HEALING_WELL && o.shrine > 0)
        .cloned()
        .expect("a healing well in Act I wilderness");

    let (rules, classes) = world.roster_rules().unwrap();
    let mut game = Game {
        clients: vec![Client {
            guid: 1,
            class: 0,
            level: 10,
            unit: Some(PlayerVitals {
                hitpoints: 100 << 8,
                max_life: 400 << 8,
                mana: 20 << 8,
                max_mana: 200 << 8,
                stamina: 10 << 8,
                max_stamina: 100 << 8,
                ..PlayerVitals::default()
            }),
            ..Client::default()
        }],
        ..Game::default()
    };
    let player = PlayerSpec {
        client: 0,
        strength: 25,
        dexterity: 20,
        armor_class: 10,
        tohit: 100,
        tohit_factor: 10,
        seed: (7, 666),
        vitality: 25,
        energy: 20,
        stats: &[],
    };
    let mut area = Area::with_map(rules, classes, &game, &[player], &[], world.region(), map);

    // Apply poison (state 2), freeze (state 1), and Amplify Damage curse (state 9, curable).
    const STATE_FREEZE: u32 = 1;
    const STATE_POISON: u32 = 2;
    const STATE_AMPLIFY_DAMAGE: u32 = 9;
    for state in [STATE_FREEZE, STATE_POISON, STATE_AMPLIFY_DAMAGE] {
        area.timed_state(0, 0, state, 250);
    }
    assert!(area.st.units[0].states.get(STATE_POISON));
    assert!(area.st.units[0].states.get(STATE_FREEZE));
    assert!(area.st.units[0].states.get(STATE_AMPLIFY_DAMAGE));

    let preview = area.well_preview(&game, 0).expect("player present");
    let mut fired = None;
    let mut no_key = || false;
    let mut ctx = OperateContext {
        client: 0,
        player_guid: 1,
        player_class: 0,
        hand_item: false,
        trade_busy: false,
        in_town: false,
        tick: 400,
        has_gem: false,
        consume_key: &mut no_key,
        apply_well_healing: &mut |heal: WellHealing| {
            fired = Some(heal);
            preview.heals(heal)
        },
    };
    let charges_before = world.object(well.guid).unwrap().shrine;
    let _outcome = world.operate_object(area.map_mut(), well.guid, &mut ctx).unwrap();
    drop(ctx);
    assert_eq!(world.object(well.guid).unwrap().shrine, charges_before - 1);
    let heal = fired.expect("ObjectModeApplyWellHealing invoked");
    let packets = area.apply_well_healing(&mut game, 0, heal);
    assert!(!packets.is_empty(), "expected attribute update packets for refilled vitals");

    let vitals = game.clients[0].unit.unwrap();
    assert!(vitals.hitpoints > 100 << 8, "HP refilled: {}", vitals.hitpoints >> 8);
    assert!(vitals.mana > 20 << 8, "Mana refilled: {}", vitals.mana >> 8);
    assert!(vitals.stamina > 10 << 8, "Stamina refilled: {}", vitals.stamina >> 8);
    assert!(!area.st.units[0].states.get(STATE_POISON), "poison cleared");
    assert!(!area.st.units[0].states.get(STATE_FREEZE), "freeze cleared");
    assert!(!area.st.units[0].states.get(STATE_AMPLIFY_DAMAGE), "curable curse cleared");
}

/// 6. Verify Acts I–V generate cleanly for Nightmare (`1`) and Hell (`2`) on `COMMITTED_MAP_SEED`.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn all_five_acts_generate_for_nightmare_and_hell() {
    let mut archives = installed_archives(true);
    for diff in [1u8, 2] {
        let (a1, _) = WorldSource::generate_for_difficulty(&mut archives, COMMITTED_MAP_SEED, diff).unwrap();
        let (a2, _) = WorldSource::generate_act2_for_difficulty(&mut archives, COMMITTED_MAP_SEED, diff).unwrap();
        let (a3, _) = WorldSource::generate_act3_for_difficulty(&mut archives, COMMITTED_MAP_SEED, diff).unwrap();
        let (a4, _) = WorldSource::generate_act4_for_difficulty(&mut archives, COMMITTED_MAP_SEED, diff).unwrap();
        let (a5, _) = WorldSource::generate_act5_for_difficulty(&mut archives, COMMITTED_MAP_SEED, diff).unwrap();
        for (act, src) in [(1, &a1), (2, &a2), (3, &a3), (4, &a4), (5, &a5)] {
            assert_eq!(src.difficulty, diff, "Act {act} difficulty");
            assert_eq!(src.resist_penalty, if diff == 1 { -40 } else { -100 }, "Act {act} diff {diff} resist penalty");
            assert!(src.plains_error.is_none(), "Act {act} diff {diff} errors: {:?}", src.plains_error);
            assert!(src.town_level > 0 && !src.wild_levels.is_empty(), "Act {act} diff {diff} levels");
        }
        assert_eq!(a1.town_level, TOWN_LEVEL);
    }
}
