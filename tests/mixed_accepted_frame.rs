use FrameEffect::*;
use TimerFamily::*;
use d2_server::{
    accepted_frame::{FrameEffect, MixedAcceptedFrameWorld, run_mixed_accepted_frame},
    room_population::{ActiveRoom, LoadedAct, PopulationStep},
    room_retirement::IdleRoomWorld,
    unit_timers::{
        TimerError, TimerFamily, UnitTimer,
        mixed::{UnitTimerEdits, UnitTimerQueue},
    },
};

const ROOM: u8 = 7;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Record,
    ArmObject,
    MarkObject,
}
use Action::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Event {
    Effect(FrameEffect),
    Populated,
    Timer(TimerFamily, u8, Option<Action>),
    Clients { last: Option<u8>, marked: bool },
    IdleSample,
}
use Event::*;

type TimerEntry = UnitTimer<u8, Option<Action>>;

fn timer(family: TimerFamily, unit: u8, callback: Option<Action>) -> TimerEntry {
    UnitTimer {
        family,
        unit,
        kind: 1,
        arg1: 0,
        arg2: 0,
        callback,
    }
}

struct World {
    frame: i32,
    acts: [LoadedAct<usize, u8>; 1],
    timers: UnitTimerQueue<u8, Action>,
    populated: Option<(i32, u8)>,
    last: Option<u8>,
    marked: bool,
    idle: i32,
    events: Vec<Event>,
}

impl World {
    fn new(frame: i32) -> Self {
        Self {
            frame,
            acts: [LoadedAct {
                id: 0,
                dirty: true,
                rooms: vec![ActiveRoom {
                    id: ROOM,
                    initialized: false,
                    inactive_restore_processed: false,
                }],
            }],
            timers: UnitTimerQueue::default(),
            populated: None,
            last: None,
            marked: false,
            idle: 0,
            events: vec![],
        }
    }
}

impl MixedAcceptedFrameWorld for World {
    type Act = usize;
    type Action = Action;

    fn apply(&mut self, frame: i32, effect: FrameEffect) {
        assert_eq!(frame, self.frame);
        self.events.push(match effect {
            UpdateClients => Clients {
                last: self.last,
                marked: self.marked,
            },
            other => Effect(other),
        });
    }

    fn population_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut [LoadedAct<usize, u8>],
        impl FnMut(&usize, &ActiveRoom<u8>, PopulationStep),
    ) {
        assert_eq!(frame, self.frame);
        let populated = &mut self.populated;
        let events = &mut self.events;
        (
            &mut self.acts,
            move |_: &usize, room: &ActiveRoom<u8>, step| {
                if step == PopulationStep::SpawnActors {
                    *populated = Some((frame, room.id));
                    events.push(Populated);
                }
            },
        )
    }

    fn mixed_timer_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut UnitTimerQueue<u8, Action>,
        impl FnMut(&mut UnitTimerEdits<'_, u8, Action>, &TimerEntry),
    ) {
        assert_eq!(frame, self.frame);
        let act = &self.acts[0];
        let populated = &self.populated;
        let events = &mut self.events;
        let last = &mut self.last;
        let marked = &mut self.marked;
        (
            &mut self.timers,
            move |edits: &mut UnitTimerEdits<'_, u8, Action>, entry: &TimerEntry| {
                let room = &act.rooms[0];
                assert!(!act.dirty && room.initialized && room.inactive_restore_processed);
                assert_eq!(*populated, Some((frame, room.id)));
                *last = Some(entry.unit);
                events.push(Timer(entry.family, entry.unit, entry.callback));
                match entry.callback {
                    Some(ArmObject) => edits
                        .trigger(timer(Object, room.id, Some(MarkObject)))
                        .unwrap(),
                    Some(MarkObject) => {
                        assert_eq!((entry.family, entry.unit), (Object, room.id));
                        *marked = true;
                    }
                    None | Some(Record) => {}
                }
            },
        )
    }
}

impl IdleRoomWorld for World {
    type Room = u8;
    type Unit = u8;

    fn first_room(&self, act: usize) -> Option<u8> {
        (act == self.acts[0].id).then_some(ROOM)
    }
    fn next_room(&self, _: u8) -> Option<u8> {
        None
    }
    fn has_clients(&self, _: u8) -> bool {
        false
    }
    fn idle_samples_mut(&mut self, room: u8) -> &mut i32 {
        assert_eq!(room, ROOM);
        self.events.push(IdleSample);
        &mut self.idle
    }
    fn can_untile(&self, _: usize, _: u8) -> bool {
        unreachable!()
    }
    fn first_unit(&self, _: u8) -> Option<u8> {
        unreachable!()
    }
    fn next_unit(&self, _: u8) -> Option<u8> {
        unreachable!()
    }
    fn save_or_detach(&mut self, _: u8) {
        unreachable!()
    }
    fn remove_room(&mut self, _: usize, _: u8) {
        unreachable!()
    }
}

