//! The Forgotten Tower keeps the reward room during the effect and remembers chest IDs across visits.

use d2_save::save_sections::read_quests;

use super::super::{prepare, quest_admission_tests::{load, save}, relocate, room_change};
use super::{LiveWorld, admit_pair, durance_stair_tests::take_warp, player, step, walk_pos};
use crate::{
    item::item_save_replenish_tests::installed,
    monster::{ai::UNIT_MONSTER, live::combat::MissileEvent},
    multi_peer::LiveDeparture,
    quest::{int, qs, real, unit},
};

const CELLAR: i32 = 25;
const CHEST: i32 = 371;

fn visit(world: &mut LiveWorld, room: usize, at: [i32; 2]) {
    world.with_frame_state(|state, area, game| {
        relocate(state, area, game, 0, room, at)?;
        room_change(state, area, game, 0)
    }).unwrap().unwrap();
    world.area.sync_players_in(&world.game);
}

fn enter_cellar(world: &mut LiveWorld) -> (u32, usize, [i32; 2]) {
    let act = &mut world.acts[0].as_mut().unwrap().world;
    world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 0, |map| {
        for room in 0..act.rooms.len() {
            if act.rooms[room].level == CELLAR {
                act.init_room_ex(map, room).unwrap();
            }
        }
    });
    world.with_frame_state(prepare).unwrap().unwrap();
    let act = &world.act_slot(0).world;
    let mut chests = act.objects.iter().filter(|o| o.class == CHEST);
    let chest = chests.next().expect("Countess chest");
    assert!(chests.next().is_none());
    assert_eq!((act.rooms[chest.room].level, chest.shape.init, chest.mode), (CELLAR, 47, 0));
    assert!(act.save_monsters[CELLAR as usize] && chest.shape.restore && chest.shape.restore_virgins);
    let (guid, room, at) = (chest.guid, chest.room, chest.position);
    let global = act.global_room(room);
    visit(world, global, at);
    assert_eq!(world.act_slot(0).world.clients[room], 1);
    let q = world.area.quests().unwrap();
    assert_eq!(q.players[0].level, Some(CELLAR));
    assert_eq!(q.unit(unit::OBJECT, guid).unwrap().room, Some(global as u32));
    (guid, room, at)
}

fn countess(world: &LiveWorld, room: usize) -> u32 {
    let st = &world.area.st;
    let mut bosses = st.units.iter().filter(|u| {
        u.kind == UNIT_MONSTER && st.combat.monskill.boss_no.get(&u.id) == Some(&6)
    });
    let boss = bosses.next().expect("generated Countess");
    assert!(bosses.next().is_none());
    assert_eq!((boss.class_id, boss.room), (45, Some(world.act_slot(0).world.global_room(room) as u32)));
    boss.guid
}

