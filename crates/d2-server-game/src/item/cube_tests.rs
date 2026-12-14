//! Test transmutation against fixed recipes and installed data.

use std::env;
use std::fmt::Write as _;
use std::path::PathBuf;

use super::cube::{CUBEMAIN_MEMBER, parse_cubemain};
use super::ground::LootData;
use super::tables as tbl;

fn archives() -> Option<crate::data_source::DataSource> {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA")?);
    Some(crate::data_source::DataSource::open_legacy(&root, true).expect("open the installed archives"))
}

fn code(data: &LootData, class: u16) -> String {
    data.tables
        .item(i32::from(class))
        .map_or_else(|| format!("#{class}"), |r| String::from_utf8_lossy(&r.code_bytes()).trim_end().to_string())
}

/// Writes cubemain.bin and a decoded recipe listing to `D2_CUBE_DUMP`.
#[test]
#[ignore = "recipe dump: set D2_SERVER_TEST_DATA and D2_CUBE_DUMP"]
fn dump_cube_recipes() {
    let Some(dir) = env::var_os("D2_CUBE_DUMP") else { return };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut archives = archives().expect("D2_SERVER_TEST_DATA");
    let bytes = archives.read(CUBEMAIN_MEMBER).unwrap().unwrap().bytes;
    std::fs::write(dir.join("cubemain.bin"), &bytes).unwrap();
    // The item, type and stat rows the vectors depend on.
    for member in [tbl::WEAPONS_MEMBER, tbl::ARMOR_MEMBER, tbl::MISC_MEMBER, tbl::ITEMTYPES_MEMBER, tbl::ITEMSTATCOST_MEMBER] {
        let file = member.rsplit('\\').next().unwrap();
        std::fs::write(dir.join(file), archives.read(member).unwrap().unwrap().bytes).unwrap();
    }
    if let Ok(Some(txt)) = archives.read(r"data\global\excel\cubemain.txt") {
        std::fs::write(dir.join("cubemain.txt"), txt.bytes).unwrap();
    }
    let data = LootData::load(&mut archives).unwrap();
    let recipes = parse_cubemain(&bytes).unwrap();
    let mut out = String::new();
    for (i, r) in recipes.iter().enumerate() {
        let _ = write!(
            out,
            "{i:3} en={} lad={} diff={} cls={} op={} p={} v={} n={} ver={} |",
            r.enabled, r.ladder, r.min_diff, r.class, r.op, r.param, r.value, r.num_inputs, r.version
        );
        for inp in r.inputs.iter().filter(|i| i.flags != 0) {
            let what = if inp.flags & 2 != 0 {
                let t = data.tables.item_type_row(i32::from(inp.class)).map(|t| String::from_utf8_lossy(&t.code()).trim_end().to_string());
                format!("type:{}", t.unwrap_or_default())
            } else if inp.class == 0xFFFF {
                "any".into()
            } else {
                code(&data, inp.class)
            };
            let _ = write!(out, " in[{what} f={:#x} q={} n={} u={}]", inp.flags, inp.quality, inp.quantity, inp.unique_id);
        }
        for o in r.outputs.iter().filter(|o| o.kind != 0 || o.flags != 0) {
            let what = match o.kind {
                0xFC => code(&data, o.class),
                0xFD => data.tables.item_type_row(i32::from(o.class)).map_or_else(String::new, |t| String::from_utf8_lossy(&t.code()).trim_end().to_string()),
                0xFE => "useitem".into(),
                0xFF => "usetype".into(),
                k => format!("special{k}"),
            };
            let _ = write!(
                out,
                " out[{what} f={:#x} q={} n={} u={} lvl={} plvl={} ilvl={} pre={:?} suf={:?} mods={:?}]",
                o.flags,
                o.quality,
                o.quantity,
                o.unique_id,
                o.lvl,
                o.plvl,
                o.ilvl,
                o.prefixes,
                o.suffixes,
                o.mods.iter().filter(|m| m.code >= 0 && m.code != 0 || m.chance != 0).map(|m| (m.code, m.param, m.min, m.max, m.chance)).collect::<Vec<_>>()
            );
        }
        out.push('\n');
    }
    std::fs::write(dir.join("recipes.txt"), out).unwrap();
}

/// One cube item of a vector.
pub(super) struct CubeItemIn {
    pub(super) code: [u8; 4],
    pub(super) quality: i32,
    pub(super) file_index: i32,
    pub(super) item_level: i32,
    pub(super) flags: u32,
    pub(super) stats: &'static [(u32, i32)],
    pub(super) fillers: &'static [CubeItemIn],
}

/// Transmutation case with ordered inputs, matched recipe, execution steps and remaining inputs.
pub(super) struct CubeVector {
    pub(super) name: &'static str,
    pub(super) class: i32,
    pub(super) level: i32,
    pub(super) difficulty: u8,
    pub(super) special: bool,
    /// Day of month and weekday.
    pub(super) date: (u16, u16),
    /// Forced seed for `GameRng::create`.
    pub(super) game_seed: u32,
    /// When true, row 141's output flag is patched from `uns` (`0x10`) to `rem` (`0x20`).
    pub(super) rem_recipe: bool,
    pub(super) items: &'static [CubeItemIn],
    pub(super) recipe: Option<usize>,
    pub(super) steps: &'static [super::cube::CubeStep],
    pub(super) left: &'static [usize],
}

struct VectorHost {
    date: super::cube::LocalDate,
    level: i32,
    special: bool,
}

