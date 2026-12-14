use super::*;
use crate::{data_source::DataRoot, preset_resources::act45::COLOSSAL_SUMMIT, world::host};

fn installed_summit(check: impl Fn(&mut World<'_>, &mut Area, &mut Game)) {
    let paths = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(std::env::var_os)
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
        for room in 0..world.rooms.len() {
            if world.rooms[room].level == COLOSSAL_SUMMIT {
                world.init_room_ex(area.map_mut(), room).unwrap();
            }
        }
        world.init_new_rooms(area.map_mut()).unwrap();
        world.push_rooms(&mut area);
        check(&mut world, &mut area, &mut game);
    }
}

fn statues(world: &World<'_>) -> [u32; 3] {
    world.population.colossal.statues.map(Option::unwrap)
}

fn check_statue(world: &World<'_>, area: &Area, id: u32, mode: u8, solid: bool) {
    let statue = world.object(id).unwrap();
    assert_eq!((statue.mode, statue.targetable, statue.stamp.is_some()), (mode, mode == 0, solid));
    let [x, y] = statue.position;
    for dx in -1..=1 {
        for dy in -1..=1 {
            let mask = area.map().cell(Some(statue.room), x + dx, y + dy).unwrap();
            assert_eq!(mask & 0x400 != 0, solid);
        }
    }
}

fn reload(world: &mut World<'_>, area: &mut Area, room: usize) {
    world.save_or_free_objects(area.map_mut(), room, world.frame).unwrap();
    world.remove_room_from_act(area.map_mut(), room, world.frame);
    world.init_room_ex(area.map_mut(), room).unwrap();
    world.init_new_rooms(area.map_mut()).unwrap();
    world.push_rooms(area);
}

#[test]
fn native_colossal_wakes_link_in_order_and_spent_statues_reload_without_collision() {
    installed_summit(|world, area, game| {
        let altar = world.population.colossal.altar.unwrap();
        let ids = statues(world);
        operate_and_drain(world, area, game, altar);
        assert_eq!(world.object(altar).unwrap().mode, 1);
        assert!(!world.object(altar).unwrap().targetable);
        for id in ids {
            check_statue(world, area, id, 3, true);
        }
        step_object_events(world, area, game, 29);
        assert_eq!(world.object(altar).unwrap().mode, 1);
        step_object_events(world, area, game, 1);
        assert_eq!(world.object(altar).unwrap().mode, 2);
        operate_and_drain(world, area, game, altar);
        step_object_events(world, area, game, 1);
        assert_eq!(world.population.colossal.modes, [3; 3]);
        host::flush_object_updates(world, game);
        let first = game.object_updates.len();
        area.st.init_mark = area.st.units.len();
        step_object_events(world, area, game, 1);
        host::flush_object_updates(world, game);
        for (index, id) in ids.into_iter().enumerate() {
            check_statue(world, area, id, 4, false);
            let [x, y] = world.object(id).unwrap().position;
            let class = 745 + index as i32;
            let unit = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == class).unwrap();
            assert_eq!(unit.pos, (x, y));
            assert!(!area.st.combat.monskill.boss_no.contains_key(&unit.id));
            assert_eq!(game.object_updates[first + index].object_guid, Some(id));
            assert_eq!(area.st.link_marks[&(unit.id as usize)].1, first + index);
        }
        assert!(!area.quests().unwrap().quest(int::RITE).sp.a5q5.fight_started);
        // Remove the released units before retiring the room.
        for index in area.st.init_mark..area.st.units.len() {
            area.free_server_unit(area.st.units[index].id);
        }
        let room = world.object(ids[0]).unwrap().room;
        reload(world, area, room);
        let restored = statues(world);
        assert_ne!(ids[0], restored[0]);
        check_statue(world, area, restored[0], 4, false);
        let altar = world.population.colossal.altar.unwrap();
        assert_eq!(world.object(altar).unwrap().mode, 2);
        world.reset_colossal_objects(area, game);
        assert!(world.object(altar).unwrap().targetable);
        for id in restored {
            check_statue(world, area, id, 0, false);
        }
        reload(world, area, room);
        check_statue(world, area, statues(world)[0], 0, true);
        let altar = world.population.colossal.altar.unwrap();
        operate_and_drain(world, area, game, altar);
        assert_eq!(world.population.colossal.modes, [3; 3]);
        step_object_events(world, area, game, 31);
        reload(world, area, room);
        check_statue(world, area, statues(world)[0], 3, true);
        step_object_events(world, area, game, 1);
        assert_eq!(world.population.colossal.modes, [4; 3]);
    });
}

#[test]
fn native_colossal_only_last_ancient_drops_in_all_six_orders() {
    // Each order gets a fresh fight and unique-item history. The treasure tests
    // exercise both picks of each class separately, so leave the live seeds alone.
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        installed_summit(|world, area, game| check_kill_order(world, area, game, order));
    }
}

