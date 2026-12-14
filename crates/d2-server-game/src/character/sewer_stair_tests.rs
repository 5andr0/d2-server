//! Kurast sewer lever, stairs and Khalim's Heart through the live command dispatcher.

use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

use super::super::itemtail_tests::messages;
use super::{
    LiveWorld, Peer, admit_pair,
    durance_stair_tests::{approach, check_room, click, populate, position, take_warp},
    player, quest_timer_tests, step,
};
use crate::{
    item::pickup::UNIT_ITEM,
    quest::{Request, code, int, qs, real, record_bytes, set},
    world::{generated::COMMITTED_MAP_SEED, object_ops::operate, portal::UNIT_OBJECT},
};

const ACT: u8 = 2;
const UPPER: i32 = 92;
const LOWER: i32 = 93;

fn object(world: &LiveWorld, level: i32, operation: u8) -> u32 {
    let act = &world.act_slot(ACT).world;
    act.objects.iter()
        .find(|o| act.rooms[o.room].level == level && o.shape.operate == operation)
        .unwrap_or_else(|| panic!("missing operation {operation} on level {level}"))
        .guid
}

fn pull_lever(world: &mut LiveWorld, peers: [Peer; 2], stair: u32) {
    let lever = object(world, UPPER, operate::SEWER_LEVER);
    let act = &world.act_slot(ACT).world;
    let handle = act.object(lever).unwrap();
    assert_eq!((handle.class, handle.shape.init, handle.mode), (0x16f, 42, 0));
    let duration = handle.shape.frame_cnt[1] >> 8;
    let door = act.object(stair).unwrap();
    assert_eq!((door.shape.init, door.mode), (41, 0));
    let data = &world.area.quests().unwrap().quest(int::KHALIM).sp.a3q2;
    assert!(data.sewer_stairs_initialized);
    assert_eq!(data.sewer_stairs_guid, stair);

    approach(world, UPPER, UNIT_OBJECT, lever);
    for peer in peers {
        world.flush(peer, false);
    }
    let start = world.game.frame;
    click(world, peers[0], UNIT_OBJECT, lever);
    let act = &world.act_slot(ACT).world;
    assert_eq!(act.object(lever).unwrap().mode, 1);
    for (kind, delay) in [(1, duration), (7, 30)] {
        assert!(act.object_events.iter().any(|e| e.guid == lever && e.kind == kind && e.at == start + delay));
    }
    // The witness remains in town. Each player gets their own record before event 9.
    for (client, peer) in peers.into_iter().enumerate() {
        let sent = messages(world, peer);
        let q = world.area.quests().unwrap();
        let record = record_bytes(&q.players[q.player_by_client(client).unwrap()].record);
        assert!(sent.windows(2).any(|pair| matches!(pair,
            [ServerMessage::QuestInfo(info), ServerMessage::UniqueEvent(event)]
                if info.unit_type == 6 && info.data == record && event.event == 9
        )));
    }

    approach(world, UPPER, UNIT_OBJECT, stair);
    for _ in 0..29 {
        step(world);
        for peer in peers {
            world.flush(peer, false);
        }
    }
    assert_eq!(world.game.frame, start + 29);
    assert_eq!(world.area.quests().unwrap().quest(int::KHALIM).sp.a3q2.sewer_stairs_update_mode, 2);
    assert_eq!(world.act_slot(ACT).world.object(stair).unwrap().mode, 0);
    let before = position(world);
    click(world, peers[0], UNIT_OBJECT, stair);
    assert_eq!(position(world), before);
    step(world);
    assert_eq!(world.game.frame, start + 30);
    assert_eq!(world.act_slot(ACT).world.object(stair).unwrap().mode, 2);
    assert_eq!(position(world), before);
    let opened = |m: &ServerMessage| matches!(m,
        ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode: 2, .. }) if *unit_id == stair
    );
    assert!(messages(world, peers[0]).iter().any(opened));
    assert!(!messages(world, peers[1]).iter().any(opened));
}

