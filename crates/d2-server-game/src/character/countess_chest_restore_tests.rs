//! A restored Countess chest can finish an effect that failed at the kill.

use super::super::{prepare, relocate, room_change};
use super::{LiveWorld, admit_pair, player, step, walk_pos};
use crate::{
    monster::{ai::{UNIT_MONSTER, mode}, live::combat::MissileEvent},
    object_timers::slot,
    path::COLLIDE_WALL,
    quest::{Request, int, qs, real, unit},
};

const CELLAR: i32 = 25;
const CHEST: i32 = 371;

fn allocate_cellar(world: &mut LiveWorld) {
    let act = &mut world.acts[0].as_mut().unwrap().world;
    world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 0, |map| {
        for room in 0..act.rooms.len() {
            if act.rooms[room].level == CELLAR {
                act.init_room_ex(map, room).unwrap();
            }
        }
    });
}

fn visit(world: &mut LiveWorld, room: usize, at: [i32; 2]) {
    world.with_frame_state(|state, area, game| {
        relocate(state, area, game, 0, room, at)?;
        room_change(state, area, game, 0)
    }).unwrap().unwrap();
    world.area.sync_players_in(&world.game);
}

fn actor_sites(world: &mut LiveWorld, death: (i32, i32), chest: [i32; 2], blocked: bool) {
    for (x, y) in [death, (chest[0] + 5, chest[1] + 5)] {
        let act = &world.act_slot(0).world;
        let room = act.global_room(act.room_at([x, y]).unwrap());
        if blocked {
            world.area.map_mut().add_vector(Some(room), x, y, 1, 1, COLLIDE_WALL);
        } else {
            world.area.map_mut().remove_vector(Some(room), x, y, 3, 3, 0x3F11);
        }
    }
}

fn retries(world: &LiveWorld, guid: u32) -> Vec<u32> {
    world.act_slot(0).world.object_events.iter()
        .filter(|e| e.guid == guid && e.kind == slot::QUEST_ACTIVATION)
        .map(|e| e.at).collect()
}

fn assert_pending(world: &LiveWorld) {
    let quests = world.area.quests().unwrap();
    let tower = &quests.quest(int::TOWER).sp.a1q5;
    assert!(tower.reward_distributed && !tower.death_effect_played);
    assert!(quests.qget(0, real::TOWER, qs::COMPLETED));
    assert!(!world.area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && u.class_id == 0x146));
    assert!(!world.area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { missile: 332, .. })));
}

fn restore_after_failed_placement(seed: u32, blocked: bool) {
    let (mut world, _) = admit_pair(player(1, b"Walker", 0), player(2, b"Watcher", 0), seed);
    let town = world.game.clients[0].room.unwrap() as usize;
    let (x, y) = walk_pos(&world, 0);
    allocate_cellar(&mut world);
    world.with_frame_state(prepare).unwrap().unwrap();
    let act = &world.act_slot(0).world;
    let chest = act.objects.iter().find(|o| o.class == CHEST).unwrap();
    let (old, room, at) = (chest.guid, chest.room, chest.position);
    let global = act.global_room(room);
    assert_eq!((act.rooms[room].level, chest.shape.init, chest.mode), (CELLAR, 47, 0));
    assert_eq!(world.area.quests().unwrap().quest(int::TOWER).sp.a1q5.chests, [old]);
    assert!(retries(&world, old).is_empty());
    visit(&mut world, global, at);

    let st = &world.area.st;
    let boss = st.units.iter().find(|u| u.kind == UNIT_MONSTER && st.combat.monskill.boss_no.get(&u.id) == Some(&6)).unwrap();
    assert_eq!(boss.room, Some(global as u32));
    let (guid, death) = (boss.guid, boss.pos);
    assert!(world.area.kill_scripted(guid, 0));
    let q = world.area.quests().unwrap();
    assert_eq!(q.quest(int::TOWER).sp.a1q5.countess_death, death);
    assert!(q.requests.iter().any(|r| matches!(r, Request::CountessDeathEffect { victim } if victim.guid == guid)));
    actor_sites(&mut world, death, at, true);
    step(&mut world);
    assert_pending(&world);
    assert_eq!(world.act_slot(0).world.object(old).unwrap().mode, 0);
    assert!(retries(&world, old).is_empty());

    visit(&mut world, town, [x as i32, y as i32]);
    let retirement = (world.game.frame / 12 + 11) * 12;
    while world.game.frame < retirement {
        step(&mut world);
    }
    let act = &world.act_slot(0).world;
    assert!(act.object_disposals.contains(&(retirement, old, CHEST, at, true)));
    assert!(act.object(old).is_none());
    assert!(world.area.quests().unwrap().unit(unit::OBJECT, old).is_none());
    assert_pending(&world);

    // Install collision before the restore pass runs the new chest's initializer.
    allocate_cellar(&mut world);
    actor_sites(&mut world, death, at, blocked);
    assert!(!world.act_slot(0).world.portal_hold[room]);
    world.with_frame_state(prepare).unwrap().unwrap();
    let restored = world.game.frame;
    let act = &world.act_slot(0).world;
    let chest = act.objects.iter().find(|o| o.class == CHEST).unwrap();
    let new = chest.guid;
    assert_ne!(old, new);
    assert_eq!((chest.room, chest.position, chest.mode), (room, at, 0));
    assert!(act.object_restores.contains(&(new, room, CHEST, at)));
    let q = world.area.quests().unwrap();
    assert_eq!(q.unit(unit::OBJECT, new).unwrap().room, Some(global as u32));
    assert_eq!(q.quest(int::TOWER).sp.a1q5.chests, [old, new]);

    if blocked {
        assert_pending(&world);
        assert!(!world.act_slot(0).world.portal_hold[room]);
        assert_eq!(retries(&world, new), [restored + 10]);
        actor_sites(&mut world, death, at, false);
        for _ in 1..10 {
            step(&mut world);
            assert_pending(&world);
        }
        step(&mut world);
    }
    assert!(retries(&world, new).is_empty());
    assert!(world.act_slot(0).world.portal_hold[room]);
    assert!(world.area.quests().unwrap().quest(int::TOWER).sp.a1q5.death_effect_played);
    let st = &world.area.st;
    let actors: Vec<_> = st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == 0x146).collect();
    assert_eq!(actors.len(), 1);
    assert_eq!(actors[0].mode, mode::DEAD);
    let launches: Vec<_> = st.combat.events.iter().filter_map(|e| match e {
        MissileEvent::Launch { missile: 332, frame, owner, aim, guid, .. } => Some((*frame, *owner, *aim, *guid)),
        _ => None,
    }).collect();
    assert_eq!(launches.len(), 1);
    let (frame, owner, aim, missile) = launches[0];
    assert_eq!(frame, if blocked { restored + 10 } else { restored });
    assert_eq!((owner, aim), (actors[0].id, (at[0], at[1])));
    assert_eq!(st.combat.missile_target_xy(missile), Some((new as i32, 0)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn restored_chest_plays_pending_effect_immediately() {
    restore_after_failed_placement(0, false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn restored_chest_retries_failed_placement_after_ten_frames() {
    restore_after_failed_placement(1, true);
}
