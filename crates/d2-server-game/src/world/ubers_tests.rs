//! Pandemonium Event levels, boss spawns, preset exclusions and portal recipes. Keys select each
//! lesser boss once. Organs open Uber Tristram once. Both recipes require Harrogath on Hell.
//! Refusal plays sound 0x15 and preserves the inputs.
//!
//! Check organ drops and the final rewards after all three bosses die, including a recharged
//! Hellfire Torch and one Standard of Heroes per client.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::egress::{
    frame::{Client, Game},
    vitals::PlayerVitals,
};

use super::{
    generated::{COMMITTED_MAP_SEED, HARROGATH, World, WorldSource},
    object_effects::cube_portal_output,
    portal::{PLAYER_SIZE, RED_PORTAL},
    tests::{installed, start},
};
use crate::{
    item::{
        cube::PAGE_CUBE,
        drop::{VictimKind, quality},
        generate::{self, mode as item_mode},
        ground::{DropGame, Killer, Loot, LootData, Victim},
    },
    monster::live::{Area, Event, MonsterTraits, PlayerSpec, SpawnSpec, stat as ustat},
    live_handoff::LiveGame,
    preset_resources::{
        act45::{
            FORGOTTEN_SANDS, FURNACE_OF_PAIN, MATRONS_DEN, UBER_TRISTRAM,
            ubers::{
                LILITH, MINI_UBER_LEVELS, PANDEMONIUM_LEVELS, UBER_BAAL, UBER_DIABLO, UBER_DURIEL,
                UBER_IZUAL, UBER_MEPHISTO,
            },
        },
    },
    seed::Seed,
};

const HELL_GAME: LiveGame = LiveGame {
    difficulty: 2,
    expansion: true,
    multiplayer: true,
};

fn make_client(client_no: i32, guid: u32, name: &[u8], room: usize, pos: [i32; 2]) -> Client {
    let unit = PlayerVitals {
        hitpoints: 4000 << 8,
        max_life: 4000 << 8,
        mana: 1000 << 8,
        max_mana: 1000 << 8,
        stamina: 1000 << 8,
        max_stamina: 1000 << 8,
        position: (pos[0] as u32, pos[1] as u32),
        last_sent_hp_pct: 0x80,
        ..PlayerVitals::default()
    };
    Client {
        client_no,
        guid,
        class: 3, // Paladin
        char_name: name.to_vec(),
        level: 99,
        party_id: 0xFFFF,
        unit: Some(unit),
        room: Some(room as u32),
        ..Client::default()
    }
}

fn make_player_spec(client: usize) -> PlayerSpec {
    PlayerSpec {
        client,
        strength: 150,
        dexterity: 150,
        armor_class: 100,
        tohit: 100,
        tohit_factor: 20,
        seed: (11 + client as u32, 22 + client as u32),
        vitality: 100,
        energy: 50,
        stats: &[],
    }
}

fn build_act5_world_area_game<'a>(
    source: &'a WorldSource,
    stage: crate::preset_resources::act1_town::moor_border::room_tiles::MoorTileStage,
    archives: &mut crate::data_source::DataSource,
    difficulty: u8,
) -> (World<'a>, Area, Game, usize) {
    let mut world = World::new(
        source,
        stage,
        start(),
        LiveGame { difficulty, expansion: true, multiplayer: true },
    )
    .unwrap();
    let (rules, classes) = world.roster_rules().unwrap();
    let mut map = world.map.take().unwrap();
    let mut prev = None;
    for r in 0..source.town.plan.rooms.len() {
        world.swap_active(&mut map, prev, Some(r)).unwrap();
        world.init_new_rooms(&mut map).unwrap();
        prev = Some(r);
    }
    let (town_room, start_pos) = world.init_level(&mut map, HARROGATH, 0, PLAYER_SIZE).unwrap().unwrap();
    let mut game = Game::default();
    game.clients.push(make_client(1, 1, b"UberHero", town_room, start_pos));
    world.add_players(1);
    let region = world.region();
    let spec = make_player_spec(0);
    let mut area = Area::with_map(rules, classes, &game, &[spec], &[], region, map);
    area.st.combat.rules = Some((*world.combat).clone());
    area.st.loot = Some(Loot::new(Arc::new(LootData::load(archives).unwrap()), 0x1122_3344));
    (world, area, game, town_room)
}

