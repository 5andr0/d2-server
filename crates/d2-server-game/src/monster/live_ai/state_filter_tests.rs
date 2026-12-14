use super::*;
use crate::monster::ai_act2::find_monster_to_resurrect;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hidden_corpses_keep_the_room_mode_without_a_fresh_assignment() {
    use crate::monster::live::combat::{cstat::PIERCE_IDX, summon::uflag};
    use crate::monster::unit_queue::QueuedMsg;

    let data = installed();
    let players = [(104, 100)];
    let game = Game { clients: vec![client(0, players[0])], ..Game::default() };
    for (mode, dead_flag, hide, expected, pierce) in [
        (mode::DEATH, false, true, vec![0x69], 17),
        (mode::DEAD, false, true, vec![0x69], 17),
        (mode::NEUTRAL, true, true, vec![0x6D], 18),
        (mode::DEAD, false, false, vec![0xAC, 0xAA, 0xA4, 0x69], 200),
        (mode::NEUTRAL, false, true, vec![0xAC, 0xAA, 0xA4, 0x6D], 201),
    ] {
        let mut area = data.area(Fixture::new(EXPANSION, &[(CLASS_ZOMBIE, (100, 100))], &players));
        let unit = &mut area.st.units[1];
        unit.mode = mode;
        unit.set(PIERCE_IDX, 17);
        unit.states.set(&area.st.rules.states, 104, true);
        if !hide {
            unit.states.set(&area.st.rules.states, 104, false);
        }
        area.st.combat.summon.set_flag(1, uflag::ISDEAD, dead_flag);
        area.queue_message(1, QueuedMsg::Precache { class_id: CLASS_ZOMBIE });
        assert_eq!(area.prepare_room_reveal(0, ROOM, 2).len(), 1);
        let packets = area.init_unit_packets(&game, 0, 1);
        assert_eq!(packets.iter().map(|p| p[0]).collect::<Vec<_>>(), expected);
        assert_eq!(area.st.units[1].stat(PIERCE_IDX), pierce);
        assert!(area.prepare_room_reveal(0, ROOM, 2).is_empty());
    }
}

#[test]
fn resurrection_scan_filters_flagged_corpses_before_counting_them() {
    let (mut area, mut m) = alignment_pair();
    area.st.units[1].mode = mode::DEAD;
    let other = ai_id(1);
    // Keep the two masks independent even though the shipped hidden states also
    // disallow corpse use. Only the latter flag excludes a unit from the range count.
    for (flags, in_range, selected) in [(0, 1, true), (1_u64 << 2, 1, false), (1_u64 << 33, 0, false)] {
        area.st.rules.states.flags[96] = flags;
        area.st.units[1].states.set(&area.st.rules.states, 96, true);
        with_view(&mut area, 0, |v| {
            let mut scan = [0; 10];
            scan[4] = 100;
            find_monster_to_resurrect(v, &mut m, other, &mut scan);
            assert_eq!(scan[3], in_range);
            assert_eq!(scan[0], if selected { other as i32 } else { 0 });
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn radament_accepts_both_undead_classes_and_rejects_spent_corpses() {
    let monsters = [(229, (100, 100)), (5, (104, 100)), (131, (108, 100)), (19, (110, 100))];
    let mut area = installed().area(Fixture::new(EXPANSION, &monsters, &[]));
    let mut m = monster_ai(&mut area, 0).clone();
    m.id = ai_id(0);
    let mut scan = |unit: UnitId, spent: bool, undead_only: bool| {
        let candidate = &mut area.st.units[unit as usize];
        candidate.mode = mode::DEAD;
        candidate.states.set(&area.st.rules.states, 172, spent);
        with_view(&mut area, 0, |v| {
            let mut slots = [0; 10];
            slots[4] = 400;
            slots[5] = i32::from(undead_only);
            slots[6] = 1;
            find_monster_to_resurrect(v, &mut m, ai_id(unit), &mut slots);
            slots[0]
        })
    };
    assert_eq!(scan(1, false, true), ai_id(1) as i32);
    assert_eq!(scan(2, false, true), ai_id(2) as i32);
    assert_eq!(scan(3, false, true), 0);
    assert_eq!(scan(2, false, false), 0);
    assert_eq!(scan(1, true, true), 0);
    assert_eq!(scan(1, false, true), ai_id(1) as i32);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ai_state_queries_use_the_candidate_and_ignore_cleared_flags() {
    let mut area = installed().area(Fixture::new(EXPANSION, &[(141, (100, 100))], &[(104, 100)]));
    let id = ai_id(1) as i32;
    for on in [true, false] {
        for state in [104, 122] {
            area.st.units[1].states.set(&area.st.rules.states, state, on);
        }
        area.with_ctx(|ctx| ctx.set_monster_data_flags(1, 8, on));
        with_view(&mut area, 1, |v| {
            for flag in [B::StatesHasUdeadFlagState, B::StatesHasHideFlagState, B::StatesHasPgsvFlagState] {
                assert_eq!(v.call(flag, &[id]), i32::from(on));
                assert_eq!(v.call(flag, &[ai_id(0) as i32]), 0);
                assert_eq!(v.call(flag, &[0]), 0);
            }
            assert_eq!(v.call(B::CheckMonsterType, &[id, 12]), i32::from(on));
            assert_eq!(v.call(B::CheckMonsterType, &[id, 4]), 0);
            assert_eq!(v.call(B::MonsterIsMonsterUndead, &[ai_id(0) as i32]), 0);
        });
    }
}
