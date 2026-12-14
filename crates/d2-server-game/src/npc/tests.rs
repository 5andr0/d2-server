//! Check NPC prices, seeded offers, repair updates and inventory placement.

use super::HireRow;
use super::rolls::{act_capped_level, revive_cost, roll_merc_stats};
use crate::item::tables::ItemRow;

#[test]
fn native_d2r_strings_reach_hireling_and_runeword_fields() {
    use crate::data_source::{DataSource, strings::StringIds};
    use crate::item::runeword::{RUNES_STRIDE, parse_runes};

    let tree = tempfile::tempdir().unwrap();
    let mods = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tree.path().join("data/global")).unwrap();
    std::fs::write(tree.path().join("data/global/dataversionbuild.txt"), b"93847").unwrap();
    let folder = mods.path().join("data/local/lng/strings");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("mercenaries.json"),
        br#"[{"Key":"first","id":40001},{"Key":"last","id":40005},{"Key":"wide","id":65536}]"#,
    ).unwrap();
    std::fs::write(folder.join("item-runes.json"), br#"[{"Key":"word","id":60001}]"#).unwrap();
    let mut source = DataSource::open_native_d2r(tree.path()).unwrap().with_mod_dir(mods.path()).unwrap();
    let strings = StringIds::for_game(&mut source).unwrap();

    let mut row = [0; super::HIRELING_STRIDE];
    row[0xD3..0xD3 + 5].copy_from_slice(b"first");
    row[0xF3..0xF3 + 4].copy_from_slice(b"last");
    let hire = super::hire_row(&row, &strings).unwrap();
    assert_eq!((hire.name_first, hire.name_last), (40001, 40005));
    row[0xF3..0xF3 + 4].copy_from_slice(b"wide");
    assert!(super::hire_row(&row, &strings).unwrap_err().to_string().contains("65536"));

    let mut runes = [0; 4 + RUNES_STRIDE];
    runes[..4].copy_from_slice(&1_i32.to_le_bytes());
    runes[4..8].copy_from_slice(b"word");
    assert_eq!(parse_runes(&runes, &strings).unwrap()[0].string_id, 60001);
    runes[4..8].copy_from_slice(b"wide");
    assert!(parse_runes(&runes, &strings).unwrap_err().to_string().contains("65536"));
}

/// Revival costs truncate half the squared level before multiplying by 15 and cap at 50,000.
#[test]
fn revive_cost_squares_the_level_and_caps_at_50000() {
    assert_eq!(revive_cost(1), 0);
    assert_eq!(revive_cost(2), 30);
    assert_eq!(revive_cost(3), 60);
    assert_eq!(revive_cost(81), 49_200);
    assert_eq!(revive_cost(82), 50_000);
}

/// Normal difficulty level caps by act are 12, 20, 28, 36 and 45.
#[test]
fn act_capped_level_caps_normal_difficulty_only() {
    assert_eq!(act_capped_level(0, Some(0), 30), 12);
    assert_eq!(act_capped_level(0, Some(0), 7), 7);
    assert_eq!(act_capped_level(0, Some(4), 60), 45);
    assert_eq!(act_capped_level(1, Some(0), 30), 30);
    assert_eq!(act_capped_level(0, None, 30), 30);
}

/// Select a hireling row at the first matching level, then use the next draw modulo five plus buyer
/// level minus five, floored at two. Each level of difference adds 15 percent without dropping
/// below base cost.
#[test]
fn roll_merc_stats_follows_the_seed_and_the_first_rows_level() {
    let row = |id, act, level, gold, version| HireRow { version, id, act, difficulty: 1, gold, level, exp_per_lvl: 100, ..HireRow::default() };
    let rows = [
        row(1, 2, 9, 999, 100),
        row(2, 1, 3, 150, 0),
        row(3, 1, 3, 150, 100),
        row(4, 1, 5, 400, 100),
        row(5, 1, 3, 200, 100),
    ];
    for (seed, buyer) in [(0x1234_5678_u32, 1), (0xdead_beef, 12), (7, 30)] {
        // Mix the seed with 666 and select between rows 3 and 5 using a power-of-two bound.
        let mixed = u64::from(seed) * 0x6ac6_90c5 + 666;
        let (low, high) = (mixed as u32, (mixed >> 32) as u32);
        let pick = [&rows[2], &rows[4]][(low & 1) as usize];
        let level = ((low.wrapping_mul(0x6ac6_90c5).wrapping_add(high) % 5) as i32 + buyer - 5).max(2);
        let cost = (((level - pick.level) * 15 + 100) * pick.gold / 100).max(pick.gold);
        let roll = roll_merc_stats(&rows, true, buyer, seed, 0, 0).expect("a roll");
        assert_eq!((roll.id, roll.level, roll.cost), (pick.id, level, cost), "seed {seed:#x}, buyer {buyer}");
    }
    assert_eq!(roll_merc_stats(&rows, true, 1, 1, 3, 0), None);
}

