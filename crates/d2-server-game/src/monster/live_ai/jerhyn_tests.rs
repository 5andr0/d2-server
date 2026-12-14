use super::*;
use crate::monster::live::EVENT_AI_THINK;
use crate::quest::{Quests, Target, a2q4, int, qs, real, unit};
use crate::unit_timers::TimerFamily::Monster;

fn palace(data: &Installed, x: i32, players: &[(i32, i32)]) -> Area {
    let mut area = data.area(Fixture { town: true, ..Fixture::new(CLASSIC, &[(0xC9, (x, 96))], players) });
    area.st.ai.rooms.get_mut(&ROOM).unwrap().level = 0x28;
    let mut quests = Quests::new(1, false, 0);
    for client in 0..players.len() {
        let p = quests.add_player(client, client as u32 + 1, 4, u16::MAX, [0; 48]);
        quests.players[p].level = Some(0x28);
        quests.players[p].room = Some(ROOM);
    }
    let arcane = quests.find(int::ARCANE).unwrap();
    let data = &mut quests.list[arcane].sp.a2q4;
    data.should_spawn_jerhyn = true;
    data.blocker_x = 104;
    data.blocker_y = 96;
    area.set_quests(quests);
    let npc = players.len() as UnitId;
    think(&mut area, npc); // Store home.
    think(&mut area, npc); // Radament's reward still blocks the script.
    assert!(calls_of(&area, B::QuestJerhynNpcAILogic).is_empty());
    area.with_quests(|q, seeds| {
        q.qset(0, real::RADAMENT, qs::REWARD_AWAITS);
        q.qset(0, real::RADAMENT, qs::JUST_COMPLETED);
        let atma = Target { unit_type: unit::MONSTER, class: 0xB0, guid: 41, room: Some(ROOM), ..Target::default() };
        q.on_npc_gossip(0, Some(atma), 0x14E, seeds);
        assert_eq!(q.quest(int::RADAMENT).state, 5);
        assert_eq!(q.quest(int::TOMBS).state, 1);
    });
    area
}

fn arcane(area: &Area) -> &a2q4::Data {
    &area.quests().unwrap().quest(int::ARCANE).sp.a2q4
}