fn check_kill_order(world: &mut World<'_>, area: &mut Area, game: &mut Game, order: [usize; 3]) {
    use crate::item::drop::quality;
    use crate::monster::ai::mode;
    use crate::monster::live::combat::summon::{montype, uflag};

    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    let altar = world.population.colossal.altar.unwrap();
    let object = world.object(altar).unwrap();
    move_player(area, game, player, object.room, object.position);
    operate_and_drain(world, area, game, altar);
    step_object_events(world, area, game, 32);
    assert_eq!(world.population.colossal.modes, [4; 3]);
    let ancients = [745, 746, 747].map(|class| {
        area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == class).unwrap().id
    });
    assert_eq!(area.st.colossal.living, ancients);
    assert!(area.st.colossal.spirits.is_empty());
    assert!(!area.st.colossal.survivor);
    for id in ancients {
        assert_eq!(area.st.units[id as usize].stat(stat::LEVEL), 110);
        assert!(area.st.combat.summon.has_flag(id, uflag::NOTC));
        assert!(!area.st.combat.summon.has_flag(id, uflag::NOXP));
        assert_eq!(area.monster_type_flags(id) & (montype::SUPERUNIQUE | montype::CHAMPION | montype::UNIQUE), 0);
    }

    let [first, second, last] = order;
    let mut living = ancients.to_vec();
    let mut summoned = [0; 3];
    let mut spirits = Vec::new();
    for index in [first, second] {
        let victim = ancients[index];
        let before = area.st.units.len();
        area.with_ctx(|ctx| ctx.kill_monster_by(victim, Some(player), false));
        assert!(matches!(area.st.units[victim as usize].mode, mode::DEATH | mode::DEAD));
        assert!(area.st.loot.as_ref().unwrap().items.is_empty(), "early drop in {order:?} from {index}");
        living.retain(|&id| id != victim);
        let fight = &area.st.colossal;
        assert_eq!(fight.living, living);
        assert_eq!(fight.survivor, living.len() == 1);
        for &id in &living {
            assert_eq!(area.st.combat.summon.has_flag(id, uflag::NOTC), living.len() != 1);
        }
        summoned[index] = 5;
        assert_eq!(fight.summoned, summoned);
        let burst = &area.st.units[before..];
        assert_eq!(burst.len(), 5, "burst in {order:?} from {index}");
        for spirit in burst {
            assert_eq!((spirit.kind, spirit.class_id, spirit.mode), (UNIT_MONSTER, 748 + index as i32, mode::NEUTRAL));
            assert!(area.st.combat.summon.has_flag(spirit.id, uflag::NOXP));
            assert!(area.st.combat.summon.has_flag(spirit.id, uflag::NOTC));
            spirits.push(spirit.id);
        }
        assert_eq!(fight.spirits, spirits);
    }

    // Kill one spirit with player credit, leaving the rest for the final death.
    let experience = area.st.units[player as usize].stat(stat::EXPERIENCE);
    area.with_ctx(|ctx| ctx.kill_monster_by(spirits[0], Some(player), false));
    assert!(matches!(area.st.units[spirits[0] as usize].mode, mode::DEATH | mode::DEAD));
    assert_eq!(area.st.units[player as usize].stat(stat::EXPERIENCE), experience);
    assert!(area.st.loot.as_ref().unwrap().items.is_empty());

    area.with_ctx(|ctx| ctx.kill_monster_by(ancients[last], Some(player), false));
    assert!(area.st.colossal.living.is_empty());
    assert!(area.st.colossal.spirits.is_empty());
    for id in spirits {
        assert!(matches!(area.st.units[id as usize].mode, mode::DEATH | mode::DEAD));
    }
    let drops = &area.st.loot.as_ref().unwrap().items;
    assert_eq!(drops.len(), 1, "final drop in {order:?}");
    let item = &drops[0].item;
    assert_eq!((item.mode, item.code.to_le_bytes()), (item_mode::GROUND, *b"cjw "));
    assert_eq!((item.quality, item.item_level), (quality::UNIQUE, 110));
    let pair = [[420, 423], [425, 421], [424, 422]][last];
    assert!(pair.contains(&item.file_index), "unexpected unique {} in {order:?}", item.file_index);
    assert_eq!(world.object(altar).unwrap().mode, 2);
    assert_eq!(world.population.colossal.modes, [4; 3]);
    assert!(!area.quests().unwrap().quest(int::RITE).sp.a5q5.fight_started);
}

#[test]
fn native_colossal_partial_activation_and_failed_wake_retry() {
    installed_summit(|world, area, game| {
        let altar = world.population.colossal.altar.unwrap();
        let [first, second, third] = statues(world);
        let missing = world.object(second).unwrap().clone();
        world.free_object(area.map_mut(), second);
        operate_and_drain(world, area, game, altar);
        assert_eq!(world.object(altar).unwrap().mode, 0);
        assert!(world.object(altar).unwrap().targetable);
        check_statue(world, area, first, 3, true);
        check_statue(world, area, third, 0, true);
        step_object_events(world, area, game, 1);
        let second = world.create_object(area.map_mut(), missing.class, missing.position, missing.room, 0).unwrap();
        operate_and_drain(world, area, game, altar);
        step_object_events(world, area, game, 31);
        check_statue(world, area, first, 4, false);
        check_statue(world, area, second, 3, true);
        // Force an out-of-room probe. A blocked cell alone is valid for these monsters.
        world.object_mut(second).unwrap().position = [0, 0];
        step_object_events(world, area, game, 1);
        world.object_mut(second).unwrap().position = missing.position;
        check_statue(world, area, second, 3, true);
        check_statue(world, area, third, 4, false);
        assert_eq!(area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == 745).count(), 1);
        assert!(world.object_events.iter().any(|e| e.guid == second && e.kind == slot::QUEST_ACTIVATION && e.at == world.frame + 10));
        step_object_events(world, area, game, 9);
        check_statue(world, area, second, 3, true);
        step_object_events(world, area, game, 1);
        check_statue(world, area, second, 4, false);
        let ancient = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 746).unwrap();
        assert_eq!([ancient.pos.0, ancient.pos.1], missing.position);
    });
}
