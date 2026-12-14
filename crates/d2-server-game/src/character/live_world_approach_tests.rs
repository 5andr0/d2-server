//! Exercise unit clicks through command dispatch, movement, AI and client updates.

use super::{ClientMessage, LiveWorld, MoveCommand, Peer, Position, TimerFamily, admit_pair, area_pos, c2s, moving, player, pmode, step};
use super::super::{CastPacket, ServerMessage, WalkRequest, itemtail_tests::messages, relocate};
use crate::{monster::live::EVENT_AI_THINK, world::generated::COMMITTED_MAP_SEED};

const AKARA: i32 = 0x94;
const KASHYA: i32 = 0x96;
const STAMINA: i32 = 100 << 8;

/// Keep both players in the same town room and clear a short diagonal lane.
fn town(class: i32, dx: i32, dy: i32) -> (LiveWorld, [Peer; 2], u32) {
    let mut hero = player(1, b"Runner", 0);
    hero.client.unit.as_mut().unwrap().max_stamina = STAMINA;
    let (mut world, peers) = admit_pair(hero, player(2, b"Watcher", 0), COMMITTED_MAP_SEED);
    let room = world.area.npc_player(0).unwrap().2.unwrap();
    let [left, top, width, height] = world.area.st.ai.rooms[&room].rect;
    let (x, y) = (left + width / 2 - 3, top + height / 2 + 3);
    world.area.map_mut().remove_vector(Some(room as usize), x + 3, y - 3, 17, 15, u16::MAX);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room as usize, [x, y])).unwrap().unwrap();
    assert_eq!(area_pos(&world, 0), (x, y));
    step(&mut world);
    let guid = world.spawn_quest_monster(class, Some(room), x + dx, y + dy).unwrap();
    assert_eq!(world.area.npc_view(guid).unwrap().pos, (x + dx, y + dy));
    for peer in peers {
        world.flush(peer, false);
    }
    (world, peers, guid)
}

