use super::*;
use crate::monster::live_tests::{fixture_rules, kill_award_area};
use combat::summon::PetCast;

fn spawn(guid: u32, x: i32, y: i32) -> SpawnSpec {
    SpawnSpec { guid, x, y, seed: (101, 666), room: 0, class: None, creation_level: None }
}

fn assert_idle_target(unit: &Unit, at: [u16; 2]) {
    let path = unit.path.dynamic.as_deref().unwrap();
    assert_eq!(unit.mode, mode::NEUTRAL);
    assert_eq!(path.subtile(), at);
    assert_eq!(path.target, at);
    assert_eq!(path.target_unit, None);
    assert_eq!(path.saved_target, [0, 0]);
    assert_eq!(path.prev_target, [0, 0]);
    assert_eq!(path.points, 0);
}

#[test]
fn neutral_placement_targets_each_spawn_without_starting_movement() {
    let game = Game::default();
    let area = Area::new(fixture_rules(), &game, &[], &[spawn(1, 311, 528), spawn(2, 323, 519)]);
    assert_idle_target(&area.st.units[0], [311, 528]);
    assert_idle_target(&area.st.units[1], [323, 519]);
}

#[test]
fn ghost_population_restores_presence_without_changing_movement() {
    use crate::path::COLLIDE_UNIT_RELATED;

    let mut rules = fixture_rules();
    rules.class.base_id = 0x26;
    let mut area = Area::new(rules, &Game::default(), &[], &[spawn(1, 100, 100)]);
    area.apply_monster_traits(&[MonsterTraits { guid: 1, mode: Some(mode::NEUTRAL as i32), ..Default::default() }]);
    let path = area.st.units[0].path.dynamic.as_ref().unwrap();
    assert_eq!(path.move_test_mask, 0x804);
    assert_eq!(path.collision_pattern, PATTERN_SMALL_UNIT);
    assert_ne!(area.st.map.cell_at(100, 100).unwrap() & COLLIDE_UNIT_RELATED, 0);
}

#[test]
fn occupied_room_wake_respects_the_final_spawn_mode() {
    let game = Game { frame: 37, clients: vec![Client { room: Some(0), ..Default::default() }], ..Default::default() };
    // A regular Skill1 spawn finishes its animation before thinking. A Gloam can
    // think during that animation, in placement order with its neutral neighbor.
    for (base, wakes) in [(5, false), (118, true)] {
        let mut rules = fixture_rules();
        rules.class.base_id = base;
        // Classic Skill1 uses the walk speed normally cached when the class is loaded.
        rules.class.walk_anim_speed = rules.monster_anims[mode::WALK as usize].speed;
        rules.monster_anims[mode::SKILL1 as usize] = rules.monster_anims[mode::NEUTRAL as usize].clone();
        let mut area = Area::new(rules, &game, &[], &[]);
        area.add_spawns(&game, &[spawn(1, 24, 24), spawn(2, 28, 24)], 1);
        area.apply_monster_traits(&[
            MonsterTraits { guid: 1, mode: Some(mode::SKILL1 as i32), ..Default::default() },
            MonsterTraits { guid: 2, mode: Some(mode::NEUTRAL as i32), ..Default::default() },
        ]);
        assert_eq!(area.st.units[0].mode, mode::SKILL1);
        let due = game.frame as i32 + 2;
        assert!(area.timers.pending_frame(TimerFamily::Monster, &0, EVENT_END_ANIM) > due);
        let decisions: Vec<_> = area.timers.pending_delayed(TimerFamily::Monster)
            .filter_map(|(frame, timer)| (timer.kind == EVENT_AI_THINK).then_some((frame, timer.unit)))
            .collect();
        assert_eq!(decisions, if wakes { vec![(due, 0), (due, 1)] } else { vec![(due, 1)] });
    }
}

