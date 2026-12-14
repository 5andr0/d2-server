//! Turning friendly or neutral removes a hostile monster from the region count.
//! Returning to hostile adds it again. Quest levels, summoners, death modes and revived units have
//! separate guards.

use super::mon_skill_tests::installed_rules;
use super::*;
use crate::monster::live::SpawnSpec;
use crate::monster::live::combat::summon::{PetCast, uflag};
use crate::monster::live::quest_hooks::{alignment, set_alignment, set_conversion};
use crate::preset_resources::act1_town::moor_border::room_population::alignment_spawn_shift;
use crate::quest::{Quests, Region};

const DEN: i32 = 8;
const BLOOD_MOOR: i32 = 2;
const DEN_ROOM: u32 = 1;
const MOOR_ROOM: u32 = 2;

#[test]
fn the_spawn_count_rule_follows_the_alignment_change() {
    // (previous, current) in the stat values: 0 evil, 1 neutral, 2 good, 4 none yet.
    for (previous, current, shift) in [
        (0, 1, -1),
        (0, 2, -1),
        (1, 0, 1),
        (2, 0, 1),
        (1, 2, 0),
        (2, 1, 0),
        (0, 0, 0),
        (2, 2, 0),
        (4, 0, 0),
        (4, 1, 0),
        (4, 2, 0),
    ] {
        assert_eq!(alignment_spawn_shift(false, previous, current), shift, "{previous} -> {current}");
        assert_eq!(alignment_spawn_shift(true, previous, current), 0, "quest level {previous} -> {current}");
    }
}

/// Live alignment values are 0 for hostile, 1 for the player side and 2 for neutral.
fn set(area: &mut Area, unit: UnitId, value: i32) {
    set_alignment(&mut area.st, unit, value, true);
}

