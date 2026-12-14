//! Staff placement through the command handler and the game-wide quest clock.

use d2_gs::{d2gs_messages::{ClientMessage, c2s}, skill_casts::CastPacket};

use super::{LiveWorld, Peer, ServerMessage, TimerFn, admit_pair, int, messages, player, populate, qs, real, relocate, room_change, ticks, unit};
use super::super::super::{itemtail_tests::carried, live_quest_view};
use crate::{item::generate::{PAGE_NONE, mode}, world::generated::COMMITTED_MAP_SEED};

fn offer(world: &mut LiveWorld, peer: Peer, guid: u32, code: [u8; 4], accepted: bool) {
    let loot = world.area.st.loot.as_mut().unwrap();
    let item = carried(loot, code, mode::CURSOR, PAGE_NONE, (0, 0));
    let item_id = item.guid;
    loot.inventory(0).items.push(item);
    let packet = ClientMessage::AnvilSlot(c2s::AnvilSlot {
        player_id: world.game.clients[0].guid, anvil_id: guid, item_id, state: 3, zero_0f: 0,
    });
    world.apply(peer, &packet.encode());
    let sent = messages(world, peer);
    if accepted {
        let owner = world.game.clients[0].guid;
        let q = world.area.quests().unwrap();
        let record = crate::quest::record_bytes(&q.players[q.player_by_client(0).unwrap()].record);
        assert!(sent.windows(4).any(|group| matches!(group, [
            ServerMessage::UnitActionResult(result),
            ServerMessage::ClearCursor(clear),
            ServerMessage::QuestInfo(info),
            ServerMessage::UniqueEvent(event),
        ] if result.unit_id as u32 == guid && (result.action, result.success) == (5, 1)
            && clear.unit_type == 0 && clear.unit_id == owner
            && info.unit_type == 6 && info.data == record && event.event == 3)),
            "staff acceptance must clear the cursor before the quest record and event");
    } else {
        assert!(sent.iter().any(|m| matches!(m, ServerMessage::UnitActionResult(r)
            if r.unit_id as u32 == guid && (r.action, r.success) == (4, 0))));
        assert!(!sent.iter().any(|m| matches!(m, ServerMessage::ClearCursor(_) | ServerMessage::UniqueEvent(_))));
    }
    let items = &mut world.area.st.loot.as_mut().unwrap().inventory(0).items;
    assert_eq!(items.iter().any(|i| i.guid == item_id), !accepted);
    items.retain(|i| i.guid != item_id);
}

