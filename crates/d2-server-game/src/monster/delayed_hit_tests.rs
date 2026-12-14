//! Dispatch the installed area hits after launch, before any subsequent collision damage.

use super::super::*;
use super::PalEvent;
use crate::monster::live::{Area, SpawnSpec};
use crate::monster::live_tests::kill_award_area;
use skill_ama::AmaEvent;

const IMPACT: (i32, i32) = (106, 100);

fn field() -> Area {
    // Players 0 and 1, primary zombie 2, then seven more undead in room-link order.
    let mut area = kill_award_area();
    area.st.rules.class.flags[1] |= 0x08; // lUndead
    area.st.rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    let mut no_aura = area.st.rules.clone();
    no_aura.class.id = 6;
    no_aura.class.flags[3] |= 0x08; // noaura
    area.add_class(no_aura);
    let zombies: Vec<_> = (0..7).map(|i| SpawnSpec {
        guid: 0x30 + i, x: 100 + 2 * i as i32, y: 104, seed: (1, 2), room: 1,
        class: (i == 6).then_some(6), creation_level: None,
    }).collect();
    area.add_spawns(&Game::default(), &zombies, 2);
    for stat in [stat::MAXHP, stat::HITPOINTS] {
        area.st.units[2].set(stat, 2000 << 8);
    }
    area.st.combat.rules = Some(tests::installed_combat_rules());
    area.st.combat.game_seed.set(Seed::from_initial(7));
    area
}

fn heavens(area: &mut Area, target: UnitId) -> u32 {
    area.st.units[0].target = Some(target);
    assert!(area.with_ctx(|ctx| ctx.fist_of_the_heavens(0, 121, 1)));
    let guid = area.st.combat.missile_counter;
    let parent = &area.st.combat.flights[&guid];
    let unit = &area.st.units[target as usize];
    assert_eq!((parent.missile, parent.target_xy), (233, (unit.kind as i32, unit.guid as i32)));
    guid
}

fn fury(area: &mut Area, owner: UnitId) -> u32 {
    let args = skill_sor::missile_args(206, 35, 1, Some(IMPACT), (120, 100));
    area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap()
}