fn region(area: &Area, level: i32) -> Region {
    area.st.quests.as_ref().expect("quests").regions.get(&level).copied().unwrap_or_default()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn alignment_changes_move_the_spawn_count_of_a_level_without_a_quest() {
    let rules = &shared().rules;
    assert_eq!(rules.sorc.level_quest[DEN as usize], 1, "the Den of Evil has a quest");
    assert_eq!(rules.sorc.level_quest[BLOOD_MOOR as usize], 0, "the Blood Moor has none");
    let hostile = installed_rules(0);
    assert_eq!(hostile.class.align, 0, "class 0 is hostile");
    assert!(!hostile.class.flag(crate::monster::tables::flag::NEVER_COUNT), "class 0 is counted");
    let mut never = installed_rules(0);
    never.class.id = 900;
    never.class.flags[2] |= 4;

    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spec = |guid: u32, x: i32, class: i32| SpawnSpec {
        guid, x, y: 110, seed: (guid, 666), room: MOOR_ROOM, class: Some(class), creation_level: None,
    };
    let spawns = [spec(0x30, 100, 0), spec(0x31, 104, 0), spec(0x32, 108, 900), spec(0x33, 112, 0), spec(0x34, 116, 0), spec(0x35, 120, 0)];
    let mut area = Area::with_classes(hostile, vec![never], &game, &[archer_spec()], &spawns, Default::default());
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(rules.clone());
    let unit = |area: &Area, guid: u32| area.st.units.iter().find(|u| u.guid == guid).expect("spawned").id;
    let [moor, den, never, dead, revived, expired] = [0x30, 0x31, 0x32, 0x33, 0x34, 0x35].map(|g| unit(&area, g));
    for u in [moor, never, dead, revived, expired] {
        area.st.units[u as usize].room = Some(MOOR_ROOM);
    }
    area.st.units[den as usize].room = Some(DEN_ROOM);
    let mut quests = Quests::new(0, true, 0);
    quests.room_levels.insert(DEN_ROOM, DEN);
    quests.room_levels.insert(MOOR_ROOM, BLOOD_MOOR);
    quests.regions.insert(DEN, Region { spawn: 7, ..Default::default() });
    quests.regions.insert(BLOOD_MOOR, Region { spawn: 5, ..Default::default() });
    area.st.quests = Some(Box::new(quests));

    // Hostile to neutral leaves the count, neutral to the player side keeps it, back to
    // hostile joins it again; the same value changes nothing.
    set(&mut area, moor, 2);
    assert_eq!(region(&area, BLOOD_MOOR).spawn, 4);
    set(&mut area, moor, 1);
    assert_eq!(region(&area, BLOOD_MOOR).spawn, 4);
    set(&mut area, moor, 0);
    assert_eq!(region(&area, BLOOD_MOOR).spawn, 5);
    set(&mut area, moor, 0);
    assert_eq!(region(&area, BLOOD_MOOR).spawn, 5);

    // A quest level keeps its count.
    set(&mut area, den, 1);
    assert_eq!(region(&area, DEN).spawn, 7);

    // A `neverCount` class carries the summoner flag and keeps the count.
    set(&mut area, never, 1);
    assert_eq!(region(&area, BLOOD_MOOR).spawn, 5);

    // A monster in the dead mode keeps the count.
    area.st.units[dead as usize].mode = crate::monster::ai::mode::DEAD;
    set(&mut area, dead, 1);
    assert_eq!(region(&area, BLOOD_MOOR).spawn, 5);

    // A revived unit set back to 0 returns before the change.
    set(&mut area, revived, 1);
    assert_eq!(region(&area, BLOOD_MOOR).spawn, 4);
    area.st.combat.summon.set_flag(revived, uflag::ISREVIVE, true);
    area.with_ctx(|ctx| ctx.nec_alignment_expire(revived, 0));
    assert_eq!(alignment(&area.st, revived), 1);
    assert!(area.st.units[revived as usize].states.by_state(105).is_none());
    assert_eq!(region(&area, BLOOD_MOOR).spawn, 4);

    // Conversion expiry restores hostile alignment with counting enabled.
    set(&mut area, expired, 2);
    assert_eq!(region(&area, BLOOD_MOOR).spawn, 3);
    area.with_ctx(|ctx| ctx.nec_alignment_expire(expired, 0));
    assert_eq!(alignment(&area.st, expired), 0);
    let states = &area.st.units[expired as usize].states;
    assert!(states.get(105));
    assert_eq!(states.lists[states.by_state(105).expect("alignment")].base(172), 0);
    let moor_region = region(&area, BLOOD_MOOR);
    assert_eq!((moor_region.spawn, moor_region.spawn_shift), (4, -1), "the shift survives the population's next count");
    assert_eq!(region(&area, DEN).spawn_shift, 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_spawns_count_once_in_their_creation_level_and_preserve_exclusions() {
    use crate::monster::ai::mode;
    let (mut area, _) = super::summon_tests::class_area(2, &[], 20, &[]);
    let class = area.st.rules.class.id;
    let mut never = area.st.rules.clone();
    never.class.id = 900;
    never.class.flags[2] |= 4;
    area.st.classes.push(never);
    let mut quests = Quests::new(0, true, 0);
    quests.room_levels.insert(DEN_ROOM, DEN);
    quests.room_levels.insert(MOOR_ROOM, BLOOD_MOOR);
    quests.regions.insert(DEN, Region { spawn: 7, ..Default::default() });
    area.st.quests = Some(Box::new(quests));

    let imported = SpawnSpec { guid: 30, x: 104, y: 100, seed: (30, 666), room: DEN_ROOM, class: Some(class), creation_level: None };
    area.add_spawns(&crate::egress::frame::Game::default(), &[imported], 1);
    assert_eq!(region(&area, DEN).spawn, 7);
    let spawn = |area: &mut Area, x, class, flags| {
        area.with_ctx(|ctx| ctx.spawn_monster_at_room_pos(0, DEN_ROOM, (x, 100), class, mode::NEUTRAL, -1, flags)).expect("live monster")
    };
    let minion = spawn(&mut area, 108, class, 0);
    let excluded = spawn(&mut area, 112, class, 0x4a);
    let never = spawn(&mut area, 116, 900, 0);
    assert!(!area.st.units[minion as usize].summoner);
    for id in [excluded, never] {
        assert!(area.st.units[id as usize].summoner);
        crate::monster::live::quest_hooks::count_kill(&mut area.st, id, 0);
    }
    assert_eq!(region(&area, DEN).kill, 0);
    assert_eq!(region(&area, DEN).spawn, 8);

    // Pet request bit 8 suppresses the revive flag. Placement still uses spawn flags 0x42.
    let cast = PetCast { owner: 0, class, mode: mode::NEUTRAL, flags: 9, at: (120, 100), pet_type: 0, skill_calc: 1, function_id: 0 };
    let pet = area.with_ctx(|ctx| ctx.create_summon(cast)).expect("summon");
    assert!(!area.st.units[pet as usize].summoner);
    assert_eq!((region(&area, DEN).spawn, region(&area, DEN).spawn_shift), (9, 2));
    area.st.units[minion as usize].room = Some(MOOR_ROOM);
    set(&mut area, minion, 1);
    assert_eq!(region(&area, BLOOD_MOOR).spawn_shift, 0);
    set(&mut area, minion, 0);
    crate::monster::live::quest_hooks::count_kill(&mut area.st, minion, 0);
    assert_eq!((region(&area, DEN).spawn, region(&area, DEN).kill), (9, 1));
    assert_eq!((region(&area, BLOOD_MOOR).spawn, region(&area, BLOOD_MOOR).kill), (0, 0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn room_allies_and_collision_follow_alignment_independently_of_spawn_count() {
    use crate::path::{COLLIDE_PET, COLLIDE_UNIT_RELATED};
    let (mut area, units) = super::summon_tests::class_area(2, &[], 20, &[(108, 100), (112, 100)]);
    let (living, dead) = (units[0], units[1]);
    let presence = |area: &Area, x| area.st.map.cell_at(x, 100).unwrap() & (COLLIDE_PET | COLLIDE_UNIT_RELATED);
    assert_eq!(area.room_allied_count(DEN_ROOM), 1, "player");
    assert_eq!(presence(&area, 108), COLLIDE_UNIT_RELATED);
    area.st.combat.summon.set_flag(living, uflag::ISREVIVE, true);
    assert!(set_alignment(&mut area.st, living, 1, false));
    assert_eq!(presence(&area, 108), COLLIDE_PET);
    assert_eq!(area.room_allied_count(DEN_ROOM), 2);
    area.st.combat.summon.set_flag(living, uflag::ISREVIVE, false);
    set(&mut area, living, 1);
    assert_eq!(presence(&area, 108), COLLIDE_PET, "unchanged alignment");
    area.st.units[living as usize].summoner = true;
    set(&mut area, living, 2);
    assert_eq!(presence(&area, 108), COLLIDE_UNIT_RELATED);
    assert_eq!(area.room_allied_count(DEN_ROOM), 1);

    area.st.units[dead as usize].mode = crate::monster::ai::mode::DEAD;
    area.st.combat.summon.set_flag(dead, uflag::ISREVIVE, true);
    set(&mut area, dead, 1);
    assert_eq!(presence(&area, 112), COLLIDE_UNIT_RELATED, "dead mode keeps the footprint");
    assert_eq!(area.room_allied_count(DEN_ROOM), 2);
    area.st.units[dead as usize].room = Some(MOOR_ROOM);
    assert_eq!((area.room_allied_count(DEN_ROOM), area.room_allied_count(MOOR_ROOM)), (1, 1));
    area.st.units[dead as usize].room = None;
    assert_eq!(area.room_allied_count(MOOR_ROOM), 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn conversion_after_expiry_respects_the_revive_gate_and_class_exceptions() {
    let (mut area, ids) = super::summon_tests::class_area(2, &[], 20, &[(108, 100)]);
    let unit = ids[0];
    set(&mut area, unit, 2);
    area.with_ctx(|ctx| ctx.nec_alignment_expire(unit, 0));
    set_conversion(&mut area.st, unit, true, true);
    assert_eq!(area.room_allied_count(DEN_ROOM), 2);
    area.st.combat.summon.set_flag(unit, uflag::ISREVIVE, true);
    set_conversion(&mut area.st, unit, false, true);
    assert_eq!(alignment(&area.st, unit), 1);
    for class in 0x15F..=0x161 {
        area.st.units[unit as usize].class_id = class;
        set_conversion(&mut area.st, unit, false, true);
        assert_eq!(alignment(&area.st, unit), 0);
        set_conversion(&mut area.st, unit, true, true);
    }
}
