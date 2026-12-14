use std::cell::RefCell;

use RestoreEffect::{BindShrineRow, ScheduleActiveState, SetDropCode, SetShrineId, SetSpark};
use RetireEffect::{CancelEndAnimation, ClearRoomLink, FreeUnit, MarkDetached, SetMode, Store};
use d2_server::room_object::{
    ObjectRecord, ObjectRow, ObjectState, ObjectTimer, RestoreEffect, RestoreWorld, RetireEffect,
    restore_object, retire_object,
};

fn object() -> ObjectState {
    ObjectState {
        class_id: 61,
        position: [17, 29],
        mode: 1,
        guid: 701,
        flags: 0x40,
        flags_ex: 4,
        shrine_id: 11,
        spark: 1,
        drop_code: 0x4433_2211,
    }
}

fn row() -> ObjectRow {
    ObjectRow {
        restore: true,
        has_mode_two: true,
        ..Default::default()
    }
}

// Independently specified inactive record for the baseline object.
fn record() -> ObjectRecord {
    ObjectRecord {
        class_id: 61,
        position: [17, 29],
        mode: 2,
        flags: 0x40,
        flags_ex: 4,
        saved_frame: 40,
        identity_or_high: 0,
        spark_or_low: 1,
        shrine_id: 11,
        drop_code: 0x4433_2211,
    }
}

fn retire(
    state: ObjectState,
    metadata: ObjectRow,
    level_saves: bool,
    timer_frames: &[(u8, i32)],
) -> Vec<RetireEffect> {
    let timers: Vec<_> = timer_frames
        .iter()
        .map(|&(kind, frame)| ObjectTimer { kind, frame })
        .collect();
    let mut effects = Vec::new();
    retire_object(state, metadata, level_saves, 40, &timers, |effect| {
        effects.push(effect)
    });
    effects
}

const IDLE_TIMERS: &[(u8, i32)] = &[(1, 65), (5, 90), (1, 66), (2, 44)];

#[test]
fn ordinary_disposition() {
    let virgin = ObjectRow {
        restore_virgins: true,
        ..row()
    };
    let class_100 = ObjectState {
        class_id: 100,
        ..object()
    };
    let discard = || vec![CancelEndAnimation, FreeUnit];
    let normalized = |saved| vec![CancelEndAnimation, SetMode(2), Store(saved), FreeUnit];
    let cases = [
        ("D01", object(), row(), true, normalized(record())),
        ("D02", object(), row(), false, discard()),
        (
            "D03",
            ObjectState {
                flags: 0x0200_0040,
                ..object()
            },
            row(),
            false,
            normalized(ObjectRecord {
                flags: 0x0200_0040,
                ..record()
            }),
        ),
        (
            "D04",
            ObjectState {
                flags: 0x0100_0040,
                ..object()
            },
            row(),
            false,
            discard(),
        ),
        (
            "D05",
            object(),
            ObjectRow {
                restore: false,
                ..row()
            },
            true,
            discard(),
        ),
        (
            "D06",
            ObjectState {
                spark: 3,
                ..object()
            },
            row(),
            true,
            discard(),
        ),
        (
            "D07",
            ObjectState {
                spark: 4,
                ..object()
            },
            row(),
            true,
            normalized(ObjectRecord {
                spark_or_low: 4,
                ..record()
            }),
        ),
        (
            "D08",
            ObjectState {
                mode: 0,
                ..object()
            },
            virgin,
            true,
            vec![
                CancelEndAnimation,
                Store(ObjectRecord {
                    mode: 0,
                    ..record()
                }),
                FreeUnit,
            ],
        ),
        ("D09", object(), virgin, true, discard()),
        (
            "D10",
            ObjectState {
                mode: 2,
                ..object()
            },
            virgin,
            true,
            discard(),
        ),
        (
            "D13",
            class_100,
            row(),
            true,
            normalized(ObjectRecord {
                class_id: 100,
                identity_or_high: 701,
                spark_or_low: 0,
                ..record()
            }),
        ),
        ("D14", class_100, row(), false, discard()),
    ];
    for (id, state, metadata, level_saves, expected) in cases {
        assert_eq!(
            retire(state, metadata, level_saves, IDLE_TIMERS),
            expected,
            "{id}"
        );
    }
}

