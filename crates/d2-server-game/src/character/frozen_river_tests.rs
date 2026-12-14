//! Follow the generated Frozen River rescue through both rewards and Anya's temple portal.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};

use super::super::{itemtail_tests::messages, relocate};
use super::{LiveWorld, NO_PARTY, Peer, admit_pair, player, quest_timer_tests::populate, step};
use crate::{
    item::{drop::quality, generate::{Item, mode}, pickup::PAGE_INVENTORY},
    object_timers::slot,
    preset_resources::act45::NIHILATHAKS_TEMPLE,
    quest::{QuestData, code, int, qs, real, unit},
    world::{generated::{COMMITTED_MAP_SEED, HARROGATH}, portal::RED_PORTAL},
};

const FROZEN_RIVER: i32 = 114;
const MALAH: i32 = 513;
const POTION: u32 = code(b"ice ");
const SCROLL: u32 = code(b"tr2 ");
const PRISON: u8 = real::PRISON_OF_ICE;

fn prison(world: &LiveWorld) -> &QuestData {
    world.area.quests().unwrap().quest(int::PRISON_OF_ICE)
}

fn items(world: &LiveWorld, client: usize) -> &[Item] {
    &world.area.st.loot.as_ref().unwrap().inventories[client].items
}

// Stage approaches and the trips between town and the river on collision-checked cells.
fn approach(world: &mut LiveWorld, room: usize, at: [i32; 2]) {
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, at)).unwrap().unwrap();
    step(world);
}

fn approach_object(world: &mut LiveWorld, guid: u32) {
    let map = &world.act_slot(4).world;
    let object = map.object(guid).unwrap();
    let (room, at) = (map.global_room(object.room), object.position);
    approach(world, room, at);
}

fn interact(world: &mut LiveWorld, hero: Peer, kind: u8, unit_id: u32) {
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: u32::from(kind), unit_id }).encode());
}

fn dialogue(world: &mut LiveWorld, hero: Peer, kind: u8, unit_id: u32, line: u16) {
    world.flush(hero, false);
    interact(world, hero, kind, unit_id);
    let offered = messages(world, hero);
    assert!(offered.iter().any(|m| matches!(m, ServerMessage::NpcInfo(info)
        if (info.unit_type, info.unit_id) == (kind, unit_id)
        && info.entries.iter().any(|entry| entry.menu == 0 && entry.string_id == line))),
        "unit {kind}/{unit_id} must offer {line:#x}");
    if kind == unit::MONSTER {
        world.apply(hero, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: u32::from(kind), unit_id }).encode());
        assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 0), Some(1));
    }
    world.apply(hero, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id: unit_id, message: u32::from(line) }).encode());
}

fn talk(world: &mut LiveWorld, hero: Peer, unit_id: u32, line: u16, alert: u8) {
    let npc = world.area.npc_view(unit_id).unwrap();
    let room = npc.room.unwrap() as usize;
    assert_eq!(world.room_level(room), Some(HARROGATH));
    approach(world, room, [npc.pos.0, npc.pos.1]);
    dialogue(world, hero, unit::MONSTER, unit_id, line);
    world.apply(hero, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: u32::from(unit::MONSTER), unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 0), None);
    step(world);
    if alert != 0 {
        assert!(messages(world, hero).iter().any(|m| matches!(m, ServerMessage::QuestItemState(s)
            if (s.quest, s.flags) == (int::PRISON_OF_ICE, alert))), "missing reward alert for {line:#x}");
    }
}

fn find_anya(world: &mut LiveWorld, hero: Peer) -> u32 {
    populate(world, 4, FROZEN_RIVER);
    let map = &world.act_slot(4).world;
    let marker = map.objects.iter().find(|o| o.class == 460 && map.rooms[o.room].level == FROZEN_RIVER)
        .expect("generated Frozen River marker").clone();
    assert_eq!(marker.shape.init, 67);
    assert_eq!(prison(world).sp.a5q3.anya_start_object_guid, marker.guid);
    let due = map.frame + 25;
    assert!(map.object_events.iter().any(|e| (e.guid, e.kind, e.at) == (marker.guid, slot::QUEST_ACTIVATION, due)));
    // Leave room for the ice to appear on the marker.
    let [x, y] = marker.position;
    let room = map.global_room(marker.room);
    approach(world, room, [x + 5, y]);
    for _ in world.game.frame..due - 1 {
        step(world);
    }
    assert!(!world.act_slot(4).world.objects.iter().any(|o| o.class == 558));
    step(world);
    let data = &prison(world).sp.a5q3;
    let ice = data.frozen_object_guid;
    assert!(data.frozen_object_spawning);
    assert_eq!(data.frozen_preset_guid, ice);
    assert_eq!(prison(world).prev, 2);
    let block = world.act_slot(4).world.object(ice).unwrap();
    assert_eq!((block.class, block.shape.init, block.room, block.position), (558, 74, marker.room, marker.position));
    approach_object(world, ice);
    assert!(items(world, 0).is_empty());
    dialogue(world, hero, unit::OBJECT, ice, 0x4ea3);
    assert_eq!((prison(world).state, prison(world).prev), (4, 3));
    ice
}

