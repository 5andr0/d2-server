//! The accepted-frame driver observes clients synchronously against fixed world snapshots.
//! The host handles outbound dispatch and callback execution.

use FrameEffect::*;
use PopulationStep::*;
use d2_server::{
    accepted_frame::{AcceptedFrameWorld, FrameEffect, run_accepted_frame},
    room_population::{ActiveRoom, LoadedAct, PopulationStep},
    room_retirement::IdleRoomWorld,
    unit_timers::{DelayedUnitTimers, TimerEdits, TimerError, TimerFamily, UnitTimer},
};

const ACT: usize = 3;
const ROOM: u8 = 7;
const UNIT: u16 = 41;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Effect(FrameEffect),
    Population(PopulationStep),
    DelayedQueue,
    Timer(u8),
    Saved(u16),
    Removed(u8),
}
use Event::*;

const DISPATCH_PREFIX: &[Event] = &[
    Effect(UpdateActEnvironments),
    Effect(UpdatePerformanceMetrics),
    Population(TryWandering),
    Population(SpawnPreparedEntrants),
    Population(RestoreInactive),
    Population(PopulateObjects),
    Population(SpawnActors),
    DelayedQueue,
];
const CLIENT_PHASE: &[Event] = &[
    Effect(UpdateClients),
    Effect(ProcessUnitUpdateFlags),
    Effect(FreePendingRoomDeletes),
];

#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    act_dirty: bool,
    room_flags: Option<(bool, bool)>,
    last_action: Option<u8>,
    idle_samples: i32,
    unit: Option<u16>,
}

struct World {
    label: i32,
    acts: [LoadedAct<usize, u8>; 1],
    timers: DelayedUnitTimers<u16, u8>,
    events: Vec<Event>,
    observations: Vec<(FrameEffect, Snapshot)>,
    unit: Option<u16>,
    idle_samples: i32,
    last_action: Option<u8>,
}

impl World {
    fn new(label: i32) -> Self {
        Self {
            label,
            acts: [LoadedAct {
                id: ACT,
                dirty: true,
                rooms: vec![ActiveRoom {
                    id: ROOM,
                    initialized: false,
                    inactive_restore_processed: false,
                }],
            }],
            timers: DelayedUnitTimers::default(),
            events: vec![],
            observations: vec![],
            unit: Some(UNIT),
            idle_samples: 10,
            last_action: None,
        }
    }

    fn arm(&mut self, now: i32, due: i32, action: u8) {
        let timer = UnitTimer {
            family: TimerFamily::Object,
            unit: UNIT,
            kind: 1,
            arg1: 0,
            arg2: 0,
            callback: action,
        };
        assert_eq!(self.timers.schedule(now, due, timer), Ok(due));
    }

    fn snapshot(&self) -> Snapshot {
        let act = &self.acts[0];
        Snapshot {
            act_dirty: act.dirty,
            room_flags: act
                .rooms
                .first()
                .map(|r| (r.initialized, r.inactive_restore_processed)),
            last_action: self.last_action,
            idle_samples: self.idle_samples,
            unit: self.unit,
        }
    }
}

impl AcceptedFrameWorld for World {
    type Act = usize;
    type Action = u8;

    fn apply(&mut self, frame: i32, effect: FrameEffect) {
        assert_eq!(frame, self.label);
        self.events.push(Effect(effect));
        if matches!(
            effect,
            UpdateClients | ProcessQuestTimers | FreeLoadedLevels | SweepGroundItems
        ) {
            let view = self.snapshot();
            self.observations.push((effect, view));
        }
    }

    fn population_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut [LoadedAct<usize, u8>],
        impl FnMut(&usize, &ActiveRoom<u8>, PopulationStep),
    ) {
        assert_eq!(frame, self.label);
        let events = &mut self.events;
        (
            &mut self.acts,
            move |act: &usize, room: &ActiveRoom<u8>, step| {
                assert_eq!((*act, room.id), (ACT, ROOM));
                events.push(Population(step));
            },
        )
    }

    fn delayed_timer_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut DelayedUnitTimers<u16, u8>,
        impl FnMut(&mut TimerEdits<'_, u16, u8>, UnitTimer<u16, u8>),
    ) {
        assert_eq!(frame, self.label);
        let events = &mut self.events;
        events.push(DelayedQueue);
        let last_action = &mut self.last_action;
        (
            &mut self.timers,
            move |_: &mut TimerEdits<'_, u16, u8>, timer: UnitTimer<u16, u8>| {
                assert_eq!(timer.unit, UNIT);
                *last_action = Some(timer.callback);
                events.push(Timer(timer.callback));
            },
        )
    }
}

impl IdleRoomWorld for World {
    type Room = u8;
    type Unit = u16;

