use super::*;
use crate::item::affix::mod_total;
use crate::item::drop::{DropConditions, VictimKind::*, quality};
use crate::item::tc::{ParsedTc, TcEntry, TC_UNIQUE};
use crate::live_handoff::{ClassTables, LiveGame};

mod colossal;

fn victim(kind: VictimKind) -> Victim {
    Victim {
        class_id: 0, level: 50, pos: (20, 20), room: Some(1),
        monstats_flags: [0x44, 0, 0, 0], treasure: [[1, 2, 3, 4]; 3],
        tc_quest_id: 6, tc_quest_cp: 5, kind, playercount: Some(1), object: false,
    }
}

#[test]
fn installed_native_sunder_drops_from_ordinary_monsters_and_heralds() {
    for variable in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"] {
        let Some(paths) = std::env::var_os(variable) else { continue };
        for path in std::env::split_paths(&paths) {
            let mut source = DataSource::open_native_d2r(&path).unwrap();
            let game = LiveGame { difficulty: 2, expansion: true, multiplayer: true };
            let class = ClassTables::read(&mut source).unwrap().rules(5, game).unwrap().class;
            let monster = Victim {
                class_id: class.id, level: 75, monstats_flags: class.flags, treasure: class.treasure,
                tc_quest_id: class.tc_quest_id, tc_quest_cp: class.tc_quest_cp, ..victim(Normal)
            };
            let data = Arc::new(LootData::load(&mut source).unwrap());
            check_ordinary_sunder(&data, monster);
            check_herald_sunders(&data, monster);
        }
    }
}

fn check_ordinary_sunder(data: &Arc<LootData>, monster: Victim) {
    let game = DropGame { expansion: true, difficulty: 2, player_count: 1, party_in_level: 1, closed_non_ladder: false };
    // The monster rolls Good, Jewelry, then a grand charm. Only the quality
    // roll depends on Magic Find. The game seed selects the unique variant.
    for desecrated in [false, true] {
        for (level, magic_find) in [(75, 0), (74, 800), (75, 800)] {
            let mut loot = Loot::new(Arc::clone(data), 7);
            let mut map = drop_spot::open_area(1, (0, 0), 100);
            let mut seed = Seed::from_initial(2_411_713);
            let killer = Killer { is_player: true, magic_find, gold_bonus: 0, quest_record: None };
            let conditions = DropConditions { open_host: true, desecrated, ..Default::default() };
            let victim = Victim { level, ..monster };
            let drops = loot.decide_drops_with(&mut map, &game, &victim, Some(&killer), &mut seed, conditions);
            assert_eq!(drops.len(), 1);
            let item = &loot.items[drops[0]].item;
            assert_eq!((item.code.to_le_bytes(), item.item_level), (*b"cm3 ", level));
            if magic_find == 0 {
                assert_ne!(item.quality, quality::UNIQUE);
            } else if level < 75 {
                // Gheed's is the only candidate. Original Sunders cannot spawn.
                assert_eq!((item.quality, item.file_index), (quality::UNIQUE, 359));
            } else {
                assert_eq!((item.quality, item.file_index, mod_total(item, 192)), (quality::UNIQUE, 431, 300));
            }
        }
    }
}

fn check_herald_sunders(data: &Arc<LootData>, monster: Victim) {
    // Both base picks and each available extra pick land on distinct
    // named charms. They bypass the ordinary grand charm quality roll.
    let expected = [(428, 189), (431, 192), (430, 191), (426, 187)];
    for (level, herald_tier, herald_treasure_level, picks) in [
        (75, 1, 0, 2), (75, 2, 3, 2), (75, 3, 6, 3), (75, 4, 9, 3), (75, 5, 12, 4),
        // A better treasure class does not raise the level of the item.
        (74, 5, 12, 0),
    ] {
        for players in [1, 8] {
            let game = DropGame { expansion: true, difficulty: 2, player_count: players, party_in_level: players, closed_non_ladder: false };
            let victim = Victim { level, kind: Unique, playercount: Some(players), ..monster };
            let conditions = DropConditions {
                open_host: true, desecrated: true, herald_tier, herald_treasure_level, ..Default::default()
            };
            let killer = Killer { is_player: true, magic_find: 0, gold_bonus: 0, quest_record: None };
            let mut loot = Loot::new(Arc::clone(data), 7);
            let mut map = drop_spot::open_area(1, (0, 0), 100);
            let mut seed = Seed::from_words(4_149_721_618, 670);
            let drops = loot.decide_drops_with(&mut map, &game, &victim, Some(&killer), &mut seed, conditions);
            let charms: Vec<_> = drops.iter().map(|&i| &loot.items[i].item)
                .filter(|item| item.quality == quality::UNIQUE && item.code.to_le_bytes() == *b"cm3 ").collect();
            assert_eq!(charms.len(), picks, "level {level}, tier {herald_tier}, players {players}");
            for (item, (index, stat)) in charms.into_iter().zip(expected) {
                assert_eq!((item.file_index, item.item_level), (index, level));
                assert_eq!(mod_total(item, stat), 300);
            }
        }
    }
}