fn thaw(world: &mut LiveWorld, hero: Peer, ice: u32) {
    approach_object(world, ice);
    let q = world.area.quests().unwrap();
    assert_eq!([0, 1].map(|p| q.players[p].level), [Some(FROZEN_RIVER), Some(HARROGATH)]);
    assert_ne!(q.players[0].party, NO_PARTY);
    assert_eq!(q.players[0].party, q.players[1].party);
    assert!([0, 1].into_iter().all(|p| !q.qget(p, PRISON, qs::REWARD_AWAITS)));
    let potion = items(world, 0)[0].guid;
    world.flush(hero, false);
    interact(world, hero, unit::OBJECT, ice);
    assert!(items(world, 0).is_empty());
    let sent = messages(world, hero);
    assert!(sent.windows(4).any(|group| matches!(group, [
        ServerMessage::ItemOwned(item),
        ServerMessage::QuestItemState(state),
        ServerMessage::QuestInfo(_),
        ServerMessage::UniqueEvent(event),
    ] if item.item_id == potion && item.action == 5 && state.quest == int::PRISON_OF_ICE && event.event == 0x10)),
        "Malah's potion must leave the inventory before the rescue is announced");
    let q = world.area.quests().unwrap();
    let data = &prison(world).sp.a5q3;
    assert_eq!((prison(world).state, data.potions, data.anya_state), (5, 0, 1));
    assert!(data.transform_complete && data.transform_step == 0);
    for p in [0, 1] {
        assert!(q.qget(p, PRISON, qs::JUST_COMPLETED) && q.qget(p, PRISON, qs::REWARD_AWAITS));
        assert!(!q.qget(p, PRISON, qs::CANNOT_COMPLETE));
    }

    // A one-tick timeout fires strictly after its deadline, then rearms from that tick.
    let start = q.tick;
    for elapsed in 1..=4 {
        for _ in world.game.frame % 20..20 {
            step(world);
        }
        assert_eq!(world.area.quests().unwrap().tick, start + elapsed);
        assert_eq!(prison(world).sp.a5q3.transform_step, elapsed / 2);
        if elapsed == 2 {
            let block = world.act_slot(4).world.object(ice).unwrap();
            assert_eq!(block.mode, 2);
            assert!(block.stamp.is_none());
        }
    }
    let data = &prison(world).sp.a5q3;
    assert!(data.anya_transformed && !data.transform_complete);
    assert!(world.act_slot(4).world.object(ice).is_none());
    let thawed = world.area.npc_view(data.thawed_anya_guid).unwrap();
    assert_eq!((thawed.class, world.room_level(thawed.room.unwrap() as usize)), (527, Some(FROZEN_RIVER)));
    let anya = data.thawed_anya_guid;
    let removes_ice = |m: &ServerMessage| matches!(m, ServerMessage::RemoveUnit(u) if (u.unit_type, u.unit_id) == (unit::OBJECT, ice));
    assert!(!messages(world, hero).iter().any(removes_ice), "the timer only queues a room deletion");
    step(world);
    let sent = messages(world, hero);
    let remove = sent.iter().position(removes_ice).expect("ice removal");
    let assign = sent.iter().position(|m| matches!(m, ServerMessage::AssignNpc(n) if n.unit_id == anya)).expect("thawed Anya");
    assert!(remove < assign);
}

fn temple_round_trip(world: &mut LiveWorld, hero: Peer, anya: u32) {
    let betrayal = world.area.quests().unwrap().quest(int::BETRAYAL);
    assert_eq!(betrayal.state, 1);
    assert!(!betrayal.sp.a5q4.portal_spawned);
    talk(world, hero, anya, 0x4ea9, 0);
    let betrayal = world.area.quests().unwrap().quest(int::BETRAYAL);
    assert_eq!((betrayal.state, betrayal.prev), (2, 1));
    assert!(betrayal.sp.a5q4.portal_spawned && !betrayal.sp.a5q4.notified_completion);
    let map = &world.act_slot(4).world;
    let mut portals = map.objects.iter().filter(|o| o.class == RED_PORTAL && o.shrine == NIHILATHAKS_TEMPLE as u8);
    let portal = portals.next().expect("Anya's temple portal");
    assert!(portals.next().is_none());
    let back = map.object(portal.pair.expect("linked return portal")).unwrap();
    assert_eq!((back.class, back.shrine, back.pair), (RED_PORTAL, HARROGATH as u8, Some(portal.guid)));
    assert_eq!((map.rooms[portal.room].level, map.rooms[back.room].level), (HARROGATH, NIHILATHAKS_TEMPLE));
    for (guid, level) in [(portal.guid, NIHILATHAKS_TEMPLE), (back.guid, HARROGATH)] {
        approach_object(world, guid);
        interact(world, hero, unit::OBJECT, guid);
        step(world);
        let room = world.game.clients[0].room.unwrap() as usize;
        assert_eq!(world.room_level(room), Some(level));
    }
    let betrayal = world.area.quests().unwrap().quest(int::BETRAYAL);
    assert_eq!((betrayal.state, betrayal.prev), (3, 2));
}