impl super::cube::CubeHost for VectorHost {
    fn local_date(&mut self) -> super::cube::LocalDate {
        self.date
    }
    fn player_stat(&mut self, _read: super::cube::StatRead, stat: i32) -> i32 {
        if stat == 12 { self.level } else { 0 }
    }
    fn special_output(&mut self, _output: super::cube::SpecialOutput) -> bool {
        self.special
    }
}

/// A cube item with the vector's fields; the stats are exactly the vector's (no modifier lists).
fn cube_item(loot: &mut super::ground::Loot, v: &CubeItemIn, k: usize) -> super::generate::Item {
    use super::generate::{self, GenContext, mode};
    let data = std::sync::Arc::clone(&loot.data);
    let tables = &data.tables;
    let class_id = tables.class_from_code(u32::from_le_bytes(v.code)).expect("vector item code");
    let ctx = GenContext {
        class_id,
        quality: v.quality,
        file_index: v.file_index,
        flags: 0x10,
        item_level: v.item_level,
        pos: (0, 0),
        item_format: 0x65,
        expansion: true,
        difficulty: 0,
        closed_non_ladder: false,
        source_class: Some(1),
        source_is_player: true,
    };
    let mut item = generate::create_item_instance(tables, &mut loot.rng, &ctx).expect("vector item");
    item.quality = v.quality;
    item.file_index = v.file_index;
    item.item_level = v.item_level;
    item.flags = v.flags;
    item.stats = v.stats.iter().copied().collect();
    item.mods.clear();
    item.socketed = v
        .fillers
        .iter()
        .enumerate()
        .map(|(fk, f)| {
            let mut filler = cube_item(loot, f, fk);
            filler.mode = mode::SOCKETED;
            filler.page = super::generate::PAGE_NONE;
            filler
        })
        .collect();
    item.mode = mode::CONTAINER;
    item.page = super::cube::PAGE_CUBE;
    item.pos = ((k % 3) as i32, (k / 3) as i32);
    item
}

#[test]
fn installed_cube_transmutes_match_the_recorded_vectors() {
    use super::cube::{CubePlayer, LocalDate, output_flag};
    use super::ground::Loot;
    use crate::seed::streams::{GameRng, HostClock, UnitType};
    use std::sync::Arc;

    // Skipped without the installed data.
    let Some(mut archives) = archives() else { return };
    let data = Arc::new(LootData::load(&mut archives).unwrap());
    let mut rem_data_raw = LootData::load(&mut archives).unwrap();
    rem_data_raw.cube_recipes[141].outputs[0].flags = output_flag::REM;
    let rem_data = Arc::new(rem_data_raw);
    let mut failures = Vec::new();
    for v in super::cube_vectors::VECTORS {
        let active_data = if v.rem_recipe { Arc::clone(&rem_data) } else { Arc::clone(&data) };
        let mut loot = Loot::new(active_data, 1);
        let items: Vec<_> = v.items.iter().enumerate().map(|(k, it)| cube_item(&mut loot, it, k)).collect();
        let guids: Vec<u32> = items.iter().map(|i| i.guid).collect();
        // Reset the game seed while preserving the ID counter so outputs receive fresh IDs.
        let mut rng = GameRng::create(v.game_seed, &mut HostClock);
        rng.set_guid_counter(UnitType::Item, loot.rng.guid_counter(UnitType::Item));
        loot.rng = rng;
        {
            let inventory = loot.inventory(0);
            inventory.items = items;
            inventory.class_id = Some(v.class);
            inventory.expansion = true;
            inventory.player_guid = 1;
        }
        let player = CubePlayer {
            guid: 1,
            class_id: v.class,
            level: v.level,
            difficulty: v.difficulty,
            expansion: true,
            item_format: 0x65,
            ladder_excluded: true,
        };
        let mut host = VectorHost { date: LocalDate { day: v.date.0, day_of_week: v.date.1 }, level: v.level, special: v.special };
        let result = loot.transmute(0, &player, &mut host);
        let cube = loot.cube_items(0);
        let left: Vec<usize> = {
            let inventory = loot.inventory(0);
            cube.iter().filter_map(|&k| guids.iter().position(|&g| g == inventory.items[k].guid)).collect()
        };
        if result.recipe != v.recipe || result.steps != v.steps || left != v.left {
            failures.push(format!(
                "{}: recipe {:?} (want {:?})\n  steps {:?}\n  want  {:?}\n  left {:?} (want {:?})",
                v.name, result.recipe, v.recipe, result.steps, v.steps, left, v.left
            ));
        }
        // The outputs sit in the cube and every removal has its 0x9D.
        let removals = loot.inventory(0).direct.iter().filter(|p| p.first() == Some(&0x9D)).count();
        assert_eq!(removals, result.removed.len(), "{}", v.name);
        assert_eq!(cube.len(), v.left.len() + result.outputs.len() + result.extracted.len(), "{}", v.name);
    }
    assert!(failures.is_empty(), "{} of {} vectors differ:\n{}", failures.len(), super::cube_vectors::VECTORS.len(), failures.join("\n"));
}

fn native_cube_data() -> impl Iterator<Item = std::sync::Arc<LootData>> {
    ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(env::var_os)
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| !path.as_os_str().is_empty())
        .map(|path| {
            let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
            std::sync::Arc::new(LootData::load(&mut source).unwrap())
        })
}

