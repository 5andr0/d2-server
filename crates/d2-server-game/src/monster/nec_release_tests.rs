use super::*;

const MANA: i32 = 500 << 8;
const SUMMONS: [(i32, i32); 4] = [(75, 289), (78, 344), (85, 290), (94, 292)];

fn start_summon(skill: i32) -> Area {
    let (mut area, _) = nec_area(200, &[]);
    let row = &shared().rules.skills[skill as usize];
    assert_eq!(row.srvdofunc, if skill == 78 { 60 } else { 56 });
    assert!(row.srvmissile[0] < 0);
    area.st.units[NECRO as usize].set(cstat::MANA, MANA);
    area.st.combat.sorc.cursor.insert(NECRO, (100, 106));
    assert!(area.with_ctx(|ctx| ctx.srv_start_skill(NECRO, skill)));
    assert_eq!(area.st.units[NECRO as usize].stat(cstat::MANA), MANA);
    area
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn failed_golem_and_bone_wall_placement_skip_release_cost() {
    for (skill, class) in SUMMONS {
        let mut area = start_summon(skill);
        // Keep a valid point but lose the room needed to place the summon at release.
        area.st.units[NECRO as usize].room = None;
        area.with_ctx(|ctx| ctx.spawn_missile_function_at(NECRO, skill, 1));
        // Bone Wall checks its target room before marking the do-func complete; golems mark first.
        assert_eq!(area.st.combat.do_done.contains(&NECRO), skill != 78, "skill {skill}");
        assert_eq!(spawns_of(&area, class), 0, "skill {skill}");
        assert_eq!(area.st.units[NECRO as usize].stat(cstat::MANA), MANA, "skill {skill}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn bone_wall_without_a_cast_point_skips_release_cost() {
    let mut area = start_summon(78);
    area.st.combat.sorc.cursor.remove(&NECRO);
    area.with_ctx(|ctx| ctx.spawn_missile_function_at(NECRO, 78, 1));
    assert_eq!(spawns_of(&area, 344), 0);
    assert_eq!(area.st.units[NECRO as usize].stat(cstat::MANA), MANA);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn successful_golem_and_bone_wall_release_pay_once() {
    for (skill, class) in SUMMONS {
        let mut area = start_summon(skill);
        let row = &shared().rules.skills[skill as usize];
        let cost = skills::mana_cost(row, 1).max(i32::from(row.minmana) << 8);
        assert!(cost > 0);
        area.with_ctx(|ctx| ctx.spawn_missile_function_at(NECRO, skill, 1));
        assert_eq!(spawns_of(&area, class), 1, "skill {skill}");
        assert_eq!(area.st.units[NECRO as usize].stat(cstat::MANA), MANA - cost, "skill {skill}");
    }
}
