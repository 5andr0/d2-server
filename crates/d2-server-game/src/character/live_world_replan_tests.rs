use super::{MoveCommand, Position, admit_pair, area_pos, player, step, sync_lane, two_players};
use super::super::{CastPacket, LiveWorld, ServerMessage, itemtail_tests::messages, relocate};

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blocked_town_walk_publishes_the_extended_diagonal() {
    use crate::path::{COLLIDE_WALL, PLAYER_MOVE_MASK};

    let (mut world, [owner, observer]) = two_players();
    let (x, y) = area_pos(&world, 0);
    // The wall catches the player's cross at (+2, -1). Stepping back to
    // (+1, -1) leaves four unobstructed diagonal steps.
    let map = world.area.map_mut();
    for dx in 0..=6 {
        for dy in -6..=0 {
            *map.cell_at_mut(x + dx, y + dy).unwrap() &= !PLAYER_MOVE_MASK;
        }
    }
    *map.cell_at_mut(x + 3, y - 1).unwrap() |= COLLIDE_WALL;
    let (x, y) = (x as u16, y as u16);
    let end = [x + 5, y - 5];
    world.apply(owner, &MoveCommand::Walk(Position { x: x + 2, y: y - 1 }).encode());
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.prev_target, [x + 2, y - 1]);
    assert_eq!(path.saved_target, end);
    assert_eq!(&path.path_points[..path.points as usize], &[end]);
    assert_eq!(path.target, end);
    assert_eq!(world.game.clients[0].unit.unwrap().path_sp1, Some((end[0].into(), end[1].into())));

    step(&mut world);
    assert!(messages(&mut world, observer).iter().any(|message| matches!(message,
        ServerMessage::PlayerMove(m) if m.unit_id == 1 && [m.target_x, m.target_y] == end)));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blocked_town_run_keeps_the_nearby_northwest_endpoint() {
    let mut hero = player(1, b"Runner", 0);
    hero.client.unit.as_mut().unwrap().max_stamina = 100 << 8;
    let (mut world, [owner, _]) =
        admit_pair(hero, player(2, b"Watcher", 0), crate::world::generated::COMMITTED_MAP_SEED);
    let room = world.area.map().room_at(4463, 4630).unwrap();
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, [4463, 4630])).unwrap().unwrap();

    // Interrupt the westbound run just before it reaches the center of the last cell.
    let run = |x, y| MoveCommand::Run(Position { x, y }).encode();
    world.apply(owner, &run(4460, 4630));
    for _ in 0..5 {
        step(&mut world);
    }
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    let origin = path.fixed;
    assert_eq!(origin, [(4460 << 16) + 0xb000, (4630 << 16) + 0x8000]);

    // The first free alternative is two cells northwest. The player's cross
    // would be blocked again one cell farther in that direction.
    let blocked = |x, y| {
        world.area.map().block_player_type(path.room, x, y, path.collision_pattern, path.move_test_mask)
    };
    assert!(blocked(4456, 4628));
    assert!(blocked(4457, 4628));
    assert!(!blocked(4458, 4628));
    assert!(blocked(4457, 4627));
    world.apply(owner, &run(4456, 4628));
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.fixed, origin);
    assert_eq!(path.prev_target, [4456, 4628]);
    assert_eq!(path.saved_target, [4458, 4628]);
    assert_eq!(&path.path_points[..path.points as usize], &[[4458, 4628]]);
    assert_eq!(world.game.clients[0].unit.unwrap().path_sp1, Some((4458, 4628)));
    step(&mut world);
    let [x, y] = world.slots[0].as_ref().unwrap().walker.path.fixed;
    assert!(x < origin[0] && y < origin[1]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn targeted_charge_keeps_the_run_origin_and_publishes_each_combat_step() {
    use super::{ClientMessage, TimerFamily, moving, pmode};
    use crate::path::{COLLIDE_MISSILE_BARRIER, COLLIDE_MONSTER, COLLIDE_PET, PLAYER_MOVE_MASK};
    use d2_gs::skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget};

    let mut hero = player(1, b"Charger", 0);
    hero.client.class = 3;
    hero.client.level = 20;
    hero.skills.push((107, 1));
    let vitals = hero.client.unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    vitals.stamina = 100 << 8;
    vitals.max_stamina = vitals.stamina;
    let (mut world, [owner, _]) = admit_pair(hero, player(2, b"Watcher", 0), crate::world::generated::COMMITTED_MAP_SEED);
    world.host_init_level(0, 3, 0).unwrap();
    step(&mut world);
    let (x, y) = area_pos(&world, 0);
    // Keep a straight approach to a stationary zombie in the field.
    let blocked = PLAYER_MOVE_MASK | COLLIDE_MISSILE_BARRIER | COLLIDE_MONSTER | COLLIDE_PET;
    for dx in 0..=13 {
        for dy in -1..=1 {
            *world.area.map_mut().cell_at_mut(x + dx, y + dy).unwrap() &= !blocked;
        }
    }
    let room = world.area.map().room_at(x + 12, y).unwrap();
    let guid = world.spawn_quest_monster(5, Some(room as u32), x + 12, y).unwrap();
    let zombie = world.area.with_ctx(|ctx| ctx.find_monster(guid)).unwrap();
    world.area.timers.remove_unit(TimerFamily::Monster, &zombie);
    world.area.select_skill(0, 107, true);
    world.apply(owner, &MoveCommand::Run(Position { x: (x + 6) as u16, y: y as u16 }).encode());
    step(&mut world);
    assert_eq!(moving(&world, 0), Some(pmode::RUN));
    let origin = world.slots[0].as_ref().unwrap().walker.path.fixed;
    assert_ne!(origin[0] & 0xffff, 0x8000);

    world.apply(owner, &ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        target: CastTarget::Unit { unit_type: 1, unit_id: guid },
        stand: false,
    }).encode());
    let player = world.player_unit_id(0).unwrap();
    assert_eq!(world.area.st.units[player as usize].mode, pmode::SEQUENCE);
    assert_eq!(moving(&world, 0), None);
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.fixed, origin);
    assert_eq!(path.target, [(x + 12) as u16, y as u16]);
    assert_eq!(path.target_unit.unwrap().id, zombie);
    assert!(path.points > 0);
    assert_eq!(world.game.clients[0].unit.unwrap().path_sp1, Some(((x + 12) as u32, y as u32)));
    let speed = (9 << 8) * (150 + 100) / 100;
    assert_eq!((path.velocity, path.velocity_xy), (speed, [speed << 4, 0]));

    step(&mut world);
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.fixed, [origin[0] + ((speed as u32) << 4), origin[1]]);
    let mut at_strike = None;
    for _ in 0..32 {
        let host = &world.slots[0].as_ref().unwrap().walker.path;
        let unit = &world.area.st.units[player as usize];
        if unit.mode == pmode::NEUTRAL {
            assert_eq!(at_strike, Some(host.fixed));
            assert_eq!(host.velocity, speed);
            assert!(world.area.take_player_combat_path(player).is_none());
            return;
        }
        if !unit.state(18) {
            assert_eq!(*at_strike.get_or_insert(host.fixed), host.fixed);
        }
        let combat = world.area.take_player_combat_path(player).unwrap();
        assert_eq!((host.fixed, host.velocity_xy, host.points), (combat.fixed, combat.velocity_xy, combat.points));
        step(&mut world);
    }
    panic!("Charge did not return to idle");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn walk_to_player_reissues_movement_only_to_the_observer() {
    let (mut world, [owner, observer]) = two_players();
    sync_lane(&mut world);
    let (x, y) = area_pos(&world, 0);
    let move_target = |world: &mut LiveWorld, dx| {
        let room = world.area.st.map.room_at(x + dx, y).unwrap();
        world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room, [x + dx, y])).unwrap().unwrap();
        assert_eq!(area_pos(world, 1), (x + dx, y));
    };
    move_target(&mut world, 10);
    world.apply(owner, &MoveCommand::WalkToUnit { unit_type: 0, unit_id: 2 }.encode());
    step(&mut world);
    world.flush(owner, false);
    world.flush(observer, false);

    move_target(&mut world, 16);
    let follows = |message: &ServerMessage| matches!(message,
        ServerMessage::Cast(CastPacket::ToTarget { unit_id: 1, target_type: 0, target_id: 2, .. }));
    step(&mut world);
    assert!(!messages(&mut world, owner).iter().any(follows));
    let other = messages(&mut world, observer);
    let mut updates = other.into_iter().filter(follows);
    let Some(ServerMessage::Cast(CastPacket::ToTarget { x, y, .. })) = updates.next() else {
        panic!("missing walk refresh")
    };
    assert_eq!((i32::from(x), i32::from(y)), area_pos(&world, 0));
    assert!(updates.next().is_none());
    step(&mut world);
    assert!(!messages(&mut world, observer).iter().any(follows));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn walk_to_player_stops_when_sewer_stairs_put_only_y_out_of_range() {
    use super::{durance_stair_tests::{approach, click, populate, position}, pmode};
    use super::super::{TargetRef, UnitKind, live_world_cmds::resolve_walk_target, room_change};
    use crate::{
        path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
        world::warp_tile::{UNIT_WARP, resolve_warp_destination},
    };

    let mut pair = [player(1, b"Leader", 0), player(2, b"Follower", 0)];
    for hero in &mut pair {
        hero.expansion = false;
        hero.act = 1;
    }
    let [first, second] = pair;
    let (mut world, [leader, follower]) = admit_pair(first, second, 0);
    populate(&mut world, 48);
    let act = &world.act_slot(1).world;
    let (stairs, source, destination) = act.warps.iter().find_map(|warp| {
        let (to, _) = resolve_warp_destination(act, warp.room, warp.class)?;
        (act.rooms[warp.room].level == 48 && act.rooms[to].level == 49)
            .then(|| (warp.guid, act.global_room(warp.room), act.global_room(to)))
    }).expect("Sewers Level 2 down stairs");
    approach(&mut world, 48, UNIT_WARP, stairs);
    let (room, [x, y]) = position(&world);
    assert_eq!(room, source);

    // Keep the follower in the room with the warp link, on a clear approach to the leader.
    let map = world.area.map();
    let start = (6..=10).rev().find_map(|distance| {
        [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)]
            .into_iter().find_map(|(dx, dy)| {
                (3..=distance).all(|n| {
                    let (a, b) = (x + dx * n, y + dy * n);
                    map.room_contains(Some(source), a, b)
                        && !map.block_player_type(Some(source), a, b, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
                }).then_some([x + dx * distance, y + dy * distance])
            })
    }).expect("clear lane beside the down stairs");
    world.with_frame_state(|s, a, g| {
        relocate(s, a, g, 1, source, start)?;
        room_change(s, a, g, 1)
    }).unwrap().unwrap();
    world.area.sync_players_in(&world.game);
    assert_eq!(area_pos(&world, 1), (start[0], start[1]));
    world.apply(follower, &MoveCommand::WalkToUnit { unit_type: 0, unit_id: 1 }.encode());
    step(&mut world);
    let endpoint = [x as u16, y as u16];
    let path = &world.slots[1].as_ref().unwrap().walker.path;
    assert_eq!(path.saved_target, endpoint);
    assert_ne!(path.fixed, start.map(|v| ((v as u32) << 16) + 0x8000));
    for peer in [leader, follower] {
        world.flush(peer, false);
    }

    click(&mut world, leader, UNIT_WARP, stairs);
    let (room, [lx, ly]) = position(&world);
    assert_eq!(room, destination);
    let target = resolve_walk_target(&world.act_slot(1).world, &world.area, 0, 1).unwrap();
    assert_eq!((target.room, target.pos), (Some(destination), [lx as u16, ly as u16]));
    let walker = &world.slots[1].as_ref().unwrap().walker;
    assert_eq!(walker.moving, Some(pmode::WALK));
    assert_eq!(walker.path.target_unit, Some(TargetRef { kind: UnitKind::Player, id: 1 }));
    assert!(walker.path.point_index < walker.path.points);
    assert_eq!(walker.path.room, Some(source));
    assert_eq!(world.area.map().find_better_nearby_room(walker.path.room, lx, ly), Some(destination));
    let at = walker.path.subtile();
    assert!(at[0].abs_diff(target.pos[0]) <= 100 && at[1].abs_diff(target.pos[1]) > 100);

    // The failed replan samples the landing but stops at the current subtile center.
    step(&mut world);
    let walker = &world.slots[1].as_ref().unwrap().walker;
    assert_eq!(walker.moving, None);
    assert_eq!(walker.path.target_unit, None);
    assert_eq!(walker.path.target, target.pos);
    assert_eq!((walker.path.prev_target, walker.path.saved_target), (endpoint, endpoint));
    assert_eq!(walker.path.fixed, at.map(|v| (u32::from(v) << 16) + 0x8000));
    assert_eq!((walker.path.points, walker.path.velocity_xy), (0, [0, 0]));
    for peer in [leader, follower] {
        assert!(!messages(&mut world, peer).iter().any(|message| match message {
            ServerMessage::PlayerMove(m) => m.unit_type == 0 && m.unit_id == 2,
            ServerMessage::Cast(CastPacket::ToTarget { unit_type: 0, unit_id: 2, .. }) => true,
            _ => false,
        }));
    }
}