#[test]
fn installed_native_cube_colossal_summit_recipe_requires_five_materials_and_hell() {
    use super::cube::{CubePlayer, PAGE_CUBE, Transmute};
    use super::{generate::mode, ground::Loot, item_save_replenish_tests::make_item};

    for data in native_cube_data() {
        let (index, row) = data.cube_recipes.iter().enumerate().find(|(_, r)| r.outputs[0].kind == 4).unwrap();
        assert_eq!((row.enabled, row.version, row.op, row.min_diff, row.num_inputs), (1, 100, 28, 2, 5));
        assert_eq!((row.outputs[0].lvl, row.outputs[0].quantity), (137, 1));
        let mut loot = Loot::new(data.clone(), 1);
        let mut host = VectorHost { date: Default::default(), level: 90, special: false };
        let mut player = CubePlayer { guid: 1, class_id: 0, level: 90, difficulty: 2, expansion: true, item_format: 0x65, ladder_excluded: true };
        let inputs = [b"ua1 ", b"ua2 ", b"ua3 ", b"ua4 ", b"ua5 "];
        loot.set_native_inventory_owner(0, 0, 2).unwrap();
        for (i, code) in inputs.into_iter().rev().enumerate() {
            let mut item = make_item(&data.tables, 10 + i as u32, code, mode::CONTAINER, PAGE_CUBE, 0);
            item.pos = (i as i32 % 3, 2 * (i as i32 / 3));
            loot.inventory(0).items.push(item);
        }
        assert_eq!(loot.transmute(0, &player, &mut host), Transmute::default());
        loot.set_native_inventory_owner(0, 0, 3).unwrap();
        for difficulty in [0, 1] {
            player.difficulty = difficulty;
            assert_eq!(loot.transmute(0, &player, &mut host), Transmute::default());
        }
        player.difficulty = 2;
        let missing = loot.inventory(0).items.pop().unwrap();
        assert_eq!(loot.transmute(0, &player, &mut host), Transmute::default());
        let mut duplicate = make_item(&data.tables, 15, b"ua2 ", mode::CONTAINER, PAGE_CUBE, 0);
        duplicate.pos = missing.pos;
        loot.inventory(0).items.push(duplicate);
        assert_eq!(loot.transmute(0, &player, &mut host), Transmute::default());
        loot.inventory(0).items[4] = missing;
        let refused = loot.transmute(0, &player, &mut host);
        assert_eq!(refused.recipe, Some(index));
        assert_eq!(refused.special, [(4, false)]);
        assert!(refused.removed.is_empty());
        assert_eq!(loot.inventory(0).items.len(), 5);
    }
}

#[test]
fn installed_native_cube_sunder_recipes_match_and_respect_carry_groups() {
    use super::affix::mod_total;
    use super::cube::{CubePlayer, PAGE_CUBE, SOUND_TRANSMUTE, Transmute};
    use super::drop::quality;
    use super::generate::{drop_context, flag, mode};
    use super::ground::Loot;
    use super::item_save_replenish_tests::make_item;
    use std::sync::Arc;

    for data in native_cube_data() {
        let tables = &data.tables;
        let cm3 = tables.class_from_code(u32::from_le_bytes(*b"cm3 ")).unwrap();
        // Use the ordinary recipe search with independently chosen ingredients.
        // A latent charm can be brought from Hell to a lower difficulty.
        for (original, latent, renewed, immunity, materials) in [
            (401, 426, 427, 187, &[b"r17 ", b"gpb ", b"xa2 "][..]),
            (402, 428, 433, 189, &[b"r16 ", b"gpr ", b"xa4 "][..]),
            (403, 429, 434, 190, &[b"r19 ", b"gpy ", b"xa3 "][..]),
            (404, 430, 435, 191, &[b"r18 ", b"gpg ", b"xa1 "][..]),
            (405, 431, 436, 192, &[b"r21 ", b"gpv ", b"xa5 "][..]),
            (406, 432, 437, 193, &[b"r23 ", b"gpw ", b"xa3 ", b"xa4 ", b"xa5 "][..]),
        ] {
            for difficulty in 0..=2 {
                let player = CubePlayer { guid: 1, class_id: 7, level: 90, difficulty, expansion: true, item_format: 0x65, ladder_excluded: true };
                let mut host = VectorHost { date: Default::default(), level: player.level, special: false };
                let mut loot = Loot::new(Arc::clone(&data), 1);
                loot.set_native_inventory_owner(0, 7, 3).unwrap();
                let ctx = drop_context(cm3, quality::UNIQUE, latent + 1, 0, 0, 90, (0, 0), true, 2);
                let mut charm = loot.generate_ground_item(&ctx).unwrap();
                assert_eq!((charm.quality, charm.file_index), (quality::UNIQUE, latent));
                charm.mode = mode::CONTAINER;
                charm.page = PAGE_CUBE;
                charm.flags |= flag::IDENTIFIED;
                let inv = loot.inventory(0);
                inv.player_guid = player.guid;
                for (i, code) in materials.iter().enumerate() {
                    let mut item = make_item(tables, 100 + i as u32, code, mode::CONTAINER, PAGE_CUBE, 0);
                    item.pos = (1 + i as i32 % 2, i as i32 / 2);
                    inv.items.push(item);
                }
                let last = inv.items.len();
                inv.items.push(charm);
                let inputs: Vec<_> = inv.items.iter().map(|item| item.guid).collect();

                // Neither the old unique on the same base nor a different quality qualifies.
                inv.items[last].file_index = original;
                assert_eq!(loot.transmute(0, &player, &mut host), Transmute::default());
                loot.inventory(0).items[last].file_index = latent;
                loot.inventory(0).items[last].quality = quality::MAGIC;
                assert_eq!(loot.transmute(0, &player, &mut host), Transmute::default());
                loot.inventory(0).items[last].quality = quality::UNIQUE;
                // Black Cleft needs three distinct shards. A duplicate cannot stand in for the last.
                let shard = loot.inventory(0).items.remove(last - 1);
                assert_eq!(loot.transmute(0, &player, &mut host), Transmute::default());
                let wrong_code = if shard.code == u32::from_le_bytes(*b"xa4 ") { b"xa1 " } else { b"xa4 " };
                let mut wrong = make_item(tables, shard.guid, wrong_code, mode::CONTAINER, PAGE_CUBE, 0);
                wrong.pos = shard.pos;
                loot.inventory(0).items.insert(last - 1, wrong);
                assert_eq!(loot.transmute(0, &player, &mut host), Transmute::default());
                loot.inventory(0).items[last - 1] = shard;

                // A different crafted row shares the restriction. Refusing the
                // matched recipe must also leave its unique available for retry.
                let mut held = make_item(tables, 200, b"cs2 ", mode::CONTAINER, 0, 0);
                held.quality = quality::UNIQUE;
                held.file_index = if renewed == 427 { 433 } else { 427 };
                loot.inventory(0).items.push(held);
                let refused = loot.transmute(0, &player, &mut host);
                assert!(refused.recipe.is_some());
                assert!(refused.removed.is_empty() && refused.outputs.is_empty());
                let inv = loot.inventory(0);
                assert!(inv.sound.is_none() && inv.direct.is_empty() && inv.updates.is_empty());
                assert_eq!(inv.items.pop().unwrap().guid, 200);
                assert_eq!(inv.items.iter().map(|item| item.guid).collect::<Vec<_>>(), inputs);

                let result = loot.transmute(0, &player, &mut host);
                assert_eq!(result.recipe, refused.recipe);
                assert_eq!(result.removed, inputs);
                let inv = loot.inventory(0);
                assert_eq!(inv.sound, Some(SOUND_TRANSMUTE));
                let [output] = inv.items.as_slice() else { panic!("expected one output for {latent}") };
                assert_eq!(result.outputs, [output.guid]);
                assert_eq!((output.mode, output.page), (mode::CONTAINER, PAGE_CUBE));
                assert_eq!(output.code.to_le_bytes(), *b"cs2 ");
                assert_eq!((output.quality, output.file_index, output.item_level), (quality::UNIQUE, renewed, 75));
                assert_ne!(output.flags & flag::IDENTIFIED, 0);
                assert_eq!(mod_total(output, immunity), 300);
            }
        }
    }
}

