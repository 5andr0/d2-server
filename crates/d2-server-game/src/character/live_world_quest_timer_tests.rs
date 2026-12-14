//! Quest timer ordering and act selection through the live frame loop.

use d2_gs::d2gs_messages::ServerMessage;

use super::{LiveWorld, MoveCommand, Peer, admit_pair, area_pos, player, step, two_players};
use super::super::{itemtail_tests::messages, operate_world_object, prepare, relocate, room_change};
use crate::quest::{Quests, TimerFn, a3q3, code, ev, int, qs, real, unit};
use crate::seed::Seed;

#[path = "andariel_timer_tests.rs"]
mod andariel_timer_tests;
#[path = "cairn_portal_tests.rs"]
mod cairn_portal_tests;
#[path = "staff_portal_tests.rs"]
mod staff_portal_tests;

pub(super) fn populate(world: &mut LiveWorld, act: u8, level: i32) {
    let map = &mut world.acts[usize::from(act)].as_mut().unwrap().world;
    world.area.map_mut().with_act_slice(map.room_base, map.rooms.len(), act, |collision| {
        for room in 0..map.rooms.len() {
            if map.rooms[room].level == level {
                map.init_room_ex(collision, room).unwrap();
            }
        }
    });
    world.with_frame_state(prepare).unwrap().unwrap();
}

fn shrine_game() -> (LiveWorld, [Peer; 2]) {
    let mut hero = player(1, b"Blade", 0);
    hero.act = 2;
    hero.quest_record[usize::from(real::ABLE_ACT3)] = 1 << qs::COMPLETED;
    let (mut world, peers) = admit_pair(hero, player(2, b"Raven", 0), 0);
    populate(&mut world, 2, 78);
    let map = &world.act_slot(2).world;
    let shrine = map.objects.iter().find(|o| o.shape.init == 25).expect("Gidbinn shrine");
    let (guid, room, at) = (shrine.guid, map.global_room(shrine.room), shrine.position);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, at)).unwrap().unwrap();
    step(&mut world);
    world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 0, guid)).unwrap().unwrap();
    let q = world.area.quests().unwrap();
    assert_eq!((q.tick, q.timers[0].quest, q.timers[0].ticks), (0, int::BLADE, 7));
    assert!(q.quest(int::BLADE).sp.a3q3.timer_armed);
    (world, peers)
}

