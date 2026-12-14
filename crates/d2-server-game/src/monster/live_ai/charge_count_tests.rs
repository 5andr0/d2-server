use super::*;
use crate::monster::ai::{AiParam, UNIT_MONSTER, UNIT_PLAYER};
use crate::monster::ai_shadow;
use crate::monster::live::combat::{mon_skill, tests::installed_combat_rules};
use crate::monster::states::StatList;

const SHADOW: UnitId = 1;
const FISTS_OF_FIRE: i32 = 259;
const DRAGON_CLAW: i32 = 260;
const COBRA_STRIKE: i32 = 265;

fn charge_list(state: u32, stat: u32, count: i32) -> StatList {
    let mut list = StatList::new(2, 100, UNIT_MONSTER, 32);
    list.state = state;
    list.set_stat(stat, count, 0);
    list
}

#[test]
fn state_list_handles_select_the_unit_newest_active_list_and_layer() {
    let (mut area, _) = alignment_pair();
    area.st.units[0].states.attach(charge_list(125, 321, 1));
    let states = &mut area.st.units[1].states;
    states.attach(charge_list(125, 321, 3));
    let mut current = charge_list(125, 321, 2);
    current.set_stat(321, 9, 7);
    states.attach(current);
    let mut inactive = charge_list(125, 321, 4);
    inactive.flags |= crate::item::statlist::lflag::INACTIVE;
    states.attach(inactive.clone());
    inactive.state = 127;
    states.attach(inactive);
    states.attach(charge_list(0, 321, 5));

    with_view(&mut area, 0, |v| {
        let id = ai_id(1) as i32;
        let first = v.call(B::GetStatsByState, &[ai_id(0) as i32, 125]);
        let second = v.call(B::GetStatsByState, &[id, 125]);
        let fallback = v.call(B::GetStatsByState, &[id, 127]);
        assert_eq!(v.call(B::StatListGetBaseStatValue, &[first, 321, 0]), 1);
        assert_eq!(v.call(B::StatListGetBaseStatValue, &[second, 321, 0]), 2);
        assert_eq!(v.call(B::StatListGetBaseStatValue, &[fallback, 321, 0]), 4);
        assert_eq!(v.call(B::StatListGetBaseStatValue, &[second, 321, 7]), 9);
        assert_eq!(v.call(B::StatListGetBaseStatValue, &[second, 321, 1]), 0);
        assert_eq!(v.call(B::StatListGetBaseStatValue, &[0, 321, 0]), 0);
        assert_eq!(v.call(B::StatListGetBaseStatValue, &[i32::MAX, 321, 0]), 0);
        assert_eq!(v.call(B::GetStatsByState, &[0, 125]), 0);
        assert_eq!(v.call(B::GetStatsByState, &[id, 0]), 0);
        assert_eq!(v.call(B::GetStatsByState, &[id, 126]), 0);
    });
}

