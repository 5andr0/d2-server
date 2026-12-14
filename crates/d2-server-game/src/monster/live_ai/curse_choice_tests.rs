use super::*;
use crate::monster::ai::{AiParam, run_think};
use crate::monster::general_ai_table::GENERAL_AI;
use crate::monster::live::combat::cstat::MAXMANA;
use crate::monster::states::StatList;

const SUCCUBUS: i32 = 469;
const WITCH: i32 = 475;
const BAAL_CRAB: i32 = 544;
const DEFENSE_CURSE: i32 = 309;
const BLOOD_MANA: i32 = 310;
const PLAYER: UnitId = 0;
const CASTER: UnitId = 1;
const ZOMBIE: UnitId = 2;

#[test]
fn mana_and_list_queries_read_only_the_requested_unit() {
    let (mut area, _) = alignment_pair();
    let target = &mut area.st.units[1];
    target.set(MAXMANA, 30 << 8);
    let mut list = StatList::new(0x22, 100, 1, 32);
    list.set_stat(MAXMANA, 7 << 8, 0);
    list.set_stat(MAXMANA, 9 << 8, 1);
    target.states.attach(list);
    with_view(&mut area, 0, |v| {
        let id = ai_id(1) as i32;
        assert_eq!(v.call(B::StatListGetMaxManaFromUnit, &[id]), 37 << 8);
        assert_ne!(v.call(B::GetStatsByFlags, &[id, 0x20]), 0);
        assert_eq!(v.call(B::GetStatsByFlags, &[id, 8]), 0);
        for other in [ai_id(0) as i32, 0, OBJECT_BASE as i32] {
            assert_eq!(v.call(B::StatListGetMaxManaFromUnit, &[other]), 0);
            assert_eq!(v.call(B::GetStatsByFlags, &[other, 0x20]), 0);
        }
    });
}

fn encounter(data: &Installed, class: i32) -> Area {
    let game = LiveGame { difficulty: u8::from(class == WITCH), ..EXPANSION };
    let monsters = [(class, (100, 100)), (CLASS_ZOMBIE, (100, 104))];
    data.area(Fixture::new(game, &monsters, &[(104, 100)]))
}

fn choose(area: &mut Area, target: UnitId, roll: u32) -> Seed {
    let mut m = monster_ai(area, CASTER).clone();
    m.id = ai_id(CASTER);
    m.seed = Seed::from_words(0, roll);
    let p = AiParam { target: Some(ai_id(target)), distance: 1, engaged: true };
    area.st.ai.calls.clear();
    with_view(area, CASTER, |v| {
        if m.class_id == BAAL_CRAB {
            crate::monster::ai_baal::execute_action(v, &mut m, p.target, 8, None);
        } else {
            let name = GENERAL_AI[m.stats.ai as usize].main;
            assert!(run_think(v, &mut m, &p, name));
        }
    });
    m.seed
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn succubus_witch_and_baal_action_8_compare_full_maxima() {
    let data = installed();
    let life = 100 << 8;
    for class in [SUCCUBUS, WITCH, BAAL_CRAB] {
        for (target, mana, bonus, skill) in [
            (PLAYER, life - 1, 0, DEFENSE_CURSE),
            (PLAYER, life, 0, BLOOD_MANA),
            (PLAYER, life + 1, 0, BLOOD_MANA),
            (PLAYER, life - 1, 2, BLOOD_MANA),
            (ZOMBIE, life + 1, 0, DEFENSE_CURSE),
        ] {
            let mut area = encounter(&data, class);
            // A healthy witch and a hurt target leave the first two skills out of contention.
            let unit = &mut area.st.units[target as usize];
            unit.set(stat::MAXHP, life);
            unit.set(stat::HITPOINTS, life / 2);
            unit.set(MAXMANA, mana);
            if bonus != 0 {
                let mut list = StatList::new(2, 100, 0, 1);
                list.set_stat(MAXMANA, bonus, 0);
                unit.states.attach(list);
            }
            choose(&mut area, target, 1);
            let id = ai_id(target) as i32;
            assert_eq!(calls_of(&area, B::StatListGetMaxLifeFromUnit), [vec![id]]);
            assert_eq!(calls_of(&area, B::StatListGetMaxManaFromUnit), [vec![id]]);
            assert_eq!(
                calls_of(&area, B::GetSkillByIdAndOwner),
                [vec![ai_id(CASTER) as i32, skill, -1]],
                "class {class}, target {target}, mana {mana}, bonus {bonus}",
            );
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn active_curse_skips_the_succubus_and_witch_cast_roll() {
    let data = installed();
    for class in [SUCCUBUS, WITCH] {
        let mut area = encounter(&data, class);
        let states = &mut area.st.units[PLAYER as usize].states;
        states.attach(StatList::new(0x22, 100, 1, 32));
        states.attach(StatList::new(2, 100, 1, 32));
        // The engaged succubus rolls for attack. The witch rolls for retreat first.
        // Rolls 90 and 98 leave both idle, without a movement or attack transition.
        let mut expected = Seed::from_words(0, 90);
        expected.draw();
        if class == WITCH {
            expected.draw();
        }
        assert_eq!(choose(&mut area, PLAYER, 90), expected, "class {class}");
        assert_eq!(calls_of(&area, B::GetStatsByFlags), [vec![ai_id(PLAYER) as i32, 0x20]]);
        // A roll that would pass the cast check must also leave every skill unselected.
        choose(&mut area, PLAYER, 1);
        assert!(calls_of(&area, B::GetCurrentLifePercentage).is_empty());
        assert!(calls_of(&area, B::StatListGetMaxManaFromUnit).is_empty());
        assert!(calls_of(&area, B::GetSkillByIdAndOwner).is_empty());
    }
}
