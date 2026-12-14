//! Act I wilderness population across four batches of room columns and a final empty pass. Each
//! case fixes the level, map seed and one of two sets of starting seeds and GUIDs. Split columns by
//! origin x as evenly as possible, giving earlier batches any remainder. Keep rooms in stage order
//! and use the last room in each batch as the client room.
//!
//! Each batch extends the [room population
//! checks](crate::preset_resources::act1_town::moor_border::room_population_tests) with the item
//! GUID counter, gold pile count and gold digest. Population includes presets, shrines, chests,
//! unique packs, minions and wandering monsters. Equipment consumes item IDs and game draws
//! without adding ground items.

use crate::data_source::DataSource;
use crate::preset_resources::act1_town::moor_border::{
    PrimaryBorder,
    fill_tests::installed,
    room_population::{MONSTER, MoorPopulation, PopulationStart, PopulationTables, SpawnSource},
    room_tiles::MoorTileStage,
};
use crate::seed::Seed;
use crate::world::free_coords::{EXPFIELD_MEMBER, ExpField};

fn fnv1a(words: &[u32]) -> u64 {
    words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

struct PopBatch {
    units: usize,
    digest: u64,
    act: u64,
    rooms: u64,
    game_seed: (u32, u32),
    control: (u32, u32),
    /// Monster, object, warp tile and item GUID counters.
    guids: [i32; 4],
    /// Gold piles of the batch: count and digest over GUID, room, position, unit seed,
    /// item seed, item level and gold.
    gold: (usize, u64),
    foreign: u32,
    region: [i32; 3],
    fields: u64,
    region_seed: (u32, u32),
}

struct PopCase {
    level: i32,
    seed: u32,
    start: usize,
    batches: [PopBatch; 5],
    kinds: &'static [((i32, i32), usize)],
}

include!("level_population_vectors.rs");

fn starts() -> [PopulationStart; 2] {
    [
        PopulationStart {
            game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
            region_seed: 0x13579bdf,
            control_draw: 0x0badf00d,
            guids: [41, 17, 3],
        },
        PopulationStart {
            game_seed: Seed::from_words(0x7f4a7c15, 0x1b873593),
            region_seed: 0x2468ace0,
            control_draw: 0x31415926,
            guids: [0, 0, 0],
        },
    ]
}

fn level_stage(data: &mut DataSource, seed: u32, level: i32) -> MoorTileStage {
    let (mut border, _) = PrimaryBorder::generate_level(data, seed, 0, level).unwrap();
    border.link_outdoor_room_exits().unwrap();
    border.spawn_level_presets(data).unwrap();
    let rooms = border.plan_rooms(data).unwrap();
    border.room_tile_stage(&rooms, data).unwrap()
}

/// Room columns by origin x in four runs, then an empty pass: (rooms, client room) per batch.
fn schedule(stage: &MoorTileStage) -> Vec<(Vec<usize>, usize)> {
    let mut xs: Vec<i32> = stage.rooms.iter().map(|room| room.origin[0]).collect();
    xs.sort_unstable();
    xs.dedup();
    let n = xs.len();
    let mut out: Vec<(Vec<usize>, usize)> = Vec::new();
    let mut cut = 0;
    for k in 0..4 {
        let next = cut + n / 4 + usize::from(k < n % 4);
        let columns = &xs[cut..next];
        let rooms: Vec<usize> = stage
            .rooms
            .iter()
            .enumerate()
            .filter(|(_, room)| columns.contains(&room.origin[0]))
            .map(|(i, _)| i)
            .collect();
        let client = rooms
            .last()
            .copied()
            .unwrap_or_else(|| out.last().expect("a first batch with rooms").1);
        out.push((rooms, client));
        cut = next;
    }
    let client = out[3].1;
    out.push((Vec::new(), client));
    out
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn burial_grounds_bow_precedes_the_party_roll_and_first_follower() {
    let mut data = installed();
    let tables = PopulationTables::read(&mut data).unwrap();
    let stage = level_stage(&mut data, 0, 0x11);
    let batches = schedule(&stage);
    let mut game = MoorPopulation::new(stage, &tables, starts()[0].clone()).unwrap();
    for (rooms, client) in batches.into_iter().take(2) {
        for room in rooms {
            game.activate(room).unwrap();
        }
        game.set_clients(&[client]);
        game.init_new_rooms().unwrap();
    }

    let index = game.units.iter().position(|u| u.kind == MONSTER && u.class == 267).unwrap();
    let raven = &game.units[index];
    let equipment = raven.monster.as_ref().unwrap().creation_level.equipment;
    let bow = equipment.item.unwrap();
    assert_eq!(bow.request.code.to_le_bytes(), *b"sbw ");
    assert_eq!((game.item_guid, bow.guid), (1, 1));
    assert!(game.placeholder_gold.is_empty());

    // The single slot still advances Blood Raven's seed before she rolls 5 to 9 followers.
    assert_eq!(equipment.draws, 1);
    assert_eq!(raven.seed.low(), 0xde60_fa59);
    let followers = &game.units[index + 1..];
    let party = followers.iter().take_while(|u| {
        u.class == 6 && u.monster.as_ref().is_some_and(|m| m.source == SpawnSource::Minion)
    });
    assert_eq!(party.count(), 7);
    // The bow's two seeds and the first follower's seed come from successive game draws.
    assert_eq!((bow.init_seed, bow.mod_seed), (0xc624_5f28, 0x7e84_8a3d));
    assert_eq!(followers[0].initial_seed.low(), 0x6993_7086);
}

/// Collect mismatches across all combinations of level, seed and starting state.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act1_level_population_matches_expected_layout() {
    let mut data = installed();
    let tables = PopulationTables::read(&mut data).unwrap();
    let field = ExpField::parse(
        &data
            .read(EXPFIELD_MEMBER)
            .unwrap()
            .expect("expfield.d2")
            .bytes,
    )
    .unwrap();
    let mut fails = Vec::new();
    for case in POP_CASES {
        let name = format!(
            "level {:#x} seed {} start {}",
            case.level, case.seed, case.start
        );
        let stage = level_stage(&mut data, case.seed, case.level);
        let batches = schedule(&stage);
        let mut game = match MoorPopulation::new(stage, &tables, starts()[case.start].clone()) {
            Ok(game) => game,
            Err(error) => {
                fails.push(format!("{name}: {error}"));
                continue;
            }
        };
        game.field = Some((&field).into());
        let mut failed = false;
        for (k, ((rooms, client), want)) in batches.iter().zip(&case.batches).enumerate() {
            let first = game.units.len();
            let first_gold = game.placeholder_gold.len();
            let step = rooms
                .iter()
                .try_for_each(|&room| game.activate(room))
                .and_then(|()| {
                    game.set_clients(&[*client]);
                    game.init_new_rooms()
                });
            if let Err(error) = step {
                fails.push(format!("{name} batch {k}: {error}"));
                failed = true;
                break;
            }
            let words: Vec<u32> = game.units[first..]
                .iter()
                .flat_map(|unit| unit.words())
                .collect();
            let act: Vec<u32> = game.act.iter().map(|&room| room as u32).collect();
            let mut rooms_words = Vec::new();
            for &room in &game.act {
                let active = game.stage.rooms[room].active.as_ref().unwrap();
                let cells: Vec<u32> = active.cells.iter().map(|&cell| u32::from(cell)).collect();
                let collision = fnv1a(&cells);
                let (lo, hi) = active.seed.words();
                rooms_words.extend([
                    room as u32,
                    lo,
                    hi,
                    (collision >> 32) as u32,
                    collision as u32,
                ]);
            }
            let gold: Vec<u32> = game.placeholder_gold[first_gold..]
                .iter()
                .flat_map(|pile| {
                    [
                        pile.guid as u32,
                        pile.room as u32,
                        pile.position[0] as u32,
                        pile.position[1] as u32,
                        pile.seed.0,
                        pile.seed.1,
                        pile.item_seed.0,
                        pile.item_seed.1,
                        pile.item_level as u32,
                        pile.gold as u32,
                    ]
                })
                .collect();
            let guids = [game.guids[0], game.guids[1], game.guids[2], game.item_guid];
            let region = &game.wild[0].region;
            let fields: Vec<u32> = region
                .fields
                .iter()
                .flat_map(|field| {
                    [field.class as u32, field.packs as u32]
                        .into_iter()
                        .chain(field.components.iter().flatten().map(|&v| v as u32))
                })
                .collect();
            let got = [
                (game.units.len() - first) as u64,
                fnv1a(&words),
                fnv1a(&act),
                fnv1a(&rooms_words),
                u64::from(game.game_seed.words().0) << 32 | u64::from(game.game_seed.words().1),
                u64::from(game.control.words().0) << 32 | u64::from(game.control.words().1),
                fnv1a(&guids.map(|g| g as u32)),
                (game.placeholder_gold.len() - first_gold) as u64,
                fnv1a(&gold),
                u64::from(game.foreign_probes),
                fnv1a(
                    &[
                        region.rooms_count,
                        region.rooms_with_monsters,
                        region.spawn_count,
                    ]
                    .map(|v| v as u32),
                ),
                fnv1a(&fields),
                u64::from(region.seed.words().0) << 32 | u64::from(region.seed.words().1),
            ];
            let expected = [
                want.units as u64,
                want.digest,
                want.act,
                want.rooms,
                u64::from(want.game_seed.0) << 32 | u64::from(want.game_seed.1),
                u64::from(want.control.0) << 32 | u64::from(want.control.1),
                fnv1a(&want.guids.map(|g| g as u32)),
                want.gold.0 as u64,
                want.gold.1,
                u64::from(want.foreign),
                fnv1a(&want.region.map(|v| v as u32)),
                want.fields,
                u64::from(want.region_seed.0) << 32 | u64::from(want.region_seed.1),
            ];
            const NAMES: [&str; 13] = [
                "units",
                "unit digest",
                "act list",
                "room seeds and collision",
                "game seed",
                "object control seed",
                "GUIDs",
                "gold piles",
                "gold digest",
                "foreign probes",
                "region counters",
                "region fields",
                "region seed",
            ];
            let wrong: Vec<String> = NAMES
                .iter()
                .zip(got.iter().zip(&expected))
                .filter(|(_, (g, e))| g != e)
                .map(|(n, (g, e))| format!("{n} {g:#x} want {e:#x}"))
                .collect();
            if !wrong.is_empty() {
                let fields: Vec<(i32, i32)> =
                    region.fields.iter().map(|f| (f.class, f.packs)).collect();
                fails.push(format!(
                    "{name} batch {k}: {wrong:?} (guids {:?} want {:?}, region {:?} want {:?}, fields {fields:?})",
                    guids,
                    want.guids,
                    [region.rooms_count, region.rooms_with_monsters, region.spawn_count],
                    want.region
                ));
                let units: Vec<(i32, i32, [i32; 2], usize, i32)> = game.units[first..]
                    .iter()
                    .map(|u| (u.kind, u.class, u.position, u.room, u.guid))
                    .collect();
                let coords: Vec<(usize, Vec<(i32, [i32; 4])>)> = rooms
                    .iter()
                    .map(|&room| {
                        (
                            room,
                            game.live_coords(room)
                                .map(|c| c.entries)
                                .unwrap_or_default(),
                        )
                    })
                    .collect();
                fails.push(format!(
                    "{name} batch {k} detail: units {units:?} rooms {coords:?}"
                ));
                failed = true;
                break;
            }
        }
        if failed {
            continue;
        }
        let mut observed: Vec<((i32, i32), usize)> = Vec::new();
        for unit in &game.units {
            match observed
                .iter_mut()
                .find(|(key, _)| *key == (unit.kind, unit.class))
            {
                Some((_, count)) => *count += 1,
                None => observed.push(((unit.kind, unit.class), 1)),
            }
        }
        observed.sort_unstable();
        if observed != case.kinds {
            fails.push(format!(
                "{name}: unit kinds {observed:?} want {:?}",
                case.kinds
            ));
        } else {
            println!("{name}: {} units match", game.units.len());
        }
    }
    println!(
        "{} of {} cases match",
        POP_CASES.len() - fails.len(),
        POP_CASES.len()
    );
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Each batch creates ground items with the new-item flag cleared. Their GUIDs, cells, seed low
/// words, levels and gold amounts must reproduce the batch digest. Gold amounts use the unit seed
/// and leave the loot stream untouched.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act1_level_population_gold_becomes_the_expected_ground_items() {
    use crate::item::generate::{flag, mode, stat};
    use crate::item::ground::{Loot, LootData};
    let mut data = installed();
    let tables = PopulationTables::read(&mut data).unwrap();
    let field = ExpField::parse(&data.read(EXPFIELD_MEMBER).unwrap().expect("expfield.d2").bytes).unwrap();
    let path = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    let mut item_data = crate::data_source::DataSource::open_legacy(&path, true).unwrap();
    let loot_data = std::sync::Arc::new(LootData::load(&mut item_data).unwrap());
    let mut fails = Vec::new();
    let mut piles = 0usize;
    for case in POP_CASES {
        let name = format!("level {:#x} seed {} start {}", case.level, case.seed, case.start);
        let stage = level_stage(&mut data, case.seed, case.level);
        let batches = schedule(&stage);
        let Ok(mut game) = MoorPopulation::new(stage, &tables, starts()[case.start].clone()) else { continue };
        game.field = Some((&field).into());
        let mut loot = Loot::new(std::sync::Arc::clone(&loot_data), 1);
        let rng = format!("{:?}", loot.rng);
        for (k, ((rooms, client), want)) in batches.iter().zip(&case.batches).enumerate() {
            let step = rooms.iter().try_for_each(|&room| game.activate(room)).and_then(|()| {
                game.set_clients(&[*client]);
                game.init_new_rooms()
            });
            if step.is_err() {
                break;
            }
            let batch = std::mem::take(&mut game.placeholder_gold);
            let mut words = Vec::new();
            for pile in &batch {
                let Some(guid) = loot.adopt_placeholder_gold(pile, pile.room as u32, crate::unit_guids::next_room_link(), true, 0) else {
                    fails.push(format!("{name} batch {k}: pile {} not created", pile.guid));
                    continue;
                };
                let item = &loot.items[loot.find(guid).unwrap()].item;
                if item.flags & flag::NEW != 0 || item.mode != mode::GROUND || item.quality != 2 {
                    fails.push(format!("{name} batch {k}: pile {guid} flags {:#x} mode {} quality {}", item.flags, item.mode, item.quality));
                }
                if !(pile.item_level..6 * pile.item_level).contains(&item.stat(stat::GOLD)) {
                    fails.push(format!("{name} batch {k}: pile {guid} gold {} level {}", item.stat(stat::GOLD), pile.item_level));
                }
                words.extend([
                    item.guid,
                    pile.room as u32,
                    item.pos.0 as u32,
                    item.pos.1 as u32,
                    item.init_seed,
                    pile.seed.1,
                    item.mod_seed,
                    pile.item_seed.1,
                    item.item_level as u32,
                    item.stat(stat::GOLD) as u32,
                ]);
            }
            piles += batch.len();
            if (batch.len(), fnv1a(&words)) != (want.gold.0, want.gold.1) {
                fails.push(format!("{name} batch {k}: items {} digest {:#x} want {} {:#x}", batch.len(), fnv1a(&words), want.gold.0, want.gold.1));
            }
        }
        if format!("{:?}", loot.rng) != rng {
            fails.push(format!("{name}: the loot stream drew"));
        }
    }
    assert!(piles > 600, "{piles} piles");
    assert!(fails.is_empty(), "{} failures: {fails:#?}", fails.len());
}
