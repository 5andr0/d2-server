use super::*;
use crate::monster::live::combat;
use crate::path::{TargetRef, UnitKind};

const PLAYER: TargetRef = TargetRef { kind: UnitKind::Player, id: 0 };

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fire_tower_tracks_the_player_then_sets_the_swept_cast_point() {
    let mut area = installed().area(Fixture::new(CLASSIC, &[(372, (100, 100))], &[(92, 100)]));
    area.st.frame = 10;
    let tower = monster_ai(&mut area, 1);
    tower.ai.arg0 = 10; // The opening shot has already fired.
    tower.ai.arg2 = 2;
    let spread = tower.stats.aip(4, 0);

    // Without skill tables validation fails, but the sweep and target assignment precede it.
    think(&mut area, 1);
    assert_eq!(thinks(&area, 1), ["ThinkDesertTurret"]);
    assert_eq!(calls_of(&area, B::MonstersGetGfxOffsetTable2), [vec![23]]);
    assert_eq!(monster_ai(&mut area, 1).ai.arg2, 3);
    assert_eq!(area.st.units[1].path.dynamic.as_ref().unwrap().target_unit, Some(PLAYER));
    assert!(calls_of(&area, B::SetSP1).is_empty());

    // In octant 3 the next shot stays on slot 3, directly along negative X.
    area.st.combat.rules = Some(combat::tests::installed_combat_rules());
    combat::mon_skill::init_spawned_skills(&mut area.st);
    area.st.frame += 10;
    think(&mut area, 1);
    assert_eq!(calls_of(&area, B::SetSP1), [vec![ai_id(1) as i32, 100 - spread, 100]]);
    let path = area.st.units[1].path.dynamic.as_ref().unwrap();
    assert_eq!(path.target, [(100 - spread) as u16, 100]);
    assert_eq!(path.target_unit, None);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gargoyle_trap_snaps_both_headings_without_casting() {
    // Both gaps are at least six, so the trap faces the dominant axis but cannot fire.
    let mut area = installed().area(Fixture::new(CLASSIC, &[(273, (100, 100))], &[(92, 106)]));
    let path = area.st.units[1].path.dynamic.as_mut().unwrap();
    path.set_sp1(101, 102);
    path.set_direction(9);
    think(&mut area, 1);
    assert_eq!(thinks(&area, 1), ["ThinkGargoyleTrap"]);
    assert_eq!(calls_of(&area, B::GetDirectionToCoords), [vec![ai_id(1) as i32, 92, 100]]);
    assert!(calls_of(&area, B::GetSkillByIdAndOwner).is_empty());
    let path = area.st.units[1].path.dynamic.as_ref().unwrap();
    assert_eq!((path.direction, path.new_direction), (0x31, 0x31));
    assert_eq!(path.target_unit, Some(PLAYER));
    assert_eq!(path.target, [101, 102]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn vile_mother_aims_three_subtiles_toward_negative_x() {
    let mut area = installed().area(Fixture::new(CLASSIC, &[(298, (100, 100))], &[(92, 100)]));
    area.st.units[1].seed = Seed::from_words(0, 100); // First spawn roll is zero.
    think(&mut area, 1);
    assert_eq!(thinks(&area, 1), ["ThinkVileMother"]);
    assert_eq!(calls_of(&area, B::MonstersGetGfxOffsetTable2), [vec![23]]);
    assert_eq!(calls_of(&area, B::CheckCollisionBlockAllWidth), [vec![ROOM as i32, 97, 100, 2, 0x3C01]]);
    assert_eq!(monster_ai(&mut area, 1).ai.arg0, 1);
    assert_eq!(area.st.units[1].path.dynamic.as_ref().unwrap().target, [97, 100]);
}
