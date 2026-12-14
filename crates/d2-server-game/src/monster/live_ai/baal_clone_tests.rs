use super::*;
use crate::monster::ai::UNIT_MONSTER;

const BAAL: UnitId = 0;
const CLONE: UnitId = 1;
const BAAL_GUID: u32 = 0x1234;

fn baal_area() -> Area {
    let mut baal = crate::monster::live_tests::fixture_rules();
    baal.class.id = 544;
    baal.class.base_id = 544;
    baal.ai.base_id = 544;
    baal.ai.ai = 135;
    let mut clone = baal.clone();
    clone.class.id = 570;
    clone.ai.ai = 140;
    let spawn = SpawnSpec { guid: BAAL_GUID, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    Area::with_classes(baal, vec![clone], &Game::default(), &[], &[spawn], MonsterRegion::default())
}

#[test]
fn action_15_prepends_the_clone_and_preserves_the_active_decision() {
    let mut area = baal_area();
    area.st.combat.summon.minions.insert(BAAL, vec![99]);
    let mut m = monster_ai(&mut area, BAAL).clone();
    m.id = ai_id(BAAL);
    // The working record can already differ from the copy in the area.
    m.ai.flags = 0x10010;
    m.ai.arg1 = 1;
    m.ai.arg2 = 42;
    with_view(&mut area, BAAL, |v| crate::monster::ai_baal::execute_action(v, &mut m, None, 15, None));

    assert_eq!((m.ai.flags, m.ai.arg1, m.ai.arg2), (0x10011, 2, 42));
    assert_eq!((m.ai.owner_ex_type, m.ai.owner_ex_guid), (UNIT_MONSTER, BAAL_GUID));
    let clone = &area.st.units[CLONE as usize];
    assert_eq!(clone.class_id, 570);
    assert_eq!(area.st.combat.summon.minions[&BAAL], [clone.guid, 99]);
    let calls: Vec<_> = area.st.ai.calls.iter()
        .filter(|(b, _)| matches!(b, B::AssignMinionOwner | B::AddMinionToList))
        .cloned()
        .collect();
    let (boss, minion) = (ai_id(BAAL) as i32, ai_id(CLONE) as i32);
    assert_eq!(
        calls,
        [
            (B::AssignMinionOwner, vec![boss, BAAL_GUID as i32, 1, 1, 0]),
            (B::AddMinionToList, vec![boss, minion]),
            (B::AssignMinionOwner, vec![minion, BAAL_GUID as i32, 1, 1, 0]),
        ]
    );
}

#[test]
fn baal_and_clone_keep_baal_as_ai_owner_after_think_writeback() {
    let mut area = baal_area();
    monster_ai(&mut area, BAAL).ai.arg0 = 15;
    think(&mut area, BAAL);
    assert_eq!(thinks(&area, BAAL), ["ThinkBaalCrab"]);
    for unit in [BAAL, CLONE] {
        let ai = &monster_ai(&mut area, unit).ai;
        assert_eq!((ai.owner_ex_type, ai.owner_ex_guid, ai.flags & 3), (UNIT_MONSTER, BAAL_GUID, 1));
        assert_eq!(area.with_ctx(|ctx| ctx.ai_owner(unit)), Some(BAAL));
    }
    // The separate stored owners point at each other.
    with_view(&mut area, BAAL, |v| {
        assert_eq!(v.unit_owner(ai_id(BAAL)), Some(ai_id(CLONE)));
        assert_eq!(v.unit_owner(ai_id(CLONE)), Some(ai_id(BAAL)));
    });
    assert_eq!(monster_ai(&mut area, BAAL).ai.arg1, 1);
    assert_eq!(area.st.combat.summon.minions[&BAAL], [area.st.units[CLONE as usize].guid]);
}
