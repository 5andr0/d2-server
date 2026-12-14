use super::*;
use crate::monster::live_tests::{fixture_rules, kill_award_area};

fn start(area: &mut Area, unit: UnitId, mode: u32, x: i32, velocity: i32) {
    area.with_ctx(|ctx| {
        ctx.remove_kind(unit, EVENT_AI_THINK);
        let change = ModeChange { mode, target: None, x, y: 100, path_type: None };
        assert_eq!(ctx.lifecycle_transition(unit, change, true), 1);
        ctx.um(unit).path.dynamic.as_mut().unwrap().set_velocities(velocity);
    });
}

fn fixed(area: &Area, unit: UnitId) -> [u32; 2] {
    area.st.units[unit as usize].path.dynamic.as_ref().unwrap().fixed
}

#[test]
fn failed_approach_leaves_the_corpse_clear_for_resurrection() {
    let spawns = [100, 108].map(|x| SpawnSpec {
        guid: x as u32, x, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None,
    });
    for death_mode in [mode::DEATH, mode::DEAD] {
        let mut area = Area::new(fixture_rules(), &Game::default(), &[], &spawns);
        let st = &mut area.st;
        st.units[1].mode = death_mode;
        st.units[1].path.dynamic.as_mut().unwrap().set_corpse_collision_server(&mut st.map, true);
        // Block the first step so the second search tries to lift its target.
        st.map.add_vector(Some(0), 100, 100, 3, 3, crate::path::COLLIDE_WALL);
        let target = st.units[1].path_target_ref();
        st.units[0].path.dynamic.as_mut().unwrap().set_target(target);
        area.with_ctx(|ctx| ctx.get_path_count(0, 13, 5));
        assert_eq!(area.st.units[0].path.dynamic.as_ref().unwrap().path_type, 15);
        assert_eq!(area.map().cell(Some(0), 108, 100), Some(0x8000));
    }
}

#[test]
fn path_target_uses_the_death_modes_of_its_unit_type() {
    let mut area = kill_award_area();
    for (id, mode, removable) in [
        (0, combat::pmode::DEATH, false),
        (0, combat::pmode::DEAD, false),
        (0, combat::pmode::KICK, true),
        (2, mode::NEUTRAL, true),
        (2, mode::DEAD, false),
    ] {
        area.st.units[id as usize].mode = mode;
        assert_eq!(path_target(&area.st, id).removable.is_some(), removable);
    }
}

#[test]
fn gloam_walk_keeps_updating_until_ai_changes_mode() {
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    for (enabled, movement, expected) in [
        (true, mode::WALK, mode::WALK),
        (false, mode::WALK, mode::NEUTRAL),
        (true, mode::RUN, mode::NEUTRAL),
    ] {
        let mut rules = fixture_rules();
        rules.class.id = 119;
        rules.class.base_id = 118;
        rules.class.base_spl_end_generic = enabled;
        rules.ai.ai = 0; // Leave the mode unchanged during the decision.
        let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
        start(&mut area, 0, movement, 101, 0x1000);
        area.st.events.clear();
        for frame in 1..=2 {
            area.st.frame = frame;
            area.dispatch_timer_families(frame as i32, &[TimerFamily::Monster]);
            assert_eq!(area.st.units[0].mode, expected);
        }
        let decisions = area.st.events.iter().filter(|event| matches!(event, Event::Think { unit: 0, .. })).count();
        assert_eq!(decisions, if expected == mode::WALK { 2 } else { 1 });
    }
}

#[test]
fn newest_walk_or_run_claims_the_gap_before_delayed_think() {
    // Either monster can move inward, but adjacent centers would overlap.
    // Move far enough to change subtiles without reaching the waypoint center.
    let spawns = [100, 103, 110].map(|x| SpawnSpec {
        guid: x as u32, x, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None,
    });
    for [older, newer] in [[0, 1], [1, 0]] {
        let mut rules = fixture_rules();
        rules.ai.ai = 1; // Idle logs each think without starting another path.
        let mut area = Area::new(rules, &Game::default(), &[], &spawns);
        let moves = [(mode::WALK, 101), (mode::RUN, 102)];
        for id in [older, newer] {
            let (mode, x) = moves[id as usize];
            start(&mut area, id, mode, x, 0xc00);
        }
        area.with_ctx(|ctx| ctx.set_event_kind(2, EVENT_AI_THINK, 1, 0, 0));
        area.st.frame = 1;
        let before = [older, newer].map(|id| fixed(&area, id));
        area.move_units(&mut Game::default(), &mut Vec::new());
        assert_eq!([older, newer].map(|id| fixed(&area, id)), before);

        area.dispatch_timer_families(1, &[TimerFamily::Monster]);
        assert_eq!(area.st.units[newer as usize].pos, (moves[newer as usize].1, 100));
        assert_eq!(fixed(&area, older), before[0]);
        assert_ne!(area.st.units[older as usize].path.dynamic.as_ref().unwrap().collision_result, 0);
        let thinks: Vec<_> = area.st.events.iter().filter_map(|event| match *event {
            Event::Think { frame: 1, unit, .. } => Some(unit),
            _ => None,
        }).collect();
        assert_eq!(thinks, [older, 2]);
    }
}

