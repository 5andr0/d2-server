//! Quest chests and the Viper altar force magic quality on a single treasure roll.

use std::sync::Arc;

use super::{WorldSource, class_with, installed, operate, operate_once};
use crate::{
    item::{drop::quality, drop_spot::open_area, tc::{ParsedTc, TcEntry}},
    seed::Seed,
    world::{object_effects::drain_object_requests, object_effects_tests::build_world_area_game},
};

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn chest_updates_follow_the_landing_room_and_the_opening_sequence() {
    use crate::{egress::frame::STATE_IN_GAME, live_quest_tests::queued_frames, path::RoomGrid, world::host::flush_object_updates};
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

    #[derive(Debug, PartialEq)]
    enum Update { Open, Drop(u32) }

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let (x, y) = area.st.units[0].pos;
    let mut map = open_area(room, (x - 32, y - 62), 64);
    let far = map.add_room(RoomGrid::new(x - 32, y + 2, 64, 32, false));
    map.adjacent[room].push(far);
    map.adjacent.push(vec![far, room]);
    *area.map_mut() = map;
    game.clients[0].connection_state = STATE_IN_GAME;
    world.rooms[room].level = 37;
    area.st.rules.expansion = true;
    area.st.rules.difficulty = 0;
    let data = Arc::get_mut(&mut area.st.loot.as_mut().unwrap().data).unwrap();
    let tc = data.tcs.find("Act 1 Chest C").unwrap();
    let potion = data.tables.class_from_code(u32::from_le_bytes(*b"hp1 ")).unwrap();
    data.tcs.classes[tc] = ParsedTc {
        picks: 1,
        total_expansion: 1,
        entries: vec![TcEntry { item_class_id: potion as i16, ..Default::default() }],
        ..Default::default()
    };

    for (op, at, far_first) in [
        (operate::OPEN_SPARKLY_CHEST, [x - 16, y - 15], false),
        (operate::OPEN_SPARKLY_CHEST, [x - 16, y], true),
        (operate::CUBE_CHEST, [x, y], false),
        (operate::KHALIM_EYE_CHEST, [x + 16, y - 15], false),
    ] {
        let client = &mut game.clients[0];
        client.queue = Default::default();
        client.adjacent_rooms = vec![room as u32, far as u32];
        if far_first {
            client.adjacent_rooms.reverse();
        }
        let class = class_with(&world, op);
        let guid = world.create_object(area.map_mut(), class, at, room, 0).unwrap();
        if op == operate::OPEN_SPARKLY_CHEST {
            let chest = world.object_mut(guid).unwrap();
            chest.spark = 0;
            chest.shrine = 0;
            chest.drop_code = 0;
            *world.population.control_seed() = Seed::from_words(0, 25);
        }
        let first = area.st.loot.as_ref().unwrap().items.len();
        assert!(operate_once(&mut world, area.map_mut(), guid).result);
        drain_object_requests(&mut world, &mut area, &mut game).unwrap();
        flush_object_updates(&mut world, &mut game);
        let drops = &area.st.loot.as_ref().unwrap().items[first..];
        let landing = if at[1] == y { far } else { room };
        assert_eq!(drops[0].room, Some(landing as u32));
        let codes: Vec<_> = drops.iter().map(|g| g.item.code.to_le_bytes()).collect();
        match op {
            operate::CUBE_CHEST => {
                assert_eq!(codes[..2], [*b"box ", *b"hp1 "]);
                assert!((7..=11).contains(&codes.len()) && codes[2..].iter().all(|c| c == b"gld "));
            }
            operate::KHALIM_EYE_CHEST => {
                assert_eq!(codes[codes.len() - 2..], [*b"qey ", *b"hp1 "]);
                assert!((7..=11).contains(&codes.len()) && codes[..codes.len() - 2].iter().all(|c| c == b"gld "));
            }
            _ => assert_eq!(codes, [*b"hp1 "]),
        }
        let mut expected = Vec::new();
        for &held in &game.clients[0].adjacent_rooms {
            if held == room as u32 && op == operate::OPEN_SPARKLY_CHEST {
                expected.push(Update::Open);
            }
            expected.extend(drops.iter().rev().filter(|g| g.room == Some(held)).map(|g| Update::Drop(g.item.guid)));
            if held == room as u32 && op != operate::OPEN_SPARKLY_CHEST {
                expected.push(Update::Open);
            }
        }
        area.game_loop(&mut game).unwrap();
        let sent: Vec<_> = queued_frames(&game.clients[0]).iter().filter_map(|packet| match ServerMessage::decode(packet).ok()? {
            ServerMessage::Cast(CastPacket::ObjectState { unit_id, .. }) if unit_id == guid => Some(Update::Open),
            ServerMessage::ItemWorld(item) if item.action == 0 => Some(Update::Drop(item.item_id)),
            _ => None,
        }).collect();
        assert_eq!(sent, expected, "operate {op} at {at:?}");
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn the_viper_altar_completion_sound_precedes_the_opening_state() {
    use crate::{egress::frame::STATE_IN_GAME, live_quest_tests::queued_frames, world::host::flush_object_updates};
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let (x, y) = area.st.units[0].pos;
    *area.map_mut() = open_area(room, (x - 30, y - 30), 60);
    game.clients[0].connection_state = STATE_IN_GAME;
    let class = class_with(&world, operate::TAINTED_SUN_ALTAR);
    let altar = world.create_object(area.map_mut(), class, [x + 2, y], room, 0).unwrap();
    assert!(operate_once(&mut world, area.map_mut(), altar).result);
    drain_object_requests(&mut world, &mut area, &mut game).unwrap();
    flush_object_updates(&mut world, &mut game);
    area.game_loop(&mut game).unwrap();

    let updates: Vec<_> = queued_frames(&game.clients[0]).iter().filter_map(|packet| match ServerMessage::decode(packet).ok()? {
        ServerMessage::PlaySound(sound) if sound.unit_id == game.clients[0].guid && sound.sound == 0x34 => Some("completion"),
        ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode: 1, .. }) if unit_id == altar => Some("opening"),
        _ => None,
    }).collect();
    assert_eq!(updates, ["completion", "opening"]);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn quest_chests_skip_the_ordinary_quality_draw_and_never_retry() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let (x, y) = area.st.units[0].pos;
    *area.map_mut() = open_area(room, (x - 30, y - 30), 60);
    // Catacombs Level 4 selects tier C and is high enough for a unique cap.
    world.rooms[room].level = 37;
    area.st.rules.expansion = true;
    area.st.rules.difficulty = 0;

    // Use one unflagged pick, distinct from the quest rewards and gold.
    let data = &area.st.loot.as_ref().unwrap().data;
    let cap = data.tables.class_from_code(u32::from_le_bytes(*b"cap ")).unwrap();
    let tc = data.tcs.find("Act 1 Chest C").unwrap();
    let cases = [
        (operate::CUBE_CHEST, Some(quality::MAGIC)),
        (operate::SCROLL_CHEST, Some(quality::MAGIC)),
        (operate::STAFF_CHEST, Some(quality::MAGIC)),
        (operate::TAINTED_SUN_ALTAR, Some(quality::MAGIC)),
        (operate::KHALIM_HEART_CHEST, Some(quality::MAGIC)),
        (operate::KHALIM_EYE_CHEST, Some(quality::MAGIC)),
        (operate::KHALIM_BRAIN_CHEST, Some(quality::MAGIC)),
        (operate::OPEN_SPARKLY_CHEST, Some(quality::UNIQUE)),
        (operate::KHALIM_EYE_CHEST, None),
    ];
    for (i, (op, expected)) in cases.into_iter().enumerate() {
        let class = class_with(&world, op);
        let at = [x - 16 + (i as i32 % 3) * 16, y - 16 + (i as i32 / 3) * 16];
        let unit = world.population.units.len();
        let guid = world.create_object(area.map_mut(), class, at, room, 0).unwrap();
        if op == operate::OPEN_SPARKLY_CHEST {
            // Unlocked, untrapped and ordinary. Pass the separate drop gate.
            let chest = world.object_mut(guid).unwrap();
            chest.spark = 0;
            chest.shrine = 0;
            *world.population.control_seed() = Seed::from_words(0, 25);
        }
        let loot = area.st.loot.as_mut().unwrap();
        Arc::get_mut(&mut loot.data).unwrap().tcs.classes[tc] = ParsedTc {
            picks: 1,
            total_expansion: 1,
            // With NoDrop 1 the first pick misses and a retry would pick the cap.
            nodrop: i32::from(expected.is_none()),
            entries: vec![TcEntry { item_class_id: cap as i16, ..Default::default() }],
            ..Default::default()
        };
        let before = loot.items.len();
        // The pick leaves (0, 1). Only an ordinary chest draws again for quality,
        // rolling 1 on the unique check.
        world.population.units[unit].seed = Seed::from_words(1, 0x9539_6f3b);
        assert!(operate_once(&mut world, area.map_mut(), guid).result);
        drain_object_requests(&mut world, &mut area, &mut game).unwrap();
        assert_ne!(world.object(guid).unwrap().mode, 0, "operate {op}");
        let seed = if op == operate::OPEN_SPARKLY_CHEST { (1, 0) } else { (0, 1) };
        assert_eq!(world.population.units[unit].seed.words(), seed, "operate {op}");
        let drops = &area.st.loot.as_ref().unwrap().items[before..];
        let mut caps = drops.iter().filter(|drop| drop.item.class_id == cap);
        assert_eq!(caps.next().map(|drop| drop.item.quality), expected, "operate {op}");
        assert!(caps.next().is_none(), "extra cap for operate {op}");
    }
}
