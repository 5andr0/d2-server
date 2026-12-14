use super::*;
use crate::monster::ai::{AiParam, UNIT_PLAYER, run_think};
use crate::monster::ai_shadow::can_summon_pet_type;
use crate::monster::live::combat::{mon_skill, summon::PetList, tests::installed_combat_rules};

const SHADOW: UnitId = 1;
const FIRE_BLAST: i32 = 251;
const SHADOW_WARRIOR: i32 = 268;
const LIGHTNING_SENTRY: i32 = 271;
const SHADOW_MASTER: i32 = 279;

fn shadow_area(data: &Installed, class: i32) -> (Area, AiMonster) {
    let monsters = [(class, (100, 100)), (CLASS_ZOMBIE, (106, 100))];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(94, 100)]));
    area.st.combat.rules = Some(installed_combat_rules());
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    let mut m = monster_ai(&mut area, SHADOW).clone();
    m.id = ai_id(SHADOW);
    m.mode = mode::NEUTRAL;
    m.ai.owner_ex_type = UNIT_PLAYER;
    m.ai.owner_ex_guid = area.st.units[0].guid;
    area.st.ai.calls.clear();
    (area, m)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_mana_truncates_fractional_cost_and_ignores_minimum() {
    let (mut area, _) = shadow_area(&installed(), 417);
    with_view(&mut area, SHADOW, |v| {
        let mut cost = |skill, level| v.call(B::SkillsCalculateManaCostShifted, &[skill, level]);
        assert_eq!(cost(FIRE_BLAST, 8), 3); // 31 eighths
        assert_eq!(cost(FIRE_BLAST, 9), 4);
        assert_eq!(cost(SHADOW_MASTER, 2), 35); // 71 halves
        // Teleport has a minimum cost of one, but the AI clamps only at zero.
        assert_eq!(cost(54, 24), 1);
        assert_eq!(cost(54, 25), 0);
        assert_eq!(cost(54, 26), 0);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_warrior_mana_threshold_controls_retry_budget_and_seed() {
    let data = installed();
    // Both seeds select the right skill first. Lightning Sentry costs 20, so
    // a roll of 68 passes and 69 retries with Fire Blast for three mana.
    for (seed, roll, selected, budget) in [(50, 68, LIGHTNING_SENTRY, 68), (186, 69, FIRE_BLAST, 14)] {
        let (mut area, mut m) = shadow_area(&data, 417);
        area.st.combat.right_skill.insert(0, LIGHTNING_SENTRY);
        area.st.combat.left_skill.insert(0, FIRE_BLAST);
        for skill in [LIGHTNING_SENTRY, FIRE_BLAST] {
            // Stop at the cast decision, before animation dispatch.
            mon_skill::add_skill(&mut area.st, SHADOW, skill, 1);
            area.st.combat.monskill.modes.insert((SHADOW, skill), 0x10);
        }
        m.ai.arg0 = 0;
        m.ai.arg1 = 0;
        m.ai.arg2 = 1;
        m.seed = Seed::from_words(seed, 666);
        let mut expected = m.seed.clone();
        assert_eq!(expected.draw() & 1, 0);
        assert_eq!(expected.draw() % 100, roll);
        let mut costs = vec![vec![LIGHTNING_SENTRY, 1]];
        if selected == FIRE_BLAST {
            assert!(expected.draw() % 100 <= 96);
            costs.push(vec![FIRE_BLAST, 1]);
        }
        assert!(expected.draw() % 5 <= expected.draw() % 100);
        let p = AiParam { target: Some(ai_id(2)), distance: 4, engaged: false };
        with_view(&mut area, SHADOW, |v| assert!(run_think(v, &mut m, &p, "ThinkShadowWarrior")));
        assert_eq!(calls_of(&area, B::SkillsCalculateManaCostShifted), costs);
        assert_eq!(calls_of(&area, B::D2GetSkillCalc), [vec![m.id as i32, -1, selected, 1]]);
        assert_eq!(m.ai.arg1, budget);
        assert_eq!(m.seed, expected);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_master_excludes_shared_pet_type_only_for_matching_guid() {
    let (mut area, mut m) = shadow_area(&installed(), 418);
    let owner = Some(ai_id(0));
    let target = Some(m.id);
    let guid = area.st.units[SHADOW as usize].guid;
    let mut lists = vec![PetList::default(); 20];
    lists[16].pets.push(guid + 1);
    area.st.combat.summon.pets.insert(0, lists);
    with_view(&mut area, SHADOW, |v| {
        // Same class is rejected before the GUID lookup. A different pet
        // occupying the shared type does not by itself reject the skill.
        assert!(!can_summon_pet_type(v, owner, target, SHADOW_MASTER));
        assert!(can_summon_pet_type(v, owner, target, SHADOW_WARRIOR));
    });
    assert_eq!(calls_of(&area, B::GetOwnersPetType), [vec![ai_id(0) as i32, guid as i32]]);
    area.st.combat.summon.pets.get_mut(&0).unwrap()[16].pets[0] = guid;
    with_view(&mut area, SHADOW, |v| {
        assert!(run_think(v, &mut m, &AiParam::default(), "InitializeShadowMaster"));
    });
    assert!(!mon_skill::has_skill(&area.st, SHADOW, SHADOW_WARRIOR));
    assert!(!mon_skill::has_skill(&area.st, SHADOW, SHADOW_MASTER));
    assert!(mon_skill::has_skill(&area.st, SHADOW, LIGHTNING_SENTRY));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_monster_gate_returns_the_prime_evil_mask_for_the_candidate() {
    let monsters = [(418, (100, 100)), (243, (106, 100))];
    let mut area = installed().area(Fixture::new(EXPANSION, &monsters, &[(94, 100)]));
    with_view(&mut area, SHADOW, |v| {
        // The boss check normally short-circuits the flag lookup for Diablo.
        assert!(v.unit_is_marked_boss(ai_id(2)));
        let mut mask = |id: UnitId| v.call(B::MonstersCheckMonStatFlag0xcBit7, &[id as i32]);
        assert_eq!(mask(ai_id(2)), 0x80);
        assert_eq!(mask(ai_id(SHADOW)), 0);
        assert_eq!(mask(ai_id(0)), 0);
        assert_eq!(mask(0), 0);
    });
}
