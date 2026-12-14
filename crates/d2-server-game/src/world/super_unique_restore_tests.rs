//! Preset bosses are recreated from their inactive records without replaying fresh placement.

use super::{
    generated::{COMMITTED_MAP_SEED, World, WorldSource},
    tests::{GAME, installed, start},
};
use crate::{
    egress::frame::Game,
    monster::{
        ai::UNIT_MONSTER,
        live::{
            Area, MonsterTraits,
            combat::{item_events::STATE_CORPSE_NOSELECT, summon::montype},
            inactive::type_flag,
        },
    },
    preset_resources::{
        act1_town::moor_border::room_population::{PopulationHook as Hook, SpawnSource},
        act45::BLOODY_FOOTHILLS,
    },
    quest::{Quests, UnitRef, int, unit},
};

fn populate(world: &mut World<'_>, area: &mut Area, game: &Game) -> Vec<MonsterTraits> {
    let spawns = world.init_new_rooms(area.map_mut()).unwrap();
    world.push_rooms(area);
    for class in spawns.iter().filter_map(|s| s.class) {
        if let Some(rules) = world.rules_for_new_class(class).unwrap() {
            area.add_class_if_missing(rules);
        }
    }
    area.add_spawns(game, &spawns, 0);
    let traits = std::mem::take(&mut world.spawn_traits);
    area.apply_monster_traits(&traits);
    for record in std::mem::take(&mut world.restored) {
        area.restore_monster(&record, &|_| false);
    }
    traits
}

fn check_boss(area: &Area, guid: u32, boss: i16, quest: u8) -> usize {
    let mut bosses = area.st.units.iter().filter(|u| {
        u.kind == UNIT_MONSTER && area.st.combat.monskill.boss_no.get(&u.id) == Some(&boss)
    });
    let monster = bosses.next().expect("live SuperUnique");
    assert!(bosses.next().is_none());
    assert_eq!(monster.guid, guid);
    assert_ne!(area.st.combat.summon.mon_type[&monster.id] & montype::SUPERUNIQUE, 0);
    assert!(monster.state(STATE_CORPSE_NOSELECT));
    let key = UnitRef { unit_type: unit::MONSTER, guid };
    assert_eq!(area.quests().unwrap().attached[&key], [quest]);
    monster.room.unwrap() as usize
}

fn open_level(world: &mut World<'_>, area: &mut Area, game: &Game, level: i32) -> Vec<MonsterTraits> {
    for room in 0..world.rooms.len() {
        if world.rooms[room].level == level {
            world.init_room_ex(area.map_mut(), room).unwrap();
        }
    }
    populate(world, area, game)
}

fn fresh_area(world: &mut World<'_>, game: &Game) -> Area {
    let (rules, classes) = world.roster_rules().unwrap();
    let mut area = Area::with_map(rules, classes, game, &[], &[], world.region(), world.map.take().unwrap());
    area.set_level_regions(world.level_regions());
    area.st.combat.rules = Some((*world.combat).clone());
    area.set_quests(Quests::new(7, true, 0));
    area
}

