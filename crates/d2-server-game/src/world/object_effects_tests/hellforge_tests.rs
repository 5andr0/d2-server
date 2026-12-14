use super::{Seed, WorldSource, build_world_area_game, installed, slot};
use crate::{egress::frame::STATE_IN_GAME, live_quest_tests::queued_frames, path::RoomGrid, quest::int, world::host::object_timers};
use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

#[derive(Debug, PartialEq)]
enum Update {
    Forge(u32),
    Drop(u32),
}

fn reward_passes(split: bool) {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let (px, y) = area.st.units[0].pos;
    let x = px - 10;
    let forge = world.create_object(area.map_mut(), 0x178, [x, y], room, 3).unwrap();
    world.object_mut(forge).unwrap().mode = 3;
    world.object_events.clear();
    world.set_object_event(forge, slot::QUEST_ACTIVATION, 1);

    // Leave the drop ring clear. Moving the boundary up to y + 4 puts only the rune
    // in the second room, which this client visits after the forge room.
    let far = (room + 1) % world.rooms.len();
    let edge = if split { 4 } else { 10 };
    let map = area.map_mut();
    map.rooms[room] = RoomGrid::new(x - 32, y - 32, 64, 32 + edge, false);
    map.rooms[far] = RoomGrid::new(x - 32, y + edge, 64, 32, false);
    map.adjacent[room] = vec![room, far];
    map.adjacent[far] = vec![far, room];
    game.clients[0].connection_state = STATE_IN_GAME;
    game.clients[0].adjacent_rooms = vec![room as u32, far as u32];
    area.st.rules.expansion = true;
    let quests = area.quests_mut().unwrap();
    let index = quests.find(int::FORGE).unwrap();
    let data = &mut quests.list[index].sp.a4q3;
    data.setup_update = true;
    data.drop_active = true;
    data.gem_quality = 4;
    data.items_to_drop = 1;
    let mut quest_seed = Seed::from_initial(7);
    quests.seed = quest_seed.clone();
    let mut item_seed = area.st.loot.as_ref().unwrap().rng.game();

    for frame in 1usize..=62 {
        game.clients[0].queue = Default::default();
        area.game_loop_with_objects(
            &mut game,
            &mut |_, _| Ok(()),
            &mut |_, _, _, _| {},
            &mut |area, game| object_timers(&mut world, area, game),
            &mut |_, _| Ok(()),
            &mut |_, _, _| Ok(()),
        ).unwrap();
        let sent: Vec<_> = queued_frames(&game.clients[0]).iter().filter_map(|packet| match ServerMessage::decode(packet).ok()? {
            ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode, .. }) if unit_id == forge => Some(Update::Forge(anim_mode)),
            ServerMessage::ItemWorld(item) if item.action == 0 => Some(Update::Drop(item.item_id)),
            _ => None,
        }).collect();
        let items = &area.st.loot.as_ref().unwrap().items;
        if matches!(frame, 1 | 21 | 41 | 61) {
            quest_seed.draw();
            let gem = (frame - 1) / 20;
            assert_eq!(items.len(), gem + 1 + usize::from(frame == 61));
            let mut expected = vec![Update::Drop(items[gem].item.guid), Update::Forge(4)];
            if frame == 61 {
                quest_seed.draw();
                let rune = &items[4];
                if split {
                    assert_eq!(rune.room, Some(far as u32));
                    expected.push(Update::Drop(rune.item.guid));
                } else {
                    assert_eq!(rune.room, Some(room as u32));
                    expected.insert(0, Update::Drop(rune.item.guid));
                }
            }
            assert_eq!(sent, expected, "frame {frame}");
        } else {
            assert!(sent.is_empty(), "frame {frame}: {sent:?}");
        }
        assert_eq!(area.quests().unwrap().seed, quest_seed, "frame {frame}");
    }
    assert!(world.object_events.iter().all(|e| e.guid != forge));
    let loot = area.st.loot.as_ref().unwrap();
    let items = &loot.items;
    assert!(items[..4].iter().all(|g| g.room == Some(room as u32)));
    let positions: Vec<_> = items.iter().map(|g| g.item.pos).collect();
    assert_eq!(positions, [(x + 2, y + 3), (x + 1, y + 3), (x + 3, y + 3), (x + 2, y + 2), (x + 2, y + 4)]);
    let codes: Vec<_> = items.iter().map(|g| g.item.code.to_le_bytes()).collect();
    assert_eq!(codes, [*b"gpv ", *b"gly ", *b"glw ", *b"gsr ", *b"r07 "]);
    for drop in items {
        assert_eq!((drop.item.init_seed, drop.item.mod_seed), (item_seed.draw(), item_seed.draw()));
    }
    assert_eq!(loot.rng.game(), item_seed);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn hellforge_rewards_precede_each_mode_update_newest_first() {
    reward_passes(false);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn hellforge_rune_in_the_next_room_follows_the_forge_update() {
    reward_passes(true);
}
