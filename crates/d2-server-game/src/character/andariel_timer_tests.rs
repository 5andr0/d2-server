//! The Catacombs return portal shares a quest clock with the Sewers death notice.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};

use super::{LiveWorld, Peer, admit_pair, area_pos, messages, player, populate, relocate, step, ticks};
use super::super::{ConnectionId, PeerIdentity, STATE_IN_GAME, walk_pos};
use super::super::super::itemtail_tests::carried;
use crate::{
    item::{generate::mode, pickup::PAGE_INVENTORY},
    quest::{Target, int, qs, real, unit},
    world::{act45_live::find_spawnable_location, generated::TOWN_LEVEL, portal::TOWN_PORTAL},
};

const CATACOMBS: i32 = 37;
const SEWERS: i32 = 49;

fn boss(world: &mut LiveWorld, act: u8, level: i32, class: i32, quest: u8) -> Target {
    populate(world, act, level);
    let q = world.area.quests().unwrap();
    let boss = q.units.values().find(|u| {
        u.unit_type == unit::MONSTER && u.class == class && q.room_level(u.room) == Some(level)
    }).unwrap_or_else(|| panic!("missing class {class} on level {level}"));
    assert!(q.attached[&boss.unit()].contains(&quest));
    *boss
}

fn cast_scroll(world: &mut LiveWorld, owner: Peer) -> (u32, u32) {
    let loot = world.area.st.loot.as_mut().unwrap();
    let scroll = carried(loot, *b"tsc ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    let item_id = scroll.guid;
    loot.inventory(1).items.push(scroll);
    let (x, y) = walk_pos(world, 1);
    world.apply(owner, &ClientMessage::UseItem(c2s::UseItem { item_id, x, y }).encode());
    let (field, town) = world.act_slot(0).world.own_portals(1).expect("scroll portal");
    (field, town.expect("scroll return portal"))
}

fn portal_count(world: &LiveWorld, act: u8) -> usize {
    world.act_slot(act).world.objects.iter().filter(|o| o.class == TOWN_PORTAL).count()
}

fn notices(packets: &[ServerMessage]) -> Vec<(u8, u8, u8, u16)> {
    packets.iter().filter_map(|m| match m {
        ServerMessage::QuestItemState(s) if matches!(s.quest, int::ANDARIEL | int::RADAMENT) => Some((s.quest, s.flags, s.state, s.value)),
        _ => None,
    }).collect()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn andariel_opens_one_return_portal_while_radaments_timer_heads_the_list() {
    // Unit order skips the visitor in Act II. The first Catacombs player owns a
    // scroll portal, and the second gets the killing blow.
    let mut visitor = player(1, b"Sewer", 0);
    visitor.act = 1;
    let (mut world, [sewer, owner]) = admit_pair(visitor, player(2, b"Guide", 0), 0);
    let killer = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    let hero = player(3, b"Slayer", 0);
    world.admit(killer, hero.client.clone(), &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;
    let peers = [sewer, owner, killer];
    step(&mut world);

    let andy = boss(&mut world, 0, CATACOMBS, 156, int::ANDARIEL);
    for seat in [1, 2] {
        world.with_frame_state(|s, a, g| relocate(s, a, g, seat, andy.room.unwrap() as usize, [andy.x, andy.y])).unwrap().unwrap();
    }
    step(&mut world);
    let owned = cast_scroll(&mut world, owner);
    assert!(world.area.kill_scripted(andy.guid, 2));
    let q = world.area.quests().unwrap();
    let data = &q.quest(int::ANDARIEL).sp.a1q6;
    assert_eq!((data.andariel_guid, data.death_counter), (andy.guid, 1));
    assert_eq!((q.tick, q.timers[0].quest, q.timers[0].ticks), (0, int::ANDARIEL, 1));
    assert!(q.qget(0, real::ANDARIEL, qs::CANNOT_COMPLETE));
    for seat in [1, 2] {
        assert!(q.qget(seat, real::ANDARIEL, qs::JUST_COMPLETED));
        assert!(q.qget(seat, real::ANDARIEL, qs::REWARD_AWAITS));
    }

    ticks(&mut world, 1..=16);
    assert_eq!(peers.map(|p| world.save_state(p).progression), [0, 1, 1]);
    // Move the guide away from the corpse, the killer and the scroll portal.
    let map = &world.act_slot(0).world;
    let (room, at) = map.rooms.iter().enumerate().filter(|(_, r)| r.level == CATACOMBS).find_map(|(local, r)| {
        let room = map.global_room(local);
        let center = r.origin.map(|v| v * 5 + 15);
        find_spawnable_location(world.area.map(), room, center, 3, 0x3e01, 16)
            .filter(|(found, [x, y])| *found == room && (x - andy.x).abs().max((y - andy.y).abs()) > 20)
    }).expect("open ground away from Andariel");
    world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room, at)).unwrap().unwrap();
    let rad = boss(&mut world, 1, SEWERS, 229, int::RADAMENT);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, rad.room.unwrap() as usize, [rad.x, rad.y])).unwrap().unwrap();
    step(&mut world);
    assert!(world.area.kill_scripted(rad.guid, 0));
    let q = world.area.quests().unwrap();
    assert_eq!(q.quest(int::ANDARIEL).sp.a1q6.death_counter, 9);
    let end = q.timers[0];
    assert_eq!((q.tick, end.quest, end.timeout, end.ticks), (16, int::RADAMENT, 12, 28));
    assert_eq!((q.timers[1].quest, q.timers[1].ticks), (int::ANDARIEL, 17));
    for flag in [qs::JUST_COMPLETED, qs::REWARD_AWAITS, qs::STEP5] {
        assert!(q.qget(0, real::RADAMENT, flag));
    }
    for seat in [1, 2] {
        assert!(q.qget(seat, real::RADAMENT, qs::CANNOT_COMPLETE));
    }

    ticks(&mut world, 17..=17);
    assert_eq!(world.area.quests().unwrap().quest(int::ANDARIEL).sp.a1q6.death_counter, 9);
    assert_eq!(portal_count(&world, 0), 2);
    for peer in peers {
        world.flush(peer, false);
    }
    ticks(&mut world, 18..=18);
    assert_eq!(world.area.quests().unwrap().quest(int::ANDARIEL).sp.a1q6.death_counter, 10);
    assert_eq!((portal_count(&world, 0), portal_count(&world, 1)), (4, 0));
    let map = &world.act_slot(0).world;
    let field = map.objects.iter().find(|o| o.class == TOWN_PORTAL && o.timer_owner.is_none() && map.rooms[o.room].level == CATACOMBS)
        .expect("quest portal in the Catacombs");
    let (x, y) = area_pos(&world, 1);
    assert!((field.position[0] - x).abs().max((field.position[1] - y).abs()) <= 4);
    let quest_pair = (field.guid, field.pair.expect("return to camp"));
    for ((field, town), timer_owner) in [(owned, Some(world.game.clients[1].guid)), (quest_pair, None)] {
        for (guid, partner, level, destination) in [(field, town, CATACOMBS, TOWN_LEVEL), (town, field, TOWN_LEVEL, CATACOMBS)] {
            let obj = map.object(guid).unwrap();
            assert_eq!((obj.class, obj.pair, obj.timer_owner), (TOWN_PORTAL, Some(partner), timer_owner));
            assert_eq!((map.rooms[obj.room].level, i32::from(obj.shrine)), (level, destination));
            assert_eq!(obj.portal_flags, if guid == town { 3 } else { 0 });
        }
    }
    assert_eq!(map.own_portals(1), Some((owned.0, Some(owned.1))));

    // The timer linked the pair after client updates. The next update reveals
    // the field end to the guide without advertising a player as its owner.
    step(&mut world);
    for peer in peers {
        let packets = messages(&mut world, peer);
        assert!(notices(&packets).is_empty());
        assert!(!packets.iter().any(|m| matches!(m, ServerMessage::PortalOwner(p) if p.portal_id == quest_pair.0)));
        let revealed = packets.iter().any(|m| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == quest_pair.0));
        if peer == owner {
            assert!(revealed);
            assert!(packets.iter().any(|m| matches!(m, ServerMessage::TownPortalState(p)
                if p.unit_id == quest_pair.0 && i32::from(p.area) == TOWN_LEVEL && p.flags == 0)));
        } else if peer == sewer {
            assert!(!revealed);
        }
    }
    let updates = |world: &mut LiveWorld| peers.map(|peer| notices(&messages(world, peer)));
    ticks(&mut world, 19..=21);
    let q = world.area.quests().unwrap();
    assert_eq!(q.quest(int::ANDARIEL).sp.a1q6.death_counter, 11);
    assert_ne!(q.quest(int::ANDARIEL).prev, 3);
    assert!(updates(&mut world).iter().all(Vec::is_empty));

    ticks(&mut world, 22..=22);
    let q = world.area.quests().unwrap();
    let quest = q.quest(int::ANDARIEL);
    assert_eq!((quest.sp.a1q6.death_counter, quest.state, quest.prev), (12, 4, 3));
    assert!(!q.timers.iter().any(|t| t.quest == int::ANDARIEL));
    assert_eq!(q.timers[0], end);
    let done = (int::ANDARIEL, 0, 3, 0);
    assert_eq!(updates(&mut world), [vec![], vec![done], vec![done]]);
    ticks(&mut world, 23..=28);
    assert_eq!(world.area.quests().unwrap().timers[0], end);
    assert_eq!(portal_count(&world, 0), 4);
    assert!(updates(&mut world).iter().all(Vec::is_empty));
    ticks(&mut world, 29..=29);
    let q = world.area.quests().unwrap();
    assert!(!q.quest(int::RADAMENT).sp.a2q1.end_scheduled);
    assert!(!q.timers.iter().any(|t| t.quest == int::RADAMENT));
    assert_eq!(updates(&mut world), [vec![(int::RADAMENT, 0, 3, 0)], vec![], vec![]]);
}