fn click(guid: u32) -> Vec<u8> {
    ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: guid }).encode()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn opposing_runs_resolve_collision_in_movement_callback_order() {
    for [older, newer] in [[0, 1], [1, 0]] {
        let [first, second] = [player(1, b"Left", 0), player(2, b"Right", 0)].map(|mut p| {
            p.client.unit.as_mut().unwrap().max_stamina = STAMINA;
            p
        });
        let (mut world, peers) = admit_pair(first, second, COMMITTED_MAP_SEED);
        let room = world.area.npc_player(0).unwrap().2.unwrap();
        let [left, top, width, height] = world.area.st.ai.rooms[&room].rect;
        let (x, y) = (left + width / 2, top + height / 2);
        world.area.map_mut().remove_vector(Some(room as usize), x, y, 13, 5, u16::MAX);
        for (seat, dx) in [(0, -4), (1, 3)] {
            world.with_frame_state(|s, a, g| relocate(s, a, g, seat, room as usize, [x + dx, y])).unwrap().unwrap();
        }
        for seat in [older, newer] {
            let target = Position { x: [x, x - 1][seat] as u16, y: y as u16 };
            world.apply(peers[seat], &MoveCommand::Run(target).encode());
            assert_eq!(moving(&world, seat), Some(pmode::RUN));
        }
        for _ in 0..4 {
            step(&mut world);
        }
        let before = [(x - 2, y), (x + 1, y)];
        assert_eq!([0, 1].map(|i| area_pos(&world, i)), before);
        // Either runner can enter the gap alone. The first step blocks the other.
        step(&mut world);
        assert_eq!(area_pos(&world, newer), [(x - 1, y), (x, y)][newer]);
        assert_eq!(moving(&world, newer), Some(pmode::RUN));
        assert_eq!(area_pos(&world, older), before[older]);
        assert_eq!(moving(&world, older), None);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn object_retry_plans_before_the_next_runner_clears_the_lane() {
    for retry_first in [true, false] {
        let [first, second] = [player(1, b"Runner", 0), player(2, b"Watcher", 0)].map(|mut p| {
            p.client.unit.as_mut().unwrap().max_stamina = STAMINA;
            p
        });
        let (mut world, peers) = admit_pair(first, second, COMMITTED_MAP_SEED);
        let room = world.area.npc_player(0).unwrap().2.unwrap();
        let [left, top, width, height] = world.area.st.ai.rooms[&room].rect;
        let room = room as usize;
        let (x, y) = (left + width / 2, top + height / 2);
        world.area.map_mut().remove_vector(Some(room), x, y, 19, 17, u16::MAX);
        for (seat, pos) in [(0, [x - 6, y]), (1, [x, y + 1])] {
            world.with_frame_state(|s, a, g| relocate(s, a, g, seat, room, pos)).unwrap().unwrap();
        }
        let act = &mut world.acts[0].as_mut().unwrap().world;
        let seal = act.create_object(&mut world.area.st.map, 0x18a, [x + 6, y], room, 0).unwrap();
        let click = super::interact(2, seal);
        let run = MoveCommand::Run(Position { x: x as u16, y: (y + 6) as u16 }).encode();
        for seat in if retry_first { [1, 0] } else { [0, 1] } {
            world.apply(peers[seat], if seat == 0 { &click } else { &run });
        }
        // End the approach out of reach. The other runner's first step
        // removes the last overlap with a straight route to the seal.
        let direct = |path: &crate::path::DynamicPath| path.points == 1 && path.path_points[0] == [(x + 6) as u16, y as u16];
        let path = &mut world.slots[0].as_mut().unwrap().walker.path;
        assert!(path.points > 0 && !direct(path));
        path.zero_path_points_size();
        step(&mut world);
        assert_eq!(area_pos(&world, 1), (x, y + 2));
        assert_eq!(moving(&world, 0), None);
        assert!(!world.area.st.pending_interacts.contains_key(&0));
        let path = &world.slots[0].as_ref().unwrap().walker.path;
        assert!(path.points > 0);
        assert_eq!(direct(path), !retry_first);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn object_arrival_finishes_the_kick_but_a_direct_click_keeps_it() {
    use crate::monster::{anim::{EVENT_END_ANIM, EVENT_MODE_CHANGE}, live::Event};

    let (mut world, [owner, observer]) = super::two_players();
    for seat in 0..2 {
        world.host_init_level(seat, 3, 0).unwrap();
    }
    step(&mut world);
    let player = world.player_unit_id(0).unwrap();
    let room = world.area.st.units[player as usize].room.unwrap() as usize;
    let grid = &world.area.map().rooms[room];
    let (x, y) = (grid.x0 + grid.width / 2, grid.y0 + grid.height / 2);
    world.area.map_mut().remove_vector(Some(room), x, y, 13, 13, u16::MAX);
    for (seat, pos) in [(0, [x - 3, y - 3]), (1, [x - 3, y + 3])] {
        world.with_frame_state(|s, a, g| relocate(s, a, g, seat, room, pos)).unwrap().unwrap();
    }
    let barrel = |world: &mut LiveWorld, at| {
        let act = &mut world.acts[0].as_mut().unwrap().world;
        let guid = act.create_object(&mut world.area.st.map, 7, at, room, 0).unwrap();
        // Keep monster spawns and drops out of both operations.
        *act.population.control_seed() = crate::seed::Seed::from_words(0, 98);
        let click = ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: guid }).encode();
        (guid, click)
    };
    let (far, click) = barrel(&mut world, [x + 2, y + 2]);
    step(&mut world);
    world.apply(owner, &click);
    assert_eq!(world.area.st.pending_interacts[&0].guid, far);
    for _ in 0..60 {
        world.flush(observer, false);
        step(&mut world);
        if moving(&world, 0).is_none() {
            break;
        }
    }
    let st = &world.area.st;
    assert!(!st.pending_interacts.contains_key(&0));
    assert!(st.events.contains(&Event::Mode { frame: st.frame, unit: player, mode: pmode::KICK }));
    assert_eq!(st.units[player as usize].mode, pmode::NEUTRAL);
    assert!(!st.combat.current_skill.contains_key(&player));
    for kind in [EVENT_MODE_CHANGE, EVENT_END_ANIM] {
        assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &player, kind), 0);
    }
    let updates: Vec<_> = messages(&mut world, observer).into_iter().filter_map(|message| match message {
        ServerMessage::Cast(CastPacket::ObjectState { unit_id, targetable: false, .. }) if unit_id == far => Some("open"),
        ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id: 1, hit_class: 7, .. }) => Some("stop"),
        ServerMessage::Cast(CastPacket::OnUnit { unit_type: 0, unit_id: 1, .. }) => Some("cast"),
        _ => None,
    }).collect();
    assert_eq!(updates, ["open", "stop"]);

    let (ax, ay) = area_pos(&world, 0);
    let (near, click) = barrel(&mut world, [ax - 1, ay + 1]);
    world.apply(owner, &click);
    assert_eq!(world.area.st.units[player as usize].mode, pmode::KICK);
    assert!(world.area.timers.pending_frame(TimerFamily::Player, &player, EVENT_END_ANIM) > world.game.frame as i32);
    step(&mut world);
    assert!(messages(&mut world, observer).iter().any(|packet| matches!(packet,
        ServerMessage::Cast(CastPacket::OnUnit { unit_type: 0, unit_id: 1, target_type: 2, target_id, .. }) if *target_id == near
    )));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn contested_pickup_changes_the_next_walkers_distance_check() {
    use crate::item::{pickup::UNIT_ITEM, serialize::action};

    // Swap the approach order independently of the pickup destination.
    for (winner, to_cursor) in [(0, false), (1, false), (0, true), (1, true)] {
        let loser = 1 - winner;
        let cursor = if to_cursor { winner } else { loser };
        let [first, second] = [player(1, b"East", 0), player(2, b"West", 0)].map(|mut p| {
            p.client.class = 1;
            p.client.unit.as_mut().unwrap().max_stamina = STAMINA;
            p
        });
        let (mut world, peers) = admit_pair(first, second, COMMITTED_MAP_SEED);
        let room = world.area.npc_player(0).unwrap().2.unwrap();
        let [left, top, width, height] = world.area.st.ai.rooms[&room].rect;
        let (x, y) = (left + width / 2, top + height / 2);
        world.area.map_mut().remove_vector(Some(room as usize), x, y, 19, 11, u16::MAX);
        for (seat, dx) in [(0, 6), (1, -6)] {
            world.with_frame_state(|s, a, g| relocate(s, a, g, seat, room as usize, [x + dx, y - 2])).unwrap().unwrap();
        }
        let st = &mut world.area.st;
        let gem = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", (x, y), room, true, None).unwrap();
        step(&mut world);
        for seat in [loser, winner] {
            world.flush(peers[seat], false);
            let pick = if seat == cursor {
                ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id: gem, to_cursor: 1 })
            } else {
                ClientMessage::Interact(c2s::Interact { unit_type: 4, unit_id: gem })
            };
            world.apply(peers[seat], &pick.encode());
        }
        for _ in 0..9 {
            step(&mut world);
        }
        assert_eq!([0, 1].map(|i| area_pos(&world, i)), [(x + 1, y), (x - 1, y)]);
        assert!(super::on_ground(&world, gem));
        for peer in peers {
            world.flush(peer, false);
        }

        // Grid placement moves the target before the other runner steps.
        // A cursor pickup keeps the item in reach until the owner update.
        for after_claim in [false, true] {
            step(&mut world);
            let running = !to_cursor && !after_claim;
            assert!(!super::on_ground(&world, gem));
            assert_eq!(moving(&world, winner), None);
            assert_eq!(moving(&world, loser), running.then_some(pmode::RUN));
            assert_eq!(world.area.st.pending_interacts.contains_key(&loser), running);
            assert_eq!(world.slots[loser].as_ref().unwrap().walker.path.target_unit.is_some(), running);
            for (seat, peer) in peers.into_iter().enumerate() {
                let sent = messages(&mut world, peer);
                let stops = sent.iter().filter(|m| matches!(m,
                    ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id, hit_class: 7, .. })
                        if *unit_id == world.game.clients[1 - seat].guid)).count();
                let delayed = seat == winner && !to_cursor;
                assert_eq!(stops, usize::from(after_claim == delayed));
                let removals = sent.iter().filter(|m| matches!(m,
                    ServerMessage::RemoveUnit(u) if u.unit_type == UNIT_ITEM && u.unit_id == gem)).count();
                assert_eq!(removals, usize::from(!after_claim));
                let actions: Vec<_> = sent.iter().filter_map(|m| match m {
                    ServerMessage::ItemWorld(i) if i.item_id == gem => Some(i.action),
                    _ => None,
                }).collect();
                let claim = if to_cursor { action::PICKED_FROM_GROUND } else { action::PUT_IN_CONTAINER };
                assert_eq!(actions, if seat == winner && !after_claim { vec![claim] } else { vec![] });
            }
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn ground_pickup_contention_on_the_expiry_frame() {
    use crate::item::{generate::mode, pickup::UNIT_ITEM, serialize::action};

    const DUE: u32 = 31_500;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Finish {
        Arrive,
        ClickAgain,
        Dialogue,
        Expire,
    }

    for (finish, order, winner) in [
        (Finish::Arrive, [0, 1], Some(1)),
        (Finish::Arrive, [1, 0], Some(0)),
        (Finish::ClickAgain, [0, 1], Some(0)),
        (Finish::Dialogue, [0, 1], Some(0)),
        (Finish::Expire, [0, 1], None),
    ] {
        let [first, second] = [player(1, b"Left", 0), player(2, b"Right", 0)].map(|mut p| {
            p.client.unit.as_mut().unwrap().max_stamina = STAMINA;
            p
        });
        let (mut world, peers) = admit_pair(first, second, COMMITTED_MAP_SEED);
        let room = world.area.npc_player(0).unwrap().2.unwrap();
        let [left, top, width, height] = world.area.st.ai.rooms[&room].rect;
        let (x, y) = (left + width / 2, top + height / 2);
        world.area.map_mut().remove_vector(Some(room as usize), x, y, 19, 11, u16::MAX);
        for (seat, dx) in [(0, -7), (1, 7)] {
            world.with_frame_state(|s, a, g| relocate(s, a, g, seat, room as usize, [x + dx, y])).unwrap().unwrap();
        }
        let st = &mut world.area.st;
        let loot = st.loot.as_mut().unwrap();
        let gem = loot.place(&mut st.map, *b"gcv ", (x, y), room, true, None).unwrap();
        let ground = loot.find(gem).unwrap();
        // Start with an already stamped gem, seven movement steps before the sweep.
        loot.items[ground].item.action_stamp = DUE;
        world.frame(DUE - 7, Default::default()).unwrap();
        for peer in peers {
            assert!(messages(&mut world, peer).iter().any(|m| matches!(m, ServerMessage::ItemWorld(i) if i.item_id == gem)));
        }

        let picks = [
            ClientMessage::Interact(c2s::Interact { unit_type: 4, unit_id: gem }).encode(),
            ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id: gem, to_cursor: 1 }).encode(),
        ];
        for seat in order {
            world.apply(peers[seat], &picks[seat]);
            assert_eq!(moving(&world, seat), Some(pmode::RUN));
        }
        while world.game.frame < DUE - 1 {
            step(&mut world);
        }
        assert_eq!([0, 1].map(|i| area_pos(&world, i)), [(x - 4, y), (x + 4, y)]);
        assert!(super::on_ground(&world, gem));
        for (seat, peer) in peers.into_iter().enumerate() {
            assert_eq!(moving(&world, seat), Some(pmode::RUN));
            assert!(!messages(&mut world, peer).iter().any(|m| matches!(m,
                ServerMessage::RemoveUnit(u) if u.unit_type == UNIT_ITEM && u.unit_id == gem)));
        }

        // Unit collision stops each approach within pickup reach. Moving the
        // left obstacle one cell closer to the gem delays that retry past expiry.
        let left_block = if finish == Finish::Expire { x - 1 } else { x - 2 };
        for at in [left_block, x + 2] {
            *world.area.map_mut().cell_at_mut(at, y).unwrap() |= crate::path::COLLIDE_UNIT_RELATED;
        }
        if matches!(finish, Finish::Dialogue | Finish::Expire) {
            let akara = world.spawn_quest_monster(AKARA, Some(room), x + 4, y - 3).unwrap();
            world.apply(peers[1], &click(akara));
            assert_eq!(world.interaction_target(1), Some((1, akara)));
            assert_eq!(world.slots[1].as_ref().unwrap().walker.path.points, 0);
        } else if finish == Finish::ClickAgain {
            // Both are now in reach. Commands precede either movement retry.
            world.apply(peers[0], &picks[0]);
            assert!(!super::on_ground(&world, gem));
            world.apply(peers[1], &picks[1]);
        }
        for seat in 0..2 {
            assert_eq!(world.area.st.pending_interacts[&seat], WalkRequest::interact(seat, UNIT_ITEM, gem, seat == 1));
        }

        let removal_frame = if winner.is_some() { DUE } else { DUE + 1 };
        for frame in DUE..=DUE + 2 {
            if frame == DUE + 1 {
                // Both commands are stale, even if a walk is still finishing.
                for seat in 0..2 {
                    world.apply(peers[seat], &picks[seat]);
                }
            }
            step(&mut world);
            assert_eq!(world.game.frame, frame);
            assert!(!super::on_ground(&world, gem));
            let still_walking = finish == Finish::Expire && frame == DUE;
            assert_eq!(moving(&world, 0).is_some(), still_walking);
            assert_eq!(moving(&world, 1), None);
            assert_eq!(world.area.st.pending_interacts.contains_key(&0), still_walking);
            assert!(!world.area.st.pending_interacts.contains_key(&1));
            for (seat, peer) in peers.into_iter().enumerate() {
                let sent = messages(&mut world, peer);
                let removed = sent.iter().filter(|m| {
                    matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == UNIT_ITEM && u.unit_id == gem)
                }).count();
                assert_eq!(removed, usize::from(frame == removal_frame), "{finish:?} seat {seat} frame {frame}");
                let actions: Vec<_> = sent.iter().filter_map(|m| match m {
                    ServerMessage::ItemWorld(i) if i.item_id == gem => Some(i.action),
                    _ => None,
                }).collect();
                let claimed = winner == Some(seat);
                let action = [action::PUT_IN_CONTAINER, action::PICKED_FROM_GROUND][seat];
                let expected = if claimed && frame == DUE { vec![action] } else { vec![] };
                assert_eq!(actions, expected, "{finish:?} seat {seat} frame {frame}");
                let inventory = world.area.st.loot.as_mut().unwrap().inventory(seat);
                let modes: Vec<_> = inventory.items.iter().filter(|i| i.guid == gem).map(|i| i.mode).collect();
                let destination = [mode::CONTAINER, mode::CURSOR][seat];
                assert_eq!(modes, if claimed { vec![destination] } else { vec![] }, "{finish:?} seat {seat} frame {frame}");
            }
        }
    }
}

