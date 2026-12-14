use std::{fmt::Write as _, path::PathBuf};

use d2_save::save_sections::SKILL_COUNT;
use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

pub fn write_archive(path: PathBuf, members: &[(&str, &[u8])]) {
    let mut archive = MpqArchive::create(path, CreateOptions::default()).unwrap();
    for &(name, bytes) in members {
        archive
            .add_file_from_bytes(name, bytes, AddFileOptions::default())
            .unwrap();
    }
}

pub(super) fn one_cell_ds1(floor: u32) -> Vec<u8> {
    // Version zero, stored dimensions zero, then wall/floor/orientation/tag/shadow.
    let mut file = vec![0; 32];
    file[16..20].copy_from_slice(&floor.to_le_bytes());
    file
}

fn fixture_dt1(tiles: &[(i32, u8, i32)]) -> Vec<u8> {
    let mut file = vec![0; 276 + tiles.len() * 96];
    file[0..4].copy_from_slice(&7_i32.to_le_bytes());
    file[4..8].copy_from_slice(&2_u32.to_le_bytes());
    file[268..272].copy_from_slice(&(tiles.len() as i32).to_le_bytes());
    file[272..276].copy_from_slice(&276_i32.to_le_bytes());
    for (record, &(main, top_left, rarity)) in file[276..].chunks_exact_mut(96).zip(tiles) {
        record[24..28].copy_from_slice(&main.to_le_bytes());
        record[0x20..0x24].copy_from_slice(&rarity.to_le_bytes());
        // DT1 collision rows are stored bottom first.
        record[0x28 + 20] = top_left;
    }
    file
}

pub(super) const DS1_NAME: &str = r"DATA\GLOBAL\TILES\generated\selected.ds1";
pub(super) const FIRST_TILE: &str = r"DATA\GLOBAL\TILES\generated\first.dt1";
pub(super) const SECOND_TILE: &str = r"DATA\GLOBAL\TILES\generated\second.dt1";
const SEEDED_CLEAR_DS1_NAME: &str = r"DATA\GLOBAL\TILES\generated\seeded-clear.ds1";
const SEEDED_BLOCKED_DS1_NAME: &str = r"DATA\GLOBAL\TILES\generated\seeded-blocked.ds1";
const WEIGHTED_DS1_NAME: &str = r"DATA\GLOBAL\TILES\generated\weighted-floor.ds1";

const DEFAULT_ITEM_STAT_COST: &[u8] =
    b"ID\tStat\tSave Bits\tCSvBits\tSend Bits\tSend Param Bits\tSigned\n172\talignment\t0\t0\t2\t0\t0\n";

/// Builds the small original room and class-0 admission archives.
pub fn authored_character_archives() -> tempfile::TempDir {
    authored_character_archives_with_loot(false)
}

/// Includes one authored compact misc item for the standalone loot fixture.
pub fn authored_character_archives_with_loot(include_loot: bool) -> tempfile::TempDir {
    if !include_loot {
        return authored_character_archives_with_strength(false);
    }
    authored_character_archives_with_loot_and_ds1(&one_cell_ds1(0x0050_0002))
}

pub fn authored_character_archives_with_loot_and_ds1(ds1: &[u8]) -> tempfile::TempDir {
    authored_archives(ds1, DEFAULT_ITEM_STAT_COST, true, PresetFixture::Explicit)
}

/// Includes the authored strength save width when the durable reward test requests it.
pub(crate) fn authored_character_archives_with_strength(
    include_strength: bool,
) -> tempfile::TempDir {
    let ds1 = one_cell_ds1(0x0050_0002);
    if !include_strength {
        return authored_character_archives_with_ds1(&ds1);
    }
    let item_stat_cost = concat!(
        "ID\tStat\tSave Bits\tCSvBits\tSend Bits\tSend Param Bits\tSigned\tCSvParam\n",
        "172\talignment\t0\t0\t2\t0\t0\t0\n",
        "0\tstrength\t0\t10\t0\t0\t0\t0\n",
    );
    authored_archives(
        &ds1,
        item_stat_cost.as_bytes(),
        false,
        PresetFixture::Explicit,
    )
}