fn put_cube_item(area: &mut Area, client: usize, code: &[u8; 4], x: i32, y: i32) {
    let loot = area.st.loot.as_mut().unwrap();
    let data = Arc::clone(&loot.data);
    let class_id = data.tables.class_from_code(u32::from_le_bytes(*code)).unwrap();
    let ctx = generate::drop_context(class_id, quality::NORMAL, -1, 0, -1, 1, (0, 0), true, 0);
    let mut item = generate::create_item_instance(&data.tables, &mut loot.rng, &ctx).unwrap();
    item.mode = item_mode::CONTAINER;
    item.page = PAGE_CUBE;
    item.pos = (x, y);
    loot.inventory(client).items.push(item);
}

fn queued_bytes(client: &Client) -> Vec<u8> {
    client.queue.chain().concat()
}

/// Whether the 0x2C event sound 0x15 was queued to `client` after byte `from`.
fn refusal_sound_sent(client: &Client, from: usize) -> bool {
    let all = queued_bytes(client);
    all[from..].windows(8).any(|w| w[0] == 0x2C && u16::from_le_bytes([w[6], w[7]]) == 0x15)
}

/// The cuber's seed after the draws a key transmute (`kind` 2) spends; an organ transmute spends
/// none.
fn after_transmute(seed: &Seed, kind: u8) -> (u32, u32) {
    let mut seed = seed.clone();
    if kind == 2 {
        seed.draw();
    }
    seed.words()
}

