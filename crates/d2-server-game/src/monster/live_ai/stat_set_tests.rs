use super::*;
use crate::monster::{ai::run_think, ai_baal, ai_npc::CMD_QUEST_PHASE, live::combat::layer, live_tests::fixture_rules};
use crate::quest::{Quests, int};

const SPAWN: SpawnSpec = SpawnSpec { guid: 70, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };

#[test]
fn anya_clears_life_on_failed_position_storage_and_on_arrival() {
    for arrival in [false, true] {
        let mut rules = fixture_rules();
        rules.class.id = 0x20F;
        rules.ai.ai = 31;
        let mut area = Area::new(rules, &Game::default(), &[], &[SPAWN]);
        if arrival {
            let mut quests = Quests::new(1, true, 0);
            let ice = quests.find(int::PRISON_OF_ICE).unwrap();
            let data = &mut quests.list[ice].sp.a5q3;
            data.anya_state = 1;
            data.anya_portal_created = true;
            data.anya_position = (SPAWN.x, SPAWN.y);
            area.set_quests(quests);
            area.st.ai.new_cmd(0, [CMD_QUEST_PHASE, 103, 103, 2, 0]);
        }
        let max = area.st.units[0].stat(stat::MAXHP);
        assert!(area.st.units[0].stat(stat::HITPOINTS) > 0);
        think(&mut area, 0);
        let me = ai_id(0) as i32;
        assert_eq!(calls_of(&area, B::Quest33StartAnyaRescuePhase), [vec![me]]);
        assert_eq!(calls_of(&area, B::StatListSetUnitStat), [vec![me, stat::HITPOINTS as i32, 0, 0]]);
        let anya = &area.st.units[0];
        assert_eq!(anya.stat(stat::HITPOINTS), 0);
        assert!(!anya.stats.contains_key(&stat::HITPOINTS));
        assert_eq!(anya.stat(stat::MAXHP), max);
    }
}

#[test]
fn bat_demon_applies_and_removes_regeneration_bonus() {
    let mut area = Area::new(fixture_rules(), &Game::default(), &[], &[SPAWN]);
    area.st.units[0].set(stat::HPREGEN, 16);
    let mut bat = monster_ai(&mut area, 0).clone();
    bat.id = ai_id(0);
    bat.stats.aip[4] = [4; 3];
    with_view(&mut area, 0, |v| assert!(run_think(v, &mut bat, &Default::default(), "ThinkBatDemon")));
    assert_eq!(area.st.units[0].stat(stat::HPREGEN), 24);
    bat.ai.arg1 = 2;
    with_view(&mut area, 0, |v| assert!(run_think(v, &mut bat, &Default::default(), "ThinkBatDemon")));
    assert_eq!(area.st.units[0].stat(stat::HPREGEN), 16);
}

#[test]
fn baboon_retreat_expiry_can_write_negative_regeneration() {
    let mut area = Area::new(fixture_rules(), &Game::default(), &[], &[SPAWN]);
    area.st.units[0].set(stat::HPREGEN, 4);
    let mut baboon = monster_ai(&mut area, 0).clone();
    baboon.id = ai_id(0);
    baboon.ai.arg0 = 1;
    baboon.ai.arg2 = 8;
    with_view(&mut area, 0, |v| assert!(run_think(v, &mut baboon, &Default::default(), "ThinkBaboon")));
    assert_eq!(area.st.units[0].stat(stat::HPREGEN), -4);
}

#[test]
fn baal_sets_life_and_clears_regeneration_on_the_spawned_clone() {
    let mut rules = fixture_rules();
    rules.class.id = CLASS_BAAL;
    rules.ai.base_id = 544;
    let mut clone = rules.clone();
    clone.class.id = 0x23A;
    clone.class.damage_regen = 16;
    let mut area = Area::with_classes(rules, vec![clone], &Game::default(), &[], &[SPAWN], MonsterRegion::default());
    let boss = &mut area.st.units[0];
    boss.set(stat::MAXHP, 3002);
    boss.set(stat::HITPOINTS, 2396);
    boss.item_stats.insert(stat::HITPOINTS << 16, 5);
    boss.set(stat::HPREGEN, 17);
    let mut baal = monster_ai(&mut area, 0).clone();
    baal.id = ai_id(0);
    with_view(&mut area, 0, |v| ai_baal::execute_action(v, &mut baal, None, 0xF, None));

    let target = ai_id(1) as i32;
    assert_eq!(calls_of(&area, B::StatListSetUnitStat), [
        vec![target, stat::MAXHP as i32, 1000, 0],
        vec![target, stat::HITPOINTS as i32, 800, 0],
        vec![target, stat::HPREGEN as i32, 0, 0],
    ]);
    let vitals = |u: usize| [stat::MAXHP, stat::HITPOINTS, stat::HPREGEN].map(|id| area.st.units[u].stat(id));
    assert_eq!(vitals(0), [3002, 2401, 17]);
    assert_eq!(vitals(1), [1000, 800, 0]);
    assert!(!area.st.units[1].stats.contains_key(&stat::HPREGEN));
}

#[test]
fn set_replaces_only_the_addressed_base_layer() {
    let mut area = Area::new(fixture_rules(), &Game::default(), &[], &[SPAWN]);
    let regen = stat::HPREGEN;
    area.st.units[0].set(regen, 12);
    area.st.units[0].item_stats.insert((regen << 16) | 3, 5);
    let me = ai_id(0) as i32;
    with_view(&mut area, 0, |v| {
        let read = [me, regen as i32, 3];
        for value in [7, 7, -2, 0] {
            assert_eq!(v.call(B::StatListSetUnitStat, &[me, regen as i32, value, 3]), 0);
            assert_eq!(v.call(B::StatsGetCurrentStat, &read), value + 5);
        }
        for invalid in [0, ai_id(1) as i32, OBJECT_BASE as i32] {
            v.call(B::StatListSetUnitStat, &[invalid, regen as i32, 99, 0]);
        }
    });
    assert_eq!(area.st.units[0].stat(regen), 12);
    assert!(!area.st.units[0].stats.contains_key(&layer(3, regen)));
}
