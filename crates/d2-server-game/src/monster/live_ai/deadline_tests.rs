use super::*;
use crate::monster::anim::EVENT_END_ANIM;
use crate::monster::live::EVENT_AI_THINK;
use crate::unit_timers::TimerFamily::Monster;

fn sand_maggot_area() -> Area {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = 63;
    rules.class.base_id = 63;
    rules.ai.base_id = 63;
    rules.ai.ai = 15;
    let game = Game { clients: vec![client(0, (102, 100))], ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    Area::new(rules, &game, &[player_spec(0)], &[spawn])
}

fn think_deadlines(area: &Area) -> Vec<i32> {
    area.timers
        .pending_delayed(Monster)
        .filter_map(|(frame, timer)| (timer.unit == 1 && timer.kind == EVENT_AI_THINK).then_some(frame))
        .collect()
}

#[test]
fn timer_query_returns_the_earliest_deadline_for_the_requested_unit_and_kind() {
    let mut area = sand_maggot_area();
    area.with_ctx(|ctx| {
        ctx.set_event_kind(0, EVENT_END_ANIM, 4, 0, 0);
        ctx.set_event_kind(1, EVENT_AI_THINK, 6, 0, 0);
        ctx.set_event_kind(1, EVENT_END_ANIM, 15, 0, 0);
        ctx.set_event_kind(1, EVENT_END_ANIM, 9, 0, 0);
    });
    with_view(&mut area, 1, |view| {
        let end = i32::from(EVENT_END_ANIM);
        let monster = ai_id(1) as i32;
        let mut query = |id, kind| view.call(B::EventGetTimerFrame, &[id, kind]);
        assert_eq!(query(monster, end), 9);
        assert_eq!(query(ai_id(0) as i32, end), 4);
        assert_eq!(query(ai_id(0) as i32, i32::from(EVENT_AI_THINK)), 0);
        assert_eq!(query(0, end), 0);
        assert_eq!(query(OBJECT_BASE as i32, end), 0);
        assert_eq!(query(monster, end + 256), 0);
    });
}

#[test]
fn each_due_think_can_schedule_its_own_neutral_delay() {
    let mut area = sand_maggot_area();
    area.with_ctx(|ctx| {
        ctx.set_event_kind(1, EVENT_AI_THINK, 10, 0, 0);
        ctx.set_event_kind(1, EVENT_AI_THINK, 10, 0, 0);
    });
    area.st.frame = 10;
    // Both callbacks enter Neutral. The second still sees its own deadline
    // ahead of the future decision already scheduled by the first.
    area.timers.dispatch_families(10, &[Monster], |edits, timer| {
        assert_eq!(edits.pending_frame(Monster, &1, EVENT_AI_THINK), 10);
        let mut ctx = crate::monster::live::Ctx { st: &mut area.st, timers: edits, game: None };
        ctx.start_neutral(timer.unit);
    }).unwrap();
    assert_eq!(think_deadlines(&area), [18, 18]);
}

#[test]
fn sand_maggot_keeps_an_earlier_think_but_replaces_current_or_later_ones() {
    for (pending, expected) in [(16, 16), (10, 30), (40, 30)] {
        let mut area = sand_maggot_area();
        area.with_ctx(|ctx| ctx.set_event_kind(1, EVENT_AI_THINK, pending, 0, 0));
        area.st.frame = 10;
        // While burrowed and still cooling down, request another decision in 20 frames.
        let ai = &mut monster_ai(&mut area, 1).ai;
        ai.arg0 = 3;
        ai.arg1 = 50;
        think(&mut area, 1);
        assert_eq!(thinks(&area, 1), ["ThinkSandMaggot"]);
        assert_eq!(think_deadlines(&area), [expected]);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn thorn_hulk_volley_keeps_its_difficulty_delay_through_animation_end() {
    const THORN_HULK: i32 = 127;
    let data = installed();
    for (difficulty, delay) in [(0, 5), (1, 3), (2, 1)] {
        let game = LiveGame { difficulty, ..EXPANSION };
        let mut area = data.area(Fixture::new(game, &[(THORN_HULK, (100, 100))], &[(102, 100)]));
        // Start on the final volley so the skill choice does not depend on a random roll.
        monster_ai(&mut area, 1).ai.arg0 = 1;
        area.with_ctx(|ctx| ctx.reschedule_think(1));
        let start = area.timers.pending_frame(Monster, &1, EVENT_AI_THINK);
        assert!(start > 0);
        area.st.frame = start as u32;
        area.dispatch_timer_families(start, &[Monster]);
        assert_eq!(thinks(&area, 1), ["ThinkThornHulk"]);
        assert_eq!(area.st.units[1].mode, mode::ATTACK2);
        let end = area.timers.pending_frame(Monster, &1, EVENT_END_ANIM);
        assert!(end > start);
        assert_eq!(think_deadlines(&area), [end + delay]);

        for frame in start + 1..=end {
            area.st.frame = frame as u32;
            area.dispatch_timer_families(frame, &[Monster]);
        }
        assert_eq!(area.st.units[1].mode, mode::NEUTRAL);
        assert_eq!(area.timers.pending_frame(Monster, &1, EVENT_END_ANIM), 0);
        assert_eq!(think_deadlines(&area), [end + delay]);
    }
}
