//! Movement during room updates and player initialization.

use super::{ConnectionId, LiveWorld, MoveCommand, Peer, PeerIdentity, STATE_IN_GAME, area_pos, interact, player, step, sync_lane, two_players};
use super::super::{
    CastPacket, STAT_HITPOINTS, STAT_MAXHP, ServerMessage, TargetRef, UnitKind, advance_walkers, frame,
    itemtail_tests::{decode_messages, messages}, players, pmode, refresh_move_targets, s2c, transition,
};

fn movement(packets: Vec<ServerMessage>) -> Vec<ServerMessage> {
    packets.into_iter().filter(|packet| match packet {
        ServerMessage::PlayerMove(m) => m.unit_type == 0 && m.unit_id == 1,
        ServerMessage::Cast(CastPacket::ToTarget { unit_type: 0, unit_id: 1, .. }) => true,
        ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id: 1, hit_class: 7, .. }) => true,
        _ => false,
    }).collect()
}

fn point(world: &LiveWorld, flags: u8) -> ServerMessage {
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    let [x, y] = path.subtile();
    let [target_x, target_y] = path.target;
    ServerMessage::PlayerMove(s2c::PlayerMove { unit_type: 0, unit_id: 1, flags, target_x, target_y, hit_class: 0, x, y })
}