#[test]
fn native_treasure_columns_fallback_and_quest_precedence() {
    let mut monsters = [0; 4 + 0x20];
    monsters[0] = 1;
    monsters[4] = 5;
    monsters[4 + 8 + 2] = 6;
    monsters[4 + 16 + 4] = 7;
    monsters[4 + 16 + 6] = 8;
    let bosses = [1, 0, 0, 0, 0, 0, 9, 0, 0, 0];
    let mut tcs = TreasureClasses::default();
    tcs.native_monsters = Some(native::MonsterTreasure::parse(&monsters, &bosses).unwrap());
    let mut ctx = DropContext {
        expansion: true,
        conditions: DropConditions { desecrated: true, boss_row: Some(0), ..Default::default() },
        ..Default::default()
    };
    for (difficulty, kind, id) in [
        (0, Normal, 5), (1, Champion, 6), (2, Unique, 7), (2, SuperUnique(None), 7),
        (1, SuperUnique(Some(12)), 9), (2, SuperUnique(Some(12)), 12),
        (2, Normal, 1), (0, Champion, 2), (1, Unique, 3),
    ] {
        ctx.difficulty = difficulty;
        assert_eq!(victim(kind).treasure_and_level(&tcs, &ctx, None), (id, 50));
    }
    ctx.difficulty = 2;
    ctx.conditions.herald_tier = 3;
    assert_eq!(victim(Unique).treasure_and_level(&tcs, &ctx, None), (8, 50));
    ctx.conditions.herald_treasure_level = 6;
    assert_eq!(victim(Unique).treasure_and_level(&tcs, &ctx, None), (8, 56));
    ctx.conditions.herald_treasure_level = 0;
    for bit in [0, 1, 5, 13, 15] {
        let mut record = [0; 48];
        record[6] = 1 << bit;
        let killer = Killer { is_player: true, magic_find: 0, gold_bonus: 0, quest_record: Some(record) };
        let expected = if bit == 13 { 4 } else { 8 };
        assert_eq!(victim(Unique).treasure_and_level(&tcs, &ctx, Some(&killer)), (expected, 50));
    }
    ctx.conditions.desecrated = false;
    assert_eq!(victim(Unique).treasure_and_level(&tcs, &ctx, None), (3, 0));
    ctx.conditions.desecrated = true;
    assert_eq!(victim(Unique).treasure_and_level(&TreasureClasses::default(), &ctx, None), (3, 0));
}

#[test]
#[ignore = "requires installed native data via D2_SERVER_TEST_DATA_D2R"]
fn native_treasure_installed_upgrades_and_find_item() {
    let roots = std::env::var_os("D2_SERVER_TEST_DATA_D2R").expect("D2_SERVER_TEST_DATA_D2R");
    for path in std::env::split_paths(&roots) {
        let mut source = DataSource::open_native_d2r(&path).unwrap();
        let data = LootData::load(&mut source).unwrap();
        let ctx = DropContext {
            expansion: true, difficulty: 2,
            conditions: DropConditions { desecrated: true, boss_row: Some(6), ..Default::default() },
            ..Default::default()
        };
        let tcs = &data.tcs;
        let upgraded = |victim: Victim| {
            let (id, level) = victim.treasure_and_level(tcs, &ctx, None);
            tcs.by_level(id, level).unwrap()
        };
        let countess = Victim { class_id: 45, level: 95, ..victim(SuperUnique(Some(1))) };
        assert_eq!(Some(upgraded(countess)), tcs.find("Countess (H) Desecrated E"));
        let champion = Victim { class_id: 19, level: 85, ..victim(Champion) };
        let tc = upgraded(champion);
        assert_eq!(Some(tc), tcs.find("Act 5 (H) Champ C Desecrated"));
        let sunder = &tcs.classes[tcs.find("Sunder Charms").unwrap()];
        assert!(!sunder.rule.allows(&ctx));
        let mut herald = ctx;
        herald.conditions.open_host = true;
        herald.conditions.herald_tier = 1;
        assert!(sunder.rule.allows(&herald));
        assert_eq!(sunder.entries.len(), 6);
        assert!(sunder.entries.iter().all(|e| e.flags == TC_UNIQUE && e.item_link_node_id > 0));

        // The champion wrapper leads to an item pick and two potion picks.
        let game = DropGame { expansion: true, difficulty: 2, player_count: 1, party_in_level: 1, closed_non_ladder: false };
        let mut loot = Loot::new(Arc::new(data), 77);
        let mut map = drop_spot::open_area(1, (0, 0), 100);
        let mut seed = Seed::from_words(0, 1);
        let items = loot.decide_drops_with(&mut map, &game, &champion, None, &mut seed, ctx.conditions);
        assert_eq!(items.len(), 3);
        assert!(items.iter().all(|&id| loot.items[id].item.item_level == champion.level));

        // Isolate the Find Item NoDrop override from quality RNG.
        let data = Arc::get_mut(&mut loot.data).unwrap();
        let potion = data.tables.class_from_code(u32::from_le_bytes(*b"hp1 ")).unwrap();
        data.tcs.classes[tc] = ParsedTc {
            picks: 1, nodrop: 4, total_expansion: 1,
            entries: vec![TcEntry { item_class_id: potion as i16, ..Default::default() }],
            ..data.tcs.classes[tc].clone()
        };
        let mut seed = Seed::from_words(0, 129);
        for item_find in [false, true] {
            let conditions = DropConditions { item_find, ..ctx.conditions };
            let items = loot.decide_drops_with(&mut map, &game, &champion, None, &mut seed, conditions);
            assert_eq!(items.len(), 1);
            let item = &loot.items[items[0]].item;
            assert_eq!((item.class_id, item.item_level), (potion, champion.level));
        }
        Arc::get_mut(&mut loot.data).unwrap().tcs.classes[tc].rule.no_always_spawn = true;
        let mut seed = Seed::from_words(0, 1);
        let find = DropConditions { item_find: true, ..ctx.conditions };
        assert!(loot.decide_drops_with(&mut map, &game, &champion, None, &mut seed, find).is_empty());
    }
}