fn refused(area: &mut Area, guid: u32, result: u32) {
    let actors = |area: &Area| area.st.units.iter().map(|u| (u.seed.words(), u.stat(stat::HITPOINTS))).collect::<Vec<_>>();
    let before = actors(area);
    let game = area.st.combat.game_seed.read();
    let parent = area.st.combat.flights[&guid].seed.clone();
    let events = (area.st.events.len(), area.st.combat.events.len());
    assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, Some(3))), Some(result));
    assert_eq!(actors(area), before);
    assert_eq!(area.st.combat.game_seed.read(), game);
    assert_eq!(area.st.combat.flights[&guid].seed, parent);
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!((area.st.events.len(), area.st.combat.events.len()), events);
    assert!(area.st.combat.pal.log.is_empty());
    assert!(!area.st.combat.ama_log.iter().any(|e| matches!(e, AmaEvent::AtFrame { .. })));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn removed_participants_stop_before_damage_or_enumeration() {
    let mut area = field();
    let guid = heavens(&mut area, 1);
    area.remove_player(1);
    refused(&mut area, guid, 0);
    area.remove_player(0);
    refused(&mut area, guid, 1);

    let mut area = field();
    let guid = heavens(&mut area, 2);
    area.st.combat.summon.freed.insert(2);
    refused(&mut area, guid, 0);
    area.st.combat.summon.freed.remove(&2);
    area.remove_player(0);
    refused(&mut area, guid, 1);

    let mut area = field();
    let guid = fury(&mut area, 0);
    area.remove_player(0);
    refused(&mut area, guid, 1);
    let guid = fury(&mut area, 2);
    area.st.combat.summon.freed.insert(2);
    refused(&mut area, guid, 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missing_skill_precedes_stored_target_lookup_and_area_search() {
    let mut area = field();
    let guid = heavens(&mut area, 1);
    area.remove_player(1);
    area.st.combat.flights.get_mut(&guid).unwrap().skill = -1;
    refused(&mut area, guid, 1);
    let guid = fury(&mut area, 0);
    area.st.combat.flights.get_mut(&guid).unwrap().skill = i32::MAX;
    refused(&mut area, guid, 1);
}

fn children(area: &Area, guid: u32, mut seed: Seed, targets: &[usize]) {
    let combat = &area.st.combat;
    let parent = &combat.flights[&guid];
    let (missile, velocity, frames, activation) = match parent.missile {
        233 => (234, 2304, 50, 48),
        206 => (231, 5760, 25, 25),
        _ => unreachable!(),
    };
    assert_eq!(combat.missile_counter, guid + targets.len() as u32);
    for (i, &target) in targets.iter().enumerate() {
        let child = &combat.flights[&(guid + 1 + i as u32)];
        assert_eq!((child.missile, child.owner, child.skill, child.level), (missile, parent.owner, parent.skill, 1));
        assert_eq!((child.velocity, child.remaining, child.activation), (velocity, frames, activation));
        assert_eq!((cell(child.fixed), child.sp1), (IMPACT, area.st.units[target].pos));
        assert_eq!((child.target, child.unit_flags & 2), (None, 0));
        assert_eq!(child.seed, seed.fork());
    }
    assert_eq!(combat.game_seed.read(), seed);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn heavens_hits_stored_actor_and_includes_noaura_in_six_bolts() {
    for dead in [false, true] {
        let mut area = field();
        area.st.units[1].guid = area.st.units[2].guid; // same GUID, different type
        let guid = heavens(&mut area, 2);
        area.st.units[0].target = Some(3);
        area.st.units[2].pos = (108, 101);
        if dead {
            area.st.units[0].mode = pmode::DEAD;
            area.st.units[2].mode = mode::DEAD;
        }
        let game = area.st.combat.game_seed.read();
        let parent = area.st.combat.flights[&guid].seed.clone();
        assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, Some(4))), Some(1));
        assert_ne!(area.st.combat.flights[&guid].seed, parent);
        assert!(area.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 0, victim: 2, .. })));
        if !dead {
            assert!(area.st.units[2].stat(stat::HITPOINTS) < 2000 << 8);
        }
        assert_eq!(area.st.combat.pal.log.last(), Some(&PalEvent::SubMissiles { frame: 0, guid, count: 6 }));
        children(&area, guid, game, &[9, 8, 7, 6, 5, 4]);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fury_skips_noaura_and_counts_failed_attempts() {
    for fail_first in [false, true] {
        let mut area = field();
        let guid = fury(&mut area, 0);
        area.st.combat.summon.freed.insert(7);
        if fail_first {
            area.st.units[0].mode = pmode::DEAD;
            // Widen only the search. An aim 100 cells away fails moving missile creation.
            area.st.combat.rules.as_mut().unwrap().missiles[206].hit_par1 = 100;
            area.st.units[8].pos = (IMPACT.0 + 100, IMPACT.1);
        }
        let game = area.st.combat.game_seed.read();
        assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, Some(2))), Some(3));
        assert_eq!(area.st.combat.ama_log, [
            AmaEvent::AtFrame { frame: 0, guid, targets: vec![8, 6] },
            AmaEvent::HitFn { frame: 0, guid, func: 20, target: Some(2), result: 3 },
        ]);
        children(&area, guid, game, if fail_first { &[6] } else { &[8, 6] });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dead_monster_owner_cannot_target_a_departed_player() {
    let mut area = field();
    let guid = fury(&mut area, 2);
    area.st.units[2].mode = mode::DEAD;
    area.remove_player(1);
    let game = area.st.combat.game_seed.read();
    assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, None)), Some(3));
    children(&area, guid, game, &[0]);
}
