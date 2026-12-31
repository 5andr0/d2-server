//! Layout, town and preset tests for the Secret Cow Level (`0x27`), Act IV
//! (`0x67..=0x6c`) and Act V (`0x6d..=0x70`, `0x75`, `0x78`, `0x79`).

use super::{
    act4::{Act4Placement, generate_act4_outdoor},
    act5::{Act5Placement, generate_act5_outdoor},
    cow::generate_cow_level,
    vectors::{ACT4_VECTORS, ACT5_VECTORS, COW_VECTORS, OutdoorVector, ROF_VECTORS},
    read_level_defs,
    rof::generate_river_of_flame_plan,
};
use crate::preset_resources::{
    DataSource,
    act1_town::moor_border::PrimaryBorder,
    room_graph::{
        DestinationLoader, LogicalLevel, LogicalRoom, RoomId, VisSlotResult, resolve_open_border_vis,
    },
};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn installed() -> DataSource {
    let dir = std::env::var_os("D2_SERVER_TEST_DATA")
        .expect("set D2_SERVER_TEST_DATA to the Diablo II data directory");
    DataSource::open_legacy(std::path::Path::new(&dir), true).expect("open installed Diablo II archives")
}

fn fnv_u32s(vals: &[u32]) -> u64 {
    let mut h = FNV_OFFSET;
    for &v in vals {
        for b in v.to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(FNV_PRIME);
        }
    }
    h
}

fn fnv_writes(writes: &[[u32; 4]]) -> u64 {
    let mut h = FNV_OFFSET;
    for w in writes {
        for &v in w {
            for b in (v as i32).to_le_bytes() {
                h = (h ^ u64::from(b)).wrapping_mul(FNV_PRIME);
            }
        }
    }
    h
}

fn fnv_rof_rooms(rooms: &[super::rof::RiverOfFlameRoom]) -> u64 {
    let mut h = FNV_OFFSET;
    for rm in rooms {
        for v in [rm.origin[0], rm.origin[1], rm.preset as i32, i32::from(rm.committed_slot)] {
            for b in v.to_le_bytes() {
                h = (h ^ u64::from(b)).wrapping_mul(FNV_PRIME);
            }
        }
    }
    h
}