fn lethal_hit(world: &mut LiveWorld, room: usize) {
    let guid = countess(world, room);
    let victim = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap().id;
    let killer = world.player_unit_id(0).unwrap();
    assert!(world.area.monster_hitpoints(victim) > 0);
    world.area.hit_quest_monster(killer, victim, 10_000 << 8);
    assert_eq!(world.area.monster_hitpoints(victim), 0);
    step(world);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn countess_death_actor_precedes_the_kill_update_in_the_same_room_pass() {
    use super::super::itemtail_tests::messages;
    use d2_gs::d2gs_messages::ServerMessage::{AddState, AssignNpc, NpcState};

    let (mut world, [walker, watcher]) = admit_pair(player(1, b"Walker", 0), player(2, b"Watcher", 0), 0);
    let (_, room, _) = enter_cellar(&mut world);
    let boss = countess(&world, room);
    world.flush(walker, false);
    lethal_hit(&mut world, room);

    // Both the assignment and the regular update describe the actor's dead mode.
    let updates = messages(&mut world, walker);
    let at = updates.iter().position(|m| matches!(m, AssignNpc(n) if n.class_id == 0x146)).expect("death actor");
    assert!(matches!(
        &updates[at..],
        [AssignNpc(actor), AddState(states), NpcState(initial), NpcState(update), ..]
            if [states.unit_id, initial.unit_id, update.unit_id] == [actor.unit_id; 3]
                && (initial.message, update.message) == (9, 9)
    ));
    let death = updates.iter().position(|m| matches!(m, NpcState(a) if a.unit_id == boss && a.message == 8)).expect("Countess death");
    assert!(at < death);
    assert!(!messages(&mut world, watcher).iter().any(|m| matches!(m, AssignNpc(n) if n.class_id == 0x146)));

    step(&mut world);
    assert!(!messages(&mut world, walker).iter().any(|m| matches!(m, AssignNpc(n) if n.class_id == 0x146)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn countess_chest_survives_departure_until_expiry_and_credit_survives_reload() {
    const WORD: usize = real::TOWER as usize;
    let (_, tables) = installed();
    let bytes = save(&tables, "Walker", b"JM\0\0");
    let (mut admission, hero) = load(&tables, "Walker", &bytes, 1);
    let (mut world, [walker, _]) = admit_pair(hero, player(2, b"Watcher", 0), 0);
    // Stage the approaches, then use each generated staircase through the interaction dispatcher.
    for level in 20..CELLAR {
        take_warp(&mut world, walker, level, level + 1);
    }
    let steps: u16 = (1 << qs::STEP2) | (1 << qs::STEP4);
    assert_eq!(world.area.quests().unwrap().rec(0)[WORD], steps);
    world.stop_walk(0);
    let (chest, room, _) = enter_cellar(&mut world);
    lethal_hit(&mut world, room);
    let missile = world.area.st.combat.events.iter().find_map(|e| match e {
        MissileEvent::Launch { missile: 332, guid, .. } => Some(*guid),
        _ => None,
    }).expect("chest controller");
    assert!(world.act_slot(0).world.portal_hold[room]);
    assert_eq!(world.area.st.combat.missile_target_xy(missile), Some((chest as i32, 0)));

    // Nobody observes the cellar after the killer leaves. The other player keeps the game alive.
    world.depart(walker, LiveDeparture::Left);
    admission.set_live_save(world.save_state(walker));
    let bytes = admission.network_save().unwrap().unwrap();
    let completed = steps | (1 << qs::COMPLETED);
    assert_eq!(read_quests(&bytes).unwrap().map(|bank| bank[WORD]), [completed | (1 << qs::JUST_COMPLETED), 0, 0]);
    assert_eq!(world.act_slot(0).world.clients[room], 0);
    for elapsed in 1..=401 {
        step(&mut world);
        let act = &world.act_slot(0).world;
        assert_eq!(act.portal_hold[room], elapsed < 401, "update {elapsed}");
        assert_eq!(act.object(chest).unwrap().mode, if elapsed < 152 { 0 } else { 2 }, "update {elapsed}");
    }
    assert_eq!(world.area.st.combat.missile_target_xy(missile), None);
    let sweep = (world.game.frame / 12 + 1) * 12;
    while world.game.frame < sweep {
        step(&mut world);
    }
    assert!(world.act_slot(0).world.freed.contains(&(sweep, room)));
    drop(world);

    // A completed creator cannot start another chest effect in a new game.
    let (_, returning) = load(&tables, "Walker", &bytes, 1);
    assert_eq!(returning.quest_record[WORD], completed);
    let (mut next, _) = admit_pair(returning, player(2, b"Watcher", 0), 0);
    assert!(!next.area.quests().unwrap().quest(int::TOWER).active);
    let (chest, room, _) = enter_cellar(&mut next);
    lethal_hit(&mut next, room);
    assert_eq!(next.area.quests().unwrap().rec(0)[WORD], completed);
    assert!(!next.act_slot(0).world.portal_hold[room]);
    assert_eq!(next.act_slot(0).world.object(chest).unwrap().mode, 0);
    assert!(!next.area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { missile: 332, .. })));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn restored_countess_launches_only_at_the_live_chest() {
    for (seed, offset) in [(0, [65, 20]), (1, [26, 70])] {
        let (mut world, _) = admit_pair(player(1, b"Walker", 0), player(2, b"Watcher", 0), seed);
        let town = world.game.clients[0].room.unwrap() as usize;
        let (x, y) = walk_pos(&world, 0);
        let (old, room, at) = enter_cellar(&mut world);
        let boss = countess(&world, room);
        let act = &world.act_slot(0).world;
        let origin = [0, 1].map(|axis| act.rooms.iter().filter(|r| r.level == CELLAR).map(|r| r.origin[axis] * 5).min().unwrap());
        assert_eq!([at[0] - origin[0], at[1] - origin[1]], offset, "map seed {seed}");
        assert_eq!(world.area.quests().unwrap().quest(int::TOWER).sp.a1q5.chests, [old]);

        visit(&mut world, town, [x as i32, y as i32]);
        assert_eq!(world.act_slot(0).world.clients[room], 0);
        // The eleventh vacant sample retires the room. Keep the chest unopened throughout.
        let retirement = (world.game.frame / 12 + 11) * 12;
        for frame in world.game.frame + 1..retirement {
            world.frame(frame, Default::default()).unwrap();
        }
        assert_eq!(world.act_slot(0).world.object(old).unwrap().mode, 0);
        assert!(world.area.quests().unwrap().unit(unit::OBJECT, old).is_some());
        step(&mut world);
        let act = &world.act_slot(0).world;
        assert!(act.freed.contains(&(retirement, room)));
        assert!(act.object_disposals.contains(&(retirement, old, CHEST, at, true)));
        assert!(act.unit_disposals.contains(&(retirement, boss, true)));
        assert!(act.object(old).is_none());
        let q = world.area.quests().unwrap();
        assert!(q.unit(unit::OBJECT, old).is_none());
        assert_eq!(q.quest(int::TOWER).sp.a1q5.chests, [old]);

        let (new, restored_room, position) = enter_cellar(&mut world);
        assert_ne!(old, new);
        assert_eq!((restored_room, position), (room, at));
        assert!(world.act_slot(0).world.object_restores.contains(&(new, room, CHEST, at)));
        assert_eq!(countess(&world, room), boss);
        let q = world.area.quests().unwrap();
        assert!(q.unit(unit::OBJECT, old).is_none());
        assert_eq!(q.quest(int::TOWER).sp.a1q5.chests, [old, new]);

        assert!(world.area.kill_scripted(boss, 0));
        step(&mut world);
        let tower = &world.area.quests().unwrap().quest(int::TOWER).sp.a1q5;
        assert!(tower.reward_distributed && tower.death_effect_played);
        assert_eq!(tower.chests, [old, new]);
        let combat = &world.area.st.combat;
        let launches: Vec<_> = combat.events.iter().filter_map(|event| match event {
            MissileEvent::Launch { missile: 332, guid, aim, .. } => Some((*guid, *aim)),
            _ => None,
        }).collect();
        assert_eq!(launches.len(), 1);
        let (missile, aim) = launches[0];
        assert_eq!(aim, (at[0], at[1]));
        assert_eq!(combat.missile_target_xy(missile), Some((new as i32, 0)));
    }
}