fn ticks(world: &mut LiveWorld, range: std::ops::RangeInclusive<u32>) {
    for tick in range {
        world.area.st.ai.history_tick_ms = Some(tick * 800);
        world.frame(tick * 20, Default::default()).unwrap();
        let q = world.area.quests().unwrap();
        assert_eq!((q.tick, q.tick_ms), (tick as i32, tick * 800));
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_ending_checks_elapsed_time_only_on_due_quest_passes() {
    let (mut world, peers) = super::two_players_at(false, 0);
    world.set_open_host(true);
    let q = world.area.quests_mut().unwrap();
    let index = q.find(int::TERRORS_END).unwrap();
    let sp = &mut q.list[index].sp;
    sp.diablo_killed = true;
    sp.need_leave = true;
    sp.kill_tick = 50_000;
    q.add_timer(int::TERRORS_END, TimerFn::QuitAfterDiablo, 1);

    // Time alone cannot fire the callback. Its two-pass interval and the strict
    // comparison at 75 seconds both have to be satisfied.
    for (frame, elapsed) in [(20, 124_999), (40, 125_000), (60, 125_001)] {
        world.area.st.ai.history_tick_ms = Some(elapsed);
        world.frame(frame, Default::default()).unwrap();
        assert_eq!(world.area.quests().unwrap().tick_ms, elapsed);
        assert!(world.take_save_file_request().is_none());
    }
    world.frame(80, Default::default()).unwrap();
    let saves = world.take_save_file_request().expect("save after 75 seconds");
    assert_eq!(saves.iter().map(|(peer, _)| *peer).collect::<Vec<_>>(), peers);
    assert!(world.take_save_file_request().is_none());
    for (frame, elapsed) in [(100, 145_000), (120, 145_000), (140, 145_001)] {
        world.area.st.ai.history_tick_ms = Some(elapsed);
        world.frame(frame, Default::default()).unwrap();
        assert!(world.take_quest_leave(None).is_none());
    }
    world.frame(160, Default::default()).unwrap();
    assert_eq!(world.take_quest_leave(None), Some(peers[1]));
    assert!(world.take_quest_leave(None).is_none());
    assert!(world.take_save_file_request().is_none());
}

fn shrine_room(world: &LiveWorld) -> (usize, u32) {
    let act = &world.act_slot(2).world;
    let room = act.objects.iter().find(|o| o.shape.init == 25).unwrap().room;
    (room, act.global_room(room) as u32)
}

fn pending_pack(blocked: bool) -> (LiveWorld, usize, u32) {
    let (mut world, _) = shrine_game();
    ticks(&mut world, 1..=7);
    let (room, global) = shrine_room(&world);
    if blocked {
        world.area.map_mut().rooms[global as usize].cells.fill(u16::MAX);
    }
    // Simulate an AI draw after the frame's population pass, before quest timers.
    world.area.st.ai.rooms.get_mut(&global).unwrap().seed.draw();
    assert_ne!(world.area.ai_ext().rooms[&global].seed, world.act_slot(2).world.population.active(room).unwrap().seed);
    (world, room, global)
}

fn check_pack_placement(blocked: bool) {
    // Use the same generated collision and a single authoritative room seed as a control.
    // This includes the variable numbers of rejected positions and minion searches.
    let (mut expected, game_seed, leader) = {
        let (mut control, room, global) = pending_pack(blocked);
        let act = &mut control.acts[2].as_mut().unwrap().world;
        let before = control.area.ai_ext().rooms[&global].seed.clone();
        act.population.active_mut(room).unwrap().seed = before.clone();
        let (leader, spawns) = control.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 2, |map| {
            act.spawn_room_unique_pack(map, room, 0x197).unwrap()
        });
        let after = act.population.active(room).unwrap().seed.clone();
        assert_ne!(after, before);
        assert_eq!(leader.is_none(), blocked);
        let position = leader.map(|guid| {
            let spawn = spawns.iter().find(|s| s.guid == guid).unwrap();
            (guid, spawn.x, spawn.y)
        });
        (after, control.rng.game(), position)
    };

    let (mut world, room, global) = pending_pack(blocked);
    let before = world.rng.game();
    // Publishing the act must also preserve unrelated AI draws in its other rooms.
    let act = &world.act_slot(2).world;
    let other = act.population.act.iter().copied().find(|&r| r != room).unwrap();
    let other_global = act.global_room(other) as u32;
    let other_seed = &mut world.area.st.ai.rooms.get_mut(&other_global).unwrap().seed;
    other_seed.draw();
    let untouched = other_seed.clone();
    let acts = world.acts.each_mut().map(|slot| slot.as_mut().map(|s| &mut s.world));
    crate::world::act45_live::process_quest_timers_in_acts(acts, &mut world.area, &mut world.game, 8 * 800);
    let q = world.area.quests().unwrap();
    assert_eq!(q.tick, 8);
    assert!(!q.quest(int::BLADE).sp.a3q3.timer_armed);
    assert!(!q.timers.iter().any(|t| t.quest == int::BLADE));
    let actual = a3q3::serpent_guid(q).map(|guid| {
        let target = q.unit(unit::MONSTER, guid).unwrap();
        assert!(q.attached[&target.unit()].contains(&int::BLADE));
        (guid, target.x, target.y)
    });
    assert_eq!(actual, leader);
    assert_eq!(world.rng.game(), game_seed);
    if blocked {
        assert_eq!(game_seed, before);
        assert!(q.quest(int::BLADE).sp.a3q3.serpent_arrived);
    }

    let check = |world: &LiveWorld, expected: &Seed| {
        let population = &world.act_slot(2).world.population;
        assert_eq!(&population.active(room).unwrap().seed, expected);
        assert_eq!(&world.area.ai_ext().rooms[&global].seed, expected);
        assert_eq!(population.active(other).unwrap().seed, untouched);
        assert_eq!(world.area.ai_ext().rooms[&other_global].seed, untouched);
    };
    check(&world, &expected);
    let act = &mut world.acts[2].as_mut().unwrap().world;
    act.cleanup_idle_rooms(&mut world.area, 160).unwrap();
    check(&world, &expected);
    assert_eq!(world.area.st.ai.rooms.get_mut(&global).unwrap().seed.draw(), expected.draw());
    world.acts[2].as_mut().unwrap().world.cleanup_idle_rooms(&mut world.area, 168).unwrap();
    check(&world, &expected);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_placement_continues_the_live_room_seed_through_cleanup() {
    check_pack_placement(false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_blocked_placement_keeps_probe_draws_without_creating_a_leader() {
    check_pack_placement(true);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_timer_counts_a_linked_player_body_after_resurrection_in_kurast() {
    for linked in [true, false] {
        let (mut world, [hero, _]) = shrine_game();
        ticks(&mut world, 1..=7);
        let (_, room) = shrine_room(&world);
        let owner = world.player_unit_id(0).unwrap();
        world.area.player_death(owner);
        world.area.sync_players_out(&mut world.game);
        step(&mut world);
        world.apply(hero, &MoveCommand::Resurrect.encode());
        step(&mut world);
        let town = world.area.st.units[owner as usize].room.unwrap();
        assert_eq!(world.room_level(town as usize), Some(75));

        // Isolate the room unlink from retirement of the shrine itself. An
        // inactive body retains its room number for subsequent restoration.
        if !linked {
            world.area.deactivate_corpses(room);
        }
        let [body] = world.area.st.combat.corpses.as_slice() else { panic!("expected one player body") };
        assert_eq!((body.owner, body.room, body.room_link != 0), (owner, Some(room), linked));
        ticks(&mut world, 8..=8);
        let q = world.area.quests().unwrap();
        assert!(!q.player_order().into_iter().any(|p| q.near_room(p, Some(room))));
        let blade = q.quest(int::BLADE);
        assert!(!blade.sp.a3q3.timer_armed);
        assert_eq!(blade.has(ev::MONSTER_KILLED), linked);
        assert_eq!(a3q3::serpent_guid(q).is_some(), linked);
        if let Some(guid) = a3q3::serpent_guid(q) {
            let leader = q.unit(unit::MONSTER, guid).unwrap();
            assert_eq!((leader.class, leader.room), (0x197, Some(room)));
            assert!(q.attached[&leader.unit()].contains(&int::BLADE));
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_leader_returns_with_its_quest_and_drops_one_blade_after_retirement() {
    let (mut world, _) = shrine_game();
    ticks(&mut world, 1..=8);
    let (room, global) = shrine_room(&world);
    let q = world.area.quests().unwrap();
    let guid = a3q3::serpent_guid(q).unwrap();
    let leader = q.unit(unit::MONSTER, guid).unwrap();
    assert_eq!(leader.room, Some(global));
    assert!(q.attached[&leader.unit()].contains(&int::BLADE));
    let site = [leader.x, leader.y];

    let visit = |world: &mut LiveWorld, room, at| {
        world.with_frame_state(|s, a, g| {
            relocate(s, a, g, 0, room, at)?;
            room_change(s, a, g, 0)
        }).unwrap().unwrap();
        world.area.sync_players_in(&world.game);
    };
    let (town, at) = world.resolve_act_start(2).unwrap();
    visit(&mut world, town, at);
    assert_eq!(world.act_slot(2).world.clients[room], 0);
    let start = world.game.frame / 12;
    for sample in 1..=11 {
        world.frame((start + sample) * 12, Default::default()).unwrap();
    }
    let act = &world.act_slot(2).world;
    assert!(!act.activation.is_allocated(room));
    assert!(act.population.inactive[room].iter().any(|m| m.guid as u32 == guid && !m.dead));
    assert!(world.area.quests().unwrap().unit(unit::MONSTER, guid).is_none());

    populate(&mut world, 2, 78);
    visit(&mut world, global as usize, site);
    let q = world.area.quests().unwrap();
    assert_eq!(a3q3::serpent_guid(q), Some(guid));
    let returned = q.unit(unit::MONSTER, guid).unwrap();
    assert_eq!((returned.class, returned.room), (0x197, Some(global)));
    assert_eq!(world.area.st.units.iter().filter(|u| u.kind == u32::from(unit::MONSTER) && u.guid == guid).count(), 1);
    assert_eq!(q.attached[&returned.unit()].iter().filter(|&&id| id == int::BLADE).count(), 1);
    assert!(q.quest(int::BLADE).has(ev::MONSTER_KILLED));
    let blades = |world: &LiveWorld| {
        world.area.st.loot.as_ref().unwrap().items.iter().filter(|g| g.item.code == code(b"g33 ")).count()
    };
    assert_eq!(blades(&world), 0);
    assert!(world.area.kill_scripted(guid, 0));
    assert!(!world.area.quests().unwrap().quest(int::BLADE).has(ev::MONSTER_KILLED));
    step(&mut world);
    assert_eq!(blades(&world), 1);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn blood_ravens_newer_timer_leaves_the_gidbinn_leader_in_act_three() {
    let (mut world, peers) = shrine_game();
    ticks(&mut world, 1..=7);
    populate(&mut world, 0, 17);
    let raven = world.area.st.units.iter()
        .find(|u| u.kind == u32::from(unit::MONSTER) && u.class_id == 0x10b).expect("Blood Raven");
    let (guid, room, (x, y)) = (raven.guid, raven.room.unwrap(), raven.pos);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room as usize, [x, y])).unwrap().unwrap();
    step(&mut world);
    assert!(world.area.kill_scripted(guid, 1));
    let q = world.area.quests().unwrap();
    assert!(q.qget(1, real::BURIAL, qs::REWARD_AWAITS));
    let notice = q.timers[0];
    assert_eq!((notice.quest, notice.timeout, notice.ticks), (int::BURIAL, 15, 22));
    assert_eq!(q.timers[1].quest, int::BLADE);
    assert_eq!(a3q3::serpent_guid(q), None);
    for peer in peers {
        world.flush(peer, false);
    }

    ticks(&mut world, 8..=8);
    let q = world.area.quests().unwrap();
    assert_eq!(q.timers, [notice]);
    let leader = a3q3::serpent_guid(q).expect("shrine leader");
    let target = q.unit(unit::MONSTER, leader).unwrap();
    assert_eq!((target.class, q.room_level(target.room)), (0x197, Some(78)));
    assert!(q.attached[&target.unit()].contains(&int::BLADE));
    assert!(q.quest(int::BLADE).has(ev::MONSTER_KILLED));
    assert!(!q.quest(int::BLADE).sp.a3q3.timer_armed);

    // The timer spawns after unit updates. Only the nearby player sees the next reveal.
    let revealed = |world: &mut LiveWorld, peer| {
        messages(world, peer).into_iter()
            .any(|m| matches!(m, ServerMessage::AssignNpc(n) if n.unit_id == leader && n.class_id == 0x197))
    };
    assert_eq!(peers.map(|peer| revealed(&mut world, peer)), [false, false]);
    step(&mut world);
    assert_eq!(peers.map(|peer| revealed(&mut world, peer)), [true, false]);
    assert!(world.area.kill_scripted(leader, 0));
    let blade = world.area.quests().unwrap().quest(int::BLADE);
    assert!(blade.sp.a3q3.serpent_item_dropped);
    assert!(!blade.has(ev::MONSTER_KILLED));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn izual_and_gidbinn_spawn_in_head_order_on_the_same_tick() {
    let (mut world, _) = shrine_game();
    ticks(&mut world, 1..=4);
    world.ensure_act(3).unwrap();
    populate(&mut world, 3, 105);
    // Choose a clear death site so the spirit's placement is independent of terrain.
    let act = &world.act_slot(3).world;
    let [x, y] = act.rooms.iter().enumerate().filter(|(_, r)| r.level == 105).find_map(|(local, r)| {
        let room = act.global_room(local);
        let center = r.origin.map(|v| v * 5 + 15);
        crate::world::act45_live::find_spawnable_location(world.area.map(), room, center, 2, 0x3fd1, 16)
            .filter(|(found, _)| *found == room)
            .map(|(_, point)| point)
    }).expect("open ground on the Plains of Despair");
    let q = world.area.quests_mut().unwrap();
    let index = q.find(int::FALLEN_ANGEL).unwrap();
    let izual = &mut q.list[index].sp.a4q1;
    izual.spawn_timer_added = true;
    izual.izual_location_set = true;
    (izual.izual_x, izual.izual_y) = (x, y);
    q.add_timer(int::FALLEN_ANGEL, TimerFn::Quest(0), 3);
    ticks(&mut world, 5..=7);
    let (room, global) = shrine_room(&world);
    let before = world.area.ai_ext().rooms[&global].seed.clone();
    ticks(&mut world, 8..=8);
    let q = world.area.quests().unwrap();
    let spirit = q.units.values().find(|u| u.unit_type == unit::MONSTER && u.class == 0x196).expect("Izual spirit");
    let leader = q.unit(unit::MONSTER, a3q3::serpent_guid(q).unwrap()).unwrap();
    assert_eq!((q.room_level(spirit.room), q.room_level(leader.room)), (Some(105), Some(78)));
    assert!(spirit.guid < leader.guid);
    assert!(q.attached[&leader.unit()].contains(&int::BLADE));
    let after = &world.area.ai_ext().rooms[&global].seed;
    assert_ne!(after, &before);
    assert_eq!(after, &world.act_slot(2).world.population.active(room).unwrap().seed);
    assert!(!q.timers.iter().any(|t| matches!(t.quest, int::FALLEN_ANGEL | int::BLADE)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn absent_acts_consume_their_guards_without_borrowing_act_one_rooms() {
    let (mut world, _) = two_players();
    let (x, y) = area_pos(&world, 0);
    let q = world.area.quests_mut().unwrap();
    let index = q.find(int::BLADE).unwrap();
    let blade = &mut q.list[index].sp.a3q3;
    blade.timer_armed = true;
    blade.serpent_arrived = true;
    blade.serpent_location_valid = true;
    (blade.gidbinn_x, blade.gidbinn_y) = (x, y);
    q.add_timer(int::ANDARIEL, TimerFn::Quest(0), 1);
    q.add_timer(int::BLADE, TimerFn::Quest(0), 1);
    q.add_timer(int::TAINTED_SUN, TimerFn::CheckDarkness, 1);
    ticks(&mut world, 1..=2);
    let q = world.area.quests().unwrap();
    assert!(q.quest(int::TAINTED_SUN).sp.begin_pending);
    assert!(!q.quest(int::BLADE).sp.a3q3.timer_armed);
    assert!(!q.quest(int::BLADE).has(ev::MONSTER_KILLED));
    assert_eq!(a3q3::serpent_guid(q), None);
    assert_eq!(q.quest(int::ANDARIEL).sp.a1q6.death_counter, 1);
    assert_eq!(q.timers.len(), 1);
    assert_eq!((q.timers[0].quest, q.timers[0].ticks), (int::ANDARIEL, 3));
    assert!(world.acts[1].is_none() && world.acts[2].is_none());
}

#[test]
fn callback_mutations_and_deferred_insertions_share_one_pass() {
    let mut q = Quests::new(0, true, 0);
    q.add_timer(int::BLADE, TimerFn::Quest(0), 0);
    q.add_timer(int::BURIAL, TimerFn::Quest(0), 0);
    let mut order = Vec::new();
    q.process_timers_with(|q, index, _| {
        let id = q.list[index].internal;
        order.push(id);
        if id == int::BURIAL {
            q.add_timer(int::DEN, TimerFn::DenNotify, 0);
            q.add_timer(int::TAINTED_SUN, TimerFn::CheckDarkness, 0);
            q.list[index].state = 4;
            return false;
        }
        assert_eq!(q.quest(int::BURIAL).state, 4);
        true
    });
    assert_eq!(order, [int::BURIAL, int::BLADE]);
    assert_eq!(q.tick, 1);
    assert_eq!(q.timers.iter().map(|t| t.quest).collect::<Vec<_>>(), [int::TAINTED_SUN, int::DEN, int::BURIAL]);
}
