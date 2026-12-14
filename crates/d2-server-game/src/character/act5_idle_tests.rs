//! A lethal timer and the first eligible idle cleanup can share a frame.

use super::super::relocate;
use super::{LiveWorld, admit_pair, player, quest_timer_tests::populate, step};
use crate::{
    monster::{
        ai::{UNIT_MONSTER, UnitId},
        live::{Event, combat::{MissileEvent, missile_extra::ExtraMissileEvent}, stat},
    },
    preset_resources::{act1_town::moor_border::room_population::PRISON_DOOR, act45::{BLOODY_FOOTHILLS, FRIGID_HIGHLANDS}},
    quest::{a5q6, qs, real, unit},
    world::generated::{COMMITTED_MAP_SEED, HARROGATH},
};

fn kill_on_eleventh_sample(level: i32, class: i32, retreat: i32) -> (LiveWorld, UnitId, usize) {
    let mut hero = player(1, b"Hero", 0);
    hero.act = 4;
    hero.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
    let (mut world, _) = admit_pair(hero, player(2, b"Witness", 0), COMMITTED_MAP_SEED);
    populate(&mut world, 4, level);
    let target = world.area.st.units.iter().find(|u| {
        u.kind == UNIT_MONSTER && u.class_id == class && u.room.is_some_and(|r| world.room_level(r as usize) == Some(level))
    }).unwrap();
    let victim = target.id;
    let global = target.room.unwrap() as usize;
    let (x, y) = target.pos;
    let room = world.act_slot(4).world.local_room(global).unwrap();
    assert_ne!(global, room);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, global, [x, y])).unwrap().unwrap();
    step(&mut world);
    assert_eq!(world.act_slot(4).world.clients[room], 1);
    world.host_init_level(0, retreat, 0).unwrap();
    step(&mut world);
    assert_eq!(world.act_slot(4).world.clients[room], 0);

    // The last departure cancels existing regeneration. Inject poison from a late
    // hit after that cancellation, then let the monster timer rearm and kill.
    let killer = world.player_unit_id(0).unwrap();
    let frame = (world.game.frame / 12 + 11) * 12;
    let ticks = (frame - world.game.frame) as i32;
    world.area.with_ctx(|ctx| {
        ctx.um(victim).set(stat::HPREGEN, 0);
        ctx.um(victim).set(stat::HITPOINTS, ticks * 16);
        ctx.apply_poison(Some(killer), 16, ticks + 1, victim);
    });
    world.host_init_level(0, HARROGATH, 0).unwrap();
    while world.game.frame < frame - 1 {
        step(&mut world);
    }
    let act = &world.act_slot(4).world;
    assert_eq!(act.clients[room], 0);
    assert!(act.activation.rooms[room].status > 1 && !act.portal_hold[room]);
    assert_eq!(world.area.monster_hitpoints(victim), 16);
    step(&mut world);
    assert!(world.area.st.events.contains(&Event::Kill { frame, victim, killer }));
    let act = &world.act_slot(4).world;
    assert!(act.portal_hold[room] && act.activation.is_allocated(room));
    (world, victim, room)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn barricade_kill_holds_the_vacant_room_on_the_eleventh_sample() {
    let (mut world, _, room) = kill_on_eleventh_sample(FRIGID_HIGHLANDS, PRISON_DOOR, BLOODY_FOOTHILLS);
    for _ in 0..12 {
        step(&mut world);
    }
    assert!(world.act_slot(4).world.activation.is_allocated(room));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn baal_kill_on_the_eleventh_sample_keeps_the_controller_until_tyrael() {
    let (mut world, victim, room) = kill_on_eleventh_sample(a5q6::WORLDSTONE_CHAMBER, 544, a5q6::THRONE_OF_DESTRUCTION);
    let missile = world.area.st.combat.events.iter().find_map(|e| match e {
        MissileEvent::Launch { owner, guid, missile: 625, .. } if *owner == victim => Some(*guid),
        _ => None,
    }).unwrap();
    assert_eq!(world.area.st.combat.missile_target_xy(missile), Some((0, 0)));
    let act = &world.act_slot(4).world;
    let global = act.global_room(room);
    assert_eq!(world.area.quests().unwrap().unit(unit::MISSILE, missile).unwrap().room, Some(global as u32));
    let row = act.combat.missiles[625];
    for _ in 0..=(row.range + row.lev_range) {
        step(&mut world);
        if !world.act_slot(4).world.portal_hold[room] {
            break;
        }
    }
    assert!(!world.act_slot(4).world.portal_hold[room]);
    assert!(world.area.st.combat.extra.log.iter().any(|e| matches!(e,
        ExtraMissileEvent::SpawnTyrael { frame, room: Some(r), eve_active: true, .. } if *frame == world.game.frame && *r == global
    )));
    let cleanup = world.game.frame.next_multiple_of(12);
    while world.game.frame < cleanup {
        step(&mut world);
    }
    assert!(world.act_slot(4).world.freed.contains(&(cleanup, room)));
}
