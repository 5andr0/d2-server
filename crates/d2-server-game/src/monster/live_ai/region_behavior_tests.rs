use super::*;
use crate::monster::ai_act1::region_behavior_type;

#[test]
fn trap_behavior_is_rolled_once_per_level_and_never_rolled_in_act_one() {
    let (mut area, mut first) = alignment_pair();
    let mut second = monster_ai(&mut area, 1).clone();
    second.id = ai_id(1);
    first.seed = Seed::from_words(0, 1);
    second.seed = Seed::from_words(0, 2);
    let room = |level| LiveRoom {
        rect: RECT, near: vec![0], seed: Seed::initial_default(), town: false,
        los_draw: false, level, populated: true,
    };
    let choose = |area: &mut Area, unit, m: &mut AiMonster| with_view(area, unit, |v| region_behavior_type(v, m));
    area.set_rooms([(0, room(39))]);
    assert_eq!(choose(&mut area, 0, &mut first), 0);
    assert_eq!(first.seed.words(), (0, 1));

    area.set_rooms([(0, room(40))]);
    assert_eq!(choose(&mut area, 0, &mut first), 1);
    assert_eq!(first.seed.words(), (1, 0));
    // Another room on the same level shares the variant, even after a room refresh.
    area.st.units[1].room = Some(2);
    area.set_rooms([(2, room(40))]);
    assert_eq!(choose(&mut area, 1, &mut second), 1);
    assert_eq!(second.seed.words(), (0, 2));
    area.set_rooms([(2, room(41))]);
    assert_eq!(choose(&mut area, 1, &mut second), 2);
    assert_eq!(second.seed.words(), (2, 0));
    assert_eq!(choose(&mut area, 0, &mut first), 1);
    assert_eq!(first.seed.words(), (1, 0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn arrow_traps_share_the_level_cast_choice_across_both_axes() {
    let data = installed();
    let monsters = [(327, (100, 110)), (328, (110, 100))];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(100, 100)]));
    area.st.ai.rooms.get_mut(&ROOM).unwrap().level = 66;
    area.st.frame = 10;
    area.st.units[1].seed = Seed::from_words(0, 1);
    area.st.units[2].seed = Seed::from_words(0, 2);
    think(&mut area, 1);
    think(&mut area, 2);
    assert_eq!(thinks(&area, 1), ["ThinkTrapRightArrow"]);
    assert_eq!(thinks(&area, 2), ["ThinkTrapLeftArrow"]);
    for id in [1, 2] {
        let ai = &monster_ai(&mut area, id).ai;
        assert_eq!((ai.arg0, ai.arg2), (40, 210));
    }
    assert_eq!(area.st.units[1].seed.words(), (1, 0));
    assert_eq!(area.st.units[2].seed.words(), (0, 2));
}
