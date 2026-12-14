use std::cell::{Cell, RefCell};

use d2_server::room_retirement::{IdleRoomWorld, retire_idle_rooms};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Unit(usize, usize); // Room and room-local unit ID.

#[derive(Debug, Eq, PartialEq)]
enum Event {
    Act(usize),
    Eligibility(usize, usize),
    Save(Unit),
    Remove(usize, usize),
}

struct Room {
    occupied: bool,
    samples: i32,
    eligible: bool,
    units: Vec<Unit>,
}

#[derive(Default)]
struct World {
    acts: [Vec<usize>; 5],
    rooms: Vec<Option<Room>>,
    events: RefCell<Vec<Event>>,
    last_room_link: Cell<Option<usize>>,
    last_unit_link: Cell<Option<Unit>>,
    on_first_save: Option<fn(&mut World, Unit)>,
}

impl World {
    fn add_room(&mut self, act: usize, samples: i32, unit_count: usize) -> usize {
        let id = self.rooms.len();
        self.acts[act].push(id);
        self.rooms.push(Some(Room {
            occupied: false,
            samples,
            eligible: true,
            units: (0..unit_count).map(|local| Unit(id, local)).collect(),
        }));
        id
    }

    fn room(&self, id: usize) -> &Room {
        self.rooms[id].as_ref().expect("room must still be live")
    }

    fn room_mut(&mut self, id: usize) -> &mut Room {
        self.rooms[id].as_mut().expect("room must still be live")
    }

    fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(self.events.get_mut())
    }
}

fn successor<T: Copy + Eq>(list: &[T], current: T) -> Option<T> {
    let index = list
        .iter()
        .position(|&id| id == current)
        .expect("live list member");
    list.get(index + 1).copied()
}

impl IdleRoomWorld for World {
    type Room = usize;
    type Unit = Unit;

    fn first_room(&self, act: usize) -> Option<usize> {
        self.events.borrow_mut().push(Event::Act(act));
        self.acts[act].first().copied()
    }

    fn next_room(&self, room: usize) -> Option<usize> {
        self.last_room_link.set(Some(room));
        let rooms = self
            .acts
            .iter()
            .find(|list| list.contains(&room))
            .expect("live room");
        successor(rooms, room)
    }

    fn has_clients(&self, room: usize) -> bool {
        assert_eq!(
            self.last_room_link.take(),
            Some(room),
            "read the successor before sampling"
        );
        self.room(room).occupied
    }

    fn idle_samples_mut(&mut self, room: usize) -> &mut i32 {
        &mut self.room_mut(room).samples
    }

    fn can_untile(&self, act: usize, room: usize) -> bool {
        assert!(self.acts[act].contains(&room));
        self.events.borrow_mut().push(Event::Eligibility(act, room));
        self.room(room).eligible
    }

    fn first_unit(&self, room: usize) -> Option<Unit> {
        self.room(room).units.first().copied()
    }

    fn next_unit(&self, unit: Unit) -> Option<Unit> {
        self.last_unit_link.set(Some(unit));
        successor(&self.room(unit.0).units, unit)
    }

    fn save_or_detach(&mut self, unit: Unit) {
        assert_eq!(
            self.last_unit_link.take(),
            Some(unit),
            "read the successor before saving"
        );
        let units = &mut self.room_mut(unit.0).units;
        let index = units.iter().position(|&id| id == unit).expect("live unit");
        units.remove(index);
        self.events.get_mut().push(Event::Save(unit));
        if let Some(callback) = self.on_first_save.take() {
            callback(self, unit);
        }
    }

    fn remove_room(&mut self, act: usize, room: usize) {
        assert!(
            self.room(room).units.is_empty(),
            "detachment must finish first"
        );
        let rooms = &mut self.acts[act];
        let index = rooms
            .iter()
            .position(|&id| id == room)
            .expect("live act member");
        rooms.remove(index);
        self.rooms[room].take().unwrap();
        self.events.get_mut().push(Event::Remove(act, room));
    }
}

#[test]
fn accepted_frame_uses_signed_cadence_through_rollover() {
    let mut world = World::default();
    let room = world.add_room(4, 0, 0);
    for (frame, due) in [
        (11, false),
        (12, true),
        (13, false),
        (0x7fff_fff8, true),
        (0x8000_0004, false),
        (0x8000_0008, true),
        (0xffff_fff4, true),
        (u32::MAX, false),
        (0, true),
        (1, false),
    ] {
        let before = world.room(room).samples;
        retire_idle_rooms(frame, &mut world);
        assert_eq!(
            world.room(room).samples,
            before + i32::from(due),
            "{frame:#x}"
        );
        let visits: Vec<_> = if due {
            (0..5).map(Event::Act).collect()
        } else {
            Vec::new()
        };
        assert_eq!(world.take_events(), visits, "{frame:#x}");
    }
}

