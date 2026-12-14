use super::*;
use crate::monster::live::combat::{mon_skill, summon::uflag, tests::installed_combat_rules};

const DEFILER: i32 = 546;
const PAIN_WORM: i32 = 551;
const IMPREGNATE: i32 = 300;
const PREGNANT: u32 = 110;

// A nearby player triggers the boss alert before the first host search.
fn run_host_search(area: &mut Area) {
    use crate::monster::live::EVENT_AI_THINK;

    think(area, 1);
    assert_eq!(area.st.ai.sounds.get(&1), Some(&(0x10, None)));
    assert!(thinks(area, 1).is_empty());
    assert!(calls_of(area, B::MonsterSkillCanImpregnateTarget).is_empty());
    let due = area.st.frame + 20;
    with_view(area, 1, |v| {
        assert_eq!(v.call(B::EventGetTimerFrame, &[ai_id(1) as i32, i32::from(EVENT_AI_THINK)]), due as i32);
        v.remove_timers(ai_id(1), u32::from(EVENT_AI_THINK));
    });
    area.st.frame = due;
    think(area, 1);
}

#[test]
fn defiler_checks_the_candidates_alignment_state_and_death_flag_without_rolling() {
    let (mut area, m) = alignment_pair();
    let eligible = |area: &mut Area| {
        with_view(area, 0, |v| v.call(B::MonsterSkillCanImpregnateTarget, &[m.id as i32, ai_id(1) as i32]))
    };
    let before = area.st.units[0].seed.clone();
    with_view(&mut area, 0, |v| {
        for id in [0, OBJECT_BASE, ai_id(2)] {
            assert_eq!(v.call(B::MonsterSkillCanImpregnateTarget, &[m.id as i32, id as i32]), 0);
        }
    });
    for (alignment, expected) in [(0, 1), (1, 0), (2, 1)] {
        crate::monster::live::quest_hooks::set_alignment(&mut area.st, 1, alignment, false);
        assert_eq!(eligible(&mut area), expected);
    }
    area.st.units[1].states.set(&area.st.rules.states, PREGNANT, true);
    assert_eq!(eligible(&mut area), 0);
    area.st.units[1].states.set(&area.st.rules.states, PREGNANT, false);
    for mode in [mode::DEATH, mode::DEAD] {
        area.st.units[1].mode = mode;
        assert_eq!(eligible(&mut area), 0);
    }
    area.st.units[1].mode = mode::NEUTRAL;
    area.st.combat.summon.set_flag(1, uflag::ISDEAD, true);
    assert_eq!(eligible(&mut area), 0);
    area.st.combat.summon.set_flag(1, uflag::ISDEAD, false);
    assert_eq!(eligible(&mut area), 1);
    assert_eq!(area.st.units[0].seed, before);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn defiler_skips_both_families_and_rechecks_the_host_at_cast_time() {
    let monsters = [
        (DEFILER, (100, 100)),
        (CLASS_ZOMBIE, (102, 100)),
        (DEFILER + 1, (100, 106)),
        (PAIN_WORM + 1, (106, 106)),
    ];
    let mut area = installed().area(Fixture::new(EXPANSION, &monsters, &[(92, 100)]));
    area.st.combat.rules = Some(installed_combat_rules());
    mon_skill::init_spawned_skills(&mut area.st);
    let before = area.st.units[1].seed.clone();
    run_host_search(&mut area);
    assert_eq!(thinks(&area, 1), ["ThinkPutridDefiler"]);
    assert_eq!(area.st.units[1].seed, before);
    assert_ne!(monster_ai(&mut area, 1).ai.flags & 8, 0);
    let scan = calls_of(&area, B::MonsterSkillCanImpregnateTarget);
    assert_eq!(scan, [0, 4, 3, 2].map(|i| vec![ai_id(1) as i32, ai_id(i) as i32]));
    assert_eq!(area.st.units[1].target, Some(2));
    assert_eq!(area.st.units[1].mode, mode::SKILL1);
    assert_eq!(area.st.combat.current_skill.get(&1), Some(&IMPREGNATE));
    assert!(!area.st.units[2].states.get(PREGNANT));

    area.st.combat.summon.set_flag(2, uflag::ISDEAD, true);
    assert!(!area.with_ctx(|ctx| ctx.mon_do(1, IMPREGNATE, 1)));
    assert!(!area.st.units[2].states.get(PREGNANT));
    area.st.combat.summon.set_flag(2, uflag::ISDEAD, false);
    assert!(area.with_ctx(|ctx| ctx.mon_do(1, IMPREGNATE, 1)));
    assert!(area.st.units[2].states.get(PREGNANT));
    assert!(!area.with_ctx(|ctx| ctx.mon_do(1, IMPREGNATE, 1)));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn defiler_walks_to_the_first_host_within_distance_25() {
    let data = installed();
    let size = i32::from(data.rules(DEFILER, EXPANSION).class.size_x);
    // The scan visits the most recent monster first. Distance excludes the Defiler's size.
    let monsters = [
        (DEFILER, (96, 96)),
        (CLASS_ZOMBIE, (96, 100)),
        (CLASS_ZOMBIE, (96 + size + 25, 96)),
        (CLASS_ZOMBIE, (96, 96 + size + 26)),
    ];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(88, 96)]));
    run_host_search(&mut area);
    assert_eq!(area.st.units[1].target, Some(3));
    assert_eq!(area.st.units[1].mode, mode::WALK);
    assert!(calls_of(&area, B::GetSkillByIdAndOwner).is_empty());
}
