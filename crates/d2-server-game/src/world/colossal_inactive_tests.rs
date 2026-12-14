use super::*;
use crate::{
    data_source::DataRoot, monster::live::combat::summon::uflag, preset_resources::act45::COLOSSAL_SUMMIT,
    unit_guids::UnitGuids,
};

fn enter(world: &mut World<'_>, area: &mut Area, game: &Game) {
    for room in 0..world.rooms.len() {
        if world.rooms[room].level == COLOSSAL_SUMMIT {
            world.init_room_ex(area.map_mut(), room).unwrap();
        }
    }
    let spawns = world.init_new_rooms(area.map_mut()).unwrap();
    world.push_rooms(area);
    for class in spawns.iter().filter_map(|s| s.class) {
        if let Some(rules) = world.rules_for_new_class(class).unwrap() {
            area.add_class_if_missing(rules);
        }
    }
    let records = std::mem::take(&mut world.restored);
    area.add_spawns_with_restores(game, &spawns, 1, &records);
    area.apply_monster_traits(&std::mem::take(&mut world.spawn_traits));
    area.attach_level_quests(&spawns, |room| Some(world.rooms[room as usize].level));
    for record in &records {
        area.restore_monster(record, &|_| false);
    }
}

fn retire(world: &mut World<'_>, area: &mut Area, first: u32) {
    for sample in first..first + 11 {
        world.cleanup_idle_rooms(area, sample * 12).unwrap();
    }
    assert!(!area.st.units.iter().any(|unit| unit.kind == UNIT_MONSTER && (745..=750).contains(&unit.class_id)));
    assert!(world.population.inactive.iter().flatten().any(|spawn| spawn.class == 747));
}

#[test]
fn native_colossal_retirement_rebinds_participants_and_join_discards_pending_restores() {
    let paths = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter().filter_map(std::env::var_os)
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| !path.as_os_str().is_empty())
        .collect::<Vec<_>>();
    if paths.is_empty() {
        eprintln!("skipped: no native D2R extraction or installation configured");
    }
    for path in paths {
        let root = DataRoot::native_d2r(path);
        root.share_reads();
        let mut data = root.open(true).unwrap();
        let (source, stage) = WorldSource::generate_act5_for_difficulty(&mut data, 1, 2).unwrap();
        let mut world = World::new(&source, stage, start(), crate::live_handoff::LiveGame { difficulty: 2, ..GAME }).unwrap();
        let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 90, true, 2);
        area.st.combat.rules = Some((*world.combat).clone());
        area.map_mut().room_acts = vec![4; world.rooms.len()];
        game.clients[0].act = Some(4);
        // Make GUIDs distinct from both the original and the restored area indices.
        let guids = UnitGuids::starting_at(|_| 1000);
        world.population.shared_guids = Some(guids.clone());
        area.st.combat.unit_guids = Some(guids);
        enter(&mut world, &mut area, &game);
        let altar = world.population.colossal.altar.unwrap();
        operate_and_drain(&mut world, &mut area, &mut game, altar);
        step_object_events(&mut world, &mut area, &mut game, 32);
        let original = area.st.colossal.ancients.map(Option::unwrap);
        let bosses = original.map(|id| area.monster_guid(id));
        area.with_ctx(|ctx| ctx.kill_monster_by(original[0], None, false));
        let spirits: Vec<_> = area.st.colossal.spirits.iter().map(|&id| area.monster_guid(id)).collect();
        assert!(!spirits.is_empty());
        let summoned = area.st.colossal.summoned;
        area.st.colossal.heal[2] = 1;
        area.st.units[original[2] as usize].set(210, 2);
        area.st.units[original[2] as usize].set(211, 1);

        retire(&mut world, &mut area, 1);
        assert!(world.population.inactive.iter().flatten().any(|spawn| spawn.guid as u32 == bosses[0] && spawn.dead));
        enter(&mut world, &mut area, &game);
        let returned = area.st.colossal.ancients.map(Option::unwrap);
        assert!(returned.iter().all(|id| !original.contains(id)));
        assert_eq!(returned.map(|id| area.monster_guid(id)), bosses);
        assert!(area.st.units[returned[0] as usize].dead());
        assert_eq!(area.st.colossal.living, returned[1..]);
        assert_eq!(area.st.colossal.heal, [0, 0, 1]);
        assert_eq!(area.st.colossal.summoned, summoned);
        let korlic = &area.st.units[returned[2] as usize];
        assert_eq!((korlic.stat(210), korlic.stat(211)), (2, 1));
        assert_eq!(area.st.colossal.spirits.len(), spirits.len());
        for (&id, guid) in area.st.colossal.spirits.iter().zip(spirits) {
            assert_eq!(area.monster_guid(id), guid);
            assert_eq!(area.st.units[id as usize].kind, UNIT_MONSTER);
            assert!(area.st.combat.summon.has_flag(id, uflag::NOXP));
            assert!(area.st.combat.summon.has_flag(id, uflag::NOTC));
        }

        area.with_ctx(|ctx| ctx.kill_monster_by(returned[1], None, false));
        assert_eq!(area.st.colossal.living, [returned[2]]);
        assert!(!area.st.combat.summon.has_flag(returned[2], uflag::NOTC));
        retire(&mut world, &mut area, 12);
        assert!(area.with_ctx(|ctx| ctx.reset_colossal_fight()));
        world.reset_colossal_objects(&mut area, &mut game);
        assert!(!world.population.inactive.iter().flatten().any(|spawn| (745..=750).contains(&spawn.class)));
        enter(&mut world, &mut area, &game);
        assert!(!area.st.units.iter().any(|unit| unit.kind == UNIT_MONSTER && (745..=750).contains(&unit.class_id)));
        assert!(area.st.colossal.living.is_empty());
        assert!(area.st.colossal.spirits.is_empty());
        assert_eq!(world.population.colossal.modes, [0; 3]);
        assert!(world.object(world.population.colossal.altar.unwrap()).unwrap().targetable);
    }
}