fn reveal(world: &LiveWorld, recipient: usize) -> Vec<ServerMessage> {
    let snapshot = players(&world.slots, &world.game, &world.area, &world.act_slot(0).world);
    movement(decode_messages(transition::player_init(&world.game, Some(&world.area), &snapshot, 0, recipient)))
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn death_after_the_run_step_replaces_the_observer_move_in_the_same_update() {
    check_run_updates(RunStep::First, &[RunHit::None, RunHit::Death]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn recovery_and_block_after_the_run_step_replace_only_the_interrupted_move() {
    check_run_updates(RunStep::First, &[RunHit::LifeOnly, RunHit::Recovery, RunHit::Block, RunHit::BlockOnCooldown]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quiet_walk_crossing_links_the_player_before_a_later_attack_and_life_hit() {
    use super::{Position, TimerFamily, quest_timer_tests::populate};
    use super::super::{relocate, room_change};
    use crate::{
        monster::{ai::{AiHost, AiMonster, ModeChange, mode}, damage::Damage},
        path::PLAYER_MOVE_MASK,
        world::object_ops::BARREL_CLASS,
    };

    for (cross, prelinked) in [(false, false), (true, false), (true, true)] {
        let (mut world, peers) = super::two_players_at(false, 0);
        populate(&mut world, 0, 3);
        // Open a straight lane at an interior boundary of the generated field.
        let map = world.area.map();
        let (west, east, x, y) = map.rooms.iter().enumerate().find_map(|(west, grid)| {
            if world.room_level(west) != Some(3) || grid.width < 10 {
                return None;
            }
            let x = grid.x0 + grid.width;
            (grid.y0 + 5..grid.y0 + grid.height - 5).find_map(|y| {
                let east = map.find_better_nearby_room(Some(west), x, y)?;
                (world.room_level(east) == Some(3) && map.room_contains(Some(east), x + 9, y - 5)
                    && map.room_contains(Some(east), x + 9, y + 5)).then_some((west, east, x, y))
            })
        }).expect("adjacent field rooms");
        for px in x - 5..=x + 9 {
            for py in y - 5..=y + 5 {
                *world.area.map_mut().cell_at_mut(px, py).unwrap() &= !PLAYER_MOVE_MASK;
            }
        }
        let (start, from) = if cross { (west, x - 3) } else { (east, x + 1) };
        for (seat, room, at) in [(0, start, [from, y]), (1, east, [x + 3, y + 4])] {
            world.with_frame_state(|s, a, g| relocate(s, a, g, seat, room, at)).unwrap().unwrap();
            world.with_frame_state(|s, a, g| room_change(s, a, g, seat)).unwrap().unwrap();
        }
        let guid = world.spawn_quest_monster(5, Some(east as u32), x + 3, y - 4).unwrap();
        let monster = world.area.with_ctx(|ctx| ctx.find_monster(guid)).unwrap();
        world.area.timers.remove_unit(TimerFamily::Monster, &monster);
        let player = world.player_unit_id(0).unwrap();
        step(&mut world);
        world.apply(peers[0], &MoveCommand::Walk(Position { x: (x + 8) as u16, y: y as u16 }).encode());
        // Drain the initial announcement and stop one step short of the chosen cell.
        let cell = if cross { x } else { x + 4 };
        for _ in 0..32 {
            step(&mut world);
            let path = &world.slots[0].as_ref().unwrap().walker.path;
            if path.fixed[0] as i32 + path.velocity_xy[0] >= cell << 16 {
                break;
            }
        }
        assert_eq!(area_pos(&world, 0), (cell - 1, y));
        for peer in peers {
            world.flush(peer, false);
        }
        world.with_frame_state(|state, area, game| {
            area.game_loop_with_inits(
                game,
                &mut |_, _| Ok(()),
                &mut |_, _, _, _| {},
                &mut |area, game| {
                    assert_eq!(game.clients[0].current_unit_room(), Some(start as u32));
                    assert!(!game.clients[0].linked);
                    if prelinked {
                        // The monster already has a destination link newer than the old player
                        // link. Transferring must put the player ahead of that monster again.
                        area.st.link_player_for_update(game, player);
                        assert!(area.st.link_marks.contains_key(&(player as usize)));
                        assert!(area.st.link_monster_for_update(game, monster));
                    }
                    let arrivals = advance_walkers(state, area, game).unwrap();
                    let walker = &state.slots[0].as_ref().unwrap().walker;
                    assert_eq!(walker.moving, Some(pmode::WALK));
                    assert_eq!(walker.path.subtile(), [cell as u16, y as u16]);
                    assert_eq!(walker.path.room, Some(east));
                    assert_eq!(game.clients[0].current_unit_room(), Some(east as u32));
                    assert!(game.clients[0].mode_message.is_none());
                    Ok(arrivals)
                },
                &mut |_, _| {},
                &mut |_, _| {},
                &mut |area, game| {
                    let unit = &area.st.units[monster as usize];
                    assert_eq!(unit.room, Some(east as u32));
                    assert_eq!(area.st.units[player as usize].room, unit.room);
                    let mut actor = AiMonster {
                        id: monster, class_id: unit.class_id, mode: unit.mode, act: 0, seed: unit.seed.clone(),
                        ai: Default::default(), stats: Default::default(), vision: None, flags: 0,
                    };
                    let attack = ModeChange { mode: mode::ATTACK1, target: Some(player), x: 0, y: 0, path_type: None };
                    let before = area.st.units[player as usize].stat(STAT_HITPOINTS);
                    area.with_game_ctx(Some(game), |ctx| {
                        assert_eq!(ctx.transition(&mut actor, attack, true), 1);
                        let mut damage = Damage { result_flags: 0x4001, phys: 1 << 8, ..Damage::default() };
                        ctx.apply_object_counter_attack(BARREL_CLASS, player, &mut damage);
                    });
                    let victim = &area.st.units[player as usize];
                    assert_eq!(victim.mode, pmode::WALK);
                    assert!((1..before).contains(&victim.stat(STAT_HITPOINTS)));
                    area.sync_players_out(game);
                    Ok(())
                },
                &mut |_, _, _| Ok(()),
                &mut |_, _, _| Ok(()),
                &mut |_, _, _, _| Vec::new(),
                &mut |_, _, _| unreachable!(),
            )
        }).unwrap().unwrap();

        for (viewer, client) in world.game.clients.iter().enumerate() {
            let mut order = Vec::new();
            for packet in crate::live_quest_tests::queued_frames(client) {
                if packet[0] == 0x6C {
                    let (action, _) = d2_gs::monsters::decode(&packet).unwrap().unwrap();
                    if action.unit_id().0 == guid {
                        order.push(0x6C);
                    }
                } else {
                    match ServerMessage::decode(&packet) {
                        Ok(ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id: 1, hit_class: 0x13, .. })) => order.push(0x0D),
                        Ok(ServerMessage::PlayerMove(m)) if m.unit_type == 0 && m.unit_id == 1 => panic!("unexpected move for viewer {viewer}"),
                        _ => {}
                    }
                }
            }
            let expected = if cross && !prelinked { [0x6C, 0x0D] } else { [0x0D, 0x6C] };
            assert_eq!(order, expected, "viewer {viewer}, cross={cross}, prelinked={prelinked}");
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum RunHit {
    None,
    Death,
    LifeOnly,
    Recovery,
    Block,
    BlockOnCooldown,
}

#[derive(Clone, Copy)]
enum RunStep {
    First,
    Arrival,
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn run_arrival_reports_post_hit_life_and_only_accepted_recovery_replaces_neutral() {
    check_run_updates(RunStep::Arrival, &[RunHit::None, RunHit::BlockOnCooldown, RunHit::Recovery, RunHit::LifeOnly]);
}

fn check_run_updates(step_kind: RunStep, hits: &[RunHit]) {
    use crate::{monster::{damage::Damage, live::combat::cstat}, world::object_ops::BARREL_CLASS};

    for &hit in hits {
        let (mut world, [observer, owner]) = super::two_players_at(false, 0);
        for seat in [0, 1] {
            world.host_init_level(seat, 3, 0).unwrap();
        }
        step(&mut world);
        for peer in [observer, owner] {
            world.flush(peer, false);
        }
        let player = world.player_unit_id(1).unwrap();
        let guid = world.game.clients[1].guid;
        let vitals = world.game.clients[1].unit.as_mut().unwrap();
        vitals.max_stamina = 10 << 8;
        vitals.stamina = vitals.max_stamina;
        let start = world.slots[1].as_ref().unwrap().walker.path.fixed;
        super::start_run(&mut world, owner, 1);
        let on_arrival = matches!(step_kind, RunStep::Arrival);
        for tick in 0..200 {
            world.with_frame_state(|state, area, game| {
                let state = std::cell::RefCell::new(state);
                area.game_loop_with_inits(
                    game,
                    &mut |_, _| Ok(()),
                    &mut |_, _, _, _| {},
                    &mut |area, game| {
                        let mut state = state.borrow_mut();
                        let arrivals = advance_walkers(&mut state, area, game).unwrap();
                        let walker = &state.slots[1].as_ref().unwrap().walker;
                        match step_kind {
                            RunStep::First => assert_eq!(walker.moving, Some(pmode::RUN)),
                            RunStep::Arrival if walker.moving.is_some() => return Ok(arrivals),
                            RunStep::Arrival => assert_eq!(area.st.units[player as usize].mode, pmode::NEUTRAL),
                        }
                        assert_ne!(walker.path.fixed, start);
                        assert!(game.update_list.contains(&1));
                        assert!(game.clients[1].mode_message.is_some());
                        Ok(arrivals)
                    },
                    &mut |_, _| {},
                    &mut |_, _| {},
                    &mut |area, game| {
                        let moving = state.borrow().slots[1].as_ref().unwrap().walker.moving;
                        if on_arrival && moving.is_some() {
                            return Ok(());
                        }
                        let unchanged = if on_arrival { pmode::NEUTRAL } else { pmode::RUN };
                        // Resolve the hit after movement, before room dispatch.
                        if !matches!(hit, RunHit::None) {
                            let unit = &mut area.st.units[player as usize];
                            let before = unit.stat(STAT_HITPOINTS);
                            let (result_flags, phys, mode) = match hit {
                                RunHit::None => unreachable!(),
                                RunHit::Death => (0, 500 << 8, pmode::DEATH),
                                RunHit::LifeOnly => {
                                    let loss = if on_arrival { unit.stat(STAT_MAXHP) / 4 } else { 1 << 8 };
                                    (0x4001, loss, unchanged)
                                }
                                // Half of maximum life bypasses both recovery rolls.
                                RunHit::Recovery => (5, unit.stat(STAT_MAXHP) / 2, pmode::GETHIT),
                                RunHit::Block | RunHit::BlockOnCooldown => {
                                    let ready = matches!(hit, RunHit::Block);
                                    let elapsed = if ready { 20 } else { 1 };
                                    unit.set(cstat::LASTBLOCKFRAME, area.st.frame as i32 - elapsed);
                                    (0x10, 0, if ready { pmode::BLOCK } else { unchanged })
                                }
                            };
                            let hit_class = if on_arrival { 0x20 } else { 0 };
                            let mut damage = Damage { result_flags, phys, hit_class, ..Damage::default() };
                            area.with_game_ctx(Some(game), |ctx| ctx.apply_object_counter_attack(BARREL_CLASS, player, &mut damage));
                            let unit = &area.st.units[player as usize];
                            assert_eq!(unit.mode, mode, "{hit:?}");
                            if matches!(hit, RunHit::LifeOnly | RunHit::Recovery) {
                                let after = unit.stat(STAT_HITPOINTS);
                                assert!((1..before).contains(&after), "{hit:?}");
                                if on_arrival {
                                    let max = unit.stat(STAT_MAXHP) >> 8;
                                    assert!((after >> 8) * 100 / max < (before >> 8) * 100 / max);
                                }
                            }
                            area.sync_players_out(game);
                        }
                        super::super::sync_combat_path(&mut state.borrow_mut(), area, game, 1);
                        Ok(())
                    },
                    &mut |area, game, _| {
                        refresh_move_targets(&state.borrow(), area, game);
                        Ok(())
                    },
                    &mut |_, _, _| Ok(()),
                    &mut |_, _, _, _| Vec::new(),
                    &mut |_, _, _| unreachable!(),
                )
            }).unwrap().unwrap();
            if !on_arrival || world.slots[1].as_ref().unwrap().walker.moving.is_none() {
                break;
            }
            assert!(tick < 199, "run did not finish");
            for peer in [observer, owner] {
                world.flush(peer, false);
            }
        }

        let modes = |world: &mut LiveWorld, peer| messages(world, peer).into_iter().filter(|packet| match packet {
            ServerMessage::PlayerMove(m) => m.unit_type == 0 && m.unit_id == guid,
            ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id, .. }
                | CastPacket::ToTarget { unit_type: 0, unit_id, .. }) => *unit_id == guid,
            _ => false,
        }).collect::<Vec<_>>();
        let seen = modes(&mut world, observer);
        let own = modes(&mut world, owner);
        if on_arrival {
            let unit = &world.area.st.units[player as usize];
            let life = ((unit.stat(STAT_HITPOINTS) >> 8) * 100 / (unit.stat(STAT_MAXHP) >> 8)) as u8;
            let [x, y] = world.slots[1].as_ref().unwrap().walker.path.subtile();
            assert_eq!(unit.pos, (i32::from(x), i32::from(y)));
            let packet = |hit_class, hit_type| ServerMessage::Cast(CastPacket::PlayerHit {
                unit_type: 0, unit_id: guid, hit_class, x, y, hit_type, life,
            });
            match hit {
                RunHit::LifeOnly => {
                    assert_eq!(seen, [packet(7, 0), packet(0x13, 0x20)]);
                    assert_eq!(own, [packet(0x13, 0x20)]);
                }
                RunHit::None | RunHit::BlockOnCooldown => {
                    assert_eq!(seen, [packet(7, 0)], "{hit:?}");
                    assert!(own.is_empty(), "{hit:?} {own:?}");
                }
                RunHit::Recovery => {
                    assert_eq!(seen, [packet(6, 0x20)]);
                    assert_eq!(own, seen);
                }
                _ => unreachable!(),
            }
            continue;
        }
        let replacement = match hit {
            RunHit::Death => Some(8),
            RunHit::Recovery => Some(6),
            RunHit::Block => Some(0x12),
            RunHit::None | RunHit::LifeOnly | RunHit::BlockOnCooldown => None,
        };
        if let Some(expected) = replacement {
            assert!(matches!(seen.as_slice(), [ServerMessage::Cast(CastPacket::PlayerHit { hit_class, .. })]
                if *hit_class == expected), "{hit:?} {seen:?}");
            assert_eq!(own, seen);
        } else if matches!(hit, RunHit::LifeOnly) {
            assert!(matches!(seen.as_slice(), [ServerMessage::PlayerMove(m),
                ServerMessage::Cast(CastPacket::PlayerHit { hit_class: 0x13, .. })] if m.flags == 0x17), "{seen:?}");
            assert_eq!(own, &seen[1..]);
        } else {
            assert!(matches!(seen.as_slice(), [ServerMessage::PlayerMove(m)] if m.flags == 0x17), "{hit:?} {seen:?}");
            assert!(own.is_empty(), "{hit:?} {own:?}");
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn idle_reveals_follow_life_changes_without_another_move() {
    let (mut world, _) = two_players();
    let [x, y] = world.slots[0].as_ref().unwrap().walker.path.subtile();
    // Drop fractional points from both stats before calculating the percentage.
    for (hp, max, life) in [((17 << 8) + 192, (50 << 8) + 64, 34), ((42 << 8) + 64, (60 << 8) + 192, 70)] {
        let player = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
        player.set(STAT_HITPOINTS, hp);
        player.set(STAT_MAXHP, max);
        world.area.sync_players_out(&mut world.game);

        assert_eq!(reveal(&world, 1), [ServerMessage::Cast(CastPacket::PlayerHit {
            unit_type: 0, unit_id: 1, hit_class: 7, x, y, hit_type: 0, life,
        })]);
        assert!(reveal(&world, 0).is_empty());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn entity_walk_and_run_select_packets_per_observer_on_update_and_reveal() {
    let (mut world, [owner, near]) = two_players();
    let far = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    let observer = player(3, b"Watcher", 0);
    world.admit(far, observer.client.clone(), &observer, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;
    step(&mut world);
    for peer in [owner, near, far] {
        world.flush(peer, false);
    }

    let (item, _) = sync_lane(&mut world);
    let start = world.slots[0].as_ref().unwrap().walker.path.subtile();
    let room = world.game.clients[0].room.unwrap();
    // Keep the walker's room visible to both observers and register the target
    // in a second room only the first observer holds.
    let other = *world.game.clients[1].adjacent_rooms.iter().find(|&&r| r != room).unwrap();
    let loot = world.area.st.loot.as_mut().unwrap();
    let index = loot.find(item).unwrap();
    loot.items[index].room = Some(other);
    world.game.clients[2].adjacent_rooms = vec![room];
    world.game.clients[0].new_unit = true;
    world.apply(owner, &MoveCommand::WalkToUnit { unit_type: 4, unit_id: item }.encode());
    for (mode, flags, xy_flags, count) in [(pmode::TOWN_WALK, 0, 1, 2), (pmode::RUN, 0x18, 0x17, 1)] {
        if mode == pmode::RUN {
            world.game.clients[0].unit.as_mut().unwrap().stamina = 10 << 8;
            world.apply(owner, &MoveCommand::RunToUnit { unit_type: 4, unit_id: item }.encode());
        }
        step(&mut world);
        let walker = &world.slots[0].as_ref().unwrap().walker;
        assert_eq!(walker.moving, Some(mode));
        let [x, y] = walker.path.subtile();
        let entity = ServerMessage::Cast(CastPacket::ToTarget {
            unit_type: 0, unit_id: 1, flags, target_type: 4, target_id: item, x, y,
        });
        let fallback = point(&world, xy_flags);
        // A new player is initialized before its ordinary mode update.
        assert_eq!(movement(messages(&mut world, near)), vec![entity.clone(); count]);
        assert_eq!(movement(messages(&mut world, far)), vec![fallback.clone(); count]);
        assert!(movement(messages(&mut world, owner)).is_empty());
        // Later reveals still report the ongoing mode after update cleanup.
        assert_eq!(reveal(&world, 1), [entity]);
        assert_eq!(reveal(&world, 2), [fallback]);
        assert!(reveal(&world, 0).is_empty());
    }
    assert_ne!(world.slots[0].as_ref().unwrap().walker.path.subtile(), start);

    // On first placement each room becomes visible before its occupants, while
    // the client still has no assigned room.
    world.game.clients[2].room = None;
    assert_eq!(reveal(&world, 2), [point(&world, 0x17)]);
    world.game.clients[2].adjacent_rooms.push(other);
    assert_eq!(reveal(&world, 2), reveal(&world, 1));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn object_approach_reveals_follow_the_path_target_even_with_a_pending_interaction() {
    let (mut world, [owner, _]) = two_players();
    sync_lane(&mut world);
    let (x, y) = area_pos(&world, 0);
    let room = world.area.map().room_at(x + 12, y).unwrap();
    let act = &mut world.acts[0].as_mut().unwrap().world;
    let chest = act.create_object(&mut world.area.st.map, 0x18d, [x + 12, y], room, 0).unwrap();
    world.game.clients[0].unit.as_mut().unwrap().stamina = 10 << 8;
    world.apply(owner, &interact(2, chest));
    assert_eq!(world.slots[0].as_ref().unwrap().walker.target, Some(chest));
    assert!(matches!(reveal(&world, 1).as_slice(),
        [ServerMessage::Cast(CastPacket::ToTarget { target_type: 2, target_id, flags: 0x18, .. })] if *target_id == chest));

    for target in [None, Some(TargetRef { kind: UnitKind::Player, id: 1 })] {
        world.slots[0].as_mut().unwrap().walker.path.set_target(target);
        assert_eq!(reveal(&world, 1), [point(&world, 0x17)]);
        assert_eq!(world.area.st.pending_interacts[&0].guid, chest);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn departure_drops_the_walk_target_and_rejects_a_new_run_to_the_same_guid() {
    use crate::item::pickup::Status;

    let (mut world, [leader, follower]) = two_players();
    super::leave_start(&mut world, follower);
    let guid = world.game.clients[0].guid;
    world.apply(follower, &MoveCommand::WalkToUnit { unit_type: 0, unit_id: guid }.encode());
    step(&mut world);
    let path = &world.slots[1].as_ref().unwrap().walker.path;
    assert_eq!(path.target_unit, Some(TargetRef { kind: UnitKind::Player, id: guid }));
    let (before, destination) = (path.fixed, path.saved_target);

    world.remove(leader);
    step(&mut world);
    let walker = &world.slots[1].as_ref().unwrap().walker;
    assert_eq!(walker.moving, Some(pmode::TOWN_WALK));
    assert_ne!(walker.path.fixed, before);
    assert_eq!(walker.path.saved_target, destination);
    assert!(walker.path.target_unit.is_none());

    let route = walker.path.clone();
    let run = MoveCommand::RunToUnit { unit_type: 0, unit_id: guid }.encode();
    assert_eq!(world.walk_or_run_to_entity(1, pmode::RUN, &run), Status::BadTarget);
    assert_eq!(world.slots[1].as_ref().unwrap().walker.path, route);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_target_removed_after_the_step_falls_back_to_sp1_until_arrival() {
    let (mut world, [owner, observer]) = two_players();
    let (item, _) = sync_lane(&mut world);
    // Keep an ordinary walk so the run toggle can refresh it after the item disappears.
    world.game.clients[0].unit.as_mut().unwrap().stamina = 10 << 8;
    world.apply(owner, &MoveCommand::RunToUnit { unit_type: 4, unit_id: item }.encode());
    world.apply(owner, &[0x54]);
    assert_eq!(world.slots[0].as_ref().unwrap().walker.moving, Some(pmode::WALK));
    world.with_frame_state(advance_walkers).unwrap().unwrap();
    assert!(world.game.clients[0].mode_near_target.is_some());
    let loot = world.area.st.loot.as_mut().unwrap();
    let index = loot.find(item).unwrap();
    loot.items.remove(index);
    world.with_frame_state(|state, area, game| refresh_move_targets(state, area, game)).unwrap();
    frame::packet_update_for_client(&mut world.game, 0, 1);
    let fallback = point(&world, 1);
    assert_eq!(movement(messages(&mut world, observer)), [fallback.clone()]);
    assert_eq!(reveal(&world, 1), [fallback]);
    frame::process_unit_update_flags(&mut world.game);

    world.game.clients[0].unit.as_mut().unwrap().stamina = 10 << 8;
    world.apply(owner, &[0x53]);
    step(&mut world);
    let walker = &world.slots[0].as_ref().unwrap().walker;
    assert_eq!(walker.moving, Some(pmode::RUN));
    assert!(walker.path.target_unit.is_none());
    assert_eq!(movement(messages(&mut world, observer)), [point(&world, 0x17)]);
    for _ in 0..80 {
        step(&mut world);
        if world.slots[0].as_ref().unwrap().walker.moving.is_none() {
            break;
        }
    }
    assert!(matches!(movement(messages(&mut world, observer)).as_slice(),
        [ServerMessage::Cast(CastPacket::PlayerHit { hit_class: 7, hit_type: 0, .. })]));
    assert!(movement(messages(&mut world, owner)).is_empty());
}