fn check_outdoor(label: &str, border: &PrimaryBorder, case: &OutdoorVector, failures: &mut Vec<String>) {
    let mut check = |what: &str, ok: bool, detail: String| {
        if !ok {
            failures.push(format!("{label}: {what}: {detail}"));
        }
    };
    let (origin, size) = border.level_rect();
    check("origin", origin == case.origin, format!("got {origin:?} != {:?}", case.origin));
    check("size", size == case.size, format!("got {size:?} != {:?}", case.size));
    check("flags", border.wilderness_flags() == case.flags, format!("got {:#x} != {:#x}", border.wilderness_flags(), case.flags));
    check("seed_words", border.level_seed().words() == (case.seed_words[0], case.seed_words[1]), format!("got {:x?} != {:x?}", border.level_seed().words(), case.seed_words));
    let ph = fnv_u32s(border.preset());
    let oh = fnv_u32s(border.outdoor());
    let lh = fnv_u32s(border.link());
    let wh = fnv_writes(border.writes());
    check("preset_hash", ph == case.preset_hash, format!("got {ph:#018x} != {:#018x}", case.preset_hash));
    check("outdoor_hash", oh == case.outdoor_hash, format!("got {oh:#018x} != {:#018x}", case.outdoor_hash));
    check("link_hash", lh == case.link_hash, format!("got {lh:#018x} != {:#018x}", case.link_hash));
    check("writes_hash", wh == case.writes_hash, format!("got {wh:#018x} != {:#018x}", case.writes_hash));
    check("write_count", border.writes().len() == case.write_count, format!("got {} != {}", border.writes().len(), case.write_count));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn cow_act4_rof_act5_match_expected_layouts() {
    let mut archives = installed();
    let mut failures = Vec::new();

    // 1. Secret Cow Level (0x27)
    for case in COW_VECTORS {
        let label = format!("cow seed {}", case.seed);
        match generate_cow_level(&mut archives, case.seed, 0) {
            Ok(border) => check_outdoor(&label, &border, case, &mut failures),
            Err(e) => failures.push(format!("{label}: {e}")),
        }
    }

    // 2. Act IV outdoor levels (0x68, 0x69, 0x6a, 0x6c) across all 17 layout classes
    for case in ACT4_VECTORS {
        let label = format!("act4 {:#x} seed {}", case.level, case.seed);
        match generate_act4_outdoor(&mut archives, case.seed, 0, case.level) {
            Ok((border, _)) => check_outdoor(&label, &border, case, &mut failures),
            Err(e) => failures.push(format!("{label}: {e}")),
        }
    }

    // 3. River of Flame (0x6b) maze across 8 seeds
    for case in ROF_VECTORS {
        let label = format!("rof 0x6b seed {}", case.seed);
        match generate_river_of_flame_plan(&mut archives, case.seed, 0) {
            Ok(plan) => {
                if plan.origin != case.origin || plan.size != case.size {
                    failures.push(format!("{label}: rect ({:?},{:?}) != ({:?},{:?})", plan.origin, plan.size, case.origin, case.size));
                }
                if plan.rooms.len() != case.room_count {
                    failures.push(format!("{label}: rooms {} != {}", plan.rooms.len(), case.room_count));
                }
                if plan.post_init_seed.words() != (case.seed_words[0], case.seed_words[1]) {
                    failures.push(format!("{label}: seed {:x?} != {:x?}", plan.post_init_seed.words(), case.seed_words));
                }
                let rh = fnv_rof_rooms(&plan.rooms);
                if rh != case.rooms_hash {
                    failures.push(format!("{label}: rooms_hash {rh:#018x} != {:#018x}", case.rooms_hash));
                }
            }
            Err(e) => failures.push(format!("{label}: {e}")),
        }
    }

    // 4. Act V outdoor levels (0x6e, 0x6f, 0x70, 0x75) across all 4 orientation classes
    for case in ACT5_VECTORS {
        let label = format!("act5 {:#x} seed {}", case.level, case.seed);
        match generate_act5_outdoor(&mut archives, case.seed, 0, case.level) {
            Ok((border, _)) => check_outdoor(&label, &border, case, &mut failures),
            Err(e) => failures.push(format!("{label}: {e}")),
        }
    }

    // 5. Act IV Pandemonium Fortress (0x67) & Act V Harrogath (0x6d) town preset plans
    let rows = read_level_defs(&mut archives).expect("read leveldefs");
    for seed in [0u32, 3, 7] {
        let a4 = Act4Placement::place(&rows, 0, seed).expect("act4 place");
        let fort = a4.plan_pandemonium_fortress(&mut archives).expect("plan Pandemonium Fortress");
        assert!(!fort.plan.rooms.is_empty(), "Fortress rooms empty for seed {seed}");
        let a5 = Act5Placement::place(&rows, 0, seed).expect("act5 place");
        let harr = a5.plan_harrogath(&mut archives).expect("plan Harrogath");
        assert!(!harr.plan.rooms.is_empty(), "Harrogath rooms empty for seed {seed}");
    }

    assert!(
        failures.is_empty(),
        "{} generation mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// In the City of the Damned, a preset with both Scan and Pops disabled leaves
/// conditional units undecided until the first room loads its tiles. That room's
/// seed determines the selection for the entire preset. Each room receives only
/// the kept units inside it, and later activations draw nothing. Activate different
/// rooms first to check which seed controls the selection.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn city_of_the_damned_decides_unscanned_preset_units_on_the_first_activated_room() {
    use super::CITY_OF_THE_DAMNED;
    use crate::preset_resources::act1_town::moor_border::room_tiles::MoorTileStage;

    let mut archives = installed();
    let mut checked = 0;
    for word in [0x11_u32, 15, 21, 34, 37] {
        let (border, _) = generate_act4_outdoor(&mut archives, word, 0, CITY_OF_THE_DAMNED).unwrap();
        let rooms = border.plan_rooms(&mut archives).unwrap();
        let stage = border
            .room_tile_stage(&rooms, &mut archives)
            .unwrap_or_else(|error| panic!("map word {word:#x}: {error}"));
        let deferred: Vec<usize> = (0..stage.rooms.len()).filter(|&r| stage.deferred_preset(r).is_some()).collect();
        assert!(!deferred.is_empty(), "map word {word:#x}: no unscanned preset with conditional units");
        for &room in &deferred {
            assert!(stage.rooms[room].preset_units.is_empty(), "map word {word:#x} room {room}: units before activation");
        }
        // The world subtile units of every room of the preset after activating `first`.
        let decide = |first: usize| -> (MoorTileStage, Vec<[i32; 5]>, Vec<[i32; 5]>) {
            let mut stage = stage.clone();
            let view = stage.deferred_preset(first).unwrap();
            let members: Vec<usize> = deferred
                .iter()
                .copied()
                .filter(|&r| stage.deferred_preset(r).is_some_and(|other| other.map == view.map))
                .collect();
            let mut seed = view.alloc_seed.clone();
            let mut expected: Vec<[i32; 5]> = view
                .units
                .iter()
                .zip(&view.rules)
                .filter(|(_, rule)| rule.is_none_or(|rule| rule.accepts_low(seed.draw())))
                .map(|(unit, _)| {
                    let [x, y] = [view.map_subtile[0] + unit.position[0], view.map_subtile[1] + unit.position[1]];
                    [unit.kind, unit.class_id, unit.mode, x, y]
                })
                .collect();
            stage.activate(first).unwrap();
            let world = |stage: &MoorTileStage| {
                let mut units: Vec<[i32; 5]> = members
                    .iter()
                    .flat_map(|&r| {
                        let room = &stage.rooms[r];
                        room.preset_units
                            .iter()
                            .map(move |&[kind, class, mode, x, y]| [kind, class, mode, x + room.origin[0] * 5, y + room.origin[1] * 5])
                    })
                    .collect();
                units.sort_unstable();
                units
            };
            for &r in &members {
                assert!(stage.deferred_preset(r).is_none(), "map word {word:#x} room {r}: undecided after the first activation");
            }
            let placed = world(&stage);
            // A second room of the preset draws nothing and keeps its units.
            if let Some(&second) = members.iter().find(|&&r| r != first) {
                stage.activate(second).unwrap();
                assert_eq!(world(&stage), placed, "map word {word:#x}: the second room changed the preset's units");
            }
            expected.sort_unstable();
            (stage, placed, expected)
        };
        let first = deferred[0];
        let (_, placed, expected) = decide(first);
        assert_eq!(placed, expected, "map word {word:#x}: units decided on room {first}");
        let last = *deferred.last().unwrap();
        let (_, placed_last, expected_last) = decide(last);
        assert_eq!(placed_last, expected_last, "map word {word:#x}: units decided on room {last}");
        eprintln!(
            "map word {word:#x}: {} deferred rooms; room {first} keeps {} units, room {last} keeps {}",
            deferred.len(),
            placed.len(),
            placed_last.len()
        );
        checked += 1;
    }
    assert_eq!(checked, 5);
}

/// For map word 22, each River of Flame block draws its preliminary slot and any
/// initial file cycle choice before allocating rooms. The room at (1556, 1240)
/// therefore starts with seed 0x5afe6d01.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn river_of_flame_rooms_draw_their_seeds_after_the_block_file_selection() {
    let mut archives = installed();
    let (_, rooms, _) = super::rof::generate_river_of_flame_stage(&mut archives, 22, 0).unwrap();
    let room = rooms.plan.rooms.iter().find(|room| room.origin == [1556, 1240]).expect("room 1556,1240");
    assert_eq!(room.initial_seed, 0x5afe_6d01);
}

struct SingleLevel(LogicalLevel);

impl DestinationLoader for SingleLevel {
    fn load_or_generate(&mut self, level_id: i32) -> std::io::Result<Option<&LogicalLevel>> {
        Ok((level_id == self.0.id).then_some(&self.0))
    }
}

/// Every River of Flame room carries the open-border visibility bit of the Chaos Sanctuary slot,
/// and the open-border walk still links only a destination room next to the source room.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn river_of_flame_rooms_carry_the_open_border_vis_bit_and_link_only_adjacent_rooms() {
    let mut archives = installed();
    let rows = read_level_defs(&mut archives).unwrap();
    let (vis, warp) = super::level_def_vis_warp(&rows, super::RIVER_OF_FLAME).unwrap();
    let slot = vis.iter().zip(warp).position(|(&v, w)| v == super::CHAOS_SANCTUARY && w == -1).expect("open border slot");
    let bit = 0x10u32 << slot;
    let (_, rooms, _) = super::rof::generate_river_of_flame_stage(&mut archives, 22, 0).unwrap();
    let rooms = &rooms.plan.rooms;
    assert!(rooms.len() > 1);
    assert!(rooms.iter().all(|room| room.flags & bit != 0), "open-border bit {bit:#x} missing on a room");

    let source = &rooms[0];
    let source_room = LogicalRoom {
        id: RoomId { level: super::RIVER_OF_FLAME, room: 0 },
        origin: source.origin,
        size: source.size,
        flags: source.flags,
    };
    let near = LogicalRoom { id: RoomId { level: super::CHAOS_SANCTUARY, room: 0 }, origin: [source.origin[0], source.origin[1] - 8], size: [8, 8], flags: 0x10 };
    let far = LogicalRoom { id: RoomId { level: super::CHAOS_SANCTUARY, room: 1 }, origin: [source.origin[0], source.origin[1] - 200], size: [8, 8], flags: 0x10 };
    let mut destination_vis = [0; 8];
    destination_vis[0] = super::RIVER_OF_FLAME;
    let mut loader = SingleLevel(LogicalLevel { id: super::CHAOS_SANCTUARY, vis: destination_vis, rooms: vec![near, far] });
    let resolved = resolve_open_border_vis(&source_room, &[], &vis, &warp, &mut loader).unwrap();
    assert_eq!(resolved.near_rooms, vec![near.id]);
    assert_eq!(
        resolved.slots[slot],
        VisSlotResult::ResolvedMatches { destination: super::CHAOS_SANCTUARY, reciprocal_slot: 0, appended: vec![near.id] }
    );
}

/// Arreat Summit and Nihlathak's Temple have no open-border Vis slots, so the open-border flags
/// added to every preset room leave their rooms unchanged.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act5_preset_levels_have_no_open_border_vis_slots() {
    let mut archives = installed();
    let rows = read_level_defs(&mut archives).unwrap();
    for level in [super::ARREAT_SUMMIT, super::NIHILATHAKS_TEMPLE] {
        let (vis, warp) = super::level_def_vis_warp(&rows, level).unwrap();
        assert!(vis.iter().zip(warp).all(|(&v, w)| v == 0 || w != -1), "level {level:#x}: {vis:?} {warp:?}");
    }
}