fn check_reaction(world: &LiveWorld, guid: u32) {
    let npc = world.area.st.units.iter().find(|u| u.kind == 1 && u.guid == guid).unwrap().id;
    assert_eq!(world.area.npc_ai_args(npc).unwrap().0, 0x28);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Monster, &npc, EVENT_AI_THINK), world.game.frame as i32 + 1);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn reactivated_body_keeps_its_target_and_retries_pickup_on_a_blocked_step() {
    let mut hero = player(1, b"Runner", 0);
    hero.client.unit.as_mut().unwrap().max_stamina = STAMINA;
    let (mut world, [owner, _]) = admit_pair(hero, player(2, b"Watcher", 0), COMMITTED_MAP_SEED);
    super::sync_lane(&mut world);
    let (x, y) = area_pos(&world, 0);
    let unit = world.player_unit_id(0).unwrap();
    let body = world.area.loaded_body_guid(1);
    let room = world.area.map().room_at(x + 12, y).unwrap() as u32;
    world.area.st.loot.as_mut().unwrap().load_corpse_items(0, 0, body, &[], b"JM\0\0", false).unwrap();
    world.game.clients[0].corpses.push(body);
    world.area.place_loaded_body(unit, body, (x + 12, y), Some(room));
    world.area.deactivate_corpses(room);
    world.area.restore_corpses(room);

    // Redirect a run from a fractional position. The body stays the unit target
    // even though its center blocks the final two cells of the eastbound path.
    world.apply(owner, &MoveCommand::Run(Position { x: (x + 6) as u16, y: y as u16 }).encode());
    step(&mut world);
    let origin = world.slots[0].as_ref().unwrap().walker.path.fixed;
    assert_eq!(origin[0] & 0xffff, 0x1000);
    let pick = ClientMessage::PickupItem(c2s::PickupItem { unit_type: 0, unit_id: body, to_cursor: 0 });
    world.apply(owner, &pick.encode());
    let walker = &world.slots[0].as_ref().unwrap().walker;
    assert_eq!(walker.entity_target, Some((0, body)));
    assert_eq!(walker.path.fixed, origin);
    assert_eq!(walker.path.target, [(x + 12) as u16, y as u16]);
    assert_eq!(walker.path.points, 1);
    assert_eq!(walker.path.path_points[0], [(x + 10) as u16, y as u16]);
    for _ in 0..12 {
        step(&mut world);
    }
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.fixed, [origin[0] + 12 * 0x9000, origin[1]]);
    assert_eq!(world.area.st.pending_interacts[&0], WalkRequest::interact(0, 0, body, false));

    // A unit enters the route after planning. Stop in the last clear cell
    // and recover the body immediately because it is already within reach.
    *world.area.map_mut().cell_at_mut(x + 9, y).unwrap() |= crate::path::COLLIDE_UNIT_RELATED;
    step(&mut world);
    assert_eq!(moving(&world, 0), None);
    assert_eq!(area_pos(&world, 0), (x + 7, y));
    let stopped = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(stopped.fixed, [((x + 7) as u32) << 16 | 0x8000, origin[1]]);
    assert!(!world.area.st.pending_interacts.contains_key(&0));
    assert!(world.area.st.combat.corpses.is_empty());
    assert!(world.game.clients[0].corpses.is_empty());
    assert_eq!(world.area.map().cell_at(x + 12, y).unwrap() & crate::path::COLLIDE_UNIT_RELATED, 0);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn npc_click_from_idle_and_mid_run_greets_on_the_final_step() {
    for (dx, steps) in [(1, 8), (3, 9)] {
        let (mut world, [owner, observer], guid) = town(AKARA, dx, -7);
        let (x, y) = area_pos(&world, 0);
        let target = [(x + dx) as u16, (y - 7) as u16];
        if dx == 3 {
            // A runner near the east edge of the current cell turns north.
            world.slots[0].as_mut().unwrap().walker.path.fixed = [
                ((x as u32) << 16) + 63_197, ((y as u32) << 16) + 9_872,
            ];
            world.apply(owner, &MoveCommand::Run(Position { x: (x + 7) as u16, y: y as u16 }).encode());
            assert_eq!(moving(&world, 0), Some(pmode::RUN));
        }
        let origin = world.slots[0].as_ref().unwrap().walker.path.fixed;
        world.apply(owner, &click(guid));
        check_reaction(&world, guid);
        let walker = &world.slots[0].as_ref().unwrap().walker;
        assert_eq!(walker.moving, Some(pmode::RUN));
        assert_eq!(walker.entity_target, Some((1, guid)));
        assert_eq!(walker.path.fixed, origin);
        assert_eq!(walker.path.target, target);
        if dx == 3 {
            assert_eq!(walker.path.velocity_xy, [13_032, -34_479]);
        }
        assert!(world.area.st.loot.as_ref().unwrap().walks.is_empty());
        let follows = |message: &ServerMessage| matches!(message,
            ServerMessage::Cast(CastPacket::ToTarget { unit_id: 1, target_type: 1, target_id, flags: 0x18, .. }) if *target_id == guid);
        let greeting = |message: &ServerMessage| matches!(message, ServerMessage::NpcInfo(info) if info.unit_id == guid);
        for tick in 1..=steps {
            assert_eq!(world.area.st.pending_interacts[&0], WalkRequest::interact(0, 1, guid, false));
            assert_eq!(world.area.quests().unwrap().npc_session_state(guid, 0), None);
            step(&mut world);
            let vitals = world.game.clients[0].unit.unwrap();
            assert_eq!(vitals.stamina, STAMINA);
            assert_eq!(vitals.path_sp1, Some((target[0].into(), target[1].into())));
            let sent = messages(&mut world, owner);
            let seen = messages(&mut world, observer);
            assert!(!sent.iter().any(follows));
            assert!(!seen.iter().any(greeting));
            assert_eq!(seen.iter().any(follows), tick == 1);
            assert_eq!(sent.iter().filter(|m| greeting(m)).count(), usize::from(tick == steps));
        }
        assert_eq!(moving(&world, 0), None);
        assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_NEUTRAL));
        assert_eq!(world.area.quests().unwrap().npc_session_state(guid, 0), Some(0));
        assert!(!world.area.st.pending_interacts.contains_key(&0));
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn akara_dialogue_blocks_both_pickups_before_clearing_the_scroll_cursor() {
    use super::super::itemtail_tests::carried;
    use crate::item::{generate::{flag, mode}, pickup::PAGE_INVENTORY};

    let (mut world, [owner, _], akara) = town(AKARA, 1, -7);
    world.apply(owner, &click(akara));
    for _ in 0..8 {
        step(&mut world);
    }
    world.apply(owner, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: akara }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(akara, 0), Some(1));

    let (_, pos, room, _) = world.area.npc_player(0).unwrap();
    let st = &mut world.area.st;
    let loot = st.loot.as_mut().unwrap();
    let gem = loot.place(&mut st.map, *b"gcv ", pos, room.unwrap(), true, None).unwrap();
    let mut scroll = carried(loot, *b"isc ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    scroll.flags |= flag::CURSOR;
    let scroll_id = scroll.guid;
    loot.inventory(0).items.push(scroll);
    let marked = |world: &mut LiveWorld| {
        let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
        inv.items.iter().find(|i| i.guid == scroll_id).unwrap().flags & flag::CURSOR != 0
    };
    let inventory = ClientMessage::Interact(c2s::Interact { unit_type: 4, unit_id: gem }).encode();
    let cursor = ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id: gem, to_cursor: 1 }).encode();
    for request in [&inventory, &cursor] {
        world.apply(owner, request);
        assert!(super::on_ground(&world, gem));
        assert!(marked(&mut world));
        assert_eq!(world.interaction_target(0), Some((1, akara)));
    }
    world.apply(owner, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: 1, unit_id: akara }).encode());
    world.apply(owner, &cursor);
    assert!(!marked(&mut world));
    let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!(inv.items[inv.hand_item().unwrap()].guid, gem);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn pending_cutscene_allows_the_item_approach_but_blocks_the_pickup_on_arrival() {
    let (mut world, [owner, _], _) = town(AKARA, 1, -7);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let st = &mut world.area.st;
    let gem = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", (x + 8, y), room.unwrap(), true, None).unwrap();
    let quests = world.area.quests_mut().unwrap();
    let player = quests.player_by_client(0).unwrap();
    quests.players[player].cutscene_pending = true;
    let pick = ClientMessage::Interact(c2s::Interact { unit_type: 4, unit_id: gem }).encode();
    world.apply(owner, &pick);
    assert_eq!(world.area.st.pending_interacts[&0], WalkRequest::interact(0, 4, gem, false));
    assert_eq!(moving(&world, 0), Some(pmode::RUN));
    for _ in 0..30 {
        step(&mut world);
        if moving(&world, 0).is_none() {
            break;
        }
    }
    assert_eq!(moving(&world, 0), None);
    assert!(!world.area.st.pending_interacts.contains_key(&0));
    assert!(super::on_ground(&world, gem));
    world.apply(owner, &ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode());
    world.apply(owner, &pick);
    assert!(!super::on_ground(&world, gem));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn seller_retry_keeps_the_cursor_choice_and_sends_one_offer_list_before_dialogue() {
    let (mut world, [owner, observer], guid) = town(KASHYA, 2, -6);
    let pick = ClientMessage::PickupItem(c2s::PickupItem { unit_type: 1, unit_id: guid, to_cursor: 1 });
    world.apply(owner, &pick.encode());
    check_reaction(&world, guid);
    assert_eq!(world.area.st.pending_interacts[&0], WalkRequest::interact(0, 1, guid, true));
    assert!(!messages(&mut world, owner).iter().any(|m| matches!(m, ServerMessage::MercListStart(_) | ServerMessage::NpcInfo(_))));
    for _ in 0..30 {
        step(&mut world);
        if moving(&world, 0).is_none() {
            break;
        }
    }
    assert!(!world.area.st.pending_interacts.contains_key(&0));
    let sent = messages(&mut world, owner);
    let lists = |m: &ServerMessage| matches!(m, ServerMessage::MercListStart(_));
    assert_eq!(sent.iter().filter(|m| lists(m)).count(), 1);
    let start = sent.iter().position(lists).unwrap();
    let end = sent.iter().position(|m| matches!(m, ServerMessage::NpcInfo(info) if info.unit_id == guid)).unwrap();
    assert!(end > start + 1);
    assert!(sent[start + 1..end].iter().all(|m| matches!(m, ServerMessage::MercForHire(_))));
    assert!(!messages(&mut world, observer).iter().any(lists));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn distant_click_only_wakes_the_npc_and_redirecting_an_approach_keeps_fractions() {
    let (mut world, [owner, _], guid) = town(AKARA, 0, -8);
    let (x, y) = area_pos(&world, 0);
    let run = MoveCommand::Run(Position { x: x as u16, y: (y - 5) as u16 }).encode();
    world.apply(owner, &run);
    world.apply(owner, &click(guid));
    check_reaction(&world, guid);
    assert!(!world.area.st.pending_interacts.contains_key(&0));
    assert_eq!(world.slots[0].as_ref().unwrap().walker.path.target, [x as u16, (y - 5) as u16]);
    step(&mut world);
    world.apply(owner, &click(guid));
    assert_eq!(world.slots[0].as_ref().unwrap().walker.entity_target, Some((1, guid)));
    step(&mut world);
    let at = world.slots[0].as_ref().unwrap().walker.path.fixed;
    assert_ne!(at[1] & 0xffff, 0x8000);
    world.apply(owner, &run);
    let walker = &world.slots[0].as_ref().unwrap().walker;
    assert_eq!(walker.path.fixed, at);
    assert_eq!(walker.entity_target, None);
    assert_eq!(walker.path.target_unit, None);
    assert_eq!(world.area.st.pending_interacts[&0], WalkRequest::interact(0, 1, guid, false));
    for _ in 0..15 {
        step(&mut world);
        if moving(&world, 0).is_none() {
            break;
        }
    }
    assert_eq!(world.area.quests().unwrap().npc_session_state(guid, 0), Some(0));
    assert!(!world.area.st.pending_interacts.contains_key(&0));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn nearby_akara_stops_the_path_without_discarding_the_pending_item_retry() {
    let (mut world, [owner, observer], akara) = town(AKARA, 0, -3);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let st = &mut world.area.st;
    let gem = st.loot.as_mut().unwrap().place(&mut st.map, *b"gcv ", (x + 8, y), room.unwrap(), true, None).unwrap();
    world.apply(owner, &ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id: gem, to_cursor: 1 }).encode());
    assert_eq!(moving(&world, 0), Some(pmode::RUN));
    world.apply(owner, &click(akara));
    assert_eq!(world.area.quests().unwrap().npc_session_state(akara, 0), Some(0));
    assert_eq!(world.slots[0].as_ref().unwrap().walker.path.points, 0);
    assert_eq!(world.area.st.pending_interacts[&0], WalkRequest::interact(0, 4, gem, true));

    // The gem is still distant. The retry computes a fresh route, then the
    // original movement callback finishes idle without stepping that route.
    step(&mut world);
    assert_eq!(area_pos(&world, 0), (x, y));
    let walker = &world.slots[0].as_ref().unwrap().walker;
    assert_eq!(walker.moving, None);
    assert_eq!(super::move_target(&world, 0), Some((4, gem, room.unwrap())));
    assert!(walker.path.points > 0);
    assert_eq!(walker.path.point_index, 0);
    assert_ne!(walker.path.velocity_xy, [0, 0]);
    let route = (walker.path.fixed, walker.path.points, walker.path.velocity_xy);
    assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_NEUTRAL));
    assert!(!world.area.st.pending_interacts.contains_key(&0));
    let seen = messages(&mut world, observer);
    assert_eq!(seen.iter().filter(|m| matches!(m,
        ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id: 1, hit_class: 7, .. }))).count(), 1);
    assert!(!seen.iter().any(|m| matches!(m,
        ServerMessage::Cast(CastPacket::ToTarget { unit_type: 0, unit_id: 1, .. }))));
    step(&mut world);
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!((path.fixed, path.points, path.velocity_xy), route);
    assert!(super::on_ground(&world, gem));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn occupied_cursor_preserves_the_run_but_replaces_the_pending_action() {
    let (mut world, [owner, _], guid) = town(AKARA, 1, -7);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let st = &mut world.area.st;
    let loot = st.loot.as_mut().unwrap();
    let held = loot.place(&mut st.map, *b"gcv ", (x, y), room.unwrap(), true, None).unwrap();
    let target = loot.place(&mut st.map, *b"gcv ", (x + 8, y), room.unwrap(), true, None).unwrap();
    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 4, unit_id: target }).encode());
    assert_eq!(world.area.st.pending_interacts[&0].guid, target);
    world.apply(owner, &ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id: held, to_cursor: 1 }).encode());
    assert!(world.area.st.loot.as_mut().unwrap().inventory(0).hand_item().is_some());
    world.apply(owner, &click(guid));
    check_reaction(&world, guid);
    let walker = &world.slots[0].as_ref().unwrap().walker;
    assert_eq!(walker.moving, Some(pmode::RUN));
    assert_eq!(walker.entity_target, Some((4, target)));
    assert_eq!(walker.path.target, [(x + 8) as u16, y as u16]);
    assert_eq!(world.area.st.pending_interacts.len(), 1);
    assert_eq!(world.area.st.pending_interacts[&0], WalkRequest::interact(0, 1, guid, false));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn nearby_object_ends_the_route_before_the_next_movement_callback_snaps_to_idle() {
    let (mut world, [owner, _], _) = town(AKARA, 0, -7);
    let (x, y) = area_pos(&world, 0);
    world.apply(owner, &MoveCommand::Run(Position { x: (x + 7) as u16, y: y as u16 }).encode());
    step(&mut world);
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    let room = path.room.unwrap();
    let (fixed, velocity) = (path.fixed, path.velocity_xy);
    let center = path.subtile().map(|v| (u32::from(v) << 16) + 0x8000);
    assert_ne!(fixed, center);
    assert_ne!(velocity, [0, 0]);
    assert!(path.points > 0);

    let (x, y) = area_pos(&world, 0);
    let act = &mut world.acts[0].as_mut().unwrap().world;
    let bank = act.create_object(world.area.map_mut(), 0x10b, [x, y - 3], room, 0).unwrap();
    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: bank }).encode());
    let walker = &world.slots[0].as_ref().unwrap().walker;
    assert_eq!(walker.moving, Some(pmode::RUN));
    assert_eq!(walker.path.points, 0);
    assert_eq!((walker.path.fixed, walker.path.velocity_xy), (fixed, velocity));

    step(&mut world);
    let walker = &world.slots[0].as_ref().unwrap().walker;
    assert_eq!(walker.moving, None);
    assert_eq!(walker.path.fixed, center);
    assert_eq!((walker.path.point_index, walker.path.velocity_xy), (0, [0, 0]));
    assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_NEUTRAL));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn nearby_monster_without_dialogue_stops_the_runner_before_the_next_step() {
    const ROGUE_SCOUT: i32 = 271;
    let (mut world, [owner, _], scout) = town(ROGUE_SCOUT, 0, -3);
    assert!(!world.area.npc_view(scout).unwrap().interacts);
    let (x, y) = area_pos(&world, 0);
    world.apply(owner, &MoveCommand::Run(Position { x: (x + 7) as u16, y: y as u16 }).encode());
    assert_eq!(moving(&world, 0), Some(pmode::RUN));
    assert!(world.slots[0].as_ref().unwrap().walker.path.points > 0);

    world.apply(owner, &click(scout));
    assert_eq!(world.interaction_target(0), None);
    assert_eq!(world.area.quests().unwrap().npc_session_state(scout, 0), None);
    assert_eq!(world.slots[0].as_ref().unwrap().walker.path.points, 0);
    step(&mut world);
    assert_eq!(area_pos(&world, 0), (x, y));
    assert_eq!(moving(&world, 0), None);
    assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_NEUTRAL));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn monster_click_stops_the_runner_until_the_corpse_is_removed() {
    use crate::monster::ai::mode;

    const ROGUE_SCOUT: i32 = 271;
    let (mut world, [owner, _], guid) = town(ROGUE_SCOUT, 0, -3);
    let id = world.area.with_ctx(|ctx| ctx.find_monster(guid)).unwrap();
    let (x, y) = area_pos(&world, 0);
    let run = MoveCommand::Run(Position { x: (x + 7) as u16, y: y as u16 }).encode();
    for mode in [mode::DEATH, mode::DEAD] {
        world.area.st.units[id as usize].mode = mode;
        world.apply(owner, &run);
        assert!(world.slots[0].as_ref().unwrap().walker.path.points > 0);
        world.apply(owner, &click(guid));
        assert_eq!(world.slots[0].as_ref().unwrap().walker.path.points, 0);
    }

    // Consuming a corpse retains the slot and its last position.
    world.area.with_ctx(|ctx| ctx.free_unit(id));
    world.apply(owner, &run);
    let route = world.slots[0].as_ref().unwrap().walker.path.clone();
    assert!(route.points > 0);
    world.apply(owner, &click(guid));
    assert_eq!(world.slots[0].as_ref().unwrap().walker.path, route);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn removing_a_monster_drops_the_walk_target_and_rejects_new_orders() {
    use crate::item::pickup::Status;
    use crate::monster::ai::mode;

    let (mut world, [owner, _], guid) = town(AKARA, 1, -7);
    let id = world.area.with_ctx(|ctx| ctx.find_monster(guid)).unwrap();
    world.area.st.units[id as usize].mode = mode::DEAD;
    world.apply(owner, &MoveCommand::WalkToUnit { unit_type: 1, unit_id: guid }.encode());
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.target_unit.unwrap().id, guid);
    let destination = path.saved_target;
    world.area.with_ctx(|ctx| ctx.free_unit(id));
    step(&mut world);
    let route = world.slots[0].as_ref().unwrap().walker.path.clone();
    assert!(route.target_unit.is_none());
    assert_eq!(route.saved_target, destination);
    assert_eq!(moving(&world, 0), Some(pmode::TOWN_WALK));

    let run = MoveCommand::RunToUnit { unit_type: 1, unit_id: guid }.encode();
    assert_eq!(world.walk_or_run_to_entity(0, pmode::RUN, &run), Status::BadTarget);
    world.apply(owner, &click(guid));
    assert!(!world.area.st.pending_interacts.contains_key(&0));
    assert_eq!(world.slots[0].as_ref().unwrap().walker.path, route);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn interacting_with_a_departed_player_preserves_the_pending_pickup() {
    use crate::monster::live::combat::cstat;
    use d2_gs::skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget};

    let (mut world, [owner, other]) = super::two_players();
    let (item, destination) = super::sync_lane(&mut world);
    let pos = [i32::from(destination.x), i32::from(destination.y)];
    let room = world.area.map().room_at(pos[0], pos[1]).unwrap();
    world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room, pos)).unwrap().unwrap();
    let guid = world.game.clients[1].guid;
    world.remove(other);

    world.apply(owner, &super::interact(4, item));
    let pickup = WalkRequest::interact(0, 4, item, false);
    assert_eq!(world.area.st.pending_interacts[&0], pickup);
    world.apply(owner, &super::interact_ex(0, guid, 1));
    assert_eq!(world.area.st.pending_interacts[&0], pickup);

    // Both attack variants validate the target before advancing the hand counter.
    let player = world.player_unit_id(0).unwrap() as usize;
    let before = world.area.st.units[player].stat(cstat::PIERCE_IDX);
    for stand in [false, true] {
        world.apply(owner, &ClientMessage::Cast(CastCommand {
            hand: CastHand::Left,
            repeat: CastRepeat::Press,
            target: CastTarget::Unit { unit_type: 0, unit_id: guid },
            stand,
        }).encode());
        assert_eq!(world.area.st.units[player].stat(cstat::PIERCE_IDX), before);
        assert_eq!(world.area.st.pending_interacts[&0], pickup);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn standalone_area_advances_the_town_approach_without_a_world_callback() {
    let (mut world, _, guid) = town(AKARA, 1, -7);
    let (area, game) = (&mut world.area, &mut world.game);
    assert!(area.interact_and_walk(game, 0, 1, guid, false).1);
    assert_eq!(area.player_mode_mut(0).copied(), Some(pmode::RUN));
    for _ in 0..8 {
        area.game_loop(game).unwrap();
        assert_eq!(game.clients[0].unit.unwrap().stamina, STAMINA);
    }
    assert_eq!(area.player_mode_mut(0).copied(), Some(pmode::TOWN_NEUTRAL));
    assert_eq!(area.quests().unwrap().npc_session_state(guid, 0), Some(0));
    assert!(!area.st.pending_interacts.contains_key(&0));
}