#[test]
fn each_family_runs_recurring_then_due_callbacks_between_population_and_clients() {
    let mut world = World::new(1);
    for family in [Item, Object, Monster, Player, Missile] {
        world.timers.trigger(timer(family, 1, None)).unwrap();
        world
            .timers
            .schedule(0, 1, timer(family, 3, Some(Record)))
            .unwrap();
        // Shares frame 1's timer bucket and sits between its two due entries.
        world
            .timers
            .schedule(0, 65, timer(family, 5, None))
            .unwrap();
        world
            .timers
            .trigger(timer(family, 2, Some(Record)))
            .unwrap();
        world.timers.schedule(0, 1, timer(family, 4, None)).unwrap();
    }
    run_mixed_accepted_frame(1, &mut world).unwrap();
    assert_eq!(
        world.events,
        [
            Effect(UpdateActEnvironments),
            Effect(UpdatePerformanceMetrics),
            Populated,
            Timer(Missile, 2, Some(Record)),
            Timer(Missile, 1, None),
            Timer(Missile, 3, Some(Record)),
            Timer(Missile, 4, None),
            Timer(Player, 2, Some(Record)),
            Timer(Player, 1, None),
            Timer(Player, 3, Some(Record)),
            Timer(Player, 4, None),
            Timer(Monster, 2, Some(Record)),
            Timer(Monster, 1, None),
            Timer(Monster, 3, Some(Record)),
            Timer(Monster, 4, None),
            Timer(Object, 2, Some(Record)),
            Timer(Object, 1, None),
            Timer(Object, 3, Some(Record)),
            Timer(Object, 4, None),
            Timer(Item, 2, Some(Record)),
            Timer(Item, 1, None),
            Timer(Item, 3, Some(Record)),
            Timer(Item, 4, None),
            Clients {
                last: Some(4),
                marked: false
            },
            Effect(ProcessUnitUpdateFlags),
            Effect(FreePendingRoomDeletes),
        ]
    );
}

#[test]
fn clients_see_the_later_family_callback_armed_for_the_populated_room() {
    let mut world = World::new(1);
    world
        .timers
        .schedule(0, 1, timer(Player, 9, Some(ArmObject)))
        .unwrap();
    run_mixed_accepted_frame(1, &mut world).unwrap();
    assert_eq!(
        world.events,
        [
            Effect(UpdateActEnvironments),
            Effect(UpdatePerformanceMetrics),
            Populated,
            Timer(Player, 9, Some(ArmObject)),
            Timer(Object, ROOM, Some(MarkObject)),
            Clients {
                last: Some(ROOM),
                marked: true
            },
            Effect(ProcessUnitUpdateFlags),
            Effect(FreePendingRoomDeletes),
        ]
    );
}

#[test]
fn invalid_mixed_bucket_keeps_population_and_stops_before_recurring_callbacks() {
    let mut world = World::new(-1500);
    world.timers.trigger(timer(Missile, 1, None)).unwrap();
    assert_eq!(
        run_mixed_accepted_frame(-1500, &mut world),
        Err(TimerError::InvalidBucket)
    );
    assert_eq!(
        world.events,
        [
            Effect(UpdateActEnvironments),
            Effect(UpdatePerformanceMetrics),
            Populated
        ]
    );
    let act = &world.acts[0];
    let room = &act.rooms[0];
    assert!(!act.dirty && room.initialized && room.inactive_restore_processed);
    assert_eq!(world.populated, Some((-1500, ROOM)));
    assert_eq!(world.idle, 0);
}

#[test]
fn valid_negative_mixed_frame_reaches_all_signed_maintenance_gates_in_order() {
    let mut world = World::new(-264_000);
    world.timers.trigger(timer(Player, 1, None)).unwrap();
    world
        .timers
        .schedule(-264_001, -264_000, timer(Player, 2, Some(Record)))
        .unwrap();
    run_mixed_accepted_frame(-264_000, &mut world).unwrap();
    assert_eq!(
        world.events,
        [
            Effect(UpdateActEnvironments),
            Effect(UpdatePerformanceMetrics),
            Populated,
            Timer(Player, 1, None),
            Timer(Player, 2, Some(Record)),
            Clients {
                last: Some(2),
                marked: false
            },
            Effect(ProcessUnitUpdateFlags),
            Effect(FreePendingRoomDeletes),
            Effect(ProcessQuestTimers),
            IdleSample,
            Effect(FreeLoadedLevels),
            Effect(SweepGroundItems),
        ]
    );
    assert_eq!(world.idle, 1);
}

#[path = "support/ground_item_sweep.rs"]
mod ground_item_sweep;
