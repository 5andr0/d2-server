use super::{Request, Seed, Seeds, Spawn, Target, game, hooks, int, monster, object, unit};
use crate::quest::{ObjectOperate, a4q2};

#[test]
fn seal_glow_failure_never_queues_a_second_placement() {
    #[derive(Default)]
    struct Sanctuary {
        neighbor: Option<u32>,
        attempts: usize,
    }

    impl Seeds for Sanctuary {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }

        fn nearby_room(&mut self, from: u32, x: i32, y: i32) -> Option<u32> {
            assert_eq!((from, x, y), (1, 61, 233));
            self.neighbor
        }

        fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
            let Spawn::Found { size: 3, mask: 0x3F11, distance: 14, inner } = spawn else { panic!() };
            assert_eq!(**inner, Spawn::Object { class: 0x83, room: Some(2), x: 61, y: 233, mode: 0 });
            self.attempts += 1;
            None
        }
    }

    let mut q = game(1, true, 108);
    let index = q.find(int::TERRORS_END).unwrap();
    let op = ObjectOperate { object: object(0x18A, 7, 0), ..ObjectOperate::default() };
    let mut world = Sanctuary::default();
    for (neighbor, attempts) in [(None, 0), (Some(2), 1)] {
        world.neighbor = neighbor;
        a4q2::seal_create_glow(&mut q, &op, 2, &mut world);
        assert_eq!(world.attempts, attempts);
        assert_eq!(q.list[index].sp.a4q2.seis, (61, 233));
        assert_eq!(q.list[index].sp.seals, [false; 5]);
        assert!(q.requests.is_empty());
        assert!(q.units.is_empty());
    }
}

struct RejectFirst {
    expected: Spawn,
    boss: Target,
    attempts: usize,
}

impl Seeds for RejectFirst {
    fn player_seed(&mut self, _client: usize) -> Option<&mut Seed> {
        None
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        assert_eq!(spawn, &self.expected);
        self.attempts += 1;
        (self.attempts == 2).then_some(self.boss)
    }
}

#[test]
fn seal_glow_retries_only_on_event_seven() {
    let mut q = game(1, true, 108);
    let index = q.find(int::TERRORS_END).unwrap();
    let glow = object(0x83, 7, 1);
    q.list[index].sp.a4q2.seis = (glow.x, glow.y);
    let boss = monster(312, 42);
    let mut world = RejectFirst {
        expected: Spawn::SuperUnique { super_unique: 0x25, room: glow.room, x: glow.x, y: glow.y },
        boss,
        attempts: 0,
    };

    hooks::object_event(&mut q, glow, Some(108), &mut world);
    assert_eq!(world.attempts, 1);
    assert_eq!(q.unit(unit::MONSTER, boss.guid), None);
    assert_eq!(q.requests, [
        Request::SetMode { unit: glow.unit(), mode: 2 },
        Request::SetEvent { unit: glow.unit(), event: 7, delay: 10 },
    ]);

    q.requests.clear();
    hooks::object_event(&mut q, Target { mode: 2, ..glow }, Some(108), &mut world);
    assert_eq!(world.attempts, 2);
    assert_eq!(q.unit(unit::MONSTER, boss.guid), Some(boss));
    assert!(q.requests.is_empty());
    assert_eq!(q.list[index].sp.seal_kills, 0);
}

#[test]
fn statue_retries_only_on_event_seven_and_records_one_ancient() {
    let mut q = game(1, true, 120);
    let index = q.find(int::RITE).unwrap();
    let statue = object(0x1DA, 8, 3);
    q.list[index].sp.a5q5.statue_mode = [3; 3];
    let boss = monster(0x21E, 43);
    let mut world = RejectFirst {
        expected: Spawn::SuperUnique { super_unique: 0x2D, room: statue.room, x: statue.x, y: statue.y },
        boss,
        attempts: 0,
    };

    hooks::object_event(&mut q, statue, Some(120), &mut world);
    assert_eq!(world.attempts, 1);
    assert_eq!(q.requests, [Request::SetEvent { unit: statue.unit(), event: 7, delay: 10 }]);
    assert_eq!(q.unit(unit::MONSTER, boss.guid), None);
    let rite = &q.list[index].sp.a5q5;
    assert_eq!(rite.statue_mode, [3; 3]);
    assert_eq!(rite.ancient_spawned, [false; 3]);
    assert_eq!(rite.ancient_guid, [0; 3]);
    assert_eq!((rite.spawned_count, rite.alive, rite.ancients_spawned), (0, 0, false));

    q.requests.clear();
    hooks::object_event(&mut q, statue, Some(120), &mut world);
    assert_eq!(world.attempts, 2);
    assert_eq!(q.requests, [Request::SetMode { unit: statue.unit(), mode: 4 }]);
    assert_eq!(q.unit(unit::MONSTER, boss.guid), Some(boss));
    let rite = &q.list[index].sp.a5q5;
    // Statue mode uses its class slot, while the Ancient is recorded in spawn order.
    assert_eq!(rite.statue_mode, [3, 4, 3]);
    assert_eq!(rite.ancient_spawned, [true, false, false]);
    assert_eq!(rite.ancient_guid, [boss.guid, 0, 0]);
    assert_eq!((rite.spawned_count, rite.alive, rite.ancients_spawned), (1, 1, true));
}