fn find_anya_with_party() -> (LiveWorld, Peer, Peer, u32, u32) {
    let [mut rescuer, mut witness] = [player(1, b"River", 0), player(2, b"Town", 0)];
    for p in [&mut rescuer, &mut witness] {
        p.act = 4;
        p.client.level = 32;
        p.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
    }
    // Keep the unarmed Amazon alive beside the native packs during both timers.
    let vitals = rescuer.client.unit.as_mut().unwrap();
    vitals.hitpoints = 5000 << 8;
    vitals.max_life = vitals.hitpoints;
    let (mut world, [hero, ally]) = admit_pair(rescuer, witness, COMMITTED_MAP_SEED);
    world.apply(hero, &ClientMessage::Party(c2s::Party { action: 6, player_id: 2 }).encode());
    world.apply(ally, &ClientMessage::Party(c2s::Party { action: 8, player_id: 1 }).encode());
    populate(&mut world, 4, HARROGATH);
    let malah = world.area.st.units.iter().find(|u| u.kind == u32::from(unit::MONSTER) && u.class_id == MALAH)
        .expect("generated Malah").guid;
    let ice = find_anya(&mut world, hero);
    (world, hero, ally, malah, ice)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn anya_escape_portal_is_visible_on_the_frame_she_opens_it() {
    let (mut world, hero, _, malah, ice) = find_anya_with_party();
    talk(&mut world, hero, malah, 0x4e9f, 1);
    thaw(&mut world, hero, ice);
    for _ in 0..300 {
        world.flush(hero, false);
        step(&mut world);
        let data = &prison(&world).sp.a5q3;
        if data.anya_portal_created {
            let guid = data.anya_portal_guid;
            assert!(messages(&mut world, hero).iter().any(|m| matches!(m,
                ServerMessage::WorldObject(o) if (o.unit_id, o.object, o.object_param) == (guid, 0xBD, 1)
            )), "the rescue portal must be linked before the client update");
            return;
        }
    }
    panic!("Anya did not open her escape portal");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn frozen_river_party_rescue_grants_both_rewards_and_opens_the_temple() {
    let (mut world, hero, ally, malah, ice) = find_anya_with_party();
    talk(&mut world, hero, malah, 0x4e9f, 1);
    let [potion] = items(&world, 0) else { panic!("expected Malah's potion") };
    assert_eq!((potion.code, potion.quality, potion.mode, potion.page), (POTION, quality::NORMAL, mode::CONTAINER, PAGE_INVENTORY));
    assert_eq!((prison(&world).prev, prison(&world).sp.a5q3.potions), (4, 1));
    world.flush(ally, false);
    thaw(&mut world, hero, ice);
    assert!(!messages(&mut world, ally).iter().any(|m| matches!(m,
        ServerMessage::RemoveUnit(u) if (u.unit_type, u.unit_id) == (unit::OBJECT, ice)
    )), "the party member in town never saw the ice");

    talk(&mut world, hero, malah, 0x4ea4, 2);
    let [scroll] = items(&world, 0) else { panic!("expected the Scroll of Resistance") };
    // The base item's unique flag overrides the quality requested by Malah.
    assert_eq!((scroll.code, scroll.quality, scroll.mode, scroll.page), (SCROLL, quality::UNIQUE, mode::CONTAINER, PAGE_INVENTORY));
    let scroll_id = scroll.guid;
    let q = world.area.quests().unwrap();
    assert!(q.qget(0, PRISON, qs::STEP8) && q.qget(0, PRISON, qs::REWARD_AWAITS));
    assert!(!q.qget(0, PRISON, qs::COMPLETED));
    let data = &prison(&world).sp.a5q3;
    assert!(data.town_anya_spawned && data.anya_state == 2);
    let anya = data.town_anya_guid;
    assert_eq!(world.area.npc_view(anya).unwrap().class, 512);
    talk(&mut world, hero, anya, 0x4ea8, 0x10);
    let inventory = items(&world, 0);
    assert_eq!(inventory.len(), 2);
    assert!(inventory.iter().any(|i| i.guid == scroll_id && i.code == SCROLL));
    let rare = inventory.iter().find(|i| i.guid != scroll_id).unwrap();
    assert!([b"am1 ", b"am2 ", b"am3 ", b"am4 ", b"am5 "].map(code).contains(&rare.code));
    assert_eq!((rare.quality, rare.item_level, rare.mode, rare.page), (quality::RARE, 32, mode::CONTAINER, PAGE_INVENTORY));
    let q = world.area.quests().unwrap();
    for flag in [qs::STEP8, qs::STEP9, qs::STEP10, qs::COMPLETED] {
        assert!(q.qget(0, PRISON, flag) && !q.qget(1, PRISON, flag));
    }
    assert!(!q.qget(0, PRISON, qs::REWARD_AWAITS) && q.qget(1, PRISON, qs::REWARD_AWAITS));
    assert!(items(&world, 1).is_empty());
    temple_round_trip(&mut world, hero, anya);
}
