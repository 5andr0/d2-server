use super::{Quests, Request, Seed, Seeds, Spawn, Target, World, game, int, monster, object, place, qs, real, unit};
use crate::quest::{ObjectOperate, a2q4, ev};

const PORTAL_GUID: u32 = 77;

struct Placement {
    expected: Spawn,
    attempts: usize,
    result: Option<Target>,
}

impl Seeds for Placement {
    fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
        None
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        assert_eq!(*spawn, self.expected);
        self.attempts += 1;
        self.result
    }
}

fn check_placement(q: &Quests, placement: &Placement, attempts: usize) {
    assert_eq!(placement.attempts, attempts);
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(_))));
    assert_eq!(q.unit(unit::OBJECT, PORTAL_GUID), placement.result);
}

#[test]
fn andariel_attempts_once_at_the_first_matching_player_at_counter_ten() {
    for result in [None, Some(object(0x3B, PORTAL_GUID, 1))] {
        let mut q = game(3, false, 37);
        place(&mut q, 0, 36, 2);
        // The newest player in bucket 2 precedes the other eligible player.
        q.players[2].guid = 130;
        (q.players[2].x, q.players[2].y) = (100, 200);
        let andariel = monster(156, 0x99);
        assert!(q.attach(andariel.guid, int::ANDARIEL));
        q.on_monster_killed(andariel, Some(1), None, &mut World::new(3));

        let expected = Spawn::Portal { class: 0x3B, room: Some(1), x: 100, y: 200, level: 1, mode: 0 };
        let mut placement = Placement { expected, attempts: 0, result };
        for counter in 2..=12 {
            q.process_timers(&mut placement);
            q.process_timers(&mut placement);
            assert_eq!(q.quest(int::ANDARIEL).sp.a1q6.death_counter, counter);
            assert_eq!(placement.attempts, usize::from(counter >= 10));
        }
        assert!(q.timers.is_empty());
        assert_eq!(q.quest(int::ANDARIEL).prev, 3);
        check_placement(&q, &placement, 1);
    }
}

#[test]
fn journal_retries_the_canyon_search_only_on_another_matching_message() {
    let mut q = game(1, false, a2q4::ARCANE_SANCTUARY);
    (q.players[0].x, q.players[0].y) = (98, 201);
    let journal = object(357, 42, 2);
    a2q4::read_horazons_journal(&mut q, &ObjectOperate { object: journal, ..Default::default() });
    let portal = Spawn::Portal { class: 0x3C, room: Some(1), x: 98, y: 201, level: 0x2E, mode: 0 };
    let expected = Spawn::Found { size: 2, mask: 0xBE11, distance: 8, inner: Box::new(portal) };
    let mut placement = Placement { expected, attempts: 0, result: None };

    q.on_npc_gossip(0, Some(journal), 0x18C, &mut placement);
    check_placement(&q, &placement, 1);
    assert_eq!(q.quest(int::ARCANE).prev, 5);
    assert!(q.qget(0, real::ARCANE, qs::JUST_COMPLETED));
    assert!(!q.quest(int::ARCANE).sp.a2q4.portal_spawned);
    assert!(!q.game_flag(real::ARCANE, qs::JUST_COMPLETED));

    q.players[0].room = Some(2);
    q.on_npc_gossip(0, Some(journal), 0x18C, &mut placement);
    check_placement(&q, &placement, 1);
    q.players[0].room = journal.room;
    placement.result = Some(object(0x3C, PORTAL_GUID, 1));
    q.on_npc_gossip(0, Some(journal), 0x18C, &mut placement);
    assert!(q.quest(int::ARCANE).sp.a2q4.portal_spawned);
    assert!(q.game_flag(real::ARCANE, qs::JUST_COMPLETED));
    q.on_npc_gossip(0, Some(journal), 0x18C, &mut placement);
    check_placement(&q, &placement, 2);
}

#[test]
fn tyrael_retries_on_dialogue_and_locks_only_after_portal_success() {
    let mut q = game(1, false, 0x49);
    (q.players[0].x, q.players[0].y) = (101, 202);
    let tombs = q.find(int::TOMBS).unwrap();
    q.list[tombs].state = 3;
    q.list[tombs].clear(ev::NPC_DEACTIVATE);
    let tyrael = monster(0xFB, 42);
    let expected = Spawn::Portal { class: 0x3B, room: Some(1), x: 101, y: 202, level: 0x28, mode: 0 };
    let mut placement = Placement { expected, attempts: 0, result: None };

    q.on_npc_gossip(0, Some(tyrael), 0x12E, &mut placement);
    check_placement(&q, &placement, 1);
    let quest = q.quest(int::TOMBS);
    assert_eq!(quest.state, 3);
    assert!(!quest.has(ev::NPC_DEACTIVATE));
    assert!(!quest.sp.a2q6.tyrael_portal_spawn_lock && !quest.sp.a2q6.tyrael_portal_flag);
    assert!(!quest.sp.a2q6.portal_spawn_in_progress);
    assert_eq!(q.rec(0)[usize::from(real::TOMBS)], 0);
    assert!(q.requests.is_empty());

    placement.result = Some(object(0x3B, PORTAL_GUID, 1));
    q.on_npc_gossip(0, Some(tyrael), 0x12E, &mut placement);
    let quest = q.quest(int::TOMBS);
    assert_eq!(quest.state, 4);
    assert!(quest.has(ev::NPC_DEACTIVATE));
    assert!(quest.sp.a2q6.tyrael_portal_spawn_lock && quest.sp.a2q6.tyrael_portal_flag);
    assert!(!quest.sp.a2q6.portal_spawn_in_progress);
    assert!(q.qget(0, real::TOMBS, qs::JUST_COMPLETED) && q.qget(0, real::TOMBS, qs::STEP3));
    q.on_npc_gossip(0, Some(tyrael), 0x12E, &mut placement);
    check_placement(&q, &placement, 2);
    assert_eq!(q.requests, [Request::SetClientStatus { client: 0, status: 2 }]);
}
