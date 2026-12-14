use super::*;
use crate::quest::{Quests, Request, int, qs, quest_state, real};

fn act_two_quests(players: usize, level: i32) -> Quests {
    let mut quests = Quests::new(1, false, 0);
    for client in 0..players {
        let player = quests.add_player(client, client as u32 + 1, 4, u16::MAX, [0; 48]);
        quests.players[player].room = Some(ROOM);
        quests.players[player].level = Some(level);
    }
    quests
}

#[test]
fn missing_quest_control_and_fresh_arcane_have_distinct_guard_defaults() {
    let rules = crate::monster::live_tests::fixture_rules();
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
    with_view(&mut area, 0, |v| {
        assert_eq!(v.call(B::QuestShouldBlockJerhyn, &[]), 1);
        assert_eq!(v.call(B::Quest12IsSanctuaryComplete, &[]), 1);
        assert_eq!(v.call(B::Quest12CheckJournalState, &[]), 0);
        assert_eq!(v.quest_out(B::Quest12GetSummonerCoords, &[]), (0, [0, 0]));
    });
    area.set_quests(act_two_quests(0, 0x28));
    with_view(&mut area, 0, |v| {
        assert_eq!(v.call(B::QuestShouldBlockJerhyn, &[]), 1);
        assert_eq!(v.call(B::Quest12IsSanctuaryComplete, &[]), 0);
        assert_eq!(v.call(B::Quest12CheckJerhynGateOpen, &[]), 0);
        assert_eq!(v.quest_out(B::Quest12GetSummonerCoords, &[]), (0, [0, 0]));
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn radament_and_summoner_thinks_advance_and_notify_once() {
    let data = installed();
    for (class, level, function, internal, record, state, step) in [
        (0xE5, 0x31, "ThinkGreaterMummy", int::RADAMENT, real::RADAMENT, 3, qs::STEP4),
        (0xFA, 0x4A, "ThinkSummoner", int::SUMMONER, real::SUMMONER, 1, qs::STEP2),
    ] {
        let mut area = data.area(Fixture::new(CLASSIC, &[(class, (100, 100))], &[(124, 100)]));
        area.set_quests(act_two_quests(1, level));
        if class == 0xE5 {
            // The player is already in Sewers 3, but Radament's room is not.
            with_view(&mut area, 1, |v| v.call(B::Quest09AICallbackGreaterMummy, &[ai_id(1) as i32]));
            assert_eq!(area.quests().unwrap().quest(internal).state, 1);
            assert!(area.st.combat.direct.is_empty());
        }
        area.st.ai.rooms.get_mut(&ROOM).unwrap().level = level;
        think_from_neutral(&mut area, 1, 2);
        assert_eq!(thinks(&area, 1), [function, function]);
        let quests = area.quests().unwrap();
        let quest = quests.quest(internal);
        assert_eq!((quest.state, quest.prev), (state, 2));
        assert!(quests.qget(0, record, step));
        assert_eq!(area.st.combat.direct, [(0, quest_state(internal, 0, 2, 0))]);
        if class == 0xFA {
            assert!(quest.sp.a2q5.summoner_ai_activated);
            assert_eq!(calls_of(&area, B::Quest13AICallbackSummoner).len(), 1);
        } else {
            assert!(quest.sp.a2q1.complete_notified);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn jerhyn_and_harem_guard_read_arcane_progress() {
    let data = installed();
    let monsters = [(0xC9, (100, 100)), (0x14B, (110, 110))];
    let mut area = data.area(Fixture { town: true, ..Fixture::new(CLASSIC, &monsters, &[(124, 100)]) });
    let mut quests = act_two_quests(1, 0x28);
    let arcane = quests.find(int::ARCANE).unwrap();
    quests.list[arcane].sp.a2q4.should_spawn_jerhyn = true;
    quests.list[arcane].sp.a2q4.jerhyn_initial = true;
    area.set_quests(quests);

    think(&mut area, 1);
    think(&mut area, 1);
    assert!(calls_of(&area, B::Quest12CheckJerhynGateOpen).is_empty());
    area.quests_mut().unwrap().list[arcane].state = 2;
    think(&mut area, 1);
    assert_eq!(area.ai_ext().commands(1), [[10, 109, 100, 0, 0]]);
    assert!(area.quests().unwrap().quest(int::ARCANE).sp.a2q4.jerhyn_gate_opened);
    assert_eq!(with_view(&mut area, 1, |v| v.call(B::Quest12CheckJerhynGateOpen, &[])), 0);

    think(&mut area, 2);
    area.quests_mut().unwrap().list[arcane].sp.a2q4.portal_placed_state = 2;
    think(&mut area, 2);
    assert_eq!(thinks(&area, 2), ["ThinkJarJar", "ThinkJarJar"]);
    assert_eq!(calls_of(&area, B::Quest12CheckJournalState).len(), 1);
    assert!(calls_of(&area, B::Quest12GetSummonerCoords).is_empty());
    let data = &mut area.quests_mut().unwrap().list[arcane].sp.a2q4;
    data.summoner_coords = (107, 114);
    data.summoner_coords_fallback = true;
    with_view(&mut area, 2, |v| {
        assert_eq!(v.call(B::Quest12CheckJournalState, &[]), 1);
        assert_eq!(v.call(B::Quest12IsSanctuaryComplete, &[]), 0);
        assert_eq!(v.quest_out(B::Quest12GetSummonerCoords, &[]), (1, [107, 110]));
    });
    area.quests_mut().unwrap().list[arcane].sp.a2q4.summoner_killed = true;
    assert_eq!(with_view(&mut area, 2, |v| v.quest_out(B::Quest12GetSummonerCoords, &[])), (1, [107, 114]));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn tyrael_checks_player_footprints_and_sounds_only_for_quest_credit() {
    let data = installed();
    let mut area = data.area(Fixture::new(CLASSIC, &[(0xFB, (100, 100))], &[(124, 100), (113, 100)]));
    let mut quests = act_two_quests(2, 0x49);
    let tombs = quests.find(int::TOMBS).unwrap();
    quests.list[tombs].sp.a2q6.tyrael_portal_spawn_lock = true;
    quests.qset(0, real::TOMBS, qs::JUST_COMPLETED);
    area.set_quests(quests);

    // Outside the AI's room scan, the second player still occupies the portal location.
    area.st.units[1].room = Some(ROOM + 1);
    think(&mut area, 2);
    let data = &area.quests().unwrap().list[tombs].sp.a2q6;
    assert_eq!(data.tyrael_anchor, Some(0x20));
    assert!(data.tyrael_spot_occupied);
    assert!(area.quests().unwrap().requests.is_empty());
    area.st.units[1].pos = (114, 100);
    think(&mut area, 2);
    assert!(!area.quests().unwrap().list[tombs].sp.a2q6.tyrael_spot_occupied);
    assert_eq!(area.quests().unwrap().requests, [Request::Sound { client: 0, sound: 0x36, only_self: true }]);
}