#[test]
fn occupied_sample_restarts_the_eleven_vacant_sample_wait() {
    let mut world = World::default();
    let room = world.add_room(1, 10, 0);
    world.room_mut(room).occupied = true;
    retire_idle_rooms(11, &mut world);
    assert_eq!(world.room(room).samples, 10);
    assert!(world.take_events().is_empty());
    retire_idle_rooms(12, &mut world);
    assert_eq!(world.room(room).samples, 0);
    world.room_mut(room).occupied = false;
    for sample in 1..=10 {
        retire_idle_rooms(12 + 12 * sample, &mut world);
        assert_eq!(world.room(room).samples, sample as i32);
    }
    assert!(
        world
            .take_events()
            .iter()
            .all(|e| matches!(e, Event::Act(_)))
    );
    retire_idle_rooms(144, &mut world);
    assert_eq!(
        world.take_events(),
        [
            Event::Act(0),
            Event::Act(1),
            Event::Eligibility(1, room),
            Event::Remove(1, room),
            Event::Act(2),
            Event::Act(3),
            Event::Act(4),
        ]
    );
}

#[test]
fn refused_room_keeps_units_and_is_rechecked_on_the_next_sweep() {
    let mut world = World::default();
    let room = world.add_room(0, 10, 1);
    world.room_mut(room).eligible = false;
    retire_idle_rooms(24, &mut world);
    assert_eq!(world.room(room).samples, 11);
    assert_eq!(world.room(room).units, [Unit(room, 0)]);
    assert_eq!(
        world.take_events(),
        [
            Event::Act(0),
            Event::Eligibility(0, room),
            Event::Act(1),
            Event::Act(2),
            Event::Act(3),
            Event::Act(4),
        ]
    );
    world.room_mut(room).eligible = true;
    retire_idle_rooms(25, &mut world);
    assert!(world.take_events().is_empty());
    retire_idle_rooms(36, &mut world);
    assert_eq!(
        world.take_events(),
        [
            Event::Act(0),
            Event::Eligibility(0, room),
            Event::Save(Unit(room, 0)),
            Event::Remove(0, room),
            Event::Act(1),
            Event::Act(2),
            Event::Act(3),
            Event::Act(4),
        ]
    );
}

#[test]
fn signed_idle_counter_wraps_before_threshold_comparison() {
    let mut world = World::default();
    let room = world.add_room(3, i32::MAX - 1, 0);
    world.room_mut(room).eligible = false;
    retire_idle_rooms(12, &mut world);
    assert_eq!(world.room(room).samples, i32::MAX);
    assert_eq!(
        world.take_events(),
        [
            Event::Act(0),
            Event::Act(1),
            Event::Act(2),
            Event::Act(3),
            Event::Eligibility(3, room),
            Event::Act(4),
        ]
    );
    world.room_mut(room).eligible = true;
    for (frame, expected) in [(24, i32::MIN), (36, i32::MIN + 1)] {
        retire_idle_rooms(frame, &mut world);
        assert_eq!(world.room(room).samples, expected);
        assert_eq!(
            world.take_events(),
            (0..5).map(Event::Act).collect::<Vec<_>>()
        );
    }
}

#[test]
fn callbacks_preserve_immediate_successors_and_observe_later_links_live() {
    use Event::*;
    let mut world = World::default();
    let a = world.add_room(0, 10, 4);
    let b = world.add_room(0, 10, 0);
    let c = world.add_room(0, 10, 0);
    let d = world.add_room(0, 10, 1);
    let e = world.add_room(2, 10, 0);
    let f = world.add_room(4, 10, 1);

    world.on_first_save = Some(|w, Unit(room, local)| {
        assert_eq!(local, 0);
        // Current unit has gone. Its cached successor remains first, but the
        // next two live units exchange places before that successor is visited.
        w.room_mut(room).units.swap(1, 2);

        // A,B,C,D -> B,D,C,A. A now has no successor. B stays live, and its
        // successor is now D. Removal of A leaves a finite list B,D,C.
        assert_eq!(w.acts[0][0], room);
        w.acts[0].rotate_left(1);
        w.acts[0].swap(1, 2);
        let refused = w.acts[0][2];
        w.room_mut(refused).eligible = false;
    });
    retire_idle_rooms(12, &mut world);
    assert_eq!(
        world.take_events(),
        [
            Act(0),
            Eligibility(0, a),
            Save(Unit(a, 0)),
            Save(Unit(a, 1)),
            Save(Unit(a, 3)),
            Save(Unit(a, 2)),
            Remove(0, a),
            Eligibility(0, b),
            Remove(0, b),
            Eligibility(0, d),
            Save(Unit(d, 0)),
            Remove(0, d),
            Eligibility(0, c),
            Act(1),
            Act(2),
            Eligibility(2, e),
            Remove(2, e),
            Act(3),
            Act(4),
            Eligibility(4, f),
            Save(Unit(f, 0)),
            Remove(4, f),
        ]
    );
    assert_eq!(world.acts[0], [c]);
    assert_eq!(world.room(c).samples, 11);
}