    fn first_room(&self, act: usize) -> Option<u8> {
        if act == ACT {
            return self.acts[0].rooms.first().map(|r| r.id);
        }
        None
    }
    fn next_room(&self, room: u8) -> Option<u8> {
        assert_eq!(room, ROOM);
        None
    }
    fn has_clients(&self, room: u8) -> bool {
        assert_eq!(room, ROOM);
        false
    }
    fn idle_samples_mut(&mut self, room: u8) -> &mut i32 {
        assert_eq!(room, ROOM);
        &mut self.idle_samples
    }
    fn can_untile(&self, act: usize, room: u8) -> bool {
        assert_eq!((act, room), (ACT, ROOM));
        true
    }
    fn first_unit(&self, room: u8) -> Option<u16> {
        assert_eq!(room, ROOM);
        self.unit
    }
    fn next_unit(&self, unit: u16) -> Option<u16> {
        assert_eq!(unit, UNIT);
        None
    }
    fn save_or_detach(&mut self, unit: u16) {
        assert_eq!(self.unit.take(), Some(unit));
        self.events.push(Saved(unit));
    }
    fn remove_room(&mut self, act: usize, room: u8) {
        assert_eq!(act, ACT);
        assert_eq!(self.acts[0].rooms.pop().unwrap().id, room);
        self.events.push(Removed(room));
    }
}

fn populated(last_action: Option<u8>) -> Snapshot {
    Snapshot {
        act_dirty: false,
        room_flags: Some((true, true)),
        last_action,
        idle_samples: 10,
        unit: Some(UNIT),
    }
}

#[test]
fn ordinary_frames_expose_committed_population_and_due_timers_to_clients() {
    let mut world = World::new(1);
    world.arm(0, 1, 21);
    world.arm(0, 2, 22);
    run_accepted_frame(1, &mut world).unwrap();
    assert_eq!(
        world.events,
        [DISPATCH_PREFIX, &[Timer(21)], CLIENT_PHASE].concat()
    );
    assert_eq!(world.observations, [(UpdateClients, populated(Some(21)))]);

    world.label = 2;
    world.events.clear();
    world.observations.clear();
    run_accepted_frame(2, &mut world).unwrap();
    assert_eq!(
        world.events,
        [
            Effect(UpdateActEnvironments),
            Effect(UpdatePerformanceMetrics),
            DelayedQueue,
            Timer(22),
            Effect(UpdateClients),
            Effect(ProcessUnitUpdateFlags),
            Effect(FreePendingRoomDeletes),
        ]
    );
    assert_eq!(world.observations, [(UpdateClients, populated(Some(22)))]);
}

#[test]
fn all_periodic_stages_observe_the_same_live_room_in_source_order() {
    // All four maintenance periods coincide. The negative label also has a valid timer bucket.
    for frame in [0, 16_500, -264_000] {
        let mut world = World::new(frame);
        world.arm(frame - 1, frame, 8);
        run_accepted_frame(frame, &mut world).unwrap();
        let maintenance = [
            Effect(ProcessQuestTimers),
            Saved(UNIT),
            Removed(ROOM),
            Effect(FreeLoadedLevels),
            Effect(SweepGroundItems),
        ];
        assert_eq!(
            world.events,
            [DISPATCH_PREFIX, &[Timer(8)], CLIENT_PHASE, &maintenance].concat(),
            "frame {frame}"
        );
        let retired = || Snapshot {
            act_dirty: false,
            room_flags: None,
            last_action: Some(8),
            idle_samples: 11,
            unit: None,
        };
        assert_eq!(
            world.observations,
            [
                (UpdateClients, populated(Some(8))),
                (ProcessQuestTimers, populated(Some(8))),
                (FreeLoadedLevels, retired()),
                (SweepGroundItems, retired()),
            ],
            "frame {frame}"
        );
    }
}

#[test]
fn periodic_gates_select_literal_positive_and_signed_frame_labels() {
    let cases: &[(i32, &[Event])] = &[
        (11, &[Effect(FreeLoadedLevels)]),
        (12, &[Saved(UNIT), Removed(ROOM)]),
        (20, &[Effect(ProcessQuestTimers)]),
        (
            1500,
            &[
                Effect(ProcessQuestTimers),
                Saved(UNIT),
                Removed(ROOM),
                Effect(SweepGroundItems),
            ],
        ),
        (i32::MAX, &[]),
        (i32::MIN, &[]),
        (-64, &[]),
        (-192, &[Saved(UNIT), Removed(ROOM)]),
        (-320, &[Effect(ProcessQuestTimers)]),
        (-704, &[Effect(FreeLoadedLevels)]),
        (
            -24000,
            &[
                Effect(ProcessQuestTimers),
                Saved(UNIT),
                Removed(ROOM),
                Effect(SweepGroundItems),
            ],
        ),
    ];
    for &(frame, maintenance) in cases {
        let mut world = World::new(frame);
        run_accepted_frame(frame, &mut world).unwrap();
        assert_eq!(
            world.events,
            [DISPATCH_PREFIX, CLIENT_PHASE, maintenance].concat(),
            "frame {frame}"
        );
    }
}

#[test]
fn invalid_delayed_bucket_preserves_earlier_mutations_and_skips_clients_and_cleanup() {
    // -1500 would otherwise qualify for quests, retirement and ground cleanup.
    for frame in [-1, -1500, i32::MIN + 1] {
        let mut world = World::new(frame);
        world.arm(frame, 0, 9);
        assert_eq!(
            run_accepted_frame(frame, &mut world),
            Err(TimerError::InvalidBucket)
        );
        assert_eq!(world.events.as_slice(), DISPATCH_PREFIX);
        assert_eq!(world.snapshot(), populated(None));
        assert!(world.observations.is_empty());
        // Inspect the queue separately after the failure without replaying the world frame.
        let mut remaining = vec![];
        world
            .timers
            .dispatch(0, |_, timer| remaining.push(timer.callback))
            .unwrap();
        assert_eq!(remaining, [9]);
    }
}