/// Empty normal codes fall back to the row code for ring and amulet prices and shop packets.
#[test]
fn norm_code_falls_back_to_the_code() {
    let mut raw = vec![0u8; 0x200];
    raw[0x80..0x84].copy_from_slice(b"rin ");
    assert_eq!(ItemRow(raw.clone()).norm_code(), u32::from_le_bytes(*b"rin "));
    raw[0x84..0x88].copy_from_slice(b"hax ");
    assert_eq!(ItemRow(raw).norm_code(), u32::from_le_bytes(*b"hax "));
}

use super::store::{self, LIST_FLAG_MAGIC_FOR_TESTS as MAGIC};
use crate::item::affix::ModList;
use crate::item::generate::{Item, flag, stat};
use crate::seed::Seed;

#[test]
fn native_warlock_prices_include_staff_mods_and_the_class_resale_factor() {
    use super::price::{BUY, SELL, PriceCtx, transaction_cost};
    use crate::item::tables::{ItemTables, ItemTypeRow};

    let mut row = vec![0; 0x200];
    row[0xe0..0xe4].copy_from_slice(&400_i32.to_le_bytes());
    let mut kind = vec![0; 0x40];
    kind[0x1f] = 7;
    kind[0x21] = 7;
    let mut items = ItemTables::synthetic(vec![ItemRow(row)], vec![ItemTypeRow(kind)], vec![]);
    let mut tables = super::NpcTables {
        npc_rows: vec![super::NpcRow {
            npc: 1, sell_mult: 1024, buy_mult: 1024, max_buy: [1000; 3], ..Default::default()
        }],
        skills: vec![super::SkillCost::default(); 374],
        ..Default::default()
    };
    tables.skills[373].add = 40;
    let mut book = bare(0, 0, 0, 2);
    let mut bonus = ModList { state: 0, flags: MAGIC, stats: Vec::new() };
    bonus.set(107, 373, 1);
    book.mods.push(bonus);
    let ctx = PriceCtx { player_level: 40, reduced_prices: 0, difficulty: 0, quest: &|_, _| false };
    let prices = |items: &ItemTables| [BUY, SELL].map(|kind| transaction_cost(items, &tables, &ctx, &book, 1, kind));
    assert_eq!(prices(&items), [400, 400]);
    items.affix.class_skills.push(vec![373]);
    assert_eq!(prices(&items), [440, 110]);
}

#[test]
fn body_part_price_uses_source_class_and_difficulty_before_vendor_scaling() {
    use super::price::{BUY, SELL, PriceCtx, transaction_cost};
    use crate::item::tables::{ItemTables, ItemTypeRow, item_type::BODY_PART};

    let mut row = vec![0; 0x200];
    row[0x11e] = BODY_PART as u8;
    row[0xe0..0xe4].copy_from_slice(&100_i32.to_le_bytes());
    let mut kind = vec![0; 0x40];
    kind[0x21] = 0xff;
    let types = vec![ItemTypeRow(kind); BODY_PART as usize + 1];
    let items = ItemTables::synthetic(vec![ItemRow(row)], types, vec![]);
    let mut stats = vec![0; 4 + 2 * 0x1a8];
    stats[..4].copy_from_slice(&2_i32.to_le_bytes());
    let at = 4 + 0x1a8 + 0xaa;
    stats[at..at + 6].copy_from_slice(&[3, 0, 20, 0, 55, 0]);
    let tables = super::NpcTables {
        monster_levels: crate::monster::monstats::class_levels(&stats).unwrap(),
        npc_rows: vec![super::NpcRow {
            npc: 1, sell_mult: 1024, buy_mult: 512, max_buy: [1000; 3], ..Default::default()
        }],
        ..Default::default()
    };
    let mut part = bare(0, 0, BODY_PART, 2);
    part.file_index = 1;
    for (difficulty, expected) in [124, 260, 540].into_iter().enumerate() {
        let ctx = PriceCtx { player_level: 80, reduced_prices: 0, difficulty, quest: &|_, _| false };
        assert_eq!(transaction_cost(&items, &tables, &ctx, &part, 1, BUY), expected);
        assert_eq!(transaction_cost(&items, &tables, &ctx, &part, 1, SELL), expected / 2);
    }
    let ctx = PriceCtx { player_level: 80, reduced_prices: 0, difficulty: 2, quest: &|_, _| false };
    part.file_index = -1;
    assert_eq!(transaction_cost(&items, &tables, &ctx, &part, 1, BUY), 100);
    part.file_index = 1;
    part.flags |= flag::BODYPART;
    part.named.ear_level = 7;
    assert_eq!(transaction_cost(&items, &tables, &ctx, &part, 1, BUY), 700);
}

