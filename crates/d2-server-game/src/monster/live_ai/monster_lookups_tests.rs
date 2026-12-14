use super::*;
use crate::monster::ai::AiParam;
use crate::monster::live::ai_view::SPAWN_BASE_CLASSES;
use crate::monster::{ai_act5, ai_boss};

#[test]
fn spawn_variant_uses_the_supplied_room_and_keeps_unmapped_classes() {
    let (mut area, _) = alignment_pair();
    let room = |level| LiveRoom {
        rect: RECT, near: vec![], seed: Seed::from_words(1, 666), town: false, los_draw: false, level, populated: false,
    };
    area.set_rooms([(0, room(112)), (1, room(124))]);
    area.merge_level_bases([((112, 453), 454), ((124, 453), 458)]);
    with_view(&mut area, 0, |v| {
        assert_eq!(v.call(B::GetMonsterBaseId, &[0, 453]), 454);
        assert_eq!(v.call(B::GetMonsterBaseId, &[1, 453]), 458);
        assert_eq!(v.call(B::GetMonsterBaseId, &[-1, 453]), 453);
        assert_eq!(v.call(B::GetMonsterBaseId, &[1, 96]), 96);
        assert_eq!(v.call(B::GetMonsterBaseId, &[1, -1]), -1);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn inviso_spawner_and_nihlathak_use_the_level_spawn_variants() {
    let data = installed();
    let mut area = data.area(Fixture { extra: &[99], ..Fixture::new(EXPANSION, &[(332, (100, 100))], &[(96, 100)]) });
    area.st.ai.rooms.get_mut(&ROOM).unwrap().level = 66;
    assert!(SPAWN_BASE_CLASSES.contains(&96));
    area.merge_level_bases([((66, 96), 99)]);
    let mut spawner = monster_ai(&mut area, 1).clone();
    spawner.id = ai_id(1);
    let p = AiParam { target: Some(ai_id(0)), distance: 4, engaged: false };
    with_view(&mut area, 1, |v| ai_act5::think("ThinkInvisoSpawner").unwrap()(v, &mut spawner, &p));
    assert_eq!(calls_of(&area, B::SpawnFindRandomPositionForMonster), [vec![ROOM as i32, 0, 99, 0]]);

    let mut area = data.area(Fixture::new(EXPANSION, &[(526, (100, 100))], &[(84, 100)]));
    area.st.ai.rooms.get_mut(&ROOM).unwrap().level = 124;
    assert!(SPAWN_BASE_CLASSES.contains(&453));
    area.merge_level_bases([((124, 453), 458)]);
    let mut boss = monster_ai(&mut area, 1).clone();
    boss.id = ai_id(1);
    boss.seed = Seed::from_words(0, 100); // Pass the minion buff roll with no minions nearby.
    let p = AiParam { target: Some(ai_id(0)), distance: 16, engaged: false };
    with_view(&mut area, 1, |v| ai_boss::think("ThinkNihlathak").unwrap()(v, &mut boss, &p));
    assert_eq!(calls_of(&area, B::GetMonsterBaseId), [vec![ROOM as i32, 453]]);
    assert_eq!(boss.ai.generic_spawner, 458);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nihlathak_first_summon_uses_the_class_chosen_during_the_cast() {
    use crate::monster::live::combat::{mon_skill, tests::installed_combat_rules};

    let data = installed();
    let mut area = data.area(Fixture { extra: &[458], ..Fixture::new(EXPANSION, &[(526, (100, 100))], &[(84, 100)]) });
    // Use the same room index for the AI lookup and the skill's collision search.
    let room = LiveRoom { level: 124, near: vec![0], ..area.st.ai.rooms[&ROOM].clone() };
    area.replace_rooms([(0, room)]);
    for unit in &mut area.st.units {
        unit.room = Some(0);
    }
    area.merge_level_bases([((124, 453), 458)]);
    area.st.combat.rules = Some(installed_combat_rules());
    mon_skill::init_spawned_skills(&mut area.st);

    let mut boss = monster_ai(&mut area, 1).clone();
    boss.id = ai_id(1);
    boss.seed = Seed::from_words(0, 100);
    let p = AiParam { target: Some(ai_id(0)), distance: 16, engaged: false };
    with_view(&mut area, 1, |v| ai_boss::think("ThinkNihlathak").unwrap()(v, &mut boss, &p));
    assert_eq!(area.st.combat.current_skill.get(&1), Some(&302));
    assert_eq!(area.st.combat.sorc.params[&(1, 302)], [458, 100]);
    area.with_ctx(|ctx| ctx.mon_process_skill_cast(1));
    assert_eq!(area.st.units.len(), 3);
    assert_eq!(area.st.units[2].class_id, 458);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn upgrade_index_follows_noncontiguous_links_and_defaults_to_zero() {
    let mut area = installed().area(Fixture::new(EXPANSION, &[(298, (100, 100))], &[(92, 100)]));
    with_view(&mut area, 1, |v| {
        let count = v.monstats_count();
        for (class, index) in [(-1, 0), (298, 0), (299, 1), (300, 2), (675, 3), (676, 4), (count, 0)] {
            assert_eq!(v.call(B::MonsterTablesGetUpgradeDataByMonStatsId, &[class]), index);
        }
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn vile_mother_counts_only_children_at_her_chain_index() {
    let data = installed();
    for (child, casts) in [(677, 0), (301, 1)] {
        let mut monsters = vec![(675, (100, 100))];
        monsters.extend((0..5).map(|i| (child, (110, 90 + 4 * i))));
        let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(92, 100)]));
        area.st.units[1].seed = Seed::from_words(0, 100);
        think(&mut area, 1);
        assert_eq!(calls_of(&area, B::MonsterTablesGetUpgradeDataByMonStatsId), [vec![675]]);
        assert_eq!(monster_ai(&mut area, 1).ai.arg0, casts);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn baal_throne_passes_the_superunique_preset_to_the_wave_skill() {
    let data = installed();
    let mut area = data.area(Fixture::new(EXPANSION, &[(543, (100, 100))], &[(125, 125)]));
    area.set_super_uniques(&data.superuniques);
    let monsters = i32::from_le_bytes(data.monstats[..4].try_into().unwrap());
    let uniques = i32::from_le_bytes(data.superuniques[..4].try_into().unwrap());
    let row = data.superuniques[4..].chunks_exact(0x34)
        .position(|r| i32::from_le_bytes(r[8..12].try_into().unwrap()) == 65).unwrap() as i32;
    let ai = &mut monster_ai(&mut area, 1).ai;
    ai.arg0 = 4;
    ai.arg1 = 1;
    think(&mut area, 1);
    assert_eq!(calls_of(&area, B::MonsterTablesMapSuperUniqueId), [vec![2, row]]);
    assert_eq!(area.st.combat.monskill.param1.get(&(1, 286)), Some(&(monsters + row)));
    with_view(&mut area, 1, |v| {
        assert_eq!(v.call(B::MonsterTablesMapSuperUniqueId, &[0, 7]), monsters + uniques + 7);
        assert_eq!(v.call(B::MonsterTablesMapSuperUniqueId, &[1, 7]), 7);
        assert_eq!(v.call(B::MonsterTablesMapSuperUniqueId, &[2, -1]), monsters - 1);
    });
}