pub fn authored_character_archives_with_ds1(ds1: &[u8]) -> tempfile::TempDir {
    authored_archives(ds1, DEFAULT_ITEM_STAT_COST, false, PresetFixture::Explicit)
}

// Used by the counter_host target. Other test targets share this fixture module.
#[allow(dead_code)]
pub(crate) fn authored_character_archives_with_seeded_ds1(
    ds1: &[u8],
    clear_ds1: &[u8],
) -> tempfile::TempDir {
    authored_archives(
        ds1,
        DEFAULT_ITEM_STAT_COST,
        false,
        PresetFixture::Seeded(clear_ds1),
    )
}

pub fn authored_weighted_floor_archives(files: i32) -> tempfile::TempDir {
    // A v7 5x3 realized room has a 6x4 backing grid. All perimeter cells are zero.
    let mut floors = [0; 24];
    floors[7] = 0x0050_0002; // (1,1) uses the weighted pair.
    floors[8] = 0x0090_0002; // (2,1) uses one positive-weight descriptor.
    floors[9] = 0x0050_0002; // (3,1) uses the weighted pair again.
    let ds1: Vec<_> = [7_i32, 5, 3, 0, 0]
        .into_iter()
        .chain(floors)
        .chain([0; 24]) // Shadows.
        .chain([0]) // Object count.
        .flat_map(i32::to_le_bytes)
        .collect();
    authored_archives(
        &ds1,
        DEFAULT_ITEM_STAT_COST,
        false,
        PresetFixture::Weighted(files),
    )
}

enum PresetFixture<'a> {
    Explicit,
    Seeded(&'a [u8]),
    Weighted(i32),
}