fn descend(world: &mut LiveWorld, peers: [Peer; 2], stair: u32) {
    let frame = world.game.frame;
    click(world, peers[0], UNIT_OBJECT, stair);
    let landing = position(world);
    assert_eq!(world.room_level(landing.0), Some(LOWER));
    assert_eq!(world.game.clients[0].unit_room, Some(landing.0 as u32));
    // A second click in this input batch must already be out of range of the old stair.
    click(world, peers[0], UNIT_OBJECT, stair);
    assert_eq!(position(world), landing);
    assert_eq!(world.game.frame, frame);
    assert!(!world.area.quests().unwrap().requests.iter().any(|r| matches!(r, Request::TakeRoomStairs { .. })));
    let hero = world.game.clients[0].guid;
    let exit = |m: &&ServerMessage| matches!(m,
        ServerMessage::Cast(CastPacket::PlayerHit { unit_id, hit_class: 1, hit_type: 0, .. }) if *unit_id == hero
    );
    let reveal = |m: &ServerMessage| matches!(m, ServerMessage::RoomAdd(r) if i32::from(r.area) == LOWER);
    for (client, peer) in peers.into_iter().enumerate() {
        let sent = messages(world, peer);
        assert_eq!(sent.iter().filter(exit).count(), usize::from(client == 0));
        assert_eq!(sent.iter().any(reveal), client == 0);
    }
    check_room(world, LOWER);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn sewer_lever_opens_at_frame_thirty_for_immediate_descent_heart_pickup_and_return() {
    let mut hero = player(1, b"Walker", 0);
    let mut witness = player(2, b"Witness", 0);
    hero.act = ACT;
    witness.act = ACT;
    hero.client.level = 25;
    let vitals = hero.client.unit.as_mut().unwrap();
    vitals.hitpoints = 1000 << 8;
    vitals.max_life = vitals.hitpoints;
    set(&mut hero.quest_record, real::ABLE_ACT3, qs::COMPLETED);
    let (mut world, peers) = admit_pair(hero, witness, COMMITTED_MAP_SEED);
    populate(&mut world, UPPER);
    let stair = object(&world, UPPER, operate::SEWER_STAIRS);
    pull_lever(&mut world, peers, stair);
    descend(&mut world, peers, stair);

    // Include every room when looking for the relic chest on the lower floor.
    world.stop_walk(0);
    quest_timer_tests::populate(&mut world, ACT, LOWER);
    let chest = object(&world, LOWER, operate::KHALIM_HEART_CHEST);
    approach(&mut world, LOWER, UNIT_OBJECT, chest);
    click(&mut world, peers[0], UNIT_OBJECT, chest);
    let loot = world.area.st.loot.as_ref().unwrap();
    let heart = code(b"qhr ");
    let drop = loot.items.iter().find(|g| g.item.code == heart).expect("Khalim's Heart");
    assert_eq!(world.room_level(drop.room.unwrap() as usize), Some(LOWER));
    let guid = drop.item.guid;
    approach(&mut world, LOWER, UNIT_ITEM, guid);
    for peer in peers {
        world.flush(peer, false);
    }
    click(&mut world, peers[0], UNIT_ITEM, guid);
    let loot = world.area.st.loot.as_mut().unwrap();
    assert!(!loot.items.iter().any(|g| g.item.guid == guid));
    assert!(loot.inventory(0).items.iter().any(|i| i.guid == guid && i.code == heart));
    let pickup = |m: &ServerMessage| matches!(m, ServerMessage::QuestItemState(s) if s.quest == int::KHALIM && s.state == 2);
    assert!(messages(&mut world, peers[0]).iter().any(pickup));
    assert!(!messages(&mut world, peers[1]).iter().any(pickup));

    take_warp(&mut world, peers[0], LOWER, UPPER);
    assert!(world.area.quests().unwrap().has_item(0, heart));
}
