use super::*;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn throw_suppresses_axe_mastery_even_without_throwing_mastery() {
    let installed = shared();
    let axe = profile(installed, b"tax");
    let axe_type = installed.rules.skills[128].passiveitype; // Axe Mastery
    let thrown_type = installed.rules.skills[135].passiveitype; // Throwing Mastery
    assert!(axe.throwable && axe.is_a(axe_type) && axe.is_a(thrown_type));

    let mut area = area_with_zombie();
    area.st.combat.rules = Some(installed.rules.clone());
    let bonuses = |area: &mut Area, skill_id| {
        area.st.combat.current_skill.insert(0, skill_id);
        area.with_ctx(|ctx| [0, 1, 2].map(|kind| ctx.item_bonus(0, &axe, kind)))
    };

    // To-hit, damage and critical chance all follow the current skill on the same axe.
    for (stat, value) in [(342, 84), (343, 63), (344, 21)] {
        area.st.units[0].set_combat(layer(axe_type, stat), value);
    }
    assert_eq!(bonuses(&mut area, skill::ATTACK), [84, 63, 21]);
    assert_eq!(bonuses(&mut area, skill::THROW), [0, 0, 0]);

    for (stat, value) in [(345, 31), (346, 24), (347, 7)] {
        area.st.units[0].set_combat(layer(thrown_type, stat), value);
    }
    assert_eq!(bonuses(&mut area, skill::THROW), [31, 24, 7]);
    assert_eq!(bonuses(&mut area, skill::ATTACK), [84, 63, 21]);
}
