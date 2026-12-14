use super::*;
use crate::monster::ai::{AiParam, UNIT_MONSTER, run_think};
use crate::monster::ai_scan::for_each;
use crate::monster::live::{MonsterTraits, combat};

fn link_pack(area: &mut Area, leader: UnitId, members: &[UnitId]) {
    let guid = area.st.units[leader as usize].guid;
    let owner = Some((guid, false, false));
    let mut traits = vec![MonsterTraits { guid, owner, ..Default::default() }];
    traits.extend(members.iter().map(|&id| MonsterTraits {
        guid: area.st.units[id as usize].guid,
        owner,
        listed_by: Some(guid),
        ..Default::default()
    }));
    area.apply_monster_traits(&traits);
}

fn tomb(data: &Installed, class: i32, difficulty: u8, wounded: bool) -> Area {
    // The linked mummy and Fallen are closer than the unlinked undead. The room
    // list runs newest first, so the oldest eligible ally wins each scan slot.
    let monsters = [
        (class, (100, 100)),
        (CLASS_ZOMBIE, (100, 110)), // 2, spent
        (CLASS_ZOMBIE, (100, 128)), // 3, unique and outside the ordinary radius
        (131, (100, 119)),          // 4, vampire
        (0, (100, 114)),            // 5, skeleton
        (96, (100, 106)),           // 6, mummy
        (19, (106, 106)),           // 7, Fallen
    ];
    let mut area = data.area(Fixture::new(LiveGame { difficulty, ..EXPANSION }, &monsters, &[(124, 100)]));
    area.st.combat.rules = Some(combat::tests::installed_combat_rules());
    combat::mon_skill::init_spawned_skills(&mut area.st);
    link_pack(&mut area, 1, &[6, 7]);
    area.with_ctx(|ctx| {
        for id in 2..=7 {
            if wounded && id == 5 {
                let life = ctx.u(id).stat(stat::MAXHP) / 2;
                ctx.um(id).set(stat::HITPOINTS, life);
            } else {
                ctx.um(id).set(stat::HITPOINTS, 0);
                ctx.place_dead_monster(id);
            }
        }
        ctx.set_state(2, 172, true);
        ctx.set_monster_data_flags(3, combat::summon::montype::UNIQUE, true);
    });
    area.st.units[1].seed = Seed::from_words(0, 7);
    area
}

fn tick_tomb(area: &mut Area, frame: u32) {
    area.st.frame = frame;
    area.dispatch_timer_families(frame as i32, &[crate::unit_timers::TimerFamily::Monster]);
}