fn retry(area: &mut Area, npc: UnitId) {
    area.st.frame += 20;
    think_from_neutral(area, npc, 1);
    assert_eq!(area.timers.pending_frame(Monster, &npc, EVENT_AI_THINK), area.st.frame as i32 + 20);
    assert!(!arcane(area).jerhyn_initial && !arcane(area).jerhyn_relocated);
    assert!(!area.st.teleported.contains(&npc));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn jerhyn_defaults_outside_the_early_tombs_sequence() {
    let data = installed();
    let mut area = palace(&data, 101, &[(120, 110)]);
    let initial = area.quests().unwrap().clone();
    let arcane = initial.find(int::ARCANE).unwrap();
    let tombs = initial.find(int::TOMBS).unwrap();
    let mut check_default = |suppress: &dyn Fn(&mut Quests)| {
        let mut q = initial.clone();
        suppress(&mut q);
        let pending = q.list[arcane].sp.a2q4.jerhyn_walk_pending;
        area.set_quests(q);
        area.st.ai.calls.clear();
        think(&mut area, 1);
        assert_eq!(calls_of(&area, B::Quest12CheckJerhynGateOpen).len(), 1);
        let a = &area.quests().unwrap().list[arcane].sp.a2q4;
        assert_eq!(a.jerhyn_walk_pending, pending);
        assert!(!a.jerhyn_walk_issued);
    };
    check_default(&|q| q.list[arcane].not_intro = false);
    check_default(&|q| q.list[arcane].sp.a2q4.should_spawn_jerhyn = false);
    check_default(&|q| q.set_game_flag(real::ARCANE, qs::JUST_COMPLETED));
    check_default(&|q| q.set_game_flag(real::TOMBS, qs::JUST_COMPLETED));
    check_default(&|q| q.list[tombs].state = 0);
    // Even an already pending walk cannot continue outside the introduced states 0 and 1.
    check_default(&|q| {
        q.list[arcane].sp.a2q4.jerhyn_walk_pending = true;
        q.list[tombs].not_intro = false;
    });
    check_default(&|q| {
        q.list[arcane].sp.a2q4.jerhyn_walk_pending = true;
        q.list[tombs].state = 2;
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn atma_reward_starts_jerhyn_walk_for_the_first_eligible_player() {
    let data = installed();
    let mut area = palace(&data, 101, &[(109, 113), (111, 110), (111, 115), (80, 110), (82, 118)]);
    let npc = 5;
    let q = area.quests_mut().unwrap();
    q.qset(0, real::TOMBS, qs::COMPLETED);
    q.qset(1, real::TOMBS, qs::REWARD_AWAITS);
    let index = q.find(int::ARCANE).unwrap();
    let a = &mut q.list[index].sp.a2q4;
    a.player_near_blocker = true;
    a.player_near_blocker_guid = Some(1);
    a.summoner_killed = true;
    a.summoner_coords = (105, 97);
    q.players.swap(3, 4); // Quest storage and unit table order differ.
    area.with_ctx(|ctx| ctx.set_state(2, 7, true)); // Player body.
    retry(&mut area, npc);
    let a = arcane(&area);
    assert!(a.jerhyn_walk_pending && !a.jerhyn_walk_issued);
    assert!(!a.player_near_blocker && a.player_near_blocker_guid.is_none());

    // Both players enter range. The first in unit order crosses from 31 to exactly 30.
    area.st.units[3].pos = (80, 108);
    area.st.units[4].pos = (99, 114);
    think(&mut area, npc);
    assert_eq!(area.st.units[npc as usize].mode, mode::WALK);
    assert_eq!(area.st.units[npc as usize].path.last_target, (None, 104, 96));
    let a = arcane(&area);
    assert!(a.player_near_blocker && a.jerhyn_walk_issued && !a.jerhyn_walk_pending);
    assert_eq!(a.player_near_blocker_guid, Some(4));

    retry(&mut area, npc); // The blocker hasn't spawned yet.
    assert!(arcane(&area).summoner_killed && !arcane(&area).summoner_coords_fallback);
    area.quests_mut().unwrap().list[index].sp.a2q4.blocker_spawned = true;
    think(&mut area, npc);
    assert_eq!(area.st.units[npc as usize].mode, mode::WALK);
    let a = arcane(&area);
    assert!(a.jerhyn_walk_pending && a.summoner_coords_fallback && !a.summoner_killed);
    assert_eq!(with_view(&mut area, npc, |v| v.quest_out(B::Quest12GetSummonerCoords, &[])), (1, [105, 93]));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn jerhyn_retries_blocker_lookup_search_and_relocation_before_opening_once() {
    let data = installed();
    let mut area = palace(&data, 102, &[(120, 110)]);
    think(&mut area, 1);
    assert!(arcane(&area).jerhyn_walk_issued);
    let q = area.quests_mut().unwrap();
    let index = q.find(int::ARCANE).unwrap();
    let a = &mut q.list[index].sp.a2q4;
    a.blocker_spawned = true;
    a.blocker_guid = Some(80);
    retry(&mut area, 1);
    assert!(!arcane(&area).summoner_coords_fallback);

    // Distance uses the recorded point, but the landing is relative to the object.
    let blocker = Target { guid: 80, class: 0x13E, unit_type: unit::OBJECT, room: Some(ROOM), x: 105, y: 97, mode: 0 };
    area.quests_mut().unwrap().units.insert(blocker.unit(), blocker);
    let open = area.st.map.clone();
    area.st.map.rooms[0].cells.fill(0x2000); // Only the preliminary search rejects this bit.
    retry(&mut area, 1);
    assert!(calls_of(&area, B::ServerUnitRelocateUnit).is_empty());
    area.st.map.rooms[0].cells.fill(8); // Only the relocation footprint rejects this bit.
    retry(&mut area, 1);
    let relocate = vec![ai_id(1) as i32, ROOM as i32, 109, 97, 0, 0];
    assert_eq!(calls_of(&area, B::ServerUnitRelocateUnit), [relocate.clone()]);
    area.st.map = open;
    think(&mut area, 1);
    assert_eq!(area.st.units[1].pos, (109, 97));
    assert!(area.st.teleported.contains(&1));
    let a = arcane(&area);
    assert!(a.jerhyn_initial && a.jerhyn_relocated && !a.jerhyn_gate_opened);
    assert!(calls_of(&area, B::Quest12CheckJerhynGateOpen).is_empty());
    think(&mut area, 1);
    assert_eq!(area.ai_ext().commands(1), [[10, 118, 97, 0, 0]]);
    assert!(arcane(&area).jerhyn_gate_opened);
    assert_eq!(with_view(&mut area, 1, |v| v.call(B::Quest12CheckJerhynGateOpen, &[])), 0);
    assert_eq!(calls_of(&area, B::ServerUnitRelocateUnit), [relocate.clone(), relocate]);
}