#[test]
fn late_population_preserves_existing_targets() {
    for occupied in [false, true] {
        let mut game = Game::default();
        let mut area = Area::new(fixture_rules(), &game, &[], &[spawn(1, 100, 100)]);
        area.st.units[0].path.dynamic.as_mut().unwrap().set_sp1(105, 107);
        if occupied {
            game.clients.push(Client { adjacent_rooms: vec![0], ..Client::default() });
        }
        area.add_spawns(&game, &[spawn(2, 114, 109)], 1);
        area.apply_monster_traits(&[MonsterTraits { guid: 2, mode: Some(mode::NEUTRAL as i32), ..Default::default() }]);
        assert_idle_target(&area.st.units[1], [114, 109]);
        assert_eq!(area.st.units[0].path.dynamic.as_ref().unwrap().target, [105, 107]);
    }
}

fn fresh_hire() -> (Area, UnitId) {
    use combat::{merc_load::PETTYPE_HIREABLE, npc_merc::Hire, summon::PetList};

    let mut area = kill_award_area();
    let mut lists = vec![PetList::default(); PETTYPE_HIREABLE + 1];
    lists[PETTYPE_HIREABLE].max = 1;
    area.st.combat.summon.pets.insert(0, lists);
    let hire = Hire {
        class_id: area.st.rules.class.id, hireling_id: 1, name_id: 1, seed: 1, level: 1, experience: 0, skills_count: 0,
    };
    area.finish_merc_hire(0, &hire, 42, (17, 666), ((109, 112), 0)).unwrap();
    let id = area.with_ctx(|ctx| ctx.hireling_of(0, false)).unwrap();
    (area, id)
}

#[test]
fn hire_between_frames_keeps_the_placement_think_and_sends_one_initial_state_list() {
    let (mut area, id) = fresh_hire();
    let mut game = Game::default();
    game.clients.push(Client { connection_state: STATE_IN_GAME, room: Some(0), ..Client::default() });
    let due = area.st.frame + 2;
    area.st.frame += 1;
    game.frame = area.st.frame;
    area.st.init_mark = area.st.units.len();
    area.reveal_rooms(&mut game);
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &id, EVENT_AI_THINK), due as i32);

    let packets = area.monster_update(&game, 0, id as usize, Some(0));
    assert_eq!(packets.iter().filter(|p| p[0] == 0xAC).count(), 1);
    assert_eq!(packets.iter().filter(|p| p[0] == 0xAA).count(), 1);
    assert!(!packets.iter().any(|p| p[0] == 0xA8));
    area.clear_update_data();
    assert!(area.monster_update(&game, 0, id as usize, Some(0)).is_empty());
}

#[test]
fn newly_hired_and_restored_monsters_target_their_current_placement() {
    let (mut area, id) = fresh_hire();
    assert_idle_target(&area.st.units[id as usize], [109, 112]);

    let rules = inactive::SaveRules { save_monsters: true, restore: 2 };
    let mut record = area.save_or_free_monster(id, &rules, &mut || 0).unwrap();
    assert!(record.deleted);
    record.pos = (115, 117);
    area.st.units[id as usize].room = Some(0);
    area.restore_monster(&record, &|_| false);
    assert_idle_target(&area.st.units[id as usize], [115, 117]);
}

#[test]
fn neutral_summons_target_placement_but_get_hit_skips_the_target_write() {
    let mut area = kill_award_area();
    let class = area.st.rules.class.id;
    let cast = PetCast { owner: 0, class, mode: mode::NEUTRAL, flags: 9, at: (113, 108), pet_type: 0, skill_calc: 1, function_id: 0 };
    area.with_ctx(|ctx| {
        let idle = ctx.create_summon(cast).unwrap();
        assert_idle_target(ctx.u(idle), [113, 108]);
        let hit = ctx.create_summon(PetCast { mode: GET_HIT, at: (119, 111), ..cast }).unwrap();
        assert_eq!(ctx.u(hit).mode, GET_HIT);
        assert_eq!(ctx.u(hit).path.dynamic.as_ref().unwrap().target, [0, 0]);
    });
}