/// Bare item of the requested class without stat modifiers.
fn bare(class_id: i32, code: u32, item_type: i32, quality: i32) -> Item {
    Item {
        guid: 7,
        class_id,
        code,
        item_type,
        quality,
        file_index: 0,
        item_level: 30,
        version: 0x65,
        flags: flag::IDENTIFIED,
        mode: 4,
        page: 0xFF,
        previous_page: 0,
        body_loc: 0,
        pos: (0, 0),
        seed: Seed::from_words(0x1111, 0x2222),
        item_seed: Seed::from_words(0x3333, 0x4444),
        init_seed: 0x1111,
        mod_seed: 0x3333,
        stats: Default::default(),
        variant: 0,
        prefixes: [0; 3],
        suffixes: [0; 3],
        rare_prefix: 0,
        rare_suffix: 0,
        auto_magic: 0,
        mods: Vec::new(),
        action_stamp: 0,
        unported: Vec::new(),
        socketed: Vec::new(),
        native: None,
        named: Default::default(),
    }
}

#[test]
fn repair_refills_throwing_weapons_to_the_modified_stack_limit() {
    use crate::item::tables::{ItemTables, ItemTypeRow};

    let mut row = vec![0; 0x200];
    row[0xe8..0xec].copy_from_slice(&60_i32.to_le_bytes());
    row[0x132] = 1; // stackable
    let mut kind = vec![0; 0x40];
    kind[0x08] = 1; // repairable
    kind[0x10] = 1; // throwable
    let tables = ItemTables::synthetic(vec![ItemRow(row)], vec![ItemTypeRow(kind)], vec![]);

    for (quantity, extra, expected) in [(55, 0, 60), (60, 20, 80), (75, 20, 80), (500, 460, 511)] {
        let mut item = bare(0, 0, 0, 4);
        let mut bonus = ModList { state: 0, flags: MAGIC, stats: Vec::new() };
        bonus.set(254, 0, extra);
        item.mods.push(bonus);
        item.set(stat::QUANTITY, quantity);
        assert!(store::needs_refill(&tables, &item));
        assert!(store::needs_repair(&tables, &item));
        let repaired = store::repair_item(&tables, &mut item);
        assert_eq!(item.stat(stat::QUANTITY), expected);
        assert_eq!(repaired.sent, [(stat::QUANTITY, expected, 0)]);
        assert!(!store::needs_refill(&tables, &item));
        assert!(!store::needs_repair(&tables, &item));
    }
}

/// Magic modifier list (0x40) containing charged skills.
fn charges(pairs: &[(u32, i32)]) -> ModList {
    let mut list = ModList { state: 0, flags: MAGIC, stats: Vec::new() };
    for &(layer, value) in pairs {
        list.set(204, layer, value);
    }
    list
}

/// Six level bits give mask 0x3F. Depleted skills send 0x3E stat 0xCC at the packed skill and
/// level. Full skills send nothing. A maximum above 255 prevents mutation but still sends the
/// truncated value.
#[test]
fn recharge_item_refills_short_pairs_with_the_expected_value() {
    let (bits, mask) = (6, 0x3F);
    let short = (54 << 6) | 3;
    let full = (36 << 6) | 1;
    let wide = (12 << 6) | 9;
    let mut item = bare(0, 0, 0, 4);
    item.mods.push(charges(&[(short, (20 << 8) | 5), (full, (10 << 8) | 10), (wide, (300 << 8) | 5)]));
    let mut sent = Vec::new();
    store::recharge_item(bits, mask, &mut item, &mut sent);
    assert_eq!(
        sent,
        vec![(204, 300 % 256 + (300 << 8), wide), (204, 20 + (20 << 8), short)],
        "the 0x3E (stat, value, layer) rows in ascending layer order (777 before 3459)"
    );
    assert_eq!(item.mods[0].get(204, short), (20 << 8) | 20);
    assert_eq!(item.mods[0].get(204, full), (10 << 8) | 10);
    assert_eq!(item.mods[0].get(204, wide), (300 << 8) | 5, "max 300 fails ItemModifierSetChargedSkillCharges");
}