fn authored_archives(
    ds1: &[u8],
    item_stat_cost: &[u8],
    include_loot: bool,
    preset: PresetFixture<'_>,
) -> tempfile::TempDir {
    let mut presets = vec![0; 4 + 3 * 432];
    presets[..4].copy_from_slice(&3_i32.to_le_bytes());
    presets[4..12].copy_from_slice(&[2, 0, 0, 0, 1, 0, 0, 0]);
    presets[436..444].copy_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0]);
    let target = &mut presets[868..];
    target[0x1ac..0x1b0].copy_from_slice(&0b1010_u32.to_le_bytes());
    let ds1_name = match &preset {
        PresetFixture::Explicit => {
            target[0x44] = b'0';
            let path = b"generated/selected.ds1";
            target[0x134..0x134 + path.len()].copy_from_slice(path);
            DS1_NAME
        }
        PresetFixture::Seeded(_) => {
            // The first LevelId match has Files=0. Physical Def 2 draws from slots 0..3.
            target[0x40..0x44].copy_from_slice(&3_i32.to_le_bytes());
            let clear = b"generated/seeded-clear.ds1";
            target[0x44..0x44 + clear.len()].copy_from_slice(clear);
            // Slot 1 is empty. Slot 2 is the patch-overlaid DS1.
            let blocked = b"generated/seeded-blocked.ds1";
            let slot2 = 0x44 + 2 * 0x3c;
            target[slot2..slot2 + blocked.len()].copy_from_slice(blocked);
            SEEDED_BLOCKED_DS1_NAME
        }
        PresetFixture::Weighted(files) => {
            // Def, KillEdge, SizeX, SizeY and Files. The other room gates are zero.
            for (offset, value) in [(0, 2), (0x18, 1), (0x28, 5), (0x2c, 3), (0x40, *files)] {
                target[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            let path = b"generated/weighted-floor.ds1";
            target[0x44..0x44 + path.len()].copy_from_slice(path);
            WEIGHTED_DS1_NAME
        }
    };

    let mut types = vec![0; 4 + 1928];
    types[..4].copy_from_slice(&1_i32.to_le_bytes());
    types[4] = b'0';
    for (slot, path) in [
        (1, b"generated/first.dt1".as_slice()),
        (3, b"generated/second.dt1".as_slice()),
    ] {
        let from = 4 + slot * 60;
        types[from..from + path.len()].copy_from_slice(path);
    }

    let mut levels = vec![0; 4 + 2 * 0x220];
    levels[..4].copy_from_slice(&2_u32.to_le_bytes());
    let town_record = 4 + 0x220;
    levels[town_record..town_record + 2].copy_from_slice(&1_u16.to_le_bytes());
    levels[town_record + 0xe4] = 0xff;
    let mut definitions = vec![0; 4 + 2 * 0x9c];
    definitions[..4].copy_from_slice(&2_u32.to_le_bytes());
    let town_kind = 4 + 0x9c + 0x30;
    definitions[town_kind..town_kind + 4].copy_from_slice(&2_u32.to_le_bytes());

    let mut skills = String::from("skill\tId\tcharclass\nAttack\t0\t\n");
    for id in 1..=SKILL_COUNT {
        writeln!(&mut skills, "SavedSkill{id}\t{id}\tama").unwrap();
    }
    let mut classes = String::from("class");
    for id in 1..=10 {
        write!(&mut classes, "\tSkill {id}").unwrap();
    }
    classes.push_str("\nAmazon\n");

    let (item_types, misc): (&[u8], &[u8]) = if include_loot {
        // Item::code_str removes save padding before the raw table lookup.
        (
            b"Code\tEquiv1\tEquiv2\tBeltable\nxqt\t\t\t1\n",
            b"code\ttype\ttype2\tcompactsave\tstackable\tquest\tquestdiffcheck\tinvwidth\tinvheight\tcomponent\nxqz\txqt\t\t1\t0\t0\t0\t1\t1\t16\n",
        )
    } else {
        (b"Code\n", b"code\ttype\n")
    };
    let directory = tempfile::tempdir().unwrap();
    let empty_dt1 = fixture_dt1(&[]);
    let first_dt1 = fixture_dt1(&[(4, 0, 0)]);
    let weighted = matches!(&preset, PresetFixture::Weighted(_));
    let second_dt1 = fixture_dt1(&[(9, 0, i32::from(weighted))]);
    let mut base_members: Vec<(&str, &[u8])> = vec![
        (r"data\global\excel\lvlprest.bin", &presets),
        (r"data\global\excel\lvltypes.bin", &types),
        (r"data\global\excel\levels.bin", &levels),
        (r"data\global\excel\leveldefs.bin", &definitions),
        (r"data\global\excel\skills.txt", skills.as_bytes()),
        (r"data\global\excel\charstats.txt", classes.as_bytes()),
        (
            r"data\global\excel\experience.txt",
            b"Level\tAmazon\nMaxLvl\t99\n",
        ),
        (r"data\global\excel\itemstatcost.txt", item_stat_cost),
        (r"data\global\excel\itemtypes.txt", item_types),
        (r"data\global\excel\weapons.txt", b"code\ttype\n"),
        (r"data\global\excel\armor.txt", b"code\ttype\n"),
        (r"data\global\excel\misc.txt", misc),
        (ds1_name, b"bad lower-priority DS1"),
        (FIRST_TILE, &first_dt1),
        (SECOND_TILE, &second_dt1),
        (r"DATA\GLOBAL\Tiles\Act1\Outdoors\Blank.dt1", &empty_dt1),
        (r"DATA\GLOBAL\Tiles\Act1\Barracks\InvisWal.dt1", &empty_dt1),
        (r"DATA\GLOBAL\Tiles\Act1\Barracks\Warp.dt1", &empty_dt1),
    ];
    if let PresetFixture::Seeded(clear_ds1) = preset {
        base_members.push((SEEDED_CLEAR_DS1_NAME, clear_ds1));
    }
    write_archive(directory.path().join("d2data.mpq"), &base_members);
    let patch_dt1 = if weighted {
        // Reverse physical index places the weight-2 blocker before the weight-1 clear record.
        fixture_dt1(&[(5, 0, 1), (5, 0x80, 2)])
    } else {
        fixture_dt1(&[(5, 0x80, 0), (7, 0, 0)])
    };
    write_archive(
        directory.path().join("Patch_D2.mpq"),
        &[(ds1_name, ds1), (FIRST_TILE, &patch_dt1)],
    );
    write_archive(directory.path().join("d2exp.mpq"), &[]);
    directory
}