/// The key transmute's level: the draw modulo 3 picks Matron's Den, Forgotten Sands or Furnace of
/// Pain; an opened pick falls back Den -> Sands -> Furnace, Sands -> Furnace -> Den,
/// Furnace -> Den -> Sands; none once all three are open.
#[test]
fn key_transmute_picks_the_level_from_one_draw_with_the_fallback_order() {
    use crate::world::portal::pick_mini_uber;
    for draw in 0..30u32 {
        let first = (draw % 3) as usize;
        assert_eq!(pick_mini_uber([false; 3], draw), Some(first), "draw {draw}");
        let mut opened = [false; 3];
        opened[first] = true;
        assert_eq!(pick_mini_uber(opened, draw), Some((first + 1) % 3), "draw {draw}, first opened");
        opened[(first + 1) % 3] = true;
        assert_eq!(pick_mini_uber(opened, draw), Some((first + 2) % 3), "draw {draw}, two opened");
        assert_eq!(pick_mini_uber([true; 3], draw), None, "draw {draw}, all opened");
    }
    // Furnace (draw 2) with Den open goes to Sands; Sands (draw 1) with Furnace open goes to Den.
    assert_eq!(pick_mini_uber([true, false, false], 2), Some(2));
    assert_eq!(pick_mini_uber([true, false, true], 2), Some(1));
    assert_eq!(pick_mini_uber([false, false, true], 1), Some(1));
    assert_eq!(pick_mini_uber([false, true, true], 1), Some(0));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn pandemonium_levels_all_136_and_uber_bosses_populate() {
    let mut data = installed();

    // 1. All 136/136 levels of Levels.txt (0x01..=0x88) across Acts I..V on COMMITTED_MAP_SEED.
    let mut all_levels = BTreeSet::new();
    let (src1, _) = WorldSource::generate(&mut data, COMMITTED_MAP_SEED).unwrap();
    let (src2, _) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
    let (src3, _) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
    let (src4, _) = WorldSource::generate_act4(&mut data, COMMITTED_MAP_SEED).unwrap();
    for src in [&src1, &src2, &src3, &src4] {
        all_levels.insert(src.town_level);
        for lv in src.wild_levels.iter() {
            all_levels.insert(lv.id);
        }
    }

    // Across seeds 0..4, verify Hell boss spawns, excluded presets, portal pairs and the scroll
    // restriction in Uber Tristram.
    for seed in 0..4_u32 {
        let (src5, stg5) = WorldSource::generate_act5_for_difficulty(&mut data, seed, 2)
            .unwrap_or_else(|e| panic!("Act V Hell seed {seed}: {e}"));
        assert_eq!(src5.plains_error, None, "Act V seed {seed}");
        let ids: BTreeSet<i32> = src5.wild_levels.iter().map(|lv| lv.id).collect();
        for lv in PANDEMONIUM_LEVELS {
            assert!(ids.contains(&lv), "seed {seed}: missing Pandemonium level {lv:#x}");
        }
        if seed == COMMITTED_MAP_SEED {
            all_levels.insert(src5.town_level);
            for lv in src5.wild_levels.iter() {
                all_levels.insert(lv.id);
            }
            let expected: BTreeSet<i32> = (1..=136).collect();
            assert_eq!(
                all_levels, expected,
                "expected all 136/136 levels of Levels.txt (0x01..=0x88)"
            );
        }

        let mut world = World::new(&src5, stg5, start(), HELL_GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        let mut mons_by_level: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        let mut rooms_by_level: BTreeMap<i32, usize> = BTreeMap::new();
        for room in 0..world.rooms.len() {
            let lv = world.rooms[room].level;
            if !PANDEMONIUM_LEVELS.contains(&lv) && lv != HARROGATH {
                continue;
            }
            *rooms_by_level.entry(lv).or_default() += 1;
            world
                .swap_active(&mut map, prev, Some(room))
                .unwrap_or_else(|e| panic!("seed {seed} swap room {room} ({lv:#x}): {e}"));
            let spawned = world
                .init_new_rooms(&mut map)
                .unwrap_or_else(|e| panic!("seed {seed} populate room {room} ({lv:#x}): {e}"));
            // Keyed by the level of the room each monster spawns in: a pass also runs the
            // wandering-monster roll of every active room.
            for s in spawned {
                if let Some(class) = s.class {
                    mons_by_level.entry(world.rooms[s.room as usize].level).or_default().push(class);
                }
            }
            prev = Some(room);
        }

        for lv in PANDEMONIUM_LEVELS {
            assert!(
                rooms_by_level.get(&lv).copied().unwrap_or(0) > 0,
                "seed {seed}: level {lv:#x} has no rooms"
            );
        }

        // Matron's Den (0x85) contains Lilith (0x2c3), no object 0x18d and no warps.
        assert!(
            !world.objects.iter().any(|o| world.rooms[o.room].level == MATRONS_DEN && o.class == 0x18d),
            "seed {seed}: 0x85 must exclude preset object 0x18d"
        );
        assert!(
            mons_by_level.get(&MATRONS_DEN).is_some_and(|m| m.contains(&LILITH)),
            "seed {seed}: 0x85 must spawn Lilith (0x2c3), got {:?}",
            mons_by_level.get(&MATRONS_DEN)
        );
        assert!(
            !world.warps.iter().any(|w| world.rooms[w.room].level == MATRONS_DEN),
            "seed {seed}: 0x85 must have no warp tiles"
        );

        // 0x86 Forgotten Sands: object 0x192 (waypoint) absent, Uber Duriel (0x2c4) spawned.
        assert!(
            !world.objects.iter().any(|o| world.rooms[o.room].level == FORGOTTEN_SANDS && o.class == 0x192),
            "seed {seed}: 0x86 must exclude preset object 0x192"
        );
        assert!(
            mons_by_level.get(&FORGOTTEN_SANDS).is_some_and(|m| m.contains(&UBER_DURIEL)),
            "seed {seed}: 0x86 must spawn Uber Duriel (0x2c4), got {:?}",
            mons_by_level.get(&FORGOTTEN_SANDS)
        );

        // 0x87 Furnace of Pain: object 0x18d absent, Uber Izual (0x2c2) spawned.
        assert!(
            !world.objects.iter().any(|o| world.rooms[o.room].level == FURNACE_OF_PAIN && o.class == 0x18d),
            "seed {seed}: 0x87 must exclude preset object 0x18d"
        );
        assert!(
            mons_by_level.get(&FURNACE_OF_PAIN).is_some_and(|m| m.contains(&UBER_IZUAL)),
            "seed {seed}: 0x87 must spawn Uber Izual (0x2c2), got {:?}",
            mons_by_level.get(&FURNACE_OF_PAIN)
        );

        // 0x88 Uber Tristram: objects 0x10c/0x1a/0x10d absent, DS1 preset monsters skipped,
        // and all 3 Uber bosses (0x2c0, 0x2c1, 0x2c5) spawned.
        assert!(
            !world.objects.iter().any(|o| {
                world.rooms[o.room].level == UBER_TRISTRAM && matches!(o.class, 0x10c | 0x1a | 0x10d)
            }),
            "seed {seed}: 0x88 must exclude preset objects 0x10c/0x1a/0x10d"
        );
        let ut_mons = mons_by_level.get(&UBER_TRISTRAM).cloned().unwrap_or_default();
        assert_eq!(
            ut_mons,
            [UBER_MEPHISTO, UBER_BAAL, UBER_DIABLO],
            "seed {seed}: 0x88 spawns only the 3 Uber bosses, in this order (DS1 preset monsters excluded)"
        );

        // Red portals from Harrogath: 3 non-repeating mini-Uber portals + 4th refusal,
        // plus Uber Tristram portal + 2nd refusal.
        let (town_room, town_at) = world.init_level(&mut map, HARROGATH, 0, PLAYER_SIZE).unwrap().unwrap();
        let mut opened_minis = BTreeSet::new();
        let mut cuber = Seed::from_initial(0x5EED_0000 + seed);
        for attempt in 0..3 {
            let at = [town_at[0] + attempt * 3, town_at[1]];
            let pair = world
                .open_pandemonium_portal(&mut map, town_room, at, 2, &mut cuber)
                .unwrap_or_else(|e| panic!("seed {seed} mini-uber portal {attempt}: {e}"));
            let (dest, town_p, dest_p, _) = pair.expect("mini-uber portal should open");
            assert!(MINI_UBER_LEVELS.contains(&dest), "unexpected mini-uber level {dest:#x}");
            assert!(opened_minis.insert(dest), "seed {seed}: repeated mini-uber level {dest:#x}");
            let tp = world.object(town_p).unwrap();
            let dp = world.object(dest_p).unwrap();
            assert_eq!((tp.class, tp.shrine, tp.pair), (RED_PORTAL, dest as u8, Some(dest_p)));
            assert_eq!((dp.class, dp.shrine, dp.pair), (RED_PORTAL, HARROGATH as u8, Some(town_p)));
            assert_eq!(world.rooms[dp.room].level, dest);
        }
        assert_eq!(opened_minis, MINI_UBER_LEVELS.into_iter().collect());
        let cuber_before = cuber.words();
        let fourth = world.open_pandemonium_portal(&mut map, town_room, town_at, 2, &mut cuber).unwrap();
        assert!(fourth.is_none(), "seed {seed}: 4th mini-uber portal must be refused");
        assert_eq!(cuber.words(), cuber_before, "seed {seed}: with all three open the refusal draws nothing");

        let finale = world
            .open_pandemonium_finale_portal(&mut map, town_room, [town_at[0], town_at[1] + 4], 2)
            .unwrap();
        let (ut_town_p, ut_dest_p, _) = finale.expect("Uber Tristram portal should open");
        let (ut_room, ut_pos) = {
            let tp = world.object(ut_town_p).unwrap();
            let dp = world.object(ut_dest_p).unwrap();
            assert_eq!((tp.class, tp.shrine, tp.pair), (RED_PORTAL, UBER_TRISTRAM as u8, Some(ut_dest_p)));
            assert_eq!((dp.class, dp.shrine, dp.pair), (RED_PORTAL, HARROGATH as u8, Some(ut_town_p)));
            assert_eq!(world.rooms[dp.room].level, UBER_TRISTRAM);
            (dp.room, dp.position)
        };
        let second_finale = world
            .open_pandemonium_finale_portal(&mut map, town_room, [town_at[0], town_at[1] + 6], 2)
            .unwrap();
        assert!(second_finale.is_none(), "seed {seed}: 2nd Uber Tristram portal must be refused");

        // Town portal scrolls fail inside Uber Tristram (0x88).
        let tp_cast = world.town_portal_scroll(&mut map, 0, 1, ut_room, ut_pos).unwrap();
        assert!(tp_cast.in_town, "seed {seed}: TP scroll must be refused inside 0x88");
        assert!(tp_cast.portals.is_none(), "seed {seed}: no blue portal inside 0x88");

        println!(
            "ubers world seed {seed}: rooms 0x85={}, 0x86={}, 0x87={}, 0x88={}; portals ok",
            rooms_by_level[&MATRONS_DEN],
            rooms_by_level[&FORGOTTEN_SANDS],
            rooms_by_level[&FURNACE_OF_PAIN],
            rooms_by_level[&UBER_TRISTRAM]
        );
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn cube_pandemonium_portals_hell_only_and_non_repeating() {
    let mut archives = installed();
    let (source, stage) = WorldSource::generate_act5(&mut archives, COMMITTED_MAP_SEED).unwrap();

    // 1. Normal and Nightmare: both recipes match and are refused with sound 0x15; the cube
    //    keeps its inputs; the key transmute has spent its draw of the cuber's seed.
    for difficulty in [0u8, 1] {
        let (mut world, mut area, mut game, _) =
            build_act5_world_area_game(&source, stage.clone(), &mut archives, difficulty);
        for (codes, kind) in [([b"pk1 ", b"pk2 ", b"pk3 "], 2u8), ([b"dhn ", b"bey ", b"mbr "], 3u8)] {
            for (x, code) in codes.into_iter().enumerate() {
                put_cube_item(&mut area, 0, code, x as i32, 0);
            }
            let cuber_after = after_transmute(&area.st.units[0].seed, kind);
            let sent_before = queued_bytes(&game.clients[0]).len();
            let mut spawns = Vec::new();
            let res = area
                .cube_transmute_with(&mut game, 0, &mut |kind, area, game| {
                    cube_portal_output(&mut world, area, game, 0, kind, &mut spawns)
                })
                .unwrap();
            assert!(res.recipe.is_some(), "difficulty {difficulty}: special output {kind} recipe matches");
            assert_eq!(res.special, vec![(kind, false)], "difficulty {difficulty}: special output {kind} refused");
            assert_eq!(area.st.loot.as_mut().unwrap().inventory(0).items.len(), 3, "inputs kept");
            assert!(refusal_sound_sent(&game.clients[0], sent_before), "difficulty {difficulty}: sound 0x15");
            assert_eq!(area.st.units[0].seed.words(), cuber_after, "difficulty {difficulty}: kind {kind} draws");
            assert!(spawns.is_empty());
            area.st.loot.as_mut().unwrap().inventory(0).items.clear();
        }
        assert_eq!((world.pandemonium_portals, world.uber_tristram_portal), ([false; 3], false));
    }

    // 1b. Hell outside Harrogath: refused the same way.
    {
        let (mut world, mut area, mut game, _) =
            build_act5_world_area_game(&source, stage.clone(), &mut archives, 2);
        let other = (0..world.rooms.len())
            .find(|&r| world.rooms[r].level != HARROGATH)
            .expect("Act V has rooms outside Harrogath");
        let global = (world.room_base + other) as u32;
        area.st.units[0].room = Some(global);
        game.clients[0].room = Some(global);
        for (codes, kind) in [([b"pk1 ", b"pk2 ", b"pk3 "], 2u8), ([b"dhn ", b"bey ", b"mbr "], 3u8)] {
            for (x, code) in codes.into_iter().enumerate() {
                put_cube_item(&mut area, 0, code, x as i32, 0);
            }
            let cuber_after = after_transmute(&area.st.units[0].seed, kind);
            let sent_before = queued_bytes(&game.clients[0]).len();
            let mut spawns = Vec::new();
            let res = area
                .cube_transmute_with(&mut game, 0, &mut |kind, area, game| {
                    cube_portal_output(&mut world, area, game, 0, kind, &mut spawns)
                })
                .unwrap();
            assert_eq!(res.special, vec![(kind, false)], "special output {kind} refused outside Harrogath");
            assert_eq!(area.st.loot.as_mut().unwrap().inventory(0).items.len(), 3, "inputs kept");
            assert!(refusal_sound_sent(&game.clients[0], sent_before), "outside Harrogath: sound 0x15");
            assert_eq!(area.st.units[0].seed.words(), cuber_after, "outside Harrogath: kind {kind} draws");
            area.st.loot.as_mut().unwrap().inventory(0).items.clear();
        }
    }

    // 2. Hell difficulty (difficulty == 2) in Harrogath:
    let (mut world, mut area, mut game, _town_room) =
        build_act5_world_area_game(&source, stage, &mut archives, 2);
    let base_pos = area.st.units[0].pos;
    let mut opened_dests = BTreeSet::new();
    let mut opened = [false; 3];

    for i in 0..3 {
        let expected = {
            let mut seed = area.st.units[0].seed.clone();
            crate::world::portal::pick_mini_uber(opened, seed.draw()).expect("a level is left")
        };
        area.st.units[0].pos = (base_pos.0 + i * 3, base_pos.1);
        put_cube_item(&mut area, 0, b"pk1 ", 0, 0);
        put_cube_item(&mut area, 0, b"pk2 ", 1, 0);
        put_cube_item(&mut area, 0, b"pk3 ", 2, 0);
        let mut spawns = Vec::new();
        let before = world.objects.len();
        let res = area
            .cube_transmute_with(&mut game, 0, &mut |kind, area, game| {
                cube_portal_output(&mut world, area, game, 0, kind, &mut spawns)
            })
            .unwrap();
        assert!(res.recipe.is_some(), "Keys transmute #{i} should match in Harrogath Hell");
        assert_eq!(res.special, vec![(2, true)], "Keys transmute #{i} special output");
        assert!(
            area.st.loot.as_mut().unwrap().inventory(0).items.is_empty(),
            "Keys transmute #{i} must consume inputs"
        );
        let new_town_portal = world.objects[before..]
            .iter()
            .find(|o| o.class == RED_PORTAL && world.rooms[o.room].level == HARROGATH)
            .expect("Harrogath red portal created");
        assert_eq!(i32::from(new_town_portal.shrine), MINI_UBER_LEVELS[expected], "Keys transmute #{i}: the cuber's draw picks the level");
        opened[expected] = true;
        assert!(opened_dests.insert(i32::from(new_town_portal.shrine)));
    }
    assert_eq!(opened_dests, MINI_UBER_LEVELS.into_iter().collect());

    // 4th Key transmute in the same game: refused, keys preserved in cube!
    put_cube_item(&mut area, 0, b"pk1 ", 0, 0);
    put_cube_item(&mut area, 0, b"pk2 ", 1, 0);
    put_cube_item(&mut area, 0, b"pk3 ", 2, 0);
    let mut spawns = Vec::new();
    let sent_before = queued_bytes(&game.clients[0]).len();
    let cuber_before = area.st.units[0].seed.words();
    let res4 = area
        .cube_transmute_with(&mut game, 0, &mut |kind, area, game| {
            cube_portal_output(&mut world, area, game, 0, kind, &mut spawns)
        })
        .unwrap();
    assert!(res4.recipe.is_some());
    assert_eq!(res4.special, vec![(2, false)], "4th Keys transmute must refuse");
    assert_eq!(
        area.st.loot.as_mut().unwrap().inventory(0).items.len(),
        3,
        "4th Keys transmute must preserve inputs"
    );
    assert!(refusal_sound_sent(&game.clients[0], sent_before), "4th Keys transmute: sound 0x15");
    assert_eq!(area.st.units[0].seed.words(), cuber_before, "4th Keys transmute: refused before the draw");
    area.st.loot.as_mut().unwrap().inventory(0).items.clear();

    // Organ transmute (kind == 3): opens Uber Tristram (0x88) portal.
    area.st.units[0].pos = (base_pos.0, base_pos.1 + 4);
    put_cube_item(&mut area, 0, b"dhn ", 0, 0);
    put_cube_item(&mut area, 0, b"bey ", 1, 0);
    put_cube_item(&mut area, 0, b"mbr ", 2, 0);
    let before = world.objects.len();
    let mut spawns = Vec::new();
    let res_ut = area
        .cube_transmute_with(&mut game, 0, &mut |kind, area, game| {
            cube_portal_output(&mut world, area, game, 0, kind, &mut spawns)
        })
        .unwrap();
    assert!(res_ut.recipe.is_some());
    assert_eq!(res_ut.special, vec![(3, true)]);
    assert!(area.st.loot.as_mut().unwrap().inventory(0).items.is_empty());
    assert!(
        world.objects[before..]
            .iter()
            .any(|o| o.class == RED_PORTAL && o.shrine == UBER_TRISTRAM as u8),
        "Uber Tristram red portal must be spawned"
    );

    // 2nd Organ transmute: refused, organs preserved.
    put_cube_item(&mut area, 0, b"dhn ", 0, 0);
    put_cube_item(&mut area, 0, b"bey ", 1, 0);
    put_cube_item(&mut area, 0, b"mbr ", 2, 0);
    let mut spawns = Vec::new();
    let sent_before = queued_bytes(&game.clients[0]).len();
    let res_ut2 = area
        .cube_transmute_with(&mut game, 0, &mut |kind, area, game| {
            cube_portal_output(&mut world, area, game, 0, kind, &mut spawns)
        })
        .unwrap();
    assert_eq!(res_ut2.special, vec![(3, false)]);
    assert_eq!(area.st.loot.as_mut().unwrap().inventory(0).items.len(), 3);
    assert!(refusal_sound_sent(&game.clients[0], sent_before), "2nd Organs transmute: sound 0x15");

    // Both recipes must dispatch without unsupported output events.
    assert!(
        !area.st.events.iter().any(|e| matches!(
            e,
            Event::Unported { what: "CubeSpecialOutputQuestUnused", .. }
        )),
        "kind 2 | 3 must not emit CubeSpecialOutputQuestUnused: {:?}",
        area.st.events
    );
}

fn spawn_uber_bosses(world: &mut World<'_>, area: &mut Area, game: &Game, town_room: usize) -> [u32; 3] {
    let start_pos = area.st.units[0].pos;
    // Register all six classes and give the three Tristram bosses their special death modifier.
    for class in [UBER_MEPHISTO, UBER_DIABLO, UBER_IZUAL, LILITH, UBER_DURIEL, UBER_BAAL] {
        if let Some(rules) = world.rules_for_new_class(class).unwrap() {
            area.add_class_if_missing(rules);
        }
    }
    let boss_specs: Vec<SpawnSpec> = [UBER_MEPHISTO, UBER_DIABLO, UBER_BAAL]
        .into_iter()
        .enumerate()
        .map(|(i, class)| SpawnSpec {
            guid: 500 + i as u32,
            x: start_pos.0 + i as i32,
            y: start_pos.1,
            seed: Seed::from_initial(0x55AA_0001 + i as u32).words(),
            room: town_room as u32,
            class: Some(class),
            creation_level: None,
        })
        .collect();
    area.add_spawns(game, &boss_specs, game.clients.len());
    let boss_traits: Vec<MonsterTraits> = boss_specs
        .iter()
        .map(|boss| MonsterTraits {
            guid: boss.guid,
            umods: vec![22],
            ..MonsterTraits::default()
        })
        .collect();
    area.apply_monster_traits(&boss_traits);
    area.with_ctx(|ctx| std::array::from_fn(|i| ctx.find_monster(boss_specs[i].guid).expect("spawned uber boss")))
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn uber_tristram_standards_count_dead_clients_but_exclude_departures() {
    use crate::monster::live::combat::pmode;

    let mut archives = installed();
    let (source, stage) = WorldSource::generate_act5(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let (mut world, mut area, mut game, town_room) =
        build_act5_world_area_game(&source, stage, &mut archives, 2);
    let (x, y) = area.st.units[0].pos;
    let allies = [(1, b"Stays"), (2, b"Exits")].map(|(client, name)| {
        game.clients.push(make_client(client as i32 + 1, client as u32 + 1, name, town_room, [x, y]));
        area.add_player(&game, &make_player_spec(client), &[])
    });
    let [mephisto, diablo, baal] = spawn_uber_bosses(&mut world, &mut area, &game, town_room);
    area.with_ctx(|ctx| ctx.kill_monster_by(mephisto, Some(0), false));
    area.with_ctx(|ctx| ctx.kill_monster_by(diablo, Some(0), false));

    // Both allies die, but only one leaves before the last kill.
    for id in allies {
        let ally = &mut area.st.units[id as usize];
        ally.mode = pmode::DEAD;
        ally.set(ustat::HITPOINTS, 0);
    }
    area.remove_player(2);
    area.with_ctx(|ctx| ctx.kill_monster_by(baal, Some(0), false));

    let loot = area.st.loot.as_ref().unwrap();
    let standard = loot.data.tables.class_from_code(u32::from_le_bytes(*b"std ")).unwrap();
    let count = loot.items.iter().filter(|g| g.item.class_id == standard).count();
    assert_eq!(count, 2, "one Standard for the killer and one for the dead ally who stayed");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn uber_tristram_death_loot_and_mini_uber_organ_drops() {
    let mut archives = installed();
    let (source, stage) = WorldSource::generate_act5(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let (mut world, mut area, mut game, town_room) =
        build_act5_world_area_game(&source, stage, &mut archives, 2);

    // A second client should produce a second Standard of Heroes.
    let start_pos = area.st.units[0].pos;
    game.clients.push(make_client(2, 2, b"UberAlly", town_room, [start_pos.0, start_pos.1]));
    area.add_player(&game, &make_player_spec(1), &[]);
    let boss_ids = spawn_uber_bosses(&mut world, &mut area, &game, town_room);

    let count_code = |area: &Area, code: &[u8; 4]| -> Vec<(i32, Vec<(u32, i32)>)> {
        let want = u32::from_le_bytes(*code);
        let loot = area.st.loot.as_ref().unwrap();
        loot.items
            .iter()
            .filter(|g| loot.data.tables.item(g.item.class_id).map(|r| r.code()) == Some(want))
            .map(|g| {
                let charged: Vec<(u32, i32)> = g
                    .item
                    .mods
                    .iter()
                    .flat_map(|l| l.stats.iter().copied())
                    .filter(|&(k, _)| k >> 16 == 204)
                    .collect();
                (g.item.quality, charged)
            })
            .collect()
    };

    // Kill Uber Mephisto (1st of 3): no Torch, no Standard.
    area.with_ctx(|ctx| ctx.kill_monster_by(boss_ids[0], Some(0), false));
    assert!(count_code(&area, b"cm2 ").is_empty(), "1st Uber boss must not drop Torch");
    assert!(count_code(&area, b"std ").is_empty(), "1st Uber boss must not drop Standard");

    // Kill Pandemonium Diablo (2nd of 3): still no Torch, no Standard.
    area.with_ctx(|ctx| ctx.kill_monster_by(boss_ids[1], Some(0), false));
    assert!(count_code(&area, b"cm2 ").is_empty(), "2nd Uber boss must not drop Torch");
    assert!(count_code(&area, b"std ").is_empty(), "2nd Uber boss must not drop Standard");

    // The last kill drops one recharged Torch and two Standards.
    area.with_ctx(|ctx| ctx.kill_monster_by(boss_ids[2], Some(0), false));
    let torches = count_code(&area, b"cm2 ");
    let standards = count_code(&area, b"std ");
    assert_eq!(torches.len(), 1, "3rd Uber boss must drop exactly 1 Hellfire Torch");
    assert_eq!(torches[0].0, quality::UNIQUE, "Hellfire Torch must be UNIQUE");
    assert!(
        !torches[0].1.is_empty(),
        "Hellfire Torch must have charged-skill stat (Hydra charges)"
    );
    for &(_, val) in &torches[0].1 {
        let cur = (val & 0xFF) as u32;
        let max = (val as u32) >> 8;
        assert!(max > 0 && cur == max, "ItemModeRechargeItem must refill charges: cur={cur} max={max}");
    }
    assert_eq!(standards.len(), 2, "3rd Uber boss must drop nClientsCount (2) Standards of Heroes");
    // Standards start at normal quality. The unique flag in Misc.txt upgrades them during item
    // creation.
    assert!(
        standards.iter().all(|&(q, _)| q == quality::UNIQUE),
        "Standards of Heroes upgrade to UNIQUE via Misc.txt unique=1, got {standards:?}"
    );

    // Verify Mini-Uber organ drops via installed MonStats + TreasureClassEx tables in Hell:
    //    Lilith (0x2c3) -> dhn (Diablo's Horn)
    //    Uber Duriel (0x2c4) -> bey (Baal's Eye)
    //    Uber Izual (0x2c2) -> mbr (Mephisto's Brain)
    let drop_game = DropGame {
        expansion: true,
        difficulty: 2,
        player_count: 1,
        party_in_level: 1,
        closed_non_ladder: false,
    };
    let killer = Killer {
        is_player: true,
        magic_find: 0,
        gold_bonus: 0,
        quest_record: None,
    };
    for (boss_class, expected_organ, label) in [
        (LILITH, *b"dhn ", "Lilith -> Diablo's Horn"),
        (UBER_DURIEL, *b"bey ", "Uber Duriel -> Baal's Eye"),
        (UBER_IZUAL, *b"mbr ", "Uber Izual -> Mephisto's Brain"),
    ] {
        let guid = 600 + boss_class as u32;
        area.add_spawns(
            &game,
            &[SpawnSpec {
                guid,
                x: start_pos.0,
                y: start_pos.1,
                seed: Seed::from_initial(0x9988_7700 + boss_class as u32).words(),
                room: town_room as u32,
                class: Some(boss_class),
                creation_level: None,
            }],
            2,
        );
        let uid = area.st.units.iter().position(|u| u.guid == guid).unwrap() as u32;
        let rules = area.st.class_rules(uid);
        let victim = Victim {
            class_id: boss_class,
            level: area.st.units[uid as usize].stat(ustat::LEVEL).max(110),
            pos: start_pos,
            room: Some(town_room as u32),
            monstats_flags: rules.class.flags,
            treasure: rules.class.treasure,
            tc_quest_id: rules.class.tc_quest_id,
            tc_quest_cp: rules.class.tc_quest_cp,
            kind: VictimKind::Normal,
            playercount: None,
            object: false,
        };
        let mut seed = Seed::from_initial(0x1357_2468 + boss_class as u32);
        let st = &mut area.st;
        let loot = st.loot.as_mut().unwrap();
        let created = loot.decide_drops(&mut st.map, &drop_game, &victim, Some(&killer), &mut seed);
        let codes: Vec<[u8; 4]> = created
            .iter()
            .filter_map(|&idx| {
                loot.data
                    .tables
                    .item(loot.items[idx].item.class_id)
                    .map(|r| r.code().to_le_bytes())
            })
            .collect();
        assert!(
            codes.contains(&expected_organ),
            "{label}: expected {:?} in Hell drop, got {:?}",
            String::from_utf8_lossy(&expected_organ),
            codes.iter().map(|c| String::from_utf8_lossy(c)).collect::<Vec<_>>()
        );
    }
    let _ = &mut world;
}