#[test]
fn installed_belt_steal_moves_the_lowest_slot_potion_to_the_ground() {
    use super::generate::{flag, mode};
    use super::ground::Loot;
    use std::sync::Arc;

    // Skipped without the installed data.
    let Some(mut archives) = archives() else { return };
    let data = Arc::new(LootData::load(&mut archives).unwrap());
    let mut loot = Loot::new(Arc::clone(&data), 1);
    let potion = |loot: &mut Loot, slot: i32| {
        let mut item = cube_item(loot, &CubeItemIn { code: *b"hp1 ", quality: 2, file_index: 0, item_level: 1, flags: 0x10, stats: &[], fillers: &[] }, 0);
        item.mode = mode::BELT;
        item.page = super::generate::PAGE_NONE;
        item.pos = (slot, 0);
        item
    };
    let upper = potion(&mut loot, 4);
    let lower = potion(&mut loot, 0);
    let (upper_guid, lower_guid) = (upper.guid, lower.guid);
    {
        let inventory = loot.inventory(0);
        inventory.items = vec![upper, lower];
        inventory.class_id = Some(1);
        inventory.player_guid = 1;
    }
    let mut map = crate::item::drop_spot::open_area(0, (0, 0), 1000);
    let stolen = loot.steal_potion_from_belt(&mut map, 0, (100, 200), None, 25).expect("a belt potion");
    assert_eq!(stolen.original, lower_guid);
    assert!(!stolen.packets.is_empty());
    let inventory = loot.inventory(0);
    assert!(inventory.items.iter().all(|i| i.guid != lower_guid));
    // Belt compaction moves the potion from slot 4 to slot 0.
    let rest = inventory.items.iter().find(|i| i.guid == upper_guid).expect("the other potion");
    assert_eq!(rest.pos.0, 0);
    let ground = loot.items.iter().find(|g| g.item.guid == stolen.clone).expect("the clone on the ground");
    assert_eq!(ground.item.mode, mode::GROUND);
    assert_eq!(ground.item.class_id, data.tables.class_from_code(u32::from_le_bytes(*b"hp1 ")).unwrap());
    assert!(ground.item.flags & flag::NEW != 0);
    assert_eq!(ground.item.pos, stolen.pos);

    // A hand item blocks the steal.
    let mut held = potion(&mut loot, 0);
    held.mode = mode::CURSOR;
    loot.inventory(0).items.push(held);
    assert!(loot.steal_potion_from_belt(&mut map, 0, (100, 200), None, 26).is_none());
}

