//! Installed Travincal stairs and Durance returns through the live interaction dispatcher.

use d2_gs::d2gs_messages::{ClientMessage, c2s};

use super::super::{prepare, relocate, room_change};
use super::{ConnectionId, LiveWorld, Peer, PeerIdentity, STATE_IN_GAME, player, step};
use crate::{
    data_source::DataRoot,
    item::{equip::body, pickup::UNIT_ITEM},
    monster::live::combat::item_bridge,
    path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
    quest::{code, int},
    world::{
        generated::COMMITTED_MAP_SEED,
        object_ops::operate,
        portal::UNIT_OBJECT,
        warp_tile::{UNIT_WARP, WarpInteract, check_warp_distance, resolve_warp_destination},
    },
};

const ACT: u8 = 2;
const TRAVINCAL: i32 = 83;
const STAIRS: i32 = 386;

fn travincal() -> (LiveWorld, Peer, u32) {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut hero = player(1, b"Walker", 0);
    hero.act = ACT;
    hero.client.level = 25;
    let vitals = hero.client.unit.as_mut().unwrap();
    vitals.hitpoints = 1000 << 8;
    vitals.max_life = vitals.hitpoints;
    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &hero, COMMITTED_MAP_SEED).unwrap();
    world.admit(peer, hero.client.clone(), &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    populate(&mut world, TRAVINCAL);
    let act = &world.act_slot(ACT).world;
    let stair = act.objects.iter().find(|o| o.class == STAIRS && act.rooms[o.room].level == TRAVINCAL).unwrap();
    assert_eq!((stair.shape.init, stair.shape.operate, stair.mode), (53, operate::USE_STAIR_ALIAS, 0));
    let guid = stair.guid;
    (world, peer, guid)
}

pub(super) fn populate(world: &mut LiveWorld, level: i32) {
    world.stop_walk(0);
    let act_id = world.client_act(0);
    let act = &mut world.acts[usize::from(act_id)].as_mut().unwrap().world;
    world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), act_id, |map| {
        for room in 0..act.rooms.len() {
            let entry = act.rooms[room];
            if entry.level == level && (level == TRAVINCAL || entry.flags & 0xff0 != 0) {
                act.init_room_ex(map, room).unwrap();
            }
        }
    });
    world.with_frame_state(prepare).unwrap().unwrap();
}

pub(super) fn position(world: &LiveWorld) -> (usize, [i32; 2]) {
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    (path.room.unwrap(), path.subtile().map(i32::from))
}

pub(super) fn check_room(world: &mut LiveWorld, level: i32) {
    let (room, point) = position(world);
    assert_eq!(world.room_level(room), Some(level), "landing at {point:?}");
    let act = &world.act_slot(world.client_act(0)).world;
    assert!(act.rooms[act.local_room(room).unwrap()].contains_subtile(point));
    let id = Some(room as u32);
    assert_eq!(world.game.clients[0].unit_room, id);
    world.with_frame_state(|state, area, game| room_change(state, area, game, 0)).unwrap().unwrap();
    world.area.sync_players_in(&world.game);
    assert_eq!(world.game.clients[0].room, id);
    let hero = &world.area.quests().unwrap().players[0];
    assert_eq!((hero.room, hero.level), (id, Some(level)));
}