#[test]
fn unmounted_beast_finishes_in_walk_registration_order() {
    let spawns = [100, 110].map(|x| SpawnSpec {
        guid: x as u32, x, y: 100, seed: (1, 2), room: 0, class: (x == 100).then_some(442), creation_level: None,
    });
    for [older, newer] in [[0, 1], [1, 0]] {
        let mut rules = fixture_rules();
        rules.ai.ai = 1; // Idle after the last step.
        let mut beast = rules.clone();
        beast.class.id = 442;
        beast.class.base_id = 441;
        let mut game = Game::default();
        let mut area = Area::with_classes(rules, vec![beast], &game, &[], &spawns, Default::default());
        for id in [older, newer] {
            start(&mut area, id, mode::WALK, spawns[id as usize].x + 1, 0x1000);
        }
        area.clear_update_data();
        area.st.events.clear();
        area.st.frame = 1;
        area.move_units(&mut game, &mut Vec::new());
        area.dispatch_timer_families(1, &[TimerFamily::Monster]);
        let thinks: Vec<_> = area.st.events.iter().filter_map(|event| match *event {
            Event::Think { frame: 1, unit, .. } => Some(unit),
            _ => None,
        }).collect();
        assert_eq!(thinks, [newer, older]);
        // Each completion prepends its update, so the older walk is sent first.
        let [first, last] = [newer, older].map(|id| area.st.units[id as usize].update_link);
        assert!(first != 0 && first < last);
    }
}

#[test]
fn knockback_advances_on_monster_ticks_until_hit_recovery() {
    let mut area = kill_award_area();
    let rules = &mut area.st.rules;
    rules.class.mdt[1] |= 1 << (KNOCKBACK - 8);
    rules.class.walk_anim_speed = 0x100;
    rules.monster_anims[KNOCKBACK as usize] = rules.monster_anims[GET_HIT as usize].clone();
    area.with_ctx(|ctx| {
        ctx.remove_kind(2, EVENT_AI_THINK);
        let mut hit = Damage { result_flags: 1 | 8, hit_class: 0x81, ..Default::default() };
        ctx.get_hit_calculation(1, 2, &mut hit);
    });
    assert_eq!(area.st.units[2].mode, KNOCKBACK);
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &2, EVENT_END_ANIM), 0);

    // The three-subtile push ends before the six-frame animation reaches its last frame.
    for frame in 1..=5 {
        area.st.frame = frame;
        let before = fixed(&area, 2);
        area.move_units(&mut Game::default(), &mut Vec::new());
        assert_eq!(fixed(&area, 2), before);
        area.dispatch_timer_families(frame as i32, &[TimerFamily::Monster]);
        let victim = &area.st.units[2];
        assert_eq!(victim.pos, (106 + frame.min(3) as i32, 100));
        if frame < 5 {
            assert_eq!(victim.mode, KNOCKBACK);
            assert_eq!(victim.anim.gfx_frame, (frame << 8) as i32);
        }
    }
    let victim = &area.st.units[2];
    assert_eq!((victim.mode, victim.last_hit_class), (GET_HIT, 0xa0));
    assert_eq!(victim.path.dynamic.as_ref().unwrap().path_type, 0);
    // Hit recovery replays the same six frames at half speed on a delayed timer.
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &2, EVENT_END_ANIM), 5 + 6 * 2);
}

#[test]
fn run_rearmed_by_walk_end_first_steps_on_the_next_pass() {
    // The zombie at 106 walks away from the players, then immediately charges back.
    let mut area = kill_award_area();
    start(&mut area, 2, mode::WALK, 107, 0x1000);
    area.st.frame = 1;
    area.move_units(&mut Game::default(), &mut Vec::new());
    area.dispatch_timer_families(1, &[TimerFamily::Monster]);
    let landing: [u32; 2] = [(107 << 16) + 0x8000, (100 << 16) + 0x8000];
    assert_eq!(area.st.units[2].mode, mode::RUN);
    assert_eq!(fixed(&area, 2), landing);

    area.st.frame = 2;
    area.move_units(&mut Game::default(), &mut Vec::new());
    assert_eq!(fixed(&area, 2), landing);
    area.dispatch_timer_families(2, &[TimerFamily::Monster]);
    let path = area.st.units[2].path.dynamic.as_ref().unwrap();
    assert!(path.velocity_xy[0] < 0);
    assert_eq!(path.fixed[0] as i32 - landing[0] as i32, path.velocity_xy[0]);
}