/// Cover forced affixes, tampering, repairs, recharging, ladder restrictions and local dates.
#[test]
fn installed_cube_forced_affix_tampered_repair_recharge_and_ladder() {
    use super::affix::{ForcedAffixes, ModList};
    use super::cube::{CubePlayer, CubeStep, LocalDate, Recipe, input_flag, kind, output_flag, process_item_flags, recharge_item};
    use super::generate::{self, GenContext, flag, stat};
    use super::ground::Loot;
    use std::sync::Arc;

    // Skipped without the installed data.
    let Some(mut archives) = archives() else { return };
    let data = LootData::load(&mut archives).unwrap();
    let tables = data.tables.clone();
    let shared = Arc::new(data);

    // 1. Ladder flag: find a ladder-only recipe (e.g., 3x Dol + chipped emerald -> Hel).
    let dol = tables.class_from_code(u32::from_le_bytes(*b"r14 ")).unwrap();
    let has_ladder = shared.cube_recipes.iter().any(|r| r.enabled != 0 && r.ladder != 0 && r.inputs[0].class == dol as u16);
    assert!(has_ladder, "installed cubemain has ladder-only Dol upgrade");
    {
        let run = |ladder_excluded: bool| {
            let mut loot = Loot::new(Arc::clone(&shared), 1);
            let items = [
                cube_item(&mut loot, &CubeItemIn { code: *b"r14 ", quality: 2, file_index: 0, item_level: 10, flags: 0x10, stats: &[], fillers: &[] }, 0),
                cube_item(&mut loot, &CubeItemIn { code: *b"r14 ", quality: 2, file_index: 0, item_level: 10, flags: 0x10, stats: &[], fillers: &[] }, 1),
                cube_item(&mut loot, &CubeItemIn { code: *b"r14 ", quality: 2, file_index: 0, item_level: 10, flags: 0x10, stats: &[], fillers: &[] }, 2),
                cube_item(&mut loot, &CubeItemIn { code: *b"gcg ", quality: 2, file_index: 0, item_level: 10, flags: 0x10, stats: &[], fillers: &[] }, 3),
            ];
            let inv = loot.inventory(0);
            inv.items = items.to_vec();
            inv.class_id = Some(1);
            inv.expansion = true;
            inv.player_guid = 1;
            let player = CubePlayer { guid: 1, class_id: 1, level: 50, difficulty: 0, expansion: true, item_format: 0x65, ladder_excluded };
            let mut host = VectorHost { date: LocalDate { day: 15, day_of_week: 3 }, level: 50, special: false };
            loot.transmute(0, &player, &mut host)
        };
        assert!(run(true).recipe.is_none(), "ladder recipe skipped when ladder_excluded=true");
        let ladder_res = run(false);
        assert!(ladder_res.recipe.is_some() && ladder_res.outputs.len() == 1, "ladder recipe runs when ladder_excluded=false");
    }

    // 2. Forced prefix/suffix output (`create_item_instance_with_forced`).
    let ring_class = tables.class_from_code(u32::from_le_bytes(*b"rin ")).unwrap();
    // Pick a spawnable magic prefix valid for rings (from the prefix section of magic affixes).
    let forced_prefix_local = (0..(tables.affix.automagic_start - tables.affix.prefix_start))
        .find(|&i| {
            let a = &tables.affix.magic[tables.affix.prefix_start + i];
            a.spawnable() && a.frequency() > 0 && a.level() <= 50 && (0..7).any(|k| {
                let inc = a.include_type(k);
                inc > 0 && tables.is_a(ring_class, i32::from(inc))
            })
        })
        .expect("a ring prefix") as i32
        + 1;
    {
        let mut loot = Loot::new(Arc::clone(&shared), 7);
        let ctx = GenContext {
            class_id: ring_class,
            quality: 4,
            file_index: 0,
            flags: 0x2,
            item_level: 50,
            pos: (0, 0),
            item_format: 0x65,
            expansion: true,
            difficulty: 0,
            closed_non_ladder: false,
            source_class: Some(1),
            source_is_player: true,
        };
        let forced = ForcedAffixes { prefix: [forced_prefix_local, 0, 0], suffix: [0, 0, 0] };
        let item = generate::create_item_instance_with_forced(&tables, &mut loot.rng, &ctx, forced).expect("forced-prefix ring");
        let want_id = (tables.affix.prefix_start + (forced_prefix_local as usize - 1) + 1) as u16;
        assert_eq!(item.prefixes[0], want_id, "forced prefix id applied");
        assert!(item.unported.is_empty(), "no unported notes: {:?}", item.unported);
    }

    // 3. Repair and recharge with the Ort and chipped gem recipe or direct helpers.
    {
        let mut loot = Loot::new(Arc::clone(&shared), 3);
        let mut wand = cube_item(
            &mut loot,
            &CubeItemIn {
                code: *b"wnd ",
                quality: 4,
                file_index: 0,
                item_level: 30,
                flags: flag::IDENTIFIED | flag::BROKEN,
                stats: &[(stat::DURABILITY, 0), (stat::MAXDURABILITY, 15)],
                fillers: &[],
            },
            0,
        );
        // Add a flag-0x40 charged skill mod: skill 66 (Amplify Damage) lvl 1, 3/20 charges.
        let layer: u16 = (66u16 << (tables.affix.charged_bits & 31)) | (1u16 & tables.affix.charged_mask as u16);
        let mut mod_list = ModList { state: 0, flags: 0x40, stats: Vec::new() };
        mod_list.set(0xCC, u32::from(layer), (20 << 8) | 3);
        wand.mods.push(mod_list);
        let ort = cube_item(&mut loot, &CubeItemIn { code: *b"r09 ", quality: 2, file_index: 0, item_level: 10, flags: 0x10, stats: &[], fillers: &[] }, 1);
        let gem = cube_item(&mut loot, &CubeItemIn { code: *b"gcv ", quality: 2, file_index: 0, item_level: 10, flags: 0x10, stats: &[], fillers: &[] }, 2);
        let inv = loot.inventory(0);
        inv.items = vec![wand, ort, gem];
        inv.class_id = Some(1);
        inv.expansion = true;
        inv.player_guid = 1;
        let player = CubePlayer { guid: 1, class_id: 1, level: 50, difficulty: 0, expansion: true, item_format: 0x65, ladder_excluded: true };
        let mut host = VectorHost { date: LocalDate { day: 15, day_of_week: 3 }, level: 50, special: false };
        let res = loot.transmute(0, &player, &mut host);
        assert!(res.recipe.is_some(), "Ort + chipped gem + weapon repair+recharge recipe matched");
        assert!(res.steps.contains(&CubeStep::ProcessFlags { unit: 0 }), "steps: {:?}", res.steps);
        assert!(res.steps.contains(&CubeStep::Recharge { unit: 0 }), "steps: {:?}", res.steps);
        let out_guid = res.outputs[0];
        let out = loot.inventory(0).items.iter().find(|i| i.guid == out_guid).expect("repaired wand");
        assert_eq!(out.flags & flag::BROKEN, 0, "BROKEN flag cleared");
        assert_ne!(out.flags & flag::RESTORED, 0, "RESTORED flag set");
        assert_eq!(out.stat(stat::DURABILITY), 15, "durability restored to max");
        assert_eq!(out.mods[0].get(0xCC, u32::from(layer)), (20 << 8) | 20, "charges restored to 20/20");
        let stat_updates: Vec<&Vec<u8>> = loot.inventory(0).direct.iter().filter(|p| p.first() == Some(&0x3E)).collect();
        assert_eq!(stat_updates.len(), 2, "0x3E sent for durability and charged skill: {stat_updates:02x?}");
        assert!(loot.unported.is_empty(), "no unported notes: {:?}", loot.unported);
    }

    // 4. Tampered output (`out.quality == 9`).
    {
        let mut data = Arc::try_unwrap(shared).ok().expect("sole Arc owner");
        let mut recipe = Recipe::default();
        recipe.enabled = 1;
        recipe.class = 0xFF;
        recipe.num_inputs = 1;
        recipe.inputs[0].flags = input_flag::ITEM;
        recipe.inputs[0].class = ring_class as u16;
        recipe.outputs[0].kind = kind::USE_ITEM;
        recipe.outputs[0].quality = 9;
        recipe.outputs[0].flags = output_flag::REP;
        recipe.outputs[0].mods = [super::cube::CubeMod { code: -1, ..Default::default() }; 5];
        data.cube_recipes.insert(0, recipe);
        let shared = Arc::new(data);
        let mut loot = Loot::new(Arc::clone(&shared), 5);
        let ring = cube_item(&mut loot, &CubeItemIn { code: *b"rin ", quality: 2, file_index: 0, item_level: 30, flags: 0x10, stats: &[], fillers: &[] }, 0);
        let inv = loot.inventory(0);
        inv.items = vec![ring];
        inv.class_id = Some(1);
        inv.expansion = true;
        inv.player_guid = 1;
        let player = CubePlayer { guid: 1, class_id: 1, level: 50, difficulty: 0, expansion: true, item_format: 0x65, ladder_excluded: true };
        let mut host = VectorHost { date: LocalDate { day: 15, day_of_week: 3 }, level: 50, special: false };
        let res = loot.transmute(0, &player, &mut host);
        assert_eq!(res.recipe, Some(0));
        assert!(res.steps.contains(&CubeStep::Tamper { unit: 0 }));
        let out = loot.inventory(0).items.iter().find(|i| i.guid == res.outputs[0]).expect("tampered ring");
        assert_eq!(out.quality, 9);
        assert!(out.rare_prefix != 0 && out.rare_suffix != 0, "rare prefix/suffix rolled: ({}, {})", out.rare_prefix, out.rare_suffix);
        assert!(loot.unported.is_empty(), "no unported notes: {:?}", loot.unported);
        let _ = (process_item_flags, recharge_item);
    }

    // 5. Local date helper returns a valid local calendar day and weekday.
    let today = crate::monster::live::combat::item_bridge::host_local_date();
    assert!((1..=31).contains(&today.day), "local day {:?}", today);
    assert!(today.day_of_week <= 6, "local weekday {:?}", today);
}