/// Stage the walk between exits within a floor. Keep the generated collision and require
/// immediate interaction from a clear player footprint, including line of sight for objects.
pub(super) fn approach(world: &mut LiveWorld, level: i32, kind: u8, guid: u32) {
    let act_id = world.client_act(0);
    let act = &world.acts[usize::from(act_id)].as_ref().unwrap().world;
    let [x, y] = match kind {
        UNIT_OBJECT => act.object(guid).unwrap().position,
        UNIT_WARP => act.warp(guid).unwrap().position,
        UNIT_ITEM => {
            let loot = world.area.st.loot.as_ref().unwrap();
            let (x, y) = loot.items.iter().find(|g| g.item.guid == guid).unwrap().item.pos;
            [x, y]
        }
        _ => unreachable!(),
    };
    let (room, point) = world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), act_id, |map| {
        (-10..=10)
            .flat_map(|dx| (-10..=10).map(move |dy| [x + dx, y + dy]))
            .filter_map(|at| {
                let room = map.room_at(at[0], at[1])?;
                if act.rooms[room].level != level
                    || map.block_player_type(Some(room), at[0], at[1], PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
                {
                    return None;
                }
                let ready = match kind {
                    UNIT_OBJECT => act.interact_or_walk(map, guid, room, at) == Ok(true),
                    UNIT_ITEM => {
                        let from = (at[0], at[1]);
                        crate::monster::live::distance_between((from, 2), ((x, y), 1)) <= 4
                            && !crate::path::unit_line_collision(map, Some(room), from, 1, (x, y), 2, 0x804)
                    }
                    _ => check_warp_distance(at, [x, y]) == WarpInteract::TakeStairs,
                };
                ready.then_some((act.global_room(room), at))
            })
            .min_by_key(|(_, [a, b])| (a - x).abs() + (b - y).abs())
            .unwrap_or_else(|| panic!("no clear approach to {kind}/{guid} at {x},{y} on {level}"))
    });
    world.with_frame_state(|state, area, game| relocate(state, area, game, 0, room, point)).unwrap().unwrap();
    assert_eq!(position(world), (room, point));
    check_room(world, level);
}

pub(super) fn click(world: &mut LiveWorld, peer: Peer, kind: u8, guid: u32) {
    let packet = ClientMessage::Interact(c2s::Interact { unit_type: u32::from(kind), unit_id: guid }).encode();
    assert!(world.area.player_packet_gate(0, packet[0]));
    world.apply(peer, &packet);
    assert!(!world.area.st.pending_interacts.contains_key(&0));
    assert_eq!(world.slots[0].as_ref().unwrap().walker.warp_target, None);
}