#[test]
fn retained_disposition_bypasses_ordinary_gates() {
    let metadata = ObjectRow {
        restore: false,
        restore_virgins: true,
        ..row()
    };
    for (id, class_id) in [("D11", 59), ("D12", 60)] {
        let state = ObjectState {
            class_id,
            spark: 3,
            ..object()
        };
        let saved = ObjectRecord {
            class_id,
            identity_or_high: 701,
            spark_or_low: 0,
            flags_ex: 0x104,
            ..record()
        };
        assert_eq!(
            retire(state, metadata, false, IDLE_TIMERS),
            [
                CancelEndAnimation,
                MarkDetached,
                SetMode(2),
                Store(saved),
                ClearRoomLink
            ],
            "{id}"
        );
    }
}

#[test]
fn snapshot_mode_and_live_mode_writes() {
    for (id, input_mode, cycle_mode_one, has_mode_two, saved_mode, live_write) in [
        ("M01", 1, false, true, 2, Some(SetMode(2))),
        ("M02", 1, true, true, 1, None),
        ("M03", 1, false, false, 1, None),
        ("M04", 0, false, true, 0, None),
        ("M05", 2, false, true, 2, None),
    ] {
        let state = ObjectState {
            mode: input_mode,
            ..object()
        };
        let metadata = ObjectRow {
            cycle_mode_one,
            has_mode_two,
            ..row()
        };
        let mut expected = vec![CancelEndAnimation];
        expected.extend(live_write);
        expected.extend([
            Store(ObjectRecord {
                mode: saved_mode,
                ..record()
            }),
            FreeUnit,
        ]);
        assert_eq!(retire(state, metadata, true, IDLE_TIMERS), expected, "{id}");
    }
}