/// Clamp charges to the maximum, retain the low byte and search socket fillers when the parent
/// lacks the skill.
#[test]
fn set_charged_skill_charges_clamps_and_searches_the_sockets() {
    let key = (54 << 6) | 3;
    let mut item = bare(0, 0, 0, 4);
    item.mods.push(charges(&[(key, (20 << 8) | 5)]));
    assert!(store::set_charged_skill_charges(6, 0x3F, &mut item, 54, 3, 99));
    assert_eq!(item.mods[0].get(204, key), (20 << 8) | 20);
    assert!(store::set_charged_skill_charges(6, 0x3F, &mut item, 54, 3, 0));
    assert_eq!(item.mods[0].get(204, key), 20 << 8);
    let mut holder = bare(0, 0, 0, 2);
    let mut jewel = bare(0, 0, 0, 4);
    jewel.mods.push(charges(&[(key, (8 << 8) | 1)]));
    holder.socketed.push(jewel);
    assert!(store::set_charged_skill_charges(6, 0x3F, &mut holder, 54, 3, 4));
    assert_eq!(holder.socketed[0].mods[0].get(204, key), (8 << 8) | 4);
    assert!(!store::set_charged_skill_charges(6, 0x3F, &mut holder, 55, 3, 4), "no list holds the pair");
}

/// Advance the seed before selecting a bounded value.
fn selector(low: u32, high: u32, n: u32) -> u32 {
    let mixed = u64::from(low) * 0x6ac6_90c5 + u64::from(high);
    let low = mixed as u32;
    if n & (n - 1) != 0 { low % n } else { low & (n - 1) }
}

