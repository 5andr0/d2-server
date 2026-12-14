use super::*;
use crate::monster::ai::{AiParam, UNIT_PLAYER, run_think};
use crate::monster::live::combat::{mon_skill, tests::installed_combat_rules};

const SHADOW: UnitId = 1;
const COBRA_STRIKE: i32 = 265;

#[test]
fn drain_distinguishes_zero_from_a_missing_target_row() {
    let (mut area, _) = alignment_pair();
    area.st.rules.class.drain = [100, 25, 0];
    area.st.units[1].class_id = -1;
    with_view(&mut area, 0, |v| {
        assert_eq!(v.monster_drain(ai_id(0), 0), Some(100));
        assert_eq!(v.monster_drain(ai_id(0), 1), Some(25));
        assert_eq!(v.monster_drain(ai_id(0), 2), Some(0));
        assert_eq!(v.monster_drain(ai_id(0), 3), None);
        assert_eq!(v.monster_drain(ai_id(1), 0), None);
        assert_eq!(v.monster_drain(0, 0), None);
        assert_eq!(v.monster_drain(OBJECT_BASE, 0), None);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn assassin_shadow_master_learns_cobra_strike() {
    let mut area = installed().area(Fixture::new(EXPANSION, &[(418, (100, 100))], &[(96, 100)]));
    let rules = installed_combat_rules();
    assert_eq!(rules.skills[COBRA_STRIKE as usize].aitype, 12);
    area.st.combat.rules = Some(rules);
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    let mut m = monster_ai(&mut area, SHADOW).clone();
    assert_eq!(m.stats.ai, 106);
    m.id = ai_id(SHADOW);
    m.ai.owner_ex_type = UNIT_PLAYER;
    m.ai.owner_ex_guid = area.st.units[0].guid;
    with_view(&mut area, SHADOW, |v| {
        assert!(run_think(v, &mut m, &AiParam::default(), "InitializeShadowMaster"));
    });
    assert!(mon_skill::has_skill(&area.st, SHADOW, COBRA_STRIKE));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_master_scores_cobra_strike_by_target_drain_and_difficulty() {
    let data = installed();
    // Baal's installed drain drops below the threshold in Hell. Also check both
    // sides of the cutoff with controlled values in the target's row.
    for (difficulty, override_drain, drain, eligible) in [
        (0, None, 100, true),
        (1, None, 50, true),
        (2, None, 20, false),
        (2, Some(24), 24, false),
        (2, Some(25), 25, true),
    ] {
        let monsters = [(418, (100, 100)), (544, (106, 100))];
        let mut area = data.area(Fixture::new(LiveGame { difficulty, ..EXPANSION }, &monsters, &[(96, 100)]));
        if let Some(value) = override_drain {
            area.st.classes[0].class.drain[usize::from(difficulty)] = value;
        }
        area.st.combat.rules = Some(installed_combat_rules());
        mon_skill::add_skill(&mut area.st, SHADOW, COBRA_STRIKE, 1);
        let mut m = monster_ai(&mut area, SHADOW).clone();
        m.id = ai_id(SHADOW);
        m.mode = mode::NEUTRAL;
        m.seed = Seed::from_words(4, 666);
        let mut expected = m.seed.clone();
        let target = ai_id(2);
        let p = AiParam { target: Some(target), distance: 4, engaged: false };
        area.st.ai.calls.clear();
        with_view(&mut area, SHADOW, |v| {
            assert_eq!(v.monster_drain(ai_id(0), difficulty), None);
            assert_eq!(v.monster_drain(target, difficulty), Some(drain));
            // Stop each attempt at target validation, before movement or casting.
            v.set_unit_flags(target, 0);
            assert!(run_think(v, &mut m, &p, "ThinkShadowMaster"));
        });

        let mut attempts = Vec::new();
        if eligible {
            expected.draw(); // Score Cobra Strike.
            assert_ne!(expected.draw() & 3, 0);
            attempts.push(COBRA_STRIKE);
        }
        assert_ne!(expected.draw() & 3, 0);
        attempts.extend([0, 0]); // Attack candidate, then the unconditional fallback.
        let actual: Vec<_> = calls_of(&area, B::GetSkillByIdAndOwner).iter().map(|args| args[1]).collect();
        assert_eq!(actual, attempts, "drain {drain}");
        assert_eq!(m.seed, expected, "drain {drain}");
    }
}