fn check_restore(world: &mut World<'_>, level: i32, boss: i16, quest: u8, fresh_hooks: &[Hook]) {
    let game = Game::default();
    let mut area = fresh_area(world, &game);
    let fresh = open_level(world, &mut area, &game, level);
    let leader = fresh.iter().find(|t| t.boss_no == Some(boss)).expect("generated boss marker");
    let guid = leader.guid;
    let preset = world.population.units.iter().filter(|u| u.guid as u32 == guid).find_map(|u| u.monster.as_ref()).unwrap();
    assert_eq!(preset.source, SpawnSource::Preset);
    assert_eq!(leader.hooks.as_slice(), fresh_hooks);
    let room = check_boss(&area, guid, boss, quest);
    assert_eq!(world.rooms[room].level, level);

    for sample in 1..=11 {
        world.cleanup_idle_rooms(&mut area, sample * 12).unwrap();
    }
    assert!(!world.activation.is_allocated(room));
    assert!(!area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && u.guid == guid));
    let saved = world.population.inactive[room].iter().find(|s| s.guid as u32 == guid).unwrap();
    assert_eq!(saved.boss_no, i32::from(boss));
    let flags = type_flag::BIT0 | type_flag::SUPERUNIQUE;
    assert_eq!(saved.type_flags & (flags | type_flag::MINION), flags);

    world.init_room_ex(area.map_mut(), room).unwrap();
    let restored = populate(world, &mut area, &game);
    let mut matching = restored.iter().filter(|t| t.guid == guid);
    let returned = matching.next().expect("restored boss GUID");
    assert!(matching.next().is_none());
    // The quest list is keyed by GUID. Check the actual restore actions even if the
    // original attachment survived retirement.
    assert_eq!(returned.hooks, [Hook::State(118), Hook::QuestAttach(i32::from(quest))]);
    assert_eq!(returned.name_seed, leader.name_seed);
    assert_eq!(returned.umods, leader.umods);
    assert!(!restored.iter().any(|t| t.listed_by == Some(guid)));
    check_boss(&area, guid, boss, quest);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn bloody_foothills_restores_shenk_without_a_second_pack_or_spawn_notification() {
    let (source, stage) = WorldSource::generate_act5(&mut installed(), COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let hooks = [Hook::QuestAttach(i32::from(int::SIEGE)), Hook::UniqueSpawned, Hook::State(118)];
    check_restore(&mut world, BLOODY_FOOTHILLS, 42, int::SIEGE, &hooks);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn fifth_cellar_restores_the_countess_without_repeating_the_fresh_ai_override() {
    let (source, stage) = WorldSource::generate(&mut installed(), 0).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let hooks = [Hook::State(118), Hook::QuestAttach(i32::from(int::TOWER)), Hook::AttachAi(0xd)];
    check_restore(&mut world, 25, 6, int::TOWER, &hooks);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn restored_countess_death_detaches_the_pack_before_the_next_retirement() {
    let (source, stage) = WorldSource::generate(&mut installed(), 0).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let game = Game::default();
    let mut area = fresh_area(&mut world, &game);
    let fresh = open_level(&mut world, &mut area, &game, 25);
    let guid = fresh.iter().find(|t| t.boss_no == Some(6)).unwrap().guid;
    let member = fresh.iter().find(|t| t.listed_by == Some(guid)).unwrap().guid;
    let room = check_boss(&area, guid, 6, int::TOWER);
    world.clients[room] = 1;
    world.cleanup_idle_rooms(&mut area, 12).unwrap();
    world.clients[room] = 0;
    for sample in 2..=11 {
        world.cleanup_idle_rooms(&mut area, sample * 12).unwrap();
    }
    assert!(world.activation.is_allocated(room));
    world.cleanup_idle_rooms(&mut area, 144).unwrap();
    assert!(!world.activation.is_allocated(room));

    open_level(&mut world, &mut area, &game, 25);
    let (boss, minion) = area.with_ctx(|ctx| (ctx.find_monster(guid).unwrap(), ctx.find_monster(member).unwrap()));
    assert_eq!(area.with_ctx(|ctx| ctx.ai_owner(minion)), Some(boss));
    area.with_ctx(|ctx| ctx.kill_monster_by(boss, None, false));
    assert_eq!(area.with_ctx(|ctx| ctx.ai_owner(minion)), None);
    assert!(area.st.combat.summon.minions[&boss].contains(&member));

    for sample in 13..=23 {
        world.cleanup_idle_rooms(&mut area, sample * 12).unwrap();
    }
    assert!(!area.st.combat.summon.minions.contains_key(&boss));
    let saved = world.records.iter().rev().find(|r| r.guid == member).unwrap();
    assert_eq!(saved.owner, None);
    open_level(&mut world, &mut area, &game, 25);
    area.with_ctx(|ctx| {
        assert!(ctx.find_monster(guid).is_none());
        let returned = ctx.find_monster(member).unwrap();
        assert_eq!(ctx.ai_owner(returned), None);
        assert!(ctx.check_monster_type(returned, montype::MINION));
    });
}