/// Cube transmutation arms replenish timers on new outputs (cloned, modified and freshly created)
/// and clears timers for consumed inputs and their socketed fillers.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn installed_cube_transmute_arms_replenish_and_clears_consumed_inputs() {
    use std::sync::Arc;

    use super::affix::ModList;
    use super::cube::{CubeMod, CubePlayer, LocalDate, Recipe, input_flag, kind, output_flag};
    use super::drop::quality;
    use super::generate::{flag, stat};
    use super::ground::Loot;
    use super::replenish::{STAT_REPLENISH_DURABILITY, STAT_REPLENISH_QUANTITY, item_stat_total};

    let Some(mut archives) = archives() else { return };
    let data = LootData::load(&mut archives).expect("load loot data");
    let shared = Arc::new(data);
    let player = CubePlayer { guid: 1, class_id: 1, level: 50, difficulty: 0, expansion: true, item_format: 0x65, ladder_excluded: false };
    let mut host = VectorHost { date: LocalDate { day: 15, day_of_week: 3 }, level: 50, special: false };

    // 1. Cloned USE_ITEM output (Hel + TP scroll unsocketing a damaged self-repairing armor).
    {
        const FILLERS: &[CubeItemIn] = &[CubeItemIn {
            code: *b"gcv ",
            quality: 2,
            file_index: 0,
            item_level: 10,
            flags: flag::IDENTIFIED,
            stats: &[],
            fillers: &[],
        }];
        let mut loot = Loot::new(Arc::clone(&shared), 31);
        let mut armor = cube_item(
            &mut loot,
            &CubeItemIn {
                code: *b"qui ",
                quality: quality::RARE,
                file_index: 0,
                item_level: 30,
                flags: flag::IDENTIFIED | flag::SOCKETED,
                stats: &[(stat::DURABILITY, 5), (stat::MAXDURABILITY, 15), (stat::ITEM_NUMSOCKETS, 1)],
                fillers: FILLERS,
            },
            0,
        );
        let mut mods = ModList { flags: 0x40, ..ModList::default() };
        mods.add(STAT_REPLENISH_DURABILITY, 0, 10);
        armor.mods.push(mods);
        let old_armor = armor.guid;
        let old_filler = armor.socketed[0].guid;
        loot.refresh_item_replenish(&armor, 100);
        loot.replenish_timers.insert(old_filler, 360);
        assert_eq!(loot.replenish_timers.get(&old_armor), Some(&351));

        let hel = cube_item(&mut loot, &CubeItemIn { code: *b"r15 ", quality: 2, file_index: 0, item_level: 10, flags: flag::IDENTIFIED, stats: &[], fillers: &[] }, 1);
        let tp = cube_item(&mut loot, &CubeItemIn { code: *b"tsc ", quality: 2, file_index: 0, item_level: 10, flags: flag::IDENTIFIED, stats: &[], fillers: &[] }, 2);
        let inv = loot.inventory(0);
        inv.items = vec![armor, hel, tp];
        inv.class_id = Some(1);
        inv.expansion = true;
        inv.player_guid = 1;

        loot.current_frame = 400;
        let res = loot.transmute(0, &player, &mut host);
        assert!(res.recipe.is_some() && res.outputs.len() == 1, "unsocket recipe matched: {res:?}");
        let out_guid = res.outputs[0];
        assert_ne!(out_guid, old_armor);
        assert!(!loot.replenish_timers.contains_key(&old_armor), "consumed input timer cleared");
        assert!(!loot.replenish_timers.contains_key(&old_filler), "consumed socket filler timer cleared");
        assert_eq!(loot.replenish_timers.get(&out_guid), Some(&651), "output armed at 400 + 2500/10 + 1");

        loot.inventory(0).direct.clear();
        assert!(loot.tick_replenish(351).is_empty());
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == out_guid).unwrap().stat(stat::DURABILITY), 5);
        let ticks = loot.tick_replenish(651);
        assert_eq!(ticks.len(), 1);
        assert_eq!(ticks[0].guid, out_guid);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == out_guid).unwrap().stat(stat::DURABILITY), 6);
        assert_eq!(loot.replenish_timers.get(&out_guid), Some(&902));
        assert!(loot.inventory(0).direct.iter().any(|p| p.first() == Some(&0x3E)));
    }

    // 2. Modified USE_ITEM+MOD output (Ral + Thul + Perfect Amethyst + Normal Rare Armor upgrade).
    {
        let mut loot = Loot::new(Arc::clone(&shared), 32);
        let mut armor = cube_item(
            &mut loot,
            &CubeItemIn {
                code: *b"qui ",
                quality: quality::RARE,
                file_index: 0,
                item_level: 30,
                flags: flag::IDENTIFIED,
                stats: &[(stat::DURABILITY, 5), (stat::MAXDURABILITY, 15)],
                fillers: &[],
            },
            0,
        );
        let mut mods = ModList { flags: 0x40, ..ModList::default() };
        mods.add(STAT_REPLENISH_DURABILITY, 0, 10);
        armor.mods.push(mods);
        let old_armor = armor.guid;
        loot.refresh_item_replenish(&armor, 100);
        let ral = cube_item(&mut loot, &CubeItemIn { code: *b"r08 ", quality: 2, file_index: 0, item_level: 10, flags: flag::IDENTIFIED, stats: &[], fillers: &[] }, 1);
        let thul = cube_item(&mut loot, &CubeItemIn { code: *b"r10 ", quality: 2, file_index: 0, item_level: 10, flags: flag::IDENTIFIED, stats: &[], fillers: &[] }, 2);
        let pam = cube_item(&mut loot, &CubeItemIn { code: *b"gpv ", quality: 2, file_index: 0, item_level: 10, flags: flag::IDENTIFIED, stats: &[], fillers: &[] }, 3);
        let inv = loot.inventory(0);
        inv.items = vec![armor, ral, thul, pam];
        inv.class_id = Some(1);
        inv.expansion = true;
        inv.player_guid = 1;

        loot.current_frame = 420;
        let res = loot.transmute(0, &player, &mut host);
        assert!(res.recipe.is_some() && res.outputs.len() == 1, "rare armor upgrade matched: {res:?}");
        let out_guid = res.outputs[0];
        assert_ne!(out_guid, old_armor);
        assert!(!loot.replenish_timers.contains_key(&old_armor));
        assert_eq!(loot.replenish_timers.get(&out_guid), Some(&671));
    }

    // 3. Freshly created output via item generation (unique item with replenish quantity)
    //    plus an oversized third output that fails placement and must not leave a dangling timer.
    {
        let mut data = Arc::try_unwrap(shared).ok().expect("sole Arc owner");
        let jav_class = data.tables.class_from_code(u32::from_le_bytes(*b"ama ")).expect("ama class");
        let titans_index = data
            .tables
            .uniques
            .iter()
            .position(|u| u.code == u32::from_le_bytes(*b"ama "))
            .expect("Titan's Revenge unique row");
        let ring_class = data.tables.class_from_code(u32::from_le_bytes(*b"rin ")).expect("rin class");
        let mut recipe = Recipe::default();
        recipe.enabled = 1;
        recipe.class = 0xFF;
        recipe.num_inputs = 1;
        recipe.inputs[0].flags = input_flag::ITEM;
        recipe.inputs[0].class = ring_class as u16;
        for slot in 0..3 {
            recipe.outputs[slot].mods = [CubeMod { code: -1, ..Default::default() }; 5];
        }
        // Output 0 fits (1x3 in the 3x4 cube); outputs 1 and 2 also request 1x3; fill width cleanly
        // so let's make output 0 the unique javelin (1x3) and verify replenish-quantity arms immediately.
        recipe.outputs[0].kind = kind::ITEM;
        recipe.outputs[0].class = jav_class as u16;
        recipe.outputs[0].flags = output_flag::NAMED;
        recipe.outputs[0].quality = quality::UNIQUE as u8;
        recipe.outputs[0].unique_id = (titans_index + 1) as u16;
        recipe.outputs[0].lvl = 50;
        // Output 0 (1x3) and output 1 (2x3) fill the 3x4 cube width; output 2 (2x3) is freed.
        let xpl_class = data.tables.class_from_code(u32::from_le_bytes(*b"xpl ")).expect("xpl class");
        let skullders_index = data
            .tables
            .uniques
            .iter()
            .position(|u| u.code == u32::from_le_bytes(*b"xpl "))
            .expect("Skullder's Ire unique row");
        let blade_class = data.tables.class_from_code(u32::from_le_bytes(*b"9sb ")).expect("9sb class");
        let ginthers_index = data
            .tables
            .uniques
            .iter()
            .position(|u| u.code == u32::from_le_bytes(*b"9sb "))
            .expect("Ginther's Rift unique row");
        recipe.outputs[1].kind = kind::ITEM;
        recipe.outputs[1].class = xpl_class as u16;
        recipe.outputs[1].flags = output_flag::NAMED;
        recipe.outputs[1].quality = quality::UNIQUE as u8;
        recipe.outputs[1].unique_id = (skullders_index + 1) as u16;
        recipe.outputs[1].lvl = 50;
        recipe.outputs[2].kind = kind::ITEM;
        recipe.outputs[2].class = blade_class as u16;
        recipe.outputs[2].flags = output_flag::NAMED;
        recipe.outputs[2].quality = quality::UNIQUE as u8;
        recipe.outputs[2].unique_id = (ginthers_index + 1) as u16;
        recipe.outputs[2].lvl = 50;
        data.cube_recipes.insert(0, recipe);

        let shared = Arc::new(data);
        let mut loot = Loot::new(Arc::clone(&shared), 33);
        let ring = cube_item(&mut loot, &CubeItemIn { code: *b"rin ", quality: 2, file_index: 0, item_level: 50, flags: flag::IDENTIFIED, stats: &[], fillers: &[] }, 0);
        let old_ring = ring.guid;
        loot.replenish_timers.insert(old_ring, 777);
        let inv = loot.inventory(0);
        inv.items = vec![ring];
        inv.class_id = Some(1);
        inv.expansion = true;
        inv.player_guid = 1;

        loot.current_frame = 500;
        let res = loot.transmute(0, &player, &mut host);
        assert_eq!(res.recipe, Some(0));
        assert!(!loot.replenish_timers.contains_key(&old_ring), "consumed ring timer cleared");
        // Output 0 (1x3) and output 1 (2x3) fill the 3x4 cube width; output 2 (2x3) is freed.
        assert_eq!(res.outputs.len(), 2, "outputs: {:?}, freed: {:?}", res.outputs, res.freed);
        assert_eq!(res.freed.len(), 1, "third output freed when cube is full");
        assert!(!loot.replenish_timers.contains_key(&res.freed[0]), "freed output must not leave a timer");

        let jav_guid = res.outputs[0];
        let armor_guid = res.outputs[1];
        let jav = loot.inventory(0).items.iter().find(|i| i.guid == jav_guid).expect("Titan's Revenge").clone();
        let armor = loot.inventory(0).items.iter().find(|i| i.guid == armor_guid).expect("Skullder's Ire").clone();
        let jav_rate = item_stat_total(&jav, STAT_REPLENISH_QUANTITY);
        let armor_rate = item_stat_total(&armor, STAT_REPLENISH_DURABILITY);
        assert!(jav_rate > 0, "Titan's Revenge has replenish quantity: {jav_rate}");
        assert!(armor_rate > 0, "Skullder's Ire has replenish durability: {armor_rate}");
        let jav_due = 500 + (2500 / jav_rate + 1) as u32;
        let armor_due = 500 + (2500 / armor_rate + 1) as u32;
        assert_eq!(loot.replenish_timers.get(&jav_guid), Some(&jav_due));
        assert_eq!(loot.replenish_timers.get(&armor_guid), Some(&armor_due));

        // Drop quantity by 1 and advance to jav_due: quantity replenishes without any extra refresh call.
        let initial_qty = {
            let item = loot.inventory(0).items.iter_mut().find(|i| i.guid == jav_guid).unwrap();
            let q = item.stat(stat::QUANTITY) - 1;
            item.set(stat::QUANTITY, q);
            q
        };
        loot.inventory(0).direct.clear();
        let ticks = loot.tick_replenish(jav_due);
        assert!(ticks.iter().any(|t| t.guid == jav_guid && t.stat_id == stat::QUANTITY && t.value == initial_qty + 1));
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == jav_guid).unwrap().stat(stat::QUANTITY), initial_qty + 1);
    }
}