/// Check imbue, personalization and socket rules against installed item rows.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_item_menu_checks_and_socket_rolls_follow_the_rules() {
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open the installed archives");
    let data = crate::item::ground::LootData::load(&mut archives).unwrap();
    let t = &data.tables;
    let class = |code: &[u8; 4]| (0..t.items.len()).find(|&c| t.items[c].code_bytes() == *code).expect("item row") as i32;
    let make = |code: &[u8; 4], quality: i32| {
        let c = class(code);
        let row = t.item(c).unwrap();
        bare(c, row.code(), row.item_type(), quality)
    };
    let mut fails = Vec::new();
    let mut check = |what: &str, got: bool, want: bool| {
        if got != want {
            fails.push(format!("{what}: {got}, expected {want}"));
        }
    };

    // Imbuing requires equippable, non-throwable, unsocketed gear below magic quality.
    let axe = make(b"hax ", 2);
    check("imbue normal hand axe", store::valid_imbue_item(t, &axe), t.item(axe.class_id).unwrap().bitfield1() & 1 != 0);
    check("imbue magic hand axe", store::valid_imbue_item(t, &make(b"hax ", 4)), false);
    let mut socketed = make(b"hax ", 3);
    socketed.flags |= flag::SOCKETED;
    check("imbue socketed superior axe", store::valid_imbue_item(t, &socketed), false);
    check("imbue throwing knife", store::valid_imbue_item(t, &make(b"tkf ", 2)), false);
    check("imbue gold", store::valid_imbue_item(t, &make(b"gld ", 2)), false);
    let mut monster = make(b"hax ", 2);
    monster.flags |= 0x1000;
    check("imbue monster item", store::valid_imbue_item(t, &monster), false);

    // Personalization requires an intact, nameable item without a name.
    let armor = make(b"qui ", 2);
    check("name quilted armor", store::can_be_named(t, &armor), t.item(armor.class_id).unwrap().nameable());
    let mut named = armor.clone();
    named.flags |= flag::PLAYERNAME;
    check("name a named armor", store::can_be_named(t, &named), false);
    let mut broken = armor.clone();
    broken.flags |= store::FLAG_BROKEN;
    check("name a broken armor", store::can_be_named(t, &broken), false);
    check("name arrows", store::can_be_named(t, &make(b"aqv ", 2)), false);

    // Limit sockets by both the base row and the level bracket.
    let max_sock = |item: &Item| {
        let gem = t.item(item.class_id).unwrap().gem_sockets();
        let [s1, s25, s40] = t.item_type_row(item.item_type).unwrap().max_sock();
        gem.min(if item.item_level <= 25 { s1 } else if item.item_level <= 40 { s25 } else { s40 })
    };
    check("socket quilted armor", store::can_have_sockets(t, &armor), max_sock(&armor) != 0);
    let mut holed = armor.clone();
    holed.set(stat::ITEM_NUMSOCKETS, 2);
    check("socket an armor with sockets", store::can_have_sockets(t, &holed), false);
    check("socket a ring", store::can_have_sockets(t, &make(b"rin ", 4)), false);

    // Larzuk rolls up to two sockets for magic items and caps rare and better items at one.
    for (low, high) in [(0x3333, 0x4444), (0xdead_beef, 0x77), (7, 666)] {
        let mut magic = make(b"qui ", 4);
        magic.item_seed = Seed::from_words(low, high);
        let n = u32::from(max_sock(&magic)).min(2);
        let want = if n == 0 { 0 } else { selector(low, high, n) as i32 } + 1;
        let got = store::larzuk_socket_count(t, &mut magic);
        if got != want {
            fails.push(format!("Larzuk magic seed ({low:#x}, {high:#x}): {got}, expected {want}"));
        }
    }
    for quality in [5, 6, 7, 8, 9] {
        let mut item = make(b"qui ", quality);
        let want = i32::from(max_sock(&item)).min(1);
        let got = store::larzuk_socket_count(t, &mut item);
        if got != want {
            fails.push(format!("Larzuk quality {quality}: {got}, expected {want}"));
        }
    }

    // Check the six-cell limit, quality caps, existing set and unique socket counts and a minimum
    // request of one.
    let roll = |item: &Item, requested: i32| -> i32 {
        let row = t.item(item.class_id).unwrap();
        let area = i32::from(row.inv_width()) * i32::from(row.inv_height());
        let mut allowed = area.min(6);
        let mut wanted = requested;
        match item.quality {
            5 | 7 => {
                wanted = item.stat(stat::ITEM_NUMSOCKETS);
                if wanted <= 0 {
                    wanted = requested;
                    if allowed != 0 {
                        allowed = 1;
                    }
                }
            }
            6 => allowed = allowed.min(2),
            4 => allowed = allowed.min(4),
            8 | 9 => allowed = allowed.min(3),
            _ => {}
        }
        allowed = allowed.min(i32::from(max_sock(item)));
        if wanted.max(1) < allowed { wanted.max(1) } else { allowed }
    };
    for (code, quality, requested) in [(b"qui ", 2, 4), (b"qui ", 4, 3), (b"qui ", 6, 3), (b"qui ", 7, 1), (b"qui ", 8, 0), (b"hax ", 2, 6)] {
        let mut item = make(code, quality);
        item.item_level = 45;
        let want = roll(&item, requested);
        store::roll_socket_count(t, &mut item, requested);
        let got = item.stat(stat::ITEM_NUMSOCKETS);
        if got != want || (want > 0) != (item.flags & flag::SOCKETED != 0) {
            fails.push(format!("ItemRollSocketCount {:?} q{quality} n{requested}: {got}, expected {want}", String::from_utf8_lossy(code)));
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Independent seed step for the expected sequence.
fn expected_next(low: &mut u32, high: &mut u32) -> u32 {
    let mixed = u64::from(*low) * 0x6ac6_90c5 + u64::from(*high);
    *low = mixed as u32;
    *high = (mixed >> 32) as u32;
    *low
}

/// Independent bounded draw for expected results.
fn expected_select(low: &mut u32, high: &mut u32, n: u32) -> u32 {
    if (n as i32) <= 0 {
        return 0;
    }
    let r = expected_next(low, high);
    if n & (n - 1) != 0 { r % n } else { r & (n - 1) }
}

/// Check the full gambling seed sequence with installed tables, using 10,000 for upgrade rolls and
/// 100,000 for quality rolls.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_gamble_rolls_follow_the_seed_chain() {
    use super::rolls::{GambleRoll, QUALITY_MAGIC, QUALITY_RARE, QUALITY_SET, QUALITY_UNIQUE, gamble_inventory};
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open the installed archives");
    let data = crate::item::ground::LootData::load(&mut archives).unwrap();
    let strings = archives.load_strings().unwrap();
    let npc = super::NpcTables::load(&mut archives, &data.tables, &strings).unwrap();
    let t = &data.tables;
    let ring = t.class_from_code(u32::from_le_bytes(*b"rin ")).unwrap();
    let amulet = t.class_from_code(u32::from_le_bytes(*b"amu ")).unwrap();

    // Calculate the expected offers independently.
    let expected = |mut low: u32, mut high: u32, difficulty: u8, expansion: bool, player_level: i32| -> Vec<GambleRoll> {
        let [rare, set, unique, uber_m, ultra_m] = npc.gamble_weights[usize::from(difficulty)];
        let total = rare + set + unique;
        let mut out = Vec::new();
        while out.len() < 14 {
            let r = expected_next(&mut low, &mut high);
            let level = (((r % 10) as i32 - 5) + player_level).clamp(5, 0x63);
            let limit = npc.gamble_limits[level as usize];
            let idx = expected_select(&mut low, &mut high, limit as u32) as usize;
            let mut class = npc.gamble[idx];
            if !expansion && t.item(class).unwrap().version() >= 100 {
                continue;
            }
            if out.is_empty() {
                class = ring;
            } else if out.len() == 1 {
                class = amulet;
            }
            if expansion {
                let row = t.item(class).unwrap();
                let uber_code = row.uber_code();
                if uber_code != 0 && uber_code != 0x2020_2020 {
                    if let Some(uber) = t.class_from_code(uber_code) {
                        let uber_lvl = i32::from(t.item(uber).unwrap().level());
                        let chance = (level - uber_lvl) * uber_m + 1;
                        if chance > 0 {
                            if (expected_select(&mut low, &mut high, 10_000) as i32) < chance {
                                class = uber;
                            } else {
                                let ultra_code = row.ultra_code();
                                if ultra_code != 0 && ultra_code != 0x2020_2020 {
                                    if let Some(ultra) = t.class_from_code(ultra_code) {
                                        let ultra_lvl = i32::from(t.item(ultra).unwrap().level());
                                        let chance = (level - ultra_lvl) * ultra_m + 1;
                                        if chance > 0 && (expected_select(&mut low, &mut high, 10_000) as i32) < chance {
                                            class = ultra;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let mut quality = QUALITY_MAGIC;
            if total > 0 {
                let roll = (expected_next(&mut low, &mut high) % 100_000) as i32;
                if roll < total {
                    quality = if roll < unique {
                        QUALITY_UNIQUE
                    } else if roll >= set + unique {
                        QUALITY_RARE
                    } else {
                        QUALITY_SET
                    };
                }
            }
            out.push(GambleRoll { class, quality, level });
        }
        out
    };

    for &(low, high, difficulty, expansion, player_level) in &[
        (0x1234_5678u32, 666u32, 0u8, true, 1i32),
        (0xdead_beef, 0x77, 1, true, 55),
        (0x9e37_79b9, 0x1020_3040, 2, true, 90),
        (0x55aa_1122, 0x3344, 0, false, 30),
    ] {
        let mut seed = Seed::from_words(low, high);
        let mut got = Vec::new();
        gamble_inventory(&mut seed, t, &npc, difficulty, expansion, player_level, &mut |_, roll| {
            got.push(roll);
            true
        });
        let want = expected(low, high, difficulty, expansion, player_level);
        assert_eq!(got, want, "seed ({low:#x}, {high:#x}) diff {difficulty} exp {expansion} lvl {player_level}");
        assert_eq!((got[0].class, got[1].class), (ring, amulet), "first two slots are ring and amulet");
    }
}

/// Fill both pages and queue overflow newest first. Level changes affect only stocked stores in
/// active trade. Clear trade parameters, remove magic items in order, retry both pages and keep
/// trade entries queued.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_overflow_queue_and_level_refresh_follow_sunitproxy() {
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open the installed archives");
    let data = crate::item::ground::LootData::load(&mut archives).unwrap();
    let t = &data.tables;
    // Quilted armor ("qui "): 2x3 on store page 0 (armor); hand axe ("hax "): 1x3 on page 1 (trade1).
    let axe_class = (0..t.items.len()).find(|&c| t.items[c].code_bytes() == *b"hax ").unwrap() as i32;
    let axe_row = t.item(axe_class).unwrap();
    let make_axe = |guid: u32, quality: i32| {
        let mut item = bare(axe_class, axe_row.code(), axe_row.item_type(), quality);
        item.guid = guid;
        item.flags = 0;
        item
    };

    let mut control = store::NpcControl::new();
    // Mark Charsi (0x9a) as trading and filled; leave Akara (0x94) unfilled.
    {
        let charsi = control.npc(0x9a).unwrap();
        charsi.trading = true;
        charsi.store_filled = true;
    }
    let (w, h) = store::store_grid(t).expect("NPC inventory record 5");
    let per_page = (w / usize::from(axe_row.inv_width())) * (h / usize::from(axe_row.inv_height()));
    assert!(per_page > 0);
    let mut next_guid = 100u32;
    {
        let charsi = control.npc(0x9a).unwrap();
        // Fill both trade pages (page 1 and page 2) with magic axes (quality 4), then overflow 2 more.
        for i in 0..(per_page * 2) {
            let quality = if i < 2 { 2 } else { 4 };
            let stocked = store::stock_item(t, charsi, make_axe(next_guid, quality));
            assert_eq!(stocked, Some(next_guid));
            next_guid += 1;
        }
        assert!(charsi.overflow.is_empty());
        let ov1 = next_guid;
        next_guid += 1;
        let ov2 = next_guid;
        assert_eq!(store::stock_item(t, charsi, make_axe(ov1, 2)), None);
        assert_eq!(store::stock_item(t, charsi, make_axe(ov2, 2)), None);
        assert_eq!(charsi.overflow.len(), 2, "both excess items entered the overflow queue");
    }

    // Level-up adds one action-4 trade entry to Charsi only (Akara's store is not filled).
    store::refresh_gamble_for_all_npcs(&mut control, 7);
    assert!(control.npc(0x94).unwrap().overflow.is_empty());
    let charsi = control.npc(0x9a).unwrap();
    assert_eq!(charsi.overflow.len(), 3);
    assert!(matches!(charsi.overflow[0], store::QueueEntry::Trade { unit: 7, param: 1, action: 4 }));

    // First process: clears param, deletes the first magic item (index 2, guid 102, skipping normal 100 & 101),
    // places the head waiting item (ov2) onto the freed page, leaves ov1 waiting and keeps the Trade entry.
    let (deleted, placed) = store::process_item_queue(t, charsi);
    assert_eq!(deleted, vec![102]);
    assert_eq!(placed.len(), 1);
    let placed_item = charsi.items.iter().find(|i| i.guid == placed[0]).expect("placed in store");
    assert_ne!(placed_item.flags & flag::IDENTIFIED, 0, "placed overflow item is identified");
    // Trade entry stayed queued with param cleared to 0.
    assert!(matches!(charsi.overflow[0], store::QueueEntry::Trade { unit: 7, param: 0, action: 4 }));

    // Second process with param == 0 deletes nothing and places nothing (grid is full again).
    let (deleted2, placed2) = store::process_item_queue(t, charsi);
    assert!(deleted2.is_empty() && placed2.is_empty());
}

/// Resolve hireling sellers by act and check deterministic hiring rolls against installed tables.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_hireling_sellers_cover_acts_one_through_five() {
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open the installed archives");
    let data = crate::item::ground::LootData::load(&mut archives).unwrap();
    let strings = archives.load_strings().unwrap();
    let tables = super::NpcTables::load(&mut archives, &data.tables, &strings).expect("load npc tables");

    let cases: &[(i32, u8, i32, &str)] = &[
        (0x96, 0, 271, "Act I Kashya (Rogue Scout)"),
        (0xc6, 1, 338, "Act II Greiz (Desert Mercenary)"),
        (0xfc, 2, 359, "Act III Asheara (Iron Wolf)"),
        (0x203, 4, 561, "Act V Qual-Kehk (Barbarian)"),
    ];
    for &(npc_class, expected_act, expected_merc_class, label) in cases {
        assert!(super::HIRE_CLASSES.contains(&npc_class), "{label}: in HIRE_CLASSES");
        assert!(super::RESURRECT_CLASSES.contains(&npc_class), "{label}: in RESURRECT_CLASSES");
        assert_eq!(
            super::act_of(npc_class),
            Some(expected_act),
            "{label}: act_of mismatch"
        );
        let roll = super::rolls::roll_merc_stats(
            &tables.hirelings,
            true,
            24,
            0x1234_5678,
            i32::from(expected_act),
            0,
        )
        .unwrap_or_else(|| panic!("{label}: roll_merc_stats returned None"));
        let row = &tables.hirelings[roll.row];
        assert_eq!(row.class, expected_merc_class, "{label}: merc class");
        assert!(row.name_last >= row.name_first, "{label}: name range");
        assert!(roll.cost > 0 && roll.level >= 2, "{label}: invalid roll {roll:?}");
    }
    assert!(super::RESURRECT_CLASSES.contains(&0x16f), "Act IV Tyrael resurrects hirelings");
    assert!(!super::HIRE_CLASSES.contains(&0x16f), "Act IV Tyrael does not hire");
}

/// Single-row items scan columns from the right and taller items from the left. Both start at the
/// top and accept the first fit.
#[test]
fn non_player_grid_position_matches_expected_column_scans() {
    use super::store::find_grid_position_non_player as find;
    // An empty 10 x 4 store page.
    let mut cells = vec![false; 40];
    assert_eq!(find(&cells, 10, 4, 1, 1), Some((9, 0)), "1x1: the rightmost column, top row");
    assert_eq!(find(&cells, 10, 4, 2, 1), Some((8, 0)), "2x1: column 9 does not fit 2 wide");
    assert_eq!(find(&cells, 10, 4, 2, 3), Some((0, 0)), "2x3: the leftmost column");
    assert_eq!(find(&cells, 10, 4, 1, 4), Some((0, 0)));
    assert_eq!(find(&cells, 10, 4, 1, 5), None, "taller than the page");
    assert_eq!(find(&cells, 10, 4, 0, 1), None);
    // Occupy column 9 rows 0-1 and column 0 rows 0-2.
    for (x, y) in [(9, 0), (9, 1), (0, 0), (0, 1), (0, 2)] {
        cells[y * 10 + x] = true;
    }
    assert_eq!(find(&cells, 10, 4, 1, 1), Some((9, 2)), "1x1: rows before columns within column 9");
    assert_eq!(find(&cells, 10, 4, 1, 2), Some((1, 0)), "1x2: column 0 has one free row left");
    assert_eq!(find(&cells, 10, 4, 2, 2), Some((1, 0)));
    // Column-major: a free cell lower in column 1 wins over a free cell in row 0 of column 2.
    cells[10 + 1] = true;
    cells[1] = true;
    assert_eq!(find(&cells, 10, 4, 1, 2), Some((1, 2)), "column 1 rows 2-3 before column 2 row 0");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn zod_socketed_and_indestructible_charged_repair_rules() {
    use std::sync::Arc;

    use super::price::{PriceCtx, REPAIR, can_be_repaired, transaction_cost};
    use crate::item::generate::mode;
    use crate::item::ground::Loot;
    use crate::item::pickup::Status;
    use crate::item::stack::item_has_durability;

    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open the installed archives");
    let data = Arc::new(crate::item::ground::LootData::load(&mut archives).unwrap());
    let strings = archives.load_strings().unwrap();
    let npc = super::NpcTables::load(&mut archives, &data.tables, &strings).expect("load npc tables");
    let t = &data.tables;
    let charsi = 0x9a;
    let ctx = PriceCtx { player_level: 70, reduced_prices: 0, difficulty: 0, quest: &|_, _| false };

    let make = |guid: u32, code: &[u8; 4], item_mode: u8| {
        let class = t.class_from_code(u32::from_le_bytes(*code)).expect("item class");
        let row = t.item(class).unwrap();
        let mut item = bare(class, row.code(), row.item_type(), 2);
        item.guid = guid;
        item.mode = item_mode;
        item.body_loc = if item_mode == mode::EQUIPMENT { 4 } else { 0 };
        item
    };

    // 1. Damaged non-ethereal 1os Crystal Sword before and after socketing a Zod rune ("r33 ").
    let mut sword = make(100, b"crs ", mode::EQUIPMENT);
    sword.flags |= flag::SOCKETED;
    sword.set(stat::ITEM_NUMSOCKETS, 1);
    sword.set(stat::MAXDURABILITY, 20);
    sword.set(stat::DURABILITY, 5);
    assert!(item_has_durability(t, &sword));
    assert!(can_be_repaired(t, &sword));
    assert!(store::needs_repair(t, &sword));
    assert!(transaction_cost(t, &npc, &ctx, &sword, charsi, REPAIR) > 0);

    let zod = make(101, b"r33 ", mode::CURSOR);
    let mut loot = Loot::new(Arc::clone(&data), 77);
    loot.inventory(0).items = vec![sword, zod];
    let mut pkt = vec![0x28];
    pkt.extend_from_slice(&101u32.to_le_bytes());
    pkt.extend_from_slice(&100u32.to_le_bytes());
    assert_eq!(loot.socket_item(0, &pkt, false), Status::Ok);
    let mut sword = loot.inventory(0).items.iter().find(|i| i.guid == 100).unwrap().clone();
    assert_eq!(sword.socketed.len(), 1);

    assert!(!item_has_durability(t, &sword), "Zod socket filler makes the item indestructible");
    assert!(!can_be_repaired(t, &sword), "excluded from single-item NPC repair");
    assert!(!store::needs_repair(t, &sword), "excluded from Repair All");
    assert_eq!(transaction_cost(t, &npc, &ctx, &sword, charsi, REPAIR), 0);
    assert!(store::repair_item(t, &mut sword).sent.is_empty());
    assert_eq!(sword.stat(stat::DURABILITY), 5);

    // 2. Indestructible charged item (damaged durability): full charges do not trigger repair,
    // while missing charges allow recharge without charging based on missing durability.
    let teleport = (54 << 6) | 1;
    let mut charged_zod = sword.clone();
    charged_zod.mods.push(charges(&[(teleport, (20 << 8) | 20)]));
    assert!(!can_be_repaired(t, &charged_zod));
    assert!(!store::needs_repair(t, &charged_zod));
    assert_eq!(transaction_cost(t, &npc, &ctx, &charged_zod, charsi, REPAIR), 0);

    charged_zod.mods[0].set(204, teleport, (20 << 8) | 5);
    assert!(can_be_repaired(t, &charged_zod));
    assert!(store::needs_repair(t, &charged_zod));
    let damaged_cost = transaction_cost(t, &npc, &ctx, &charged_zod, charsi, REPAIR);
    let mut full_dur_zod = charged_zod.clone();
    full_dur_zod.set(stat::DURABILITY, 20);
    let full_dur_cost = transaction_cost(t, &npc, &ctx, &full_dur_zod, charsi, REPAIR);
    assert_eq!(damaged_cost, full_dur_cost, "missing durability does not add repair cost on an indestructible charged item");

    // Contrast with a non-indestructible charged sword: missing durability does increase cost.
    let mut durable_charged = make(102, b"crs ", mode::EQUIPMENT);
    durable_charged.set(stat::MAXDURABILITY, 20);
    durable_charged.set(stat::DURABILITY, 20);
    durable_charged.mods.push(charges(&[(teleport, (20 << 8) | 5)]));
    let durable_full = transaction_cost(t, &npc, &ctx, &durable_charged, charsi, REPAIR);
    durable_charged.set(stat::DURABILITY, 5);
    let durable_damaged = transaction_cost(t, &npc, &ctx, &durable_charged, charsi, REPAIR);
    assert!(durable_damaged > durable_full);
}
