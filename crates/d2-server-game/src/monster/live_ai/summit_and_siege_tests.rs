use super::*;
use crate::monster::live::EVENT_AI_THINK;
use crate::quest::{Quests, a5q5, int, qs, quest_state, real};
use crate::unit_timers::TimerFamily::Monster;

const OVERSEER: i32 = 479;

fn encounter(data: &Installed, class: i32, level: i32) -> Area {
    let mut area = data.area(Fixture::new(EXPANSION, &[(class, (100, 100))], &[(124, 100)]));
    area.st.ai.rooms.get_mut(&ROOM).unwrap().level = level;
    area.set_super_uniques(&data.superuniques);
    let mut quests = Quests::new(1, true, 0);
    let player = quests.add_player(0, 1, 4, u16::MAX, [0; 48]);
    quests.players[player].room = Some(ROOM);
    quests.players[player].level = Some(level);
    area.set_quests(quests);
    area
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn all_three_ancients_wait_for_the_fight_before_attacking() {
    let data = installed();
    for (boss, class) in [(0x2B, 540), (0x2C, 541), (0x2D, 542)] {
        let mut area = encounter(&data, class, a5q5::ARREAT_SUMMIT);
        assert_eq!(with_view(&mut area, 1, |v| v.super_unique_class(boss)), Some(class));
        let rite = area.quests().unwrap().find(int::RITE).unwrap();
        // The AI reads the fight flag independently of the altar's activation flag.
        area.quests_mut().unwrap().list[rite].sp.a5q5.ancients_active = true;
        think(&mut area, 1);
        assert_eq!(thinks(&area, 1), ["ThinkAncient"]);
        assert_eq!(calls_of(&area, B::GetQuestDataAncients).len(), 1);
        assert!(calls_of(&area, B::GetCollisionDistance).is_empty());
        assert_eq!(area.timers.pending_frame(Monster, &1, EVENT_AI_THINK), area.st.frame as i32 + 25);

        area.quests_mut().unwrap().list[rite].sp.a5q5.fight_started = true;
        area.st.frame += 25;
        think(&mut area, 1);
        assert_eq!(calls_of(&area, B::GetQuestDataAncients).len(), 2);
        assert!(calls_of(&area, B::GetCollisionDistance).contains(&vec![ai_id(1) as i32, ai_id(0) as i32]), "class {class}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn only_shenk_broadcasts_siege_progress_once_before_kill_credit() {
    let data = installed();
    let mut area = encounter(&data, OVERSEER, 110);
    assert_eq!(with_view(&mut area, 1, |v| v.super_unique_class(0x2A)), Some(OVERSEER));
    let siege = area.quests().unwrap().find(int::SIEGE).unwrap();
    let quest = &mut area.quests_mut().unwrap().list[siege];
    quest.prev = 1;
    quest.packet_flags = 7;
    think_from_neutral(&mut area, 1, 1);
    assert_eq!(area.quests().unwrap().list[siege].prev, 1);
    area.st.combat.monskill.boss_no.insert(1, 0x2A);
    area.quests_mut().unwrap().list[siege].not_intro = false;
    think_from_neutral(&mut area, 1, 1);
    assert_eq!(area.quests().unwrap().list[siege].prev, 1);
    assert!(area.st.combat.direct.is_empty());

    area.quests_mut().unwrap().list[siege].not_intro = true;
    think_from_neutral(&mut area, 1, 2);
    assert_eq!(thinks(&area, 1), ["ThinkOverseer"; 4]);
    let quests = area.quests().unwrap();
    let quest = &quests.list[siege];
    assert_eq!((quest.prev, quest.packet_flags), (2, 0));
    assert_eq!(quest.sp.a5q1.shenk_room, None);
    assert!(!quests.qget(0, real::SIEGE, qs::REWARD_AWAITS));
    assert_eq!(area.st.combat.direct, [(0, quest_state(int::SIEGE, 0, 2, 0))]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn overseer_reacts_to_the_stored_attacker_even_in_player_slot_zero() {
    let data = installed();
    let mut area = data.area(Fixture::new(EXPANSION, &[(OVERSEER, (100, 100))], &[(126, 100), (123, 100)]));
    let killer = |area: &mut Area| with_view(area, 2, |v| v.call(B::GetKillerUnit, &[ai_id(2) as i32]));
    assert_eq!(killer(&mut area), 0);
    area.st.units[2].last_attacker = Some(0);
    area.st.units[2].ai_state = 0x13;
    area.st.frame = 10;
    assert_eq!(killer(&mut area), ai_id(0) as i32);
    think(&mut area, 2);
    let ai = area.st.units[2].ai.as_ref().unwrap();
    assert_eq!(area.st.units[2].target, Some(0), "the attacker takes priority over the nearer player");
    assert_eq!(ai.ai.arg0, 10 + i32::from(ai.stats.aip[0][0]));
    assert!(calls_of(&area, B::GetSkillByIdAndOwner).contains(&vec![ai_id(2) as i32, i32::from(ai.stats.skills[0]), -1]));

    area.st.units[2].last_attacker = Some(1);
    area.st.combat.summon.freed.insert(1);
    assert_eq!(killer(&mut area), 0);
}