#[test]
fn crossing_rooms_detaches_only_the_moving_monsters_spawn_vision() {
    let mut game = Game::default();
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(80, 80, 21, 40, false));
    map.add_room(RoomGrid::new(101, 80, 19, 40, false));
    map.adjacent = vec![vec![0, 1], vec![1, 0]];
    let spawn = SpawnSpec { guid: 20, x: 100, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let spawns = [spawn, SpawnSpec { guid: 21, x: 95, ..spawn }];
    let mut area = Area::with_map(fixture_rules(), vec![], &game, &[], &spawns, MonsterRegion::default(), map);
    let entry = ai::SpawnVision::default();
    entry.set_active(true);
    for unit in &mut area.st.units {
        unit.ai.as_mut().unwrap().vision = Some(entry.clone());
    }
    area.relocate_monsters(&mut game);
    assert!(area.st.units[0].ai.as_ref().unwrap().vision.is_some());
    start(&mut area, 0, mode::WALK, 104, 0xc00);
    area.st.frame = 1;
    area.dispatch_timers(1, &[TimerFamily::Monster], Some(&mut game), &mut |_, _, _, _| {});
    assert_eq!(area.st.units[0].room, Some(1));
    assert!(area.st.units[1].ai.as_ref().unwrap().vision.as_ref().unwrap().active());

    // Reacquiring a target after the crossing must not wake the original pack.
    entry.set_active(false);
    area.st.combat.summon.switch_ai.insert(0, (2, 21));
    let mut mover = area.st.units[0].ai.clone().unwrap();
    mover.id = ai_view::ai_id(0);
    mover.ai.set(8);
    let target = area.with_ctx(|ctx| {
        ai::find_best_target(&mut ai_view::AiView { ctx, unit: 0 }, &mut mover, &mut AiParam::default())
    });
    assert_eq!(target, Some(ai_view::ai_id(1)));
    assert!(!entry.active());
}

#[test]
fn a_walk_crossing_reveals_the_current_mode_during_the_timer() {
    let mut game = Game::default();
    for rooms in [vec![0], vec![0, 1], vec![1]] {
        game.clients.push(Client { room: Some(rooms[0]), adjacent_rooms: rooms, ..Client::default() });
    }
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(80, 80, 21, 40, false));
    map.add_room(RoomGrid::new(101, 80, 19, 40, false));
    map.adjacent = vec![vec![0, 1], vec![1, 0]];
    let spawn = SpawnSpec { guid: 20, x: 100, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut area = Area::with_map(fixture_rules(), vec![], &game, &[], &[spawn], MonsterRegion::default(), map);
    area.relocate_monsters(&mut game);
    for index in 0..2 {
        area.reveal_monster(&mut game, index, 0);
        game.clients[index].queue = Default::default();
    }
    start(&mut area, 0, mode::WALK, 104, 0xc00);
    area.clear_update_data();
    let prompt = ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id: 7 }).encode();
    area.st.combat.direct.push((2, prompt.clone()));
    let step = |area: &mut Area, game: &mut Game, frame| {
        area.st.frame = frame;
        area.dispatch_timers(frame as i32, &[TimerFamily::Monster], Some(game), &mut |_, _, _, _| {});
    };
    step(&mut area, &mut game, 1);

    // Check the queues before the end-of-frame room walk. The shared viewer keeps the unit.
    let monster = &area.st.units[0];
    assert_eq!((monster.pos, monster.room, monster.mode), ((101, 100), Some(1), mode::WALK));
    assert_eq!(monster.path.dynamic.as_ref().unwrap().flags & crate::path::FLAG_ROOM_CHANGED, 0);
    assert_eq!(monster.revealed, [1, 2]);
    let take = |game: &mut Game, index: usize| std::mem::take(&mut game.clients[index].queue).chain().concat();
    let removed = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 1, unit_id: 20 }).encode();
    assert_eq!(take(&mut game, 0), removed);
    assert!(take(&mut game, 1).is_empty());
    let bytes = take(&mut game, 2);
    let init = bytes.strip_prefix(prompt.as_slice()).expect("prompt before assignment");
    use d2_gs::d2gs_messages::{FrameLen, s2c_frame_len};
    let FrameLen::Complete(len) = s2c_frame_len(init) else { panic!("missing assignment") };
    let ServerMessage::AssignNpc(npc) = ServerMessage::decode(&init[..len]).unwrap() else { panic!("expected assignment") };
    assert_eq!((npc.unit_id, npc.x, npc.y), (20, 101, 100));
    let state = &init[len..];
    let FrameLen::Complete(len) = s2c_frame_len(state) else { panic!("missing states") };
    assert_eq!(state[0], 0xAA);
    let (movement, size) = d2_gs::monsters::decode(&state[len..]).unwrap().unwrap();
    assert_eq!(size + len, state.len());
    assert_eq!(movement.unit_id().0, 20);
    assert!(matches!(movement, d2_gs::monsters::MonsterPacket::Move { .. }));
    assert!(area.monster_update(&game, 2, 0, None).is_empty());
    let link = area.st.units[0].room_link;
    area.relocate_monsters(&mut game);
    step(&mut area, &mut game, 2);
    assert_eq!(area.st.units[0].room_link, link);
    for index in 0..3 {
        assert!(take(&mut game, index).is_empty());
    }
}
