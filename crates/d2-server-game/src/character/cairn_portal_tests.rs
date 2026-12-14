//! Both routes to Tristram go through the live frame loop. Only the fifth stone
//! releases Stony Field for retirement while the traveler is away.

use super::{LiveWorld, ServerMessage, admit_pair, int, messages, operate_world_object, player, populate, qs, real, relocate, step};
use super::super::super::itemtail_tests::carried;
use crate::{
    item::{generate::mode, inactive::RESTORE_MIN_LIFETIME_FRAMES, pickup::PAGE_INVENTORY},
    quest::a1q4,
    world::{generated::COMMITTED_MAP_SEED, portal::RED_PORTAL},
};

const STONY_FIELD: i32 = 4;
const TRISTRAM: i32 = 38;

fn stone(world: &LiveWorld, class: i32) -> (u32, usize, [i32; 2]) {
    let act = &world.act_slot(0).world;
    let stone = act.objects.iter().find(|o| o.class == class && act.rooms[o.room].level == STONY_FIELD).unwrap();
    (stone.guid, act.global_room(stone.room), stone.position)
}

fn operate(world: &mut LiveWorld, guid: u32) {
    world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 0, guid)).unwrap().unwrap();
}

fn check_reveal(sent: &[ServerMessage], guid: u32, destination: i32, flags: u8) {
    let mut assignments = sent.iter().enumerate().filter(|(_, m)| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == guid));
    let (index, _) = assignments.next().expect("portal assignment");
    assert!(assignments.next().is_none());
    assert!(matches!(&sent[index + 1], ServerMessage::TownPortalState(p)
        if p.unit_id == guid && i32::from(p.area) == destination && p.flags == flags));
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::PortalOwner(p) if p.portal_id == guid)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn fifth_stone_return_restores_ground_items_on_the_portal_frame() {
    round_trip(false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn restored_stone_timer_keeps_the_original_field_room_and_items() {
    round_trip(true);
}

fn round_trip(restored: bool) {
    let mut hero = player(1, b"Guide", 0);
    if restored {
        hero.quest_record[usize::from(real::CAIN)] = 1 << qs::COMPLETED;
    }
    let vitals = hero.client.unit.as_mut().unwrap();
    vitals.hitpoints = 5000 << 8;
    vitals.max_life = vitals.hitpoints;
    let (mut world, [traveler, camp]) = admit_pair(hero, player(2, b"Watcher", 0), COMMITTED_MAP_SEED);
    populate(&mut world, 0, STONY_FIELD);
    let (anchor, room, [x, y]) = stone(&world, if restored { 0x11 } else { 0x15 });
    let at = if restored { [x + 4, y + 4] } else { [x + 6, y - 3] };
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, at)).unwrap().unwrap();
    step(&mut world);
    let due = if restored {
        let q = world.area.quests().unwrap();
        let data = &q.quest(int::CAIN).sp.a1q4;
        assert!(data.portal_timer && !data.portal_made);
        assert_eq!((data.portal_guid, q.tick), (anchor, 0));
        // The deadline is tick one. The first tick past it is frame 40.
        40
    } else {
        let loot = world.area.st.loot.as_mut().unwrap();
        let scroll = carried(loot, *b"bkd ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
        let scroll_id = scroll.guid;
        loot.inventory(0).items.push(scroll);
        let q = world.area.quests_mut().unwrap();
        a1q4::send_stones_order(q, 0);
        let order = q.quest(int::CAIN).sp.a1q4.stones;
        for class in order {
            let (guid, _, _) = stone(&world, i32::from(class));
            operate(&mut world, guid);
        }
        assert!(world.area.quests().unwrap().quest(int::CAIN).sp.a1q4.stone_sequence_complete);
        let sent = messages(&mut world, traveler);
        assert!(sent.windows(4).any(|group| matches!(group, [
            ServerMessage::ItemOwned(item),
            ServerMessage::QuestItemState(state),
            ServerMessage::QuestInfo(_),
            ServerMessage::UniqueEvent(event),
        ] if item.item_id == scroll_id && item.action == 5 && state.quest == int::CAIN && event.event == 1)),
            "the scroll leaves the inventory before the fifth stone announces quest progress");
        let row = world.area.st.combat.rules.as_ref().unwrap().missiles[a1q4::MISSILE_CAIRNSTONES as usize];
        world.game.frame + (row.range + row.lev_range - row.param[4] - row.param[0] + 1) as u32
    };
    let field_portal = |world: &LiveWorld| world.act_slot(0).world.objects.iter()
        .find(|o| o.class == RED_PORTAL && o.shrine == TRISTRAM as u8).map(|o| o.guid);
    while world.game.frame < due {
        assert!(field_portal(&world).is_none());
        step(&mut world);
    }
    let field = field_portal(&world).unwrap();
    let act = &world.act_slot(0).world;
    let portal = act.object(field).unwrap();
    let (source, far) = (portal.room, portal.pair.unwrap());
    let global = act.global_room(source) as u32;
    assert_eq!(portal.position, at);
    assert_eq!(world.area.quests().unwrap().quest(int::CAIN).sp.a1q4.portal_made, restored);
    assert_eq!(act.portal_hold[source], restored);
    assert!(act.portal_hold[act.object(far).unwrap().room]);
    // The missile runs before client updates. The restored quest timer runs after them.
    let opening = messages(&mut world, traveler);
    step(&mut world);
    let next = messages(&mut world, traveler);
    let (reveal, quiet) = if restored { (next, opening) } else { (opening, next) };
    check_reveal(&reveal, field, TRISTRAM, 0);
    assert!(!quiet.iter().any(|m| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == field)));
    let st = &mut world.area.st;
    let pos = (at[0], at[1]);
    let original = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", pos, global, true, None).unwrap();
    operate(&mut world, field);
    step(&mut world);
    check_reveal(&messages(&mut world, traveler), far, STONY_FIELD, 3);

    let last_sample = (world.game.frame / 12 + 11) * 12;
    while world.game.frame < last_sample {
        step(&mut world);
    }
    let act = &world.act_slot(0).world;
    assert_eq!(act.activation.is_allocated(source), restored);
    assert_eq!(act.object(field).is_some(), restored);
    assert_eq!(act.object(far).unwrap().pair, Some(field));
    let loot = world.area.st.loot.as_mut().unwrap();
    assert_eq!(loot.find(original).is_some(), restored);
    if !restored {
        // A record at its deadline survives this return. Waiting for the next
        // frame's room preparation would discard it as expired.
        let records = loot.inactive_items.get_mut(&global).unwrap();
        records.iter_mut().find(|r| r.item.guid == original).unwrap().despawn_frame = world.game.frame;
    }
    world.flush(traveler, false);
    operate(&mut world, far);
    let act = &world.act_slot(0).world;
    assert_eq!(act.object(field).unwrap().pair, Some(far));
    let loot = world.area.st.loot.as_ref().unwrap();
    assert!(!loot.inactive_items.contains_key(&global));
    let item = loot.items.iter().find(|g| {
        g.room == Some(global) && g.item.pos == pos && g.item.code == u32::from_le_bytes(*b"gcv ")
    }).expect("ground item on return");
    let returned = item.item.guid;
    assert_eq!(returned == original, restored);
    if !restored {
        assert_eq!(item.item.action_stamp, world.game.frame + RESTORE_MIN_LIFETIME_FRAMES);
        assert!(item.room_link < act.object(field).unwrap().room_link);
        for monster in world.area.st.units.iter().filter(|u| u.kind == crate::monster::ai::UNIT_MONSTER && u.room == Some(global)) {
            assert!(monster.room_link < item.room_link);
        }
    }
    step(&mut world);
    let sent = messages(&mut world, traveler);
    check_reveal(&sent, field, TRISTRAM, 5);
    if !restored {
        let portal = sent.iter().position(|m| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == field)).unwrap();
        let ground = sent.iter().position(|m| matches!(m, ServerMessage::ItemWorld(i) if i.item_id == returned)).unwrap();
        assert!(portal < ground);
    }
    assert_eq!(sent.iter().filter(|m| matches!(m, ServerMessage::ItemWorld(i) if i.item_id == returned)).count(), 1);
    assert!(!messages(&mut world, camp).iter().any(|m| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == field || o.unit_id == far)));
}