fn shadow_area(data: &Installed, class: i32, skill: i32, count: i32) -> (Area, AiMonster) {
    let monsters = [(class, (100, 100)), (CLASS_ZOMBIE, (103, 100))];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(96, 100)]));
    let rules = installed_combat_rules();
    let row = &rules.skills[skill as usize];
    assert!(row.progressive());
    if skill == FISTS_OF_FIRE {
        assert_eq!((row.aurastate, row.aurastat0), (125, 321));
    }
    let (state, charge_stat) = (row.aurastate as u32, row.aurastat0 as u32);
    let shadow = &mut area.st.units[SHADOW as usize];
    shadow.set(stat::MAXHP, 100 << 8);
    shadow.set(stat::HITPOINTS, 100 << 8);
    shadow.states.set(&area.st.rules.states, state, true);
    shadow.states.attach(charge_list(state, charge_stat, count));
    // The total would cap the skill even with an empty charge list.
    shadow.states.attach(charge_list(0, charge_stat, 5));
    assert_eq!(shadow.stat(charge_stat), count + 5);
    area.st.combat.rules = Some(rules);
    area.st.ai.calls.clear();
    let mut m = monster_ai(&mut area, SHADOW).clone();
    m.id = ai_id(SHADOW);
    m.mode = mode::NEUTRAL;
    (area, m)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_warrior_checks_fists_of_fire_before_the_mana_roll() {
    let data = installed();
    for count in 0..=3 {
        let (mut area, mut m) = shadow_area(&data, 417, FISTS_OF_FIRE, count);
        area.st.units[0].class_id = 6;
        area.st.units[0].class = 6;
        m.ai.owner_ex_type = UNIT_PLAYER;
        m.ai.owner_ex_guid = area.st.units[0].guid;
        area.st.combat.left_skill.insert(0, FISTS_OF_FIRE);
        area.st.combat.right_skill.insert(0, FISTS_OF_FIRE);
        m.stats.aip[0][0] = 10;
        m.stats.aip[1][0] = 10;
        m.stats.aip[2][0] = 0;
        // Both buttons try the same skill. Cooldown stops each try after its mana roll.
        m.ai.arg0 = 100;
        m.seed = Seed::from_words(2, 666);
        let mut expected = m.seed.clone();
        expected.draw();
        assert!(expected.draw() % 100 >= 5);
        if count < 3 {
            expected.draw();
            expected.draw();
        }
        // Keep the fallback Attack out of animation dispatch.
        mon_skill::add_skill(&mut area.st, SHADOW, 0, 1);
        area.st.combat.monskill.modes.insert((SHADOW, 0), 0x10);
        let p = AiParam { target: Some(ai_id(2)), distance: 1, engaged: true };
        with_view(&mut area, SHADOW, |v| ai_shadow::think("ThinkShadowWarrior").unwrap()(v, &mut m, &p));

        assert_eq!(calls_of(&area, B::GetStatsByState), [vec![m.id as i32, 125], vec![m.id as i32, 125]]);
        let pairs = area.st.ai.calls.windows(2).filter(|pair| {
            pair[0].0 == B::GetStatsByState && pair[1].0 == B::StatListGetBaseStatValue && pair[1].1[1..] == [321, 0]
        });
        assert_eq!(pairs.count(), 2);
        assert_eq!(calls_of(&area, B::SkillsCalculateManaCostShifted).len(), if count < 3 { 2 } else { 0 });
        assert_eq!(m.seed, expected, "charges {count}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_master_scores_type_4_and_12_charges_before_the_cap() {
    let data = installed();
    for (skill, ai_type) in [(FISTS_OF_FIRE, 4), (COBRA_STRIKE, 12)] {
        for count in 0..=3 {
            let (mut area, mut m) = shadow_area(&data, 418, skill, count);
            let skills = std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills);
            // Exercise both scoring branches with a type 4 finisher.
            skills[skill as usize].aitype = ai_type;
            skills[DRAGON_CLAW as usize].aitype = 4;
            // Cancel level requirements and proximity. At level one the charger scores 1
            // and Dragon Claw scores 4 * count - 3. Ties keep the earlier candidate.
            for (id, bonus) in [(skill, 0), (DRAGON_CLAW, -7)] {
                let row = &mut skills[id as usize];
                row.aibonus = bonus - row.reqlevel / 4;
            }
            mon_skill::add_skill(&mut area.st, SHADOW, skill, 1);
            mon_skill::add_skill(&mut area.st, SHADOW, DRAGON_CLAW, 1);
            m.stats.aip[0] = [10, -10, 0];
            m.stats.aip[1] = [1, 10, 10];
            m.seed = Seed::from_words(4, 666);
            let p = AiParam { target: Some(ai_id(0)), distance: 2, engaged: false };
            with_view(&mut area, SHADOW, |v| {
                // Observe every candidate without entering a cast or movement mode.
                v.set_unit_flags(ai_id(0), 0);
                ai_shadow::think("ThinkShadowMaster").unwrap()(v, &mut m, &p);
            });

            let mut expected = Seed::from_words(4, 666);
            if count < 3 {
                expected.draw();
            }
            expected.draw(); // Dragon Claw always rolls, even after a capped charger.
            let mut attempts = Vec::new();
            if count >= 2 {
                attempts.push(DRAGON_CLAW);
            }
            if count < 3 {
                attempts.push(skill);
            }
            attempts.push(0);
            for _ in &attempts {
                assert_ne!(expected.draw() & 3, 0);
            }
            attempts.push(0); // Last-resort Attack has no candidate roll.
            let actual: Vec<_> = calls_of(&area, B::GetSkillByIdAndOwner).iter().map(|args| args[1]).collect();
            assert_eq!(actual, attempts, "skill {skill}, charges {count}");
            assert_eq!(m.seed, expected, "skill {skill}, charges {count}");
        }
    }
}
