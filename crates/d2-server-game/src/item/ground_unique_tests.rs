//! Direct equipment drops and monster treasure in separate act rooms of one game.

use std::{path::PathBuf, sync::Arc};

use super::{
    drop::{VictimKind, quality},
    generate::{drop_context, flag, stat},
    ground::{DropGame, GroundItem, Loot, LootData, Victim},
    tc::{ParsedTc, TC_UNIQUE, TcEntry},
};
use crate::{
    data_source::DataSource,
    path::{CollisionMap, RoomGrid},
    seed::{Seed, streams::UnitType},
    unit_guids::UnitGuids,
};

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn direct_and_treasure_drops_share_unique_history_across_acts() {
    let dir = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
    let mut archives = DataSource::open_legacy(&dir, true).unwrap();
    let mut data = LootData::load(&mut archives).unwrap();
    // Keep the stand/rack's automatic quality and force the first tier to succeed.
    for ratio in &mut data.tables.ratios {
        ratio.unique = [1, 1, 0];
    }
    let mut map = CollisionMap {
        rooms: vec![RoomGrid::new(90, 90, 40, 40, false); 2],
        room_acts: vec![0, 1],
        adjacent: vec![vec![0], vec![1]],
        ..Default::default()
    };
    let game = DropGame { expansion: true, difficulty: 0, player_count: 1, party_in_level: 1, closed_non_ladder: false };
    let guids = UnitGuids::default();
    guids.set(UnitType::Item, 900);
    let mut loot = Loot::new(Arc::new(data), 77);
    loot.guids = Some(guids.clone());
    let mut stream = loot.rng.game();
    let mut monster_seed = Seed::from_initial(42);
    let mut expected = vec![0u32; loot.unique_spawn.len()];

    // Each base has one enabled unique. Toggle just the exception flags on the controls.
    for (n, (code, source, direct_first, repeatable, quest)) in [
        (*b"cap ", 0x68, true, false, false),
        (*b"hax ", 0x6a, false, false, false),
        (*b"lsd ", 0x6a, true, true, false),
        (*b"buc ", 0x68, true, false, true),
    ].into_iter().enumerate() {
        let data = Arc::get_mut(&mut loot.data).unwrap();
        let code = u32::from_le_bytes(code);
        let class = data.tables.class_from_code(code).unwrap();
        let index = data.tables.uniques.iter().position(|u| u.code == code && u.row[0x2c] & 1 != 0).unwrap();
        assert_eq!(data.tables.uniques[index].row[0x2c] & 2, 0);
        if repeatable {
            data.tables.uniques[index].row[0x2c] |= 2;
        }
        if quest {
            data.tables.items[class as usize].0[0x12a] = 1;
        }
        let tc = data.tcs.classes.len() as i16;
        data.tcs.classes.push(ParsedTc {
            picks: 1, total_expansion: 1,
            entries: vec![TcEntry { item_class_id: class as i16, item_link_node_id: index as i16, flags: TC_UNIQUE, ..Default::default() }],
            ..Default::default()
        });
        let at = (100 + 4 * n as i32, 100);
        let victim = Victim {
            class_id: 0, level: 87, pos: at, room: Some(1), monstats_flags: [0; 4],
            treasure: [[tc, 0, 0, 0]; 3], tc_quest_id: 0, tc_quest_cp: 0,
            kind: VictimKind::Normal, playercount: None, object: false,
        };
        for (turn, direct) in [direct_first, !direct_first, true].into_iter().enumerate() {
            // Repeatable rows skip marking, but an existing mark still blocks a non-quest base.
            if repeatable && turn == 2 {
                loot.unique_spawn[index >> 5] |= 1 << (index & 31);
                expected[index >> 5] |= 1 << (index & 31);
            }
            let next = loot.items.len();
            if direct {
                let (room, pos) = loot.find_best_spot(&map, Some(0), at).unwrap();
                // Quest bases skip the automatic quality roll.
                let tier = if quest { quality::UNIQUE } else { quality::INVALID };
                let ctx = drop_context(class, tier, -1, 0x40, source, victim.level, pos, true, 0);
                let item = loot.generate_ground_item(&ctx).unwrap();
                loot.put_on_ground(&mut map, GroundItem::new(item, Some(room)));
            } else {
                assert_eq!(loot.decide_drops(&mut map, &game, &victim, None, &mut monster_seed), [next]);
            }
            let ground = &loot.items[next];
            assert_eq!(ground.room, Some(if direct { 0 } else { 1 }));
            let item = &ground.item;
            assert_eq!(item.guid, 901 + next as u32);
            assert_eq!(guids.last(UnitType::Item), item.guid);
            assert_eq!((item.init_seed, item.mod_seed), (stream.draw(), stream.draw()));
            assert_eq!(loot.rng.game(), stream);
            if turn == 0 || (repeatable && turn == 1) || quest {
                assert_eq!((item.quality, item.file_index), (quality::UNIQUE, index as i32));
            } else {
                assert_eq!((item.quality, item.file_index), (quality::RARE, -1));
                let max = 3 * i32::from(loot.data.tables.item(class).unwrap().durability());
                assert_eq!(item.stat(stat::MAXDURABILITY), if item.flags & flag::ETHEREAL != 0 { max / 2 + 1 } else { max });
            }
            if !repeatable {
                expected[index >> 5] |= 1 << (index & 31);
            }
            assert_eq!(loot.unique_spawn, expected);
        }
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn closed_non_ladder_excludes_ladder_only_uniques_while_open_and_ladder_allow_them() {
    let dir = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
    let mut archives = DataSource::open_legacy(&dir, true).unwrap();
    let mut data = LootData::load(&mut archives).unwrap();
    for ratio in &mut data.tables.ratios {
        ratio.unique = [1, 1, 0];
    }

    // Find a base item whose spawnable uniques are exclusively ladder-only (bit 3 in flags).
    let (ladder_index, code, class) = data
        .tables
        .uniques
        .iter()
        .enumerate()
        .find_map(|(idx, u)| {
            let spawnable = u.row[0x2C] & 1 != 0;
            let ladder_only = u.row[0x2C] & 8 != 0;
            if !spawnable || !ladder_only {
                return None;
            }
            let any_non_ladder = data
                .tables
                .uniques
                .iter()
                .any(|other| other.code == u.code && other.row[0x2C] & 1 != 0 && other.row[0x2C] & 8 == 0);
            if any_non_ladder {
                return None;
            }
            let class = data.tables.class_from_code(u.code)?;
            Some((idx, u.code, class))
        })
        .expect("a ladder-only unique base in installed uniqueitems.bin");
    let tc = data.tcs.classes.len() as i16;
    data.tcs.classes.push(ParsedTc {
        picks: 1,
        total_expansion: 1,
        entries: vec![TcEntry { item_class_id: class as i16, item_link_node_id: ladder_index as i16, flags: TC_UNIQUE, ..Default::default() }],
        ..Default::default()
    });
    let shared = Arc::new(data);
    let mut map = CollisionMap {
        rooms: vec![RoomGrid::new(90, 90, 40, 40, false)],
        room_acts: vec![0],
        adjacent: vec![vec![0]],
        ..Default::default()
    };
    let victim = Victim {
        class_id: 0,
        level: 99,
        pos: (100, 100),
        room: Some(0),
        monstats_flags: [0; 4],
        treasure: [[tc, 0, 0, 0]; 3],
        tc_quest_id: 0,
        tc_quest_cp: 0,
        kind: VictimKind::Normal,
        playercount: None,
        object: false,
    };

    // Closed non-ladder realm games exclude ladder-only unique rows and fall back to rare.
    let mut closed_loot = Loot::new(Arc::clone(&shared), 77);
    let closed_game = DropGame { expansion: true, difficulty: 2, player_count: 1, party_in_level: 1, closed_non_ladder: true };
    let mut seed = Seed::from_initial(42);
    let created = closed_loot.decide_drops(&mut map, &closed_game, &victim, None, &mut seed);
    assert_eq!(created.len(), 1);
    let closed_item = &closed_loot.items[created[0]].item;
    assert_eq!(closed_item.code, code);
    assert_eq!(closed_item.quality, quality::RARE);
    assert_eq!(closed_item.file_index, -1);

    // TCP/IP, Open, and Ladder realm games allow the ladder-only unique.
    let mut open_map = CollisionMap {
        rooms: vec![RoomGrid::new(90, 90, 40, 40, false)],
        room_acts: vec![0],
        adjacent: vec![vec![0]],
        ..Default::default()
    };
    let mut open_loot = Loot::new(Arc::clone(&shared), 77);
    let open_game = DropGame { expansion: true, difficulty: 2, player_count: 1, party_in_level: 1, closed_non_ladder: false };
    let mut seed = Seed::from_initial(42);
    let created = open_loot.decide_drops(&mut open_map, &open_game, &victim, None, &mut seed);
    assert_eq!(created.len(), 1);
    let open_item = &open_loot.items[created[0]].item;
    assert_eq!(open_item.code, code);
    assert_eq!(open_item.quality, quality::UNIQUE);
    assert_eq!(open_item.file_index, ladder_index as i32);
}
