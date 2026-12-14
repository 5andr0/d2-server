//! The last seal and the last seal boss clear the Sanctuary through different dispatch paths.

use super::super::{operate_world_object, relocate};
use super::{LiveWorld, admit_pair, player, quest_timer_tests::populate, step};
use crate::{
    monster::{ai::{UNIT_MONSTER, mode}, live::quest_hooks},
    preset_resources::act45::{CHAOS_SANCTUARY, RIVER_OF_FLAME},
    quest::{Request, a4q2, int},
    world::{generated::COMMITTED_MAP_SEED, object_effects::apply_quest_object_request},
};

const DIABLO: i32 = 0xf3;
const PLAIN_SEAL: i32 = 0x189;

fn open_seal(world: &mut LiveWorld, class: i32) {
    let act = &world.act_slot(3).world;
    let seal = act.objects.iter().find(|o| o.class == class).unwrap();
    let (guid, room, at) = (seal.guid, act.global_room(seal.room), seal.position);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, at)).unwrap().unwrap();
    world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 0, guid)).unwrap().unwrap();
    assert!(world.area.quests().unwrap().quest(int::TERRORS_END).sp.seals[(class - 0x188) as usize]);
}

fn wait_for_bosses(world: &mut LiveWorld) -> [u32; 3] {
    // Allow the glow events to retry placement on occupied ground.
    for _ in 0..130 {
        step(world);
        let st = &world.area.st;
        let bosses = [0x24, 0x25, 0x26].map(|boss| {
            st.units.iter()
                .find(|u| u.kind == UNIT_MONSTER && st.combat.monskill.boss_no.get(&u.id) == Some(&boss))
                .map(|u| u.guid)
        });
        if let [Some(first), Some(second), Some(third)] = bosses {
            return [first, second, third];
        }
    }
    panic!("expected all three seal bosses");
}

fn hostiles(world: &LiveWorld, level: i32) -> Vec<usize> {
    world.area.st.units.iter()
        .filter(|u| u.kind == UNIT_MONSTER && !u.dead() && u.class_id != DIABLO)
        .filter(|u| u.room.and_then(|r| world.room_level(r as usize)) == Some(level) && world.area.unit_alignment(u.id) == 0)
        .map(|u| u.id as usize)
        .collect()
}

fn after_two_bosses(boss_last: bool) -> (LiveWorld, u32) {
    let mut hero = player(1, b"Hero", 0);
    hero.act = 3;
    let (mut world, _) = admit_pair(hero, player(2, b"Witness", 0), COMMITTED_MAP_SEED);
    assert!(world.acts[0].is_some() && world.act_slot(3).world.room_base > 0);
    populate(&mut world, 3, CHAOS_SANCTUARY);
    for class in [0x188, 0x18a, 0x18b, 0x18c] {
        open_seal(&mut world, class);
    }
    if boss_last {
        open_seal(&mut world, PLAIN_SEAL);
    }
    let [first, second, third] = wait_for_bosses(&mut world);
    for guid in [first, second] {
        assert!(world.area.kill_scripted(guid, 0));
    }
    (world, third)
}

fn check_cleanup(boss_last: bool) {
    let (mut world, third) = after_two_bosses(boss_last);
    if !boss_last {
        assert!(world.area.kill_scripted(third, 0));
    }
    assert!(!a4q2::all_seals_activated(world.area.quests().unwrap()));

    // Keep a hostile in another Act IV level, a friendly monster, a corpse and
    // an already present Diablo alongside the monsters that should enter Death.
    populate(&mut world, 3, RIVER_OF_FLAME);
    let river = hostiles(&world, RIVER_OF_FLAME).into_iter().next().expect("River of Flame hostile");
    let mut targets = hostiles(&world, CHAOS_SANCTUARY);
    targets.retain(|&i| world.area.st.units[i].guid != third);
    let friendly = targets.pop().expect("monster to befriend");
    let corpse = targets.pop().expect("monster to kill before cleanup");
    let first_room = world.area.st.units[targets[0]].room;
    assert!(targets.iter().any(|&i| world.area.st.units[i].room != first_room));
    let unit = &world.area.st.units[friendly];
    let (room, (x, y)) = (unit.room, unit.pos);
    let diablo = world.spawn_quest_monster(DIABLO, room, x, y).unwrap();
    let diablo = world.area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == diablo).unwrap();
    assert_eq!(world.area.st.units[diablo].room.and_then(|r| world.room_level(r as usize)), Some(CHAOS_SANCTUARY));
    assert!(quest_hooks::set_alignment(&mut world.area.st, friendly as u32, 1, false));
    let guid = world.area.st.units[corpse].guid;
    assert!(world.area.kill_quest_monster(guid, true));

    let cleanup = Request::KillLevelMonsters { level: CHAOS_SANCTUARY, except_class: DIABLO };
    if boss_last {
        assert!(world.area.kill_scripted(third, 0));
        assert!(world.area.quests().unwrap().requests.contains(&cleanup));
        step(&mut world);
    } else {
        open_seal(&mut world, PLAIN_SEAL);
    }
    let q = world.area.quests().unwrap();
    assert!(a4q2::all_seals_activated(q));
    assert_eq!(q.quest(int::TERRORS_END).sp.seal_kills, 3);
    assert!(!q.requests.contains(&cleanup));
    let units = &world.area.st.units;
    for i in targets {
        assert_eq!(units[i].mode, mode::DEATH, "monster {}", units[i].guid);
    }
    assert_eq!(units[corpse].mode, mode::DEAD);
    for i in [diablo, friendly, river] {
        assert!(!units[i].dead(), "monster {}", units[i].guid);
    }

    // With no eligible monsters left, only the owner can consume the request.
    assert!(hostiles(&world, CHAOS_SANCTUARY).is_empty());
    for (act, slot) in world.acts.iter_mut().enumerate() {
        if let Some(slot) = slot {
            let handled = apply_quest_object_request(&mut slot.world, &mut world.area, &mut world.game, &cleanup).unwrap();
            assert_eq!(handled, act == 3);
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn live_last_boss_clears_in_room_order_before_the_next_timer() {
    use crate::monster::live::Event;

    let (mut world, third) = after_two_bosses(true);
    let act = &world.act_slot(3).world;
    let units = &world.area.st.units;
    let mut targets = hostiles(&world, CHAOS_SANCTUARY);
    targets.retain(|&id| units[id].guid != third);
    targets.sort_by_key(|&id| {
        let u = &units[id];
        let local = act.local_room(u.room.unwrap() as usize).unwrap();
        (act.act.iter().position(|&room| room == local).unwrap(), std::cmp::Reverse(u.room_link))
    });
    assert!(targets.iter().any(|&id| units[id].room != units[targets[0]].room));

    let start = world.area.st.events.len();
    assert!(world.area.kill_scripted_with_game(third, 0, Some(&mut world.game)));
    let deaths: Vec<_> = world.area.st.events[start..].iter().filter_map(|event| match event {
        Event::Mode { unit, mode: mode::DEATH, .. } if targets.contains(&(*unit as usize)) => Some(*unit as usize),
        _ => None,
    }).collect();
    assert_eq!(deaths, targets);
    let q = world.area.quests().unwrap();
    assert!(a4q2::all_seals_activated(q));
    assert!(!q.requests.iter().any(|r| matches!(r, Request::KillLevelMonsters { .. })));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn last_boss_clears_the_sanctuary_through_the_frame_queue() {
    check_cleanup(true);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn last_seal_clears_the_sanctuary_during_operation() {
    check_cleanup(false);
}