fn advance_to_action(area: &mut Area, skill: i32, target: UnitId) {
    think(area, 1);
    assert_eq!(thinks(area, 1), ["ThinkGreaterMummy"]);
    assert_eq!(area.st.combat.current_skill[&1], skill);
    assert_eq!(area.st.units[1].target, Some(target));
    assert_eq!(area.st.units[1].mode, mode::SEQUENCE);
    // Sequence 6 enters its action row on update 13. The next update executes it.
    for frame in 1..=13 {
        tick_tomb(area, frame);
    }
    assert_eq!(area.st.units[1].anim.action_frame, 2);
    assert_eq!(area.with_ctx(|ctx| ctx.mon_sync_flag_out(1, 0)), 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mummy_heal_rechecks_the_ally_at_the_action_frame() {
    let data = installed();
    for (dies, consumed) in [(false, false), (true, false), (true, true)] {
        let mut area = tomb(&data, 101, 0, true);
        let life = area.st.units[5].stat(stat::HITPOINTS);
        advance_to_action(&mut area, 182, 5);
        assert_eq!(area.st.units[5].stat(stat::HITPOINTS), life);
        if dies {
            area.with_ctx(|ctx| {
                ctx.um(5).set(stat::HITPOINTS, 0);
                ctx.change_anim_mode(5, mode::DEAD);
                if consumed {
                    ctx.free_unit(5);
                }
            });
        }
        let seed = area.st.units[1].seed.words();
        tick_tomb(&mut area, 14);
        assert_eq!(area.with_ctx(|ctx| ctx.mon_sync_flag_out(1, 0)) != 0, !consumed);
        assert_eq!(area.st.units[1].seed.words(), seed);
        if consumed {
            assert_eq!(area.st.units[5].stat(stat::HITPOINTS), 0);
            assert_eq!(area.st.units[1].target, None);
            assert!(area.st.units[1].path.dynamic.as_ref().unwrap().target_unit.is_none());
        } else {
            // Skill 182 has no heal formulas. It still clamps a tracked corpse to
            // one raw hit point without starting a resurrection.
            assert_eq!(area.st.units[5].stat(stat::HITPOINTS), if dies { 1 } else { life });
            assert_eq!(area.st.units[5].dead(), dies);
        }
        assert_eq!(area.st.units[6].mode, mode::DEAD);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mixed_tomb_resurrection_uses_room_order_and_rechecks_occupancy() {
    let data = installed();
    // Only Normal Radament accepts the unique. Only Radament accepts the vampire.
    for (class, difficulty, target) in [(229, 0, 3), (229, 1, 4), (101, 0, 5)] {
        let mut area = tomb(&data, class, difficulty, false);
        advance_to_action(&mut area, 327, target);
        let unit = &area.st.units[target as usize];
        assert_eq!((unit.mode, unit.stat(stat::HITPOINTS)), (mode::DEAD, 0));
        tick_tomb(&mut area, 14);
        let unit = &area.st.units[target as usize];
        assert!(!unit.dead());
        assert_eq!(unit.stat(stat::HITPOINTS), unit.stat(stat::MAXHP));
        assert_eq!(area.st.units[6].mode, mode::DEAD);
    }

    let mut area = tomb(&data, 229, 0, false);
    advance_to_action(&mut area, 327, 3);
    area.with_ctx(|ctx| ctx.free_unit(3));
    tick_tomb(&mut area, 14);
    assert_eq!(area.st.units[1].target, None);
    assert_eq!(area.with_ctx(|ctx| ctx.mon_sync_flag_out(1, 0)), 0);
    assert_eq!(area.st.units[4].mode, mode::DEAD);

    for occupied_at_selection in [false, true] {
        let mut area = tomb(&data, 101, 0, false);
        if !occupied_at_selection {
            advance_to_action(&mut area, 327, 5);
        }
        *area.st.map.cell_at_mut(101, 114).unwrap() |= 0x2000;
        if occupied_at_selection {
            // A failed placement check falls through to the ranged attack, without
            // retrying the other corpse that the scan already passed.
            think(&mut area, 1);
            assert_eq!(area.st.combat.current_skill[&1], 157);
            assert_eq!(area.st.units[1].target, Some(0));
        } else {
            tick_tomb(&mut area, 14);
        }
        for id in [5, 6] {
            assert_eq!(area.st.units[id].mode, mode::DEAD);
            assert_eq!(area.st.units[id].stat(stat::HITPOINTS), 0);
        }
    }
}

#[test]
fn broadcast_uses_the_senders_owner_and_preserves_the_ring() {
    let (mut area, _) = alignment_pair();
    link_pack(&mut area, 0, &[1]);
    area.st.combat.summon.minions.get_mut(&0).unwrap().push(u32::MAX);
    let old = [8, 0, 0, 0, 0];
    area.st.ai.new_cmd(1, old);
    with_view(&mut area, 1, |v| {
        let sender = ai_id(1);
        v.call(B::CreateMinion, &[sender as i32, 2, -17, 81, 23, -4]);
        assert_eq!(v.ai_cmd(sender), Some([2, -17, 81, 23, -4]));
        assert_eq!(v.ai_cmd(ai_id(0)), None);
        v.free_ai(sender);
        assert_eq!(v.ai_cmd(sender), Some(old));
    });
    area.with_ctx(|ctx| ctx.free_unit(1));
    with_view(&mut area, 0, |v| {
        v.call(B::CreateMinion, &[ai_id(0) as i32, 8]);
        assert_eq!(v.ai_cmd(ai_id(1)), None);
    });
}

#[test]
fn corpse_scan_follows_both_owners_and_keeps_the_last_match() {
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let spawns: Vec<_> = [100, 104, 108, 116, 112, 120]
        .into_iter()
        .enumerate()
        .map(|(i, x)| SpawnSpec { guid: 32 + i as u32, x, ..spawn })
        .collect();
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &Game::default(), &[], &spawns);
    link_pack(&mut area, 0, &[1, 3, 4, 5]);
    // Unit 2's immediate owner is 1. Its two corpses are on 0's list alongside a foreign corpse.
    monster_ai(&mut area, 2).ai.owner_ex_guid = 33;
    monster_ai(&mut area, 2).ai.owner_ex_type = UNIT_MONSTER;
    for id in [3, 4] {
        monster_ai(&mut area, id).ai.owner_ex_guid = 34;
    }
    for id in [3, 4, 5] {
        area.st.units[id].mode = mode::DEAD;
    }
    let mut m = monster_ai(&mut area, 2).clone();
    m.id = ai_id(2);
    with_view(&mut area, 2, |v| {
        assert_eq!(v.minion_guids(ai_id(0)), [37, 36, 35, 33]);
        let mut scan = [0; 10];
        scan[3] = 100;
        for_each(v, &mut m, &mut scan, None, 9);
        assert_eq!(&scan[..3], &[ai_id(3) as i32, 2, 6]);
    });
}

#[test]
fn quill_mother_sends_type_first_and_summon_master_sends_coordinates() {
    for (name, state, cmd) in [
        ("ThinkQuillMother", 3, [1, 1, 33, 0, 0]),
        ("AiFunction1SummonMaster", 0, [2, 99, 95, 0, 0]),
    ] {
        let (mut area, _) = alignment_pair();
        link_pack(&mut area, 0, &[1]);
        area.st.units[0].ai_state = state;
        let mut m = monster_ai(&mut area, 0).clone();
        m.id = ai_id(0);
        // The patrol draws 35 for the delay, 1 for the offset and an odd word to negate it.
        m.seed = Seed::from_words(0, 35);
        let p = AiParam { target: Some(ai_id(1)), engaged: true, distance: 4 };
        with_view(&mut area, 0, |v| assert!(run_think(v, &mut m, &p, name)));
        assert_eq!(area.ai_ext().current_cmd(1), Some(cmd), "{name}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_shamans_and_scarab_send_pack_commands() {
    let data = installed();
    let rules = combat::tests::installed_combat_rules();
    for (leader, member, name, distance, corpse, cmd) in [
        (58, 19, "ThinkFallenShaman", 12, true, [1, 0, 0, 0, 0]),
        (91, 91, "ThinkScarab", 12, false, [1, 0, 0, 0, 0]),
        (278, 141, "ThinkFetishShaman", 4, false, [1, 0x1234, 0, 0, 0]),
        (278, 141, "ThinkFetishShaman", 12, true, [14, 0x22, 1, 0, 0]),
    ] {
        // The Fetish Shaman compares squared corpse distance to its casting threshold.
        let monsters = [(leader, (100, 100)), (member, (100, 108)), (member, (100, 103))];
        let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(100 + distance, 100)]));
        area.st.combat.rules = Some(rules.clone());
        combat::mon_skill::init_spawned_skills(&mut area.st);
        area.st.units[0].guid = 0x1234;
        link_pack(&mut area, 1, &[2, 3]);
        if corpse {
            let dead = &mut area.st.units[3];
            dead.mode = mode::DEAD;
            dead.path.dynamic.as_ref().unwrap().remove_unit_collision(&mut area.st.map);
        }
        // The first two percentage rolls are 7 and 3.
        area.st.units[1].seed = Seed::from_words(0, 7);
        think(&mut area, 1);
        assert_eq!(thinks(&area, 1), [name]);
        for id in [2, 3] {
            assert_eq!(area.ai_ext().commands(id), [cmd], "{name} member {id}");
        }
        let ai = area.st.units[1].ai.as_ref().unwrap();
        assert_eq!(ai.ai.owner_ex_guid, 0x20);
        assert_eq!(ai.seed.words(), area.st.units[1].seed.words());
        assert_eq!(area.ai_ext().current_cmd(1), (leader == 91).then_some(cmd));
        if corpse {
            assert_eq!(area.st.units[1].target, Some(3), "{name} revival target");
        }
    }
}
