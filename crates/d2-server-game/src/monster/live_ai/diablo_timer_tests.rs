use super::*;
use crate::monster::anim::EVENT_END_ANIM;
use crate::monster::live::EVENT_AI_THINK;
use crate::unit_timers::TimerFamily::Monster;

#[test]
fn timer_removal_matches_the_requested_unit_kind_and_optional_argument() {
    let (mut area, _) = alignment_pair();
    area.with_ctx(|ctx| {
        ctx.set_event_kind(0, EVENT_AI_THINK, 5, 7, 0);
        ctx.set_event_kind(1, EVENT_END_ANIM, 6, 7, 0);
        ctx.set_event_kind(1, EVENT_AI_THINK, 7, 7, 0);
        ctx.set_event_kind(1, EVENT_AI_THINK, 8, 8, 0);
        ctx.set_event_kind(1, EVENT_AI_THINK, 9, 7, 0);
    });
    let id = ai_id(1) as i32;
    let kind = i32::from(EVENT_AI_THINK);
    with_view(&mut area, 0, |view| {
        for args in [[0, kind, 0], [OBJECT_BASE as i32, kind, 0], [id, kind + 256, 0]] {
            view.call(B::EventRemoveUnitTimersByType, &args);
        }
        assert_eq!(view.call(B::EventGetTimerFrame, &[id, kind]), 7);
        view.call(B::EventRemoveUnitTimersByType, &[id, kind, 7]);
    });
    let remaining: Vec<_> = area.timers.pending_delayed(Monster)
        .filter_map(|(frame, timer)| (timer.unit == 1 && timer.kind == EVENT_AI_THINK).then_some(frame))
        .collect();
    assert_eq!(remaining, [8]);
    with_view(&mut area, 0, |view| {
        view.call(B::EventRemoveUnitTimersByType, &[id, kind, 0]);
    });
    assert_eq!(area.timers.pending_frame(Monster, &1, EVENT_AI_THINK), 0);
    assert_eq!(area.timers.pending_frame(Monster, &0, EVENT_AI_THINK), 5);
    assert_eq!(area.timers.pending_frame(Monster, &1, EVENT_END_ANIM), 6);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn diablo_retries_a_failed_home_walk_then_waits_two_frames() {
    let data = installed();
    let mut area = data.area(Fixture::new(EXPANSION, &[(243, (100, 100))], &[(108, 100)]));
    // The boss has already alerted. Both the home point and the retry are his current cell.
    let ai = &mut monster_ai(&mut area, 1).ai;
    ai.set(0x10);
    ai.arg0 = 14;
    think(&mut area, 1);
    assert_eq!(thinks(&area, 1), ["ThinkDiablo"]);
    let removal = vec![ai_id(1) as i32, i32::from(EVENT_AI_THINK), 0];
    assert_eq!(calls_of(&area, B::EventRemoveUnitTimersByType), [removal.clone(), removal]);
    assert_eq!(area.timers.pending_frame(Monster, &1, EVENT_AI_THINK), area.st.frame as i32 + 2);
}