#[test]
fn snapshot_shrine_timer_words() {
    let shrine = ObjectRow {
        shrine: true,
        ..row()
    };
    let cases: &[(&str, &[(u8, i32)], u32, u32)] = &[
        (
            "S01",
            &[(5, 131071), (2, 3), (5, -1), (5, 0), (5, 65537), (5, 65539)],
            1,
            1,
        ),
        ("S02", &[(5, 0), (2, 11), (5, -1)], 0, 0),
        ("S03", &[(5, 98306)], 1, 32770),
    ];
    for &(id, timers, identity_or_high, spark_or_low) in cases {
        let expected = ObjectRecord {
            identity_or_high,
            spark_or_low,
            ..record()
        };
        assert_eq!(
            retire(object(), shrine, true, timers),
            [CancelEndAnimation, SetMode(2), Store(expected), FreeUnit],
            "{id}"
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Lookup(u32),
    Relocate(u32, [i32; 2]),
    MarkSeedSet(u32),
    Spawn(i32, [i32; 2], i32, u32),
    Classify(u32),
    Apply(u32, RestoreEffect),
}
use Call::{Apply, Classify, Lookup, MarkSeedSet, Relocate, Spawn};

// The adapter supplies the lookup result, spawn identity and row. Record every
// call, including classify(&self), to observe the component's complete trace.
struct World {
    lookup_result: Option<u32>,
    spawned_row: ObjectRow,
    calls: RefCell<Vec<Call>>,
}

impl RestoreWorld for World {
    type Unit = u32;

    fn lookup(&mut self, guid: u32) -> Option<u32> {
        self.calls.get_mut().push(Lookup(guid));
        self.lookup_result
    }
    fn relocate(&mut self, unit: u32, position: [i32; 2]) {
        self.calls.get_mut().push(Relocate(unit, position));
    }
    fn mark_seed_set(&mut self, unit: u32) {
        self.calls.get_mut().push(MarkSeedSet(unit));
    }
    fn spawn(&mut self, class_id: i32, position: [i32; 2], mode: i32, flags: u32) -> u32 {
        self.calls
            .get_mut()
            .push(Spawn(class_id, position, mode, flags));
        902
    }
    fn classify(&self, unit: u32) -> ObjectRow {
        self.calls.borrow_mut().push(Classify(unit));
        self.spawned_row
    }
    fn apply(&mut self, unit: u32, effect: RestoreEffect) {
        self.calls.get_mut().push(Apply(unit, effect));
    }
}

fn restore(saved: ObjectRecord, metadata: ObjectRow, lookup_result: Option<u32>) -> Vec<Call> {
    let mut world = World {
        lookup_result,
        spawned_row: metadata,
        calls: RefCell::default(),
    };
    restore_object(saved, 100, &mut world);
    world.calls.into_inner()
}

fn recreated(class_id: i32, effects: &[RestoreEffect]) -> Vec<Call> {
    let mut calls = vec![Spawn(class_id, [17, 29], 2, 0x40), Classify(902)];
    calls.extend(effects.iter().map(|&effect| Apply(902, effect)));
    calls
}

#[test]
fn recreate_ordinary_fields_and_identity() {
    for (id, saved, expected) in [
        (
            "R01",
            record(),
            recreated(
                61,
                &[SetShrineId(11), SetSpark(1), SetDropCode(0x4433_2211)],
            ),
        ),
        (
            "R02",
            ObjectRecord {
                drop_code: 0,
                ..record()
            },
            recreated(61, &[SetShrineId(11), SetSpark(1)]),
        ),
        (
            "R03",
            ObjectRecord {
                class_id: 100,
                identity_or_high: 701,
                spark_or_low: 0,
                ..record()
            },
            recreated(
                100,
                &[SetShrineId(11), SetSpark(0), SetDropCode(0x4433_2211)],
            ),
        ),
    ] {
        assert_eq!(restore(saved, row(), Some(701)), expected, "{id}");
    }
}

#[test]
fn retained_restore_hit_and_miss() {
    let retained = ObjectRecord {
        class_id: 59,
        flags_ex: 0x104,
        identity_or_high: 701,
        spark_or_low: 0,
        ..record()
    };
    let missing = ObjectRecord {
        class_id: 60,
        ..retained.clone()
    };
    assert_eq!(
        restore(retained, row(), Some(701)),
        [
            Lookup(701),
            Relocate(701, [17, 29]),
            MarkSeedSet(701),
            Apply(701, SetShrineId(11))
        ],
        "R04"
    );
    assert_eq!(restore(missing, row(), None), [Lookup(701)], "R05");
}

#[test]
fn restore_shrine_deadline_boundaries() {
    let shrine = ObjectRow {
        shrine: true,
        ..row()
    };
    for (id, high, low, request) in [
        ("T01", 0, 0, None),
        ("T02", 0, 1, Some(101)),
        ("T03", 0, 99, Some(101)),
        ("T04", 0, 100, Some(101)),
        ("T05", 0, 101, Some(101)),
        ("T06", 0, 102, Some(102)),
        ("T07", 1, 32770, Some(98306)),
        ("T08", 32767, 65535, Some(2147483647)),
        ("T09", 32768, 0, None),
        ("T10", 65535, 65535, None),
    ] {
        let saved = ObjectRecord {
            identity_or_high: high,
            spark_or_low: low,
            ..record()
        };
        let mut effects: Vec<_> = request.into_iter().map(ScheduleActiveState).collect();
        effects.extend([SetShrineId(11), BindShrineRow(11)]);
        assert_eq!(
            restore(saved, shrine, None),
            recreated(61, &effects),
            "{id}"
        );
    }
}

#[test]
fn restore_shrine_frame_and_growth_precedence() {
    let shrine = ObjectRow {
        shrine: true,
        ..row()
    };
    let zero_frame = ObjectRecord {
        saved_frame: 0,
        identity_or_high: 1,
        spark_or_low: 32770,
        ..record()
    };
    assert_eq!(
        restore(zero_frame, shrine, None),
        recreated(
            61,
            &[SetShrineId(11), SetSpark(2), SetDropCode(0x4433_2211)]
        ),
        "T11"
    );
    let dual = ObjectRow {
        growable: true,
        ..shrine
    };
    let future = ObjectRecord {
        spark_or_low: 102,
        ..record()
    };
    assert_eq!(
        restore(future, dual, None),
        recreated(
            61,
            &[ScheduleActiveState(102), SetShrineId(11), BindShrineRow(11)]
        ),
        "T12"
    );
}

#[test]
fn growable_restore_delegates_to_world() {
    for (shrine, frame) in [(false, 40), (true, 0)] {
        let metadata = ObjectRow {
            shrine,
            growable: true,
            ..row()
        };
        let saved = ObjectRecord {
            saved_frame: frame,
            ..record()
        };
        assert_eq!(
            restore(saved, metadata, None),
            recreated(
                61,
                &[RestoreEffect::RestoreGrowth {
                    saved_frame: frame,
                    stage: 11,
                    current_frame: 100,
                }]
            ),
            "shrine={shrine} frame={frame}"
        );
    }
}