pub(super) fn take_warp(world: &mut LiveWorld, peer: Peer, from: i32, to: i32) {
    populate(world, from);
    let act = &world.act_slot(world.client_act(0)).world;
    let warp = act.warps
        .iter()
        .copied()
        .find(|w| {
            act.rooms[w.room].level == from
                && resolve_warp_destination(act, w.room, w.class).is_some_and(|(room, _)| act.rooms[room].level == to)
        })
        .unwrap_or_else(|| panic!("no warp from {from} to {to}"));
    // Use the previous landing directly when turning around at the same staircase.
    let (room, at) = position(world);
    if world.room_level(room) != Some(from) || check_warp_distance(at, warp.position) != WarpInteract::TakeStairs {
        approach(world, from, UNIT_WARP, warp.guid);
    }
    click(world, peer, UNIT_WARP, warp.guid);
    check_room(world, to);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn intact_orb_blocks_open_travincal_stairs_but_allows_the_durance_two_return() {
    let (mut world, peer, stair) = travincal();
    // Isolate the quest gate from the object's own mode check.
    world.act_slot_mut(ACT).world.change_object_mode(stair, 2);
    approach(&mut world, TRAVINCAL, UNIT_OBJECT, stair);
    let before = position(&world);
    click(&mut world, peer, UNIT_OBJECT, stair);
    assert_eq!(position(&world), before);
    // Resolving the return warp precedes the quest check. A missing link is also a no-op.
    let act = &world.act_slot(ACT).world;
    assert!(act.warps.iter().any(|w| {
        act.rooms[w.room].level == 100
            && resolve_warp_destination(act, w.room, w.class).is_some_and(|(r, _)| act.rooms[r].level == TRAVINCAL)
    }));
    let q = world.area.quests().unwrap();
    assert!(!q.list[q.find(int::TEMPLE).unwrap()].sp.a3q5.jerhyn_ai_active);

    // Stage a player already on Level 2 with the same intact Orb.
    world.act_slot_mut(ACT).world.change_object_mode(stair, 0);
    take_warp(&mut world, peer, 101, 100);
    let q = world.area.quests().unwrap();
    assert!(!q.list[q.find(int::TEMPLE).unwrap()].sp.a3q5.jerhyn_ai_active);
    take_warp(&mut world, peer, 100, TRAVINCAL);
}

fn approach_orb_with_will(world: &mut LiveWorld) -> (u32, u32) {
    let will = code(b"qf2 ");
    assert!(world.reward_item_in_inventory(0, will, 1, 2, false));
    let player = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    let wearer = item_bridge::wearer(&world.area.st, player);
    let loot = world.area.st.loot.as_mut().unwrap();
    let item = loot.inventory(0).items.iter().find(|i| i.code == will).unwrap().guid;
    assert!(loot.equip_stored_item(0, item, body::RIGHT_ARM, &wearer));

    let act = &world.act_slot(ACT).world;
    let orb = act.objects.iter().find(|o| o.shape.operate == operate::COMPELLING_ORB).unwrap().guid;
    approach(world, TRAVINCAL, UNIT_OBJECT, orb);
    (orb, item)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn orb_smash_sends_the_object_before_the_monster_and_equipment_updates() {
    use super::super::itemtail_tests::messages;
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

    let (mut world, peer, _) = travincal();
    let (orb, will) = approach_orb_with_will(&mut world);
    let monster = world.area.quests().unwrap().quest(int::TEMPLE).sp.a3q5.compelling_orb_guid;
    // Let the first strike and the initial room and equipment updates finish.
    click(&mut world, peer, UNIT_OBJECT, orb);
    step(&mut world);
    world.flush(peer, false);
    assert_eq!(world.act_slot(ACT).world.object(orb).unwrap().mode, 0);

    click(&mut world, peer, UNIT_OBJECT, orb);
    step(&mut world);
    let order: Vec<_> = messages(&mut world, peer).into_iter().filter_map(|message| match message {
        ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode: 1, .. }) if unit_id == orb => Some("orb"),
        ServerMessage::NpcState(npc) if npc.unit_id == monster && npc.message == 8 => Some("monster"),
        ServerMessage::ItemOwned(item) if item.item_id == will && item.action == 8 => Some("will"),
        _ => None,
    }).collect();
    assert_eq!(order, ["orb", "monster", "will"]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn orb_mist_opens_travincal_stairs_for_a_durance_round_trip() {
    let (mut world, peer, stair) = travincal();
    let (orb, _) = approach_orb_with_will(&mut world);
    click(&mut world, peer, UNIT_OBJECT, orb);
    click(&mut world, peer, UNIT_OBJECT, orb);
    let q = world.area.quests().unwrap();
    assert!(q.list[q.find(int::TEMPLE).unwrap()].sp.a3q5.jerhyn_ai_active);

    // Quest access precedes impact. Even with that access, the opening stair cannot be used.
    let mode = |world: &LiveWorld| world.act_slot(ACT).world.object(stair).unwrap().mode;
    let room = world.act_slot(ACT).world.object(stair).unwrap().room;
    assert_eq!(mode(&world), 0);
    assert!(world.act_slot(ACT).world.portal_hold[room]);
    approach(&mut world, TRAVINCAL, UNIT_OBJECT, stair);
    let before = position(&world);
    click(&mut world, peer, UNIT_OBJECT, stair);
    assert_eq!(position(&world), before);
    while mode(&world) == 0 {
        assert!(world.game.frame < 2000, "Orb Mist did not reach the stairs");
        step(&mut world);
    }
    assert_eq!(mode(&world), 1);
    assert!(!world.act_slot(ACT).world.portal_hold[room]);
    assert_eq!(position(&world), before);
    click(&mut world, peer, UNIT_OBJECT, stair);
    assert_eq!(position(&world), before);
    let delay = world.act_slot(ACT).world.object(stair).unwrap().shape.frame_cnt[1] >> 8;
    for _ in 0..delay {
        step(&mut world);
    }
    assert_eq!(mode(&world), 2);
    assert_eq!(position(&world), before);
    click(&mut world, peer, UNIT_OBJECT, stair);
    check_room(&mut world, 100);
    for (from, to) in [(100, 101), (101, 102), (102, 101), (101, 100), (100, TRAVINCAL)] {
        take_warp(&mut world, peer, from, to);
    }
}