// Use a second tomb without a chamber seal so a missing neighbor is the only
// obstacle to completion. Place the orifice just east of a generated room edge.
fn boundary_orifice(world: &mut LiveWorld, level: i32) -> u32 {
    let act = &mut world.acts[1].as_mut().unwrap().world;
    let (room, at) = act.rooms.iter().enumerate().find_map(|(room, entry)| {
        if entry.level != level {
            return None;
        }
        let x = entry.origin[0] * 5 + 7;
        let y = entry.origin[1] * 5 + entry.size[1] * 5 / 2;
        act.near(room).iter().any(|&r| {
            r != room && act.rooms[r].level == level && act.rooms[r].contains_subtile([x - 13, y + 3])
        }).then_some((room, [x, y]))
    }).expect("two adjoining tomb rooms");
    live_quest_view::pull(&mut act.population.quest_view, world.area.quests().unwrap());
    let guid = world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 1, |map| {
        act.create_object(map, 152, at, room, 0).unwrap()
    });
    live_quest_view::push(&mut act.population.quest_view, world.area.quests_mut().unwrap());
    guid
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn staff_timer_opens_the_generated_staff_tomb() {
    staff_portal(false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn staff_timer_keeps_both_rooms_until_the_neighbor_returns() {
    staff_portal(true);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn staff_panel_opens_only_for_the_operator_before_the_room_update() {
    let mut hero = player(1, b"Guide", 0);
    hero.act = 1;
    hero.quest_record[usize::from(real::ABLE_ACT2)] = 1 << qs::COMPLETED;
    let (mut world, [peer, witness]) = admit_pair(hero, player(2, b"Witness", 0), COMMITTED_MAP_SEED);
    let tomb = world.area.quests().unwrap().staff_tomb_level.unwrap();
    populate(&mut world, 1, tomb);
    let act = &world.act_slot(1).world;
    let orifice = act.objects.iter().find(|o| o.class == 152).unwrap();
    let guid = orifice.guid;
    let [x, y] = orifice.position;
    let room = act.global_room(orifice.room);
    world.with_frame_state(|s, a, g| {
        relocate(s, a, g, 0, room, [x - 1, y - 1])?;
        room_change(s, a, g, 0)
    }).unwrap().unwrap();
    world.area.sync_players_in(&world.game);
    let loot = world.area.st.loot.as_mut().unwrap();
    let staff = carried(loot, *b"hst ", mode::CONTAINER, crate::item::pickup::PAGE_INVENTORY, (0, 0));
    loot.inventory(0).items.push(staff);
    world.flush(peer, false);
    world.flush(witness, false);

    let click = ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: guid });
    world.apply(peer, &click.encode());
    let prompts = |world: &mut LiveWorld, client| messages(world, client).into_iter()
        .filter(|m| matches!(m, ServerMessage::UnitActionResult(r)
            if r.unit_id as u32 == guid && r.action == 0 && r.success == 0)).count();
    assert_eq!(prompts(&mut world, peer), 1);
    assert_eq!(prompts(&mut world, witness), 0);
    world.frame(1, Default::default()).unwrap();
    assert_eq!(prompts(&mut world, peer), 0);
    assert_eq!(prompts(&mut world, witness), 0);
}

fn staff_portal(retry: bool) {
    let mut hero = player(1, b"Guide", 0);
    hero.act = 1;
    hero.quest_record[usize::from(real::ABLE_ACT2)] = 1 << qs::COMPLETED;
    let (mut world, [peer, witness]) = admit_pair(hero, player(2, b"Witness", 0), COMMITTED_MAP_SEED);
    let tomb = world.area.quests().unwrap().staff_tomb_level.unwrap();
    let level = match (retry, tomb) {
        (false, _) => tomb,
        (true, 66) => 67,
        (true, _) => 66,
    };
    populate(&mut world, 1, level);
    let guid = if retry {
        boundary_orifice(&mut world, level)
    } else {
        world.act_slot(1).world.objects.iter().find(|o| o.class == 152).expect("Horadric Orifice").guid
    };
    let act = &world.act_slot(1).world;
    assert_ne!(act.room_base, 0);
    let orifice = act.object(guid).unwrap();
    assert_eq!(world.area.quests().unwrap().quest(int::TOMBS).sp.a2q6.orifice.unwrap().guid, guid);
    let [x, y] = orifice.position;
    let at = [x - 13, y + 3];
    let from = orifice.room;
    let source = act.global_room(from);
    let to = std::iter::once(from).chain(act.near(from).iter().copied())
        .find(|&r| act.rooms[r].contains_subtile(at)).expect("portal cell in the orifice room or a neighbor");
    let destination = act.global_room(to);
    if retry {
        assert_ne!(from, to);
        assert!(!world.area.quests().unwrap().quest(int::TOMBS).sp.a2q6.chamber_present);
    }
    world.with_frame_state(|s, a, g| {
        relocate(s, a, g, 0, source, [x, y])?;
        room_change(s, a, g, 0)
    }).unwrap().unwrap();
    world.area.sync_players_in(&world.game);
    let holds = |world: &LiveWorld| {
        let held = &world.act_slot(1).world.portal_hold;
        (held[from], held[to])
    };
    let portals = |world: &LiveWorld| world.act_slot(1).world.objects.iter()
        .filter(|o| o.class == 100 && o.position == at).map(|o| (o.guid, o.room, o.mode)).collect::<Vec<_>>();
    let timer = |world: &LiveWorld| world.area.quests().unwrap().timers.iter()
        .find(|t| t.quest == int::TOMBS && t.callback == TimerFn::Quest(1)).copied();
    world.flush(peer, false);
    world.flush(witness, false);
    offer(&mut world, peer, guid, *b"hp1 ", false);
    assert_eq!(holds(&world), (false, false));
    assert!(timer(&world).is_none());
    offer(&mut world, peer, guid, *b"hst ", true);
    let sent = messages(&mut world, witness);
    let q = world.area.quests().unwrap();
    let record = crate::quest::record_bytes(&q.players[q.player_by_client(1).unwrap()].record);
    assert!(sent.windows(2).any(|pair| matches!(pair,
        [ServerMessage::QuestInfo(info), ServerMessage::UniqueEvent(event)]
            if info.unit_type == 6 && info.data == record && event.event == 3
    )));
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::ClearCursor(_) | ServerMessage::UnitActionResult(_))));
    assert_eq!(holds(&world), (true, true));
    let range = world.area.st.combat.rules.as_ref().unwrap().missiles[0x152].range;
    let delay = (range - 75) / 20;
    let armed = timer(&world).unwrap();
    assert_eq!((armed.timeout, armed.ticks), (delay, delay));
    let due = u32::try_from(delay).unwrap() + 1;
    ticks(&mut world, 1..=due - 1);
    assert!(portals(&world).is_empty());
    assert_eq!(holds(&world), (true, true));
    if retry {
        // The timer must look the room up again, even though it was held at payment.
        let neighbors = std::mem::replace(&mut world.area.map_mut().adjacent[source], vec![source]);
        ticks(&mut world, due..=due);
        world.area.map_mut().adjacent[source] = neighbors;
        assert_eq!(timer(&world).unwrap().ticks, due as i32 + delay);
        let data = &world.area.quests().unwrap().quest(int::TOMBS).sp.a2q6;
        assert!(!data.portal_created && data.portal_timer_armed && data.field_0d);
        assert_eq!(holds(&world), (true, true));
        assert!(portals(&world).is_empty());
        ticks(&mut world, due + 1..=2 * due);
    } else {
        ticks(&mut world, due..=due);
    }
    assert!(timer(&world).is_none());
    assert_eq!(holds(&world), (false, false));
    let q = world.area.quests().unwrap();
    let data = &q.quest(int::TOMBS).sp.a2q6;
    assert!(data.portal_created && !data.portal_timer_armed && !data.field_0d);
    let spawned = portals(&world);
    assert_eq!(spawned.len(), 1);
    let (portal, room, mode) = spawned[0];
    assert_eq!((room, mode), (to, 1));
    assert_eq!(q.unit(unit::OBJECT, portal).unwrap().room, Some(destination as u32));
    // The timer runs after dispatch. The next room pass must assign the portal
    // before sending its state, with no second link for the opening mode.
    let mut links = world.game.object_updates.iter().filter(|link| link.object_guid == Some(portal));
    let link = links.next().expect("portal assignment");
    assert!(links.next().is_none());
    assert_eq!(link.room, destination as u32);
    let packets: Vec<_> = link.packets.iter().map(|packet| ServerMessage::decode(packet).unwrap()).collect();
    assert!(matches!(packets.as_slice(), [
        ServerMessage::WorldObject(obj),
        ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode: 1, .. }),
    ] if obj.unit_id == portal && obj.object_param == 1 && *unit_id == portal));
}
