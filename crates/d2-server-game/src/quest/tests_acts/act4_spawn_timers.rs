use super::{Request, Seed, Seeds, Spawn, Target, game, int, monster, object, unit};
use crate::quest::a4q2;

struct Placement {
    target: Target,
    radii: Vec<i32>,
    accept: Option<i32>,
}

impl Seeds for Placement {
    fn player_seed(&mut self, _client: usize) -> Option<&mut Seed> {
        None
    }

    fn room_at(&mut self, act: u8, x: i32, y: i32) -> Option<u32> {
        assert_eq!((act, x, y), (3, self.target.x, self.target.y));
        self.target.room
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        let Spawn::MonsterAt { radius, .. } = *spawn else { panic!("unexpected spawn {spawn:?}") };
        let Target { class, room, x, y, mode, .. } = self.target;
        assert_eq!(spawn, &Spawn::MonsterAt { class, room, x, y, mode, radius, flags: 0 });
        self.radii.push(radius);
        (self.accept == Some(radius)).then_some(self.target)
    }
}

#[test]
fn izual_spirit_consumes_the_death_location_once_even_if_placement_fails() {
    for (accept, radii) in [(None, vec![-1, 3, 5]), (Some(3), vec![-1, 3]), (Some(5), vec![-1, 3, 5])] {
        let mut q = game(1, false, 105);
        let index = q.find(int::FALLEN_ANGEL).unwrap();
        let izual = monster(256, 7);
        let spirit = Target { room: Some(301), mode: 8, ..monster(0x196, 8) };
        let mut world = Placement { target: spirit, radii: Vec::new(), accept };
        assert!(q.attach(izual.guid, int::FALLEN_ANGEL));
        q.on_monster_killed(izual, Some(0), None, &mut world);

        for _ in 0..3 {
            q.process_timers(&mut world);
        }
        assert!(world.radii.is_empty());
        assert!(q.list[index].sp.a4q1.spawn_timer_added);
        q.process_timers(&mut world);
        let data = &q.list[index].sp.a4q1;
        assert!(!data.izual_location_set && !data.spawn_timer_added);
        assert!(q.timers.is_empty());
        assert_eq!(world.radii, radii);
        assert_eq!(q.unit(unit::MONSTER, spirit.guid), accept.map(|_| spirit));
        assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(_))));
    }
}

#[test]
fn diablo_retries_only_on_the_next_due_timer_and_initializes_once() {
    let mut q = game(1, true, 108);
    let index = q.find(int::TERRORS_END).unwrap();
    let start = object(0xFF, 7, 0);
    q.units.insert(start.unit(), start);
    q.list[index].sp.seals = [true; 5];
    q.list[index].sp.seal_kills = 3;
    a4q2::init_diablo_start_point(&mut q, Some(start));
    q.requests.clear();
    let diablo = monster(0xF3, 8);
    let mut world = Placement { target: diablo, radii: Vec::new(), accept: None };

    // A one-tick timeout fires every second tick, strictly after the deadline.
    for _ in 0..19 {
        q.process_timers(&mut world);
    }
    assert_eq!(q.list[index].sp.kill_tick, 9);
    assert!(world.radii.is_empty());
    q.process_timers(&mut world);
    assert_eq!(world.radii, [-1, 5, 10]);
    let sp = &q.list[index].sp;
    assert_eq!(sp.kill_tick, 10);
    assert!(sp.waiting_spawn && sp.spawn_started && !sp.a4q2.diablo_spawned);
    assert_eq!(q.unit(unit::MONSTER, diablo.guid), None);
    assert!(q.requests.is_empty());
    assert_eq!(q.timers.len(), 1);
    assert_eq!(q.timers[0].ticks, q.tick + 1);

    world.accept = Some(5);
    q.process_timers(&mut world);
    assert_eq!(q.list[index].sp.kill_tick, 10);
    assert_eq!(world.radii, [-1, 5, 10]);
    q.process_timers(&mut world);
    assert_eq!(world.radii, [-1, 5, 10, -1, 5]);
    let sp = &q.list[index].sp;
    assert_eq!(sp.kill_tick, 11);
    assert!(!sp.waiting_spawn && !sp.spawn_started && sp.a4q2.diablo_spawned);
    assert!(q.timers.is_empty());
    assert_eq!(q.unit(unit::MONSTER, diablo.guid), Some(diablo));
    assert_eq!(q.requests, [Request::InitFlags { unit: diablo.unit() }]);
}
