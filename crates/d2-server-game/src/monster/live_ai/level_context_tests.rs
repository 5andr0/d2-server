use super::*;
use crate::monster::ai::{self, AiParam};
use crate::quest::{Quests, qs, real};

#[test]
fn ai_queries_distinguish_current_room_and_original_monster_area() {
    let (mut area, m) = alignment_pair();
    area.st.units[0].level = Some(107);
    let room = LiveRoom {
        rect: RECT, near: vec![0], seed: Seed::initial_default(), town: false,
        los_draw: false, level: 108, populated: false,
    };
    area.set_rooms([(0, room)]);
    with_view(&mut area, 0, |v| {
        assert_eq!(v.call(B::RoomGetLevelIdFromRoom, &[0]), 108);
        assert_eq!(v.call(B::RoomGetLevelIdFromRoom, &[-1]), 0);
        assert_eq!(v.call(B::RoomGetLevelIdFromRoom, &[2]), 0);
        assert_eq!(v.call(B::GetMonsterArea, &[m.id as i32]), 107);
        assert_eq!(v.call(B::GetMonsterArea, &[ai_id(1) as i32]), 0);
        for (level, act) in [(0, 0), (39, 0), (40, 1), (74, 1), (75, 2), (102, 2), (103, 3), (108, 3), (109, 4), (1023, 4), (1024, 0)] {
            assert_eq!(v.call(B::GetActNoFromLevelNumber, &[level]), act);
        }
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn zealot_resolves_the_reused_player_slot_and_its_pet_before_an_equal_distance_rival() {
    use crate::unit_timers::TimerFamily::Monster;

    let data = installed();
    let monsters = [(235, (100, 100)), (CLASS_ZOMBIE, (100, 105))];
    for pet in [false, true] {
        let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(114, 110), (96, 103)]));
        area.st.ai.rooms.get_mut(&ROOM).unwrap().level = 79;
        area.with_ctx(|ctx| ctx.create_player_node(0, 3));
        area.remove_player(0);
        let mut joining = client(0, if pet { (112, 100) } else { (105, 100) });
        joining.guid = 91;
        let game = Game { clients: vec![joining, client(1, (96, 103))], ..Game::default() };
        let player = area.add_player(&game, &player_spec(0), &[]);
        with_view(&mut area, 2, |v| {
            assert_eq!(v.unit_node_chain(0), [ai_id(player)]);
            assert_eq!(v.unit_node_chain(1), [ai_id(1)]);
            assert_eq!(v.node_table_index(ai_id(0)), 0xB);
        });

        let mut quests = Quests::new(1, true, 0);
        quests.add_player(1, 2, 4, u16::MAX, [0; 48]);
        let slot = quests.add_player(0, 91, 4, u16::MAX, [0; 48]);
        quests.qset(slot, real::TEMPLE, qs::COMPLETED);
        area.set_quests(quests);
        if pet {
            let owner = &mut monster_ai(&mut area, 3).ai;
            owner.owner_ex_type = ai::UNIT_PLAYER;
            owner.owner_ex_guid = 91;
            area.with_ctx(|ctx| ctx.create_player_node(player, 3));
        }
        // The rival and the selected unit are both five subtiles away.
        area.with_ctx(|ctx| ctx.reschedule_think(2));
        area.st.frame = 2;
        area.dispatch_timer_families(2, &[Monster]);
        assert_eq!(thinks(&area, 2), ["ThinkZakarumZealot"]);
        assert_eq!(calls_of(&area, B::GetQuestState), [vec![ai_id(player) as i32, 21, 0]]);
        let zealot = &area.st.units[2];
        assert_eq!(zealot.mode, mode::RUN);
        assert_eq!(zealot.path.dynamic.as_ref().unwrap().target, if pet { [100, 92] } else { [92, 100] });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn zealot_checks_the_clay_golem_owner_until_departure_and_flees_from_the_selected_unit() {
    use crate::monster::live::combat::tests::installed_combat_rules;

    let data = installed();
    let rules = installed_combat_rules();
    let monsters = [(235, (100, 100))];
    let players = [(108, 100), (88, 100)];
    for (owner_complete, departed) in [(true, false), (false, false), (false, true)] {
        let mut area = data.area(Fixture { extra: &[289], ..Fixture::new(EXPANSION, &monsters, &players) });
        area.st.ai.rooms.get_mut(&ROOM).unwrap().level = 79;
        area.st.combat.rules = Some(rules.clone());
        area.st.units[1].class = 2;
        area.st.combat.skill_levels.insert(1, BTreeMap::from([(75, 1)]));
        area.st.combat.sorc.cursor.insert(1, (100, 105));
        area.with_ctx(|ctx| ctx.nec_do(1, 75, 1));
        let pet = area.st.units.iter().find(|u| u.class_id == 289).expect("Clay Golem");
        assert_eq!(pet.pos, (100, 105));
        let golem = pet.id;
        let owner = &monster_ai(&mut area, golem).ai;
        assert_eq!((owner.owner_ex_type, owner.owner_ex_guid), (ai::UNIT_PLAYER, 2));
        with_view(&mut area, 2, |v| assert_eq!(v.unit_node_chain(1), [ai_id(1), ai_id(golem)]));

        // Reverse quest slots relative to client indices. Only one player has completed the quest.
        let mut quests = Quests::new(1, true, 0);
        let caster = quests.add_player(1, 2, 2, u16::MAX, [0; 48]);
        let rival = quests.add_player(0, 1, 4, u16::MAX, [0; 48]);
        quests.qset(if owner_complete { caster } else { rival }, real::TEMPLE, qs::COMPLETED);
        area.set_quests(quests);
        if departed {
            area.remove_player(1);
            with_view(&mut area, 2, |v| assert!(v.unit_node_chain(1).is_empty()));
        }

        let mut zealot = monster_ai(&mut area, 2).clone();
        zealot.id = ai_id(2);
        let target = with_view(&mut area, 2, |v| ai::find_best_target(v, &mut zealot, &mut Default::default()));
        assert_eq!(target, Some(ai_id(if departed { 0 } else { golem })));
        monster_ai(&mut area, 2).ai.arg1 = 2;
        think(&mut area, 2);
        assert_eq!(thinks(&area, 2), ["ThinkZakarumZealot"]);
        let player = if departed { 0 } else { 1 };
        assert_eq!(calls_of(&area, B::GetQuestState), [vec![ai_id(player) as i32, 21, 0]]);
        if owner_complete || departed {
            let unit = &area.st.units[2];
            assert_eq!(unit.mode, mode::RUN);
            assert_eq!(unit.path.dynamic.as_ref().unwrap().target, if departed { [92, 100] } else { [100, 92] });
        } else {
            assert_eq!(monster_ai(&mut area, 2).ai.arg1, 1);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn zealot_flees_from_the_actual_target_only_for_completed_act_three_players() {
    let data = installed();
    let monsters = [(235, (100, 100)), (CLASS_ZOMBIE, (100, 105))];
    for (level, complete, pet) in [(74, true, false), (75, false, false), (79, true, false), (102, true, true), (103, true, true)] {
        let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(105, 100)]));
        area.st.ai.rooms.get_mut(&ROOM).unwrap().level = level;
        // The quest slot differs from the client index. Give the other player the opposite flag.
        let mut q = Quests::new(1, true, 0);
        let other = q.add_player(1, 2, 4, u16::MAX, [0; 48]);
        let player = q.add_player(0, 1, 4, u16::MAX, [0; 48]);
        q.qset(if complete { player } else { other }, real::TEMPLE, qs::COMPLETED);
        area.set_quests(q);
        let owner = &mut monster_ai(&mut area, 2).ai;
        owner.owner_ex_guid = 1;
        owner.owner_ex_type = ai::UNIT_PLAYER;
        let mut m = monster_ai(&mut area, 1).clone();
        m.id = ai_id(1);
        m.ai.arg1 = 2;
        let target = ai_id(if pet { 2 } else { 0 });
        let param = AiParam { target: Some(target), distance: 5, engaged: false };
        with_view(&mut area, 1, |v| assert!(ai::run_think(v, &mut m, &param, "ThinkZakarumZealot")));
        let act_three = (75..103).contains(&level);
        assert_eq!(calls_of(&area, B::GetQuestState).len(), usize::from(act_three));
        if act_three && complete {
            assert_eq!(m.ai.arg1, 2);
            let zealot = &area.st.units[1];
            assert_eq!(zealot.mode, mode::RUN);
            assert_eq!(zealot.path.dynamic.as_ref().unwrap().target, if pet { [100, 92] } else { [92, 100] });
        } else {
            assert_eq!(m.ai.arg1, 1);
        }
    }
}
