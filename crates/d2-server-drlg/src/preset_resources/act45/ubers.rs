//! Pandemonium Event levels (`0x85..=0x88`) and their boss placements.
//!
//! - **Matron's Den** (`0x85`) uses the crypt maze without visibility links or
//!   warp tiles. Lilith (`0x2c3`) replaces preset object `0x18d`.
//! - **Forgotten Sands** (`0x86`) uses desert terrain, preset `0x18a` at (4, 4),
//!   secondary borders, Canyon fills and five shrines. Skip object `0x192`.
//!   Uber Duriel (`0x2c4`) replaces object number `(init_seed_low % 3) + 3`
//!   among the remaining objects and appears at that room's origin.
//! - **Furnace of Pain** (`0x87`) uses the Act V lava maze. Uber Izual (`0x2c2`)
//!   replaces preset object `0x18d`.
//! - **Uber Tristram** (`0x88`) skips DS1 monsters and objects `0x10c`, `0x1a`
//!   and `0x10d`. Uber Mephisto (`0x2c0`), Uber Baal (`0x2c5`) and Uber Diablo
//!   (`0x2c1`) appear at the position of `0x1a`.

use std::io;

use super::{FORGOTTEN_SANDS, FURNACE_OF_PAIN, MATRONS_DEN, UBER_TRISTRAM};
use crate::preset_resources::{
    DataSource,
    act1_town::moor_border::PrimaryBorder,
    maze::{MazeLevel, generate_indoor_level},
};

/// All four Pandemonium Event level IDs (`0x85..=0x88`).
pub const PANDEMONIUM_LEVELS: [i32; 4] = [
    MATRONS_DEN,
    FORGOTTEN_SANDS,
    FURNACE_OF_PAIN,
    UBER_TRISTRAM,
];

/// Mini-Uber portal destinations of the three-keys cube output (special output 2).
pub const MINI_UBER_LEVELS: [i32; 3] = [
    MATRONS_DEN,
    FORGOTTEN_SANDS,
    FURNACE_OF_PAIN,
];

/// Uber boss monster class IDs (`monstats.bin`).
pub const UBER_MEPHISTO: i32 = 0x2c0;
pub const UBER_DIABLO: i32 = 0x2c1;
pub const UBER_IZUAL: i32 = 0x2c2;
pub const LILITH: i32 = 0x2c3;
pub const UBER_DURIEL: i32 = 0x2c4;
pub const UBER_BAAL: i32 = 0x2c5;

/// Generate Matron's Den (`0x85`), Furnace of Pain (`0x87`), or Uber Tristram (`0x88`) via the
/// generic DRLG Type-1 maze / Type-2 preset generator.
#[allow(dead_code)]
pub(crate) fn generate_uber_indoor_level(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: usize,
    level_id: i32,
) -> io::Result<MazeLevel> {
    if !matches!(level_id, MATRONS_DEN | FURNACE_OF_PAIN | UBER_TRISTRAM) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("level {level_id:#x} is not an indoor Pandemonium level"),
        ));
    }
    generate_indoor_level(archives, map_seed, difficulty, level_id)
}

/// Generate Forgotten Sands (`0x86`) with the Act II desert terrain rules.
pub fn generate_forgotten_sands(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: u8,
) -> io::Result<PrimaryBorder> {
    PrimaryBorder::generate_forgotten_sands(archives, map_seed, difficulty)
}

#[cfg(test)]
mod tests {
    use std::{env, path::Path};

    use super::*;
    use crate::preset_resources::{DataSource, maze::tile_stage::maze_tile_stage};

    fn installed() -> DataSource {
        let dir = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
        DataSource::open_legacy(Path::new(&dir), true).unwrap()
    }

    #[test]
    #[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
    fn pandemonium_drlg_levels_generate_and_realize_across_seeds() {
        let mut archives = installed();
        for seed in 0..4_u32 {
            // 0x85 Matron's Den (Maze, LevelType 4 Crypt)
            let matron = generate_uber_indoor_level(&mut archives, seed, 0, MATRONS_DEN)
                .unwrap_or_else(|e| panic!("seed {seed} Matron's Den: {e}"));
            assert_eq!(matron.level_id, MATRONS_DEN);
            assert_eq!(matron.level_type, 4);
            assert!(!matron.rooms.is_empty(), "seed {seed} Matron's Den rooms");
            let matron_stage = maze_tile_stage(&matron, &mut archives)
                .unwrap_or_else(|e| panic!("seed {seed} Matron's Den stage: {e}"));
            assert_eq!(matron_stage.rooms.len(), matron.rooms.len());
            // Matron's Den skips warp tile setup.
            assert!(
                matron_stage.rooms.iter().all(|r| !r.warp_flag && r.units.iter().all(|u| u[0] != 5)),
                "seed {seed} Matron's Den must not generate warp tiles"
            );

            // 0x86 Forgotten Sands (Outdoor forced to Act II Desert)
            let sands = generate_forgotten_sands(&mut archives, seed, 0)
                .unwrap_or_else(|e| panic!("seed {seed} Forgotten Sands: {e}"));
            assert!(sands.desert(), "seed {seed} Forgotten Sands must use Act II Desert rules");
            let sands_rooms = sands
                .plan_rooms(&mut archives)
                .unwrap_or_else(|e| panic!("seed {seed} Forgotten Sands plan_rooms: {e}"));
            assert!(!sands_rooms.plan.rooms.is_empty(), "seed {seed} Forgotten Sands rooms");
            let sands_stage = sands
                .room_tile_stage(&sands_rooms, &mut archives)
                .unwrap_or_else(|e| panic!("seed {seed} Forgotten Sands stage: {e}"));
            assert_eq!(sands_stage.rooms.len(), sands_rooms.plan.rooms.len());

            // 0x87 Furnace of Pain (Maze, LevelType 0x23 Act V Lava)
            let furnace = generate_uber_indoor_level(&mut archives, seed, 0, FURNACE_OF_PAIN)
                .unwrap_or_else(|e| panic!("seed {seed} Furnace of Pain: {e}"));
            assert_eq!(furnace.level_id, FURNACE_OF_PAIN);
            assert!(!furnace.rooms.is_empty(), "seed {seed} Furnace of Pain rooms");
            let furnace_stage = maze_tile_stage(&furnace, &mut archives)
                .unwrap_or_else(|e| panic!("seed {seed} Furnace of Pain stage: {e}"));
            assert_eq!(furnace_stage.rooms.len(), furnace.rooms.len());

            // 0x88 Uber Tristram (Preset Tristram, DrlgType 2)
            let tristram = generate_uber_indoor_level(&mut archives, seed, 0, UBER_TRISTRAM)
                .unwrap_or_else(|e| panic!("seed {seed} Uber Tristram: {e}"));
            assert_eq!(tristram.level_id, UBER_TRISTRAM);
            assert!(!tristram.rooms.is_empty(), "seed {seed} Uber Tristram rooms");
            let tristram_stage = maze_tile_stage(&tristram, &mut archives)
                .unwrap_or_else(|e| panic!("seed {seed} Uber Tristram stage: {e}"));
            assert_eq!(tristram_stage.rooms.len(), tristram.rooms.len());

            println!(
                "ubers drlg seed {seed}: 0x85={} rooms, 0x86={} rooms, 0x87={} rooms, 0x88={} rooms (spawn_points={})",
                matron.rooms.len(),
                sands_rooms.plan.rooms.len(),
                furnace.rooms.len(),
                tristram.rooms.len(),
                tristram.spawn_points.len()
            );
        }
    }
}
