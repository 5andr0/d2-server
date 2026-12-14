use super::*;
use crate::monster::live::{EVENT_AI_THINK, EVENT_REMOVE_STATE};
use crate::monster::states::Expire;
use crate::unit_timers::TimerFamily::{Monster, Player};

const ACTOR: UnitId = 1;
const PLAYER_GUID: u32 = 0x1234_5678;
const MAGIC_FIND: u32 = 80;

fn encounter(difficulty: u8, count: u32) -> Area {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.difficulty = difficulty;
    let zombie = rules.clone();
    rules.class.id = 119;
    rules.class.base_id = 118;
    rules.ai.base_id = 118;
    rules.ai.ai = 25;
    let mut player = client(0, (110, 103));
    player.guid = PLAYER_GUID;
    let game = Game { clients: vec![player], frame: 67, ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let mut spawns: Vec<_> = (0..count).map(|i| SpawnSpec { guid: 32 + i, y: 100 + 4 * i as i32, ..spawn }).collect();
    spawns.push(SpawnSpec { guid: 90, x: 120, class: Some(CLASS_ZOMBIE), ..spawn });
    let mut area = Area::with_classes(rules, vec![zombie], &game, &[player_spec(0)], &spawns, MonsterRegion::default());
    let room = LiveRoom {
        rect: [68, 60, 80, 80],
        near: vec![2, ROOM],
        seed: Seed::from_words(1, 666),
        town: false,
        los_draw: false,
        level: 2,
        populated: true,
    };
    area.set_rooms([(2, LiveRoom { rect: [20, 60, 48, 80], ..room.clone() }), (ROOM, room)]);
    area
}

fn check_formation(area: &Area, order: &[UnitId], formation: i32, beat: i32) {
    assert_eq!(thinks(area, ACTOR), ["ThinkWillOWisp"]);
    for (i, &id) in order.iter().enumerate() {
        let unit = &area.st.units[id as usize];
        let ai = &unit.ai.as_ref().unwrap().ai;
        assert_eq!((ai.arg0, ai.arg1, ai.arg2), (formation, 0, i as i32 + 1), "unit {id}");
        assert_eq!(unit.mode, mode::NEUTRAL);
        let deadlines: Vec<_> = area.timers.pending_delayed(Monster)
            .filter_map(|(at, t)| (t.unit == id && t.kind == EVENT_AI_THINK).then_some(at))
            .collect();
        assert_eq!(deadlines, [beat], "unit {id}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn populated_wisps_reward_a_late_joiner_after_three_scheduled_strikes() {
    use crate::monster::live::MonsterTraits;

    let data = installed();
    let positions: [_; 8] = std::array::from_fn(|i| (82 + i as i32 * 5, 82));
    let mut fixture = Fixture::new(EXPANSION, &[], &positions);
    fixture.extra = &[120];
    let mut area = data.area(fixture);
    area.st.ai.rooms.get_mut(&ROOM).unwrap().level = 105;
    // Keep the game occupied while the ninth player takes the first free slot.
    for i in 0..7 {
        area.remove_player(i);
    }
    let mut joining = client(0, (110, 103));
    joining.guid = PLAYER_GUID;
    let game = Game { clients: vec![joining], ..Game::default() };
    let player = area.add_player(&game, &player_spec(0), &[]);
    area.remove_player(7);

    // Enter the room in reverse slot order, already within reach of the first strikes.
    let spawns = [(33, 114, 113), (34, 116, 103), (35, 111, 98), (36, 100, 100)].map(|(guid, x, y)| {
        SpawnSpec { guid, x, y, seed: (guid, 666), room: ROOM, class: Some(120), creation_level: None }
    });
    // The first decision rolls a formation without preloading any AI arguments.
    let traits = spawns.map(|s| MonsterTraits {
        guid: s.guid,
        seed: Some((0, 2)),
        mode: Some(mode::NEUTRAL as i32),
        ..Default::default()
    });
    let first = area.st.units.len();
    area.add_spawns(&game, &spawns, 1);
    area.apply_monster_traits(&traits);
    for frame in 1..=603 {
        area.st.frame = frame;
        area.dispatch_timer_families(frame as i32, &[Player, Monster]);
        if frame == 2 {
            for (slot, unit) in area.st.units[first..].iter().rev().enumerate() {
                let ai = &unit.ai.as_ref().unwrap().ai;
                assert_eq!((ai.arg0, ai.arg1, ai.arg2), (6, 0, slot as i32 + 1));
                assert_eq!(area.timers.pending_frame(Monster, &unit.id, EVENT_AI_THINK), 337);
            }
        }
        if matches!(frame, 402 | 469 | 536) {
            assert!(area.st.units[first..].iter().all(|u| u.mode == mode::CAST));
        }
        if frame < 603 {
            assert_eq!(area.st.units[player as usize].stat(MAGIC_FIND), 0);
        }
    }
    let deadline = 603 + 1_728_000;
    assert_eq!(area.with_ctx(|ctx| ctx.drop_magic_find(player)), 200);
    let rewards = area.st.units[player as usize].states.lists.iter().filter(|l| l.timeout == deadline);
    assert_eq!(rewards.map(|l| (l.owner_guid, l.base(MAGIC_FIND))).collect::<Vec<_>>(), [(PLAYER_GUID, 50); 4]);
    assert_eq!(area.timers.pending_frame(Player, &player, EVENT_REMOVE_STATE), deadline);
    area.st.frame = deadline as u32;
    area.dispatch_timer_families(deadline, &[Player]);
    assert_eq!(area.with_ctx(|ctx| ctx.drop_magic_find(player)), 0);
}

#[test]
fn four_wisps_enter_in_room_link_order_and_keep_the_actors_slot() {
    let mut area = encounter(0, 5);
    // The search just touches the room edge. A distant member of the first room qualifies.
    area.st.units[3].room = Some(2);
    area.st.units[3].pos = (40, 100);
    area.st.units[5].mode = mode::DEAD;
    area.st.units[2].mode = mode::WALK;
    area.st.units[1].room_link = crate::unit_guids::next_room_link();
    area.st.units[1].seed = Seed::from_words(0, 2);
    for id in 1..=4 {
        monster_ai(&mut area, id).ai.arg1 = 9;
        area.with_ctx(|ctx| ctx.set_event_kind(id, EVENT_AI_THINK, 100, 0, 0));
    }
    think(&mut area, ACTOR);
    check_formation(&area, &[3, 1, 4, 2], 6, 337);
    for id in [5, 6] {
        assert_eq!(monster_ai(&mut area, id).ai.arg0, 0);
    }
}

#[test]
fn five_wisps_in_an_interior_search_enter_the_circle_on_the_next_beat() {
    let mut area = encounter(0, 6);
    area.st.ai.rooms.get_mut(&ROOM).unwrap().rect = [67, 60, 80, 80];
    area.st.units[6].room = Some(2);
    area.st.frame = 337;
    monster_ai(&mut area, ACTOR).ai.arg0 = 4;
    think(&mut area, ACTOR);
    check_formation(&area, &[5, 4, 3, 2, 1], 5, 674);
    assert_eq!(monster_ai(&mut area, 6).ai.arg0, 0);

    area.st.frame = 737;
    area.st.units[1].pos = (105, 106);
    monster_ai(&mut area, ACTOR).ai.arg1 = 3;
    think(&mut area, ACTOR);
    assert_eq!(monster_ai(&mut area, ACTOR).ai.arg0, 2);
    assert_eq!(area.st.units[0].stat(MAGIC_FIND), 0);
}

#[test]
fn six_wisps_retry_without_assigning_slots() {
    let mut area = encounter(0, 6);
    monster_ai(&mut area, ACTOR).ai.arg0 = 4;
    think(&mut area, ACTOR);
    assert_eq!(monster_ai(&mut area, ACTOR).ai.arg0, 2);
    assert!(calls_of(&area, B::SetAiArgument).is_empty());
    assert_eq!(area.timers.pending_frame(Monster, &ACTOR, EVENT_AI_THINK), 75);
}

#[test]
fn final_wisp_fourth_slot_skips_three_casts_before_rewarding_the_player() {
    let mut area = encounter(0, 1);
    let (x, y) = area.st.units[0].pos;
    area.st.units[ACTOR as usize].pos = (x + 6, y + 9);
    let ai = &mut monster_ai(&mut area, ACTOR).ai;
    (ai.arg0, ai.arg1, ai.arg2) = (12, 0, 4);

    // The fourth slot has no strike destination, but still counts each beat.
    for count in 1..=3 {
        let frame = count * 67;
        area.st.frame = frame as u32;
        think(&mut area, ACTOR);
        let ai = &monster_ai(&mut area, ACTOR).ai;
        assert_eq!((ai.arg0, ai.arg1, ai.arg2), (12, count, 4));
        assert_eq!(area.timers.pending_frame(Monster, &ACTOR, EVENT_AI_THINK), frame + 67);
        assert_eq!(area.with_ctx(|ctx| ctx.drop_magic_find(0)), 0);
    }

    let finish = 4 * 67;
    area.st.frame = finish as u32;
    think(&mut area, ACTOR);
    assert!(!modes(&area, ACTOR).contains(&mode::CAST));
    let ai = &monster_ai(&mut area, ACTOR).ai;
    assert_eq!((ai.arg0, ai.arg1, ai.arg2), (2, 0, finish + 1800));
    assert_eq!(area.timers.pending_frame(Monster, &ACTOR, EVENT_AI_THINK), 337);
    assert_eq!(area.with_ctx(|ctx| ctx.drop_magic_find(0)), 50);

    let deadline = finish + 1_728_000;
    assert_eq!(area.timers.pending_frame(Player, &0, EVENT_REMOVE_STATE), deadline);
    area.st.frame = deadline as u32;
    area.dispatch_timer_families(deadline, &[Player]);
    assert_eq!(area.with_ctx(|ctx| ctx.drop_magic_find(0)), 0);
}

#[test]
fn final_wisp_formation_only_rewards_a_living_player() {
    use crate::monster::ai::{AiParam, run_think};

    for (target, dead, expected) in [(0, false, 50), (0, true, 0), (2, false, 0)] {
        let mut area = encounter(0, 1);
        if dead {
            area.st.units[0].mode = 0;
        }
        let (x, y) = area.st.units[target as usize].pos;
        area.st.units[1].pos = (x - 5, y - 8);
        // Supply the target directly so death cannot exclude it during target selection.
        let mut m = monster_ai(&mut area, ACTOR).clone();
        m.id = ai_id(ACTOR);
        (m.ai.arg0, m.ai.arg1, m.ai.arg2) = (12, 3, 1);
        let param = AiParam { target: Some(ai_id(target)), ..AiParam::default() };
        assert!(with_view(&mut area, ACTOR, |v| run_think(v, &mut m, &param, "ThinkWillOWisp")));
        assert_eq!((m.ai.arg0, m.ai.arg1, m.ai.arg2), (2, 0, 1867));
        assert_eq!(area.st.units[0].stat(MAGIC_FIND), expected);
        assert_eq!(area.st.units[2].stat(MAGIC_FIND), 0);
    }
}

#[test]
fn wisp_magic_find_stays_with_each_player_when_the_actor_switches_targets() {
    use crate::monster::ai::{AiParam, run_think};

    let mut area = encounter(0, 2);
    let mut first = client(0, area.st.units[0].pos);
    first.guid = PLAYER_GUID;
    let game = Game { clients: vec![first, client(1, (95, 92))], ..Game::default() };
    let second = area.add_player(&game, &player_spec(1), &[]);
    let totals = |area: &Area| [0, second].map(|id| area.st.units[id as usize].stat(MAGIC_FIND));

    // Supply the finishing beats directly so both players stay alive and in range.
    let beats = [
        (4623, 2, second, [0, 50]),
        (4690, 1, second, [0, 100]),
        (4958, 1, second, [0, 150]),
        (5360, 1, second, [0, 200]),
        (5628, 1, second, [0, 250]),
        (5963, 1, second, [0, 300]),
        (6365, 1, 0, [50, 300]),
        (6633, 1, 0, [100, 300]),
    ];
    for (frame, actor, target, expected) in beats {
        area.st.frame = frame as u32;
        let (x, y) = area.st.units[target as usize].pos;
        area.st.units[actor as usize].pos = if actor == 1 { (x - 10, y - 3) } else { (x + 1, y - 5) };
        let mut m = monster_ai(&mut area, actor).clone();
        m.id = ai_id(actor);
        (m.ai.arg0, m.ai.arg1, m.ai.arg2) = (6, 3, actor as i32);
        let param = AiParam { target: Some(ai_id(target)), ..AiParam::default() };
        assert!(with_view(&mut area, actor, |v| run_think(v, &mut m, &param, "ThinkWillOWisp")));
        assert_eq!(totals(&area), expected, "reward at {frame}");
    }

    for (frame, _, _, [first_granted, second_granted]) in beats {
        let deadline = frame + 1_728_000;
        area.st.frame = deadline as u32;
        area.dispatch_timer_families(deadline, &[Player]);
        assert_eq!(totals(&area), [100 - first_granted, 300 - second_granted], "expiry at {deadline}");
    }
}

#[test]
fn wisp_magic_find_stacks_for_the_player_guid_and_expires_on_each_deadline() {
    for (difficulty, bonus) in [(0, 50), (1, 100), (2, 150)] {
        let mut area = encounter(difficulty, 1);
        area.st.units[0].set(MAGIC_FIND, 17);
        area.with_ctx(|ctx| ctx.set_state(0, 0, true));
        let original = area.st.units[0].states.lists.clone();
        let ai = &mut monster_ai(&mut area, ACTOR).ai;
        (ai.arg0, ai.arg1, ai.arg2) = (6, 3, 1);
        think(&mut area, ACTOR);
        assert_eq!(monster_ai(&mut area, ACTOR).ai.arg0, 7);
        assert_eq!(area.st.units[0].stat(MAGIC_FIND), 17 + bonus);

        // The next formation's first slot is within three subtiles of the previous one.
        area.st.frame = 134;
        monster_ai(&mut area, ACTOR).ai.arg1 = 3;
        think(&mut area, ACTOR);
        let lists = &area.st.units[0].states.lists[original.len()..];
        assert_eq!(lists.len(), 2);
        let deadlines = [1_728_067, 1_728_134];
        for (list, at) in lists.iter().zip(deadlines) {
            assert_eq!((list.owner_type, list.owner_guid), (0, PLAYER_GUID));
            assert_eq!((list.flags, list.timeout, list.expire), (2, at, Expire::NoCallback));
            assert_eq!(list.stats, [(MAGIC_FIND << 16, bonus)]);
        }
        let events: Vec<_> = area.timers.pending_delayed(Player)
            .filter(|(_, t)| t.kind == EVENT_REMOVE_STATE)
            .map(|(at, t)| (at, t.unit, t.arg1, t.arg2, t.callback.is_none()))
            .collect();
        assert_eq!(events, deadlines.map(|at| (at, 0, 0, 0, true)));
        for (at, remaining) in [(deadlines[0] - 1, 2), (deadlines[0], 1), (deadlines[1] - 1, 1), (deadlines[1], 0)] {
            area.st.frame = at as u32;
            area.dispatch_timer_families(at, &[Player]);
            let player = &area.st.units[0];
            assert_eq!(player.stat(MAGIC_FIND), 17 + remaining * bonus);
            assert_eq!(player.states.lists.len(), original.len() + remaining as usize);
            assert!(player.state(0), "expiry must leave state zero alone");
        }
        assert_eq!(area.st.units[0].states.lists, original);
    }
}
